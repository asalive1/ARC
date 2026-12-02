use std::{net::IpAddr, time::Duration};

use arc_application::{PortError, PortResult};
use arc_domain::{ZephyrIdentityError, ZephyrIdentityObserver};
pub use arc_domain::ZephyrStreamIdentity as ZephyrDiscoveredIdentity;
use tokio::{net::UdpSocket, time::Instant};

const DISCOVERY_DURATION: Duration = Duration::from_secs(10);

fn discovery_error(code: &'static str, message: impl Into<String>) -> PortError {
    PortError {
        code,
        message: message.into(),
    }
}

/// Observes one channel without changing its configuration or executing GPIO.
pub async fn discover_zephyr(
    bind_address: IpAddr,
    port: u16,
    sender_address: IpAddr,
) -> PortResult<ZephyrDiscoveredIdentity> {
    if port == 0
        || sender_address.is_unspecified()
        || sender_address.is_multicast()
        || bind_address.is_ipv4() != sender_address.is_ipv4()
    {
        return Err(discovery_error(
            "zephyr_discovery_invalid_address",
            "A receiving port and a specific sender IP of the same address family are required",
        ));
    }
    let socket = UdpSocket::bind((bind_address, port)).await.map_err(|error| {
        discovery_error(
            "zephyr_discovery_bind_failed",
            format!("The worker could not bind the receiving address and port: {error}"),
        )
    })?;
    discover_on_socket(socket, sender_address, DISCOVERY_DURATION).await
}

async fn discover_on_socket(
    socket: UdpSocket,
    sender_address: IpAddr,
    duration: Duration,
) -> PortResult<ZephyrDiscoveredIdentity> {
    let deadline = Instant::now() + duration;
    let mut buffer = vec![0; 65_535];
    let mut observer = ZephyrIdentityObserver::default();
    loop {
        let received = match tokio::time::timeout_at(deadline, socket.recv_from(&mut buffer)).await {
            Ok(result) => result.map_err(|error| {
                discovery_error("zephyr_discovery_receive_failed", error.to_string())
            })?,
            Err(_) => break,
        };
        let (size, peer) = received;
        if peer.ip() != sender_address || peer.port() == 0 {
            continue;
        }
        observer.observe(peer.port(), &buffer[..size]);
        if observer.result() == Err(ZephyrIdentityError::Ambiguous) {
            return Err(discovery_error(
                "zephyr_discovery_ambiguous",
                "Conflicting Zephyr stream identities were observed from the sender IP",
            ));
        }
    }
    match observer.result() {
        Ok(identity) => Ok(identity),
        Err(ZephyrIdentityError::Ambiguous) => Err(discovery_error(
            "zephyr_discovery_ambiguous",
            "Conflicting Zephyr stream identities were observed from the sender IP",
        )),
        Err(ZephyrIdentityError::NoStreams) => Err(discovery_error(
            "zephyr_discovery_timeout",
            "No valid Zephyr audio or GPIO was observed from the configured sender IP",
        )),
        Err(ZephyrIdentityError::MissingAudio) => Err(discovery_error(
            "zephyr_discovery_audio_missing",
            "GPIO was observed, but valid AAC-LC audio was not",
        )),
        Err(ZephyrIdentityError::MissingGpio) => Err(discovery_error(
            "zephyr_discovery_gpio_missing",
            "Audio was observed, but valid Zephyr GPIO was not",
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::{Ipv4Addr, SocketAddr};

    fn packet(payload_type: u8, sequence: u16, ssrc: u32, payload: &[u8]) -> Vec<u8> {
        let mut packet = vec![0x80, payload_type];
        packet.extend_from_slice(&sequence.to_be_bytes());
        packet.extend_from_slice(&0u32.to_be_bytes());
        packet.extend_from_slice(&ssrc.to_be_bytes());
        packet.extend_from_slice(payload);
        packet
    }

    async fn setup() -> (UdpSocket, SocketAddr, UdpSocket) {
        let receiver = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
        let address = receiver.local_addr().unwrap();
        let sender = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
        (receiver, address, sender)
    }

    #[tokio::test]
    async fn discovers_fragmented_audio_and_gpio_and_releases_socket() {
        let (receiver, address, sender) = setup().await;
        let source_port = sender.local_addr().unwrap().port();
        let task = tokio::spawn(discover_on_socket(
            receiver,
            Ipv4Addr::LOCALHOST.into(),
            Duration::from_millis(100),
        ));
        let frame = [0xff, 0xf1, 0x4c, 0x80, 0x01, 0x3f, 0xfc, 0x42, 0x21];
        for datagram in [
            packet(99, 1, 123, &frame[..5]),
            packet(99, 2, 123, &frame[5..]),
            packet(25, 1, 456, &[0; 13]),
        ] {
            sender.send_to(&datagram, address).await.unwrap();
        }
        assert_eq!(
            task.await.unwrap().unwrap(),
            ZephyrDiscoveredIdentity {
                source_port,
                audio_ssrc: 123,
                gpio_ssrc: 456,
            }
        );
        UdpSocket::bind(address).await.unwrap();
    }

    #[tokio::test]
    async fn rejects_conflicting_identities_and_mismatched_sender_ports() {
        let (receiver, address, sender) = setup().await;
        let task = tokio::spawn(discover_on_socket(
            receiver,
            Ipv4Addr::LOCALHOST.into(),
            Duration::from_millis(100),
        ));
        sender
            .send_to(&packet(25, 1, 10, &[0; 13]), address)
            .await
            .unwrap();
        sender
            .send_to(&packet(25, 2, 11, &[0; 13]), address)
            .await
            .unwrap();
        assert_eq!(
            task.await.unwrap().unwrap_err().code,
            "zephyr_discovery_ambiguous"
        );

        let (receiver, address, sender) = setup().await;
        let other_sender = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
        let task = tokio::spawn(discover_on_socket(
            receiver,
            Ipv4Addr::LOCALHOST.into(),
            Duration::from_millis(100),
        ));
        let frame = [0xff, 0xf1, 0x4c, 0x80, 0x01, 0x3f, 0xfc, 0x42, 0x21];
        sender.send_to(&packet(99, 1, 1, &frame), address).await.unwrap();
        other_sender
            .send_to(&packet(25, 1, 2, &[0; 13]), address)
            .await
            .unwrap();
        assert_eq!(
            task.await.unwrap().unwrap_err().code,
            "zephyr_discovery_ambiguous"
        );
    }

    #[tokio::test]
    async fn ignores_wrong_sender_and_malformed_packets_and_reports_missing_gpio() {
        let (receiver, address, sender) = setup().await;
        let task = tokio::spawn(discover_on_socket(
            receiver,
            IpAddr::from([127, 0, 0, 2]),
            Duration::from_millis(60),
        ));
        sender
            .send_to(&packet(25, 1, 2, &[0; 13]), address)
            .await
            .unwrap();
        assert_eq!(
            task.await.unwrap().unwrap_err().code,
            "zephyr_discovery_timeout"
        );

        let (receiver, address, sender) = setup().await;
        let task = tokio::spawn(discover_on_socket(
            receiver,
            Ipv4Addr::LOCALHOST.into(),
            Duration::from_millis(60),
        ));
        let frame = [0xff, 0xf1, 0x4c, 0x80, 0x01, 0x3f, 0xfc, 0x42, 0x21];
        sender.send_to(&packet(99, 1, 1, &frame), address).await.unwrap();
        sender.send_to(&packet(25, 1, 2, &[0; 12]), address).await.unwrap();
        sender.send_to(&[1, 2, 3], address).await.unwrap();
        assert_eq!(
            task.await.unwrap().unwrap_err().code,
            "zephyr_discovery_gpio_missing"
        );
    }

    #[tokio::test]
    async fn reports_missing_audio_and_does_not_take_an_occupied_socket() {
        let (receiver, address, sender) = setup().await;
        let error = discover_zephyr(address.ip(), address.port(), Ipv4Addr::LOCALHOST.into())
            .await
            .unwrap_err();
        assert_eq!(error.code, "zephyr_discovery_bind_failed");
        let task = tokio::spawn(discover_on_socket(
            receiver,
            Ipv4Addr::LOCALHOST.into(),
            Duration::from_millis(60),
        ));
        sender
            .send_to(&packet(25, 1, 2, &[0; 13]), address)
            .await
            .unwrap();
        assert_eq!(
            task.await.unwrap().unwrap_err().code,
            "zephyr_discovery_audio_missing"
        );
    }
}
