# device-config Specification

## Purpose
Defines the per-device TOML configuration file (`config/app_config.toml`), its tracked template, compile-time validation rules, and secret isolation so each weather station board can be built without committing credentials or editing tracked source files.

## Requirements

### Requirement: Single per-device TOML configuration file
All per-device settings SHALL be read at build time from `config/app_config.toml`, covering `[wifi]` credentials, `[mqtt]` broker URI, optional auth, and client ID prefix, `[topics]` sensor and time/date paths, and `[display]` timezone offset and night-mode hours. A tracked template with placeholder values SHALL be maintained at `config/app_config.toml.example`.

#### Scenario: Private config is never tracked by git
- **WHEN** a user creates `config/app_config.toml` with real WiFi and MQTT credentials
- **THEN** git ignores `config/app_config.toml` and `git status` does not show it as untracked

#### Scenario: Changing config triggers rebuild
- **WHEN** a user edits a value in `config/app_config.toml` and rebuilds the firmware
- **THEN** the build script re-runs automatically and embeds the updated value into the firmware binary

### Requirement: Compile-time configuration validation
The build SHALL fail with a clear diagnostic message if `config/app_config.toml` is missing, contains invalid TOML, omits required fields, or specifies out-of-range values (`wifi.ssid` empty, `mqtt.broker_uri` not a valid `mqtt://host[:port]` URI, `mqtt.client_id` empty, any topic empty, `display.timezone_offset_hours` outside `-12..=14`, or `display.night_mode_start_hour`/`display.night_mode_end_hour` outside `0..=23`).

#### Scenario: Missing configuration file
- **WHEN** `config/app_config.toml` does not exist and a build is started
- **THEN** the build fails and instructs the user to copy `config/app_config.toml.example` to `config/app_config.toml`

#### Scenario: Invalid night-mode hour
- **WHEN** `display.night_mode_start_hour` is set to `25`
- **THEN** the build fails with an error naming the invalid field and allowed range (`0..=23`)

#### Scenario: Optional anonymous MQTT credentials
- **WHEN** `mqtt.username` and `mqtt.password` are omitted or set to empty strings
- **THEN** the build succeeds and configures the firmware for anonymous broker access
