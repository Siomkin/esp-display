# Design

## Context

See `proposal.md` for motivation and scope.

Current hardware and behavioral constraints that shape this design:
- **Board**: Waveshare ESP32-C6-LCD-1.47 (ESP32-C6FH8 RISC-V RV32IMAC @ 160 MHz, 512 KB SRAM, 8 MB embedded flash, no PSRAM).
- **Fixed GPIO Pinout**:
  - SPI2 LCD + shared SD bus: `MOSI=6`, `SCLK=7`, `MISO=5`, `SD_CS=4` (must be held high so an inserted SD card ignores LCD SPI traffic), `LCD_CS=14`, `LCD_DC=15`, `LCD_RST=21`.
  - Backlight PWM: `GPIO 22` (13-bit LEDC at 5 kHz; `1% = 81/8191`, `0% = 0`).
  - WS2812 RGB LED: `GPIO 8` (RMT 10 MHz, 1 LED, off by default).
  - BOOT button: `GPIO 9` (active-low with internal pull-up).
- **Display**: 172×320 native ST7789 panel inside 240×320 GRAM (`34 px` offset), used in 320×172 landscape mode with BGR color order, color inversion enabled, and Waveshare gamma/power init commands.
- **Behavioral Contracts**: All existing specs in `openspec/specs/` (`backlight-control`, `button-controls`, `clock-display`, `mqtt-connection`, `sensor-display`) plus the new `device-config` spec must be satisfied without regression.
- **Host Toolchain**: Local machine runs upstream Rust (`rustc 1.101.0`); `riscv32imac-unknown-none-elf` target and `espflash` will be installed during migration.

## Goals / Non-Goals

**Goals:**
- Achieve 100% behavioral parity with the C firmware across all five existing OpenSpec specifications plus the new `device-config` specification.
- Separate pure domain logic (clock/calendar math, sensor parsing & staleness, trend ring buffer & Y-scaling, backlight/night-mode state machine, URI/config parsing) into a host-testable `no_std` crate (`weather-core`) so every spec scenario can be unit-tested via `cargo test` on macOS without hardware.
- Eliminate the button-vs-UI backlight race condition structurally through single-task ownership of the display and backlight peripherals.
- Provide flicker-free, low-RAM display updates without allocating a 110 KB full-screen framebuffer.
- Keep `flash.sh` CLI flags (`--port`, `--monitor [SECONDS]`) compatible with existing developer and agent workflows.

**Non-Goals:**
- Adding new user-facing features (OTA, web config portal, touch input, MQTT TLS/`mqtts://`, BLE/Zigbee, SD card mounting, deep sleep).
- Maintaining dual C and Rust builds in the repository after cutover (git history preserves the C firmware).
- Pixel-for-pixel LVGL font reproduction; visually equivalent crisp proportional fonts supporting `°` (U+00B0) and fitting the 320×172 layout without clipping or overlap are sufficient.

## Decisions

### 1. Runtime Stack: `esp-hal` + `esp-rtos` + `embassy` + `esp-radio` (`no_std`)
- **Choice**: Use Espressif's pure-Rust `no_std` stack (`esp-hal` 1.3.x, `esp-rtos` 0.5.x, `esp-radio`, `esp-alloc`, `esp-bootloader-esp-idf`, `esp-println`, `esp-backtrace`) with Embassy (`embassy-executor`, `embassy-time`, `embassy-sync`, `embassy-net`).
- **Rationale**: ESP32-C6 is RISC-V (`riscv32imac-unknown-none-elf`), supported directly by upstream `rustup`. This removes ESP-IDF, CMake, and Docker completely and yields fast native macOS builds.
- **Alternative Considered**: `esp-idf-svc` (`std` on ESP-IDF). Rejected because it still wraps ESP-IDF/CMake, lags behind ESP-IDF 6.1, and still requires FFI or a C shim for LVGL.
- **Crate Version Alignment**: Pin a mutually compatible `esp-*` release set in `Cargo.toml` (matching `esp-hal 1.3.x` / `esp-rtos 0.5.x` / `esp-radio` compatible release) and enable `[profile.dev.package.esp-radio] opt-level = 3` so WiFi timing works reliably in all profiles.

### 2. Two-Crate Cargo Workspace (`weather-core` + root firmware crate)
- **Choice**: Organize the repository as a Cargo workspace with:
  - `crates/weather-core`: `#![no_std]` library crate with zero `esp-hal` dependencies containing `clock`, `sensors`, `trend`, `backlight`, and `uri` modules.
  - Root package (`src/`): `no_std` ESP32-C6 firmware binary (`main.rs`, `config.rs`, `display/`, `input/`, `led/`, `net/`).
- **Rationale**: `.cargo/config.toml` sets `build.target = "riscv32imac-unknown-none-elf"` for seamless firmware builds, which prevents running `cargo test` on the firmware crate on macOS. Splitting pure logic into `weather-core` lets `cargo test -p weather-core --target <host>` verify every spec scenario (timezone rollover, leap years, staleness, trend gaps & Y-scaling, backlight cycle & night window, MQTT float/empty/malformed validation) in under a second.
- **Alternative Considered**: Single crate with `#[cfg(test)]` feature gating. Rejected because `esp-hal` linker scripts (`linkall.x`) and `#[esp_rtos::main]` conflict with host test harnesses.

### 3. Compile-Time TOML Configuration (`config/app_config.toml` + `build.rs`)
- **Choice**: Parse and validate `config/app_config.toml` in `build.rs` (using `toml` + `serde` as `[build-dependencies]`) and generate `$OUT_DIR/app_config.rs` with typed constants:
  ```toml
  [wifi]
  ssid = "YourWiFiSSID"
  password = "YourPassword"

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
  ```
- **Validation**: `build.rs` emits `cargo:rerun-if-changed=config/app_config.toml` and fails the build with an actionable message if the file is missing (pointing to `config/app_config.toml.example`), has invalid TOML, empty required strings, malformed `mqtt://host[:port]` URI, `timezone_offset_hours` outside `-12..=14`, or night-mode hours outside `0..=23`. Empty or omitted `mqtt.username`/`mqtt.password` emit `None: Option<&str>` so the MQTT client omits the field cleanly.
- **Alternative Considered**: Keeping `config/app_config.h` and parsing `#define`s in `build.rs`. Rejected per user preference for idiomatic TOML and clean cutover from C headers.

### 4. Concurrency Model & Race-Free Task Boundaries
All hardware tasks run cooperatively on the Embassy executor (with `esp-rtos` driving preemptive `esp-radio` internals):

```
  [button_task (GPIO 9)] ──UiCommand::CycleBacklight──▶ [ui_task] ──▶ ST7789 SPI + LEDC PWM
         │                                                  ▲
         └──RgbCommand::Toggle──▶ [rgb_task (GPIO 8 RMT)]   │ reads snapshot (1 Hz)
                                                            │
  [wifi_task (esp-radio)] ─▶ [net_task (embassy-net)] ─▶ [mqtt_task] ──writes──▶ Mutex<SensorState>
```

- **Boot Sequence (preserving first-frame & button availability)**:
  1. Init `esp-hal`, `esp-alloc` (72 KB heap), `esp-rtos`, and USB-Serial/JTAG logger (`esp-println` + `log`).
  2. Init RMT WS2812 (GPIO 8) and clear pixel to `(0, 0, 0)`.
  3. Hold `SD_CS` (GPIO 4) high; init SPI2 (40 MHz, DMA) and ST7789 panel; init LEDC 13-bit 5 kHz PWM on GPIO 22 at duty `0` (off).
  4. Render and flush the initial placeholder screen completely to the ST7789, THEN enable backlight at boot level 5% (`duty = 409 / 8191`).
  5. Spawn `button_task`, `rgb_task`, and `ui_task` immediately so the BOOT button works within milliseconds of the first frame even if WiFi AP is unreachable.
  6. Spawn `wifi_task`, `net_task`, and `mqtt_task` in the background (non-blocking).
- **Eliminating the Backlight Race**: `ui_task` exclusively owns `BacklightController`, `LedcChannel`, `St7789Display`, and `TrendBuffer`. It awaits `select(one_second_ticker.next(), ui_cmd_channel.receive())`. Because button presses and 1-second night-mode checks run sequentially in the same task, a background UI update can never overwrite a button-selected brightness level.
- **Button Debouncing**: `button_task` awaits `input.wait_for_any_edge()`, sleeps 50 ms (`Timer::after_millis(50)`), reads the settled pin level, and compares against `last_stable_pressed`. On release, measures elapsed `Instant::now() - press_start`: `< 1000 ms` sends `UiCommand::CycleBacklight`; `>= 1000 ms` toggles `RGB_SIGNAL`. This reproduces the exact settled-level state machine from `main/button_handler.c`.
- **RGB Animation**: `rgb_task` clears LED to `(0, 0, 0)` and awaits `RGB_SIGNAL.wait()` while disabled (0% CPU). While enabled, runs the 192-step rainbow R→G→B→R loop at 20 ms per frame, checking `select(Timer::after_millis(20), RGB_SIGNAL.wait())` so long-press disable responds immediately.

### 5. Display Driver, Dirty-Region Rendering & Fonts
- **ST7789 Driver**: Use `mipidsi` (`0.10.x`) over SPI2 DMA (`embedded-hal-bus::spi::ExclusiveDevice` + `mipidsi::interface::SpiInterface`) with a custom Waveshare ST7789 init extension (or post-init vendor commands for `0xB2`, `0xB7`, `0xBB`, `0xC0`, `0xC2`, `0xC3`, `0xC4`, `0xC6`, `0xD0`, `0xE0`, `0xE1`, color inversion, BGR order, 320×172 landscape orientation, and 34 px GRAM offset).
- **Partial Offscreen Framebuffer (Flicker-Free, Low RAM)**:
  - Divide the 320×172 screen into 7 non-overlapping rectangles matching the existing layout:
    - `TIME` (top-left, white, ~48 px tall)
    - `DATE` (below time, cyan `(0, 200, 255)`, ~20 px tall)
    - `TEMP_OUT` (top-right, gold `(255, 215, 0)`, ~48 px tall)
    - `TEMP_IN` (below outside temp, orange `(255, 165, 0)`, ~28 px tall)
    - `TREND` (`x=10, y=88, w=175, h=46`, gold line + 4×4 px dots, gaps for `None` samples)
    - `HUMIDITY` (bottom-left, white, ~20 px tall)
    - `ILLUMINANCE` (bottom-right, white, ~32 px tall)
  - Maintain a single reusable offscreen RGB565 scratch buffer sized to the largest region (~180×52×2 ≈ 18.7 KB).
  - Track the last rendered text for each of the 6 label regions and a revision counter for `TrendBuffer`. On each 1 Hz tick, clear only changed regions in the scratch buffer, draw text/primitives into it, and push that single rectangle via `display.fill_contiguous(...)` over SPI DMA. Unchanged regions trigger zero SPI traffic.
- **Fonts**: Use `u8g2-fonts` (`0.9.x`) proportional sans-serif `_tf` fonts (which include U+00B0 `°` in the glyph set), picking sizes matching the 4-tier visual hierarchy (~42–48 px for time & outside temp, ~32 px for illuminance, ~24–28 px for inside temp, ~18–20 px for date & humidity). Verify bounding boxes against worst-case strings (`-25.5°C`, `12:45`, `WED, 28 SEP`, `Hum: 100%`, `99999 lx`) in `weather-core` layout tests or on hardware.
- **Alternative Considered**: Full 320×172 RGB565 framebuffer (110 KB RAM) or direct draw-to-SPI without offscreen buffer. Full framebuffer wastes >20% of total SRAM needed by WiFi/TCP; direct draw causes visible clear-then-draw flicker on every text change.

### 6. Pure-Rust Calendar & Clock Math (`weather-core::clock`)
- **Choice**: Implement civil date ↔ days-since-epoch conversion using Howard Hinnant's branchless Gregorian algorithm (~30 lines of integer arithmetic in `no_std`, no `libc` or `chrono` needed).
- **Rationale**: Zero external date-crate overhead, guaranteed leap-year and month/year/midnight rollover accuracy, and straightforward to unit-test exhaustively (e.g., `2026-09-25 22:30 + 3h -> SAT, 26 SEP 01:30`, Feb 28/29 leap years, Dec 31 → Jan 1, negative timezone offsets, and missing-date 24h wrap).

### 7. Networking & MQTT Client (`esp-radio` + `embassy-net` + `mountain-mqtt`)
- **WiFi Reconnect**: `wifi_task` configures `esp-radio` STA with `WIFI_SSID` / `WIFI_PASSWORD` (WPA2-PSK) and runs an infinite connect/monitor loop with backoff `1s → 2s → 5s → 10s` (capped at 10s), resetting retry count to 0 once an IPv4 address is acquired.
- **Client ID**: Read the 6-byte WiFi STA MAC from `esp-radio` / `esp-hal::efuse`, format `{mqtt.client_id}-{mac[3]:02x}{mac[4]:02x}{mac[5]:02x}` into a `heapless::String<48>`.
- **MQTT Client**: Use `mountain-mqtt` (`0.2.x`, `embedded-io-async`) over `embassy_net::tcp::TcpSocket`:
  - Resolve `mqtt.broker_uri` host: parse IPv4 literal directly; otherwise query `embassy_net::dns::DnsSocket`.
  - Connect with `keep_alive = 30s`, `clean_session = true`, unique client ID, and `Option<&str>` username/password (empty strings already normalized to `None` by `build.rs`).
  - Subscribe (QoS 0) to all 6 configured topics upon connect.
  - Dispatch incoming publishes through `weather-core::sensors`: drop empty or oversized (>127 B topic / >63 B payload) payloads, reject non-finite or malformed floats, update `SensorState` with `embassy_time::Instant::now()` under a brief critical-section mutex.
  - On TCP/MQTT error, disconnect, or WiFi link drop, log warning, close socket, wait 5 s, and reconnect.
- **Alternative Considered**: `rust-mqtt 0.6`. Kept as a documented drop-in fallback behind `src/net/mqtt.rs` if any compatibility issue appears against the user's Mosquitto/Wiren Board broker.

### 8. Flashing & Serial Monitoring Tooling
- Replace Docker + `idf.py` + `uvx esptool` in `.claude/skills/flash-device/scripts/flash.sh` with:
  1. `cargo build --release` (native on macOS; fast incremental rebuilds).
  2. `espflash flash --port "$PORT" --baud 460800 --flash-size 8mb target/riscv32imac-unknown-none-elf/release/esp-weather-display`.
  3. Keep the existing non-interactive `--monitor [SECONDS]` timed serial capture (either via `espflash monitor` or the existing pyserial snippet so agents never hang on an interactive monitor).
- Update `.gitignore` to ignore `target/` and `config/app_config.toml` (and keep `config/app_config.h` ignored temporarily or remove once users migrate — keeping both ignored in `.gitignore` prevents accidental secret commits during transition!).

## Risks / Trade-offs

- **[`esp-radio` / `esp-hal` crate version compatibility]** → `esp-hal 1.3.x`, `esp-rtos 0.5.x`, and `esp-radio` (`0.18` vs `1.0.0-rc.0`) evolve quickly and require matching `esp-hal` feature flags (`unstable`, `esp32c6`). **Mitigation**: Verify exact resolving versions with `cargo check` in Task 1 before writing application modules, and commit `Cargo.lock` so builds stay reproducible.
- **[ST7789 rotation / 34 px offset mismatch in `mipidsi`]** → Combining `mipidsi` rotation (`Deg90` vs `Deg270`) with the Waveshare 172×320 panel's 34 px offset can shift or mirror the image if misconfigured. **Mitigation**: Mirror the verified orientation/offset from `ST7789.c` + `LVGL_Driver.c` and include an explicit hardware visual check task early (before building the full UI) using colored corner markers / border box.
- **[SRAM headroom with `esp-radio` + `embassy-net` + display scratch buffer]** → ESP32-C6 has 512 KB SRAM total; oversized TCP buffers or task arenas can cause OOM or stack overflow. **Mitigation**: Keep the display scratch buffer ≤ 20 KB, size TCP RX/TX buffers to 2–4 KB each, set `esp-alloc` heap to ~72 KB, and log free heap on boot and after MQTT steady-state on real hardware.
- **[Font glyph coverage and text bounding boxes]** → Missing `°` glyph or wider digits in `u8g2-fonts` could cause missing symbols or column overlap on the 320×172 screen. **Mitigation**: Exclusively use `_tf` (full Latin-1) fonts containing U+00B0 `°`, verify rendered pixel widths against region bounds in code/tests, and inspect all populated + placeholder + worst-case values on hardware.
- **[MQTT broker keepalive / reconnect edge cases]** → `no_std` MQTT clients require explicit periodic ping/poll handling unlike ESP-IDF's background MQTT task. **Mitigation**: Drive `mountain-mqtt` polling and keepalive pings in a dedicated `mqtt_task` loop with bounded read/connect timeouts (10 s) and test router/broker disconnect recovery on hardware.

## Migration Plan

1. **Pre-cutover safety**: Ensure current working tree is clean and create a feature branch (e.g., `feat/migrate-to-rust`) before removing C files; git history preserves the last working ESP-IDF 6.1 commit for instant rollback (`git checkout main` or `git revert`).
2. **Developer prerequisites**: Install `rustup target add riscv32imac-unknown-none-elf` and `cargo install espflash`; copy private settings from existing `config/app_config.h` into `config/app_config.toml` (keeping both ignored in `.gitignore` so existing local `config/app_config.h` is never accidentally staged).
3. **Incremental implementation & verification**:
   - Build and test `weather-core` completely on host first (`cargo test`).
   - Stand up minimal ESP32-C6 Rust boot + ST7789 test pattern + backlight PWM + button + RGB on hardware.
   - Add WiFi + MQTT + full weather UI + trend chart and verify every scenario in `openspec/specs/` on the real Waveshare board.
4. **Cleanup & docs**: Remove legacy ESP-IDF files (`CMakeLists.txt`, `main/`, `sdkconfig.defaults`, `partitions.csv`, `dependencies.lock`, `.clangd`, `config/app_config.h.example`), update `flash.sh`, `.claude/skills/flash-device/SKILL.md`, `AGENTS.md`, and `README.md`.
5. **Rollback**: Because the cutover lives on a branch until verified on hardware, rollback at any point is simply switching back to the pre-migration commit and flashing with the previous ESP-IDF Docker script.
