use std::{
    collections::HashMap,
    sync::{Arc, Weak},
    time::Duration,
};

use arc_application::{AssignmentGenerationStore, GpioMonitorSnapshot, GpioMonitorState, PipelineSourceIdentity, PortError, PortResult, WorkerAuthenticator};
use arc_shared::{WorkerCommandAcknowledgement, WorkerCommandEnvelope, WorkerCommandOutcome};
use arc_infrastructure::assignments::PgAssignments;
use arc_worker::{
    dispatch_if_fresh, CommandDispatchResult, WorkerPreviewControl, WorkerPreviewEventKind,
    WorkerPreviewFinished, WorkerZephyrDiscovery, WorkerZephyrDiscoveryFinished,
    WorkerZephyrDiscoveryKind, ZephyrDiscoveredIdentity, MAX_PREVIEW_ERROR_CODE_BYTES,
    WorkerGpioMonitor, WorkerGpioMonitorFinished, WorkerGpioMonitorKind,
    WorkerPipelineStatus,
    MAX_PREVIEW_ERROR_MESSAGE_BYTES, WORKER_PROTOCOL_VERSION,
};
use axum::extract::ws::{close_code, CloseFrame, Message, WebSocket};
use serde::Serialize;
use sqlx::PgPool;
use tokio::sync::{mpsc, oneshot, watch, Mutex};
use uuid::Uuid;

pub(crate) const MAX_WORKER_CONTROL_MESSAGE_SIZE: usize = 64 * 1024;
const WORKER_COMMAND_ACK_TIMEOUT: Duration = Duration::from_secs(30);
const WORKER_COMMAND_QUEUE_CAPACITY: usize = 16;

pub struct WorkerCommandDispatcher {
    generation_store: Arc<dyn AssignmentGenerationStore>,
    sessions: Mutex<HashMap<Uuid, ActiveSession>>,
    pipeline_locks: Mutex<HashMap<Uuid, Weak<Mutex<()>>>>,
    lease_pool: Option<PgPool>,
}

struct ActiveSession {
    session_id: Uuid,
    zephyr_discovery: bool,
    gpio_monitor: bool,
    commands: mpsc::Sender<PendingCommand>,
    cancel: watch::Sender<bool>,
}

pub(crate) struct WorkerControlSession {
    worker_id: Uuid,
    pub(crate) session_id: Uuid,
    commands: mpsc::Receiver<PendingCommand>,
    cancelled: watch::Receiver<bool>,
}

enum PendingCommand {
    Route {
        command_id: Uuid,
        message: String,
        completion: oneshot::Sender<PortResult<()>>,
    },
    PreviewStart {
        preview_id: Uuid,
        message: String,
        completion: oneshot::Sender<PortResult<WorkerPreviewFinished>>,
    },
    PreviewStop {
        message: String,
    },
    ZephyrDiscovery {
        discovery_id: Uuid,
        message: String,
        completion: oneshot::Sender<PortResult<WorkerZephyrDiscoveryFinished>>,
    },
    GpioMonitor {
        query_id: Uuid,
        identity: PipelineSourceIdentity,
        message: String,
        completion: oneshot::Sender<PortResult<Option<GpioMonitorSnapshot>>>,
    },
}

pub(crate) struct WorkerPreviewSession {
    pub(crate) worker_id: Uuid,
    pub(crate) session_id: Uuid,
    commands: mpsc::Sender<PendingCommand>,
    pub(crate) cancelled: watch::Receiver<bool>,
}

impl WorkerPreviewSession {
    pub(crate) fn start(
        &self,
        control: WorkerPreviewControl,
        preview_id: Uuid,
    ) -> PortResult<oneshot::Receiver<PortResult<WorkerPreviewFinished>>> {
        let message = serde_json::to_string(&control).map_err(|error| {
            session_error(
                "invalid_preview_command",
                format!("preview command could not be serialized: {error}"),
            )
        })?;
        if message.len() > MAX_WORKER_CONTROL_MESSAGE_SIZE {
            return Err(session_error(
                "worker_command_too_large",
                "preview command exceeds the control message size limit",
            ));
        }
        let (completion, completed) = oneshot::channel();
        self.commands
            .try_send(PendingCommand::PreviewStart {
                preview_id,
                message,
                completion,
            })
            .map_err(command_queue_error)?;
        Ok(completed)
    }

    pub(crate) fn stop(&self, preview_id: Uuid) -> PortResult<()> {
        let control = WorkerPreviewControl::PreviewStop {
            protocol_version: WORKER_PROTOCOL_VERSION,
            worker_id: self.worker_id,
            preview_id,
        };
        let message = serde_json::to_string(&control).map_err(|error| {
            session_error(
                "invalid_preview_command",
                format!("preview stop could not be serialized: {error}"),
            )
        })?;
        self.commands
            .try_send(PendingCommand::PreviewStop { message })
            .map_err(command_queue_error)
    }
}

impl WorkerCommandDispatcher {
    pub fn new(generation_store: Arc<dyn AssignmentGenerationStore>) -> Self {
        Self {
            generation_store,
            sessions: Mutex::new(HashMap::new()),
            pipeline_locks: Mutex::new(HashMap::new()),
            lease_pool: None,
        }
    }

    pub fn new_with_lease_pool(
        generation_store: Arc<dyn AssignmentGenerationStore>,
        lease_pool: PgPool,
    ) -> Self {
        Self {
            generation_store,
            sessions: Mutex::new(HashMap::new()),
            pipeline_locks: Mutex::new(HashMap::new()),
            lease_pool: Some(lease_pool),
        }
    }

    pub async fn dispatch<T>(
        &self,
        command: WorkerCommandEnvelope<T>,
    ) -> PortResult<CommandDispatchResult>
    where
        T: Serialize + Send,
    {
        let pipeline_id = command.pipeline_id;
        let worker_id = command.worker_id;
        let command_id = command.command_id;
        let message = serde_json::to_string(&command).map_err(|error| PortError {
            code: "invalid_worker_command",
            message: format!("worker command could not be serialized: {error}"),
        })?;
        if message.len() > MAX_WORKER_CONTROL_MESSAGE_SIZE {
            return Err(session_error(
                "worker_command_too_large",
                "worker command exceeds the control message size limit",
            ));
        }
        let pipeline_lock = self.pipeline_lock(pipeline_id).await;
        let guard = Arc::clone(&pipeline_lock).lock_owned().await;
        let result = dispatch_if_fresh(
            self.generation_store.as_ref(),
            worker_id,
            command,
            |_| async move { self.send_and_wait(worker_id, command_id, message).await },
        )
        .await;
        drop(guard);
        self.remove_pipeline_lock_if_idle(pipeline_id, &pipeline_lock)
            .await;
        result
    }

    pub(crate) async fn start_session(
        &self,
        worker_id: Uuid,
        process_incarnation: Option<Uuid>,
        zephyr_discovery: bool,
        gpio_monitor: bool,
    ) -> PortResult<WorkerControlSession> {
        let session_id = Uuid::new_v4();
        if let Some(pool) = &self.lease_pool {
            sqlx::query(
                "INSERT INTO worker_control_sessions (worker_id, session_id, process_incarnation) \
                 VALUES ($1, $2, $3) \
                 ON CONFLICT (worker_id) DO UPDATE SET \
                 session_id = EXCLUDED.session_id, \
                 process_incarnation = EXCLUDED.process_incarnation, \
                 created_at = clock_timestamp(), \
                 replaced_at = clock_timestamp()",
            )
            .bind(worker_id)
            .bind(session_id)
            .bind(process_incarnation)
            .execute(pool)
            .await
            .map_err(|error| PortError {
                code: "worker_session_registration_failed",
                message: format!("worker control session lease could not be registered: {error}"),
            })?;
        }
        let (command_sender, commands) = mpsc::channel(WORKER_COMMAND_QUEUE_CAPACITY);
        let (cancel, cancelled) = watch::channel(false);
        let replaced = self.sessions.lock().await.insert(
            worker_id,
            ActiveSession {
                session_id,
                zephyr_discovery,
                gpio_monitor,
                commands: command_sender,
                cancel,
            },
        );
        if let Some(replaced) = replaced {
            let _ = replaced.cancel.send(true);
        }
        Ok(WorkerControlSession {
            worker_id,
            session_id,
            commands,
            cancelled,
        })
    }

    pub(crate) async fn serve_session(
        &self,
        socket: &mut WebSocket,
        mut session: WorkerControlSession,
        authenticator: Arc<dyn WorkerAuthenticator>,
        bearer_token: String,
    ) {
        let worker_id = session.worker_id;
        let mut pending = HashMap::new();
        let mut previews: HashMap<Uuid, oneshot::Sender<PortResult<WorkerPreviewFinished>>> =
            HashMap::new();
        let mut discoveries: HashMap<Uuid, oneshot::Sender<PortResult<WorkerZephyrDiscoveryFinished>>> =
            HashMap::new();
        let mut gpio_queries: HashMap<Uuid, (PipelineSourceIdentity, oneshot::Sender<PortResult<Option<GpioMonitorSnapshot>>>)> =
            HashMap::new();
        let mut credential_check = tokio::time::interval_at(
            tokio::time::Instant::now() + Duration::from_secs(1),
            Duration::from_secs(1),
        );
        credential_check.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        let close_reason = loop {
            tokio::select! {
                _ = credential_check.tick() => {
                    if let Err(error) = authenticator.authenticate(worker_id, &bearer_token).await {
                        tracing::warn!(%worker_id, code = error.code, "closing worker session after credential revocation or provider failure");
                        break Some("worker credential revoked");
                    }
                }
                cancellation = session.cancelled.changed() => {
                    if cancellation.is_err() || *session.cancelled.borrow() {
                        break Some("worker session replaced");
                    }
                }
                command = session.commands.recv() => {
                    let Some(command) = command else {
                        break Some("worker command session unavailable");
                    };
                    let message = match command {
                        PendingCommand::Route { command_id, message, completion } => {
                            let accepts_starting = serde_json::from_str::<WorkerCommandEnvelope<arc_worker::WorkerCommand>>(&message)
                                .is_ok_and(|command| matches!(command.payload,
                                    arc_worker::WorkerCommand::Start { specification }
                                    if matches!(specification.configuration["destination"]["kind"].as_str(), Some("hls" | "icecast"))));
                            pending.insert(command_id, (accepts_starting, completion));
                            message
                        }
                        PendingCommand::PreviewStart { preview_id, message, completion } => {
                            if previews.contains_key(&preview_id) {
                                let _ = completion.send(Err(session_error("duplicate_preview", "preview identity is already active")));
                                continue;
                            }
                            previews.insert(preview_id, completion);
                            message
                        }
                        PendingCommand::PreviewStop { message } => message,
                        PendingCommand::ZephyrDiscovery { discovery_id, message, completion } => {
                            if discoveries.contains_key(&discovery_id) {
                                let _ = completion.send(Err(session_error("duplicate_discovery", "discovery identity is already active")));
                                continue;
                            }
                            discoveries.insert(discovery_id, completion);
                            message
                        },
                        PendingCommand::GpioMonitor { query_id, identity, message, completion } => {
                            if gpio_queries.contains_key(&query_id) {
                                let _ = completion.send(Err(session_error("duplicate_gpio_query", "GPIO query identity is already active")));
                                continue;
                            }
                            gpio_queries.insert(query_id, (identity, completion));
                            message
                        },
                    };
                    if let Err(error) = socket.send(Message::Text(message.into())).await {
                        tracing::debug!(%worker_id, %error, "failed to send worker command");
                        break Some("worker command delivery failed");
                    }
                }
                message = socket.recv() => {
                    match message {
                        Some(Ok(Message::Ping(payload))) => {
                            if let Err(error) = socket.send(Message::Pong(payload)).await {
                                tracing::debug!(%worker_id, %error, "failed to respond to worker ping");
                                break None;
                            }
                        }
                        Some(Ok(Message::Pong(_))) => {}
                        Some(Ok(Message::Close(_))) | None => break None,
                        Some(Ok(Message::Text(text))) => {
                            if let Ok(event) = serde_json::from_str::<WorkerGpioMonitorFinished>(text.as_str()) {
                                if event.kind != WorkerGpioMonitorKind::GpioMonitorFinished
                                    || event.protocol_version != WORKER_PROTOCOL_VERSION
                                    || event.worker_id != worker_id || event.query_id.is_nil()
                                    || event.error_code.as_ref().is_some_and(|s| s.is_empty() || s.len() > MAX_PREVIEW_ERROR_CODE_BYTES)
                                    || event.error_message.as_ref().is_some_and(|s| s.is_empty() || s.len() > MAX_PREVIEW_ERROR_MESSAGE_BYTES)
                                    || event.error_code.is_some() != event.error_message.is_some()
                                    || (event.error_code.is_some() && event.snapshot.is_some())
                                {
                                    break Some("invalid worker GPIO status event");
                                }
                                if let Some((identity, completion)) = gpio_queries.remove(&event.query_id) {
                                    if event.identity != identity || event.snapshot.as_ref().is_some_and(|snapshot| !Self::valid_gpio_snapshot(snapshot, identity)) {
                                        break Some("invalid worker GPIO status identity");
                                    }
                                    let result = match (event.error_code, event.error_message) {
                                        (Some(code), Some(message)) => Err(session_error("gpio_monitor_failed", format!("{code}: {message}"))),
                                        _ => Ok(event.snapshot),
                                    };
                                    let _ = completion.send(result);
                                }
                                continue;
                            }
                            if let Ok(event) = serde_json::from_str::<WorkerZephyrDiscoveryFinished>(text.as_str()) {
                                if event.kind != WorkerZephyrDiscoveryKind::ZephyrDiscoveryFinished
                                    || event.protocol_version != WORKER_PROTOCOL_VERSION
                                    || event.worker_id != worker_id || event.discovery_id.is_nil()
                                    || event.identity.as_ref().is_some_and(|identity| identity.source_port == 0)
                                    || event.error_code.as_ref().is_some_and(|s| s.is_empty() || s.len() > MAX_PREVIEW_ERROR_CODE_BYTES)
                                    || event.error_message.as_ref().is_some_and(|s| s.is_empty() || s.len() > MAX_PREVIEW_ERROR_MESSAGE_BYTES)
                                    || event.error_code.is_some() != event.error_message.is_some()
                                    || event.identity.is_some() == event.error_code.is_some()
                                {
                                    break Some("invalid worker Zephyr discovery event");
                                }
                                if let Some(completion) = discoveries.remove(&event.discovery_id) {
                                    let _ = completion.send(Ok(event));
                                }
                                continue;
                            }
                            if let Ok(event) = serde_json::from_str::<WorkerPreviewFinished>(text.as_str()) {
                                if event.kind != WorkerPreviewEventKind::PreviewFinished
                                    || event.protocol_version != WORKER_PROTOCOL_VERSION
                                    || event.worker_id != worker_id || event.preview_id.is_nil()
                                    || event.error_code.as_ref().is_some_and(|s| s.is_empty() || s.len() > MAX_PREVIEW_ERROR_CODE_BYTES)
                                    || event.error_message.as_ref().is_some_and(|s| s.is_empty() || s.len() > MAX_PREVIEW_ERROR_MESSAGE_BYTES)
                                    || event.error_code.is_some() != event.error_message.is_some()
                                {
                                    break Some("invalid worker preview event");
                                }
                                if let Some(completion) = previews.remove(&event.preview_id) {
                                    let _ = completion.send(Ok(event));
                                }
                                continue;
                            }
                            if serde_json::from_str::<serde_json::Value>(text.as_str()).ok()
                                .is_some_and(|value| value["kind"] == "pipeline_status")
                            {
                                let event = serde_json::from_str::<WorkerPipelineStatus>(text.as_str());
                                let Ok(event) = event else {
                                    break Some("invalid worker pipeline status");
                                };
                                if event.protocol_version != WORKER_PROTOCOL_VERSION
                                    || event.worker_id != worker_id || event.assignment_id.is_nil()
                                    || event.observation.pipeline_id.is_nil()
                                    || event.observation.assignment_generation <= 0
                                    || !matches!(event.observation.state,
                                        arc_application::PipelineObservedState::Preparing
                                        | arc_application::PipelineObservedState::Running
                                        | arc_application::PipelineObservedState::Degraded
                                        | arc_application::PipelineObservedState::Failed)
                                    || event.observation.health_reasons.len() > 8
                                    || event.observation.health_reasons.iter().any(|reason| reason.is_empty() || reason.len() > 1024)
                                {
                                    break Some("invalid worker pipeline status");
                                }
                                let Some(pool) = &self.lease_pool else {
                                    break Some("pipeline observation persistence unavailable");
                                };
                                match PgAssignments::new(pool.clone()).record_streaming_start_observation(
                                    worker_id, session.session_id, event.assignment_id, &event.observation,
                                ).await {
                                    Ok(true) => {
                                        if matches!(event.observation.state, arc_application::PipelineObservedState::Failed) {
                                            tracing::warn!(%worker_id, assignment_id = %event.assignment_id, reasons = ?event.observation.health_reasons, "streaming pipeline failed");
                                        }
                                    }
                                    Ok(false) => tracing::debug!(%worker_id, assignment_id = %event.assignment_id, "ignored duplicate or superseded streaming observation"),
                                    Err(error) => {
                                        tracing::warn!(%worker_id, code = error.code, message = %error.message, "could not persist streaming startup observation");
                                        break Some("pipeline observation persistence failed");
                                    }
                                }
                                continue;
                            }
                            let acknowledgement =
                                serde_json::from_str::<WorkerCommandAcknowledgement>(text.as_str());
                            let Ok(acknowledgement) = acknowledgement else {
                                break Some("invalid worker command acknowledgement");
                            };
                            if acknowledgement.validate_for_worker(worker_id).is_err()
                            {
                                break Some("invalid worker command acknowledgement");
                            }
                            let Some((accepts_starting, completion)) = pending.remove(&acknowledgement.command_id) else {
                                break Some("unknown worker command acknowledgement");
                            };
                            if acknowledgement.outcome == WorkerCommandOutcome::Starting && !accepts_starting {
                                let _ = completion.send(Err(session_error(
                                    "invalid_worker_command_acknowledgement",
                                    "only HLS and Icecast Start commands may report starting",
                                )));
                                break Some("invalid pending-start acknowledgement");
                            }
                            let result = match acknowledgement.outcome {
                                WorkerCommandOutcome::Completed | WorkerCommandOutcome::Starting => Ok(()),
                                WorkerCommandOutcome::Stale => Err(session_error(
                                    "stale_worker_command",
                                    "worker rejected a stale command generation",
                                )),
                                WorkerCommandOutcome::Failed => Err(session_error(
                                    "worker_command_failed",
                                    format!(
                                        "{}: {}",
                                        acknowledgement.error_code.as_deref().unwrap_or(
                                            "worker_command_failed"
                                        ),
                                        acknowledgement.error_message.as_deref().unwrap_or(
                                            "worker reported an execution failure"
                                        )
                                    ),
                                )),
                            };
                            let _ = completion.send(result);
                        }
                        Some(Ok(Message::Binary(_))) => {
                            break Some("unsupported worker control message");
                        }
                        Some(Err(error)) => {
                            tracing::debug!(%worker_id, %error, "worker control session ended with an error");
                            break None;
                        }
                    }
                }
            }
        };

        if let Some(reason) = close_reason {
            close_worker_control(socket, reason).await;
        }
        for (_, (_, completion)) in pending {
            let _ = completion.send(Err(session_error(
                "worker_session_ended",
                "worker control session ended before command completion",
            )));
        }
        for (_, completion) in previews {
            let _ = completion.send(Err(session_error(
                "worker_session_ended",
                "worker control session ended before preview completion",
            )));
        }
        for (_, completion) in discoveries {
            let _ = completion.send(Err(session_error(
                "worker_session_ended",
                "worker control session ended before Zephyr discovery completed",
            )));
        }
        for (_, (_, completion)) in gpio_queries {
            let _ = completion.send(Err(session_error("worker_session_ended", "worker control session ended before GPIO status completed")));
        }
        self.unregister_session(worker_id, session.session_id).await;
    }

    pub(crate) async fn gpio_monitor(&self, identity: PipelineSourceIdentity) -> PortResult<Option<GpioMonitorSnapshot>> {
        let (worker_id, session_id, commands) = {
            let sessions = self.sessions.lock().await;
            if sessions.len() != 1 {
                return Err(session_error("gpio_monitor_worker_unavailable", "GPIO monitoring requires exactly one connected worker"));
            }
            let (worker_id, session) = sessions.iter().next().expect("one session");
            if !session.gpio_monitor {
                return Err(session_error("gpio_monitor_worker_unsupported", "The connected worker does not support GPIO monitoring"));
            }
            (*worker_id, session.session_id, session.commands.clone())
        };
        if !self.is_current_session(worker_id, session_id).await? {
            return Err(session_error("worker_session_replaced", "worker control session was replaced"));
        }
        let query_id = Uuid::new_v4();
        let query = WorkerGpioMonitor {
            kind: WorkerGpioMonitorKind::GpioMonitor,
            protocol_version: WORKER_PROTOCOL_VERSION,
            worker_id,
            query_id,
            identity,
        };
        let message = serde_json::to_string(&query)
            .map_err(|error| session_error("invalid_gpio_monitor_command", error.to_string()))?;
        let (completion, completed) = oneshot::channel();
        commands.try_send(PendingCommand::GpioMonitor { query_id, identity, message, completion })
            .map_err(command_queue_error)?;
        let result = tokio::time::timeout(Duration::from_secs(5), completed).await
            .map_err(|_| session_error("gpio_monitor_timeout", "worker GPIO status did not complete in time"))?
            .map_err(|_| session_error("worker_session_ended", "worker GPIO status was interrupted"))??;
        if !self.is_current_session(worker_id, session_id).await? {
            return Err(session_error("worker_session_replaced", "worker control session was replaced during GPIO status"));
        }
        Ok(result)
    }

    pub(crate) async fn discover_zephyr(
        &self,
        bind_address: std::net::IpAddr,
        port: u16,
        sender_address: std::net::IpAddr,
        gpio_payload_type: u8,
    ) -> PortResult<ZephyrDiscoveredIdentity> {
        let (worker_id, session_id, commands) = {
            let sessions = self.sessions.lock().await;
            if sessions.len() != 1 {
                return Err(session_error(
                    "zephyr_discovery_worker_unavailable",
                    "Discovery requires exactly one connected worker; select a worker when multi-worker discovery is supported",
                ));
            }
            let (worker_id, session) = sessions.iter().next().expect("one session");
            if !session.zephyr_discovery {
                return Err(session_error(
                    "zephyr_discovery_worker_unsupported",
                    "The connected worker does not support Zephyr discovery",
                ));
            }
            (*worker_id, session.session_id, session.commands.clone())
        };
        if !self.is_current_session(worker_id, session_id).await? {
            return Err(session_error(
                "worker_session_replaced",
                "worker control session was replaced",
            ));
        }
        let discovery_id = Uuid::new_v4();
        let control = WorkerZephyrDiscovery {
            kind: WorkerZephyrDiscoveryKind::ZephyrDiscover,
            protocol_version: WORKER_PROTOCOL_VERSION,
            worker_id,
            discovery_id,
            bind_address,
            port,
            sender_address,
            gpio_payload_type: Some(gpio_payload_type),
        };
        let message = serde_json::to_string(&control)
            .map_err(|error| session_error("invalid_zephyr_discovery_command", error.to_string()))?;
        let (completion, completed) = oneshot::channel();
        commands
            .try_send(PendingCommand::ZephyrDiscovery {
                discovery_id,
                message,
                completion,
            })
            .map_err(command_queue_error)?;
        let event = tokio::time::timeout(Duration::from_secs(15), completed)
            .await
            .map_err(|_| {
                session_error(
                    "zephyr_discovery_timeout",
                    "worker discovery did not complete in time",
                )
            })?
            .map_err(|_| session_error("worker_session_ended", "worker discovery was interrupted"))??;
        if !self.is_current_session(worker_id, session_id).await? {
            return Err(session_error(
                "worker_session_replaced",
                "worker control session was replaced during discovery",
            ));
        }
        match (event.identity, event.error_code, event.error_message) {
            (Some(identity), None, None) => Ok(identity),
            (None, Some(code), Some(message)) => Err(session_error(
                "zephyr_discovery_failed",
                format!("{code}: {message}"),
            )),
            _ => Err(session_error(
                "invalid_zephyr_discovery_result",
                "worker discovery result was invalid",
            )),
        }
    }

    fn valid_gpio_snapshot(snapshot: &GpioMonitorSnapshot, identity: PipelineSourceIdentity) -> bool {
        snapshot.source_id == identity.source_id
            && snapshot.source_revision == identity.source_revision
            && !snapshot.instance_id.is_nil()
            && snapshot.recent_events.len() <= 32
            && snapshot.logical_mask.is_none_or(|mask| mask <= 0x1f)
            && match snapshot.state {
                GpioMonitorState::Healthy => snapshot.logical_mask.is_some() && snapshot.last_received_at.is_some(),
                GpioMonitorState::Warning => snapshot.logical_mask.is_none() || snapshot.last_received_at.is_some(),
                GpioMonitorState::Awaiting | GpioMonitorState::Stale | GpioMonitorState::Disabled => snapshot.logical_mask.is_none(),
            }
            && snapshot.recent_events.iter().all(|event| event.source_id == identity.source_id)
            && snapshot.last_packet_fields.as_ref().is_none_or(|fields| {
                fields.group_field_offset.is_none_or(|offset| {
                    (1..=7).contains(&offset)
                        && fields.expected_provider_fields[usize::from(offset - 1)].is_some()
                })
            })
            && snapshot.software_outputs.as_ref().is_none_or(|outputs| {
                let mut used = 0u8;
                let valid_mapping = outputs.mapping.into_iter().flatten().all(|pin| {
                    if pin >= 5 || used & (1 << pin) != 0 {
                        return false;
                    }
                    used |= 1 << pin;
                    true
                });
                valid_mapping && used != 0
                    && outputs.states.iter().enumerate().all(|(pin, state)| {
                        state.is_none() || used & (1 << pin) != 0
                    })
                    && outputs.recent_actions.len() <= 32
                    && outputs.recent_actions.iter().all(|action| {
                        !action.source_event_id.is_nil()
                            && action.input_pin < 5
                            && outputs.mapping[usize::from(action.input_pin)] == Some(action.output_pin)
                            && (!action.logical_state || action.observed_pulse_duration_ms.is_none())
                    })
            })
    }

    pub(crate) async fn discard_session(&self, session: WorkerControlSession) {
        let worker_id = session.worker_id;
        let session_id = session.session_id;
        drop(session);
        self.unregister_session(worker_id, session_id).await;
    }

    async fn send_and_wait(
        &self,
        worker_id: Uuid,
        command_id: Uuid,
        message: String,
    ) -> PortResult<()> {
        let (session_id, sender) = self
            .sessions
            .lock()
            .await
            .get(&worker_id)
            .map(|session| (session.session_id, session.commands.clone()))
            .ok_or_else(|| {
                session_error(
                    "worker_session_unavailable",
                    "worker has no active control session",
                )
            })?;
        if let Some(pool) = &self.lease_pool {
            let current: Option<Uuid> = sqlx::query_scalar(
                "SELECT session_id FROM worker_control_sessions WHERE worker_id = $1",
            )
            .bind(worker_id)
            .fetch_optional(pool)
            .await
            .map_err(|error| PortError {
                code: "worker_session_registration_failed",
                message: format!("worker control session lease could not be read: {error}"),
            })?;
            if current != Some(session_id) {
                return Err(session_error(
                    "worker_session_replaced",
                    "worker control session was replaced by another API instance",
                ));
            }
        }
        let (completion, completed) = oneshot::channel();
        sender
            .try_send(PendingCommand::Route {
                command_id,
                message,
                completion,
            })
            .map_err(command_queue_error)?;

        match tokio::time::timeout(WORKER_COMMAND_ACK_TIMEOUT, completed).await {
            Ok(Ok(result)) => result,
            Ok(Err(_)) => Err(session_error(
                "worker_session_ended",
                "worker control session ended before command completion",
            )),
            Err(_) => Err(session_error(
                "worker_command_ack_timeout",
                "worker command completion was not acknowledged in time",
            )),
        }
    }

    pub(crate) async fn preview_session(
        &self,
        worker_id: Uuid,
    ) -> PortResult<WorkerPreviewSession> {
        let handle = self
            .sessions
            .lock()
            .await
            .get(&worker_id)
            .map(|session| WorkerPreviewSession {
                worker_id,
                session_id: session.session_id,
                commands: session.commands.clone(),
                cancelled: session.cancel.subscribe(),
            })
            .ok_or_else(|| {
                session_error(
                    "worker_session_unavailable",
                    "worker has no active control session",
                )
            })?;
        if !self
            .is_current_session(worker_id, handle.session_id)
            .await?
        {
            return Err(session_error(
                "worker_session_replaced",
                "worker control session was replaced",
            ));
        }
        Ok(handle)
    }

    pub(crate) async fn cancel_preview_session(
        &self,
        worker_id: Uuid,
        session_id: Uuid,
    ) -> PortResult<()> {
        if let Some(session) = self.sessions.lock().await.get(&worker_id) {
            if session.session_id == session_id {
                session.cancel.send(true).map_err(|_| {
                    session_error(
                        "worker_session_ended",
                        "worker control session could not be cancelled",
                    )
                })?;
            }
        }
        Ok(())
    }

    pub(crate) async fn is_current_session(
        &self,
        worker_id: Uuid,
        session_id: Uuid,
    ) -> PortResult<bool> {
        if !self
            .sessions
            .lock()
            .await
            .get(&worker_id)
            .is_some_and(|session| session.session_id == session_id)
        {
            return Ok(false);
        }
        if let Some(pool) = &self.lease_pool {
            let current: Option<Uuid> = sqlx::query_scalar(
                "SELECT session_id FROM worker_control_sessions WHERE worker_id = $1",
            )
            .bind(worker_id)
            .fetch_optional(pool)
            .await
            .map_err(|error| {
                session_error(
                    "worker_session_registration_failed",
                    format!("worker session lease could not be read: {error}"),
                )
            })?;
            return Ok(current == Some(session_id));
        }
        Ok(true)
    }

    async fn pipeline_lock(&self, pipeline_id: Uuid) -> Arc<Mutex<()>> {
        let mut locks = self.pipeline_locks.lock().await;
        locks.retain(|_, lock| lock.strong_count() > 0);
        if let Some(lock) = locks.get(&pipeline_id).and_then(Weak::upgrade) {
            return lock;
        }
        let lock = Arc::new(Mutex::new(()));
        locks.insert(pipeline_id, Arc::downgrade(&lock));
        lock
    }

    async fn remove_pipeline_lock_if_idle(&self, pipeline_id: Uuid, lock: &Arc<Mutex<()>>) {
        if Arc::strong_count(lock) != 1 {
            return;
        }
        let mut locks = self.pipeline_locks.lock().await;
        let current = locks.get(&pipeline_id).and_then(Weak::upgrade);
        let is_current = current
            .as_ref()
            .is_some_and(|current| Arc::ptr_eq(current, lock));
        drop(current);
        if is_current && Arc::strong_count(lock) == 1 {
            locks.remove(&pipeline_id);
        }
    }

    async fn unregister_session(&self, worker_id: Uuid, session_id: Uuid) {
        let mut sessions = self.sessions.lock().await;
        if sessions
            .get(&worker_id)
            .is_some_and(|session| session.session_id == session_id)
        {
            sessions.remove(&worker_id);
        }
        drop(sessions);
        if let Some(pool) = &self.lease_pool {
            let _ = sqlx::query(
                "DELETE FROM worker_control_sessions \
                 WHERE worker_id = $1 AND session_id = $2",
            )
            .bind(worker_id)
            .bind(session_id)
            .execute(pool)
            .await;
        }
    }
}

fn command_queue_error(error: mpsc::error::TrySendError<PendingCommand>) -> PortError {
    match error {
        mpsc::error::TrySendError::Full(_) => {
            session_error("worker_session_busy", "worker command queue is full")
        }
        mpsc::error::TrySendError::Closed(_) => session_error(
            "worker_session_unavailable",
            "worker control session is no longer available",
        ),
    }
}

fn session_error(code: &'static str, message: impl Into<String>) -> PortError {
    PortError {
        code,
        message: message.into(),
    }
}

async fn close_worker_control(socket: &mut WebSocket, reason: &'static str) {
    let frame = CloseFrame {
        code: close_code::POLICY,
        reason: reason.into(),
    };
    if let Err(error) = socket.send(Message::Close(Some(frame))).await {
        tracing::debug!(%error, "failed to close worker control session cleanly");
    }
}
