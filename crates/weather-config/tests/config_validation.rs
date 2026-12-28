//! Integration tests for `weather-config` TOML parsing, validation, and Rust codegen.

use std::error::Error;
use std::fs;
use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

use weather_config::{
    AppConfig, ConfigError, DEFAULT_CONFIG_PATH, EXAMPLE_CONFIG_PATH, MAX_WIFI_PASSWORD_LEN,
    MAX_WIFI_SSID_LEN, compile_config_file, load_config_file, parse_and_validate,
};
use weather_core::mqtt::{MAX_CLIENT_ID_PREFIX_LEN, MQTT_PACKET_BUF_SIZE, connect_packet_len};
use weather_core::sensors::MAX_TOPIC_LEN;

// Pin Send + Sync + 'static on public types and errors.
const _: () = {
    const fn assert_send_sync_static<T: Send + Sync + 'static>() {}
    assert_send_sync_static::<AppConfig>();
    assert_send_sync_static::<ConfigError>();
};

fn base_toml() -> String {
    r#"
[wifi]
ssid = "TestWiFi"
password = "TestPassword123"

[mqtt]
broker_uri = "mqtt://192.168.1.100:1883"
username = ""
password = ""
client_id = "wirenboard"

[topics]
temp_outside = "/devices/outside-sensor/controls/temperature"
temp_inside = "/devices/inside-sensor/controls/temperature"
humidity = "/devices/humidity-sensor/controls/humidity"
illuminance = "/devices/light-sensor/controls/illuminance"
system_date = "/devices/system_time/controls/current_date"
system_time = "/devices/system_time/controls/current_time"

[display]
timezone_offset_hours = 3
night_mode_start_hour = 22
night_mode_end_hour = 8
"#
    .to_string()
}

#[test]
fn example_config_parses_validates_and_generates_expected_constants() {
    let example_path =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../config/app_config.toml.example");
    let cfg = load_config_file(&example_path).expect("example config must parse and validate");

    assert_eq!(cfg.wifi().ssid(), "YourWiFiSSID");
    assert_eq!(cfg.wifi().password(), "YourPassword");
    assert_eq!(cfg.mqtt().broker_uri(), "mqtt://192.168.1.100:1883");
    assert_eq!(cfg.mqtt().username(), None);
    assert_eq!(cfg.mqtt().password(), None);
    assert_eq!(cfg.mqtt().client_id(), "wirenboard");
    assert_eq!(
        cfg.topics().temp_outside(),
        "/devices/outside-sensor/controls/temperature"
    );
    assert_eq!(cfg.display().timezone_offset_hours(), 3);
    assert_eq!(cfg.display().night_window().start_hour(), 22);
    assert_eq!(cfg.display().night_window().end_hour(), 8);

    let src = cfg.generate_rust_source();
    assert!(src.contains("pub const WIFI_SSID: &str = \"YourWiFiSSID\";"));
    assert!(src.contains("pub const WIFI_PASSWORD: &str = \"YourPassword\";"));
    assert!(src.contains("pub const MQTT_BROKER_URI: &str = \"mqtt://192.168.1.100:1883\";"));
    assert!(src.contains("pub const MQTT_USERNAME: Option<&str> = None;"));
    assert!(src.contains("pub const MQTT_PASSWORD: Option<&str> = None;"));
    assert!(src.contains("pub const MQTT_CLIENT_ID: &str = \"wirenboard\";"));
    assert!(src.contains(
        "pub const MQTT_TOPIC_TEMP_OUTSIDE: &str = \"/devices/outside-sensor/controls/temperature\";"
    ));
    assert!(src.contains(
        "pub const MQTT_TOPIC_TEMP_INSIDE: &str = \"/devices/inside-sensor/controls/temperature\";"
    ));
    assert!(src.contains(
        "pub const MQTT_TOPIC_HUMIDITY: &str = \"/devices/humidity-sensor/controls/humidity\";"
    ));
    assert!(src.contains(
        "pub const MQTT_TOPIC_ILLUMINANCE: &str = \"/devices/light-sensor/controls/illuminance\";"
    ));
    assert!(src.contains(
        "pub const MQTT_TOPIC_SYSTEM_DATE: &str = \"/devices/system_time/controls/current_date\";"
    ));
    assert!(src.contains(
        "pub const MQTT_TOPIC_SYSTEM_TIME: &str = \"/devices/system_time/controls/current_time\";"
    ));
    assert!(src.contains("pub const TIMEZONE_OFFSET_HOURS: i8 = 3;"));
    assert!(src.contains("pub const NIGHT_MODE_START_HOUR: u8 = 22;"));
    assert!(src.contains("pub const NIGHT_MODE_END_HOUR: u8 = 8;"));

    // End-to-end compile_config_file writes the exact generated source
    let nonce = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let out_path = std::env::temp_dir().join(format!("weather_config_test_{nonce}.rs"));
    compile_config_file(&example_path, &out_path).expect("compile_config_file should succeed");
    let written = fs::read_to_string(&out_path).expect("generated file should be readable");
    let _ = fs::remove_file(&out_path);
    assert_eq!(written, src);
}

#[test]
fn missing_file_diagnostic_mentions_example_and_default_paths() {
    let missing = Path::new("/nonexistent/path/to/app_config.toml");
    let err = load_config_file(missing).expect_err("missing file must error");
    assert!(matches!(err, ConfigError::MissingFile { .. }));
    let msg = err.to_string();
    assert!(
        msg.contains(EXAMPLE_CONFIG_PATH),
        "missing example path in {msg:?}"
    );
    assert!(
        msg.contains(DEFAULT_CONFIG_PATH),
        "missing default path in {msg:?}"
    );
    assert!(msg.contains("app_config.toml"), "missing path in {msg:?}");
}

#[test]
fn rejects_malformed_toml_and_unknown_fields() {
    let malformed = parse_and_validate("[wifi\nssid = \"abc\"").expect_err("malformed TOML");
    assert!(matches!(
        malformed,
        ConfigError::ParseToml {
            path: None,
            line: Some(1),
            column: Some(_),
            ref message,
        } if !message.is_empty()
    ));
    assert!(malformed.source().is_none());

    // Unknown top-level section
    let mut top_unknown = base_toml();
    top_unknown.push_str("\n[extra]\nfoo = 1\n");
    assert!(matches!(
        parse_and_validate(&top_unknown),
        Err(ConfigError::ParseToml { .. })
    ));

    // Unknown keys inside each section (deny_unknown_fields)
    for (needle, replacement) in [
        ("ssid = \"TestWiFi\"", "ssid = \"TestWiFi\"\nextra = true"),
        (
            "client_id = \"wirenboard\"",
            "client_id = \"wirenboard\"\nkeepalive = 30",
        ),
        (
            "humidity = \"/devices/humidity-sensor/controls/humidity\"",
            "humidity = \"/devices/humidity-sensor/controls/humidity\"\npressure = \"/p\"",
        ),
        (
            "night_mode_end_hour = 8",
            "night_mode_end_hour = 8\nbrightness = 50",
        ),
    ] {
        let mutated = base_toml().replacen(needle, replacement, 1);
        assert!(
            matches!(
                parse_and_validate(&mutated),
                Err(ConfigError::ParseToml { .. })
            ),
            "expected unknown field error for {replacement:?}"
        );
    }
}

#[test]
fn enforces_exact_wifi_ssid_and_password_byte_bounds_without_leaking_password() {
    // SSID: empty and whitespace rejected
    for bad_ssid in ["", "   ", "\t "] {
        let toml = base_toml().replacen("TestWiFi", bad_ssid, 1);
        assert!(
            matches!(
                parse_and_validate(&toml),
                Err(ConfigError::EmptyField { field: "wifi.ssid" })
            ),
            "expected EmptyField for ssid={bad_ssid:?}"
        );
    }

    // SSID: 32B accepted, 33B rejected
    let ssid_32 = "s".repeat(MAX_WIFI_SSID_LEN);
    let ssid_33 = "s".repeat(MAX_WIFI_SSID_LEN + 1);
    assert!(parse_and_validate(&base_toml().replacen("TestWiFi", &ssid_32, 1)).is_ok());
    assert!(matches!(
        parse_and_validate(&base_toml().replacen("TestWiFi", &ssid_33, 1)),
        Err(ConfigError::FieldTooLong {
            field: "wifi.ssid",
            max_len: 32,
            actual_len: 33,
        })
    ));

    // Password: empty allowed (open network), 1..=7B rejected, 8..=63B accepted,
    // 64B hex accepted, 64B non-hex rejected, 65B rejected — all without leaking secrets.
    let open_cfg = parse_and_validate(&base_toml().replacen("TestPassword123", "", 1))
        .expect("empty WiFi password must be allowed");
    assert_eq!(open_cfg.wifi().password(), "");

    for short_pass in ["Q", "Xz9q", "K7mP2vR"] {
        let err = parse_and_validate(&base_toml().replacen("TestPassword123", short_pass, 1))
            .expect_err("1..=7-byte WPA2 password must fail");
        assert!(matches!(
            err,
            ConfigError::InvalidField {
                field: "wifi.password",
                ..
            }
        ));
        assert!(!err.to_string().contains(short_pass));
        assert!(!format!("{err:?}").contains(short_pass));
    }

    assert!(parse_and_validate(&base_toml().replacen("TestPassword123", "12345678", 1)).is_ok());
    let pass_63 = "p".repeat(MAX_WIFI_PASSWORD_LEN - 1);
    assert!(parse_and_validate(&base_toml().replacen("TestPassword123", &pass_63, 1)).is_ok());

    let pass_64_hex = "aB09".repeat(16);
    assert_eq!(pass_64_hex.len(), MAX_WIFI_PASSWORD_LEN);
    assert!(parse_and_validate(&base_toml().replacen("TestPassword123", &pass_64_hex, 1)).is_ok());

    let non_hex_secret = "SecretNonHexPass64";
    let pass_64_non_hex = format!(
        "{non_hex_secret}{}",
        "z".repeat(MAX_WIFI_PASSWORD_LEN - non_hex_secret.len())
    );
    assert_eq!(pass_64_non_hex.len(), MAX_WIFI_PASSWORD_LEN);
    let non_hex_err =
        parse_and_validate(&base_toml().replacen("TestPassword123", &pass_64_non_hex, 1))
            .expect_err("64-byte non-hex WPA2 password must fail");
    assert!(matches!(
        non_hex_err,
        ConfigError::InvalidField {
            field: "wifi.password",
            ..
        }
    ));
    assert!(!non_hex_err.to_string().contains(non_hex_secret));
    assert!(!format!("{non_hex_err:?}").contains(non_hex_secret));

    let secret_marker = "TopSecretWiFiPass987";
    let pass_65 = format!(
        "{secret_marker}{}",
        "x".repeat(MAX_WIFI_PASSWORD_LEN + 1 - secret_marker.len())
    );
    assert_eq!(pass_65.len(), MAX_WIFI_PASSWORD_LEN + 1);

    let err = parse_and_validate(&base_toml().replacen("TestPassword123", &pass_65, 1))
        .expect_err("65-byte WiFi password must fail");
    assert!(matches!(
        err,
        ConfigError::FieldTooLong {
            field: "wifi.password",
            max_len: 64,
            actual_len: 65,
        }
    ));
    let display_msg = err.to_string();
    let debug_msg = format!("{err:?}");
    assert!(
        !display_msg.contains(secret_marker),
        "password leaked in Display: {display_msg}"
    );
    assert!(
        !debug_msg.contains(secret_marker),
        "password leaked in Debug: {debug_msg}"
    );

    // AppConfig Debug redacts WiFi and MQTT passwords as well
    let with_mqtt_pass = base_toml().replacen("password = \"\"", "password = \"MqttSecret42\"", 1);
    let parsed = parse_and_validate(&with_mqtt_pass).unwrap();
    let cfg_debug = format!("{parsed:?}");
    assert!(!cfg_debug.contains("TestPassword123"));
    assert!(!cfg_debug.contains("MqttSecret42"));
}

#[test]
fn enforces_exact_client_id_and_all_six_topic_byte_bounds() {
    // mqtt.client_id: empty, whitespace, 41B ok, 42B err
    for bad_id in ["", "  "] {
        let toml = base_toml().replacen("wirenboard", bad_id, 1);
        assert!(matches!(
            parse_and_validate(&toml),
            Err(ConfigError::EmptyField {
                field: "mqtt.client_id"
            })
        ));
    }
    let id_41 = "c".repeat(MAX_CLIENT_ID_PREFIX_LEN);
    let id_42 = "c".repeat(MAX_CLIENT_ID_PREFIX_LEN + 1);
    assert!(parse_and_validate(&base_toml().replacen("wirenboard", &id_41, 1)).is_ok());
    assert!(matches!(
        parse_and_validate(&base_toml().replacen("wirenboard", &id_42, 1)),
        Err(ConfigError::FieldTooLong {
            field: "mqtt.client_id",
            max_len: 41,
            actual_len: 42,
        })
    ));

    // All 6 topics.*: empty, whitespace, 127B ok, 128B err
    let topic_cases = [
        (
            "topics.temp_outside",
            "/devices/outside-sensor/controls/temperature",
        ),
        (
            "topics.temp_inside",
            "/devices/inside-sensor/controls/temperature",
        ),
        (
            "topics.humidity",
            "/devices/humidity-sensor/controls/humidity",
        ),
        (
            "topics.illuminance",
            "/devices/light-sensor/controls/illuminance",
        ),
        (
            "topics.system_date",
            "/devices/system_time/controls/current_date",
        ),
        (
            "topics.system_time",
            "/devices/system_time/controls/current_time",
        ),
    ];

    let topic_127 = format!("/{}", "t".repeat(MAX_TOPIC_LEN - 1));
    let topic_128 = format!("/{}", "t".repeat(MAX_TOPIC_LEN));
    assert_eq!(topic_127.len(), MAX_TOPIC_LEN);
    assert_eq!(topic_128.len(), MAX_TOPIC_LEN + 1);

    for (field_name, default_val) in topic_cases {
        for empty_val in ["", " \t "] {
            let toml = base_toml().replacen(default_val, empty_val, 1);
            assert!(
                matches!(
                    parse_and_validate(&toml),
                    Err(ConfigError::EmptyField { field }) if field == field_name
                ),
                "expected EmptyField for {field_name} with {empty_val:?}"
            );
        }

        let ok_toml = base_toml().replacen(default_val, &topic_127, 1);
        assert!(
            parse_and_validate(&ok_toml).is_ok(),
            "expected 127B topic to succeed for {field_name}"
        );

        let err_toml = base_toml().replacen(default_val, &topic_128, 1);
        assert!(
            matches!(
                parse_and_validate(&err_toml),
                Err(ConfigError::FieldTooLong {
                    field,
                    max_len: 127,
                    actual_len: 128,
                }) if field == field_name
            ),
            "expected FieldTooLong for {field_name}"
        );
    }
}

#[test]
fn enforces_timezone_and_night_mode_range_bounds() {
    for tz in [-12, 0, 14] {
        let toml = base_toml().replacen(
            "timezone_offset_hours = 3",
            &format!("timezone_offset_hours = {tz}"),
            1,
        );
        let cfg = parse_and_validate(&toml).expect("valid timezone offset");
        assert_eq!(cfg.display().timezone_offset_hours(), tz as i8);
    }

    for bad_tz in [-13, 15] {
        let toml = base_toml().replacen(
            "timezone_offset_hours = 3",
            &format!("timezone_offset_hours = {bad_tz}"),
            1,
        );
        assert!(matches!(
            parse_and_validate(&toml),
            Err(ConfigError::OutOfRange {
                field: "display.timezone_offset_hours",
                value,
                min: -12,
                max: 14,
            }) if value == bad_tz
        ));
    }

    for hour in [0, 23] {
        let start_toml = base_toml().replacen(
            "night_mode_start_hour = 22",
            &format!("night_mode_start_hour = {hour}"),
            1,
        );
        assert_eq!(
            parse_and_validate(&start_toml)
                .unwrap()
                .display()
                .night_window()
                .start_hour(),
            hour as u8
        );

        let end_toml = base_toml().replacen(
            "night_mode_end_hour = 8",
            &format!("night_mode_end_hour = {hour}"),
            1,
        );
        assert_eq!(
            parse_and_validate(&end_toml)
                .unwrap()
                .display()
                .night_window()
                .end_hour(),
            hour as u8
        );
    }

    for bad_hour in [-1, 24] {
        let start_toml = base_toml().replacen(
            "night_mode_start_hour = 22",
            &format!("night_mode_start_hour = {bad_hour}"),
            1,
        );
        assert!(matches!(
            parse_and_validate(&start_toml),
            Err(ConfigError::OutOfRange {
                field: "display.night_mode_start_hour",
                value,
                min: 0,
                max: 23,
            }) if value == bad_hour
        ));

        let end_toml = base_toml().replacen(
            "night_mode_end_hour = 8",
            &format!("night_mode_end_hour = {bad_hour}"),
            1,
        );
        assert!(matches!(
            parse_and_validate(&end_toml),
            Err(ConfigError::OutOfRange {
                field: "display.night_mode_end_hour",
                value,
                min: 0,
                max: 23,
            }) if value == bad_hour
        ));
    }
}

#[test]
fn validates_mqtt_broker_uris_via_weather_core() {
    for good in [
        "mqtt://192.168.1.100",
        "mqtt://192.168.1.100:1883",
        "mqtt://broker.local:8883",
        "mqtt://my-broker-01.lan:65535",
    ] {
        let toml = base_toml().replacen("mqtt://192.168.1.100:1883", good, 1);
        assert!(
            parse_and_validate(&toml).is_ok(),
            "expected valid broker_uri {good:?}"
        );
    }

    for bad in [
        "",
        "mqtts://broker.local:8883",
        "http://broker.local:1883",
        "192.168.1.100:1883",
        "mqtt://",
        "mqtt://:1883",
        "mqtt://broker.local:",
        "mqtt://broker.local:0",
        "mqtt://broker.local:65536",
        "mqtt://broker.local:abc",
        "mqtt://broker.local/path",
        "mqtt://user:pass@broker.local",
        "mqtt://broker local:1883",
        "mqtt://bad..host",
        "mqtt://-badhost",
        "mqtt://a.-b.local",
    ] {
        let toml = base_toml().replacen("mqtt://192.168.1.100:1883", bad, 1);
        let err =
            parse_and_validate(&toml).expect_err(&format!("expected InvalidBrokerUri for {bad:?}"));
        assert!(
            matches!(err, ConfigError::InvalidBrokerUri(_)),
            "unexpected error for {bad:?}: {err:?}"
        );
        assert!(err.source().is_some());
    }
}

#[test]
fn normalizes_optional_mqtt_credentials() {
    // Omitted username & password -> None
    let omitted = r#"
[wifi]
ssid = "TestWiFi"
password = "TestPass8"

[mqtt]
broker_uri = "mqtt://192.168.1.100"
client_id = "wirenboard"

[topics]
temp_outside = "/a"
temp_inside = "/b"
humidity = "/c"
illuminance = "/d"
system_date = "/e"
system_time = "/f"

[display]
timezone_offset_hours = 0
night_mode_start_hour = 22
night_mode_end_hour = 8
"#;
    let cfg_omitted = parse_and_validate(omitted).unwrap();
    assert_eq!(cfg_omitted.mqtt().username(), None);
    assert_eq!(cfg_omitted.mqtt().password(), None);
    let src_omitted = cfg_omitted.generate_rust_source();
    assert!(src_omitted.contains("pub const MQTT_USERNAME: Option<&str> = None;"));
    assert!(src_omitted.contains("pub const MQTT_PASSWORD: Option<&str> = None;"));

    // Empty strings -> None
    let cfg_empty = parse_and_validate(&base_toml()).unwrap();
    assert_eq!(cfg_empty.mqtt().username(), None);
    assert_eq!(cfg_empty.mqtt().password(), None);

    // Non-empty strings -> Some(...)
    let with_creds = base_toml()
        .replacen("username = \"\"", "username = \"station\"", 1)
        .replacen("password = \"\"", "password = \"secret!\"", 1);
    let cfg_creds = parse_and_validate(&with_creds).unwrap();
    assert_eq!(cfg_creds.mqtt().username(), Some("station"));
    assert_eq!(cfg_creds.mqtt().password(), Some("secret!"));
    let src_creds = cfg_creds.generate_rust_source();
    assert!(src_creds.contains("pub const MQTT_USERNAME: Option<&str> = Some(\"station\");"));
    assert!(src_creds.contains("pub const MQTT_PASSWORD: Option<&str> = Some(\"secret!\");"));
}

#[test]
fn escapes_quotes_and_backslashes_in_generated_rust_source() {
    let toml = r#"
[wifi]
ssid = 'My "Quoted" \Net'
password = 'p@ss"word\123'

[mqtt]
broker_uri = "mqtt://192.168.1.100:1883"
username = 'user"name\1'
password = 'pw\"end'
client_id = "wirenboard"

[topics]
temp_outside = "/a"
temp_inside = "/b"
humidity = "/c"
illuminance = "/d"
system_date = "/e"
system_time = "/f"

[display]
timezone_offset_hours = 0
night_mode_start_hour = 0
night_mode_end_hour = 0
"#;
    let cfg = parse_and_validate(toml).expect("special characters in SSID/password must parse");
    let src = cfg.generate_rust_source();

    assert!(src.contains(r#"pub const WIFI_SSID: &str = "My \"Quoted\" \\Net";"#));
    assert!(src.contains(r#"pub const WIFI_PASSWORD: &str = "p@ss\"word\\123";"#));
    assert!(src.contains(r#"pub const MQTT_USERNAME: Option<&str> = Some("user\"name\\1");"#));
    assert!(src.contains(r#"pub const MQTT_PASSWORD: Option<&str> = Some("pw\\\"end");"#));
}

#[test]
fn toml_parse_errors_never_leak_secrets_in_display_or_debug() {
    let secret = "S3cr3t_P@ss_MustNeverAppearInLogs_991";
    let broken_toml = format!(
        "[wifi]\nssid = \"TestWiFi\"\npassword = \"{secret}\n\n[mqtt]\nbroker_uri = \"mqtt://192.168.1.100:1883\"\nclient_id = \"wirenboard\"\n"
    );

    // Direct string parsing
    let str_err = parse_and_validate(&broken_toml).expect_err("unterminated quote must fail");
    assert!(matches!(
        str_err,
        ConfigError::ParseToml {
            path: None,
            line: Some(3),
            column: Some(_),
            ..
        }
    ));
    let str_display = str_err.to_string();
    let str_debug = format!("{str_err:?}");
    assert!(
        str_display.contains("line 3, column"),
        "expected line/column in {str_display:?}"
    );
    assert!(
        !str_display.contains(secret),
        "secret leaked in Display: {str_display}"
    );
    assert!(
        !str_debug.contains(secret),
        "secret leaked in Debug: {str_debug}"
    );

    // File-backed parsing must preserve filename + line/column without leaking secret
    let nonce = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let tmp_file = std::env::temp_dir().join(format!("secret_leak_test_{nonce}.toml"));
    fs::write(&tmp_file, &broken_toml).expect("write temp config");
    let file_err = load_config_file(&tmp_file).expect_err("unterminated quote in file must fail");
    let _ = fs::remove_file(&tmp_file);

    let file_display = file_err.to_string();
    let file_debug = format!("{file_err:?}");
    assert!(
        file_display.contains("secret_leak_test_"),
        "expected filename in {file_display:?}"
    );
    assert!(
        file_display.contains("line 3, column"),
        "expected line/column in {file_display:?}"
    );
    assert!(
        !file_display.contains(secret),
        "secret leaked in file Display: {file_display}"
    );
    assert!(
        !file_debug.contains(secret),
        "secret leaked in file Debug: {file_debug}"
    );
}

#[test]
fn enforces_mqtt_connect_packet_budget_without_leaking_credentials() {
    // Fixed client_id = "wirenboard" (10 bytes + 7B MAC suffix = 17B) + 10B username.
    // Find the exact password byte length that lands on MQTT_PACKET_BUF_SIZE (including
    // the 2-byte MQTT remaining-length varint for packets > 127 B).
    let exact_pass_len = (1..=MQTT_PACKET_BUF_SIZE)
        .find(|&len| {
            connect_packet_len("wirenboard".len(), Some(10), Some(len)) == MQTT_PACKET_BUF_SIZE
        })
        .expect("exact boundary password length must exist");
    assert_eq!(
        connect_packet_len("wirenboard".len(), Some(10), Some(exact_pass_len)),
        MQTT_PACKET_BUF_SIZE
    );

    let user = "u".repeat(10);
    let fit_pass = "p".repeat(exact_pass_len);
    let fit_toml = base_toml()
        .replacen("username = \"\"", &format!("username = \"{user}\""), 1)
        .replacen("password = \"\"", &format!("password = \"{fit_pass}\""), 1);
    assert!(
        parse_and_validate(&fit_toml).is_ok(),
        "CONNECT packet at exact buffer limit ({MQTT_PACKET_BUF_SIZE} B) must succeed"
    );

    let secret_marker = "OversizedMqttPasswordSecret_777";
    let over_pass = format!(
        "{secret_marker}{}",
        "p".repeat(exact_pass_len + 1 - secret_marker.len())
    );
    assert_eq!(over_pass.len(), exact_pass_len + 1);

    let over_toml = base_toml()
        .replacen("username = \"\"", &format!("username = \"{user}\""), 1)
        .replacen("password = \"\"", &format!("password = \"{over_pass}\""), 1);
    let err = parse_and_validate(&over_toml)
        .expect_err("CONNECT packet exceeding firmware buffer must fail");
    assert!(matches!(
        err,
        ConfigError::ConnectPacketTooLarge {
            max_bytes,
            actual_bytes,
        } if max_bytes == MQTT_PACKET_BUF_SIZE && actual_bytes == MQTT_PACKET_BUF_SIZE + 1
    ));

    let display_msg = err.to_string();
    let debug_msg = format!("{err:?}");
    assert!(
        !display_msg.contains(secret_marker),
        "MQTT password leaked in Display: {display_msg}"
    );
    assert!(
        !debug_msg.contains(secret_marker),
        "MQTT password leaked in Debug: {debug_msg}"
    );
}

#[test]
fn rejects_mqtt_topic_wildcards_and_nul_bytes_without_leaking_secrets() {
    for bad_topic in [
        "/devices/+/controls/temperature",
        "/devices/#",
        "/devices/temp\\u0000x",
    ] {
        let toml =
            base_toml().replacen("/devices/outside-sensor/controls/temperature", bad_topic, 1);
        assert!(
            matches!(
                parse_and_validate(&toml),
                Err(ConfigError::InvalidField {
                    field: "topics.temp_outside",
                    ..
                })
            ),
            "expected InvalidField for topic {bad_topic:?}"
        );
    }

    // NUL bytes in SSID, WiFi password, MQTT client_id, username, and password are all rejected.
    let nul_ssid = base_toml().replacen("TestWiFi", "Test\\u0000WiFi", 1);
    assert!(matches!(
        parse_and_validate(&nul_ssid),
        Err(ConfigError::InvalidField {
            field: "wifi.ssid",
            ..
        })
    ));

    let nul_wifi_pw = base_toml().replacen("TestPassword123", "SecretPass\\u000099", 1);
    let err = parse_and_validate(&nul_wifi_pw).expect_err("NUL in wifi.password must fail");
    assert!(matches!(
        err,
        ConfigError::InvalidField {
            field: "wifi.password",
            ..
        }
    ));
    assert!(!err.to_string().contains("SecretPass"));
    assert!(!format!("{err:?}").contains("SecretPass"));

    let nul_client_id = base_toml().replacen("wirenboard", "wb\\u00001", 1);
    assert!(matches!(
        parse_and_validate(&nul_client_id),
        Err(ConfigError::InvalidField {
            field: "mqtt.client_id",
            ..
        })
    ));

    let nul_user = base_toml().replacen("username = \"\"", "username = \"usr\\u00001\"", 1);
    assert!(matches!(
        parse_and_validate(&nul_user),
        Err(ConfigError::InvalidField {
            field: "mqtt.username",
            ..
        })
    ));

    let nul_mqtt_pw =
        base_toml().replacen("password = \"\"", "password = \"MqttSecret\\u0000pw\"", 1);
    let mqtt_err = parse_and_validate(&nul_mqtt_pw).expect_err("NUL in mqtt.password must fail");
    assert!(matches!(
        mqtt_err,
        ConfigError::InvalidField {
            field: "mqtt.password",
            ..
        }
    ));
    assert!(!mqtt_err.to_string().contains("MqttSecret"));
    assert!(!format!("{mqtt_err:?}").contains("MqttSecret"));
}
