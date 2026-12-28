# ESP32-C6 weather station

Rust 2024 `no_std` firmware for the Waveshare ESP32-C6-LCD-1.47.
Cargo defaults to `riscv32imac-unknown-none-elf`. Pass an explicit host target for tests.

## Working in this repository

- Use the [workspace map](README.md#project-structure) to locate code and the [development guide](docs/development.md) for change-specific checks.
- Check the relevant [OpenSpec contract](openspec/specs/) when changing behavior. The [README](README.md) covers setup, pinout and user-facing behavior.
- Keep per-device settings in the ignored `config/app_config.toml`. Never log or commit WiFi or MQTT credentials. Update the [example](config/app_config.toml.example) and `crates/weather-config` together when the schema changes.
- Never run `cargo run` or interactive `espflash monitor` as an agent. For device flashing and timed serial capture, follow the [flash-device skill](.claude/skills/flash-device/SKILL.md).

## Firmware invariants

- Set backlight duty to zero before ST7789 `DISPON`. Keep it off until the entire first frame flushes successfully.
- Commit each dirty-region cache entry only after all its SPI writes succeed. Each flush must fit the 16 KiB scratch buffer. Flush the 300×44 trend chart in two 150×44 strips.
- Spawn button, RGB, UI and storage tasks before WiFi initialization so controls work offline. Only `ui_task` owns the display, LEDC, `Dashboard` and `WeatherUi` at runtime.
- Keep `TrendPersistence` in `storage_task`. Send coalesced snapshots via `TrendSaveSignal`. Preserve the 256 KiB `trend` partition and never erase the sector holding the newest valid snapshot during recovery. Handle I/O errors without panicking.
- Hold SD_CS (GPIO 4) high on shared SPI2. Respect the 72 KiB heap budget. Keep `[profile.dev.package.esp-radio]` at `opt-level = 3` for debug WiFi timing.

## Verification

Run the [focused checks](docs/development.md#focused-host-tests) for the affected code first.
For a full pass, follow the [full verification steps](docs/development.md#full-verification).
