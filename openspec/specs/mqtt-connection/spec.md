# mqtt-connection Specification

## Purpose
Defines how the weather station identifies and authenticates itself to the MQTT broker it reads sensor data from.

## Requirements

### Requirement: Broker authentication from config
The device SHALL send the `mqtt.username` and `mqtt.password` values from `config/app_config.toml` when it connects to the broker. When either value is omitted or an empty string, the device MUST omit that field and not send an empty one.

#### Scenario: Broker requires a login
- **WHEN** `mqtt.username` and `mqtt.password` are set to credentials the broker accepts
- **THEN** the device connects, subscribes to the configured topics, and shows incoming sensor values

#### Scenario: Anonymous broker
- **WHEN** `mqtt.username` and `mqtt.password` are both omitted or empty strings
- **THEN** the device connects without sending a username or password, as it does today

#### Scenario: Wrong credentials
- **WHEN** the broker rejects the configured credentials
- **THEN** the device logs the connection error and keeps retrying, as it does for other connection failures

### Requirement: Unique client ID per board
The device SHALL connect with the client ID `mqtt.client_id` followed by `-` and the last three bytes of its WiFi station MAC in lowercase hex.

#### Scenario: Two boards share a config
- **WHEN** two boards built from the same `config/app_config.toml` connect to one broker
- **THEN** they use different client IDs and neither drops the other's session
