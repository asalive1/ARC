use std::net::IpAddr;

use arc_domain::automation::{AutomationAction, AutomationCommand, AutomationSelector, GpoState};
use chrono::{DateTime, Utc};
use serde::Serialize;
use serde_json::{json, Value};
use sqlx::{Acquire, FromRow, PgPool, Postgres, Transaction};
use uuid::Uuid;

use crate::gpo::{insert_event, resolve_gpo, SignalEvent};
use crate::routes::{lock_destination, DesiredRouteChange, PgRoutes, RouteAction, RouteWriteError};

pub const ROUTES_WRITE_SCOPE: &str = "routes.write";
pub const GPO_WRITE_SCOPE: &str = "gpo.write";

/// What an accepted automation command committed. GPO delivery happens after
/// commit so a slow device cannot hold database locks.
#[derive(Clone, Copy, Debug)]
pub enum AutomationAdmission {
    Route { operation_id: Uuid },
    Gpo { output_id: Uuid, state: GpoState },
}

#[derive(Clone, Copy, Debug)]
pub struct AutomationError {
    pub code: &'static str,
}

impl From<sqlx::Error> for AutomationError {
    fn from(error: sqlx::Error) -> Self {
        tracing::error!(%error, "automation database operation failed");
        Self {
            code: "automation_unavailable",
        }
    }
}

impl From<RouteWriteError> for AutomationError {
    fn from(error: RouteWriteError) -> Self {
        let code = match error {
            RouteWriteError::DestinationBusy => "destination_busy",
            RouteWriteError::SourceNotValidated => "source_not_validated",
            RouteWriteError::DestinationNotValidated => "destination_not_validated",
            RouteWriteError::SourceNotFound => "source_not_found",
            RouteWriteError::DestinationNotFound => "destination_not_found",
            RouteWriteError::RouteNotFound => "route_not_found",
            RouteWriteError::InvalidMediaProfile(_) => "incompatible_media",
            RouteWriteError::Database(error) => return error.into(),
            other => {
                tracing::error!(?other, "automation route admission failed");
                "automation_route_rejected"
            }
        };
        Self { code }
    }
}

#[derive(FromRow, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AutomationKeyRecord {
    pub id: Uuid,
    pub name: String,
    pub description: String,
    pub owner_admin_id: Uuid,
    pub scopes: Value,
    pub allowed_ips: Vec<String>,
    pub created_at: DateTime<Utc>,
    pub expires_at: Option<DateTime<Utc>>,
    pub revoked_at: Option<DateTime<Utc>>,
    pub last_used_at: Option<DateTime<Utc>>,
}

#[derive(FromRow, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AutomationAuditRecord {
    pub id: Uuid,
    pub key_id: Option<Uuid>,
    pub peer_ip: String,
    pub outcome: String,
    pub code: String,
    pub route_operation_id: Option<Uuid>,
    pub gpo_output_id: Option<Uuid>,
    pub created_at: DateTime<Utc>,
}

#[derive(FromRow, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AutomationEndpoint {
    pub id: Uuid,
    pub resource_type: String,
    pub friendly_name: String,
    pub automation_number: Option<String>,
}

#[derive(Clone)]
pub struct PgAutomation {
    pool: PgPool,
}

impl PgAutomation {
    pub fn new(pool: PgPool) -> Self {
        Self { pool }
    }

    pub async fn create_key(
        &self,
        owner_admin_id: Uuid,
        name: &str,
        description: &str,
        allowed_ips: Vec<String>,
        scopes: &[&str],
        expires_at: DateTime<Utc>,
        key_hash: &str,
    ) -> Result<AutomationKeyRecord, AutomationError> {
        let id = Uuid::new_v4();
        let principal = Uuid::new_v4();
        let mut tx = self.pool.begin().await?;
        sqlx::query("INSERT INTO principals (id, subject, status) VALUES ($1, $2, 'active')")
            .bind(principal)
            .bind(format!("automation:{id}"))
            .execute(&mut *tx)
            .await?;
        sqlx::query("INSERT INTO api_keys (id, principal_id, key_hash, scopes, expires_at) VALUES ($1, $2, $3, $4, $5)")
            .bind(id).bind(principal).bind(key_hash).bind(json!(scopes)).bind(expires_at).execute(&mut *tx).await?;
        sqlx::query("INSERT INTO automation_api_keys (key_id, name, description, owner_admin_id, allowed_ips) VALUES ($1, $2, $3, $4, $5)")
            .bind(id).bind(name).bind(description).bind(owner_admin_id).bind(allowed_ips).execute(&mut *tx).await?;
        sqlx::query("INSERT INTO audit_records (id, principal_id, action, resource_type, resource_id, safe_diff) VALUES ($1, $2, 'automation_key_created', 'api_key', $3, $4)")
            .bind(Uuid::new_v4()).bind(principal).bind(id)
            .bind(json!({"ownerAdminId":owner_admin_id,"scopes":scopes}))
            .execute(&mut *tx).await?;
        tx.commit().await?;
        self.get_key(id).await?.ok_or(AutomationError {
            code: "automation_unavailable",
        })
    }

    pub async fn get_key(&self, id: Uuid) -> Result<Option<AutomationKeyRecord>, AutomationError> {
        Ok(sqlx::query_as(
            "SELECT k.id, m.name, m.description, m.owner_admin_id, k.scopes, m.allowed_ips, \
             k.created_at, k.expires_at, k.revoked_at, m.last_used_at \
             FROM api_keys k JOIN automation_api_keys m ON m.key_id = k.id WHERE k.id = $1",
        )
        .bind(id)
        .fetch_optional(&self.pool)
        .await?)
    }

    pub async fn list_keys(
        &self,
        offset: i64,
    ) -> Result<Vec<AutomationKeyRecord>, AutomationError> {
        Ok(sqlx::query_as(
            "SELECT k.id, m.name, m.description, m.owner_admin_id, k.scopes, m.allowed_ips, \
             k.created_at, k.expires_at, k.revoked_at, m.last_used_at \
             FROM api_keys k JOIN automation_api_keys m ON m.key_id = k.id \
             ORDER BY k.created_at DESC, k.id LIMIT 100 OFFSET $1",
        )
        .bind(offset)
        .fetch_all(&self.pool)
        .await?)
    }

    pub async fn revoke_key(&self, id: Uuid, admin: Uuid) -> Result<(), AutomationError> {
        let mut tx = self.pool.begin().await?;
        let principal: Option<Uuid> = sqlx::query_scalar(
            "UPDATE api_keys k SET revoked_at = COALESCE(k.revoked_at, clock_timestamp()) \
             FROM automation_api_keys m WHERE m.key_id = k.id AND k.id = $1 RETURNING k.principal_id",
        ).bind(id).fetch_optional(&mut *tx).await?;
        let principal = principal.ok_or(AutomationError {
            code: "automation_key_not_found",
        })?;
        sqlx::query("INSERT INTO audit_records (id, principal_id, action, resource_type, resource_id, safe_diff) VALUES ($1, $2, 'automation_key_revoked', 'api_key', $3, $4)")
            .bind(Uuid::new_v4()).bind(principal).bind(id).bind(json!({"ownerAdminId":admin}))
            .execute(&mut *tx).await?;
        tx.commit().await?;
        Ok(())
    }

    pub async fn audits(&self, offset: i64) -> Result<Vec<AutomationAuditRecord>, AutomationError> {
        Ok(sqlx::query_as(
            "SELECT id, key_id, peer_ip, outcome, code, route_operation_id, gpo_output_id, created_at \
             FROM automation_command_audits ORDER BY created_at DESC, id LIMIT 100 OFFSET $1",
        )
        .bind(offset)
        .fetch_all(&self.pool)
        .await?)
    }

    pub async fn endpoints(&self, offset: i64) -> Result<Vec<AutomationEndpoint>, AutomationError> {
        Ok(sqlx::query_as(
            "SELECT id, 'source'::text AS resource_type, friendly_name, automation_number FROM sources \
             UNION ALL SELECT id, 'destination'::text, friendly_name, automation_number FROM destinations \
             ORDER BY resource_type, friendly_name, id LIMIT 100 OFFSET $1",
        ).bind(offset).fetch_all(&self.pool).await?)
    }

    pub async fn set_number(
        &self,
        id: Uuid,
        source: bool,
        expected: Option<&str>,
        number: Option<&str>,
        admin: Uuid,
    ) -> Result<AutomationEndpoint, AutomationError> {
        let mut tx = self.pool.begin().await?;
        let namespace = if source {
            "arc-automation-source-numbers"
        } else {
            "arc-automation-destination-numbers"
        };
        sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended($1, 0))")
            .bind(namespace)
            .execute(&mut *tx)
            .await?;
        let select = if source {
            "SELECT id, 'source'::text AS resource_type, friendly_name, automation_number FROM sources WHERE id = $1 FOR UPDATE"
        } else {
            "SELECT id, 'destination'::text AS resource_type, friendly_name, automation_number FROM destinations WHERE id = $1 FOR UPDATE"
        };
        let mut endpoint: AutomationEndpoint = sqlx::query_as(select)
            .bind(id)
            .fetch_optional(&mut *tx)
            .await?
            .ok_or(AutomationError {
                code: "automation_resource_not_found",
            })?;
        if endpoint.automation_number.as_deref() != expected {
            return Err(AutomationError {
                code: "automation_number_conflict",
            });
        }
        if let Some(number) = number {
            let duplicate = if source {
                "SELECT EXISTS(SELECT 1 FROM sources WHERE id <> $1 AND automation_number ~ '^[0-9]+$' AND COALESCE(NULLIF(ltrim(automation_number, '0'), ''), '0') = $2)"
            } else {
                "SELECT EXISTS(SELECT 1 FROM destinations WHERE id <> $1 AND automation_number ~ '^[0-9]+$' AND COALESCE(NULLIF(ltrim(automation_number, '0'), ''), '0') = $2)"
            };
            if sqlx::query_scalar::<_, bool>(duplicate)
                .bind(id)
                .bind(number)
                .fetch_one(&mut *tx)
                .await?
            {
                return Err(AutomationError {
                    code: "automation_number_in_use",
                });
            }
        }
        let update = if source {
            "UPDATE sources SET automation_number = $2 WHERE id = $1"
        } else {
            "UPDATE destinations SET automation_number = $2 WHERE id = $1"
        };
        sqlx::query(update)
            .bind(id)
            .bind(number)
            .execute(&mut *tx)
            .await?;
        sqlx::query("INSERT INTO audit_records (id, action, resource_type, resource_id, safe_diff) VALUES ($1, 'automation_number_changed', $2, $3, $4)")
            .bind(Uuid::new_v4()).bind(&endpoint.resource_type).bind(id)
            .bind(json!({"ownerAdminId":admin,"previousAutomationNumber":expected,"automationNumber":number}))
            .execute(&mut *tx).await?;
        tx.commit().await?;
        endpoint.automation_number = number.map(str::to_owned);
        Ok(endpoint)
    }

    pub async fn reject(
        &self,
        request_id: Uuid,
        peer: IpAddr,
        code: &'static str,
    ) -> Result<(), AutomationError> {
        let mut tx = self.pool.begin().await?;
        audit(
            &mut tx,
            request_id,
            None,
            peer,
            Err(AutomationError { code }),
        )
        .await?;
        tx.commit().await?;
        Ok(())
    }

    pub async fn execute(
        &self,
        request_id: Uuid,
        peer: IpAddr,
        key_hash: &str,
        command: &AutomationCommand<'_>,
        commands_per_minute: i32,
    ) -> Result<AutomationAdmission, AutomationError> {
        let mut tx = self.pool.begin().await?;
        sqlx::query("SET LOCAL lock_timeout = '5s'")
            .execute(&mut *tx)
            .await?;
        sqlx::query("SET LOCAL statement_timeout = '10s'")
            .execute(&mut *tx)
            .await?;
        let identity: Option<(Uuid, bool, bool, bool)> = sqlx::query_as(
            "SELECT k.id, (k.revoked_at IS NULL AND k.expires_at > clock_timestamp() AND p.status = 'active'), \
             ($2 = ANY(m.allowed_ips)), (k.scopes ? $3) \
             FROM api_keys k JOIN automation_api_keys m ON m.key_id = k.id \
             JOIN principals p ON p.id = k.principal_id WHERE k.key_hash = $1 FOR UPDATE OF k, m, p",
        )
        .bind(key_hash)
        .bind(peer.to_canonical().to_string())
        .bind(match command.action {
            AutomationAction::Gpo { .. } => GPO_WRITE_SCOPE,
            _ => ROUTES_WRITE_SCOPE,
        })
        .fetch_optional(&mut *tx)
        .await?;
        let key_id = identity.map(|identity| identity.0);
        let rejection = match identity {
            None | Some((_, false, _, _)) => Some("automation_authentication_failed"),
            Some((_, _, false, _)) => Some("automation_ip_denied"),
            Some((_, _, _, false)) => Some("automation_scope_denied"),
            _ => None,
        };
        if let Some(code) = rejection {
            let error = AutomationError { code };
            audit(&mut tx, request_id, key_id, peer, Err(error)).await?;
            tx.commit().await?;
            return Err(error);
        }
        let key_id = key_id.ok_or(AutomationError {
            code: "automation_authentication_failed",
        })?;
        let allowed: bool = sqlx::query_scalar(
            "UPDATE automation_api_keys SET \
             window_count = CASE WHEN window_started_at <= clock_timestamp() - interval '1 minute' THEN 1 ELSE LEAST(window_count, $2) + 1 END, \
             window_started_at = CASE WHEN window_started_at <= clock_timestamp() - interval '1 minute' THEN clock_timestamp() ELSE window_started_at END, \
             last_used_at = clock_timestamp() WHERE key_id = $1 RETURNING window_count <= $2",
        ).bind(key_id).bind(commands_per_minute).fetch_one(&mut *tx).await?;
        let result = if !allowed {
            Err(AutomationError {
                code: "automation_rate_limited",
            })
        } else {
            let mut work = tx.begin().await?;
            let result = match command.action {
                AutomationAction::Gpo { output, state } => {
                    admit_gpo(&mut work, request_id, output, state).await
                }
                action => admit_route(&mut work, request_id, action)
                    .await
                    .map(|operation_id| AutomationAdmission::Route { operation_id }),
            };
            if result.is_ok() {
                work.commit().await?;
            } else {
                work.rollback().await?;
            }
            result
        };
        if let (AutomationAction::Gpo { state, .. }, Err(error)) = (command.action, result) {
            insert_event(
                &mut *tx,
                SignalEvent {
                    origin: "automation",
                    event_type: "gpo_command",
                    gpo_output_id: None,
                    gpo_output_name: None,
                    action: Some(gpo_action(state)),
                    outcome: "rejected",
                    code: error.code,
                    correlation_id: request_id,
                    detail: json!({"peerIp":peer.to_canonical().to_string()}),
                },
            )
            .await?;
        }
        audit(&mut tx, request_id, Some(key_id), peer, result).await?;
        tx.commit().await?;
        result
    }
}

async fn audit(
    tx: &mut Transaction<'_, Postgres>,
    id: Uuid,
    key_id: Option<Uuid>,
    peer: IpAddr,
    result: Result<AutomationAdmission, AutomationError>,
) -> Result<(), sqlx::Error> {
    let (code, operation, gpo) = match result {
        Ok(AutomationAdmission::Route { operation_id }) => ("route_accepted", Some(operation_id), None),
        Ok(AutomationAdmission::Gpo { output_id, .. }) => ("gpo_accepted", None, Some(output_id)),
        Err(error) => (error.code, None, None),
    };
    sqlx::query("INSERT INTO automation_command_audits (id, key_id, peer_ip, outcome, code, route_operation_id, gpo_output_id) VALUES ($1, $2, $3, $4, $5, $6, $7)")
        .bind(id).bind(key_id).bind(peer.to_canonical().to_string())
        .bind(if result.is_ok() { "accepted" } else { "rejected" })
        .bind(code).bind(operation).bind(gpo).execute(&mut **tx).await?;
    Ok(())
}

pub const fn gpo_action(state: GpoState) -> &'static str {
    match state {
        GpoState::High => "high",
        GpoState::Low => "low",
        GpoState::Pulse => "pulse",
    }
}

async fn admit_gpo(
    tx: &mut Transaction<'_, Postgres>,
    request_id: Uuid,
    selector: AutomationSelector<'_>,
    state: GpoState,
) -> Result<AutomationAdmission, AutomationError> {
    let output = resolve_gpo(tx, selector).await?.ok_or(AutomationError {
        code: "automation_resource_not_found",
    })?;
    if !output.enabled {
        return Err(AutomationError {
            code: "gpo_disabled",
        });
    }
    insert_event(
        &mut **tx,
        SignalEvent {
            origin: "automation",
            event_type: "gpo_command",
            gpo_output_id: Some(output.id),
            gpo_output_name: Some(&output.friendly_name),
            action: Some(gpo_action(state)),
            outcome: "accepted",
            code: "gpo_accepted",
            correlation_id: request_id,
            detail: json!({}),
        },
    )
    .await?;
    Ok(AutomationAdmission::Gpo {
        output_id: output.id,
        state,
    })
}

async fn admit_route(
    tx: &mut Transaction<'_, Postgres>,
    request_id: Uuid,
    action: AutomationAction<'_>,
) -> Result<Uuid, AutomationError> {
    let (source, destination) = match action {
        AutomationAction::Route {
            source,
            destination,
        } => (Some(source), destination),
        AutomationAction::Unroute { destination } => (None, destination),
        AutomationAction::Gpo { .. } => {
            return Err(AutomationError {
                code: "automation_invalid_command",
            })
        }
    };
    let source_id = match source {
        Some(source) => Some(resolve(tx, source, true).await?),
        None => None,
    };
    let destination_id = resolve(tx, destination, false).await?;
    lock_destination(tx, destination_id).await?;
    let revision: i64 = sqlx::query_scalar(
        "SELECT COALESCE(MAX(route_revision), 0) FROM route_instances WHERE destination_id = $1",
    )
    .bind(destination_id)
    .fetch_one(&mut **tx)
    .await?;
    let operation = if let Some(source_id) = source_id {
        PgRoutes::admit_batch_in_transaction(
            tx,
            request_id,
            vec![DesiredRouteChange {
                source_id,
                destination_id,
                expected_route_revision: revision,
                confirm_replace: true,
                action: RouteAction::Start,
            }],
            None,
        )
        .await?
    } else {
        PgRoutes::admit_unroute_in_transaction(tx, request_id, destination_id, revision).await?
    };
    Ok(operation.operation_id)
}

async fn resolve(
    tx: &mut Transaction<'_, Postgres>,
    selector: AutomationSelector<'_>,
    source: bool,
) -> Result<Uuid, AutomationError> {
    let (value, query) = match (source, selector) {
        (true, AutomationSelector::Name(value)) => (value, "SELECT id FROM sources WHERE lower(friendly_name) = lower($1) ORDER BY id LIMIT 2"),
        (false, AutomationSelector::Name(value)) => (value, "SELECT id FROM destinations WHERE lower(friendly_name) = lower($1) ORDER BY id LIMIT 2"),
        (true, AutomationSelector::Number(value)) => (value, "SELECT id FROM sources WHERE automation_number ~ '^[0-9]+$' AND COALESCE(NULLIF(ltrim(automation_number, '0'), ''), '0') = $1 ORDER BY id LIMIT 2"),
        (false, AutomationSelector::Number(value)) => (value, "SELECT id FROM destinations WHERE automation_number ~ '^[0-9]+$' AND COALESCE(NULLIF(ltrim(automation_number, '0'), ''), '0') = $1 ORDER BY id LIMIT 2"),
    };
    let ids: Vec<Uuid> = sqlx::query_scalar(query)
        .bind(value)
        .fetch_all(&mut **tx)
        .await?;
    match ids.as_slice() {
        [id] => Ok(*id),
        [] => Err(AutomationError {
            code: "automation_resource_not_found",
        }),
        _ => Err(AutomationError {
            code: "automation_resource_ambiguous",
        }),
    }
}
