# Proposal

## Why

The ESP32-C6 weather station firmware is a ~1,200-line C/ESP-IDF 6.1 application whose only heavy dependencies are ESP-IDF (requiring a Docker container on macOS because local ESP-IDF is outdated) and LVGL 9.6 (used solely for six text labels and one sparkline chart). Migrating to a pure Rust `no_std` firmware (`esp-hal` + `embassy` + `embedded-graphics`) eliminates Docker and CMake build overhead, enables native macOS compilation and flashing via Cargo + `espflash` on upstream RISC-V Rust (`riscv32imac-unknown-none-elf`), and provides compile-time memory safety and structured async concurrency for WiFi, MQTT, display rendering, button handling, and RGB animation.

## What Changes

- **BREAKING**: Replace the C / ESP-IDF 6.1 / LVGL 9.6 firmware in-place at the repository root with a `no_std` Rust Cargo crate targeting `riscv32imac-unknown-none-elf` on Waveshare ESP32-C6-LCD-1.47 (git history preserves the C implementation).
- **BREAKING**: Replace `config/app_config.h` (and `config/app_config.h.example`) with a gitignored TOML configuration file `config/app_config.toml` (and tracked `config/app_config.toml.example`) parsed and validated at compile time by `build.rs`.
- Reimplement all firmware subsystems in Rust with full behavioral parity against existing OpenSpec specifications (`backlight-control`, `button-controls`, `clock-display`, `mqtt-connection`, `sensor-display`):
  - **Display & UI**: ST7789 172×320 panel (320×172 landscape) via `mipidsi` + `embedded-graphics` with anti-aliased/bitmap proportional fonts supporting `°`, rendering time, date, outside/inside temperatures, humidity, illuminance, and the 2-hour outside-temperature trend line (dirty-region redraws, first frame flushed before backlight turns on).
  - **Backlight**: 13-bit LEDC PWM on GPIO 22 with exact duty mapping (`0%`, `1%`, `5%`, `10%`, `25%`, `100%` auto night mode).
  - **Input**: Async debounced BOOT button (GPIO 9, 50 ms settle, <1 s backlight cycle, ≥1 s RGB toggle) active from the first rendered frame and race-free with periodic UI updates.
  - **RGB LED**: WS2812 rainbow animation on GPIO 8 via RMT (`esp-hal-smartled`), off at boot and toggled by long press.
  - **Networking**: `esp-radio` WiFi STA with infinite exponential-backoff reconnect (1s → 2s → 5s → 10s), `embassy-net` DHCPv4/TCP/DNS, and an async `no_std` MQTT client subscribing to all six configured topics with per-board MAC-suffixed client ID, optional auth, staleness tracking, and auto-reconnect.
- Replace ESP-IDF build/flash artifacts (`CMakeLists.txt`, `main/`, `sdkconfig.defaults`, `partitions.csv`, `dependencies.lock`, `.clangd`) with Cargo workspace/crate files (`Cargo.toml`, `.cargo/config.toml`, `build.rs`, `src/`), and update `.claude/skills/flash-device/scripts/flash.sh`, `.gitignore`, `AGENTS.md`, and `README.md` for native `cargo` + `espflash` builds and host-runnable unit tests for pure logic.

## Capabilities

### New Capabilities
- `device-config`: Per-device compile-time TOML configuration (`config/app_config.toml` + `.example` template), schema validation in `build.rs`, and secret isolation from git.

### Modified Capabilities
- `mqtt-connection`: Source broker credentials (`mqtt.username`, `mqtt.password`) and client ID prefix (`mqtt.client_id`) from `config/app_config.toml` instead of `config/app_config.h` C macros; all authentication, omission of empty credentials, and MAC-suffixed client ID behaviors remain unchanged.
- `clock-display`: Source timezone offset from `display.timezone_offset_hours` in `config/app_config.toml` instead of `TIMEZONE_OFFSET_HOURS`; all UTC conversion, counting, rollover, and staleness behaviors remain unchanged.
- `backlight-control`: Source night-mode window hours from `display.night_mode_start_hour` and `display.night_mode_end_hour` in `config/app_config.toml` instead of C macros; all brightness levels, 13-bit PWM duty accuracy, and night-mode behaviors remain unchanged.

## Impact

- **Removed files**: `CMakeLists.txt`, `main/**`, `config/app_config.h.example`, `sdkconfig.defaults`, `partitions.csv`, `dependencies.lock`, `.clangd`, `.devcontainer/` (if ESP-IDF-specific).
- **Added files**: `Cargo.toml`, `Cargo.lock`, `.cargo/config.toml`, `rust-toolchain.toml`, `build.rs`, `config/app_config.toml.example`, `src/` modules (hardware drivers, pure testable logic, async tasks, UI renderer).
- **Tooling & Developer Setup**: Requires Rust target `riscv32imac-unknown-none-elf` (`rustup target add`) and `espflash` (`cargo install espflash`); removes Docker and ESP-IDF 6.1 build dependency.
- **User Migration**: Existing users must copy their private settings from `config/app_config.h` into `config/app_config.toml` once before flashing.
- **Unchanged Contracts**: Hardware pinout (Waveshare ESP32-C6-LCD-1.47), MQTT topic/payload formats, display information architecture, button gestures, and all behavioral requirements in `button-controls` and `sensor-display` remain unchanged.
