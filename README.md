# ESP32-C6 Weather Station Display

Turn a [Waveshare ESP32-C6-LCD-1.47](https://www.waveshare.com/wiki/ESP32-C6-LCD-1.47) into a 320×172 weather dashboard. The firmware reads indoor and outdoor temperature, humidity, illuminance and UTC time from MQTT over WiFi. It needs no sensors attached to the board.

| Live readings | Waiting for data |
| :---: | :---: |
| ![Live weather dashboard](docs/images/ui-live.png) | ![Dashboard with missing readings](docs/images/ui-placeholders.png) |

The chart tracks two hours of outdoor temperature. The board saves history to flash and uses UTC timestamps to align it after a reboot. The BOOT button controls brightness and the RGB LED even while WiFi reconnects.

## Quick Start

You need a USB data cable, a 2.4 GHz WiFi network and a reachable MQTT broker. Install Rust through `rustup` and run the commands below from the repository root. The [toolchain file](rust-toolchain.toml) selects stable Rust (1.95 or later required) and the ESP32-C6 target.

### 1. Configure the device

Install `espflash` once and copy the [configuration template](config/app_config.toml.example) if you haven't already created a local configuration.

```sh
cargo install espflash --locked
cp -n config/app_config.toml.example config/app_config.toml
```

Edit `config/app_config.toml` with your network, broker, topic paths and [display settings](#configuration). If migrating from ESP-IDF, transfer your settings from `config/app_config.h`. Both files are ignored by Git.

**Keep credentials private.** The build embeds settings in the firmware, so keep the resulting binary private too. Use a trusted network because `mqtt://` sends data and credentials in plaintext.

### 2. Build and flash

Connect the board via USB Serial/JTAG. Choose one of the following methods. Repeat this step after changing the configuration.

**Bash helper** — Builds, flashes and captures 20 seconds of boot logs. Timed capture requires Python 3 with `pyserial` or `uvx`. The helper detects a single macOS serial port automatically. On Linux or with multiple boards, pass the port explicitly.

```sh
# macOS
.claude/skills/flash-device/scripts/flash.sh --monitor 20

# Linux example
.claude/skills/flash-device/scripts/flash.sh --port /dev/ttyACM0 --monitor 20
```

**Direct flash** — Replace the example port with your device path, such as `/dev/cu.usbmodem21201` on macOS, `/dev/ttyACM0` on Linux or `COM3` on Windows. Use the supplied partition table to reserve space for trend history.

```sh
cargo build --release
espflash flash --chip esp32c6 --port /dev/ttyACM0 --baud 460800 --flash-size 8mb --partition-table partitions.csv target/riscv32imac-unknown-none-elf/release/esp-weather-display --monitor
```

Press Ctrl+C to exit the direct monitor.

### 3. Check the display

The first frame shows placeholders at 5% brightness. Readings appear as messages arrive. Check the boot log for `ST7789 initialized` and `MQTT: subscribed`, then [publish test readings](#testing-mqtt-topics) if needed.

## Configuration

The [build script](build.rs) validates the TOML file and rejects unknown fields. All sizes below are in bytes.

| Section | Settings |
| --- | --- |
| `[wifi]` | `ssid` must be 1–32 bytes. Use `password = ""` for an open network, an 8–63 byte passphrase or exactly 64 hexadecimal digits for a raw PSK. |
| `[mqtt]` | Set `broker_uri` to `mqtt://host[:port]` (default port 1883). Leave `username` and `password` empty or omit both for anonymous access. The CONNECT packet must fit in 1024 bytes. |
| `[mqtt]` client ID | Set `client_id` to a 1–41 byte prefix. Each board appends a hyphen and the last three bytes of its station MAC in hexadecimal. |
| `[topics]` | Set all six exact topic paths, each 1–127 bytes. Leading slashes matter. Wildcards `+` and `#` are rejected. |
| `[display]` | Set `timezone_offset_hours` to a fixed UTC offset from −12 to +14. Set `night_mode_start_hour` and `night_mode_end_hour` to local hours from 0 to 23. |

## Button Controls

The BOOT button acts on release.

| Hold time | Action |
| --- | --- |
| Less than 1 second | Cycle brightness through **5% → 10% → 25% → 100% (auto) → 0% → 1% → 5%**. |
| 1 second or longer | Toggle the onboard RGB rainbow animation. It starts off. |

### Automatic Night Mode

Only **100% (auto)** follows the night schedule. It dims directly to 1% at the start hour and returns to 100% at the end hour. Before local time is known, auto uses 100%.

The example uses 22:00 to 08:00. Same-day windows also work. Set both hours equal to disable dimming.

## Data Formats and Staleness

Publish plain text payloads without units. Send both date and time in UTC. The clock advances between messages and applies the configured offset.

| Topic key | Example payload | Display when missing or stale |
| --- | --- | --- |
| `temp_outside`, `temp_inside` | `23.5` (°C) | `--°C` after 5 minutes |
| `humidity` | `57` (%) | `Hum: --%` after 5 minutes |
| `illuminance` | `1234` (lx) | `-- lx` after 5 minutes |
| `system_time` | `12:45` or `12:45:00` | `--:--` after 60 minutes |
| `system_date` | `2026-01-15` | Initially `---, -- ---`. After 25 hours the last displayed date remains visible. |

The chart samples outdoor temperature once per minute. Stale readings leave gaps. An empty chart shows a dashed line.

## Testing MQTT Topics

These Mosquitto commands assume the [example topic paths](config/app_config.toml.example) and an anonymous test broker. Replace the host and paths as needed. Run the subscriber in one terminal and publish from another once the board has subscribed.

```sh
mosquitto_sub -h 192.168.1.100 -t '/devices/#' -v
```

```sh
# Publish sample readings
mosquitto_pub -h 192.168.1.100 -t '/devices/outside-sensor/controls/temperature' -m '23.5'
mosquitto_pub -h 192.168.1.100 -t '/devices/inside-sensor/controls/temperature' -m '22.1'
mosquitto_pub -h 192.168.1.100 -t '/devices/humidity-sensor/controls/humidity' -m '57'
mosquitto_pub -h 192.168.1.100 -t '/devices/light-sensor/controls/illuminance' -m '1234'
mosquitto_pub -h 192.168.1.100 -t '/devices/system_time/controls/current_time' -m '12:45:00'
mosquitto_pub -h 192.168.1.100 -t '/devices/system_time/controls/current_date' -m '2026-01-15'
```

With the example UTC offset of +3, the clock should show `15:45` when it receives `12:45:00`.

## Troubleshooting

| Symptom | What to check |
| --- | --- |
| Flashing fails | Close other serial monitors, reconnect the USB cable and specify the correct port with `--port`. |
| Blank screen | Short-press BOOT to leave 0% brightness. Check the boot log for display initialization or first-frame errors. |
| WiFi keeps reconnecting | Check the 2.4 GHz network and credentials. Retry delays increase from 1 to 2, 5 and then 10 seconds. |
| Readings stay blank | Check the broker URI, authentication and exact topic paths. Compare [test messages](#testing-mqtt-topics) with the [MQTT debug log](docs/development.md#device-verification). |
| RGB LED stays off | Hold BOOT for at least one second, then release it. |

## Hardware

The board has 8 MB of flash and a 1.47-inch ST7789 LCD rotated to landscape. The SD slot shares SPI2 with the LCD and stays unmounted.

### GPIO Pinout

| Function | GPIO | Notes |
|----------|------|-------|
| LCD MOSI | 6 | SPI2 (40 MHz DMA) |
| LCD SCLK | 7 | SPI2 |
| LCD CS | 14 | Active-low |
| LCD DC | 15 | Data/Command |
| LCD RST | 21 | Active-low |
| LCD BL | 22 | 13-bit 5 kHz LEDC PWM |
| RGB LED | 8 | WS2812B (RMT 10 MHz) |
| BOOT Button | 9 | Active-low, internal pull-up |
| SD MISO | 5 | Shared SPI2 bus |
| SD CS | 4 | Held high so inserted SD cards ignore LCD traffic |

## Project Structure

The firmware uses Rust 2024, `no_std`, `esp-hal` and Embassy. See the [development guide](docs/development.md) for host tests, linting, rendering details and common changes.

| Path | Responsibility |
| --- | --- |
| [src](src/) | Board setup, display and input drivers, storage, WiFi and MQTT tasks |
| [weather-core](crates/weather-core/) | Clock, sensor state, controls, layout and trend history |
| [weather-ui](crates/weather-ui/) | Hardware-independent RGB565 renderer and framebuffer tests |
| [weather-config](crates/weather-config/) | TOML validation and build-time Rust code generation |
| [openspec/specs](openspec/specs/) | Behavioral contracts |
| [AGENTS.md](AGENTS.md) | Agent instructions and firmware invariants |

## License

SPDX-License-Identifier: CC0-1.0
