use std::{
    collections::HashSet,
    env, fs,
    io::Read,
    net::{SocketAddr, UdpSocket},
    process::ExitCode,
    thread,
    time::{Duration, Instant},
};

use arc_domain::scan_adts;
use arc_gstreamer::{
    ZephyrImpairment, ZephyrScheduledAction, ZephyrSimulatorPlan, ZephyrSimulatorSender,
    ZephyrSimulatorSenderConfig,
};
use serde::{Deserialize, Serialize};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Config {
    packet_count: u32,
    frames_per_packet: usize,
    gpio_heartbeat_packets: u32,
    gpio_pulse_period_packets: u32,
    gpio_pulse_width_packets: u32,
    jitter_ms: u32,
    timestamp_jump_every: u32,
    timestamp_jump_samples: u32,
    impairments: Vec<ZephyrImpairment>,
    channels: Vec<ChannelConfig>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ChannelConfig {
    bind: SocketAddr,
    destination: SocketAddr,
    audio_payload_type: u8,
    gpio_payload_type: u8,
    audio_ssrc: u32,
    gpio_ssrc: u32,
    gpio_group: u8,
}

#[derive(Default, Serialize)]
struct Counts {
    audio: u64,
    duplicate_audio: u64,
    dropped_audio: u64,
    reordered_pairs: u64,
    gpio: u64,
    malformed: u64,
}

struct AudioPacket {
    sequence: u16,
    timestamp: u32,
    payload: Vec<u8>,
    duplicate: bool,
}

struct Channel {
    sender: ZephyrSimulatorSender,
    pending: Option<AudioPacket>,
    gpio_sequence: u16,
    gpio_active: Option<bool>,
    counts: Counts,
}

fn port_error(error: arc_application::PortError) -> String {
    format!("{}: {}", error.code, error.message)
}

fn validate(config: &Config, fixture: &[u8]) -> Result<Vec<(usize, usize)>, String> {
    if config.channels.is_empty() || config.channels.len() > 5 {
        return Err("configure one to five channels".into());
    }
    if config.packet_count == 0 || config.packet_count > 5_000_000 {
        return Err("packet_count must be between 1 and 5000000".into());
    }
    if !(1..=16).contains(&config.frames_per_packet) || config.gpio_heartbeat_packets == 0 {
        return Err(
            "frames_per_packet must be 1..16 and gpio_heartbeat_packets must be positive".into(),
        );
    }
    if (config.gpio_pulse_period_packets == 0) != (config.gpio_pulse_width_packets == 0)
        || config.gpio_pulse_width_packets > config.gpio_pulse_period_packets
    {
        return Err(
            "pulse period and width must both be zero or width must be within the period".into(),
        );
    }
    if config.timestamp_jump_every == 0 && config.timestamp_jump_samples != 0 {
        return Err("timestamp_jump_samples requires a positive timestamp_jump_every".into());
    }
    let interval_ns = config.frames_per_packet as u64 * 1024 * 1_000_000_000 / 48_000;
    if u64::from(config.jitter_ms) * 1_000_000 >= interval_ns {
        return Err("jitter_ms must be shorter than the packet interval".into());
    }
    if config
        .impairments
        .iter()
        .any(|impairment| match impairment {
            ZephyrImpairment::DropAudioEvery(n)
            | ZephyrImpairment::DuplicateAudioEvery(n)
            | ZephyrImpairment::ReorderAudioPairEvery(n)
            | ZephyrImpairment::MalformedEvery(n)
            | ZephyrImpairment::GpioHeartbeatGap(n) => *n == 0,
        })
    {
        return Err("impairment intervals must be positive".into());
    }
    let mut destinations = HashSet::new();
    for channel in &config.channels {
        if !destinations.insert(channel.destination) {
            return Err("channel destinations must be distinct".into());
        }
        if channel.audio_payload_type == channel.gpio_payload_type {
            return Err("audio and GPIO payload types must differ".into());
        }
    }
    let frames = scan_adts(fixture);
    let mut next = 0;
    let mut spans = Vec::new();
    for frame in frames {
        if frame.offset != next
            || frame.profile != 1
            || frame.sample_rate_index != 3
            || frame.channel_configuration != 2
            || fixture[frame.offset + 6] & 3 != 0
        {
            return Err("fixture must contain contiguous 48 kHz stereo AAC-LC ADTS frames with one raw block".into());
        }
        next += frame.length;
        spans.push((frame.offset, frame.length));
    }
    if spans.is_empty() || next != fixture.len() {
        return Err("fixture must contain complete ADTS frames without trailing bytes".into());
    }
    let max_frame = spans.iter().map(|(_, length)| *length).max().unwrap();
    if max_frame * config.frames_per_packet > 65_495 {
        return Err("combined ADTS frames exceed the UDP payload limit".into());
    }
    Ok(spans)
}

fn send_audio(channel: &mut Channel, packet: AudioPacket) -> Result<(), String> {
    channel
        .sender
        .send_audio(packet.sequence, packet.timestamp, &packet.payload)
        .map_err(port_error)?;
    channel.counts.audio += 1;
    if packet.duplicate {
        channel
            .sender
            .send_audio(packet.sequence, packet.timestamp, &packet.payload)
            .map_err(port_error)?;
        channel.counts.duplicate_audio += 1;
    }
    Ok(())
}

fn run(config: Config, fixture: &[u8]) -> Result<Vec<Counts>, String> {
    let frames = validate(&config, fixture)?;
    let plan = ZephyrSimulatorPlan {
        channel_count: config.channels.len() as u8,
        packet_count: config.packet_count,
        impairments: config.impairments,
    };
    let mut channels = Vec::new();
    for channel in config.channels {
        let socket = UdpSocket::bind(channel.bind)
            .map_err(|error| format!("cannot bind simulator sender {}: {error}", channel.bind))?;
        let sender = ZephyrSimulatorSender::new(
            socket,
            ZephyrSimulatorSenderConfig {
                destination: channel.destination,
                audio_payload_type: channel.audio_payload_type,
                gpio_payload_type: channel.gpio_payload_type,
                audio_ssrc: channel.audio_ssrc,
                gpio_ssrc: channel.gpio_ssrc,
                gpio_group: channel.gpio_group,
            },
        )
        .map_err(port_error)?;
        channels.push(Channel {
            sender,
            pending: None,
            gpio_sequence: 0,
            gpio_active: None,
            counts: Counts::default(),
        });
    }
    let start = Instant::now();
    let samples_per_packet = config.frames_per_packet as u32 * 1024;
    for index in 0..plan.packet_count {
        let samples = u64::from(index) * u64::from(samples_per_packet);
        let elapsed = Duration::from_secs(samples / 48_000)
            + Duration::from_nanos((samples % 48_000) * 1_000_000_000 / 48_000);
        let jitter = if index % 2 == 0 { 0 } else { config.jitter_ms };
        let deadline = start + elapsed + Duration::from_millis(u64::from(jitter));
        if let Some(wait) = deadline.checked_duration_since(Instant::now()) {
            thread::sleep(wait);
        }
        let jump_count = if config.timestamp_jump_every == 0 {
            0
        } else {
            index / config.timestamp_jump_every
        };
        let timestamp = index
            .wrapping_mul(samples_per_packet)
            .wrapping_add(jump_count.wrapping_mul(config.timestamp_jump_samples));
        let mut payload = Vec::new();
        for offset in 0..config.frames_per_packet {
            let frame_index = (index as usize * config.frames_per_packet + offset) % frames.len();
            let (start, length) = frames[frame_index];
            payload.extend_from_slice(&fixture[start..start + length]);
        }
        for (channel_index, channel) in channels.iter_mut().enumerate() {
            let actions = plan
                .actions_for_packet(channel_index as u8, index)
                .expect("packet is in plan");
            let drop_audio = actions
                .iter()
                .any(|a| matches!(a, ZephyrScheduledAction::DropAudio { .. }));
            let duplicate = actions
                .iter()
                .any(|a| matches!(a, ZephyrScheduledAction::SendAudioDuplicate { .. }));
            let reorder = actions
                .iter()
                .any(|a| matches!(a, ZephyrScheduledAction::ReorderPair { .. }));
            let gpio_gap = actions
                .iter()
                .any(|a| matches!(a, ZephyrScheduledAction::GpioHeartbeatGap { .. }));
            if actions
                .iter()
                .any(|a| matches!(a, ZephyrScheduledAction::Malformed { .. }))
            {
                channel.sender.send_raw(&[0]).map_err(port_error)?;
                channel.counts.malformed += 1;
            }
            let active = config.gpio_pulse_period_packets > 0
                && index % config.gpio_pulse_period_packets
                    >= config.gpio_pulse_period_packets - config.gpio_pulse_width_packets;
            let changed = channel.gpio_active != Some(active);
            if changed || (index % config.gpio_heartbeat_packets == 0 && !gpio_gap) {
                channel
                    .sender
                    .send_gpio(
                        channel.gpio_sequence,
                        timestamp,
                        channel.gpio_sequence,
                        if active { 0x1e } else { 0x1f },
                    )
                    .map_err(port_error)?;
                channel.gpio_sequence = channel.gpio_sequence.wrapping_add(1);
                channel.gpio_active = Some(active);
                channel.counts.gpio += 1;
            }
            let previous = channel.pending.take();
            if drop_audio {
                channel.counts.dropped_audio += 1;
                if let Some(previous) = previous {
                    send_audio(channel, previous)?;
                }
                continue;
            }
            let packet = AudioPacket {
                sequence: index as u16,
                timestamp,
                payload: payload.clone(),
                duplicate,
            };
            if let Some(previous) = previous {
                send_audio(channel, packet)?;
                send_audio(channel, previous)?;
                channel.counts.reordered_pairs += 1;
            } else if reorder && index + 1 < plan.packet_count {
                channel.pending = Some(packet);
            } else {
                send_audio(channel, packet)?;
            }
        }
    }
    for channel in &mut channels {
        if let Some(packet) = channel.pending.take() {
            send_audio(channel, packet)?;
        }
    }
    Ok(channels.into_iter().map(|channel| channel.counts).collect())
}

fn main() -> ExitCode {
    let args: Vec<_> = env::args_os().collect();
    if args.len() != 3 {
        eprintln!("Usage: zephyr_simulator <config.json> <aac-lc-48khz-stereo.adts>");
        return ExitCode::FAILURE;
    }
    let result = (|| -> Result<(), String> {
        let config: Config =
            serde_json::from_slice(&fs::read(&args[1]).map_err(|e| e.to_string())?)
                .map_err(|e| format!("invalid configuration: {e}"))?;
        let file = fs::File::open(&args[2]).map_err(|e| e.to_string())?;
        let mut fixture = Vec::new();
        file.take(16 * 1024 * 1024 + 1)
            .read_to_end(&mut fixture)
            .map_err(|e| e.to_string())?;
        if fixture.len() > 16 * 1024 * 1024 {
            return Err("ADTS fixture exceeds 16 MiB".into());
        }
        let counts = run(config, &fixture)?;
        println!(
            "{}",
            serde_json::to_string(&counts).map_err(|e| e.to_string())?
        );
        Ok(())
    })();
    if let Err(error) = result {
        eprintln!("Zephyr simulator failed: {error}");
        return ExitCode::FAILURE;
    }
    ExitCode::SUCCESS
}

#[cfg(test)]
mod tests {
    use super::*;
    use arc_domain::parse_rtp;
    use arc_gstreamer::build_zephyr_adts_payload;
    use std::net::Ipv4Addr;

    fn setup(channel_count: usize) -> (Config, Vec<UdpSocket>) {
        let mut channels = Vec::new();
        let mut outputs = Vec::new();
        for index in 0..channel_count {
            let socket = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
            socket.set_nonblocking(true).unwrap();
            channels.push(ChannelConfig {
                bind: (Ipv4Addr::LOCALHOST, 0).into(),
                destination: socket.local_addr().unwrap(),
                audio_payload_type: 99,
                gpio_payload_type: 25,
                audio_ssrc: 100 + index as u32,
                gpio_ssrc: 200 + index as u32,
                gpio_group: 1,
            });
            outputs.push(socket);
        }
        (
            Config {
                packet_count: 6,
                frames_per_packet: 1,
                gpio_heartbeat_packets: 2,
                gpio_pulse_period_packets: 4,
                gpio_pulse_width_packets: 2,
                jitter_ms: 1,
                timestamp_jump_every: 3,
                timestamp_jump_samples: 500,
                impairments: vec![
                    ZephyrImpairment::DuplicateAudioEvery(2),
                    ZephyrImpairment::ReorderAudioPairEvery(3),
                    ZephyrImpairment::MalformedEvery(4),
                    ZephyrImpairment::GpioHeartbeatGap(2),
                ],
                channels,
            },
            outputs,
        )
    }

    #[test]
    fn runs_five_scheduled_channels_with_real_udp_impairments() {
        let (config, outputs) = setup(5);
        let fixture = build_zephyr_adts_payload(1);
        let reports = run(config, &fixture).unwrap();
        for (index, (socket, report)) in outputs.into_iter().zip(reports).enumerate() {
            let mut datagram = [0u8; 2048];
            let mut sequences = Vec::new();
            let mut masks = Vec::new();
            let mut malformed = 0;
            let mut sender = None;
            while let Ok((size, peer)) = socket.recv_from(&mut datagram) {
                assert_eq!(*sender.get_or_insert(peer), peer);
                if size == 1 {
                    malformed += 1;
                    continue;
                }
                let header = parse_rtp(&datagram[..size]).unwrap();
                if header.payload_type == 99 {
                    assert_eq!(header.ssrc, 100 + index as u32);
                    assert_eq!(
                        &datagram[header.payload_offset..header.payload_end],
                        fixture
                    );
                    if header.sequence == 3 {
                        assert_eq!(header.timestamp, 3 * 1024 + 500);
                    }
                    sequences.push(header.sequence);
                } else {
                    assert_eq!(header.payload_type, 25);
                    assert_eq!(header.ssrc, 200 + index as u32);
                    masks.push(datagram[header.payload_end - 1]);
                }
            }
            assert_eq!(sequences, [1, 0, 0, 2, 2, 4, 4, 3, 5]);
            assert_eq!(masks, [0x1f, 0x1e, 0x1f]);
            assert_eq!(malformed, 2);
            assert_eq!(report.audio, 6);
            assert_eq!(report.duplicate_audio, 3);
            assert_eq!(report.reordered_pairs, 2);
            assert_eq!(report.gpio, 3);
            assert_eq!(report.malformed, 2);
        }
    }

    #[test]
    fn sends_multiple_complete_frames_in_one_packet() {
        let (mut config, mut outputs) = setup(1);
        config.packet_count = 1;
        config.frames_per_packet = 2;
        config.impairments.clear();
        let fixture = build_zephyr_adts_payload(2);
        let reports = run(config, &fixture).unwrap();
        let socket = outputs.pop().unwrap();
        let mut buffer = [0; 128];
        let mut found = false;
        while let Ok(size) = socket.recv(&mut buffer) {
            let header = parse_rtp(&buffer[..size]).unwrap();
            if header.payload_type == 99 {
                let payload = &buffer[header.payload_offset..header.payload_end];
                assert_eq!(payload, fixture);
                assert_eq!(scan_adts(payload).len(), 2);
                found = true;
            }
        }
        assert!(found);
        assert_eq!(reports[0].audio, 1);
    }

    #[test]
    fn dropped_second_packet_does_not_strand_reordered_first_packet() {
        let (mut config, mut outputs) = setup(1);
        config.packet_count = 4;
        config.impairments = vec![
            ZephyrImpairment::ReorderAudioPairEvery(2),
            ZephyrImpairment::DropAudioEvery(3),
        ];
        let reports = run(config, &build_zephyr_adts_payload(1)).unwrap();
        assert_eq!(reports[0].dropped_audio, 2);
        assert_eq!(reports[0].audio, 2);
        assert_eq!(reports[0].reordered_pairs, 0);
        let socket = outputs.pop().unwrap();
        let mut buffer = [0; 128];
        let mut sequences = Vec::new();
        while let Ok(size) = socket.recv(&mut buffer) {
            let header = parse_rtp(&buffer[..size]).unwrap();
            if header.payload_type == 99 {
                sequences.push(header.sequence);
            }
        }
        assert_eq!(sequences, [1, 2]);
    }

    #[test]
    fn rejects_incomplete_fixture_and_invalid_timing() {
        let (mut config, _) = setup(1);
        let mut fixture = build_zephyr_adts_payload(1);
        fixture.pop();
        assert!(validate(&config, &fixture).is_err());
        config.gpio_heartbeat_packets = 0;
        assert!(validate(&config, &build_zephyr_adts_payload(1)).is_err());
    }
}
