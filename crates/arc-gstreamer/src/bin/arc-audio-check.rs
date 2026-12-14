use std::{env, fs, process::ExitCode, time::Duration};

use arc_application::{MediaPipeline, PipelineObservedState, PipelineSpecification, PortError};
use arc_domain::{estimate_pipeline_requirements, DestinationMediaProfile, SourceMediaProfile};
use arc_gstreamer::GstreamerMediaPipeline;
use gst::prelude::*;
use gstreamer as gst;
use serde::Deserialize;
use uuid::Uuid;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct AudioCheckConfig {
    source: SourceMediaProfile,
    destination: DestinationMediaProfile,
    duration_seconds: u64,
}

fn specification(config: &AudioCheckConfig) -> Result<PipelineSpecification, String> {
    if !matches!(
        config.source,
        SourceMediaProfile::RtpL16 { .. } | SourceMediaProfile::RtpL24 { .. }
    ) || !matches!(
        config.destination,
        DestinationMediaProfile::WasapiL16 { .. }
    ) {
        return Err("audio check requires an RTP L16 or L24 source and a WASAPI output".into());
    }
    if !(1..=3600).contains(&config.duration_seconds) {
        return Err("durationSeconds must be between 1 and 3600".into());
    }
    let estimate = estimate_pipeline_requirements(&config.source, &config.destination)
        .map_err(|error| error.to_string())?;
    Ok(PipelineSpecification {
        pipeline_id: Uuid::new_v4(),
        assignment_generation: 1,
        source_identity: None,
        requirements: estimate.requirements,
        configuration: serde_json::json!({
            "source": config.source,
            "destination": config.destination,
        }),
    })
}

fn port_error(error: PortError) -> String {
    format!("{}: {}", error.code, error.message)
}

async fn check_audio(
    media: &dyn MediaPipeline,
    specification: &PipelineSpecification,
    duration: Duration,
) -> Result<(), String> {
    let id = specification.pipeline_id;
    let generation = specification.assignment_generation;
    let result = async {
        media.prepare(specification).await.map_err(port_error)?;
        media.start(id, generation).await.map_err(port_error)?;
        println!("Pipeline started. Listen for audio; Running does not prove packets are arriving.");
        println!("Press Ctrl+C to stop early.");
        let timeout = tokio::time::sleep(duration);
        tokio::pin!(timeout);
        let mut interval = tokio::time::interval(Duration::from_secs(1));
        loop {
            tokio::select! {
                _ = &mut timeout => break,
                result = tokio::signal::ctrl_c() => {
                    result.map_err(|error| format!("could not listen for Ctrl+C: {error}"))?;
                    break;
                }
                _ = interval.tick() => {
                    let observation = media.observe(id).await.map_err(port_error)?;
                    if matches!(observation.state, PipelineObservedState::Failed | PipelineObservedState::Stopping | PipelineObservedState::Stopped) {
                        return Err(format!("audio pipeline {:?}: {}", observation.state, observation.health_reasons.join("; ")));
                    }
                }
            }
        }
        Ok(())
    }.await;
    let stopped = media.stop(id, generation).await.map_err(port_error);
    match (result, stopped) {
        (Ok(()), Ok(())) => Ok(()),
        (Err(error), Ok(())) => Err(error),
        (Ok(()), Err(error)) => Err(format!("audio pipeline cleanup failed: {error}")),
        (Err(error), Err(cleanup)) => Err(format!("{error}; cleanup failed: {cleanup}")),
    }
}

fn list_devices() -> Result<(), String> {
    gst::init().map_err(|error| format!("GStreamer initialization failed: {error}"))?;
    let monitor = gst::DeviceMonitor::new();
    monitor
        .add_filter(Some("Audio/Sink"), None)
        .ok_or_else(|| "could not configure audio device enumeration".to_owned())?;
    monitor
        .start()
        .map_err(|error| format!("audio device enumeration failed: {error}"))?;
    let devices = monitor.devices();
    let mut usable = 0;
    for device in &devices {
        let properties = device.properties();
        if let Some(id) = properties.as_deref().and_then(wasapi_endpoint_id) {
            usable += 1;
            println!("{}: {id}", device.display_name());
        }
    }
    monitor.stop();
    if usable == 0 {
        return Err("no WASAPI output endpoints with a device.strid were found".into());
    }
    Ok(())
}

fn wasapi_endpoint_id(properties: &gst::StructureRef) -> Option<&str> {
    if properties.get::<&str>("device.api").ok()? != "wasapi" {
        return None;
    }
    properties
        .get::<&str>("device.strid")
        .ok()
        .filter(|id| !id.is_empty())
}

fn parse_config(contents: &str) -> Result<AudioCheckConfig, String> {
    let contents = contents.strip_prefix('\u{feff}').unwrap_or(contents);
    serde_json::from_str(contents)
        .map_err(|error| format!("invalid audio check configuration: {error}"))
}

async fn run() -> Result<(), String> {
    if !cfg!(target_os = "windows") {
        return Err("the audio check requires Windows and WASAPI".into());
    }
    let args: Vec<_> = env::args().skip(1).collect();
    match args.as_slice() {
        [command] if command == "--list-devices" => list_devices(),
        [command, path] if command == "--run" => {
            let contents = fs::read_to_string(path)
                .map_err(|error| format!("cannot read audio check configuration: {error}"))?;
            let config = parse_config(&contents)?;
            let spec = specification(&config)?;
            let media = GstreamerMediaPipeline::new().map_err(port_error)?;
            println!(
                "Standalone audio check: no ARC control connection or output ownership fencing."
            );
            check_audio(&media, &spec, Duration::from_secs(config.duration_seconds)).await
        }
        _ => Err("usage: arc-audio-check --list-devices | --run <config.json>".into()),
    }
}

#[tokio::main]
async fn main() -> ExitCode {
    match run().await {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("{error}");
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};

    use super::*;
    use arc_application::{PipelineObservation, PortResult};

    struct FailingMedia {
        stops: AtomicUsize,
        fail_start: bool,
        fail_stop: bool,
        observed_state: PipelineObservedState,
    }

    #[async_trait::async_trait]
    impl MediaPipeline for FailingMedia {
        async fn prepare(&self, _: &PipelineSpecification) -> PortResult<()> {
            Ok(())
        }
        async fn start(&self, _: Uuid, _: i64) -> PortResult<()> {
            if self.fail_start {
                Err(PortError {
                    code: "start_failed",
                    message: "injected".into(),
                })
            } else {
                Ok(())
            }
        }
        async fn stop(&self, _: Uuid, _: i64) -> PortResult<()> {
            self.stops.fetch_add(1, Ordering::SeqCst);
            if self.fail_stop {
                Err(PortError {
                    code: "stop_failed",
                    message: "injected".into(),
                })
            } else {
                Ok(())
            }
        }
        async fn observe(&self, id: Uuid) -> PortResult<PipelineObservation> {
            Ok(PipelineObservation {
                pipeline_id: id,
                assignment_generation: 1,
                state: self.observed_state.clone(),
                health_reasons: vec!["injected".into()],
                observed_at: chrono::Utc::now(),
            })
        }
    }

    fn config() -> AudioCheckConfig {
        serde_json::from_value(serde_json::json!({
            "source": {"kind": "rtp_l24", "bindAddress": "239.192.80.125", "port": 5004, "payloadType": 96},
            "destination": {"kind": "wasapi_l16", "device": "test"},
            "durationSeconds": 10
        })).unwrap()
    }

    #[test]
    fn rejects_non_audio_targets_and_invalid_duration() {
        let mut config = config();
        assert!(specification(&config).is_ok());
        config.duration_seconds = 0;
        assert!(specification(&config).is_err());
        config.duration_seconds = 10;
        config.destination = DestinationMediaProfile::RtpL24 {
            address: "127.0.0.1".parse().unwrap(),
            port: 5004,
            payload_type: 96,
            packet_time_us: None,
            network_interface: None,
        };
        assert!(specification(&config).is_err());
    }

    #[test]
    fn reads_notepad_utf8_bom() {
        let json = r#"{"source":{"kind":"rtp_l24","bindAddress":"239.192.80.125","port":5004,"payloadType":96},"destination":{"kind":"wasapi_l16","device":"test"},"durationSeconds":10}"#;
        assert!(specification(&parse_config(&format!("\u{feff}{json}")).unwrap()).is_ok());
        assert!(parse_config("\u{feff}not json").is_err());
    }

    #[test]
    fn selects_ids_from_the_wasapi_sink_provider() {
        gst::init().unwrap();
        let endpoint = gst::Structure::builder("wasapi-proplist")
            .field("device.api", "wasapi")
            .field("device.strid", "{specific-endpoint}")
            .build();
        let other_provider = gst::Structure::builder("other-proplist")
            .field("device.api", "wasapi2")
            .field("device.id", "{default-role}")
            .build();
        let missing_id = gst::Structure::builder("wasapi-proplist")
            .field("device.api", "wasapi")
            .build();
        assert_eq!(wasapi_endpoint_id(&endpoint), Some("{specific-endpoint}"));
        assert_eq!(wasapi_endpoint_id(&other_provider), None);
        assert_eq!(wasapi_endpoint_id(&missing_id), None);
    }

    #[tokio::test]
    async fn start_failure_stops_and_surfaces_cleanup_failure() {
        for fail_stop in [false, true] {
            let media = FailingMedia {
                stops: AtomicUsize::new(0),
                fail_start: true,
                fail_stop,
                observed_state: PipelineObservedState::Running,
            };
            let error = check_audio(
                &media,
                &specification(&config()).unwrap(),
                Duration::from_secs(1),
            )
            .await
            .unwrap_err();
            assert!(error.contains("start_failed"));
            assert_eq!(error.contains("stop_failed"), fail_stop);
            assert_eq!(media.stops.load(Ordering::SeqCst), 1);
        }
    }

    #[tokio::test]
    async fn unexpected_pipeline_stop_is_reported_and_cleaned_up() {
        let media = FailingMedia {
            stops: AtomicUsize::new(0),
            fail_start: false,
            fail_stop: false,
            observed_state: PipelineObservedState::Stopped,
        };
        let error = check_audio(
            &media,
            &specification(&config()).unwrap(),
            Duration::from_secs(1),
        )
        .await
        .unwrap_err();
        assert!(error.contains("Stopped"));
        assert_eq!(media.stops.load(Ordering::SeqCst), 1);
    }
}
