//! Credential-safe configuration error types and TOML diagnostic sanitization.

use std::error::Error;
use std::fmt;
use std::io;
use std::path::PathBuf;

use weather_core::mqtt::UriError;

use crate::{DEFAULT_CONFIG_PATH, EXAMPLE_CONFIG_PATH};

/// Errors returned while reading, parsing, validating, or compiling device configuration.
#[derive(Debug)]
pub enum ConfigError {
    /// Configuration file was not found on disk.
    MissingFile {
        /// Path that was looked up.
        path: PathBuf,
    },
    /// Reading the configuration file failed with a non-`NotFound` I/O error.
    ReadFile {
        /// Path that could not be read.
        path: PathBuf,
        /// Underlying I/O error.
        source: io::Error,
    },
    /// Writing the generated Rust configuration file failed.
    WriteFile {
        /// Destination path that could not be written.
        path: PathBuf,
        /// Underlying I/O error.
        source: io::Error,
    },
    /// TOML syntax error, missing required field, type mismatch, or unknown field.
    ///
    /// Intentionally stores only the file path, 1-based `(line, column)` location, and
    /// parser diagnostic message — never the raw `toml::de::Error` or source line text —
    /// so credentials in the TOML file cannot leak through `Display` or `Debug`.
    ParseToml {
        /// Source file path when parsed from disk, or `None` when parsed from a string.
        path: Option<PathBuf>,
        /// 1-based line number where parsing failed, if available.
        line: Option<usize>,
        /// 1-based column number where parsing failed, if available.
        column: Option<usize>,
        /// Diagnostic message reported by the TOML parser (without source line context).
        message: String,
    },
    /// A required string field was empty or whitespace-only.
    EmptyField {
        /// Dotted configuration field name (e.g. `"wifi.ssid"`).
        field: &'static str,
    },
    /// A string field exceeded its maximum byte length.
    ///
    /// Intentionally stores only lengths and never the field value so secrets (such as
    /// `wifi.password`) cannot leak into error messages or debug output.
    FieldTooLong {
        /// Dotted configuration field name.
        field: &'static str,
        /// Maximum permitted length in bytes.
        max_len: usize,
        /// Observed length in bytes.
        actual_len: usize,
    },
    /// Complete encoded MQTT 5.0 `CONNECT` packet exceeds the firmware packet buffer.
    ///
    /// Intentionally stores only byte counts and never credential values.
    ConnectPacketTooLarge {
        /// Maximum permitted encoded `CONNECT` packet size in bytes.
        max_bytes: usize,
        /// Computed encoded `CONNECT` packet size in bytes.
        actual_bytes: usize,
    },
    /// `mqtt.broker_uri` did not satisfy `weather_core::mqtt::parse_broker_uri`.
    InvalidBrokerUri(UriError),
    /// A configuration string violated field-specific syntax or hardware constraints
    /// (for example WPA2-PSK passphrase rules, embedded NUL bytes, or MQTT topic wildcards).
    ///
    /// Intentionally stores only the field name and a static reason string — never the
    /// field value — so secrets cannot leak into error messages or debug output.
    InvalidField {
        /// Dotted configuration field name (e.g. `"wifi.password"` or `"topics.temp_outside"`).
        field: &'static str,
        /// Human-readable constraint violated by the field.
        reason: &'static str,
    },
    /// An integer configuration setting fell outside its permitted inclusive range.
    OutOfRange {
        /// Dotted configuration field name.
        field: &'static str,
        /// Observed value.
        value: i32,
        /// Minimum allowed value (inclusive).
        min: i32,
        /// Maximum allowed value (inclusive).
        max: i32,
    },
}

impl fmt::Display for ConfigError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::MissingFile { path } => write!(
                f,
                "missing device configuration file `{}`. Copy `{EXAMPLE_CONFIG_PATH}` to `{DEFAULT_CONFIG_PATH}` and fill in your device settings",
                path.display()
            ),
            Self::ReadFile { path, source } => {
                write!(f, "failed to read `{}`: {source}", path.display())
            }
            Self::WriteFile { path, source } => {
                write!(f, "failed to write `{}`: {source}", path.display())
            }
            Self::ParseToml {
                path,
                line,
                column,
                message,
            } => match (path, line, column) {
                (Some(path), Some(line), Some(column)) => write!(
                    f,
                    "invalid TOML configuration in `{}` at line {line}, column {column}: {message}",
                    path.display()
                ),
                (Some(path), _, _) => write!(
                    f,
                    "invalid TOML configuration in `{}`: {message}",
                    path.display()
                ),
                (None, Some(line), Some(column)) => write!(
                    f,
                    "invalid TOML configuration at line {line}, column {column}: {message}"
                ),
                (None, _, _) => write!(f, "invalid TOML configuration: {message}"),
            },
            Self::EmptyField { field } => write!(f, "`{field}` must not be empty"),
            Self::FieldTooLong {
                field,
                max_len,
                actual_len,
            } => write!(
                f,
                "`{field}` exceeds maximum length of {max_len} bytes (got {actual_len} bytes)"
            ),
            Self::ConnectPacketTooLarge {
                max_bytes,
                actual_bytes,
            } => write!(
                f,
                "encoded MQTT CONNECT packet ({actual_bytes} bytes) exceeds firmware buffer limit of {max_bytes} bytes; shorten `mqtt.username`, `mqtt.password`, or `mqtt.client_id`"
            ),
            Self::InvalidBrokerUri(err) => write!(f, "invalid `mqtt.broker_uri`: {err}"),
            Self::InvalidField { field, reason } => write!(f, "invalid `{field}`: {reason}"),
            Self::OutOfRange {
                field,
                value,
                min,
                max,
            } => write!(
                f,
                "invalid `{field}`: {value} (allowed range: {min}..={max})"
            ),
        }
    }
}

impl Error for ConfigError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        match self {
            Self::ReadFile { source, .. } | Self::WriteFile { source, .. } => Some(source),
            Self::InvalidBrokerUri(err) => Some(err),
            Self::MissingFile { .. }
            | Self::ParseToml { .. }
            | Self::EmptyField { .. }
            | Self::FieldTooLong { .. }
            | Self::ConnectPacketTooLarge { .. }
            | Self::InvalidField { .. }
            | Self::OutOfRange { .. } => None,
        }
    }
}

pub(crate) fn sanitize_toml_error(
    path: Option<PathBuf>,
    raw_toml: &str,
    err: &toml::de::Error,
) -> ConfigError {
    let (line, column) = match err.span() {
        Some(span) => {
            let (line, col) = byte_offset_to_line_col(raw_toml, span.start);
            (Some(line), Some(col))
        }
        None => (None, None),
    };
    ConfigError::ParseToml {
        path,
        line,
        column,
        message: err.message().to_owned(),
    }
}

fn byte_offset_to_line_col(input: &str, byte_offset: usize) -> (usize, usize) {
    let mut offset = byte_offset.min(input.len());
    while offset > 0 && !input.is_char_boundary(offset) {
        offset -= 1;
    }

    let prefix = &input[..offset];
    let line = prefix.bytes().filter(|&b| b == b'\n').count() + 1;
    let line_start = prefix.rfind('\n').map_or(0, |idx| idx + 1);
    let column = prefix[line_start..].chars().count() + 1;
    (line, column)
}
