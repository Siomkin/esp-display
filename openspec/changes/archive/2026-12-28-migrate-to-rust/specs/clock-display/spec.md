# Spec Delta

## MODIFIED Requirements

### Requirement: Local time from MQTT UTC time
The clock SHALL show `HH:MM` local time, where local time is the MQTT UTC time plus `display.timezone_offset_hours` from `config/app_config.toml`. The date SHALL show `DAY, DD MON` in upper case for that local time.

#### Scenario: Offset crosses midnight
- **WHEN** the offset is 3, the MQTT date is 2026-09-25 and the MQTT time is 22:30
- **THEN** the clock shows `01:30` and the date shows `SAT, 26 SEP`
