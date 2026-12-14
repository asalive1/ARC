use std::{
    io::{Read, Write},
    net::{Ipv4Addr, TcpListener, UdpSocket},
    path::{Path, PathBuf},
    sync::atomic::AtomicBool,
    thread::{self, JoinHandle},
};

use super::*;

#[cfg(unix)]
const ICECAST_PASSWORD: &str = r#"arc: p@ss/%?&"\end"#;

#[cfg(unix)]
struct IcecastFixture {
    root: PathBuf,
    port: u16,
    child: std::process::Child,
}

#[cfg(unix)]
impl IcecastFixture {
    async fn new() -> Self {
        use std::os::unix::fs::MetadataExt;
        let root = std::env::temp_dir().join(format!("arc-icecast-{}", Uuid::new_v4()));
        std::fs::create_dir(&root).unwrap();
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let port = listener.local_addr().unwrap().port();
        drop(listener);
        let config = root.join("icecast.xml");
        let password = ICECAST_PASSWORD.replace('&', "&amp;");
        std::fs::write(&config, format!(
            "<icecast><location>Isolated ARC test</location><admin>test@localhost</admin>\
             <limits><clients>16</clients><sources>8</sources><burst-size>4096</burst-size></limits>\
             <authentication><source-password>{password}</source-password>\
             <admin-user>admin</admin-user><admin-password>test-only</admin-password></authentication>\
             <mount><mount-name>/roundtrip-mp3</mount-name><username>source</username><password>{password}</password></mount>\
             <mount><mount-name>/roundtrip-opus</mount-name><username>source</username><password>{password}</password></mount>\
             <mount><mount-name>/recovery</mount-name><username>source</username><password>{password}</password></mount>\
             <mount><mount-name>/bad-auth</mount-name><username>source</username><password>{password}</password></mount>\
             <http-headers><header name='Connection' value='close' /></http-headers>\
             <hostname>127.0.0.1</hostname><listen-socket><port>{port}</port>\
             <bind-address>127.0.0.1</bind-address></listen-socket>\
             <paths><basedir>{root}</basedir><logdir>{root}</logdir></paths>\
             <logging><accesslog>access.log</accesslog><errorlog>error.log</errorlog><loglevel>2</loglevel></logging>\
             <security><chroot>0</chroot></security></icecast>", root = root.display(),
        )).unwrap();
        if std::fs::metadata(&root).unwrap().uid() == 0 {
            std::os::unix::fs::chown(&root, Some(65534), Some(65534)).unwrap();
        }
        let child = Self::spawn(&root);
        let mut server = Self { root, port, child };
        server.wait_ready().await;
        server
    }

    fn spawn(root: &Path) -> std::process::Child {
        use std::os::unix::{fs::MetadataExt, process::CommandExt};
        let mut command = std::process::Command::new("icecast2");
        command
            .arg("-c")
            .arg(root.join("icecast.xml"))
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null());
        if std::fs::metadata(root.join("icecast.xml")).unwrap().uid() == 0 {
            command.gid(65534).uid(65534);
        }
        command
            .spawn()
            .expect("install the isolated icecast2 test executable")
    }

    async fn wait_ready(&mut self) {
        tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                assert!(
                    self.child.try_wait().unwrap().is_none(),
                    "Icecast exited: {:?}",
                    std::fs::read_to_string(self.root.join("error.log"))
                );
                match tokio::net::TcpStream::connect((Ipv4Addr::LOCALHOST, self.port)).await {
                    Ok(_) => break,
                    Err(error) if error.kind() == std::io::ErrorKind::ConnectionRefused => {}
                    Err(error) => panic!("Icecast readiness failed: {error}"),
                }
                tokio::time::sleep(Duration::from_millis(25)).await;
            }
        })
        .await
        .expect("isolated Icecast is responsive");
    }

    fn stop(&mut self) {
        self.child.kill().unwrap();
        self.child.wait().unwrap();
    }

    async fn restart(&mut self) {
        self.child = Self::spawn(&self.root);
        self.wait_ready().await;
    }

    fn uri(&self, mount: &str) -> String {
        format!("http://127.0.0.1:{}{mount}", self.port)
    }

    async fn headers(&self, mount: &str) -> String {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        tokio::time::timeout(Duration::from_secs(3), async {
            let mut socket = tokio::net::TcpStream::connect((Ipv4Addr::LOCALHOST, self.port))
                .await
                .unwrap();
            socket
                .write_all(format!("GET {mount} HTTP/1.0\r\nHost: localhost\r\n\r\n").as_bytes())
                .await
                .unwrap();
            let mut header = Vec::new();
            while !header.ends_with(b"\r\n\r\n") {
                assert!(header.len() < 8192);
                let mut byte = [0];
                assert_eq!(socket.read(&mut byte).await.unwrap(), 1);
                header.push(byte[0]);
            }
            String::from_utf8(header).unwrap().to_ascii_lowercase()
        })
        .await
        .expect("Icecast responds to a listener")
    }

    async fn wait_mount(&self, mount: &str, present: bool) -> String {
        tokio::time::timeout(Duration::from_secs(8), async {
            loop {
                let headers = self.headers(mount).await;
                let status = headers.split_whitespace().nth(1).unwrap();
                assert!(matches!(status, "200" | "404"), "{headers}");
                if (status == "200") == present {
                    break headers;
                }
                tokio::time::sleep(Duration::from_millis(25)).await;
            }
        })
        .await
        .expect("Icecast source mount reaches the expected state")
    }

    async fn wait_for_metadata(&self, mount: &str) {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                let mut socket = tokio::net::TcpStream::connect((Ipv4Addr::LOCALHOST, self.port))
                    .await
                    .unwrap();
                socket.write_all(b"GET /admin/stats HTTP/1.0\r\nAuthorization: Basic YWRtaW46dGVzdC1vbmx5\r\n\r\n").await.unwrap();
                let mut response = Vec::new();
                socket.read_to_end(&mut response).await.unwrap();
                let response = String::from_utf8(response).unwrap();
                assert!(response.starts_with("HTTP/1.0 200") || response.starts_with("HTTP/1.1 200"));
                let source = format!("<source mount=\"{mount}\">");
                if response.split_once(&source).and_then(|(_, tail)| tail.split_once("</source>"))
                    .is_some_and(|(stats, _)| stats.contains("<title>Unknown - Unknown</title>"))
                {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
        }).await.expect("Icecast receives title metadata for the mount");
    }
}

#[cfg(unix)]
impl Drop for IcecastFixture {
    fn drop(&mut self) {
        if self.child.try_wait().unwrap().is_none() {
            self.child.kill().unwrap();
        }
        self.child.wait().unwrap();
        std::fs::remove_dir_all(&self.root).unwrap();
    }
}

#[cfg(unix)]
fn test_rtp_sender(port: u16) -> gst::Pipeline {
    parse_pipeline(&format!(
        "audiotestsrc is-live=true ! audio/x-raw,rate=48000,channels=2 ! \
         audioconvert ! audio/x-raw,format=S16BE ! rtpL16pay pt=96 ! \
         udpsink host=127.0.0.1 port={port} sync=false async=false"
    ))
    .unwrap()
}

#[cfg(unix)]
#[tokio::test]
#[ignore = "requires an isolated local icecast2 executable and encoding plugins"]
async fn icecast_publishing_round_trips_mp3_and_ogg_opus_and_restarts() {
    gst::init().unwrap();
    let server = IcecastFixture::new().await;
    for shared in [false, true] {
        for codec in [
            arc_domain::StreamingCodec::Mp3,
            arc_domain::StreamingCodec::Opus,
        ] {
            let media = GstreamerMediaPipeline::new().unwrap();
            let reservation = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
            let port = reservation.local_addr().unwrap().port();
            drop(reservation);
            let source = SourceMediaProfile::RtpL16 {
                bind_address: Ipv4Addr::LOCALHOST.into(),
                port,
                payload_type: 96,
                network_interface: None,
            };
            let mount = match codec {
                arc_domain::StreamingCodec::Mp3 => "/roundtrip-mp3",
                arc_domain::StreamingCodec::Opus => "/roundtrip-opus",
                _ => unreachable!(),
            }.to_owned();
            let mut output = specification(
                &source,
                &DestinationMediaProfile::Icecast {
                    host: "127.0.0.1".to_owned(),
                    port: server.port,
                    mount: mount.clone(),
                    username: "source".to_owned(),
                    password: ICECAST_PASSWORD.to_owned(),
                    codec,
                },
                shared,
            );
            let capabilities = media.worker_capabilities(false);
            assert!(capabilities.destination_adapters.contains("icecast"));
            assert!(capabilities.codecs.is_superset(&output.requirements.codecs));
            let sender = test_rtp_sender(port);
            let (receiver, sink, destination_port) = pcm_receiver();
            let mut input = specification(
                &SourceMediaProfile::Icecast {
                    uri: server.uri(&mount),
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
            let (sibling_receiver, sibling_sink, sibling_port) = pcm_receiver();
            let mut sibling = specification(
                &source,
                &DestinationMediaProfile::RtpL16 {
                    address: Ipv4Addr::LOCALHOST.into(),
                    port: sibling_port,
                    payload_type: 96,
                    packet_time_us: None,
                    network_interface: None,
                },
                shared,
            );
            sibling.source_identity = output.source_identity;
            for generation in 1..=2 {
                output.assignment_generation = generation;
                input.assignment_generation = generation;
                media.prepare(&output).await.unwrap();
                media.start(output.pipeline_id, generation).await.unwrap();
                if generation == 1 {
                    assert!(matches!(
                        media.observe(output.pipeline_id).await.unwrap().state,
                        PipelineObservedState::Preparing
                    ));
                    if shared && codec == arc_domain::StreamingCodec::Opus {
                        tokio::time::sleep(Duration::from_secs(6)).await;
                        assert!(matches!(
                            media.observe(output.pipeline_id).await.unwrap().state,
                            PipelineObservedState::Preparing
                        ));
                    }
                }
                transition_pipeline(&sender, gst::State::Playing, "test_start_failed").unwrap();
                let headers = server.wait_mount(&mount, true).await;
                assert!(
                    match codec {
                        arc_domain::StreamingCodec::Mp3 =>
                            headers.contains("content-type: audio/mpeg"),
                        arc_domain::StreamingCodec::Opus =>
                            headers.contains("content-type: application/ogg")
                                || headers.contains("content-type: audio/ogg"),
                        _ => unreachable!(),
                    },
                    "{headers}"
                );
                if shared && generation == 1 {
                    media.prepare(&sibling).await.unwrap();
                    media.start(sibling.pipeline_id, 1).await.unwrap();
                }
                media.prepare(&input).await.unwrap();
                media.start(input.pipeline_id, generation).await.unwrap();
                assert_pcm(&sink).await;
                assert!(matches!(
                    media.observe(output.pipeline_id).await.unwrap().state,
                    PipelineObservedState::Running
                ));
                if codec == arc_domain::StreamingCodec::Mp3 {
                    server.wait_for_metadata(&mount).await;
                }
                media.stop(input.pipeline_id, generation).await.unwrap();
                media.stop(output.pipeline_id, generation).await.unwrap();
                media.stop(output.pipeline_id, generation).await.unwrap();
                server.wait_mount(&mount, false).await;
                if shared {
                    while sibling_sink.try_pull_sample(gst::ClockTime::ZERO).is_some() {}
                    assert_pcm(&sibling_sink).await;
                }
            }
            if shared {
                media.stop(sibling.pipeline_id, 1).await.unwrap();
            }
            transition_pipeline(&sender, gst::State::Null, "test_stop_failed").unwrap();
            transition_pipeline(&receiver, gst::State::Null, "test_stop_failed").unwrap();
            transition_pipeline(&sibling_receiver, gst::State::Null, "test_stop_failed").unwrap();
        }
    }
}

#[cfg(unix)]
#[tokio::test]
#[ignore = "requires an isolated local icecast2 executable and encoding plugins"]
async fn icecast_publishing_rejects_bad_authentication_without_stopping_a_sibling() {
    gst::init().unwrap();
    let server = IcecastFixture::new().await;
    let media = GstreamerMediaPipeline::new().unwrap();
    let reservation = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let port = reservation.local_addr().unwrap().port();
    drop(reservation);
    let source = SourceMediaProfile::RtpL16 {
        bind_address: Ipv4Addr::LOCALHOST.into(),
        port,
        payload_type: 96,
        network_interface: None,
    };
    let (receiver, sink, destination_port) = pcm_receiver();
    let sibling = specification(
        &source,
        &DestinationMediaProfile::RtpL16 {
            address: Ipv4Addr::LOCALHOST.into(),
            port: destination_port,
            payload_type: 96,
            packet_time_us: None,
            network_interface: None,
        },
        true,
    );
    media.prepare(&sibling).await.unwrap();
    media.start(sibling.pipeline_id, 1).await.unwrap();
    let sender = test_rtp_sender(port);
    transition_pipeline(&sender, gst::State::Playing, "test_start_failed").unwrap();
    assert_pcm(&sink).await;
    let mut invalid = specification(
        &source,
        &DestinationMediaProfile::Icecast {
            host: "127.0.0.1".to_owned(),
            port: server.port,
            mount: "/bad-auth".to_owned(),
            username: "source".to_owned(),
            password: "incorrect".to_owned(),
            codec: arc_domain::StreamingCodec::Mp3,
        },
        true,
    );
    invalid.source_identity = sibling.source_identity;
    media.prepare(&invalid).await.unwrap();
    media.start(invalid.pipeline_id, 1).await.unwrap();
    tokio::time::timeout(Duration::from_secs(8), async {
        loop {
            let observation = media.observe(invalid.pipeline_id).await.unwrap();
            assert!(matches!(
                observation.state,
                PipelineObservedState::Preparing | PipelineObservedState::Failed
            ));
            if matches!(observation.state, PipelineObservedState::Failed) {
                assert!(!observation.health_reasons.is_empty());
                assert!(!media.streaming_failure_is_retryable(invalid.pipeline_id, 1).unwrap(),
                    "connection error: {:?}", media.lock_pipelines().unwrap().pipelines.get(&invalid.pipeline_id).unwrap().icecast_problem.as_ref().map(|value| value.load(Ordering::Acquire)));
                break;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
    })
    .await
    .expect("incorrect credentials produce an explicit media failure");
    server.wait_mount("/bad-auth", false).await;
    while sink.try_pull_sample(gst::ClockTime::ZERO).is_some() {}
    assert_pcm(&sink).await;
    assert!(matches!(
        media.observe(sibling.pipeline_id).await.unwrap().state,
        PipelineObservedState::Running
    ));
    media.stop(invalid.pipeline_id, 1).await.unwrap();
    media.stop(sibling.pipeline_id, 1).await.unwrap();
    transition_pipeline(&sender, gst::State::Null, "test_stop_failed").unwrap();
    transition_pipeline(&receiver, gst::State::Null, "test_stop_failed").unwrap();
}

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "requires GStreamer Icecast and MP3 plugins"]
async fn icecast_probe_auth_challenge_is_reported_as_socket_failure() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let server = tokio::net::TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
    let server_port = server.local_addr().unwrap().port();
    let rejected = tokio::spawn(async move {
        let (mut socket, _) = server.accept().await.unwrap();
        let mut headers = Vec::new();
        while !headers.ends_with(b"\r\n\r\n") {
            assert!(headers.len() < 8192);
            let mut byte = [0];
            assert_eq!(socket.read(&mut byte).await.unwrap(), 1);
            headers.push(byte[0]);
        }
        assert!(headers.starts_with(b"OPTIONS "));
        socket.write_all(b"HTTP/1.0 401 Unauthorized\r\nContent-Length: 0\r\n\r\n").await.unwrap();
    });
    let reservation = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let port = reservation.local_addr().unwrap().port();
    drop(reservation);
    let output = specification(
        &SourceMediaProfile::RtpL16 {
            bind_address: Ipv4Addr::LOCALHOST.into(), port, payload_type: 96,
            network_interface: None,
        },
        &DestinationMediaProfile::Icecast {
            host: "127.0.0.1".to_owned(), port: server_port, mount: "/radio".to_owned(),
            username: "source".to_owned(), password: "incorrect".to_owned(),
            codec: arc_domain::StreamingCodec::Mp3,
        },
        false,
    );
    let media = GstreamerMediaPipeline::new().unwrap();
    media.prepare(&output).await.unwrap();
    media.start(output.pipeline_id, 1).await.unwrap();
    let sender = test_rtp_sender(port);
    transition_pipeline(&sender, gst::State::Playing, "test_start_failed").unwrap();
    tokio::time::timeout(Duration::from_secs(8), async {
        loop {
            if matches!(media.observe(output.pipeline_id).await.unwrap().state, PipelineObservedState::Failed) {
                let retryable = media.streaming_failure_is_retryable(output.pipeline_id, 1).unwrap();
                let code = media.lock_pipelines().unwrap().pipelines[&output.pipeline_id]
                    .icecast_problem.as_ref().unwrap().load(Ordering::Acquire);
                assert!(retryable, "the probe challenge no longer yields a retryable socket error, libshout code {code}");
                break;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
    }).await.expect("HTTP 401 reaches Failed");
    rejected.await.unwrap();
    media.stop(output.pipeline_id, 1).await.unwrap();
    transition_pipeline(&sender, gst::State::Null, "test_stop_failed").unwrap();
}

#[cfg(unix)]
#[tokio::test]
#[ignore = "requires an isolated local icecast2 executable and encoding plugins"]
async fn icecast_transient_failure_can_recover_without_restarting_siblings() {
    gst::init().unwrap();
    for (shared, codec) in [
        (false, arc_domain::StreamingCodec::Mp3),
        (true, arc_domain::StreamingCodec::Opus),
    ] {
        let mut server = IcecastFixture::new().await;
        let media = GstreamerMediaPipeline::new().unwrap();
        let reservation = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let port = reservation.local_addr().unwrap().port();
        drop(reservation);
        let source = SourceMediaProfile::RtpL16 {
            bind_address: Ipv4Addr::LOCALHOST.into(), port, payload_type: 96,
            network_interface: None,
        };
        let output = specification(&source, &DestinationMediaProfile::Icecast {
            host: "127.0.0.1".to_owned(), port: server.port, mount: "/recovery".to_owned(),
            username: "source".to_owned(), password: ICECAST_PASSWORD.to_owned(), codec,
        }, shared);
        let (receiver, sink, sibling_port) = pcm_receiver();
        let mut sibling = specification(&source, &DestinationMediaProfile::RtpL16 {
            address: Ipv4Addr::LOCALHOST.into(), port: sibling_port, payload_type: 96,
            packet_time_us: None,
            network_interface: None,
        }, shared);
        sibling.source_identity = output.source_identity;
        media.prepare(&output).await.unwrap();
        media.start(output.pipeline_id, 1).await.unwrap();
        if shared {
            media.prepare(&sibling).await.unwrap();
            media.start(sibling.pipeline_id, 1).await.unwrap();
        }
        let sender = test_rtp_sender(port);
        transition_pipeline(&sender, gst::State::Playing, "test_start_failed").unwrap();
        server.wait_mount("/recovery", true).await;
        tokio::time::timeout(Duration::from_secs(8), async {
            while !matches!(media.observe(output.pipeline_id).await.unwrap().state, PipelineObservedState::Running) {
                tokio::time::sleep(Duration::from_millis(25)).await;
            }
        }).await.expect("Icecast reaches Running before the outage");
        server.stop();
        tokio::time::timeout(Duration::from_secs(20), async {
            while !matches!(media.observe(output.pipeline_id).await.unwrap().state, PipelineObservedState::Failed) {
                tokio::time::sleep(Duration::from_millis(25)).await;
            }
        }).await.expect("Icecast disconnect is observed");
        assert!(media.streaming_failure_is_retryable(output.pipeline_id, 1).unwrap());
        if shared {
            while sink.try_pull_sample(gst::ClockTime::ZERO).is_some() {}
            assert_pcm(&sink).await;
        }
        server.restart().await;
        media.recover_stream(&output).await.unwrap();
        server.wait_mount("/recovery", true).await;
        tokio::time::timeout(Duration::from_secs(8), async {
            while !matches!(media.observe(output.pipeline_id).await.unwrap().state, PipelineObservedState::Running) {
                tokio::time::sleep(Duration::from_millis(25)).await;
            }
        }).await.expect("Icecast returns to Running after recovery");
        let (playback, decoded, playback_port) = pcm_receiver();
        let input = specification(
            &SourceMediaProfile::Icecast { uri: server.uri("/recovery") },
            &DestinationMediaProfile::RtpL16 {
                address: Ipv4Addr::LOCALHOST.into(), port: playback_port, payload_type: 96,
                packet_time_us: None,
                network_interface: None,
            },
            false,
        );
        media.prepare(&input).await.unwrap();
        media.start(input.pipeline_id, 1).await.unwrap();
        assert_pcm(&decoded).await;
        media.stop(input.pipeline_id, 1).await.unwrap();
        transition_pipeline(&playback, gst::State::Null, "test_stop_failed").unwrap();
        if shared {
            while sink.try_pull_sample(gst::ClockTime::ZERO).is_some() {}
            assert_pcm(&sink).await;
            media.stop(sibling.pipeline_id, 1).await.unwrap();
        }
        media.stop(output.pipeline_id, 1).await.unwrap();
        assert_eq!(media.recover_stream(&output).await.unwrap_err().code, "stream_recovery_stale");
        transition_pipeline(&sender, gst::State::Null, "test_stop_failed").unwrap();
        transition_pipeline(&receiver, gst::State::Null, "test_stop_failed").unwrap();
    }
}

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
async fn phase4_hls_publishes_numbered_aac_segments_and_plays_over_http() {
    gst::init().unwrap();
    for shared in [false, true] {
        let fixture = HttpFixture::new();
        let media = GstreamerMediaPipeline::new().unwrap();
        let reservation = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let port = reservation.local_addr().unwrap().port();
        drop(reservation);
        let source = SourceMediaProfile::RtpL16 {
            bind_address: Ipv4Addr::LOCALHOST.into(),
            port,
            payload_type: 96,
            network_interface: None,
        };
        let location = fixture
            .root
            .join("segment%05d.ts")
            .to_str()
            .unwrap()
            .to_owned();
        let output = specification(&source, &DestinationMediaProfile::Hls { location }, shared);
        let capabilities = media.worker_capabilities(false);
        assert!(capabilities.destination_adapters.contains("hls"));
        assert!(capabilities.codecs.is_superset(&output.requirements.codecs));
        media.prepare(&output).await.unwrap();
        let sender = parse_pipeline(&format!(
            "audiotestsrc is-live=true ! audio/x-raw,rate=48000,channels=2 ! \
             audioconvert ! audio/x-raw,format=S16BE ! rtpL16pay pt=96 ! \
             udpsink host=127.0.0.1 port={port} sync=false async=false"
        ))
        .unwrap();
        transition_pipeline(&sender, gst::State::Playing, "test_start_failed").unwrap();
        media.start(output.pipeline_id, 1).await.unwrap();
        let playlist_path = fixture.root.join("segment%05d.ts.m3u8");
        let playlist = tokio::time::timeout(Duration::from_secs(15), async {
            loop {
                let observation = media.observe(output.pipeline_id).await.unwrap();
                assert!(
                    matches!(
                        observation.state,
                        PipelineObservedState::Preparing | PipelineObservedState::Running
                    ),
                    "{observation:?}"
                );
                match std::fs::read_to_string(&playlist_path) {
                    Ok(text)
                        if text
                            .lines()
                            .filter(|line| line.starts_with("#EXTINF:"))
                            .count()
                            >= 3 =>
                    {
                        break text
                    }
                    Ok(_) => {}
                    Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                    Err(error) => panic!("playlist read failed: {error}"),
                }
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
        })
        .await
        .expect("HLS publishes a three-segment playlist");
        assert!(playlist.starts_with("#EXTM3U"));
        let segments: Vec<_> = playlist
            .lines()
            .filter(|line| !line.is_empty() && !line.starts_with('#'))
            .collect();
        assert_eq!(segments.len(), 3);
        for name in segments {
            let segment = std::fs::read(fixture.root.join(name)).unwrap();
            assert!(!segment.is_empty() && segment.len() % 188 == 0);
            assert!(segment.chunks_exact(188).all(|packet| packet[0] == 0x47));
        }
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
        assert!(capabilities.codecs.is_superset(&input.requirements.codecs));
        media.prepare(&input).await.unwrap();
        media.start(input.pipeline_id, 1).await.unwrap();
        assert_pcm(&sink).await;
        assert_pcm_continuity(&sink);
        media.stop(input.pipeline_id, 1).await.unwrap();
        assert!(matches!(
            media.observe(output.pipeline_id).await.unwrap().state,
            PipelineObservedState::Running
        ));
        tokio::time::timeout(Duration::from_secs(20), async {
            while !fixture.root.join("segment00006.ts").exists()
                || fixture.root.join("segment00000.ts").exists()
            {
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
        })
        .await
        .expect("segment rollover removes the oldest file beyond the retention limit");
        media.stop(output.pipeline_id, 1).await.unwrap();
        transition_pipeline(&sender, gst::State::Null, "test_stop_failed").unwrap();
        transition_pipeline(&receiver, gst::State::Null, "test_stop_failed").unwrap();
        let files = std::fs::read_dir(&fixture.root)
            .unwrap()
            .map(|file| file.unwrap().path())
            .filter(|file| file.extension().is_some_and(|ext| ext == "ts"))
            .count();
        assert!(
            files <= 6,
            "retained {files} HLS segments (five completed plus an open fragment)"
        );
    }
}

#[tokio::test]
async fn phase4_hls_idle_start_stop_delayed_audio_and_gap_recovery() {
    gst::init().unwrap();
    for shared in [false, true] {
        let fixture = HttpFixture::new();
        let media = GstreamerMediaPipeline::new().unwrap();
        let reservation = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let port = reservation.local_addr().unwrap().port();
        drop(reservation);
        let source = SourceMediaProfile::RtpL16 {
            bind_address: Ipv4Addr::LOCALHOST.into(),
            port,
            payload_type: 96,
            network_interface: None,
        };
        let mut output = specification(
            &source,
            &DestinationMediaProfile::Hls {
                location: fixture
                    .root
                    .join("segment%05d.ts")
                    .to_str()
                    .unwrap()
                    .to_owned(),
            },
            shared,
        );
        media.prepare(&output).await.unwrap();
        let began = std::time::Instant::now();
        media.start(output.pipeline_id, 1).await.unwrap();
        assert!(
            began.elapsed() < Duration::from_secs(1),
            "idle Start must not block control"
        );
        tokio::time::sleep(Duration::from_secs(6)).await;
        assert!(matches!(
            media.observe(output.pipeline_id).await.unwrap().state,
            PipelineObservedState::Preparing
        ));
        assert!(
            !fixture.root.join("segment00000.ts").exists(),
            "no fabricated audio"
        );
        let began = std::time::Instant::now();
        media.stop(output.pipeline_id, 1).await.unwrap();
        media.stop(output.pipeline_id, 1).await.unwrap();
        assert!(
            began.elapsed() < Duration::from_secs(1),
            "idle Stop must be responsive"
        );
        drop(
            UdpSocket::bind((Ipv4Addr::LOCALHOST, port))
                .expect("idle Stop releases the source socket"),
        );

        output.assignment_generation = 2;
        media.prepare(&output).await.unwrap();
        media.start(output.pipeline_id, 2).await.unwrap();
        let (sibling_receiver, sibling_sink, sibling_port) = pcm_receiver();
        let mut sibling = specification(
            &source,
            &DestinationMediaProfile::RtpL16 {
                address: Ipv4Addr::LOCALHOST.into(),
                port: sibling_port,
                payload_type: 96,
                packet_time_us: None,
                network_interface: None,
            },
            shared,
        );
        sibling.source_identity = output.source_identity;
        if shared {
            media.prepare(&sibling).await.unwrap();
            media.start(sibling.pipeline_id, 1).await.unwrap();
        }
        let sender = parse_pipeline(&format!(
            "audiotestsrc is-live=true ! audio/x-raw,rate=48000,channels=2 ! \
             audioconvert ! audio/x-raw,format=S16BE ! rtpL16pay pt=96 ! \
             valve name=signal drop=true ! udpsink host=127.0.0.1 port={port} sync=false async=false"
        )).unwrap();
        transition_pipeline(&sender, gst::State::Playing, "test_start_failed").unwrap();
        let signal = sender.by_name("signal").unwrap();
        signal.set_property("drop", false);
        let playlist_path = fixture.root.join("segment%05d.ts.m3u8");
        tokio::time::timeout(Duration::from_secs(12), async {
            loop {
                let ready = matches!(
                    media.observe(output.pipeline_id).await.unwrap().state,
                    PipelineObservedState::Running
                );
                if ready
                    && std::fs::read_to_string(&playlist_path)
                        .is_ok_and(|text| text.matches("#EXTINF:").count() >= 2)
                {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
        })
        .await
        .expect("delayed real audio starts HLS");
        if shared {
            assert_pcm(&sibling_sink).await;
        }
        signal.set_property("drop", true);
        tokio::time::sleep(Duration::from_millis(750)).await;
        let before_gap = std::fs::read_to_string(&playlist_path).unwrap();
        tokio::time::sleep(Duration::from_secs(3)).await;
        assert_eq!(
            std::fs::read_to_string(&playlist_path).unwrap(),
            before_gap,
            "no segments without source audio"
        );
        assert!(matches!(
            media.observe(output.pipeline_id).await.unwrap().state,
            PipelineObservedState::Running
        ));
        signal.set_property("drop", false);
        tokio::time::timeout(Duration::from_secs(12), async {
            while std::fs::read_to_string(&playlist_path).unwrap() == before_gap {
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
        })
        .await
        .expect("HLS publishes again after the source gap");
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
        media.prepare(&input).await.unwrap();
        media.start(input.pipeline_id, 1).await.unwrap();
        assert_pcm(&sink).await;
        media.stop(input.pipeline_id, 1).await.unwrap();
        media.stop(output.pipeline_id, 2).await.unwrap();
        if shared {
            while sibling_sink.try_pull_sample(gst::ClockTime::ZERO).is_some() {}
            assert!(matches!(
                media.observe(sibling.pipeline_id).await.unwrap().state,
                PipelineObservedState::Running
            ));
            assert_pcm(&sibling_sink).await;
            media.stop(sibling.pipeline_id, 1).await.unwrap();
        }
        transition_pipeline(&sender, gst::State::Null, "test_stop_failed").unwrap();
        transition_pipeline(&receiver, gst::State::Null, "test_stop_failed").unwrap();
        transition_pipeline(&sibling_receiver, gst::State::Null, "test_stop_failed").unwrap();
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
