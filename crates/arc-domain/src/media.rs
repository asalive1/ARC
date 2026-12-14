use std::{collections::BTreeSet, error::Error, fmt, net::IpAddr};

use serde::{Deserialize, Serialize};
use crate::zephyr::{AdtsProfile, ZephyrGpioProfile};

use crate::worker::{PipelineRequirements, Platform};

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(
    tag = "kind",
    rename_all = "snake_case",
    rename_all_fields = "camelCase"
)]
pub enum SourceMediaProfile {
    AlsaL16 {
        device: String,
    },
    WasapiL16 {
        device: String,
    },
    SrtMpegTs {
        host: String,
        port: u16,
        mode: SrtMode,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        network_interface: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        audio_pid: Option<u16>,
    },
    UdpMpegTs {
        bind_address: IpAddr,
        port: u16,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        network_interface: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        audio_pid: Option<u16>,
    },
    Hls {
        uri: String,
    },
    Icecast {
        uri: String,
    },
    RtpMp2t {
        bind_address: IpAddr,
        port: u16,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        network_interface: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        audio_pid: Option<u16>,
    },
    RtpL16 {
        bind_address: IpAddr,
        port: u16,
        payload_type: u8,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        network_interface: Option<String>,
    },
    RtpL24 {
        bind_address: IpAddr,
        port: u16,
        payload_type: u8,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        multicast_interface: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        network_interface: Option<String>,
    },
    ZephyrConnectRtp {
        interface_id: String,
        bind_address: IpAddr,
        port: u16,
        allowed_source_address: IpAddr,
        allowed_source_port: u16,
        audio_payload_type: u8,
        gpio_payload_type: u8,
        audio_ssrc: u32,
        gpio_ssrc: u32,
        #[serde(default)]
        auto_relearn_identity: bool,
        #[serde(default = "default_zephyr_audio_buffer_ms")]
        audio_buffer_ms: u32,
        adts: AdtsProfile,
        gpio: ZephyrGpioProfile,
    },
    ZephyrConnectTcp {
        interface_id: String,
        bind_address: IpAddr,
        port: u16,
        allowed_source_address: IpAddr,
        adts: AdtsProfile,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        interleaved_gpio: Option<ZephyrTcpControlProfile>,
    },
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ZephyrTcpControlProfile {
    pub payload_type: u8,
    pub ssrc: u32,
}

fn default_zephyr_audio_buffer_ms() -> u32 {
    500
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum SrtMode {
    Caller,
    Listener,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(
    tag = "kind",
    rename_all = "snake_case",
    rename_all_fields = "camelCase"
)]
pub enum DestinationMediaProfile {
    RtpL16 {
        address: IpAddr,
        port: u16,
        payload_type: u8,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        packet_time_us: Option<u32>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        network_interface: Option<String>,
    },
    RtpL24 {
        address: IpAddr,
        port: u16,
        payload_type: u8,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        packet_time_us: Option<u32>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        network_interface: Option<String>,
    },
    SrtMpegTs {
        host: String,
        port: u16,
        mode: SrtMode,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        network_interface: Option<String>,
        /// Used only when a PCM input is encoded; MPEG-TS inputs pass through.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        audio_codec: Option<MpegTsAudioCodec>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        audio_bitrate_kbps: Option<u32>,
    },
    UdpMpegTs {
        address: IpAddr,
        port: u16,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        network_interface: Option<String>,
        /// Used only when a PCM input is encoded; MPEG-TS inputs pass through.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        audio_codec: Option<MpegTsAudioCodec>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        audio_bitrate_kbps: Option<u32>,
    },
    AlsaL16 {
        device: String,
    },
    WasapiL16 {
        device: String,
    },
}

/// Audio codec used when a PCM input is encoded for an MPEG-TS output.
#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum MpegTsAudioCodec {
    #[default]
    Aac,
    Mp3,
}

impl MpegTsAudioCodec {
    /// Worker codec capability required to encode this codec.
    pub const fn encoder_capability(self) -> &'static str {
        match self {
            Self::Aac => "aac-lc-encode",
            Self::Mp3 => "mp3-encode",
        }
    }
}

pub const DEFAULT_MPEG_TS_AUDIO_BITRATE_KBPS: u32 = 128;
const MP3_BITRATES_KBPS: [u32; 14] = [32, 40, 48, 56, 64, 80, 96, 112, 128, 160, 192, 224, 256, 320];

/// Internal media carried on a source's shared tee.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum MediaFamily {
    /// 48 kHz stereo linear PCM.
    Pcm,
    /// MPEG-TS bytes passed through without decoding.
    MpegTs,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum MediaConversion {
    PassThrough,
    MpegTsDecode,
    MpegTsEncode,
}

#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub enum SourceKind {
    AlsaL16,
    WasapiL16,
    SrtMpegTs,
    UdpMpegTs,
    Hls,
    Icecast,
    RtpMp2t,
    RtpL16,
    RtpL24,
    ZephyrConnectRtp,
    ZephyrConnectTcp,
}

impl SourceKind {
    pub const ALL: [Self; 11] = [
        Self::AlsaL16,
        Self::WasapiL16,
        Self::SrtMpegTs,
        Self::UdpMpegTs,
        Self::Hls,
        Self::Icecast,
        Self::RtpMp2t,
        Self::RtpL16,
        Self::RtpL24,
        Self::ZephyrConnectRtp,
        Self::ZephyrConnectTcp,
    ];

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::AlsaL16 => "alsa_l16",
            Self::WasapiL16 => "wasapi_l16",
            Self::SrtMpegTs => "srt_mpeg_ts",
            Self::UdpMpegTs => "udp_mpeg_ts",
            Self::Hls => "hls",
            Self::Icecast => "icecast",
            Self::RtpMp2t => "rtp_mp2t",
            Self::RtpL16 => "rtp_l16",
            Self::RtpL24 => "rtp_l24",
            Self::ZephyrConnectRtp => "zephyr_connect_rtp",
            Self::ZephyrConnectTcp => "zephyr_connect_tcp",
        }
    }

    pub const fn family(self) -> MediaFamily {
        match self {
            Self::SrtMpegTs | Self::UdpMpegTs | Self::RtpMp2t => MediaFamily::MpegTs,
            _ => MediaFamily::Pcm,
        }
    }

    const fn platform(self) -> Option<Platform> {
        match self {
            Self::AlsaL16 => Some(Platform::Linux),
            Self::WasapiL16 => Some(Platform::Windows),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub enum DestinationKind {
    RtpL16,
    RtpL24,
    SrtMpegTs,
    UdpMpegTs,
    AlsaL16,
    WasapiL16,
}

impl DestinationKind {
    pub const ALL: [Self; 6] = [
        Self::RtpL16,
        Self::RtpL24,
        Self::SrtMpegTs,
        Self::UdpMpegTs,
        Self::AlsaL16,
        Self::WasapiL16,
    ];

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::RtpL16 => "rtp_l16",
            Self::RtpL24 => "rtp_l24",
            Self::SrtMpegTs => "srt_mpeg_ts",
            Self::UdpMpegTs => "udp_mpeg_ts",
            Self::AlsaL16 => "alsa_l16",
            Self::WasapiL16 => "wasapi_l16",
        }
    }

    pub const fn accepts(self) -> MediaFamily {
        match self {
            Self::SrtMpegTs | Self::UdpMpegTs => MediaFamily::MpegTs,
            _ => MediaFamily::Pcm,
        }
    }

    const fn platform(self) -> Option<Platform> {
        match self {
            Self::AlsaL16 => Some(Platform::Linux),
            Self::WasapiL16 => Some(Platform::Windows),
            _ => None,
        }
    }
}

/// A planned route: source stage -> optional conversion -> destination stage.
///
/// The identifier `<source>_to_<destination>` is stored in assignments and
/// advertised in worker capabilities, so it must remain stable.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub struct MediaPath {
    pub source: SourceKind,
    pub destination: DestinationKind,
}

/// Paths implemented before Phase 6 keep their names, graphs and requirements.
#[allow(non_upper_case_globals)]
impl MediaPath {
    pub const AlsaL16ToRtpL16: Self = Self::new(SourceKind::AlsaL16, DestinationKind::RtpL16);
    pub const AlsaL16ToRtpL24: Self = Self::new(SourceKind::AlsaL16, DestinationKind::RtpL24);
    pub const AlsaL16ToAlsaL16: Self = Self::new(SourceKind::AlsaL16, DestinationKind::AlsaL16);
    pub const RtpL16ToRtpL16: Self = Self::new(SourceKind::RtpL16, DestinationKind::RtpL16);
    pub const RtpL16ToRtpL24: Self = Self::new(SourceKind::RtpL16, DestinationKind::RtpL24);
    pub const RtpL24ToRtpL16: Self = Self::new(SourceKind::RtpL24, DestinationKind::RtpL16);
    pub const RtpL24ToRtpL24: Self = Self::new(SourceKind::RtpL24, DestinationKind::RtpL24);
    pub const RtpMp2tToSrtMpegTs: Self = Self::new(SourceKind::RtpMp2t, DestinationKind::SrtMpegTs);
    pub const UdpMpegTsToUdpMpegTs: Self = Self::new(SourceKind::UdpMpegTs, DestinationKind::UdpMpegTs);
    pub const UdpMpegTsToSrtMpegTs: Self = Self::new(SourceKind::UdpMpegTs, DestinationKind::SrtMpegTs);
    pub const SrtMpegTsToUdpMpegTs: Self = Self::new(SourceKind::SrtMpegTs, DestinationKind::UdpMpegTs);
    pub const SrtMpegTsToSrtMpegTs: Self = Self::new(SourceKind::SrtMpegTs, DestinationKind::SrtMpegTs);
    pub const HlsToRtpL16: Self = Self::new(SourceKind::Hls, DestinationKind::RtpL16);
    pub const HlsToRtpL24: Self = Self::new(SourceKind::Hls, DestinationKind::RtpL24);
    pub const IcecastToRtpL16: Self = Self::new(SourceKind::Icecast, DestinationKind::RtpL16);
    pub const IcecastToRtpL24: Self = Self::new(SourceKind::Icecast, DestinationKind::RtpL24);
    pub const RtpL16ToAlsaL16: Self = Self::new(SourceKind::RtpL16, DestinationKind::AlsaL16);
    pub const RtpL24ToAlsaL16: Self = Self::new(SourceKind::RtpL24, DestinationKind::AlsaL16);
    pub const RtpL16ToWasapiL16: Self = Self::new(SourceKind::RtpL16, DestinationKind::WasapiL16);
    pub const RtpL24ToWasapiL16: Self = Self::new(SourceKind::RtpL24, DestinationKind::WasapiL16);
    pub const ZephyrConnectRtpToRtpL16: Self = Self::new(SourceKind::ZephyrConnectRtp, DestinationKind::RtpL16);
    pub const ZephyrConnectRtpToRtpL24: Self = Self::new(SourceKind::ZephyrConnectRtp, DestinationKind::RtpL24);
    pub const ZephyrConnectTcpToRtpL16: Self = Self::new(SourceKind::ZephyrConnectTcp, DestinationKind::RtpL16);
    pub const ZephyrConnectTcpToRtpL24: Self = Self::new(SourceKind::ZephyrConnectTcp, DestinationKind::RtpL24);

    pub const LEGACY: [Self; 24] = [
        Self::AlsaL16ToRtpL16,
        Self::AlsaL16ToRtpL24,
        Self::AlsaL16ToAlsaL16,
        Self::RtpL16ToRtpL16,
        Self::RtpL16ToRtpL24,
        Self::RtpL24ToRtpL16,
        Self::RtpL24ToRtpL24,
        Self::RtpMp2tToSrtMpegTs,
        Self::UdpMpegTsToUdpMpegTs,
        Self::UdpMpegTsToSrtMpegTs,
        Self::SrtMpegTsToUdpMpegTs,
        Self::SrtMpegTsToSrtMpegTs,
        Self::HlsToRtpL16,
        Self::HlsToRtpL24,
        Self::IcecastToRtpL16,
        Self::IcecastToRtpL24,
        Self::RtpL16ToAlsaL16,
        Self::RtpL24ToAlsaL16,
        Self::RtpL16ToWasapiL16,
        Self::RtpL24ToWasapiL16,
        Self::ZephyrConnectRtpToRtpL16,
        Self::ZephyrConnectRtpToRtpL24,
        Self::ZephyrConnectTcpToRtpL16,
        Self::ZephyrConnectTcpToRtpL24,
    ];
}

impl MediaPath {
    pub const fn new(source: SourceKind, destination: DestinationKind) -> Self {
        Self { source, destination }
    }

    pub fn id(self) -> String {
        format!("{}_to_{}", self.source.as_str(), self.destination.as_str())
    }

    pub fn parse(value: &str) -> Option<Self> {
        SourceKind::ALL.into_iter().find_map(|source| {
            let destination = value.strip_prefix(source.as_str())?.strip_prefix("_to_")?;
            DestinationKind::ALL.into_iter()
                .find(|kind| kind.as_str() == destination)
                .map(|destination| Self::new(source, destination))
        })
    }

    pub fn is_legacy(self) -> bool {
        Self::LEGACY.contains(&self)
    }

    /// ALSA is Linux-only and WASAPI is Windows-only, so one worker cannot host both.
    pub fn requires_two_workers(self) -> bool {
        matches!(
            (self.source.platform(), self.destination.platform()),
            (Some(source), Some(destination)) if source != destination
        )
    }

    pub const fn conversion(self) -> MediaConversion {
        match (self.source.family(), self.destination.accepts()) {
            (MediaFamily::MpegTs, MediaFamily::Pcm) => MediaConversion::MpegTsDecode,
            (MediaFamily::Pcm, MediaFamily::MpegTs) => MediaConversion::MpegTsEncode,
            _ => MediaConversion::PassThrough,
        }
    }
}

impl fmt::Display for MediaPath {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "{}_to_{}", self.source.as_str(), self.destination.as_str())
    }
}

impl Serialize for MediaPath {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_str(self)
    }
}

impl<'de> Deserialize<'de> for MediaPath {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = String::deserialize(deserializer)?;
        Self::parse(&value)
            .ok_or_else(|| serde::de::Error::custom(format!("unknown media path {value:?}")))
    }
}

impl SourceMediaProfile {
    pub fn network_interface(&self) -> Option<&str> {
        match self {
            Self::SrtMpegTs { network_interface, .. }
            | Self::UdpMpegTs { network_interface, .. }
            | Self::RtpMp2t { network_interface, .. }
            | Self::RtpL16 { network_interface, .. }
            | Self::RtpL24 { network_interface, .. } => network_interface.as_deref(),
            _ => None,
        }
    }

    /// Optional MPEG-TS elementary-stream PID decoded for PCM outputs.
    pub fn audio_pid(&self) -> Option<u16> {
        match self {
            Self::SrtMpegTs { audio_pid, .. }
            | Self::UdpMpegTs { audio_pid, .. }
            | Self::RtpMp2t { audio_pid, .. } => *audio_pid,
            _ => None,
        }
    }

    pub const fn kind(&self) -> SourceKind {
        match self {
            Self::AlsaL16 { .. } => SourceKind::AlsaL16,
            Self::WasapiL16 { .. } => SourceKind::WasapiL16,
            Self::SrtMpegTs { .. } => SourceKind::SrtMpegTs,
            Self::UdpMpegTs { .. } => SourceKind::UdpMpegTs,
            Self::Hls { .. } => SourceKind::Hls,
            Self::Icecast { .. } => SourceKind::Icecast,
            Self::RtpMp2t { .. } => SourceKind::RtpMp2t,
            Self::RtpL16 { .. } => SourceKind::RtpL16,
            Self::RtpL24 { .. } => SourceKind::RtpL24,
            Self::ZephyrConnectRtp { .. } => SourceKind::ZephyrConnectRtp,
            Self::ZephyrConnectTcp { .. } => SourceKind::ZephyrConnectTcp,
        }
    }

    pub const fn adapter_id(&self) -> &'static str {
        self.kind().as_str()
    }
}

impl DestinationMediaProfile {
    pub fn network_interface(&self) -> Option<&str> {
        match self {
            Self::SrtMpegTs { network_interface, .. }
            | Self::UdpMpegTs { network_interface, .. }
            | Self::RtpL16 { network_interface, .. }
            | Self::RtpL24 { network_interface, .. } => network_interface.as_deref(),
            _ => None,
        }
    }

    /// Codec and bitrate used when a PCM input is encoded for this MPEG-TS output.
    pub fn mpeg_ts_audio_encoding(&self) -> Option<(MpegTsAudioCodec, u32)> {
        match self {
            Self::SrtMpegTs { audio_codec, audio_bitrate_kbps, .. }
            | Self::UdpMpegTs { audio_codec, audio_bitrate_kbps, .. } => Some((
                audio_codec.unwrap_or_default(),
                audio_bitrate_kbps.unwrap_or(DEFAULT_MPEG_TS_AUDIO_BITRATE_KBPS),
            )),
            _ => None,
        }
    }

    pub const fn kind(&self) -> DestinationKind {
        match self {
            Self::RtpL16 { .. } => DestinationKind::RtpL16,
            Self::RtpL24 { .. } => DestinationKind::RtpL24,
            Self::SrtMpegTs { .. } => DestinationKind::SrtMpegTs,
            Self::UdpMpegTs { .. } => DestinationKind::UdpMpegTs,
            Self::AlsaL16 { .. } => DestinationKind::AlsaL16,
            Self::WasapiL16 { .. } => DestinationKind::WasapiL16,
        }
    }

    pub const fn adapter_id(&self) -> &'static str {
        self.kind().as_str()
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum MediaProfileError {
    InvalidAlsaDevice,
    InvalidWasapiDevice,
    InvalidHost,
    InvalidPort,
    InvalidRtpPayloadType,
    InvalidRtpPacketTime,
    InvalidMulticastInterface,
    InvalidMpegTsAudioPid,
    InvalidMpegTsAudioBitrate,
    CrossWorkerRouteUnsupported,
    InvalidZephyrProfile,
}

impl fmt::Display for MediaProfileError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        let message = match self {
            Self::InvalidAlsaDevice => "ALSA device must not be empty",
            Self::InvalidWasapiDevice => "WASAPI endpoint ID must not be empty",
            Self::InvalidHost => "SRT host must not be empty or contain whitespace",
            Self::InvalidPort => "media endpoint port must be nonzero",
            Self::InvalidRtpPayloadType => {
                "RTP audio payload type must be in the dynamic range 96..=127"
            }
            Self::InvalidRtpPacketTime => "RTP packet time must be 125 to 4000 microseconds in steps of 125",
            Self::InvalidMulticastInterface => "interface names must be nonempty, at most 255 bytes, without control characters or commas; legacy and selected interfaces must match",
            Self::InvalidMpegTsAudioPid => "MPEG-TS audio PID must be 16 to 8190",
            Self::InvalidMpegTsAudioBitrate => "MPEG-TS audio bitrate must be 32 to 320 kb/s; MP3 also requires a standard MPEG-1 Layer III bitrate",
            Self::CrossWorkerRouteUnsupported => "ALSA and WASAPI endpoints run on different workers; route through an RTP output and an RTP input instead",
            Self::InvalidZephyrProfile => "Zephyr Connect profile is invalid",
        };
        formatter.write_str(message)
    }
}

impl Error for MediaProfileError {}

pub fn plan_media_path(
    source: &SourceMediaProfile,
    destination: &DestinationMediaProfile,
) -> Result<MediaPath, MediaProfileError> {
    validate_source_profile(source)?;
    validate_destination_profile(destination)?;
    let path = MediaPath::new(source.kind(), destination.kind());
    if path.requires_two_workers() {
        return Err(MediaProfileError::CrossWorkerRouteUnsupported);
    }
    Ok(path)
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PipelineEstimate {
    pub media_path: MediaPath,
    pub requirements: PipelineRequirements,
    pub ingress_payload_bits_per_second: Option<u64>,
    pub egress_payload_bits_per_second: Option<u64>,
}

type PathRequirements = (
    Option<Platform>,
    BTreeSet<String>,
    Option<u64>,
    Option<u64>,
    BTreeSet<String>,
    BTreeSet<String>,
);

pub fn estimate_pipeline_requirements(
    source: &SourceMediaProfile,
    destination: &DestinationMediaProfile,
) -> Result<PipelineEstimate, MediaProfileError> {
    let media_path = plan_media_path(source, destination)?;
    let (platform, audio_backends, ingress, egress, codecs, signal_parsers): PathRequirements =
        match media_path {
        MediaPath::AlsaL16ToRtpL16 | MediaPath::AlsaL16ToRtpL24 => (
            Some(Platform::Linux),
            ["alsa".to_owned()].into_iter().collect(),
            None,
            Some(48_000 * 2 * if media_path == MediaPath::AlsaL16ToRtpL24 { 24 } else { 16 }),
            Default::default(),
            Default::default(),
        ),
        MediaPath::AlsaL16ToAlsaL16 | MediaPath::RtpL16ToAlsaL16 | MediaPath::RtpL24ToAlsaL16 => (
            Some(Platform::Linux),
            ["alsa".to_owned()].into_iter().collect(),
            None,
            None,
            Default::default(),
            Default::default(),
        ),
        MediaPath::RtpL16ToWasapiL16 | MediaPath::RtpL24ToWasapiL16 => (
            Some(Platform::Windows),
            ["wasapi".to_owned()].into_iter().collect(),
            None,
            None,
            Default::default(),
            Default::default(),
        ),
        MediaPath::RtpL16ToRtpL16
        | MediaPath::RtpL16ToRtpL24
        | MediaPath::RtpL24ToRtpL16
        | MediaPath::RtpL24ToRtpL24
        | MediaPath::RtpMp2tToSrtMpegTs
        | MediaPath::SrtMpegTsToSrtMpegTs
        | MediaPath::UdpMpegTsToUdpMpegTs
        | MediaPath::UdpMpegTsToSrtMpegTs
        | MediaPath::SrtMpegTsToUdpMpegTs => (
            None,
            Default::default(),
            None,
            None,
            Default::default(),
            Default::default(),
        ),
        MediaPath::ZephyrConnectRtpToRtpL16 | MediaPath::ZephyrConnectRtpToRtpL24 => (
            None,
            Default::default(),
            None,
            Some(48_000 * 2 * if media_path == MediaPath::ZephyrConnectRtpToRtpL24 { 24 } else { 16 }),
            ["aac-lc".to_owned()].into_iter().collect(),
            ["zephyr_gpio".to_owned()].into_iter().collect(),
        ),
        MediaPath::ZephyrConnectTcpToRtpL16 | MediaPath::ZephyrConnectTcpToRtpL24 => (
            None,
            Default::default(),
            None,
            Some(48_000 * 2 * if media_path == MediaPath::ZephyrConnectTcpToRtpL24 { 24 } else { 16 }),
            ["aac-lc".to_owned()].into_iter().collect(),
            Default::default(),
        ),
        MediaPath::HlsToRtpL16 | MediaPath::IcecastToRtpL16 | MediaPath::HlsToRtpL24 | MediaPath::IcecastToRtpL24 => (
            None,
            Default::default(),
            None,
            Some(48_000 * 2 * if matches!(media_path, MediaPath::HlsToRtpL24 | MediaPath::IcecastToRtpL24) { 24 } else { 16 }),
            ["aac-lc".to_owned(), "mp3".to_owned(), "opus".to_owned()].into_iter().collect(),
            Default::default(),
        ),
        _ => composed_path_requirements(media_path, destination),
    };
    Ok(PipelineEstimate {
        media_path,
        requirements: PipelineRequirements {
            source_adapter: Some(source.adapter_id().to_owned()),
            destination_adapter: Some(destination.adapter_id().to_owned()),
            platform,
            audio_backends,
            codecs,
            signal_parsers,
            media_paths: {
                let mut required = BTreeSet::new();
                // Pre-Phase 6 workers advertise only the L24 paths below; every
                // composed path is gated on its own identifier.
                if !media_path.is_legacy() || matches!(media_path,
                    MediaPath::RtpL24ToWasapiL16 | MediaPath::AlsaL16ToRtpL24
                    | MediaPath::RtpL16ToRtpL24 | MediaPath::RtpL24ToRtpL16
                    | MediaPath::RtpL24ToAlsaL16 | MediaPath::HlsToRtpL24
                    | MediaPath::IcecastToRtpL24 | MediaPath::ZephyrConnectRtpToRtpL24
                    | MediaPath::ZephyrConnectTcpToRtpL24) {
                    required.insert(media_path.id());
                }
                match destination {
                    DestinationMediaProfile::RtpL16 { packet_time_us: Some(_), .. } => {
                        required.insert("rtp_l16_packet_time".to_owned());
                    }
                    DestinationMediaProfile::RtpL24 { packet_time_us: Some(_), .. } => {
                        required.insert("rtp_l24_packet_time".to_owned());
                    }
                    _ => {}
                }
                for interface in [source.network_interface(), destination.network_interface()].into_iter().flatten() {
                    required.insert(format!("network_interface:{interface}"));
                }
                required
            },
            capacity_units: 2,
            ingress_bits_per_second: ingress,
            egress_bits_per_second: egress,
            ..PipelineRequirements::default()
        },
        ingress_payload_bits_per_second: ingress,
        egress_payload_bits_per_second: egress,
    })
}

fn composed_path_requirements(
    media_path: MediaPath,
    destination: &DestinationMediaProfile,
) -> PathRequirements {
    let platform = media_path.source.platform().or(media_path.destination.platform());
    let mut audio_backends = BTreeSet::new();
    if media_path.source == SourceKind::AlsaL16 || media_path.destination == DestinationKind::AlsaL16 {
        audio_backends.insert("alsa".to_owned());
    }
    if media_path.source == SourceKind::WasapiL16 || media_path.destination == DestinationKind::WasapiL16 {
        audio_backends.insert("wasapi".to_owned());
    }
    let mut codecs = BTreeSet::new();
    match media_path.source {
        SourceKind::Hls | SourceKind::Icecast => {
            codecs.extend(["aac-lc", "mp3", "opus"].map(str::to_owned));
        }
        SourceKind::ZephyrConnectRtp | SourceKind::ZephyrConnectTcp => {
            codecs.insert("aac-lc".to_owned());
        }
        _ => {}
    }
    let encoding = (media_path.conversion() == MediaConversion::MpegTsEncode)
        .then(|| destination.mpeg_ts_audio_encoding())
        .flatten();
    if let Some((codec, _)) = encoding {
        codecs.insert(codec.encoder_capability().to_owned());
    }
    let egress = match media_path.destination {
        DestinationKind::RtpL16 => Some(48_000 * 2 * 16),
        DestinationKind::RtpL24 => Some(48_000 * 2 * 24),
        _ => encoding.map(|(_, bitrate_kbps)| u64::from(bitrate_kbps) * 1_000),
    };
    let mut signal_parsers = BTreeSet::new();
    if media_path.source == SourceKind::ZephyrConnectRtp {
        signal_parsers.insert("zephyr_gpio".to_owned());
    }
    (platform, audio_backends, None, egress, codecs, signal_parsers)
}

pub fn validate_source_profile(source: &SourceMediaProfile) -> Result<(), MediaProfileError> {
    if source.network_interface().is_some_and(|interface| !valid_interface_name(interface)) {
        return Err(MediaProfileError::InvalidMulticastInterface);
    }
    if source.audio_pid().is_some_and(|pid| !(0x10..=0x1ffe).contains(&pid)) {
        return Err(MediaProfileError::InvalidMpegTsAudioPid);
    }
    if let SourceMediaProfile::RtpL24 {
        multicast_interface: Some(legacy),
        network_interface: Some(interface),
        ..
    } = source {
        if legacy != interface {
            return Err(MediaProfileError::InvalidMulticastInterface);
        }
    }
    match source {
        SourceMediaProfile::AlsaL16 { device } if device.trim().is_empty() => {
            Err(MediaProfileError::InvalidAlsaDevice)
        }
        SourceMediaProfile::AlsaL16 { .. } => Ok(()),
        SourceMediaProfile::WasapiL16 { device } if device.trim().is_empty() =>
            Err(MediaProfileError::InvalidWasapiDevice),
        SourceMediaProfile::WasapiL16 { .. } => Ok(()),
        SourceMediaProfile::SrtMpegTs { port: 0, .. }
        | SourceMediaProfile::RtpMp2t { port: 0, .. }
        | SourceMediaProfile::RtpL16 { port: 0, .. }
        | SourceMediaProfile::RtpL24 { port: 0, .. }
        | SourceMediaProfile::UdpMpegTs { port: 0, .. } => Err(MediaProfileError::InvalidPort),
        SourceMediaProfile::Hls { uri } | SourceMediaProfile::Icecast { uri } if
            uri.trim().is_empty() || uri.chars().any(char::is_whitespace) =>
            Err(MediaProfileError::InvalidHost),
        SourceMediaProfile::Hls { .. } | SourceMediaProfile::Icecast { .. } => Ok(()),
        SourceMediaProfile::SrtMpegTs { host, .. }
            if host.trim().is_empty() || host.chars().any(char::is_whitespace) =>
        {
            Err(MediaProfileError::InvalidHost)
        }
        SourceMediaProfile::SrtMpegTs { .. } | SourceMediaProfile::RtpMp2t { .. } => Ok(()),
        SourceMediaProfile::UdpMpegTs { .. } => Ok(()),
        SourceMediaProfile::RtpL16 { payload_type, .. }
        | SourceMediaProfile::RtpL24 { payload_type, .. }
            if !(96..=127).contains(payload_type) =>
        {
            Err(MediaProfileError::InvalidRtpPayloadType)
        }
        SourceMediaProfile::RtpL24 { multicast_interface: Some(interface), .. }
            if interface.trim().is_empty() || interface.len() > 255
                || interface.chars().any(|character| character.is_control() || character == ',') =>
        {
            Err(MediaProfileError::InvalidMulticastInterface)
        }
        SourceMediaProfile::RtpL16 { .. } | SourceMediaProfile::RtpL24 { .. } => Ok(()),
        SourceMediaProfile::ZephyrConnectRtp {
            interface_id,
            port,
            allowed_source_port,
            allowed_source_address,
            bind_address,
            auto_relearn_identity,
            audio_payload_type,
            gpio_payload_type,
            audio_ssrc,
            gpio_ssrc,
            audio_buffer_ms,
            adts,
            gpio,
            ..
        } => {
            if interface_id.trim().is_empty()
                || *port == 0
                || *allowed_source_port == 0
                || (*auto_relearn_identity
                    && (allowed_source_address.is_unspecified()
                        || allowed_source_address.is_multicast()
                        || allowed_source_address.is_ipv4() != bind_address.is_ipv4()))
                || *audio_payload_type != 99
                || !matches!(*gpio_payload_type, 25 | 99)
                || audio_ssrc == gpio_ssrc
                || *audio_buffer_ms > 5_000
                || adts.expected_sample_rate_hz != 48_000
                || adts.expected_channels != 2
                || !(7..=65_536).contains(&adts.max_reassembly_bytes)
                || !valid_bitrate_warning_range(adts)
                || gpio.payload_length != 13
                || gpio.mask_offset != 10
                || gpio.enabled_mask != 0x1f
                || gpio.group_field_offset.is_some_and(|offset| {
                    !(1..=7).contains(&offset)
                        || gpio.expected_provider_fields[usize::from(offset.saturating_sub(1))].is_none()
                })
                || gpio.heartbeat_warning_ms == 0
                || gpio.heartbeat_stale_ms <= gpio.heartbeat_warning_ms
                || gpio.software_output_pins.is_some_and(|pins| {
                    let mut used = 0u8;
                    for pin in pins.into_iter().flatten() {
                        if pin >= 5 || used & (1 << pin) != 0 {
                            return true;
                        }
                        used |= 1 << pin;
                    }
                    used == 0
                        || gpio.timing_offset_ms < -5_000
                        || gpio.timing_offset_ms > 5_000
                })
            {
                Err(MediaProfileError::InvalidZephyrProfile)
            } else {
                Ok(())
            }
        }
        SourceMediaProfile::ZephyrConnectTcp {
            interface_id,
            bind_address,
            port,
            allowed_source_address,
            adts,
            interleaved_gpio,
        } => {
            if interface_id.trim().is_empty()
                || *port == 0
                || allowed_source_address.is_unspecified()
                || allowed_source_address.is_multicast()
                || allowed_source_address.is_ipv4() != bind_address.is_ipv4()
                || adts.expected_sample_rate_hz != 48_000
                || adts.expected_channels != 2
                || !(7..=65_536).contains(&adts.max_reassembly_bytes)
                || !valid_bitrate_warning_range(adts)
                || interleaved_gpio.is_some_and(|control|
                    !matches!(control.payload_type, 25 | 99) || adts.max_reassembly_bytes < 27)
            {
                Err(MediaProfileError::InvalidZephyrProfile)
            } else {
                Ok(())
            }
        }
    }
}

fn valid_interface_name(interface: &str) -> bool {
    !interface.trim().is_empty()
        && interface.trim() == interface
        && interface.len() <= 255
        && !interface.chars().any(|character| character.is_control() || character == ',')
}

fn valid_bitrate_warning_range(adts: &AdtsProfile) -> bool {
    adts.bitrate_warning_min_kbps > 0
        && adts.bitrate_warning_min_kbps <= adts.bitrate_warning_max_kbps
        && adts.bitrate_warning_max_kbps <= 1_000_000
}

pub fn validate_destination_profile(
    destination: &DestinationMediaProfile,
) -> Result<(), MediaProfileError> {
    if destination.network_interface().is_some_and(|interface| !valid_interface_name(interface)) {
        return Err(MediaProfileError::InvalidMulticastInterface);
    }
    match destination {
        DestinationMediaProfile::RtpL16 { port: 0, .. }
        | DestinationMediaProfile::RtpL24 { port: 0, .. }
        | DestinationMediaProfile::SrtMpegTs { port: 0, .. }
        | DestinationMediaProfile::UdpMpegTs { port: 0, .. } => Err(MediaProfileError::InvalidPort),
        DestinationMediaProfile::RtpL16 { payload_type, .. }
        | DestinationMediaProfile::RtpL24 { payload_type, .. }
            if !(96..=127).contains(payload_type) =>
        {
            Err(MediaProfileError::InvalidRtpPayloadType)
        }
        DestinationMediaProfile::RtpL16 { packet_time_us: Some(value), .. }
        | DestinationMediaProfile::RtpL24 { packet_time_us: Some(value), .. }
            if !(125..=4000).contains(value) || value % 125 != 0 =>
        {
            Err(MediaProfileError::InvalidRtpPacketTime)
        }
        DestinationMediaProfile::SrtMpegTs { host, .. }
            if host.trim().is_empty() || host.chars().any(char::is_whitespace) =>
        {
            Err(MediaProfileError::InvalidHost)
        }
        DestinationMediaProfile::SrtMpegTs { audio_codec, audio_bitrate_kbps: Some(bitrate), .. }
        | DestinationMediaProfile::UdpMpegTs { audio_codec, audio_bitrate_kbps: Some(bitrate), .. }
            if !(32..=320).contains(bitrate)
                || (*audio_codec == Some(MpegTsAudioCodec::Mp3) && !MP3_BITRATES_KBPS.contains(bitrate)) =>
        {
            Err(MediaProfileError::InvalidMpegTsAudioBitrate)
        }
        DestinationMediaProfile::AlsaL16 { device } if device.trim().is_empty() =>
            Err(MediaProfileError::InvalidAlsaDevice),
        DestinationMediaProfile::WasapiL16 { device } if device.trim().is_empty() =>
            Err(MediaProfileError::InvalidWasapiDevice),
        _ => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::zephyr::ZephyrTimingMode;

    #[test]
    fn selected_interfaces_are_validated_and_gate_worker_placement() {
        let mut source = SourceMediaProfile::RtpL16 {
            bind_address: IpAddr::from([239, 192, 57, 33]),
            port: 5004,
            payload_type: 96,
            network_interface: Some("audio0".to_owned()),
        };
        let destination = DestinationMediaProfile::RtpL16 {
            address: IpAddr::from([239, 192, 60, 148]),
            port: 5004,
            payload_type: 96,
            packet_time_us: None,
            network_interface: Some("output0".to_owned()),
        };
        let requirements = estimate_pipeline_requirements(&source, &destination).unwrap().requirements;
        assert!(requirements.media_paths.contains("network_interface:audio0"));
        assert!(requirements.media_paths.contains("network_interface:output0"));
        let mut worker = crate::worker::Worker {
            id: uuid::Uuid::new_v4(),
            stable_name: "test".to_owned(),
            version: "test".to_owned(),
            state: crate::worker::WorkerState::Ready,
            capabilities: crate::worker::WorkerCapabilities {
                source_adapters: ["rtp_l16".to_owned()].into_iter().collect(),
                destination_adapters: ["rtp_l16".to_owned()].into_iter().collect(),
                ..Default::default()
            },
            capacity: crate::worker::WorkerCapacity {
                total_capacity_units: 2,
                assigned_capacity_units: 0,
                cpu_utilization_ratio: None,
                memory_utilization_ratio: None,
                ingress_bits_per_second: None,
                egress_bits_per_second: None,
            },
            last_heartbeat: chrono::Utc::now(),
        };
        assert!(matches!(worker.placement_rejection(&requirements),
            Some(crate::worker::PlacementRejection::MissingCapabilities(_))));
        worker.capabilities.media_paths = requirements.media_paths.clone();
        assert_eq!(worker.placement_rejection(&requirements), None);
        if let SourceMediaProfile::RtpL16 { network_interface, .. } = &mut source {
            *network_interface = Some("invalid,name".to_owned());
        }
        assert_eq!(validate_source_profile(&source), Err(MediaProfileError::InvalidMulticastInterface));
    }

    #[test]
    fn plans_mpeg_ts_rtp_to_srt_as_pass_through() {
        let source = SourceMediaProfile::RtpMp2t {
            bind_address: IpAddr::from([0, 0, 0, 0]),
            port: 5000,
            network_interface: None,
            audio_pid: None,
        };
        let destination = DestinationMediaProfile::SrtMpegTs {
            host: "127.0.0.1".to_owned(),
            port: 6000,
            mode: SrtMode::Caller,
            network_interface: None,
            audio_codec: None, audio_bitrate_kbps: None,
        };

        assert_eq!(
            plan_media_path(&source, &destination),
            Ok(MediaPath::RtpMp2tToSrtMpegTs)
        );
    }

    #[test]
    fn plans_alsa_l16_to_rtp_l16_without_transcoding() {
        let source = SourceMediaProfile::AlsaL16 {
            device: "hw:1,0".to_owned(),
        };
        let destination = DestinationMediaProfile::RtpL16 {
            address: IpAddr::from([127, 0, 0, 1]),
            port: 5004,
            payload_type: 96,
            packet_time_us: None,
            network_interface: None,
        };

        assert_eq!(
            plan_media_path(&source, &destination),
            Ok(MediaPath::AlsaL16ToRtpL16)
        );
    }

    #[test]
    fn plans_matching_rtp_l16_profiles() {
        let source = SourceMediaProfile::RtpL16 {
            bind_address: IpAddr::from([0, 0, 0, 0]),
            port: 5004,
            payload_type: 96,
            network_interface: None,
        };
        let destination = DestinationMediaProfile::RtpL16 {
            address: IpAddr::from([127, 0, 0, 1]),
            port: 5006,
            payload_type: 97,
            packet_time_us: None,
            network_interface: None,
        };

        assert_eq!(
            plan_media_path(&source, &destination),
            Ok(MediaPath::RtpL16ToRtpL16)
        );
    }

    #[test]
    fn plans_matching_rtp_l24_profiles() {
        let source = SourceMediaProfile::RtpL24 {
            bind_address: IpAddr::from([0, 0, 0, 0]),
            port: 5004,
            payload_type: 96,
            multicast_interface: None,
            network_interface: None,
        };
        let destination = DestinationMediaProfile::RtpL24 {
            address: IpAddr::from([127, 0, 0, 1]),
            port: 5006,
            payload_type: 97,
            packet_time_us: None,
            network_interface: None,
        };

        assert_eq!(
            plan_media_path(&source, &destination),
            Ok(MediaPath::RtpL24ToRtpL24)
        );
    }

    #[test]
    fn plans_srt_mpeg_ts_input_to_output_as_pass_through() {
        let source = SourceMediaProfile::SrtMpegTs {
            host: "0.0.0.0".to_owned(),
            port: 6000,
            mode: SrtMode::Listener,
            network_interface: None,
            audio_pid: None,
        };
        let destination = DestinationMediaProfile::SrtMpegTs {
            host: "127.0.0.1".to_owned(),
            port: 6002,
            mode: SrtMode::Caller,
            network_interface: None,
            audio_codec: None, audio_bitrate_kbps: None,
        };

        assert_eq!(
            plan_media_path(&source, &destination),
            Ok(MediaPath::SrtMpegTsToSrtMpegTs)
        );
    }

    #[test]
    fn plans_rtp_l24_to_l16_conversion() {
        let source = SourceMediaProfile::RtpL24 {
            bind_address: IpAddr::from([0, 0, 0, 0]),
            port: 5004,
            payload_type: 96,
            multicast_interface: None,
            network_interface: None,
        };
        let destination = DestinationMediaProfile::RtpL16 {
            address: IpAddr::from([127, 0, 0, 1]),
            port: 5006,
            payload_type: 97,
            packet_time_us: None,
            network_interface: None,
        };

        assert_eq!(
            plan_media_path(&source, &destination),
            Ok(MediaPath::RtpL24ToRtpL16)
        );
    }

    #[test]
    fn packet_time_is_validated_and_requires_a_capable_worker() {
        let source = SourceMediaProfile::RtpL16 {
            bind_address: IpAddr::from([127, 0, 0, 1]),
            port: 5004,
            payload_type: 96,
            network_interface: None,
        };
        for value in [125, 250, 1000, 4000] {
            let destination = DestinationMediaProfile::RtpL24 {
                address: IpAddr::from([127, 0, 0, 1]),
                port: 5006,
                payload_type: 96,
                packet_time_us: Some(value),
                network_interface: None,
            };
            let estimate = estimate_pipeline_requirements(&source, &destination).unwrap();
            assert!(estimate.requirements.media_paths.contains("rtp_l24_packet_time"));
            assert!(estimate.requirements.media_paths.contains("rtp_l16_to_rtp_l24"));
        }
        for value in [0, 124, 126, 4001, u32::MAX] {
            let destination = DestinationMediaProfile::RtpL16 {
                address: IpAddr::from([127, 0, 0, 1]),
                port: 5006,
                payload_type: 96,
                packet_time_us: Some(value),
                network_interface: None,
            };
            assert_eq!(validate_destination_profile(&destination), Err(MediaProfileError::InvalidRtpPacketTime));
        }
        let legacy = DestinationMediaProfile::RtpL16 {
            address: IpAddr::from([127, 0, 0, 1]),
            port: 5006,
            payload_type: 96,
            packet_time_us: None,
            network_interface: None,
        };
        assert!(estimate_pipeline_requirements(&source, &legacy).unwrap().requirements.media_paths.is_empty());
        let timed_l16 = DestinationMediaProfile::RtpL16 {
            address: IpAddr::from([127, 0, 0, 1]), port: 5006,
            payload_type: 96, packet_time_us: Some(250),
            network_interface: None,
        };
        assert_eq!(
            estimate_pipeline_requirements(&source, &timed_l16).unwrap().requirements.media_paths,
            ["rtp_l16_packet_time".to_owned()].into_iter().collect()
        );
        let mut worker = crate::worker::Worker {
            id: uuid::Uuid::new_v4(),
            stable_name: "test-worker".to_owned(),
            version: "legacy".to_owned(),
            state: crate::worker::WorkerState::Ready,
            capabilities: crate::worker::WorkerCapabilities {
                source_adapters: ["rtp_l16".to_owned()].into_iter().collect(),
                destination_adapters: ["rtp_l16".to_owned(), "rtp_l24".to_owned()].into_iter().collect(),
                ..Default::default()
            },
            capacity: crate::worker::WorkerCapacity {
                total_capacity_units: 2, assigned_capacity_units: 0,
                cpu_utilization_ratio: None, memory_utilization_ratio: None,
                ingress_bits_per_second: None, egress_bits_per_second: None,
            },
            last_heartbeat: chrono::Utc::now(),
        };
        assert_eq!(worker.placement_rejection(&estimate_pipeline_requirements(&source, &legacy).unwrap().requirements), None);
        let timed = DestinationMediaProfile::RtpL24 {
            address: IpAddr::from([127, 0, 0, 1]), port: 5006,
            payload_type: 96, packet_time_us: Some(250),
            network_interface: None,
        };
        let requirements = estimate_pipeline_requirements(&source, &timed).unwrap().requirements;
        assert!(matches!(worker.placement_rejection(&requirements),
            Some(crate::worker::PlacementRejection::MissingCapabilities(missing))
            if missing.contains(&"mediaPath:rtp_l24_packet_time".to_owned())
                && missing.contains(&"mediaPath:rtp_l16_to_rtp_l24".to_owned())));
        worker.capabilities.media_paths = requirements.media_paths.clone();
        assert_eq!(worker.placement_rejection(&requirements), None);
    }

    #[test]
    fn pcm_to_mpeg_ts_encodes_with_the_selected_codec_and_bitrate() {
        let source = SourceMediaProfile::AlsaL16 {
            device: "hw:1,0".to_owned(),
        };
        let mut destination = DestinationMediaProfile::SrtMpegTs {
            host: "127.0.0.1".to_owned(),
            port: 6000,
            mode: SrtMode::Caller,
            network_interface: None,
            audio_codec: None, audio_bitrate_kbps: None,
        };
        let estimate = estimate_pipeline_requirements(&source, &destination).unwrap();
        assert_eq!(estimate.media_path.conversion(), MediaConversion::MpegTsEncode);
        assert_eq!(estimate.requirements.codecs, ["aac-lc-encode".to_owned()].into_iter().collect());
        assert_eq!(estimate.requirements.media_paths, ["alsa_l16_to_srt_mpeg_ts".to_owned()].into_iter().collect());
        assert_eq!(estimate.requirements.egress_bits_per_second, Some(128_000));
        if let DestinationMediaProfile::SrtMpegTs { audio_codec, audio_bitrate_kbps, .. } = &mut destination {
            *audio_codec = Some(MpegTsAudioCodec::Mp3);
            *audio_bitrate_kbps = Some(192);
        }
        let estimate = estimate_pipeline_requirements(&source, &destination).unwrap();
        assert_eq!(estimate.requirements.codecs, ["mp3-encode".to_owned()].into_iter().collect());
        assert_eq!(estimate.requirements.egress_bits_per_second, Some(192_000));
        for (codec, bitrate, valid) in [
            (None, 32, true), (None, 320, true), (None, 31, false), (None, 321, false),
            (Some(MpegTsAudioCodec::Aac), 100, true), (Some(MpegTsAudioCodec::Mp3), 100, false),
        ] {
            if let DestinationMediaProfile::SrtMpegTs { audio_codec, audio_bitrate_kbps, .. } = &mut destination {
                *audio_codec = codec;
                *audio_bitrate_kbps = Some(bitrate);
            }
            assert_eq!(
                validate_destination_profile(&destination).is_ok(), valid, "{codec:?} {bitrate}"
            );
        }
    }

    #[test]
    fn every_same_worker_pair_has_a_planned_path() {
        let sources = [
            SourceMediaProfile::AlsaL16 { device: "hw:0".to_owned() },
            SourceMediaProfile::WasapiL16 { device: "endpoint".to_owned() },
            SourceMediaProfile::SrtMpegTs {
                host: "127.0.0.1".to_owned(), port: 6000, mode: SrtMode::Listener,
                network_interface: None, audio_pid: Some(0x101),
            },
            SourceMediaProfile::UdpMpegTs {
                bind_address: IpAddr::from([0, 0, 0, 0]), port: 5000,
                network_interface: None, audio_pid: None,
            },
            SourceMediaProfile::Hls { uri: "http://127.0.0.1/index.m3u8".to_owned() },
            SourceMediaProfile::Icecast { uri: "http://127.0.0.1:8000/arc".to_owned() },
            SourceMediaProfile::RtpMp2t {
                bind_address: IpAddr::from([0, 0, 0, 0]), port: 5000,
                network_interface: None, audio_pid: None,
            },
            SourceMediaProfile::RtpL16 {
                bind_address: IpAddr::from([0, 0, 0, 0]), port: 5004, payload_type: 96,
                network_interface: None,
            },
            SourceMediaProfile::RtpL24 {
                bind_address: IpAddr::from([0, 0, 0, 0]), port: 5004, payload_type: 96,
                multicast_interface: None, network_interface: None,
            },
        ];
        let destinations = [
            DestinationMediaProfile::RtpL16 {
                address: IpAddr::from([127, 0, 0, 1]), port: 5004, payload_type: 96,
                packet_time_us: None, network_interface: None,
            },
            DestinationMediaProfile::RtpL24 {
                address: IpAddr::from([127, 0, 0, 1]), port: 5004, payload_type: 96,
                packet_time_us: None, network_interface: None,
            },
            DestinationMediaProfile::SrtMpegTs {
                host: "127.0.0.1".to_owned(), port: 6000, mode: SrtMode::Caller,
                network_interface: None, audio_codec: None, audio_bitrate_kbps: None,
            },
            DestinationMediaProfile::UdpMpegTs {
                address: IpAddr::from([127, 0, 0, 1]), port: 5000,
                network_interface: None, audio_codec: None, audio_bitrate_kbps: None,
            },
            DestinationMediaProfile::AlsaL16 { device: "hw:0".to_owned() },
            DestinationMediaProfile::WasapiL16 { device: "endpoint".to_owned() },
        ];
        let mut planned = 0;
        for source in &sources {
            for destination in &destinations {
                let path = MediaPath::new(source.kind(), destination.kind());
                let result = estimate_pipeline_requirements(source, destination);
                if path.requires_two_workers() {
                    assert_eq!(result, Err(MediaProfileError::CrossWorkerRouteUnsupported), "{path}");
                    continue;
                }
                let estimate = result.unwrap_or_else(|error| panic!("{path}: {error}"));
                assert_eq!(estimate.media_path, path);
                assert_eq!(MediaPath::parse(&path.id()), Some(path));
                assert_eq!(path.to_string(), path.id());
                if !path.is_legacy() {
                    assert!(estimate.requirements.media_paths.contains(&path.id()), "{path}");
                }
                planned += 1;
            }
        }
        assert_eq!(planned, 9 * 6 - 2);
    }

    #[test]
    fn mpeg_ts_audio_pid_must_be_an_elementary_stream_pid() {
        for (pid, valid) in [(0x0f, false), (0x10, true), (0x1ffe, true), (0x1fff, false)] {
            let source = SourceMediaProfile::UdpMpegTs {
                bind_address: IpAddr::from([0, 0, 0, 0]), port: 5000,
                network_interface: None, audio_pid: Some(pid),
            };
            assert_eq!(
                validate_source_profile(&source).err(),
                (!valid).then_some(MediaProfileError::InvalidMpegTsAudioPid)
            );
        }
    }

    #[test]
    fn rejects_invalid_endpoint_values_before_planning() {
        let source = SourceMediaProfile::RtpMp2t {
            bind_address: IpAddr::from([0, 0, 0, 0]),
            port: 0,
            network_interface: None,
            audio_pid: None,
        };
        let destination = DestinationMediaProfile::SrtMpegTs {
            host: "127.0.0.1".to_owned(),
            port: 6000,
            mode: SrtMode::Caller,
            network_interface: None,
            audio_codec: None, audio_bitrate_kbps: None,
        };

        assert_eq!(
            plan_media_path(&source, &destination),
            Err(MediaProfileError::InvalidPort)
        );
    }

    #[test]
    fn rejects_non_dynamic_rtp_l24_payload_types() {
        let source = SourceMediaProfile::RtpL24 {
            bind_address: IpAddr::from([0, 0, 0, 0]),
            port: 5004,
            payload_type: 33,
            multicast_interface: None,
            network_interface: None,
        };
        let destination = DestinationMediaProfile::RtpL24 {
            address: IpAddr::from([127, 0, 0, 1]),
            port: 5006,
            payload_type: 128,
            packet_time_us: None,
            network_interface: None,
        };

        assert_eq!(
            validate_source_profile(&source),
            Err(MediaProfileError::InvalidRtpPayloadType)
        );
        assert_eq!(
            validate_destination_profile(&destination),
            Err(MediaProfileError::InvalidRtpPayloadType)
        );
    }

    #[test]
    fn validates_zephyr_profile_and_plans_rtp_output() {
        let source = SourceMediaProfile::ZephyrConnectRtp {
            interface_id: "ethernet-test".to_owned(),
            bind_address: IpAddr::from([0, 0, 0, 0]),
            port: 9150,
            allowed_source_address: IpAddr::from([99, 49, 96, 47]),
            allowed_source_port: 55097,
            audio_payload_type: 99,
            gpio_payload_type: 25,
            audio_ssrc: 0x00518c3b,
            gpio_ssrc: 0x00547420,
            auto_relearn_identity: false,
            audio_buffer_ms: 500,
            adts: crate::zephyr::AdtsProfile::default(),
            gpio: crate::zephyr::ZephyrGpioProfile::default(),
        };
        let destination = DestinationMediaProfile::RtpL16 {
            address: IpAddr::from([127, 0, 0, 1]),
            port: 5004,
            payload_type: 96,
            packet_time_us: None,
            network_interface: None,
        };

        assert_eq!(validate_source_profile(&source), Ok(()));
        for (pt, distinct, valid) in [(25, true, true), (99, true, true), (98, true, false), (99, false, false)] {
            let mut configured = source.clone();
            if let SourceMediaProfile::ZephyrConnectRtp { gpio_payload_type, audio_ssrc, gpio_ssrc, .. } = &mut configured {
                *gpio_payload_type = pt;
                if !distinct { *gpio_ssrc = *audio_ssrc; }
            }
            assert_eq!(validate_source_profile(&configured).is_ok(), valid);
        }
        for (buffer, valid) in [(0, true), (5_000, true), (5_001, false)] {
            let mut configured = source.clone();
            if let SourceMediaProfile::ZephyrConnectRtp { audio_buffer_ms, .. } = &mut configured {
                *audio_buffer_ms = buffer;
            }
            assert_eq!(validate_source_profile(&configured).is_ok(), valid);
        }
        assert_eq!(
            plan_media_path(&source, &destination),
            Ok(MediaPath::ZephyrConnectRtpToRtpL16)
        );
        for max_bytes in [0, 6, 65_537] {
            let mut invalid = source.clone();
            if let SourceMediaProfile::ZephyrConnectRtp { adts, .. } = &mut invalid {
                adts.max_reassembly_bytes = max_bytes;
            }
            for (min, max) in [(0, 160), (161, 160), (96, 1_000_001)] {
                let mut invalid = source.clone();
                if let SourceMediaProfile::ZephyrConnectRtp { adts, .. } = &mut invalid {
                    adts.bitrate_warning_min_kbps = min;
                    adts.bitrate_warning_max_kbps = max;
                }
                assert_eq!(
                    validate_source_profile(&invalid),
                    Err(MediaProfileError::InvalidZephyrProfile)
                );
            }
            assert_eq!(
                validate_source_profile(&invalid),
                Err(MediaProfileError::InvalidZephyrProfile)
            );
        }
        let mut invalid_sender = source.clone();
        if let SourceMediaProfile::ZephyrConnectRtp {
            allowed_source_address,
            auto_relearn_identity,
            ..
        } = &mut invalid_sender
        {
            *allowed_source_address = IpAddr::from([0, 0, 0, 0]);
            *auto_relearn_identity = true;
        }
        assert_eq!(
            validate_source_profile(&invalid_sender),
            Err(MediaProfileError::InvalidZephyrProfile)
        );
        let mut mapped = source.clone();
        if let SourceMediaProfile::ZephyrConnectRtp { gpio, .. } = &mut mapped {
            gpio.software_output_pins = Some([Some(3), None, Some(1), None, None]);
            gpio.timing_mode = ZephyrTimingMode::Arrival;
        }
        assert_eq!(validate_source_profile(&mapped), Ok(()));
        for pins in [
            [Some(3), Some(3), None, None, None],
            [Some(5), None, None, None, None],
            [None; 5],
        ] {
            let mut invalid = mapped.clone();
            if let SourceMediaProfile::ZephyrConnectRtp { gpio, .. } = &mut invalid {
                gpio.software_output_pins = Some(pins);
            }
            assert_eq!(validate_source_profile(&invalid), Err(MediaProfileError::InvalidZephyrProfile));
        }
        for mode in [ZephyrTimingMode::DecodedPlayout, ZephyrTimingMode::RtpTimestamp, ZephyrTimingMode::ConfiguredOffset] {
            let mut synchronized = mapped.clone();
            if let SourceMediaProfile::ZephyrConnectRtp { gpio, .. } = &mut synchronized {
                gpio.timing_mode = mode;
            }
            assert_eq!(validate_source_profile(&synchronized), Ok(()));
        }
        for offset in [-5_001, 5_001] {
            let mut invalid = mapped.clone();
            if let SourceMediaProfile::ZephyrConnectRtp { gpio, .. } = &mut invalid {
                gpio.timing_mode = ZephyrTimingMode::ConfiguredOffset;
                gpio.timing_offset_ms = offset;
            }
            assert_eq!(validate_source_profile(&invalid), Err(MediaProfileError::InvalidZephyrProfile));
        }
        let mut debounced = mapped.clone();
        if let SourceMediaProfile::ZephyrConnectRtp { gpio, .. } = &mut debounced {
            gpio.transition_debounce_ms = 1;
        }
        assert_eq!(validate_source_profile(&debounced), Ok(()));
        for offset in [0, 7, 8] {
            let mut invalid = mapped.clone();
            if let SourceMediaProfile::ZephyrConnectRtp { gpio, .. } = &mut invalid {
                gpio.group_field_offset = Some(offset);
            }
            assert_eq!(validate_source_profile(&invalid), Err(MediaProfileError::InvalidZephyrProfile));
        }
        let mut validated_group = mapped.clone();
        if let SourceMediaProfile::ZephyrConnectRtp { gpio, .. } = &mut validated_group {
            gpio.group_field_offset = Some(7);
            gpio.expected_provider_fields[6] = Some(0x34);
        }
        assert_eq!(validate_source_profile(&validated_group), Ok(()));
    }

    #[test]
    fn plans_phase4_udp_hls_icecast_and_platform_paths() {
        let udp_source = SourceMediaProfile::UdpMpegTs {
            bind_address: IpAddr::from([0, 0, 0, 0]),
            port: 5000,
            network_interface: None,
            audio_pid: None,
        };
        let udp_destination = DestinationMediaProfile::UdpMpegTs {
            address: IpAddr::from([127, 0, 0, 1]),
            port: 5001,
            network_interface: None,
            audio_codec: None, audio_bitrate_kbps: None,
        };
        assert_eq!(
            plan_media_path(&udp_source, &udp_destination),
            Ok(MediaPath::UdpMpegTsToUdpMpegTs)
        );

        let hls_source = SourceMediaProfile::Hls {
            uri: "http://127.0.0.1/playlist.m3u8".to_owned(),
        };
        let rtp_destination = DestinationMediaProfile::RtpL16 {
            address: IpAddr::from([127, 0, 0, 1]),
            port: 5004,
            payload_type: 96,
            packet_time_us: None,
            network_interface: None,
        };
        assert_eq!(
            plan_media_path(&hls_source, &rtp_destination),
            Ok(MediaPath::HlsToRtpL16)
        );

        let icecast_source = SourceMediaProfile::Icecast {
            uri: "http://127.0.0.1:8000/arc".to_owned(),
        };
        assert_eq!(
            plan_media_path(&icecast_source, &rtp_destination),
            Ok(MediaPath::IcecastToRtpL16)
        );

    }

    #[test]
    fn validates_optional_multicast_and_tcp_control_profiles() {
        let legacy = SourceMediaProfile::RtpL24 {
            bind_address: IpAddr::from([239, 192, 80, 125]), port: 5004,
            payload_type: 96, multicast_interface: None,
            network_interface: None,
        };
        assert!(validate_source_profile(&legacy).is_ok());
        for interface in ["", " ", "eth0,eth1", "eth0\n"] {
            let mut profile = legacy.clone();
            if let SourceMediaProfile::RtpL24 { multicast_interface, .. } = &mut profile {
                *multicast_interface = Some(interface.to_owned());
            }
            assert_eq!(validate_source_profile(&profile), Err(MediaProfileError::InvalidMulticastInterface));
        }
        let tcp = SourceMediaProfile::ZephyrConnectTcp {
            interface_id: "audio".to_owned(), bind_address: IpAddr::from([0, 0, 0, 0]),
            port: 9150, allowed_source_address: IpAddr::from([192, 168, 50, 149]),
            adts: AdtsProfile::default(), interleaved_gpio: None,
        };
        for (payload_type, valid) in [(25, true), (99, true), (96, false)] {
            let mut profile = tcp.clone();
            if let SourceMediaProfile::ZephyrConnectTcp { interleaved_gpio, .. } = &mut profile {
                *interleaved_gpio = Some(ZephyrTcpControlProfile { payload_type, ssrc: 0x06c4e420 });
            }
            assert_eq!(validate_source_profile(&profile).is_ok(), valid);
        }
    }

    #[test]
    fn tcp_zephyr_requires_unicast_sender_and_plans_audio_without_gpio() {
        let mut source = SourceMediaProfile::ZephyrConnectTcp {
            interface_id: "audio".to_owned(),
            bind_address: IpAddr::from([0, 0, 0, 0]),
            port: 9150,
            allowed_source_address: IpAddr::from([192, 168, 50, 149]),
            adts: crate::zephyr::AdtsProfile::default(),
            interleaved_gpio: None,
        };
        let destination = DestinationMediaProfile::RtpL16 {
            address: IpAddr::from([127, 0, 0, 1]),
            port: 5004,
            payload_type: 96,
            packet_time_us: None,
            network_interface: None,
        };
        let estimate = estimate_pipeline_requirements(&source, &destination).unwrap();
        assert_eq!(estimate.media_path, MediaPath::ZephyrConnectTcpToRtpL16);
        assert!(estimate.requirements.signal_parsers.is_empty());
        if let SourceMediaProfile::ZephyrConnectTcp { allowed_source_address, .. } = &mut source {
            *allowed_source_address = IpAddr::from([0, 0, 0, 0]);
        }
        assert_eq!(validate_source_profile(&source), Err(MediaProfileError::InvalidZephyrProfile));
    }

    #[test]
    fn validates_rtp_l16_payload_type_and_srt_input_host() {
        let rtp_source = SourceMediaProfile::RtpL16 {
            bind_address: IpAddr::from([0, 0, 0, 0]),
            port: 5004,
            payload_type: 33,
            network_interface: None,
        };
        let srt_source = SourceMediaProfile::SrtMpegTs {
            host: "invalid host".to_owned(),
            port: 6000,
            mode: SrtMode::Listener,
            network_interface: None,
            audio_pid: None,
        };

        assert_eq!(
            validate_source_profile(&rtp_source),
            Err(MediaProfileError::InvalidRtpPayloadType)
        );
        assert_eq!(
            validate_source_profile(&srt_source),
            Err(MediaProfileError::InvalidHost)
        );
    }

    #[test]
    fn estimates_each_supported_path_without_assuming_unknown_bitrates() {
        let address = IpAddr::from([127, 0, 0, 1]);
        let rtp_l16 = DestinationMediaProfile::RtpL16 {
            address,
            port: 5000,
            payload_type: 96,
            packet_time_us: None,
            network_interface: None,
        };
        let rtp_l24 = DestinationMediaProfile::RtpL24 {
            address,
            port: 5000,
            payload_type: 96,
            packet_time_us: None,
            network_interface: None,
        };
        let srt = DestinationMediaProfile::SrtMpegTs {
            host: "127.0.0.1".to_owned(),
            port: 5000,
            mode: SrtMode::Caller,
            network_interface: None,
            audio_codec: None, audio_bitrate_kbps: None,
        };
        let cases = [
            (
                SourceMediaProfile::AlsaL16 {
                    device: "hw:0".to_owned(),
                },
                rtp_l16.clone(),
                MediaPath::AlsaL16ToRtpL16,
                "alsa_l16",
                "rtp_l16",
            ),
            (
                SourceMediaProfile::RtpL16 {
                    bind_address: address,
                    port: 5000,
                    payload_type: 96,
                    network_interface: None,
                },
                rtp_l16,
                MediaPath::RtpL16ToRtpL16,
                "rtp_l16",
                "rtp_l16",
            ),
            (
                SourceMediaProfile::RtpL24 {
                    bind_address: address,
                    port: 5000,
                    payload_type: 96,
                    multicast_interface: None,
                    network_interface: None,
                },
                rtp_l24,
                MediaPath::RtpL24ToRtpL24,
                "rtp_l24",
                "rtp_l24",
            ),
            (
                SourceMediaProfile::RtpMp2t {
                    bind_address: address,
                    port: 5000,
                    network_interface: None,
                    audio_pid: None,
                },
                srt.clone(),
                MediaPath::RtpMp2tToSrtMpegTs,
                "rtp_mp2t",
                "srt_mpeg_ts",
            ),
            (
                SourceMediaProfile::SrtMpegTs {
                    host: "127.0.0.1".to_owned(),
                    port: 5000,
                    mode: SrtMode::Listener,
                    network_interface: None,
                    audio_pid: None,
                },
                srt,
                MediaPath::SrtMpegTsToSrtMpegTs,
                "srt_mpeg_ts",
                "srt_mpeg_ts",
            ),
        ];
        for (source, destination, path, source_adapter, destination_adapter) in cases {
            let estimate = estimate_pipeline_requirements(&source, &destination).unwrap();
            assert_eq!(
                estimate,
                estimate_pipeline_requirements(&source, &destination).unwrap()
            );
            assert_eq!(estimate.media_path, path);
            assert_eq!(
                estimate.requirements.source_adapter.as_deref(),
                Some(source_adapter)
            );
            assert_eq!(
                estimate.requirements.destination_adapter.as_deref(),
                Some(destination_adapter)
            );
            assert_eq!(estimate.requirements.capacity_units, 2);
            if path == MediaPath::AlsaL16ToRtpL16 {
                assert_eq!(estimate.requirements.platform, Some(Platform::Linux));
                assert_eq!(
                    estimate.requirements.audio_backends,
                    ["alsa".to_owned()].into_iter().collect()
                );
                assert_eq!(estimate.ingress_payload_bits_per_second, None);
                assert_eq!(estimate.egress_payload_bits_per_second, Some(1_536_000));
            } else {
                assert_eq!(estimate.requirements.platform, None);
                assert!(estimate.requirements.audio_backends.is_empty());
                assert_eq!(estimate.ingress_payload_bits_per_second, None);
                assert_eq!(estimate.egress_payload_bits_per_second, None);
            }
        }
    }

    #[test]
    fn empty_wasapi_endpoint_reports_the_correct_device_type() {
        assert_eq!(
            validate_source_profile(&SourceMediaProfile::WasapiL16 { device: " ".to_owned() }),
            Err(MediaProfileError::InvalidWasapiDevice)
        );
        assert_eq!(
            validate_destination_profile(&DestinationMediaProfile::WasapiL16 { device: String::new() }),
            Err(MediaProfileError::InvalidWasapiDevice)
        );
        assert_eq!(MediaProfileError::InvalidWasapiDevice.to_string(), "WASAPI endpoint ID must not be empty");
    }

    #[test]
    fn native_output_paths_require_their_platform_and_backend() {
        use crate::worker::{PlacementRejection, Worker, WorkerCapabilities, WorkerCapacity, WorkerState};
        let source = SourceMediaProfile::RtpL16 {
            bind_address: IpAddr::from([127, 0, 0, 1]),
            port: 5000,
            payload_type: 96,
            network_interface: None,
        };
        for (destination, path, platform, backend) in [
            (
                DestinationMediaProfile::AlsaL16 { device: "null".to_owned() },
                MediaPath::RtpL16ToAlsaL16,
                Platform::Linux,
                "alsa",
            ),
            (
                DestinationMediaProfile::WasapiL16 { device: "test".to_owned() },
                MediaPath::RtpL16ToWasapiL16,
                Platform::Windows,
                "wasapi",
            ),
        ] {
            let estimate = estimate_pipeline_requirements(&source, &destination).unwrap();
            assert_eq!(estimate.media_path, path);
            assert_eq!(estimate.requirements.platform, Some(platform));
            assert_eq!(estimate.requirements.audio_backends, [backend.to_owned()].into_iter().collect());
            let mut worker = Worker {
                id: uuid::Uuid::new_v4(),
                stable_name: "test-worker".to_owned(),
                version: "test".to_owned(),
                state: WorkerState::Ready,
                capabilities: WorkerCapabilities {
                    source_adapters: ["rtp_l16".to_owned()].into_iter().collect(),
                    destination_adapters: [destination.adapter_id().to_owned()].into_iter().collect(),
                    audio_backends: [backend.to_owned()].into_iter().collect(),
                    platform: Some(platform),
                    ..WorkerCapabilities::default()
                },
                capacity: WorkerCapacity {
                    total_capacity_units: 2,
                    assigned_capacity_units: 0,
                    cpu_utilization_ratio: None,
                    memory_utilization_ratio: None,
                    ingress_bits_per_second: None,
                    egress_bits_per_second: None,
                },
                last_heartbeat: chrono::Utc::now(),
            };
            assert_eq!(worker.placement_rejection(&estimate.requirements), None);
            worker.capabilities.audio_backends.clear();
            assert!(matches!(worker.placement_rejection(&estimate.requirements), Some(PlacementRejection::MissingCapabilities(_))));
            worker.capabilities.audio_backends.insert(backend.to_owned());
            worker.capabilities.platform = Some(match platform {
                Platform::Linux => Platform::Windows,
                Platform::Windows => Platform::Linux,
            });
            assert!(matches!(worker.placement_rejection(&estimate.requirements), Some(PlacementRejection::MissingCapabilities(_))));
        }
    }

    #[test]
    fn rtp_l24_to_wasapi_requires_windows_and_l24_input() {
        let source = SourceMediaProfile::RtpL24 {
            bind_address: IpAddr::from([239, 192, 80, 125]),
            port: 5004,
            payload_type: 96,
            multicast_interface: Some("ethernet".to_owned()),
            network_interface: None,
        };
        let destination = DestinationMediaProfile::WasapiL16 { device: "test".to_owned() };
        let estimate = estimate_pipeline_requirements(&source, &destination).unwrap();
        assert_eq!(estimate.media_path, MediaPath::RtpL24ToWasapiL16);
        assert_eq!(estimate.media_path.id(), "rtp_l24_to_wasapi_l16");
        assert_eq!(estimate.requirements.source_adapter.as_deref(), Some("rtp_l24"));
        assert_eq!(estimate.requirements.destination_adapter.as_deref(), Some("wasapi_l16"));
        assert_eq!(estimate.requirements.platform, Some(Platform::Windows));
        assert_eq!(estimate.requirements.audio_backends, ["wasapi".to_owned()].into_iter().collect());
        assert_eq!(estimate.requirements.media_paths, ["rtp_l24_to_wasapi_l16".to_owned()].into_iter().collect());
        let worker = crate::worker::Worker {
            id: uuid::Uuid::new_v4(),
            stable_name: "test-worker".to_owned(),
            version: "test".to_owned(),
            state: crate::worker::WorkerState::Ready,
            capabilities: crate::worker::WorkerCapabilities {
                source_adapters: ["rtp_l24".to_owned()].into_iter().collect(),
                destination_adapters: ["wasapi_l16".to_owned()].into_iter().collect(),
                audio_backends: ["wasapi".to_owned()].into_iter().collect(),
                platform: Some(Platform::Windows),
                ..Default::default()
            },
            capacity: crate::worker::WorkerCapacity {
                total_capacity_units: 2,
                assigned_capacity_units: 0,
                cpu_utilization_ratio: None,
                memory_utilization_ratio: None,
                ingress_bits_per_second: None,
                egress_bits_per_second: None,
            },
            last_heartbeat: chrono::Utc::now(),
        };
        assert!(matches!(
            worker.placement_rejection(&estimate.requirements),
            Some(crate::worker::PlacementRejection::MissingCapabilities(missing))
                if missing == ["mediaPath:rtp_l24_to_wasapi_l16"]
        ));
        let mut upgraded = worker;
        upgraded.capabilities.media_paths.insert("rtp_l24_to_wasapi_l16".to_owned());
        assert_eq!(upgraded.placement_rejection(&estimate.requirements), None);
    }

    #[test]
    fn rejects_alsa_and_wasapi_on_one_route() {
        let alsa = SourceMediaProfile::AlsaL16 { device: "null".to_owned() };
        let wasapi = DestinationMediaProfile::WasapiL16 { device: "test".to_owned() };
        assert_eq!(
            estimate_pipeline_requirements(&alsa, &wasapi),
            Err(MediaProfileError::CrossWorkerRouteUnsupported)
        );
        let wasapi = SourceMediaProfile::WasapiL16 { device: "test".to_owned() };
        let alsa = DestinationMediaProfile::AlsaL16 { device: "null".to_owned() };
        assert_eq!(
            estimate_pipeline_requirements(&wasapi, &alsa),
            Err(MediaProfileError::CrossWorkerRouteUnsupported)
        );
    }

    #[test]
    fn estimate_rejects_invalid_or_unsupported_paths() {
        let source = SourceMediaProfile::AlsaL16 {
            device: String::new(),
        };
        let destination = DestinationMediaProfile::SrtMpegTs {
            host: "127.0.0.1".to_owned(),
            port: 5000,
            mode: SrtMode::Caller,
            network_interface: None,
            audio_codec: None, audio_bitrate_kbps: None,
        };
        assert_eq!(
            estimate_pipeline_requirements(&source, &destination),
            Err(MediaProfileError::InvalidAlsaDevice)
        );
        let source = SourceMediaProfile::AlsaL16 {
            device: "hw:0".to_owned(),
        };
        assert!(estimate_pipeline_requirements(&source, &destination).is_ok());
    }

    #[test]
    fn estimate_enforces_worker_capabilities_and_capacity() {
        use crate::worker::{
            Architecture, PlacementRejection, Worker, WorkerCapabilities, WorkerCapacity,
            WorkerState,
        };
        use chrono::Utc;
        use uuid::Uuid;

        let source = SourceMediaProfile::AlsaL16 {
            device: "hw:0".to_owned(),
        };
        let destination = DestinationMediaProfile::RtpL16 {
            address: IpAddr::from([127, 0, 0, 1]),
            port: 5004,
            payload_type: 96,
            packet_time_us: None,
            network_interface: None,
        };
        let requirements = estimate_pipeline_requirements(&source, &destination)
            .unwrap()
            .requirements;
        let mut worker = Worker {
            id: Uuid::new_v4(),
            stable_name: "test-worker".to_owned(),
            version: "0.1.0".to_owned(),
            state: WorkerState::Ready,
            capabilities: WorkerCapabilities {
                source_adapters: ["alsa_l16".to_owned()].into_iter().collect(),
                destination_adapters: ["rtp_l16".to_owned()].into_iter().collect(),
                audio_backends: ["alsa".to_owned()].into_iter().collect(),
                platform: Some(Platform::Linux),
                architecture: Some(Architecture::X86_64),
                ..WorkerCapabilities::default()
            },
            capacity: WorkerCapacity {
                total_capacity_units: 2,
                assigned_capacity_units: 0,
                cpu_utilization_ratio: None,
                memory_utilization_ratio: None,
                ingress_bits_per_second: None,
                egress_bits_per_second: None,
            },
            last_heartbeat: Utc::now(),
        };
        assert_eq!(worker.placement_rejection(&requirements), None);
        worker.capabilities.audio_backends.clear();
        assert!(matches!(
            worker.placement_rejection(&requirements),
            Some(PlacementRejection::MissingCapabilities(_))
        ));
        worker.capabilities.audio_backends.insert("alsa".to_owned());
        worker.capabilities.platform = Some(Platform::Windows);
        assert!(matches!(
            worker.placement_rejection(&requirements),
            Some(PlacementRejection::MissingCapabilities(_))
        ));
        worker.capabilities.platform = Some(Platform::Linux);
        worker.capacity.assigned_capacity_units = 1;
        assert_eq!(
            worker.placement_rejection(&requirements),
            Some(PlacementRejection::InsufficientCapacity {
                required: 2,
                available: 1
            })
        );
    }
}
