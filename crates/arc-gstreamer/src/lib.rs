use std::{
    collections::{HashMap, HashSet},
    sync::{
        atomic::{AtomicBool, AtomicI32, AtomicU64, Ordering},
        Arc, Mutex,
    },
    time::{Duration, Instant},
};

use arc_application::{
    AudioPreview, GpioMonitorSnapshot, GpioMonitorState, MediaPipeline, PipelineObservation, PipelineObservedState,
    PipelineSourceIdentity, PipelineSpecification, PortError, PortResult, SignalEvent,
    SoftwareGpioAction, SoftwareGpioSnapshot,
};
use arc_domain::{
    estimate_pipeline_requirements, DestinationMediaProfile, MediaPath, SourceMediaProfile,
    SrtMode, WorkerCapabilities,
};
use async_trait::async_trait;
use chrono::Utc;
use gstreamer as gst;
use gstreamer::prelude::*;
use gstreamer_app::{AppSink, AppSinkCallbacks, AppSrc};
use serde::Deserialize;
use tokio::sync::mpsc::{self, error::TrySendError, Receiver};
use uuid::Uuid;

const STATE_CHANGE_TIMEOUT: Duration = Duration::from_secs(5);
const BRANCH_QUEUE_MAX_BUFFERS: u32 = 100;
const PREVIEW_QUEUE_PACKETS: usize = 16;
const PREVIEW_PACKET_BYTES: usize = 4096;
const MAX_ACTIVE_PREVIEWS: usize = 8;
const ZEPHYR_STOP_TIMEOUT: Duration = Duration::from_secs(2);
const ZEPHYR_APPSRC_MAX_BYTES: u64 = 16 * 1024;
const SOFTWARE_GPIO_HISTORY: usize = 32;
const SOFTWARE_GPIO_SCHEDULE_LIMIT: usize = 256;

struct PendingGpioTransition {
    event: SignalEvent,
    debounce_deadline: Instant,
    dispatch_deadline: Instant,
    state: bool,
    sequence: u64,
}

struct SoftwareGpioDebouncer {
    delay: Duration,
    origin: Instant,
    epoch: u64,
    timing_mode: arc_domain::ZephyrTimingMode,
    timing_offset_ms: i64,
    audio_buffer_ms: u32,
    audio_clock: Option<(u32, Instant)>,
    stable: [Option<bool>; 5],
    pending: [Option<PendingGpioTransition>; 5],
    scheduled: Vec<PendingGpioTransition>,
    sequence: u64,
}

impl SoftwareGpioDebouncer {
    fn new(
        delay: Duration,
        origin: Instant,
        timing_mode: arc_domain::ZephyrTimingMode,
        timing_offset_ms: i64,
        audio_buffer_ms: u32,
    ) -> Self {
        Self {
            delay,
            origin,
            epoch: 0,
            timing_mode,
            timing_offset_ms,
            audio_buffer_ms,
            audio_clock: None,
            stable: [None; 5],
            pending: std::array::from_fn(|_| None),
            scheduled: Vec::new(),
            sequence: 0,
        }
    }

    fn observe_audio(&mut self, rtp_timestamp: Option<u32>, discontinuity: bool) -> bool {
        let reset_gpio = discontinuity && self.timing_mode != arc_domain::ZephyrTimingMode::Arrival;
        let Some(timestamp) = rtp_timestamp else {
            if discontinuity {
                self.audio_clock = None;
            }
            return reset_gpio;
        };
        if self.audio_clock.is_none() || discontinuity {
            self.audio_clock = Some((timestamp, Instant::now()));
        }
        reset_gpio
    }

    fn synchronized_deadline(
        &self,
        event: &SignalEvent,
        received: Instant,
    ) -> Option<(Instant, i64, &'static str)> {
        if self.timing_mode == arc_domain::ZephyrTimingMode::Arrival {
            return None;
        }
        let timestamp = u32::try_from(event.media_timestamp? as u64).ok()?;
        let (origin_timestamp, origin_instant) = self.audio_clock?;
        let difference = timestamp.wrapping_sub(origin_timestamp);
        if difference > 0x7fff_ffff {
            return Some((received, 0, "unhealthy"));
        }
        let rtp_ms = i64::from(difference) * 1000 / 48_000;
        let buffer_ms = if self.timing_mode == arc_domain::ZephyrTimingMode::DecodedPlayout {
            i64::from(self.audio_buffer_ms)
        } else {
            0
        };
        let offset = if self.timing_mode == arc_domain::ZephyrTimingMode::ConfiguredOffset {
            self.timing_offset_ms
        } else {
            self.timing_offset_ms
        };
        let target_ms = rtp_ms + buffer_ms + offset;
        let deadline = if target_ms >= 0 {
            origin_instant.checked_add(Duration::from_millis(target_ms as u64))?
        } else {
            origin_instant.checked_sub(Duration::from_millis((-target_ms) as u64))?
        };
        Some((deadline, target_ms, "healthy"))
    }

    fn reset_if_changed(&mut self, epoch: u64) {
        if self.epoch != epoch {
            self.epoch = epoch;
            self.stable = [None; 5];
            self.pending = std::array::from_fn(|_| None);
            self.scheduled.clear();
        }
    }

    fn deadline(&self) -> Option<Instant> {
        self.pending.iter().flatten().map(|pending| pending.debounce_deadline)
            .chain(self.scheduled.iter().map(|scheduled| scheduled.dispatch_deadline))
            .min()
    }

    fn due(&mut self, now: Instant, epoch: u64) -> PortResult<Vec<SignalEvent>> {
        self.reset_if_changed(epoch);
        self.scheduled.sort_by_key(|transition| (transition.dispatch_deadline, transition.sequence));
        let count = self.scheduled.partition_point(|transition| transition.dispatch_deadline <= now);
        let mut due: Vec<_> = self.scheduled.drain(..count).collect();
        for pin in 0..self.pending.len() {
            if self.pending[pin].as_ref().is_some_and(|pending| pending.debounce_deadline <= now) {
                let transition = self.pending[pin].take().expect("pending transition was checked");
                self.stable[pin] = Some(transition.state);
                self.schedule(transition)?;
            }
        }
        self.scheduled.sort_by_key(|transition| (transition.dispatch_deadline, transition.sequence));
        let count = self.scheduled.partition_point(|transition| transition.dispatch_deadline <= now);
        due.extend(self.scheduled.drain(..count));
        due.sort_by_key(|transition| (transition.dispatch_deadline, transition.sequence));
        Ok(due.into_iter().map(|transition| transition.event).collect())
    }

    fn schedule(&mut self, mut transition: PendingGpioTransition) -> PortResult<()> {
        if self.scheduled.len() >= SOFTWARE_GPIO_SCHEDULE_LIMIT {
            return Err(pipeline_error("gpio_schedule_overflow", "software GPIO schedule is full"));
        }
        let pin = transition.event.attributes["pin"].as_u64();
        if let Some(previous) = self.scheduled.iter()
            .filter(|previous| previous.event.attributes["pin"].as_u64() == pin)
            .map(|previous| previous.dispatch_deadline)
            .max()
        {
            transition.dispatch_deadline = transition.dispatch_deadline.max(previous);
        }
        self.scheduled.push(transition);
        Ok(())
    }

    fn observe(&mut self, event: SignalEvent, epoch: u64) -> PortResult<Vec<SignalEvent>> {
        self.reset_if_changed(epoch);
        if event.event_type == "zephyr_gpio_discontinuity" {
            self.stable = [None; 5];
            self.pending = std::array::from_fn(|_| None);
            self.scheduled.clear();
            return Ok(vec![event]);
        }
        if event.event_type != "zephyr_gpio_transition" {
            return Err(pipeline_error("invalid_gpio_event", "unexpected GPIO event type"));
        }
        let event_epoch = event.attributes["executionEpoch"].as_u64()
            .ok_or_else(|| pipeline_error("invalid_gpio_event", "GPIO event has no execution epoch"))?;
        if event_epoch != epoch {
            return Ok(Vec::new());
        }
        let pin = event.attributes["pin"].as_u64().filter(|pin| *pin < 5)
            .ok_or_else(|| pipeline_error("invalid_gpio_event", "GPIO event pin is invalid"))? as usize;
        let state = event.logical_state
            .ok_or_else(|| pipeline_error("invalid_gpio_event", "GPIO event has no logical state"))?;
        let received_ns = event.attributes["receivedMonotonicNs"].as_u64()
            .ok_or_else(|| pipeline_error("invalid_gpio_event", "GPIO event has no monotonic receive time"))?;
        let received = self.origin.checked_add(Duration::from_nanos(received_ns))
            .ok_or_else(|| pipeline_error("gpio_clock_overflow", "GPIO receive time exceeds the supported clock range"))?;
        let debounce_deadline = received.checked_add(self.delay)
            .ok_or_else(|| pipeline_error("gpio_clock_overflow", "GPIO debounce deadline exceeds the supported clock range"))?;
        let mut dispatch_deadline = debounce_deadline;
        let mut synchronized_late_ms = None;
        let mut synchronized_health = "not_required";
        if let Some((target, _target_ms, health)) = self.synchronized_deadline(&event, received) {
            synchronized_health = health;
            dispatch_deadline = target.checked_add(self.delay)
                .ok_or_else(|| pipeline_error("gpio_clock_overflow", "GPIO synchronized deadline exceeds the supported clock range"))?;
            if dispatch_deadline <= Instant::now() {
                synchronized_late_ms = Some(
                    i64::try_from(Instant::now().duration_since(dispatch_deadline).as_millis())
                        .unwrap_or(i64::MAX),
                );
            }
        } else if self.timing_mode != arc_domain::ZephyrTimingMode::Arrival {
            synchronized_health = "unavailable";
            tracing::warn!(source_id = %event.source_id, "Zephyr synchronized GPIO clock is unavailable; using arrival timing");
        }
        dispatch_deadline = dispatch_deadline.max(debounce_deadline);
        let due = self.due(received, epoch)?;
        let mut event = event;
        event.attributes["synchronizedClockHealth"] = serde_json::Value::String(synchronized_health.to_owned());
        if let Some(late_ms) = synchronized_late_ms {
            event.attributes["synchronizedLatenessMs"] = serde_json::json!(late_ms);
            event.attributes["synchronizedLatePolicy"] = serde_json::json!("dispatch_immediately");
        }
        if self.delay.is_zero() {
            self.stable[pin] = Some(state);
            let sequence = self.sequence;
            self.sequence = self.sequence.checked_add(1)
                .ok_or_else(|| pipeline_error("gpio_schedule_overflow", "software GPIO sequence is exhausted"))?;
            self.schedule(PendingGpioTransition { event, debounce_deadline, dispatch_deadline, state, sequence })?;
            let mut result = due;
            result.extend(self.due(received, epoch)?);
            return Ok(result);
        }
        let stable = *self.stable[pin].get_or_insert(!state);
        if state == stable {
            if self.pending[pin].take().is_some() {
                tracing::info!(source_id = %event.source_id, pin, "software GPIO debounce suppressed a transient");
            }
        } else if self.pending[pin].as_ref().is_none_or(|pending| pending.state != state) {
            let sequence = self.sequence;
            self.sequence = self.sequence.checked_add(1)
                .ok_or_else(|| pipeline_error("gpio_schedule_overflow", "software GPIO sequence is exhausted"))?;
            self.pending[pin] = Some(PendingGpioTransition { event, debounce_deadline, dispatch_deadline, state, sequence });
        }
        Ok(due)
    }
}

fn dispatch_software_gpio_events(
    sender: &Option<tokio::sync::watch::Sender<GpioMonitorSnapshot>>,
    events: Vec<SignalEvent>,
    epoch: u64,
) -> PortResult<()> {
    if let Some(sender) = sender {
        for event in events {
            if event.event_type == "zephyr_gpio_discontinuity" {
                tracing::warn!(source_id = %event.source_id, reason = %event.attributes["reason"], "Zephyr GPIO state is unknown");
            }
            let mut result = Ok(());
            sender.send_modify(|snapshot| {
                if let Some(outputs) = &mut snapshot.software_outputs {
                    result = apply_software_gpio_event(outputs, &event, epoch);
                }
            });
            result?;
        }
    }
    Ok(())
}

fn disable_software_gpio(
    source_id: Uuid,
    error: &PortError,
    epoch: &AtomicU64,
    disabled: &AtomicBool,
    sender: &Option<tokio::sync::watch::Sender<GpioMonitorSnapshot>>,
) {
    tracing::error!(%source_id, code = error.code, message = %error.message, "software GPIO disabled until source restart");
    disabled.store(true, Ordering::SeqCst);
    epoch.fetch_add(1, Ordering::SeqCst);
    if let Some(sender) = sender {
        sender.send_modify(|snapshot| {
            snapshot.state = GpioMonitorState::Disabled;
            snapshot.logical_mask = None;
            if let Some(outputs) = &mut snapshot.software_outputs {
                outputs.states = [None; 5];
            }
        });
    }
}

fn apply_software_gpio_event(
    outputs: &mut SoftwareGpioSnapshot,
    event: &SignalEvent,
    epoch: u64,
) -> PortResult<()> {
    if event.event_type == "zephyr_gpio_discontinuity" {
        outputs.states = [None; 5];
        return Ok(());
    }
    if event.event_type != "zephyr_gpio_transition" {
        return Err(pipeline_error("invalid_gpio_event", "unexpected GPIO event type"));
    }
    let event_epoch = event.attributes["executionEpoch"].as_u64()
        .ok_or_else(|| pipeline_error("invalid_gpio_event", "GPIO event has no execution epoch"))?;
    if event_epoch != epoch {
        return Ok(());
    }
    let input_pin = event.attributes["pin"].as_u64()
        .filter(|pin| *pin < 5)
        .ok_or_else(|| pipeline_error("invalid_gpio_event", "GPIO event pin is invalid"))? as u8;
    let logical_state = event.logical_state
        .ok_or_else(|| pipeline_error("invalid_gpio_event", "GPIO event has no logical state"))?;
    let Some(output_pin) = outputs.mapping[usize::from(input_pin)] else {
        return Ok(());
    };
    let state = outputs.states.get_mut(usize::from(output_pin))
        .ok_or_else(|| pipeline_error("invalid_gpio_mapping", "software GPIO output pin is invalid"))?;
    *state = Some(logical_state);
    if outputs.recent_actions.len() == SOFTWARE_GPIO_HISTORY {
        outputs.recent_actions.remove(0);
        outputs.history_dropped = outputs.history_dropped.saturating_add(1);
    }
    outputs.recent_actions.push(SoftwareGpioAction {
        source_event_id: event.event_id,
        input_pin,
        output_pin,
        logical_state,
        received_at: event.received_at,
        applied_at: Utc::now(),
        observed_pulse_duration_ms: event.attributes["observedPulseDurationMs"].as_u64(),
    });
    Ok(())
}

mod zephyr;

#[cfg(all(test, target_os = "linux"))]
mod zephyr_soak;

pub use zephyr::{
    build_zephyr_adts_payload, build_zephyr_gpio_payload, build_zephyr_rtp_packet,
    summarize_zephyr_scheduled_actions, ZephyrImpairment, ZephyrReceiver, ZephyrReceiverStatistics,
    ZephyrScheduledAction, ZephyrScheduledActionSummary, ZephyrSimulatorChannel,
    ZephyrSimulatorPlan, ZephyrSimulatorSender, ZephyrSimulatorSenderConfig,
};
use zephyr::ZephyrAudioFrame;

pub struct GstreamerMediaPipeline {
    pipelines: Mutex<PipelineState>,
}

#[derive(Default)]
struct PipelineState {
    pipelines: HashMap<Uuid, ManagedPipeline>,
    source_groups: HashMap<PipelineSourceIdentity, ManagedSourceGroup>,
    previews: HashSet<Uuid>,
    reserved_previews: HashSet<Uuid>,
}

/// A bounded tap of an active shared source. Packets contain interleaved stereo
/// S16LE samples at 48 kHz.
pub struct PcmPreview {
    media: Arc<GstreamerMediaPipeline>,
    pipeline_id: Uuid,
    packets: Receiver<Vec<u8>>,
    dropped_packets: Arc<AtomicU64>,
    decode_error: Arc<Mutex<Option<PortError>>>,
    closed: bool,
}

impl PcmPreview {
    /// Wait asynchronously for audio. Cancellation does not consume a packet.
    pub async fn recv(&mut self) -> PortResult<Vec<u8>> {
        let deadline = tokio::time::sleep(Duration::from_secs(15));
        tokio::pin!(deadline);
        loop {
            self.check()?;
            tokio::select! {
                packet = self.packets.recv() => {
                    self.check()?;
                    return packet.ok_or_else(|| {
                        pipeline_error("preview_stream_ended", "preview audio stream ended unexpectedly")
                    });
                }
                _ = tokio::time::sleep(Duration::from_secs(1)) => {}
                _ = &mut deadline => return Err(pipeline_error(
                    "preview_audio_timeout",
                    "No decoded audio arrived for 15 seconds. Check sender, multicast membership/interface, port, payload type and worker decoder availability.",
                )),
            }
        }
    }

    /// Counts packets dropped at the consumer queue, not upstream queue drops.
    pub fn dropped_packets(&self) -> u64 {
        self.dropped_packets.load(Ordering::Relaxed)
    }

    pub fn check(&self) -> PortResult<()> {
        if let Some(error) = self
            .decode_error
            .lock()
            .map_err(|_| pipeline_error("preview_failed", "preview decoder state is unavailable"))?
            .clone()
        {
            return Err(error);
        }
        let mut state = self.media.lock_pipelines()?;
        let identity = state
            .pipelines
            .get(&self.pipeline_id)
            .and_then(|pipeline| pipeline.source_identity)
            .ok_or_else(|| pipeline_error("preview_closed", "preview is no longer active"))?;
        let receiver_failure = state.source_groups.get(&identity)
            .map(|group| Arc::clone(&group.zephyr_failure));
        let observed = observe_shared_group(&mut state, identity);
        if let Some(failure) = receiver_failure {
            if let Some(error) = failure.lock()
                .map_err(|_| pipeline_error("preview_failed", "Zephyr receiver failure state is unavailable"))?
                .clone()
            {
                return Err(error);
            }
        }
        observed?;
        let managed = state
            .pipelines
            .get(&self.pipeline_id)
            .ok_or_else(|| pipeline_error("preview_closed", "preview is no longer active"))?;
        if matches!(managed.observed_state, PipelineObservedState::Failed) {
            return Err(pipeline_error(
                "preview_failed",
                format!("preview failed: {}", managed.health_reasons.join("; ")),
            ));
        }
        Ok(())
    }

    pub fn close(&mut self) -> PortResult<()> {
        if !self.closed {
            let mut state = self.media.lock_pipelines()?;
            retire_pipeline(&mut state, self.pipeline_id)?;
            self.closed = true;
        }
        Ok(())
    }
}

impl Drop for PcmPreview {
    fn drop(&mut self) {
        if let Err(error) = self.close() {
            tracing::error!(code = error.code, message = %error.message, "failed to close PCM preview");
        }
    }
}

#[async_trait]
impl AudioPreview for PcmPreview {
    async fn recv(&mut self) -> PortResult<Vec<u8>> {
        PcmPreview::recv(self).await
    }

    async fn close(&mut self) -> PortResult<()> {
        PcmPreview::close(self)
    }
}

struct ManagedPipeline {
    generation: i64,
    description: String,
    pipeline: Option<gst::Pipeline>,
    source_identity: Option<PipelineSourceIdentity>,
    branch: Option<gst::Bin>,
    tee_pad: Option<gst::Pad>,
    observed_state: PipelineObservedState,
    health_reasons: Vec<String>,
    icecast_problem: Option<Arc<AtomicI32>>,
}

struct ManagedSourceGroup {
    description: String,
    pipeline: gst::Pipeline,
    tee: gst::Element,
    active_branches: HashSet<Uuid>,
    zephyr_profile: Option<SourceMediaProfile>,
    zephyr_source_identity: Option<PipelineSourceIdentity>,
    zephyr_appsrc: Option<AppSrc>,
    zephyr_task: Option<ZephyrTask>,
    zephyr_failure: Arc<Mutex<Option<PortError>>>,
}

struct ZephyrTask {
    shutdown: tokio::sync::watch::Sender<bool>,
    completion: std::sync::mpsc::Receiver<PortResult<()>>,
    receiver_thread: Option<std::thread::JoinHandle<()>>,
    gpio_monitor: Option<tokio::sync::watch::Receiver<GpioMonitorSnapshot>>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct PipelineRouteConfiguration {
    source: SourceMediaProfile,
    destination: DestinationMediaProfile,
}

impl GstreamerMediaPipeline {
    pub fn new() -> PortResult<Self> {
        gst::init().map_err(|error| {
            pipeline_error(
                "gstreamer_initialization_failed",
                format!("GStreamer initialization failed: {error}"),
            )
        })?;
        Ok(Self {
            pipelines: Mutex::new(PipelineState::default()),
        })
    }

    pub fn worker_capabilities(&self, enable_alsa: bool) -> WorkerCapabilities {
        let mut capabilities = WorkerCapabilities::default();
        Self::refresh_network_interfaces(&mut capabilities);
        let available = |elements: &[&str]| {
            elements
                .iter()
                .all(|element| gst::ElementFactory::find(element).is_some())
        };

        if enable_alsa && available(&["alsasrc", "audioconvert"]) {
            capabilities.source_adapters.insert("alsa_l16".to_owned());
            capabilities.audio_backends.insert("alsa".to_owned());
        }
        if enable_alsa && available(&["alsasink", "audioconvert"]) {
            capabilities.destination_adapters.insert("alsa_l16".to_owned());
            capabilities.audio_backends.insert("alsa".to_owned());
        }
        if available(&["udpsrc", "rtpjitterbuffer", "rtpL16depay"]) {
            capabilities.source_adapters.insert("rtp_l16".to_owned());
        }
        if available(&["udpsrc", "rtpjitterbuffer", "rtpL24depay"]) {
            capabilities.source_adapters.insert("rtp_l24".to_owned());
        }
        if available(&["udpsrc", "rtpjitterbuffer", "rtpmp2tdepay"]) {
            capabilities.source_adapters.insert("rtp_mp2t".to_owned());
        }
        if available(&["srtsrc"]) {
            capabilities
                .source_adapters
                .insert("srt_mpeg_ts".to_owned());
        }
        if available(&["udpsrc"]) {
            capabilities
                .source_adapters
                .insert("udp_mpeg_ts".to_owned());
        }
        if available(&["udpsink"]) {
            capabilities
                .destination_adapters
                .insert("udp_mpeg_ts".to_owned());
        }
        if available(&[
            "souphttpsrc", "hlsdemux", "decodebin", "typefind", "tsdemux",
            "audioconvert", "audioresample",
        ]) {
            capabilities.source_adapters.insert("hls".to_owned());
        }
        if available(&["souphttpsrc", "decodebin", "typefind", "audioconvert", "audioresample"]) {
            capabilities.source_adapters.insert("icecast".to_owned());
        }
        if available(&["hlssink2", "mpegtsmux", "splitmuxsink", "giostreamsink", "voaacenc", "aacparse", "audioconvert"]) {
            capabilities.destination_adapters.insert("hls".to_owned());
            capabilities.codecs.insert("aac-lc-encode".to_owned());
        }
        for (factory, codec) in [("mpg123audiodec", "mp3"), ("opusdec", "opus")] {
            if available(&[factory]) {
                capabilities.codecs.insert(codec.to_owned());
            }
        }
        if available(&["shout2send", "audioconvert"]) {
            capabilities.destination_adapters.insert("icecast".to_owned());
        }
        for (factories, codec) in [
            (&["lamemp3enc", "mpegaudioparse"][..], "mp3-encode"),
            (&["opusenc", "oggmux"][..], "opus-encode"),
        ] {
            if available(factories) {
                capabilities.codecs.insert(codec.to_owned());
            }
        }
        if available(&["wasapisrc", "audioconvert"]) {
            capabilities.source_adapters.insert("wasapi_l16".to_owned());
            capabilities.audio_backends.insert("wasapi".to_owned());
        }
        if available(&["wasapisink", "audioconvert"]) {
            capabilities.destination_adapters.insert("wasapi_l16".to_owned());
            capabilities.audio_backends.insert("wasapi".to_owned());
            if available(&["udpsrc", "rtpjitterbuffer", "rtpL24depay"]) {
                capabilities.media_paths.insert(MediaPath::RtpL24ToWasapiL16.as_str().to_owned());
            }
        }
        if available(&[
            "appsrc",
            "aacparse",
            "avdec_aac",
            "audioconvert",
            "audioresample",
        ]) {
            capabilities
                .source_adapters
                .insert("zephyr_connect_tcp".to_owned());
            capabilities.codecs.insert("aac-lc".to_owned());
            if available(&["queue", "identity"]) {
                capabilities
                    .source_adapters
                    .insert("zephyr_connect_rtp".to_owned());
                capabilities.signal_parsers.insert("zephyr_gpio".to_owned());
            }
        }
        if available(&["rtpL16pay", "udpsink"]) {
            capabilities
                .destination_adapters
                .insert("rtp_l16".to_owned());
        }
        if available(&["rtpL24pay", "udpsink"]) {
            capabilities
                .destination_adapters
                .insert("rtp_l24".to_owned());
        }
        if available(&["audioconvert"]) {
            for path in [
                MediaPath::AlsaL16ToRtpL24,
                MediaPath::RtpL16ToRtpL24,
                MediaPath::RtpL24ToRtpL16,
                MediaPath::RtpL24ToAlsaL16,
                MediaPath::RtpL24ToHls,
                MediaPath::RtpL24ToIcecast,
                MediaPath::HlsToRtpL24,
                MediaPath::IcecastToRtpL24,
                MediaPath::ZephyrConnectRtpToRtpL24,
                MediaPath::ZephyrConnectTcpToRtpL24,
            ] {
                capabilities.media_paths.insert(path.as_str().to_owned());
            }
        }
        if available(&["rtpL16pay"]) {
            capabilities.media_paths.insert("rtp_l16_packet_time".to_owned());
        }
        if available(&["rtpL24pay"]) {
            capabilities.media_paths.insert("rtp_l24_packet_time".to_owned());
        }
        if available(&["srtsink"]) {
            capabilities
                .destination_adapters
                .insert("srt_mpeg_ts".to_owned());
        }
        capabilities
    }

    pub fn refresh_network_interfaces(capabilities: &mut WorkerCapabilities) {
        capabilities.media_paths.retain(|name| !name.starts_with("network_interface:"));
        if !cfg!(target_os = "linux") {
            return;
        }
        for (name, network) in &sysinfo::Networks::new_with_refreshed_list() {
            if network.ip_networks().iter().any(|ip| !ip.addr.is_unspecified()) {
                capabilities.media_paths.insert(format!("network_interface:{name}"));
            }
        }
    }

    /// Attach without opening another source. The tap ends with the last route.
    pub fn start_active_pcm_preview(
        self: &Arc<Self>,
        identity: PipelineSourceIdentity,
        source: &SourceMediaProfile,
    ) -> PortResult<PcmPreview> {
        self.start_pcm_preview(identity, source, false)
    }

    fn start_pcm_preview(
        self: &Arc<Self>,
        identity: PipelineSourceIdentity,
        source: &SourceMediaProfile,
        reserved: bool,
    ) -> PortResult<PcmPreview> {
        let mpeg_ts = matches!(
            source,
            SourceMediaProfile::RtpMp2t { .. }
                | SourceMediaProfile::SrtMpegTs { .. }
                | SourceMediaProfile::UdpMpegTs { .. }
        );
        let description = shared_source_description(source)?;
        let mut state = self.lock_pipelines()?;
        if state.previews.len() >= MAX_ACTIVE_PREVIEWS {
            return Err(pipeline_error(
                "preview_capacity_exhausted",
                "this worker already has the maximum number of previews",
            ));
        }
        let group = state.source_groups.get(&identity);
        if group.is_some_and(|group| canonical_network_description(&group.description) != canonical_network_description(&description)) {
            return Err(pipeline_error(
                "source_group_configuration_conflict",
                "preview source configuration does not match the active revision",
            ));
        }
        if !reserved
            && !group.is_some_and(|group| {
                group
                    .active_branches
                    .iter()
                    .any(|id| !state.previews.contains(id))
            })
        {
            return Err(pipeline_error(
                "preview_source_inactive",
                "preview requires an active route",
            ));
        }
        let pipeline_id = Uuid::new_v4();
        let decoder = if mpeg_ts {
            "tsdemux name=preview_demux audioconvert name=preview_convert"
        } else {
            "audioconvert name=preview_convert"
        };
        let branch = format!(
            "queue name=preview_input max-size-buffers={BRANCH_QUEUE_MAX_BUFFERS} \
             max-size-bytes=262144 max-size-time=0 leaky=downstream ! {decoder} ! audioresample ! \
             audio/x-raw,format=S16LE,rate=48000,channels=2,layout=interleaved ! \
             appsink name=preview_sink sync=false async=false max-buffers=4 drop=true"
        );
        prepare_shared_pipeline_with_bindings(
            &mut state,
            pipeline_id,
            1,
            "active PCM preview".to_owned(),
            identity,
            description,
            branch,
            Some(source),
            None,
        )?;
        if matches!(source, SourceMediaProfile::ZephyrConnectRtp { .. } | SourceMediaProfile::ZephyrConnectTcp { .. }) {
            if let Err(error) = attach_zephyr_profile(&mut state, identity, source) {
                retire_pipeline(&mut state, pipeline_id)?;
                return Err(error);
            }
        }
        state.previews.insert(pipeline_id);
        if reserved {
            state.reserved_previews.insert(pipeline_id);
        }
        let decode_error = Arc::new(Mutex::new(None));
        if mpeg_ts {
            let result = state.pipelines[&pipeline_id]
                .branch
                .as_ref()
                .ok_or_else(|| {
                    pipeline_error("preview_prepare_failed", "preview branch is missing")
                })
                .and_then(|branch| configure_mpeg_preview(branch, Arc::clone(&decode_error)));
            if let Err(error) = result {
                retire_pipeline(&mut state, pipeline_id)?;
                return Err(error);
            }
        }
        let (sender, packets) = mpsc::channel(PREVIEW_QUEUE_PACKETS);
        let dropped_packets = Arc::new(AtomicU64::new(0));
        let dropped = Arc::clone(&dropped_packets);
        let sink = state.pipelines[&pipeline_id]
            .branch
            .as_ref()
            .and_then(|branch| branch.by_name("preview_sink"))
            .and_then(|sink| sink.downcast::<AppSink>().ok());
        let Some(sink) = sink else {
            retire_pipeline(&mut state, pipeline_id)?;
            return Err(pipeline_error(
                "preview_prepare_failed",
                "preview branch has no appsink",
            ));
        };
        sink.set_callbacks(
            AppSinkCallbacks::builder()
                .new_sample(move |sink| {
                    let sample = sink.pull_sample().map_err(|_| gst::FlowError::Eos)?;
                    let buffer = sample.buffer().ok_or(gst::FlowError::Error)?;
                    let bytes = buffer.map_readable().map_err(|_| gst::FlowError::Error)?;
                    if bytes.as_slice().len() % 4 != 0 {
                        return Err(gst::FlowError::Error);
                    }
                    let mut chunks = bytes.as_slice().chunks(PREVIEW_PACKET_BYTES);
                    while let Some(packet) = chunks.next() {
                        match sender.try_send(packet.to_vec()) {
                            Ok(()) => {}
                            Err(TrySendError::Full(_)) => {
                                dropped.fetch_add(1 + chunks.len() as u64, Ordering::Relaxed);
                                break;
                            }
                            Err(TrySendError::Closed(_)) => return Err(gst::FlowError::Eos),
                        }
                    }
                    Ok(gst::FlowSuccess::Ok)
                })
                .build(),
        );
        if let Err(error) = start_shared_pipeline(&mut state, pipeline_id) {
            retire_pipeline(&mut state, pipeline_id)?;
            return Err(error);
        }
        Ok(PcmPreview {
            media: Arc::clone(self),
            pipeline_id,
            packets,
            dropped_packets,
            decode_error,
            closed: false,
        })
    }

    fn lock_pipelines(&self) -> PortResult<std::sync::MutexGuard<'_, PipelineState>> {
        self.pipelines.lock().map_err(|_| {
            pipeline_error(
                "media_pipeline_state_unavailable",
                "GStreamer pipeline state lock is poisoned",
            )
        })
    }
}

#[async_trait]
impl MediaPipeline for GstreamerMediaPipeline {
    fn supports_gpio_monitor(&self) -> bool {
        true
    }

    fn gpio_monitor(&self, identity: PipelineSourceIdentity) -> PortResult<Option<GpioMonitorSnapshot>> {
        let state = self.lock_pipelines()?;
        let Some(task) = state.source_groups.get(&identity).and_then(|group| group.zephyr_task.as_ref()) else {
            return Ok(None);
        };
        let Some(monitor) = &task.gpio_monitor else {
            return Ok(None);
        };
        if task.receiver_thread.as_ref().is_some_and(|thread| thread.is_finished()) {
            return Err(pipeline_error("gpio_monitor_unavailable", "Zephyr receiver has stopped"));
        }
        let snapshot = monitor.borrow().clone();
        Ok(Some(snapshot))
    }

    async fn start_active_preview(
        self: Arc<Self>,
        identity: PipelineSourceIdentity,
        source: &SourceMediaProfile,
    ) -> PortResult<Box<dyn AudioPreview>> {
        Ok(Box::new(self.start_active_pcm_preview(identity, source)?))
    }

    async fn start_reserved_preview(
        self: Arc<Self>,
        identity: PipelineSourceIdentity,
        source: &SourceMediaProfile,
    ) -> PortResult<Box<dyn AudioPreview>> {
        Ok(Box::new(self.start_pcm_preview(identity, source, true)?))
    }

    async fn prepare(&self, specification: &PipelineSpecification) -> PortResult<()> {
        let route: PipelineRouteConfiguration =
            serde_json::from_value(specification.configuration.clone()).map_err(|error| {
                pipeline_error(
                    "invalid_pipeline_configuration",
                    format!("pipeline route configuration is invalid: {error}"),
                )
            })?;
        if matches!(route.source, SourceMediaProfile::ZephyrConnectRtp { .. } | SourceMediaProfile::ZephyrConnectTcp { .. })
            && specification.source_identity.is_none()
        {
            return Err(pipeline_error(
                "zephyr_source_identity_required",
                "Zephyr pipelines require a pinned shared source identity",
            ));
        }
        let estimate = estimate_pipeline_requirements(&route.source, &route.destination)
            .map_err(|error| pipeline_error("invalid_media_profile", error.to_string()))?;
        if estimate.requirements != specification.requirements {
            return Err(pipeline_error(
                "pipeline_requirements_mismatch",
                "pipeline requirements do not match the pinned route profiles",
            ));
        }
        let description = pipeline_description(&route.source, &route.destination)?;
        let shared = if let Some(identity) = specification.source_identity {
            if identity.source_id.is_nil() || identity.source_revision <= 0 {
                return Err(pipeline_error(
                    "invalid_pipeline_source_identity",
                    "shared source identity requires a source ID and positive revision",
                ));
            }
            Some((
                identity,
                shared_source_description(&route.source)?,
                shared_branch_description(&route.source, &route.destination)?,
            ))
        } else {
            None
        };
        let independent_pipeline = if shared.is_none() {
            let pipeline = parse_pipeline(&description)?;
            configure_network_sockets(&pipeline, Some(&route.source), Some(&route.destination))?;
            configure_hls_output(&pipeline)?;
            Some(pipeline)
        } else {
            None
        };
        let icecast_problem = independent_pipeline.as_ref()
            .map(install_icecast_problem_handler).transpose()?.flatten();

        let mut state = self.lock_pipelines()?;
        if let Some(current) = state.pipelines.get(&specification.pipeline_id) {
            if specification.assignment_generation < current.generation {
                return Err(pipeline_error(
                    "stale_pipeline_generation",
                    "pipeline preparation belongs to an older assignment generation",
                ));
            }
            if specification.assignment_generation == current.generation {
                if matches!(current.observed_state, PipelineObservedState::Stopped) {
                    return Err(pipeline_error(
                        "stale_pipeline_generation",
                        "a stopped assignment generation cannot be prepared again",
                    ));
                }
                if (!current.description.is_empty() && canonical_network_description(&current.description) != canonical_network_description(&description))
                    || current.source_identity != specification.source_identity
                {
                    return Err(pipeline_error(
                        "pipeline_generation_conflict",
                        "one assignment generation cannot prepare different media graphs",
                    ));
                }
                if (current.pipeline.is_some() || current.branch.is_some())
                    && matches!(current.observed_state, PipelineObservedState::Failed)
                {
                    return Err(pipeline_error(
                        "gstreamer_pipeline_stop_unconfirmed",
                        "failed pipeline cleanup must be confirmed before preparation",
                    ));
                }
                if current.pipeline.is_some() || current.branch.is_some() {
                    return Ok(());
                }
            }
            if specification.assignment_generation > current.generation {
                retire_pipeline(&mut state, specification.pipeline_id)?;
            }
        }

        if let Some((identity, source_description, branch_description)) = shared {
            prepare_shared_pipeline_with_bindings(
                &mut state,
                specification.pipeline_id,
                specification.assignment_generation,
                description,
                identity,
                source_description,
                branch_description,
                Some(&route.source),
                Some(&route.destination),
            )?;
            if let Some(profile) =
                matches!(&route.source, SourceMediaProfile::ZephyrConnectRtp { .. } | SourceMediaProfile::ZephyrConnectTcp { .. })
                    .then(|| route.source.clone())
            {
                if let Err(error) = attach_zephyr_profile(&mut state, identity, &profile) {
                    retire_pipeline(&mut state, specification.pipeline_id)?;
                    return Err(error);
                }
            }
        } else {
            state.pipelines.insert(
                specification.pipeline_id,
                ManagedPipeline {
                    generation: specification.assignment_generation,
                    description,
                    pipeline: independent_pipeline,
                    source_identity: None,
                    branch: None,
                    tee_pad: None,
                    observed_state: PipelineObservedState::Preparing,
                    health_reasons: Vec::new(),
                    icecast_problem,
                },
            );
        }
        Ok(())
    }

    async fn start(&self, pipeline_id: Uuid, generation: i64) -> PortResult<()> {
        let mut state = self.lock_pipelines()?;
        let managed = state.pipelines.get(&pipeline_id).ok_or_else(|| {
            pipeline_error(
                "pipeline_not_prepared",
                "pipeline must be prepared before it can start",
            )
        })?;
        if generation != managed.generation {
            return Err(pipeline_error(
                "stale_pipeline_generation",
                "pipeline start does not match the prepared generation",
            ));
        }
        if matches!(managed.observed_state, PipelineObservedState::Failed) {
            return Err(pipeline_error(
                "gstreamer_pipeline_stop_unconfirmed",
                "failed pipeline must be cleaned up and prepared before starting",
            ));
        }
        if managed.source_identity.is_some() {
            return start_shared_pipeline(&mut state, pipeline_id);
        }
        let managed = state.pipelines.get_mut(&pipeline_id).ok_or_else(|| {
            pipeline_error(
                "pipeline_not_prepared",
                "pipeline disappeared before it could start",
            )
        })?;
        let pipeline = managed.pipeline.clone().ok_or_else(|| {
            pipeline_error(
                "pipeline_not_prepared",
                "stopped pipeline must be prepared again before it can start",
            )
        })?;
        let ready = match activate_pipeline(&pipeline) {
            Ok(ready) => ready,
            Err(error) => {
                managed.observed_state = PipelineObservedState::Failed;
                managed.health_reasons = vec![error.message.clone()];
                if let Err(cleanup_error) = stop_failed_pipeline(managed) {
                    return Err(pipeline_error(
                        cleanup_error.code,
                        format!("{}; cleanup failed: {}", error.message, cleanup_error.message),
                    ));
                }
                return Err(error);
            }
        };
        set_start_observation(managed, ready);
        Ok(())
    }

    async fn stop(&self, pipeline_id: Uuid, generation: i64) -> PortResult<()> {
        let mut state = self.lock_pipelines()?;
        if state
            .pipelines
            .get(&pipeline_id)
            .is_some_and(|managed| generation < managed.generation)
        {
            return Err(pipeline_error(
                "stale_pipeline_generation",
                "pipeline stop belongs to an older assignment generation",
            ));
        }
        let Some(mut managed) = state.pipelines.remove(&pipeline_id) else {
            state.pipelines.insert(
                pipeline_id,
                ManagedPipeline {
                    generation,
                    description: String::new(),
                    pipeline: None,
                    source_identity: None,
                    branch: None,
                    tee_pad: None,
                    observed_state: PipelineObservedState::Stopped,
                    health_reasons: Vec::new(),
                    icecast_problem: None,
                },
            );
            return Ok(());
        };
        if managed.source_identity.is_some() {
            if let Err(error) = detach_shared_branch(&mut state, pipeline_id, &mut managed) {
                state.pipelines.insert(pipeline_id, managed);
                return Err(error);
            }
            managed.branch = None;
            managed.tee_pad = None;
        }
        if let Some(pipeline) = managed.pipeline.clone() {
            if let Err(error) = transition_pipeline(
                &pipeline,
                gst::State::Null,
                "gstreamer_pipeline_stop_failed",
            ) {
                state.pipelines.insert(pipeline_id, managed);
                return Err(error);
            }
        }
        managed.generation = generation;
        managed.pipeline = None;
        managed.observed_state = PipelineObservedState::Stopped;
        managed.health_reasons.clear();
        let source_identity = managed.source_identity;
        state.pipelines.insert(pipeline_id, managed);
        if let Some(identity) = source_identity {
            prune_source_group(&mut state, identity)?;
        }
        Ok(())
    }

    async fn observe(&self, pipeline_id: Uuid) -> PortResult<PipelineObservation> {
        let mut state = self.lock_pipelines()?;
        let managed = state.pipelines.get(&pipeline_id).ok_or_else(|| {
            pipeline_error(
                "pipeline_not_found",
                "pipeline has not been prepared on this worker",
            )
        })?;
        let source_identity = managed.source_identity;
        let needs_shared_observation = !matches!(managed.observed_state, PipelineObservedState::Stopped)
            && !(matches!(managed.observed_state, PipelineObservedState::Failed) && managed.branch.is_none());
        if let Some(identity) = source_identity.filter(|_| needs_shared_observation) {
            observe_shared_group(&mut state, identity)?;
        }
        let managed = state.pipelines.get_mut(&pipeline_id).ok_or_else(|| {
            pipeline_error(
                "pipeline_not_found",
                "pipeline state disappeared during observation",
            )
        })?;
        if let Some(pipeline) = managed.pipeline.clone() {
            if matches!(managed.observed_state, PipelineObservedState::Failed) {
                stop_failed_pipeline(managed)?;
            } else if let Some(reason) = bus_error(&pipeline) {
                managed.observed_state = PipelineObservedState::Failed;
                managed.health_reasons = vec![reason];
                stop_failed_pipeline(managed)?;
            } else {
                let (state_change, state, pending) = pipeline.state(Some(gst::ClockTime::ZERO));
                state_change.map_err(|error| {
                    pipeline_error(
                        "gstreamer_pipeline_observation_failed",
                        format!("GStreamer pipeline state could not be read: {error}"),
                    )
                })?;
                match state {
                    gst::State::Playing => {
                        set_start_observation(managed, icecast_output_ready(&pipeline)?.unwrap_or(true));
                    }
                    gst::State::Null
                        if matches!(managed.observed_state, PipelineObservedState::Failed) => {}
                    gst::State::Null | gst::State::Ready => {
                        managed.observed_state = PipelineObservedState::Preparing;
                    }
                    gst::State::Paused if pipeline.by_name("hls_output").is_some()
                        && pending == gst::State::Playing =>
                    {
                        set_start_observation(managed, false);
                    }
                    gst::State::Paused => {
                        managed.observed_state = PipelineObservedState::Degraded;
                        managed.health_reasons =
                            vec!["GStreamer pipeline is unexpectedly paused".to_owned()];
                    }
                    _ => {
                        managed.observed_state = PipelineObservedState::Degraded;
                        managed.health_reasons =
                            vec!["GStreamer pipeline is in an unknown state".to_owned()];
                    }
                }
            }
        }
        Ok(PipelineObservation {
            pipeline_id,
            assignment_generation: managed.generation,
            state: managed.observed_state.clone(),
            health_reasons: managed.health_reasons.clone(),
            observed_at: Utc::now(),
        })
    }

    fn streaming_failure_is_retryable(&self, pipeline_id: Uuid, generation: i64) -> PortResult<bool> {
        let state = self.lock_pipelines()?;
        let managed = state.pipelines.get(&pipeline_id).ok_or_else(|| {
            pipeline_error("pipeline_not_found", "pipeline has not been prepared on this worker")
        })?;
        if managed.generation != generation {
            return Err(pipeline_error("stale_pipeline_generation", "streaming recovery generation changed"));
        }
        Ok(matches!(managed.observed_state, PipelineObservedState::Failed)
            && managed.icecast_problem.as_ref().is_some_and(|problem| {
                retryable_icecast_problem(problem.load(Ordering::Acquire))
            }))
    }

    async fn recover_stream(&self, specification: &PipelineSpecification) -> PortResult<()> {
        {
            let mut state = self.lock_pipelines()?;
            let mut managed = state.pipelines.remove(&specification.pipeline_id).ok_or_else(|| {
                pipeline_error("pipeline_not_found", "pipeline has not been prepared on this worker")
            })?;
            if managed.generation != specification.assignment_generation
                || !matches!(managed.observed_state, PipelineObservedState::Failed)
                || !managed.icecast_problem.as_ref().is_some_and(|problem| {
                    retryable_icecast_problem(problem.load(Ordering::Acquire))
                })
            {
                state.pipelines.insert(specification.pipeline_id, managed);
                return Err(pipeline_error("stream_recovery_stale", "streaming recovery is no longer applicable"));
            }
            let cleanup = if managed.source_identity.is_some() {
                detach_shared_branch(&mut state, specification.pipeline_id, &mut managed)
            } else if let Some(pipeline) = managed.pipeline.as_ref() {
                transition_pipeline(pipeline, gst::State::Null, "gstreamer_pipeline_stop_failed")
            } else {
                Ok(())
            };
            if let Err(error) = cleanup {
                state.pipelines.insert(specification.pipeline_id, managed);
                return Err(error);
            }
            managed.branch = None;
            managed.tee_pad = None;
            managed.pipeline = None;
            state.pipelines.insert(specification.pipeline_id, managed);
        }
        self.prepare(specification).await?;
        let result = self.start(specification.pipeline_id, specification.assignment_generation).await;
        if let Err(error) = &result {
            if self.streaming_failure_is_retryable(specification.pipeline_id, specification.assignment_generation)? {
                return Err(pipeline_error("stream_recovery_transient", format!("{}: {}", error.code, error.message)));
            }
        }
        result
    }
}

fn stop_failed_pipeline(managed: &mut ManagedPipeline) -> PortResult<()> {
    if let Some(pipeline) = managed.pipeline.as_ref() {
        transition_pipeline(pipeline, gst::State::Null, "gstreamer_pipeline_stop_failed")?;
        managed.pipeline = None;
    }
    Ok(())
}

impl Drop for GstreamerMediaPipeline {
    fn drop(&mut self) {
        if let Ok(state) = self.pipelines.get_mut() {
            for managed in state.pipelines.values_mut() {
                if let Some(pipeline) = &managed.pipeline {
                    if let Err(error) = pipeline.set_state(gst::State::Null) {
                        tracing::warn!(%error, "failed to stop GStreamer pipeline on shutdown");
                    }
                }
            }
            for group in state.source_groups.values_mut() {
                if let Err(error) = stop_zephyr_receiver_for_group(group) {
                    tracing::error!(code = error.code, message = %error.message, "failed to stop Zephyr receiver on shutdown");
                }
                if let Err(error) = group.pipeline.set_state(gst::State::Null) {
                    tracing::warn!(%error, "failed to stop shared GStreamer source on shutdown");
                }
            }
        }
    }
}

fn configure_mpeg_preview(
    branch: &gst::Bin,
    error: Arc<Mutex<Option<PortError>>>,
) -> PortResult<()> {
    let demux = branch.by_name("preview_demux").ok_or_else(|| {
        pipeline_error(
            "preview_prepare_failed",
            "preview MPEG-TS demuxer is missing",
        )
    })?;
    let convert = branch.by_name("preview_convert").ok_or_else(|| {
        pipeline_error(
            "preview_prepare_failed",
            "preview audio converter is missing",
        )
    })?;
    let linked = Arc::new(AtomicBool::new(false));
    let pad_linked = Arc::clone(&linked);
    let pad_error = Arc::clone(&error);
    let branch = branch.downgrade();
    demux.connect_pad_added(move |_demux, pad| {
        let Some(caps) = pad.current_caps() else {
            return;
        };
        let Some(format) = caps.structure(0) else {
            return;
        };
        let decoder = match format.name().as_str() {
            "audio/x-opus" => "opusdec",
            "audio/mpeg" if format.get::<i32>("mpegversion") == Ok(1) => {
                "mpegaudioparse ! mpg123audiodec"
            }
            "audio/mpeg" if matches!(format.get::<i32>("mpegversion"), Ok(2 | 4)) => {
                "aacparse ! avdec_aac"
            }
            _ => return,
        };
        if pad_linked.swap(true, Ordering::AcqRel) {
            return;
        }
        let result = (|| -> PortResult<()> {
            let branch = branch.upgrade().ok_or_else(|| {
                pipeline_error("preview_closed", "preview branch has already closed")
            })?;
            let decoder = gst::parse::bin_from_description(decoder, true).map_err(|error| {
                pipeline_error(
                    "preview_codec_unsupported",
                    format!("preview audio decoder is unavailable: {error}"),
                )
            })?;
            branch.add(&decoder).map_err(|error| {
                pipeline_error(
                    "preview_failed",
                    format!("cannot add preview decoder: {error}"),
                )
            })?;
            let sink = decoder.static_pad("sink").ok_or_else(|| {
                pipeline_error("preview_failed", "preview decoder has no input pad")
            })?;
            let output = decoder.static_pad("src").ok_or_else(|| {
                pipeline_error("preview_failed", "preview decoder has no output pad")
            })?;
            let target = convert.static_pad("sink").ok_or_else(|| {
                pipeline_error("preview_failed", "preview converter has no input pad")
            })?;
            output.link(&target).map_err(|error| {
                pipeline_error(
                    "preview_failed",
                    format!("cannot link preview converter: {error}"),
                )
            })?;
            decoder.sync_state_with_parent().map_err(|error| {
                pipeline_error(
                    "preview_failed",
                    format!("cannot start preview decoder: {error}"),
                )
            })?;
            pad.link(&sink).map_err(|error| {
                pipeline_error(
                    "preview_failed",
                    format!("cannot link preview decoder: {error}"),
                )
            })?;
            Ok(())
        })();
        if let Err(error) = result {
            set_decode_error(&pad_error, error);
        }
    });
    demux.connect_no_more_pads(move |_| {
        if !linked.load(Ordering::Acquire) {
            set_decode_error(
                &error,
                pipeline_error(
                    "preview_codec_unsupported",
                    "MPEG-TS preview supports Opus, MPEG-1 audio and AAC; no supported audio track was found",
                ),
            );
        }
    });
    Ok(())
}

fn set_decode_error(state: &Mutex<Option<PortError>>, error: PortError) {
    match state.lock() {
        Ok(mut state) => {
            if state.is_none() {
                *state = Some(error);
            }
        }
        Err(error) => tracing::error!(%error, "preview decoder state was poisoned"),
    }
}

fn parse_pipeline(description: &str) -> PortResult<gst::Pipeline> {
    let element = gst::parse::launch(description).map_err(|error| {
        pipeline_error(
            "gstreamer_pipeline_prepare_failed",
            format!("GStreamer could not prepare the media graph: {error}"),
        )
    })?;
    element.downcast::<gst::Pipeline>().map_err(|_| {
        pipeline_error(
            "gstreamer_pipeline_prepare_failed",
            "GStreamer media graph did not produce a pipeline",
        )
    })
}

#[cfg(test)]
fn prepare_shared_pipeline(
    state: &mut PipelineState,
    pipeline_id: Uuid,
    generation: i64,
    description: String,
    identity: PipelineSourceIdentity,
    source_description: String,
    branch_description: String,
) -> PortResult<()> {
    prepare_shared_pipeline_with_bindings(
        state, pipeline_id, generation, description, identity, source_description, branch_description, None, None,
    )
}

fn prepare_shared_pipeline_with_bindings(
    state: &mut PipelineState,
    pipeline_id: Uuid,
    generation: i64,
    description: String,
    identity: PipelineSourceIdentity,
    source_description: String,
    branch_description: String,
    source: Option<&SourceMediaProfile>,
    destination: Option<&DestinationMediaProfile>,
) -> PortResult<()> {
    let branch = gst::parse::bin_from_description(&branch_description, false).map_err(|error| {
        pipeline_error(
            "gstreamer_pipeline_prepare_failed",
            format!("GStreamer could not prepare the destination branch: {error}"),
        )
    })?;
    branch.set_property("name", format!("arc-branch-{pipeline_id}"));
    configure_network_sockets(&branch, None, destination)?;
    configure_hls_output(&branch)?;
    let icecast_problem = install_icecast_problem_handler(&branch)?;
    let target = branch
        .by_name("preview_input")
        .and_then(|input| input.static_pad("sink"))
        .or_else(|| branch.find_unlinked_pad(gst::PadDirection::Sink))
        .ok_or_else(|| {
            pipeline_error(
                "gstreamer_pipeline_prepare_failed",
                "destination branch has no unlinked sink pad",
            )
        })?;
    let flow_failed = Arc::new(AtomicBool::new(false));
    let list_flow_failed = Arc::clone(&flow_failed);
    let sink = gst::GhostPad::builder_with_target(&target)
        .map_err(|error| {
            pipeline_error(
                "gstreamer_pipeline_prepare_failed",
                format!("GStreamer could not prepare the branch sink pad: {error}"),
            )
        })?
        .name("sink")
        .chain_function(move |pad, parent, buffer| {
            isolate_branch_flow(
                parent,
                gst::ProxyPad::chain_default(pad, parent, buffer),
                &flow_failed,
            )
        })
        .chain_list_function(move |pad, parent, buffers| {
            isolate_branch_flow(
                parent,
                gst::ProxyPad::chain_list_default(pad, parent, buffers),
                &list_flow_failed,
            )
        })
        .build();
    branch.add_pad(&sink).map_err(|error| {
        pipeline_error(
            "gstreamer_pipeline_prepare_failed",
            format!("GStreamer could not add the branch sink pad: {error}"),
        )
    })?;

    if let Some(group) = state.source_groups.get(&identity) {
        if canonical_network_description(&group.description) != canonical_network_description(&source_description) {
            return Err(pipeline_error(
                "source_group_configuration_conflict",
                "one source revision cannot prepare different source configurations",
            ));
        }
    } else {
        let pipeline = parse_pipeline(&source_description)?;
        configure_network_sockets(&pipeline, source, None)?;
        let tee = pipeline.by_name("source_tee").ok_or_else(|| {
            pipeline_error(
                "gstreamer_pipeline_prepare_failed",
                "shared source graph is missing its fan-out element",
            )
        })?;
        state.source_groups.insert(
            identity,
            ManagedSourceGroup {
                description: source_description,
                pipeline,
                tee,
                active_branches: HashSet::new(),
                zephyr_profile: None,
                zephyr_source_identity: None,
                zephyr_appsrc: None,
                zephyr_task: None,
                zephyr_failure: Arc::new(Mutex::new(None)),
            },
        );
    }

    state.pipelines.insert(
        pipeline_id,
        ManagedPipeline {
            generation,
            description,
            pipeline: None,
            source_identity: Some(identity),
            branch: Some(branch),
            tee_pad: None,
            observed_state: PipelineObservedState::Preparing,
            health_reasons: Vec::new(),
            icecast_problem,
        },
    );
    Ok(())
}

fn attach_zephyr_profile(
    state: &mut PipelineState,
    identity: PipelineSourceIdentity,
    source: &SourceMediaProfile,
) -> PortResult<()> {
    if !matches!(source, SourceMediaProfile::ZephyrConnectRtp { .. } | SourceMediaProfile::ZephyrConnectTcp { .. }) {
        return Ok(());
    }
    let group = state.source_groups.get_mut(&identity).ok_or_else(|| {
        pipeline_error(
            "zephyr_source_group_missing",
            "Zephyr source group was not prepared",
        )
    })?;
    if group
        .zephyr_profile
        .as_ref()
        .is_some_and(|existing| existing != source)
    {
        return Err(pipeline_error(
            "source_group_configuration_conflict",
            "one source revision cannot use different Zephyr configurations",
        ));
    }
    let appsrc = group
        .pipeline
        .by_name("zephyr_appsrc")
        .and_then(|element| element.downcast::<AppSrc>().ok())
        .ok_or_else(|| {
            pipeline_error(
                "zephyr_appsrc_missing",
                "Zephyr shared source graph has no appsrc",
            )
        })?;
    appsrc.set_property("format", gst::Format::Time);
    appsrc.set_is_live(true);
    appsrc.set_max_bytes(ZEPHYR_APPSRC_MAX_BYTES);
    appsrc.set_property("block", false);
    group.zephyr_profile = Some(source.clone());
    group.zephyr_source_identity = Some(identity);
    group.zephyr_appsrc = Some(appsrc);
    Ok(())
}

#[derive(Default)]
struct ZephyrAudioDelivery {
    dropped_frames: u64,
    congested: bool,
}

impl ZephyrAudioDelivery {
    fn push(
        &mut self,
        appsrc: &AppSrc,
        source_id: Uuid,
        frame: ZephyrAudioFrame,
    ) -> Result<bool, gst::FlowError> {
        tracing::trace!(%source_id, rtp_timestamp = ?frame.rtp_timestamp, "Delivering Zephyr AAC frame");
        let queued_bytes = appsrc.current_level_bytes();
        if frame.data.len() as u64 > ZEPHYR_APPSRC_MAX_BYTES.saturating_sub(queued_bytes) {
            self.dropped_frames = self.dropped_frames.saturating_add(1);
            if !self.congested || self.dropped_frames.is_power_of_two() {
                tracing::warn!(
                    %source_id,
                    queued_bytes,
                    frame_bytes = frame.data.len(),
                    dropped_frames = self.dropped_frames,
                    "Zephyr appsrc queue full; dropping new audio frames"
                );
            }
            self.congested = true;
            return Ok(false);
        }
        let mut buffer = gst::Buffer::from_mut_slice(frame.data);
        if self.congested || frame.discontinuity {
            buffer
                .get_mut()
                .expect("new buffer is writable")
                .set_flags(gst::BufferFlags::DISCONT);
        }
        appsrc.push_buffer(buffer)?;
        if self.congested {
            tracing::info!(
                %source_id,
                dropped_frames = self.dropped_frames,
                "Zephyr appsrc queue recovered"
            );
            self.congested = false;
        }
        Ok(true)
    }
}

fn isolate_branch_flow(
    parent: Option<&gst::Object>,
    result: Result<gst::FlowSuccess, gst::FlowError>,
    failed: &AtomicBool,
) -> Result<gst::FlowSuccess, gst::FlowError> {
    match result {
        Ok(success) => Ok(success),
        // A branch flushing during teardown must not flush the shared source.
        Err(gst::FlowError::Flushing) => Ok(gst::FlowSuccess::Ok),
        Err(error) => {
            let Some(branch) = parent.and_then(|object| object.downcast_ref::<gst::Bin>()) else {
                return Err(error);
            };
            // Report the failure on this branch, but keep tee's upstream flow alive.
            if !failed.swap(true, Ordering::AcqRel) {
                gst::element_error!(
                    branch,
                    gst::StreamError::Failed,
                    ("destination branch stopped accepting media: {error}")
                );
            }
            Ok(gst::FlowSuccess::Ok)
        }
    }
}

fn start_zephyr_receiver_for_group(group: &mut ManagedSourceGroup) -> PortResult<()> {
    let Some(profile) = group.zephyr_profile.clone() else {
        return Ok(());
    };
    if group.zephyr_task.is_some() {
        return Err(pipeline_error(
            "zephyr_stop_unconfirmed",
            "the previous Zephyr receiver has not been stopped",
        ));
    }
    let Some(appsrc) = group.zephyr_appsrc.clone() else {
        return Err(pipeline_error(
            "zephyr_appsrc_missing",
            "Zephyr shared source graph has no appsrc",
        ));
    };
    let identity = group.zephyr_source_identity.ok_or_else(|| {
        pipeline_error(
            "zephyr_source_id_missing",
            "Zephyr source identity is missing",
        )
    })?;
    let source_id = identity.source_id;
    enum ZephyrSocket {
        Udp(std::net::UdpSocket),
        Tcp(std::net::TcpListener),
    }
    let socket = match &profile {
        SourceMediaProfile::ZephyrConnectRtp {
            bind_address, port, ..
        } => {
            let socket = std::net::UdpSocket::bind((*bind_address, *port)).map_err(|error| {
                pipeline_error("zephyr_bind_failed", format!("Zephyr UDP bind failed: {error}"))
            })?;
            socket.set_nonblocking(true).map_err(|error| pipeline_error("zephyr_socket_failed", error.to_string()))?;
            ZephyrSocket::Udp(socket)
        }
        SourceMediaProfile::ZephyrConnectTcp {
            bind_address, port, ..
        } => {
            let socket = std::net::TcpListener::bind((*bind_address, *port)).map_err(|error| {
                pipeline_error("zephyr_bind_failed", format!("Zephyr TCP bind failed: {error}"))
            })?;
            socket.set_nonblocking(true).map_err(|error| pipeline_error("zephyr_socket_failed", error.to_string()))?;
            ZephyrSocket::Tcp(socket)
        }
        _ => {
            return Err(pipeline_error(
                "invalid_zephyr_profile",
                "source profile is not Zephyr Connect RTP",
            ))
        }
    };
    let (shutdown_tx, mut shutdown_rx) = tokio::sync::watch::channel(false);
    let (receiver, mut audio_rx, mut gpio_rx) =
        ZephyrReceiver::channels_with_discontinuities(source_id, profile.clone());
    let gpio_epoch = receiver.gpio_epoch();
    let gpio_executor_disabled = receiver.gpio_executor_disabled();
    let gpio_origin = receiver.gpio_origin();
    let gpio_debounce = match &profile {
        SourceMediaProfile::ZephyrConnectRtp { gpio, .. } if gpio.software_output_pins.is_some() =>
            Duration::from_millis(gpio.transition_debounce_ms),
        _ => Duration::ZERO,
    };
    let (gpio_timing_mode, gpio_timing_offset_ms, audio_buffer_ms) =
        match &profile {
            SourceMediaProfile::ZephyrConnectRtp { gpio, audio_buffer_ms, .. } =>
                (gpio.timing_mode, gpio.timing_offset_ms, *audio_buffer_ms),
            _ => (arc_domain::ZephyrTimingMode::Arrival, 0, 0),
        };
    if gpio_origin.checked_add(gpio_debounce).is_none() {
        return Err(pipeline_error("invalid_zephyr_profile", "GPIO debounce interval exceeds the supported clock range"));
    }
    let failure = Arc::new(Mutex::new(None));
    let receiver_failure = Arc::clone(&failure);
    let (receiver, gpio_monitor, gpio_monitor_sender) = if let SourceMediaProfile::ZephyrConnectRtp { gpio, .. } = &profile {
        let (sender, monitor) = tokio::sync::watch::channel(GpioMonitorSnapshot {
            source_id,
            source_revision: identity.source_revision,
            instance_id: Uuid::new_v4(),
            state: GpioMonitorState::Awaiting,
            logical_mask: None,
            last_received_at: None,
            recent_events: Vec::new(),
            history_dropped: 0,
            last_packet_fields: None,
            software_outputs: gpio.software_output_pins.map(|mapping| SoftwareGpioSnapshot {
                mapping,
                states: [None; 5],
                recent_actions: Vec::new(),
                history_dropped: 0,
            }),
        });
        (receiver.with_gpio_monitor(sender.clone()), Some(monitor), Some(sender))
    } else {
        (receiver, None, None)
    };
    let receiver_shutdown = shutdown_rx.clone();
    let (completion_tx, completion) = std::sync::mpsc::sync_channel(1);
    let (startup_tx, startup) = std::sync::mpsc::sync_channel(1);
    let receiver_appsrc = appsrc.clone();
    let receiver_thread = std::thread::Builder::new()
        .name(format!("zephyr-{source_id}"))
        .spawn(move || {
            let result = (|| -> PortResult<()> {
                let runtime = tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                    .map_err(|error| pipeline_error("zephyr_runtime_failed", format!("Zephyr receiver runtime failed: {error}")))?;
                enum RuntimeSocket {
                    Udp(tokio::net::UdpSocket),
                    Tcp(tokio::net::TcpListener),
                }
                let socket = {
                    let _guard = runtime.enter();
                    match socket {
                        ZephyrSocket::Udp(socket) => RuntimeSocket::Udp(tokio::net::UdpSocket::from_std(socket).map_err(|error| {
                            pipeline_error("zephyr_socket_failed", format!("Zephyr UDP socket registration failed: {error}"))
                        })?),
                        ZephyrSocket::Tcp(socket) => RuntimeSocket::Tcp(tokio::net::TcpListener::from_std(socket).map_err(|error| {
                            pipeline_error("zephyr_socket_failed", format!("Zephyr TCP socket registration failed: {error}"))
                        })?),
                    }
                };
                startup_tx.send(Ok(())).map_err(|_| {
                    pipeline_error("zephyr_start_unconfirmed", "Zephyr receiver startup owner disconnected")
                })?;
                runtime.block_on(async move {
                    let receive = async move {
                        match socket {
                            RuntimeSocket::Udp(socket) => receiver.run_with_socket(socket, receiver_shutdown).await,
                            RuntimeSocket::Tcp(socket) => receiver.run_with_tcp_listener(socket, receiver_shutdown).await,
                        }
                    };
                    let consume = async move {
                        let mut audio_delivery = ZephyrAudioDelivery::default();
                        let mut gpio_debouncer = SoftwareGpioDebouncer::new(
                            gpio_debounce,
                            gpio_origin,
                            gpio_timing_mode,
                            gpio_timing_offset_ms,
                            audio_buffer_ms,
                        );
                        loop {
                            let deadline = if gpio_executor_disabled.load(Ordering::SeqCst) {
                                None
                            } else {
                                gpio_debouncer.deadline()
                            };
                            tokio::select! {
                                changed = shutdown_rx.changed() => {
                                    if changed.is_err() || *shutdown_rx.borrow() {
                                        return Ok(());
                                    }
                                }
                                frame = audio_rx.recv() => {
                                    let Some(frame) = frame else {
                                        return if *shutdown_rx.borrow() {
                                            Ok(())
                                        } else {
                                            Err(pipeline_error("zephyr_audio_closed", "Zephyr audio receiver stopped"))
                                        };
                                    };
                                    if gpio_debouncer.observe_audio(frame.rtp_timestamp, frame.discontinuity) {
                                        let epoch = gpio_epoch.fetch_add(1, Ordering::SeqCst).wrapping_add(1);
                                        gpio_debouncer.reset_if_changed(epoch);
                                        if let Some(sender) = &gpio_monitor_sender {
                                            sender.send_modify(|snapshot| {
                                                if let Some(outputs) = &mut snapshot.software_outputs {
                                                    outputs.states = [None; 5];
                                                }
                                            });
                                        }
                                        tracing::warn!(%source_id, "Zephyr audio clock discontinuity invalidated synchronized GPIO actions");
                                    }
                                    if let Err(error) = audio_delivery.push(&appsrc, source_id, frame) {
                                        return if *shutdown_rx.borrow() {
                                            Ok(())
                                        } else {
                                            Err(pipeline_error("zephyr_audio_delivery_failed", format!("Zephyr audio delivery failed: {error}")))
                                        };
                                    }
                                }
                                event = gpio_rx.recv() => {
                                    match event {
                                        Some(event) => {
                                            if !gpio_executor_disabled.load(Ordering::SeqCst) {
                                                let epoch = gpio_epoch.load(Ordering::SeqCst);
                                                let result = gpio_debouncer.observe(event, epoch)
                                                    .and_then(|events| dispatch_software_gpio_events(&gpio_monitor_sender, events, epoch));
                                                if let Err(error) = result {
                                                    disable_software_gpio(source_id, &error, &gpio_epoch, &gpio_executor_disabled, &gpio_monitor_sender);
                                                }
                                            }
                                        }
                                        None => {
                                            return if *shutdown_rx.borrow() {
                                                Ok(())
                                            } else {
                                                Err(pipeline_error("zephyr_gpio_closed", "Zephyr GPIO receiver stopped"))
                                            };
                                        }
                                    }
                                }
                                _ = async {
                                    match deadline {
                                        Some(deadline) => tokio::time::sleep_until(deadline.into()).await,
                                        None => std::future::pending::<()>().await,
                                    }
                                } => {
                                    // Drain already-received transitions before applying a due action.
                                    while let Ok(event) = gpio_rx.try_recv() {
                                        if gpio_executor_disabled.load(Ordering::SeqCst) {
                                            break;
                                        }
                                        let epoch = gpio_epoch.load(Ordering::SeqCst);
                                        let result = gpio_debouncer.observe(event, epoch)
                                            .and_then(|events| dispatch_software_gpio_events(&gpio_monitor_sender, events, epoch));
                                        if let Err(error) = result {
                                            disable_software_gpio(source_id, &error, &gpio_epoch, &gpio_executor_disabled, &gpio_monitor_sender);
                                        }
                                    }
                                    if !gpio_executor_disabled.load(Ordering::SeqCst) {
                                        let epoch = gpio_epoch.load(Ordering::SeqCst);
                                        let result = gpio_debouncer.due(Instant::now(), epoch)
                                            .and_then(|events| dispatch_software_gpio_events(&gpio_monitor_sender, events, epoch));
                                        if let Err(error) = result {
                                            disable_software_gpio(source_id, &error, &gpio_epoch, &gpio_executor_disabled, &gpio_monitor_sender);
                                        }
                                    }
                                }
                            }
                        }
                    };
                    tokio::select! {
                        result = receive => result.map(|_| ()),
                        result = consume => result,
                    }
                })
            })();
            if let Err(error) = &result {
                match receiver_failure.lock() {
                    Ok(mut failure) => *failure = Some(error.clone()),
                    Err(poisoned) => tracing::error!(%poisoned, "Zephyr receiver failure state was poisoned"),
                }
                let _ = startup_tx.try_send(Err(error.clone()));
                gst::element_error!(
                    receiver_appsrc,
                    gst::StreamError::Failed,
                    ("Zephyr receiver failed: {}", error.message)
                );
            }
            if completion_tx.send(result).is_err() {
                tracing::error!("Zephyr receiver exited without a lifecycle owner");
            }
        })
        .map_err(|error| pipeline_error("zephyr_thread_failed", format!("Zephyr receiver thread failed: {error}")))?;
    group.zephyr_failure = failure;
    group.zephyr_task = Some(ZephyrTask {
        shutdown: shutdown_tx,
        completion,
        receiver_thread: Some(receiver_thread),
        gpio_monitor,
    });
    let ready = match startup.recv_timeout(ZEPHYR_STOP_TIMEOUT) {
        Ok(result) => result,
        Err(error) => Err(pipeline_error(
            "zephyr_start_unconfirmed",
            format!("Zephyr receiver startup was not confirmed: {error}"),
        )),
    };
    if let Err(error) = ready {
        stop_zephyr_receiver_for_group(group)?;
        return Err(error);
    }
    Ok(())
}

fn stop_zephyr_receiver_for_group(group: &mut ManagedSourceGroup) -> PortResult<()> {
    let Some(task) = group.zephyr_task.as_mut() else {
        return Ok(());
    };
    task.shutdown.send_replace(true);
    let result = match task.completion.recv_timeout(ZEPHYR_STOP_TIMEOUT) {
        Ok(result) => Some(result),
        Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {
            return Err(pipeline_error(
                "zephyr_stop_unconfirmed",
                "Zephyr receiver did not release its socket before the shutdown timeout",
            ));
        }
        Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => None,
    };
    let thread_result = task.receiver_thread.take().map(|thread| thread.join());
    group.zephyr_task = None;
    if result.is_none() || !matches!(thread_result, Some(Ok(()))) {
        return Err(pipeline_error(
            "zephyr_receiver_panicked",
            "Zephyr receiver exited without reporting cleanup",
        ));
    }
    if let Some(Err(error)) = result {
        tracing::error!(code = error.code, message = %error.message, "Zephyr receiver failed before shutdown");
    }
    Ok(())
}

fn start_shared_pipeline(state: &mut PipelineState, pipeline_id: Uuid) -> PortResult<()> {
    let (identity, branch) = {
        let managed = state.pipelines.get(&pipeline_id).ok_or_else(|| {
            pipeline_error(
                "pipeline_not_prepared",
                "pipeline must be prepared before it can start",
            )
        })?;
        let identity = managed.source_identity.ok_or_else(|| {
            pipeline_error(
                "pipeline_not_prepared",
                "pipeline has no shared source identity",
            )
        })?;
        let branch = managed.branch.clone().ok_or_else(|| {
            pipeline_error(
                "pipeline_not_prepared",
                "stopped pipeline must be prepared again before it can start",
            )
        })?;
        (identity, branch)
    };
    let group = state.source_groups.get_mut(&identity).ok_or_else(|| {
        pipeline_error(
            "pipeline_not_prepared",
            "shared source has not been prepared on this worker",
        )
    })?;
    if group.active_branches.contains(&pipeline_id) {
        return Ok(());
    }
    let was_empty = group.active_branches.is_empty();
    let tee_sink = group.tee.static_pad("sink").ok_or_else(|| {
        pipeline_error(
            "gstreamer_branch_state_unavailable",
            "shared source fan-out has no sink pad",
        )
    })?;
    // Exclude in-flight buffers and serialized events while changing tee pads.
    let _stream_lock = if was_empty {
        None
    } else {
        Some(tee_sink.stream_lock())
    };
    group.pipeline.add(&branch).map_err(|error| {
        pipeline_error(
            "gstreamer_branch_start_failed",
            format!("GStreamer could not add destination branch: {error}"),
        )
    })?;
    let Some(tee_pad) = group.tee.request_pad_simple("src_%u") else {
        let _ = group.pipeline.remove(&branch);
        return Err(pipeline_error(
            "gstreamer_branch_start_failed",
            "GStreamer could not allocate a source fan-out pad",
        ));
    };
    let Some(branch_sink) = branch.static_pad("sink") else {
        group.tee.release_request_pad(&tee_pad);
        let _ = group.pipeline.remove(&branch);
        return Err(pipeline_error(
            "gstreamer_branch_start_failed",
            "destination branch has no ghost sink pad",
        ));
    };
    if let Err(error) = tee_pad.link(&branch_sink) {
        group.tee.release_request_pad(&tee_pad);
        let _ = group.pipeline.remove(&branch);
        return Err(pipeline_error(
            "gstreamer_branch_start_failed",
            format!("GStreamer could not link the destination branch: {error}"),
        ));
    }

    let activation = if was_empty {
        activate_pipeline(&group.pipeline).map(|_| ())
    } else {
        branch.sync_state_with_parent().map_err(|error| {
            pipeline_error(
                "gstreamer_branch_start_failed",
                format!("GStreamer could not start the destination branch: {error}"),
            )
        })
    };
    let activation = activation.and_then(|()| {
        if was_empty {
            start_zephyr_receiver_for_group(group)
        } else {
            Ok(())
        }
    });
    group.active_branches.insert(pipeline_id);
    state.pipelines.get_mut(&pipeline_id).ok_or_else(|| {
        pipeline_error(
            "pipeline_not_prepared",
            "pipeline state disappeared during branch activation",
        )
    })?.tee_pad = Some(tee_pad);
    if let Err(error) = activation {
        let mut managed = state.pipelines.remove(&pipeline_id).expect("activated branch exists");
        managed.observed_state = PipelineObservedState::Failed;
        managed.health_reasons = vec![error.message.clone()];
        let cleanup = detach_shared_branch(state, pipeline_id, &mut managed);
        if cleanup.is_ok() {
            managed.branch = None;
            managed.tee_pad = None;
        }
        state.pipelines.insert(pipeline_id, managed);
        if let Err(cleanup_error) = cleanup {
            return Err(pipeline_error(
                cleanup_error.code,
                format!("{}; cleanup failed: {}", error.message, cleanup_error.message),
            ));
        }
        return Err(error);
    }
    let managed = state.pipelines.get_mut(&pipeline_id).ok_or_else(|| {
        pipeline_error(
            "pipeline_not_prepared",
            "pipeline state disappeared during branch activation",
        )
    })?;
    let (_, branch_state, _) = branch.state(Some(gst::ClockTime::ZERO));
    let ready = (branch.by_name("hls_output").is_none() || branch_state == gst::State::Playing)
        && icecast_output_ready(&branch)?.unwrap_or(true);
    set_start_observation(managed, ready);
    Ok(())
}

fn detach_shared_branch(
    state: &mut PipelineState,
    pipeline_id: Uuid,
    managed: &mut ManagedPipeline,
) -> PortResult<()> {
    let Some(identity) = managed.source_identity else {
        return Ok(());
    };
    let Some(branch) = managed.branch.as_ref() else {
        return Ok(());
    };
    if !state.previews.contains(&pipeline_id) {
        if let Some(group) = state.source_groups.get(&identity) {
            let last_route = group.active_branches.contains(&pipeline_id)
                && !group
                    .active_branches
                    .iter()
                    .any(|id| *id != pipeline_id && !state.previews.contains(id));
            if last_route {
                let previews: Vec<_> = group
                    .active_branches
                    .iter()
                    .filter(|id| {
                        state.previews.contains(id) && !state.reserved_previews.contains(id)
                    })
                    .copied()
                    .collect();
                for preview in previews {
                    retire_pipeline(state, preview)?;
                }
            }
        }
    }
    let Some(group) = state.source_groups.get_mut(&identity) else {
        return Err(pipeline_error(
            "shared_source_not_found",
            "shared source group disappeared before its branch stopped",
        ));
    };
    if group.active_branches.contains(&pipeline_id) {
        let tee_pad = managed.tee_pad.as_ref().ok_or_else(|| {
            pipeline_error(
                "gstreamer_branch_state_unavailable",
                "active destination branch has no source pad",
            )
        })?;
        let branch_sink = branch.static_pad("sink").ok_or_else(|| {
            pipeline_error(
                "gstreamer_branch_state_unavailable",
                "active destination branch has no ghost sink pad",
            )
        })?;
        let tee_sink = group.tee.static_pad("sink").ok_or_else(|| {
            pipeline_error(
                "gstreamer_branch_state_unavailable",
                "shared source fan-out has no sink pad",
            )
        })?;
        let stream_lock = tee_sink.stream_lock();
        branch.set_state(gst::State::Null).map_err(|error| {
            pipeline_error(
                "gstreamer_pipeline_stop_failed",
                format!("GStreamer could not stop destination branch: {error}"),
            )
        })?;
        let (change, state, _) = branch.state(Some(gst::ClockTime::from_seconds(
            STATE_CHANGE_TIMEOUT.as_secs(),
        )));
        change.map_err(|error| {
            pipeline_error(
                "gstreamer_pipeline_stop_failed",
                format!("GStreamer failed while stopping destination branch: {error}"),
            )
        })?;
        if state != gst::State::Null {
            return Err(pipeline_error(
                "gstreamer_pipeline_stop_timeout",
                format!("GStreamer destination branch reached {state:?} instead of Null"),
            ));
        }
        if tee_pad.is_linked() {
            tee_pad.unlink(&branch_sink).map_err(|error| {
                pipeline_error(
                    "gstreamer_pipeline_stop_failed",
                    format!("GStreamer could not unlink destination branch: {error}"),
                )
            })?;
        }
        group.pipeline.remove(branch).map_err(|error| {
            pipeline_error(
                "gstreamer_pipeline_stop_failed",
                format!("GStreamer could not remove destination branch: {error}"),
            )
        })?;
        group.tee.release_request_pad(tee_pad);
        group.active_branches.remove(&pipeline_id);
        drop(stream_lock);
    }
    if group.active_branches.is_empty() {
        stop_zephyr_receiver_for_group(group)?;
        transition_pipeline(
            &group.pipeline,
            gst::State::Null,
            "gstreamer_pipeline_stop_failed",
        )?;
    }
    Ok(())
}

fn retire_pipeline(state: &mut PipelineState, pipeline_id: Uuid) -> PortResult<()> {
    let Some(mut managed) = state.pipelines.remove(&pipeline_id) else {
        return Ok(());
    };
    let source_identity = managed.source_identity;
    if source_identity.is_some() {
        if let Err(error) = detach_shared_branch(state, pipeline_id, &mut managed) {
            state.pipelines.insert(pipeline_id, managed);
            return Err(error);
        }
    }
    if let Some(pipeline) = managed.pipeline.as_ref() {
        if let Err(error) =
            transition_pipeline(pipeline, gst::State::Null, "gstreamer_pipeline_stop_failed")
        {
            state.pipelines.insert(pipeline_id, managed);
            return Err(error);
        }
    }
    if let Some(identity) = source_identity {
        prune_source_group(state, identity)?;
    }
    state.previews.remove(&pipeline_id);
    state.reserved_previews.remove(&pipeline_id);
    Ok(())
}

fn prune_source_group(
    state: &mut PipelineState,
    identity: PipelineSourceIdentity,
) -> PortResult<()> {
    let still_referenced = state
        .pipelines
        .values()
        .any(|managed| managed.source_identity == Some(identity) && managed.branch.is_some());
    if !still_referenced
        && state
            .source_groups
            .get(&identity)
            .is_some_and(|group| group.active_branches.is_empty())
    {
        if let Some(group) = state.source_groups.get_mut(&identity) {
            stop_zephyr_receiver_for_group(group)?;
        }
        state.source_groups.remove(&identity);
    }
    Ok(())
}

fn observe_shared_group(
    state: &mut PipelineState,
    identity: PipelineSourceIdentity,
) -> PortResult<()> {
    let errors = {
        let group = state.source_groups.get(&identity).ok_or_else(|| {
            pipeline_error(
                "shared_source_not_found",
                "shared source group is not available on this worker",
            )
        })?;
        let mut errors = drain_pipeline_errors(&group.pipeline);
        if !group.active_branches.is_empty()
            && group.zephyr_task.as_ref().is_some_and(|task| {
                !*task.shutdown.borrow()
                    && task
                        .receiver_thread
                        .as_ref()
                        .is_some_and(|thread| thread.is_finished())
            })
        {
            errors.push((None, "Zephyr receiver stopped unexpectedly".to_owned()));
        }
        errors
    };
    let had_errors = !errors.is_empty();
    for (branch_id, reason) in errors {
        let affected = match branch_id {
            Some(branch_id)
                if state
                    .source_groups
                    .get(&identity)
                    .is_some_and(|group| group.active_branches.contains(&branch_id)) =>
            {
                vec![branch_id]
            }
            Some(_) => continue,
            None => state
                .source_groups
                .get(&identity)
                .map(|group| group.active_branches.iter().copied().collect())
                .unwrap_or_default(),
        };
        for branch_id in affected {
            if let Some(managed) = state.pipelines.get_mut(&branch_id)
                .filter(|managed| !matches!(managed.observed_state, PipelineObservedState::Failed))
            {
                managed.observed_state = PipelineObservedState::Failed;
                managed.health_reasons = vec![reason.clone()];
            }
        }
    }
    let failed_branches: Vec<_> = state.pipelines.iter()
        .filter(|(_, managed)| {
            managed.source_identity == Some(identity)
                && managed.branch.is_some()
                && matches!(managed.observed_state, PipelineObservedState::Failed)
        })
        .map(|(pipeline_id, _)| *pipeline_id)
        .collect();
    let mut cleanup_error = None;
    for pipeline_id in failed_branches {
        let mut managed = state.pipelines.remove(&pipeline_id).expect("failed branch exists");
        let cleanup = detach_shared_branch(state, pipeline_id, &mut managed);
        if cleanup.is_ok() {
            managed.branch = None;
            managed.tee_pad = None;
        }
        state.pipelines.insert(pipeline_id, managed);
        if let Err(error) = cleanup {
            tracing::error!(%pipeline_id, code = error.code, message = %error.message, "failed to clean up shared output");
            if cleanup_error.is_none() {
                cleanup_error = Some(error);
            }
        }
    }
    if let Some(error) = cleanup_error {
        return Err(error);
    }
    let group = state.source_groups.get(&identity).ok_or_else(|| {
        pipeline_error(
            "shared_source_not_found",
            "shared source group is not available on this worker",
        )
    })?;
    let (mut state_change, mut gst_state, pending) = group.pipeline.state(Some(gst::ClockTime::ZERO));
    if state_change.is_err()
        && (gst_state == gst::State::Playing || pending == gst::State::Playing)
        && had_errors
        && !group.active_branches.is_empty()
    {
        // A removed child's error leaves the bin's state result cached as failed.
        // Reaffirm Playing without cycling siblings, including those still prerolling.
        group
            .pipeline
            .set_state(gst::State::Playing)
            .map_err(|error| {
                pipeline_error(
                    "gstreamer_pipeline_observation_failed",
                    format!(
                        "shared source could not acknowledge the isolated branch error: {error}"
                    ),
                )
            })?;
        (state_change, gst_state, _) = group.pipeline.state(Some(gst::ClockTime::ZERO));
    }
    state_change.map_err(|error| {
        pipeline_error(
            "gstreamer_pipeline_observation_failed",
            format!("shared source state could not be read: {error}"),
        )
    })?;
    for branch_id in &group.active_branches {
        if let Some(managed) = state.pipelines.get_mut(branch_id) {
            if !matches!(managed.observed_state, PipelineObservedState::Failed) {
                let icecast_ready = managed.branch.as_ref().map(icecast_output_ready).transpose()?.flatten();
                if let Some(ready) = icecast_ready {
                    set_start_observation(managed, ready);
                } else if let Some(branch) = managed
                    .branch
                    .as_ref()
                    .filter(|branch| branch.by_name("hls_output").is_some())
                {
                    let (change, branch_state, _) = branch.state(Some(gst::ClockTime::ZERO));
                    change.map_err(|error| {
                        pipeline_error("gstreamer_pipeline_observation_failed", error.to_string())
                    })?;
                    set_start_observation(managed, branch_state == gst::State::Playing);
                } else if gst_state == gst::State::Playing {
                    managed.observed_state = PipelineObservedState::Running;
                    managed.health_reasons.clear();
                }
            }
        }
    }
    Ok(())
}

fn set_start_observation(managed: &mut ManagedPipeline, ready: bool) {
    if ready {
        managed.observed_state = PipelineObservedState::Running;
        managed.health_reasons.clear();
    } else {
        managed.observed_state = PipelineObservedState::Preparing;
        managed.health_reasons = vec!["Streaming output is waiting for source audio or server readiness".to_owned()];
    }
}

fn activate_pipeline(pipeline: &gst::Pipeline) -> PortResult<bool> {
    if pipeline.by_name("hls_output").is_none() {
        transition_pipeline(
            pipeline,
            gst::State::Playing,
            "gstreamer_pipeline_start_failed",
        )?;
        return Ok(icecast_output_ready(pipeline)?.unwrap_or(true));
    }
    pipeline
        .set_state(gst::State::Playing)
        .map_err(|error| pipeline_error("gstreamer_pipeline_start_failed", error.to_string()))?;
    if let Some(reason) = bus_error(pipeline) {
        return Err(pipeline_error("gstreamer_pipeline_start_failed", reason));
    }
    let (change, current, pending) = pipeline.state(Some(gst::ClockTime::ZERO));
    change.map_err(|error| pipeline_error("gstreamer_pipeline_start_failed", error.to_string()))?;
    if current == gst::State::Playing {
        return Ok(true);
    }
    if pending == gst::State::Playing {
        tracing::info!("HLS start accepted; waiting for asynchronous audio preroll");
        return Ok(false);
    }
    Err(pipeline_error(
        "gstreamer_pipeline_start_failed",
        format!("HLS reached {current:?} with pending state {pending:?}"),
    ))
}

fn icecast_output_ready(bin: &impl IsA<gst::Bin>) -> PortResult<Option<bool>> {
    let Some(sink) = bin.by_name("icecast_output") else {
        return Ok(None);
    };
    sink.property::<gst::Structure>("stats").get::<u64>("rendered")
        .map(|rendered| Some(rendered > 0))
        .map_err(|error| pipeline_error("gstreamer_pipeline_observation_failed", error.to_string()))
}

fn configure_hls_output(bin: &impl IsA<gst::Bin>) -> PortResult<()> {
    let Some(sink) = bin.by_name("hls_output") else {
        return Ok(());
    };
    let sink = sink.downcast::<gst::Bin>().map_err(|_| {
        pipeline_error("gstreamer_pipeline_prepare_failed", "HLS output is not a bin")
    })?;
    let mut muxers = sink.children().into_iter().filter(|element| {
        element.factory().is_some_and(|factory| factory.name() == "splitmuxsink")
    });
    let splitmux = muxers.next().ok_or_else(|| {
        pipeline_error("gstreamer_pipeline_prepare_failed", "HLS output has no splitmuxsink")
    })?;
    if muxers.next().is_some() || splitmux.find_property("reset-muxer").is_none() {
        return Err(pipeline_error(
            "gstreamer_pipeline_prepare_failed",
            "HLS output does not support safe muxer reset",
        ));
    }
    // Resetting the muxer prevents segment state from surviving failed fragment opens.
    splitmux.set_property("reset-muxer", true);
    Ok(())
}

fn install_icecast_problem_handler(bin: &impl IsA<gst::Bin>) -> PortResult<Option<Arc<AtomicI32>>> {
    let Some(sink) = bin.by_name("icecast_output") else {
        return Ok(None);
    };
    if gst::glib::subclass::SignalId::lookup("connection-problem", sink.type_()).is_none() {
        return Err(pipeline_error(
            "icecast_recovery_unsupported",
            "the Icecast sink does not expose connection failure details",
        ));
    }
    let problem = Arc::new(AtomicI32::new(0));
    let handler = Arc::clone(&problem);
    sink.connect("connection-problem", false, move |values| {
        match values.get(1).and_then(|value| value.get::<i32>().ok()) {
            Some(code) => handler.store(code, Ordering::Release),
            None => {
                handler.store(i32::MIN, Ordering::Release);
                tracing::error!("Icecast sink reported an invalid connection failure");
            }
        }
        None
    });
    Ok(Some(problem))
}

fn retryable_icecast_problem(code: i32) -> bool {
    // libshout connection, socket, disconnected, busy and retry errors; login failures are terminal.
    matches!(code, -2 | -4 | -8 | -10 | -13)
}

fn drain_pipeline_errors(pipeline: &gst::Pipeline) -> Vec<(Option<Uuid>, String)> {
    let Some(bus) = pipeline.bus() else {
        return Vec::new();
    };
    let mut errors = Vec::new();
    while let Some(message) = bus.pop_filtered(&[gst::MessageType::Error]) {
        if let gst::MessageView::Error(error) = message.view() {
            let source = message
                .src()
                .map(|source| source.name().to_string())
                .unwrap_or_else(|| "unknown".to_owned());
            errors.push((
                branch_id_for_message(&message),
                format!("GStreamer element {source} failed: {}", error.error()),
            ));
        }
    }
    errors
}

fn branch_id_for_message(message: &gst::Message) -> Option<Uuid> {
    let mut object = message.src().cloned();
    while let Some(current) = object {
        let name = current.name();
        if let Some(value) = name.strip_prefix("arc-branch-") {
            return Uuid::parse_str(value).ok();
        }
        object = current.parent();
    }
    None
}

fn transition_pipeline(
    pipeline: &gst::Pipeline,
    target: gst::State,
    error_code: &'static str,
) -> PortResult<()> {
    pipeline.set_state(target).map_err(|error| {
        pipeline_error(
            error_code,
            format!("GStreamer pipeline could not enter {target:?}: {error}"),
        )
    })?;
    let (state_change, state, _) = pipeline.state(Some(gst::ClockTime::from_seconds(
        STATE_CHANGE_TIMEOUT.as_secs(),
    )));
    state_change.map_err(|error| {
        pipeline_error(
            error_code,
            format!("GStreamer pipeline failed while entering {target:?}: {error}"),
        )
    })?;
    if state != target {
        let timeout_code = if target == gst::State::Playing {
            "gstreamer_pipeline_start_timeout"
        } else {
            "gstreamer_pipeline_stop_timeout"
        };
        return Err(pipeline_error(
            timeout_code,
            format!("GStreamer pipeline reached {state:?} instead of {target:?}"),
        ));
    }
    if target == gst::State::Playing {
        if let Some(reason) = bus_error(pipeline) {
            return Err(pipeline_error(error_code, reason));
        }
    }
    Ok(())
}

pub fn pipeline_description(
    source: &SourceMediaProfile,
    destination: &DestinationMediaProfile,
) -> PortResult<String> {
    let path = arc_domain::plan_media_path(source, destination)
        .map_err(|error| pipeline_error("invalid_media_profile", error.to_string()))?;
    if source.network_interface().is_some() || destination.network_interface().is_some() || matches!(path,
        MediaPath::AlsaL16ToRtpL24 | MediaPath::RtpL16ToRtpL24
        | MediaPath::RtpL24ToRtpL16 | MediaPath::RtpL24ToAlsaL16
        | MediaPath::RtpL24ToHls | MediaPath::RtpL24ToIcecast
        | MediaPath::HlsToRtpL24 | MediaPath::IcecastToRtpL24
        | MediaPath::ZephyrConnectRtpToRtpL24 | MediaPath::ZephyrConnectTcpToRtpL24)
        || matches!(destination,
            DestinationMediaProfile::RtpL16 { packet_time_us: Some(_), .. }
            | DestinationMediaProfile::RtpL24 { packet_time_us: Some(_), .. })
    {
        return Ok(format!(
            "{} source_tee. ! {}",
            shared_source_description(source)?,
            shared_branch_description(source, destination)?
        ));
    }
    let description = match (path, source, destination) {
        (
            MediaPath::UdpMpegTsToUdpMpegTs,
            SourceMediaProfile::UdpMpegTs { bind_address, port: source_port, .. },
            DestinationMediaProfile::UdpMpegTs { address, port: destination_port, .. },
        ) => format!(
            "udpsrc address={} port={source_port} ! udpsink host={} port={destination_port} sync=false async=false",
            gst_string(&bind_address.to_string())?,
            gst_string(&address.to_string())?,
        ),
        (
            MediaPath::AlsaL16ToRtpL16,
            SourceMediaProfile::AlsaL16 { device },
            DestinationMediaProfile::RtpL16 {
                address,
                port,
                payload_type,
                ..
            },
        ) => format!(
            "alsasrc device={} ! \
             audio/x-raw,format=S16LE,rate=48000,channels=2 ! \
             audioconvert ! audio/x-raw,format=S16BE,rate=48000,channels=2 ! \
             rtpL16pay pt={payload_type} ! \
             udpsink host={} port={port} sync=false async=false",
            gst_string(device)?,
            gst_string(&address.to_string())?,
        ),
        (
            MediaPath::RtpL16ToRtpL16,
            SourceMediaProfile::RtpL16 {
                bind_address,
                port: source_port,
                payload_type: source_payload_type,
                ..
            },
            DestinationMediaProfile::RtpL16 {
                address,
                port: destination_port,
                payload_type: destination_payload_type,
                ..
            },
        ) => rtp_audio_description(
            bind_address.to_string(),
            *source_port,
            "L16",
            *source_payload_type,
            "rtpL16depay",
            "rtpL16pay",
            *destination_payload_type,
            address.to_string(),
            *destination_port,
            None,
        )?,
        (
            MediaPath::RtpL24ToRtpL24,
            SourceMediaProfile::RtpL24 {
                bind_address,
                port: source_port,
                payload_type: source_payload_type,
                multicast_interface,
                ..
            },
            DestinationMediaProfile::RtpL24 {
                address,
                port: destination_port,
                payload_type: destination_payload_type,
                ..
            },
        ) => rtp_audio_description(
            bind_address.to_string(),
            *source_port,
            "L24",
            *source_payload_type,
            "rtpL24depay",
            "rtpL24pay",
            *destination_payload_type,
            address.to_string(),
            *destination_port,
            multicast_interface.as_deref(),
        )?,
        (
            MediaPath::RtpMp2tToSrtMpegTs,
            SourceMediaProfile::RtpMp2t { bind_address, port, .. },
            DestinationMediaProfile::SrtMpegTs {
                host,
                port: destination_port,
                mode,
                ..
            },
        ) => format!(
            "udpsrc address={} port={port} caps={} ! \
             rtpjitterbuffer ! rtpmp2tdepay ! srtsink uri={} async=false",
            gst_string(&bind_address.to_string())?,
            gst_string(
                "application/x-rtp,media=(string)video,clock-rate=(int)90000,\
                 encoding-name=(string)MP2T,payload=(int)33"
            )?,
            gst_string(&srt_uri(host, *destination_port, *mode)?)?,
        ),
        (
            MediaPath::SrtMpegTsToSrtMpegTs,
            SourceMediaProfile::SrtMpegTs {
                host: source_host,
                port: source_port,
                mode: source_mode,
                ..
            },
            DestinationMediaProfile::SrtMpegTs {
                host: destination_host,
                port: destination_port,
                mode: destination_mode,
                ..
            },
        ) => format!(
            "srtsrc uri={} ! srtsink uri={} async=false",
            gst_string(&srt_uri(source_host, *source_port, *source_mode)?)?,
            gst_string(&srt_uri(
                destination_host,
                *destination_port,
                *destination_mode
            )?)?,
        ),
        (
            MediaPath::UdpMpegTsToSrtMpegTs,
            SourceMediaProfile::UdpMpegTs { bind_address, port, .. },
            DestinationMediaProfile::SrtMpegTs { host, port: destination_port, mode, .. },
        ) => format!(
            "udpsrc address={} port={port} ! srtsink uri={} async=false",
            gst_string(&bind_address.to_string())?,
            gst_string(&srt_uri(host, *destination_port, *mode)?)?,
        ),
        (
            MediaPath::SrtMpegTsToUdpMpegTs,
            SourceMediaProfile::SrtMpegTs { host, port, mode, .. },
            DestinationMediaProfile::UdpMpegTs { address, port: destination_port, .. },
        ) => format!(
            "srtsrc uri={} ! udpsink host={} port={destination_port} sync=false async=false",
            gst_string(&srt_uri(host, *port, *mode)?)?,
            gst_string(&address.to_string())?,
        ),
        (
            MediaPath::RtpL16ToAlsaL16,
            SourceMediaProfile::RtpL16 { bind_address, port: source_port, payload_type: source_payload_type, .. },
            DestinationMediaProfile::AlsaL16 { device },
        ) => format!(
            "udpsrc address={} port={source_port} ! application/x-rtp,media=audio,encoding-name=L16,clock-rate=48000,channels=2,payload={source_payload_type} ! \
             rtpjitterbuffer ! rtpL16depay ! audioconvert ! audio/x-raw,format=S16LE,rate=48000,channels=2 ! alsasink device={} sync=false async=false",
            gst_string(&bind_address.to_string())?,
            gst_string(device)?,
        ),
        (
            MediaPath::AlsaL16ToAlsaL16,
            SourceMediaProfile::AlsaL16 { device: source_device },
            DestinationMediaProfile::AlsaL16 { device: destination_device },
        ) => format!(
            "alsasrc device={} ! audio/x-raw,format=S16LE,rate=48000,channels=2 ! alsasink device={} sync=false async=false",
            gst_string(source_device)?,
            gst_string(destination_device)?,
        ),
        (
            MediaPath::RtpL16ToWasapiL16,
            SourceMediaProfile::RtpL16 { bind_address, port: source_port, payload_type: source_payload_type, .. },
            DestinationMediaProfile::WasapiL16 { device },
        ) => format!(
            "udpsrc address={} port={source_port} ! application/x-rtp,media=audio,encoding-name=L16,clock-rate=48000,channels=2,payload={source_payload_type} ! \
             rtpjitterbuffer ! rtpL16depay ! audioconvert ! audio/x-raw,format=S16LE,rate=48000,channels=2 ! audioconvert ! wasapisink device={} sync=false async=false",
            gst_string(&bind_address.to_string())?,
            gst_string(device)?,
        ),
        (
            MediaPath::RtpL24ToWasapiL16,
            SourceMediaProfile::RtpL24 { bind_address, port, payload_type, multicast_interface, .. },
            DestinationMediaProfile::WasapiL16 { device },
        ) => format!(
            "{} ! audioconvert ! audio/x-raw,format=S16LE,rate=48000,channels=2 ! audioconvert ! wasapisink device={} sync=false async=false",
            rtp_input_description(bind_address.to_string(), *port, "L24", *payload_type, "rtpL24depay", multicast_interface.as_deref())?,
            gst_string(device)?,
        ),
        (
            MediaPath::HlsToRtpL16,
            SourceMediaProfile::Hls { uri },
            DestinationMediaProfile::RtpL16 { address, port, payload_type, .. },
        ) => format!(
            "souphttpsrc location={} ! hlsdemux ! decodebin ! audioconvert ! audioresample ! \
             audio/x-raw,format=S16BE,rate=48000,channels=2 ! identity sync=true ! rtpL16pay pt={payload_type} ! \
             udpsink host={} port={port} sync=false async=false",
            gst_string(uri)?,
            gst_string(&address.to_string())?,
        ),
        (
            MediaPath::IcecastToRtpL16,
            SourceMediaProfile::Icecast { uri },
            DestinationMediaProfile::RtpL16 { address, port, payload_type, .. },
        ) => format!(
            "souphttpsrc location={} ! decodebin ! audioconvert ! audioresample ! \
             audio/x-raw,format=S16BE,rate=48000,channels=2 ! rtpL16pay pt={payload_type} ! \
             udpsink host={} port={port} sync=false async=false",
            gst_string(uri)?,
            gst_string(&address.to_string())?,
        ),
        (
            MediaPath::RtpL16ToHls,
            SourceMediaProfile::RtpL16 { bind_address, port: source_port, payload_type: source_payload_type, .. },
            DestinationMediaProfile::Hls { location },
        ) => format!(
            "udpsrc address={} port={source_port} ! application/x-rtp,media=audio,encoding-name=L16,clock-rate=48000,channels=2,payload={source_payload_type} ! \
             rtpjitterbuffer ! rtpL16depay ! {}",
            gst_string(&bind_address.to_string())?,
            hls_destination_description(location)?,
        ),
        (
            MediaPath::RtpL16ToIcecast,
            SourceMediaProfile::RtpL16 { bind_address, port: source_port, payload_type: source_payload_type, .. },
            DestinationMediaProfile::Icecast { host, port, mount, username, password, codec },
        ) => format!(
                "udpsrc address={} port={source_port} ! application/x-rtp,media=audio,encoding-name=L16,clock-rate=48000,channels=2,payload={source_payload_type} ! \
                 rtpjitterbuffer ! rtpL16depay ! {}",
                gst_string(&bind_address.to_string())?,
                icecast_destination_description(host, *port, mount, username, password, *codec)?,
            ),
        (
            MediaPath::ZephyrConnectRtpToRtpL16 | MediaPath::ZephyrConnectTcpToRtpL16,
            SourceMediaProfile::ZephyrConnectRtp { .. } | SourceMediaProfile::ZephyrConnectTcp { .. },
            DestinationMediaProfile::RtpL16 {
                address,
                port: destination_port,
                payload_type: destination_payload_type,
                ..
            },
        ) => format!(
            "{} ! rtpL16pay pt={destination_payload_type} ! \
             udpsink host={} port={destination_port} sync=false async=false",
            zephyr_audio_source_description(source)?,
            gst_string(&address.to_string())?,
        ),
        _ => {
            return Err(pipeline_error(
                "unsupported_media_path",
                "media path does not have a GStreamer implementation",
            ))
        }
    };
    Ok(description)
}

fn shared_source_description(source: &SourceMediaProfile) -> PortResult<String> {
    let description = match source {
        SourceMediaProfile::AlsaL16 { device } => format!(
            "alsasrc device={} ! \
             audio/x-raw,format=S16LE,rate=48000,channels=2 ! \
             audioconvert ! audio/x-raw,format=S16BE,rate=48000,channels=2 ! \
             tee name=source_tee",
            gst_string(device)?,
        ),
        SourceMediaProfile::WasapiL16 { device } => format!(
            "wasapisrc device={} ! \
             audio/x-raw,format=S16LE,rate=48000,channels=2 ! \
             audioconvert ! audio/x-raw,format=S16BE,rate=48000,channels=2 ! \
             tee name=source_tee",
            gst_string(device)?,
        ),
        SourceMediaProfile::RtpL16 {
            bind_address,
            port,
            payload_type,
            ..
        } => rtp_source_description(
            bind_address.to_string(),
            *port,
            "L16",
            *payload_type,
            "rtpL16depay",
            None,
        )?,
        SourceMediaProfile::RtpL24 {
            bind_address,
            port,
            payload_type,
            multicast_interface,
            ..
        } => rtp_source_description(
            bind_address.to_string(),
            *port,
            "L24",
            *payload_type,
            "rtpL24depay",
            multicast_interface.as_deref(),
        )?,
        SourceMediaProfile::RtpMp2t { bind_address, port, .. } => format!(
            "udpsrc address={} port={port} caps={} ! \
             rtpjitterbuffer ! rtpmp2tdepay ! tee name=source_tee",
            gst_string(&bind_address.to_string())?,
            gst_string(
                "application/x-rtp,media=(string)video,clock-rate=(int)90000,\
                 encoding-name=(string)MP2T,payload=(int)33"
            )?,
        ),
        SourceMediaProfile::UdpMpegTs { bind_address, port, .. } => format!(
            "udpsrc address={} port={port} ! tee name=source_tee",
            gst_string(&bind_address.to_string())?,
        ),
        SourceMediaProfile::Hls { uri } => format!(
            "souphttpsrc location={} ! hlsdemux ! decodebin ! audioconvert ! audioresample ! \
             audio/x-raw,format=S16BE,rate=48000,channels=2 ! identity sync=true ! tee name=source_tee",
            gst_string(uri)?,
        ),
        SourceMediaProfile::Icecast { uri } => format!(
            "souphttpsrc location={} ! decodebin ! audioconvert ! audioresample ! \
             audio/x-raw,format=S16BE,rate=48000,channels=2 ! tee name=source_tee",
            gst_string(uri)?,
        ),
        SourceMediaProfile::SrtMpegTs { host, port, mode, .. } => format!(
            "srtsrc uri={} ! tee name=source_tee",
            gst_string(&srt_uri(host, *port, *mode)?)?,
        ),
        SourceMediaProfile::ZephyrConnectRtp { .. } | SourceMediaProfile::ZephyrConnectTcp { .. } =>
            format!("{} ! tee name=source_tee", zephyr_audio_source_description(source)?),
    };
    bind_selected_source(source, description)
}

fn zephyr_audio_source_description(source: &SourceMediaProfile) -> PortResult<String> {
    let delay = match source {
        SourceMediaProfile::ZephyrConnectRtp { audio_buffer_ms, .. } => format!(
            " ! queue max-size-buffers=0 max-size-bytes=1200000 max-size-time=6000000000 \
             ! identity name=zephyr_audio_delay sync=true ts-offset={}",
            u64::from(*audio_buffer_ms) * 1_000_000
        ),
        SourceMediaProfile::ZephyrConnectTcp { .. } => String::new(),
        _ => return Err(pipeline_error("invalid_zephyr_profile", "source is not Zephyr Connect")),
    };
    Ok(format!(
        "appsrc name=zephyr_appsrc is-live=true format=time do-timestamp=true ! \
         capsfilter caps={} ! aacparse ! avdec_aac ! \
         audioconvert ! audioresample ! audio/x-raw,format=S16BE,rate=48000,channels=2{delay}",
        gst_string("audio/mpeg,mpegversion=(int)4,stream-format=(string)adts,rate=(int)48000,channels=(int)2")?,
    ))
}

fn shared_branch_description(
    source: &SourceMediaProfile,
    destination: &DestinationMediaProfile,
) -> PortResult<String> {
    let queue = format!(
        "queue max-size-buffers={BRANCH_QUEUE_MAX_BUFFERS} \
         max-size-bytes=0 max-size-time=0 leaky=downstream"
    );
    let description = match (
        arc_domain::plan_media_path(source, destination),
        destination,
    ) {
        (
            Ok(MediaPath::UdpMpegTsToUdpMpegTs),
            DestinationMediaProfile::UdpMpegTs { address, port, .. },
        ) => format!(
            "{queue} ! udpsink host={} port={port} sync=false async=false",
            gst_string(&address.to_string())?,
        ),
        (
            Ok(MediaPath::UdpMpegTsToSrtMpegTs),
            DestinationMediaProfile::SrtMpegTs { host, port, mode, .. },
        ) => format!(
            "{queue} ! srtsink uri={} async=false wait-for-connection=false",
            gst_string(&srt_uri(host, *port, *mode)?)?,
        ),
        (
            Ok(MediaPath::SrtMpegTsToUdpMpegTs),
            DestinationMediaProfile::UdpMpegTs { address, port, .. },
        ) => format!(
            "{queue} ! udpsink host={} port={port} sync=false async=false",
            gst_string(&address.to_string())?,
        ),
        (
            Ok(MediaPath::AlsaL16ToRtpL16 | MediaPath::RtpL16ToRtpL16 | MediaPath::HlsToRtpL16 | MediaPath::IcecastToRtpL16 | MediaPath::RtpL24ToRtpL16 | MediaPath::ZephyrConnectRtpToRtpL16 | MediaPath::ZephyrConnectTcpToRtpL16),
            DestinationMediaProfile::RtpL16 {
                address,
                port,
                payload_type,
                packet_time_us,
                ..
            },
        ) => format!(
            "{queue} ! {}rtpL16pay pt={payload_type}{} ! \
             udpsink host={} port={port} sync={} async=false",
            if matches!(source, SourceMediaProfile::RtpL24 { .. }) { "audioconvert ! audio/x-raw,format=S16BE,rate=48000,channels=2 ! " } else { "" },
            rtp_packet_time_properties(*packet_time_us),
            gst_string(&address.to_string())?,
            packet_time_us.is_some(),
        ),
        (
            Ok(MediaPath::RtpL24ToRtpL24 | MediaPath::AlsaL16ToRtpL24 | MediaPath::RtpL16ToRtpL24 | MediaPath::HlsToRtpL24 | MediaPath::IcecastToRtpL24 | MediaPath::ZephyrConnectRtpToRtpL24 | MediaPath::ZephyrConnectTcpToRtpL24),
            DestinationMediaProfile::RtpL24 {
                address,
                port,
                payload_type,
                packet_time_us,
                ..
            },
        ) => format!(
            "{queue} ! {}rtpL24pay pt={payload_type}{} ! \
             udpsink host={} port={port} sync={} async=false",
            if matches!(source, SourceMediaProfile::RtpL24 { .. }) { "" } else { "audioconvert ! audio/x-raw,format=S24BE,rate=48000,channels=2 ! " },
            rtp_packet_time_properties(*packet_time_us),
            gst_string(&address.to_string())?,
            packet_time_us.is_some(),
        ),
        (
            Ok(MediaPath::RtpL16ToHls | MediaPath::RtpL24ToHls),
            DestinationMediaProfile::Hls { location },
        ) => format!(
            "{queue} ! {}",
            hls_destination_description(location)?,
        ),
        (
            Ok(MediaPath::RtpL16ToIcecast | MediaPath::RtpL24ToIcecast),
            DestinationMediaProfile::Icecast { host, port, mount, username, password, codec },
        ) => format!(
            "{queue} ! {}",
            icecast_destination_description(host, *port, mount, username, password, *codec)?,
        ),
        (
            Ok(MediaPath::RtpL16ToAlsaL16 | MediaPath::RtpL24ToAlsaL16 | MediaPath::AlsaL16ToAlsaL16),
            DestinationMediaProfile::AlsaL16 { device },
        ) => format!(
            "{queue} ! audioconvert ! audio/x-raw,format=S16LE,rate=48000,channels=2 ! alsasink device={} sync=false async=false",
            gst_string(device)?,
        ),
        (
            Ok(MediaPath::RtpL16ToWasapiL16 | MediaPath::RtpL24ToWasapiL16),
            DestinationMediaProfile::WasapiL16 { device },
        ) => format!(
            "{queue} ! audioconvert ! audio/x-raw,format=S16LE,rate=48000,channels=2 ! audioconvert ! wasapisink device={} sync=false async=false",
            gst_string(device)?,
        ),
        (
            Ok(MediaPath::RtpMp2tToSrtMpegTs | MediaPath::SrtMpegTsToSrtMpegTs),
            DestinationMediaProfile::SrtMpegTs { host, port, mode, .. },
        ) => {
            // A disconnected sink must not block serialized queries on the shared tee.
            format!(
                "{queue} ! srtsink uri={} async=false wait-for-connection=false",
                gst_string(&srt_uri(host, *port, *mode)?)?,
            )
        }
        _ => {
            return Err(pipeline_error(
                "unsupported_media_path",
                "media path does not have a shared-source GStreamer branch",
            ))
        }
    };
    bind_selected_destination(destination, description)
}

fn selected_interface_address(name: &str, ipv4: bool) -> PortResult<std::net::IpAddr> {
    let networks = sysinfo::Networks::new_with_refreshed_list();
    let network = networks.list().get(name).ok_or_else(|| {
        pipeline_error("network_interface_unavailable", format!("network interface {name:?} is unavailable"))
    })?;
    let mut addresses: Vec<_> = network.ip_networks().iter()
        .map(|network| network.addr)
        .filter(|address| address.is_ipv4() == ipv4 && !address.is_unspecified())
        .collect();
    addresses.sort_unstable();
    addresses.dedup();
    match addresses.as_slice() {
        [address] => Ok(*address),
        [] => Err(pipeline_error("network_interface_unavailable", format!("network interface {name:?} has no compatible address"))),
        _ => Err(pipeline_error("network_interface_ambiguous", format!("network interface {name:?} has multiple compatible addresses"))),
    }
}

fn canonical_network_description(description: &str) -> String {
    let mut result = String::new();
    let mut remaining = description;
    while let Some((before, after)) = remaining.split_once(" localport=") {
        result.push_str(before);
        result.push_str(" localport=automatic");
        remaining = after.trim_start_matches(|character: char| character.is_ascii_digit());
    }
    result.push_str(remaining);
    result
}

fn srt_interface_properties(name: &str, host: &str, mode: arc_domain::SrtMode) -> PortResult<String> {
    let ipv4 = host.parse::<std::net::IpAddr>().map_or(true, |address| address.is_ipv4());
    let address = selected_interface_address(name, ipv4)?;
    if mode == arc_domain::SrtMode::Listener {
        let listen_address = host.parse::<std::net::IpAddr>().map_err(|_| {
            pipeline_error("network_interface_mismatch", "SRT listener address must be an IP address when an interface is selected")
        })?;
        if !listen_address.is_unspecified() && listen_address != address {
            return Err(pipeline_error("network_interface_mismatch", "SRT listener address is not on the selected interface"));
        }
    }
    let local_port = if mode == arc_domain::SrtMode::Caller {
        let socket = std::net::UdpSocket::bind(std::net::SocketAddr::new(address, 0))
            .map_err(|error| pipeline_error("network_interface_unavailable", format!("cannot allocate SRT caller port on {name:?}: {error}")))?;
        Some(socket.local_addr().map_err(|error| pipeline_error("network_interface_unavailable", error.to_string()))?.port())
    } else {
        None
    };
    Ok(format!(" localaddress={}{}", gst_string(&address.to_string())?,
        local_port.map_or_else(String::new, |port| format!(" localport={port}"))))
}

fn bind_selected_source(source: &SourceMediaProfile, description: String) -> PortResult<String> {
    let Some(interface) = source.network_interface() else { return Ok(description) };
    match source {
        SourceMediaProfile::SrtMpegTs { host, port, mode, .. } => {
            let properties = srt_interface_properties(interface, host, *mode)?;
            let description = bind_srt_interface(description, interface, host, *port, *mode)?;
            Ok(description.replacen(" ! ", &format!("{properties} ! "), 1))
        }
        SourceMediaProfile::RtpL16 { bind_address, .. }
        | SourceMediaProfile::RtpL24 { bind_address, .. }
        | SourceMediaProfile::RtpMp2t { bind_address, .. }
        | SourceMediaProfile::UdpMpegTs { bind_address, .. } => {
            let local = selected_interface_address(interface, bind_address.is_ipv4())?;
            let description = description.replacen("udpsrc ", "udpsrc name=arc_network_source ", 1);
            if bind_address.is_multicast() {
                let property = format!(" multicast-iface={}", gst_string(interface)?);
                Ok(description.replacen(" ! ", &format!("{property} ! "), 1))
            } else {
                if !bind_address.is_unspecified() && *bind_address != local {
                    return Err(pipeline_error("network_interface_mismatch", "input bind address is not on the selected interface"));
                }
                Ok(description.replacen(
                    &format!("address={}", gst_string(&bind_address.to_string())?),
                    &format!("address={}", gst_string(&local.to_string())?), 1))
            }
        }
        _ => Err(pipeline_error("network_interface_unsupported", "input does not support interface selection")),
    }
}

fn bind_selected_destination(destination: &DestinationMediaProfile, description: String) -> PortResult<String> {
    let Some(interface) = destination.network_interface() else { return Ok(description) };
    match destination {
        DestinationMediaProfile::SrtMpegTs { host, port, mode, .. } => {
            let description = bind_srt_interface(description, interface, host, *port, *mode)?;
            Ok(format!("{description}{}", srt_interface_properties(interface, host, *mode)?))
        }
        DestinationMediaProfile::RtpL16 { address, .. }
        | DestinationMediaProfile::RtpL24 { address, .. }
        | DestinationMediaProfile::UdpMpegTs { address, .. } => {
            let local = selected_interface_address(interface, address.is_ipv4())?;
            let description = description.replacen("udpsink ", "udpsink name=arc_network_destination ", 1);
            Ok(format!("{description} bind-address={}{}", gst_string(&local.to_string())?,
                if address.is_multicast() { format!(" multicast-iface={}", gst_string(interface)?) } else { String::new() }))
        }
        _ => Err(pipeline_error("network_interface_unsupported", "output does not support interface selection")),
    }
}

fn bind_srt_interface(description: String, interface: &str, host: &str, port: u16, mode: SrtMode) -> PortResult<String> {
    if !cfg!(target_os = "linux") {
        return Err(pipeline_error("network_interface_unsupported", "strict SRT interface selection requires Linux"));
    }
    let original = srt_uri(host, port, mode)?;
    let mut selected = url::Url::parse(&original)
        .map_err(|error| pipeline_error("invalid_media_profile", format!("invalid SRT URI: {error}")))?;
    selected.query_pairs_mut().append_pair("bindtodevice", interface);
    let original = gst_string(&original)?;
    if !description.contains(&original) {
        return Err(pipeline_error("gstreamer_pipeline_prepare_failed", "SRT graph is missing its configured URI"));
    }
    Ok(description.replacen(&original, &gst_string(selected.as_str())?, 1))
}

fn configure_network_sockets(
    graph: &impl IsA<gst::Bin>,
    source: Option<&SourceMediaProfile>,
    destination: Option<&DestinationMediaProfile>,
) -> PortResult<()> {
    if let Some(source) = source {
        if let Some(interface) = source.network_interface() {
            let binding = match source {
                SourceMediaProfile::RtpL16 { bind_address, port, .. }
                | SourceMediaProfile::RtpL24 { bind_address, port, .. }
                | SourceMediaProfile::RtpMp2t { bind_address, port, .. }
                | SourceMediaProfile::UdpMpegTs { bind_address, port, .. } => Some((*bind_address, *port)),
                _ => None,
            };
            if let Some((address, port)) = binding {
                let local = if address.is_multicast() {
                    if address.is_ipv4() { std::net::Ipv4Addr::UNSPECIFIED.into() } else { std::net::Ipv6Addr::UNSPECIFIED.into() }
                } else {
                    selected_interface_address(interface, address.is_ipv4())?
                };
                bind_udp_socket(graph, "arc_network_source", interface, std::net::SocketAddr::new(local, port), true)?;
            }
        }
    }
    if let Some(destination) = destination {
        if let Some(interface) = destination.network_interface() {
            let address = match destination {
                DestinationMediaProfile::RtpL16 { address, .. }
                | DestinationMediaProfile::RtpL24 { address, .. }
                | DestinationMediaProfile::UdpMpegTs { address, .. } => Some(*address),
                _ => None,
            };
            if let Some(address) = address {
                let local = selected_interface_address(interface, address.is_ipv4())?;
                bind_udp_socket(graph, "arc_network_destination", interface, std::net::SocketAddr::new(local, 0), false)?;
            }
        }
    }
    Ok(())
}

#[cfg(target_os = "linux")]
fn bind_udp_socket(graph: &impl IsA<gst::Bin>, element_name: &str, interface: &str, local: std::net::SocketAddr, reuse: bool) -> PortResult<()> {
    use socket2::{Domain, Protocol, Socket, Type};
    let failed = |error: String| pipeline_error("network_interface_bind_failed", format!("cannot bind UDP socket to interface {interface:?}: {error}"));
    let socket = Socket::new(Domain::for_address(local), Type::DGRAM, Some(Protocol::UDP)).map_err(|error| failed(error.to_string()))?;
    socket.bind_device(Some(interface.as_bytes())).map_err(|error| failed(error.to_string()))?;
    if reuse {
        socket.set_reuse_address(true).map_err(|error| failed(error.to_string()))?;
    }
    socket.bind(&local.into()).map_err(|error| failed(error.to_string()))?;
    let socket = gio::Socket::from_fd(socket.into()).map_err(|error| failed(error.to_string()))?;
    let element = graph.by_name(element_name).ok_or_else(|| {
        pipeline_error("gstreamer_pipeline_prepare_failed", format!("media graph is missing {element_name}"))
    })?;
    element.set_property("socket", socket);
    Ok(())
}

#[cfg(not(target_os = "linux"))]
fn bind_udp_socket(_graph: &impl IsA<gst::Bin>, _element_name: &str, _interface: &str, _local: std::net::SocketAddr, _reuse: bool) -> PortResult<()> {
    Err(pipeline_error("network_interface_unsupported", "strict UDP interface selection requires Linux"))
}

fn rtp_packet_time_properties(packet_time_us: Option<u32>) -> String {
    packet_time_us.map_or_else(String::new, |value| {
        let nanoseconds = u64::from(value) * 1000;
        format!(" min-ptime={nanoseconds} max-ptime={nanoseconds}")
    })
}

fn icecast_destination_description(
    host: &str,
    port: u16,
    mount: &str,
    username: &str,
    password: &str,
    codec: arc_domain::StreamingCodec,
) -> PortResult<String> {
    let encoding = match codec {
        arc_domain::StreamingCodec::Mp3 => "lamemp3enc ! mpegaudioparse",
        arc_domain::StreamingCodec::Opus => "opusenc ! oggmux",
        arc_domain::StreamingCodec::Aac => {
            return Err(pipeline_error(
                "icecast_aac_unavailable",
                "AAC Icecast publishing is not supported yet; choose MP3 or Ogg/Opus",
            ))
        }
    };
    Ok(format!(
        "audioconvert ! {encoding} ! shout2send name=icecast_output ip={} port={port} mount={} username={} password={} public=false async=false",
        gst_string(host)?,
        gst_string(mount)?,
        gst_string(username)?,
        gst_string(password)?,
    ))
}

fn hls_destination_description(location: &str) -> PortResult<String> {
    Ok(format!(
        "audioconvert ! voaacenc ! aacparse ! hls_output.audio hlssink2 name=hls_output \
         location={} playlist-location={} target-duration=2 playlist-length=3 max-files=5",
        gst_string(location)?,
        gst_string(&format!("{location}.m3u8"))?,
    ))
}

fn rtp_source_description(
    bind_address: String,
    source_port: u16,
    encoding: &str,
    payload_type: u8,
    depayloader: &str,
    multicast_interface: Option<&str>,
) -> PortResult<String> {
    Ok(format!(
        "{} ! tee name=source_tee",
        rtp_input_description(bind_address, source_port, encoding, payload_type, depayloader, multicast_interface)?
    ))
}

fn rtp_input_description(
    bind_address: String,
    source_port: u16,
    encoding: &str,
    payload_type: u8,
    depayloader: &str,
    multicast_interface: Option<&str>,
) -> PortResult<String> {
    let caps = format!(
        "application/x-rtp,media=(string)audio,clock-rate=(int)48000,\
         encoding-name=(string){encoding},channels=(int)2,payload=(int){payload_type}"
    );
    Ok(format!(
        "udpsrc address={} port={source_port}{} caps={} ! \
         rtpjitterbuffer ! {depayloader}",
        gst_string(&bind_address)?,
        multicast_interface_property(multicast_interface)?,
        gst_string(&caps)?,
    ))
}

fn rtp_audio_description(
    bind_address: String,
    source_port: u16,
    encoding: &str,
    source_payload_type: u8,
    depayloader: &str,
    payloader: &str,
    destination_payload_type: u8,
    destination_address: String,
    destination_port: u16,
    multicast_interface: Option<&str>,
) -> PortResult<String> {
    Ok(format!(
        "{} ! {payloader} pt={destination_payload_type} ! \
         udpsink host={} port={destination_port} sync=false async=false",
        rtp_input_description(bind_address, source_port, encoding, source_payload_type, depayloader, multicast_interface)?,
        gst_string(&destination_address)?,
    ))
}

fn multicast_interface_property(interface: Option<&str>) -> PortResult<String> {
    match interface {
        Some(interface) => Ok(format!(" multicast-iface={}", gst_string(interface)?)),
        None => Ok(String::new()),
    }
}

fn srt_uri(host: &str, port: u16, mode: SrtMode) -> PortResult<String> {
    let mut uri = url::Url::parse("srt://localhost").expect("static SRT URI is valid");
    let host = if host.parse::<std::net::Ipv6Addr>().is_ok() {
        format!("[{host}]")
    } else {
        host.to_owned()
    };
    uri.set_host(Some(&host))
        .map_err(|_| pipeline_error("invalid_media_profile", "SRT host is not a valid URI host"))?;
    uri.set_port(Some(port))
        .map_err(|_| pipeline_error("invalid_media_profile", "SRT port is not a valid URI port"))?;
    uri.query_pairs_mut().append_pair(
        "mode",
        match mode {
            SrtMode::Caller => "caller",
            SrtMode::Listener => "listener",
        },
    );
    Ok(uri.to_string())
}

fn gst_string(value: &str) -> PortResult<String> {
    if value.chars().any(char::is_control) {
        return Err(pipeline_error(
            "invalid_media_profile",
            "media configuration contains a control character",
        ));
    }
    Ok(format!(
        "\"{}\"",
        value.replace('\\', "\\\\").replace('"', "\\\"")
    ))
}

fn bus_error(pipeline: &gst::Pipeline) -> Option<String> {
    let bus = pipeline.bus()?;
    let message = bus.pop_filtered(&[gst::MessageType::Error])?;
    match message.view() {
        gst::MessageView::Error(error) => {
            let source = message
                .src()
                .map(|source| source.name().to_string())
                .unwrap_or_else(|| "unknown".to_owned());
            Some(format!(
                "GStreamer element {source} failed: {}",
                error.error()
            ))
        }
        _ => Some("GStreamer pipeline reported an unexpected bus message".to_owned()),
    }
}

fn pipeline_error(code: &'static str, message: impl Into<String>) -> PortError {
    PortError {
        code,
        message: message.into(),
    }
}

#[cfg(test)]
mod streaming_tests;

#[cfg(test)]
mod tests {
    use std::{
        net::{IpAddr, Ipv4Addr, UdpSocket},
        sync::{
            atomic::{AtomicBool, AtomicUsize, Ordering},
            Arc,
        },
        time::Instant,
    };

    use super::*;
    use gstreamer_app::{AppSink, AppSinkCallbacks};

    #[test]
    fn network_interface_profiles_remain_compatible_with_old_json() {
        let old = serde_json::json!({"kind":"rtp_l16", "bindAddress":"0.0.0.0", "port":5004, "payloadType":96});
        let source: SourceMediaProfile = serde_json::from_value(old.clone()).unwrap();
        assert_eq!(serde_json::to_value(source).unwrap(), old);
        let new = serde_json::json!({"kind":"rtp_l16", "bindAddress":"239.192.57.33", "port":5004, "payloadType":96, "networkInterface":"audio0"});
        let source: SourceMediaProfile = serde_json::from_value(new.clone()).unwrap();
        assert_eq!(serde_json::to_value(source).unwrap(), new);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn selected_interfaces_bind_shared_and_standalone_graphs() {
        let source = SourceMediaProfile::RtpL16 {
            bind_address: IpAddr::from([239, 192, 57, 33]),
            port: 5004,
            payload_type: 96,
            network_interface: Some("lo".to_owned()),
        };
        let destination = DestinationMediaProfile::RtpL16 {
            address: IpAddr::from([239, 192, 60, 148]),
            port: 5004,
            payload_type: 96,
            packet_time_us: None,
            network_interface: Some("lo".to_owned()),
        };
        let input = shared_source_description(&source).unwrap();
        let output = shared_branch_description(&source, &destination).unwrap();
        assert!(input.contains("multicast-iface=\"lo\""));
        assert!(output.contains("bind-address=\"127.0.0.1\" multicast-iface=\"lo\""));
        let standalone = pipeline_description(&source, &destination).unwrap();
        assert!(standalone.contains(&input));
        assert!(standalone.contains(&output));
        let missing = SourceMediaProfile::RtpL16 {
            bind_address: IpAddr::from([239, 192, 57, 33]),
            port: 5004,
            payload_type: 96,
            network_interface: Some("arc-no-such-interface".to_owned()),
        };
        assert_eq!(shared_source_description(&missing).unwrap_err().code, "network_interface_unavailable");
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn selected_srt_caller_has_local_address_and_automatic_port() {
        let source = SourceMediaProfile::SrtMpegTs {
            host: "127.0.0.1".to_owned(),
            port: 5000,
            mode: SrtMode::Caller,
            network_interface: Some("lo".to_owned()),
        };
        let destination = DestinationMediaProfile::UdpMpegTs {
            address: Ipv4Addr::LOCALHOST.into(),
            port: 5001,
            network_interface: Some("lo".to_owned()),
        };
        let graph = pipeline_description(&source, &destination).unwrap();
        assert!(graph.contains("bindtodevice=lo"));
        assert!(graph.contains("localaddress=\"127.0.0.1\" localport="));
        assert!(graph.contains("bind-address=\"127.0.0.1\""));
        let another = pipeline_description(&source, &destination).unwrap();
        assert_eq!(canonical_network_description(&graph), canonical_network_description(&another));
        let listener = SourceMediaProfile::SrtMpegTs {
            host: "192.0.2.1".to_owned(),
            port: 5000,
            mode: SrtMode::Listener,
            network_interface: Some("lo".to_owned()),
        };
        assert_eq!(shared_source_description(&listener).unwrap_err().code, "network_interface_mismatch");
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn selected_udp_interfaces_forward_real_datagrams() {
        gst::init().unwrap();
        let reservation = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let source_port = reservation.local_addr().unwrap().port();
        drop(reservation);
        let receiver = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        receiver.set_read_timeout(Some(Duration::from_secs(3))).unwrap();
        let source = SourceMediaProfile::UdpMpegTs {
            bind_address: IpAddr::from([0, 0, 0, 0]),
            port: source_port,
            network_interface: Some("lo".to_owned()),
        };
        let destination = DestinationMediaProfile::UdpMpegTs {
            address: Ipv4Addr::LOCALHOST.into(),
            port: receiver.local_addr().unwrap().port(),
            network_interface: Some("lo".to_owned()),
        };
        let pipeline = parse_pipeline(&pipeline_description(&source, &destination).unwrap()).unwrap();
        configure_network_sockets(&pipeline, Some(&source), Some(&destination)).unwrap();
        for name in ["arc_network_source", "arc_network_destination"] {
            let element = pipeline.by_name(name).unwrap();
            let socket = element.property::<gio::Socket>("socket");
            let socket = socket2::SockRef::from(&socket);
            assert_eq!(socket.device().unwrap().as_deref(), Some(b"lo".as_slice()));
        }
        transition_pipeline(&pipeline, gst::State::Playing, "test_start_failed").unwrap();
        let sender = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        sender.send_to(b"interface-check", (Ipv4Addr::LOCALHOST, source_port)).unwrap();
        let mut bytes = [0; 64];
        let (size, peer) = receiver.recv_from(&mut bytes).unwrap();
        assert_eq!(&bytes[..size], b"interface-check");
        assert_eq!(peer.ip(), IpAddr::V4(Ipv4Addr::LOCALHOST));
        transition_pipeline(&pipeline, gst::State::Null, "test_stop_failed").unwrap();
    }

    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn selected_udp_interfaces_work_through_shared_preparation() {
        let media = GstreamerMediaPipeline::new().unwrap();
        let reservation = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let source_port = reservation.local_addr().unwrap().port();
        drop(reservation);
        let receiver = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        receiver.set_read_timeout(Some(Duration::from_secs(3))).unwrap();
        let source = SourceMediaProfile::UdpMpegTs {
            bind_address: Ipv4Addr::UNSPECIFIED.into(), port: source_port,
            network_interface: Some("lo".to_owned()),
        };
        let destination = DestinationMediaProfile::UdpMpegTs {
            address: Ipv4Addr::LOCALHOST.into(), port: receiver.local_addr().unwrap().port(),
            network_interface: Some("lo".to_owned()),
        };
        let identity = PipelineSourceIdentity { source_id: Uuid::new_v4(), source_revision: 1 };
        let specification = PipelineSpecification {
            pipeline_id: Uuid::new_v4(), assignment_generation: 1, source_identity: Some(identity),
            requirements: estimate_pipeline_requirements(&source, &destination).unwrap().requirements,
            configuration: serde_json::json!({ "source": source, "destination": destination }),
        };
        media.prepare(&specification).await.unwrap();
        {
            let state = media.lock_pipelines().unwrap();
            let input = state.source_groups[&identity].pipeline.by_name("arc_network_source").unwrap();
            let output = state.pipelines[&specification.pipeline_id].branch.as_ref().unwrap()
                .by_name("arc_network_destination").unwrap();
            for element in [input, output] {
                let socket = element.property::<gio::Socket>("socket");
                assert_eq!(socket2::SockRef::from(&socket).device().unwrap().as_deref(), Some(b"lo".as_slice()));
            }
        }
        media.start(specification.pipeline_id, 1).await.unwrap();
        let sender = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        sender.send_to(b"shared-interface-check", (Ipv4Addr::LOCALHOST, source_port)).unwrap();
        let mut bytes = [0; 64];
        let (size, _) = receiver.recv_from(&mut bytes).unwrap();
        assert_eq!(&bytes[..size], b"shared-interface-check");
        media.stop(specification.pipeline_id, 1).await.unwrap();
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn selected_udp_multicast_joins_and_receives_on_the_device() {
        gst::init().unwrap();
        let reservation = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let source_port = reservation.local_addr().unwrap().port();
        drop(reservation);
        let receiver = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        receiver.set_read_timeout(Some(Duration::from_secs(3))).unwrap();
        let source = SourceMediaProfile::UdpMpegTs {
            bind_address: IpAddr::from([239, 255, 60, 148]), port: source_port,
            network_interface: Some("lo".to_owned()),
        };
        let destination = DestinationMediaProfile::UdpMpegTs {
            address: Ipv4Addr::LOCALHOST.into(), port: receiver.local_addr().unwrap().port(),
            network_interface: Some("lo".to_owned()),
        };
        let pipeline = parse_pipeline(&pipeline_description(&source, &destination).unwrap()).unwrap();
        configure_network_sockets(&pipeline, Some(&source), Some(&destination)).unwrap();
        transition_pipeline(&pipeline, gst::State::Playing, "test_start_failed").unwrap();
        let sender = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        socket2::SockRef::from(&sender).set_multicast_if_v4(&Ipv4Addr::LOCALHOST).unwrap();
        sender.send_to(b"multicast-interface-check", (Ipv4Addr::new(239, 255, 60, 148), source_port)).unwrap();
        let mut bytes = [0; 64];
        let (size, _) = receiver.recv_from(&mut bytes).unwrap();
        assert_eq!(&bytes[..size], b"multicast-interface-check");
        transition_pipeline(&pipeline, gst::State::Null, "test_stop_failed").unwrap();
    }

    #[test]
    fn rtp_packet_time_and_cross_conversion_produce_expected_packets() {
        gst::init().unwrap();
        for source_l24 in [false, true] {
            for output_l24 in [false, true] {
                for packet_time_us in [125u32, 250, 1000, 4000] {
                    for shared in [false, true] {
                        let source = if source_l24 {
                            SourceMediaProfile::RtpL24 {
                                bind_address: Ipv4Addr::LOCALHOST.into(), port: 5004,
                                payload_type: 96, multicast_interface: None,
                                network_interface: None,
                            }
                        } else {
                            SourceMediaProfile::RtpL16 {
                                bind_address: Ipv4Addr::LOCALHOST.into(), port: 5004, payload_type: 96,
                                network_interface: None,
                            }
                        };
                        let receiver = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
                        receiver.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
                        let address = Ipv4Addr::LOCALHOST.into();
                        let port = receiver.local_addr().unwrap().port();
                        let destination = if output_l24 {
                            DestinationMediaProfile::RtpL24 {
                                address, port, payload_type: 96, packet_time_us: Some(packet_time_us),
                                network_interface: None,
                            }
                        } else {
                            DestinationMediaProfile::RtpL16 {
                                address, port, payload_type: 96, packet_time_us: Some(packet_time_us),
                                network_interface: None,
                            }
                        };
                        let description = if shared {
                            format!("{} source_tee. ! {}",
                                shared_source_description(&source).unwrap(),
                                shared_branch_description(&source, &destination).unwrap())
                        } else {
                            pipeline_description(&source, &destination).unwrap()
                        };
                        let (_, after_source) = description.split_once(" ! rtpjitterbuffer").unwrap();
                        let encoding = if source_l24 { "L24" } else { "L16" };
                        let graph = format!(
                            "appsrc name=input is-live=true format=time do-timestamp=true caps=\"application/x-rtp,media=audio,encoding-name={encoding},clock-rate=48000,channels=2,payload=96\" ! rtpjitterbuffer{after_source}"
                        );
                        let pipeline = parse_pipeline(&graph).unwrap();
                        let input = pipeline.by_name("input").unwrap().downcast::<AppSrc>().unwrap();
                        transition_pipeline(&pipeline, gst::State::Playing, "test_start_failed").unwrap();
                        let payload = if source_l24 {
                            [0x40, 0x00, 0x00, 0xc0, 0x00, 0x00].repeat(160)
                        } else {
                            [0x40, 0x00, 0xc0, 0x00].repeat(160)
                        };
                        for sequence in 0..20u16 {
                            let packet = build_zephyr_rtp_packet(
                                96, 123, sequence, u32::from(sequence) * 160, &payload,
                            );
                            input.push_buffer(gst::Buffer::from_mut_slice(packet)).unwrap();
                        }
                        let samples = packet_time_us * 48_000 / 1_000_000;
                        let bytes_per_frame = if output_l24 { 6 } else { 4 };
                        let mut previous = None;
                        let mut packet = [0u8; 2048];
                        for _ in 0..8 {
                            let size = receiver.recv(&mut packet).expect("RTP output packet");
                            assert_eq!(size, 12 + samples as usize * bytes_per_frame);
                            let (left, right) = if output_l24 {
                                (
                                    i32::from_be_bytes([packet[12], packet[13], packet[14], 0]) >> 8,
                                    i32::from_be_bytes([packet[15], packet[16], packet[17], 0]) >> 8,
                                )
                            } else {
                                (
                                    i32::from(i16::from_be_bytes([packet[12], packet[13]])) << 8,
                                    i32::from(i16::from_be_bytes([packet[14], packet[15]])) << 8,
                                )
                            };
                            assert!((left - 0x400000).abs() <= 256);
                            assert!((right + 0x400000).abs() <= 256);
                            let timestamp = u32::from_be_bytes(packet[4..8].try_into().unwrap());
                            if let Some(last) = previous {
                                assert_eq!(timestamp.wrapping_sub(last), samples);
                            }
                            previous = Some(timestamp);
                        }
                        transition_pipeline(&pipeline, gst::State::Null, "test_stop_failed").unwrap();
                    }
                }
            }
        }
    }

    #[test]
    fn legacy_rtp_profile_serialization_keeps_packet_time_unset() {
        for kind in ["rtp_l16", "rtp_l24"] {
            let mut json = serde_json::json!({
                "kind": kind, "address": "127.0.0.1", "port": 5004, "payloadType": 96
            });
            let profile: DestinationMediaProfile = serde_json::from_value(json.clone()).unwrap();
            assert!(serde_json::to_value(profile).unwrap().get("packetTimeUs").is_none());
            json["packetTimeUs"] = 250.into();
            let configured: DestinationMediaProfile = serde_json::from_value(json.clone()).unwrap();
            assert_eq!(serde_json::to_value(configured).unwrap(), json);
        }
    }

    #[test]
    fn configured_rtp_packet_time_paces_output_on_the_pipeline_clock() {
        gst::init().unwrap();
        let source = SourceMediaProfile::RtpL16 {
            bind_address: Ipv4Addr::LOCALHOST.into(), port: 5004, payload_type: 96,
            network_interface: None,
        };
        for output_l24 in [false, true] {
            for (packet_time_us, minimum_elapsed_ms) in [(250, 3), (1000, 14)] {
                let receiver = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
                receiver.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
                let address = Ipv4Addr::LOCALHOST.into();
                let port = receiver.local_addr().unwrap().port();
                let destination = if output_l24 {
                    DestinationMediaProfile::RtpL24 {
                        address, port, payload_type: 96, packet_time_us: Some(packet_time_us),
                        network_interface: None,
                    }
                } else {
                    DestinationMediaProfile::RtpL16 {
                        address, port, payload_type: 96, packet_time_us: Some(packet_time_us),
                        network_interface: None,
                    }
                };
                let branch = shared_branch_description(&source, &destination).unwrap();
                assert!(branch.contains(" sync=true async=false"));
                let graph = format!(
                    "audiotestsrc is-live=true samplesperbuffer=480 ! \
                     audio/x-raw,format=S16BE,rate=48000,channels=2 ! tee name=source_tee source_tee. ! {branch}"
                );
                let pipeline = parse_pipeline(&graph).unwrap();
                transition_pipeline(&pipeline, gst::State::Playing, "test_start_failed").unwrap();
                let mut packet = [0u8; 2048];
                receiver.recv(&mut packet).expect("first paced packet");
                let first = Instant::now();
                for _ in 0..19 {
                    receiver.recv(&mut packet).expect("subsequent paced packet");
                }
                assert!(first.elapsed() >= Duration::from_millis(minimum_elapsed_ms));
                transition_pipeline(&pipeline, gst::State::Null, "test_stop_failed").unwrap();
            }
        }
        let legacy = DestinationMediaProfile::RtpL16 {
            address: Ipv4Addr::LOCALHOST.into(), port: 5006, payload_type: 96,
            packet_time_us: None,
            network_interface: None,
        };
        assert!(shared_branch_description(&source, &legacy).unwrap().contains(" sync=false async=false"));
    }

    #[test]
    fn shared_rtp_source_fans_out_to_both_pcm_depths() {
        gst::init().unwrap();
        let source = SourceMediaProfile::RtpL24 {
            bind_address: Ipv4Addr::LOCALHOST.into(), port: 5004,
            payload_type: 96, multicast_interface: None,
            network_interface: None,
        };
        let receivers: Vec<_> = (0..2).map(|_| {
            let socket = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
            socket.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
            socket
        }).collect();
        let outputs = [
            DestinationMediaProfile::RtpL16 {
                address: Ipv4Addr::LOCALHOST.into(), port: receivers[0].local_addr().unwrap().port(),
                payload_type: 96, packet_time_us: Some(1000),
                network_interface: None,
            },
            DestinationMediaProfile::RtpL24 {
                address: Ipv4Addr::LOCALHOST.into(), port: receivers[1].local_addr().unwrap().port(),
                payload_type: 96, packet_time_us: Some(1000),
                network_interface: None,
            },
        ];
        let graph = format!(
            "appsrc name=input is-live=true format=time do-timestamp=true caps=\"application/x-rtp,media=audio,encoding-name=L24,clock-rate=48000,channels=2,payload=96\" ! \
             rtpjitterbuffer ! rtpL24depay ! tee name=source_tee source_tee. ! {} source_tee. ! {}",
            shared_branch_description(&source, &outputs[0]).unwrap(),
            shared_branch_description(&source, &outputs[1]).unwrap(),
        );
        let pipeline = parse_pipeline(&graph).unwrap();
        let input = pipeline.by_name("input").unwrap().downcast::<AppSrc>().unwrap();
        transition_pipeline(&pipeline, gst::State::Playing, "test_start_failed").unwrap();
        let payload = [0x40, 0, 0, 0xc0, 0, 0].repeat(160);
        for sequence in 0..20u16 {
            let packet = build_zephyr_rtp_packet(96, 123, sequence, u32::from(sequence) * 160, &payload);
            input.push_buffer(gst::Buffer::from_mut_slice(packet)).unwrap();
        }
        for (receiver, expected_size) in receivers.iter().zip([12 + 48 * 4, 12 + 48 * 6]) {
            let mut packet = [0u8; 2048];
            let size = receiver.recv(&mut packet).expect("mixed-depth output packet");
            assert_eq!(size, expected_size);
            assert!(packet[12..size].iter().any(|byte| *byte != 0));
        }
        transition_pipeline(&pipeline, gst::State::Null, "test_stop_failed").unwrap();
    }

    #[test]
    fn l24_parity_graphs_cover_existing_l16_source_types() {
        let address = IpAddr::V4(Ipv4Addr::LOCALHOST);
        let sources = [
            SourceMediaProfile::AlsaL16 { device: "test".to_owned() },
            SourceMediaProfile::Hls { uri: "http://127.0.0.1/test.m3u8".to_owned() },
            SourceMediaProfile::Icecast { uri: "http://127.0.0.1/test".to_owned() },
            SourceMediaProfile::ZephyrConnectTcp {
                interface_id: "test".to_owned(), bind_address: address, port: 9150,
                allowed_source_address: address, adts: arc_domain::AdtsProfile::default(),
                interleaved_gpio: None,
            },
            SourceMediaProfile::ZephyrConnectRtp {
                interface_id: "test".to_owned(), bind_address: address, port: 9150,
                allowed_source_address: address, allowed_source_port: 9151,
                audio_payload_type: 99, gpio_payload_type: 25, audio_ssrc: 1, gpio_ssrc: 2,
                auto_relearn_identity: false, audio_buffer_ms: 500,
                adts: arc_domain::AdtsProfile::default(), gpio: arc_domain::ZephyrGpioProfile::default(),
            },
        ];
        let destination = DestinationMediaProfile::RtpL24 {
            address, port: 5006, payload_type: 96, packet_time_us: None,
            network_interface: None,
        };
        for source in sources {
            let estimate = arc_domain::estimate_pipeline_requirements(&source, &destination).unwrap();
            assert!(estimate.requirements.media_paths.contains(estimate.media_path.as_str()));
            let branch = shared_branch_description(&source, &destination).unwrap();
            assert!(branch.contains("audioconvert ! audio/x-raw,format=S24BE"));
            assert!(branch.contains("rtpL24pay"));
            assert!(pipeline_description(&source, &destination).unwrap().contains(&branch));
        }
    }

    mod failing_stop_element {
        use super::*;
        use gst::glib;
        use gst::glib::subclass::prelude::*;
        use gst::subclass::prelude::*;

        #[derive(Default)]
        pub struct FailingStop {
            pub fail: AtomicBool,
            pub fail_start: AtomicBool,
        }

        #[gst::glib::object_subclass]
        impl ObjectSubclass for FailingStop {
            const NAME: &'static str = "ArcTestFailingStop";
            type Type = super::FailingStop;
            type ParentType = gst::Element;
        }

        impl ObjectImpl for FailingStop {}
        impl GstObjectImpl for FailingStop {}
        impl ElementImpl for FailingStop {
            fn change_state(
                &self,
                transition: gst::StateChange,
            ) -> Result<gst::StateChangeSuccess, gst::StateChangeError> {
                if transition == gst::StateChange::PausedToPlaying && self.fail_start.load(Ordering::SeqCst) {
                    return Err(gst::StateChangeError);
                }
                if transition == gst::StateChange::ReadyToNull && self.fail.load(Ordering::SeqCst) {
                    return Err(gst::StateChangeError);
                }
                self.parent_change_state(transition)
            }
        }
    }

    gst::glib::wrapper! {
        pub struct FailingStop(ObjectSubclass<failing_stop_element::FailingStop>)
            @extends gst::Element, gst::Object;
    }

    #[tokio::test]
    async fn failed_pipeline_cleanup_retains_the_output_until_stop_is_confirmed() {
        use gst::glib::subclass::prelude::ObjectSubclassIsExt;

        let media = GstreamerMediaPipeline::new().unwrap();
        let pipeline = gst::Pipeline::new();
        let element: FailingStop = gst::glib::Object::new();
        pipeline.add(&element).unwrap();
        transition_pipeline(&pipeline, gst::State::Playing, "test_start_failed").unwrap();
        element.imp().fail.store(true, Ordering::SeqCst);
        let id = Uuid::new_v4();
        let source = SourceMediaProfile::UdpMpegTs {
            bind_address: Ipv4Addr::LOCALHOST.into(), port: 11001,
            network_interface: None,
        };
        let destination = DestinationMediaProfile::UdpMpegTs {
            address: Ipv4Addr::LOCALHOST.into(), port: 11002,
            network_interface: None,
        };
        let specification = PipelineSpecification {
            pipeline_id: id,
            assignment_generation: 1,
            source_identity: None,
            requirements: estimate_pipeline_requirements(&source, &destination).unwrap().requirements,
            configuration: serde_json::json!({ "source": source, "destination": destination }),
        };
        media.lock_pipelines().unwrap().pipelines.insert(id, ManagedPipeline {
            generation: 1,
            description: pipeline_description(&source, &destination).unwrap(),
            pipeline: Some(pipeline.clone()),
            source_identity: None,
            branch: None,
            tee_pad: None,
            observed_state: PipelineObservedState::Running,
            health_reasons: Vec::new(),
            icecast_problem: None,
        });
        pipeline.bus().unwrap().post(
            gst::message::Error::builder(gst::ResourceError::Failed, "injected output failure")
                .src(&element)
                .build(),
        ).unwrap();

        assert_eq!(media.observe(id).await.unwrap_err().code, "gstreamer_pipeline_stop_failed");
        assert!(media.lock_pipelines().unwrap().pipelines[&id].pipeline.is_some());
        assert_eq!(media.prepare(&specification).await.unwrap_err().code, "gstreamer_pipeline_stop_unconfirmed");
        assert_eq!(media.start(id, 1).await.unwrap_err().code, "gstreamer_pipeline_stop_unconfirmed");
        assert_eq!(media.observe(id).await.unwrap_err().code, "gstreamer_pipeline_stop_failed");
        assert!(media.stop(id, 1).await.is_err());
        assert!(media.lock_pipelines().unwrap().pipelines[&id].pipeline.is_some());

        element.imp().fail.store(false, Ordering::SeqCst);
        let observation = media.observe(id).await.unwrap();
        assert_eq!(observation.state, PipelineObservedState::Failed);
        assert!(observation.health_reasons[0].contains("injected output failure"));
        assert!(media.lock_pipelines().unwrap().pipelines[&id].pipeline.is_none());
        media.stop(id, 1).await.unwrap();
    }

    #[tokio::test]
    async fn failed_shared_cleanup_blocks_recovery_until_branch_stops() {
        use gst::glib::subclass::prelude::ObjectSubclassIsExt;

        let media = GstreamerMediaPipeline::new().unwrap();
        let socket = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let port = socket.local_addr().unwrap().port();
        drop(socket);
        let source = SourceMediaProfile::UdpMpegTs {
            bind_address: Ipv4Addr::LOCALHOST.into(), port,
            network_interface: None,
        };
        let destination = DestinationMediaProfile::UdpMpegTs {
            address: Ipv4Addr::LOCALHOST.into(), port: 11002,
            network_interface: None,
        };
        let identity = PipelineSourceIdentity { source_id: Uuid::new_v4(), source_revision: 1 };
        let specification = PipelineSpecification {
            pipeline_id: Uuid::new_v4(),
            assignment_generation: 1,
            source_identity: Some(identity),
            requirements: estimate_pipeline_requirements(&source, &destination).unwrap().requirements,
            configuration: serde_json::json!({ "source": source, "destination": destination }),
        };
        let mut sibling = specification.clone();
        sibling.pipeline_id = Uuid::new_v4();
        media.prepare(&specification).await.unwrap();
        let element: FailingStop = gst::glib::Object::new();
        {
            let mut state = media.lock_pipelines().unwrap();
            let managed = state.pipelines.get_mut(&specification.pipeline_id).unwrap();
            managed.branch.as_ref().unwrap().add(&element).unwrap();
            managed.icecast_problem = Some(Arc::new(AtomicI32::new(-4)));
        }
        media.start(specification.pipeline_id, 1).await.unwrap();
        media.prepare(&sibling).await.unwrap();
        media.start(sibling.pipeline_id, 1).await.unwrap();
        element.imp().fail.store(true, Ordering::SeqCst);
        {
            let state = media.lock_pipelines().unwrap();
            state.source_groups[&identity].pipeline.bus().unwrap().post(
                gst::message::Error::builder(gst::ResourceError::Failed, "injected shared output failure")
                    .src(&element)
                    .build(),
            ).unwrap();
        }

        let id = specification.pipeline_id;
        assert_eq!(media.observe(id).await.unwrap_err().code, "gstreamer_pipeline_stop_failed");
        assert_eq!(media.prepare(&specification).await.unwrap_err().code, "gstreamer_pipeline_stop_unconfirmed");
        assert_eq!(media.start(id, 1).await.unwrap_err().code, "gstreamer_pipeline_stop_unconfirmed");
        assert_eq!(media.recover_stream(&specification).await.unwrap_err().code, "gstreamer_pipeline_stop_failed");
        {
            let state = media.lock_pipelines().unwrap();
            assert!(state.pipelines[&id].branch.is_some());
            assert!(state.source_groups[&identity].active_branches.contains(&id));
            assert!(state.source_groups[&identity].active_branches.contains(&sibling.pipeline_id));
        }
        assert_eq!(media.observe(id).await.unwrap_err().code, "gstreamer_pipeline_stop_failed");
        element.imp().fail.store(false, Ordering::SeqCst);
        let observation = media.observe(id).await.unwrap();
        assert_eq!(observation.state, PipelineObservedState::Failed);
        assert!(observation.health_reasons[0].contains("injected shared output failure"));
        assert!(media.lock_pipelines().unwrap().pipelines[&id].branch.is_none());
        assert_eq!(media.observe(sibling.pipeline_id).await.unwrap().state, PipelineObservedState::Running);
        media.recover_stream(&specification).await.unwrap();
        media.stop(id, 1).await.unwrap();
        media.stop(sibling.pipeline_id, 1).await.unwrap();
    }

    #[tokio::test]
    async fn failed_shared_start_retains_branch_when_cleanup_fails() {
        use gst::glib::subclass::prelude::ObjectSubclassIsExt;

        let media = GstreamerMediaPipeline::new().unwrap();
        let socket = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let port = socket.local_addr().unwrap().port();
        drop(socket);
        let source = SourceMediaProfile::UdpMpegTs {
            bind_address: Ipv4Addr::LOCALHOST.into(), port,
            network_interface: None,
        };
        let destination = DestinationMediaProfile::UdpMpegTs {
            address: Ipv4Addr::LOCALHOST.into(), port: 11002,
            network_interface: None,
        };
        let identity = PipelineSourceIdentity { source_id: Uuid::new_v4(), source_revision: 1 };
        let specification = PipelineSpecification {
            pipeline_id: Uuid::new_v4(),
            assignment_generation: 1,
            source_identity: Some(identity),
            requirements: estimate_pipeline_requirements(&source, &destination).unwrap().requirements,
            configuration: serde_json::json!({ "source": source, "destination": destination }),
        };
        media.prepare(&specification).await.unwrap();
        let element: FailingStop = gst::glib::Object::new();
        {
            let state = media.lock_pipelines().unwrap();
            state.pipelines[&specification.pipeline_id].branch.as_ref().unwrap().add(&element).unwrap();
        }
        element.imp().fail_start.store(true, Ordering::SeqCst);
        element.imp().fail.store(true, Ordering::SeqCst);
        let id = specification.pipeline_id;
        let error = media.start(id, 1).await.unwrap_err();
        assert_eq!(error.code, "gstreamer_pipeline_stop_failed");
        assert!(error.message.contains("cleanup failed"));
        assert_eq!(media.prepare(&specification).await.unwrap_err().code, "gstreamer_pipeline_stop_unconfirmed");
        {
            let state = media.lock_pipelines().unwrap();
            assert!(state.pipelines[&id].branch.is_some());
            assert!(state.source_groups[&identity].active_branches.contains(&id));
        }
        element.imp().fail.store(false, Ordering::SeqCst);
        media.stop(id, 1).await.unwrap();
    }

    #[tokio::test]
    async fn shared_source_failure_marks_all_branches_when_one_cannot_stop() {
        use gst::glib::subclass::prelude::ObjectSubclassIsExt;

        let media = GstreamerMediaPipeline::new().unwrap();
        let identity = PipelineSourceIdentity { source_id: Uuid::new_v4(), source_revision: 1 };
        let routes = [Uuid::new_v4(), Uuid::new_v4()];
        let element: FailingStop = gst::glib::Object::new();
        {
            let mut state = media.lock_pipelines().unwrap();
            for pipeline_id in routes {
                prepare_shared_pipeline(
                    &mut state,
                    pipeline_id,
                    1,
                    "shared source failure".to_owned(),
                    identity,
                    "fakesrc name=shared_source is-live=true ! tee name=source_tee".to_owned(),
                    "queue ! fakesink sync=false async=false".to_owned(),
                ).unwrap();
            }
            state.pipelines[&routes[0]].branch.as_ref().unwrap().add(&element).unwrap();
        }
        for pipeline_id in routes {
            media.start(pipeline_id, 1).await.unwrap();
        }
        element.imp().fail.store(true, Ordering::SeqCst);
        {
            let state = media.lock_pipelines().unwrap();
            let pipeline = &state.source_groups[&identity].pipeline;
            let source = pipeline.by_name("shared_source").unwrap();
            pipeline.bus().unwrap().post(
                gst::message::Error::builder(gst::ResourceError::Failed, "injected shared source failure")
                    .src(&source)
                    .build(),
            ).unwrap();
        }
        assert_eq!(media.observe(routes[0]).await.unwrap_err().code, "gstreamer_pipeline_stop_failed");
        {
            let state = media.lock_pipelines().unwrap();
            for pipeline_id in routes {
                assert_eq!(state.pipelines[&pipeline_id].observed_state, PipelineObservedState::Failed);
                assert!(state.pipelines[&pipeline_id].health_reasons[0].contains("injected shared source failure"));
            }
            assert!(state.source_groups[&identity].active_branches.contains(&routes[0]));
            assert!(!state.source_groups[&identity].active_branches.contains(&routes[1]));
        }
        element.imp().fail.store(false, Ordering::SeqCst);
        assert_eq!(media.observe(routes[0]).await.unwrap().state, PipelineObservedState::Failed);
        for pipeline_id in routes {
            media.stop(pipeline_id, 1).await.unwrap();
        }
    }

    fn debounce_event(pin: u8, state: bool, ms: u64, epoch: u64) -> SignalEvent {
        SignalEvent {
            event_id: Uuid::new_v4(),
            source_id: Uuid::new_v4(),
            event_type: "zephyr_gpio_transition".to_owned(),
            logical_state: Some(state),
            media_timestamp: Some(0),
            received_at: Utc::now(),
            attributes: serde_json::json!({
                "pin": pin, "executionEpoch": epoch,
                "receivedMonotonicNs": ms * 1_000_000,
            }),
        }
    }

    #[test]
    fn software_gpio_debounce_suppresses_short_transients_and_keeps_pins_independent() {
        let origin = Instant::now();
        let mut debounce = SoftwareGpioDebouncer::new(
            Duration::from_millis(20),
            origin,
            arc_domain::ZephyrTimingMode::Arrival,
            0,
            500,
        );
        assert!(debounce.observe(debounce_event(0, true, 0, 0), 0).unwrap().is_empty());
        assert!(debounce.observe(debounce_event(1, true, 5, 0), 0).unwrap().is_empty());
        assert!(debounce.observe(debounce_event(0, false, 10, 0), 0).unwrap().is_empty());
        assert!(debounce.due(origin + Duration::from_millis(24), 0).unwrap().is_empty());
        let due = debounce.due(origin + Duration::from_millis(25), 0).unwrap();
        assert_eq!(due.len(), 1);
        assert_eq!(due[0].attributes["pin"], 1);
        assert_eq!(due[0].logical_state, Some(true));
        assert!(debounce.observe(debounce_event(1, false, 26, 0), 0).unwrap().is_empty());
        let due = debounce.due(origin + Duration::from_millis(46), 0).unwrap();
        assert_eq!(due.len(), 1);
        assert_eq!(due[0].logical_state, Some(false));
    }

    #[test]
    fn software_gpio_synchronized_clock_dispatches_late_events_immediately() {
        let origin = Instant::now();
        let mut debounce = SoftwareGpioDebouncer::new(
            Duration::ZERO,
            origin,
            arc_domain::ZephyrTimingMode::DecodedPlayout,
            0,
            500,
        );
        debounce.observe_audio(Some(48_000), false);
        std::thread::sleep(Duration::from_millis(600));
        let mut event = debounce_event(0, true, 600, 0);
        event.media_timestamp = Some(49_000);
        let due = debounce.observe(event, 0).unwrap();
        assert_eq!(due.len(), 1);
        assert_eq!(due[0].attributes["synchronizedClockHealth"], "healthy");
        assert_eq!(due[0].attributes["synchronizedLatePolicy"], "dispatch_immediately");
        assert!(due[0].attributes["synchronizedLatenessMs"].as_i64().unwrap_or(0) >= 0);
    }

    #[test]
    fn software_gpio_debounce_preserves_eligible_edges_when_consumer_is_delayed() {
        let origin = Instant::now();
        let mut debounce = SoftwareGpioDebouncer::new(
            Duration::from_millis(20),
            origin,
            arc_domain::ZephyrTimingMode::Arrival,
            0,
            500,
        );
        debounce.observe(debounce_event(0, true, 0, 0), 0).unwrap();
        let due = debounce.observe(debounce_event(0, false, 25, 0), 0).unwrap();
        assert_eq!(due.len(), 1);
        assert_eq!(due[0].logical_state, Some(true));
        assert_eq!(debounce.due(origin + Duration::from_millis(45), 0).unwrap()[0].logical_state, Some(false));
    }

    #[test]
    fn software_gpio_debounce_fences_pending_and_preserves_zero_delay() {
        let origin = Instant::now();
        let mut debounce = SoftwareGpioDebouncer::new(
            Duration::from_millis(20),
            origin,
            arc_domain::ZephyrTimingMode::Arrival,
            0,
            500,
        );
        debounce.observe(debounce_event(0, true, 0, 0), 0).unwrap();
        assert!(debounce.due(origin + Duration::from_millis(20), 1).unwrap().is_empty());
        assert!(debounce.observe(debounce_event(0, false, 21, 0), 1).unwrap().is_empty());
        debounce.observe(debounce_event(0, true, 22, 1), 1).unwrap();
        let mut discontinuity = debounce_event(0, false, 23, 1);
        discontinuity.event_type = "zephyr_gpio_discontinuity".to_owned();
        assert_eq!(debounce.observe(discontinuity, 1).unwrap().len(), 1);
        assert!(debounce.due(origin + Duration::from_millis(100), 1).unwrap().is_empty());
        let mut immediate = SoftwareGpioDebouncer::new(
            Duration::ZERO,
            origin,
            arc_domain::ZephyrTimingMode::Arrival,
            0,
            500,
        );
        assert_eq!(immediate.observe(debounce_event(0, true, 0, 0), 0).unwrap().len(), 1);
    }

    #[test]
    fn software_gpio_schedules_multiple_debounced_and_zero_delay_edges() {
        let origin = Instant::now();
        for delay_ms in [0, 20] {
            let mut scheduler = SoftwareGpioDebouncer::new(
                Duration::from_millis(delay_ms), origin,
                arc_domain::ZephyrTimingMode::DecodedPlayout, 0, 500,
            );
            scheduler.audio_clock = Some((48_000, origin));
            let mut on = debounce_event(0, true, 0, 0);
            on.media_timestamp = Some(48_000);
            let mut off = debounce_event(0, false, 25, 0);
            off.media_timestamp = Some(49_200);
            assert!(scheduler.observe(on, 0).unwrap().is_empty());
            assert!(scheduler.observe(off, 0).unwrap().is_empty());
            assert!(scheduler.due(origin + Duration::from_millis(499 + delay_ms), 0).unwrap().is_empty());
            let first = scheduler.due(origin + Duration::from_millis(500 + delay_ms), 0).unwrap();
            assert_eq!(first.len(), 1);
            assert_eq!(first[0].logical_state, Some(true));
            let second = scheduler.due(origin + Duration::from_millis(525 + delay_ms), 0).unwrap();
            assert_eq!(second.len(), 1);
            assert_eq!(second[0].logical_state, Some(false));
        }
    }

    #[test]
    fn software_gpio_schedule_is_bounded_and_fenced_by_epoch() {
        let origin = Instant::now();
        let mut scheduler = SoftwareGpioDebouncer::new(
            Duration::ZERO, origin, arc_domain::ZephyrTimingMode::RtpTimestamp, 0, 500,
        );
        scheduler.audio_clock = Some((0, origin));
        for i in 0..SOFTWARE_GPIO_SCHEDULE_LIMIT {
            let mut event = debounce_event(0, i % 2 == 0, i as u64, 0);
            event.media_timestamp = Some(480_000 + i as u64 * 48);
            assert!(scheduler.observe(event, 0).unwrap().is_empty());
        }
        let mut overflow = debounce_event(0, true, SOFTWARE_GPIO_SCHEDULE_LIMIT as u64, 0);
        overflow.media_timestamp = Some(500_000);
        assert_eq!(scheduler.observe(overflow, 0).unwrap_err().code, "gpio_schedule_overflow");
        assert!(scheduler.due(origin + Duration::from_secs(20), 1).unwrap().is_empty());
    }

    #[test]
    fn software_gpio_audio_discontinuity_fences_synchronized_actions() {
        let origin = Instant::now();
        let mut scheduler = SoftwareGpioDebouncer::new(
            Duration::ZERO, origin, arc_domain::ZephyrTimingMode::DecodedPlayout, 0, 500,
        );
        scheduler.audio_clock = Some((0, origin));
        let mut event = debounce_event(0, true, 0, 0);
        event.media_timestamp = Some(0);
        assert!(scheduler.observe(event, 0).unwrap().is_empty());
        assert!(scheduler.observe_audio(Some(48_000), true));
        assert!(scheduler.due(origin + Duration::from_secs(1), 1).unwrap().is_empty());
        assert!(scheduler.observe(debounce_event(0, false, 1, 0), 1).unwrap().is_empty());

        let mut arrival = SoftwareGpioDebouncer::new(
            Duration::ZERO, origin, arc_domain::ZephyrTimingMode::Arrival, 0, 500,
        );
        assert!(!arrival.observe_audio(Some(48_000), true));
    }

    #[test]
    fn software_gpio_scheduler_fault_invalidates_outputs() {
        let source_id = Uuid::new_v4();
        let (sender, receiver) = tokio::sync::watch::channel(GpioMonitorSnapshot {
            source_id, source_revision: 1, instance_id: Uuid::new_v4(),
            state: GpioMonitorState::Healthy, logical_mask: Some(1), last_received_at: None,
            recent_events: Vec::new(), history_dropped: 0, last_packet_fields: None,
            software_outputs: Some(SoftwareGpioSnapshot {
                mapping: [Some(0), None, None, None, None], states: [Some(true), None, None, None, None],
                recent_actions: Vec::new(), history_dropped: 0,
            }),
        });
        let epoch = AtomicU64::new(1);
        let disabled = AtomicBool::new(false);
        disable_software_gpio(source_id, &pipeline_error("gpio_schedule_overflow", "schedule is full"), &epoch, &disabled, &Some(sender));
        assert!(disabled.load(Ordering::SeqCst));
        assert_eq!(epoch.load(Ordering::SeqCst), 2);
        assert!(matches!(receiver.borrow().state, GpioMonitorState::Disabled));
        assert_eq!(receiver.borrow().software_outputs.as_ref().unwrap().states, [None; 5]);
    }

    #[test]
    fn software_gpio_discards_fenced_events_and_bounds_action_history() {
        let mut outputs = SoftwareGpioSnapshot {
            mapping: [Some(3), None, None, None, None],
            states: [None; 5], recent_actions: Vec::new(), history_dropped: 0,
        };
        let mut event = SignalEvent {
            event_id: Uuid::new_v4(), source_id: Uuid::new_v4(),
            event_type: "zephyr_gpio_transition".to_owned(), logical_state: Some(true),
            media_timestamp: Some(0), received_at: Utc::now(),
            attributes: serde_json::json!({"pin": 0, "executionEpoch": 1}),
        };
        apply_software_gpio_event(&mut outputs, &event, 2).unwrap();
        assert_eq!(outputs.states, [None; 5]);
        assert!(outputs.recent_actions.is_empty());
        for _ in 0..33 {
            apply_software_gpio_event(&mut outputs, &event, 1).unwrap();
        }
        assert_eq!(outputs.states[3], Some(true));
        assert_eq!(outputs.recent_actions.len(), 32);
        assert_eq!(outputs.history_dropped, 1);
        event.event_type = "zephyr_gpio_discontinuity".to_owned();
        event.logical_state = None;
        apply_software_gpio_event(&mut outputs, &event, 2).unwrap();
        assert_eq!(outputs.states, [None; 5]);
        assert_eq!(outputs.recent_actions.len(), 32);
    }

    #[test]
    fn zephyr_appsrc_drops_new_frames_when_downstream_stalls_and_recovers() {
        gst::init().unwrap();
        let pipeline = parse_pipeline(
            "appsrc name=zephyr_appsrc is-live=true format=time ! \
             identity sleep-time=500000 ! appsink name=output sync=false async=false",
        )
        .unwrap();
        let appsrc = pipeline
            .by_name("zephyr_appsrc")
            .unwrap()
            .downcast::<AppSrc>()
            .unwrap();
        appsrc.set_max_bytes(ZEPHYR_APPSRC_MAX_BYTES);
        appsrc.set_property("block", false);
        let sink = pipeline.by_name("output").unwrap().downcast::<AppSink>().unwrap();
        transition_pipeline(&pipeline, gst::State::Playing, "test_start_failed").unwrap();

        let source_id = Uuid::new_v4();
        let mut delivery = ZephyrAudioDelivery::default();
        let frame = vec![0; 8192];
        let mut accepted = 0;
        for _ in 0..100 {
            if delivery.push(&appsrc, source_id, ZephyrAudioFrame {
                data: frame.clone(),
                discontinuity: false,
                rtp_timestamp: None,
            }).unwrap() {
                accepted += 1;
            }
            assert!(appsrc.current_level_bytes() <= ZEPHYR_APPSRC_MAX_BYTES);
        }
        assert!(accepted > 0);
        assert!(delivery.dropped_frames > 0);
        assert!(delivery.congested);

        let deadline = Instant::now() + Duration::from_secs(3);
        while appsrc.current_level_bytes() > ZEPHYR_APPSRC_MAX_BYTES - frame.len() as u64 {
            assert!(Instant::now() < deadline, "appsrc queue did not drain");
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(delivery.push(&appsrc, source_id, ZephyrAudioFrame {
            data: vec![1; frame.len()],
            discontinuity: false,
            rtp_timestamp: None,
        }).unwrap());
        assert!(!delivery.congested);
        let deadline = Instant::now() + Duration::from_secs(3);
        loop {
            let remaining = deadline.saturating_duration_since(Instant::now());
            assert!(!remaining.is_zero(), "recovered audio did not reach the sink");
            let sample = sink
                .try_pull_sample(gst::ClockTime::from_nseconds(remaining.as_nanos() as u64))
                .expect("recovered audio did not reach the sink");
            let buffer = sample.buffer().unwrap();
            if buffer.map_readable().unwrap().as_slice()[0] == 1 {
                assert!(buffer.flags().contains(gst::BufferFlags::DISCONT));
                break;
            }
        }
        assert!(delivery.push(&appsrc, source_id, ZephyrAudioFrame {
            data: vec![2; frame.len()],
            discontinuity: true,
            rtp_timestamp: None,
        }).unwrap());
        let sample = sink
            .try_pull_sample(gst::ClockTime::from_seconds(3))
            .expect("receiver-marked audio did not reach the sink");
        let buffer = sample.buffer().unwrap();
        assert_eq!(buffer.map_readable().unwrap().as_slice()[0], 2);
        assert!(buffer.flags().contains(gst::BufferFlags::DISCONT));
        let dropped = delivery.dropped_frames;
        assert!(!delivery
            .push(&appsrc, source_id, ZephyrAudioFrame {
                data: vec![0; ZEPHYR_APPSRC_MAX_BYTES as usize + 1],
                discontinuity: true,
                rtp_timestamp: None,
            })
            .unwrap());
        assert_eq!(delivery.dropped_frames, dropped + 1);
        assert!(delivery.push(&appsrc, source_id, ZephyrAudioFrame {
            data: vec![3; frame.len()],
            discontinuity: false,
            rtp_timestamp: None,
        }).unwrap());
        let sample = sink
            .try_pull_sample(gst::ClockTime::from_seconds(3))
            .expect("audio did not recover after dropping a discontinuity");
        let buffer = sample.buffer().unwrap();
        assert_eq!(buffer.map_readable().unwrap().as_slice()[0], 3);
        assert!(buffer.flags().contains(gst::BufferFlags::DISCONT));
        transition_pipeline(&pipeline, gst::State::Null, "test_stop_failed").unwrap();
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn zephyr_gpio_and_shutdown_continue_under_appsrc_pressure() {
        gst::init().unwrap();
        let pipeline = parse_pipeline(
            "appsrc name=zephyr_appsrc is-live=true format=time ! \
             identity sleep-time=500000 ! fakesink sync=false async=false",
        )
        .unwrap();
        let appsrc = pipeline
            .by_name("zephyr_appsrc")
            .unwrap()
            .downcast::<AppSrc>()
            .unwrap();
        appsrc.set_max_bytes(ZEPHYR_APPSRC_MAX_BYTES);
        appsrc.set_property("block", false);
        transition_pipeline(&pipeline, gst::State::Playing, "test_start_failed").unwrap();

        let socket = tokio::net::UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
        let address = socket.local_addr().unwrap();
        let sender = tokio::net::UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
        let source_id = Uuid::new_v4();
        let profile = SourceMediaProfile::ZephyrConnectRtp {
            interface_id: "test".to_owned(),
            bind_address: address.ip(),
            port: address.port(),
            allowed_source_address: sender.local_addr().unwrap().ip(),
            allowed_source_port: sender.local_addr().unwrap().port(),
            audio_payload_type: 99,
            gpio_payload_type: 25,
            audio_ssrc: 1,
            gpio_ssrc: 2,
            auto_relearn_identity: false,
            audio_buffer_ms: 500,
            adts: arc_domain::AdtsProfile::default(),
            gpio: arc_domain::ZephyrGpioProfile::default(),
        };
        let (receiver, mut audio, mut gpio) =
            ZephyrReceiver::channels_with_discontinuities(source_id, profile);
        let (stop, shutdown) = tokio::sync::watch::channel(false);
        let receiver_task = tokio::spawn(receiver.run_with_socket(socket, shutdown));
        let (counts, mut count_rx) = tokio::sync::mpsc::unbounded_channel();
        let appsrc_task = appsrc.clone();
        let delivery_task = tokio::spawn(async move {
            let mut delivery = ZephyrAudioDelivery::default();
            while let Some(frame) = audio.recv().await {
                delivery.push(&appsrc_task, source_id, frame).unwrap();
                counts.send(delivery.dropped_frames).unwrap();
            }
        });

        let mut frame = vec![0; 8191];
        frame[..7].copy_from_slice(&[0xff, 0xf1, 0x4c, 0x83, 0xff, 0xff, 0xfc]);
        assert_eq!(arc_domain::scan_adts(&frame).len(), 1);
        let mut dropped = 0;
        for sequence in 0..12u16 {
            let packet = build_zephyr_rtp_packet(99, 1, sequence, u32::from(sequence) * 1024, &frame);
            sender.send_to(&packet, address).await.unwrap();
            dropped = tokio::time::timeout(Duration::from_secs(2), count_rx.recv())
                .await.unwrap().unwrap();
            assert!(appsrc.current_level_bytes() <= ZEPHYR_APPSRC_MAX_BYTES);
        }
        assert!(dropped > 0);
        for (sequence, mask) in [(0, 0x1f), (1, 0x1e)] {
            let payload = build_zephyr_gpio_payload(1, sequence, mask);
            sender.send_to(&build_zephyr_rtp_packet(25, 2, sequence, 0, &payload), address).await.unwrap();
        }
        let event = tokio::time::timeout(Duration::from_secs(2), gpio.recv()).await.unwrap().unwrap();
        assert_eq!(event.event_type, "zephyr_gpio_transition");
        assert_eq!(event.logical_state, Some(true));

        stop.send(true).unwrap();
        tokio::time::timeout(Duration::from_secs(2), receiver_task).await.unwrap().unwrap().unwrap();
        tokio::time::timeout(Duration::from_secs(2), delivery_task).await.unwrap().unwrap();
        transition_pipeline(&pipeline, gst::State::Null, "test_stop_failed").unwrap();
    }

    #[tokio::test]
    async fn zephyr_shared_source_attaches_receives_and_stops() {
        gst::init().expect("GStreamer initializes");
        let receive_reservation = std::net::UdpSocket::bind((Ipv4Addr::LOCALHOST, 0))
            .expect("Zephyr receive port reserves");
        let receive_port = receive_reservation.local_addr().unwrap().port();
        drop(receive_reservation);
        let sender = std::net::UdpSocket::bind((Ipv4Addr::LOCALHOST, 0))
            .expect("Zephyr sender binds");
        let sender_port = sender.local_addr().unwrap().port();
        let source = SourceMediaProfile::ZephyrConnectRtp {
            interface_id: "test".to_owned(),
            bind_address: IpAddr::V4(Ipv4Addr::LOCALHOST),
            port: receive_port,
            allowed_source_address: IpAddr::V4(Ipv4Addr::LOCALHOST),
            allowed_source_port: sender_port,
            audio_payload_type: 99,
            gpio_payload_type: 25,
            audio_ssrc: 0x00518c3b,
            gpio_ssrc: 0x00547420,
            auto_relearn_identity: false,
            audio_buffer_ms: 500,
            adts: arc_domain::AdtsProfile::default(),
            gpio: arc_domain::ZephyrGpioProfile {
                heartbeat_warning_ms: 200,
                heartbeat_stale_ms: 400,
                transition_debounce_ms: 60,
                timing_mode: arc_domain::ZephyrTimingMode::Arrival,
                software_output_pins: Some([Some(3), None, None, None, None]),
                ..arc_domain::ZephyrGpioProfile::default()
            },
        };
        let identity = PipelineSourceIdentity {
            source_id: Uuid::new_v4(),
            source_revision: 1,
        };
        let pipeline_id = Uuid::new_v4();
        let media = GstreamerMediaPipeline::new().expect("media pipeline initializes");

        let mut state = media.lock_pipelines().unwrap();
        prepare_shared_pipeline(
            &mut state,
            pipeline_id,
            1,
            "zephyr runtime test".to_owned(),
            identity,
            shared_source_description(&source).unwrap(),
            "queue ! appsink name=zephyr_test_sink sync=false async=false".to_owned(),
        )
        .unwrap();
        attach_zephyr_profile(&mut state, identity, &source).unwrap();
        start_shared_pipeline(&mut state, pipeline_id).unwrap();
        drop(state);

        let audio = build_zephyr_adts_payload(1);
        let packet = build_zephyr_rtp_packet(99, 0x00518c3b, 1, 1024, &audio);
        sender
            .send_to(&packet, (Ipv4Addr::LOCALHOST, receive_port))
            .expect("synthetic Zephyr audio sends");
        for (sequence, mask) in [(1, 0x1f)] {
            let payload = build_zephyr_gpio_payload(1, sequence, mask);
            let packet = build_zephyr_rtp_packet(25, 0x00547420, sequence, 0, &payload);
            sender.send_to(&packet, (Ipv4Addr::LOCALHOST, receive_port)).unwrap();
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        let baseline = media.gpio_monitor(identity).unwrap().unwrap().software_outputs.unwrap();
        assert_eq!(baseline.states, [None; 5]);
        assert!(baseline.recent_actions.is_empty());
        for (sequence, mask) in [(2, 0x1e), (3, 0x1f)] {
            let payload = build_zephyr_gpio_payload(1, sequence, mask);
            sender.send_to(&build_zephyr_rtp_packet(25, 0x00547420, sequence, 0, &payload), (Ipv4Addr::LOCALHOST, receive_port)).unwrap();
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
        assert!(media.gpio_monitor(identity).unwrap().unwrap().software_outputs.unwrap().recent_actions.is_empty());
        let payload = build_zephyr_gpio_payload(1, 4, 0x1e);
        let packet = build_zephyr_rtp_packet(25, 0x00547420, 4, 0, &payload);
        sender.send_to(&packet, (Ipv4Addr::LOCALHOST, receive_port)).unwrap();
        tokio::time::sleep(std::time::Duration::from_millis(300)).await;
        let snapshot = media.gpio_monitor(identity).unwrap().unwrap();
        assert_eq!(snapshot.source_revision, identity.source_revision);
        assert_eq!(snapshot.logical_mask, Some(1));
        assert_eq!(snapshot.recent_events.len(), 3);
        assert_eq!(snapshot.recent_events[0].logical_state, Some(true));
        let outputs = snapshot.software_outputs.unwrap();
        assert_eq!(outputs.states[3], Some(true));
        assert_eq!(outputs.recent_actions.len(), 1);
        assert_eq!(outputs.recent_actions[0].input_pin, 0);
        assert_eq!(outputs.recent_actions[0].output_pin, 3);
        let payload = build_zephyr_gpio_payload(1, 5, 0x1f);
        let packet = build_zephyr_rtp_packet(25, 0x00547420, 5, 0, &payload);
        sender.send_to(&packet, (Ipv4Addr::LOCALHOST, receive_port)).unwrap();
        tokio::time::sleep(Duration::from_millis(100)).await;
        let outputs = media.gpio_monitor(identity).unwrap().unwrap().software_outputs.unwrap();
        assert_eq!(outputs.states[3], Some(false));
        assert_eq!(outputs.recent_actions.len(), 2);
        assert!(outputs.recent_actions[1].observed_pulse_duration_ms.unwrap() >= 250);
        tokio::time::sleep(Duration::from_millis(450)).await;
        let stale = media.gpio_monitor(identity).unwrap().unwrap();
        assert_eq!(stale.state, GpioMonitorState::Stale);
        assert_eq!(stale.software_outputs.unwrap().states, [None; 5]);
        let payload = build_zephyr_gpio_payload(1, 6, 0x1e);
        sender.send_to(&build_zephyr_rtp_packet(25, 0x00547420, 6, 0, &payload), (Ipv4Addr::LOCALHOST, receive_port)).unwrap();
        tokio::time::sleep(Duration::from_millis(50)).await;
        let rebaseline = media.gpio_monitor(identity).unwrap().unwrap();
        assert_eq!(rebaseline.state, GpioMonitorState::Healthy);
        let outputs = rebaseline.software_outputs.unwrap();
        assert_eq!(outputs.states, [None; 5]);
        assert_eq!(outputs.recent_actions.len(), 2);

        let mut state = media.lock_pipelines().unwrap();
        let managed = state.pipelines.get(&pipeline_id).unwrap();
        assert!(matches!(
            managed.observed_state,
            PipelineObservedState::Running
        ));
        let mut managed = state.pipelines.remove(&pipeline_id).unwrap();
        detach_shared_branch(&mut state, pipeline_id, &mut managed).unwrap();
        if let Some(identity) = managed.source_identity {
            prune_source_group(&mut state, identity).unwrap();
        }
        drop(state);
        assert!(media.gpio_monitor(identity).unwrap().is_none());
    }

    #[tokio::test]
    async fn zephyr_bind_failure_fanout_stop_and_restart_release_socket() {
        gst::init().unwrap();
        let reservation = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let receive_port = reservation.local_addr().unwrap().port();
        let source = SourceMediaProfile::ZephyrConnectRtp {
            interface_id: "test".to_owned(),
            bind_address: IpAddr::V4(Ipv4Addr::LOCALHOST),
            port: receive_port,
            allowed_source_address: IpAddr::V4(Ipv4Addr::LOCALHOST),
            allowed_source_port: 12345,
            audio_payload_type: 99,
            gpio_payload_type: 25,
            audio_ssrc: 0x00518c3b,
            gpio_ssrc: 0x00547420,
            auto_relearn_identity: false,
            audio_buffer_ms: 500,
            adts: arc_domain::AdtsProfile::default(),
            gpio: arc_domain::ZephyrGpioProfile::default(),
        };
        let identity = PipelineSourceIdentity {
            source_id: Uuid::new_v4(),
            source_revision: 1,
        };
        let media = GstreamerMediaPipeline::new().unwrap();
        let mut state = media.lock_pipelines().unwrap();
        let first = Uuid::new_v4();
        prepare_shared_pipeline(
            &mut state,
            first,
            1,
            "first test branch".to_owned(),
            identity,
            shared_source_description(&source).unwrap(),
            "queue ! appsink sync=false async=false".to_owned(),
        )
        .unwrap();
        attach_zephyr_profile(&mut state, identity, &source).unwrap();
        assert_eq!(
            start_shared_pipeline(&mut state, first).unwrap_err().code,
            "zephyr_bind_failed"
        );
        assert!(state.source_groups[&identity].zephyr_task.is_none());
        assert!(state.source_groups[&identity].active_branches.is_empty());

        drop(reservation);
        start_shared_pipeline(&mut state, first).unwrap();
        assert!(UdpSocket::bind((Ipv4Addr::LOCALHOST, receive_port)).is_err());
        let second = Uuid::new_v4();
        prepare_shared_pipeline(
            &mut state,
            second,
            1,
            "second test branch".to_owned(),
            identity,
            shared_source_description(&source).unwrap(),
            "queue ! appsink sync=false async=false".to_owned(),
        )
        .unwrap();
        start_shared_pipeline(&mut state, second).unwrap();
        let mut managed = state.pipelines.remove(&first).unwrap();
        detach_shared_branch(&mut state, first, &mut managed).unwrap();
        assert!(UdpSocket::bind((Ipv4Addr::LOCALHOST, receive_port)).is_err());
        let mut managed = state.pipelines.remove(&second).unwrap();
        detach_shared_branch(&mut state, second, &mut managed).unwrap();
        let rebound = UdpSocket::bind((Ipv4Addr::LOCALHOST, receive_port)).unwrap();
        drop(rebound);

        let restart = Uuid::new_v4();
        prepare_shared_pipeline(
            &mut state,
            restart,
            1,
            "restarted test branch".to_owned(),
            identity,
            shared_source_description(&source).unwrap(),
            "queue ! appsink sync=false async=false".to_owned(),
        )
        .unwrap();
        attach_zephyr_profile(&mut state, identity, &source).unwrap();
        start_shared_pipeline(&mut state, restart).unwrap();
        let mut managed = state.pipelines.remove(&restart).unwrap();
        detach_shared_branch(&mut state, restart, &mut managed).unwrap();
        UdpSocket::bind((Ipv4Addr::LOCALHOST, receive_port)).unwrap();
        prune_source_group(&mut state, identity).unwrap();
    }

    #[tokio::test]
    async fn zephyr_prepare_requires_identity_and_rejects_conflicting_profile() {
        let media = GstreamerMediaPipeline::new().unwrap();
        let source = SourceMediaProfile::ZephyrConnectRtp {
            interface_id: "test".to_owned(),
            bind_address: IpAddr::V4(Ipv4Addr::LOCALHOST),
            port: 9150,
            allowed_source_address: IpAddr::V4(Ipv4Addr::LOCALHOST),
            allowed_source_port: 12345,
            audio_payload_type: 99,
            gpio_payload_type: 25,
            audio_ssrc: 0x00518c3b,
            gpio_ssrc: 0x00547420,
            auto_relearn_identity: false,
            audio_buffer_ms: 500,
            adts: arc_domain::AdtsProfile::default(),
            gpio: arc_domain::ZephyrGpioProfile::default(),
        };
        let destination = DestinationMediaProfile::RtpL16 {
            address: IpAddr::V4(Ipv4Addr::LOCALHOST),
            port: 5004,
            payload_type: 96,
            packet_time_us: None,
            network_interface: None,
        };
        let mut specification = PipelineSpecification {
            pipeline_id: Uuid::new_v4(),
            assignment_generation: 1,
            source_identity: None,
            requirements: estimate_pipeline_requirements(&source, &destination)
                .unwrap()
                .requirements,
            configuration: serde_json::json!({"source": source, "destination": destination}),
        };
        assert_eq!(
            media.prepare(&specification).await.unwrap_err().code,
            "zephyr_source_identity_required"
        );
        specification.source_identity = Some(PipelineSourceIdentity {
            source_id: Uuid::new_v4(),
            source_revision: 1,
        });
        media.prepare(&specification).await.unwrap();

        let mut conflict = specification.clone();
        conflict.pipeline_id = Uuid::new_v4();
        conflict.configuration["source"]["allowedSourcePort"] = 12346.into();
        assert_eq!(
            media.prepare(&conflict).await.unwrap_err().code,
            "source_group_configuration_conflict"
        );
        let state = media.lock_pipelines().unwrap();
        assert!(state.pipelines.contains_key(&specification.pipeline_id));
        assert!(!state.pipelines.contains_key(&conflict.pipeline_id));
    }

    #[tokio::test]
    async fn zephyr_unconfirmed_stop_retains_ownership_until_retry() {
        gst::init().unwrap();
        let socket = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let port = socket.local_addr().unwrap().port();
        let source = SourceMediaProfile::ZephyrConnectRtp {
            interface_id: "test".to_owned(),
            bind_address: IpAddr::V4(Ipv4Addr::LOCALHOST),
            port,
            allowed_source_address: IpAddr::V4(Ipv4Addr::LOCALHOST),
            allowed_source_port: 12345,
            audio_payload_type: 99,
            gpio_payload_type: 25,
            audio_ssrc: 0x00518c3b,
            gpio_ssrc: 0x00547420,
            auto_relearn_identity: false,
            audio_buffer_ms: 500,
            adts: arc_domain::AdtsProfile::default(),
            gpio: arc_domain::ZephyrGpioProfile::default(),
        };
        let identity = PipelineSourceIdentity {
            source_id: Uuid::new_v4(),
            source_revision: 1,
        };
        let media = GstreamerMediaPipeline::new().unwrap();
        let mut state = media.lock_pipelines().unwrap();
        prepare_shared_pipeline(
            &mut state,
            Uuid::new_v4(),
            1,
            "timeout test branch".to_owned(),
            identity,
            shared_source_description(&source).unwrap(),
            "queue ! appsink sync=false async=false".to_owned(),
        )
        .unwrap();
        attach_zephyr_profile(&mut state, identity, &source).unwrap();
        let (shutdown, _shutdown_rx) = tokio::sync::watch::channel(false);
        let (completion_tx, completion) = std::sync::mpsc::sync_channel(1);
        let (release_tx, release_rx) = std::sync::mpsc::channel();
        let receiver_thread = std::thread::spawn(move || {
            release_rx.recv().unwrap();
            drop(socket);
            completion_tx.send(Ok(())).unwrap();
        });
        let group = state.source_groups.get_mut(&identity).unwrap();
        group.zephyr_task = Some(ZephyrTask {
            shutdown,
            completion,
            receiver_thread: Some(receiver_thread),
            gpio_monitor: None,
        });
        assert_eq!(
            stop_zephyr_receiver_for_group(group).unwrap_err().code,
            "zephyr_stop_unconfirmed"
        );
        assert!(group.zephyr_task.is_some());
        assert_eq!(
            start_zephyr_receiver_for_group(group).unwrap_err().code,
            "zephyr_stop_unconfirmed"
        );
        assert!(UdpSocket::bind((Ipv4Addr::LOCALHOST, port)).is_err());
        release_tx.send(()).unwrap();
        stop_zephyr_receiver_for_group(group).unwrap();
        UdpSocket::bind((Ipv4Addr::LOCALHOST, port)).unwrap();
    }

    #[tokio::test]
    async fn zephyr_unexpected_receiver_exit_fails_the_active_route() {
        gst::init().unwrap();
        let reservation = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let port = reservation.local_addr().unwrap().port();
        drop(reservation);
        let source = SourceMediaProfile::ZephyrConnectRtp {
            interface_id: "test".to_owned(),
            bind_address: IpAddr::V4(Ipv4Addr::LOCALHOST),
            port,
            allowed_source_address: IpAddr::V4(Ipv4Addr::LOCALHOST),
            allowed_source_port: 12345,
            audio_payload_type: 99,
            gpio_payload_type: 25,
            audio_ssrc: 0x00518c3b,
            gpio_ssrc: 0x00547420,
            auto_relearn_identity: false,
            audio_buffer_ms: 500,
            adts: arc_domain::AdtsProfile::default(),
            gpio: arc_domain::ZephyrGpioProfile::default(),
        };
        let identity = PipelineSourceIdentity {
            source_id: Uuid::new_v4(),
            source_revision: 1,
        };
        let pipeline_id = Uuid::new_v4();
        let media = GstreamerMediaPipeline::new().unwrap();
        let mut state = media.lock_pipelines().unwrap();
        prepare_shared_pipeline(
            &mut state,
            pipeline_id,
            1,
            "receiver failure test".to_owned(),
            identity,
            shared_source_description(&source).unwrap(),
            "queue ! appsink sync=false async=false".to_owned(),
        )
        .unwrap();
        attach_zephyr_profile(&mut state, identity, &source).unwrap();
        start_shared_pipeline(&mut state, pipeline_id).unwrap();
        let group = state.source_groups.get_mut(&identity).unwrap();
        stop_zephyr_receiver_for_group(group).unwrap();

        let (shutdown, _shutdown_rx) = tokio::sync::watch::channel(false);
        let (completion_tx, completion) = std::sync::mpsc::sync_channel(1);
        let thread = std::thread::spawn(move || {
            completion_tx
                .send(Err(pipeline_error(
                    "test_receiver_failure",
                    "injected failure",
                )))
                .unwrap();
        });
        let deadline = Instant::now() + Duration::from_secs(2);
        while !thread.is_finished() {
            assert!(
                Instant::now() < deadline,
                "test receiver thread did not finish"
            );
            std::thread::yield_now();
        }
        group.zephyr_task = Some(ZephyrTask {
            shutdown,
            completion,
            receiver_thread: Some(thread),
            gpio_monitor: None,
        });
        observe_shared_group(&mut state, identity).unwrap();
        let managed = &state.pipelines[&pipeline_id];
        assert!(matches!(
            managed.observed_state,
            PipelineObservedState::Failed
        ));
        assert!(managed
            .health_reasons
            .iter()
            .any(|reason| reason.contains("Zephyr receiver")));
        assert!(state.source_groups[&identity].zephyr_task.is_none());
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn zephyr_udp_aac_decodes_to_nonzero_rtp_l16() {
        gst::init().unwrap();
        let reservation = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let receive_port = reservation.local_addr().unwrap().port();
        drop(reservation);
        let sender = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let output = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        output.set_nonblocking(true).unwrap();
        let source = SourceMediaProfile::ZephyrConnectRtp {
            interface_id: "test".to_owned(),
            bind_address: IpAddr::V4(Ipv4Addr::LOCALHOST),
            port: receive_port,
            allowed_source_address: IpAddr::V4(Ipv4Addr::LOCALHOST),
            allowed_source_port: sender.local_addr().unwrap().port(),
            audio_payload_type: 99,
            gpio_payload_type: 25,
            audio_ssrc: 0x00518c3b,
            gpio_ssrc: 0x00547420,
            auto_relearn_identity: false,
            audio_buffer_ms: 500,
            adts: arc_domain::AdtsProfile::default(),
            gpio: arc_domain::ZephyrGpioProfile::default(),
        };
        let destination = DestinationMediaProfile::RtpL16 {
            address: IpAddr::V4(Ipv4Addr::LOCALHOST),
            port: output.local_addr().unwrap().port(),
            payload_type: 96,
            packet_time_us: None,
            network_interface: None,
        };
        let identity = PipelineSourceIdentity {
            source_id: Uuid::new_v4(),
            source_revision: 1,
        };
        let pipeline_id = Uuid::new_v4();
        let media = GstreamerMediaPipeline::new().unwrap();
        {
            let mut state = media.lock_pipelines().unwrap();
            prepare_shared_pipeline(
                &mut state,
                pipeline_id,
                1,
                "Zephyr AAC to RTP test".to_owned(),
                identity,
                shared_source_description(&source).unwrap(),
                shared_branch_description(&source, &destination).unwrap(),
            )
            .unwrap();
            attach_zephyr_profile(&mut state, identity, &source).unwrap();
            start_shared_pipeline(&mut state, pipeline_id).unwrap();
        }

        let encoder = parse_pipeline(
            "audiotestsrc is-live=true ! audio/x-raw,rate=48000,channels=2 ! \
             voaacenc ! aacparse ! audio/mpeg,mpegversion=4,stream-format=adts ! \
             appsink name=encoded sync=false",
        )
        .unwrap();
        let encoded = encoder
            .by_name("encoded")
            .unwrap()
            .downcast::<AppSink>()
            .unwrap();
        transition_pipeline(&encoder, gst::State::Playing, "test_start_failed").unwrap();

        let mut received_nonzero_pcm = false;
        let mut datagram = [0u8; 2048];
        for sequence in 0..200u16 {
            let sample = encoded
                .try_pull_sample(gst::ClockTime::from_seconds(2))
                .expect("AAC encoder produces ADTS");
            let buffer = sample.buffer().unwrap();
            let bytes = buffer.map_readable().unwrap();
            let midpoint = bytes.len() / 2;
            for (offset, fragment) in [&bytes.as_slice()[..midpoint], &bytes.as_slice()[midpoint..]]
                .into_iter()
                .enumerate()
            {
                let packet = build_zephyr_rtp_packet(
                    99,
                    0x00518c3b,
                    sequence * 2 + offset as u16,
                    u32::from(sequence) * 1024,
                    fragment,
                );
                sender
                    .send_to(&packet, (Ipv4Addr::LOCALHOST, receive_port))
                    .unwrap();
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
            while let Ok(size) = output.recv(&mut datagram) {
                let header = arc_domain::parse_rtp(&datagram[..size]).unwrap();
                if header.payload_type == 96
                    && datagram[header.payload_offset..header.payload_end]
                        .iter()
                        .any(|byte| *byte != 0)
                {
                    received_nonzero_pcm = true;
                    break;
                }
            }
            if received_nonzero_pcm {
                break;
            }
        }
        transition_pipeline(&encoder, gst::State::Null, "test_stop_failed").unwrap();
        {
            let mut state = media.lock_pipelines().unwrap();
            let mut managed = state.pipelines.remove(&pipeline_id).unwrap();
            detach_shared_branch(&mut state, pipeline_id, &mut managed).unwrap();
            prune_source_group(&mut state, identity).unwrap();
        }
        assert!(
            received_nonzero_pcm,
            "Zephyr RTP output contained no nonzero PCM"
        );
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn five_zephyr_udp_channels_decode_to_nonzero_rtp_l16() {
        gst::init().unwrap();
        let media = GstreamerMediaPipeline::new().unwrap();
        let mut channels = Vec::new();
        for index in 0..5u32 {
            let reservation = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
            let receive_port = reservation.local_addr().unwrap().port();
            drop(reservation);
            let sender = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
            let output = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
            output.set_nonblocking(true).unwrap();
            let source = SourceMediaProfile::ZephyrConnectRtp {
                interface_id: "test".to_owned(),
                bind_address: IpAddr::V4(Ipv4Addr::LOCALHOST),
                port: receive_port,
                allowed_source_address: IpAddr::V4(Ipv4Addr::LOCALHOST),
                allowed_source_port: sender.local_addr().unwrap().port(),
                audio_payload_type: 99,
                gpio_payload_type: 25,
                audio_ssrc: 1000 + index,
                gpio_ssrc: 2000 + index,
                auto_relearn_identity: false,
                audio_buffer_ms: 500,
                adts: arc_domain::AdtsProfile::default(),
                gpio: arc_domain::ZephyrGpioProfile::default(),
            };
            let destination = DestinationMediaProfile::RtpL16 {
                address: IpAddr::V4(Ipv4Addr::LOCALHOST),
                port: output.local_addr().unwrap().port(),
                payload_type: 96,
                packet_time_us: None,
                network_interface: None,
            };
            let identity = PipelineSourceIdentity { source_id: Uuid::new_v4(), source_revision: 1 };
            let pipeline_id = Uuid::new_v4();
            {
                let mut state = media.lock_pipelines().unwrap();
                prepare_shared_pipeline(&mut state, pipeline_id, 1, "Zephyr five-channel test".to_owned(),
                    identity, shared_source_description(&source).unwrap(),
                    shared_branch_description(&source, &destination).unwrap()).unwrap();
                attach_zephyr_profile(&mut state, identity, &source).unwrap();
                start_shared_pipeline(&mut state, pipeline_id).unwrap();
            }
            channels.push((sender, output, receive_port, identity, pipeline_id, false));
        }
        let encoder = parse_pipeline(
            "audiotestsrc is-live=true ! audio/x-raw,rate=48000,channels=2 ! \
             voaacenc ! aacparse ! audio/mpeg,mpegversion=4,stream-format=adts ! \
             appsink name=encoded sync=false",
        ).unwrap();
        let encoded = encoder.by_name("encoded").unwrap().downcast::<AppSink>().unwrap();
        transition_pipeline(&encoder, gst::State::Playing, "test_start_failed").unwrap();
        let mut datagram = [0u8; 2048];
        for sequence in 0..200u16 {
            let sample = encoded.try_pull_sample(gst::ClockTime::from_seconds(2)).expect("AAC encoder produces ADTS");
            let bytes = sample.buffer().unwrap().map_readable().unwrap();
            for (index, (sender, _, port, _, _, _)) in channels.iter().enumerate() {
                let packet = build_zephyr_rtp_packet(99, 1000 + index as u32, sequence,
                    u32::from(sequence) * 1024, bytes.as_slice());
                sender.send_to(&packet, (Ipv4Addr::LOCALHOST, *port)).unwrap();
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
            for (_, output, _, _, _, nonzero) in &mut channels {
                while let Ok(size) = output.recv(&mut datagram) {
                    let header = arc_domain::parse_rtp(&datagram[..size]).unwrap();
                    if header.payload_type == 96
                        && datagram[header.payload_offset..header.payload_end].iter().any(|byte| *byte != 0)
                    {
                        *nonzero = true;
                    }
                }
            }
            if channels.iter().all(|channel| channel.5) { break; }
        }
        transition_pipeline(&encoder, gst::State::Null, "test_stop_failed").unwrap();
        for (_, _, _, identity, pipeline_id, _) in &channels {
            let mut state = media.lock_pipelines().unwrap();
            let mut managed = state.pipelines.remove(pipeline_id).unwrap();
            detach_shared_branch(&mut state, *pipeline_id, &mut managed).unwrap();
            prune_source_group(&mut state, *identity).unwrap();
        }
        assert!(channels.iter().all(|channel| channel.5), "not all five channels produced nonzero RTP audio");
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn zephyr_tcp_aac_decodes_to_nonzero_rtp_l16() {
        use tokio::{io::AsyncWriteExt, net::TcpStream};
        gst::init().unwrap();
        let reservation = std::net::TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let receive_port = reservation.local_addr().unwrap().port();
        drop(reservation);
        let output = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        output.set_nonblocking(true).unwrap();
        let source = SourceMediaProfile::ZephyrConnectTcp {
            interface_id: "test".to_owned(),
            bind_address: IpAddr::V4(Ipv4Addr::LOCALHOST),
            port: receive_port,
            allowed_source_address: IpAddr::V4(Ipv4Addr::LOCALHOST),
            adts: arc_domain::AdtsProfile::default(),
            interleaved_gpio: None,
        };
        assert!(!shared_source_description(&source).unwrap().contains("zephyr_audio_delay"));
        let destination = DestinationMediaProfile::RtpL16 {
            address: IpAddr::V4(Ipv4Addr::LOCALHOST),
            port: output.local_addr().unwrap().port(),
            payload_type: 96,
            packet_time_us: None,
            network_interface: None,
        };
        let identity = PipelineSourceIdentity { source_id: Uuid::new_v4(), source_revision: 1 };
        let pipeline_id = Uuid::new_v4();
        let media = GstreamerMediaPipeline::new().unwrap();
        {
            let mut state = media.lock_pipelines().unwrap();
            prepare_shared_pipeline(&mut state, pipeline_id, 1, "Zephyr TCP AAC test".to_owned(),
                identity, shared_source_description(&source).unwrap(),
                shared_branch_description(&source, &destination).unwrap()).unwrap();
            attach_zephyr_profile(&mut state, identity, &source).unwrap();
            start_shared_pipeline(&mut state, pipeline_id).unwrap();
        }
        let mut sender = TcpStream::connect((Ipv4Addr::LOCALHOST, receive_port)).await.unwrap();
        let encoder = parse_pipeline(
            "audiotestsrc is-live=true ! audio/x-raw,rate=48000,channels=2 ! \
             voaacenc ! aacparse ! audio/mpeg,mpegversion=4,stream-format=adts ! \
             appsink name=encoded sync=false",
        ).unwrap();
        let encoded = encoder.by_name("encoded").unwrap().downcast::<AppSink>().unwrap();
        transition_pipeline(&encoder, gst::State::Playing, "test_start_failed").unwrap();
        let mut received_nonzero_pcm = false;
        let mut datagram = [0u8; 2048];
        for _ in 0..200 {
            let sample = encoded.try_pull_sample(gst::ClockTime::from_seconds(2)).expect("AAC encoder produces ADTS");
            let buffer = sample.buffer().unwrap();
            let bytes = buffer.map_readable().unwrap();
            let midpoint = bytes.len() / 2;
            sender.write_all(&bytes.as_slice()[..midpoint]).await.unwrap();
            sender.write_all(&bytes.as_slice()[midpoint..]).await.unwrap();
            tokio::time::sleep(Duration::from_millis(5)).await;
            while let Ok(size) = output.recv(&mut datagram) {
                let header = arc_domain::parse_rtp(&datagram[..size]).unwrap();
                if header.payload_type == 96 && datagram[header.payload_offset..header.payload_end].iter().any(|byte| *byte != 0) {
                    received_nonzero_pcm = true;
                    break;
                }
            }
            if received_nonzero_pcm { break; }
        }
        transition_pipeline(&encoder, gst::State::Null, "test_stop_failed").unwrap();
        {
            let mut state = media.lock_pipelines().unwrap();
            let mut managed = state.pipelines.remove(&pipeline_id).unwrap();
            detach_shared_branch(&mut state, pipeline_id, &mut managed).unwrap();
            prune_source_group(&mut state, identity).unwrap();
        }
        assert!(received_nonzero_pcm, "Zephyr TCP output contained no nonzero PCM");
    }

    #[test]
    fn legacy_inputs_default_to_automatic_multicast_and_strict_tcp_framing() {
        gst::init().unwrap();
        let mut source: SourceMediaProfile = serde_json::from_value(serde_json::json!({
            "kind": "rtp_l24", "bindAddress": "239.192.80.125", "port": 5004, "payloadType": 96
        })).unwrap();
        let destination = DestinationMediaProfile::RtpL24 {
            address: Ipv4Addr::LOCALHOST.into(), port: 5006, payload_type: 96,
            packet_time_us: None,
            network_interface: None,
        };
        assert!(!shared_source_description(&source).unwrap().contains("multicast-iface"));
        assert!(!pipeline_description(&source, &destination).unwrap().contains("multicast-iface"));
        if let SourceMediaProfile::RtpL24 { multicast_interface, .. } = &mut source {
            *multicast_interface = Some("enp7s0".to_owned());
        }
        for description in [shared_source_description(&source).unwrap(), pipeline_description(&source, &destination).unwrap()] {
            let pipeline = parse_pipeline(&description).unwrap();
            let source = pipeline.iterate_elements().into_iter()
                .map(Result::unwrap)
                .find(|element| element.factory().is_some_and(|factory| factory.name() == "udpsrc")).unwrap();
            assert_eq!(source.property::<String>("multicast-iface"), "enp7s0");
        }
        let tcp: SourceMediaProfile = serde_json::from_value(serde_json::json!({
            "kind": "zephyr_connect_tcp", "interfaceId": "audio", "bindAddress": "0.0.0.0",
            "port": 9150, "allowedSourceAddress": "192.168.50.149", "adts": arc_domain::AdtsProfile::default()
        })).unwrap();
        assert!(matches!(tcp, SourceMediaProfile::ZephyrConnectTcp { interleaved_gpio: None, .. }));
    }

    #[test]
    fn builds_and_parses_typed_phase_one_pipeline_descriptions() {
        gst::init().expect("GStreamer initializes");
        let rtp_source = IpAddr::from([0, 0, 0, 0]);
        let output = IpAddr::from([127, 0, 0, 1]);
        let cases = [
            (
                SourceMediaProfile::AlsaL16 {
                    device: "hw:1,0".to_owned(),
                },
                DestinationMediaProfile::RtpL16 {
                    address: output,
                    port: 5004,
                    payload_type: 96,
                    packet_time_us: None,
                    network_interface: None,
                },
                "alsasrc device=\"hw:1,0\"",
            ),
            (
                SourceMediaProfile::RtpL16 {
                    bind_address: rtp_source,
                    port: 5004,
                    payload_type: 96,
                    network_interface: None,
                },
                DestinationMediaProfile::RtpL16 {
                    address: output,
                    port: 5006,
                    payload_type: 97,
                    packet_time_us: None,
                    network_interface: None,
                },
                "rtpL16depay ! rtpL16pay pt=97",
            ),
            (
                SourceMediaProfile::RtpL24 {
                    bind_address: rtp_source,
                    port: 5004,
                    payload_type: 96,
                    multicast_interface: None,
                    network_interface: None,
                },
                DestinationMediaProfile::RtpL24 {
                    address: output,
                    port: 5006,
                    payload_type: 97,
                    packet_time_us: None,
                    network_interface: None,
                },
                "rtpL24depay ! rtpL24pay pt=97",
            ),
            (
                SourceMediaProfile::RtpMp2t {
                    bind_address: rtp_source,
                    port: 5000,
                    network_interface: None,
                },
                DestinationMediaProfile::SrtMpegTs {
                    host: "127.0.0.1".to_owned(),
                    port: 6000,
                    mode: SrtMode::Caller,
                    network_interface: None,
                },
                "rtpmp2tdepay ! srtsink",
            ),
            (
                SourceMediaProfile::SrtMpegTs {
                    host: "0.0.0.0".to_owned(),
                    port: 6000,
                    mode: SrtMode::Listener,
                    network_interface: None,
                },
                DestinationMediaProfile::SrtMpegTs {
                    host: "127.0.0.1".to_owned(),
                    port: 6002,
                    mode: SrtMode::Caller,
                    network_interface: None,
                },
                "srtsrc uri=",
            ),
        ];

        for (source, destination, expected) in cases {
            let description = pipeline_description(&source, &destination).unwrap();
            assert!(description.contains(expected));
            gst::parse::launch(&description)
                .unwrap_or_else(|error| panic!("invalid GStreamer graph {description}: {error}"));
            let shared_source = shared_source_description(&source).unwrap();
            assert!(shared_source.contains("tee name=source_tee"));
            gst::parse::launch(&shared_source).unwrap_or_else(|error| {
                panic!("invalid shared GStreamer source {shared_source}: {error}")
            });
            let branch = shared_branch_description(&source, &destination).unwrap();
            assert!(branch.contains("max-size-buffers=100"));
            assert!(branch.contains("leaky=downstream"));
            gst::parse::bin_from_description(&branch, true)
                .unwrap_or_else(|error| panic!("invalid destination branch {branch}: {error}"));
        }
    }

    #[test]
    fn zephyr_profile_builds_aac_rtp_and_rtp_l16_branch_descriptions() {
        let source = SourceMediaProfile::ZephyrConnectRtp {
            interface_id: "test0".to_owned(),
            bind_address: IpAddr::V4(Ipv4Addr::LOCALHOST),
            port: 9150,
            allowed_source_address: IpAddr::V4(Ipv4Addr::from([99, 49, 96, 47])),
            allowed_source_port: 55097,
            audio_payload_type: 99,
            gpio_payload_type: 25,
            audio_ssrc: 0x00518c3b,
            gpio_ssrc: 0x00547420,
            auto_relearn_identity: false,
            audio_buffer_ms: 500,
            adts: arc_domain::AdtsProfile::default(),
            gpio: arc_domain::ZephyrGpioProfile::default(),
        };
        let destination = DestinationMediaProfile::RtpL16 {
            address: IpAddr::V4(Ipv4Addr::LOCALHOST),
            port: 5004,
            payload_type: 96,
            packet_time_us: None,
            network_interface: None,
        };
        let pipeline = pipeline_description(&source, &destination).unwrap();
        assert!(pipeline.contains("appsrc"));
        assert!(pipeline.contains("capsfilter"));
        assert!(pipeline.contains("aacparse"));
        assert!(pipeline.contains("avdec_aac"));
        assert!(pipeline.contains("rtpL16pay pt=96"));
        assert!(pipeline.contains("udpsink"));

        let shared = shared_source_description(&source).unwrap();
        assert!(shared.contains("tee name=source_tee"));
        let branch = shared_branch_description(&source, &destination).unwrap();
        assert!(branch.contains("rtpL16pay pt=96"));
    }

    #[test]
    fn zephyr_udp_audio_buffer_delays_decoded_output() {
        gst::init().unwrap();
        let encoder = parse_pipeline(
            "audiotestsrc is-live=true ! audio/x-raw,rate=48000,channels=2 ! \
             voaacenc ! aacparse ! audio/mpeg,mpegversion=4,stream-format=adts ! \
             appsink name=encoded sync=false async=false",
        ).unwrap();
        let encoded = encoder.by_name("encoded").unwrap().downcast::<AppSink>().unwrap();
        transition_pipeline(&encoder, gst::State::Playing, "test_start_failed").unwrap();
        let frames: Vec<Vec<u8>> = (0..12).map(|_| {
            let sample = encoded.try_pull_sample(gst::ClockTime::from_seconds(2)).unwrap();
            let bytes = sample.buffer().unwrap().map_readable().unwrap().as_slice().to_vec();
            bytes
        }).collect();
        transition_pipeline(&encoder, gst::State::Null, "test_stop_failed").unwrap();

        for delay_ms in [0, 500, 5_000] {
            let source = SourceMediaProfile::ZephyrConnectRtp {
                interface_id: "test".to_owned(),
                bind_address: IpAddr::V4(Ipv4Addr::LOCALHOST),
                port: 9150,
                allowed_source_address: IpAddr::V4(Ipv4Addr::LOCALHOST),
                allowed_source_port: 9151,
                audio_payload_type: 99,
                gpio_payload_type: 25,
                audio_ssrc: 1,
                gpio_ssrc: 2,
                auto_relearn_identity: false,
                audio_buffer_ms: delay_ms,
                adts: arc_domain::AdtsProfile::default(),
                gpio: arc_domain::ZephyrGpioProfile::default(),
            };
            let pipeline = parse_pipeline(&format!(
                "{} ! appsink name=output sync=false async=false",
                zephyr_audio_source_description(&source).unwrap()
            )).unwrap();
            let appsrc = pipeline.by_name("zephyr_appsrc").unwrap().downcast::<AppSrc>().unwrap();
            let output = pipeline.by_name("output").unwrap().downcast::<AppSink>().unwrap();
            transition_pipeline(&pipeline, gst::State::Playing, "test_start_failed").unwrap();
            let started = Instant::now();
            for frame in &frames {
                appsrc.push_buffer(gst::Buffer::from_mut_slice(frame.clone())).unwrap();
            }
            let sample = output.try_pull_sample(gst::ClockTime::from_seconds(7))
                .expect("decoded output arrives");
            let elapsed = started.elapsed();
            assert!(sample.buffer().unwrap().size() > 0);
            if delay_ms == 0 {
                assert!(elapsed < Duration::from_millis(350), "zero delay took {elapsed:?}");
            } else if delay_ms == 500 {
                assert!(elapsed >= Duration::from_millis(425), "500 ms delay took {elapsed:?}");
                assert!(elapsed < Duration::from_millis(1_500), "500 ms delay took {elapsed:?}");
            } else {
                assert!(elapsed >= Duration::from_millis(4_925), "5000 ms delay took {elapsed:?}");
                assert!(elapsed < Duration::from_millis(6_500), "5000 ms delay took {elapsed:?}");
            }
            transition_pipeline(&pipeline, gst::State::Null, "test_stop_failed").unwrap();
        }
    }

    #[test]
    fn escapes_gstreamer_property_values_and_rejects_control_characters() {
        assert_eq!(gst_string("audio\\device").unwrap(), "\"audio\\\\device\"");
        assert_eq!(gst_string("audio\"device").unwrap(), "\"audio\\\"device\"");
        assert_eq!(
            gst_string("audio\ndevice").unwrap_err().code,
            "invalid_media_profile"
        );
    }

    #[test]
    fn srt_uris_encode_ipv6_and_transfer_mode() {
        let uri = srt_uri("::1", 6000, SrtMode::Listener).unwrap();
        assert_eq!(uri, "srt://[::1]:6000?mode=listener");
    }

    #[test]
    fn native_output_graphs_convert_rtp_l16_samples_to_little_endian() {
        gst::init().unwrap();
        let source = SourceMediaProfile::RtpL16 {
            bind_address: Ipv4Addr::LOCALHOST.into(),
            port: 5000,
            payload_type: 96,
            network_interface: None,
        };
        for (destination, sink) in [
            (DestinationMediaProfile::AlsaL16 { device: "test".to_owned() }, "alsasink"),
            (DestinationMediaProfile::WasapiL16 { device: "test".to_owned() }, "wasapisink"),
        ] {
            for shared in [false, true] {
                let description = if shared {
                    format!(
                        "{} source_tee. ! {}",
                        shared_source_description(&source).unwrap(),
                        shared_branch_description(&source, &destination).unwrap()
                    )
                } else {
                    pipeline_description(&source, &destination).unwrap()
                };
                let (_, after_source) = description.split_once(" ! rtpjitterbuffer").unwrap();
                let (before_sink, _) = after_source.split_once(&format!(" ! {sink} ")).unwrap();
                let graph = format!(
                    "appsrc name=input is-live=true format=time caps=\"application/x-rtp,media=audio,encoding-name=L16,clock-rate=48000,channels=2,payload=96\" ! \
                     rtpjitterbuffer{before_sink} ! appsink name=output sync=false async=false"
                );
                let pipeline = gst::parse::launch(&graph).unwrap().downcast::<gst::Pipeline>().unwrap();
                let input = pipeline.by_name("input").unwrap().downcast::<gstreamer_app::AppSrc>().unwrap();
                let output = pipeline.by_name("output").unwrap().downcast::<AppSink>().unwrap();
                transition_pipeline(&pipeline, gst::State::Playing, "test_start_failed").unwrap();
                let payload = [0x12, 0x34, 0x56, 0x78].repeat(160);
                for sequence in 0..10u16 {
                    let packet = build_zephyr_rtp_packet(96, 123, sequence, u32::from(sequence) * 160, &payload);
                    input.push_buffer(gst::Buffer::from_mut_slice(packet)).unwrap();
                }
                let sample = output.try_pull_sample(gst::ClockTime::from_seconds(3))
                    .expect("native output graph negotiates and produces PCM");
                let buffer = sample.buffer().unwrap();
                let mapped = buffer.map_readable().unwrap();
                assert_eq!(mapped.as_slice(), [0x34, 0x12, 0x78, 0x56].repeat(160));
                transition_pipeline(&pipeline, gst::State::Null, "test_stop_failed").unwrap();
            }
        }
    }

    #[test]
    fn wasapi_output_graphs_negotiate_float_only_endpoints() {
        gst::init().unwrap();
        let destination = DestinationMediaProfile::WasapiL16 { device: "test".to_owned() };
        for (source, encoding, payload) in [
            (
                SourceMediaProfile::RtpL16 {
                    bind_address: Ipv4Addr::LOCALHOST.into(), port: 5004, payload_type: 96,
                    network_interface: None,
                },
                "L16",
                [0x40, 0x00, 0xc0, 0x00].repeat(160),
            ),
            (
                SourceMediaProfile::RtpL24 {
                    bind_address: Ipv4Addr::LOCALHOST.into(), port: 5004,
                    payload_type: 96, multicast_interface: None,
                    network_interface: None,
                },
                "L24",
                [0x40, 0x00, 0x00, 0xc0, 0x00, 0x00].repeat(160),
            ),
        ] {
            for shared in [false, true] {
                let description = if shared {
                    format!(
                        "{} source_tee. ! {}",
                        shared_source_description(&source).unwrap(),
                        shared_branch_description(&source, &destination).unwrap(),
                    )
                } else {
                    pipeline_description(&source, &destination).unwrap()
                };
                let (_, after_source) = description.split_once(" ! rtpjitterbuffer").unwrap();
                let (before_sink, _) = after_source.split_once(" ! wasapisink ").unwrap();
                let graph = format!(
                    "appsrc name=input is-live=true format=time caps=\"application/x-rtp,media=audio,encoding-name={encoding},clock-rate=48000,channels=2,payload=96\" ! \
                     rtpjitterbuffer{before_sink} ! appsink name=output sync=false async=false caps=\"audio/x-raw,format=F32LE,rate=48000,channels=2\""
                );
                let pipeline = gst::parse::launch(&graph).unwrap().downcast::<gst::Pipeline>().unwrap();
                let input = pipeline.by_name("input").unwrap().downcast::<gstreamer_app::AppSrc>().unwrap();
                let output = pipeline.by_name("output").unwrap().downcast::<AppSink>().unwrap();
                transition_pipeline(&pipeline, gst::State::Playing, "test_start_failed").unwrap();
                for sequence in 0..10u16 {
                    let packet = build_zephyr_rtp_packet(96, 123, sequence, u32::from(sequence) * 160, &payload);
                    input.push_buffer(gst::Buffer::from_mut_slice(packet)).unwrap();
                }
                let sample = output.try_pull_sample(gst::ClockTime::from_seconds(3))
                    .expect("WASAPI graph negotiates float-only output");
                let mapped = sample.buffer().unwrap().map_readable().unwrap();
                assert_eq!(mapped.len(), 160 * 8);
                for frame in mapped.as_slice().chunks_exact(8) {
                    let left = f32::from_le_bytes(frame[..4].try_into().unwrap());
                    let right = f32::from_le_bytes(frame[4..].try_into().unwrap());
                    assert!((left - 0.5).abs() <= 1.0 / 32768.0);
                    assert!((right + 0.5).abs() <= 1.0 / 32768.0);
                }
                transition_pipeline(&pipeline, gst::State::Null, "test_stop_failed").unwrap();
            }
        }
    }

    #[test]
    fn native_output_graphs_convert_rtp_l24_to_stereo_l16() {
        gst::init().unwrap();
        let source = SourceMediaProfile::RtpL24 {
            bind_address: Ipv4Addr::new(239, 192, 80, 125).into(),
            port: 5004,
            payload_type: 96,
            multicast_interface: Some("test-interface".to_owned()),
            network_interface: None,
        };
        for (destination, sink) in [
            (DestinationMediaProfile::WasapiL16 { device: "test".to_owned() }, "wasapisink"),
            (DestinationMediaProfile::AlsaL16 { device: "test".to_owned() }, "alsasink"),
        ] {
            for shared in [false, true] {
                let description = if shared {
                    format!(
                        "{} source_tee. ! {}",
                        shared_source_description(&source).unwrap(),
                        shared_branch_description(&source, &destination).unwrap()
                    )
                } else {
                    pipeline_description(&source, &destination).unwrap()
                };
                assert!(description.contains("multicast-iface=\"test-interface\""));
                let (_, after_source) = description.split_once(" ! rtpjitterbuffer").unwrap();
                let (before_sink, _) = after_source.split_once(&format!(" ! {sink} ")).unwrap();
                let graph = format!(
                    "appsrc name=input is-live=true format=time caps=\"application/x-rtp,media=audio,encoding-name=L24,clock-rate=48000,channels=2,payload=96\" ! \
                     rtpjitterbuffer{before_sink} ! appsink name=output sync=false async=false"
                );
                let pipeline = gst::parse::launch(&graph).unwrap().downcast::<gst::Pipeline>().unwrap();
                let input = pipeline.by_name("input").unwrap().downcast::<gstreamer_app::AppSrc>().unwrap();
                let output = pipeline.by_name("output").unwrap().downcast::<AppSink>().unwrap();
                transition_pipeline(&pipeline, gst::State::Playing, "test_start_failed").unwrap();
                let payload = [0x12, 0x34, 0x00, 0xa9, 0x88, 0x00].repeat(160);
                for sequence in 0..10u16 {
                    let packet = build_zephyr_rtp_packet(96, 123, sequence, u32::from(sequence) * 160, &payload);
                    input.push_buffer(gst::Buffer::from_mut_slice(packet)).unwrap();
                }
                let sample = output.try_pull_sample(gst::ClockTime::from_seconds(3))
                    .expect("L24 native output graph produces PCM");
                let caps = sample.caps().unwrap().structure(0).unwrap();
                assert_eq!(caps.get::<&str>("format").unwrap(), "S16LE");
                assert_eq!(caps.get::<i32>("rate").unwrap(), 48_000);
                assert_eq!(caps.get::<i32>("channels").unwrap(), 2);
                let mapped = sample.buffer().unwrap().map_readable().unwrap();
                assert_eq!(mapped.len(), 160 * 4);
                for frame in mapped.as_slice().chunks_exact(4) {
                    let left = i16::from_le_bytes([frame[0], frame[1]]);
                    let right = i16::from_le_bytes([frame[2], frame[3]]);
                    assert!((i32::from(left) - 0x1234).abs() <= 1);
                    assert!((i32::from(right) - i32::from(0xa988u16 as i16)).abs() <= 1);
                }
                transition_pipeline(&pipeline, gst::State::Null, "test_stop_failed").unwrap();
            }
        }
    }

    #[test]
    #[cfg(target_os = "windows")]
    fn wasapi_output_endpoint_is_preserved_in_native_graphs() {
        gst::init().unwrap();
        let sources = [
            SourceMediaProfile::RtpL16 {
                bind_address: Ipv4Addr::LOCALHOST.into(),
                port: 5000,
                payload_type: 96,
                network_interface: None,
            },
            SourceMediaProfile::RtpL24 {
                bind_address: Ipv4Addr::LOCALHOST.into(),
                port: 5004,
                payload_type: 96,
                multicast_interface: None,
                network_interface: None,
            },
        ];
        let endpoint = r"{0.0.0.00000000}.{12345678-1234-1234-1234-123456789abc}";
        let destination = DestinationMediaProfile::WasapiL16 { device: endpoint.to_owned() };
        let capabilities = GstreamerMediaPipeline::new().unwrap().worker_capabilities(false);
        assert!(capabilities.destination_adapters.contains("wasapi_l16"));
        assert!(capabilities.audio_backends.contains("wasapi"));
        assert!(capabilities.media_paths.contains("rtp_l24_to_wasapi_l16"));
        for source in sources {
            for shared in [false, true] {
                let description = if shared {
                    format!(
                        "{} source_tee. ! {}",
                        shared_source_description(&source).unwrap(),
                        shared_branch_description(&source, &destination).unwrap()
                    )
                } else {
                    pipeline_description(&source, &destination).unwrap()
                };
                let pipeline = gst::parse::launch(&description.replace("wasapisink ", "wasapisink name=native_output "))
                    .unwrap().downcast::<gst::Pipeline>().unwrap();
                let sink = pipeline.by_name("native_output").unwrap();
                assert_eq!(sink.property::<String>("device"), endpoint);
            }
        }
    }

    #[test]
    fn shared_alsa_output_preserves_pcm_samples() {
        gst::init().unwrap();
        let source = SourceMediaProfile::AlsaL16 { device: "test".to_owned() };
        let destination = DestinationMediaProfile::AlsaL16 { device: "test".to_owned() };
        let source_graph = shared_source_description(&source).unwrap();
        let (_, after_source) = source_graph.split_once(" ! ").unwrap();
        let branch = shared_branch_description(&source, &destination).unwrap();
        let (before_sink, _) = branch.split_once(" ! alsasink ").unwrap();
        let graph = format!(
            "appsrc name=input is-live=true format=time caps=\"audio/x-raw,format=S16LE,layout=interleaved,rate=48000,channels=2\" ! \
             {after_source} source_tee. ! {before_sink} ! appsink name=output sync=false async=false"
        );
        let pipeline = gst::parse::launch(&graph).unwrap().downcast::<gst::Pipeline>().unwrap();
        let input = pipeline.by_name("input").unwrap().downcast::<gstreamer_app::AppSrc>().unwrap();
        let output = pipeline.by_name("output").unwrap().downcast::<AppSink>().unwrap();
        transition_pipeline(&pipeline, gst::State::Playing, "test_start_failed").unwrap();
        let payload = [0x34, 0x12, 0x78, 0x56].repeat(160);
        input.push_buffer(gst::Buffer::from_mut_slice(payload.clone())).unwrap();
        let sample = output.try_pull_sample(gst::ClockTime::from_seconds(3))
            .expect("shared ALSA graph negotiates and produces PCM");
        let buffer = sample.buffer().unwrap();
        let mapped = buffer.map_readable().unwrap();
        assert_eq!(mapped.as_slice(), payload);
        transition_pipeline(&pipeline, gst::State::Null, "test_stop_failed").unwrap();
    }

    #[test]
    #[cfg(target_os = "linux")]
    fn rtp_l16_output_reaches_software_alsa_null_sink() {
        gst::init().unwrap();
        let source = SourceMediaProfile::RtpL16 {
            bind_address: Ipv4Addr::LOCALHOST.into(),
            port: 5000,
            payload_type: 96,
            network_interface: None,
        };
        let destination = DestinationMediaProfile::AlsaL16 { device: "null".to_owned() };
        for shared in [false, true] {
            let description = if shared {
                format!(
                    "{} source_tee. ! {}",
                    shared_source_description(&source).unwrap(),
                    shared_branch_description(&source, &destination).unwrap()
                )
            } else {
                pipeline_description(&source, &destination).unwrap()
            };
            let (_, after_source) = description.split_once(" ! rtpjitterbuffer").unwrap();
            let graph = format!(
                "appsrc name=input is-live=true format=time caps=\"application/x-rtp,media=audio,encoding-name=L16,clock-rate=48000,channels=2,payload=96\" ! \
                 rtpjitterbuffer{}",
                after_source.replace("alsasink ", "alsasink name=output ")
            );
            let pipeline = gst::parse::launch(&graph).unwrap().downcast::<gst::Pipeline>().unwrap();
            let input = pipeline.by_name("input").unwrap().downcast::<gstreamer_app::AppSrc>().unwrap();
            let sink = pipeline.by_name("output").unwrap();
            let (sender, receiver) = std::sync::mpsc::channel();
            sink.static_pad("sink").unwrap().add_probe(gst::PadProbeType::BUFFER, move |_, info| {
                if let Some(buffer) = info.buffer() {
                    sender.send(buffer.map_readable().unwrap().as_slice().to_vec()).unwrap();
                }
                gst::PadProbeReturn::Ok
            });
            transition_pipeline(&pipeline, gst::State::Playing, "test_start_failed")
                .expect("software ALSA output starts before RTP arrives");
            let payload = [0x12, 0x34, 0x56, 0x78].repeat(160);
            for sequence in 0..10u16 {
                let packet = build_zephyr_rtp_packet(96, 123, sequence, u32::from(sequence) * 160, &payload);
                input.push_buffer(gst::Buffer::from_mut_slice(packet)).unwrap();
            }
            input.end_of_stream().unwrap();
            let message = pipeline.bus().unwrap()
                .timed_pop_filtered(gst::ClockTime::from_seconds(5), &[gst::MessageType::Eos, gst::MessageType::Error])
                .expect("software ALSA pipeline reaches EOS");
            match message.view() {
                gst::MessageView::Eos(..) => {}
                gst::MessageView::Error(error) => panic!("software ALSA pipeline failed: {}", error.error()),
                _ => unreachable!(),
            }
            assert_eq!(receiver.recv_timeout(Duration::from_secs(1)).unwrap(), [0x34, 0x12, 0x78, 0x56].repeat(160));
            transition_pipeline(&pipeline, gst::State::Null, "test_stop_failed").unwrap();
        }
    }

    #[test]
    fn capabilities_are_limited_to_installed_gstreamer_elements() {
        let _ = gst::init();
        let capabilities = GstreamerMediaPipeline {
            pipelines: Mutex::new(PipelineState::default()),
        }
        .worker_capabilities(false);
        for (factory, feature) in [
            ("rtpL16pay", "rtp_l16_packet_time"),
            ("rtpL24pay", "rtp_l24_packet_time"),
            ("audioconvert", "rtp_l16_to_rtp_l24"),
        ] {
            assert_eq!(capabilities.media_paths.contains(feature), gst::ElementFactory::find(factory).is_some());
        }
        assert!(!capabilities.source_adapters.contains("alsa_l16"));
        assert_eq!(
            capabilities.audio_backends.contains("wasapi"),
            gst::ElementFactory::find("audioconvert").is_some()
                && ["wasapisrc", "wasapisink"].into_iter()
                    .any(|element| gst::ElementFactory::find(element).is_some())
        );
        let alsa_capabilities = GstreamerMediaPipeline {
            pipelines: Mutex::new(PipelineState::default()),
        }.worker_capabilities(true);
        assert_eq!(
            alsa_capabilities.audio_backends.contains("alsa"),
            gst::ElementFactory::find("audioconvert").is_some()
                && ["alsasrc", "alsasink"].into_iter()
                    .any(|element| gst::ElementFactory::find(element).is_some())
        );
        assert_eq!(
            capabilities.source_adapters.contains("rtp_l16"),
            ["udpsrc", "rtpjitterbuffer", "rtpL16depay"]
                .into_iter()
                .all(|element| gst::ElementFactory::find(element).is_some())
        );
        assert_eq!(
            capabilities.source_adapters.contains("zephyr_connect_rtp"),
            [
                "appsrc",
                "aacparse",
                "avdec_aac",
                "audioconvert",
                "audioresample",
                "queue",
                "identity"
            ]
            .into_iter()
            .all(|element| gst::ElementFactory::find(element).is_some())
        );
        assert_eq!(
            capabilities.codecs.contains("aac-lc"),
            capabilities.source_adapters.contains("zephyr_connect_tcp")
        );
        assert_eq!(
            capabilities.signal_parsers.contains("zephyr_gpio"),
            capabilities.source_adapters.contains("zephyr_connect_rtp")
        );
        assert_eq!(
            capabilities.destination_adapters.contains("srt_mpeg_ts"),
            gst::ElementFactory::find("srtsink").is_some()
        );
        assert_eq!(
            capabilities.source_adapters.contains("udp_mpeg_ts"),
            gst::ElementFactory::find("udpsrc").is_some()
        );
        assert_eq!(
            capabilities.destination_adapters.contains("udp_mpeg_ts"),
            gst::ElementFactory::find("udpsink").is_some()
        );
        assert_eq!(
            capabilities.destination_adapters.contains("hls"),
            ["hlssink2", "mpegtsmux", "splitmuxsink", "giostreamsink",
                "voaacenc", "aacparse", "audioconvert"]
                .into_iter()
                .all(|element| gst::ElementFactory::find(element).is_some())
        );
        assert_eq!(
            capabilities.codecs.contains("aac-lc-encode"),
            capabilities.destination_adapters.contains("hls")
        );
        for (codec, factories) in [
            ("mp3-encode", &["lamemp3enc", "mpegaudioparse"][..]),
            ("opus-encode", &["opusenc", "oggmux"][..]),
        ] {
            assert_eq!(capabilities.codecs.contains(codec), factories.iter().all(|factory| {
                gst::ElementFactory::find(factory).is_some()
            }));
        }
        assert_eq!(capabilities.destination_adapters.contains("icecast"),
            ["shout2send", "audioconvert"].iter().all(|factory| gst::ElementFactory::find(factory).is_some()));
    }

    #[test]
    fn zephyr_worker_capabilities_satisfy_route_placement() {
        let media = GstreamerMediaPipeline::new().unwrap();
        let source = SourceMediaProfile::ZephyrConnectRtp {
            interface_id: "test".to_owned(),
            bind_address: IpAddr::V4(Ipv4Addr::LOCALHOST),
            port: 9150,
            allowed_source_address: IpAddr::V4(Ipv4Addr::LOCALHOST),
            allowed_source_port: 12345,
            audio_payload_type: 99,
            gpio_payload_type: 25,
            audio_ssrc: 0x00518c3b,
            gpio_ssrc: 0x00547420,
            auto_relearn_identity: false,
            audio_buffer_ms: 500,
            adts: arc_domain::AdtsProfile::default(),
            gpio: arc_domain::ZephyrGpioProfile::default(),
        };
        let destination = DestinationMediaProfile::RtpL16 {
            address: IpAddr::V4(Ipv4Addr::LOCALHOST),
            port: 5004,
            payload_type: 96,
            packet_time_us: None,
            network_interface: None,
        };
        let requirements = estimate_pipeline_requirements(&source, &destination)
            .unwrap()
            .requirements;
        let worker = arc_domain::Worker {
            id: Uuid::new_v4(),
            stable_name: "test".to_owned(),
            version: "test".to_owned(),
            state: arc_domain::WorkerState::Accepting,
            capabilities: media.worker_capabilities(false),
            capacity: arc_domain::WorkerCapacity {
                total_capacity_units: 2,
                assigned_capacity_units: 0,
                cpu_utilization_ratio: None,
                memory_utilization_ratio: None,
                ingress_bits_per_second: None,
                egress_bits_per_second: None,
            },
            last_heartbeat: Utc::now(),
        };
        assert_eq!(worker.placement_rejection(&requirements), None);
    }

    fn srt_receiver(port: u16) -> (gst::Pipeline, AppSink) {
        srt_receiver_with_mode(port, SrtMode::Listener)
    }

    fn srt_receiver_with_mode(port: u16, mode: SrtMode) -> (gst::Pipeline, AppSink) {
        let loopback = Ipv4Addr::LOCALHOST;
        let source = gst::ElementFactory::make("srtsrc")
            .property(
                "uri",
                srt_uri(&loopback.to_string(), port, mode).expect("SRT receiver URI builds"),
            )
            .build()
            .expect("SRT listener element builds");
        let sink = AppSink::builder().sync(false).build();
        let pipeline = gst::Pipeline::new();
        pipeline
            .add_many([&source, sink.upcast_ref::<gst::Element>()])
            .expect("SRT receiver elements are added");
        source
            .link(sink.upcast_ref::<gst::Element>())
            .expect("SRT receiver elements link");
        pipeline
            .set_state(gst::State::Playing)
            .expect("SRT receiver starts");
        (pipeline, sink)
    }

    fn send_transport_stream(
        sender: &UdpSocket,
        loopback: Ipv4Addr,
        port: u16,
        marker: u8,
    ) -> Vec<u8> {
        let mut transport_stream = Vec::with_capacity(188 * 7);
        for packet_index in 0..7u8 {
            let mut packet = vec![marker.wrapping_add(packet_index); 188];
            packet[0] = 0x47;
            packet[1] = 0x01;
            packet[2] = 0x00;
            packet[3] = 0x10 | packet_index;
            transport_stream.extend_from_slice(&packet);
        }
        for sequence in 1..=4u16 {
            let mut datagram = Vec::with_capacity(12 + transport_stream.len());
            datagram.extend_from_slice(&[0x80, 33]);
            datagram.extend_from_slice(&(u16::from(marker) * 4 + sequence).to_be_bytes());
            datagram.extend_from_slice(
                &(u32::from(marker) * 14_400 + u32::from(sequence) * 3_600).to_be_bytes(),
            );
            datagram.extend_from_slice(&0x4152_4331_u32.to_be_bytes());
            datagram.extend_from_slice(&transport_stream);
            sender
                .send_to(&datagram, (loopback, port))
                .expect("RTP fixture packet sends");
        }
        transport_stream
    }

    fn receiver_contains(sink: &AppSink, expected: &[u8]) -> bool {
        let mut received = Vec::new();
        for _ in 0..10 {
            let Some(sample) = sink.try_pull_sample(gst::ClockTime::from_mseconds(250)) else {
                continue;
            };
            let buffer = sample
                .buffer()
                .expect("SRT receiver sample has a buffer")
                .map_readable()
                .expect("SRT receiver buffer is readable");
            received.extend_from_slice(buffer.as_slice());
            if received
                .windows(expected.len())
                .any(|candidate| candidate == expected)
            {
                return true;
            }
        }
        false
    }

    #[tokio::test]
    async fn active_pcm_preview_is_bounded_and_does_not_keep_the_source_alive() {
        let media = Arc::new(GstreamerMediaPipeline::new().expect("GStreamer initializes"));
        let loopback = Ipv4Addr::LOCALHOST;
        let reservation = UdpSocket::bind((loopback, 0)).expect("RTP port reserves");
        let port = reservation.local_addr().unwrap().port();
        drop(reservation);
        let source = SourceMediaProfile::RtpL16 {
            bind_address: loopback.into(),
            port,
            payload_type: 96,
            network_interface: None,
        };
        let identity = PipelineSourceIdentity {
            source_id: Uuid::new_v4(),
            source_revision: 1,
        };
        let provider: Arc<dyn MediaPipeline> = media.clone();
        assert_eq!(
            Arc::clone(&provider)
                .start_active_preview(identity, &source)
                .await
                .err()
                .unwrap()
                .code,
            "preview_source_inactive"
        );
        assert_eq!(
            media
                .start_active_pcm_preview(identity, &source)
                .err()
                .unwrap()
                .code,
            "preview_source_inactive"
        );
        let route_id = Uuid::new_v4();
        let sibling_id = Uuid::new_v4();
        {
            let mut state = media.lock_pipelines().unwrap();
            prepare_shared_pipeline(
                &mut state,
                route_id,
                1,
                "test route".to_owned(),
                identity,
                shared_source_description(&source).unwrap(),
                "queue ! appsink name=route_sink sync=false async=false".to_owned(),
            )
            .unwrap();
            prepare_shared_pipeline(
                &mut state,
                sibling_id,
                1,
                "second test route".to_owned(),
                identity,
                shared_source_description(&source).unwrap(),
                "queue ! appsink name=sibling_sink sync=false async=false".to_owned(),
            )
            .unwrap();
        }
        assert_eq!(
            media
                .start_active_pcm_preview(identity, &source)
                .err()
                .unwrap()
                .code,
            "preview_source_inactive"
        );
        let count = Arc::new(AtomicUsize::new(0));
        let sibling_count = Arc::new(AtomicUsize::new(0));
        {
            let state = media.lock_pipelines().unwrap();
            for (id, name, counter) in [
                (route_id, "route_sink", &count),
                (sibling_id, "sibling_sink", &sibling_count),
            ] {
                let sink = state.pipelines[&id]
                    .branch
                    .as_ref()
                    .unwrap()
                    .by_name(name)
                    .unwrap()
                    .downcast::<AppSink>()
                    .unwrap();
                let counter = Arc::clone(counter);
                sink.set_callbacks(
                    AppSinkCallbacks::builder()
                        .new_sample(move |sink| {
                            sink.pull_sample().map_err(|_| gst::FlowError::Eos)?;
                            counter.fetch_add(1, Ordering::Relaxed);
                            Ok(gst::FlowSuccess::Ok)
                        })
                        .build(),
                );
            }
        }
        media.start(route_id, 1).await.unwrap();
        media.start(sibling_id, 1).await.unwrap();
        let changed_source = SourceMediaProfile::RtpL16 {
            bind_address: loopback.into(),
            port,
            payload_type: 97,
            network_interface: None,
        };
        assert_eq!(
            media
                .start_active_pcm_preview(identity, &changed_source)
                .err()
                .unwrap()
                .code,
            "source_group_configuration_conflict"
        );
        let mut preview = media.start_active_pcm_preview(identity, &source).unwrap();
        assert!(
            tokio::time::timeout(Duration::from_millis(100), preview.recv())
                .await
                .is_err()
        );
        let sender = parse_pipeline(&format!(
            "audiotestsrc is-live=true ! audio/x-raw,format=S16BE,rate=48000,channels=2 ! \
             rtpL16pay pt=96 ! udpsink host=127.0.0.1 port={port} sync=false"
        ))
        .unwrap();
        transition_pipeline(&sender, gst::State::Playing, "test_start_failed").unwrap();
        tokio::time::timeout(Duration::from_secs(5), async {
            while count.load(Ordering::Relaxed) == 0 || sibling_count.load(Ordering::Relaxed) == 0 {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("both routes receive audio before preview churn");
        let mut additional = Vec::new();
        for _ in 1..MAX_ACTIVE_PREVIEWS {
            additional.push(media.start_active_pcm_preview(identity, &source).unwrap());
        }
        assert_eq!(
            media
                .start_active_pcm_preview(identity, &source)
                .err()
                .unwrap()
                .code,
            "preview_capacity_exhausted"
        );
        for extra in &mut additional {
            extra.close().unwrap();
        }
        let packet = tokio::time::timeout(Duration::from_secs(5), preview.recv())
            .await
            .expect("preview receives audio in time")
            .expect("preview receives audio");
        assert!(!packet.is_empty() && packet.len() <= PREVIEW_PACKET_BYTES);
        assert_eq!(packet.len() % 4, 0);
        assert!(packet.iter().any(|byte| *byte != 0));
        let mut abstract_preview = Arc::clone(&provider)
            .start_active_preview(identity, &source)
            .await
            .unwrap();
        let packet = tokio::time::timeout(Duration::from_secs(5), abstract_preview.recv())
            .await
            .expect("worker preview receives audio in time")
            .expect("worker preview receives audio");
        assert!(!packet.is_empty() && packet.len() <= PREVIEW_PACKET_BYTES);
        assert_eq!(packet.len() % 4, 0);
        abstract_preview.close().await.unwrap();
        {
            let state = media.lock_pipelines().unwrap();
            let caps = state.pipelines[&preview.pipeline_id]
                .branch
                .as_ref()
                .unwrap()
                .by_name("preview_sink")
                .unwrap()
                .static_pad("sink")
                .unwrap()
                .current_caps()
                .unwrap();
            let audio = caps.structure(0).unwrap();
            assert_eq!(audio.get::<&str>("format").unwrap(), "S16LE");
            assert_eq!(audio.get::<i32>("rate").unwrap(), 48_000);
            assert_eq!(audio.get::<i32>("channels").unwrap(), 2);
        }
        let deadline = Instant::now() + Duration::from_secs(5);
        while preview.dropped_packets() == 0 {
            assert!(
                Instant::now() < deadline,
                "preview did not apply backpressure"
            );
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        let before = count.load(Ordering::Relaxed);
        while count.load(Ordering::Relaxed) <= before {
            assert!(
                Instant::now() < deadline,
                "route stopped while preview was full"
            );
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        preview.close().unwrap();
        assert!(matches!(
            media.observe(route_id).await.unwrap().state,
            PipelineObservedState::Running
        ));

        let mut failing_preview = media.start_active_pcm_preview(identity, &source).unwrap();
        {
            let state = media.lock_pipelines().unwrap();
            let branch = state.pipelines[&failing_preview.pipeline_id]
                .branch
                .as_ref()
                .unwrap();
            let bus = state.source_groups[&identity].pipeline.bus().unwrap();
            bus.post(
                gst::message::Error::builder(gst::CoreError::Failed, "preview fault")
                    .src(branch)
                    .build(),
            )
            .unwrap();
        }
        let error = failing_preview
            .recv()
            .await
            .expect_err("preview fault is reported");
        assert_eq!(error.code, "preview_failed");
        assert!(error.message.contains("preview fault"));
        assert!(matches!(
            media.observe(route_id).await.unwrap().state,
            PipelineObservedState::Running
        ));
        failing_preview.close().unwrap();

        let mut preview = media.start_active_pcm_preview(identity, &source).unwrap();
        tokio::time::timeout(Duration::from_secs(5), preview.recv())
            .await
            .expect("second preview receives audio in time")
            .expect("second preview receives audio");
        media.stop(route_id, 1).await.unwrap();
        let before = sibling_count.load(Ordering::Relaxed);
        tokio::time::timeout(Duration::from_secs(5), async {
            while sibling_count.load(Ordering::Relaxed) <= before {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("sibling route keeps receiving after the other route stops");
        assert!(matches!(
            media.observe(sibling_id).await.unwrap().state,
            PipelineObservedState::Running
        ));
        tokio::time::timeout(Duration::from_secs(5), preview.recv())
            .await
            .expect("preview receives audio in time")
            .expect("preview survives one route stopping");
        transition_pipeline(&sender, gst::State::Null, "test_stop_failed").unwrap();
        tokio::time::timeout(Duration::from_secs(3), async {
            loop {
                match tokio::time::timeout(Duration::from_millis(100), preview.recv()).await {
                    Ok(Ok(_)) => {}
                    Ok(Err(error)) => panic!("preview failed while draining: {error:?}"),
                    Err(_) => break,
                }
            }
        })
        .await
        .expect("preview audio stops after the sender stops");
        let (received, stopped) = tokio::join!(
            tokio::time::timeout(Duration::from_secs(3), preview.recv()),
            async {
                tokio::time::sleep(Duration::from_millis(50)).await;
                media.stop(sibling_id, 1).await
            }
        );
        stopped.unwrap();
        assert_eq!(
            received
                .expect("receiver observes route stop")
                .unwrap_err()
                .code,
            "preview_closed"
        );
        assert_eq!(preview.check().unwrap_err().code, "preview_closed");
        assert!(media.lock_pipelines().unwrap().source_groups.is_empty());
    }

    #[tokio::test]
    async fn reserved_preview_shares_an_idle_source_with_routes_and_other_previews() {
        let media = Arc::new(GstreamerMediaPipeline::new().unwrap());
        let reservation = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let port = reservation.local_addr().unwrap().port();
        drop(reservation);
        let identity = PipelineSourceIdentity {
            source_id: Uuid::new_v4(),
            source_revision: 1,
        };
        let source = SourceMediaProfile::RtpL16 {
            bind_address: Ipv4Addr::LOCALHOST.into(),
            port,
            payload_type: 96,
            network_interface: None,
        };
        let mut preview = media.start_pcm_preview(identity, &source, true).unwrap();
        let provider: Arc<dyn MediaPipeline> = media.clone();
        let mut second = provider
            .start_reserved_preview(identity, &source)
            .await
            .unwrap();
        let changed_source = SourceMediaProfile::RtpL16 {
            bind_address: Ipv4Addr::LOCALHOST.into(),
            port,
            payload_type: 97,
            network_interface: None,
        };
        assert_eq!(
            media
                .start_pcm_preview(identity, &changed_source, true)
                .err()
                .unwrap()
                .code,
            "source_group_configuration_conflict"
        );
        assert_eq!(media.lock_pipelines().unwrap().source_groups.len(), 1);
        let sender = parse_pipeline(&format!(
            "audiotestsrc is-live=true ! audio/x-raw,format=S16BE,rate=48000,channels=2 ! \
             rtpL16pay pt=96 ! udpsink host=127.0.0.1 port={port} sync=false"
        ))
        .unwrap();
        transition_pipeline(&sender, gst::State::Playing, "test_start_failed").unwrap();
        for tap in [&mut preview as &mut dyn AudioPreview, second.as_mut()] {
            let packet = tokio::time::timeout(Duration::from_secs(5), tap.recv())
                .await
                .unwrap()
                .unwrap();
            assert!(packet.iter().any(|byte| *byte != 0));
        }

        let route_id = Uuid::new_v4();
        let received = Arc::new(AtomicUsize::new(0));
        {
            let mut state = media.lock_pipelines().unwrap();
            prepare_shared_pipeline(
                &mut state,
                route_id,
                1,
                "test route".to_owned(),
                identity,
                shared_source_description(&source).unwrap(),
                "queue ! appsink name=route_sink sync=false async=false".to_owned(),
            )
            .unwrap();
            let sink = state.pipelines[&route_id]
                .branch
                .as_ref()
                .unwrap()
                .by_name("route_sink")
                .unwrap()
                .downcast::<AppSink>()
                .unwrap();
            let received = Arc::clone(&received);
            sink.set_callbacks(
                AppSinkCallbacks::builder()
                    .new_sample(move |sink| {
                        sink.pull_sample().map_err(|_| gst::FlowError::Eos)?;
                        received.fetch_add(1, Ordering::Relaxed);
                        Ok(gst::FlowSuccess::Ok)
                    })
                    .build(),
            );
        }
        media.start(route_id, 1).await.unwrap();
        tokio::time::timeout(Duration::from_secs(5), async {
            while received.load(Ordering::Relaxed) == 0 {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("route receives audio from the preview source");
        let mut active_preview = media.start_active_pcm_preview(identity, &source).unwrap();
        second.close().await.unwrap();
        let before = received.load(Ordering::Relaxed);
        tokio::time::timeout(Duration::from_secs(5), async {
            while received.load(Ordering::Relaxed) <= before {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("route continues after a preview closes");

        media.stop(route_id, 1).await.unwrap();
        assert_eq!(active_preview.check().unwrap_err().code, "preview_closed");
        active_preview.close().unwrap();
        while preview.packets.try_recv().is_ok() {}
        let packet = tokio::time::timeout(Duration::from_secs(5), preview.recv())
            .await
            .expect("preview continues after the final route stops")
            .unwrap();
        assert!(packet.iter().any(|byte| *byte != 0));
        preview.close().unwrap();
        assert!(media.lock_pipelines().unwrap().source_groups.is_empty());
        transition_pipeline(&sender, gst::State::Null, "test_stop_failed").unwrap();
    }

    #[test]
    fn retiring_an_inactive_branch_stops_its_unreferenced_source() {
        let media = GstreamerMediaPipeline::new().unwrap();
        let identity = PipelineSourceIdentity {
            source_id: Uuid::new_v4(),
            source_revision: 1,
        };
        let branch = Uuid::new_v4();
        let mut state = media.lock_pipelines().unwrap();
        prepare_shared_pipeline(
            &mut state,
            branch,
            1,
            "test route".to_owned(),
            identity,
            "audiotestsrc is-live=true ! tee name=source_tee allow-not-linked=true".to_owned(),
            "queue ! fakesink sync=false async=false".to_owned(),
        )
        .unwrap();
        let source = state.source_groups[&identity].pipeline.clone();
        transition_pipeline(&source, gst::State::Playing, "test_start_failed").unwrap();
        retire_pipeline(&mut state, branch).unwrap();
        assert_eq!(source.current_state(), gst::State::Null);
        assert!(state.source_groups.is_empty());
    }

    #[tokio::test]
    async fn preview_decodes_mpeg_ts_opus_without_interrupting_the_route() {
        test_mpeg_ts_preview("opusenc", true, false, false).await;
    }

    #[tokio::test]
    async fn preview_decodes_srt_mpeg_ts_without_interrupting_the_route() {
        test_mpeg_ts_preview("opusenc", true, true, false).await;
    }

    #[tokio::test]
    async fn preview_decodes_mpeg_ts_mpeg_audio_without_interrupting_the_route() {
        test_mpeg_ts_preview("lamemp3enc ! mpegaudioparse", true, false, false).await;
    }

    #[tokio::test]
    async fn preview_decodes_mpeg_ts_aac_without_interrupting_the_route() {
        test_mpeg_ts_preview("voaacenc ! aacparse", true, false, false).await;
    }

    #[tokio::test]
    async fn preview_decodes_srt_mpeg_ts_aac_without_interrupting_the_route() {
        test_mpeg_ts_preview("voaacenc ! aacparse", true, true, false).await;
    }

    #[tokio::test]
    async fn preview_attaches_to_an_already_streaming_srt_source() {
        test_mpeg_ts_preview_with_streaming_source("opusenc").await;
    }

    #[tokio::test]
    async fn aac_preview_attaches_to_an_already_streaming_srt_source() {
        test_mpeg_ts_preview_with_streaming_source("voaacenc ! aacparse").await;
    }

    #[tokio::test]
    async fn preview_on_streaming_srt_with_disconnected_destination() {
        test_srt_preview_with_disconnected_destination(SrtMode::Caller).await;
    }

    #[tokio::test]
    async fn preview_on_streaming_srt_with_no_listener_client() {
        test_srt_preview_with_disconnected_destination(SrtMode::Listener).await;
    }

    async fn test_srt_preview_with_disconnected_destination(destination_mode: SrtMode) {
        let media = Arc::new(GstreamerMediaPipeline::new().unwrap());
        let ports = [
            UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).unwrap(),
            UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).unwrap(),
        ];
        let source_port = ports[0].local_addr().unwrap().port();
        let destination_port = ports[1].local_addr().unwrap().port();
        drop(ports);
        let identity = PipelineSourceIdentity {
            source_id: Uuid::new_v4(),
            source_revision: 1,
        };
        let source = SourceMediaProfile::SrtMpegTs {
            host: Ipv4Addr::LOCALHOST.to_string(),
            port: source_port,
            mode: SrtMode::Listener,
            network_interface: None,
        };
        let route_id = Uuid::new_v4();
        let count = Arc::new(AtomicUsize::new(0));
        {
            let mut state = media.lock_pipelines().unwrap();
            prepare_shared_pipeline(
                &mut state,
                route_id,
                1,
                "test route".to_owned(),
                identity,
                shared_source_description(&source).unwrap(),
                shared_branch_description(
                    &source,
                    &DestinationMediaProfile::SrtMpegTs {
                        host: Ipv4Addr::LOCALHOST.to_string(),
                        port: destination_port,
                        mode: destination_mode,
                        network_interface: None,
                    },
                )
                .unwrap(),
            )
            .unwrap();
            let counter = Arc::clone(&count);
            state.source_groups[&identity]
                .tee
                .static_pad("sink")
                .unwrap()
                .add_probe(gst::PadProbeType::BUFFER, move |_, _| {
                    counter.fetch_add(1, Ordering::Relaxed);
                    gst::PadProbeReturn::Ok
                });
        }
        media.start(route_id, 1).await.unwrap();
        let sender = parse_pipeline(&format!(
            "audiotestsrc is-live=true ! audio/x-raw,rate=48000,channels=2 ! \
             voaacenc ! aacparse ! mpegtsmux ! \
             srtsink uri=\"srt://127.0.0.1:{source_port}?mode=caller\" sync=false async=false"
        ))
        .unwrap();
        transition_pipeline(&sender, gst::State::Playing, "test_start_failed").unwrap();
        tokio::time::timeout(Duration::from_secs(8), async {
            while count.load(Ordering::Relaxed) == 0 {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("SRT source receives audio before preview starts");
        tokio::time::sleep(Duration::from_secs(3)).await;
        let mut preview = media.start_pcm_preview(identity, &source, true).unwrap();
        let packet = tokio::time::timeout(Duration::from_secs(8), preview.recv())
            .await
            .expect("preview responds")
            .expect("preview decodes audio");
        assert!(packet.iter().any(|byte| *byte != 0));
        preview.close().unwrap();
        let mut preview = media.start_pcm_preview(identity, &source, true).unwrap();
        let receiver_mode = match destination_mode {
            SrtMode::Caller => SrtMode::Listener,
            SrtMode::Listener => SrtMode::Caller,
        };
        let (receiver, sink) = srt_receiver_with_mode(destination_port, receiver_mode);
        let routed = sink
            .try_pull_sample(gst::ClockTime::from_seconds(12))
            .expect("SRT destination receives media after reconnect");
        let bytes = routed.buffer().unwrap().map_readable().unwrap();
        assert!(bytes.as_slice().chunks(188).any(|packet| packet[0] == 0x47));
        while sink.try_pull_sample(gst::ClockTime::ZERO).is_some() {}
        preview.close().unwrap();
        let routed_after_close = sink
            .try_pull_sample(gst::ClockTime::from_seconds(5))
            .expect("SRT destination continues after preview closes");
        assert!(routed_after_close.buffer().unwrap().size() > 0);
        media.stop(route_id, 1).await.unwrap();
        transition_pipeline(&receiver, gst::State::Null, "test_stop_failed").unwrap();
        transition_pipeline(&sender, gst::State::Null, "test_stop_failed").unwrap();
    }

    #[tokio::test]
    async fn tcp_preview_preserves_the_receiver_framing_error() {
        use tokio::{io::AsyncWriteExt, net::TcpStream};
        let media = Arc::new(GstreamerMediaPipeline::new().unwrap());
        let reservation = std::net::TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let address = reservation.local_addr().unwrap();
        drop(reservation);
        let identity = PipelineSourceIdentity { source_id: Uuid::new_v4(), source_revision: 1 };
        let source = SourceMediaProfile::ZephyrConnectTcp {
            interface_id: "test".to_owned(), bind_address: address.ip(), port: address.port(),
            allowed_source_address: address.ip(), adts: arc_domain::AdtsProfile::default(),
            interleaved_gpio: None,
        };
        let mut preview = media.start_pcm_preview(identity, &source, true).unwrap();
        let mut sender = TcpStream::connect(address).await.unwrap();
        sender.write_all(b"not an ADTS stream").await.unwrap();
        tokio::time::timeout(Duration::from_secs(3), async {
            loop {
                let finished = media.lock_pipelines().unwrap().source_groups[&identity]
                    .zephyr_task.as_ref().unwrap().receiver_thread.as_ref().unwrap().is_finished();
                if finished { break; }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        }).await.unwrap();
        observe_shared_group(&mut media.lock_pipelines().unwrap(), identity).unwrap();
        let error = tokio::time::timeout(Duration::from_secs(3), preview.recv()).await.unwrap().unwrap_err();
        assert_eq!(error.code, "invalid_adts_frame");
        preview.close().unwrap();
        assert!(!media.lock_pipelines().unwrap().source_groups.contains_key(&identity));
    }

    #[tokio::test]
    async fn l24_preview_reports_missing_audio_and_converts_received_audio_to_browser_pcm() {
        let media = Arc::new(GstreamerMediaPipeline::new().unwrap());
        let reservation = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let port = reservation.local_addr().unwrap().port();
        drop(reservation);
        let identity = PipelineSourceIdentity { source_id: Uuid::new_v4(), source_revision: 1 };
        let source = SourceMediaProfile::RtpL24 {
            bind_address: Ipv4Addr::LOCALHOST.into(), port, payload_type: 96,
            multicast_interface: None,
            network_interface: None,
        };
        let mut preview = media.start_pcm_preview(identity, &source, true).unwrap();
        let started = Instant::now();
        let error = tokio::time::timeout(Duration::from_secs(18), preview.recv())
            .await.unwrap().unwrap_err();
        assert_eq!(error.code, "preview_audio_timeout");
        assert!(started.elapsed() >= Duration::from_secs(15));
        let sender = parse_pipeline(&format!(
            "audiotestsrc is-live=true ! audio/x-raw,format=S24BE,rate=48000,channels=2 ! \
             rtpL24pay pt=96 ! udpsink host=127.0.0.1 port={port} sync=false"
        )).unwrap();
        transition_pipeline(&sender, gst::State::Playing, "test_start_failed").unwrap();
        let packet = tokio::time::timeout(Duration::from_secs(5), preview.recv()).await.unwrap().unwrap();
        assert!(!packet.is_empty() && packet.len() <= PREVIEW_PACKET_BYTES);
        assert_eq!(packet.len() % 4, 0);
        assert!(packet.iter().any(|byte| *byte != 0));
        preview.close().unwrap();
        transition_pipeline(&sender, gst::State::Null, "test_stop_failed").unwrap();
        assert!(!media.lock_pipelines().unwrap().source_groups.contains_key(&identity));
    }

    #[tokio::test]
    async fn no_signal_srt_and_rtp_previews_close_without_blocking() {
        let media = Arc::new(GstreamerMediaPipeline::new().unwrap());
        let ports = [
            UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).unwrap(),
            UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).unwrap(),
            UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).unwrap(),
        ];
        let srt_port = ports[0].local_addr().unwrap().port();
        let rtp_port = ports[1].local_addr().unwrap().port();
        let destination_port = ports[2].local_addr().unwrap().port();
        drop(ports);
        let srt_identity = PipelineSourceIdentity {
            source_id: Uuid::new_v4(),
            source_revision: 1,
        };
        let srt = SourceMediaProfile::SrtMpegTs {
            host: Ipv4Addr::LOCALHOST.to_string(),
            port: srt_port,
            mode: SrtMode::Listener,
            network_interface: None,
        };
        let route_id = Uuid::new_v4();
        {
            let mut state = media.lock_pipelines().unwrap();
            prepare_shared_pipeline(
                &mut state,
                route_id,
                1,
                "test route".to_owned(),
                srt_identity,
                shared_source_description(&srt).unwrap(),
                format!(
                    "queue ! srtsink uri=\"srt://127.0.0.1:{destination_port}?mode=caller\" async=false"
                ),
            )
            .unwrap();
        }
        media.start(route_id, 1).await.unwrap();
        let mut srt_preview = media.start_pcm_preview(srt_identity, &srt, true).unwrap();
        let rtp = SourceMediaProfile::RtpL24 {
            bind_address: Ipv4Addr::LOCALHOST.into(),
            port: rtp_port,
            payload_type: 96,
            multicast_interface: None,
            network_interface: None,
        };
        let mut rtp_preview = media
            .start_pcm_preview(
                PipelineSourceIdentity {
                    source_id: Uuid::new_v4(),
                    source_revision: 1,
                },
                &rtp,
                true,
            )
            .unwrap();
        assert!(
            tokio::time::timeout(Duration::from_millis(100), srt_preview.recv())
                .await
                .is_err()
        );
        assert!(
            tokio::time::timeout(Duration::from_millis(100), rtp_preview.recv())
                .await
                .is_err()
        );
        srt_preview.close().unwrap();
        rtp_preview.close().unwrap();
        media.stop(route_id, 1).await.unwrap();
    }

    #[tokio::test]
    async fn reserved_preview_shares_an_idle_srt_source_with_a_route() {
        test_mpeg_ts_preview("voaacenc ! aacparse", true, true, true).await;
    }

    #[tokio::test]
    async fn preview_reports_unsupported_mpeg_ts_audio_without_interrupting_the_route() {
        test_mpeg_ts_preview(
            "capssetter caps=\"audio/x-lpcm,width=(int)16,rate=(int)48000,channels=(int)2,\
             dynamic_range=(int)0,emphasis=(boolean)false,mute=(boolean)false\" \
             replace=true join=false",
            false,
            false,
            false,
        )
        .await;
    }

    async fn test_mpeg_ts_preview(encoder: &str, supported: bool, srt: bool, reserved: bool) {
        let transport = if srt { TestMpegTsTransport::Srt } else { TestMpegTsTransport::Rtp };
        test_mpeg_ts_preview_scenario(encoder, supported, transport, reserved, false).await;
    }

    async fn test_mpeg_ts_preview_with_streaming_source(encoder: &str) {
        test_mpeg_ts_preview_scenario(encoder, true, TestMpegTsTransport::Srt, false, true).await;
    }

    #[tokio::test]
    async fn phase4_udp_mpeg_ts_aac_preview_keeps_the_route_running() {
        test_mpeg_ts_preview_scenario(
            "voaacenc ! aacparse", true, TestMpegTsTransport::Udp, false, true,
        ).await;
    }

    #[tokio::test]
    async fn phase4_reserved_udp_mpeg_ts_preview_shares_the_source() {
        test_mpeg_ts_preview_scenario(
            "voaacenc ! aacparse", true, TestMpegTsTransport::Udp, true, false,
        ).await;
    }

    enum TestMpegTsTransport {
        Rtp,
        Srt,
        Udp,
    }

    async fn test_mpeg_ts_preview_scenario(
        encoder: &str,
        supported: bool,
        transport: TestMpegTsTransport,
        reserved: bool,
        streaming_before_preview: bool,
    ) {
        let media = Arc::new(GstreamerMediaPipeline::new().unwrap());
        let reservation = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let port = reservation.local_addr().unwrap().port();
        drop(reservation);
        let identity = PipelineSourceIdentity {
            source_id: Uuid::new_v4(),
            source_revision: 1,
        };
        let source = match transport {
            TestMpegTsTransport::Srt => SourceMediaProfile::SrtMpegTs {
                host: Ipv4Addr::LOCALHOST.to_string(),
                port,
                mode: SrtMode::Listener,
                network_interface: None,
            },
            TestMpegTsTransport::Rtp => SourceMediaProfile::RtpMp2t {
                bind_address: Ipv4Addr::LOCALHOST.into(),
                port,
                network_interface: None,
            },
            TestMpegTsTransport::Udp => SourceMediaProfile::UdpMpegTs {
                bind_address: Ipv4Addr::LOCALHOST.into(),
                port,
                network_interface: None,
            },
        };
        assert_eq!(
            media
                .start_active_pcm_preview(identity, &source)
                .err()
                .unwrap()
                .code,
            "preview_source_inactive"
        );
        let idle_preview = if reserved {
            Some(media.start_pcm_preview(identity, &source, true).unwrap())
        } else {
            None
        };
        let route_id = Uuid::new_v4();
        let count = Arc::new(AtomicUsize::new(0));
        {
            let mut state = media.lock_pipelines().unwrap();
            prepare_shared_pipeline(
                &mut state,
                route_id,
                1,
                "test route".to_owned(),
                identity,
                shared_source_description(&source).unwrap(),
                "queue ! appsink name=route_sink sync=false async=false".to_owned(),
            )
            .unwrap();
            let sink = state.pipelines[&route_id]
                .branch
                .as_ref()
                .unwrap()
                .by_name("route_sink")
                .unwrap()
                .downcast::<AppSink>()
                .unwrap();
            let count = Arc::clone(&count);
            sink.set_callbacks(
                AppSinkCallbacks::builder()
                    .new_sample(move |sink| {
                        sink.pull_sample().map_err(|_| gst::FlowError::Eos)?;
                        count.fetch_add(1, Ordering::Relaxed);
                        Ok(gst::FlowSuccess::Ok)
                    })
                    .build(),
            );
        }
        media.start(route_id, 1).await.unwrap();
        let output = match transport {
            TestMpegTsTransport::Srt =>
                format!("srtsink uri=\"srt://127.0.0.1:{port}?mode=caller\" sync=false async=false"),
            TestMpegTsTransport::Rtp =>
                format!("rtpmp2tpay ! udpsink host=127.0.0.1 port={port} sync=false"),
            TestMpegTsTransport::Udp =>
                format!("udpsink host=127.0.0.1 port={port} sync=false"),
        };
        let sender = parse_pipeline(&format!(
            "audiotestsrc is-live=true ! audio/x-raw,rate=48000,channels=2 ! \
             {encoder} ! mpegtsmux ! {output}"
        ))
        .unwrap();
        let mut preview = if !streaming_before_preview {
            Some(match idle_preview {
                Some(preview) => preview,
                None => media.start_active_pcm_preview(identity, &source).unwrap(),
            })
        } else {
            None
        };
        transition_pipeline(&sender, gst::State::Playing, "test_start_failed").unwrap();
        if streaming_before_preview {
            tokio::time::timeout(Duration::from_secs(8), async {
                while count.load(Ordering::Relaxed) == 0 {
                    tokio::time::sleep(Duration::from_millis(10)).await;
                }
            })
            .await
            .expect("route receives audio before preview starts");
            preview = Some(media.start_active_pcm_preview(identity, &source).unwrap());
        }
        let mut preview = preview.expect("preview started");
        let result = tokio::time::timeout(Duration::from_secs(8), preview.recv()).await;
        let during_preview = count.load(Ordering::Relaxed);
        tokio::time::timeout(Duration::from_secs(5), async {
            while count.load(Ordering::Relaxed) <= during_preview {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("route continues while preview is active");
        let before = count.load(Ordering::Relaxed);
        preview.close().unwrap();
        tokio::time::timeout(Duration::from_secs(5), async {
            while count.load(Ordering::Relaxed) <= before {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("route continues after preview closes");
        media.stop(route_id, 1).await.unwrap();
        transition_pipeline(&sender, gst::State::Null, "test_stop_failed").unwrap();
        let result = result.expect("MPEG-TS preview responds in time");
        if supported {
            assert!(result
                .expect("preview decodes audio")
                .iter()
                .any(|byte| *byte != 0));
        } else {
            assert_eq!(result.unwrap_err().code, "preview_codec_unsupported");
        }
    }

    fn phase4_ts_specification(
        source: &SourceMediaProfile,
        destination: &DestinationMediaProfile,
        source_identity: Option<PipelineSourceIdentity>,
    ) -> PipelineSpecification {
        PipelineSpecification {
            pipeline_id: Uuid::new_v4(),
            assignment_generation: 1,
            source_identity,
            requirements: estimate_pipeline_requirements(source, destination).unwrap().requirements,
            configuration: serde_json::json!({ "source": source, "destination": destination }),
        }
    }

    fn phase4_ts_fixture(marker: u8) -> Vec<u8> {
        // Include multiple PIDs and null packets: pass-through must not select one track.
        [0x0000u16, 0x0100, 0x0101, 0x0102, 0x1fff, 0x0101, 0x0102]
            .into_iter()
            .enumerate()
            .flat_map(|(index, pid)| {
                let mut packet = vec![marker; 188];
                packet[..4].copy_from_slice(&[
                    0x47, (pid >> 8) as u8, pid as u8, 0x10 | index as u8,
                ]);
                packet
            })
            .collect()
    }

    fn phase4_assert_ts_received(sender: &AppSrc, sink: &AppSink, expected: &[u8]) {
        let deadline = Instant::now() + Duration::from_secs(5);
        let mut received = Vec::new();
        while Instant::now() < deadline {
            sender.push_buffer(gst::Buffer::from_slice(expected.to_vec())).unwrap();
            if let Some(sample) = sink.try_pull_sample(gst::ClockTime::from_mseconds(100)) {
                let buffer = sample.buffer().unwrap().map_readable().unwrap();
                received.extend_from_slice(buffer.as_slice());
                if received.windows(expected.len()).any(|bytes| bytes == expected) {
                    return;
                }
            }
        }
        panic!("complete, unchanged MPEG-TS fixture not received; received {} bytes", received.len());
    }

    #[tokio::test]
    async fn phase4_udp_srt_preserves_transport_bytes_in_single_and_shared_graphs() {
        for shared in [false, true] {
            for (srt_source, srt_destination) in [(false, false), (false, true), (true, false)] {
                let media = GstreamerMediaPipeline::new().unwrap();
                let ports = [
                    UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).unwrap(),
                    UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).unwrap(),
                ];
                let source_port = ports[0].local_addr().unwrap().port();
                let destination_port = ports[1].local_addr().unwrap().port();
                drop(ports);
                let source = if srt_source {
                    SourceMediaProfile::SrtMpegTs {
                        host: Ipv4Addr::LOCALHOST.to_string(),
                        port: source_port,
                        mode: SrtMode::Listener,
                        network_interface: None,
                    }
                } else {
                    SourceMediaProfile::UdpMpegTs {
                        bind_address: Ipv4Addr::LOCALHOST.into(),
                        port: source_port,
                        network_interface: None,
                    }
                };
                let destination = if srt_destination {
                    DestinationMediaProfile::SrtMpegTs {
                        host: Ipv4Addr::LOCALHOST.to_string(),
                        port: destination_port,
                        mode: SrtMode::Caller,
                        network_interface: None,
                    }
                } else {
                    DestinationMediaProfile::UdpMpegTs {
                        address: Ipv4Addr::LOCALHOST.into(),
                        port: destination_port,
                        network_interface: None,
                    }
                };
                let (receiver, sink) = if srt_destination {
                    srt_receiver(destination_port)
                } else {
                    let receiver = parse_pipeline(&format!(
                        "udpsrc address=127.0.0.1 port={destination_port} ! \
                         appsink name=received sync=false async=false"
                    )).unwrap();
                    let sink = receiver.by_name("received").unwrap().downcast::<AppSink>().unwrap();
                    transition_pipeline(&receiver, gst::State::Playing, "test_start_failed").unwrap();
                    (receiver, sink)
                };
                let identity = shared.then(|| PipelineSourceIdentity {
                    source_id: Uuid::new_v4(),
                    source_revision: 1,
                });
                let specification = phase4_ts_specification(&source, &destination, identity);
                media.prepare(&specification).await.unwrap();
                media.start(specification.pipeline_id, 1).await.unwrap();
                let output = if srt_source {
                    format!("srtsink uri=\"srt://127.0.0.1:{source_port}?mode=caller\" async=false")
                } else {
                    format!("udpsink host=127.0.0.1 port={source_port} sync=false async=false")
                };
                let sender = parse_pipeline(&format!(
                    "appsrc name=encoded is-live=true format=time \
                     caps=\"video/mpegts,systemstream=(boolean)true,packetsize=(int)188\" ! {output}"
                )).unwrap();
                let input = sender.by_name("encoded").unwrap().downcast::<AppSrc>().unwrap();
                transition_pipeline(&sender, gst::State::Playing, "test_start_failed").unwrap();
                phase4_assert_ts_received(&input, &sink, &phase4_ts_fixture(0x31));
                assert!(matches!(
                    media.observe(specification.pipeline_id).await.unwrap().state,
                    PipelineObservedState::Running
                ));
                media.stop(specification.pipeline_id, 1).await.unwrap();
                transition_pipeline(&sender, gst::State::Null, "test_stop_failed").unwrap();
                transition_pipeline(&receiver, gst::State::Null, "test_stop_failed").unwrap();
                receiver.set_state(gst::State::Playing).expect("fixture receiver restarts");
                media.stop(specification.pipeline_id, 1).await.unwrap();
                let mut restarted = specification.clone();
                restarted.assignment_generation = 2;
                media.prepare(&restarted).await.unwrap();
                media.start(restarted.pipeline_id, 2).await.unwrap();
                transition_pipeline(&sender, gst::State::Playing, "test_start_failed").unwrap();
                phase4_assert_ts_received(&input, &sink, &phase4_ts_fixture(0x74));
                media.stop(restarted.pipeline_id, 2).await.unwrap();
                transition_pipeline(&sender, gst::State::Null, "test_stop_failed").unwrap();
                if !srt_source {
                    let _released = UdpSocket::bind((Ipv4Addr::LOCALHOST, source_port))
                        .expect("stopped UDP source releases its socket");
                }
                transition_pipeline(&receiver, gst::State::Null, "test_stop_failed").unwrap();
            }
        }
    }

    #[tokio::test]
    async fn phase4_udp_fans_out_to_udp_and_srt_and_keeps_the_sibling_running() {
        let media = GstreamerMediaPipeline::new().unwrap();
        let ports = [
            UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).unwrap(),
            UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).unwrap(),
            UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).unwrap(),
        ];
        let source_port = ports[0].local_addr().unwrap().port();
        let udp_port = ports[1].local_addr().unwrap().port();
        let srt_port = ports[2].local_addr().unwrap().port();
        drop(ports);
        let source = SourceMediaProfile::UdpMpegTs {
            bind_address: Ipv4Addr::LOCALHOST.into(),
            port: source_port,
            network_interface: None,
        };
        let identity = Some(PipelineSourceIdentity {
            source_id: Uuid::new_v4(), source_revision: 1,
        });
        let udp = phase4_ts_specification(&source, &DestinationMediaProfile::UdpMpegTs {
            address: Ipv4Addr::LOCALHOST.into(), port: udp_port,
            network_interface: None,
        }, identity);
        let srt = phase4_ts_specification(&source, &DestinationMediaProfile::SrtMpegTs {
            host: Ipv4Addr::LOCALHOST.to_string(), port: srt_port, mode: SrtMode::Caller,
            network_interface: None,
        }, identity);
        let (receiver, sink) = srt_receiver(srt_port);
        let udp_receiver = UdpSocket::bind((Ipv4Addr::LOCALHOST, udp_port)).unwrap();
        udp_receiver.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
        media.prepare(&udp).await.unwrap();
        media.prepare(&srt).await.unwrap();
        media.start(udp.pipeline_id, 1).await.unwrap();
        media.start(srt.pipeline_id, 1).await.unwrap();
        let sender = parse_pipeline(&format!(
            "appsrc name=encoded is-live=true format=time ! \
             udpsink host=127.0.0.1 port={source_port} sync=false async=false"
        )).unwrap();
        let input = sender.by_name("encoded").unwrap().downcast::<AppSrc>().unwrap();
        transition_pipeline(&sender, gst::State::Playing, "test_start_failed").unwrap();
        let first = phase4_ts_fixture(0x42);
        phase4_assert_ts_received(&input, &sink, &first);
        let mut datagram = [0u8; 2048];
        let length = udp_receiver.recv(&mut datagram).unwrap();
        assert_eq!(&datagram[..length], first.as_slice());
        media.stop(udp.pipeline_id, 1).await.unwrap();
        phase4_assert_ts_received(&input, &sink, &phase4_ts_fixture(0x63));
        assert!(matches!(media.observe(srt.pipeline_id).await.unwrap().state, PipelineObservedState::Running));
        media.stop(srt.pipeline_id, 1).await.unwrap();
        transition_pipeline(&sender, gst::State::Null, "test_stop_failed").unwrap();
        transition_pipeline(&receiver, gst::State::Null, "test_stop_failed").unwrap();
        let _released = UdpSocket::bind((Ipv4Addr::LOCALHOST, source_port))
            .expect("last stopped branch releases the shared socket");
    }

    #[tokio::test]
    async fn shares_one_rtp_source_and_keeps_sibling_branch_running_after_stop() {
        let media = GstreamerMediaPipeline::new().expect("GStreamer initializes");
        let loopback = Ipv4Addr::LOCALHOST;
        let rtp_reservation = UdpSocket::bind((loopback, 0)).expect("RTP source port reserves");
        let rtp_port = rtp_reservation
            .local_addr()
            .expect("RTP source port is available")
            .port();
        let srt_reservations = [
            UdpSocket::bind((loopback, 0)).expect("first SRT port reserves"),
            UdpSocket::bind((loopback, 0)).expect("second SRT port reserves"),
        ];
        let srt_ports = srt_reservations
            .iter()
            .map(|socket| {
                socket
                    .local_addr()
                    .expect("SRT listener port is available")
                    .port()
            })
            .collect::<Vec<_>>();
        drop((rtp_reservation, srt_reservations));
        let (first_receiver, first_sink) = srt_receiver(srt_ports[0]);
        let (second_receiver, second_sink) = srt_receiver(srt_ports[1]);

        let source = SourceMediaProfile::RtpMp2t {
            bind_address: loopback.into(),
            port: rtp_port,
            network_interface: None,
        };
        let first_destination = DestinationMediaProfile::SrtMpegTs {
            host: loopback.to_string(),
            port: srt_ports[0],
            mode: SrtMode::Caller,
            network_interface: None,
        };
        let second_destination = DestinationMediaProfile::SrtMpegTs {
            host: loopback.to_string(),
            port: srt_ports[1],
            mode: SrtMode::Caller,
            network_interface: None,
        };
        let estimate = estimate_pipeline_requirements(&source, &first_destination)
            .expect("RTP MPEG-TS to SRT requirements are supported");
        let first_pipeline_id = Uuid::new_v4();
        let second_pipeline_id = Uuid::new_v4();
        let source_identity = PipelineSourceIdentity {
            source_id: Uuid::new_v4(),
            source_revision: 1,
        };
        let first_specification = PipelineSpecification {
            pipeline_id: first_pipeline_id,
            assignment_generation: 1,
            source_identity: Some(source_identity),
            requirements: estimate.requirements.clone(),
            configuration: serde_json::json!({
                "source": source,
                "destination": first_destination,
            }),
        };
        let second_specification = PipelineSpecification {
            pipeline_id: second_pipeline_id,
            assignment_generation: 1,
            source_identity: Some(source_identity),
            requirements: estimate.requirements.clone(),
            configuration: serde_json::json!({
                "source": source,
                "destination": second_destination,
            }),
        };
        media
            .prepare(&first_specification)
            .await
            .expect("RTP-to-SRT pipeline prepares");
        media
            .prepare(&second_specification)
            .await
            .expect("second destination branch prepares on the shared source");
        media
            .start(first_pipeline_id, 1)
            .await
            .expect("RTP-to-SRT pipeline starts");
        media
            .start(second_pipeline_id, 1)
            .await
            .expect("second destination branch starts without another source graph");
        let sender = UdpSocket::bind((loopback, 0)).expect("RTP sender socket binds");
        let first_stream = send_transport_stream(&sender, loopback, rtp_port, 1);
        assert!(receiver_contains(&first_sink, &first_stream));
        assert!(receiver_contains(&second_sink, &first_stream));

        media
            .stop(first_pipeline_id, 1)
            .await
            .expect("first destination branch stops");
        let error = media
            .prepare(&first_specification)
            .await
            .expect_err("a delayed Start cannot prepare a stopped generation");
        assert_eq!(error.code, "stale_pipeline_generation");
        assert!(matches!(
            media
                .observe(second_pipeline_id)
                .await
                .expect("sibling observation succeeds")
                .state,
            PipelineObservedState::Running
        ));
        let second_stream = send_transport_stream(&sender, loopback, rtp_port, 40);
        assert!(receiver_contains(&second_sink, &second_stream));

        media
            .stop(second_pipeline_id, 1)
            .await
            .expect("second destination branch stops");
        first_receiver
            .set_state(gst::State::Null)
            .expect("first SRT receiver stops");
        second_receiver
            .set_state(gst::State::Null)
            .expect("second SRT receiver stops");
    }

    #[tokio::test]
    async fn isolates_a_failed_shared_branch_and_keeps_sibling_receiving() {
        assert_shared_branch_failure_isolated(false).await;
    }

    #[tokio::test]
    async fn isolates_an_element_flow_error_before_observation() {
        assert_shared_branch_failure_isolated(true).await;
    }

    #[tokio::test]
    async fn a_shared_source_flow_error_fails_all_its_branches() {
        let media = GstreamerMediaPipeline::new().expect("GStreamer initializes");
        let identity = PipelineSourceIdentity {
            source_id: Uuid::new_v4(),
            source_revision: 1,
        };
        let routes = [Uuid::new_v4(), Uuid::new_v4()];
        {
            let mut state = media.lock_pipelines().expect("pipeline state is available");
            for pipeline_id in routes {
                prepare_shared_pipeline(
                    &mut state,
                    pipeline_id,
                    1,
                    "shared source failure".to_owned(),
                    identity,
                    "videotestsrc is-live=true ! identity error-after=20 ! tee name=source_tee"
                        .to_owned(),
                    "queue ! fakesink sync=false async=false".to_owned(),
                )
                .expect("branch prepares");
            }
        }
        for pipeline_id in routes {
            media.start(pipeline_id, 1).await.expect("branch starts");
        }
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            let observation = media
                .observe(routes[0])
                .await
                .expect("observation succeeds");
            if matches!(observation.state, PipelineObservedState::Failed) {
                break;
            }
            assert!(Instant::now() < deadline, "source failure was not observed");
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        for pipeline_id in routes {
            let observation = media
                .observe(pipeline_id)
                .await
                .expect("observation succeeds");
            assert!(matches!(observation.state, PipelineObservedState::Failed));
            assert!(observation
                .health_reasons
                .iter()
                .any(|reason| reason.contains("Failed after iterations")));
            media.stop(pipeline_id, 1).await.expect("branch cleans up");
        }
        assert!(media.lock_pipelines().unwrap().source_groups.is_empty());
    }

    async fn assert_shared_branch_failure_isolated(element_error: bool) {
        let media = GstreamerMediaPipeline::new().expect("GStreamer initializes");
        let source_identity = PipelineSourceIdentity {
            source_id: Uuid::new_v4(),
            source_revision: 1,
        };
        let source_description = "videotestsrc is-live=true ! tee name=source_tee".to_owned();
        let failing_pipeline_id = Uuid::new_v4();
        let sibling_pipeline_id = Uuid::new_v4();
        {
            let mut state = media.lock_pipelines().expect("pipeline state is available");
            prepare_shared_pipeline(
                &mut state,
                failing_pipeline_id,
                1,
                "injected branch failure".to_owned(),
                source_identity,
                source_description.clone(),
                if element_error {
                    "queue ! identity name=fault error-after=20 ! fakesink sync=false async=false"
                } else {
                    "queue ! fakesink sync=false"
                }
                .to_owned(),
            )
            .expect("failing branch prepares");
            prepare_shared_pipeline(
                &mut state,
                sibling_pipeline_id,
                1,
                "healthy sibling".to_owned(),
                source_identity,
                source_description,
                "queue ! appsink name=healthy_sink sync=false".to_owned(),
            )
            .expect("healthy sibling prepares");
        }

        let received_buffers = Arc::new(AtomicUsize::new(0));
        let sibling_sink = {
            let state = media.lock_pipelines().expect("pipeline state is available");
            state
                .pipelines
                .get(&sibling_pipeline_id)
                .and_then(|managed| managed.branch.as_ref())
                .and_then(|branch| branch.by_name("healthy_sink"))
                .expect("healthy appsink exists")
                .downcast::<AppSink>()
                .expect("healthy sink is an appsink")
        };
        let callback_count = Arc::clone(&received_buffers);
        sibling_sink.set_callbacks(
            AppSinkCallbacks::builder()
                .new_sample(move |sink| {
                    sink.pull_sample().map_err(|_| gst::FlowError::Eos)?;
                    callback_count.fetch_add(1, Ordering::Relaxed);
                    Ok(gst::FlowSuccess::Ok)
                })
                .build(),
        );

        let source_stream_starts = Arc::new(AtomicUsize::new(0));
        let failure_posted = Arc::new(AtomicBool::new(false));
        let (branch, bus) = {
            let state = media.lock_pipelines().expect("pipeline state is available");
            let branch = state.pipelines[&failing_pipeline_id]
                .branch
                .clone()
                .expect("failing branch exists");
            let group = &state.source_groups[&source_identity];
            let stream_starts = Arc::clone(&source_stream_starts);
            group
                .tee
                .static_pad("sink")
                .expect("shared tee sink exists")
                .add_probe(gst::PadProbeType::EVENT_DOWNSTREAM, move |_, info| {
                    if info
                        .event()
                        .is_some_and(|event| event.type_() == gst::EventType::StreamStart)
                    {
                        stream_starts.fetch_add(1, Ordering::Relaxed);
                    }
                    gst::PadProbeReturn::Ok
                })
                .expect("source stream probe attaches");
            (
                branch,
                group.pipeline.bus().expect("shared source bus exists"),
            )
        };
        if element_error {
            let posted = Arc::clone(&failure_posted);
            bus.set_sync_handler(move |_, message| {
                if matches!(message.view(), gst::MessageView::Error(_))
                    && branch_id_for_message(message) == Some(failing_pipeline_id)
                {
                    posted.store(true, Ordering::Release);
                }
                gst::BusSyncReply::Pass
            });
        }

        media
            .start(sibling_pipeline_id, 1)
            .await
            .expect("healthy sibling starts");
        media
            .start(failing_pipeline_id, 1)
            .await
            .expect("failing branch starts");

        let deadline = Instant::now() + Duration::from_secs(5);
        while received_buffers.load(Ordering::Relaxed) == 0 {
            assert!(
                Instant::now() < deadline,
                "healthy sibling did not receive initial buffers"
            );
            tokio::time::sleep(Duration::from_millis(10)).await;
        }

        if !element_error {
            let message =
                gst::message::Error::builder(gst::CoreError::Failed, "injected branch failure")
                    .debug("deterministic shared-branch failure test")
                    .src(&branch)
                    .build();
            bus.post(message).expect("branch failure message posts");
        }

        if element_error {
            let deadline = Instant::now() + Duration::from_secs(5);
            while !failure_posted.load(Ordering::Acquire) {
                assert!(
                    Instant::now() < deadline,
                    "the element did not generate an error"
                );
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
            let buffers_before_observation = received_buffers.load(Ordering::Relaxed);
            while received_buffers.load(Ordering::Relaxed) < buffers_before_observation + 10 {
                assert!(
                    Instant::now() < deadline,
                    "the sibling stopped receiving before the controller observed the failure"
                );
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        }

        let failure_deadline = Instant::now() + Duration::from_secs(5);
        let failure = loop {
            let observation = media
                .observe(failing_pipeline_id)
                .await
                .expect("failed branch observation succeeds");
            if matches!(observation.state, PipelineObservedState::Failed) {
                break observation;
            }
            assert!(
                Instant::now() < failure_deadline,
                "branch failure was not observed"
            );
            tokio::time::sleep(Duration::from_millis(10)).await;
        };
        assert!(
            failure
                .health_reasons
                .iter()
                .any(|reason| reason.contains(if element_error {
                    "Failed after iterations"
                } else {
                    "injected branch failure"
                })),
            "the failed branch's GStreamer error is reported: {:?}",
            failure.health_reasons
        );

        let buffers_at_failure = received_buffers.load(Ordering::Relaxed);
        let deadline = Instant::now() + Duration::from_secs(5);
        while received_buffers.load(Ordering::Relaxed) <= buffers_at_failure {
            assert!(
                Instant::now() < deadline,
                "healthy sibling stopped receiving buffers after branch failure"
            );
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert!(matches!(
            media
                .observe(sibling_pipeline_id)
                .await
                .expect("healthy sibling observation succeeds")
                .state,
            PipelineObservedState::Running
        ));
        assert_eq!(
            source_stream_starts.load(Ordering::Relaxed),
            1,
            "isolating a branch must not restart the shared source"
        );

        media
            .stop(failing_pipeline_id, 1)
            .await
            .expect("failed branch cleans up");
        media
            .stop(sibling_pipeline_id, 1)
            .await
            .expect("healthy sibling cleans up");
        assert!(media.lock_pipelines().unwrap().source_groups.is_empty());
    }
}
