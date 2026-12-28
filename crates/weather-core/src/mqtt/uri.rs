//! MQTT broker URI parsing, RFC 1035 host validation, client ID formatting, and CONNECT sizing.

use core::error::Error;
use core::fmt::{self, Write as _};

use crate::text::FixedStr;

/// Default unencrypted MQTT broker TCP port.
pub const DEFAULT_MQTT_PORT: u16 = 1883;

/// Default MQTT keepalive interval advertised to the broker in seconds.
pub const DEFAULT_MQTT_KEEPALIVE_SECS: u16 = 30;

/// Scratch buffer size (in bytes) for encoding/decoding a single MQTT packet.
///
/// Advertised to the broker via MQTT 5.0 `MaximumPacketSize` and enforced at build time
/// against the complete encoded `CONNECT` packet length.
pub const MQTT_PACKET_BUF_SIZE: usize = 1024;

/// Maximum RFC 1035 DNS hostname length in bytes.
pub const MAX_HOSTNAME_LEN: usize = 253;

/// Maximum RFC 1035 DNS label length in bytes.
pub const MAX_DNS_LABEL_LEN: usize = 63;

/// Maximum formatted MQTT client ID length in bytes (matches the 48-byte C buffer).
pub const MAX_CLIENT_ID_LEN: usize = 48;

/// Length of the `-xxxxxx` MAC suffix appended to the client ID prefix.
const MAC_SUFFIX_LEN: usize = 7;

/// Maximum client ID prefix length that fits with the `-xxxxxx` MAC suffix.
pub const MAX_CLIENT_ID_PREFIX_LEN: usize = MAX_CLIENT_ID_LEN - MAC_SUFFIX_LEN;

/// Fixed variable-header bytes in an MQTT 5.0 `CONNECT` packet:
/// 6 B protocol name (`\0\x04MQTT`) + 1 B version (`5`) + 1 B flags + 2 B keepalive.
const CONNECT_VARIABLE_HEADER_BASE_LEN: usize = 10;

/// Encoded `CONNECT` properties emitted by the firmware:
/// 1 B properties length (`8`) + 3 B `TopicAliasMaximum(0)` + 5 B `MaximumPacketSize(u32)`.
const CONNECT_PROPERTIES_ENCODED_LEN: usize = 1 + 3 + 5;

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
    if host.is_empty() || host.len() > MAX_HOSTNAME_LEN {
        return false;
    }
    host.split('.').all(|label| {
        let bytes = label.as_bytes();
        !bytes.is_empty()
            && bytes.len() <= MAX_DNS_LABEL_LEN
            && bytes.first() != Some(&b'-')
            && bytes.last() != Some(&b'-')
            && bytes
                .iter()
                .all(|b| b.is_ascii_alphanumeric() || *b == b'-')
    })
}

/// Computes the exact MQTT 5.0 `CONNECT` packet wire size in bytes for the firmware's
/// fixed property set (`TopicAliasMaximum` + `MaximumPacketSize`), runtime `-xxxxxx` MAC
/// client-ID suffix, and optional normalized username/password.
#[must_use]
pub const fn connect_packet_len(
    client_id_prefix_len: usize,
    username_len: Option<usize>,
    password_len: Option<usize>,
) -> usize {
    let client_id_encoded = 2_usize
        .saturating_add(client_id_prefix_len)
        .saturating_add(MAC_SUFFIX_LEN);
    let username_encoded = match username_len {
        Some(len) => 2_usize.saturating_add(len),
        None => 0,
    };
    let password_encoded = match password_len {
        Some(len) => 2_usize.saturating_add(len),
        None => 0,
    };

    let remaining_len = CONNECT_VARIABLE_HEADER_BASE_LEN
        .saturating_add(CONNECT_PROPERTIES_ENCODED_LEN)
        .saturating_add(client_id_encoded)
        .saturating_add(username_encoded)
        .saturating_add(password_encoded);

    let varint_len = mqtt_varint_len(remaining_len);
    1_usize
        .saturating_add(varint_len)
        .saturating_add(remaining_len)
}

const fn mqtt_varint_len(value: usize) -> usize {
    if value <= 127 {
        1
    } else if value <= 16_383 {
        2
    } else if value <= 2_097_151 {
        3
    } else {
        4
    }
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
