use arc_application::{PipelineSpecification, PortError, PortResult, ProcessFenceIdentity};
use serde_json::Value;
use sqlx::{FromRow, PgPool, Postgres, Transaction};
use uuid::Uuid;

use crate::{routes::destination_is_removed, worker_registry::error_with};

#[derive(Clone, Debug, Eq, FromRow, PartialEq)]
pub struct OutputClaim {
    pub destination_id: Uuid,
    pub worker_id: Uuid,
    pub incarnation_id: Uuid,
    pub assignment_id: Uuid,
    pub pipeline_id: Uuid,
    pub generation: i64,
}

pub struct PgOutputOwnership {
    pool: PgPool,
    worker_id: Uuid,
    incarnation_id: Uuid,
}

#[derive(FromRow)]
struct Assignment {
    id: Uuid,
    destination_id: Uuid,
    source_id: Uuid,
    source_revision: i64,
    requirements: Value,
    route_configuration: Value,
    desired_state: String,
}

impl PgOutputOwnership {
    pub fn new(pool: PgPool, worker_id: Uuid, incarnation_id: Uuid) -> PortResult<Self> {
        if worker_id.is_nil() || incarnation_id.is_nil() {
            return Err(ownership_error(
                "invalid_output_owner",
                "output owner identities must be valid",
            ));
        }
        Ok(Self {
            pool,
            worker_id,
            incarnation_id,
        })
    }

    pub fn incarnation_id(&self) -> Uuid {
        self.incarnation_id
    }

    pub async fn enroll(&self, allow_initial_enrollment: bool) -> PortResult<()> {
        self.enroll_inner(allow_initial_enrollment, None, |_| Ok(false))
            .await
    }

    /// The verifier must independently prove termination of the entire prior process.
    pub async fn enroll_fenced<F>(
        &self,
        allow_initial_enrollment: bool,
        identity: &ProcessFenceIdentity,
        previous_process_terminated: F,
    ) -> PortResult<()>
    where
        F: FnOnce(&ProcessFenceIdentity) -> PortResult<bool> + Send,
    {
        self.enroll_inner(
            allow_initial_enrollment,
            Some(identity),
            previous_process_terminated,
        )
        .await
    }

    async fn enroll_inner<F>(
        &self,
        allow_initial_enrollment: bool,
        identity: Option<&ProcessFenceIdentity>,
        previous_process_terminated: F,
    ) -> PortResult<()>
    where
        F: FnOnce(&ProcessFenceIdentity) -> PortResult<bool> + Send,
    {
        let mut tx = self.pool.begin().await.map_err(database_error)?;
        self.lock_worker(&mut tx).await?;
        let previous: Option<(Uuid, Option<sqlx::types::Json<ProcessFenceIdentity>>)> = sqlx::query_as(
            "SELECT incarnation_id, process_identity FROM output_worker_incarnations WHERE worker_id = $1",
        )
        .bind(self.worker_id)
        .fetch_optional(&mut *tx)
        .await
        .map_err(database_error)?;
        if previous
            .as_ref()
            .is_some_and(|(incarnation, _)| *incarnation == self.incarnation_id)
        {
            if previous
                .as_ref()
                .and_then(|(_, process)| process.as_ref().map(|process| &process.0))
                != identity
            {
                return Err(ownership_error(
                    "output_process_evidence_mismatch",
                    "incarnation already has different process evidence",
                ));
            }
            tx.commit().await.map_err(database_error)?;
            return Ok(());
        }
        if previous.is_none() && !allow_initial_enrollment {
            return Err(ownership_error(
                "output_enrollment_required",
                "initial output enrollment requires verification that all unfenced publishers are stopped",
            ));
        }
        let busy: bool = sqlx::query_scalar(
            "SELECT EXISTS(SELECT 1 FROM output_ownership_claims WHERE worker_id = $1)",
        )
        .bind(self.worker_id)
        .fetch_one(&mut *tx)
        .await
        .map_err(database_error)?;
        if busy {
            let old = previous
                .as_ref()
                .filter(|_| identity.is_some())
                .and_then(|(_, process)| process.as_ref())
                .ok_or_else(|| {
                    ownership_error(
                        "output_ownership_blocked",
                        "previous process owns outputs without usable independent process evidence",
                    )
                })?;
            if !previous_process_terminated(&old.0)? {
                return Err(ownership_error(
                    "output_ownership_blocked",
                    "previous output process has not terminated",
                ));
            }
            let previous_incarnation = previous
                .as_ref()
                .map(|(incarnation, _)| *incarnation)
                .ok_or_else(|| {
                    ownership_error(
                        "output_ownership_blocked",
                        "previous incarnation is missing",
                    )
                })?;
            let unexpected: bool = sqlx::query_scalar(
                "SELECT EXISTS(SELECT 1 FROM output_ownership_claims \
                 WHERE worker_id = $1 AND incarnation_id <> $2)",
            )
            .bind(self.worker_id)
            .bind(previous_incarnation)
            .fetch_one(&mut *tx)
            .await
            .map_err(database_error)?;
            if unexpected {
                return Err(ownership_error(
                    "output_ownership_blocked",
                    "claims do not match the verified prior incarnation",
                ));
            }
            sqlx::query(
                "DELETE FROM output_ownership_claims WHERE worker_id = $1 AND incarnation_id = $2",
            )
            .bind(self.worker_id)
            .bind(previous_incarnation)
            .execute(&mut *tx)
            .await
            .map_err(database_error)?;
        }
        sqlx::query(
            "INSERT INTO output_worker_incarnations(worker_id, incarnation_id, process_identity) VALUES ($1, $2, $3) \
             ON CONFLICT(worker_id) DO UPDATE SET incarnation_id = EXCLUDED.incarnation_id, \
             process_identity = EXCLUDED.process_identity",
        )
        .bind(self.worker_id)
        .bind(self.incarnation_id)
        .bind(identity.map(serde_json::to_value).transpose()
            .map_err(|error| error_with("invalid_output_process_evidence", error))?)
        .execute(&mut *tx)
        .await
        .map_err(database_error)?;
        tx.commit().await.map_err(database_error)?;
        Ok(())
    }

    pub async fn check_prepare(&self, spec: &PipelineSpecification) -> PortResult<()> {
        let mut tx = self.pool.begin().await.map_err(database_error)?;
        let assignment = self
            .assignment(&mut tx, spec.pipeline_id, spec.assignment_generation)
            .await?;
        self.lock_owner(&mut tx, assignment.destination_id).await?;
        let assignment = self
            .assignment(&mut tx, spec.pipeline_id, spec.assignment_generation)
            .await?;
        self.check_current_generation(&mut tx, spec).await?;
        self.check_specification(&assignment, spec)?;
        if !matches!(assignment.desired_state.as_str(), "planned" | "running") {
            return Err(ownership_error(
                "output_start_rejected",
                "assignment no longer permits preparation",
            ));
        }
        // Prepare cannot publish; replacements may stage before the previous owner stops.
        tx.commit().await.map_err(database_error)?;
        Ok(())
    }

    pub async fn acquire(&self, spec: &PipelineSpecification) -> PortResult<OutputClaim> {
        let mut tx = self.pool.begin().await.map_err(database_error)?;
        let initial = self
            .assignment(&mut tx, spec.pipeline_id, spec.assignment_generation)
            .await?;
        self.lock_owner(&mut tx, initial.destination_id).await?;
        let assignment = self
            .assignment(&mut tx, spec.pipeline_id, spec.assignment_generation)
            .await?;
        self.check_current_generation(&mut tx, spec).await?;
        self.check_specification(&assignment, spec)?;
        if assignment.desired_state != "running"
            || destination_is_removed(&mut tx, assignment.destination_id)
                .await
                .map_err(database_error)?
        {
            return Err(ownership_error(
                "output_start_rejected",
                "authoritative route no longer permits output",
            ));
        }
        let claim = self.claim(&assignment, spec.pipeline_id, spec.assignment_generation);
        sqlx::query(
            "INSERT INTO output_ownership_claims \
             (destination_id, worker_id, incarnation_id, assignment_id, pipeline_id, generation) \
             VALUES ($1, $2, $3, $4, $5, $6) ON CONFLICT(destination_id) DO NOTHING",
        )
        .bind(claim.destination_id)
        .bind(claim.worker_id)
        .bind(claim.incarnation_id)
        .bind(claim.assignment_id)
        .bind(claim.pipeline_id)
        .bind(claim.generation)
        .execute(&mut *tx)
        .await
        .map_err(database_error)?;
        self.check_claim(&mut tx, &claim).await?;
        tx.commit().await.map_err(database_error)?;
        Ok(claim)
    }

    pub async fn check_stop(&self, pipeline_id: Uuid, generation: i64) -> PortResult<OutputClaim> {
        let mut tx = self.pool.begin().await.map_err(database_error)?;
        let assignment = self.assignment(&mut tx, pipeline_id, generation).await?;
        self.lock_owner(&mut tx, assignment.destination_id).await?;
        let claim = self.claim(&assignment, pipeline_id, generation);
        self.check_claim(&mut tx, &claim).await?;
        tx.commit().await.map_err(database_error)?;
        Ok(claim)
    }

    pub async fn check_unstarted_stop(&self, pipeline_id: Uuid, generation: i64) -> PortResult<()> {
        let mut tx = self.pool.begin().await.map_err(database_error)?;
        let assignment = self.assignment(&mut tx, pipeline_id, generation).await?;
        self.lock_owner(&mut tx, assignment.destination_id).await?;
        let claimed: bool = sqlx::query_scalar(
            "SELECT EXISTS(SELECT 1 FROM output_ownership_claims \
             WHERE worker_id = $1 AND incarnation_id = $2 AND pipeline_id = $3)",
        )
        .bind(self.worker_id)
        .bind(self.incarnation_id)
        .bind(pipeline_id)
        .fetch_one(&mut *tx)
        .await
        .map_err(database_error)?;
        if claimed {
            return Err(ownership_error(
                "output_ownership_conflict",
                "unstarted cleanup cannot clear a publishing pipeline",
            ));
        }
        tx.commit().await.map_err(database_error)?;
        Ok(())
    }

    /// Call only after local Stop has confirmed quiescence, with no start or recovery in flight.
    pub async fn release_quiescent(&self, claim: &OutputClaim) -> PortResult<()> {
        if claim.worker_id != self.worker_id || claim.incarnation_id != self.incarnation_id {
            return Err(ownership_error(
                "output_ownership_conflict",
                "cannot release another output owner",
            ));
        }
        let mut tx = self.pool.begin().await.map_err(database_error)?;
        self.lock_owner(&mut tx, claim.destination_id).await?;
        self.check_claim(&mut tx, claim).await?;
        sqlx::query(
            "DELETE FROM output_ownership_claims WHERE destination_id = $1 \
             AND worker_id = $2 AND incarnation_id = $3 AND assignment_id = $4 \
             AND pipeline_id = $5 AND generation = $6",
        )
        .bind(claim.destination_id)
        .bind(claim.worker_id)
        .bind(claim.incarnation_id)
        .bind(claim.assignment_id)
        .bind(claim.pipeline_id)
        .bind(claim.generation)
        .execute(&mut *tx)
        .await
        .map_err(database_error)?;
        tx.commit().await.map_err(database_error)?;
        Ok(())
    }

    async fn lock_worker(&self, tx: &mut Transaction<'_, Postgres>) -> PortResult<()> {
        let worker: Option<Uuid> =
            sqlx::query_scalar("SELECT id FROM workers WHERE id = $1 FOR UPDATE")
                .bind(self.worker_id)
                .fetch_optional(&mut **tx)
                .await
                .map_err(database_error)?;
        if worker.is_none() {
            return Err(ownership_error(
                "worker_not_found",
                "output worker is not registered",
            ));
        }
        Ok(())
    }

    async fn lock_owner(
        &self,
        tx: &mut Transaction<'_, Postgres>,
        destination: Uuid,
    ) -> PortResult<()> {
        // Controllers hold the route lock while awaiting media acknowledgements.
        sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended($1, 0))")
            .bind(format!("arc-output-destination:{destination}"))
            .execute(&mut **tx)
            .await
            .map_err(database_error)?;
        self.lock_worker(tx).await?;
        let incarnation: Option<Uuid> = sqlx::query_scalar(
            "SELECT incarnation_id FROM output_worker_incarnations WHERE worker_id = $1",
        )
        .bind(self.worker_id)
        .fetch_optional(&mut **tx)
        .await
        .map_err(database_error)?;
        if incarnation != Some(self.incarnation_id) {
            return Err(ownership_error(
                "output_incarnation_rejected",
                "output worker incarnation is not current",
            ));
        }
        Ok(())
    }

    async fn assignment(
        &self,
        tx: &mut Transaction<'_, Postgres>,
        pipeline_id: Uuid,
        generation: i64,
    ) -> PortResult<Assignment> {
        sqlx::query_as(
            "SELECT id, destination_id, source_id, source_revision, requirements, \
             route_configuration, desired_state FROM pipeline_assignments \
             WHERE resource_type = 'pipeline' AND resource_id = $1 AND generation = $2 \
             AND worker_id = $3 AND destination_id IS NOT NULL AND source_id IS NOT NULL \
             AND source_revision IS NOT NULL AND route_configuration IS NOT NULL",
        )
        .bind(pipeline_id)
        .bind(generation)
        .bind(self.worker_id)
        .fetch_optional(&mut **tx)
        .await
        .map_err(database_error)?
        .ok_or_else(|| {
            ownership_error(
                "output_assignment_rejected",
                "output assignment does not match this worker and generation",
            )
        })
    }

    async fn check_current_generation(
        &self,
        tx: &mut Transaction<'_, Postgres>,
        spec: &PipelineSpecification,
    ) -> PortResult<()> {
        let newer: bool = sqlx::query_scalar(
            "SELECT EXISTS(SELECT 1 FROM pipeline_assignments \
             WHERE resource_type = 'pipeline' AND resource_id = $1 AND generation > $2)",
        )
        .bind(spec.pipeline_id)
        .bind(spec.assignment_generation)
        .fetch_one(&mut **tx)
        .await
        .map_err(database_error)?;
        if newer {
            return Err(ownership_error(
                "output_assignment_rejected",
                "a newer assignment generation exists",
            ));
        }
        Ok(())
    }

    fn check_specification(
        &self,
        assignment: &Assignment,
        spec: &PipelineSpecification,
    ) -> PortResult<()> {
        let requirements = serde_json::to_value(&spec.requirements)
            .map_err(|error| error_with("invalid_output_specification", error))?;
        if assignment.route_configuration != spec.configuration
            || assignment.requirements != requirements
            || spec.source_identity.is_none_or(|identity| {
                identity.source_id != assignment.source_id
                    || identity.source_revision != assignment.source_revision
            })
        {
            return Err(ownership_error(
                "output_assignment_rejected",
                "output specification differs from the pinned assignment",
            ));
        }
        Ok(())
    }

    fn claim(&self, assignment: &Assignment, pipeline_id: Uuid, generation: i64) -> OutputClaim {
        OutputClaim {
            destination_id: assignment.destination_id,
            worker_id: self.worker_id,
            incarnation_id: self.incarnation_id,
            assignment_id: assignment.id,
            pipeline_id,
            generation,
        }
    }

    async fn check_claim(
        &self,
        tx: &mut Transaction<'_, Postgres>,
        expected: &OutputClaim,
    ) -> PortResult<()> {
        let current: Option<OutputClaim> = sqlx::query_as(
            "SELECT destination_id, worker_id, incarnation_id, assignment_id, pipeline_id, generation \
             FROM output_ownership_claims WHERE destination_id = $1",
        ).bind(expected.destination_id).fetch_optional(&mut **tx).await.map_err(database_error)?;
        if current.as_ref().is_some_and(|current| current != expected) {
            return Err(ownership_error(
                "output_ownership_conflict",
                "destination is owned by another assignment or process",
            ));
        }
        Ok(())
    }
}

fn database_error(error: sqlx::Error) -> PortError {
    error_with("database_error", error)
}

fn ownership_error(code: &'static str, message: &'static str) -> PortError {
    PortError {
        code,
        message: message.to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use std::{
        io::{BufRead, BufReader},
        process::{Child, Command, Stdio},
        time::Duration,
    };

    use arc_application::PipelineSourceIdentity;
    use arc_domain::{PipelineRequirements, WorkerCapabilities, WorkerCapacity};

    use crate::postgres::{connect_postgres, migrate};

    use super::*;

    async fn fixture() -> (PgPool, String, [Uuid; 2], Uuid, [PipelineSpecification; 2]) {
        let url = std::env::var("DATABASE_URL").expect("isolated DATABASE_URL");
        let admin = connect_postgres(&url).await.unwrap();
        let schema = format!("arc_output_test_{}", Uuid::new_v4().simple());
        sqlx::query(&format!("CREATE SCHEMA {schema}"))
            .execute(&admin)
            .await
            .unwrap();
        let pool = test_pool(&url, schema.clone()).await;
        migrate(&pool).await.unwrap();
        let workers = [Uuid::new_v4(), Uuid::new_v4()];
        let source = Uuid::new_v4();
        let destination = Uuid::new_v4();
        let mut tx = pool.begin().await.unwrap();
        for worker in workers {
            sqlx::query(
                "INSERT INTO workers(id, stable_name, platform, architecture, version, state, last_heartbeat, capabilities, capacity) \
                 VALUES ($1, $2, 'linux', 'x86_64', 'test', 'offline', now(), $3, $4)",
            ).bind(worker).bind(format!("output-test-{worker}"))
                .bind(serde_json::to_value(WorkerCapabilities::default()).unwrap())
                .bind(serde_json::to_value(WorkerCapacity {
                    total_capacity_units: 0, assigned_capacity_units: 0,
                    cpu_utilization_ratio: None, memory_utilization_ratio: None,
                    ingress_bits_per_second: None, egress_bits_per_second: None,
                }).unwrap()).execute(&mut *tx).await.unwrap();
        }
        sqlx::query(
            "INSERT INTO sources(id, friendly_name, source_type, desired_state, current_revision) \
             VALUES ($1, 'output test', 'rtp_l16', 'disabled', 1)",
        )
        .bind(source)
        .execute(&mut *tx)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO source_revisions(id, source_id, revision, lifecycle, configuration) \
             VALUES ($1, $2, 1, 'validated', '{}')",
        )
        .bind(Uuid::new_v4())
        .bind(source)
        .execute(&mut *tx)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO destinations(id, friendly_name, destination_type, desired_state, current_revision) \
             VALUES ($1, 'output test', 'rtp_l16', 'disabled', 1)",
        ).bind(destination).execute(&mut *tx).await.unwrap();
        sqlx::query(
            "INSERT INTO destination_revisions(id, destination_id, revision, lifecycle, configuration) \
             VALUES ($1, $2, 1, 'validated', '{}')",
        ).bind(Uuid::new_v4()).bind(destination).execute(&mut *tx).await.unwrap();
        let specs = std::array::from_fn(|_| PipelineSpecification {
            pipeline_id: Uuid::new_v4(),
            assignment_generation: 1,
            source_identity: Some(PipelineSourceIdentity {
                source_id: source,
                source_revision: 1,
            }),
            requirements: PipelineRequirements::default(),
            configuration: serde_json::json!({"outputTest": true}),
        });
        for (worker, spec) in workers.iter().zip(&specs) {
            insert_assignment(&mut tx, *worker, destination, spec).await;
        }
        tx.commit().await.unwrap();
        (pool, schema, workers, destination, specs)
    }

    async fn test_pool(url: &str, schema: String) -> PgPool {
        sqlx::postgres::PgPoolOptions::new()
            .after_connect(move |connection, _| {
                let schema = schema.clone();
                Box::pin(async move {
                    sqlx::query("SELECT set_config('search_path', $1, false)")
                        .bind(schema)
                        .execute(connection)
                        .await?;
                    Ok(())
                })
            })
            .connect(url)
            .await
            .unwrap()
    }

    async fn insert_assignment(
        tx: &mut Transaction<'_, Postgres>,
        worker: Uuid,
        destination: Uuid,
        spec: &PipelineSpecification,
    ) {
        sqlx::query(
            "INSERT INTO pipeline_assignments(id, resource_type, resource_id, worker_id, generation, \
             desired_state, observed_state, source_id, source_revision, destination_id, \
             destination_revision, media_path, route_configuration, requirements) \
             VALUES ($1, 'pipeline', $2, $3, $4, 'running', 'starting', $5, 1, $6, 1, 'rtp_l16', $7, $8)",
        ).bind(Uuid::new_v4()).bind(spec.pipeline_id).bind(worker).bind(spec.assignment_generation)
            .bind(spec.source_identity.unwrap().source_id).bind(destination).bind(&spec.configuration)
            .bind(serde_json::to_value(&spec.requirements).unwrap()).execute(&mut **tx).await.unwrap();
    }

    #[tokio::test]
    #[ignore = "requires an isolated PostgreSQL database"]
    async fn ownership_lifecycle_completes_while_controller_holds_route_lock() {
        let (pool, _schema, workers, destination, specs) = fixture().await;
        let owner = PgOutputOwnership::new(pool.clone(), workers[0], Uuid::new_v4()).unwrap();
        owner.enroll(true).await.unwrap();
        let mut controller = pool.begin().await.unwrap();
        crate::routes::lock_destination(&mut controller, destination)
            .await
            .unwrap();

        tokio::time::timeout(Duration::from_secs(3), async {
            owner.check_prepare(&specs[0]).await.unwrap();
            let claim = owner.acquire(&specs[0]).await.unwrap();
            let stopped = owner
                .check_stop(specs[0].pipeline_id, specs[0].assignment_generation)
                .await
                .unwrap();
            assert_eq!(stopped, claim);
            owner.release_quiescent(&stopped).await.unwrap();
        })
        .await
        .expect("worker ownership checks must not await a controller's route lock");
        controller.commit().await.unwrap();
    }

    #[tokio::test]
    #[ignore = "requires an isolated PostgreSQL database"]
    async fn claims_serialize_owners_and_reject_stale_or_removed_routes() {
        let (pool, _schema, workers, destination, specs) = fixture().await;
        let owners = workers
            .map(|worker| PgOutputOwnership::new(pool.clone(), worker, Uuid::new_v4()).unwrap());
        assert_eq!(
            owners[0].enroll(false).await.unwrap_err().code,
            "output_enrollment_required"
        );
        for owner in &owners {
            owner.enroll(true).await.unwrap();
        }
        let changed = PipelineSpecification {
            configuration: serde_json::json!({}),
            ..specs[0].clone()
        };
        assert_eq!(
            owners[0].acquire(&changed).await.unwrap_err().code,
            "output_assignment_rejected"
        );
        let results = tokio::join!(owners[0].acquire(&specs[0]), owners[1].acquire(&specs[1]));
        let (winner, claim) = match results {
            (Ok(claim), Err(error)) => {
                assert_eq!(error.code, "output_ownership_conflict");
                (0, claim)
            }
            (Err(error), Ok(claim)) => {
                assert_eq!(error.code, "output_ownership_conflict");
                (1, claim)
            }
            other => panic!("exactly one claim must succeed: {other:?}"),
        };
        let loser = 1 - winner;
        owners[loser].check_prepare(&specs[loser]).await.unwrap();
        owners[loser]
            .check_unstarted_stop(specs[loser].pipeline_id, specs[loser].assignment_generation)
            .await
            .unwrap();
        assert_eq!(
            owners[winner]
                .check_unstarted_stop(
                    specs[winner].pipeline_id,
                    specs[winner].assignment_generation
                )
                .await
                .unwrap_err()
                .code,
            "output_ownership_conflict"
        );
        assert_eq!(
            owners[loser].acquire(&specs[loser]).await.unwrap_err().code,
            "output_ownership_conflict"
        );
        assert_eq!(
            owners[loser]
                .release_quiescent(&claim)
                .await
                .unwrap_err()
                .code,
            "output_ownership_conflict"
        );
        let replacement =
            PgOutputOwnership::new(pool.clone(), workers[winner], Uuid::new_v4()).unwrap();
        assert_eq!(
            replacement.enroll(false).await.unwrap_err().code,
            "output_ownership_blocked"
        );
        sqlx::query("UPDATE pipeline_assignments SET lease_expires_at = now() - interval '1 day' WHERE resource_id = $1")
            .bind(specs[winner].pipeline_id).execute(&pool).await.unwrap();
        assert_eq!(
            owners[loser].acquire(&specs[loser]).await.unwrap_err().code,
            "output_ownership_conflict"
        );
        let later = PipelineSpecification {
            assignment_generation: 2,
            ..specs[winner].clone()
        };
        let mut tx = pool.begin().await.unwrap();
        insert_assignment(&mut tx, workers[winner], destination, &later).await;
        tx.commit().await.unwrap();
        assert_eq!(
            owners[winner]
                .acquire(&specs[winner])
                .await
                .unwrap_err()
                .code,
            "output_assignment_rejected"
        );
        assert_eq!(
            owners[winner].acquire(&later).await.unwrap_err().code,
            "output_ownership_conflict"
        );
        let stopping = owners[winner]
            .check_stop(specs[winner].pipeline_id, 1)
            .await
            .unwrap();
        assert_eq!(stopping, claim);
        owners[winner].release_quiescent(&stopping).await.unwrap();
        replacement.enroll(false).await.unwrap();
        assert_eq!(
            owners[winner].acquire(&later).await.unwrap_err().code,
            "output_incarnation_rejected"
        );
        let session_result = sqlx::query(
            "INSERT INTO worker_control_sessions(worker_id, session_id, process_incarnation) VALUES ($1, $2, $3)",
        ).bind(workers[winner]).bind(Uuid::new_v4()).bind(owners[winner].incarnation_id())
            .execute(&pool).await;
        assert!(
            matches!(session_result, Err(sqlx::Error::Database(error)) if error.code().as_deref() == Some("23514"))
        );
        sqlx::query(
            "INSERT INTO route_instances(id, source_id, destination_id, route_revision, global_revision, desired_state) \
             VALUES ($1, $2, $3, 1, 1, 'removed')",
        ).bind(Uuid::new_v4()).bind(later.source_identity.unwrap().source_id).bind(destination)
            .execute(&pool).await.unwrap();
        assert_eq!(
            replacement.acquire(&later).await.unwrap_err().code,
            "output_start_rejected"
        );
        assert_eq!(
            owners[loser].acquire(&specs[loser]).await.unwrap_err().code,
            "output_start_rejected"
        );
    }

    #[tokio::test]
    #[ignore = "requires an isolated PostgreSQL database"]
    async fn process_probe_errors_retain_claims_and_verified_exit_revokes_old_incarnation() {
        let (pool, _, workers, _, specs) = fixture().await;
        let old = PgOutputOwnership::new(pool.clone(), workers[0], Uuid::new_v4()).unwrap();
        let identity = ProcessFenceIdentity {
            host_id: Uuid::new_v4(),
            boot_id: Uuid::new_v4(),
            device: 1,
            inode: 2,
            proc_device: 3,
            host_pid: 4,
            start_ticks: 5,
        };
        old.enroll_fenced(true, &identity, |_| Ok(false))
            .await
            .unwrap();
        let held = old.acquire(&specs[0]).await.unwrap();
        let replacement = PgOutputOwnership::new(pool.clone(), workers[0], Uuid::new_v4()).unwrap();
        assert_eq!(
            replacement
                .enroll_fenced(false, &identity, |_| Ok(false))
                .await
                .unwrap_err()
                .code,
            "output_ownership_blocked"
        );
        assert_eq!(
            replacement
                .enroll_fenced(false, &identity, |_| {
                    Err(ownership_error(
                        "worker_fence_probe_failed",
                        "independent probe unavailable",
                    ))
                })
                .await
                .unwrap_err()
                .code,
            "worker_fence_probe_failed"
        );
        assert_eq!(old.check_stop(specs[0].pipeline_id, 1).await.unwrap(), held);
        replacement
            .enroll_fenced(false, &identity, |previous| {
                assert_eq!(previous, &identity);
                Ok(true)
            })
            .await
            .unwrap();
        assert_eq!(
            old.acquire(&specs[0]).await.unwrap_err().code,
            "output_incarnation_rejected"
        );
        assert_eq!(
            old.release_quiescent(&held).await.unwrap_err().code,
            "output_incarnation_rejected"
        );
        let current = replacement.acquire(&specs[0]).await.unwrap();
        assert_eq!(current.incarnation_id, replacement.incarnation_id());
    }

    #[tokio::test]
    #[ignore = "requires an isolated PostgreSQL database"]
    async fn fleet_policy_excludes_unenrolled_sessions_and_cannot_be_silently_disabled() {
        let (pool, _, workers, _, _) = fixture().await;
        sqlx::query("INSERT INTO worker_control_sessions(worker_id, session_id) VALUES ($1, $2)")
            .bind(workers[1])
            .bind(Uuid::new_v4())
            .execute(&pool)
            .await
            .unwrap();
        assert!(
            sqlx::query("UPDATE output_fencing_policy SET required = true")
                .execute(&pool)
                .await
                .is_err()
        );
        sqlx::query("DELETE FROM worker_control_sessions WHERE worker_id = $1")
            .bind(workers[1])
            .execute(&pool)
            .await
            .unwrap();
        sqlx::query("UPDATE output_fencing_policy SET required = true")
            .execute(&pool)
            .await
            .unwrap();
        assert!(sqlx::query(
            "INSERT INTO worker_control_sessions(worker_id, session_id) VALUES ($1, $2)"
        )
        .bind(workers[0])
        .bind(Uuid::new_v4())
        .execute(&pool)
        .await
        .is_err());
        let owner = PgOutputOwnership::new(pool.clone(), workers[0], Uuid::new_v4()).unwrap();
        owner.enroll(true).await.unwrap();
        sqlx::query("INSERT INTO worker_control_sessions(worker_id, session_id, process_incarnation) VALUES ($1, $2, $3)")
            .bind(workers[0]).bind(Uuid::new_v4()).bind(owner.incarnation_id())
            .execute(&pool).await.unwrap();
        assert!(
            sqlx::query("UPDATE output_fencing_policy SET required = false")
                .execute(&pool)
                .await
                .is_err()
        );
        assert!(sqlx::query("DELETE FROM output_fencing_policy")
            .execute(&pool)
            .await
            .is_err());
        assert!(sqlx::query("INSERT INTO worker_control_sessions(worker_id, session_id, process_incarnation) VALUES ($1, $2, $3)")
            .bind(workers[1]).bind(Uuid::new_v4()).bind(Uuid::new_v4()).execute(&pool).await.is_err());
    }

    struct ChildGuard(Child);

    impl Drop for ChildGuard {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }

    #[tokio::test]
    #[ignore = "child helper for the isolated multi-process claim test"]
    async fn output_claim_child() {
        let pool = test_pool(
            &std::env::var("DATABASE_URL").unwrap(),
            std::env::var("ARC_OUTPUT_TEST_SCHEMA").unwrap(),
        )
        .await;
        let worker = std::env::var("ARC_OUTPUT_TEST_WORKER")
            .unwrap()
            .parse()
            .unwrap();
        let incarnation = std::env::var("ARC_OUTPUT_TEST_INCARNATION")
            .unwrap()
            .parse()
            .unwrap();
        let spec = serde_json::from_str(&std::env::var("ARC_OUTPUT_TEST_SPEC").unwrap()).unwrap();
        let owner = PgOutputOwnership::new(pool.clone(), worker, incarnation).unwrap();
        owner.enroll(true).await.unwrap();
        owner.acquire(&spec).await.unwrap();
        pool.close().await;
        assert_eq!(
            owner.acquire(&spec).await.unwrap_err().code,
            "database_error"
        );
        println!("OUTPUT_CLAIM_HELD_WITH_DATABASE_CLOSED");
        tokio::time::sleep(Duration::from_secs(60)).await;
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    #[ignore = "requires an isolated PostgreSQL database; launches a bounded child process"]
    async fn claims_survive_owner_connection_loss_and_process_death() {
        let (pool, schema, workers, _, specs) = fixture().await;
        let incarnation = Uuid::new_v4();
        let mut child = ChildGuard(
            Command::new(std::env::current_exe().unwrap())
                .args([
                    "--ignored",
                    "--exact",
                    "output_ownership::tests::output_claim_child",
                    "--nocapture",
                ])
                .env("ARC_OUTPUT_TEST_WORKER", workers[0].to_string())
                .env("ARC_OUTPUT_TEST_INCARNATION", incarnation.to_string())
                .env("ARC_OUTPUT_TEST_SCHEMA", schema)
                .env(
                    "ARC_OUTPUT_TEST_SPEC",
                    serde_json::to_string(&specs[0]).unwrap(),
                )
                .stdout(Stdio::piped())
                .spawn()
                .unwrap(),
        );
        let output = child.0.stdout.take().unwrap();
        let ready = tokio::task::spawn_blocking(move || {
            for line in BufReader::new(output).lines() {
                if line
                    .unwrap()
                    .contains("OUTPUT_CLAIM_HELD_WITH_DATABASE_CLOSED")
                {
                    return;
                }
            }
            panic!("claim child exited before readiness");
        });
        tokio::time::timeout(Duration::from_secs(10), ready)
            .await
            .unwrap()
            .unwrap();
        let contender = PgOutputOwnership::new(pool.clone(), workers[1], Uuid::new_v4()).unwrap();
        contender.enroll(true).await.unwrap();
        assert_eq!(
            contender.acquire(&specs[1]).await.unwrap_err().code,
            "output_ownership_conflict"
        );
        let replacement = PgOutputOwnership::new(pool.clone(), workers[0], Uuid::new_v4()).unwrap();
        assert_eq!(
            replacement.enroll(false).await.unwrap_err().code,
            "output_ownership_blocked"
        );
        child.0.kill().unwrap();
        child.0.wait().unwrap();
        assert_eq!(
            replacement.enroll(false).await.unwrap_err().code,
            "output_ownership_blocked"
        );
        assert_eq!(
            contender.acquire(&specs[1]).await.unwrap_err().code,
            "output_ownership_conflict"
        );
        let held: OutputClaim = sqlx::query_as(
            "SELECT destination_id, worker_id, incarnation_id, assignment_id, pipeline_id, generation \
             FROM output_ownership_claims WHERE worker_id = $1",
        ).bind(workers[0]).fetch_one(&pool).await.unwrap();
        assert_eq!(held.incarnation_id, incarnation);
        assert_eq!(held.pipeline_id, specs[0].pipeline_id);
        assert_eq!(held.generation, 1);
    }
}
