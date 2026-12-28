# Tasks

## 1. Toolchain, Workspace & Compile-Time Config

- [x] 1.1 Install Rust target `riscv32imac-unknown-none-elf` and `espflash` on the host machine and verify `rustup target list --installed` includes `riscv32imac-unknown-none-elf` and `espflash --version` succeeds.
- [x] 1.2 Initialize the two-crate Cargo workspace (`Cargo.toml`, `crates/weather-core/Cargo.toml`, `.cargo/config.toml`, `rust-toolchain.toml`) with compatible `esp-hal`, `esp-rtos`, `esp-radio`, `esp-alloc`, `esp-bootloader-esp-idf`, `esp-println`, `esp-backtrace`, and Embassy dependencies, plus `[profile.dev.package.esp-radio] opt-level = 3`, and verify `cargo check` resolves and compiles a minimal `main.rs` for `riscv32imac-unknown-none-elf`.
- [x] 1.3 Add `config/app_config.toml.example`, update `.gitignore` to ignore `target/`, `config/app_config.toml`, and `config/app_config.h`, and verify `git check-ignore config/app_config.toml config/app_config.h` ignores both files.
- [x] 1.4 Implement `build.rs` to parse and validate `config/app_config.toml` into `$OUT_DIR/app_config.rs` (enforcing non-empty SSID/client ID/topics, valid `mqtt://host[:port]` URI, `timezone_offset_hours` in `-12..=14`, night hours in `0..=23`, optional empty/omitted MQTT username/password as `None`, and `cargo:rerun-if-changed=config/app_config.toml`), and verify compilation succeeds with valid config and fails with clear diagnostics for missing config and invalid values.

## 2. Pure Domain Logic (`crates/weather-core`)

- [x] 2.1 Implement `weather_core::clock` (UTC `YYYY-MM-DD` and `HH:MM[:SS]` parsing, Gregorian civil-date math with leap years, elapsed-second advancement, timezone offset and midnight/month/year rollover, uppercase `DAY, DD MON` formatting, missing-date 24h wrap, and 60 min clock / 25 h date staleness) and verify host unit tests (`cargo test -p weather-core --target aarch64-apple-darwin`) pass for all `clock-display` spec scenarios.
- [x] 2.2 Implement `weather_core::sensors` (topic dispatch, strict finite float parsing rejecting NaN/Inf/empty/trailing garbage, oversized payload guard, per-sensor 5-minute staleness evaluation, and display formatting with placeholders `--°C`, `Hum: --%`, `-- lx`) and verify host unit tests pass for all `sensor-display` spec scenarios.
- [x] 2.3 Implement `weather_core::trend` (120-sample shift buffer in tenths of °C, immediate first-sample capture, `None` gap preservation during missing/stale minutes, and auto-scaled Y range with ≥1.0 °C minimum span and padding) and verify host unit tests cover gaps, min-span padding, and rollover.
- [x] 2.4 Implement `weather_core::backlight` (level cycle `5% → 10% → 25% → 100% (auto) → 0% → 1% → 5%`, exact 13-bit LEDC duty math matching `1% = 81/8191` and `0% = 0`, night-mode window crossing midnight / within one day / disabled when `start == end` / unknown hour = 100%, and immediate night-level application when entering Auto) and verify host unit tests pass for all `backlight-control` spec scenarios.
- [x] 2.5 Implement `weather_core::mqtt` helpers (`mqtt://host[:port]` URI parsing with default port 1883 and `{client_id}-{mac3_hex_lower}` client ID formatting) and verify host unit tests pass for IP literals, hostnames, custom ports, invalid URIs, and MAC formatting.

## 3. Hardware Drivers: Display, Backlight, RGB LED & Button

- [x] 3.1 Implement ST7789 display initialization (`src/display/st7789.rs`) using `mipidsi` over SPI2 DMA (holding `SD_CS` GPIO 4 high; `SCLK=7`, `MOSI=6`, `MISO=5`, `CS=14`, `DC=15`, `RST=21`; Waveshare gamma/power init sequence, color inversion, BGR order, 320×172 landscape rotation, 34 px GRAM offset) and verify orientation, colors, and edge alignment on hardware with a border/corner test frame.
- [x] 3.2 Implement 13-bit 5 kHz LEDC PWM backlight driver on GPIO 22 (`src/display/backlight.rs`) initialized at duty `0` (off) and switched to boot level `5%` only after the first frame flush completes; verify zero GRAM garbage flash on boot and accurate dimming at `0%`, `1%`, `5%`, `10%`, `25%`, and `100%` on hardware.
- [x] 3.3 Implement `rgb_task` (`src/led/rgb.rs`) driving the GPIO 8 WS2812 LED via RMT `esp-hal-smartled` (off at boot, 0% CPU wait when disabled, 192-step 20 ms rainbow R→G→B→R animation when enabled, immediate stop on disable) and verify off-at-boot and toggle behavior on hardware.
- [x] 3.4 Implement `button_task` (`src/input/button.rs`) on GPIO 9 (internal pull-up, async edge wait + 50 ms settle debounce, `< 1000 ms` sends `UiCommand::CycleBacklight`, `>= 1000 ms` toggles RGB signal) spawned before WiFi init, and verify short and long presses respond immediately after the first frame even with WiFi AP unreachable.

## 4. Weather Station UI & Race-Free UI Task

- [x] 4.1 Implement the dirty-region offscreen RGB565 scratch-buffer renderer (`src/display/ui.rs`) using `embedded-graphics` and `u8g2-fonts` (`_tf` proportional fonts with `°` U+00B0 support) for time (white), date (cyan), outside temp (gold), inside temp (orange), humidity (white), illuminance (white), and the 175×46 gold outside-temperature trend line with 4×4 indicator dots and stale gaps; verify zero flicker, zero text clipping/overlap on worst-case strings (`-25.5°C`, `WED, 28 SEP`, `Hum: 100%`, `99999 lx`), and unchanged regions skip SPI flushes.
- [x] 4.2 Implement `ui_task` (`src/display/task.rs`) owning the display, backlight controller, LEDC channel, and trend buffer in a single Embassy task using `select(1s_ticker, ui_cmd_channel)` so button backlight commands and 1 Hz night-mode updates are serialized; verify pressing the button during a 1 Hz night-mode update never reverts the user's chosen level.

## 5. WiFi & MQTT Networking

- [x] 5.1 Implement `wifi_task` and `net_task` (`src/net/wifi.rs`) with `esp-radio` STA (WPA2-PSK, STA MAC address extraction, infinite reconnect loop with `1s → 2s → 5s → 10s` backoff) and `embassy-net` DHCPv4/TCP/DNS; verify board acquires IPv4 address and automatically reconnects after AP drop/reboot.
- [x] 5.2 Implement `mqtt_task` (`src/net/mqtt.rs`) using `mountain-mqtt` over `embassy-net` `TcpSocket` (IPv4 literal or DNS resolution, unique MAC-suffixed client ID, optional auth omitting empty username/password, 30 s keepalive, 10 s timeout, 5 s auto-reconnect, QoS 0 subscribe to all 6 topics, updating shared `SensorState` via `weather_core::sensors`); verify live MQTT data updates the screen, anonymous and authenticated brokers both connect, wrong credentials log errors and retry, and broker restarts recover automatically.

## 6. Tooling, Cutover Cleanup & Documentation

- [x] 6.1 Update `.claude/skills/flash-device/scripts/flash.sh` and `.claude/skills/flash-device/SKILL.md` to run `cargo build --release`, flash with `espflash` (8 MB flash, 460800 baud), and preserve `--port` and non-interactive `--monitor [SECONDS]` log capture; verify `flash.sh --monitor 20` builds, flashes, and captures boot logs on the connected board.
- [x] 6.2 Remove legacy C / ESP-IDF files (`CMakeLists.txt`, `main/`, `config/app_config.h.example`, `sdkconfig.defaults`, `partitions.csv`, `dependencies.lock`, `.clangd`, and ESP-IDF-only `.devcontainer/` files), and verify `cargo build --release` and `cargo test -p weather-core --target aarch64-apple-darwin` pass with zero compiler warnings and `git status` exposes no private config files.
- [x] 6.3 Update `AGENTS.md` and `README.md` to document the Rust `no_std` architecture, crate layout, `config/app_config.toml` setup, native Cargo/`espflash` build and flash commands, and `weather-core` host test command, and verify every documented command runs cleanly as written.

## 7. End-to-End Hardware Verification

- [x] 7.1 Verify full spec parity on the Waveshare ESP32-C6-LCD-1.47 hardware: boot shows placeholders at 5% without GRAM flash; button cycles all 6 backlight levels and toggles RGB on ≥1 s hold before WiFi connects; night-mode auto dims straight to 1% inside window without 100% flash; MQTT updates all 6 fields and trend line; stale sensor reverts to placeholder after 5 min with a trend gap; clock counts between messages and rolls over across timezone offset; free heap remains stable after WiFi + MQTT steady state.

## Workflow follow-up

- Archive the `migrate-to-rust` OpenSpec change after hardware verification and review are complete (`openspec archive`).
- Verify `openspec list --specs` and main specs reflect the updated `device-config`, `mqtt-connection`, `clock-display`, and `backlight-control` specifications.
