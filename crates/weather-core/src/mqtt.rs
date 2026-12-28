//! MQTT broker URI parsing, client ID formatting, and credential normalization.

use core::error::Error;
use core::fmt::{self, Write as _};

use crate::text::FixedStr;

/// Default unencrypted MQTT broker TCP port.
pub const DEFAULT_MQTT_PORT: u16 = 1883;

/// Maximum formatted MQTT client ID length in bytes (matches the 48-byte C buffer).
pub const MAX_CLIENT_ID_LEN: usize = 48;

/// Length of the `-xxxxxx` MAC suffix appended to the client ID prefix.
const MAC_SUFFIX_LEN: usize = 7;

/// Maximum client ID prefix length that fits with the `-xxxxxx` MAC suffix.
pub const MAX_CLIENT_ID_PREFIX_LEN: usize = MAX_CLIENT_ID_LEN - MAC_SUFFIX_LEN;

/// Parsed `mqtt://host[:port]` broker endpoint.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct BrokerUri<'a> {
    /// Broker hostname or IPv4 literal.
    pub host: &'a str,
    /// Broker TCP port (defaults to [`DEFAULT_MQTT_PORT`]).
    pub port: u16,
}

/// Error returned when parsing an MQTT broker URI fails.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum UriError {
    /// URI did not start with `mqtt://`.
    InvalidScheme,
    /// Host portion was empty.
    EmptyHost,
    /// Host contained disallowed characters or invalid label syntax.
    InvalidHost,
    /// Port was missing after `:`, non-numeric, zero, or out of `1..=65535`.
    InvalidPort,
    /// URI contained unexpected path, query, fragment, userinfo, or whitespace.
    InvalidSyntax,
}

impl fmt::Display for UriError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidScheme => f.write_str("broker uri must start with mqtt://"),
            Self::EmptyHost => f.write_str("broker uri host must not be empty"),
            Self::InvalidHost => f.write_str("broker uri contains invalid host characters"),
            Self::InvalidPort => f.write_str("broker uri port must be in 1..=65535"),
            Self::InvalidSyntax => {
                f.write_str("broker uri must match mqtt://host[:port] with no path or whitespace")
            }
        }
    }
}

impl Error for UriError {}

/// Error returned when formatting a board-unique MQTT client ID fails.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ClientIdError {
    /// Client ID prefix was empty.
    EmptyPrefix,
    /// Client ID prefix was too long to fit with the `-xxxxxx` MAC suffix.
    PrefixTooLong {
        /// Maximum supported prefix length in bytes.
        max_len: usize,
    },
}

impl fmt::Display for ClientIdError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::EmptyPrefix => f.write_str("mqtt client id prefix must not be empty"),
            Self::PrefixTooLong { max_len } => {
                write!(f, "mqtt client id prefix exceeds {max_len} bytes")
            }
        }
    }
}

impl Error for ClientIdError {}

/// Parses an `mqtt://host[:port]` URI, defaulting the port to [`DEFAULT_MQTT_PORT`].
///
/// # Errors
///
/// Returns [`UriError`] if the scheme is not `mqtt://`, the host is empty or invalid,
/// a path/query/userinfo/whitespace is present, or the port is not in `1..=65535`.
pub fn parse_broker_uri(uri: &str) -> Result<BrokerUri<'_>, UriError> {
    let authority = uri.strip_prefix("mqtt://").ok_or(UriError::InvalidScheme)?;
    if authority.bytes().any(|b| {
        b.is_ascii_whitespace() || b.is_ascii_control() || matches!(b, b'/' | b'?' | b'#' | b'@')
    }) {
        return Err(UriError::InvalidSyntax);
    }

    let (host, port) = match authority.split_once(':') {
        Some((h, port_str)) => {
            if port_str.is_empty() || !port_str.bytes().all(|b| b.is_ascii_digit()) {
                return Err(UriError::InvalidPort);
            }
            let port = port_str.parse::<u16>().map_err(|_| UriError::InvalidPort)?;
            if port == 0 {
                return Err(UriError::InvalidPort);
            }
            (h, port)
        }
        None => (authority, DEFAULT_MQTT_PORT),
    };

    if host.is_empty() {
        return Err(UriError::EmptyHost);
    }
    if !is_valid_host(host) {
        return Err(UriError::InvalidHost);
    }

    Ok(BrokerUri { host, port })
}

fn is_valid_host(host: &str) -> bool {
    if host.is_empty() {
        return false;
    }
    host.split('.').all(|label| {
        let bytes = label.as_bytes();
        !bytes.is_empty()
            && bytes.first() != Some(&b'-')
            && bytes.last() != Some(&b'-')
            && bytes
                .iter()
                .all(|b| b.is_ascii_alphanumeric() || *b == b'-')
    })
}

/// Formats a unique per-board MQTT client ID as `{prefix}-{mac[3]:02x}{mac[4]:02x}{mac[5]:02x}`.
///
/// # Errors
///
/// Returns [`ClientIdError`] if `prefix` is empty or exceeds [`MAX_CLIENT_ID_PREFIX_LEN`].
pub fn format_client_id(
    prefix: &str,
    sta_mac: [u8; 6],
) -> Result<FixedStr<MAX_CLIENT_ID_LEN>, ClientIdError> {
    if prefix.is_empty() {
        return Err(ClientIdError::EmptyPrefix);
    }
    if prefix.len() > MAX_CLIENT_ID_PREFIX_LEN {
        return Err(ClientIdError::PrefixTooLong {
            max_len: MAX_CLIENT_ID_PREFIX_LEN,
        });
    }

    let mut out = FixedStr::new();
    write!(
        out,
        "{prefix}-{:02x}{:02x}{:02x}",
        sta_mac[3], sta_mac[4], sta_mac[5]
    )
    .expect("prefix length already validated against MAX_CLIENT_ID_LEN");
    Ok(out)
}

/// Normalizes an optional MQTT credential string, returning `None` when empty.
#[must_use]
pub const fn normalize_credential(value: &str) -> Option<&str> {
    if value.is_empty() { None } else { Some(value) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_ip_and_hostname_with_default_and_custom_ports() {
        assert_eq!(
            parse_broker_uri("mqtt://192.168.1.100"),
            Ok(BrokerUri {
                host: "192.168.1.100",
                port: 1883,
            })
        );
        assert_eq!(
            parse_broker_uri("mqtt://192.168.1.100:1883"),
            Ok(BrokerUri {
                host: "192.168.1.100",
                port: 1883,
            })
        );
        assert_eq!(
            parse_broker_uri("mqtt://broker.local:8883"),
            Ok(BrokerUri {
                host: "broker.local",
                port: 8883,
            })
        );
        assert_eq!(
            parse_broker_uri("mqtt://my-mqtt-01.example.com:65535"),
            Ok(BrokerUri {
                host: "my-mqtt-01.example.com",
                port: 65535,
            })
        );
    }

    #[test]
    fn rejects_invalid_uris() {
        assert_eq!(
            parse_broker_uri("mqtts://broker.local:8883"),
            Err(UriError::InvalidScheme)
        );
        assert_eq!(
            parse_broker_uri("http://broker.local:1883"),
            Err(UriError::InvalidScheme)
        );
        assert_eq!(
            parse_broker_uri("broker.local:1883"),
            Err(UriError::InvalidScheme)
        );
        assert_eq!(parse_broker_uri("mqtt://"), Err(UriError::EmptyHost));
        assert_eq!(parse_broker_uri("mqtt://:1883"), Err(UriError::EmptyHost));
        assert_eq!(
            parse_broker_uri("mqtt://broker.local:"),
            Err(UriError::InvalidPort)
        );
        assert_eq!(
            parse_broker_uri("mqtt://broker.local:0"),
            Err(UriError::InvalidPort)
        );
        assert_eq!(
            parse_broker_uri("mqtt://broker.local:65536"),
            Err(UriError::InvalidPort)
        );
        assert_eq!(
            parse_broker_uri("mqtt://broker.local:abc"),
            Err(UriError::InvalidPort)
        );
        assert_eq!(
            parse_broker_uri("mqtt://broker.local:+1883"),
            Err(UriError::InvalidPort)
        );
        assert_eq!(
            parse_broker_uri("mqtt://broker.local:1883:1884"),
            Err(UriError::InvalidPort)
        );
        assert_eq!(
            parse_broker_uri("mqtt://broker.local/path"),
            Err(UriError::InvalidSyntax)
        );
        assert_eq!(
            parse_broker_uri("mqtt://user:pass@broker.local"),
            Err(UriError::InvalidSyntax)
        );
        assert_eq!(
            parse_broker_uri("mqtt://broker local:1883"),
            Err(UriError::InvalidSyntax)
        );
        assert_eq!(
            parse_broker_uri("mqtt://bad..host"),
            Err(UriError::InvalidHost)
        );
        assert_eq!(
            parse_broker_uri("mqtt://-badhost"),
            Err(UriError::InvalidHost)
        );
        assert_eq!(
            parse_broker_uri("mqtt://badhost-"),
            Err(UriError::InvalidHost)
        );
        assert_eq!(
            parse_broker_uri("mqtt://a.-b.local"),
            Err(UriError::InvalidHost)
        );
        assert_eq!(
            parse_broker_uri("mqtt://a-.b.local"),
            Err(UriError::InvalidHost)
        );
        assert_eq!(
            parse_broker_uri("mqtt://broker.local."),
            Err(UriError::InvalidHost)
        );
    }

    #[test]
    fn formats_unique_mac_suffixed_client_ids() {
        let board_a = format_client_id("wirenboard", [0xAA, 0xBB, 0xCC, 0x01, 0x0A, 0xFF]).unwrap();
        let board_b = format_client_id("wirenboard", [0xAA, 0xBB, 0xCC, 0x01, 0x0A, 0xFE]).unwrap();
        assert_eq!(board_a, "wirenboard-010aff");
        assert_eq!(board_b, "wirenboard-010afe");
        assert_ne!(board_a, board_b);

        assert_eq!(
            format_client_id("", [0; 6]),
            Err(ClientIdError::EmptyPrefix)
        );

        let max_prefix = "x".repeat(MAX_CLIENT_ID_PREFIX_LEN);
        assert_eq!(
            format_client_id(&max_prefix, [0, 0, 0, 0x12, 0x34, 0x56])
                .unwrap()
                .len(),
            MAX_CLIENT_ID_LEN
        );

        let too_long = "x".repeat(MAX_CLIENT_ID_PREFIX_LEN + 1);
        assert_eq!(
            format_client_id(&too_long, [0; 6]),
            Err(ClientIdError::PrefixTooLong {
                max_len: MAX_CLIENT_ID_PREFIX_LEN,
            })
        );
    }

    #[test]
    fn normalizes_optional_credentials() {
        assert_eq!(normalize_credential(""), None);
        assert_eq!(normalize_credential("user"), Some("user"));
    }
}
