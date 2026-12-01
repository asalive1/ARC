use std::net::{IpAddr, SocketAddr};

use arc_application::{PortError, PortResult, SignalEvent};
use arc_domain::{
    GpioStateTracker, RtpHeader, SequenceHealth, SourceMediaProfile, parse_gpio_payload,
    parse_rtp, scan_adts,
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
    ) -> (
        Self,
        mpsc::Receiver<Vec<u8>>,
        mpsc::Receiver<SignalEvent>,
    ) {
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
            let state = parse_gpio_payload(payload, gpio_profile).map_err(|error| {
                zephyr_error("invalid_gpio_payload", &format!("{error:?}"))
            })?;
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
        let source_port_reservation = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0))
            .await
            .unwrap();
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
}
