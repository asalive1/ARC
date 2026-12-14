use std::{
    collections::{HashMap, HashSet},
    env, io,
    net::{IpAddr, SocketAddr},
    sync::Arc,
    time::{Duration, Instant},
};

use arc_domain::automation::{canonical_automation_number, parse_automation_command};
use arc_infrastructure::{
    automation::{
        AutomationAdmission, AutomationError, AutomationKeyRecord, PgAutomation, GPO_WRITE_SCOPE,
        ROUTES_WRITE_SCOPE,
    },
    gpo::PgGpo,
    postgres::PgPool,
};
use axum::{
    extract::{Extension, Path, Query},
    http::{header, StatusCode},
    response::{IntoResponse, Response},
    routing::{get, post, put},
    Json, Router,
};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::json;
use sha2::{Digest, Sha256};
use tokio::{
    io::{AsyncRead, AsyncReadExt},
    net::{TcpListener, TcpStream},
    sync::Semaphore,
    task::JoinSet,
};
use uuid::Uuid;

use crate::admin_auth::AdminSession;

#[derive(Clone, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AutomationConfig {
    pub bind_address: SocketAddr,
    pub allow_plaintext_private_network: bool,
    pub allowed_source_ips: Vec<IpAddr>,
    pub max_message_bytes: usize,
    pub read_timeout_ms: u64,
    pub max_connections: usize,
    pub commands_per_minute: i32,
}

impl AutomationConfig {
    pub fn from_env() -> Result<Option<Self>, io::Error> {
        let path = match env::var("ARC_AUTOMATION_CONFIG_FILE") {
            Ok(path) if !path.trim().is_empty() => path,
            Err(env::VarError::NotPresent) => return Ok(None),
            _ => return Err(invalid_config()),
        };
        let config: Self =
            serde_json::from_slice(&std::fs::read(path)?).map_err(|_| invalid_config())?;
        config.validate()?;
        Ok(Some(config))
    }

    pub fn validate(&self) -> Result<(), io::Error> {
        let unique: HashSet<_> = self
            .allowed_source_ips
            .iter()
            .map(|ip| ip.to_canonical())
            .collect();
        if !self.allow_plaintext_private_network
            || !is_private(self.bind_address.ip())
            || self.bind_address.port() == 0
            || unique.is_empty()
            || unique.len() > 256
            || unique.len() != self.allowed_source_ips.len()
            || unique.iter().any(|ip| !is_private(*ip))
            || !(1..=65_536).contains(&self.max_message_bytes)
            || !(1..=60_000).contains(&self.read_timeout_ms)
            || !(1..=256).contains(&self.max_connections)
            || !(1..=6_000).contains(&self.commands_per_minute)
        {
            return Err(invalid_config());
        }
        Ok(())
    }
}

pub(crate) fn is_private(ip: IpAddr) -> bool {
    match ip.to_canonical() {
        IpAddr::V4(ip) => ip.is_loopback() || ip.is_private(),
        IpAddr::V6(ip) => ip.is_loopback() || ip.is_unique_local(),
    }
}

fn invalid_config() -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidInput,
        "invalid ARC automation configuration; see deployment documentation",
    )
}

pub async fn serve(
    listener: TcpListener,
    config: AutomationConfig,
    pool: PgPool,
) -> io::Result<()> {
    config.validate()?;
    if listener.local_addr()? != config.bind_address {
        return Err(invalid_config());
    }
    let permits = Arc::new(Semaphore::new(config.max_connections));
    let gpo = PgGpo::new(pool.clone());
    let store = PgAutomation::new(pool);
    let mut tasks = JoinSet::new();
    let mut budgets: HashMap<_, _> = config
        .allowed_source_ips
        .iter()
        .map(|ip| (ip.to_canonical(), (Instant::now(), 0_i32)))
        .collect();
    loop {
        tokio::select! {
            accepted = listener.accept() => {
                let (stream, peer) = accepted?;
                let peer = peer.ip().to_canonical();
                let Some((started, count)) = budgets.get_mut(&peer) else {
                    tracing::warn!(%peer, code = "automation_ip_denied", "automation connection rejected");
                    continue;
                };
                if started.elapsed() >= Duration::from_secs(60) {
                    *started = Instant::now();
                    *count = 0;
                }
                if *count >= config.commands_per_minute {
                    tracing::warn!(%peer, code = "automation_rate_limited", "automation connection rejected");
                    continue;
                }
                *count += 1;
                let Ok(permit) = permits.clone().try_acquire_owned() else {
                    tracing::warn!(%peer, code = "automation_busy", "automation connection rejected");
                    continue;
                };
                let store = store.clone();
                let gpo = gpo.clone();
                let config = config.clone();
                tasks.spawn(async move {
                    let _permit = permit;
                    let request_id = Uuid::new_v4();
                    if let Err(error) = handle_connection(stream, peer, request_id, &config, &store, &gpo).await {
                        tracing::warn!(%peer, %request_id, code = error.code, "automation command rejected or unconfirmed");
                    }
                });
            }
            completed = tasks.join_next(), if !tasks.is_empty() => {
                if let Some(Err(error)) = completed {
                    tracing::error!(%error, "automation connection task failed");
                }
            }
        }
    }
}

async fn handle_connection(
    mut stream: TcpStream,
    peer: IpAddr,
    request_id: Uuid,
    config: &AutomationConfig,
    store: &PgAutomation,
    gpo: &PgGpo,
) -> Result<(), AutomationError> {
    let message = match read_message(
        &mut stream,
        config.max_message_bytes,
        Duration::from_millis(config.read_timeout_ms),
    )
    .await
    {
        Ok(message) => message,
        Err(error) => {
            store.reject(request_id, peer, error.code).await?;
            return Err(error);
        }
    };
    let command = match parse_automation_command(&message) {
        Ok(command) => command,
        Err(_) => {
            let error = AutomationError {
                code: "automation_invalid_command",
            };
            store.reject(request_id, peer, error.code).await?;
            return Err(error);
        }
    };
    let _slot = match crate::route_execution_slot().await {
        Ok(slot) => slot,
        Err(_) => {
            let error = AutomationError {
                code: "automation_busy",
            };
            store.reject(request_id, peer, error.code).await?;
            return Err(error);
        }
    };
    let admission = store
        .execute(
            request_id,
            peer,
            &key_hash(command.api_key()),
            &command,
            config.commands_per_minute,
        )
        .await?;
    match admission {
        AutomationAdmission::Route { operation_id } => {
            tracing::info!(%request_id, operation = %operation_id, %peer, "automation route accepted; media completion is asynchronous");
        }
        AutomationAdmission::Gpo { output_id, state } => {
            crate::gpo::dispatch(gpo, output_id, state, "automation", request_id)
                .await
                .map_err(|error| AutomationError { code: error.code })?;
            tracing::info!(%request_id, output = %output_id, %peer, "automation GPO command delivered");
        }
    }
    Ok(())
}

async fn read_message<R: AsyncRead + Unpin>(
    reader: &mut R,
    max_bytes: usize,
    deadline: Duration,
) -> Result<String, AutomationError> {
    let mut bytes = Vec::new();
    tokio::time::timeout(
        deadline,
        reader.take(max_bytes as u64 + 1).read_to_end(&mut bytes),
    )
    .await
    .map_err(|_| AutomationError {
        code: "automation_frame_timeout",
    })?
    .map_err(|_| AutomationError {
        code: "automation_read_failed",
    })?;
    if bytes.len() > max_bytes {
        return Err(AutomationError {
            code: "automation_message_too_large",
        });
    }
    String::from_utf8(bytes).map_err(|_| AutomationError {
        code: "automation_invalid_encoding",
    })
}

fn key_hash(key: &str) -> String {
    format!("sha256:{:x}", Sha256::digest(key.as_bytes()))
}

pub(crate) fn admin_routes() -> Router {
    Router::new()
        .route("/api/v1/automation/keys", get(list_keys).post(create_key))
        .route("/api/v1/automation/keys/{key_id}/revoke", post(revoke_key))
        .route("/api/v1/automation/commands", get(list_commands))
        .route("/api/v1/automation/endpoints", get(list_endpoints))
        .route(
            "/api/v1/automation/sources/{id}/number",
            put(set_source_number),
        )
        .route(
            "/api/v1/automation/destinations/{id}/number",
            put(set_destination_number),
        )
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct CreateKeyRequest {
    name: String,
    description: String,
    allowed_ips: Vec<IpAddr>,
    #[serde(default)]
    scopes: Option<Vec<String>>,
    expires_at: DateTime<Utc>,
}

#[derive(Serialize)]
struct CreatedKey {
    #[serde(flatten)]
    record: AutomationKeyRecord,
    key: String,
}

async fn create_key(
    Extension(pool): Extension<PgPool>,
    Extension(session): Extension<AdminSession>,
    Json(request): Json<CreateKeyRequest>,
) -> Result<Response, AutomationApiError> {
    let ips: HashSet<_> = request
        .allowed_ips
        .iter()
        .map(|ip| ip.to_canonical())
        .collect();
    if request.name.trim().is_empty()
        || request.name.chars().count() > 100
        || request.name.chars().any(char::is_control)
        || request.description.chars().count() > 1000
        || request.expires_at <= Utc::now()
        || ips.is_empty()
        || ips.len() > 256
        || ips.len() != request.allowed_ips.len()
        || ips.iter().any(|ip| !is_private(*ip))
    {
        return Err(AutomationError {
            code: "automation_invalid_key_request",
        }
        .into());
    }
    let mut scopes = Vec::new();
    for scope in request.scopes.as_deref().unwrap_or(&[]) {
        let scope = match scope.as_str() {
            ROUTES_WRITE_SCOPE => ROUTES_WRITE_SCOPE,
            GPO_WRITE_SCOPE => GPO_WRITE_SCOPE,
            _ => {
                return Err(AutomationError {
                    code: "automation_invalid_key_request",
                }
                .into())
            }
        };
        if scopes.contains(&scope) {
            return Err(AutomationError {
                code: "automation_invalid_key_request",
            }
            .into());
        }
        scopes.push(scope);
    }
    if request.scopes.is_none() {
        scopes.push(ROUTES_WRITE_SCOPE);
    } else if scopes.is_empty() {
        return Err(AutomationError {
            code: "automation_invalid_key_request",
        }
        .into());
    }
    let key = crate::admin_auth::random_token();
    let record = PgAutomation::new(pool)
        .create_key(
            session.user_id,
            request.name.trim(),
            &request.description,
            request
                .allowed_ips
                .iter()
                .map(|ip| ip.to_canonical().to_string())
                .collect(),
            &scopes,
            request.expires_at,
            &key_hash(&key),
        )
        .await?;
    Ok((
        StatusCode::CREATED,
        [(header::CACHE_CONTROL, "no-store")],
        Json(CreatedKey { record, key }),
    )
        .into_response())
}

#[derive(Default, Deserialize)]
struct Page {
    #[serde(default)]
    offset: i64,
}

impl Page {
    fn validate(&self) -> Result<(), AutomationApiError> {
        if self.offset < 0 {
            return Err(AutomationError {
                code: "automation_invalid_page",
            }
            .into());
        }
        Ok(())
    }
}

async fn list_keys(
    Extension(pool): Extension<PgPool>,
    Query(page): Query<Page>,
) -> Result<Response, AutomationApiError> {
    page.validate()?;
    Ok((
        [(header::CACHE_CONTROL, "no-store")],
        Json(json!({"items":PgAutomation::new(pool).list_keys(page.offset).await?})),
    )
        .into_response())
}

async fn revoke_key(
    Path(id): Path<Uuid>,
    Extension(pool): Extension<PgPool>,
    Extension(session): Extension<AdminSession>,
) -> Result<StatusCode, AutomationApiError> {
    PgAutomation::new(pool)
        .revoke_key(id, session.user_id)
        .await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn list_commands(
    Extension(pool): Extension<PgPool>,
    Query(page): Query<Page>,
) -> Result<Response, AutomationApiError> {
    page.validate()?;
    Ok((
        [(header::CACHE_CONTROL, "no-store")],
        Json(json!({"items":PgAutomation::new(pool).audits(page.offset).await?})),
    )
        .into_response())
}

async fn list_endpoints(
    Extension(pool): Extension<PgPool>,
    Query(page): Query<Page>,
) -> Result<Response, AutomationApiError> {
    page.validate()?;
    Ok(
        Json(json!({"items":PgAutomation::new(pool).endpoints(page.offset).await?}))
            .into_response(),
    )
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct SetNumberRequest {
    expected_automation_number: Option<String>,
    automation_number: Option<String>,
}

async fn set_source_number(
    Path(id): Path<Uuid>,
    Extension(pool): Extension<PgPool>,
    Extension(session): Extension<AdminSession>,
    Json(request): Json<SetNumberRequest>,
) -> Result<Response, AutomationApiError> {
    set_number(pool, session.user_id, id, true, request).await
}

async fn set_destination_number(
    Path(id): Path<Uuid>,
    Extension(pool): Extension<PgPool>,
    Extension(session): Extension<AdminSession>,
    Json(request): Json<SetNumberRequest>,
) -> Result<Response, AutomationApiError> {
    set_number(pool, session.user_id, id, false, request).await
}

async fn set_number(
    pool: PgPool,
    admin: Uuid,
    id: Uuid,
    source: bool,
    request: SetNumberRequest,
) -> Result<Response, AutomationApiError> {
    let number = match request.automation_number.as_deref() {
        Some(value) => {
            if value.len() > 100 {
                return Err(AutomationError {
                    code: "automation_invalid_number",
                }
                .into());
            }
            Some(canonical_automation_number(value).ok_or(AutomationError {
                code: "automation_invalid_number",
            })?)
        }
        None => None,
    };
    Ok(Json(
        PgAutomation::new(pool)
            .set_number(
                id,
                source,
                request.expected_automation_number.as_deref(),
                number,
                admin,
            )
            .await?,
    )
    .into_response())
}

struct AutomationApiError(AutomationError);

impl From<AutomationError> for AutomationApiError {
    fn from(error: AutomationError) -> Self {
        Self(error)
    }
}

impl IntoResponse for AutomationApiError {
    fn into_response(self) -> Response {
        let status = match self.0.code {
            "automation_invalid_key_request"
            | "automation_invalid_page"
            | "automation_invalid_number" => StatusCode::UNPROCESSABLE_ENTITY,
            "automation_key_not_found" | "automation_resource_not_found" => StatusCode::NOT_FOUND,
            "automation_number_conflict" | "automation_number_in_use" => StatusCode::CONFLICT,
            _ => StatusCode::SERVICE_UNAVAILABLE,
        };
        let title = match self.0.code {
            "automation_number_in_use" => "That routing number is already assigned to another resource of the same type",
            "automation_number_conflict" => "The routing number changed; the configuration must be refreshed before saving again",
            "automation_invalid_number" => "Routing numbers must contain 1-100 ASCII digits",
            _ => "Automation request failed",
        };
        (status, Json(json!({"type":"about:blank","title":title,"status":status.as_u16(),"arcCode":self.0.code}))).into_response()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use arc_application::{PortResult, WorkerAuthenticator, WorkerRegistry};
    use arc_domain::{Worker, WorkerCapacity, WorkerState};
    use arc_gstreamer::GstreamerMediaPipeline;
    use arc_infrastructure::{
        catalog,
        postgres::{connect_postgres, migrate},
        routes::{PgRoutes, RouteBatchOperation},
        worker_fencing::PgAssignmentGenerationStore,
        worker_registry::PgWorkerRegistry,
    };
    use arc_worker::{WorkerControlClient, WorkerControlClientConfig};
    use axum::{
        body::{to_bytes, Body},
        http::Request,
    };
    use tokio::io::AsyncWriteExt;
    use tokio::net::UdpSocket;
    use tower::ServiceExt;

    #[tokio::test]
    async fn framing_waits_for_eof_and_accepts_fragmented_exact_limit_command() {
        let message = b"API:synthetic-key SRC:'ESPN Sports':DST:017";
        let (mut writer, mut reader) = tokio::io::duplex(128);
        let task = tokio::spawn(async move {
            read_message(&mut reader, message.len(), Duration::from_secs(1)).await
        });
        writer.write_all(&message[..9]).await.unwrap();
        tokio::task::yield_now().await;
        assert!(!task.is_finished());
        writer.write_all(&message[9..]).await.unwrap();
        tokio::task::yield_now().await;
        assert!(!task.is_finished());
        writer.shutdown().await.unwrap();
        assert_eq!(task.await.unwrap().unwrap().as_bytes(), message);
    }

    #[tokio::test]
    async fn framing_rejects_oversize_invalid_encoding_and_incomplete_connection() {
        for (message, limit, code) in [
            (&b"12345"[..], 4, "automation_message_too_large"),
            (&b"\xff"[..], 4, "automation_invalid_encoding"),
        ] {
            let error = read_message(&mut &message[..], limit, Duration::from_secs(1))
                .await
                .unwrap_err();
            assert_eq!(error.code, code);
        }
        let (_writer, mut reader) = tokio::io::duplex(128);
        assert_eq!(
            read_message(&mut reader, 100, Duration::from_millis(10))
                .await
                .unwrap_err()
                .code,
            "automation_frame_timeout"
        );
    }

    #[test]
    fn plaintext_configuration_requires_explicit_private_bind_and_exact_private_peers() {
        let mut config = AutomationConfig {
            bind_address: "127.0.0.1:9995".parse().unwrap(),
            allow_plaintext_private_network: true,
            allowed_source_ips: vec!["127.0.0.1".parse().unwrap()],
            max_message_bytes: 4096,
            read_timeout_ms: 5000,
            max_connections: 16,
            commands_per_minute: 60,
        };
        assert!(config.validate().is_ok());
        config.bind_address = "0.0.0.0:9995".parse().unwrap();
        assert!(config.validate().is_err());
        config.bind_address = "192.168.50.214:9995".parse().unwrap();
        config.allow_plaintext_private_network = false;
        assert!(config.validate().is_err());
        config.allow_plaintext_private_network = true;
        config.allowed_source_ips = vec!["8.8.8.8".parse().unwrap()];
        assert!(config.validate().is_err());
    }

    struct TestAuthenticator(Uuid);
    const WORKER_TOKEN: &str = "abababababababababababababababababababababababababababababababab";

    #[async_trait::async_trait]
    impl WorkerAuthenticator for TestAuthenticator {
        async fn authenticate(&self, worker_id: Uuid, token: &str) -> PortResult<()> {
            if worker_id == self.0 && token == WORKER_TOKEN {
                Ok(())
            } else {
                Err(arc_application::PortError {
                    code: "worker_authentication_failed",
                    message: "test worker rejected".into(),
                })
            }
        }
    }

    async fn api(
        app: &Router,
        method: &str,
        path: &str,
        session: Option<&str>,
        csrf: bool,
        body: serde_json::Value,
    ) -> (StatusCode, serde_json::Value) {
        let mut request = Request::builder()
            .method(method)
            .uri(path)
            .header("content-type", "application/json");
        if let Some(session) = session {
            request = request.header("cookie", format!("arc_admin_session={session}"));
        }
        if csrf {
            request = request.header("x-arc-csrf-token", "synthetic-csrf");
        }
        let response = app
            .clone()
            .oneshot(request.body(Body::from(body.to_string())).unwrap())
            .await
            .unwrap();
        let status = response.status();
        if method == "POST" && path == "/api/v1/automation/keys" && status == StatusCode::CREATED {
            assert_eq!(response.headers()[header::CACHE_CONTROL], "no-store");
        }
        let bytes = to_bytes(response.into_body(), 65_536).await.unwrap();
        (
            status,
            if bytes.is_empty() {
                serde_json::Value::Null
            } else {
                serde_json::from_slice(&bytes).unwrap()
            },
        )
    }

    async fn send(address: SocketAddr, message: &str) {
        let mut connection = TcpStream::connect(address).await.unwrap();
        connection.write_all(message.as_bytes()).await.unwrap();
        connection.shutdown().await.unwrap();
        let mut response = Vec::new();
        tokio::time::timeout(
            Duration::from_secs(10),
            connection.read_to_end(&mut response),
        )
        .await
        .unwrap()
        .unwrap();
        assert!(response.is_empty());
    }

    async fn completed(pool: &PgPool, operation_id: Uuid) -> RouteBatchOperation {
        tokio::time::timeout(Duration::from_secs(15), async {
            loop {
                let operation = PgRoutes::new(pool.clone())
                    .get_route_batch_operation(operation_id)
                    .await
                    .unwrap()
                    .unwrap();
                if operation.state == "completed" {
                    assert!(operation
                        .results
                        .iter()
                        .all(|result| result.state == "succeeded"));
                    return operation;
                }
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .expect("route operation completes successfully")
    }

    async fn sample(receiver: &UdpSocket, expected: Option<u8>) {
        let mut bytes = [0; 4096];
        while receiver.try_recv(&mut bytes).is_ok() {}
        if expected.is_some() {
            let size = tokio::time::timeout(Duration::from_secs(3), receiver.recv(&mut bytes))
                .await
                .expect("real RTP becomes ready")
                .unwrap();
            let header = arc_domain::parse_rtp(&bytes[..size]).unwrap();
            assert!(bytes[header.payload_offset..header.payload_end]
                .iter()
                .all(|byte| Some(*byte) == expected));
        }
        let deadline = tokio::time::Instant::now() + Duration::from_millis(150);
        let mut packets = 0;
        while let Ok(result) = tokio::time::timeout_at(deadline, receiver.recv(&mut bytes)).await {
            let size = result.unwrap();
            let header = arc_domain::parse_rtp(&bytes[..size]).unwrap();
            let payload = &bytes[header.payload_offset..header.payload_end];
            assert!(!payload.is_empty());
            assert!(
                payload.iter().all(|byte| Some(*byte) == expected),
                "unexpected source PCM after settled route change"
            );
            packets += 1;
        }
        if expected.is_some() {
            assert!(packets >= 5, "expected real RTP audio packets");
        } else {
            assert_eq!(packets, 0);
        }
    }

    #[tokio::test]
    #[ignore = "requires isolated PostgreSQL and GStreamer RTP runtime; set DATABASE_URL"]
    async fn tcp_routes_real_audio_and_enforces_admin_keys_filters_revocation_and_atomic_audit() {
        let pool = connect_postgres(&env::var("DATABASE_URL").unwrap())
            .await
            .unwrap();
        migrate(&pool).await.unwrap();
        sqlx::query("TRUNCATE TABLE workers, sources, destinations CASCADE")
            .execute(&pool)
            .await
            .unwrap();
        let store = PgAutomation::new(pool.clone());
        let owner = Uuid::new_v4();
        let session = crate::admin_auth::random_token();
        sqlx::query("INSERT INTO arc_admin_users (id, username, password_hash) VALUES ($1, $2, 'unused-test-only')")
            .bind(owner).bind(format!("automation-test-{owner}")).execute(&pool).await.unwrap();
        sqlx::query("INSERT INTO arc_admin_sessions (id, user_id, session_token_hash, csrf_token, expires_at) VALUES ($1, $2, $3, 'synthetic-csrf', clock_timestamp() + interval '1 hour')")
            .bind(Uuid::new_v4()).bind(owner).bind(Sha256::digest(session.as_bytes()).to_vec()).execute(&pool).await.unwrap();

        let media = Arc::new(GstreamerMediaPipeline::new().unwrap());
        let worker_id = Uuid::new_v4();
        let mut worker = Worker {
            id: worker_id,
            stable_name: format!("automation-{worker_id}"),
            version: "0.1.0".into(),
            state: WorkerState::Registering,
            capabilities: media.worker_capabilities(false),
            capacity: WorkerCapacity {
                total_capacity_units: 8,
                assigned_capacity_units: 0,
                cpu_utilization_ratio: None,
                memory_utilization_ratio: None,
                ingress_bits_per_second: None,
                egress_bits_per_second: None,
            },
            last_heartbeat: Utc::now(),
        };
        crate::tests::expire_existing_test_workers(&pool).await;
        let registry = PgWorkerRegistry::new(pool.clone());
        worker.capabilities.platform = Some(arc_domain::Platform::Linux);
        worker.capabilities.architecture = Some(arc_domain::Architecture::X86_64);
        registry.register(worker.clone()).await.unwrap();
        worker.state = WorkerState::Accepting;
        registry.heartbeat(worker).await.unwrap();
        let generations = Arc::new(PgAssignmentGenerationStore::new(pool.clone()));
        let dispatcher = Arc::new(crate::WorkerCommandDispatcher::new_with_lease_pool(
            generations.clone(),
            pool.clone(),
        ));
        let app = crate::router_with_database_worker_dispatcher_and_admin_auth(
            pool.clone(),
            Arc::new(TestAuthenticator(worker_id)),
            dispatcher.clone(),
            crate::AdminAuth::for_test(pool.clone()),
        );
        let api_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = api_listener.local_addr().unwrap();
        let server_app = app.clone();
        let server =
            tokio::spawn(async move { axum::serve(api_listener, server_app).await.unwrap() });
        let client = WorkerControlClient::new(
            WorkerControlClientConfig {
                endpoint: format!("ws://{address}/api/v1/workers/control"),
                ca_certificates_file: None,
                worker_id,
                bearer_token: WORKER_TOKEN.into(),
                bearer_token_file: None,
                allow_insecure_loopback: true,
            },
            generations,
            media.clone(),
        )
        .unwrap();
        let mut connected = client.connection_status();
        let worker_task = tokio::spawn(async move { client.run_session().await });
        tokio::time::timeout(Duration::from_secs(5), async {
            while !*connected.borrow_and_update() {
                connected.changed().await.unwrap();
            }
        })
        .await
        .unwrap();

        let a = UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let b = UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let port_a = a.local_addr().unwrap().port();
        let port_b = b.local_addr().unwrap().port();
        let receiver = UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let source_a = catalog::create_source_with_validation(
            &pool,
            &format!("ESPN Sports {owner}"),
            "rtp_l16",
            json!({"kind":"rtp_l16","bindAddress":"127.0.0.1","port":port_a,"payloadType":96}),
            true,
        )
        .await
        .unwrap();
        let name_b = format!("Alternate {owner}");
        let source_b = catalog::create_source_with_validation(
            &pool,
            &name_b,
            "rtp_l16",
            json!({"kind":"rtp_l16","bindAddress":"127.0.0.1","port":port_b,"payloadType":96}),
            true,
        )
        .await
        .unwrap();
        let destination_name = format!("Station 1 {owner}");
        let destination = catalog::create_destination_with_validation(&pool, &destination_name, "rtp_l16",
            json!({"kind":"rtp_l16","address":"127.0.0.1","port":receiver.local_addr().unwrap().port(),"payloadType":96}), true).await.unwrap();
        let source_number = format!("/api/v1/automation/sources/{}/number", source_a.id);
        let destination_number =
            format!("/api/v1/automation/destinations/{}/number", destination.id);
        let (status, numbered) = api(
            &app,
            "PUT",
            &source_number,
            Some(&session),
            true,
            json!({"expectedAutomationNumber":source_a.automation_number,"automationNumber":"0001"}),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(numbered["automationNumber"], "1");
        assert_eq!(
            api(
                &app,
                "PUT",
                &source_number,
                Some(&session),
                true,
                json!({"expectedAutomationNumber":null,"automationNumber":"2"})
            )
            .await
            .0,
            StatusCode::CONFLICT
        );
        assert_eq!(
            api(
                &app,
                "PUT",
                &destination_number,
                Some(&session),
                true,
                json!({"expectedAutomationNumber":destination.automation_number,"automationNumber":"0017"})
            )
            .await
            .0,
            StatusCode::OK
        );
        assert_eq!(
            api(
                &app,
                "PUT",
                &format!("/api/v1/automation/sources/{}/number", source_b.id),
                Some(&session),
                true,
                json!({"expectedAutomationNumber":source_b.automation_number,"automationNumber":"01"})
            )
            .await
            .0,
            StatusCode::CONFLICT
        );
        let endpoints = api(
            &app,
            "GET",
            "/api/v1/automation/endpoints",
            Some(&session),
            false,
            json!(null),
        )
        .await;
        assert_eq!(endpoints.0, StatusCode::OK);
        assert!(endpoints.1["items"]
            .as_array()
            .unwrap()
            .iter()
            .any(|endpoint| endpoint["id"] == source_a.id.to_string()
                && endpoint["automationNumber"] == "1"));
        drop((a, b));
        let generator = tokio::spawn(async move {
            let sender = UdpSocket::bind("127.0.0.1:0").await.unwrap();
            let mut tick = tokio::time::interval(Duration::from_millis(1));
            let mut sequence = 0_u16;
            let mut timestamp = 0_u32;
            loop {
                tick.tick().await;
                for (port, pcm) in [(port_a, 0x11), (port_b, 0x22)] {
                    let mut packet = vec![pcm; 204];
                    packet[..12].copy_from_slice(&[0x80, 96, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1]);
                    packet[2..4].copy_from_slice(&sequence.to_be_bytes());
                    packet[4..8].copy_from_slice(&timestamp.to_be_bytes());
                    sender.send_to(&packet, ("127.0.0.1", port)).await.unwrap();
                }
                sequence = sequence.wrapping_add(1);
                timestamp = timestamp.wrapping_add(48);
            }
        });
        let request = json!({"name":"Automation acceptance","description":"Isolated integration test",
            "allowedIps":["127.0.0.1"],"expiresAt":Utc::now()+chrono::Duration::hours(1)});
        assert_eq!(
            api(
                &app,
                "POST",
                "/api/v1/automation/keys",
                None,
                false,
                request.clone()
            )
            .await
            .0,
            StatusCode::UNAUTHORIZED
        );
        assert_eq!(
            api(
                &app,
                "POST",
                "/api/v1/automation/keys",
                Some(&session),
                false,
                request.clone()
            )
            .await
            .0,
            StatusCode::FORBIDDEN
        );
        let (status, created) = api(
            &app,
            "POST",
            "/api/v1/automation/keys",
            Some(&session),
            true,
            request,
        )
        .await;
        assert_eq!(status, StatusCode::CREATED);
        let key = created["key"].as_str().unwrap();
        let key_id = Uuid::parse_str(created["id"].as_str().unwrap()).unwrap();
        let listed = api(
            &app,
            "GET",
            "/api/v1/automation/keys",
            Some(&session),
            false,
            json!(null),
        )
        .await
        .1;
        assert!(!listed.to_string().contains(key));
        assert!(!listed.to_string().contains("key_hash"));

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let tcp_address = listener.local_addr().unwrap();
        let config = AutomationConfig {
            bind_address: tcp_address,
            allow_plaintext_private_network: true,
            allowed_source_ips: vec!["127.0.0.1".parse().unwrap()],
            max_message_bytes: 4096,
            read_timeout_ms: 200,
            max_connections: 8,
            commands_per_minute: 60,
        };
        let tcp_pool = pool.clone();
        let tcp = tokio::spawn(async move { serve(listener, config, tcp_pool).await.unwrap() });

        send(tcp_address, &format!("API:{key} SRC:001:DST:017")).await;
        let initial_audit = store.audits(0).await.unwrap().remove(0);
        assert_eq!(initial_audit.code, "route_accepted");
        let initial = completed(&pool, initial_audit.route_operation_id.unwrap()).await;
        assert_eq!(initial.routes[0].source_id, source_a.id);
        sample(&receiver, Some(0x11)).await;

        send(
            tcp_address,
            &format!(
                "API:{key} SRC:'{}':DST:'{}'",
                name_b.to_uppercase(),
                destination_name.to_lowercase()
            ),
        )
        .await;
        let replacement_audit = store.audits(0).await.unwrap().remove(0);
        let replacement = completed(&pool, replacement_audit.route_operation_id.unwrap()).await;
        assert_eq!(replacement.routes[0].source_id, source_b.id);
        tokio::time::sleep(Duration::from_millis(100)).await;
        sample(&receiver, Some(0x22)).await;

        send(tcp_address, "API:invalid-key SRC:001:DST:017").await;
        assert_eq!(
            store.audits(0).await.unwrap()[0].code,
            "automation_authentication_failed"
        );
        send(tcp_address, &format!("API:{key} GPO:035 STATE:P")).await;
        assert_eq!(
            store.audits(0).await.unwrap()[0].code,
            "automation_scope_denied"
        );
        send(
            tcp_address,
            &format!("API:{key} SRC:'no-such-{owner}':DST:017"),
        )
        .await;
        assert_eq!(
            store.audits(0).await.unwrap()[0].code,
            "automation_resource_not_found"
        );
        send(tcp_address, &format!("API:{key} SRC:001:DST:017 GPO:1")).await;
        assert_eq!(
            store.audits(0).await.unwrap()[0].code,
            "automation_invalid_command"
        );
        let mut unfinished = TcpStream::connect(tcp_address).await.unwrap();
        unfinished
            .write_all(format!("API:{key} SRC:001:DST:017").as_bytes())
            .await
            .unwrap();
        let mut discarded = Vec::new();
        tokio::time::timeout(
            Duration::from_secs(2),
            unfinished.read_to_end(&mut discarded),
        )
        .await
        .unwrap()
        .unwrap();
        assert_eq!(
            store.audits(0).await.unwrap()[0].code,
            "automation_frame_timeout"
        );
        sample(&receiver, Some(0x22)).await;

        let peer = "127.0.0.1".parse().unwrap();
        let route_text = format!("API:{key} SRC:001:DST:017");
        let command = parse_automation_command(&route_text).unwrap();
        assert_eq!(
            store
                .execute(
                    Uuid::new_v4(),
                    "127.0.0.2".parse().unwrap(),
                    &key_hash(key),
                    &command,
                    60
                )
                .await
                .unwrap_err()
                .code,
            "automation_ip_denied"
        );
        sqlx::query("UPDATE api_keys SET scopes = '[]' WHERE id = $1")
            .bind(key_id)
            .execute(&pool)
            .await
            .unwrap();
        assert_eq!(
            store
                .execute(Uuid::new_v4(), peer, &key_hash(key), &command, 60)
                .await
                .unwrap_err()
                .code,
            "automation_scope_denied"
        );
        sqlx::query("UPDATE api_keys SET scopes = '[\"routes.write\",\"gpo.write\"]', expires_at = clock_timestamp() - interval '1 second' WHERE id = $1").bind(key_id).execute(&pool).await.unwrap();
        assert_eq!(
            store
                .execute(Uuid::new_v4(), peer, &key_hash(key), &command, 60)
                .await
                .unwrap_err()
                .code,
            "automation_authentication_failed"
        );
        sqlx::query(
            "UPDATE api_keys SET expires_at = clock_timestamp() + interval '1 hour' WHERE id = $1",
        )
        .bind(key_id)
        .execute(&pool)
        .await
        .unwrap();
        sqlx::query("UPDATE automation_api_keys SET window_count = 0 WHERE key_id = $1")
            .bind(key_id)
            .execute(&pool)
            .await
            .unwrap();
        let gpo_text = format!("API:{key} GPO:035 STATE:H");
        let gpo = parse_automation_command(&gpo_text).unwrap();
        assert_eq!(
            store
                .execute(Uuid::new_v4(), peer, &key_hash(key), &gpo, 1)
                .await
                .unwrap_err()
                .code,
            "automation_resource_not_found"
        );
        assert_eq!(
            store
                .execute(Uuid::new_v4(), peer, &key_hash(key), &gpo, 1)
                .await
                .unwrap_err()
                .code,
            "automation_rate_limited"
        );

        catalog::create_source_with_validation(
            &pool,
            &name_b.to_uppercase(),
            "rtp_l16",
            json!({"kind":"rtp_l16","bindAddress":"127.0.0.1","port":port_a,"payloadType":96}),
            true,
        )
        .await
        .unwrap();
        send(tcp_address, &format!("API:{key} SRC:'{name_b}':DST:017")).await;
        assert_eq!(
            store.audits(0).await.unwrap()[0].code,
            "automation_resource_ambiguous"
        );
        let duplicate = sqlx::query("UPDATE sources SET automation_number = '0001' WHERE id = $1")
            .bind(source_b.id)
            .execute(&pool)
            .await
            .unwrap_err();
        assert!(duplicate.as_database_error().unwrap().is_unique_violation());
        let blocked_id = Uuid::new_v4();
        store
            .reject(blocked_id, peer, "test_audit_collision")
            .await
            .unwrap();
        let before: i64 = sqlx::query_scalar("SELECT count(*) FROM route_batch_operations")
            .fetch_one(&pool)
            .await
            .unwrap();
        assert_eq!(
            store
                .execute(blocked_id, peer, &key_hash(key), &command, 60)
                .await
                .unwrap_err()
                .code,
            "automation_unavailable"
        );
        let after: i64 = sqlx::query_scalar("SELECT count(*) FROM route_batch_operations")
            .fetch_one(&pool)
            .await
            .unwrap();
        assert_eq!(
            before, after,
            "audit failure must roll back route admission"
        );
        sample(&receiver, Some(0x22)).await;

        let unroute_text = format!("API:{key} SRC::DST:017");
        let idle = catalog::create_destination_with_validation(
            &pool,
            &format!("Idle {owner}"),
            "rtp_l16",
            destination.configuration.clone(),
            true,
        )
        .await
        .unwrap();
        let idle_text = format!("API:{key} SRC::DST:{}", idle.automation_number.unwrap());
        let idle_command = parse_automation_command(&idle_text).unwrap();
        assert_eq!(
            store
                .execute(Uuid::new_v4(), peer, &key_hash(key), &idle_command, 60)
                .await
                .unwrap_err()
                .code,
            "route_not_found"
        );
        sample(&receiver, Some(0x22)).await;
        let unroute_command = parse_automation_command(&unroute_text).unwrap();
        assert_eq!(
            store
                .execute(blocked_id, peer, &key_hash(key), &unroute_command, 60)
                .await
                .unwrap_err()
                .code,
            "automation_unavailable"
        );
        assert_eq!(
            sqlx::query_scalar::<_, i64>("SELECT count(*) FROM route_batch_operations")
                .fetch_one(&pool)
                .await
                .unwrap(),
            before
        );
        sample(&receiver, Some(0x22)).await;
        assert_eq!(
            store
                .execute(
                    Uuid::new_v4(),
                    "127.0.0.2".parse().unwrap(),
                    &key_hash(key),
                    &unroute_command,
                    60
                )
                .await
                .unwrap_err()
                .code,
            "automation_ip_denied"
        );
        sample(&receiver, Some(0x22)).await;
        send(tcp_address, &unroute_text).await;
        let accepted = store.audits(0).await.unwrap();
        assert_eq!(accepted[0].code, "route_accepted");
        completed(&pool, accepted[0].route_operation_id.unwrap()).await;
        tokio::time::sleep(Duration::from_millis(100)).await;
        sample(&receiver, None).await;

        send(tcp_address, &route_text).await;
        let restarted = store.audits(0).await.unwrap();
        completed(&pool, restarted[0].route_operation_id.unwrap()).await;
        sample(&receiver, Some(0x11)).await;
        send(
            tcp_address,
            &format!("API:{key} SRC::DST:'{destination_name}'"),
        )
        .await;
        let stopped = store.audits(0).await.unwrap();
        completed(&pool, stopped[0].route_operation_id.unwrap()).await;
        tokio::time::sleep(Duration::from_millis(100)).await;
        sample(&receiver, None).await;

        let revoke = format!("/api/v1/automation/keys/{key_id}/revoke");
        assert_eq!(
            api(&app, "POST", &revoke, Some(&session), true, json!(null))
                .await
                .0,
            StatusCode::NO_CONTENT
        );
        send(tcp_address, &route_text).await;
        assert_eq!(
            store.audits(0).await.unwrap()[0].code,
            "automation_authentication_failed"
        );
        let audit_response = api(
            &app,
            "GET",
            "/api/v1/automation/commands",
            Some(&session),
            false,
            json!(null),
        )
        .await;
        assert_eq!(audit_response.0, StatusCode::OK);
        assert!(!audit_response.1.to_string().contains(key));
        sample(&receiver, None).await;
        generator.abort();
        tcp.abort();
        worker_task.abort();
        server.abort();
        drop((app, dispatcher, media));
    }
}
