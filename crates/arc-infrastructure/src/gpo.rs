use arc_domain::automation::AutomationSelector;
use chrono::{DateTime, Utc};
use serde::Serialize;
use serde_json::{json, Value};
use sqlx::{FromRow, PgPool, Postgres, Transaction};
use uuid::Uuid;

const GPO_NUMBER_LOCK: &str = "arc-automation-gpo-numbers";
const OUTPUT_COLUMNS: &str =
    "id, friendly_name, automation_number, enabled, pulse_duration_ms, driver, \
     revision, state, state_changed_at, pulse_ends_at, created_at, updated_at";

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct GpoError {
    pub code: &'static str,
}

impl From<sqlx::Error> for GpoError {
    fn from(error: sqlx::Error) -> Self {
        if let Some(constraint) = error
            .as_database_error()
            .and_then(|error| error.constraint())
        {
            match constraint {
                "gpo_outputs_friendly_name_unique" => {
                    return Self {
                        code: "gpo_name_in_use",
                    }
                }
                "gpo_outputs_automation_number_unique" => {
                    return Self {
                        code: "gpo_number_in_use",
                    }
                }
                _ => {}
            }
        }
        tracing::error!(%error, "GPO database operation failed");
        Self {
            code: "gpo_unavailable",
        }
    }
}

#[derive(Clone, Debug, FromRow, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GpoOutputRecord {
    pub id: Uuid,
    pub friendly_name: String,
    pub automation_number: String,
    pub enabled: bool,
    pub pulse_duration_ms: i32,
    pub driver: Value,
    pub revision: i64,
    pub state: String,
    pub state_changed_at: Option<DateTime<Utc>>,
    pub pulse_ends_at: Option<DateTime<Utc>>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

#[derive(Debug, FromRow, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SignalEventRecord {
    pub id: Uuid,
    pub occurred_at: DateTime<Utc>,
    pub origin: String,
    pub event_type: String,
    pub gpo_output_id: Option<Uuid>,
    pub gpo_output_name: Option<String>,
    pub action: Option<String>,
    pub outcome: String,
    pub code: String,
    pub correlation_id: Uuid,
    pub detail: Value,
}

/// Validated, normalized GPO configuration supplied by the API layer.
pub struct GpoOutputInput<'a> {
    pub friendly_name: &'a str,
    pub automation_number: Option<&'a str>,
    pub enabled: bool,
    pub pulse_duration_ms: i32,
    pub driver: Value,
}

pub struct SignalEvent<'a> {
    pub origin: &'a str,
    pub event_type: &'a str,
    pub gpo_output_id: Option<Uuid>,
    pub gpo_output_name: Option<&'a str>,
    pub action: Option<&'a str>,
    pub outcome: &'a str,
    pub code: &'a str,
    pub correlation_id: Uuid,
    pub detail: Value,
}

#[derive(Clone)]
pub struct PgGpo {
    pool: PgPool,
}

impl PgGpo {
    pub fn new(pool: PgPool) -> Self {
        Self { pool }
    }

    pub async fn list(&self, offset: i64) -> Result<Vec<GpoOutputRecord>, GpoError> {
        Ok(sqlx::query_as(&format!(
            "SELECT {OUTPUT_COLUMNS} FROM gpo_outputs \
             ORDER BY automation_number::bigint, id LIMIT 100 OFFSET $1"
        ))
        .bind(offset)
        .fetch_all(&self.pool)
        .await?)
    }

    pub async fn get(&self, id: Uuid) -> Result<GpoOutputRecord, GpoError> {
        sqlx::query_as(&format!(
            "SELECT {OUTPUT_COLUMNS} FROM gpo_outputs WHERE id = $1"
        ))
        .bind(id)
        .fetch_optional(&self.pool)
        .await?
        .ok_or(GpoError {
            code: "gpo_not_found",
        })
    }

    pub async fn create(
        &self,
        input: GpoOutputInput<'_>,
        admin: Uuid,
    ) -> Result<GpoOutputRecord, GpoError> {
        let mut tx = self.pool.begin().await?;
        let number = number_for(&mut tx, None, input.automation_number).await?;
        let record: GpoOutputRecord = sqlx::query_as(&format!(
            "INSERT INTO gpo_outputs (id, friendly_name, automation_number, enabled, pulse_duration_ms, driver) \
             VALUES ($1, $2, $3, $4, $5, $6) RETURNING {OUTPUT_COLUMNS}"
        ))
        .bind(Uuid::new_v4())
        .bind(input.friendly_name)
        .bind(&number)
        .bind(input.enabled)
        .bind(input.pulse_duration_ms)
        .bind(&input.driver)
        .fetch_one(&mut *tx)
        .await?;
        admin_audit(
            &mut tx,
            "gpo_output_created",
            record.id,
            json!({"ownerAdminId":admin,"automationNumber":number}),
        )
        .await?;
        tx.commit().await?;
        Ok(record)
    }

    pub async fn update(
        &self,
        id: Uuid,
        expected_revision: i64,
        input: GpoOutputInput<'_>,
        admin: Uuid,
    ) -> Result<GpoOutputRecord, GpoError> {
        let mut tx = self.pool.begin().await?;
        let number = number_for(&mut tx, Some(id), input.automation_number).await?;
        let record: Option<GpoOutputRecord> = sqlx::query_as(&format!(
            "UPDATE gpo_outputs SET friendly_name = $3, automation_number = $4, enabled = $5, \
             pulse_duration_ms = $6, driver = $7, revision = revision + 1, updated_at = clock_timestamp() \
             WHERE id = $1 AND revision = $2 RETURNING {OUTPUT_COLUMNS}"
        ))
        .bind(id)
        .bind(expected_revision)
        .bind(input.friendly_name)
        .bind(&number)
        .bind(input.enabled)
        .bind(input.pulse_duration_ms)
        .bind(&input.driver)
        .fetch_optional(&mut *tx)
        .await?;
        let record = match record {
            Some(record) => record,
            None => return Err(missing_or_stale(&mut tx, id).await?),
        };
        admin_audit(
            &mut tx,
            "gpo_output_updated",
            id,
            json!({"ownerAdminId":admin,"revision":record.revision,"automationNumber":number}),
        )
        .await?;
        tx.commit().await?;
        Ok(record)
    }

    pub async fn delete(
        &self,
        id: Uuid,
        expected_revision: i64,
        admin: Uuid,
    ) -> Result<(), GpoError> {
        let mut tx = self.pool.begin().await?;
        let deleted = sqlx::query("DELETE FROM gpo_outputs WHERE id = $1 AND revision = $2")
            .bind(id)
            .bind(expected_revision)
            .execute(&mut *tx)
            .await?
            .rows_affected();
        if deleted == 0 {
            return Err(missing_or_stale(&mut tx, id).await?);
        }
        admin_audit(
            &mut tx,
            "gpo_output_deleted",
            id,
            json!({"ownerAdminId":admin}),
        )
        .await?;
        tx.commit().await?;
        Ok(())
    }

    pub async fn events(
        &self,
        gpo_output_id: Option<Uuid>,
        limit: i64,
    ) -> Result<Vec<SignalEventRecord>, GpoError> {
        Ok(sqlx::query_as(
            "SELECT id, occurred_at, origin, event_type, gpo_output_id, gpo_output_name, action, outcome, \
             code, correlation_id, detail FROM signal_events \
             WHERE $1::uuid IS NULL OR gpo_output_id = $1 ORDER BY occurred_at DESC, id LIMIT $2",
        )
        .bind(gpo_output_id)
        .bind(limit)
        .fetch_all(&self.pool)
        .await?)
    }

    pub async fn record_event(&self, event: SignalEvent<'_>) -> Result<(), GpoError> {
        let mut connection = self.pool.acquire().await?;
        insert_event(&mut connection, event).await?;
        Ok(())
    }

    /// Records the delivered state. A stale generation must not call this;
    /// the dispatcher serializes per output.
    pub async fn set_state(
        &self,
        id: Uuid,
        state: &str,
        pulse_ends_at: Option<DateTime<Utc>>,
    ) -> Result<(), GpoError> {
        sqlx::query(
            "UPDATE gpo_outputs SET state = $2, pulse_ends_at = $3, state_changed_at = clock_timestamp() WHERE id = $1",
        )
        .bind(id)
        .bind(state)
        .bind(pulse_ends_at)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    pub async fn pulsing(&self) -> Result<Vec<GpoOutputRecord>, GpoError> {
        Ok(sqlx::query_as(&format!(
            "SELECT {OUTPUT_COLUMNS} FROM gpo_outputs WHERE state = 'pulsing' ORDER BY pulse_ends_at, id"
        ))
        .fetch_all(&self.pool)
        .await?)
    }
}

pub async fn insert_event(
    executor: &mut sqlx::PgConnection,
    event: SignalEvent<'_>,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        "INSERT INTO signal_events (id, origin, event_type, gpo_output_id, gpo_output_name, action, outcome, code, correlation_id, detail) \
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10)",
    )
    .bind(Uuid::new_v4())
    .bind(event.origin)
    .bind(event.event_type)
    .bind(event.gpo_output_id)
    .bind(event.gpo_output_name)
    .bind(event.action)
    .bind(event.outcome)
    .bind(event.code)
    .bind(event.correlation_id)
    .bind(event.detail)
    .execute(executor)
    .await?;
    Ok(())
}

/// Resolves a GPO selector by case-insensitive name or canonical number.
pub async fn resolve_gpo(
    tx: &mut Transaction<'_, Postgres>,
    selector: AutomationSelector<'_>,
) -> Result<Option<GpoOutputRecord>, sqlx::Error> {
    let (value, filter) = match selector {
        AutomationSelector::Name(value) => (value, "lower(friendly_name) = lower($1)"),
        AutomationSelector::Number(value) => (value, "automation_number = $1"),
    };
    sqlx::query_as(&format!(
        "SELECT {OUTPUT_COLUMNS} FROM gpo_outputs WHERE {filter}"
    ))
    .bind(value)
    .fetch_optional(&mut **tx)
    .await
}

async fn number_for(
    tx: &mut Transaction<'_, Postgres>,
    id: Option<Uuid>,
    requested: Option<&str>,
) -> Result<String, GpoError> {
    sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended($1, 0))")
        .bind(GPO_NUMBER_LOCK)
        .execute(&mut **tx)
        .await?;
    if let Some(number) = requested {
        let in_use: bool = sqlx::query_scalar(
            "SELECT EXISTS(SELECT 1 FROM gpo_outputs WHERE automation_number = $1 AND id IS DISTINCT FROM $2)",
        )
        .bind(number)
        .bind(id)
        .fetch_one(&mut **tx)
        .await?;
        if in_use {
            return Err(GpoError {
                code: "gpo_number_in_use",
            });
        }
        return Ok(number.to_owned());
    }
    if let Some(id) = id {
        let current: Option<String> =
            sqlx::query_scalar("SELECT automation_number FROM gpo_outputs WHERE id = $1")
                .bind(id)
                .fetch_optional(&mut **tx)
                .await?;
        return current.ok_or(GpoError {
            code: "gpo_not_found",
        });
    }
    Ok(sqlx::query_scalar(
        "SELECT (COALESCE(MAX(automation_number::bigint), 0) + 1)::text FROM gpo_outputs",
    )
    .fetch_one(&mut **tx)
    .await?)
}

async fn missing_or_stale(
    tx: &mut Transaction<'_, Postgres>,
    id: Uuid,
) -> Result<GpoError, GpoError> {
    let exists: bool = sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM gpo_outputs WHERE id = $1)")
        .bind(id)
        .fetch_one(&mut **tx)
        .await?;
    Ok(GpoError {
        code: if exists {
            "gpo_revision_conflict"
        } else {
            "gpo_not_found"
        },
    })
}

async fn admin_audit(
    tx: &mut Transaction<'_, Postgres>,
    action: &str,
    id: Uuid,
    diff: Value,
) -> Result<(), sqlx::Error> {
    sqlx::query("INSERT INTO audit_records (id, action, resource_type, resource_id, safe_diff) VALUES ($1, $2, 'gpo_output', $3, $4)")
        .bind(Uuid::new_v4())
        .bind(action)
        .bind(id)
        .bind(diff)
        .execute(&mut **tx)
        .await?;
    Ok(())
}
