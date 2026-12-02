use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ZephyrParseError {
    DatagramTooShort,
    UnsupportedRtpVersion,
    CsrcTableTruncated,
    ExtensionTruncated,
    PaddingTruncated,
    PayloadTooShort,
    InvalidAdtsFrame,
    InvalidGpioPayload,
    InvalidGpioField { offset: u8, expected: u8, actual: u8 },
    AdtsBufferOverflow,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct RtpHeader {
    pub version: u8,
    pub payload_type: u8,
    pub marker: bool,
    pub sequence: u16,
    pub timestamp: u32,
    pub ssrc: u32,
    pub payload_offset: usize,
    pub payload_end: usize,
}

pub fn parse_rtp(datagram: &[u8]) -> Result<RtpHeader, ZephyrParseError> {
    if datagram.len() < 12 {
        return Err(ZephyrParseError::DatagramTooShort);
    }
    let version = datagram[0] >> 6;
    if version != 2 {
        return Err(ZephyrParseError::UnsupportedRtpVersion);
    }

    let csrc_count = (datagram[0] & 0x0f) as usize;
    let has_extension = datagram[0] & 0x10 != 0;
    let has_padding = datagram[0] & 0x20 != 0;
    let marker = datagram[1] & 0x80 != 0;
    let payload_type = datagram[1] & 0x7f;
    let sequence = u16::from_be_bytes([datagram[2], datagram[3]]);
    let timestamp = u32::from_be_bytes([datagram[4], datagram[5], datagram[6], datagram[7]]);
    let ssrc = u32::from_be_bytes([datagram[8], datagram[9], datagram[10], datagram[11]]);

    let mut offset = 12usize.saturating_add(csrc_count.saturating_mul(4));
    if offset > datagram.len() {
        return Err(ZephyrParseError::CsrcTableTruncated);
    }
    if has_extension {
        if datagram.len().saturating_sub(offset) < 4 {
            return Err(ZephyrParseError::ExtensionTruncated);
        }
        let words = u16::from_be_bytes([datagram[offset + 2], datagram[offset + 3]]) as usize;
        offset = offset
            .checked_add(4)
            .and_then(|value| value.checked_add(words.saturating_mul(4)))
            .ok_or(ZephyrParseError::ExtensionTruncated)?;
        if offset > datagram.len() {
            return Err(ZephyrParseError::ExtensionTruncated);
        }
    }

    let mut payload_end = datagram.len();
    if has_padding {
        let padding = *datagram.last().ok_or(ZephyrParseError::PaddingTruncated)? as usize;
        if padding == 0 || padding > datagram.len().saturating_sub(offset) {
            return Err(ZephyrParseError::PaddingTruncated);
        }
        payload_end = datagram.len() - padding;
    }
    if payload_end < offset {
        return Err(ZephyrParseError::PayloadTooShort);
    }

    Ok(RtpHeader {
        version,
        payload_type,
        marker,
        sequence,
        timestamp,
        ssrc,
        payload_offset: offset,
        payload_end,
    })
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct AdtsFrame {
    pub offset: usize,
    pub length: usize,
    pub crc_present: bool,
    pub profile: u8,
    pub sample_rate_index: u8,
    pub channel_configuration: u8,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AdtsProfile {
    pub expected_sample_rate_hz: u32,
    pub expected_channels: u8,
    pub max_reassembly_bytes: usize,
    #[serde(default = "default_bitrate_warning_min_kbps")]
    pub bitrate_warning_min_kbps: u32,
    #[serde(default = "default_bitrate_warning_max_kbps")]
    pub bitrate_warning_max_kbps: u32,
}

fn default_bitrate_warning_min_kbps() -> u32 {
    96
}

fn default_bitrate_warning_max_kbps() -> u32 {
    160
}

impl Default for AdtsProfile {
    fn default() -> Self {
        Self {
            expected_sample_rate_hz: 48_000,
            expected_channels: 2,
            max_reassembly_bytes: 65_536,
            bitrate_warning_min_kbps: default_bitrate_warning_min_kbps(),
            bitrate_warning_max_kbps: default_bitrate_warning_max_kbps(),
        }
    }
}

pub fn scan_adts(payload: &[u8]) -> Vec<AdtsFrame> {
    let mut frames = Vec::new();
    let mut offset = 0usize;
    while offset
        .checked_add(7)
        .is_some_and(|end| end <= payload.len())
    {
        if payload[offset] != 0xff || payload[offset + 1] & 0xf6 != 0xf0 {
            offset += 1;
            continue;
        }
        let protection_absent = payload[offset + 1] & 1 != 0;
        let length = (((payload[offset + 3] & 0x03) as usize) << 11)
            | ((payload[offset + 4] as usize) << 3)
            | ((payload[offset + 5] >> 5) as usize);
        let header_length = if protection_absent { 7 } else { 9 };
        if length < header_length || offset + length > payload.len() {
            break;
        }
        frames.push(AdtsFrame {
            offset,
            length,
            crc_present: !protection_absent,
            profile: (payload[offset + 2] >> 6) & 0x03,
            sample_rate_index: (payload[offset + 2] >> 2) & 0x0f,
            channel_configuration: ((payload[offset + 2] & 0x01) << 2) | (payload[offset + 3] >> 6),
        });
        offset += length;
    }
    frames
}

#[derive(Debug)]
pub struct AdtsReassembler {
    buffer: Vec<u8>,
    max_bytes: usize,
}

impl Default for AdtsReassembler {
    fn default() -> Self {
        Self::with_max_bytes(AdtsProfile::default().max_reassembly_bytes)
    }
}

impl AdtsReassembler {
    pub fn with_max_bytes(max_bytes: usize) -> Self {
        Self {
            buffer: Vec::new(),
            max_bytes: max_bytes.max(7),
        }
    }

    pub fn push(
        &mut self,
        sequence: u16,
        previous_sequence: Option<u16>,
        payload: &[u8],
    ) -> Result<Vec<Vec<u8>>, ZephyrParseError> {
        self.push_with_offsets(sequence, previous_sequence, payload)
            .map(|(frames, _)| frames.into_iter().map(|(_, frame)| frame).collect())
    }

    pub fn push_with_offsets(
        &mut self,
        sequence: u16,
        previous_sequence: Option<u16>,
        payload: &[u8],
    ) -> Result<(Vec<(usize, Vec<u8>)>, usize), ZephyrParseError> {
        if previous_sequence.is_some_and(|previous| sequence.wrapping_sub(previous) != 1) {
            self.buffer.clear();
        }
        if self.buffer.len().saturating_add(payload.len()) > self.max_bytes {
            self.buffer.clear();
            return Err(ZephyrParseError::AdtsBufferOverflow);
        }
        self.buffer.extend_from_slice(payload);
        let mut frames = Vec::new();
        let mut offset = 0;
        while offset + 1 < self.buffer.len() {
            if self.buffer[offset] != 0xff || self.buffer[offset + 1] & 0xf6 != 0xf0 {
                offset += 1;
                continue;
            }
            if self.buffer.len() - offset < 7 {
                break;
            }
            let length = (((self.buffer[offset + 3] & 0x03) as usize) << 11)
                | ((self.buffer[offset + 4] as usize) << 3)
                | ((self.buffer[offset + 5] >> 5) as usize);
            let header_length = if self.buffer[offset + 1] & 1 != 0 {
                7
            } else {
                9
            };
            if length < header_length {
                offset += 1;
                continue;
            }
            if self.buffer.len() - offset < length {
                break;
            }
            frames.push((offset, self.buffer[offset..offset + length].to_vec()));
            offset += length;
        }
        if offset < self.buffer.len() && self.buffer[offset] != 0xff {
            offset += 1;
        }
        self.buffer.drain(..offset);
        Ok((frames, offset))
    }

    pub fn pending(&self) -> &[u8] {
        &self.buffer
    }

    pub fn clear(&mut self) {
        self.buffer.clear();
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[serde(default)]
pub struct ZephyrGpioProfile {
    pub payload_length: usize,
    pub mask_offset: usize,
    pub enabled_mask: u32,
    pub active_low: bool,
    pub expected_provider_fields: [Option<u8>; 7],
    pub group_field_offset: Option<u8>,
    pub heartbeat_warning_ms: u64,
    pub heartbeat_stale_ms: u64,
    pub transition_debounce_ms: u64,
    pub timing_mode: ZephyrTimingMode,
    pub timing_offset_ms: i64,
    pub software_output_pins: Option<[Option<u8>; 5]>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ZephyrTimingMode {
    Arrival,
    RtpTimestamp,
    DecodedPlayout,
    ConfiguredOffset,
}

impl Default for ZephyrGpioProfile {
    fn default() -> Self {
        Self {
            payload_length: 13,
            mask_offset: 10,
            enabled_mask: 0x1f,
            active_low: true,
            expected_provider_fields: [None; 7],
            group_field_offset: None,
            heartbeat_warning_ms: 10_000,
            heartbeat_stale_ms: 15_000,
            transition_debounce_ms: 0,
            timing_mode: ZephyrTimingMode::DecodedPlayout,
            timing_offset_ms: 0,
            software_output_pins: None,
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct GpioState {
    pub raw_mask: u32,
    pub logical_mask: u32,
}

pub fn parse_gpio_payload(
    payload: &[u8],
    profile: &ZephyrGpioProfile,
) -> Result<GpioState, ZephyrParseError> {
    if payload.len() != profile.payload_length
        || payload.len() < 10
        || profile.payload_length < profile.mask_offset.saturating_add(3)
        || profile.mask_offset > payload.len().saturating_sub(3)
    {
        return Err(ZephyrParseError::InvalidGpioPayload);
    }
    for (index, expected) in profile.expected_provider_fields.iter().enumerate() {
        let actual = payload[index + 1];
        if let Some(expected) = expected {
            if actual != *expected {
                return Err(ZephyrParseError::InvalidGpioField {
                    offset: (index + 1) as u8,
                    expected: *expected,
                    actual,
                });
            }
        }
    }
    let raw_mask = u32::from_be_bytes([
        0,
        payload[profile.mask_offset],
        payload[profile.mask_offset + 1],
        payload[profile.mask_offset + 2],
    ]);
    let logical_mask = if profile.active_low {
        (!raw_mask) & profile.enabled_mask
    } else {
        raw_mask & profile.enabled_mask
    };
    Ok(GpioState {
        raw_mask,
        logical_mask,
    })
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct GpioTransition {
    pub pin: u8,
    pub logical_on: bool,
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct GpioStateTracker {
    baseline: Option<u32>,
}

impl GpioStateTracker {
    pub fn observe(&mut self, state: &GpioState) -> Vec<GpioTransition> {
        let Some(previous) = self.baseline else {
            self.baseline = Some(state.logical_mask);
            return Vec::new();
        };
        if previous == state.logical_mask {
            return Vec::new();
        }
        let mut transitions = Vec::new();
        for pin in 0..5u8 {
            let bit = 1u32 << pin;
            if previous & bit != state.logical_mask & bit {
                transitions.push(GpioTransition {
                    pin,
                    logical_on: state.logical_mask & bit != 0,
                });
            }
        }
        self.baseline = Some(state.logical_mask);
        transitions
    }

    pub fn reset(&mut self) {
        self.baseline = None;
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct GpioDebouncer {
    stable_mask: Option<u32>,
    pending_mask: Option<u32>,
    pending_since_ms: Option<u64>,
    debounce_ms: u64,
}

impl GpioDebouncer {
    pub fn new(debounce_ms: u64) -> Self {
        Self {
            stable_mask: None,
            pending_mask: None,
            pending_since_ms: None,
            debounce_ms,
        }
    }

    pub fn observe(&mut self, logical_mask: u32, now_ms: u64) -> Option<(u32, u32)> {
        let stable = self.stable_mask.unwrap_or(logical_mask);
        if self.stable_mask.is_none() {
            self.stable_mask = Some(logical_mask);
            return None;
        }
        if stable == logical_mask {
            self.pending_mask = None;
            self.pending_since_ms = None;
            return None;
        }
        if self.pending_mask != Some(logical_mask) {
            self.pending_mask = Some(logical_mask);
            self.pending_since_ms = Some(now_ms);
            return None;
        }
        let elapsed = now_ms.saturating_sub(self.pending_since_ms.unwrap_or(now_ms));
        if elapsed >= self.debounce_ms {
            let previous = stable;
            self.stable_mask = Some(logical_mask);
            self.pending_mask = None;
            self.pending_since_ms = None;
            return Some((previous, logical_mask));
        }
        None
    }

    pub fn reset(&mut self) {
        self.stable_mask = None;
        self.pending_mask = None;
        self.pending_since_ms = None;
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct GpioPulse {
    pub pin: u8,
    pub on_ms: u64,
    pub off_ms: u64,
}

#[derive(Clone, Debug, Default)]
pub struct GpioPulseTracker {
    active_on_ms: [Option<u64>; 5],
}

impl GpioPulseTracker {
    pub fn reset(&mut self) {
        self.active_on_ms = [None; 5];
    }

    pub fn observe(&mut self, transitions: &[GpioTransition], now_ms: u64) -> Vec<GpioPulse> {
        let mut pulses = Vec::new();
        for transition in transitions {
            if transition.pin >= 5 {
                continue;
            }
            if transition.logical_on {
                self.active_on_ms[transition.pin as usize] = Some(now_ms);
            } else if let Some(on_ms) = self.active_on_ms[transition.pin as usize].take() {
                pulses.push(GpioPulse {
                    pin: transition.pin,
                    on_ms,
                    off_ms: now_ms,
                });
            }
        }
        pulses
    }
}

pub fn zephyr_gpio_dispatch_ms(
    rtp_timestamp: u32,
    decoded_playout_ms: u64,
    timing_offset_ms: i64,
) -> i64 {
    rtp_timestamp as i64 * 1000 / 48_000 + decoded_playout_ms as i64 + timing_offset_ms
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GpioHealthState {
    Healthy,
    Warning,
    Stale,
}

#[derive(Clone, Debug)]
pub struct GpioHealthTracker {
    profile: ZephyrGpioProfile,
    last_valid_packet: Option<DateTime<Utc>>,
    state: GpioHealthState,
}

impl GpioHealthTracker {
    pub fn new(profile: ZephyrGpioProfile) -> Self {
        Self {
            profile,
            last_valid_packet: None,
            state: GpioHealthState::Healthy,
        }
    }

    pub fn observe(&mut self, now: DateTime<Utc>) -> GpioHealthState {
        let elapsed = self
            .last_valid_packet
            .map(|previous| (now - previous).num_milliseconds().max(0) as u64)
            .unwrap_or(0);
        self.last_valid_packet = Some(now);
        self.state = if elapsed >= self.profile.heartbeat_stale_ms {
            GpioHealthState::Stale
        } else if elapsed >= self.profile.heartbeat_warning_ms {
            GpioHealthState::Warning
        } else {
            GpioHealthState::Healthy
        };
        self.state
    }

    pub fn refresh(&mut self, now: DateTime<Utc>) -> GpioHealthState {
        let Some(previous) = self.last_valid_packet else {
            self.state = GpioHealthState::Healthy;
            return self.state;
        };
        let elapsed = (now - previous).num_milliseconds().max(0) as u64;
        self.state = if elapsed >= self.profile.heartbeat_stale_ms {
            GpioHealthState::Stale
        } else if elapsed >= self.profile.heartbeat_warning_ms {
            GpioHealthState::Warning
        } else {
            GpioHealthState::Healthy
        };
        self.state
    }

    pub fn reset(&mut self) {
        self.last_valid_packet = None;
        self.state = GpioHealthState::Healthy;
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ZephyrUdpProfile {
    pub interface_id: String,
    pub bind_address: String,
    pub port: u16,
    pub allowed_source_address: String,
    pub allowed_source_port: u16,
    pub audio_payload_type: u8,
    pub gpio_payload_type: u8,
    pub audio_ssrc: u32,
    pub gpio_ssrc: u32,
    pub adts: AdtsProfile,
    pub gpio: ZephyrGpioProfile,
}

pub fn sequence_distance(a: u16, b: u16) -> u16 {
    b.wrapping_sub(a)
}

#[derive(Debug, Default)]
pub struct SequenceHealth {
    pub duplicates: u64,
    pub reordered: u64,
    pub gaps: u64,
    pub latest: Option<u16>,
}

impl SequenceHealth {
    pub fn observe(&mut self, sequence: u16) -> bool {
        let Some(previous) = self.latest else {
            self.latest = Some(sequence);
            return true;
        };
        let distance = sequence.wrapping_sub(previous);
        if distance == 0 {
            self.duplicates += 1;
            return false;
        }
        if distance > 32768 {
            self.reordered += 1;
            return false;
        }
        if distance > 1 {
            self.gaps += u64::from(distance - 1);
        }
        self.latest = Some(sequence);
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_rtp_header_with_csrc_extension_and_padding() {
        let mut packet = vec![0u8; 12];
        packet[0] = 0xb1;
        packet[1] = 0x63;
        packet[2..4].copy_from_slice(&34064u16.to_be_bytes());
        packet[4..8].copy_from_slice(&1187896110u32.to_be_bytes());
        packet[8..12].copy_from_slice(&0x00518c3bu32.to_be_bytes());
        packet.extend_from_slice(&[0x11, 0x22, 0x33, 0x44]);
        packet.extend_from_slice(&[0x10, 0x00, 0x00, 0x01]);
        packet.extend_from_slice(&[0xbe, 0xef, 0xbe, 0xef]);
        packet.extend_from_slice(&[0xaa, 0xbb, 0xcc, 0x02]);

        let header = parse_rtp(&packet).unwrap();
        assert_eq!(header.version, 2);
        assert_eq!(header.payload_type, 99);
        assert!(!header.marker);
        assert_eq!(header.sequence, 34064);
        assert_eq!(header.timestamp, 1187896110);
        assert_eq!(header.ssrc, 0x00518c3b);
        assert_eq!(
            &packet[header.payload_offset..header.payload_end],
            &[0xaa, 0xbb]
        );
    }

    #[test]
    fn rejects_truncated_rtp_headers_and_padding() {
        assert_eq!(
            parse_rtp(&[0; 11]).unwrap_err(),
            ZephyrParseError::DatagramTooShort
        );
        let mut packet = vec![0u8; 12];
        packet[0] = 0xa0;
        packet[1] = 99;
        packet.push(0);
        assert_eq!(
            parse_rtp(&packet).unwrap_err(),
            ZephyrParseError::PaddingTruncated
        );
    }

    #[test]
    fn scans_multiple_protection_absent_adts_frames() {
        let mut payload = Vec::new();
        payload.extend_from_slice(&[0xff, 0xf1, 0x4c, 0x80, 0x04, 0x00, 0xfc]);
        payload.extend_from_slice(&[0; 25]);
        payload.extend_from_slice(&[0xff, 0xf1, 0x4c, 0x80, 0x04, 0x00, 0xfc]);
        payload.extend_from_slice(&[0; 25]);
        let frames = scan_adts(&payload);
        assert_eq!(frames.len(), 2);
        assert_eq!(frames[0].length, 32);
        assert_eq!(frames[1].offset, 32);
        assert_eq!(frames[0].sample_rate_index, 3);
        assert_eq!(frames[0].channel_configuration, 2);
        assert!(!frames[0].crc_present);
    }

    #[test]
    fn adts_reassembly_drops_partial_buffer_on_sequence_gap() {
        let mut reassembler = AdtsReassembler::with_max_bytes(128);
        assert!(reassembler
            .push(10, None, &[0xff, 0xf1, 0x50])
            .unwrap()
            .is_empty());
        let gap = reassembler.push(12, Some(10), &[0; 32]).unwrap();
        assert!(gap.is_empty());
        assert!(reassembler.buffer.is_empty());
    }

    #[test]
    fn adts_reassembly_emits_fragmented_and_multiple_frames() {
        let frame = [0xff, 0xf1, 0x4c, 0x80, 0x01, 0x3f, 0xfc, 1, 2];
        let mut reassembler = AdtsReassembler::with_max_bytes(128);
        assert!(reassembler
            .push(65535, None, &frame[..1])
            .unwrap()
            .is_empty());
        assert!(reassembler
            .push(0, Some(65535), &frame[1..7])
            .unwrap()
            .is_empty());
        let mut last = frame[7..].to_vec();
        last.extend_from_slice(&frame);
        assert_eq!(
            reassembler.push(1, Some(0), &last).unwrap(),
            vec![frame.to_vec(), frame.to_vec()]
        );
    }

    #[test]
    fn adts_reassembly_resynchronizes_after_gap_and_overflow() {
        let frame = [0xff, 0xf1, 0x4c, 0x80, 0x01, 0x3f, 0xfc, 1, 2];
        let mut reassembler = AdtsReassembler::with_max_bytes(16);
        assert!(reassembler.push(1, None, &frame[..7]).unwrap().is_empty());
        assert_eq!(
            reassembler.push(3, Some(1), &frame).unwrap(),
            vec![frame.to_vec()]
        );
        assert_eq!(
            reassembler.push(4, Some(3), &[0; 17]),
            Err(ZephyrParseError::AdtsBufferOverflow)
        );
        assert_eq!(
            reassembler.push(5, Some(4), &frame).unwrap(),
            vec![frame.to_vec()]
        );
    }

    #[test]
    fn gpio_active_low_baseline_and_transitions() {
        let profile = ZephyrGpioProfile::default();
        let idle = [0x19, 0, 0, 0, 1, 0, 0, 0x34, 0x7d, 4, 0, 0, 0x1f];
        let pin0 = [0x19, 0, 0, 0, 1, 0, 0, 0x34, 0x7d, 4, 0, 0, 0x1e];
        let mut tracker = GpioStateTracker::default();
        assert_eq!(
            tracker.observe(&parse_gpio_payload(&idle, &profile).unwrap()),
            Vec::new()
        );
        assert_eq!(
            tracker.observe(&parse_gpio_payload(&pin0, &profile).unwrap()),
            vec![GpioTransition {
                pin: 0,
                logical_on: true,
            }]
        );
    }

    #[test]
    fn gpio_checks_only_configured_provider_bytes_and_leaves_opaque_bytes_unchecked() {
        let payload = [0x19, 0, 0, 0, 1, 0, 0, 0x34, 0x7d, 4, 0, 0, 0x1f];
        let mut profile = ZephyrGpioProfile::default();
        profile.expected_provider_fields[3] = Some(1);
        profile.expected_provider_fields[6] = Some(0x34);
        profile.group_field_offset = Some(7);
        assert!(parse_gpio_payload(&payload, &profile).is_ok());
        let mut different_opaque = payload;
        different_opaque[0] = 0xff;
        different_opaque[8] = 0;
        different_opaque[9] = 0;
        assert!(parse_gpio_payload(&different_opaque, &profile).is_ok());
        profile.expected_provider_fields[6] = Some(0x35);
        assert_eq!(
            parse_gpio_payload(&payload, &profile),
            Err(ZephyrParseError::InvalidGpioField { offset: 7, expected: 0x35, actual: 0x34 })
        );
        assert_eq!(parse_gpio_payload(&payload[..9], &profile), Err(ZephyrParseError::InvalidGpioPayload));
    }

    #[test]
    fn gpio_reserved_active_bits_are_preserved_but_not_executed() {
        let profile = ZephyrGpioProfile::default();
        let payload = [0x19, 0, 0, 0, 1, 0, 0, 0x34, 0x7d, 4, 0, 0, 0xff];
        let state = parse_gpio_payload(&payload, &profile).unwrap();
        assert_eq!(state.raw_mask, 0xff);
        assert_eq!(state.logical_mask, 0);
    }

    #[test]
    fn gpio_health_tracks_warning_and_stale_thresholds() {
        let profile = ZephyrGpioProfile::default();
        let mut health = GpioHealthTracker::new(profile);
        let now = Utc::now();
        assert_eq!(health.observe(now), GpioHealthState::Healthy);
        assert_eq!(
            health.refresh(now + chrono::Duration::milliseconds(10_001)),
            GpioHealthState::Warning
        );
        assert_eq!(
            health.refresh(now + chrono::Duration::milliseconds(15_001)),
            GpioHealthState::Stale
        );
        health.reset();
        assert_eq!(health.refresh(now), GpioHealthState::Healthy);
    }

    #[test]
    fn reconnect_resets_gpio_baseline_without_a_transition() {
        let profile = ZephyrGpioProfile::default();
        let idle = parse_gpio_payload(
            &[0x19, 0, 0, 0, 1, 0, 0, 0x34, 0x7d, 4, 0, 0, 0x1f],
            &profile,
        )
        .unwrap();
        let active = parse_gpio_payload(
            &[0x19, 0, 0, 0, 1, 0, 0, 0x34, 0x7d, 4, 0, 0, 0x1e],
            &profile,
        )
        .unwrap();
        let mut tracker = GpioStateTracker::default();
        assert!(tracker.observe(&idle).is_empty());
        assert_eq!(tracker.observe(&active).len(), 1);

        tracker.reset();
        assert!(tracker.observe(&active).is_empty());
        assert_eq!(tracker.observe(&idle).len(), 1);
    }

    #[test]
    fn gpio_debounce_requires_stable_mask_for_configured_interval() {
        let mut debouncer = GpioDebouncer::new(20);
        assert_eq!(debouncer.observe(0x1f, 0), None);
        assert_eq!(debouncer.observe(0x1e, 5), None);
        assert_eq!(debouncer.observe(0x1e, 24), None);
        assert_eq!(debouncer.observe(0x1e, 25), Some((0x1f, 0x1e)));
    }

    #[test]
    fn gpio_pulse_tracker_calculates_completed_duration() {
        let mut tracker = GpioPulseTracker::default();
        let on = vec![GpioTransition {
            pin: 0,
            logical_on: true,
        }];
        assert!(tracker.observe(&on, 100).is_empty());
        let off = vec![GpioTransition {
            pin: 0,
            logical_on: false,
        }];
        assert_eq!(
            tracker.observe(&off, 590),
            vec![GpioPulse {
                pin: 0,
                on_ms: 100,
                off_ms: 590
            }]
        );
        tracker.observe(&on, 600);
        tracker.reset();
        assert!(tracker.observe(&off, 900).is_empty());
    }

    #[test]
    fn gpio_dispatch_uses_rtp_clock_decoded_delay_and_offset() {
        assert_eq!(zephyr_gpio_dispatch_ms(240_640, 500, 25), 5538);
        assert_eq!(zephyr_gpio_dispatch_ms(240_640, 500, -25), 5488);
    }

    #[test]
    fn sequence_health_counts_duplicates_gaps_and_reorder() {
        let mut health = SequenceHealth::default();
        assert!(health.observe(100));
        assert!(!health.observe(100));
        assert!(health.observe(102));
        assert!(!health.observe(101));
        assert_eq!(health.duplicates, 1);
        assert_eq!(health.gaps, 1);
        assert_eq!(health.reordered, 1);
    }
}
