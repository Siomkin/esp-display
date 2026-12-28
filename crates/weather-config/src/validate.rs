//! TOML deserialization and build-time constraint validation.

use std::path::PathBuf;

use serde::Deserialize;
use weather_core::backlight::NightWindow;
use weather_core::clock::{MAX_TIMEZONE_OFFSET_HOURS, MIN_TIMEZONE_OFFSET_HOURS};
use weather_core::mqtt::{
    MAX_CLIENT_ID_PREFIX_LEN, MQTT_PACKET_BUF_SIZE, connect_packet_len, normalize_credential,
    parse_broker_uri,
};
use weather_core::sensors::MAX_TOPIC_LEN;

use crate::error::{ConfigError, sanitize_toml_error};
use crate::model::{AppConfig, DisplayConfig, MqttConfig, TopicsConfig, WifiConfig};

/// Minimum WPA2-PSK ASCII passphrase length in bytes (IEEE 802.11i).
pub const MIN_WIFI_PASSWORD_LEN: usize = 8;

/// Maximum IEEE 802.11 WiFi SSID length in bytes (`esp-radio` limit).
pub const MAX_WIFI_SSID_LEN: usize = 32;

/// Maximum WPA2-PSK WiFi password length in bytes (`esp-radio` limit; 64 bytes requires raw hex PSK).
pub const MAX_WIFI_PASSWORD_LEN: usize = 64;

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
    parse_and_validate_with_path(None, raw_toml)
}

pub(crate) fn parse_and_validate_with_path(
    path: Option<PathBuf>,
    raw_toml: &str,
) -> Result<AppConfig, ConfigError> {
    let raw: RawConfig =
        toml::from_str(raw_toml).map_err(|err| sanitize_toml_error(path, raw_toml, &err))?;
    validate_raw(raw)
}

fn validate_raw(raw: RawConfig) -> Result<AppConfig, ConfigError> {
    require_non_empty_max_len("wifi.ssid", &raw.wifi.ssid, MAX_WIFI_SSID_LEN)?;
    reject_nul("wifi.ssid", &raw.wifi.ssid)?;
    validate_wifi_password(&raw.wifi.password)?;

    parse_broker_uri(&raw.mqtt.broker_uri).map_err(ConfigError::InvalidBrokerUri)?;
    require_non_empty_max_len(
        "mqtt.client_id",
        &raw.mqtt.client_id,
        MAX_CLIENT_ID_PREFIX_LEN,
    )?;
    reject_nul("mqtt.client_id", &raw.mqtt.client_id)?;

    validate_topic("topics.temp_outside", &raw.topics.temp_outside)?;
    validate_topic("topics.temp_inside", &raw.topics.temp_inside)?;
    validate_topic("topics.humidity", &raw.topics.humidity)?;
    validate_topic("topics.illuminance", &raw.topics.illuminance)?;
    validate_topic("topics.system_date", &raw.topics.system_date)?;
    validate_topic("topics.system_time", &raw.topics.system_time)?;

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
    if let Some(ref u) = username {
        reject_nul("mqtt.username", u)?;
    }
    let password = raw
        .mqtt
        .password
        .as_deref()
        .and_then(normalize_credential)
        .map(str::to_owned);
    if let Some(ref p) = password {
        reject_nul("mqtt.password", p)?;
    }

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

fn validate_wifi_password(password: &str) -> Result<(), ConfigError> {
    if password.is_empty() {
        return Ok(());
    }
    if password.len() > MAX_WIFI_PASSWORD_LEN {
        return Err(ConfigError::FieldTooLong {
            field: "wifi.password",
            max_len: MAX_WIFI_PASSWORD_LEN,
            actual_len: password.len(),
        });
    }
    reject_nul("wifi.password", password)?;
    if password.len() < MIN_WIFI_PASSWORD_LEN {
        return Err(ConfigError::InvalidField {
            field: "wifi.password",
            reason: "must be empty (open network), 8..=63 bytes, or 64 hex digits for WPA2-PSK",
        });
    }
    if password.len() == MAX_WIFI_PASSWORD_LEN && !password.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(ConfigError::InvalidField {
            field: "wifi.password",
            reason: "64-byte WPA2-PSK password must consist strictly of ASCII hex digits",
        });
    }
    Ok(())
}

fn validate_topic(field: &'static str, topic: &str) -> Result<(), ConfigError> {
    require_non_empty_max_len(field, topic, MAX_TOPIC_LEN)?;
    reject_nul(field, topic)?;
    if topic.bytes().any(|b| matches!(b, b'+' | b'#')) {
        return Err(ConfigError::InvalidField {
            field,
            reason: "MQTT wildcard characters (`+` and `#`) are not supported for exact sensor topics",
        });
    }
    Ok(())
}

fn reject_nul(field: &'static str, value: &str) -> Result<(), ConfigError> {
    if value.as_bytes().contains(&0) {
        return Err(ConfigError::InvalidField {
            field,
            reason: "must not contain NUL bytes",
        });
    }
    Ok(())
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
