use std::{collections::HashMap, sync::Arc};

use arc_application::{
    AudioPreview, GpioMonitorSnapshot, MediaPipeline, PipelineObservation, PipelineSourceIdentity,
    PipelineSpecification, PortError, PortResult,
};
use arc_domain::SourceMediaProfile;
use arc_infrastructure::output_ownership::{OutputClaim, PgOutputOwnership};
use tokio::sync::Mutex;
use uuid::Uuid;

#[cfg(test)]
#[path = "output_ownership_media_tests.rs"]
mod media_tests;

#[async_trait::async_trait]
trait Ownership: Send + Sync {
    async fn prepare(&self, spec: &PipelineSpecification) -> PortResult<()>;
    async fn start(&self, spec: &PipelineSpecification) -> PortResult<()>;
    async fn stop(&self, pipeline_id: Uuid, generation: i64) -> PortResult<OutputClaim>;
    async fn stop_unstarted(&self, pipeline_id: Uuid, generation: i64) -> PortResult<()>;
    async fn release(&self, claim: &OutputClaim) -> PortResult<()>;
}

#[async_trait::async_trait]
impl Ownership for PgOutputOwnership {
    async fn prepare(&self, spec: &PipelineSpecification) -> PortResult<()> {
        self.check_prepare(spec).await
    }
    async fn start(&self, spec: &PipelineSpecification) -> PortResult<()> {
        self.acquire(spec).await.map(|_| ())
    }
    async fn stop(&self, pipeline_id: Uuid, generation: i64) -> PortResult<OutputClaim> {
        self.check_stop(pipeline_id, generation).await
    }
    async fn stop_unstarted(&self, pipeline_id: Uuid, generation: i64) -> PortResult<()> {
        self.check_unstarted_stop(pipeline_id, generation).await
    }
    async fn release(&self, claim: &OutputClaim) -> PortResult<()> {
        self.release_quiescent(claim).await
    }
}

pub struct OutputOwnedMediaPipeline {
    media: Arc<dyn MediaPipeline>,
    ownership: Arc<dyn Ownership>,
    operations: Mutex<HashMap<Uuid, OutputOperation>>,
}

struct OutputOperation {
    specification: PipelineSpecification,
    prepared: bool,
    // An acquisition error can still leave a committed claim.
    start_attempted: bool,
}

impl OutputOwnedMediaPipeline {
    pub fn new(media: Arc<dyn MediaPipeline>, ownership: Arc<PgOutputOwnership>) -> Self {
        Self {
            media,
            ownership,
            operations: Mutex::new(HashMap::new()),
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

    use arc_domain::PipelineRequirements;
    use tokio::sync::Notify;

    use super::*;

    #[derive(Default)]
    struct TestOwnership {
        unavailable: AtomicBool,
        stopped: AtomicBool,
        claimed: AtomicBool,
        releases: AtomicUsize,
        release_fails: AtomicBool,
    }

    impl TestOwnership {
        fn available(&self) -> PortResult<()> {
            if self.unavailable.load(Ordering::SeqCst) {
                Err(failure("database_error"))
            } else {
                Ok(())
            }
        }
    }

    #[async_trait::async_trait]
    impl Ownership for TestOwnership {
        async fn prepare(&self, _: &PipelineSpecification) -> PortResult<()> {
            self.available()
        }
        async fn start(&self, _: &PipelineSpecification) -> PortResult<()> {
            self.available()?;
            if self.stopped.load(Ordering::SeqCst) {
                return Err(failure("output_start_rejected"));
            }
            self.claimed.store(true, Ordering::SeqCst);
            Ok(())
        }
        async fn stop(&self, pipeline_id: Uuid, generation: i64) -> PortResult<OutputClaim> {
            self.available()?;
            Ok(OutputClaim {
                destination_id: Uuid::nil(),
                worker_id: Uuid::nil(),
                incarnation_id: Uuid::nil(),
                assignment_id: Uuid::nil(),
                pipeline_id,
                generation,
            })
        }
        async fn stop_unstarted(&self, _: Uuid, _: i64) -> PortResult<()> {
            self.available()
        }
        async fn release(&self, _: &OutputClaim) -> PortResult<()> {
            self.available()?;
            if self.release_fails.load(Ordering::SeqCst) {
                return Err(failure("database_error"));
            }
            self.claimed.store(false, Ordering::SeqCst);
            self.releases.fetch_add(1, Ordering::SeqCst);
            Ok(())
        }
    }

    #[derive(Default)]
    struct TestMedia {
        publishes: AtomicUsize,
        prepare_fails: AtomicBool,
        stop_fails: AtomicBool,
        stopped_pipelines: std::sync::Mutex<Vec<Uuid>>,
        recovery_started: Notify,
        recovery_continue: Notify,
    }

    #[async_trait::async_trait]
    impl MediaPipeline for TestMedia {
        async fn prepare(&self, _: &PipelineSpecification) -> PortResult<()> {
            if self.prepare_fails.load(Ordering::SeqCst) {
                return Err(failure("gstreamer_pipeline_prepare_failed"));
            }
            Ok(())
        }
        async fn start(&self, _: Uuid, _: i64) -> PortResult<()> {
            self.publishes.fetch_add(1, Ordering::SeqCst);
            Ok(())
        }
        async fn stop(&self, pipeline_id: Uuid, _: i64) -> PortResult<()> {
            if self.stop_fails.load(Ordering::SeqCst) {
                return Err(failure("gstreamer_pipeline_stop_unconfirmed"));
            }
            self.stopped_pipelines.lock().unwrap().push(pipeline_id);
            Ok(())
        }
        async fn observe(&self, _: Uuid) -> PortResult<PipelineObservation> {
            Err(failure("test_observation_unused"))
        }
        async fn recover_stream(&self, _: &PipelineSpecification) -> PortResult<()> {
            self.recovery_started.notify_one();
            self.recovery_continue.notified().await;
            self.publishes.fetch_add(1, Ordering::SeqCst);
            Ok(())
        }
    }

    fn failure(code: &'static str) -> PortError {
        PortError {
            code,
            message: code.to_owned(),
        }
    }

    fn fixture() -> (
        Arc<OutputOwnedMediaPipeline>,
        Arc<TestMedia>,
        Arc<TestOwnership>,
        PipelineSpecification,
    ) {
        let media = Arc::new(TestMedia::default());
        let ownership = Arc::new(TestOwnership::default());
        let wrapper = Arc::new(OutputOwnedMediaPipeline {
            media: media.clone(),
            ownership: ownership.clone(),
            operations: Mutex::new(HashMap::new()),
        });
        let spec = PipelineSpecification {
            pipeline_id: Uuid::new_v4(),
            assignment_generation: 1,
            source_identity: None,
            requirements: PipelineRequirements::default(),
            configuration: serde_json::json!({}),
        };
        (wrapper, media, ownership, spec)
    }

    #[tokio::test]
    async fn cleanup_or_release_failure_never_releases_ownership() {
        let (wrapper, media, ownership, spec) = fixture();
        wrapper.prepare(&spec).await.unwrap();
        wrapper.start(spec.pipeline_id, 1).await.unwrap();
        ownership.stopped.store(true, Ordering::SeqCst);
        media.stop_fails.store(true, Ordering::SeqCst);
        assert_eq!(
            wrapper.stop(spec.pipeline_id, 1).await.unwrap_err().code,
            "gstreamer_pipeline_stop_unconfirmed"
        );
        assert!(ownership.claimed.load(Ordering::SeqCst));
        assert_eq!(ownership.releases.load(Ordering::SeqCst), 0);
        media.stop_fails.store(false, Ordering::SeqCst);
        ownership.release_fails.store(true, Ordering::SeqCst);
        assert_eq!(
            wrapper.stop(spec.pipeline_id, 1).await.unwrap_err().code,
            "database_error"
        );
        assert!(ownership.claimed.load(Ordering::SeqCst));
        assert_eq!(
            wrapper.start(spec.pipeline_id, 1).await.unwrap_err().code,
            "output_start_rejected"
        );
        assert_eq!(media.publishes.load(Ordering::SeqCst), 1);
        ownership.release_fails.store(false, Ordering::SeqCst);
        wrapper.stop(spec.pipeline_id, 1).await.unwrap();
        assert!(!ownership.claimed.load(Ordering::SeqCst));
        assert_eq!(ownership.releases.load(Ordering::SeqCst), 1);
        assert_eq!(
            wrapper.start(spec.pipeline_id, 1).await.unwrap_err().code,
            "output_not_prepared"
        );
    }

    #[tokio::test]
    async fn failed_authorization_and_conflicting_preparation_do_not_publish() {
        let (wrapper, media, ownership, spec) = fixture();
        wrapper.prepare(&spec).await.unwrap();
        let later = PipelineSpecification {
            assignment_generation: 2,
            ..spec.clone()
        };
        assert_eq!(
            wrapper.prepare(&later).await.unwrap_err().code,
            "output_prepare_conflict"
        );
        assert_eq!(
            wrapper.start(spec.pipeline_id, 2).await.unwrap_err().code,
            "output_not_prepared"
        );
        assert_eq!(
            wrapper.recover_stream(&later).await.unwrap_err().code,
            "stream_recovery_stale"
        );
        ownership.unavailable.store(true, Ordering::SeqCst);
        assert_eq!(
            wrapper.start(spec.pipeline_id, 1).await.unwrap_err().code,
            "database_error"
        );
        assert_eq!(
            wrapper.recover_stream(&spec).await.unwrap_err().code,
            "database_error"
        );
        assert_eq!(media.publishes.load(Ordering::SeqCst), 0);
    }

    #[tokio::test]
    async fn failed_replacement_preparation_cleans_only_unstarted_target() {
        let (wrapper, media, ownership, spec) = fixture();
        wrapper.prepare(&spec).await.unwrap();
        wrapper.start(spec.pipeline_id, 1).await.unwrap();
        let target = PipelineSpecification {
            pipeline_id: Uuid::new_v4(),
            ..spec.clone()
        };
        media.prepare_fails.store(true, Ordering::SeqCst);
        assert_eq!(
            wrapper.prepare(&target).await.unwrap_err().code,
            "gstreamer_pipeline_prepare_failed"
        );
        assert_eq!(
            wrapper.start(target.pipeline_id, 1).await.unwrap_err().code,
            "output_not_prepared"
        );
        ownership.unavailable.store(true, Ordering::SeqCst);
        assert_eq!(
            wrapper.stop(target.pipeline_id, 1).await.unwrap_err().code,
            "database_error"
        );
        ownership.unavailable.store(false, Ordering::SeqCst);
        media.stop_fails.store(true, Ordering::SeqCst);
        assert_eq!(
            wrapper.stop(target.pipeline_id, 1).await.unwrap_err().code,
            "gstreamer_pipeline_stop_unconfirmed"
        );
        media.stop_fails.store(false, Ordering::SeqCst);
        wrapper.stop(target.pipeline_id, 1).await.unwrap();
        assert_eq!(
            *media.stopped_pipelines.lock().unwrap(),
            vec![target.pipeline_id]
        );
        assert!(ownership.claimed.load(Ordering::SeqCst));
        assert_eq!(ownership.releases.load(Ordering::SeqCst), 0);
    }

    #[tokio::test]
    async fn inflight_recovery_and_concurrent_stop_remain_serialized_through_partition() {
        let (wrapper, media, ownership, spec) = fixture();
        wrapper.prepare(&spec).await.unwrap();
        wrapper.start(spec.pipeline_id, 1).await.unwrap();
        let recovering = {
            let wrapper = wrapper.clone();
            let spec = spec.clone();
            tokio::spawn(async move { wrapper.recover_stream(&spec).await })
        };
        media.recovery_started.notified().await;
        let mut stopping = {
            let wrapper = wrapper.clone();
            tokio::spawn(async move { wrapper.stop(spec.pipeline_id, 1).await })
        };
        assert!(
            tokio::time::timeout(std::time::Duration::from_millis(50), &mut stopping)
                .await
                .is_err()
        );
        ownership.unavailable.store(true, Ordering::SeqCst);
        media.recovery_continue.notify_one();
        recovering.await.unwrap().unwrap();
        assert_eq!(stopping.await.unwrap().unwrap_err().code, "database_error");
        assert!(ownership.claimed.load(Ordering::SeqCst));
        assert_eq!(ownership.releases.load(Ordering::SeqCst), 0);
        ownership.unavailable.store(false, Ordering::SeqCst);
        ownership.stopped.store(true, Ordering::SeqCst);
        wrapper.stop(spec.pipeline_id, 1).await.unwrap();
        assert_eq!(media.publishes.load(Ordering::SeqCst), 2);
        assert!(!ownership.claimed.load(Ordering::SeqCst));
    }
}

#[async_trait::async_trait]
impl MediaPipeline for OutputOwnedMediaPipeline {
    async fn prepare(&self, spec: &PipelineSpecification) -> PortResult<()> {
        let mut operations = self.operations.lock().await;
        if operations
            .get(&spec.pipeline_id)
            .is_some_and(|current| current.specification != *spec)
        {
            return Err(PortError {
                code: "output_prepare_conflict",
                message: "stop the previous output before preparing a different assignment"
                    .to_owned(),
            });
        }
        self.ownership.prepare(spec).await?;
        let operation = operations
            .entry(spec.pipeline_id)
            .or_insert_with(|| OutputOperation {
                specification: spec.clone(),
                prepared: false,
                start_attempted: false,
            });
        operation.prepared = false;
        self.media.prepare(spec).await?;
        operation.prepared = true;
        Ok(())
    }

    async fn start(&self, pipeline_id: Uuid, generation: i64) -> PortResult<()> {
        let mut operations = self.operations.lock().await;
        let operation = operations
            .get_mut(&pipeline_id)
            .filter(|operation| {
                operation.prepared && operation.specification.assignment_generation == generation
            })
            .ok_or_else(|| PortError {
                code: "output_not_prepared",
                message: "output start requires the prepared assignment generation".to_owned(),
            })?;
        operation.start_attempted = true;
        self.ownership.start(&operation.specification).await?;
        self.media.start(pipeline_id, generation).await
    }

    async fn recover_stream(&self, spec: &PipelineSpecification) -> PortResult<()> {
        let mut operations = self.operations.lock().await;
        let operation = operations
            .get_mut(&spec.pipeline_id)
            .filter(|operation| operation.prepared && operation.specification == *spec)
            .ok_or_else(|| PortError {
                code: "stream_recovery_stale",
                message: "output recovery does not match the prepared assignment".to_owned(),
            })?;
        operation.start_attempted = true;
        self.ownership.start(spec).await?;
        self.media.recover_stream(spec).await
    }

    async fn stop(&self, pipeline_id: Uuid, generation: i64) -> PortResult<()> {
        let mut operations = self.operations.lock().await;
        if operations
            .get(&pipeline_id)
            .is_some_and(|operation| operation.start_attempted)
        {
            let claim = self.ownership.stop(pipeline_id, generation).await?;
            self.media.stop(pipeline_id, generation).await?;
            self.ownership.release(&claim).await?;
        } else {
            self.ownership
                .stop_unstarted(pipeline_id, generation)
                .await?;
            self.media.stop(pipeline_id, generation).await?;
        }
        if operations
            .get(&pipeline_id)
            .is_some_and(|operation| operation.specification.assignment_generation <= generation)
        {
            operations.remove(&pipeline_id);
        }
        Ok(())
    }

    async fn observe(&self, pipeline_id: Uuid) -> PortResult<PipelineObservation> {
        self.media.observe(pipeline_id).await
    }

    fn streaming_failure_is_retryable(
        &self,
        pipeline_id: Uuid,
        generation: i64,
    ) -> PortResult<bool> {
        self.media
            .streaming_failure_is_retryable(pipeline_id, generation)
    }

    fn supports_gpio_monitor(&self) -> bool {
        self.media.supports_gpio_monitor()
    }

    fn gpio_monitor(
        &self,
        identity: PipelineSourceIdentity,
    ) -> PortResult<Option<GpioMonitorSnapshot>> {
        self.media.gpio_monitor(identity)
    }

    async fn start_active_preview(
        self: Arc<Self>,
        identity: PipelineSourceIdentity,
        source: &SourceMediaProfile,
    ) -> PortResult<Box<dyn AudioPreview>> {
        self.media
            .clone()
            .start_active_preview(identity, source)
            .await
    }

    async fn start_reserved_preview(
        self: Arc<Self>,
        identity: PipelineSourceIdentity,
        source: &SourceMediaProfile,
    ) -> PortResult<Box<dyn AudioPreview>> {
        self.media
            .clone()
            .start_reserved_preview(identity, source)
            .await
    }
}
