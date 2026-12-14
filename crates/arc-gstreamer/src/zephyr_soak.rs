use std::{
    env,
    fs,
    io::ErrorKind,
    net::{IpAddr, Ipv4Addr, UdpSocket},
    time::{Duration, Instant},
};

use super::*;
use serde_json::json;

struct Channel {
    sender: UdpSocket,
    output: UdpSocket,
    port: u16,
    source: PipelineSourceIdentity,
    pipeline: Uuid,
    monitor_instance: Option<Uuid>,
    output_packets: u64,
    output_lost: u64,
    output_reordered: u64,
    nonzero_packets: u64,
    last_output: Option<Instant>,
    last_nonzero: Option<Instant>,
    previous_rtp: Option<(u16, u32, Instant)>,
    jitter_ms: f64,
    max_appsrc_bytes: u64,
}

fn rss_kib() -> u64 {
    let status = fs::read_to_string("/proc/self/status").expect("read process memory");
    let line = status.lines().find(|line| line.starts_with("VmRSS:")).expect("VmRSS is present");
    let mut fields = line.split_whitespace();
    assert_eq!(fields.next(), Some("VmRSS:"));
    let kib = fields.next().expect("VmRSS value").parse().expect("numeric VmRSS");
    assert_eq!(fields.next(), Some("kB"));
    kib
}

fn duration() -> Duration {
    let seconds = match env::var("ARC_ZEPHYR_SOAK_SECONDS") {
        Ok(value) => value.parse::<u64>().expect("ARC_ZEPHYR_SOAK_SECONDS must be an integer"),
        Err(env::VarError::NotPresent) => 3600,
        Err(error) => panic!("read ARC_ZEPHYR_SOAK_SECONDS: {error}"),
    };
    assert!((5..=86_400).contains(&seconds), "soak duration must be 5..=86400 seconds");
    Duration::from_secs(seconds)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "one-hour synthetic soak; requires GStreamer AAC encoder and decoder"]
async fn five_channel_synthetic_soak() {
    run_five_channel_soak(duration()).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn five_channel_synthetic_soak_smoke() {
    run_five_channel_soak(Duration::from_secs(8)).await;
}

async fn run_five_channel_soak(duration: Duration) {
    let media = GstreamerMediaPipeline::new().expect("initialize GStreamer");
    let mut channels = Vec::new();
    for index in 0..5u32 {
        let reservation = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let port = reservation.local_addr().unwrap().port();
        drop(reservation);
        let sender = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let output = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        output.set_nonblocking(true).unwrap();
        let source = SourceMediaProfile::ZephyrConnectRtp {
            interface_id: "synthetic-loopback".to_owned(),
            bind_address: IpAddr::V4(Ipv4Addr::LOCALHOST),
            port,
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
        let pipeline = Uuid::new_v4();
        {
            let mut state = media.lock_pipelines().unwrap();
            prepare_shared_pipeline(
                &mut state, pipeline, 1, "Zephyr synthetic soak".to_owned(), identity,
                shared_source_description(&source).unwrap(),
                shared_branch_description(&source, &destination).unwrap(),
            ).unwrap();
            attach_zephyr_profile(&mut state, identity, &source).unwrap();
            start_shared_pipeline(&mut state, pipeline).unwrap();
        }
        channels.push(Channel {
            sender, output, port, source: identity, pipeline,
            monitor_instance: None, output_packets: 0, output_lost: 0, output_reordered: 0,
            nonzero_packets: 0, last_output: None, last_nonzero: None, previous_rtp: None, jitter_ms: 0.0,
            max_appsrc_bytes: 0,
        });
    }

    let encoder = parse_pipeline(
        "audiotestsrc is-live=true ! audio/x-raw,rate=48000,channels=2 ! \
         voaacenc ! aacparse ! audio/mpeg,mpegversion=4,stream-format=adts ! \
         appsink name=encoded sync=false",
    ).unwrap();
    let encoded = encoder.by_name("encoded").unwrap().downcast::<AppSink>().unwrap();
    transition_pipeline(&encoder, gst::State::Playing, "test_start_failed").unwrap();

    let start = Instant::now();
    let initial_rss = rss_kib();
    let mut peak_rss = initial_rss;
    let mut rss_samples = vec![json!({"elapsedSeconds": 0, "rssKiB": initial_rss})];
    let mut next_rss_sample = start + Duration::from_secs(60);
    let mut next_observation = start + Duration::from_secs(2);
    let mut audio_packets = 0u64;
    let mut gpio_packets = 0u64;
    let mut datagram = [0u8; 2048];
    while start.elapsed() < duration {
        let sample = encoded.try_pull_sample(gst::ClockTime::from_seconds(2))
            .expect("AAC encoder did not produce a frame");
        let buffer = sample.buffer().unwrap();
        let bytes = buffer.map_readable().unwrap();
        let sequence = audio_packets as u16;
        let timestamp = (audio_packets as u32).wrapping_mul(1024);
        for (index, channel) in channels.iter().enumerate() {
            let packet = build_zephyr_rtp_packet(99, 1000 + index as u32, sequence, timestamp, bytes.as_slice());
            channel.sender.send_to(&packet, (Ipv4Addr::LOCALHOST, channel.port)).unwrap();
            if audio_packets % 47 == 0 {
                let mask = if gpio_packets % 2 == 0 { 0x1f } else { 0x1e };
                let payload = build_zephyr_gpio_payload(1, gpio_packets as u16, mask);
                let packet = build_zephyr_rtp_packet(25, 2000 + index as u32, gpio_packets as u16, timestamp, &payload);
                channel.sender.send_to(&packet, (Ipv4Addr::LOCALHOST, channel.port)).unwrap();
            }
        }
        if audio_packets % 47 == 0 {
            gpio_packets += 1;
        }
        audio_packets += 1;

        for channel in &mut channels {
            loop {
                let size = match channel.output.recv(&mut datagram) {
                    Ok(size) => size,
                    Err(error) if error.kind() == ErrorKind::WouldBlock => break,
                    Err(error) => panic!("receive synthetic output: {error}"),
                };
                let now = Instant::now();
                let header = arc_domain::parse_rtp(&datagram[..size]).expect("valid output RTP");
                assert_eq!(header.payload_type, 96);
                if let Some((previous, previous_timestamp, previous_arrival)) = channel.previous_rtp {
                    let delta = header.sequence.wrapping_sub(previous);
                    if delta > 1 && delta < 0x8000 {
                        channel.output_lost += u64::from(delta - 1);
                    } else if delta == 0 || delta >= 0x8000 {
                        channel.output_reordered += 1;
                    }
                    if delta > 0 && delta < 0x8000 {
                        let media_ms = f64::from(header.timestamp.wrapping_sub(previous_timestamp)) / 48.0;
                        let arrival_ms = now.duration_since(previous_arrival).as_secs_f64() * 1000.0;
                        channel.jitter_ms += ((arrival_ms - media_ms).abs() - channel.jitter_ms) / 16.0;
                    }
                }
                channel.previous_rtp = Some((header.sequence, header.timestamp, now));
                channel.last_output = Some(now);
                channel.output_packets += 1;
                if datagram[header.payload_offset..header.payload_end].iter().any(|byte| *byte != 0) {
                    channel.nonzero_packets += 1;
                    channel.last_nonzero = Some(now);
                }
            }
        }

        if Instant::now() >= next_observation {
            let rss = rss_kib();
            peak_rss = peak_rss.max(rss);
            if Instant::now() >= next_rss_sample {
                rss_samples.push(json!({"elapsedSeconds": start.elapsed().as_secs_f64(), "rssKiB": rss}));
                next_rss_sample = Instant::now() + Duration::from_secs(60);
            }
            for channel in &mut channels {
                let observation = media.observe(channel.pipeline).await.unwrap();
                assert!(matches!(observation.state, PipelineObservedState::Running), "{observation:?}");
                let snapshot = media.gpio_monitor(channel.source).unwrap().expect("active GPIO monitor");
                assert_eq!(snapshot.state, GpioMonitorState::Healthy);
                match channel.monitor_instance {
                    Some(instance) => assert_eq!(snapshot.instance_id, instance, "receiver restarted"),
                    None => channel.monitor_instance = Some(snapshot.instance_id),
                }
                assert!(channel.last_output.is_some_and(|last| last.elapsed() < Duration::from_secs(5)),
                    "no recent RTP output on a channel");
                assert!(channel.last_nonzero.is_some_and(|last| last.elapsed() < Duration::from_secs(5)),
                    "no recent nonzero RTP audio on a channel");
                let state = media.lock_pipelines().unwrap();
                let appsrc = state.source_groups[&channel.source].zephyr_appsrc.as_ref().unwrap();
                channel.max_appsrc_bytes = channel.max_appsrc_bytes.max(appsrc.current_level_bytes());
                assert!(channel.max_appsrc_bytes <= ZEPHYR_APPSRC_MAX_BYTES);
            }
            next_observation = Instant::now() + Duration::from_secs(2);
        }
    }
    let elapsed = start.elapsed();
    tokio::time::sleep(Duration::from_millis(200)).await;
    let mut results = Vec::new();
    for channel in &channels {
        let snapshot = media.gpio_monitor(channel.source).unwrap().expect("active GPIO monitor");
        assert_eq!(snapshot.state, GpioMonitorState::Healthy);
        let events = snapshot.history_dropped + snapshot.recent_events.len() as u64;
        assert_eq!(events, gpio_packets - 1, "GPIO transitions lost or discontinuity observed");
        assert!(channel.nonzero_packets > 0, "no nonzero audio on a channel");
        results.push(json!({
            "outputPackets": channel.output_packets,
            "outputSequenceGaps": channel.output_lost,
            "outputDuplicateOrReordered": channel.output_reordered,
            "nonzeroPackets": channel.nonzero_packets,
            "outputPollingJitterMs": channel.jitter_ms,
            "maxSampledAppsrcBytes": channel.max_appsrc_bytes,
            "gpioTransitions": events,
        }));
    }
    let final_rss = rss_kib();
    peak_rss = peak_rss.max(final_rss);
    transition_pipeline(&encoder, gst::State::Null, "test_stop_failed").unwrap();
    for channel in &channels {
        let mut state = media.lock_pipelines().unwrap();
        let mut managed = state.pipelines.remove(&channel.pipeline).unwrap();
        detach_shared_branch(&mut state, channel.pipeline, &mut managed).unwrap();
        prune_source_group(&mut state, channel.source).unwrap();
    }
    println!("{}", json!({
        "requestedSeconds": duration.as_secs(),
        "elapsedSeconds": elapsed.as_secs_f64(),
        "inputAudioPacketsPerChannel": audio_packets,
        "inputGpioPacketsPerChannel": gpio_packets,
        "initialRssKiB": initial_rss,
        "finalRssKiB": final_rss,
        "peakSampledRssKiB": peak_rss,
        "rssSamples": rss_samples,
        "channels": results,
        "limitations": [
            "loopback media test; does not exercise control-plane availability",
            "input packet loss and nonfatal decoder errors are not directly measured",
            "output jitter includes user-space polling delays",
            "GPIO execution and audio alignment are not measured"
        ]
    }));
    assert!(elapsed >= duration);
}
