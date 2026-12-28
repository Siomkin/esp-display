//! Compile-time device configuration parsing, validation, and Rust code generation.
//!
//! Reuses URI validation, client-ID/topic length limits, timezone bounds, and night-mode
//! validation directly from `weather-core` so build-time and runtime rules never drift.

use std::error::Error;
use std::fmt;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use serde::Deserialize;
use weather_core::backlight::NightWindow;
use weather_core::clock::{MAX_TIMEZONE_OFFSET_HOURS, MIN_TIMEZONE_OFFSET_HOURS};
use weather_core::mqtt::{
    MAX_CLIENT_ID_PREFIX_LEN, MQTT_PACKET_BUF_SIZE, UriError, connect_packet_len,
    normalize_credential, parse_broker_uri,
};
use weather_core::sensors::MAX_TOPIC_LEN;

/// Default per-device TOML configuration file path (gitignored).
pub const DEFAULT_CONFIG_PATH: &str = "config/app_config.toml";

/// Tracked example configuration file path referenced in missing-file diagnostics.
pub const EXAMPLE_CONFIG_PATH: &str = "config/app_config.toml.example";

/// Environment variable overriding [`DEFAULT_CONFIG_PATH`] during builds.
pub const CONFIG_PATH_ENV: &str = "APP_CONFIG_PATH";

/// Maximum IEEE 802.11 WiFi SSID length in bytes (`esp-radio` limit).
pub const MAX_WIFI_SSID_LEN: usize = 32;

/// Maximum WPA2-PSK WiFi password length in bytes (`esp-radio` limit).
pub const MAX_WIFI_PASSWORD_LEN: usize = 64;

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
            | Self::OutOfRange { .. } => None,
        }
    }
}

/// Validated device configuration ready for Rust source code generation.
///
/// Fields are private so post-validation invariants cannot be bypassed after parsing.
#[derive(Clone, PartialEq, Eq)]
pub struct AppConfig {
    wifi: WifiConfig,
    mqtt: MqttConfig,
    topics: TopicsConfig,
    display: DisplayConfig,
}

impl AppConfig {
    /// Returns validated WiFi station settings.
    #[must_use]
    pub fn wifi(&self) -> &WifiConfig {
        &self.wifi
    }

    /// Returns validated MQTT client settings.
    #[must_use]
    pub fn mqtt(&self) -> &MqttConfig {
        &self.mqtt
    }

    /// Returns validated MQTT topic paths.
    #[must_use]
    pub fn topics(&self) -> &TopicsConfig {
        &self.topics
    }

    /// Returns validated local timezone and night-mode display settings.
    #[must_use]
    pub fn display(&self) -> &DisplayConfig {
        &self.display
    }
}

impl fmt::Debug for AppConfig {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("AppConfig")
            .field("wifi", &self.wifi)
            .field("mqtt", &self.mqtt)
            .field("topics", &self.topics)
            .field("display", &self.display)
            .finish()
    }
}

/// Validated WiFi station configuration.
#[derive(Clone, PartialEq, Eq)]
pub struct WifiConfig {
    ssid: String,
    password: String,
}

impl WifiConfig {
    /// Returns the validated WiFi SSID (1..=32 bytes).
    #[must_use]
    pub fn ssid(&self) -> &str {
        &self.ssid
    }

    /// Returns the validated WiFi password (0..=64 bytes; empty selects open auth).
    #[must_use]
    pub fn password(&self) -> &str {
        &self.password
    }
}

impl fmt::Debug for WifiConfig {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("WifiConfig")
            .field("ssid", &self.ssid)
            .field("password", &"<redacted>")
            .finish()
    }
}

/// Validated MQTT broker and client configuration.
#[derive(Clone, PartialEq, Eq)]
pub struct MqttConfig {
    broker_uri: String,
    username: Option<String>,
    password: Option<String>,
    client_id: String,
}

impl MqttConfig {
    /// Returns the validated broker URI (`mqtt://host[:port]`).
    #[must_use]
    pub fn broker_uri(&self) -> &str {
        &self.broker_uri
    }

    /// Returns the optional MQTT username (`None` when omitted or empty).
    #[must_use]
    pub fn username(&self) -> Option<&str> {
        self.username.as_deref()
    }

    /// Returns the optional MQTT password (`None` when omitted or empty).
    #[must_use]
    pub fn password(&self) -> Option<&str> {
        self.password.as_deref()
    }

    /// Returns the validated client ID prefix (1..=41 bytes; MAC suffix appended at runtime).
    #[must_use]
    pub fn client_id(&self) -> &str {
        &self.client_id
    }
}

impl fmt::Debug for MqttConfig {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("MqttConfig")
            .field("broker_uri", &self.broker_uri)
            .field("username", &self.username)
            .field("password", &self.password.as_ref().map(|_| "<redacted>"))
            .field("client_id", &self.client_id)
            .finish()
    }
}

/// Validated MQTT topic paths for weather sensors and system clock.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TopicsConfig {
    temp_outside: String,
    temp_inside: String,
    humidity: String,
    illuminance: String,
    system_date: String,
    system_time: String,
}

impl TopicsConfig {
    /// Returns the outside temperature topic path.
    #[must_use]
    pub fn temp_outside(&self) -> &str {
        &self.temp_outside
    }

    /// Returns the inside temperature topic path.
    #[must_use]
    pub fn temp_inside(&self) -> &str {
        &self.temp_inside
    }

    /// Returns the relative humidity topic path.
    #[must_use]
    pub fn humidity(&self) -> &str {
        &self.humidity
    }

    /// Returns the ambient illuminance topic path.
    #[must_use]
    pub fn illuminance(&self) -> &str {
        &self.illuminance
    }

    /// Returns the system UTC date topic path (`YYYY-MM-DD`).
    #[must_use]
    pub fn system_date(&self) -> &str {
        &self.system_date
    }

    /// Returns the system UTC time topic path (`HH:MM[:SS]`).
    #[must_use]
    pub fn system_time(&self) -> &str {
        &self.system_time
    }
}

/// Validated local timezone and night-mode display settings.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DisplayConfig {
    timezone_offset_hours: i8,
    night_window: NightWindow,
}

impl DisplayConfig {
    /// Returns the local timezone offset from UTC in whole hours (`-12..=14`).
    #[must_use]
    pub const fn timezone_offset_hours(self) -> i8 {
        self.timezone_offset_hours
    }

    /// Returns the validated local-time night-mode window (`0..=23`).
    #[must_use]
    pub const fn night_window(self) -> NightWindow {
        self.night_window
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawConfig {
    wifi: RawWifiConfig,
    mqtt: RawMqttConfig,
    topics: RawTopicsConfig,
    display: RawDisplayConfig,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawWifiConfig {
    ssid: String,
    password: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawMqttConfig {
    broker_uri: String,
    #[serde(default)]
    username: Option<String>,
    #[serde(default)]
    password: Option<String>,
    client_id: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawTopicsConfig {
    temp_outside: String,
    temp_inside: String,
    humidity: String,
    illuminance: String,
    system_date: String,
    system_time: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawDisplayConfig {
    timezone_offset_hours: i32,
    night_mode_start_hour: i32,
    night_mode_end_hour: i32,
}

/// Parses and validates TOML device configuration from a string slice.
///
/// # Errors
///
/// Returns [`ConfigError`] if TOML parsing fails or any field violates length, URI,
/// or numeric range constraints.
pub fn parse_and_validate(raw_toml: &str) -> Result<AppConfig, ConfigError> {
    let raw: RawConfig =
        toml::from_str(raw_toml).map_err(|err| sanitize_toml_error(None, raw_toml, &err))?;
    validate_raw(raw)
}

/// Reads, parses, and validates a TOML device configuration file from disk.
///
/// # Errors
///
/// Returns [`ConfigError::MissingFile`] when `config_path` does not exist,
/// [`ConfigError::ReadFile`] on other I/O failures, or a parsing/validation error.
pub fn load_config_file(config_path: &Path) -> Result<AppConfig, ConfigError> {
    let raw_toml = fs::read_to_string(config_path).map_err(|source| {
        if source.kind() == io::ErrorKind::NotFound {
            ConfigError::MissingFile {
                path: config_path.to_path_buf(),
            }
        } else {
            ConfigError::ReadFile {
                path: config_path.to_path_buf(),
                source,
            }
        }
    })?;

    let raw: RawConfig = toml::from_str(&raw_toml)
        .map_err(|err| sanitize_toml_error(Some(config_path.to_path_buf()), &raw_toml, &err))?;
    validate_raw(raw)
}

/// Reads, validates, and compiles `config_path` into a Rust source file at `out_path`.
///
/// # Errors
///
/// Returns [`ConfigError`] on missing/unreadable input, invalid TOML, validation
/// failure, or failure writing `out_path`.
pub fn compile_config_file(config_path: &Path, out_path: &Path) -> Result<(), ConfigError> {
    let cfg = load_config_file(config_path)?;
    let generated = cfg.generate_rust_source();
    fs::write(out_path, generated).map_err(|source| ConfigError::WriteFile {
        path: out_path.to_path_buf(),
        source,
    })
}

impl AppConfig {
    /// Generates the Rust source module defining compile-time configuration constants.
    #[must_use]
    pub fn generate_rust_source(&self) -> String {
        let username = format_option_str(self.mqtt.username.as_deref());
        let password = format_option_str(self.mqtt.password.as_deref());
        let tz = self.display.timezone_offset_hours;
        let night_start = self.display.night_window.start_hour();
        let night_end = self.display.night_window.end_hour();

        format!(
            "// @generated by build.rs from config/app_config.toml — do not edit.\n\
             \n\
             /// WiFi station SSID.\n\
             pub const WIFI_SSID: &str = {wifi_ssid:?};\n\
             /// WiFi station password.\n\
             pub const WIFI_PASSWORD: &str = {wifi_password:?};\n\
             \n\
             /// MQTT broker URI (`mqtt://host[:port]`).\n\
             pub const MQTT_BROKER_URI: &str = {broker_uri:?};\n\
             /// Optional MQTT broker username (`None` when omitted or empty).\n\
             pub const MQTT_USERNAME: Option<&str> = {username};\n\
             /// Optional MQTT broker password (`None` when omitted or empty).\n\
             pub const MQTT_PASSWORD: Option<&str> = {password};\n\
             /// MQTT client ID prefix (MAC suffix appended at runtime).\n\
             pub const MQTT_CLIENT_ID: &str = {client_id:?};\n\
             \n\
             /// MQTT topic for outside temperature.\n\
             pub const MQTT_TOPIC_TEMP_OUTSIDE: &str = {temp_outside:?};\n\
             /// MQTT topic for inside temperature.\n\
             pub const MQTT_TOPIC_TEMP_INSIDE: &str = {temp_inside:?};\n\
             /// MQTT topic for relative humidity.\n\
             pub const MQTT_TOPIC_HUMIDITY: &str = {humidity:?};\n\
             /// MQTT topic for illuminance.\n\
             pub const MQTT_TOPIC_ILLUMINANCE: &str = {illuminance:?};\n\
             /// MQTT topic for UTC date (`YYYY-MM-DD`).\n\
             pub const MQTT_TOPIC_SYSTEM_DATE: &str = {system_date:?};\n\
             /// MQTT topic for UTC time (`HH:MM` or `HH:MM:SS`).\n\
             pub const MQTT_TOPIC_SYSTEM_TIME: &str = {system_time:?};\n\
             \n\
             /// Local timezone offset from UTC in hours (`-12..=14`).\n\
             pub const TIMEZONE_OFFSET_HOURS: i8 = {tz};\n\
             /// Night mode start hour in local time (`0..=23`).\n\
             pub const NIGHT_MODE_START_HOUR: u8 = {night_start};\n\
             /// Night mode end hour in local time (`0..=23`).\n\
             pub const NIGHT_MODE_END_HOUR: u8 = {night_end};\n",
            wifi_ssid = self.wifi.ssid,
            wifi_password = self.wifi.password,
            broker_uri = self.mqtt.broker_uri,
            client_id = self.mqtt.client_id,
            temp_outside = self.topics.temp_outside,
            temp_inside = self.topics.temp_inside,
            humidity = self.topics.humidity,
            illuminance = self.topics.illuminance,
            system_date = self.topics.system_date,
            system_time = self.topics.system_time,
        )
    }
}

fn validate_raw(raw: RawConfig) -> Result<AppConfig, ConfigError> {
    require_non_empty_max_len("wifi.ssid", &raw.wifi.ssid, MAX_WIFI_SSID_LEN)?;
    if raw.wifi.password.len() > MAX_WIFI_PASSWORD_LEN {
        return Err(ConfigError::FieldTooLong {
            field: "wifi.password",
            max_len: MAX_WIFI_PASSWORD_LEN,
            actual_len: raw.wifi.password.len(),
        });
    }

    parse_broker_uri(&raw.mqtt.broker_uri).map_err(ConfigError::InvalidBrokerUri)?;
    require_non_empty_max_len(
        "mqtt.client_id",
        &raw.mqtt.client_id,
        MAX_CLIENT_ID_PREFIX_LEN,
    )?;

    require_non_empty_max_len(
        "topics.temp_outside",
        &raw.topics.temp_outside,
        MAX_TOPIC_LEN,
    )?;
    require_non_empty_max_len("topics.temp_inside", &raw.topics.temp_inside, MAX_TOPIC_LEN)?;
    require_non_empty_max_len("topics.humidity", &raw.topics.humidity, MAX_TOPIC_LEN)?;
    require_non_empty_max_len("topics.illuminance", &raw.topics.illuminance, MAX_TOPIC_LEN)?;
    require_non_empty_max_len("topics.system_date", &raw.topics.system_date, MAX_TOPIC_LEN)?;
    require_non_empty_max_len("topics.system_time", &raw.topics.system_time, MAX_TOPIC_LEN)?;

    let min_tz = i32::from(MIN_TIMEZONE_OFFSET_HOURS);
    let max_tz = i32::from(MAX_TIMEZONE_OFFSET_HOURS);
    if !(min_tz..=max_tz).contains(&raw.display.timezone_offset_hours) {
        return Err(ConfigError::OutOfRange {
            field: "display.timezone_offset_hours",
            value: raw.display.timezone_offset_hours,
            min: min_tz,
            max: max_tz,
        });
    }
    let timezone_offset_hours = raw.display.timezone_offset_hours as i8;

    let start_hour = validate_hour(
        "display.night_mode_start_hour",
        raw.display.night_mode_start_hour,
    )?;
    let end_hour = validate_hour(
        "display.night_mode_end_hour",
        raw.display.night_mode_end_hour,
    )?;
    let night_window =
        NightWindow::try_new(start_hour, end_hour).expect("night hours validated to 0..=23");

    let username = raw
        .mqtt
        .username
        .as_deref()
        .and_then(normalize_credential)
        .map(str::to_owned);
    let password = raw
        .mqtt
        .password
        .as_deref()
        .and_then(normalize_credential)
        .map(str::to_owned);

    let connect_bytes = connect_packet_len(
        raw.mqtt.client_id.len(),
        username.as_deref().map(str::len),
        password.as_deref().map(str::len),
    );
    if connect_bytes > MQTT_PACKET_BUF_SIZE {
        return Err(ConfigError::ConnectPacketTooLarge {
            max_bytes: MQTT_PACKET_BUF_SIZE,
            actual_bytes: connect_bytes,
        });
    }

    Ok(AppConfig {
        wifi: WifiConfig {
            ssid: raw.wifi.ssid,
            password: raw.wifi.password,
        },
        mqtt: MqttConfig {
            broker_uri: raw.mqtt.broker_uri,
            username,
            password,
            client_id: raw.mqtt.client_id,
        },
        topics: TopicsConfig {
            temp_outside: raw.topics.temp_outside,
            temp_inside: raw.topics.temp_inside,
            humidity: raw.topics.humidity,
            illuminance: raw.topics.illuminance,
            system_date: raw.topics.system_date,
            system_time: raw.topics.system_time,
        },
        display: DisplayConfig {
            timezone_offset_hours,
            night_window,
        },
    })
}

fn require_non_empty_max_len(
    field: &'static str,
    value: &str,
    max_len: usize,
) -> Result<(), ConfigError> {
    if value.trim().is_empty() {
        return Err(ConfigError::EmptyField { field });
    }
    if value.len() > max_len {
        return Err(ConfigError::FieldTooLong {
            field,
            max_len,
            actual_len: value.len(),
        });
    }
    Ok(())
}

fn validate_hour(field: &'static str, value: i32) -> Result<u8, ConfigError> {
    if !(0..=23).contains(&value) {
        return Err(ConfigError::OutOfRange {
            field,
            value,
            min: 0,
            max: 23,
        });
    }
    Ok(value as u8)
}

fn sanitize_toml_error(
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

fn format_option_str(value: Option<&str>) -> String {
    match value {
        Some(v) => format!("Some({v:?})"),
        None => "None".to_string(),
    }
}
