use std::{
    io::{BufRead, BufReader, Write},
    net::Ipv4Addr,
    path::PathBuf,
    process::{Child, ChildStdin, Command, Stdio},
    str::FromStr,
    sync::Arc,
    time::Duration,
};

#[cfg(target_os = "linux")]
use std::path::Path;

use arc_domain::{
    estimate_pipeline_requirements, Architecture, DestinationMediaProfile, Platform,
    SourceMediaProfile, WorkerCapabilities,
};
use arc_gstreamer::GstreamerMediaPipeline;
use arc_infrastructure::{
    assignments::PgAssignments,
    catalog,
    postgres::{connect_postgres, migrate, PgPool},
    worker_registry::PgWorkerRegistry,
};
use arc_worker::{local_worker, WorkerRegistry};
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};
use tokio::{
    net::{TcpListener, TcpStream, UdpSocket},
    sync::{mpsc, watch},
    task::{JoinHandle, JoinSet},
};

use super::*;

const DEADLINE: Duration = Duration::from_secs(10);
const MARKER: &str = "OWNERSHIP_TEST:";

struct ProcessFenceFiles {
    directory: PathBuf,
    lock: PathBuf,
    host: PathBuf,
}

impl ProcessFenceFiles {
    fn new() -> Self {
        let directory = std::env::temp_dir().join(format!("arc-output-fence-{}", Uuid::new_v4()));
        std::fs::create_dir(&directory).unwrap();
        let lock = directory.join("worker.lock");
        let host = directory.join("host-id");
        std::fs::write(&lock, b"").unwrap();
        std::fs::write(&host, Uuid::new_v4().to_string()).unwrap();
        Self {
            directory,
            lock,
            host,
        }
    }
}

impl Drop for ProcessFenceFiles {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.lock);
        let _ = std::fs::remove_file(&self.host);
        let _ = std::fs::remove_dir(&self.directory);
    }
}

struct TestTask(JoinHandle<()>);

impl Drop for TestTask {
    fn drop(&mut self) {
        self.0.abort();
    }
}

struct DatabaseProxy {
    port: u16,
    partition: watch::Sender<bool>,
    _task: TestTask,
}

impl DatabaseProxy {
    async fn start(url: &str) -> Self {
        let options = PgConnectOptions::from_str(url).unwrap();
        let backend = (options.get_host().to_owned(), options.get_port());
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let (partition, mut blocked) = watch::channel(false);
        let task = tokio::spawn(async move {
            let mut connections = JoinSet::new();
            loop {
                tokio::select! {
                    incoming = listener.accept() => {
                        let (mut client, _) = incoming.unwrap();
                        if *blocked.borrow_and_update() { continue; }
                        let backend = backend.clone();
                        let mut blocked = blocked.clone();
                        connections.spawn(async move {
                            let mut server = TcpStream::connect(backend).await.unwrap();
                            tokio::select! {
                                result = tokio::io::copy_bidirectional(&mut client, &mut server) => {
                                    // Reset/EOF is expected when the test partitions a connection.
                                    if let Err(error) = result {
                                        eprintln!("test database relay closed: {error}");
                                    }
                                }
                                _ = blocked.changed() => {}
                            }
                        });
                    }
                    finished = connections.join_next(), if !connections.is_empty() => {
                        finished.unwrap().unwrap();
                    }
                }
            }
        });
        Self {
            port,
            partition,
            _task: TestTask(task),
        }
    }
}

struct Publisher {
    child: Child,
    input: Option<ChildStdin>,
    events: mpsc::Receiver<String>,
}

impl Publisher {
    async fn spawn(
        schema: &str,
        proxy: u16,
        worker: Uuid,
        incarnation: Uuid,
        spec: &PipelineSpecification,
        process_fence: Option<&ProcessFenceFiles>,
    ) -> Self {
        let mut command = Command::new(std::env::current_exe().unwrap());
        command
            .args([
                "--ignored",
                "--exact",
                "output_ownership::media_tests::real_output_child",
                "--nocapture",
            ])
            .env("ARC_OUTPUT_TEST_SCHEMA", schema)
            .env("ARC_OUTPUT_TEST_PROXY_PORT", proxy.to_string())
            .env("ARC_OUTPUT_TEST_WORKER", worker.to_string())
            .env("ARC_OUTPUT_TEST_INCARNATION", incarnation.to_string())
            .env("ARC_OUTPUT_TEST_SPEC", serde_json::to_string(spec).unwrap())
            .stdin(Stdio::piped())
            .stdout(Stdio::piped());
        if let Some(fence) = process_fence {
            command
                .env("ARC_OUTPUT_TEST_LOCK", &fence.lock)
                .env("ARC_OUTPUT_TEST_HOST_ID", &fence.host);
        }
        let mut child = command.spawn().unwrap();
        let input = child.stdin.take().unwrap();
        let output = child.stdout.take().unwrap();
        let (events, receiver) = mpsc::channel(8);
        tokio::task::spawn_blocking(move || {
            for line in BufReader::new(output).lines() {
                let line = line.unwrap();
                if let Some(event) = line.strip_prefix(MARKER) {
                    if events.blocking_send(event.to_owned()).is_err() {
                        break;
                    }
                }
            }
        });
        let mut publisher = Self {
            child,
            input: Some(input),
            events: receiver,
        };
        publisher.expect("READY").await;
        publisher
    }

    async fn command(&mut self, command: &str, expected: &str) {
        writeln!(self.input.as_mut().unwrap(), "{command}").unwrap();
        self.input.as_mut().unwrap().flush().unwrap();
        self.expect(expected).await;
    }

    async fn expect(&mut self, expected: &str) {
        let event = tokio::time::timeout(DEADLINE, self.events.recv())
            .await
            .unwrap()
            .expect("publisher exited without an acknowledgement");
        assert_eq!(event, expected);
    }

    fn kill_and_wait(&mut self) {
        self.child.kill().unwrap();
        self.child.wait().unwrap();
        self.input.take();
    }
}

impl Drop for Publisher {
    fn drop(&mut self) {
        self.input.take();
        if self.child.try_wait().ok().flatten().is_none() {
            let _ = self.child.kill();
        }
        let _ = self.child.wait();
    }
}

async fn isolated_pool(schema: &str, proxy: Option<u16>) -> PgPool {
    let mut options = PgConnectOptions::from_str(&std::env::var("DATABASE_URL").unwrap()).unwrap();
    if let Some(port) = proxy {
        options = options.host("127.0.0.1").port(port);
    }
    PgPoolOptions::new()
        .acquire_timeout(Duration::from_secs(2))
        .after_connect({
            let schema = schema.to_owned();
            move |connection, _| {
                let schema = schema.clone();
                Box::pin(async move {
                    sqlx::query("SELECT set_config('search_path', $1, false)")
                        .bind(schema)
                        .execute(connection)
                        .await?;
                    Ok(())
                })
            }
        })
        .connect_with(options)
        .await
        .unwrap()
}

#[tokio::test]
#[ignore = "child helper for the isolated real-output ownership test"]
async fn real_output_child() {
    let schema = std::env::var("ARC_OUTPUT_TEST_SCHEMA").unwrap();
    let proxy = std::env::var("ARC_OUTPUT_TEST_PROXY_PORT")
        .unwrap()
        .parse()
        .unwrap();
    let worker = std::env::var("ARC_OUTPUT_TEST_WORKER")
        .unwrap()
        .parse()
        .unwrap();
    let incarnation = std::env::var("ARC_OUTPUT_TEST_INCARNATION")
        .unwrap()
        .parse()
        .unwrap();
    let spec: PipelineSpecification =
        serde_json::from_str(&std::env::var("ARC_OUTPUT_TEST_SPEC").unwrap()).unwrap();
    let pool = isolated_pool(&schema, Some(proxy)).await;
    let ownership = Arc::new(PgOutputOwnership::new(pool, worker, incarnation).unwrap());
    #[cfg(target_os = "linux")]
    let process_fence = std::env::var("ARC_OUTPUT_TEST_LOCK").ok().map(|lock| {
        arc_worker::WorkerProcessFence::acquire(
            Path::new(&lock),
            Path::new(&std::env::var("ARC_TEST_HOST_PROC").unwrap()),
            Path::new(&std::env::var("ARC_OUTPUT_TEST_HOST_ID").unwrap()),
        )
        .unwrap()
    });
    #[cfg(target_os = "linux")]
    if let Some(fence) = &process_fence {
        ownership
            .enroll_fenced(true, fence.identity(), |previous| {
                fence.previous_process_terminated(previous)
            })
            .await
            .unwrap();
    } else {
        ownership.enroll(true).await.unwrap();
    }
    #[cfg(not(target_os = "linux"))]
    ownership.enroll(true).await.unwrap();
    let media =
        OutputOwnedMediaPipeline::new(Arc::new(GstreamerMediaPipeline::new().unwrap()), ownership);
    let (input, mut commands) = mpsc::channel(8);
    tokio::task::spawn_blocking(move || {
        for command in std::io::stdin().lock().lines() {
            if input.blocking_send(command.unwrap()).is_err() {
                break;
            }
        }
    });
    println!("{MARKER}READY");
    tokio::time::timeout(Duration::from_secs(90), async {
        while let Some(command) = commands.recv().await {
            let result = match command.as_str() {
                "START" => match media.prepare(&spec).await {
                    Ok(()) => {
                        media
                            .start(spec.pipeline_id, spec.assignment_generation)
                            .await
                    }
                    Err(error) => Err(error),
                },
                "RETRY" => {
                    media
                        .start(spec.pipeline_id, spec.assignment_generation)
                        .await
                }
                "STOP" => {
                    media
                        .stop(spec.pipeline_id, spec.assignment_generation)
                        .await
                }
                other => panic!("unexpected publisher command: {other}"),
            };
            match result {
                Ok(()) => println!("{MARKER}{command}_OK"),
                Err(error) => {
                    eprintln!("{command}: {}: {}", error.code, error.message);
                    println!("{MARKER}ERROR:{}", error.code);
                }
            }
        }
    })
    .await
    .unwrap();
}

async fn fixture(
    input_ports: [u16; 2],
    output_port: u16,
) -> (
    PgPool,
    String,
    [Uuid; 2],
    [Uuid; 2],
    [PipelineSpecification; 2],
) {
    let admin = connect_postgres(&std::env::var("DATABASE_URL").unwrap())
        .await
        .unwrap();
    let schema = format!("arc_output_media_{}", Uuid::new_v4().simple());
    sqlx::query(&format!("CREATE SCHEMA {schema}"))
        .execute(&admin)
        .await
        .unwrap();
    let pool = isolated_pool(&schema, None).await;
    migrate(&pool).await.unwrap();
    let destination_profile = DestinationMediaProfile::RtpL16 {
        address: Ipv4Addr::LOCALHOST.into(),
        port: output_port,
        payload_type: 96,
        packet_time_us: None,
        network_interface: None,
    };
    let destination = catalog::create_destination_with_validation(
        &pool,
        "ownership receiver",
        "rtp_l16",
        serde_json::to_value(&destination_profile).unwrap(),
        true,
    )
    .await
    .unwrap();
    let workers = [Uuid::new_v4(), Uuid::new_v4()];
    let assignments = [Uuid::new_v4(), Uuid::new_v4()];
    let mut specs = Vec::new();
    for index in 0..2 {
        let worker = local_worker(
            workers[index],
            format!("output-media-{}", workers[index]),
            "test",
            WorkerCapabilities {
                platform: Some(Platform::Linux),
                architecture: Some(Architecture::X86_64),
                ..WorkerCapabilities::default()
            },
        );
        PgWorkerRegistry::new(pool.clone())
            .register(worker)
            .await
            .unwrap();
        let source_profile = SourceMediaProfile::RtpL16 {
            bind_address: Ipv4Addr::LOCALHOST.into(),
            port: input_ports[index],
            payload_type: 96,
            network_interface: None,
        };
        let source = catalog::create_source_with_validation(
            &pool,
            "ownership sender",
            "rtp_l16",
            serde_json::to_value(&source_profile).unwrap(),
            true,
        )
        .await
        .unwrap();
        let spec = PipelineSpecification {
            pipeline_id: Uuid::new_v4(),
            assignment_generation: 1,
            source_identity: Some(PipelineSourceIdentity {
                source_id: source.id,
                source_revision: 1,
            }),
            requirements: estimate_pipeline_requirements(&source_profile, &destination_profile)
                .unwrap()
                .requirements,
            configuration: serde_json::json!({"source": source_profile, "destination": destination_profile}),
        };
        let reservation = Uuid::new_v4();
        let mut tx = pool.begin().await.unwrap();
        sqlx::query(
            "INSERT INTO worker_capacity_reservations(id, pipeline_id, worker_id, capacity_units, state) \
             VALUES ($1, $2, $3, 2, 'reserved')",
        ).bind(reservation).bind(spec.pipeline_id).bind(workers[index]).execute(&mut *tx).await.unwrap();
        // Two competing running intents deliberately bypass normal placement.
        sqlx::query(
            "INSERT INTO pipeline_assignments(id, resource_type, resource_id, worker_id, generation, \
             desired_state, observed_state, source_id, source_revision, destination_id, destination_revision, \
             media_path, route_configuration, requirements, reservation_id) \
             VALUES ($1, 'pipeline', $2, $3, 1, 'running', 'starting', $4, 1, $5, 1, 'rtp_l16', $6, $7, $8)",
        ).bind(assignments[index]).bind(spec.pipeline_id).bind(workers[index]).bind(source.id).bind(destination.id)
            .bind(&spec.configuration).bind(serde_json::to_value(&spec.requirements).unwrap())
            .bind(reservation).execute(&mut *tx).await.unwrap();
        tx.commit().await.unwrap();
        specs.push(spec);
    }
    (
        pool,
        schema,
        workers,
        assignments,
        specs.try_into().unwrap(),
    )
}

async fn send_audio(ports: [u16; 2]) -> TestTask {
    let sender = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
    TestTask(tokio::spawn(async move {
        let mut interval = tokio::time::interval(Duration::from_millis(5));
        interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        let mut sequence = 0u16;
        let mut timestamp = 0u32;
        loop {
            interval.tick().await;
            for (index, port) in ports.into_iter().enumerate() {
                let sample = if index == 0 { 0x11 } else { 0x22 };
                let mut packet = vec![sample; 972];
                packet[..12].copy_from_slice(&[0x80, 96, 0, 0, 0, 0, 0, 0, 0, 0, 0, sample]);
                packet[2..4].copy_from_slice(&sequence.to_be_bytes());
                packet[4..8].copy_from_slice(&timestamp.to_be_bytes());
                sender
                    .send_to(&packet, (Ipv4Addr::LOCALHOST, port))
                    .await
                    .unwrap();
            }
            sequence = sequence.wrapping_add(1);
            timestamp = timestamp.wrapping_add(240);
        }
    }))
}

async fn receive_audio(receiver: &UdpSocket, sample: u8) {
    tokio::time::timeout(DEADLINE, async {
        for _ in 0..3 {
            let mut packet = [0u8; 4096];
            let size = receiver.recv(&mut packet).await.unwrap();
            assert!(size > 12);
            assert_eq!(packet[0], 0x80);
            assert_eq!(packet[1] & 0x7f, 96);
            assert!(
                packet[12..size].iter().all(|byte| *byte == sample),
                "another publisher or corrupt PCM reached the exclusive destination"
            );
        }
    })
    .await
    .unwrap();
}

fn drain(receiver: &UdpSocket) {
    let mut packet = [0u8; 4096];
    while receiver.try_recv(&mut packet).is_ok() {}
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "requires isolated PostgreSQL and GStreamer; starts two bounded publisher processes"]
async fn real_output_is_exclusive_through_partition_stop_replacement_and_crash() {
    exercise_output_ownership(false).await;
}

#[cfg(target_os = "linux")]
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "requires isolated PostgreSQL, GStreamer and an outer host proc mount in ARC_TEST_HOST_PROC"]
async fn real_output_recovery_requires_verified_process_exit() {
    std::env::var("ARC_TEST_HOST_PROC").expect("outer host proc mount is required");
    exercise_output_ownership(true).await;
}

async fn exercise_output_ownership(with_process_fence: bool) {
    let inputs = [
        UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap(),
        UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap(),
    ];
    let ports = inputs
        .each_ref()
        .map(|socket| socket.local_addr().unwrap().port());
    let receiver = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
    let (pool, schema, workers, assignments, specs) =
        fixture(ports, receiver.local_addr().unwrap().port()).await;
    drop(inputs);
    let proxy = DatabaseProxy::start(&std::env::var("DATABASE_URL").unwrap()).await;
    let _sender = send_audio(ports).await;
    let mut first = Publisher::spawn(
        &schema,
        proxy.port,
        workers[0],
        Uuid::new_v4(),
        &specs[0],
        None,
    )
    .await;
    let process_files = with_process_fence.then(ProcessFenceFiles::new);
    let second_incarnation = Uuid::new_v4();
    let mut second = Publisher::spawn(
        &schema,
        proxy.port,
        workers[1],
        second_incarnation,
        &specs[1],
        process_files.as_ref(),
    )
    .await;
    first.command("START", "START_OK").await;
    receive_audio(&receiver, 0x11).await;
    second
        .command("START", "ERROR:output_ownership_conflict")
        .await;

    #[cfg(target_os = "linux")]
    {
        assert!(Command::new("kill")
            .args(["-STOP", &first.child.id().to_string()])
            .status()
            .unwrap()
            .success());
        second
            .command("START", "ERROR:output_ownership_conflict")
            .await;
        assert!(Command::new("kill")
            .args(["-CONT", &first.child.id().to_string()])
            .status()
            .unwrap()
            .success());
    }

    proxy.partition.send(true).unwrap();
    PgAssignments::new(pool.clone())
        .begin_stop(assignments[0], 1)
        .await
        .unwrap();
    first.command("STOP", "ERROR:database_error").await;
    receive_audio(&receiver, 0x11).await;
    let count: i64 = sqlx::query_scalar("SELECT count(*) FROM output_ownership_claims")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(count, 1);
    proxy.partition.send(false).unwrap();
    first.command("RETRY", "ERROR:output_start_rejected").await;
    second
        .command("START", "ERROR:output_ownership_conflict")
        .await;
    first.command("STOP", "STOP_OK").await;
    PgAssignments::new(pool.clone())
        .mark_stopped(assignments[0], 1)
        .await
        .unwrap();
    drain(&receiver);
    second.command("START", "START_OK").await;
    receive_audio(&receiver, 0x22).await;
    first.command("RETRY", "ERROR:output_not_prepared").await;
    #[cfg(target_os = "linux")]
    if let Some(files) = &process_files {
        assert_eq!(
            arc_worker::WorkerProcessFence::acquire(
                &files.lock,
                Path::new(&std::env::var("ARC_TEST_HOST_PROC").unwrap()),
                &files.host,
            )
            .err()
            .unwrap()
            .code,
            "worker_fence_unavailable"
        );
    }

    proxy.partition.send(true).unwrap();
    second.command("RETRY", "ERROR:database_error").await;
    receive_audio(&receiver, 0x22).await;
    second.kill_and_wait();
    tokio::time::sleep(Duration::from_millis(100)).await;
    drain(&receiver);
    assert!(
        tokio::time::timeout(Duration::from_millis(250), receiver.recv(&mut [0u8; 4096]))
            .await
            .is_err()
    );
    let replacement = PgOutputOwnership::new(pool.clone(), workers[1], Uuid::new_v4()).unwrap();
    assert_eq!(
        replacement.enroll(false).await.unwrap_err().code,
        "output_ownership_blocked"
    );
    let count: i64 = sqlx::query_scalar("SELECT count(*) FROM output_ownership_claims")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(
        count, 1,
        "process death alone must not release a publisher claim"
    );
    #[cfg(target_os = "linux")]
    if let Some(files) = &process_files {
        let fence = arc_worker::WorkerProcessFence::acquire(
            &files.lock,
            Path::new(&std::env::var("ARC_TEST_HOST_PROC").unwrap()),
            &files.host,
        )
        .unwrap();
        replacement
            .enroll_fenced(false, fence.identity(), |previous| {
                fence.previous_process_terminated(previous)
            })
            .await
            .unwrap();
        let stale = PgOutputOwnership::new(pool.clone(), workers[1], second_incarnation).unwrap();
        assert_eq!(
            stale.acquire(&specs[1]).await.unwrap_err().code,
            "output_incarnation_rejected"
        );
        let recovered = OutputOwnedMediaPipeline::new(
            Arc::new(GstreamerMediaPipeline::new().unwrap()),
            Arc::new(replacement),
        );
        recovered.prepare(&specs[1]).await.unwrap();
        recovered.start(specs[1].pipeline_id, 1).await.unwrap();
        receive_audio(&receiver, 0x22).await;
        PgAssignments::new(pool.clone())
            .begin_stop(assignments[1], 1)
            .await
            .unwrap();
        recovered.stop(specs[1].pipeline_id, 1).await.unwrap();
        PgAssignments::new(pool.clone())
            .mark_stopped(assignments[1], 1)
            .await
            .unwrap();
        let count: i64 = sqlx::query_scalar("SELECT count(*) FROM output_ownership_claims")
            .fetch_one(&pool)
            .await
            .unwrap();
        assert_eq!(count, 0);
    }
}
