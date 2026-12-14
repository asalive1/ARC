use std::{error::Error, fmt, net::IpAddr};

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
    },
    UdpMpegTs {
        bind_address: IpAddr,
        port: u16,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        network_interface: Option<String>,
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
    },
    UdpMpegTs {
        address: IpAddr,
        port: u16,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        network_interface: Option<String>,
    },
    Hls {
        location: String,
    },
    Icecast {
        host: String,
        port: u16,
        mount: String,
        username: String,
        password: String,
        codec: StreamingCodec,
    },
    AlsaL16 {
        device: String,
    },
    WasapiL16 {
        device: String,
    },
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum StreamingCodec {
    Aac,
    Mp3,
    Opus,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum MediaPath {
    AlsaL16ToRtpL16,
    AlsaL16ToRtpL24,
    AlsaL16ToAlsaL16,
    AlsaL16ToWasapiL16,
    AlsaL16ToUdpMpegTs,
    RtpL16ToRtpL16,
    RtpL16ToRtpL24,
    RtpL24ToRtpL16,
    RtpL24ToRtpL24,
    RtpMp2tToSrtMpegTs,
    UdpMpegTsToUdpMpegTs,
    UdpMpegTsToSrtMpegTs,
    SrtMpegTsToUdpMpegTs,
    SrtMpegTsToSrtMpegTs,
    HlsToRtpL16,
    HlsToRtpL24,
    IcecastToRtpL16,
    IcecastToRtpL24,
    RtpL16ToHls,
    RtpL24ToHls,
    RtpL16ToIcecast,
    RtpL24ToIcecast,
    RtpL16ToAlsaL16,
    RtpL24ToAlsaL16,
    RtpL16ToWasapiL16,
    RtpL24ToWasapiL16,
    ZephyrConnectRtpToRtpL16,
    ZephyrConnectRtpToRtpL24,
    ZephyrConnectTcpToRtpL16,
    ZephyrConnectTcpToRtpL24,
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

    pub const fn adapter_id(&self) -> &'static str {
        match self {
            Self::AlsaL16 { .. } => "alsa_l16",
            Self::WasapiL16 { .. } => "wasapi_l16",
            Self::SrtMpegTs { .. } => "srt_mpeg_ts",
            Self::UdpMpegTs { .. } => "udp_mpeg_ts",
            Self::Hls { .. } => "hls",
            Self::Icecast { .. } => "icecast",
            Self::RtpMp2t { .. } => "rtp_mp2t",
            Self::RtpL16 { .. } => "rtp_l16",
            Self::RtpL24 { .. } => "rtp_l24",
            Self::ZephyrConnectRtp { .. } => "zephyr_connect_rtp",
            Self::ZephyrConnectTcp { .. } => "zephyr_connect_tcp",
        }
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

    pub const fn adapter_id(&self) -> &'static str {
        match self {
            Self::RtpL16 { .. } => "rtp_l16",
            Self::RtpL24 { .. } => "rtp_l24",
            Self::SrtMpegTs { .. } => "srt_mpeg_ts",
            Self::UdpMpegTs { .. } => "udp_mpeg_ts",
            Self::Hls { .. } => "hls",
            Self::Icecast { .. } => "icecast",
            Self::AlsaL16 { .. } => "alsa_l16",
            Self::WasapiL16 { .. } => "wasapi_l16",
        }
    }
}

impl MediaPath {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::AlsaL16ToRtpL16 => "alsa_l16_to_rtp_l16",
            Self::AlsaL16ToRtpL24 => "alsa_l16_to_rtp_l24",
            Self::AlsaL16ToAlsaL16 => "alsa_l16_to_alsa_l16",
            Self::AlsaL16ToWasapiL16 => "alsa_l16_to_wasapi_l16",
            Self::AlsaL16ToUdpMpegTs => "alsa_l16_to_udp_mpeg_ts",
            Self::RtpL16ToRtpL16 => "rtp_l16_to_rtp_l16",
            Self::RtpL16ToRtpL24 => "rtp_l16_to_rtp_l24",
            Self::RtpL24ToRtpL16 => "rtp_l24_to_rtp_l16",
            Self::RtpL24ToRtpL24 => "rtp_l24_to_rtp_l24",
            Self::RtpMp2tToSrtMpegTs => "rtp_mp2t_to_srt_mpeg_ts",
            Self::UdpMpegTsToUdpMpegTs => "udp_mpeg_ts_to_udp_mpeg_ts",
            Self::UdpMpegTsToSrtMpegTs => "udp_mpeg_ts_to_srt_mpeg_ts",
            Self::SrtMpegTsToUdpMpegTs => "srt_mpeg_ts_to_udp_mpeg_ts",
            Self::SrtMpegTsToSrtMpegTs => "srt_mpeg_ts_to_srt_mpeg_ts",
            Self::HlsToRtpL16 => "hls_to_rtp_l16",
            Self::HlsToRtpL24 => "hls_to_rtp_l24",
            Self::IcecastToRtpL16 => "icecast_to_rtp_l16",
            Self::IcecastToRtpL24 => "icecast_to_rtp_l24",
            Self::RtpL16ToHls => "rtp_l16_to_hls",
            Self::RtpL24ToHls => "rtp_l24_to_hls",
            Self::RtpL16ToIcecast => "rtp_l16_to_icecast",
            Self::RtpL24ToIcecast => "rtp_l24_to_icecast",
            Self::RtpL16ToAlsaL16 => "rtp_l16_to_alsa_l16",
            Self::RtpL24ToAlsaL16 => "rtp_l24_to_alsa_l16",
            Self::RtpL16ToWasapiL16 => "rtp_l16_to_wasapi_l16",
            Self::RtpL24ToWasapiL16 => "rtp_l24_to_wasapi_l16",
            Self::ZephyrConnectRtpToRtpL16 => "zephyr_connect_rtp_to_rtp_l16",
            Self::ZephyrConnectRtpToRtpL24 => "zephyr_connect_rtp_to_rtp_l24",
            Self::ZephyrConnectTcpToRtpL16 => "zephyr_connect_tcp_to_rtp_l16",
            Self::ZephyrConnectTcpToRtpL24 => "zephyr_connect_tcp_to_rtp_l24",
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum MediaProfileError {
    InvalidAlsaDevice,
    InvalidWasapiDevice,
    InvalidHost,
    IcecastAacUnavailable,
    InvalidPort,
    InvalidRtpPayloadType,
    InvalidRtpPacketTime,
    InvalidMulticastInterface,
    InvalidHlsLocation,
    UnsupportedConversion,
    InvalidZephyrProfile,
}

impl fmt::Display for MediaProfileError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        let message = match self {
            Self::InvalidAlsaDevice => "ALSA device must not be empty",
            Self::InvalidWasapiDevice => "WASAPI endpoint ID must not be empty",
            Self::InvalidHost => "SRT host must not be empty or contain whitespace",
            Self::IcecastAacUnavailable => "AAC Icecast publishing is not supported yet; choose MP3 or Ogg/Opus",
            Self::InvalidPort => "media endpoint port must be nonzero",
            Self::InvalidRtpPayloadType => {
                "RTP audio payload type must be in the dynamic range 96..=127"
            }
            Self::InvalidRtpPacketTime => "RTP packet time must be 125 to 4000 microseconds in steps of 125",
            Self::InvalidMulticastInterface => "interface names must be nonempty, at most 255 bytes, without control characters or commas; legacy and selected interfaces must match",
            Self::InvalidHlsLocation => "HLS segment location must end in .ts and contain exactly one %05d or %d segment number placeholder",
            Self::UnsupportedConversion => "media conversion is not supported by Phase 1",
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

    match (source, destination) {
        (SourceMediaProfile::AlsaL16 { .. }, DestinationMediaProfile::RtpL16 { .. }) => {
            Ok(MediaPath::AlsaL16ToRtpL16)
        }
        (SourceMediaProfile::AlsaL16 { .. }, DestinationMediaProfile::RtpL24 { .. }) =>
            Ok(MediaPath::AlsaL16ToRtpL24),
        (SourceMediaProfile::AlsaL16 { .. }, DestinationMediaProfile::AlsaL16 { .. }) =>
            Ok(MediaPath::AlsaL16ToAlsaL16),
        (SourceMediaProfile::RtpL16 { .. }, DestinationMediaProfile::RtpL16 { .. }) => {
            Ok(MediaPath::RtpL16ToRtpL16)
        }
        (SourceMediaProfile::RtpL16 { .. }, DestinationMediaProfile::RtpL24 { .. }) =>
            Ok(MediaPath::RtpL16ToRtpL24),
        (SourceMediaProfile::RtpL24 { .. }, DestinationMediaProfile::RtpL16 { .. }) =>
            Ok(MediaPath::RtpL24ToRtpL16),
        (SourceMediaProfile::RtpL16 { .. }, DestinationMediaProfile::Hls { .. }) =>
            Ok(MediaPath::RtpL16ToHls),
        (SourceMediaProfile::RtpL24 { .. }, DestinationMediaProfile::Hls { .. }) =>
            Ok(MediaPath::RtpL24ToHls),
        (SourceMediaProfile::RtpL16 { .. }, DestinationMediaProfile::Icecast { .. }) =>
            Ok(MediaPath::RtpL16ToIcecast),
        (SourceMediaProfile::RtpL24 { .. }, DestinationMediaProfile::Icecast { .. }) =>
            Ok(MediaPath::RtpL24ToIcecast),
        (SourceMediaProfile::RtpL16 { .. }, DestinationMediaProfile::AlsaL16 { .. }) =>
            Ok(MediaPath::RtpL16ToAlsaL16),
        (SourceMediaProfile::RtpL24 { .. }, DestinationMediaProfile::AlsaL16 { .. }) =>
            Ok(MediaPath::RtpL24ToAlsaL16),
        (SourceMediaProfile::RtpL16 { .. }, DestinationMediaProfile::WasapiL16 { .. }) =>
            Ok(MediaPath::RtpL16ToWasapiL16),
        (SourceMediaProfile::RtpL24 { .. }, DestinationMediaProfile::WasapiL16 { .. }) =>
            Ok(MediaPath::RtpL24ToWasapiL16),
        (SourceMediaProfile::RtpL24 { .. }, DestinationMediaProfile::RtpL24 { .. }) => {
            Ok(MediaPath::RtpL24ToRtpL24)
        }
        (SourceMediaProfile::UdpMpegTs { .. }, DestinationMediaProfile::UdpMpegTs { .. }) =>
            Ok(MediaPath::UdpMpegTsToUdpMpegTs),
        (SourceMediaProfile::UdpMpegTs { .. }, DestinationMediaProfile::SrtMpegTs { .. }) =>
            Ok(MediaPath::UdpMpegTsToSrtMpegTs),
        (SourceMediaProfile::SrtMpegTs { .. }, DestinationMediaProfile::UdpMpegTs { .. }) =>
            Ok(MediaPath::SrtMpegTsToUdpMpegTs),
        (SourceMediaProfile::RtpMp2t { .. }, DestinationMediaProfile::SrtMpegTs { .. }) => {
            Ok(MediaPath::RtpMp2tToSrtMpegTs)
        }
        (SourceMediaProfile::SrtMpegTs { .. }, DestinationMediaProfile::SrtMpegTs { .. }) => {
            Ok(MediaPath::SrtMpegTsToSrtMpegTs)
        }
        (SourceMediaProfile::Hls { .. }, DestinationMediaProfile::RtpL16 { .. }) =>
            Ok(MediaPath::HlsToRtpL16),
        (SourceMediaProfile::Hls { .. }, DestinationMediaProfile::RtpL24 { .. }) =>
            Ok(MediaPath::HlsToRtpL24),
        (SourceMediaProfile::Icecast { .. }, DestinationMediaProfile::RtpL16 { .. }) =>
            Ok(MediaPath::IcecastToRtpL16),
        (SourceMediaProfile::Icecast { .. }, DestinationMediaProfile::RtpL24 { .. }) =>
            Ok(MediaPath::IcecastToRtpL24),
        (
            SourceMediaProfile::ZephyrConnectRtp { .. },
            DestinationMediaProfile::RtpL16 { .. },
        ) => Ok(MediaPath::ZephyrConnectRtpToRtpL16),
        (SourceMediaProfile::ZephyrConnectRtp { .. }, DestinationMediaProfile::RtpL24 { .. }) =>
            Ok(MediaPath::ZephyrConnectRtpToRtpL24),
        (
            SourceMediaProfile::ZephyrConnectTcp { .. },
            DestinationMediaProfile::RtpL16 { .. },
        ) => Ok(MediaPath::ZephyrConnectTcpToRtpL16),
        (SourceMediaProfile::ZephyrConnectTcp { .. }, DestinationMediaProfile::RtpL24 { .. }) =>
            Ok(MediaPath::ZephyrConnectTcpToRtpL24),
        _ => Err(MediaProfileError::UnsupportedConversion),
    }
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PipelineEstimate {
    pub media_path: MediaPath,
    pub requirements: PipelineRequirements,
    pub ingress_payload_bits_per_second: Option<u64>,
    pub egress_payload_bits_per_second: Option<u64>,
}

pub fn estimate_pipeline_requirements(
    source: &SourceMediaProfile,
    destination: &DestinationMediaProfile,
) -> Result<PipelineEstimate, MediaProfileError> {
    let media_path = plan_media_path(source, destination)?;
    let (platform, audio_backends, ingress, egress, codecs, signal_parsers) =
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
        MediaPath::AlsaL16ToWasapiL16 | MediaPath::AlsaL16ToUdpMpegTs =>
            return Err(MediaProfileError::UnsupportedConversion),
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
        MediaPath::RtpL16ToHls | MediaPath::RtpL24ToHls => (
            None,
            Default::default(),
            None,
            None,
            ["aac-lc-encode".to_owned()].into_iter().collect(),
            Default::default(),
        ),
        MediaPath::RtpL16ToIcecast | MediaPath::RtpL24ToIcecast => (
            None,
            Default::default(),
            None,
            None,
            [match destination {
                DestinationMediaProfile::Icecast { codec: StreamingCodec::Mp3, .. } => "mp3-encode",
                DestinationMediaProfile::Icecast { codec: StreamingCodec::Opus, .. } => "opus-encode",
                _ => return Err(MediaProfileError::IcecastAacUnavailable),
            }.to_owned()].into_iter().collect(),
            Default::default(),
        ),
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
                let mut required = std::collections::BTreeSet::new();
                if matches!(media_path,
                    MediaPath::RtpL24ToWasapiL16 | MediaPath::AlsaL16ToRtpL24
                    | MediaPath::RtpL16ToRtpL24 | MediaPath::RtpL24ToRtpL16
                    | MediaPath::RtpL24ToAlsaL16 | MediaPath::RtpL24ToHls
                    | MediaPath::RtpL24ToIcecast | MediaPath::HlsToRtpL24
                    | MediaPath::IcecastToRtpL24 | MediaPath::ZephyrConnectRtpToRtpL24
                    | MediaPath::ZephyrConnectTcpToRtpL24) {
                    required.insert(media_path.as_str().to_owned());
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

pub fn validate_source_profile(source: &SourceMediaProfile) -> Result<(), MediaProfileError> {
    if source.network_interface().is_some_and(|interface| !valid_interface_name(interface)) {
        return Err(MediaProfileError::InvalidMulticastInterface);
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
        | DestinationMediaProfile::UdpMpegTs { port: 0, .. }
        | DestinationMediaProfile::Icecast { port: 0, .. } => Err(MediaProfileError::InvalidPort),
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
        DestinationMediaProfile::Hls { location } => {
            let numbered = location.split_once("%05d").or_else(|| location.split_once("%d"));
            if !location.ends_with(".ts")
                || location.chars().any(char::is_control)
                || !numbered.is_some_and(|(before, after)| {
                    !before.contains('%') && !after.contains('%')
                        && !after.contains(['/', '\\'])
                })
            {
                Err(MediaProfileError::InvalidHlsLocation)
            } else {
                Ok(())
            }
        }
        DestinationMediaProfile::Icecast { codec: StreamingCodec::Aac, .. } =>
            Err(MediaProfileError::IcecastAacUnavailable),
        DestinationMediaProfile::Icecast { host, mount, username, password, .. } if
            host.trim().is_empty()
                || mount.trim().is_empty()
                || username.trim().is_empty()
                || password.is_empty() =>
            Err(MediaProfileError::InvalidHost),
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
    use crate::StreamingCodec;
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
    fn icecast_output_requires_only_the_selected_encoder_and_rejects_aac() {
        let source = SourceMediaProfile::RtpL16 {
            bind_address: IpAddr::from([127, 0, 0, 1]), port: 5004, payload_type: 96,
            network_interface: None,
        };
        for (codec, expected) in [(StreamingCodec::Mp3, "mp3-encode"), (StreamingCodec::Opus, "opus-encode")] {
            let destination = DestinationMediaProfile::Icecast {
                host: "127.0.0.1".to_owned(), port: 8000, mount: "/radio".to_owned(),
                username: "source".to_owned(), password: "example".to_owned(), codec,
            };
            let estimate = estimate_pipeline_requirements(&source, &destination).unwrap();
            assert_eq!(estimate.requirements.codecs, [expected.to_owned()].into_iter().collect());
            assert_eq!(estimate.requirements.egress_bits_per_second, None);
        }
        let unavailable = DestinationMediaProfile::Icecast {
            host: "127.0.0.1".to_owned(), port: 8000, mount: "/radio".to_owned(),
            username: "source".to_owned(), password: "example".to_owned(), codec: StreamingCodec::Aac,
        };
        assert_eq!(estimate_pipeline_requirements(&source, &unavailable), Err(MediaProfileError::IcecastAacUnavailable));
    }

    #[test]
    fn hls_output_requires_numbered_segments_and_only_an_aac_encoder() {
        let source = SourceMediaProfile::RtpL16 {
            bind_address: IpAddr::from([127, 0, 0, 1]),
            port: 5004,
            payload_type: 96,
            network_interface: None,
        };
        for (location, valid) in [
            ("/tmp/channel/segment%05d.ts", true),
            ("segment%d.ts", true),
            ("/tmp/hls", false),
            ("segment.ts", false),
            ("segment%s.ts", false),
            ("%d-%05d.ts", false),
            ("%05d/segment.ts", false),
            ("segment%05d.ts\n", false),
        ] {
            let destination = DestinationMediaProfile::Hls { location: location.to_owned() };
            assert_eq!(validate_destination_profile(&destination).is_ok(), valid, "{location}");
            if valid {
                let requirements = estimate_pipeline_requirements(&source, &destination).unwrap().requirements;
                assert_eq!(
                    requirements.codecs,
                    ["aac-lc-encode".to_owned()].into_iter().collect(),
                );
            }
        }
    }

    #[test]
    fn plans_mpeg_ts_rtp_to_srt_as_pass_through() {
        let source = SourceMediaProfile::RtpMp2t {
            bind_address: IpAddr::from([0, 0, 0, 0]),
            port: 5000,
            network_interface: None,
        };
        let destination = DestinationMediaProfile::SrtMpegTs {
            host: "127.0.0.1".to_owned(),
            port: 6000,
            mode: SrtMode::Caller,
            network_interface: None,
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
        };
        let destination = DestinationMediaProfile::SrtMpegTs {
            host: "127.0.0.1".to_owned(),
            port: 6002,
            mode: SrtMode::Caller,
            network_interface: None,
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
    fn rejects_conversion_without_a_phase_one_profile() {
        let source = SourceMediaProfile::AlsaL16 {
            device: "hw:1,0".to_owned(),
        };
        let destination = DestinationMediaProfile::SrtMpegTs {
            host: "127.0.0.1".to_owned(),
            port: 6000,
            mode: SrtMode::Caller,
            network_interface: None,
        };

        assert_eq!(
            plan_media_path(&source, &destination),
            Err(MediaProfileError::UnsupportedConversion)
        );
    }

    #[test]
    fn rejects_invalid_endpoint_values_before_planning() {
        let source = SourceMediaProfile::RtpMp2t {
            bind_address: IpAddr::from([0, 0, 0, 0]),
            port: 0,
            network_interface: None,
        };
        let destination = DestinationMediaProfile::SrtMpegTs {
            host: "127.0.0.1".to_owned(),
            port: 6000,
            mode: SrtMode::Caller,
            network_interface: None,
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
        };
        let udp_destination = DestinationMediaProfile::UdpMpegTs {
            address: IpAddr::from([127, 0, 0, 1]),
            port: 5001,
            network_interface: None,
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

        let rtp_source = SourceMediaProfile::RtpL16 {
            bind_address: IpAddr::from([0, 0, 0, 0]),
            port: 5004,
            payload_type: 96,
            network_interface: None,
        };
        let icecast_destination = DestinationMediaProfile::Icecast {
            host: "127.0.0.1".to_owned(),
            port: 8000,
            mount: "/arc".to_owned(),
            username: "source".to_owned(),
            password: "test".to_owned(),
            codec: StreamingCodec::Opus,
        };
        assert_eq!(
            plan_media_path(&rtp_source, &icecast_destination),
            Ok(MediaPath::RtpL16ToIcecast)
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
        assert_eq!(estimate.media_path.as_str(), "rtp_l24_to_wasapi_l16");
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
    fn rejects_native_paths_without_an_implementable_graph() {
        let source = SourceMediaProfile::AlsaL16 { device: "null".to_owned() };
        let destinations = [
            DestinationMediaProfile::WasapiL16 { device: "test".to_owned() },
            DestinationMediaProfile::UdpMpegTs {
                address: IpAddr::from([127, 0, 0, 1]),
                port: 5000,
                network_interface: None,
            },
        ];
        for destination in destinations {
            assert_eq!(
                estimate_pipeline_requirements(&source, &destination),
                Err(MediaProfileError::UnsupportedConversion)
            );
        }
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
        };
        assert_eq!(
            estimate_pipeline_requirements(&source, &destination),
            Err(MediaProfileError::InvalidAlsaDevice)
        );
        let source = SourceMediaProfile::AlsaL16 {
            device: "hw:0".to_owned(),
        };
        assert_eq!(
            estimate_pipeline_requirements(&source, &destination),
            Err(MediaProfileError::UnsupportedConversion)
        );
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
