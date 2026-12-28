use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::process;

use serde::Deserialize;

const DEFAULT_CONFIG_PATH: &str = "config/app_config.toml";
const EXAMPLE_CONFIG_PATH: &str = "config/app_config.toml.example";
const CONFIG_PATH_ENV: &str = "APP_CONFIG_PATH";

/// Maximum IEEE 802.11 WiFi SSID length in bytes (`esp-radio` limit).
const MAX_WIFI_SSID_LEN: usize = 32;
/// Maximum WPA2-PSK WiFi password length in bytes (`esp-radio` limit).
const MAX_WIFI_PASSWORD_LEN: usize = 64;
/// Maximum MQTT client ID prefix length in bytes (`weather_core::mqtt::MAX_CLIENT_ID_PREFIX_LEN`).
const MAX_CLIENT_ID_PREFIX_LEN: usize = 41;
/// Maximum MQTT topic path length in bytes (`weather_core::sensors::MAX_TOPIC_LEN`).
const MAX_TOPIC_LEN: usize = 127;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawConfig {
    wifi: WifiConfig,
    mqtt: MqttConfig,
    topics: TopicsConfig,
    display: DisplayConfig,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct WifiConfig {
    ssid: String,
    password: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct MqttConfig {
    broker_uri: String,
    #[serde(default)]
    username: Option<String>,
    #[serde(default)]
    password: Option<String>,
    client_id: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct TopicsConfig {
    temp_outside: String,
    temp_inside: String,
    humidity: String,
    illuminance: String,
    system_date: String,
    system_time: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct DisplayConfig {
    timezone_offset_hours: i32,
    night_mode_start_hour: i32,
    night_mode_end_hour: i32,
}

fn main() {
    println!("cargo:rerun-if-env-changed={CONFIG_PATH_ENV}");

    let config_path = env::var(CONFIG_PATH_ENV)
        .map(PathBuf::from)
        .unwrap_or_else(|_| PathBuf::from(DEFAULT_CONFIG_PATH));

    println!("cargo:rerun-if-changed={}", config_path.display());

    if let Err(err) = run(&config_path) {
        eprintln!("error: {err}");
        process::exit(1);
    }
}

fn run(config_path: &Path) -> Result<(), String> {
    let raw_toml = fs::read_to_string(config_path).map_err(|err| {
        if err.kind() == std::io::ErrorKind::NotFound {
            format!(
                "missing device configuration file `{}`. Copy `{EXAMPLE_CONFIG_PATH}` to `{DEFAULT_CONFIG_PATH}` and fill in your device settings.",
                config_path.display()
            )
        } else {
            format!("failed to read `{}`: {err}", config_path.display())
        }
    })?;

    let cfg: RawConfig = toml::from_str(&raw_toml).map_err(|err| {
        format!(
            "invalid TOML configuration in `{}`: {err}",
            config_path.display()
        )
    })?;

    validate(&cfg)?;

    let out_dir = env::var("OUT_DIR").map_err(|err| format!("OUT_DIR is not set: {err}"))?;
    let out_path = Path::new(&out_dir).join("app_config.rs");
    let generated = generate_rust_source(&cfg);

    fs::write(&out_path, generated)
        .map_err(|err| format!("failed to write `{}`: {err}", out_path.display()))
}

fn validate(cfg: &RawConfig) -> Result<(), String> {
    require_non_empty_max_len("wifi.ssid", &cfg.wifi.ssid, MAX_WIFI_SSID_LEN)?;
    if cfg.wifi.password.len() > MAX_WIFI_PASSWORD_LEN {
        return Err(format!(
            "`wifi.password` exceeds maximum length of {MAX_WIFI_PASSWORD_LEN} bytes (got {} bytes)",
            cfg.wifi.password.len()
        ));
    }

    validate_mqtt_uri(&cfg.mqtt.broker_uri)?;
    require_non_empty_max_len(
        "mqtt.client_id",
        &cfg.mqtt.client_id,
        MAX_CLIENT_ID_PREFIX_LEN,
    )?;

    require_non_empty_max_len(
        "topics.temp_outside",
        &cfg.topics.temp_outside,
        MAX_TOPIC_LEN,
    )?;
    require_non_empty_max_len("topics.temp_inside", &cfg.topics.temp_inside, MAX_TOPIC_LEN)?;
    require_non_empty_max_len("topics.humidity", &cfg.topics.humidity, MAX_TOPIC_LEN)?;
    require_non_empty_max_len("topics.illuminance", &cfg.topics.illuminance, MAX_TOPIC_LEN)?;
    require_non_empty_max_len("topics.system_date", &cfg.topics.system_date, MAX_TOPIC_LEN)?;
    require_non_empty_max_len("topics.system_time", &cfg.topics.system_time, MAX_TOPIC_LEN)?;

    if !(-12..=14).contains(&cfg.display.timezone_offset_hours) {
        return Err(format!(
            "invalid `display.timezone_offset_hours`: {} (allowed range: -12..=14)",
            cfg.display.timezone_offset_hours
        ));
    }

    if !(0..=23).contains(&cfg.display.night_mode_start_hour) {
        return Err(format!(
            "invalid `display.night_mode_start_hour`: {} (allowed range: 0..=23)",
            cfg.display.night_mode_start_hour
        ));
    }

    if !(0..=23).contains(&cfg.display.night_mode_end_hour) {
        return Err(format!(
            "invalid `display.night_mode_end_hour`: {} (allowed range: 0..=23)",
            cfg.display.night_mode_end_hour
        ));
    }

    Ok(())
}

fn require_non_empty_max_len(field: &str, value: &str, max_len: usize) -> Result<(), String> {
    if value.trim().is_empty() {
        return Err(format!("`{field}` must not be empty"));
    }
    if value.len() > max_len {
        return Err(format!(
            "`{field}` exceeds maximum length of {max_len} bytes (got {} bytes)",
            value.len()
        ));
    }
    Ok(())
}

fn validate_mqtt_uri(uri: &str) -> Result<(), String> {
    let authority = uri.strip_prefix("mqtt://").ok_or_else(|| {
        "invalid `mqtt.broker_uri`: expected `mqtt://host[:port]` (missing `mqtt://` scheme)"
            .to_string()
    })?;

    if authority.is_empty() {
        return Err("invalid `mqtt.broker_uri`: host must not be empty".to_string());
    }

    if authority
        .bytes()
        .any(|b| b.is_ascii_whitespace() || matches!(b, b'/' | b'?' | b'#' | b'@'))
    {
        return Err(
            "invalid `mqtt.broker_uri`: expected `mqtt://host[:port]` without path, credentials, or whitespace"
                .to_string(),
        );
    }

    let (host, port_str) = match authority.split_once(':') {
        Some((host, port)) => (host, Some(port)),
        None => (authority, None),
    };

    if host.is_empty()
        || !host
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-'))
        || host.starts_with('-')
        || host.ends_with('-')
        || host.starts_with('.')
        || host.ends_with('.')
        || host.contains("..")
    {
        return Err(
            "invalid `mqtt.broker_uri`: host must be a valid hostname or IPv4 address".to_string(),
        );
    }

    if let Some(port_str) = port_str {
        if port_str.is_empty() || !port_str.bytes().all(|b| b.is_ascii_digit()) {
            return Err(
                "invalid `mqtt.broker_uri`: port must be a valid TCP port (1..=65535)".to_string(),
            );
        }
        let port: u16 = port_str.parse().map_err(|_| {
            "invalid `mqtt.broker_uri`: port must be a valid TCP port (1..=65535)".to_string()
        })?;
        if port == 0 {
            return Err(
                "invalid `mqtt.broker_uri`: port must be in range 1..=65535 (got 0)".to_string(),
            );
        }
    }

    Ok(())
}

fn normalize_optional(value: Option<&str>) -> Option<&str> {
    value.filter(|s| !s.is_empty())
}

fn format_option_str(value: Option<&str>) -> String {
    match value {
        Some(v) => format!("Some({v:?})"),
        None => "None".to_string(),
    }
}

fn generate_rust_source(cfg: &RawConfig) -> String {
    let username = format_option_str(normalize_optional(cfg.mqtt.username.as_deref()));
    let password = format_option_str(normalize_optional(cfg.mqtt.password.as_deref()));
    let tz = cfg.display.timezone_offset_hours as i8;
    let night_start = cfg.display.night_mode_start_hour as u8;
    let night_end = cfg.display.night_mode_end_hour as u8;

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
        wifi_ssid = cfg.wifi.ssid,
        wifi_password = cfg.wifi.password,
        broker_uri = cfg.mqtt.broker_uri,
        client_id = cfg.mqtt.client_id,
        temp_outside = cfg.topics.temp_outside,
        temp_inside = cfg.topics.temp_inside,
        humidity = cfg.topics.humidity,
        illuminance = cfg.topics.illuminance,
        system_date = cfg.topics.system_date,
        system_time = cfg.topics.system_time,
    )
}
