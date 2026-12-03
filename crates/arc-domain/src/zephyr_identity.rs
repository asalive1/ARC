use std::collections::HashMap;

use serde::{Deserialize, Serialize};

use crate::zephyr::{
    parse_gpio_payload, parse_rtp, scan_adts, AdtsReassembler, SequenceHealth, ZephyrGpioProfile,
};

const MAX_AUDIO_CANDIDATES: usize = 4;

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ZephyrStreamIdentity {
    pub source_port: u16,
    pub audio_ssrc: u32,
    pub gpio_ssrc: u32,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ZephyrIdentityError {
    Ambiguous,
    NoStreams,
    MissingAudio,
    MissingGpio,
}

#[derive(Default)]
struct AudioCandidate {
    reassembler: AdtsReassembler,
    sequence: SequenceHealth,
    valid_packets: u32,
}

pub struct ZephyrIdentityObserver {
    gpio_payload_type: u8,
    gpio_profile: ZephyrGpioProfile,
    candidates: HashMap<(u16, u32), AudioCandidate>,
    audio: Option<(u16, u32)>,
    gpio: Option<(u16, u32)>,
    gpio_sequence: SequenceHealth,
    gpio_packets: u32,
    ambiguous: bool,
}

impl Default for ZephyrIdentityObserver {
    fn default() -> Self {
        Self {
            gpio_payload_type: 25,
            gpio_profile: ZephyrGpioProfile::default(),
            candidates: HashMap::new(),
            audio: None,
            gpio: None,
            gpio_sequence: SequenceHealth::default(),
            gpio_packets: 0,
            ambiguous: false,
        }
    }
}

impl ZephyrIdentityObserver {
    pub fn with_gpio_profile(gpio_profile: ZephyrGpioProfile) -> Self {
        Self { gpio_profile, ..Self::default() }
    }

    pub fn with_gpio_payload_type(mut self, payload_type: u8) -> Self {
        self.gpio_payload_type = payload_type;
        self
    }

    pub fn observe(&mut self, source_port: u16, datagram: &[u8]) {
        if self.ambiguous || source_port == 0 {
            return;
        }
        let Ok(header) = parse_rtp(datagram) else {
            return;
        };
        let payload = &datagram[header.payload_offset..header.payload_end];
        let identity = (source_port, header.ssrc);
        match header.payload_type {
            pt if pt == self.gpio_payload_type
                && !(pt == 99 && payload.len() >= 2 && payload[0] == 0xff && payload[1] & 0xf6 == 0xf0)
                && parse_gpio_payload(payload, &self.gpio_profile).is_ok() => {
                if self.gpio.is_some_and(|existing| existing != identity) {
                    self.ambiguous = true;
                    return;
                }
                self.gpio = Some(identity);
                if self.gpio_sequence.observe(header.sequence) {
                    self.gpio_packets = self.gpio_packets.saturating_add(1);
                }
            }
            99 => {
                if payload.first() != Some(&0xff) && !self.candidates.contains_key(&identity) {
                    return;
                }
                if !self.candidates.contains_key(&identity)
                    && self.candidates.len() >= MAX_AUDIO_CANDIDATES
                {
                    self.ambiguous = true;
                    return;
                }
                let candidate = self.candidates.entry(identity).or_default();
                let previous = candidate.sequence.latest;
                if !candidate.sequence.observe(header.sequence) {
                    return;
                }
                let Ok(frames) =
                    candidate.reassembler.push(header.sequence, previous, payload)
                else {
                    return;
                };
                let valid = frames.iter().any(|frame| {
                    scan_adts(frame).iter().any(|parsed| {
                        parsed.offset == 0
                            && parsed.length == frame.len()
                            && parsed.profile == 1
                            && parsed.sample_rate_index == 3
                            && parsed.channel_configuration == 2
                    })
                });
                if valid {
                    candidate.valid_packets = candidate.valid_packets.saturating_add(1);
                    self.ambiguous = self.audio.is_some_and(|existing| existing != identity);
                    self.audio = Some(identity);
                }
            }
            _ => {}
        }
    }

    pub fn result(&self) -> Result<ZephyrStreamIdentity, ZephyrIdentityError> {
        if self.ambiguous {
            return Err(ZephyrIdentityError::Ambiguous);
        }
        match (self.audio, self.gpio) {
            (Some((audio_port, audio_ssrc)), Some((gpio_port, gpio_ssrc)))
                if audio_port == gpio_port && audio_ssrc != gpio_ssrc =>
            {
                Ok(ZephyrStreamIdentity {
                    source_port: audio_port,
                    audio_ssrc,
                    gpio_ssrc,
                })
            }
            (Some(_), Some(_)) => Err(ZephyrIdentityError::Ambiguous),
            (None, None) => Err(ZephyrIdentityError::NoStreams),
            (None, Some(_)) => Err(ZephyrIdentityError::MissingAudio),
            (Some(_), None) => Err(ZephyrIdentityError::MissingGpio),
        }
    }

    pub fn audio_observation(&self) -> Option<(u16, u32, u32)> {
        let (port, ssrc) = self.audio?;
        let candidate = self.candidates.get(&(port, ssrc))?;
        Some((port, ssrc, candidate.valid_packets))
    }

    pub fn gpio_packets(&self) -> u32 {
        self.gpio_packets
    }
}
