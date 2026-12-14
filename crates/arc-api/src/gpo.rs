use std::{
    collections::HashMap,
    net::SocketAddr,
    sync::{Arc, LazyLock, Mutex},
    time::Duration,
};

use arc_domain::{
    automation::{canonical_automation_number, GpoState},
    gpo::{validate_gpo_output, GpoDriver, GpoMessagePlan, GpoTransport},
};
use arc_infrastructure::{
    automation::gpo_action,
    gpo::{GpoError, GpoOutputInput, GpoOutputRecord, PgGpo, SignalEvent},
    postgres::PgPool,
};
use axum::{
    extract::{Extension, Path, Query},
    http::{header, StatusCode},
    response::{IntoResponse, Response},
    routing::{get, post, put},
    Json, Router,
};
use chrono::Utc;
use serde::Deserialize;
use serde_json::json;
use tokio::{
    io::AsyncWriteExt,
    net::{TcpStream, UdpSocket},
};
use uuid::Uuid;

use crate::admin_auth::AdminSession;

const DELIVERY_TIMEOUT: Duration = Duration::from_secs(2);

/// Per-output generation counters. Holding an output's lock serializes its
/// deliveries; bumping the generation cancels any pending pulse end, so a new
/// pulse extends the pulse and H/L ends it. This assumes one API instance.
static GENERATIONS: LazyLock<Mutex<HashMap<Uuid, Arc<tokio::sync::Mutex<u64>>>>> =
    LazyLock::new(Default::default);

fn generation_slot(id: Uuid) -> Arc<tokio::sync::Mutex<u64>> {
    GENERATIONS
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .entry(id)
        .or_default()
        .clone()
}

fn state_name(state: GpoState) -> (&'static str, bool) {
    match state {
        GpoState::High => ("high", false),
        GpoState::Low => ("low", false),
        GpoState::Pulse => ("pulsing", true),
    }
}

/// Delivers an admitted GPO command and records the outcome.
pub async fn dispatch(
    store: &PgGpo,
    output_id: Uuid,
    state: GpoState,
    origin: &'static str,
    correlation_id: Uuid,
) -> Result<GpoOutputRecord, GpoError> {
    let slot = generation_slot(output_id);
    let mut generation = slot.lock().await;
    *generation += 1;
    let record = store.get(output_id).await?;
    let action = gpo_action(state);
    let event =
        |outcome: &'static str, code: &'static str, detail: serde_json::Value| SignalEvent {
            origin,
            event_type: "gpo_dispatch",
            gpo_output_id: Some(record.id),
            gpo_output_name: Some(&record.friendly_name),
            action: Some(action),
            outcome,
            code,
            correlation_id,
            detail,
        };
    if !record.enabled {
        store
            .record_event(event("rejected", "gpo_disabled", json!({})))
            .await?;
        return Err(GpoError {
            code: "gpo_disabled",
        });
    }
    let Ok(driver) = serde_json::from_value::<GpoDriver>(record.driver.clone()) else {
        store
            .record_event(event("failed", "gpo_invalid_driver", json!({})))
            .await?;
        return Err(GpoError {
            code: "gpo_invalid_driver",
        });
    };
    let plan = driver.plan(state);
    let target =
        json!({"transport":transport_name(plan.transport),"address":plan.address,"port":plan.port});
    if let Err(code) = send(&plan, &plan.start).await {
        tracing::warn!(output = %record.id, code, "GPO delivery failed");
        store.record_event(event("failed", code, target)).await?;
        return Err(GpoError { code });
    }
    let (name, pulsing) = state_name(state);
    let duration = Duration::from_millis(record.pulse_duration_ms.max(0) as u64);
    let ends_at = pulsing.then(|| Utc::now() + duration);
    store.set_state(record.id, name, ends_at).await?;
    store
        .record_event(event("dispatched", "gpo_dispatched", target))
        .await?;
    if pulsing {
        schedule_pulse_end(
            store.clone(),
            record.id,
            record.friendly_name.clone(),
            plan,
            duration,
            *generation,
            correlation_id,
        );
    }
    drop(generation);
    store.get(output_id).await
}

fn schedule_pulse_end(
    store: PgGpo,
    id: Uuid,
    name: String,
    plan: GpoMessagePlan,
    delay: Duration,
    generation: u64,
    correlation_id: Uuid,
) {
    tokio::spawn(async move {
        tokio::time::sleep(delay).await;
        let slot = generation_slot(id);
        let current = slot.lock().await;
        if *current != generation {
            return;
        }
        let delivered = match &plan.pulse_end {
            Some(bytes) => send(&plan, bytes).await,
            None => Ok(()),
        };
        let (state, outcome, code) = match delivered {
            Ok(()) => ("low", "dispatched", "gpo_pulse_ended"),
            Err(code) => ("unknown", "failed", code),
        };
        let result = async {
            store.set_state(id, state, None).await?;
            store
                .record_event(SignalEvent {
                    origin: "system",
                    event_type: "gpo_dispatch",
                    gpo_output_id: Some(id),
                    gpo_output_name: Some(&name),
                    action: Some("pulse_end"),
                    outcome,
                    code,
                    correlation_id,
                    detail: json!({"transport":transport_name(plan.transport),"address":plan.address,"port":plan.port}),
                })
                .await
        }
        .await;
        if let Err(error) = result {
            tracing::error!(output = %id, code = error.code, "GPO pulse end could not be recorded");
        }
    });
}

/// Finishes pulses that were in flight when the API stopped.
pub async fn recover_pulses(pool: PgPool) {
    let store = PgGpo::new(pool);
    let outputs = match store.pulsing().await {
        Ok(outputs) => outputs,
        Err(error) => {
            tracing::error!(code = error.code, "GPO pulse recovery failed");
            return;
        }
    };
    for output in outputs {
        let slot = generation_slot(output.id);
        let mut generation = slot.lock().await;
        *generation += 1;
        let delay = output
            .pulse_ends_at
            .and_then(|end| (end - Utc::now()).to_std().ok())
            .unwrap_or_default();
        match serde_json::from_value::<GpoDriver>(output.driver.clone()) {
            Ok(driver) => {
                tracing::info!(output = %output.id, "recovering in-flight GPO pulse");
                schedule_pulse_end(
                    store.clone(),
                    output.id,
                    output.friendly_name,
                    driver.plan(GpoState::Pulse),
                    delay,
                    *generation,
                    Uuid::new_v4(),
                );
            }
            Err(_) => {
                if let Err(error) = store.set_state(output.id, "unknown", None).await {
                    tracing::error!(output = %output.id, code = error.code, "GPO pulse recovery failed");
                }
            }
        }
    }
}

const fn transport_name(transport: GpoTransport) -> &'static str {
    match transport {
        GpoTransport::Tcp => "tcp",
        GpoTransport::Udp => "udp",
    }
}

async fn send(plan: &GpoMessagePlan, bytes: &[u8]) -> Result<(), &'static str> {
    let target = SocketAddr::new(plan.address, plan.port);
    let delivery = async {
        match plan.transport {
            GpoTransport::Tcp => {
                let mut stream = TcpStream::connect(target).await?;
                stream.write_all(bytes).await?;
                stream.shutdown().await
            }
            GpoTransport::Udp => {
                let bind: SocketAddr = if target.is_ipv4() {
                    "0.0.0.0:0".parse().expect("valid IPv4 wildcard")
                } else {
                    "[::]:0".parse().expect("valid IPv6 wildcard")
                };
                let socket = UdpSocket::bind(bind).await?;
                socket.send_to(bytes, target).await.map(|_| ())
            }
        }
    };
    match tokio::time::timeout(DELIVERY_TIMEOUT, delivery).await {
        Ok(Ok(())) => Ok(()),
        Ok(Err(_)) => Err("gpo_delivery_failed"),
        Err(_) => Err("gpo_delivery_timeout"),
    }
}

pub(crate) fn admin_routes() -> Router {
    Router::new()
        .route("/api/v1/gpo-outputs", get(list_outputs).post(create_output))
        .route(
            "/api/v1/gpo-outputs/{id}",
            put(update_output).delete(delete_output),
        )
        .route("/api/v1/gpo-outputs/{id}/state", post(set_output_state))
        .route("/api/v1/signal-events", get(list_events))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct GpoOutputRequest {
    friendly_name: String,
    automation_number: Option<String>,
    enabled: bool,
    pulse_duration_ms: u32,
    driver: GpoDriver,
    expected_revision: Option<i64>,
}

impl GpoOutputRequest {
    fn input(&self) -> Result<GpoOutputInput<'_>, GpoApiError> {
        validate_gpo_output(&self.friendly_name, self.pulse_duration_ms, &self.driver)
            .map_err(|error| GpoError { code: error.code() })?;
        let automation_number = match self.automation_number.as_deref().map(str::trim) {
            None | Some("") => None,
            Some(value) => match canonical_automation_number(value) {
                Some(number) if number != "0" && number.len() <= 9 && value.len() <= 100 => {
                    Some(number)
                }
                _ => {
                    return Err(GpoError {
                        code: "gpo_invalid_number",
                    }
                    .into())
                }
            },
        };
        Ok(GpoOutputInput {
            friendly_name: &self.friendly_name,
            automation_number,
            enabled: self.enabled,
            pulse_duration_ms: self.pulse_duration_ms as i32,
            driver: serde_json::to_value(&self.driver).map_err(|_| GpoError {
                code: "gpo_invalid_driver",
            })?,
        })
    }
}

#[derive(Default, Deserialize)]
struct Page {
    #[serde(default)]
    offset: i64,
}

async fn list_outputs(
    Extension(pool): Extension<PgPool>,
    Query(page): Query<Page>,
) -> Result<Response, GpoApiError> {
    if page.offset < 0 {
        return Err(GpoError {
            code: "gpo_invalid_page",
        }
        .into());
    }
    Ok((
        [(header::CACHE_CONTROL, "no-store")],
        Json(json!({"items":PgGpo::new(pool).list(page.offset).await?})),
    )
        .into_response())
}

async fn create_output(
    Extension(pool): Extension<PgPool>,
    Extension(session): Extension<AdminSession>,
    Json(request): Json<GpoOutputRequest>,
) -> Result<Response, GpoApiError> {
    if request.expected_revision.is_some() {
        return Err(GpoError {
            code: "gpo_invalid_request",
        }
        .into());
    }
    let record = PgGpo::new(pool)
        .create(request.input()?, session.user_id)
        .await?;
    Ok((StatusCode::CREATED, Json(record)).into_response())
}

async fn update_output(
    Path(id): Path<Uuid>,
    Extension(pool): Extension<PgPool>,
    Extension(session): Extension<AdminSession>,
    Json(request): Json<GpoOutputRequest>,
) -> Result<Response, GpoApiError> {
    let expected = request.expected_revision.ok_or(GpoError {
        code: "gpo_invalid_request",
    })?;
    let record = PgGpo::new(pool)
        .update(id, expected, request.input()?, session.user_id)
        .await?;
    Ok(Json(record).into_response())
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct DeleteQuery {
    expected_revision: i64,
}

async fn delete_output(
    Path(id): Path<Uuid>,
    Extension(pool): Extension<PgPool>,
    Extension(session): Extension<AdminSession>,
    Query(query): Query<DeleteQuery>,
) -> Result<Response, GpoApiError> {
    let slot = generation_slot(id);
    let mut generation = slot.lock().await;
    PgGpo::new(pool)
        .delete(id, query.expected_revision, session.user_id)
        .await?;
    *generation += 1;
    Ok(Json(json!({"deleted":true})).into_response())
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
enum StateRequestValue {
    High,
    Low,
    Pulse,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct StateRequest {
    state: StateRequestValue,
}

async fn set_output_state(
    Path(id): Path<Uuid>,
    Extension(pool): Extension<PgPool>,
    Extension(session): Extension<AdminSession>,
    Json(request): Json<StateRequest>,
) -> Result<Response, GpoApiError> {
    let state = match request.state {
        StateRequestValue::High => GpoState::High,
        StateRequestValue::Low => GpoState::Low,
        StateRequestValue::Pulse => GpoState::Pulse,
    };
    let store = PgGpo::new(pool);
    let record = store.get(id).await?;
    let correlation_id = Uuid::new_v4();
    store
        .record_event(SignalEvent {
            origin: "admin",
            event_type: "gpo_command",
            gpo_output_id: Some(record.id),
            gpo_output_name: Some(&record.friendly_name),
            action: Some(gpo_action(state)),
            outcome: "accepted",
            code: "gpo_accepted",
            correlation_id,
            detail: json!({"ownerAdminId":session.user_id}),
        })
        .await?;
    Ok(Json(dispatch(&store, id, state, "admin", correlation_id).await?).into_response())
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct EventQuery {
    gpo_output_id: Option<Uuid>,
    limit: Option<i64>,
}

async fn list_events(
    Extension(pool): Extension<PgPool>,
    Query(query): Query<EventQuery>,
) -> Result<Response, GpoApiError> {
    let limit = query.limit.unwrap_or(100);
    if !(1..=500).contains(&limit) {
        return Err(GpoError {
            code: "gpo_invalid_page",
        }
        .into());
    }
    Ok((
        [(header::CACHE_CONTROL, "no-store")],
        Json(json!({"items":PgGpo::new(pool).events(query.gpo_output_id, limit).await?})),
    )
        .into_response())
}

struct GpoApiError(GpoError);

impl From<GpoError> for GpoApiError {
    fn from(error: GpoError) -> Self {
        Self(error)
    }
}

impl IntoResponse for GpoApiError {
    fn into_response(self) -> Response {
        let code = self.0.code;
        let (status, title) = match code {
            "gpo_invalid_name" => (StatusCode::UNPROCESSABLE_ENTITY, "GPO names must be 1-100 characters without control characters or single quotes"),
            "gpo_invalid_pulse_duration" => (StatusCode::UNPROCESSABLE_ENTITY, "Pulse duration must be 10-60000 ms"),
            "gpo_invalid_address" => (StatusCode::UNPROCESSABLE_ENTITY, "Enter a specific IP address; TCP cannot use multicast"),
            "gpo_invalid_port" => (StatusCode::UNPROCESSABLE_ENTITY, "Port must be 1-65535"),
            "gpo_invalid_message" => (StatusCode::UNPROCESSABLE_ENTITY, "Messages must be 1-1024 bytes without control characters; use the line ending setting for CR/LF"),
            "gpo_invalid_number" => (StatusCode::UNPROCESSABLE_ENTITY, "GPO numbers must be 1-999999999"),
            "gpo_invalid_page" | "gpo_invalid_request" | "gpo_invalid_driver" => (StatusCode::UNPROCESSABLE_ENTITY, "Invalid GPO request"),
            "gpo_not_found" => (StatusCode::NOT_FOUND, "GPO output not found"),
            "gpo_name_in_use" => (StatusCode::CONFLICT, "That name is already used by another GPO output"),
            "gpo_number_in_use" => (StatusCode::CONFLICT, "That number is already used by another GPO output"),
            "gpo_revision_conflict" => (StatusCode::CONFLICT, "The GPO output changed; refresh before saving again"),
            "gpo_disabled" => (StatusCode::CONFLICT, "The GPO output is disabled"),
            "gpo_delivery_failed" | "gpo_delivery_timeout" => (StatusCode::BAD_GATEWAY, "The GPO message could not be delivered"),
            _ => (StatusCode::SERVICE_UNAVAILABLE, "GPO request failed"),
        };
        (
            status,
            Json(
                json!({"type":"about:blank","title":title,"status":status.as_u16(),"arcCode":code}),
            ),
        )
            .into_response()
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    use std::{env, net::IpAddr};

    use arc_infrastructure::postgres::{connect_postgres, migrate};
    use axum::{
        body::{to_bytes, Body},
        http::Request,
    };
    use sha2::{Digest, Sha256};
    use tokio::{
        io::AsyncReadExt,
        net::{TcpListener, UdpSocket},
    };
    use tower::ServiceExt;

    use crate::automation::AutomationConfig;

    fn plan(transport: GpoTransport, address: SocketAddr) -> GpoMessagePlan {
        GpoMessagePlan {
            transport,
            address: address.ip(),
            port: address.port(),
            start: b"ON\r\n".to_vec(),
            pulse_end: None,
        }
    }

    async fn accept_message(listener: &TcpListener) -> Vec<u8> {
        let (mut stream, _) = tokio::time::timeout(Duration::from_secs(3), listener.accept())
            .await
            .expect("GPO TCP message arrives")
            .unwrap();
        let mut bytes = Vec::new();
        stream.read_to_end(&mut bytes).await.unwrap();
        bytes
    }

    #[tokio::test]
    async fn sends_one_message_per_tcp_connection_and_udp_datagram() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let tcp = plan(GpoTransport::Tcp, listener.local_addr().unwrap());
        let (sent, received) = tokio::join!(send(&tcp, &tcp.start), accept_message(&listener));
        assert_eq!(sent, Ok(()));
        assert_eq!(received, b"ON\r\n");

        let socket = UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let udp = plan(GpoTransport::Udp, socket.local_addr().unwrap());
        assert_eq!(send(&udp, b"PULSE").await, Ok(()));
        let mut bytes = [0; 64];
        let size = socket.recv(&mut bytes).await.unwrap();
        assert_eq!(&bytes[..size], b"PULSE");

        let closed = TcpListener::bind("127.0.0.1:0")
            .await
            .unwrap()
            .local_addr()
            .unwrap();
        assert_eq!(
            send(&plan(GpoTransport::Tcp, closed), b"ON").await,
            Err("gpo_delivery_failed")
        );
    }

    async fn api(
        app: &Router,
        method: &str,
        path: &str,
        session: &str,
        body: serde_json::Value,
    ) -> (StatusCode, serde_json::Value) {
        let response = app
            .clone()
            .oneshot(
                Request::builder()
                    .method(method)
                    .uri(path)
                    .header("content-type", "application/json")
                    .header("cookie", format!("arc_admin_session={session}"))
                    .header("x-arc-csrf-token", "synthetic-csrf")
                    .body(Body::from(body.to_string()))
                    .unwrap(),
            )
            .await
            .unwrap();
        let status = response.status();
        let bytes = to_bytes(response.into_body(), 262_144).await.unwrap();
        let value = if bytes.is_empty() {
            serde_json::Value::Null
        } else {
            serde_json::from_slice(&bytes).unwrap()
        };
        (status, value)
    }

    async fn command(address: SocketAddr, message: &str) {
        let mut stream = TcpStream::connect(address).await.unwrap();
        stream.write_all(message.as_bytes()).await.unwrap();
        stream.shutdown().await.unwrap();
        let mut response = Vec::new();
        tokio::time::timeout(Duration::from_secs(5), stream.read_to_end(&mut response))
            .await
            .unwrap()
            .unwrap();
    }

    #[tokio::test]
    #[ignore = "requires isolated PostgreSQL; set DATABASE_URL"]
    async fn admin_and_tcp_automation_drive_gpo_messages_pulses_and_event_log() {
        let pool = connect_postgres(&env::var("DATABASE_URL").unwrap())
            .await
            .unwrap();
        migrate(&pool).await.unwrap();
        sqlx::query("TRUNCATE TABLE gpo_outputs, signal_events CASCADE")
            .execute(&pool)
            .await
            .unwrap();
        let owner = Uuid::new_v4();
        let session = crate::admin_auth::random_token();
        sqlx::query("INSERT INTO arc_admin_users (id, username, password_hash) VALUES ($1, $2, 'unused-test-only')")
            .bind(owner).bind(format!("gpo-test-{owner}")).execute(&pool).await.unwrap();
        sqlx::query("INSERT INTO arc_admin_sessions (id, user_id, session_token_hash, csrf_token, expires_at) VALUES ($1, $2, $3, 'synthetic-csrf', clock_timestamp() + interval '1 hour')")
            .bind(Uuid::new_v4()).bind(owner).bind(Sha256::digest(session.as_bytes()).to_vec()).execute(&pool).await.unwrap();
        let app = crate::router_with_database_and_admin_auth(
            pool.clone(),
            crate::AdminAuth::for_test(pool.clone()),
        );

        let device = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let device_port = device.local_addr().unwrap().port();
        let name = format!("Break {owner}");
        let (status, created) = api(
            &app,
            "POST",
            "/api/v1/gpo-outputs",
            &session,
            json!({
                "friendlyName": name, "enabled": true, "pulseDurationMs": 300,
                "driver": {"kind":"tcp_message","address":"127.0.0.1","port":device_port,
                    "highMessage":"GPO 1 ON","lowMessage":"GPO 1 OFF","lineEnding":"crlf"}
            }),
        )
        .await;
        assert_eq!(status, StatusCode::CREATED, "{created}");
        let number = created["automationNumber"].as_str().unwrap().to_owned();
        let (status, duplicate) = api(
            &app,
            "POST",
            "/api/v1/gpo-outputs",
            &session,
            json!({
                "friendlyName": name.to_uppercase(), "enabled": true, "pulseDurationMs": 300,
                "driver": created["driver"]
            }),
        )
        .await;
        assert_eq!(
            (status, duplicate["arcCode"].as_str()),
            (StatusCode::CONFLICT, Some("gpo_name_in_use"))
        );

        let udp_device = UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let (status, udp_output) = api(&app, "POST", "/api/v1/gpo-outputs", &session, json!({
            "friendlyName": format!("Udp {owner}"), "automationNumber": "0042", "enabled": true,
            "pulseDurationMs": 100,
            "driver": {"kind":"udp_message","address":"127.0.0.1","port":udp_device.local_addr().unwrap().port(),
                "highMessage":"H","lowMessage":"L","pulseMessage":"P"}
        })).await;
        assert_eq!(status, StatusCode::CREATED, "{udp_output}");
        assert_eq!(udp_output["automationNumber"], "42");

        let (status, key) = api(
            &app,
            "POST",
            "/api/v1/automation/keys",
            &session,
            json!({
                "name": "gpo key", "description": "", "allowedIps": ["127.0.0.1"],
                "scopes": ["gpo.write"], "expiresAt": Utc::now() + chrono::Duration::hours(1)
            }),
        )
        .await;
        assert_eq!(status, StatusCode::CREATED, "{key}");
        let key = key["key"].as_str().unwrap().to_owned();

        let automation = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let automation_address = automation.local_addr().unwrap();
        let config = AutomationConfig {
            bind_address: automation_address,
            allow_plaintext_private_network: true,
            allowed_source_ips: vec![IpAddr::from([127, 0, 0, 1])],
            max_message_bytes: 4096,
            read_timeout_ms: 2000,
            max_connections: 8,
            commands_per_minute: 600,
        };
        let server = tokio::spawn(crate::automation::serve(automation, config, pool.clone()));

        let high = format!("API:{key} GPO:'{name}' STATE:H");
        let (_, received) =
            tokio::join!(command(automation_address, &high), accept_message(&device));
        assert_eq!(received, b"GPO 1 ON\r\n");
        assert_eq!(
            PgGpo::new(pool.clone())
                .get(created["id"].as_str().unwrap().parse().unwrap())
                .await
                .unwrap()
                .state,
            "high"
        );

        let padded_pulse = format!("API:{key} GPO:{number:0>3} STATE:P");
        let (_, received) = tokio::join!(
            command(automation_address, &padded_pulse),
            accept_message(&device)
        );
        assert_eq!(received, b"GPO 1 ON\r\n");
        tokio::time::sleep(Duration::from_millis(150)).await;
        let pulse = format!("API:{key} GPO:{number} STATE:P");
        let (_, received) =
            tokio::join!(command(automation_address, &pulse), accept_message(&device));
        assert_eq!(received, b"GPO 1 ON\r\n");
        let started = tokio::time::Instant::now();
        assert_eq!(accept_message(&device).await, b"GPO 1 OFF\r\n");
        assert!(
            started.elapsed() >= Duration::from_millis(250),
            "retrigger extends the pulse"
        );

        command(automation_address, &format!("API:{key} GPO:42 STATE:P")).await;
        let mut bytes = [0; 64];
        let size = udp_device.recv(&mut bytes).await.unwrap();
        assert_eq!(&bytes[..size], b"P");

        command(automation_address, &format!("API:{key} SRC:1:DST:1")).await;
        command(automation_address, &format!("API:{key} GPO:999 STATE:H")).await;
        let (status, high) = api(
            &app,
            "POST",
            &format!(
                "/api/v1/gpo-outputs/{}/state",
                udp_output["id"].as_str().unwrap()
            ),
            &session,
            json!({"state":"high"}),
        )
        .await;
        assert_eq!(
            (status, high["state"].as_str()),
            (StatusCode::OK, Some("high"))
        );
        let size = udp_device.recv(&mut bytes).await.unwrap();
        assert_eq!(&bytes[..size], b"H");

        tokio::time::sleep(Duration::from_millis(200)).await;
        let (_, events) = api(
            &app,
            "GET",
            "/api/v1/signal-events?limit=50",
            &session,
            serde_json::Value::Null,
        )
        .await;
        let summary: Vec<String> = events["items"]
            .as_array()
            .unwrap()
            .iter()
            .rev()
            .map(|event| {
                format!(
                    "{}:{}:{}:{}",
                    event["origin"].as_str().unwrap(),
                    event["action"].as_str().unwrap_or("-"),
                    event["outcome"].as_str().unwrap(),
                    event["code"].as_str().unwrap()
                )
            })
            .collect();
        assert!(
            summary.contains(&"system:pulse_end:dispatched:gpo_pulse_ended".to_owned()),
            "{summary:?}"
        );
        assert!(
            summary.contains(&"automation:high:rejected:automation_resource_not_found".to_owned()),
            "{summary:?}"
        );
        assert!(
            summary.contains(&"admin:high:dispatched:gpo_dispatched".to_owned()),
            "{summary:?}"
        );
        let audits: Vec<String> = sqlx::query_scalar(
            "SELECT code FROM automation_command_audits ORDER BY created_at DESC LIMIT 2",
        )
        .fetch_all(&pool)
        .await
        .unwrap();
        assert_eq!(
            audits,
            ["automation_resource_not_found", "automation_scope_denied"]
        );

        let id = created["id"].as_str().unwrap();
        let (status, deleted) = api(
            &app,
            "DELETE",
            &format!("/api/v1/gpo-outputs/{id}?expectedRevision=1"),
            &session,
            serde_json::Value::Null,
        )
        .await;
        assert_eq!(
            (status, deleted["deleted"].as_bool()),
            (StatusCode::OK, Some(true))
        );
        server.abort();
    }
}
