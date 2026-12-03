use std::{
    net::{IpAddr, SocketAddr},
    sync::{atomic::{AtomicBool, AtomicU64, Ordering}, Arc},
    time::{Duration, Instant},
};

use arc_application::{GpioMonitorSnapshot, GpioMonitorState, GpioPacketFields, PortError, PortResult, SignalEvent};
use arc_domain::{
    parse_gpio_payload, parse_rtp, scan_adts, AdtsProfile, AdtsReassembler, GpioHealthState, GpioHealthTracker,
    GpioPulseTracker, GpioStateTracker, RtpHeader, SequenceHealth, SourceMediaProfile, ZephyrIdentityError,
    ZephyrIdentityObserver, ZephyrStreamIdentity,
};
use chrono::{DateTime, Utc};
use tokio::{io::AsyncReadExt, net::{TcpListener, UdpSocket}, sync::{mpsc, watch}};
use uuid::Uuid;

pub const ZEPHYR_AUDIO_QUEUE: usize = 256;
pub const ZEPHYR_GPIO_QUEUE: usize = 64;
const ADTS_REASSEMBLY_TIMEOUT: Duration = Duration::from_secs(1);
const IDENTITY_OBSERVATION_DURATION: Duration = Duration::from_secs(10);
const AUDIO_IDENTITY_STALE: Duration = Duration::from_secs(2);
const GPIO_MONITOR_HISTORY: usize = 32;

fn monitor_event(snapshot: &mut GpioMonitorSnapshot, event: SignalEvent) {
    if snapshot.recent_events.len() == GPIO_MONITOR_HISTORY {
        snapshot.recent_events.remove(0);
        snapshot.history_dropped = snapshot.history_dropped.saturating_add(1);
    }
    snapshot.recent_events.push(event);
}

struct BitrateMonitor {
    profile: AdtsProfile,
    buckets: [u64; 10],
    current: usize,
    completed: usize,
    bucket_start: Instant,
    last_frame: Option<Instant>,
    warning: Option<bool>,
}

impl BitrateMonitor {
    fn new(profile: AdtsProfile, now: Instant) -> Self {
        Self {
            profile,
            buckets: [0; 10],
            current: 0,
            completed: 0,
            bucket_start: now,
            last_frame: None,
            warning: None,
        }
    }

    fn observe(&mut self, now: Instant, bytes: usize) -> Option<(bool, u64)> {
        if self.last_frame.is_none()
            || self
                .last_frame
                .is_some_and(|last| now.duration_since(last) >= AUDIO_IDENTITY_STALE)
        {
            *self = Self::new(self.profile, now);
        }
        self.last_frame = Some(now);
        let seconds = now.duration_since(self.bucket_start).as_secs().min(10);
        let mut change = None;
        for _ in 0..seconds {
            self.completed = (self.completed + 1).min(10);
            if self.completed == 10 {
                let bits = self
                    .buckets
                    .iter()
                    .fold(0u64, |sum, value| sum.saturating_add(*value))
                    .saturating_mul(8);
                let warning = bits < u64::from(self.profile.bitrate_warning_min_kbps) * 10_000
                    || bits > u64::from(self.profile.bitrate_warning_max_kbps) * 10_000;
                if self.warning != Some(warning) {
                    if warning || self.warning == Some(true) {
                        change = Some((warning, bits / 10));
                    }
                    self.warning = Some(warning);
                }
            }
            self.current = (self.current + 1) % self.buckets.len();
            self.buckets[self.current] = 0;
            self.bucket_start += Duration::from_secs(1);
        }
        self.buckets[self.current] = self.buckets[self.current].saturating_add(bytes as u64);
        change
    }

    fn record(&mut self, source_id: Uuid, now: Instant, bytes: usize) {
        if let Some((warning, bits_per_second)) = self.observe(now, bytes) {
            if warning {
                tracing::warn!(
                    %source_id,
                    bits_per_second,
                    min_kbps = self.profile.bitrate_warning_min_kbps,
                    max_kbps = self.profile.bitrate_warning_max_kbps,
                    "Zephyr ADTS bitrate outside expected range"
                );
            } else {
                tracing::info!(
                    %source_id,
                    bits_per_second,
                    "Zephyr ADTS bitrate returned to expected range"
                );
            }
        }
    }
}

struct IdentityObservation {
    started: Instant,
    observer: ZephyrIdentityObserver,
}

#[derive(Default)]
struct IdentityRelearner {
    observation: Option<IdentityObservation>,
    gpio_profile: arc_domain::ZephyrGpioProfile,
    gpio_payload_type: Option<u8>,
}

impl IdentityRelearner {
    fn observe(
        &mut self,
        port: u16,
        header: &RtpHeader,
        datagram: &[u8],
        now: Instant,
        current: &ZephyrStreamIdentity,
    ) -> Option<ZephyrStreamIdentity> {
        let gpio_payload_type = self.gpio_payload_type.unwrap_or(25);
        if header.payload_type != 99 && header.payload_type != gpio_payload_type {
            return None;
        }
        let matches_current = port == current.source_port
            && ((header.payload_type == 99 && header.ssrc == current.audio_ssrc)
                || (header.payload_type == gpio_payload_type && header.ssrc == current.gpio_ssrc));
        if self.observation.is_none() {
            if matches_current {
                return None;
            }
            self.observation = Some(IdentityObservation {
                started: now,
                observer: ZephyrIdentityObserver::with_gpio_profile(self.gpio_profile)
                    .with_gpio_payload_type(gpio_payload_type),
            });
        }
        let observation = self.observation.as_mut().expect("observation initialized");
        observation.observer.observe(port, datagram);
        if now.duration_since(observation.started) < IDENTITY_OBSERVATION_DURATION {
            return None;
        }
        let observation = self.observation.take().expect("observation initialized");
        let audio = observation.observer.audio_observation();
        let candidate = match observation.observer.result() {
            Ok(identity)
                if audio.is_some_and(|(_, _, count)| count >= 2)
                    && (identity.gpio_ssrc == current.gpio_ssrc
                        || observation.observer.gpio_packets() >= 2) =>
            {
                Some(identity)
            }
            Err(ZephyrIdentityError::MissingGpio) => audio
                .filter(|(_, _, count)| *count >= 2)
                .map(|(source_port, audio_ssrc, _)| ZephyrStreamIdentity {
                    source_port,
                    audio_ssrc,
                    gpio_ssrc: current.gpio_ssrc,
                }),
            result => {
                tracing::warn!(?result, "Zephyr identity change could not be established unambiguously");
                None
            }
        };
        if candidate.as_ref().is_some_and(|identity| identity != current) {
            candidate
        } else {
            None
        }
    }
}

#[derive(Clone, Debug)]
pub struct ZephyrReceiverStatistics {
    pub audio_packets: u64,
    pub gpio_packets: u64,
    pub rejected_sender: u64,
    pub rejected_rtp: u64,
    pub adts_frames: u64,
    pub audio_frames_dropped: u64,
    pub gpio_transitions: u64,
    pub gpio_transitions_dropped: u64,
    pub gpio_heartbeat_warnings: u64,
    pub gpio_heartbeat_stale: u64,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ZephyrSimulatorChannel {
    pub channel_index: u8,
    pub port: u16,
    pub audio_ssrc: u32,
    pub gpio_ssrc: u32,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ZephyrImpairment {
    DropAudioEvery(u32),
    DuplicateAudioEvery(u32),
    ReorderAudioPairEvery(u32),
    MalformedEvery(u32),
    GpioHeartbeatGap(u32),
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ZephyrSimulatorPlan {
    pub channel_count: u8,
    pub packet_count: u32,
    pub impairments: Vec<ZephyrImpairment>,
}

#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize)]
pub struct ZephyrScheduledActionSummary {
    pub channel_count: u8,
    pub packet_count: u32,
    pub planned_audio: u32,
    pub planned_duplicate_audio: u32,
    pub planned_dropped_audio: u32,
    pub planned_malformed: u32,
    pub planned_reorder_pairs: u32,
    pub planned_gpio_gap_actions: u32,
}

pub fn summarize_zephyr_scheduled_actions(
    packet_count: u32,
    impairments: Vec<ZephyrImpairment>,
) -> ZephyrScheduledActionSummary {
    let plan = ZephyrSimulatorPlan::five_channel(packet_count, impairments);
    let mut report = ZephyrScheduledActionSummary {
        channel_count: plan.channel_count,
        packet_count,
        planned_audio: 0,
        planned_duplicate_audio: 0,
        planned_dropped_audio: 0,
        planned_malformed: 0,
        planned_reorder_pairs: 0,
        planned_gpio_gap_actions: 0,
    };
    for action in plan.scheduled_actions() {
        match action {
            ZephyrScheduledAction::SendAudio { .. } => report.planned_audio += 1,
            ZephyrScheduledAction::SendAudioDuplicate { .. } => report.planned_duplicate_audio += 1,
            ZephyrScheduledAction::DropAudio { .. } => report.planned_dropped_audio += 1,
            ZephyrScheduledAction::Malformed { .. } => report.planned_malformed += 1,
            ZephyrScheduledAction::ReorderPair { .. } => report.planned_reorder_pairs += 1,
            ZephyrScheduledAction::GpioHeartbeatGap { .. } => report.planned_gpio_gap_actions += 1,
        }
    }
    report
}

impl ZephyrSimulatorPlan {
    pub fn five_channel(packet_count: u32, impairments: Vec<ZephyrImpairment>) -> Self {
        Self {
            channel_count: 5,
            packet_count,
            impairments,
        }
    }

    pub fn scheduled_actions(&self) -> Vec<ZephyrScheduledAction> {
        let mut actions = Vec::new();
        for packet_index in 0..self.packet_count {
            for channel in 0..self.channel_count {
                actions.extend(
                    self.actions_for_packet(channel, packet_index)
                        .expect("packet is in plan"),
                );
            }
        }
        actions
    }

    pub fn actions_for_packet(
        &self,
        channel: u8,
        packet_index: u32,
    ) -> Option<Vec<ZephyrScheduledAction>> {
        let mut actions = Vec::new();
        if channel >= self.channel_count || packet_index >= self.packet_count {
            return None;
        }
        if self.impairments.iter().any(|impairment| {
            matches!(impairment, ZephyrImpairment::ReorderAudioPairEvery(interval)
                if *interval > 0 && packet_index % *interval == 0)
        }) {
            actions.push(ZephyrScheduledAction::ReorderPair {
                channel_index: channel,
                packet_index,
            });
        }
        if self.impairments.iter().any(|impairment| {
            matches!(impairment, ZephyrImpairment::GpioHeartbeatGap(interval)
                if *interval > 0 && packet_index % *interval == 0)
        }) {
            actions.push(ZephyrScheduledAction::GpioHeartbeatGap {
                channel_index: channel,
                packet_index,
            });
        }
        if self.impairments.iter().any(|impairment| {
            matches!(impairment, ZephyrImpairment::MalformedEvery(interval)
                if *interval > 0 && packet_index % *interval == 0)
        }) {
            actions.push(ZephyrScheduledAction::Malformed {
                channel_index: channel,
                packet_index,
            });
        }
        if self.impairments.iter().any(|impairment| {
            matches!(impairment, ZephyrImpairment::DropAudioEvery(interval)
                if *interval > 0 && packet_index % *interval == 0)
        }) {
            actions.push(ZephyrScheduledAction::DropAudio {
                channel_index: channel,
                packet_index,
            });
            return Some(actions);
        }
        actions.push(ZephyrScheduledAction::SendAudio {
            channel_index: channel,
            packet_index,
        });
        if self.impairments.iter().any(|impairment| {
            matches!(impairment, ZephyrImpairment::DuplicateAudioEvery(interval)
                if *interval > 0 && packet_index % *interval == 0)
        }) {
            actions.push(ZephyrScheduledAction::SendAudioDuplicate {
                channel_index: channel,
                packet_index,
            });
        }
        Some(actions)
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ZephyrScheduledAction {
    SendAudio {
        channel_index: u8,
        packet_index: u32,
    },
    SendAudioDuplicate {
        channel_index: u8,
        packet_index: u32,
    },
    DropAudio {
        channel_index: u8,
        packet_index: u32,
    },
    Malformed {
        channel_index: u8,
        packet_index: u32,
    },
    ReorderPair {
        channel_index: u8,
        packet_index: u32,
    },
    GpioHeartbeatGap {
        channel_index: u8,
        packet_index: u32,
    },
}

impl ZephyrSimulatorChannel {
    pub fn for_index(channel_index: u8, audio_ssrc: u32, gpio_ssrc: u32) -> Option<Self> {
        if channel_index >= 5 {
            return None;
        }
        let offset = u16::from(channel_index);
        Some(Self {
            channel_index,
            port: 9150u16.saturating_add(offset),
            audio_ssrc,
            gpio_ssrc,
        })
    }
}

#[derive(Clone, Debug)]
pub struct ZephyrSimulatorSenderConfig {
    pub destination: SocketAddr,
    pub audio_payload_type: u8,
    pub gpio_payload_type: u8,
    pub audio_ssrc: u32,
    pub gpio_ssrc: u32,
    pub gpio_group: u8,
}

pub struct ZephyrSimulatorSender {
    socket: std::net::UdpSocket,
    config: ZephyrSimulatorSenderConfig,
}

impl ZephyrSimulatorSender {
    pub fn new(
        socket: std::net::UdpSocket,
        config: ZephyrSimulatorSenderConfig,
    ) -> PortResult<Self> {
        let local = socket
            .local_addr()
            .map_err(|error| zephyr_error("zephyr_simulator_socket_failed", &error.to_string()))?;
        if local.ip().is_unspecified()
            || config.destination.ip().is_unspecified()
            || local.is_ipv4() != config.destination.is_ipv4()
            || config.destination.port() == 0
            || config.audio_payload_type > 127
            || config.gpio_payload_type > 127
            || config.audio_ssrc == config.gpio_ssrc
        {
            return Err(zephyr_error(
                "invalid_zephyr_simulator_config",
                "simulator requires concrete matching-family addresses, valid RTP payload types and distinct SSRCs",
            ));
        }
        Ok(Self { socket, config })
    }

    pub fn local_addr(&self) -> PortResult<SocketAddr> {
        self.socket
            .local_addr()
            .map_err(|error| zephyr_error("zephyr_simulator_socket_failed", &error.to_string()))
    }

    pub fn send_audio(&self, sequence: u16, timestamp: u32, payload: &[u8]) -> PortResult<()> {
        self.send_raw(&build_zephyr_rtp_packet(
            self.config.audio_payload_type,
            self.config.audio_ssrc,
            sequence,
            timestamp,
            payload,
        ))
    }

    pub fn send_gpio(
        &self,
        sequence: u16,
        timestamp: u32,
        counter: u16,
        raw_mask: u32,
    ) -> PortResult<()> {
        if raw_mask > 0x00ff_ffff {
            return Err(zephyr_error(
                "invalid_zephyr_simulator_mask",
                "GPIO mask must fit in 24 bits",
            ));
        }
        let payload = build_zephyr_gpio_payload(self.config.gpio_group, counter, raw_mask);
        self.send_raw(&build_zephyr_rtp_packet(
            self.config.gpio_payload_type,
            self.config.gpio_ssrc,
            sequence,
            timestamp,
            &payload,
        ))
    }

    pub fn send_raw(&self, datagram: &[u8]) -> PortResult<()> {
        let size = self
            .socket
            .send_to(datagram, self.config.destination)
            .map_err(|error| zephyr_error("zephyr_simulator_send_failed", &error.to_string()))?;
        if size != datagram.len() {
            return Err(zephyr_error(
                "zephyr_simulator_send_failed",
                "UDP datagram was not sent in full",
            ));
        }
        Ok(())
    }
}

pub fn build_zephyr_adts_payload(frame_count: usize) -> Vec<u8> {
    let mut payload = Vec::new();
    for _ in 0..frame_count {
        payload.extend_from_slice(&[0xff, 0xf1, 0x4c, 0x80, 0x04, 0x00, 0xfc]);
        payload.extend_from_slice(&[0u8; 25]);
    }
    payload
}

/// Builds a GPIO payload using the low 24 bits of `raw_mask`.
pub fn build_zephyr_gpio_payload(group: u8, counter: u16, raw_mask: u32) -> [u8; 13] {
    let mut payload = [0u8; 13];
    payload[0] = 0x19;
    payload[1..5].copy_from_slice(&1u32.to_be_bytes());
    payload[5..7].copy_from_slice(&0x0034u16.to_be_bytes());
    payload[7] = group;
    payload[8..10].copy_from_slice(&counter.to_be_bytes());
    payload[10..13].copy_from_slice(&raw_mask.to_be_bytes()[1..]);
    payload
}

pub fn build_zephyr_rtp_packet(
    payload_type: u8,
    ssrc: u32,
    sequence: u16,
    timestamp: u32,
    payload: &[u8],
) -> Vec<u8> {
    let mut packet = Vec::with_capacity(12 + payload.len());
    packet.push(0x80);
    packet.push(payload_type);
    packet.extend_from_slice(&sequence.to_be_bytes());
    packet.extend_from_slice(&timestamp.to_be_bytes());
    packet.extend_from_slice(&ssrc.to_be_bytes());
    packet.extend_from_slice(payload);
    packet
}

impl Default for ZephyrReceiverStatistics {
    fn default() -> Self {
        Self {
            audio_packets: 0,
            gpio_packets: 0,
            rejected_sender: 0,
            rejected_rtp: 0,
            adts_frames: 0,
            audio_frames_dropped: 0,
            gpio_transitions: 0,
            gpio_transitions_dropped: 0,
            gpio_heartbeat_warnings: 0,
            gpio_heartbeat_stale: 0,
        }
    }
}

#[derive(Debug)]
pub(crate) struct ZephyrAudioFrame {
    pub(crate) data: Vec<u8>,
    pub(crate) discontinuity: bool,
    pub(crate) rtp_timestamp: Option<u32>,
}

struct TimestampedAdtsReassembler {
    inner: AdtsReassembler,
    pending_timestamp: Option<u32>,
}

impl TimestampedAdtsReassembler {
    fn new(max_bytes: usize) -> Self {
        Self { inner: AdtsReassembler::with_max_bytes(max_bytes), pending_timestamp: None }
    }

    fn clear(&mut self) {
        self.inner.clear();
        self.pending_timestamp = None;
    }

    fn push(
        &mut self,
        sequence: u16,
        previous_sequence: Option<u16>,
        timestamp: u32,
        payload: &[u8],
    ) -> Result<Vec<(Vec<u8>, Option<u32>)>, arc_domain::ZephyrParseError> {
        let gap = previous_sequence.is_some_and(|previous| sequence.wrapping_sub(previous) != 1);
        let had_pending = !gap && !self.inner.pending().is_empty();
        let sync_prefix = |bytes: &[u8]| {
            bytes.first() == Some(&0xff)
                && (bytes.len() == 1 || bytes.get(1).is_some_and(|byte| byte & 0xf6 == 0xf0))
        };
        let mut next_timestamp = if had_pending {
            self.pending_timestamp.filter(|pending| *pending == timestamp)
        } else if sync_prefix(payload) {
            Some(timestamp)
        } else {
            None
        };
        let (frames, consumed) = match self.inner.push_with_offsets(sequence, previous_sequence, payload) {
            Ok(result) => result,
            Err(error) => {
                self.pending_timestamp = None;
                return Err(error);
            }
        };
        let mut end = 0;
        let mut timed = Vec::with_capacity(frames.len());
        for (offset, frame) in frames {
            let valid = scan_adts(&frame).first().is_some_and(|parsed| {
                parsed.offset == 0 && parsed.length == frame.len()
                    && parsed.profile == 1 && parsed.sample_rate_index == 3
                    && parsed.channel_configuration == 2
            });
            if offset != end || !valid {
                next_timestamp = None;
            }
            let frame_timestamp = next_timestamp;
            if let Some(timestamp) = &mut next_timestamp {
                let samples = 1024 * (u32::from(frame[6] & 0x03) + 1);
                *timestamp = timestamp.wrapping_add(samples);
            }
            end = offset + frame.len();
            timed.push((frame, frame_timestamp));
        }
        self.pending_timestamp = if consumed == end && sync_prefix(self.inner.pending()) {
            next_timestamp
        } else {
            None
        };
        Ok(timed)
    }
}

enum AudioSender {
    Frames(mpsc::Sender<Vec<u8>>),
    MarkedFrames(mpsc::Sender<ZephyrAudioFrame>),
}

impl AudioSender {
    fn try_send(
        &self,
        data: Vec<u8>,
        discontinuity: bool,
        rtp_timestamp: Option<u32>,
    ) -> Result<(), mpsc::error::TrySendError<()>> {
        match self {
            Self::Frames(tx) => tx.try_send(data).map_err(|error| match error {
                mpsc::error::TrySendError::Full(_) => mpsc::error::TrySendError::Full(()),
                mpsc::error::TrySendError::Closed(_) => mpsc::error::TrySendError::Closed(()),
            }),
            Self::MarkedFrames(tx) => tx
                .try_send(ZephyrAudioFrame {
                    data,
                    discontinuity,
                    rtp_timestamp,
                })
                .map_err(|error| match error {
                    mpsc::error::TrySendError::Full(_) => mpsc::error::TrySendError::Full(()),
                    mpsc::error::TrySendError::Closed(_) => mpsc::error::TrySendError::Closed(()),
                }),
        }
    }
}

pub struct ZephyrReceiver {
    source_id: Uuid,
    profile: SourceMediaProfile,
    audio_tx: AudioSender,
    gpio_tx: mpsc::Sender<SignalEvent>,
    gpio_monitor: Option<watch::Sender<GpioMonitorSnapshot>>,
    gpio_epoch: Arc<AtomicU64>,
    gpio_executor_disabled: Arc<AtomicBool>,
    gpio_origin: Instant,
}

impl ZephyrReceiver {
    pub fn channels(
        source_id: Uuid,
        profile: SourceMediaProfile,
    ) -> (Self, mpsc::Receiver<Vec<u8>>, mpsc::Receiver<SignalEvent>) {
        let (audio_tx, audio_rx) = mpsc::channel(ZEPHYR_AUDIO_QUEUE);
        let (gpio_tx, gpio_rx) = mpsc::channel(ZEPHYR_GPIO_QUEUE);
        (
            Self {
                source_id,
                profile,
                audio_tx: AudioSender::Frames(audio_tx),
                gpio_tx,
                gpio_monitor: None,
                gpio_epoch: Arc::new(AtomicU64::new(0)),
                gpio_executor_disabled: Arc::new(AtomicBool::new(false)),
                gpio_origin: Instant::now(),
            },
            audio_rx,
            gpio_rx,
        )
    }

    pub(crate) fn channels_with_discontinuities(
        source_id: Uuid,
        profile: SourceMediaProfile,
    ) -> (Self, mpsc::Receiver<ZephyrAudioFrame>, mpsc::Receiver<SignalEvent>) {
        let (audio_tx, audio_rx) = mpsc::channel(ZEPHYR_AUDIO_QUEUE);
        let (gpio_tx, gpio_rx) = mpsc::channel(ZEPHYR_GPIO_QUEUE);
        (
            Self {
                source_id,
                profile,
                audio_tx: AudioSender::MarkedFrames(audio_tx),
                gpio_tx,
                gpio_monitor: None,
                gpio_epoch: Arc::new(AtomicU64::new(0)),
                gpio_executor_disabled: Arc::new(AtomicBool::new(false)),
                gpio_origin: Instant::now(),
            },
            audio_rx,
            gpio_rx,
        )
    }

    pub(crate) fn with_gpio_monitor(mut self, sender: watch::Sender<GpioMonitorSnapshot>) -> Self {
        self.gpio_monitor = Some(sender);
        self
    }

    pub(crate) fn gpio_epoch(&self) -> Arc<AtomicU64> {
        Arc::clone(&self.gpio_epoch)
    }

    pub(crate) fn gpio_executor_disabled(&self) -> Arc<AtomicBool> {
        Arc::clone(&self.gpio_executor_disabled)
    }

    pub(crate) fn gpio_origin(&self) -> Instant {
        self.gpio_origin
    }

    fn invalidate_gpio_outputs(&self) {
        self.gpio_epoch.fetch_add(1, Ordering::SeqCst);
        if let Some(monitor) = &self.gpio_monitor {
            monitor.send_modify(|snapshot| {
                if let Some(outputs) = &mut snapshot.software_outputs {
                    outputs.states = [None; 5];
                }
            });
        }
    }

    pub async fn run(
        self,
        shutdown: tokio::sync::watch::Receiver<bool>,
    ) -> PortResult<ZephyrReceiverStatistics> {
        let (bind_address, port) = match &self.profile {
            SourceMediaProfile::ZephyrConnectRtp {
                bind_address, port, ..
            } => (*bind_address, *port),
            _ => {
                return Err(zephyr_error(
                    "invalid_zephyr_profile",
                    "source profile is not Zephyr Connect RTP",
                ))
            }
        };
        let socket = UdpSocket::bind((bind_address, port))
            .await
            .map_err(|error| zephyr_error("zephyr_bind_failed", &error.to_string()))?;
        self.run_with_socket(socket, shutdown).await
    }

    pub(crate) async fn run_with_tcp_listener(
        self,
        listener: TcpListener,
        mut shutdown: tokio::sync::watch::Receiver<bool>,
    ) -> PortResult<ZephyrReceiverStatistics> {
        let (allowed_source_address, adts, interleaved_gpio) = match &self.profile {
            SourceMediaProfile::ZephyrConnectTcp {
                allowed_source_address, adts, interleaved_gpio, ..
            } => (*allowed_source_address, *adts, *interleaved_gpio),
            _ => return Err(zephyr_error("invalid_zephyr_profile", "source profile is not Zephyr TCP")),
        };
        let mut statistics = ZephyrReceiverStatistics::default();
        let mut full = false;
        loop {
            let (mut stream, peer) = tokio::select! {
                changed = shutdown.changed() => {
                    if changed.is_err() || *shutdown.borrow() { break; }
                    continue;
                }
                result = listener.accept() => result.map_err(|error| {
                    zephyr_error("zephyr_tcp_accept_failed", &error.to_string())
                })?,
            };
            if peer.ip() != allowed_source_address {
                statistics.rejected_sender += 1;
                tracing::warn!(source_id = %self.source_id, "Rejected Zephyr TCP connection from unexpected IP");
                continue;
            }
            let mut pending = Vec::new();
            let mut bitrate = BitrateMonitor::new(adts, Instant::now());
            let mut buffer = [0u8; 8192];
            loop {
                let available = adts.max_reassembly_bytes.saturating_sub(pending.len()).min(buffer.len());
                if available == 0 {
                    return Err(zephyr_error("invalid_adts_frame", "Zephyr TCP ADTS buffer limit exceeded"));
                }
                let read = tokio::select! {
                    changed = shutdown.changed() => {
                        if changed.is_err() || *shutdown.borrow() { return Ok(statistics); }
                        continue;
                    }
                    result = stream.read(&mut buffer[..available]) => result,
                };
                let size = match read {
                    Ok(size) => size,
                    Err(error) if matches!(error.kind(), std::io::ErrorKind::ConnectionReset | std::io::ErrorKind::ConnectionAborted | std::io::ErrorKind::BrokenPipe) => {
                        tracing::warn!(source_id = %self.source_id, %error, "Zephyr TCP connection interrupted");
                        break;
                    }
                    Err(error) => return Err(zephyr_error("zephyr_tcp_receive_failed", &error.to_string())),
                };
                if size == 0 { break; }
                pending.extend_from_slice(&buffer[..size]);
                while pending.len() >= 7 {
                    if let Some(control) = interleaved_gpio.filter(|_| pending[0] == 0x80) {
                        if pending.len() < 12 { break; }
                        if pending[1] & 0x7f != control.payload_type
                            || pending[8..12] != control.ssrc.to_be_bytes()
                        {
                            return Err(zephyr_error("invalid_adts_frame", "Zephyr TCP control identity does not match the selected profile"));
                        }
                        if pending.len() < 13 { break; }
                        let record_length = match pending[12] {
                            0x19 => 25,
                            0x1b => 27,
                            _ => return Err(zephyr_error("invalid_adts_frame", "Zephyr TCP control payload is not a supported GPIO or ancillary record")),
                        };
                        if pending.len() < record_length { break; }
                        // Only the two observed fixed envelopes are skipped; ancillary records never become GPIO events.
                        pending.drain(..record_length);
                        continue;
                    }
                    if pending[0] != 0xff || pending[1] & 0xf6 != 0xf0 {
                        return Err(zephyr_error("invalid_adts_frame", "Zephyr TCP stream contains invalid ADTS framing"));
                    }
                    let length = (((pending[3] & 3) as usize) << 11)
                        | ((pending[4] as usize) << 3)
                        | ((pending[5] >> 5) as usize);
                    let header_length = if pending[1] & 1 == 0 { 9 } else { 7 };
                    if length < header_length || length > adts.max_reassembly_bytes {
                        return Err(zephyr_error("invalid_adts_frame", "Zephyr TCP ADTS frame length is invalid"));
                    }
                    if pending.len() < length { break; }
                    let frame: Vec<u8> = pending.drain(..length).collect();
                    let parsed = arc_domain::scan_adts(&frame);
                    if parsed.len() != 1 || parsed[0].profile != 1
                        || parsed[0].sample_rate_index != 3 || parsed[0].channel_configuration != 2
                    {
                        return Err(zephyr_error("invalid_adts_frame", "Zephyr TCP audio must be AAC-LC, 48 kHz stereo"));
                    }
                    bitrate.record(self.source_id, Instant::now(), frame.len());
                    match self.audio_tx.try_send(frame, full, None) {
                        Ok(()) => {
                            statistics.adts_frames += 1;
                            if full {
                                tracing::info!(source_id = %self.source_id, "Zephyr TCP audio queue recovered");
                                full = false;
                            }
                        }
                        Err(mpsc::error::TrySendError::Full(_)) => {
                            statistics.audio_frames_dropped += 1;
                            if !full {
                                tracing::warn!(source_id = %self.source_id, "Zephyr TCP audio queue full; dropping new frames");
                                full = true;
                            }
                        }
                        Err(mpsc::error::TrySendError::Closed(_)) => {
                            return Err(zephyr_error("zephyr_audio_closed", "Zephyr audio consumer disconnected"));
                        }
                    }
                }
            }
            if !pending.is_empty() {
                tracing::warn!(source_id = %self.source_id, trailing_bytes = pending.len(), "Discarding incomplete ADTS frame after TCP disconnect");
            }
            tracing::info!(source_id = %self.source_id, "Zephyr TCP sender disconnected; waiting for reconnect");
        }
        Ok(statistics)
    }

    pub(crate) async fn run_with_socket(
        self,
        socket: UdpSocket,
        mut shutdown: tokio::sync::watch::Receiver<bool>,
    ) -> PortResult<ZephyrReceiverStatistics> {
        let source = match &self.profile {
            SourceMediaProfile::ZephyrConnectRtp { .. } => &self.profile,
            _ => {
                return Err(zephyr_error(
                    "invalid_zephyr_profile",
                    "source profile is not Zephyr Connect RTP",
                ))
            }
        };
        let (
            allowed_source_address,
            allowed_source_port,
            audio_payload_type,
            gpio_payload_type,
            audio_ssrc,
            gpio_ssrc,
            auto_relearn_identity,
            adts_profile,
            gpio_profile,
        ) = match source {
            SourceMediaProfile::ZephyrConnectRtp {
                allowed_source_address,
                allowed_source_port,
                audio_payload_type,
                gpio_payload_type,
                audio_ssrc,
                gpio_ssrc,
                auto_relearn_identity,
                adts,
                gpio,
                ..
            } => (
                *allowed_source_address,
                *allowed_source_port,
                *audio_payload_type,
                *gpio_payload_type,
                *audio_ssrc,
                *gpio_ssrc,
                *auto_relearn_identity,
                *adts,
                *gpio,
            ),
            _ => unreachable!("profile checked above"),
        };
        if gpio_profile.heartbeat_warning_ms == 0
            || gpio_profile.heartbeat_stale_ms <= gpio_profile.heartbeat_warning_ms
        {
            return Err(zephyr_error(
                "invalid_zephyr_profile",
                "GPIO heartbeat warning must be positive and precede the stale timeout",
            ));
        }

        let mut statistics = ZephyrReceiverStatistics::default();
        let mut identity = ZephyrStreamIdentity {
            source_port: allowed_source_port,
            audio_ssrc,
            gpio_ssrc,
        };
        let mut relearner = IdentityRelearner { gpio_profile, gpio_payload_type: Some(gpio_payload_type), ..IdentityRelearner::default() };
        let mut audio_sequence = SequenceHealth::default();
        let mut audio_reassembler =
            TimestampedAdtsReassembler::new(adts_profile.max_reassembly_bytes);
        let mut bitrate = BitrateMonitor::new(adts_profile, Instant::now());
        let mut audio_queue_full = false;
        let mut audio_discontinuity = false;
        let mut last_audio_packet = None;
        let mut gpio_sequence = SequenceHealth::default();
        let mut last_gpio_packet = None;
        let mut gpio_tracker = GpioStateTracker::default();
        let mut gpio_pulses = GpioPulseTracker::default();
        let gpio_pulse_origin = self.gpio_origin;
        let mut gpio_health = GpioHealthTracker::new(gpio_profile);
        let mut gpio_disabled = false;
        let mut gpio_fault = None;
        let mut datagram = vec![0u8; 65_535];
        let mut gpio_deadline_anchor = Instant::now();
        let mut gpio_timeout_stage = 0u8;

        loop {
            if *shutdown.borrow() {
                break;
            }
            if self.gpio_executor_disabled.load(Ordering::SeqCst) {
                gpio_disabled = true;
            }
            let timeout_ms = if gpio_timeout_stage == 0 {
                gpio_profile.heartbeat_warning_ms
            } else {
                gpio_profile.heartbeat_stale_ms
            };
            let gpio_deadline = gpio_deadline_anchor
                .checked_add(Duration::from_millis(timeout_ms))
                .ok_or_else(|| zephyr_error("invalid_zephyr_profile", "GPIO heartbeat timeout is too large"))?;
            tokio::select! {
                biased;
                changed = shutdown.changed() => {
                    if changed.is_err() || *shutdown.borrow() {
                        break;
                    }
                }
                permit = self.gpio_tx.reserve(), if gpio_fault.is_some() => {
                    match permit {
                        Ok(permit) => permit.send(gpio_fault.take().expect("GPIO fault pending")),
                        Err(_) => {
                            gpio_fault = None;
                            tracing::error!(source_id = %self.source_id, "Zephyr GPIO consumer disconnected before receiving the discontinuity");
                        }
                    }
                }
                _ = tokio::time::sleep_until(tokio::time::Instant::from_std(gpio_deadline)), if gpio_timeout_stage < 2 && !gpio_disabled => {
                    if gpio_timeout_stage == 0 {
                        gpio_timeout_stage = 1;
                        statistics.gpio_heartbeat_warnings += 1;
                        if let Some(monitor) = &self.gpio_monitor {
                            monitor.send_modify(|snapshot| snapshot.state = GpioMonitorState::Warning);
                        }
                        tracing::warn!(source_id = %self.source_id, received_gpio = last_gpio_packet.is_some(), "Zephyr GPIO heartbeat is late");
                    } else {
                        gpio_timeout_stage = 2;
                        statistics.gpio_heartbeat_stale += 1;
                        gpio_sequence.latest = None;
                        gpio_tracker.reset();
                        gpio_pulses.reset();
                        self.invalidate_gpio_outputs();
                        tracing::warn!(source_id = %self.source_id, received_gpio = last_gpio_packet.is_some(), "Zephyr GPIO heartbeat is stale; state is unknown");
                        let event = SignalEvent {
                            event_id: Uuid::new_v4(),
                            source_id: self.source_id,
                            event_type: "zephyr_gpio_discontinuity".to_owned(),
                            logical_state: None,
                            media_timestamp: None,
                            received_at: Utc::now(),
                            attributes: serde_json::json!({
                                "provider": "zephyr-connect",
                                "reason": "heartbeat_stale",
                                "receivedGpio": last_gpio_packet.is_some(),
                            }),
                        };
                        if let Some(monitor) = &self.gpio_monitor {
                            monitor.send_modify(|snapshot| {
                                snapshot.state = GpioMonitorState::Stale;
                                snapshot.logical_mask = None;
                                monitor_event(snapshot, event.clone());
                            });
                        }
                        match self.gpio_tx.try_send(event) {
                            Ok(()) => {}
                            Err(mpsc::error::TrySendError::Full(event)) => {
                                gpio_disabled = true;
                                if let Some(monitor) = &self.gpio_monitor {
                                    monitor.send_modify(|snapshot| snapshot.state = GpioMonitorState::Disabled);
                                }
                                gpio_fault = Some(event);
                                tracing::error!(source_id = %self.source_id, "Zephyr GPIO queue full at heartbeat timeout; GPIO disabled until source restart");
                            }
                            Err(mpsc::error::TrySendError::Closed(_)) => {
                                gpio_disabled = true;
                                if let Some(monitor) = &self.gpio_monitor {
                                    monitor.send_modify(|snapshot| snapshot.state = GpioMonitorState::Disabled);
                                }
                                tracing::error!(source_id = %self.source_id, "Zephyr GPIO consumer disconnected at heartbeat timeout");
                            }
                        }
                    }
                }
                received = socket.recv_from(&mut datagram) => {
                    let (size, peer) = received.map_err(|error| {
                        zephyr_error("zephyr_receive_failed", &error.to_string())
                    })?;
                    let received_instant = Instant::now();
                    let received_at = Utc::now();
                    if peer.ip() != allowed_source_address {
                        statistics.rejected_sender += 1;
                        continue;
                    }
                    match parse_rtp(&datagram[..size]) {
                        Ok(header) => {
                            if auto_relearn_identity {
                                let now = Instant::now();
                                if let Some(relearned) = relearner.observe(
                                    peer.port(), &header, &datagram[..size], now, &identity,
                                ) {
                                    let audio_changed = relearned.source_port != identity.source_port
                                        || relearned.audio_ssrc != identity.audio_ssrc;
                                    let recent_audio = last_audio_packet.is_some_and(|last: Instant|
                                        now.duration_since(last) < AUDIO_IDENTITY_STALE
                                    );
                                    let recent_gpio = last_gpio_packet.is_some_and(|last: Instant|
                                        now.duration_since(last) < Duration::from_millis(gpio_profile.heartbeat_stale_ms)
                                    );
                                    if (audio_changed && recent_audio)
                                        || (!audio_changed && relearned.gpio_ssrc != identity.gpio_ssrc && recent_gpio)
                                    {
                                        tracing::warn!(source_id = %self.source_id, "Zephyr identity change rejected while the current stream is active");
                                    } else {
                                        tracing::warn!(
                                            source_id = %self.source_id,
                                            previous_port = identity.source_port,
                                            previous_audio_ssrc = identity.audio_ssrc,
                                            previous_gpio_ssrc = identity.gpio_ssrc,
                                            source_port = relearned.source_port,
                                            audio_ssrc = relearned.audio_ssrc,
                                            gpio_ssrc = relearned.gpio_ssrc,
                                            "Zephyr stream identity automatically relearned from configured sender IP"
                                        );
                                        identity = relearned;
                                        audio_sequence.latest = None;
                                        audio_reassembler.clear();
                                        audio_discontinuity = true;
                                        bitrate = BitrateMonitor::new(adts_profile, now);
                                        last_audio_packet = None;
                                        gpio_sequence.latest = None;
                                        gpio_tracker.reset();
                                        gpio_pulses.reset();
                                        self.invalidate_gpio_outputs();
                                        if let Some(monitor) = &self.gpio_monitor {
                                            let event = SignalEvent {
                                                event_id: Uuid::new_v4(),
                                                source_id: self.source_id,
                                                event_type: "zephyr_gpio_discontinuity".to_owned(),
                                                logical_state: None,
                                                media_timestamp: None,
                                                received_at: Utc::now(),
                                                attributes: serde_json::json!({"provider": "zephyr-connect", "reason": "identity_changed"}),
                                            };
                                            monitor.send_modify(|snapshot| {
                                                snapshot.state = if gpio_disabled { GpioMonitorState::Disabled } else { GpioMonitorState::Stale };
                                                snapshot.logical_mask = None;
                                                snapshot.last_packet_fields = None;
                                                monitor_event(snapshot, event);
                                            });
                                        }
                                        gpio_health.reset();
                                        last_gpio_packet = None;
                                        gpio_deadline_anchor = now;
                                        gpio_timeout_stage = 0;
                                    }
                                }
                            }
                            if reject_sender(peer, allowed_source_address, identity.source_port) {
                                statistics.rejected_sender += 1;
                                continue;
                            }
                            if auto_relearn_identity
                                && !((header.payload_type == audio_payload_type
                                    && header.ssrc == identity.audio_ssrc)
                                    || (header.payload_type == gpio_payload_type
                                        && header.ssrc == identity.gpio_ssrc))
                            {
                                statistics.rejected_rtp += 1;
                                continue;
                            }
                            let previous_gpio_packets = statistics.gpio_packets;
                            let result = tokio::select! {
                                changed = shutdown.changed() => {
                                    if changed.is_err() || *shutdown.borrow() {
                                        break;
                                    }
                                    continue;
                                }
                                result = self.process_packet(
                                    header,
                                    &datagram,
                                    peer,
                                    received_at,
                                    received_instant,
                                    audio_payload_type,
                                    gpio_payload_type,
                                    identity.audio_ssrc,
                                    identity.gpio_ssrc,
                                    &gpio_profile,
                                    &mut audio_sequence,
                                    &mut audio_reassembler,
                                    &mut bitrate,
                                    &mut audio_queue_full,
                                    &mut audio_discontinuity,
                                    &mut last_audio_packet,
                                    &mut gpio_sequence,
                                    &mut last_gpio_packet,
                                    &mut gpio_tracker,
                                    &mut gpio_pulses,
                                    gpio_pulse_origin,
                                    &mut gpio_health,
                                    &mut gpio_disabled,
                                    &mut gpio_fault,
                                    &mut statistics,
                                ) => result,
                            };
                            if statistics.gpio_packets != previous_gpio_packets {
                                gpio_deadline_anchor = last_gpio_packet.expect("accepted GPIO packet has receive time");
                                gpio_timeout_stage = 0;
                            }
                            if let Err(error) = result {
                                if error.code == "zephyr_audio_closed" {
                                    return Err(error);
                                }
                                tracing::warn!(code = error.code, message = %error.message, "Zephyr packet rejected");
                                statistics.rejected_rtp += 1;
                            }
                        }
                        Err(error) => {
                            tracing::warn!(?error, "Malformed Zephyr RTP datagram");
                            statistics.rejected_rtp += 1;
                        }
                    }
                }
            }
        }
        Ok(statistics)
    }

    #[allow(clippy::too_many_arguments)]
    async fn process_packet(
        &self,
        header: RtpHeader,
        datagram: &[u8],
        sender: SocketAddr,
        received_at: DateTime<Utc>,
        received_instant: Instant,
        audio_payload_type: u8,
        gpio_payload_type: u8,
        audio_ssrc: u32,
        gpio_ssrc: u32,
        gpio_profile: &arc_domain::ZephyrGpioProfile,
        audio_sequence: &mut SequenceHealth,
        audio_reassembler: &mut TimestampedAdtsReassembler,
        bitrate: &mut BitrateMonitor,
        audio_queue_full: &mut bool,
        audio_discontinuity: &mut bool,
        last_audio_packet: &mut Option<Instant>,
        gpio_sequence: &mut SequenceHealth,
        last_gpio_packet: &mut Option<Instant>,
        gpio_tracker: &mut GpioStateTracker,
        gpio_pulses: &mut GpioPulseTracker,
        gpio_pulse_origin: Instant,
        gpio_health: &mut GpioHealthTracker,
        gpio_disabled: &mut bool,
        gpio_fault: &mut Option<SignalEvent>,
        statistics: &mut ZephyrReceiverStatistics,
    ) -> PortResult<()> {
        let payload = &datagram[header.payload_offset..header.payload_end];
        if header.payload_type == audio_payload_type && header.ssrc == audio_ssrc {
            let now = Instant::now();
            if last_audio_packet
                .is_some_and(|last| now.duration_since(last) > ADTS_REASSEMBLY_TIMEOUT)
            {
                audio_reassembler.clear();
                audio_sequence.latest = None;
                *audio_discontinuity = true;
                tracing::warn!(source_id = %self.source_id, "Zephyr audio resumed after a reassembly timeout");
            }
            let previous_sequence = audio_sequence.latest;
            if !audio_sequence.observe(header.sequence) {
                return Ok(());
            }
            if previous_sequence.is_some_and(|previous| header.sequence.wrapping_sub(previous) != 1) {
                *audio_discontinuity = true;
                tracing::warn!(
                    source_id = %self.source_id,
                    previous_sequence,
                    sequence = header.sequence,
                    "Zephyr audio RTP sequence gap"
                );
            }
            statistics.audio_packets += 1;
            *last_audio_packet = Some(now);
            let frames = match audio_reassembler.push(header.sequence, previous_sequence, header.timestamp, payload) {
                Ok(frames) => frames,
                Err(error) => {
                    *audio_discontinuity = true;
                    return Err(zephyr_error("invalid_adts_frame", &format!("{error:?}")));
                }
            };
            for (frame, rtp_timestamp) in frames {
                bitrate.record(self.source_id, now, frame.len());
                match self.audio_tx.try_send(frame, *audio_queue_full || *audio_discontinuity, rtp_timestamp) {
                    Ok(()) => {
                        statistics.adts_frames += 1;
                        *audio_discontinuity = false;
                        if *audio_queue_full {
                            tracing::info!(
                                source_id = %self.source_id,
                                dropped_frames = statistics.audio_frames_dropped,
                                "Zephyr audio queue recovered"
                            );
                            *audio_queue_full = false;
                        }
                    }
                    Err(mpsc::error::TrySendError::Full(_)) => {
                        statistics.audio_frames_dropped += 1;
                        if !*audio_queue_full {
                            tracing::warn!(
                                source_id = %self.source_id,
                                "Zephyr audio queue full; dropping new frames"
                            );
                            *audio_queue_full = true;
                        }
                    }
                    Err(mpsc::error::TrySendError::Closed(_)) => {
                        return Err(zephyr_error(
                            "zephyr_audio_closed",
                            "Zephyr audio consumer disconnected",
                        ));
                    }
                }
            }
            return Ok(());
        }
        if header.payload_type == gpio_payload_type && header.ssrc == gpio_ssrc {
            if gpio_payload_type == 99 && payload.len() == 15 && payload[0] == 0x1b {
                tracing::debug!(source_id = %self.source_id, "Ignoring confirmed alternate Zephyr ancillary control record");
                return Ok(());
            }
            let packet_fields = if payload.len() >= 10 {
                let mut provider_fields = [0; 7];
                provider_fields.copy_from_slice(&payload[1..8]);
                Some(GpioPacketFields {
                    received_at,
                    field0: payload[0],
                    provider_fields,
                    expected_provider_fields: gpio_profile.expected_provider_fields,
                    group_field_offset: gpio_profile.group_field_offset,
                    opaque_8_9: u16::from_be_bytes([payload[8], payload[9]]),
                    length_valid: payload.len() == gpio_profile.payload_length,
                })
            } else {
                None
            };
            let state = match parse_gpio_payload(payload, gpio_profile) {
                Ok(state) => state,
                Err(error) => {
                    if let Some(monitor) = &self.gpio_monitor {
                        let event = SignalEvent {
                            event_id: Uuid::new_v4(),
                            source_id: self.source_id,
                            event_type: "zephyr_gpio_rejected".to_owned(),
                            logical_state: None,
                            media_timestamp: Some(header.timestamp as u64),
                            received_at,
                            attributes: serde_json::json!({
                                "provider": "zephyr-connect",
                                "reason": format!("{error:?}"),
                                "rtpSequence": header.sequence,
                                "rtpSsrc": header.ssrc,
                                "senderAddress": sender.to_string(),
                                "gpioPayload": &payload[..payload.len().min(13)],
                                "gpioPayloadTruncated": payload.len() > 13,
                            }),
                        };
                        monitor.send_modify(|snapshot| {
                            snapshot.last_packet_fields = packet_fields;
                            if matches!(snapshot.state, GpioMonitorState::Awaiting | GpioMonitorState::Healthy | GpioMonitorState::Warning) {
                                snapshot.state = GpioMonitorState::Warning;
                            }
                            monitor_event(snapshot, event);
                        });
                    }
                    return Err(zephyr_error("invalid_gpio_payload", &format!("{error:?}")));
                }
            };
            if let Some(monitor) = &self.gpio_monitor {
                monitor.send_modify(|snapshot| snapshot.last_packet_fields = packet_fields);
            }
            let now = received_instant;
            if last_gpio_packet.is_some_and(|last| {
                now.duration_since(last) >= Duration::from_millis(gpio_profile.heartbeat_stale_ms)
            }) {
                gpio_sequence.latest = None;
                gpio_tracker.reset();
                gpio_pulses.reset();
            }
            if !gpio_sequence.observe(header.sequence) {
                return Ok(());
            }
            *last_gpio_packet = Some(now);
            statistics.gpio_packets += 1;
            if *gpio_disabled {
                return Ok(());
            }
            let health_state = gpio_health.observe(received_at);
            if health_state == GpioHealthState::Stale {
                gpio_tracker.reset();
                gpio_pulses.reset();
            }
            let transitions = gpio_tracker.observe(&state);
            if transitions.is_empty() {
                if let Some(monitor) = &self.gpio_monitor {
                    monitor.send_modify(|snapshot| {
                        snapshot.state = GpioMonitorState::Healthy;
                        snapshot.logical_mask = Some(state.logical_mask);
                        snapshot.last_received_at = Some(received_at);
                    });
                }
                return Ok(());
            }
            let permits = match self.gpio_tx.try_reserve_many(transitions.len()) {
                Ok(permits) => permits,
                Err(error) => {
                    *gpio_disabled = true;
                    gpio_pulses.reset();
                    self.invalidate_gpio_outputs();
                    statistics.gpio_transitions_dropped += transitions.len() as u64;
                    match error {
                        mpsc::error::TrySendError::Full(()) => {
                            tracing::error!(source_id = %self.source_id, "Zephyr GPIO queue overflow; GPIO disabled until source restart");
                            *gpio_fault = Some(SignalEvent {
                                event_id: Uuid::new_v4(),
                                source_id: self.source_id,
                                event_type: "zephyr_gpio_discontinuity".to_owned(),
                                logical_state: None,
                                media_timestamp: Some(header.timestamp as u64),
                                received_at,
                                attributes: serde_json::json!({
                                    "provider": "zephyr-connect",
                                    "reason": "queue_overflow",
                                    "rtpSequence": header.sequence,
                                    "rtpSsrc": header.ssrc,
                                    "rtpPayloadType": header.payload_type,
                                    "senderAddress": sender.to_string(),
                                }),
                            });
                            if let Some(monitor) = &self.gpio_monitor {
                                monitor.send_modify(|snapshot| {
                                    snapshot.state = GpioMonitorState::Disabled;
                                    snapshot.logical_mask = None;
                                    monitor_event(snapshot, gpio_fault.as_ref().expect("fault created").clone());
                                });
                            }
                        }
                        mpsc::error::TrySendError::Closed(()) => {
                            tracing::error!(source_id = %self.source_id, "Zephyr GPIO consumer disconnected; GPIO disabled until source restart");
                            if let Some(monitor) = &self.gpio_monitor {
                                monitor.send_modify(|snapshot| {
                                    snapshot.state = GpioMonitorState::Disabled;
                                    snapshot.logical_mask = None;
                                });
                            }
                        }
                    }
                    return Ok(());
                }
            };
            let elapsed_ms = u64::try_from(now.duration_since(gpio_pulse_origin).as_millis())
                .map_err(|_| zephyr_error("gpio_clock_overflow", "GPIO pulse clock exceeded its supported range"))?;
            let elapsed_ns = u64::try_from(now.duration_since(gpio_pulse_origin).as_nanos())
                .map_err(|_| zephyr_error("gpio_clock_overflow", "GPIO receive clock exceeded its supported range"))?;
            let pulses = gpio_pulses.observe(&transitions, elapsed_ms);
            let mut observed = Vec::with_capacity(transitions.len());
            for (transition, permit) in transitions.into_iter().zip(permits) {
                let pulse_duration_ms = pulses.iter().find(|pulse| pulse.pin == transition.pin)
                    .map(|pulse| pulse.off_ms - pulse.on_ms);
                let event = SignalEvent {
                    event_id: Uuid::new_v4(),
                    source_id: self.source_id,
                    event_type: "zephyr_gpio_transition".to_owned(),
                    logical_state: Some(transition.logical_on),
                    media_timestamp: Some(header.timestamp as u64),
                    received_at,
                    attributes: serde_json::json!({
                        "provider": "zephyr-connect",
                        "pin": transition.pin,
                        "receivedMonotonicNs": elapsed_ns,
                        "observedPulseDurationMs": pulse_duration_ms,
                        "executionEpoch": self.gpio_epoch.load(Ordering::SeqCst),
                        "rawMask": state.raw_mask,
                        "logicalMask": state.logical_mask,
                        "rtpSequence": header.sequence,
                        "rtpSsrc": header.ssrc,
                        "rtpPayloadType": header.payload_type,
                        "senderAddress": sender.to_string(),
                        "activeLow": gpio_profile.active_low,
                        "gpioPayload": &payload[..payload.len().min(13)],
                        "gpioPayloadTruncated": payload.len() > 13,
                    }),
                };
                observed.push(event.clone());
                permit.send(event);
                statistics.gpio_transitions += 1;
            }
            if let Some(monitor) = &self.gpio_monitor {
                monitor.send_modify(|snapshot| {
                    snapshot.state = GpioMonitorState::Healthy;
                    snapshot.logical_mask = Some(state.logical_mask);
                    snapshot.last_received_at = Some(received_at);
                    for event in observed {
                        monitor_event(snapshot, event);
                    }
                });
            }
        } else {
            return Err(zephyr_error(
                "unexpected_rtp_identity",
                "RTP payload type and SSRC do not match the Zephyr profile",
            ));
        }
        Ok(())
    }
}

fn zephyr_error(code: &'static str, message: &str) -> PortError {
    PortError {
        code,
        message: message.to_owned(),
    }
}

fn reject_sender(peer: SocketAddr, allowed_ip: IpAddr, allowed_port: u16) -> bool {
    peer.ip() != allowed_ip || peer.port() != allowed_port
}

#[cfg(test)]
mod tests {
    use std::net::{Ipv4Addr, SocketAddrV4};

    use arc_domain::{scan_adts, AdtsProfile, ZephyrGpioProfile, ZephyrParseError};

    use super::*;

    #[test]
    fn timestamped_adts_handles_multiple_frames_fragments_wrap_and_loss() {
        let frame = build_zephyr_adts_payload(1);
        let mut reassembler = TimestampedAdtsReassembler::new(1024);
        let payload = build_zephyr_adts_payload(2);
        let timestamps: Vec<_> = reassembler.push(1, None, u32::MAX - 511, &payload).unwrap()
            .into_iter().map(|(_, timestamp)| timestamp).collect();
        assert_eq!(timestamps, vec![Some(u32::MAX - 511), Some(512)]);
        assert!(reassembler.push(2, Some(1), 2000, &frame[..10]).unwrap().is_empty());
        let mut tail = frame[10..].to_vec();
        tail.extend_from_slice(&frame);
        let timestamps: Vec<_> = reassembler.push(3, Some(2), 2000, &tail).unwrap()
            .into_iter().map(|(_, timestamp)| timestamp).collect();
        assert_eq!(timestamps, vec![Some(2000), Some(3024)]);
        assert!(reassembler.push(4, Some(3), 5000, &frame[..10]).unwrap().is_empty());
        let mismatched = reassembler.push(5, Some(4), 5001, &frame[10..]).unwrap();
        assert_eq!(mismatched[0].1, None);
        let recovered = reassembler.push(6, Some(5), 6024, &frame).unwrap();
        assert_eq!(recovered[0].1, Some(6024));
        assert!(reassembler.push(7, Some(6), 7048, &frame[..10]).unwrap().is_empty());
        let after_gap = reassembler.push(9, Some(7), 9000, &frame).unwrap();
        assert_eq!(after_gap[0].1, Some(9000));
    }

    #[test]
    fn timestamped_adts_refuses_guessed_timestamps_after_resynchronization() {
        let frame = build_zephyr_adts_payload(1);
        let mut reassembler = TimestampedAdtsReassembler::new(1024);
        let mut payload = vec![0x42];
        payload.extend_from_slice(&frame);
        let frames = reassembler.push(1, None, 100, &payload).unwrap();
        assert_eq!(frames[0].1, None);
        let frames = reassembler.push(2, Some(1), 1124, &frame).unwrap();
        assert_eq!(frames[0].1, Some(1124));
    }

    #[tokio::test]
    async fn udp_audio_frames_retain_rtp_timestamps_through_receiver_queue() {
        let socket = UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let address = socket.local_addr().unwrap();
        let sender = UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let profile = SourceMediaProfile::ZephyrConnectRtp {
            interface_id: "test".to_owned(), bind_address: address.ip(), port: address.port(),
            allowed_source_address: address.ip(), allowed_source_port: sender.local_addr().unwrap().port(),
            audio_payload_type: 99, gpio_payload_type: 25, audio_ssrc: 1, gpio_ssrc: 2,
            auto_relearn_identity: false, audio_buffer_ms: 500, adts: AdtsProfile::default(), gpio: ZephyrGpioProfile::default(),
        };
        let (receiver, mut audio, _gpio) = ZephyrReceiver::channels_with_discontinuities(Uuid::new_v4(), profile);
        let (stop, shutdown) = watch::channel(false);
        let task = tokio::spawn(receiver.run_with_socket(socket, shutdown));
        sender.send_to(&build_zephyr_rtp_packet(99, 1, 1, 1000, &build_zephyr_adts_payload(2)), address).await.unwrap();
        let first = tokio::time::timeout(Duration::from_secs(2), audio.recv()).await.unwrap().unwrap();
        let second = tokio::time::timeout(Duration::from_secs(2), audio.recv()).await.unwrap().unwrap();
        assert_eq!(first.rtp_timestamp, Some(1000));
        assert_eq!(second.rtp_timestamp, Some(2024));
        stop.send(true).unwrap();
        task.await.unwrap().unwrap();
    }

    #[tokio::test]
    async fn udp_audio_discontinuities_survive_fragmentation_and_reset_on_delivery() {
        let socket = UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let address = socket.local_addr().unwrap();
        let sender = UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let profile = SourceMediaProfile::ZephyrConnectRtp {
            interface_id: "test".to_owned(), bind_address: address.ip(), port: address.port(),
            allowed_source_address: address.ip(), allowed_source_port: sender.local_addr().unwrap().port(),
            audio_payload_type: 99, gpio_payload_type: 25, audio_ssrc: 1, gpio_ssrc: 2,
            auto_relearn_identity: false, audio_buffer_ms: 500,
            adts: AdtsProfile { max_reassembly_bytes: 128, ..AdtsProfile::default() },
            gpio: ZephyrGpioProfile::default(),
        };
        let (receiver, mut audio, _gpio) = ZephyrReceiver::channels_with_discontinuities(Uuid::new_v4(), profile);
        let (stop, shutdown) = watch::channel(false);
        let task = tokio::spawn(receiver.run_with_socket(socket, shutdown));
        let frame = build_zephyr_adts_payload(1);
        for sequence in [u16::MAX - 1, u16::MAX, 0] {
            sender.send_to(&build_zephyr_rtp_packet(99, 1, sequence, 1000, &frame), address).await.unwrap();
            let delivered = tokio::time::timeout(Duration::from_secs(2), audio.recv()).await.unwrap().unwrap();
            assert!(!delivered.discontinuity, "sequence wrap is continuous");
        }

        sender.send_to(&build_zephyr_rtp_packet(99, 1, 2, 2000, &frame[..10]), address).await.unwrap();
        sender.send_to(&build_zephyr_rtp_packet(99, 1, 3, 2000, &frame[10..]), address).await.unwrap();
        let recovered = tokio::time::timeout(Duration::from_secs(2), audio.recv()).await.unwrap().unwrap();
        assert!(recovered.discontinuity, "gap must survive incomplete reassembly");
        sender.send_to(&build_zephyr_rtp_packet(99, 1, 4, 3024, &build_zephyr_adts_payload(2)), address).await.unwrap();
        for _ in 0..2 {
            assert!(!tokio::time::timeout(Duration::from_secs(2), audio.recv()).await.unwrap().unwrap().discontinuity);
        }

        sender.send_to(&build_zephyr_rtp_packet(99, 1, 5, 5072, &[0; 129]), address).await.unwrap();
        sender.send_to(&build_zephyr_rtp_packet(99, 1, 6, 6096, &build_zephyr_adts_payload(2)), address).await.unwrap();
        assert!(tokio::time::timeout(Duration::from_secs(2), audio.recv()).await.unwrap().unwrap().discontinuity);
        assert!(!tokio::time::timeout(Duration::from_secs(2), audio.recv()).await.unwrap().unwrap().discontinuity);

        tokio::time::sleep(ADTS_REASSEMBLY_TIMEOUT + Duration::from_millis(100)).await;
        sender.send_to(&build_zephyr_rtp_packet(99, 1, 7, 8144, &frame), address).await.unwrap();
        assert!(tokio::time::timeout(Duration::from_secs(2), audio.recv()).await.unwrap().unwrap().discontinuity);
        stop.send(true).unwrap();
        task.await.unwrap().unwrap();
    }

    #[tokio::test]
    async fn gpio_rejects_unexpected_group_without_stopping_audio_or_advancing_baseline() {
        let socket = UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let address = socket.local_addr().unwrap();
        let sender = UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let source_id = Uuid::new_v4();
        let mut gpio_profile = ZephyrGpioProfile::default();
        gpio_profile.group_field_offset = Some(7);
        gpio_profile.expected_provider_fields[6] = Some(1);
        let profile = SourceMediaProfile::ZephyrConnectRtp {
            interface_id: "test".to_owned(), bind_address: address.ip(), port: address.port(),
            allowed_source_address: address.ip(), allowed_source_port: sender.local_addr().unwrap().port(),
            audio_payload_type: 99, gpio_payload_type: 25, audio_ssrc: 1, gpio_ssrc: 2,
            auto_relearn_identity: false, audio_buffer_ms: 500, adts: AdtsProfile::default(), gpio: gpio_profile,
        };
        let (receiver, mut audio, mut events) = ZephyrReceiver::channels(source_id, profile);
        let (monitor_tx, mut monitor) = watch::channel(GpioMonitorSnapshot {
            source_id, source_revision: 1, instance_id: Uuid::new_v4(),
            state: GpioMonitorState::Awaiting, logical_mask: None, last_received_at: None,
            recent_events: Vec::new(), history_dropped: 0, last_packet_fields: None, software_outputs: None,
        });
        let (stop, shutdown) = watch::channel(false);
        let task = tokio::spawn(receiver.with_gpio_monitor(monitor_tx).run_with_socket(socket, shutdown));
        let packet = |sequence, group, mask| build_zephyr_rtp_packet(
            25, 2, sequence, 0, &build_zephyr_gpio_payload(group, sequence, mask),
        );
        sender.send_to(&packet(1, 1, 0x1f), address).await.unwrap();
        tokio::time::timeout(Duration::from_secs(2), monitor.wait_for(|s| s.logical_mask == Some(0))).await.unwrap().unwrap();
        let last_valid = monitor.borrow().last_received_at;
        sender.send_to(&packet(2, 2, 0x1e), address).await.unwrap();
        sender.send_to(&build_zephyr_rtp_packet(99, 1, 1, 0, &build_zephyr_adts_payload(1)), address).await.unwrap();
        tokio::time::timeout(Duration::from_secs(2), monitor.wait_for(|s| s.state == GpioMonitorState::Warning)).await.unwrap().unwrap();
        let snapshot = monitor.borrow().clone();
        assert_eq!(snapshot.logical_mask, Some(0));
        assert_eq!(snapshot.last_received_at, last_valid);
        assert_eq!(snapshot.recent_events.last().unwrap().event_type, "zephyr_gpio_rejected");
        let fields = snapshot.last_packet_fields.unwrap();
        assert_eq!(fields.provider_fields[6], 2);
        assert_eq!(fields.expected_provider_fields[6], Some(1));
        assert_eq!(fields.group_field_offset, Some(7));
        assert_eq!(fields.opaque_8_9, 2);
        assert_eq!(serde_json::to_value(&fields).unwrap()["opaque89"], 2);
        assert!(tokio::time::timeout(Duration::from_millis(50), events.recv()).await.is_err());
        assert!(tokio::time::timeout(Duration::from_secs(2), audio.recv()).await.unwrap().is_some());
        sender.send_to(&packet(3, 1, 0x1e), address).await.unwrap();
        let event = tokio::time::timeout(Duration::from_secs(2), events.recv()).await.unwrap().unwrap();
        assert_eq!(event.logical_state, Some(true));
        tokio::time::timeout(Duration::from_secs(2), monitor.wait_for(|s| s.state == GpioMonitorState::Healthy)).await.unwrap().unwrap();
        stop.send(true).unwrap();
        let stats = tokio::time::timeout(Duration::from_secs(2), task).await.unwrap().unwrap().unwrap();
        assert_eq!(stats.gpio_packets, 2);
        assert_eq!(stats.rejected_rtp, 1);
    }

    #[tokio::test]
    async fn gpio_monitor_reports_baseline_transition_staleness_and_rebaseline() {
        let socket = UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let address = socket.local_addr().unwrap();
        let sender = UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let source_id = Uuid::new_v4();
        let gpio = ZephyrGpioProfile { heartbeat_warning_ms: 200, heartbeat_stale_ms: 400, ..ZephyrGpioProfile::default() };
        let profile = SourceMediaProfile::ZephyrConnectRtp {
            interface_id: "test".to_owned(), bind_address: address.ip(), port: address.port(),
            allowed_source_address: address.ip(), allowed_source_port: sender.local_addr().unwrap().port(),
            audio_payload_type: 99, gpio_payload_type: 25, audio_ssrc: 1, gpio_ssrc: 2,
            auto_relearn_identity: false, audio_buffer_ms: 500, adts: AdtsProfile::default(), gpio,
        };
        let (receiver, _audio, mut events) = ZephyrReceiver::channels(source_id, profile);
        let (monitor_tx, mut monitor) = watch::channel(GpioMonitorSnapshot {
            source_id, source_revision: 7, instance_id: Uuid::new_v4(),
            state: GpioMonitorState::Awaiting, logical_mask: None, last_received_at: None,
            recent_events: Vec::new(), history_dropped: 0, last_packet_fields: None, software_outputs: None,
        });
        let receiver = receiver.with_gpio_monitor(monitor_tx);
        let (stop, shutdown) = watch::channel(false);
        let task = tokio::spawn(receiver.run_with_socket(socket, shutdown));
        let send = |sequence, mask| build_zephyr_rtp_packet(
            25, 2, sequence, 0, &build_zephyr_gpio_payload(1, sequence, mask),
        );
        sender.send_to(&send(1, 0x1f), address).await.unwrap();
        tokio::time::timeout(Duration::from_secs(2), monitor.wait_for(|s| s.logical_mask == Some(0))).await.unwrap().unwrap();
        assert!(monitor.borrow().recent_events.is_empty());
        sender.send_to(&send(2, 0x1c), address).await.unwrap();
        tokio::time::timeout(Duration::from_secs(2), monitor.wait_for(|s| s.recent_events.len() == 2)).await.unwrap().unwrap();
        let first = events.recv().await.unwrap();
        let second = events.recv().await.unwrap();
        assert_eq!(first.logical_state, Some(true));
        assert_eq!(second.logical_state, Some(true));
        assert_eq!(first.received_at, second.received_at);
        assert_eq!(first.received_at, monitor.borrow().last_received_at.unwrap());
        assert_eq!(first.attributes["rtpPayloadType"], 25);
        assert_eq!(first.attributes["senderAddress"], sender.local_addr().unwrap().to_string());
        assert_eq!(first.attributes["activeLow"], true);
        assert_eq!(first.attributes["gpioPayload"], serde_json::json!(build_zephyr_gpio_payload(1, 2, 0x1c)));
        assert_eq!(first.attributes["gpioPayloadTruncated"], false);
        assert_eq!(monitor.borrow().logical_mask, Some(3));
        tokio::time::sleep(Duration::from_millis(30)).await;
        sender.send_to(&send(3, 0x1d), address).await.unwrap();
        let completed = tokio::time::timeout(Duration::from_secs(2), events.recv()).await.unwrap().unwrap();
        assert_eq!(completed.attributes["pin"], 0);
        assert_eq!(completed.logical_state, Some(false));
        assert!(completed.attributes["observedPulseDurationMs"].as_u64().unwrap() >= 30);
        tokio::time::timeout(Duration::from_secs(2), monitor.wait_for(|s| s.state == GpioMonitorState::Stale)).await.unwrap().unwrap();
        assert_eq!(monitor.borrow().logical_mask, None);
        assert_eq!(events.recv().await.unwrap().event_type, "zephyr_gpio_discontinuity");
        sender.send_to(&send(4, 0x1c), address).await.unwrap();
        tokio::time::timeout(Duration::from_secs(2), monitor.wait_for(|s| s.state == GpioMonitorState::Healthy)).await.unwrap().unwrap();
        assert_eq!(monitor.borrow().logical_mask, Some(3));
        assert_eq!(monitor.borrow().recent_events.len(), 4);
        assert!(events.try_recv().is_err());
        sender.send_to(&send(5, 0x1d), address).await.unwrap();
        let after_baseline = tokio::time::timeout(Duration::from_secs(2), events.recv()).await.unwrap().unwrap();
        assert_eq!(after_baseline.logical_state, Some(false));
        assert!(after_baseline.attributes["observedPulseDurationMs"].is_null());
        stop.send(true).unwrap();
        task.await.unwrap().unwrap();
    }

    #[tokio::test]
    async fn gpio_event_limits_preserved_payload_and_marks_truncation() {
        let socket = UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let address = socket.local_addr().unwrap();
        let sender = UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let profile = SourceMediaProfile::ZephyrConnectRtp {
            interface_id: "test".to_owned(), bind_address: address.ip(), port: address.port(),
            allowed_source_address: address.ip(), allowed_source_port: sender.local_addr().unwrap().port(),
            audio_payload_type: 99, gpio_payload_type: 25, audio_ssrc: 1, gpio_ssrc: 2,
            auto_relearn_identity: false, audio_buffer_ms: 500, adts: AdtsProfile::default(),
            gpio: ZephyrGpioProfile { payload_length: 16, ..ZephyrGpioProfile::default() },
        };
        let (receiver, _audio, mut events) = ZephyrReceiver::channels(Uuid::new_v4(), profile);
        let (stop, shutdown) = watch::channel(false);
        let task = tokio::spawn(receiver.run_with_socket(socket, shutdown));
        for (sequence, mask) in [(1, 0x1f), (2, 0x1e)] {
            let mut payload = build_zephyr_gpio_payload(1, sequence, mask).to_vec();
            payload.extend_from_slice(&[42, 43, 44]);
            let packet = build_zephyr_rtp_packet(25, 2, sequence, 0, &payload);
            sender.send_to(&packet, address).await.unwrap();
        }
        let event = tokio::time::timeout(Duration::from_secs(2), events.recv()).await.unwrap().unwrap();
        assert_eq!(event.attributes["gpioPayload"], serde_json::json!(build_zephyr_gpio_payload(1, 2, 0x1e)));
        assert_eq!(event.attributes["gpioPayloadTruncated"], true);
        stop.send(true).unwrap();
        task.await.unwrap().unwrap();
    }

    #[tokio::test]
    async fn gpio_monitor_is_bounded_and_fails_closed_on_queue_overflow() {
        let socket = UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let address = socket.local_addr().unwrap();
        let sender = UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let source_id = Uuid::new_v4();
        let profile = SourceMediaProfile::ZephyrConnectRtp {
            interface_id: "test".to_owned(), bind_address: address.ip(), port: address.port(),
            allowed_source_address: address.ip(), allowed_source_port: sender.local_addr().unwrap().port(),
            audio_payload_type: 99, gpio_payload_type: 25, audio_ssrc: 1, gpio_ssrc: 2,
            auto_relearn_identity: true, audio_buffer_ms: 500, adts: AdtsProfile::default(), gpio: ZephyrGpioProfile::default(),
        };
        let (receiver, mut audio, _events) = ZephyrReceiver::channels(source_id, profile);
        let epoch = receiver.gpio_epoch();
        let (monitor_tx, mut monitor) = watch::channel(GpioMonitorSnapshot {
            source_id, source_revision: 1, instance_id: Uuid::new_v4(),
            state: GpioMonitorState::Awaiting, logical_mask: None, last_received_at: None,
            recent_events: Vec::new(), history_dropped: 0, last_packet_fields: None,
            software_outputs: Some(arc_application::SoftwareGpioSnapshot {
                mapping: [Some(0), None, None, None, None], states: [Some(true), None, None, None, None],
                recent_actions: Vec::new(), history_dropped: 0,
            }),
        });
        let (stop, shutdown) = watch::channel(false);
        let task = tokio::spawn(receiver.with_gpio_monitor(monitor_tx).run_with_socket(socket, shutdown));
        for sequence in 0..=ZEPHYR_GPIO_QUEUE as u16 + 1 {
            let mask = if sequence % 2 == 0 { 0x1f } else { 0x1e };
            let packet = build_zephyr_rtp_packet(25, 2, sequence, 0, &build_zephyr_gpio_payload(1, sequence, mask));
            sender.send_to(&packet, address).await.unwrap();
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
        tokio::time::timeout(Duration::from_secs(2), monitor.wait_for(|s| s.state == GpioMonitorState::Disabled)).await.unwrap().unwrap();
        let snapshot = monitor.borrow().clone();
        assert_eq!(snapshot.logical_mask, None);
        assert_eq!(snapshot.recent_events.len(), GPIO_MONITOR_HISTORY);
        assert!(snapshot.history_dropped > 0);
        assert_eq!(snapshot.recent_events.last().unwrap().attributes["reason"], "queue_overflow");
        assert_eq!(snapshot.software_outputs.unwrap().states, [None; 5]);
        assert!(epoch.load(Ordering::SeqCst) > 0);

        let new_sender = UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let frame = [0xff, 0xf1, 0x4c, 0x80, 0x01, 0x3f, 0xfc, 1, 2];
        for sequence in 1..=2 {
            let gpio = build_zephyr_rtp_packet(25, 4, sequence, 0, &build_zephyr_gpio_payload(1, sequence, 0x1e));
            let audio = build_zephyr_rtp_packet(99, 3, sequence, 0, &frame);
            new_sender.send_to(&gpio, address).await.unwrap();
            new_sender.send_to(&audio, address).await.unwrap();
        }
        tokio::time::sleep(IDENTITY_OBSERVATION_DURATION + Duration::from_millis(100)).await;
        new_sender.send_to(&build_zephyr_rtp_packet(99, 3, 3, 0, &frame), address).await.unwrap();
        tokio::time::timeout(Duration::from_secs(2), audio.recv()).await.unwrap().unwrap();
        tokio::time::timeout(Duration::from_secs(2), monitor.wait_for(|s|
            s.recent_events.last().is_some_and(|event| event.attributes["reason"] == "identity_changed")
        )).await.unwrap().unwrap();
        assert_eq!(monitor.borrow().state, GpioMonitorState::Disabled);
        assert_eq!(monitor.borrow().logical_mask, None);
        assert!(epoch.load(Ordering::SeqCst) > 1);

        stop.send(true).unwrap();
        task.await.unwrap().unwrap();
    }

    #[test]
    fn legacy_adts_profiles_get_default_bitrate_thresholds() {
        let profile: AdtsProfile = serde_json::from_str(
            r#"{"expectedSampleRateHz":48000,"expectedChannels":2,"maxReassemblyBytes":65536}"#,
        ).unwrap();
        assert_eq!(profile, AdtsProfile::default());
    }

    #[test]
    fn bitrate_monitor_uses_full_rolling_window_and_inclusive_limits() {
        let start = Instant::now();
        for (bytes, expected) in [
            (11_999, Some((true, 95_992))),
            (12_000, None),
            (20_000, None),
            (20_001, Some((true, 160_008))),
        ] {
            let mut monitor = BitrateMonitor::new(AdtsProfile::default(), start);
            for second in 0..10 {
                assert_eq!(monitor.observe(start + Duration::from_secs(second), bytes), None);
            }
            assert_eq!(monitor.observe(start + Duration::from_secs(10), bytes), expected);
        }
    }

    #[test]
    fn bitrate_monitor_recovers_and_resets_after_audio_gap() {
        let start = Instant::now();
        let mut profile = AdtsProfile::default();
        profile.bitrate_warning_min_kbps = 100;
        profile.bitrate_warning_max_kbps = 110;
        let mut monitor = BitrateMonitor::new(profile, start);
        for second in 0..10 {
            assert_eq!(monitor.observe(start + Duration::from_secs(second), 10_000), None);
        }
        assert_eq!(
            monitor.observe(start + Duration::from_secs(10), 13_000),
            Some((true, 80_000))
        );
        let mut recovered = false;
        for second in 11..=20 {
            if monitor.observe(start + Duration::from_secs(second), 13_000)
                == Some((false, 101_600))
            {
                recovered = true;
            }
        }
        assert!(recovered);
        assert_eq!(monitor.observe(start + Duration::from_secs(23), 13_000), None);
        for second in 24..33 {
            assert_eq!(monitor.observe(start + Duration::from_secs(second), 13_000), None);
        }
        assert_eq!(monitor.observe(start + Duration::from_secs(33), 13_000), None);
    }

    #[test]
    fn bitrate_monitor_waits_for_a_full_window_after_delayed_first_frame() {
        let start = Instant::now();
        let mut monitor = BitrateMonitor::new(AdtsProfile::default(), start);
        assert_eq!(monitor.observe(start + Duration::from_secs(30), 1), None);
        for second in 31..40 {
            assert_eq!(monitor.observe(start + Duration::from_secs(second), 1), None);
        }
        assert_eq!(
            monitor.observe(start + Duration::from_secs(40), 1),
            Some((true, 8))
        );
    }

    #[tokio::test]
    async fn tcp_reassembles_fragmented_frames_and_accepts_reconnects() {
        use tokio::{io::AsyncWriteExt, net::{TcpSocket, TcpStream}};
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let profile = SourceMediaProfile::ZephyrConnectTcp {
            interface_id: "test".to_owned(),
            bind_address: address.ip(),
            port: address.port(),
            allowed_source_address: address.ip(),
            adts: AdtsProfile::default(),
            interleaved_gpio: None,
        };
        let (receiver, mut audio, _gpio) = ZephyrReceiver::channels(Uuid::new_v4(), profile);
        let (stop, shutdown) = tokio::sync::watch::channel(false);
        let task = tokio::spawn(receiver.run_with_tcp_listener(listener, shutdown));
        let frame = build_zephyr_adts_payload(1);
        let unexpected = TcpSocket::new_v4().unwrap();
        unexpected.bind("127.0.0.2:0".parse().unwrap()).unwrap();
        let mut unexpected = unexpected.connect(address).await.unwrap();
        unexpected.write_all(&frame).await.unwrap();
        drop(unexpected);
        let mut first = TcpStream::connect(address).await.unwrap();
        first.write_all(&frame[..3]).await.unwrap();
        first.write_all(&frame[3..]).await.unwrap();
        assert_eq!(tokio::time::timeout(Duration::from_secs(2), audio.recv()).await.unwrap().unwrap(), frame);
        first.shutdown().await.unwrap();
        drop(first);
        let mut second = TcpStream::connect(address).await.unwrap();
        second.write_all(&frame).await.unwrap();
        assert_eq!(tokio::time::timeout(Duration::from_secs(2), audio.recv()).await.unwrap().unwrap(), frame);
        stop.send(true).unwrap();
        let statistics = tokio::time::timeout(Duration::from_secs(2), task).await.unwrap().unwrap().unwrap();
        assert_eq!(statistics.adts_frames, 2);
        assert_eq!(statistics.rejected_sender, 1);
    }

    #[tokio::test]
    async fn tcp_queue_overflow_marks_recovery_after_reconnect() {
        use tokio::{io::{AsyncReadExt, AsyncWriteExt}, net::TcpStream};
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let profile = SourceMediaProfile::ZephyrConnectTcp {
            interface_id: "test".to_owned(),
            bind_address: address.ip(),
            port: address.port(),
            allowed_source_address: address.ip(),
            adts: AdtsProfile::default(),
            interleaved_gpio: None,
        };
        let (receiver, mut audio, _gpio) =
            ZephyrReceiver::channels_with_discontinuities(Uuid::new_v4(), profile);
        let (stop, shutdown) = tokio::sync::watch::channel(false);
        let task = tokio::spawn(receiver.run_with_tcp_listener(listener, shutdown));
        let frame = build_zephyr_adts_payload(1);
        let mut first = TcpStream::connect(address).await.unwrap();
        first.write_all(&frame.repeat(ZEPHYR_AUDIO_QUEUE + 1)).await.unwrap();
        first.shutdown().await.unwrap();
        let mut byte = [0u8; 1];
        assert_eq!(
            tokio::time::timeout(Duration::from_secs(2), first.read(&mut byte))
                .await.unwrap().unwrap(),
            0
        );
        assert_eq!(audio.len(), ZEPHYR_AUDIO_QUEUE);
        assert!(!audio.recv().await.unwrap().discontinuity);

        let mut second = TcpStream::connect(address).await.unwrap();
        second.write_all(&frame).await.unwrap();
        second.shutdown().await.unwrap();
        assert_eq!(
            tokio::time::timeout(Duration::from_secs(2), second.read(&mut byte))
                .await.unwrap().unwrap(),
            0
        );
        for _ in 0..ZEPHYR_AUDIO_QUEUE - 1 {
            assert!(!audio.recv().await.unwrap().discontinuity);
        }
        let recovered = audio.recv().await.unwrap();
        assert_eq!(recovered.data, frame);
        assert!(recovered.discontinuity);
        stop.send(true).unwrap();
        let statistics = tokio::time::timeout(Duration::from_secs(2), task)
            .await.unwrap().unwrap().unwrap();
        assert_eq!(statistics.audio_frames_dropped, 1);
    }

    #[tokio::test]
    async fn tcp_explicit_control_mode_preserves_audio_across_fragmented_control_records() {
        use tokio::{io::AsyncWriteExt, net::TcpStream};
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let profile = SourceMediaProfile::ZephyrConnectTcp {
            interface_id: "test".to_owned(), bind_address: address.ip(), port: address.port(),
            allowed_source_address: address.ip(), adts: AdtsProfile::default(),
            interleaved_gpio: Some(arc_domain::ZephyrTcpControlProfile { payload_type: 99, ssrc: 0x06c4e420 }),
        };
        let (receiver, mut audio, mut gpio) = ZephyrReceiver::channels(Uuid::new_v4(), profile);
        let (stop, shutdown) = tokio::sync::watch::channel(false);
        let task = tokio::spawn(receiver.run_with_tcp_listener(listener, shutdown));
        let control = rtp_packet(99, 0x06c4e420, 1, 123, &[0x19, 0, 0, 0, 1, 0, 0x34, 0x12, 0xbe, 5, 0, 0, 0xff]);
        let ancillary = rtp_packet(99, 0x06c4e420, 2, 123, &[0x1b, 0, 0, 0, 1, 0x20, 0x34, 0x12, 0x63, 6, 0, 0, 0xff, 0, 1]);
        let frame = build_zephyr_adts_payload(1);
        let mut sender = TcpStream::connect(address).await.unwrap();
        for chunk in [control.clone(), ancillary.clone()].concat().chunks(3) {
            sender.write_all(chunk).await.unwrap();
            tokio::time::sleep(Duration::from_millis(2)).await;
        }
        sender.write_all(&[frame.clone(), control, frame.clone(), ancillary, frame.clone()].concat()).await.unwrap();
        for _ in 0..3 {
            assert_eq!(tokio::time::timeout(Duration::from_secs(2), audio.recv()).await.unwrap().unwrap(), frame);
        }
        assert!(matches!(gpio.try_recv(), Err(mpsc::error::TryRecvError::Empty)));
        stop.send(true).unwrap();
        assert_eq!(task.await.unwrap().unwrap().adts_frames, 3);
    }

    #[tokio::test]
    async fn tcp_control_records_require_opt_in_and_matching_fixed_envelopes() {
        use tokio::{io::AsyncWriteExt, net::TcpStream};
        let valid = rtp_packet(99, 0x06c4e420, 1, 123, &[0x19, 0, 0, 0, 1, 0, 0x34, 0x12, 0xbe, 5, 0, 0, 0xff]);
        let mut wrong_ssrc = valid.clone();
        wrong_ssrc[8] ^= 1;
        let mut wrong_type = valid.clone();
        wrong_type[1] = 96;
        let mut wrong_signature = valid.clone();
        wrong_signature[12] = 0x17;
        let mut extension = valid.clone();
        extension[0] = 0x90;
        for (enabled, packet) in [(false, valid), (true, wrong_ssrc), (true, wrong_type), (true, wrong_signature), (true, extension)] {
            let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let address = listener.local_addr().unwrap();
            let profile = SourceMediaProfile::ZephyrConnectTcp {
                interface_id: "test".to_owned(), bind_address: address.ip(), port: address.port(),
                allowed_source_address: address.ip(), adts: AdtsProfile::default(),
                interleaved_gpio: enabled.then_some(arc_domain::ZephyrTcpControlProfile { payload_type: 99, ssrc: 0x06c4e420 }),
            };
            let (receiver, _audio, _gpio) = ZephyrReceiver::channels(Uuid::new_v4(), profile);
            let (_stop, shutdown) = tokio::sync::watch::channel(false);
            let task = tokio::spawn(receiver.run_with_tcp_listener(listener, shutdown));
            let mut sender = TcpStream::connect(address).await.unwrap();
            sender.write_all(&packet).await.unwrap();
            let error = tokio::time::timeout(Duration::from_secs(2), task).await.unwrap().unwrap().unwrap_err();
            assert_eq!(error.code, "invalid_adts_frame");
        }
    }

    #[tokio::test]
    async fn tcp_rejects_non_adts_streams() {
        use tokio::{io::AsyncWriteExt, net::TcpStream};
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let profile = SourceMediaProfile::ZephyrConnectTcp {
            interface_id: "test".to_owned(),
            bind_address: address.ip(),
            port: address.port(),
            allowed_source_address: address.ip(),
            adts: AdtsProfile::default(),
            interleaved_gpio: None,
        };
        let (receiver, _audio, _gpio) = ZephyrReceiver::channels(Uuid::new_v4(), profile);
        let (_stop, shutdown) = tokio::sync::watch::channel(false);
        let task = tokio::spawn(receiver.run_with_tcp_listener(listener, shutdown));
        let mut sender = TcpStream::connect(address).await.unwrap();
        sender.write_all(b"not an ADTS stream").await.unwrap();
        let error = tokio::time::timeout(Duration::from_secs(2), task).await.unwrap().unwrap().unwrap_err();
        assert_eq!(error.code, "invalid_adts_frame");
    }

    fn rtp_packet(pt: u8, ssrc: u32, sequence: u16, timestamp: u32, payload: &[u8]) -> Vec<u8> {
        let mut packet = Vec::with_capacity(12 + payload.len());
        packet.push(0x80);
        packet.push(pt);
        packet.extend_from_slice(&sequence.to_be_bytes());
        packet.extend_from_slice(&timestamp.to_be_bytes());
        packet.extend_from_slice(&ssrc.to_be_bytes());
        packet.extend_from_slice(payload);
        packet
    }

    #[test]
    fn relearning_requires_stable_valid_audio_and_rejects_competing_streams() {
        let current = ZephyrStreamIdentity {
            source_port: 1000,
            audio_ssrc: 1,
            gpio_ssrc: 2,
        };
        let frame = [0xff, 0xf1, 0x4c, 0x80, 0x01, 0x3f, 0xfc, 1, 2];
        let started = Instant::now();
        let mut relearner = IdentityRelearner::default();
        let mut send = |port, pt, ssrc, seq, payload: &[u8], now| {
            let packet = rtp_packet(pt, ssrc, seq, 0, payload);
            let header = parse_rtp(&packet).unwrap();
            relearner.observe(port, &header, &packet, now, &current)
        };
        assert!(send(2000, 99, 3, 1, &frame, started).is_none());
        assert!(send(2000, 25, 4, 1, &[0; 13], started).is_none());
        assert!(send(2000, 25, 4, 2, &[0; 13], started + Duration::from_secs(5)).is_none());
        assert!(send(2000, 99, 3, 2, &frame, started + Duration::from_secs(5)).is_none());
        assert_eq!(
            send(2000, 99, 3, 3, &frame, started + Duration::from_secs(10)),
            Some(ZephyrStreamIdentity { source_port: 2000, audio_ssrc: 3, gpio_ssrc: 4 })
        );

        assert!(send(2000, 99, 3, 4, &frame, started + Duration::from_secs(11)).is_none());
        assert!(send(1000, 99, 1, 1, &frame, started + Duration::from_secs(12)).is_none());
        assert!(send(2000, 99, 3, 5, &frame, started + Duration::from_secs(21)).is_none());
    }

    #[test]
    fn relearning_can_recover_audio_without_gpio_and_relearn_gpio_independently() {
        let current = ZephyrStreamIdentity {
            source_port: 1000,
            audio_ssrc: 1,
            gpio_ssrc: 2,
        };
        let frame = [0xff, 0xf1, 0x4c, 0x80, 0x01, 0x3f, 0xfc, 1, 2];
        let started = Instant::now();
        let mut relearner = IdentityRelearner::default();
        let mut send = |port, pt, ssrc, seq, payload: &[u8], now| {
            let packet = rtp_packet(pt, ssrc, seq, 0, payload);
            relearner.observe(port, &parse_rtp(&packet).unwrap(), &packet, now, &current)
        };
        assert!(send(2000, 99, 3, 1, &frame, started).is_none());
        assert!(send(2000, 99, 3, 2, &frame, started + Duration::from_secs(5)).is_none());
        assert_eq!(
            send(2000, 99, 3, 3, &frame, started + Duration::from_secs(10)),
            Some(ZephyrStreamIdentity { source_port: 2000, audio_ssrc: 3, gpio_ssrc: 2 })
        );

        assert!(send(1000, 25, 4, 1, &[0; 13], started + Duration::from_secs(11)).is_none());
        assert!(send(1000, 25, 4, 2, &[0; 13], started + Duration::from_secs(12)).is_none());
        assert!(send(1000, 99, 1, 1, &frame, started + Duration::from_secs(12)).is_none());
        assert!(send(1000, 99, 1, 2, &frame, started + Duration::from_secs(15)).is_none());
        assert_eq!(
            send(1000, 99, 1, 3, &frame, started + Duration::from_secs(21)),
            Some(ZephyrStreamIdentity { source_port: 1000, audio_ssrc: 1, gpio_ssrc: 4 })
        );
    }

    #[test]
    fn relearning_ignores_gpio_from_an_unexpected_configured_group() {
        let current = ZephyrStreamIdentity { source_port: 1000, audio_ssrc: 1, gpio_ssrc: 2 };
        let mut gpio_profile = ZephyrGpioProfile::default();
        gpio_profile.group_field_offset = Some(7);
        gpio_profile.expected_provider_fields[6] = Some(1);
        let mut relearner = IdentityRelearner { gpio_profile, ..IdentityRelearner::default() };
        let frame = [0xff, 0xf1, 0x4c, 0x80, 0x01, 0x3f, 0xfc, 1, 2];
        let started = Instant::now();
        let mut send = |pt, ssrc, seq, payload: &[u8], elapsed| {
            let packet = rtp_packet(pt, ssrc, seq, 0, payload);
            relearner.observe(2000, &parse_rtp(&packet).unwrap(), &packet, started + Duration::from_secs(elapsed), &current)
        };
        assert!(send(99, 3, 1, &frame, 0).is_none());
        assert!(send(25, 4, 1, &build_zephyr_gpio_payload(2, 1, 0x1f), 1).is_none());
        assert!(send(25, 4, 2, &build_zephyr_gpio_payload(2, 2, 0x1f), 2).is_none());
        assert!(send(99, 3, 2, &frame, 5).is_none());
        assert_eq!(
            send(99, 3, 3, &frame, 10),
            Some(ZephyrStreamIdentity { source_port: 2000, audio_ssrc: 3, gpio_ssrc: 2 })
        );
    }

    #[tokio::test]
    async fn receiver_demultiplexes_shared_payload_type_by_confirmed_ssrc() {
        let socket = UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let address = socket.local_addr().unwrap();
        let sender = UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let profile = SourceMediaProfile::ZephyrConnectRtp {
            interface_id: "test".to_owned(), bind_address: address.ip(), port: address.port(),
            allowed_source_address: address.ip(), allowed_source_port: sender.local_addr().unwrap().port(),
            audio_payload_type: 99, gpio_payload_type: 99, audio_ssrc: 1, gpio_ssrc: 2,
            auto_relearn_identity: true, audio_buffer_ms: 500,
            adts: AdtsProfile::default(), gpio: ZephyrGpioProfile::default(),
        };
        let source_id = Uuid::new_v4();
        let (receiver, mut audio, mut gpio) = ZephyrReceiver::channels(source_id, profile);
        let (monitor_tx, monitor) = watch::channel(GpioMonitorSnapshot {
            source_id, source_revision: 1, instance_id: Uuid::new_v4(),
            state: GpioMonitorState::Awaiting, logical_mask: None, last_received_at: None,
            recent_events: Vec::new(), history_dropped: 0, last_packet_fields: None,
            software_outputs: None,
        });
        let (stop, shutdown) = watch::channel(false);
        let task = tokio::spawn(receiver.with_gpio_monitor(monitor_tx).run_with_socket(socket, shutdown));
        let frame = build_zephyr_adts_payload(1);
        for packet in [
            rtp_packet(99, 2, 1, 0, &build_zephyr_gpio_payload(12, 0, 0x1f)),
            rtp_packet(99, 1, 1, 0, &frame),
            rtp_packet(99, 2, 2, 0, &[0; 15]),
            rtp_packet(99, 2, 3, 0, &build_zephyr_gpio_payload(12, 0, 0x1e)),
            rtp_packet(99, 2, 4, 0, &[0x1b, 0, 0, 0, 1, 0x20, 0x34, 0x12, 0x63, 6, 0, 0, 0xff, 0, 1]),
            rtp_packet(99, 1, 2, 1024, &frame),
        ] {
            sender.send_to(&packet, address).await.unwrap();
        }
        assert_eq!(tokio::time::timeout(Duration::from_secs(2), audio.recv()).await.unwrap().unwrap(), frame);
        let event = tokio::time::timeout(Duration::from_secs(2), gpio.recv()).await.unwrap().unwrap();
        assert_eq!(event.logical_state, Some(true));
        assert_eq!(event.attributes["pin"], 0);
        assert_eq!(tokio::time::timeout(Duration::from_secs(2), audio.recv()).await.unwrap().unwrap(), frame);
        assert_eq!(monitor.borrow().state, GpioMonitorState::Healthy);
        assert_eq!(monitor.borrow().last_packet_fields.as_ref().unwrap().field0, 0x19);
        stop.send(true).unwrap();
        let statistics = task.await.unwrap().unwrap();
        assert_eq!(statistics.audio_packets, 2);
        assert_eq!(statistics.gpio_packets, 2);
        assert_eq!(statistics.gpio_transitions, 1);
        assert_eq!(statistics.rejected_rtp, 1);
    }

    #[tokio::test]
    async fn receiver_relearns_sender_and_rebaselines_gpio() {
        let socket = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
        let address = socket.local_addr().unwrap();
        let old_sender = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
        let new_sender = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
        let wrong_sender = UdpSocket::bind((Ipv4Addr::new(127, 0, 0, 2), 0)).await.unwrap();
        let profile = SourceMediaProfile::ZephyrConnectRtp {
            interface_id: "test".to_owned(),
            bind_address: IpAddr::V4(Ipv4Addr::LOCALHOST),
            port: address.port(),
            allowed_source_address: IpAddr::V4(Ipv4Addr::LOCALHOST),
            allowed_source_port: old_sender.local_addr().unwrap().port(),
            audio_payload_type: 99,
            gpio_payload_type: 25,
            audio_ssrc: 1,
            gpio_ssrc: 2,
            auto_relearn_identity: true,
            audio_buffer_ms: 500,
            adts: AdtsProfile::default(),
            gpio: ZephyrGpioProfile::default(),
        };
        let source_id = Uuid::new_v4();
        let (receiver, mut audio, mut gpio) = ZephyrReceiver::channels_with_discontinuities(source_id, profile);
        let epoch = receiver.gpio_epoch();
        let (monitor_tx, monitor) = watch::channel(GpioMonitorSnapshot {
            source_id, source_revision: 1, instance_id: Uuid::new_v4(),
            state: GpioMonitorState::Awaiting, logical_mask: None, last_received_at: None,
            recent_events: Vec::new(), history_dropped: 0, last_packet_fields: None,
            software_outputs: Some(arc_application::SoftwareGpioSnapshot {
                mapping: [Some(0), None, None, None, None], states: [None; 5],
                recent_actions: Vec::new(), history_dropped: 0,
            }),
        });
        let (stop, shutdown) = tokio::sync::watch::channel(false);
        let task = tokio::spawn(receiver.with_gpio_monitor(monitor_tx.clone()).run_with_socket(socket, shutdown));
        let frame = [0xff, 0xf1, 0x4c, 0x80, 0x01, 0x3f, 0xfc, 1, 2];
        let idle = build_zephyr_gpio_payload(12, 0, 0x1f);
        let active = build_zephyr_gpio_payload(12, 0, 0x1e);
        old_sender.send_to(&rtp_packet(25, 2, 1, 0, &idle), address).await.unwrap();
        old_sender.send_to(&rtp_packet(99, 1, 1, 0, &frame), address).await.unwrap();
        assert!(!tokio::time::timeout(Duration::from_secs(1), audio.recv()).await.unwrap().unwrap().discontinuity);
        old_sender.send_to(&rtp_packet(25, 2, 2, 0, &active), address).await.unwrap();
        let old_event = tokio::time::timeout(Duration::from_secs(1), gpio.recv()).await.unwrap().unwrap();
        monitor_tx.send_modify(|snapshot| {
            super::super::apply_software_gpio_event(snapshot.software_outputs.as_mut().unwrap(), &old_event, epoch.load(Ordering::SeqCst)).unwrap();
        });
        assert_eq!(monitor.borrow().software_outputs.as_ref().unwrap().states[0], Some(true));
        for sequence in 1..=2 {
            wrong_sender.send_to(&rtp_packet(99, 9, sequence, 0, &frame), address).await.unwrap();
            wrong_sender.send_to(&rtp_packet(25, 10, sequence, 0, &active), address).await.unwrap();
        }
        new_sender.send_to(&rtp_packet(25, 4, 1, 0, &active), address).await.unwrap();
        new_sender.send_to(&rtp_packet(25, 4, 2, 0, &active), address).await.unwrap();
        for sequence in 1..=2 {
            new_sender.send_to(&rtp_packet(99, 3, sequence, 0, &frame), address).await.unwrap();
        }
        tokio::time::sleep(IDENTITY_OBSERVATION_DURATION + Duration::from_millis(100)).await;
        new_sender.send_to(&rtp_packet(99, 3, 3, 0, &frame), address).await.unwrap();
        assert!(tokio::time::timeout(Duration::from_secs(1), audio.recv()).await.unwrap().unwrap().discontinuity);
        assert_eq!(monitor.borrow().software_outputs.as_ref().unwrap().states, [None; 5]);
        monitor_tx.send_modify(|snapshot| {
            super::super::apply_software_gpio_event(snapshot.software_outputs.as_mut().unwrap(), &old_event, epoch.load(Ordering::SeqCst)).unwrap();
        });
        assert_eq!(monitor.borrow().software_outputs.as_ref().unwrap().states, [None; 5]);
        new_sender.send_to(&rtp_packet(25, 4, 3, 0, &active), address).await.unwrap();
        assert!(tokio::time::timeout(Duration::from_millis(50), gpio.recv()).await.is_err());
        new_sender.send_to(&rtp_packet(25, 4, 4, 0, &idle), address).await.unwrap();
        let event = tokio::time::timeout(Duration::from_secs(1), gpio.recv()).await.unwrap().unwrap();
        assert_eq!(event.logical_state, Some(false));
        assert!(event.attributes["observedPulseDurationMs"].is_null());
        stop.send(true).unwrap();
        task.await.unwrap().unwrap();
    }

    #[tokio::test]
    async fn receives_audio_and_gpio_from_exact_sender() {
        let socket = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
        let receive_port = socket.local_addr().unwrap().port();

        let sender = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
        let sender_port = sender.local_addr().unwrap().port();
        let profile = SourceMediaProfile::ZephyrConnectRtp {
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
            adts: AdtsProfile::default(),
            gpio: ZephyrGpioProfile::default(),
        };
        let (receiver, mut audio_rx, mut gpio_rx) =
            ZephyrReceiver::channels(Uuid::new_v4(), profile);
        let (shutdown_tx, shutdown_rx) = tokio::sync::watch::channel(false);
        let task = tokio::spawn(receiver.run_with_socket(socket, shutdown_rx));

        let idle = [0x19, 0, 0, 0, 1, 0, 0, 0x34, 0x7d, 4, 0, 0, 0x1f];
        let gpio = rtp_packet(25, 0x00547420, 100, 240640, &idle);
        sender
            .send_to(&gpio, SocketAddrV4::new(Ipv4Addr::LOCALHOST, receive_port))
            .await
            .unwrap();

        let adts = [0xff, 0xf1, 0x4c, 0x80, 0x04, 0x00, 0xfc];
        let mut payload = adts.to_vec();
        payload.extend_from_slice(&[0u8; 25]);
        let audio = rtp_packet(99, 0x00518c3b, 200, 1024, &payload);
        sender
            .send_to(&audio, SocketAddrV4::new(Ipv4Addr::LOCALHOST, receive_port))
            .await
            .unwrap();

        let frame = tokio::time::timeout(std::time::Duration::from_secs(2), audio_rx.recv())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(frame, payload);
        assert!(gpio_rx.try_recv().is_err());

        for (sequence, fragment) in [(201, &payload[..6]), (202, &payload[6..])] {
            let packet = rtp_packet(99, 0x00518c3b, sequence, 2048, fragment);
            sender
                .send_to(
                    &packet,
                    SocketAddrV4::new(Ipv4Addr::LOCALHOST, receive_port),
                )
                .await
                .unwrap();
        }
        let frame = tokio::time::timeout(std::time::Duration::from_secs(2), audio_rx.recv())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(frame, payload);

        let partial = rtp_packet(99, 0x00518c3b, 203, 3072, &payload[..7]);
        sender
            .send_to(
                &partial,
                SocketAddrV4::new(Ipv4Addr::LOCALHOST, receive_port),
            )
            .await
            .unwrap();
        let mut active = idle;
        active[12] = 0x1e;
        for sequence in [100, 101] {
            let packet = rtp_packet(25, 0x00547420, sequence, 241664, &active);
            sender
                .send_to(
                    &packet,
                    SocketAddrV4::new(Ipv4Addr::LOCALHOST, receive_port),
                )
                .await
                .unwrap();
        }
        let event = tokio::time::timeout(Duration::from_secs(2), gpio_rx.recv())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(event.logical_state, Some(true));
        assert_eq!(event.attributes["rtpSequence"], 101);
        assert!(gpio_rx.try_recv().is_err());

        tokio::time::sleep(ADTS_REASSEMBLY_TIMEOUT + Duration::from_millis(100)).await;
        let tail = rtp_packet(99, 0x00518c3b, 1, 3072, &payload[7..]);
        sender
            .send_to(&tail, SocketAddrV4::new(Ipv4Addr::LOCALHOST, receive_port))
            .await
            .unwrap();
        let mut next_payload = payload.clone();
        next_payload[7] = 3;
        let next = rtp_packet(99, 0x00518c3b, 2, 4096, &next_payload);
        sender
            .send_to(&next, SocketAddrV4::new(Ipv4Addr::LOCALHOST, receive_port))
            .await
            .unwrap();
        let frame = tokio::time::timeout(Duration::from_secs(2), audio_rx.recv())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(frame, next_payload);
        assert!(audio_rx.try_recv().is_err());

        shutdown_tx.send(true).unwrap();
        let statistics = task.await.unwrap().unwrap();
        assert_eq!(statistics.audio_packets, 6);
        assert_eq!(statistics.gpio_packets, 2);
        assert_eq!(statistics.adts_frames, 3);
        assert_eq!(statistics.gpio_transitions, 1);
        assert_eq!(statistics.rejected_sender, 0);
    }

    #[tokio::test]
    async fn full_audio_queue_drops_frames_without_blocking_gpio_and_recovers() {
        let socket = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
        let receive_port = socket.local_addr().unwrap().port();
        let sender = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
        let profile = SourceMediaProfile::ZephyrConnectRtp {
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
            adts: AdtsProfile::default(),
            gpio: ZephyrGpioProfile::default(),
        };
        let (receiver, mut audio_rx, mut gpio_rx) =
            ZephyrReceiver::channels_with_discontinuities(Uuid::new_v4(), profile);
        let (shutdown_tx, shutdown_rx) = tokio::sync::watch::channel(false);
        let task = tokio::spawn(receiver.run_with_socket(socket, shutdown_rx));
        let frame = [0xff, 0xf1, 0x4c, 0x80, 0x01, 0x3f, 0xfc, 1, 2];
        let payload = frame.repeat(100);
        for sequence in 0..3 {
            let packet = rtp_packet(99, 0x00518c3b, sequence, 0, &payload);
            sender
                .send_to(&packet, (Ipv4Addr::LOCALHOST, receive_port))
                .await
                .unwrap();
        }
        let idle = build_zephyr_gpio_payload(12, 0, 0x1f);
        let active = build_zephyr_gpio_payload(12, 1, 0x1e);
        for (sequence, gpio) in [(100, idle), (101, active)] {
            sender
                .send_to(
                    &rtp_packet(25, 0x00547420, sequence, 0, &gpio),
                    (Ipv4Addr::LOCALHOST, receive_port),
                )
                .await
                .unwrap();
        }
        let event = tokio::time::timeout(Duration::from_secs(2), gpio_rx.recv())
            .await
            .expect("GPIO is not blocked by a full audio queue")
            .unwrap();
        assert_eq!(event.logical_state, Some(true));
        assert_eq!(audio_rx.len(), ZEPHYR_AUDIO_QUEUE);
        let first = audio_rx.recv().await.unwrap();
        assert_eq!(first.data, frame);
        assert!(!first.discontinuity);

        let recovered_frame = [0xff, 0xf1, 0x4c, 0x80, 0x01, 0x3f, 0xfc, 3, 4];
        sender
            .send_to(
                &rtp_packet(99, 0x00518c3b, 3, 0, &recovered_frame),
                (Ipv4Addr::LOCALHOST, receive_port),
            )
            .await
            .unwrap();
        sender
            .send_to(
                &rtp_packet(25, 0x00547420, 102, 0, &idle),
                (Ipv4Addr::LOCALHOST, receive_port),
            )
            .await
            .unwrap();
        let event = tokio::time::timeout(Duration::from_secs(2), gpio_rx.recv())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(event.logical_state, Some(false));
        for _ in 0..ZEPHYR_AUDIO_QUEUE - 1 {
            let queued = audio_rx.recv().await.unwrap();
            assert_eq!(queued.data, frame);
            assert!(!queued.discontinuity);
        }
        let recovered = audio_rx.recv().await.unwrap();
        assert_eq!(recovered.data, recovered_frame);
        assert!(recovered.discontinuity);
        shutdown_tx.send(true).unwrap();
        let statistics = tokio::time::timeout(Duration::from_secs(2), task)
            .await
            .expect("receiver stops")
            .unwrap()
            .unwrap();
        assert_eq!(statistics.adts_frames, 257);
        assert_eq!(statistics.audio_frames_dropped, 44);
        assert_eq!(statistics.gpio_transitions, 2);
        UdpSocket::bind((Ipv4Addr::LOCALHOST, receive_port))
            .await
            .unwrap();
    }

    #[tokio::test]
    async fn disconnected_audio_consumer_still_fails_receiver() {
        let socket = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
        let receive_port = socket.local_addr().unwrap().port();
        let sender = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
        let profile = SourceMediaProfile::ZephyrConnectRtp {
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
            adts: AdtsProfile::default(),
            gpio: ZephyrGpioProfile::default(),
        };
        let (receiver, audio_rx, _gpio_rx) = ZephyrReceiver::channels(Uuid::new_v4(), profile);
        drop(audio_rx);
        let (_shutdown_tx, shutdown_rx) = tokio::sync::watch::channel(false);
        let task = tokio::spawn(receiver.run_with_socket(socket, shutdown_rx));
        sender
            .send_to(
                &rtp_packet(99, 0x00518c3b, 1, 0, &build_zephyr_adts_payload(1)),
                (Ipv4Addr::LOCALHOST, receive_port),
            )
            .await
            .unwrap();
        let error = tokio::time::timeout(Duration::from_secs(2), task)
            .await
            .unwrap()
            .unwrap()
            .unwrap_err();
        assert_eq!(error.code, "zephyr_audio_closed");
    }

    #[tokio::test]
    async fn gpio_overflow_reports_discontinuity_without_blocking_audio() {
        let socket = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
        let address = socket.local_addr().unwrap();
        let sender = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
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
            adts: AdtsProfile::default(),
            gpio: ZephyrGpioProfile::default(),
        };
        let (receiver, mut audio, mut gpio) = ZephyrReceiver::channels(Uuid::new_v4(), profile);
        let (stop, shutdown) = tokio::sync::watch::channel(false);
        let task = tokio::spawn(receiver.run_with_socket(socket, shutdown));
        for sequence in 0..=63u16 {
            let mask = if sequence % 2 == 0 { 0x1f } else { 0x1e };
            let payload = build_zephyr_gpio_payload(0x34, sequence, mask);
            sender.send_to(&rtp_packet(25, 2, sequence, 0, &payload), address).await.unwrap();
        }
        let payload = build_zephyr_gpio_payload(0x34, 64, 0x1d);
        sender.send_to(&rtp_packet(25, 2, 64, 0, &payload), address).await.unwrap();
        let frame = build_zephyr_adts_payload(1);
        sender.send_to(&rtp_packet(99, 1, 1, 0, &frame), address).await.unwrap();
        assert_eq!(tokio::time::timeout(Duration::from_secs(2), audio.recv()).await.unwrap().unwrap(), frame);
        for _ in 0..63 {
            assert_eq!(gpio.recv().await.unwrap().event_type, "zephyr_gpio_transition");
        }
        let fault = tokio::time::timeout(Duration::from_secs(2), gpio.recv()).await.unwrap().unwrap();
        assert_eq!(fault.event_type, "zephyr_gpio_discontinuity");
        assert_eq!(fault.logical_state, None);
        assert_eq!(fault.attributes["reason"], "queue_overflow");
        let payload = build_zephyr_gpio_payload(0x34, 65, 0x1f);
        sender.send_to(&rtp_packet(25, 2, 65, 0, &payload), address).await.unwrap();
        sender.send_to(&rtp_packet(99, 1, 2, 0, &frame), address).await.unwrap();
        assert_eq!(tokio::time::timeout(Duration::from_secs(2), audio.recv()).await.unwrap().unwrap(), frame);
        assert!(gpio.try_recv().is_err());
        stop.send(true).unwrap();
        let stats = task.await.unwrap().unwrap();
        assert_eq!(stats.gpio_transitions, 63);
        assert_eq!(stats.gpio_transitions_dropped, 2);
    }

    #[tokio::test]
    async fn disabled_gpio_executor_preserves_audio_and_ignores_transitions() {
        let socket = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
        let address = socket.local_addr().unwrap();
        let sender = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
        let profile = SourceMediaProfile::ZephyrConnectRtp {
            interface_id: "test".to_owned(), bind_address: address.ip(), port: address.port(),
            allowed_source_address: address.ip(), allowed_source_port: sender.local_addr().unwrap().port(),
            audio_payload_type: 99, gpio_payload_type: 25, audio_ssrc: 1, gpio_ssrc: 2,
            auto_relearn_identity: false, audio_buffer_ms: 500, adts: AdtsProfile::default(),
            gpio: ZephyrGpioProfile::default(),
        };
        let (receiver, mut audio, mut gpio) = ZephyrReceiver::channels(Uuid::new_v4(), profile);
        let disabled = receiver.gpio_executor_disabled();
        disabled.store(true, Ordering::SeqCst);
        let (stop, shutdown) = watch::channel(false);
        let task = tokio::spawn(receiver.run_with_socket(socket, shutdown));
        for (sequence, mask) in [(1, 0x1f), (2, 0x1e)] {
            let payload = build_zephyr_gpio_payload(1, sequence, mask);
            sender.send_to(&rtp_packet(25, 2, sequence, 0, &payload), address).await.unwrap();
        }
        let frame = build_zephyr_adts_payload(1);
        sender.send_to(&rtp_packet(99, 1, 1, 0, &frame), address).await.unwrap();
        assert_eq!(tokio::time::timeout(Duration::from_secs(2), audio.recv()).await.unwrap().unwrap(), frame);
        assert!(gpio.try_recv().is_err());
        stop.send(true).unwrap();
        task.await.unwrap().unwrap();
    }

    #[tokio::test]
    async fn disconnected_gpio_consumer_does_not_stop_audio() {
        let socket = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
        let address = socket.local_addr().unwrap();
        let sender = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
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
            adts: AdtsProfile::default(),
            gpio: ZephyrGpioProfile::default(),
        };
        let (receiver, mut audio, gpio) = ZephyrReceiver::channels(Uuid::new_v4(), profile);
        drop(gpio);
        let (stop, shutdown) = tokio::sync::watch::channel(false);
        let task = tokio::spawn(receiver.run_with_socket(socket, shutdown));
        for (sequence, mask) in [(0, 0x1f), (1, 0x1e)] {
            let payload = build_zephyr_gpio_payload(0x34, sequence, mask);
            sender.send_to(&rtp_packet(25, 2, sequence, 0, &payload), address).await.unwrap();
        }
        let frame = build_zephyr_adts_payload(1);
        sender.send_to(&rtp_packet(99, 1, 1, 0, &frame), address).await.unwrap();
        assert_eq!(tokio::time::timeout(Duration::from_secs(2), audio.recv()).await.unwrap().unwrap(), frame);
        stop.send(true).unwrap();
        let stats = task.await.unwrap().unwrap();
        assert_eq!(stats.gpio_transitions_dropped, 1);
    }

    #[tokio::test]
    async fn stale_gpio_restarts_sequence_and_establishes_a_new_baseline() {
        let socket = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
        let receive_port = socket.local_addr().unwrap().port();
        let sender = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
        let profile = SourceMediaProfile::ZephyrConnectRtp {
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
            adts: AdtsProfile::default(),
            gpio: ZephyrGpioProfile {
                heartbeat_warning_ms: 50,
                heartbeat_stale_ms: 200,
                ..ZephyrGpioProfile::default()
            },
        };
        let (receiver, _audio_rx, mut gpio_rx) = ZephyrReceiver::channels(Uuid::new_v4(), profile);
        let (shutdown_tx, shutdown_rx) = tokio::sync::watch::channel(false);
        let task = tokio::spawn(receiver.run_with_socket(socket, shutdown_rx));
        let idle = [0x19, 0, 0, 0, 1, 0, 0, 0x34, 0x7d, 4, 0, 0, 0x1f];
        let mut active = idle;
        active[12] = 0x1e;
        for (sequence, payload) in [(100, &idle), (101, &active)] {
            let packet = rtp_packet(25, 0x00547420, sequence, 0, payload);
            sender
                .send_to(&packet, (Ipv4Addr::LOCALHOST, receive_port))
                .await
                .unwrap();
        }
        let first = tokio::time::timeout(Duration::from_secs(2), gpio_rx.recv())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(first.attributes["rtpSequence"], 101);
        let stale = tokio::time::timeout(Duration::from_secs(2), gpio_rx.recv())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(stale.event_type, "zephyr_gpio_discontinuity");
        assert_eq!(stale.logical_state, None);
        assert_eq!(stale.attributes["reason"], "heartbeat_stale");
        assert_eq!(stale.attributes["receivedGpio"], true);
        for (sequence, payload) in [(1, &idle), (2, &active)] {
            let packet = rtp_packet(25, 0x00547420, sequence, 0, payload);
            sender
                .send_to(&packet, (Ipv4Addr::LOCALHOST, receive_port))
                .await
                .unwrap();
        }
        let event = tokio::time::timeout(Duration::from_secs(2), gpio_rx.recv())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(event.attributes["rtpSequence"], 2);
        assert_eq!(event.logical_state, Some(true));
        shutdown_tx.send(true).unwrap();
        let statistics = task.await.unwrap().unwrap();
        assert_eq!(statistics.gpio_heartbeat_warnings, 1);
        assert_eq!(statistics.gpio_heartbeat_stale, 1);
    }

    #[tokio::test]
    async fn missing_gpio_becomes_unknown_while_audio_continues() {
        let socket = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
        let address = socket.local_addr().unwrap();
        let sender = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
        let profile = SourceMediaProfile::ZephyrConnectRtp {
            interface_id: "test".to_owned(),
            bind_address: IpAddr::V4(Ipv4Addr::LOCALHOST),
            port: address.port(),
            allowed_source_address: IpAddr::V4(Ipv4Addr::LOCALHOST),
            allowed_source_port: sender.local_addr().unwrap().port(),
            audio_payload_type: 99,
            gpio_payload_type: 25,
            audio_ssrc: 1,
            gpio_ssrc: 2,
            auto_relearn_identity: false,
            audio_buffer_ms: 500,
            adts: AdtsProfile::default(),
            gpio: ZephyrGpioProfile {
                heartbeat_warning_ms: 30,
                heartbeat_stale_ms: 100,
                ..ZephyrGpioProfile::default()
            },
        };
        let (receiver, mut audio, mut gpio) = ZephyrReceiver::channels(Uuid::new_v4(), profile);
        let (stop, shutdown) = tokio::sync::watch::channel(false);
        let task = tokio::spawn(receiver.run_with_socket(socket, shutdown));
        let frame = build_zephyr_adts_payload(1);
        sender.send_to(&rtp_packet(99, 1, 1, 0, &frame), address).await.unwrap();
        assert_eq!(tokio::time::timeout(Duration::from_secs(1), audio.recv()).await.unwrap().unwrap(), frame);
        let event = tokio::time::timeout(Duration::from_secs(1), gpio.recv()).await.unwrap().unwrap();
        assert_eq!(event.event_type, "zephyr_gpio_discontinuity");
        assert_eq!(event.logical_state, None);
        assert_eq!(event.attributes["reason"], "heartbeat_stale");
        assert_eq!(event.attributes["receivedGpio"], false);
        sender.send_to(&rtp_packet(99, 1, 2, 1024, &frame), address).await.unwrap();
        assert_eq!(tokio::time::timeout(Duration::from_secs(1), audio.recv()).await.unwrap().unwrap(), frame);
        assert!(gpio.try_recv().is_err());
        stop.send(true).unwrap();
        let statistics = task.await.unwrap().unwrap();
        assert_eq!(statistics.gpio_heartbeat_warnings, 1);
        assert_eq!(statistics.gpio_heartbeat_stale, 1);
        assert_eq!(statistics.audio_packets, 2);
    }

    #[tokio::test]
    async fn stale_discontinuity_waits_for_full_queue_and_fails_gpio_closed() {
        let socket = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
        let address = socket.local_addr().unwrap();
        let sender = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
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
            adts: AdtsProfile::default(),
            gpio: ZephyrGpioProfile {
                heartbeat_warning_ms: 50,
                heartbeat_stale_ms: 150,
                ..ZephyrGpioProfile::default()
            },
        };
        let (receiver, mut audio, mut gpio) = ZephyrReceiver::channels(Uuid::new_v4(), profile);
        let (stop, shutdown) = tokio::sync::watch::channel(false);
        let task = tokio::spawn(receiver.run_with_socket(socket, shutdown));
        for sequence in 0..=64u16 {
            let mask = if sequence % 2 == 0 { 0x1f } else { 0x1e };
            let payload = build_zephyr_gpio_payload(1, sequence, mask);
            sender.send_to(&rtp_packet(25, 2, sequence, 0, &payload), address).await.unwrap();
        }
        let frame = build_zephyr_adts_payload(1);
        sender.send_to(&rtp_packet(99, 1, 1, 0, &frame), address).await.unwrap();
        assert_eq!(tokio::time::timeout(Duration::from_secs(2), audio.recv()).await.unwrap().unwrap(), frame);
        tokio::time::sleep(Duration::from_millis(250)).await;
        for _ in 0..ZEPHYR_GPIO_QUEUE {
            assert_eq!(gpio.recv().await.unwrap().event_type, "zephyr_gpio_transition");
        }
        let event = tokio::time::timeout(Duration::from_secs(1), gpio.recv()).await.unwrap().unwrap();
        assert_eq!(event.event_type, "zephyr_gpio_discontinuity");
        assert_eq!(event.attributes["reason"], "heartbeat_stale");
        let payload = build_zephyr_gpio_payload(1, 65, 0x1e);
        sender.send_to(&rtp_packet(25, 2, 65, 0, &payload), address).await.unwrap();
        sender.send_to(&rtp_packet(99, 1, 2, 0, &frame), address).await.unwrap();
        assert_eq!(tokio::time::timeout(Duration::from_secs(1), audio.recv()).await.unwrap().unwrap(), frame);
        assert!(gpio.try_recv().is_err());
        stop.send(true).unwrap();
        let statistics = task.await.unwrap().unwrap();
        assert_eq!(statistics.gpio_transitions, ZEPHYR_GPIO_QUEUE as u64);
        assert_eq!(statistics.gpio_heartbeat_stale, 1);
    }

    #[tokio::test]
    async fn simulator_sends_five_independent_channels_with_packet_impairments() {
        let mut channels = Vec::new();
        for index in 0..5u32 {
            let socket = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
            let destination = socket.local_addr().unwrap();
            let sender_socket = std::net::UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
            let sender = ZephyrSimulatorSender::new(
                sender_socket,
                ZephyrSimulatorSenderConfig {
                    destination,
                    audio_payload_type: 90 + index as u8,
                    gpio_payload_type: 20 + index as u8,
                    audio_ssrc: 1000 + index,
                    gpio_ssrc: 2000 + index,
                    gpio_group: index as u8,
                },
            )
            .unwrap();
            let profile = SourceMediaProfile::ZephyrConnectRtp {
                interface_id: "test".to_owned(),
                bind_address: IpAddr::V4(Ipv4Addr::LOCALHOST),
                port: destination.port(),
                allowed_source_address: sender.local_addr().unwrap().ip(),
                allowed_source_port: sender.local_addr().unwrap().port(),
                audio_payload_type: 90 + index as u8,
                gpio_payload_type: 20 + index as u8,
                audio_ssrc: 1000 + index,
                gpio_ssrc: 2000 + index,
                auto_relearn_identity: false,
                audio_buffer_ms: 500,
                adts: AdtsProfile::default(),
                gpio: ZephyrGpioProfile::default(),
            };
            let (receiver, audio_rx, gpio_rx) = ZephyrReceiver::channels(Uuid::new_v4(), profile);
            let (shutdown_tx, shutdown_rx) = tokio::sync::watch::channel(false);
            let task = tokio::spawn(receiver.run_with_socket(socket, shutdown_rx));
            channels.push((sender, audio_rx, gpio_rx, shutdown_tx, task));
        }

        let audio = build_zephyr_adts_payload(1);
        for (sender, _, _, _, _) in &channels {
            sender.send_gpio(100, 0, 0, 0xabcdff).unwrap();
            for sequence in [10, 10, 12, 11, 14] {
                sender
                    .send_audio(sequence, u32::from(sequence) * 1024, &audio)
                    .unwrap();
            }
            sender.send_raw(&[0; 11]).unwrap();
            sender.send_gpio(100, 1024, 1, 0xabcdfe).unwrap();
            sender.send_gpio(101, 2048, 2, 0xabcdfe).unwrap();
            sender.send_audio(15, 15 * 1024, &audio).unwrap();
        }

        for (_, mut audio_rx, mut gpio_rx, shutdown_tx, task) in channels {
            for _ in 0..4 {
                let frame = tokio::time::timeout(Duration::from_secs(2), audio_rx.recv())
                    .await
                    .unwrap()
                    .unwrap();
                assert_eq!(frame, audio);
            }
            let event = tokio::time::timeout(Duration::from_secs(2), gpio_rx.recv())
                .await
                .unwrap()
                .unwrap();
            assert_eq!(event.logical_state, Some(true));
            assert_eq!(event.attributes["rtpSequence"], 101);
            assert_eq!(event.attributes["rawMask"], 0xabcdfe);
            assert!(audio_rx.try_recv().is_err());
            assert!(gpio_rx.try_recv().is_err());

            shutdown_tx.send(true).unwrap();
            let statistics = task.await.unwrap().unwrap();
            assert_eq!(statistics.audio_packets, 4);
            assert_eq!(statistics.adts_frames, 4);
            assert_eq!(statistics.gpio_packets, 2);
            assert_eq!(statistics.gpio_transitions, 1);
            assert_eq!(statistics.rejected_rtp, 1);
        }
    }

    #[test]
    fn simulator_rejects_invalid_configuration_and_gpio_mask() {
        let config = ZephyrSimulatorSenderConfig {
            destination: SocketAddrV4::new(Ipv4Addr::LOCALHOST, 9150).into(),
            audio_payload_type: 99,
            gpio_payload_type: 25,
            audio_ssrc: 1,
            gpio_ssrc: 2,
            gpio_group: 0,
        };
        let socket = std::net::UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0)).unwrap();
        assert!(ZephyrSimulatorSender::new(socket, config.clone()).is_err());
        let socket = std::net::UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let sender = ZephyrSimulatorSender::new(socket, config).unwrap();
        assert_eq!(
            sender.send_gpio(1, 0, 0, 0x01000000).unwrap_err().code,
            "invalid_zephyr_simulator_mask"
        );
        assert_eq!(
            sender.send_raw(&vec![0; 65536]).unwrap_err().code,
            "zephyr_simulator_send_failed"
        );
    }

    #[test]
    fn malformed_datagram_is_classified() {
        assert_eq!(
            parse_rtp(&[0u8; 11]),
            Err(ZephyrParseError::DatagramTooShort)
        );
    }

    #[test]
    fn simulator_builds_five_channels_and_deterministic_packets() {
        let channels = (0..5)
            .map(|index| {
                ZephyrSimulatorChannel::for_index(
                    index,
                    0x00518c3b + u32::from(index),
                    0x00547420 + u32::from(index),
                )
                .unwrap()
            })
            .collect::<Vec<_>>();
        assert_eq!(
            channels
                .iter()
                .map(|channel| channel.port)
                .collect::<Vec<_>>(),
            vec![9150, 9151, 9152, 9153, 9154]
        );
        assert_ne!(channels[0].audio_ssrc, channels[1].audio_ssrc);

        let audio = build_zephyr_adts_payload(3);
        assert_eq!(scan_adts(&audio).len(), 3);
        let gpio = build_zephyr_gpio_payload(12, 0x1234, 0x1e);
        assert_eq!(gpio.len(), 13);
        assert_eq!(gpio[7], 12);
        assert_eq!(&gpio[10..13], &[0, 0, 0x1e]);
        assert_eq!(
            &build_zephyr_gpio_payload(12, 0, 0xabcdef)[10..13],
            &[0xab, 0xcd, 0xef]
        );

        let packet = build_zephyr_rtp_packet(99, 0x00518c3b, 34064, 1187896110, &audio);
        let header = parse_rtp(&packet).unwrap();
        assert_eq!(header.payload_type, 99);
        assert_eq!(header.ssrc, 0x00518c3b);
        assert_eq!(header.sequence, 34064);
    }

    #[test]
    fn simulator_plan_schedules_loss_duplicate_reorder_malformed_and_gap() {
        let plan = ZephyrSimulatorPlan::five_channel(
            2,
            vec![
                ZephyrImpairment::DropAudioEvery(2),
                ZephyrImpairment::DuplicateAudioEvery(2),
                ZephyrImpairment::ReorderAudioPairEvery(2),
                ZephyrImpairment::MalformedEvery(2),
                ZephyrImpairment::GpioHeartbeatGap(2),
            ],
        );
        let actions = plan.scheduled_actions();
        assert!(actions
            .iter()
            .any(|action| matches!(action, ZephyrScheduledAction::DropAudio { .. })));
        assert!(actions
            .iter()
            .any(|action| matches!(action, ZephyrScheduledAction::ReorderPair { .. })));
        assert!(actions
            .iter()
            .any(|action| matches!(action, ZephyrScheduledAction::Malformed { .. })));
        assert!(actions
            .iter()
            .any(|action| matches!(action, ZephyrScheduledAction::GpioHeartbeatGap { .. })));
        let duplicate_plan =
            ZephyrSimulatorPlan::five_channel(1, vec![ZephyrImpairment::DuplicateAudioEvery(1)]);
        assert!(duplicate_plan
            .scheduled_actions()
            .iter()
            .any(|action| { matches!(action, ZephyrScheduledAction::SendAudioDuplicate { .. }) }));
    }

    #[test]
    fn scheduled_action_summary_counts_actions() {
        let report = summarize_zephyr_scheduled_actions(
            20,
            vec![
                ZephyrImpairment::DropAudioEvery(7),
                ZephyrImpairment::DuplicateAudioEvery(11),
                ZephyrImpairment::ReorderAudioPairEvery(13),
                ZephyrImpairment::MalformedEvery(17),
                ZephyrImpairment::GpioHeartbeatGap(19),
            ],
        );
        assert_eq!(report.channel_count, 5);
        assert_eq!(report.packet_count, 20);
        assert!(report.planned_audio > 0);
        assert!(report.planned_dropped_audio > 0);
        assert!(report.planned_duplicate_audio > 0);
        assert!(report.planned_reorder_pairs > 0);
        assert!(report.planned_malformed > 0);
        assert!(report.planned_gpio_gap_actions > 0);
    }
}
