use std::{error::Error, fmt};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum AutomationSelector<'a> {
    Number(&'a str),
    Name(&'a str),
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum GpoState {
    High,
    Low,
    Pulse,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum AutomationAction<'a> {
    Route {
        source: AutomationSelector<'a>,
        destination: AutomationSelector<'a>,
    },
    Unroute {
        destination: AutomationSelector<'a>,
    },
    Gpo {
        output: AutomationSelector<'a>,
        state: GpoState,
    },
}

pub struct AutomationCommand<'a> {
    api_key: &'a str,
    pub action: AutomationAction<'a>,
}

impl AutomationCommand<'_> {
    pub fn api_key(&self) -> &str {
        self.api_key
    }
}

impl fmt::Debug for AutomationCommand<'_> {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("AutomationCommand")
            .field("api_key", &"[REDACTED]")
            .field("action", &self.action)
            .finish()
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum AutomationParseError {
    InvalidAuthenticationField,
    InvalidCommand,
    InvalidSelector,
    InvalidGpoState,
    UnexpectedData,
}

impl fmt::Display for AutomationParseError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(match self {
            Self::InvalidAuthenticationField => "invalid automation authentication field",
            Self::InvalidCommand => "invalid automation command",
            Self::InvalidSelector => "invalid automation selector",
            Self::InvalidGpoState => "invalid automation GPO state",
            Self::UnexpectedData => "unexpected data in automation command",
        })
    }
}

impl Error for AutomationParseError {}

pub fn canonical_automation_number(value: &str) -> Option<&str> {
    if value.is_empty() || !value.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    let number = value.trim_start_matches('0');
    Some(if number.is_empty() { "0" } else { number })
}

pub fn parse_automation_command(
    message: &str,
) -> Result<AutomationCommand<'_>, AutomationParseError> {
    if message.chars().any(char::is_control) {
        return Err(AutomationParseError::UnexpectedData);
    }
    let authentication = message
        .strip_prefix("API:")
        .ok_or(AutomationParseError::InvalidAuthenticationField)?;
    let (api_key, action) = authentication
        .split_once(' ')
        .ok_or(AutomationParseError::InvalidAuthenticationField)?;
    if api_key.is_empty() || api_key.chars().any(char::is_whitespace) {
        return Err(AutomationParseError::InvalidAuthenticationField);
    }
    let action = action.trim_start_matches(' ');
    let action = if let Some(route) = action.strip_prefix("SRC:") {
        let (source, destination) = if let Some(destination) = route.strip_prefix(":DST:") {
            (None, destination)
        } else {
            let (source, remaining) = parse_selector(route)?;
            let destination = remaining
                .strip_prefix(":DST:")
                .ok_or(AutomationParseError::InvalidCommand)?;
            (Some(source), destination)
        };
        let (destination, remaining) = parse_selector(destination)?;
        if !remaining.is_empty() {
            return Err(AutomationParseError::UnexpectedData);
        }
        match source {
            Some(source) => AutomationAction::Route {
                source,
                destination,
            },
            None => AutomationAction::Unroute { destination },
        }
    } else if let Some(gpo) = action.strip_prefix("GPO:") {
        let (output, remaining) = parse_selector(gpo)?;
        let state = remaining
            .strip_prefix(' ')
            .map(|value| value.trim_start_matches(' '))
            .and_then(|value| value.strip_prefix("STATE:"))
            .ok_or(AutomationParseError::InvalidCommand)?;
        let state = match state {
            "H" => GpoState::High,
            "L" => GpoState::Low,
            "P" => GpoState::Pulse,
            _ => return Err(AutomationParseError::InvalidGpoState),
        };
        AutomationAction::Gpo { output, state }
    } else {
        return Err(AutomationParseError::InvalidCommand);
    };
    Ok(AutomationCommand { api_key, action })
}

fn parse_selector(value: &str) -> Result<(AutomationSelector<'_>, &str), AutomationParseError> {
    if let Some(quoted) = value.strip_prefix('\'') {
        let (name, remaining) = quoted
            .split_once('\'')
            .ok_or(AutomationParseError::InvalidSelector)?;
        if name.trim().is_empty() {
            return Err(AutomationParseError::InvalidSelector);
        }
        return Ok((AutomationSelector::Name(name), remaining));
    }

    let end = value.find([':', ' ']).unwrap_or(value.len());
    let (selector, remaining) = value.split_at(end);
    if selector.is_empty()
        || selector
            .chars()
            .any(|character| character.is_whitespace() || character == '\'')
    {
        return Err(AutomationParseError::InvalidSelector);
    }
    let selector = if let Some(number) = canonical_automation_number(selector) {
        AutomationSelector::Number(number)
    } else {
        AutomationSelector::Name(selector)
    };
    Ok((selector, remaining))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn blank_source_unroutes_only_a_complete_nonempty_destination() {
        for (message, destination) in [
            ("API:test-key SRC::DST:001", AutomationSelector::Number("1")),
            (
                "API:test-key SRC::DST:'To Linux-S4'",
                AutomationSelector::Name("To Linux-S4"),
            ),
        ] {
            assert_eq!(
                parse_automation_command(message).unwrap().action,
                AutomationAction::Unroute { destination }
            );
        }
        for message in [
            "API:key SRC::DST:",
            "API:key SRC::DST:''",
            "API:key SRC::DST:' '",
            "API:key SRC: :DST:1",
            "API:key SRC:'':DST:1",
            "API:key SRC::DST:1 SRC:2:DST:3",
            "API:key SRC::DST:1:DST:2",
        ] {
            assert!(parse_automation_command(message).is_err());
        }
    }

    #[test]
    fn supplied_route_commands_preserve_names_and_normalize_numbers() {
        for (message, source, destination) in [
            (
                "API:test-key SRC:NameOrNumber:DST:NameOrNumber",
                AutomationSelector::Name("NameOrNumber"),
                AutomationSelector::Name("NameOrNumber"),
            ),
            (
                "API:test-key SRC:001:DST:017",
                AutomationSelector::Number("1"),
                AutomationSelector::Number("17"),
            ),
            (
                "API:test-key SRC:'ESPN Sports':DST:'Station 1'",
                AutomationSelector::Name("ESPN Sports"),
                AutomationSelector::Name("Station 1"),
            ),
            (
                "API:test-key SRC:'001':DST:000",
                AutomationSelector::Name("001"),
                AutomationSelector::Number("0"),
            ),
        ] {
            let command = parse_automation_command(message).unwrap();
            assert_eq!(command.api_key(), "test-key");
            assert_eq!(
                command.action,
                AutomationAction::Route {
                    source,
                    destination,
                }
            );
        }
    }

    #[test]
    fn supplied_gpo_commands_use_configured_pulse_not_a_wire_duration() {
        for (message, output, state) in [
            (
                "API:test-key GPO:NameOrNumber STATE:P",
                AutomationSelector::Name("NameOrNumber"),
                GpoState::Pulse,
            ),
            (
                "API:test-key GPO:'Go To Break' STATE:L",
                AutomationSelector::Name("Go To Break"),
                GpoState::Low,
            ),
            (
                "API:test-key GPO:035 STATE:H",
                AutomationSelector::Number("35"),
                GpoState::High,
            ),
        ] {
            assert_eq!(
                parse_automation_command(message).unwrap().action,
                AutomationAction::Gpo { output, state }
            );
        }
    }

    #[test]
    fn malformed_or_combined_commands_are_not_partially_accepted() {
        for message in [
            "API: SRC:1:DST:2",
            "API:key",
            "SRC:1:DST:2",
            "API:key SRC:1:DST:",
            "API:key SRC:'unterminated:DST:2",
            "API:key SRC:' ':DST:2",
            "API:key SRC:ESPN Sports:DST:2",
            "API:key SRC:1:DST:2 EXTRA:3",
            "API:key SRC:1:DST:2:DST:3",
            "API:key GPO:1 STATE:H STATE:L",
            "API:key GPO:1 STATE:P:500",
            "API:key GPO:1 STATE:X",
            "API:key GPO:1 STATE:",
            "API:key GPO:1",
            "API:key SRC:1:DST:2\nAPI:key SRC:3:DST:4",
            "API:key SRC:1:DST:2\0",
            "API:key SRC:'a\r\nb':DST:2",
        ] {
            assert!(parse_automation_command(message).is_err());
        }
    }

    #[test]
    fn authentication_is_redacted_from_debug_and_parse_errors() {
        let secret = "synthetic-secret-not-for-logging";
        let command = parse_automation_command(&format!("API:{secret} SRC:1:DST:2"))
            .map(|command| format!("{command:?}"))
            .unwrap();
        assert!(command.contains("[REDACTED]"));
        assert!(!command.contains(secret));
        let error = parse_automation_command(&format!("API:{secret} SRC:1:DST:"))
            .err()
            .unwrap();
        assert!(!format!("{error} {error:?}").contains(secret));
    }
}
