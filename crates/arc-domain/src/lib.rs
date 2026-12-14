pub mod automation;
pub mod gpo;
pub mod media;
pub mod worker;
pub mod zephyr;
pub mod zephyr_identity;

pub use media::{
    estimate_pipeline_requirements, plan_media_path, validate_destination_profile,
    validate_source_profile, DestinationKind, DestinationMediaProfile, MediaConversion,
    MediaFamily, MediaPath, MediaProfileError, MpegTsAudioCodec, PipelineEstimate, SourceKind,
    SourceMediaProfile, SrtMode, ZephyrTcpControlProfile, DEFAULT_MPEG_TS_AUDIO_BITRATE_KBPS,
};
pub use worker::{
    select_worker, Architecture, PipelineRequirements, PlacementDecision, PlacementError,
    PlacementRejection, Platform, Worker, WorkerCapabilities, WorkerCapacity, WorkerRejection,
    WorkerState,
};
pub use zephyr::{
    AdtsFrame, AdtsProfile, AdtsReassembler,     GpioDebouncer, GpioHealthState, GpioHealthTracker, GpioPulse, GpioPulseTracker, GpioState,
    GpioStateTracker, GpioTransition, RtpHeader, SequenceHealth, ZephyrGpioProfile,
    ZephyrParseError, ZephyrTimingMode, ZephyrUdpProfile, parse_gpio_payload, parse_rtp, scan_adts,
    zephyr_gpio_dispatch_ms,
};
pub use zephyr_identity::{ZephyrIdentityError, ZephyrIdentityObserver, ZephyrStreamIdentity};
