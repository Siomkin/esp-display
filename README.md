# ESP32-C6 Weather Station Display

A pure Rust (`no_std`, Rust 2024 edition) weather station firmware for the Waveshare ESP32-C6-LCD-1.47 board, using `esp-hal`, Embassy async tasks, `mipidsi` + `embedded-graphics`, WiFi, and MQTT to display real-time sensor readings and a 2-hour temperature trend.

<p align="center">
  <img src="docs/images/ui-live.png" alt="ESP32-C6 Weather Station Display — Live View (320×172)" width="480">
</p>

## Features

- **Pure Rust `no_std` Firmware (Edition 2024)**: Native builds with Cargo and `espflash` (no ESP-IDF or Docker required), with host-runnable unit, layout, and framebuffer tests for all clock, sensor, trend, backlight, config, and MQTT logic.
- **WiFi Connectivity**: 2.4 GHz WiFi STA via `esp-radio` + `embassy-net` DHCPv4/DNS with infinite exponential-backoff auto-reconnect (`1s → 2s → 5s → 10s`).
- **MQTT Integration**: Subscribes to temperature, humidity, illuminance, and UTC date/time topics with per-board MAC-suffixed client ID, optional broker auth, and auto-reconnect.
- **Flicker-Free Display UI**: Dirty-region offscreen RGB565 renderer showing:
  - Current local time (`HH:MM`) and uppercase date (`DAY, DD MON`) derived from UTC MQTT topics with configurable timezone offset
  - Outside and inside temperature (`°C`)
  - Full-width 2-hour outside-temperature trend chart (`300×44`, 1 sample/minute, preserving gaps when readings go stale, with subtle dashed midline while empty)
  - Relative humidity (`%`) and illuminance (`lx`)
- **Flash-Persisted Trend History**: Wear-leveled 256 KB NOR-flash `trend` partition (`0x007C_0000..0x0080_0000`, 1024 CRC-32 records across 64 sectors, reserved in `partitions.csv`) survives reboots and power cycles, automatically aligning elapsed offline gaps via UTC timestamps.
- **Button Controls**:
  - Short press (`< 1 s`): Cycle backlight brightness (`5% → 10% → 25% → 100% auto → 0% → 1% → 5%`)
  - Long press (`≥ 1 s`): Toggle onboard WS2812 RGB rainbow LED on/off
- **Automatic Night Mode**: Dims the `100%` (auto) backlight level to `1%` during the configured local-time night window (default `22:00–08:00`) without flashing `100%` first.

## Hardware

- **Board**: Waveshare ESP32-C6-LCD-1.47 (ESP32-C6FH8 RISC-V RV32IMAC, 8 MB flash)
- **Display**: 1.47" ST7789 LCD (172×320 native, rotated to 320×172 landscape)
- **RGB LED**: WS2812 on GPIO 8
- **Button**: BOOT button on GPIO 9
- **SD Card**: Slot present, unmounted (SPI2 bus shared with LCD; `SD_CS` held high)
- **Documentation**: [Waveshare Wiki](https://www.waveshare.com/wiki/ESP32-C6-LCD-1.47)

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

## Quick Start

### Prerequisites

- Rust stable toolchain (`rustup`, Rust 2024 edition, MSRV 1.95+; `rust-toolchain.toml` installs the `riscv32imac-unknown-none-elf` target automatically)
- `espflash`:
  ```bash
  cargo install espflash --locked
  ```
- USB cable connected to the board's native USB Serial/JTAG port
- 2.4 GHz WiFi network and reachable MQTT broker

### 1. Configure the Device

All per-device settings live in one gitignored TOML file (`config/app_config.toml`), validated at compile time by `build.rs`:

```bash
cp config/app_config.toml.example config/app_config.toml
```

Edit `config/app_config.toml` with your WiFi credentials, MQTT broker URI (`mqtt://host[:port]`), optional MQTT username/password (leave empty or omit for anonymous brokers), client ID prefix, topic paths, timezone offset (`-12..=14`), and night-mode hours (`0..=23`).

> **Migrating from the previous C/ESP-IDF firmware?** Copy your values from your local `config/app_config.h` into `config/app_config.toml`. Both files remain in `.gitignore` so credentials are never accidentally staged.

### 2. Run Host Tests & Build

```bash
# Run host unit & integration tests (macOS Apple Silicon; adjust --target on x86_64/Linux)
cargo test --workspace --exclude esp-weather-display --target aarch64-apple-darwin

# Lint the firmware and host-testable workspace crates
cargo clippy -- -D warnings
cargo clippy --workspace --exclude esp-weather-display --target aarch64-apple-darwin --all-targets -- -D warnings

# Build the release firmware for ESP32-C6
cargo build --release
```

### 3. Flash and Monitor

This board uses the ESP32-C6 **native USB Serial/JTAG** interface (`/dev/cu.usbmodem*` on macOS, `/dev/ttyACM*` on Linux, `COM*` on Windows).

**Option A: Helper script (build + flash + timed serial log capture)**
```bash
.claude/skills/flash-device/scripts/flash.sh --monitor 20
```

Specify a port explicitly if multiple boards are connected:
```bash
.claude/skills/flash-device/scripts/flash.sh --port /dev/cu.usbmodem21201 --monitor 20
```

**Option B: `espflash` directly**
```bash
cargo build --release
espflash flash --chip esp32c6 --port /dev/cu.usbmodem21201 --baud 460800 --flash-size 8mb \
  --partition-table partitions.csv \
  target/riscv32imac-unknown-none-elf/release/esp-weather-display --monitor
```

Exit `espflash` monitor with `Ctrl+C`.

## Configuration

```
config/
├── app_config.toml.example   # Tracked template with placeholders
└── app_config.toml           # Your private per-device config (gitignored)
```

`build.rs` watches `config/app_config.toml` and fails fast with a clear error if:
- `config/app_config.toml` is missing (points to `config/app_config.toml.example`)
- TOML syntax is invalid or unknown fields are present
- `wifi.ssid` (1–32 B), `wifi.password` (0–64 B), `mqtt.client_id` (1–41 B), or any `topics.*` (1–127 B) violates length bounds
- `mqtt.broker_uri` is not a valid `mqtt://host[:port]` URI (port `1..=65535`, default `1883`)
- `display.timezone_offset_hours` is outside `-12..=14`
- `display.night_mode_start_hour` or `display.night_mode_end_hour` is outside `0..=23`

Setting `mqtt.username` and `mqtt.password` to `""` (or omitting them) configures anonymous MQTT connections without sending empty credential fields.

## Button Controls

### BOOT Button (GPIO 9)

Buttons respond immediately after the first frame is shown, regardless of WiFi or MQTT status.

#### Short Press (`< 1 second`)
Cycles through backlight brightness levels:
1. **5%** (default on boot, duty `409/8191`)
2. **10%** (fixed)
3. **25%** (fixed)
4. **100%** (auto night mode)
5. **0%** (off, duty `0/8191`)
6. **1%** (very dim, duty `81/8191`)
7. Wraps back to **5%**

#### Long Press (`≥ 1 second`)
Toggles the onboard WS2812 RGB rainbow animation on or off (off by default at boot).

### Automatic Night Mode

When set to **100% (auto)**:
- Inside `[night_mode_start_hour:00, night_mode_end_hour:00)` local time: dims to **1%**
- Outside the window (or before local time is known): **100%**
- Entering auto during night mode applies **1%** immediately without flashing **100%**
- Windows work both crossing midnight (e.g. `22` to `8`) and within a single day (e.g. `1` to `6`); equal start and end hours disable night mode
- All other levels (`0%`, `1%`, `5%`, `10%`, `25%`) ignore night mode

## Display Design & Layout

The 320×172 landscape UI uses a 2-tier typographic hierarchy (`u8g2_font_logisoso38_tf` on the primary row, `u8g2_font_logisoso24_tf` on secondary rows) with shared per-row baselines and optical edge alignment (`x = 10` left, `x = 309` right). All 7 non-overlapping dirty regions flush independently through a single 16 KB RGB565 offscreen scratch buffer, with the full-width `300×44` trend chart rendered in two seamless `150×44` strips.

| Live View | Placeholders & Stale |
| :---: | :---: |
| ![Live View](docs/images/ui-live.png) | ![Placeholders & Stale](docs/images/ui-placeholders.png) |

| Dirty Region Spec |
| :---: |
| ![Dirty Region Spec](docs/images/ui-dirty-regions.png) |

### Data Formats & Staleness

| Element | Color | Format | Placeholder | Stale After |
|---------|-------|--------|-------------|-------------|
| Time | White | `HH:MM` (local) | `--:--` | 60 min (counts in between) |
| Date | Ice-Cyan `(140, 238, 255)` | `DAY, DD MON` | `---, -- ---` | 25 h (preserves prior text) |
| Outside Temp | Gold `(255, 215, 0)` | `%.1f°C` | `--°C` | 5 min |
| Inside Temp | Orange `(255, 165, 0)` | `%.1f°C` | `--°C` | 5 min |
| Humidity | White | `Hum: %.0f%` | `Hum: --%` | 5 min |
| Illuminance | White | `%.0f lx` | `-- lx` | 5 min |
| Trend Chart | Gold `(255, 215, 0)` | 120 × 1-min samples (flash-persisted) | Dashed `#262626` midline / gaps | 5 min (via outside temp) |

## Project Structure

```
Cargo.toml                  # Four-crate Cargo workspace (Rust 2024, resolver v3)
rust-toolchain.toml         # Stable toolchain + riscv32imac-unknown-none-elf target
partitions.csv              # Explicit 8 MB partition table reserving 256 KB `trend` data partition
.cargo/config.toml          # RISC-V target, linkall.x, espflash runner with partitions.csv
build.rs                    # Thin wrapper invoking weather-config on config/app_config.toml
docs/images/                # Display UI reference designs (live, placeholders, dirty-region spec)
config/
└── app_config.toml.example # Per-device configuration template
crates/weather-core/        # Pure no_std host-testable domain logic
├── src/
│   ├── backlight.rs        # Level cycle, 13-bit PWM duty math, night-mode logic
│   ├── button.rs           # Debounced short/long press duration state machine
│   ├── clock.rs            # UTC parsing, Gregorian calendar math, counting, rollover, utc_minute
│   ├── dashboard.rs        # Unified 1 Hz dashboard state machine (clock, night mode, trend, flash restore)
│   ├── layout.rs           # Canonical 320×172 display bounds, 7 dirty regions, 2×150px trend strips, anchors
│   ├── mqtt.rs             # URI/DNS parser, MAC-suffixed client ID formatter, CONNECT packet budget
│   ├── mqtt_session.rs     # Outbound-only MQTT 5.0 keepalive & bounded ACK deadline policy
│   ├── rgb.rs              # 192-step rainbow color wheel & animation cadence
│   ├── sensors.rs          # Topic dispatch, strict float validation, staleness, formatting
│   ├── text.rs             # Stack-allocated UTF-8 string helper
│   ├── trend.rs            # 120-sample shift ring buffer, drift-free cadence, outage suppression, UTC gap reconcile, Y range, projection
│   ├── trend_store.rs      # 256 KB wear-leveled CRC-32 flash ring store with safe torn-write recovery
│   └── wifi.rs             # WiFi station reconnect backoff schedule
└── tests/
    ├── partition_table.rs  # Verifies partitions.csv reserves trend partition without overlap
    ├── spec_parity.rs      # Cross-module OpenSpec parity tests
    └── ui_layout.rs        # Production u8g2-fonts glyph-bounds & zero-clipping tests
crates/weather-ui/          # Hardware-independent no_std dirty-region RGB565 renderer
├── src/lib.rs              # RegionBlitter, WeatherUi, optical edge alignment, transactional cache
└── tests/renderer.rs       # 320×172 framebuffer tests (flush counts, SPI retries, optical margins, trend seam)
crates/weather-config/      # Compile-time TOML parser, validator, and Rust codegen
├── src/lib.rs              # Reuses weather-core URI, CONNECT budget & length/range validation
└── tests/config_validation.rs
src/                        # ESP32-C6 firmware
├── main.rs                 # Boot sequence & Embassy task spawning
├── config.rs               # Generated compile-time config constants
├── state.rs                # Inter-task mutex, command channel, RGB toggle & trend save signals
├── display/                # ST7789 SPI2 DMA, 13-bit LEDC backlight, weather-ui adapter, ui_task
├── input/                  # Debounced GPIO 9 BOOT button task
├── led/                    # GPIO 8 WS2812 RMT rainbow animation task
├── storage/                # Dedicated 256 KB NOR-flash trend persistence & async storage_task
└── net/                    # esp-radio WiFi STA, embassy-net stack, modular mountain-mqtt client
```

## Testing MQTT Topics

Verify broker publishing independently with `mosquitto_sub` / `mosquitto_pub`:

```bash
# Subscribe to all topics
mosquitto_sub -h 192.168.1.100 -t '#' -v

# Publish sample readings
mosquitto_pub -h 192.168.1.100 -t '/devices/outside-sensor/controls/temperature' -m '23.5'
mosquitto_pub -h 192.168.1.100 -t '/devices/inside-sensor/controls/temperature' -m '22.1'
mosquitto_pub -h 192.168.1.100 -t '/devices/humidity-sensor/controls/humidity' -m '57'
mosquitto_pub -h 192.168.1.100 -t '/devices/light-sensor/controls/illuminance' -m '1234'
mosquitto_pub -h 192.168.1.100 -t '/devices/system_time/controls/current_time' -m '12:45:00'
mosquitto_pub -h 192.168.1.100 -t '/devices/system_time/controls/current_date' -m '2026-01-15'
```

## Troubleshooting

- **Build fails with missing config**: Run `cp config/app_config.toml.example config/app_config.toml` and fill in your settings.
- **WiFi won't connect**: Confirm 2.4 GHz network, check `[wifi]` in `config/app_config.toml`, and inspect serial logs (`WiFi:` lines). Reconnect retries forever (`1s → 2s → 5s → 10s`).
- **MQTT shows `--` placeholders**: Verify `[mqtt]` broker URI/auth and `[topics]` paths in `config/app_config.toml`. Rebuild with `ESP_LOG=info,esp_weather_display::net::mqtt=debug cargo build --release` to inspect raw received payloads.
- **Display blank**: Short-press the BOOT button to cycle out of `0%` brightness and check boot logs for `ST7789 initialized`.
- **RGB LED won't turn on**: Long-press (`≥ 1 s`) the BOOT button to toggle it.
- **`espflash` cannot connect to port**: Ensure no other monitor holds `/dev/cu.usbmodem*` (`lsof /dev/cu.usbmodem*`), unplug/replug USB, and pass `--port /dev/cu.usbmodemXXXX` explicitly.

## Security Notes

- `config/app_config.toml` (and legacy `config/app_config.h`) are in `.gitignore` — **never commit credentials**.
- Each board appends the last 3 bytes of its WiFi station MAC (`{client_id}-{mac3}`) so multiple boards can share one config without kicking each other off the broker.

## License

SPDX-License-Identifier: CC0-1.0

---

**For AI assistants**: See [`AGENTS.md`](AGENTS.md) for concise architecture and development context.
