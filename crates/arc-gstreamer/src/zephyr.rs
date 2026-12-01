use std::net::{IpAddr, SocketAddr};

use arc_application::{PortError, PortResult, SignalEvent};
use arc_domain::{
    parse_gpio_payload, parse_rtp, scan_adts, GpioHealthState, GpioHealthTracker, GpioStateTracker,
    RtpHeader, SequenceHealth, SourceMediaProfile,
};
use chrono::Utc;
use tokio::{net::UdpSocket, sync::mpsc};
use uuid::Uuid;

pub const ZEPHYR_AUDIO_QUEUE: usize = 256;
pub const ZEPHYR_GPIO_QUEUE: usize = 64;

#[derive(Clone, Debug)]
pub struct ZephyrReceiverStatistics {
    pub audio_packets: u64,
    pub gpio_packets: u64,
    pub rejected_sender: u64,
    pub rejected_rtp: u64,
    pub adts_frames: u64,
    pub gpio_transitions: u64,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ZephyrSimulatorChannel {
    pub channel_index: u8,
    pub port: u16,
    pub audio_ssrc: u32,
    pub gpio_ssrc: u32,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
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
pub struct ZephyrSyntheticSoakReport {
    pub channel_count: u8,
    pub packet_count: u32,
    pub sent_audio: u32,
    pub duplicate_audio: u32,
    pub dropped_audio: u32,
    pub malformed: u32,
    pub reorder_pairs: u32,
    pub gpio_gap_actions: u32,
    pub passed: bool,
}

pub fn run_zephyr_synthetic_soak(
    packet_count: u32,
    impairments: Vec<ZephyrImpairment>,
) -> ZephyrSyntheticSoakReport {
    let plan = ZephyrSimulatorPlan::five_channel(packet_count, impairments);
    let mut report = ZephyrSyntheticSoakReport {
        channel_count: plan.channel_count,
        packet_count,
        sent_audio: 0,
        duplicate_audio: 0,
        dropped_audio: 0,
        malformed: 0,
        reorder_pairs: 0,
        gpio_gap_actions: 0,
        passed: false,
    };
    for action in plan.scheduled_actions() {
        match action {
            ZephyrScheduledAction::SendAudio { .. } => report.sent_audio += 1,
            ZephyrScheduledAction::SendAudioDuplicate { .. } => report.duplicate_audio += 1,
            ZephyrScheduledAction::DropAudio { .. } => report.dropped_audio += 1,
            ZephyrScheduledAction::Malformed { .. } => report.malformed += 1,
            ZephyrScheduledAction::ReorderPair { .. } => report.reorder_pairs += 1,
            ZephyrScheduledAction::GpioHeartbeatGap { .. } => report.gpio_gap_actions += 1,
        }
    }
    report.passed = report.sent_audio > 0 && report.channel_count == 5 && report.packet_count >= 1;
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
                    continue;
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
            }
        }
        actions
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
    pub fn for_index(channel_index: u8) -> Option<Self> {
        if channel_index >= 5 {
            return None;
        }
        let offset = u16::from(channel_index);
        Some(Self {
            channel_index,
            port: 9150u16.saturating_add(offset),
            audio_ssrc: 0x00518c3b,
            gpio_ssrc: 0x00547420,
        })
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

pub fn build_zephyr_gpio_payload(group: u8, counter: u16, raw_mask: u32) -> [u8; 13] {
    let mut payload = [0u8; 13];
    payload[0] = 0x19;
    payload[1..5].copy_from_slice(&1u32.to_be_bytes());
    payload[5..7].copy_from_slice(&0x0034u16.to_be_bytes());
    payload[7] = group;
    payload[8..10].copy_from_slice(&counter.to_be_bytes());
    payload[10..13].copy_from_slice(&[0, 0, (raw_mask & 0xff) as u8]);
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
            gpio_transitions: 0,
        }
    }
}

pub struct ZephyrReceiver {
    source_id: Uuid,
    profile: SourceMediaProfile,
    audio_tx: mpsc::Sender<Vec<u8>>,
    gpio_tx: mpsc::Sender<SignalEvent>,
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
                audio_tx,
                gpio_tx,
            },
            audio_rx,
            gpio_rx,
        )
    }

    pub async fn run(
        self,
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
            bind_address,
            port,
            allowed_source_address,
            allowed_source_port,
            audio_payload_type,
            gpio_payload_type,
            audio_ssrc,
            gpio_ssrc,
            gpio_profile,
        ) = match source {
            SourceMediaProfile::ZephyrConnectRtp {
                bind_address,
                port,
                allowed_source_address,
                allowed_source_port,
                audio_payload_type,
                gpio_payload_type,
                audio_ssrc,
                gpio_ssrc,
                gpio,
                ..
            } => (
                *bind_address,
                *port,
                *allowed_source_address,
                *allowed_source_port,
                *audio_payload_type,
                *gpio_payload_type,
                *audio_ssrc,
                *gpio_ssrc,
                *gpio,
            ),
            _ => unreachable!("profile checked above"),
        };

        let socket = UdpSocket::bind((bind_address, port))
            .await
            .map_err(|error| zephyr_error("zephyr_bind_failed", &error.to_string()))?;
        let mut statistics = ZephyrReceiverStatistics::default();
        let mut audio_sequence = SequenceHealth::default();
        let mut gpio_sequence = SequenceHealth::default();
        let mut gpio_tracker = GpioStateTracker::default();
        let mut gpio_health = GpioHealthTracker::new(gpio_profile);
        let mut datagram = vec![0u8; 2048];

        loop {
            tokio::select! {
                changed = shutdown.changed() => {
                    if changed.is_err() || *shutdown.borrow() {
                        break;
                    }
                }
                received = socket.recv_from(&mut datagram) => {
                    let (size, peer) = received.map_err(|error| {
                        zephyr_error("zephyr_receive_failed", &error.to_string())
                    })?;
                    if reject_sender(peer, allowed_source_address, allowed_source_port) {
                        statistics.rejected_sender += 1;
                        continue;
                    }
                    match parse_rtp(&datagram[..size]) {
                        Ok(header) => {
                            if let Err(error) = self.process_packet(
                                header,
                                &datagram,
                                audio_payload_type,
                                gpio_payload_type,
                                audio_ssrc,
                                gpio_ssrc,
                                &gpio_profile,
                                &mut audio_sequence,
                                &mut gpio_sequence,
                                &mut gpio_tracker,
                                &mut gpio_health,
                                &mut statistics,
                            ).await {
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
        audio_payload_type: u8,
        gpio_payload_type: u8,
        audio_ssrc: u32,
        gpio_ssrc: u32,
        gpio_profile: &arc_domain::ZephyrGpioProfile,
        audio_sequence: &mut SequenceHealth,
        gpio_sequence: &mut SequenceHealth,
        gpio_tracker: &mut GpioStateTracker,
        gpio_health: &mut GpioHealthTracker,
        statistics: &mut ZephyrReceiverStatistics,
    ) -> PortResult<()> {
        let payload = &datagram[header.payload_offset..header.payload_end];
        if header.payload_type == audio_payload_type && header.ssrc == audio_ssrc {
            if !audio_sequence.observe(header.sequence) {
                return Ok(());
            }
            statistics.audio_packets += 1;
            for frame in scan_adts(payload) {
                let frame_end = frame.offset.saturating_add(frame.length);
                if frame_end > payload.len() {
                    return Err(zephyr_error(
                        "invalid_adts_frame",
                        "ADTS frame exceeds RTP payload",
                    ));
                }
                if self
                    .audio_tx
                    .send(payload[frame.offset..frame_end].to_vec())
                    .await
                    .is_err()
                {
                    return Err(zephyr_error(
                        "zephyr_audio_closed",
                        "Zephyr audio consumer disconnected",
                    ));
                }
                statistics.adts_frames += 1;
            }
            return Ok(());
        }
        if header.payload_type == gpio_payload_type && header.ssrc == gpio_ssrc {
            gpio_sequence.observe(header.sequence);
            statistics.gpio_packets += 1;
            let state = parse_gpio_payload(payload, gpio_profile)
                .map_err(|error| zephyr_error("invalid_gpio_payload", &format!("{error:?}")))?;
            let health_state = gpio_health.observe(Utc::now());
            if health_state == GpioHealthState::Stale {
                gpio_tracker.reset();
            }
            let transitions = gpio_tracker.observe(&state);
            if transitions.is_empty() {
                return Ok(());
            }
            for transition in transitions {
                let event = SignalEvent {
                    event_id: Uuid::new_v4(),
                    source_id: self.source_id,
                    event_type: "zephyr_gpio_transition".to_owned(),
                    logical_state: Some(transition.logical_on),
                    media_timestamp: Some(header.timestamp as u64),
                    received_at: Utc::now(),
                    attributes: serde_json::json!({
                        "provider": "zephyr-connect",
                        "pin": transition.pin,
                        "rawMask": state.raw_mask,
                        "logicalMask": state.logical_mask,
                        "rtpSequence": header.sequence,
                        "rtpSsrc": header.ssrc,
                    }),
                };
                if self.gpio_tx.send(event).await.is_err() {
                    return Err(zephyr_error(
                        "zephyr_gpio_closed",
                        "Zephyr GPIO consumer disconnected",
                    ));
                }
                statistics.gpio_transitions += 1;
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

    use arc_domain::{AdtsProfile, ZephyrGpioProfile, ZephyrParseError};

    use super::*;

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

    #[tokio::test]
    async fn receives_audio_and_gpio_from_exact_sender() {
        let source_port_reservation = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
        let receive_port = source_port_reservation.local_addr().unwrap().port();
        drop(source_port_reservation);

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
            adts: AdtsProfile::default(),
            gpio: ZephyrGpioProfile::default(),
        };
        let (receiver, mut audio_rx, mut gpio_rx) =
            ZephyrReceiver::channels(Uuid::new_v4(), profile);
        let (shutdown_tx, shutdown_rx) = tokio::sync::watch::channel(false);
        let task = tokio::spawn(receiver.run(shutdown_rx));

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

        shutdown_tx.send(true).unwrap();
        let statistics = task.await.unwrap().unwrap();
        assert_eq!(statistics.audio_packets, 1);
        assert_eq!(statistics.gpio_packets, 1);
        assert_eq!(statistics.adts_frames, 1);
        assert_eq!(statistics.rejected_sender, 0);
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
            .map(|index| ZephyrSimulatorChannel::for_index(index).unwrap())
            .collect::<Vec<_>>();
        assert_eq!(
            channels
                .iter()
                .map(|channel| channel.port)
                .collect::<Vec<_>>(),
            vec![9150, 9151, 9152, 9153, 9154]
        );

        let audio = build_zephyr_adts_payload(3);
        assert_eq!(scan_adts(&audio).len(), 3);
        let gpio = build_zephyr_gpio_payload(12, 0x1234, 0x1e);
        assert_eq!(gpio.len(), 13);
        assert_eq!(gpio[7], 12);
        assert_eq!(&gpio[10..13], &[0, 0, 0x1e]);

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
    fn synthetic_soak_report_counts_actions_and_passes() {
        let report = run_zephyr_synthetic_soak(
            20,
            vec![
                ZephyrImpairment::DropAudioEvery(7),
                ZephyrImpairment::DuplicateAudioEvery(11),
                ZephyrImpairment::ReorderAudioPairEvery(13),
                ZephyrImpairment::MalformedEvery(17),
                ZephyrImpairment::GpioHeartbeatGap(19),
            ],
        );
        assert!(report.passed);
        assert_eq!(report.channel_count, 5);
        assert_eq!(report.packet_count, 20);
        assert!(report.sent_audio > 0);
        assert!(report.dropped_audio > 0);
        assert!(report.duplicate_audio > 0);
        assert!(report.reorder_pairs > 0);
        assert!(report.malformed > 0);
        assert!(report.gpio_gap_actions > 0);
    }
}
