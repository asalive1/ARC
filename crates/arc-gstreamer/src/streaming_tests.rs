use std::{
    io::{Read, Write},
    net::{Ipv4Addr, TcpListener, UdpSocket},
    path::{Path, PathBuf},
    sync::atomic::AtomicBool,
    thread::{self, JoinHandle},
};

use super::*;

struct HttpFixture {
    root: PathBuf,
    port: u16,
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl HttpFixture {
    fn new() -> Self {
        let root = std::env::temp_dir().join(format!("arc-streaming-{}", Uuid::new_v4()));
        std::fs::create_dir(&root).unwrap();
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let port = listener.local_addr().unwrap().port();
        listener.set_nonblocking(true).unwrap();
        let stop = Arc::new(AtomicBool::new(false));
        let stopping = Arc::clone(&stop);
        let directory = root.clone();
        let thread = thread::spawn(move || {
            while !stopping.load(Ordering::Relaxed) {
                let (mut stream, _) = match listener.accept() {
                    Ok(connection) => connection,
                    Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                        thread::sleep(Duration::from_millis(5));
                        continue;
                    }
                    Err(error) => panic!("HTTP fixture accept failed: {error}"),
                };
                stream
                    .set_read_timeout(Some(Duration::from_secs(1)))
                    .unwrap();
                stream
                    .set_write_timeout(Some(Duration::from_secs(1)))
                    .unwrap();
                let mut request = Vec::new();
                while !request.ends_with(b"\r\n\r\n") && request.len() < 8192 {
                    let mut byte = [0];
                    if stream.read(&mut byte).unwrap() == 0 {
                        break;
                    }
                    request.push(byte[0]);
                }
                let request = String::from_utf8(request).unwrap();
                let name = request
                    .split_whitespace()
                    .nth(1)
                    .unwrap()
                    .trim_start_matches('/');
                assert!(!name.contains('/') && !name.contains('\\') && name != "..");
                let path = if name == "playlist.m3u8" {
                    directory.join("segment%05d.ts.m3u8")
                } else {
                    directory.join(name)
                };
                let (mut status, mut data) = match std::fs::read(path) {
                    Ok(data) => ("200 OK", data),
                    Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                        ("404 Not Found", Vec::new())
                    }
                    Err(error) => panic!("HTTP fixture read failed: {error}"),
                };
                let mut range_header = String::new();
                if status == "200 OK" {
                    if let Some(range) = request.lines().find_map(|line| {
                        line.to_ascii_lowercase()
                            .strip_prefix("range: bytes=")
                            .map(str::to_owned)
                    }) {
                        let (start, end) = range.split_once('-').unwrap();
                        let start: usize = start.parse().unwrap();
                        let end = if end.is_empty() {
                            data.len() - 1
                        } else {
                            end.parse::<usize>().unwrap().min(data.len() - 1)
                        };
                        assert!(start <= end);
                        status = "206 Partial Content";
                        range_header =
                            format!("Content-Range: bytes {start}-{end}/{}\r\n", data.len());
                        data = data[start..=end].to_vec();
                    }
                }
                let content_type = match Path::new(name).extension().and_then(|ext| ext.to_str()) {
                    Some("m3u8") => "application/vnd.apple.mpegurl",
                    Some("ts") => "video/mp2t",
                    Some("mp3") => "audio/mpeg",
                    Some("ogg") => "audio/ogg",
                    Some("aac") => "audio/aac",
                    _ => panic!("unexpected fixture request: {name}"),
                };
                let response = format!(
                    "HTTP/1.1 {status}\r\nContent-Type: {content_type}\r\n\
                     {range_header}Accept-Ranges: bytes\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", data.len(),
                );
                // A decoder may cancel an outstanding HTTP request when stopped.
                for bytes in [response.as_bytes(), data.as_slice()] {
                    if let Err(error) = stream.write_all(bytes) {
                        assert!(matches!(
                            error.kind(),
                            std::io::ErrorKind::BrokenPipe | std::io::ErrorKind::ConnectionReset
                        ));
                        break;
                    }
                }
            }
        });
        Self {
            root,
            port,
            stop,
            thread: Some(thread),
        }
    }

    fn uri(&self, name: &str) -> String {
        format!("http://127.0.0.1:{}/{name}", self.port)
    }
}

impl Drop for HttpFixture {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        self.thread.take().unwrap().join().unwrap();
        std::fs::remove_dir_all(&self.root).unwrap();
    }
}

fn specification(
    source: &SourceMediaProfile,
    destination: &DestinationMediaProfile,
    shared: bool,
) -> PipelineSpecification {
    PipelineSpecification {
        pipeline_id: Uuid::new_v4(),
        assignment_generation: 1,
        source_identity: shared.then(|| PipelineSourceIdentity {
            source_id: Uuid::new_v4(),
            source_revision: 1,
        }),
        requirements: estimate_pipeline_requirements(source, destination)
            .unwrap()
            .requirements,
        configuration: serde_json::json!({ "source": source, "destination": destination }),
    }
}

fn pcm_receiver() -> (gst::Pipeline, AppSink, u16) {
    let reservation = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let port = reservation.local_addr().unwrap().port();
    drop(reservation);
    let pipeline = parse_pipeline(&format!(
        "udpsrc address=127.0.0.1 port={port} \
         caps=\"application/x-rtp,media=audio,encoding-name=L16,clock-rate=48000,channels=2,payload=96\" ! \
         rtpL16depay ! appsink name=pcm sync=false async=false"
    )).unwrap();
    let sink = pipeline
        .by_name("pcm")
        .unwrap()
        .downcast::<AppSink>()
        .unwrap();
    transition_pipeline(&pipeline, gst::State::Playing, "test_start_failed").unwrap();
    (pipeline, sink, port)
}

async fn assert_pcm(sink: &AppSink) {
    tokio::time::timeout(Duration::from_secs(12), async {
        loop {
            if let Some(sample) = sink.try_pull_sample(gst::ClockTime::from_mseconds(20)) {
                let data = sample.buffer().unwrap().map_readable().unwrap();
                assert_eq!(data.len() % 4, 0);
                if data.iter().any(|byte| *byte != 0) {
                    break;
                }
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("HTTP input produces nonzero stereo L16 PCM");
}

fn assert_pcm_continuity(sink: &AppSink) {
    for window in 0..4 {
        let started = std::time::Instant::now();
        let mut bytes = 0;
        while started.elapsed() < Duration::from_secs(1) {
            if let Some(sample) = sink.try_pull_sample(gst::ClockTime::from_mseconds(20)) {
                bytes += sample.buffer().unwrap().size();
            }
        }
        assert!(
            (48_000..=320_000).contains(&bytes),
            "HLS PCM window {window} contained {bytes} bytes, expected continuously paced audio"
        );
    }
}

#[tokio::test]
async fn phase4_hls_input_plays_a_live_aac_playlist_over_http() {
    gst::init().unwrap();
    for shared in [false, true] {
        let fixture = HttpFixture::new();
        let media = GstreamerMediaPipeline::new().unwrap();
        let location = fixture.root.join("segment%05d.ts").to_str().unwrap().to_owned();
        let publisher = parse_pipeline(&format!(
            "audiotestsrc is-live=true ! audio/x-raw,rate=48000,channels=2 ! audioconvert ! \
             voaacenc ! aacparse ! hls.audio hlssink2 name=hls location={} playlist-location={} \
             target-duration=2 playlist-length=3 max-files=5",
            gst_string(&location).unwrap(),
            gst_string(&format!("{location}.m3u8")).unwrap(),
        ))
        .unwrap();
        transition_pipeline(&publisher, gst::State::Playing, "test_start_failed").unwrap();
        let playlist_path = fixture.root.join("segment%05d.ts.m3u8");
        tokio::time::timeout(Duration::from_secs(15), async {
            while !std::fs::read_to_string(&playlist_path).is_ok_and(|text| {
                text.lines().filter(|line| line.starts_with("#EXTINF:")).count() >= 3
            }) {
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
        })
        .await
        .expect("test publisher writes a three-segment playlist");
        let (receiver, sink, destination_port) = pcm_receiver();
        let input = specification(
            &SourceMediaProfile::Hls {
                uri: fixture.uri("playlist.m3u8"),
            },
            &DestinationMediaProfile::RtpL16 {
                address: Ipv4Addr::LOCALHOST.into(),
                port: destination_port,
                payload_type: 96,
                packet_time_us: None,
                network_interface: None,
            },
            shared,
        );
        let capabilities = media.worker_capabilities(false);
        assert!(capabilities.codecs.is_superset(&input.requirements.codecs));
        media.prepare(&input).await.unwrap();
        media.start(input.pipeline_id, 1).await.unwrap();
        assert_pcm(&sink).await;
        assert_pcm_continuity(&sink);
        media.stop(input.pipeline_id, 1).await.unwrap();
        transition_pipeline(&publisher, gst::State::Null, "test_stop_failed").unwrap();
        transition_pipeline(&receiver, gst::State::Null, "test_stop_failed").unwrap();
    }
}

fn free_udp_port() -> u16 {
    let reservation = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    reservation.local_addr().unwrap().port()
}

/// Receives MPEG-TS over UDP and decodes its audio to interleaved stereo S16LE.
fn mpeg_ts_receiver() -> (gst::Pipeline, AppSink, u16) {
    let port = free_udp_port();
    let pipeline = parse_pipeline(&format!(
        "udpsrc address=127.0.0.1 port={port} ! tsdemux name=demux \
         demux. ! queue ! decodebin ! audioconvert ! audioresample ! \
         audio/x-raw,format=S16LE,channels=2 ! appsink name=pcm sync=false async=false"
    ))
    .unwrap();
    let sink = pipeline.by_name("pcm").unwrap().downcast::<AppSink>().unwrap();
    // decodebin completes its asynchronous state change only once media arrives.
    pipeline.set_state(gst::State::Playing).unwrap();
    (pipeline, sink, port)
}

#[tokio::test]
async fn phase6_mpeg_ts_inputs_decode_the_selected_audio_pid_to_pcm_outputs() {
    gst::init().unwrap();
    let media = GstreamerMediaPipeline::new().unwrap();
    assert!(media.worker_capabilities(false).media_paths.contains("udp_mpeg_ts_to_rtp_l16"));
    for (shared, encoder) in [
        (false, "voaacenc ! aacparse"),
        (true, "lamemp3enc ! mpegaudioparse"),
    ] {
        let source_port = free_udp_port();
        // Request pad sink_300 places the audio on PID 300.
        let sender = parse_pipeline(&format!(
            "audiotestsrc is-live=true ! audio/x-raw,rate=48000,channels=2 ! audioconvert ! \
             {encoder} ! mux.sink_300 mpegtsmux name=mux alignment=7 ! \
             udpsink host=127.0.0.1 port={source_port} sync=false async=false"
        ))
        .unwrap();
        transition_pipeline(&sender, gst::State::Playing, "test_start_failed").unwrap();
        for (pid, plays) in [(None, true), (Some(300), true), (Some(301), false)] {
            let (receiver, sink, destination_port) = pcm_receiver();
            let route = specification(
                &SourceMediaProfile::UdpMpegTs {
                    bind_address: Ipv4Addr::LOCALHOST.into(),
                    port: source_port,
                    network_interface: None,
                    audio_pid: pid,
                },
                &DestinationMediaProfile::RtpL16 {
                    address: Ipv4Addr::LOCALHOST.into(),
                    port: destination_port,
                    payload_type: 96,
                    packet_time_us: None,
                    network_interface: None,
                },
                shared,
            );
            assert_eq!(
                media.worker_capabilities(false).media_paths.intersection(&route.requirements.media_paths).count(),
                route.requirements.media_paths.len()
            );
            media.prepare(&route).await.unwrap();
            media.start(route.pipeline_id, 1).await.unwrap();
            if plays {
                assert_pcm(&sink).await;
            } else {
                let observation = tokio::time::timeout(Duration::from_secs(10), async {
                    loop {
                        let observation = media.observe(route.pipeline_id).await.unwrap();
                        if observation.state == PipelineObservedState::Failed {
                            break observation;
                        }
                        tokio::time::sleep(Duration::from_millis(50)).await;
                    }
                })
                .await
                .expect("a missing audio PID fails the route");
                assert!(!observation.health_reasons.is_empty(), "{observation:?}");
            }
            media.stop(route.pipeline_id, 1).await.unwrap();
            transition_pipeline(&receiver, gst::State::Null, "test_stop_failed").unwrap();
        }
        transition_pipeline(&sender, gst::State::Null, "test_stop_failed").unwrap();
    }
}

#[tokio::test]
async fn phase6_pcm_inputs_encode_aac_and_mp3_for_mpeg_ts_outputs() {
    gst::init().unwrap();
    let media = GstreamerMediaPipeline::new().unwrap();
    let capabilities = media.worker_capabilities(false);
    assert!(capabilities.media_paths.contains("rtp_l16_to_udp_mpeg_ts"));
    for (shared, codec, bitrate) in [
        (false, None, None),
        (true, Some(arc_domain::MpegTsAudioCodec::Aac), Some(96)),
        (true, Some(arc_domain::MpegTsAudioCodec::Mp3), Some(192)),
    ] {
        let source_port = free_udp_port();
        let (receiver, sink, destination_port) = mpeg_ts_receiver();
        let route = specification(
            &SourceMediaProfile::RtpL16 {
                bind_address: Ipv4Addr::LOCALHOST.into(),
                port: source_port,
                payload_type: 96,
                network_interface: None,
            },
            &DestinationMediaProfile::UdpMpegTs {
                address: Ipv4Addr::LOCALHOST.into(),
                port: destination_port,
                network_interface: None,
                audio_codec: codec,
                audio_bitrate_kbps: bitrate,
            },
            shared,
        );
        assert!(capabilities.codecs.is_superset(&route.requirements.codecs));
        media.prepare(&route).await.unwrap();
        media.start(route.pipeline_id, 1).await.unwrap();
        let sender = parse_pipeline(&format!(
            "audiotestsrc is-live=true ! audio/x-raw,rate=48000,channels=2 ! \
             audioconvert ! audio/x-raw,format=S16BE ! rtpL16pay pt=96 ! \
             udpsink host=127.0.0.1 port={source_port} sync=false async=false"
        ))
        .unwrap();
        transition_pipeline(&sender, gst::State::Playing, "test_start_failed").unwrap();
        assert_pcm(&sink).await;
        media.stop(route.pipeline_id, 1).await.unwrap();
        transition_pipeline(&sender, gst::State::Null, "test_stop_failed").unwrap();
        transition_pipeline(&receiver, gst::State::Null, "test_stop_failed").unwrap();
    }
}

#[tokio::test]
async fn phase4_icecast_http_inputs_decode_aac_mp3_and_ogg_opus_in_shared_routes() {
    gst::init().unwrap();
    let fixture = HttpFixture::new();
    for (name, encoder) in [
        (
            "audio.aac",
            "voaacenc ! aacparse ! audio/mpeg,stream-format=adts",
        ),
        ("audio.mp3", "lamemp3enc ! mpegaudioparse"),
        ("audio.ogg", "opusenc ! oggmux"),
    ] {
        let generator = parse_pipeline(&format!(
            "audiotestsrc num-buffers=150 ! audio/x-raw,rate=48000,channels=2 ! \
             audioconvert ! {encoder} ! filesink location={}",
            gst_string(fixture.root.join(name).to_str().unwrap()).unwrap(),
        ))
        .unwrap();
        generator.set_state(gst::State::Playing).unwrap();
        let message = generator
            .bus()
            .unwrap()
            .timed_pop_filtered(
                gst::ClockTime::from_seconds(5),
                &[gst::MessageType::Eos, gst::MessageType::Error],
            )
            .expect("encoded HTTP fixture completes");
        assert!(
            matches!(message.view(), gst::MessageView::Eos(..)),
            "{message:?}"
        );
        transition_pipeline(&generator, gst::State::Null, "test_stop_failed").unwrap();
        let media = GstreamerMediaPipeline::new().unwrap();
        let (receiver, sink, port) = pcm_receiver();
        let route = specification(
            &SourceMediaProfile::Icecast {
                uri: fixture.uri(name),
            },
            &DestinationMediaProfile::RtpL16 {
                address: Ipv4Addr::LOCALHOST.into(),
                port,
                payload_type: 96,
                packet_time_us: None,
                network_interface: None,
            },
            true,
        );
        media.prepare(&route).await.unwrap();
        media.start(route.pipeline_id, 1).await.unwrap();
        assert_pcm(&sink).await;
        media.stop(route.pipeline_id, 1).await.unwrap();
        transition_pipeline(&receiver, gst::State::Null, "test_stop_failed").unwrap();
    }
}
