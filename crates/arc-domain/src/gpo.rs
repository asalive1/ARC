use std::{error::Error, fmt, net::IpAddr};

use serde::{Deserialize, Serialize};

use crate::automation::GpoState;

pub const GPO_MESSAGE_MAX_BYTES: usize = 1024;
pub const GPO_PULSE_MIN_MS: u32 = 10;
pub const GPO_PULSE_MAX_MS: u32 = 60_000;

#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum GpoLineEnding {
    #[default]
    None,
    Cr,
    Lf,
    Crlf,
}

impl GpoLineEnding {
    const fn suffix(self) -> &'static str {
        match self {
            Self::None => "",
            Self::Cr => "\r",
            Self::Lf => "\n",
            Self::Crlf => "\r\n",
        }
    }
}

/// How a logical GPO output is delivered. Zephyr GPIO and SCTE-35 drivers are
/// planned but need output adapters that do not exist yet.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(
    tag = "kind",
    rename_all = "snake_case",
    rename_all_fields = "camelCase"
)]
pub enum GpoDriver {
    TcpMessage {
        address: IpAddr,
        port: u16,
        high_message: String,
        low_message: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        pulse_message: Option<String>,
        #[serde(default)]
        line_ending: GpoLineEnding,
    },
    UdpMessage {
        address: IpAddr,
        port: u16,
        high_message: String,
        low_message: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        pulse_message: Option<String>,
        #[serde(default)]
        line_ending: GpoLineEnding,
    },
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum GpoTransport {
    Tcp,
    Udp,
}

/// Bytes to send when an action starts, and optionally when a pulse ends.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct GpoMessagePlan {
    pub transport: GpoTransport,
    pub address: IpAddr,
    pub port: u16,
    pub start: Vec<u8>,
    pub pulse_end: Option<Vec<u8>>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum GpoValidationError {
    InvalidName,
    InvalidPulseDuration,
    InvalidAddress,
    InvalidPort,
    InvalidMessage,
}

impl GpoValidationError {
    pub const fn code(self) -> &'static str {
        match self {
            Self::InvalidName => "gpo_invalid_name",
            Self::InvalidPulseDuration => "gpo_invalid_pulse_duration",
            Self::InvalidAddress => "gpo_invalid_address",
            Self::InvalidPort => "gpo_invalid_port",
            Self::InvalidMessage => "gpo_invalid_message",
        }
    }
}

impl fmt::Display for GpoValidationError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(match self {
            Self::InvalidName => "GPO names must be 1-100 characters without control characters or single quotes",
            Self::InvalidPulseDuration => "GPO pulse duration must be 10-60000 ms",
            Self::InvalidAddress => "GPO message address must be a specific unicast or multicast IP address",
            Self::InvalidPort => "GPO message port must be nonzero",
            Self::InvalidMessage => "GPO messages must be 1-1024 bytes without control characters; use the line ending setting for CR/LF",
        })
    }
}

impl Error for GpoValidationError {}

pub fn validate_gpo_output(
    friendly_name: &str,
    pulse_duration_ms: u32,
    driver: &GpoDriver,
) -> Result<(), GpoValidationError> {
    let name = friendly_name.trim();
    if name.is_empty()
        || name != friendly_name
        || friendly_name.chars().count() > 100
        || friendly_name
            .chars()
            .any(|character| character.is_control() || character == '\'')
    {
        return Err(GpoValidationError::InvalidName);
    }
    if !(GPO_PULSE_MIN_MS..=GPO_PULSE_MAX_MS).contains(&pulse_duration_ms) {
        return Err(GpoValidationError::InvalidPulseDuration);
    }
    let (address, port, high, low, pulse) = driver.parts();
    if address.is_unspecified()
        || (matches!(driver, GpoDriver::TcpMessage { .. }) && address.is_multicast())
    {
        return Err(GpoValidationError::InvalidAddress);
    }
    if port == 0 {
        return Err(GpoValidationError::InvalidPort);
    }
    for message in [Some(high), Some(low), pulse].into_iter().flatten() {
        if message.is_empty()
            || message.len() > GPO_MESSAGE_MAX_BYTES
            || message.chars().any(char::is_control)
        {
            return Err(GpoValidationError::InvalidMessage);
        }
    }
    Ok(())
}

impl GpoDriver {
    fn parts(&self) -> (IpAddr, u16, &str, &str, Option<&str>) {
        match self {
            Self::TcpMessage {
                address,
                port,
                high_message,
                low_message,
                pulse_message,
                ..
            }
            | Self::UdpMessage {
                address,
                port,
                high_message,
                low_message,
                pulse_message,
                ..
            } => (
                *address,
                *port,
                high_message,
                low_message,
                pulse_message.as_deref(),
            ),
        }
    }

    /// A pulse without a dedicated message is sent as high, then low after the
    /// configured duration.
    pub fn plan(&self, state: GpoState) -> GpoMessagePlan {
        let (address, port, high, low, pulse) = self.parts();
        let (transport, line_ending) = match self {
            Self::TcpMessage { line_ending, .. } => (GpoTransport::Tcp, *line_ending),
            Self::UdpMessage { line_ending, .. } => (GpoTransport::Udp, *line_ending),
        };
        let encode = |message: &str| format!("{message}{}", line_ending.suffix()).into_bytes();
        let (start, pulse_end) = match (state, pulse) {
            (GpoState::High, _) => (encode(high), None),
            (GpoState::Low, _) => (encode(low), None),
            (GpoState::Pulse, Some(pulse)) => (encode(pulse), None),
            (GpoState::Pulse, None) => (encode(high), Some(encode(low))),
        };
        GpoMessagePlan {
            transport,
            address,
            port,
            start,
            pulse_end,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tcp(pulse_message: Option<&str>) -> GpoDriver {
        GpoDriver::TcpMessage {
            address: "192.168.50.214".parse().unwrap(),
            port: 5000,
            high_message: "GPI 5 ON".into(),
            low_message: "GPI 5 OFF".into(),
            pulse_message: pulse_message.map(str::to_owned),
            line_ending: GpoLineEnding::Crlf,
        }
    }

    #[test]
    fn pulse_uses_the_dedicated_message_or_high_then_low() {
        let with_pulse = tcp(Some("GPI 5 PULSE")).plan(GpoState::Pulse);
        assert_eq!(with_pulse.start, b"GPI 5 PULSE\r\n");
        assert_eq!(with_pulse.pulse_end, None);
        let without_pulse = tcp(None).plan(GpoState::Pulse);
        assert_eq!(without_pulse.start, b"GPI 5 ON\r\n");
        assert_eq!(
            without_pulse.pulse_end.as_deref(),
            Some(&b"GPI 5 OFF\r\n"[..])
        );
        assert_eq!(tcp(None).plan(GpoState::Low).start, b"GPI 5 OFF\r\n");
    }

    #[test]
    fn rejects_invalid_names_durations_addresses_and_messages() {
        assert_eq!(validate_gpo_output("Go To Break", 250, &tcp(None)), Ok(()));
        for name in ["", " padded", "quote'd", "tab\tname"] {
            assert_eq!(
                validate_gpo_output(name, 250, &tcp(None)),
                Err(GpoValidationError::InvalidName)
            );
        }
        for duration in [9, 60_001] {
            assert_eq!(
                validate_gpo_output("A", duration, &tcp(None)),
                Err(GpoValidationError::InvalidPulseDuration)
            );
        }
        let mut multicast = tcp(None);
        if let GpoDriver::TcpMessage { address, .. } = &mut multicast {
            *address = "239.1.1.1".parse().unwrap();
        }
        assert_eq!(
            validate_gpo_output("A", 250, &multicast),
            Err(GpoValidationError::InvalidAddress)
        );
        let mut embedded = tcp(None);
        if let GpoDriver::TcpMessage { high_message, .. } = &mut embedded {
            *high_message = "ON\r\n".into();
        }
        assert_eq!(
            validate_gpo_output("A", 250, &embedded),
            Err(GpoValidationError::InvalidMessage)
        );
    }
}
