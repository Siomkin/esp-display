---
name: flash-device
description: >-
  Build and flash this ESP32-C6 weather station firmware to the connected
  Waveshare ESP32-C6-LCD-1.47 board, optionally capturing the boot log. Use when
  the user asks to flash, upload firmware, program the board (including a second
  device), or check that a change boots on real hardware.
---

# Flash Device

Run from the project root:

```bash
.claude/skills/flash-device/scripts/flash.sh                 # build + flash
.claude/skills/flash-device/scripts/flash.sh --monitor 30    # ...then print 30s of serial log (default 20)
.claude/skills/flash-device/scripts/flash.sh --port /dev/cu.usbmodemXXXX
```

Prerequisites: `rustup target add riscv32imac-unknown-none-elf`, `espflash` (`brew install espflash` or `cargo install espflash --locked`), and a populated gitignored `config/app_config.toml`.

## Workflow

1. `ls /dev/cu.usbmodem* 2>/dev/null`
   - none → ask the user to plug in the board, stop
   - several → list them and ask which one; don't guess
   - second device → ask the user to swap boards (usually only one USB-Serial/JTAG port shows)
2. Run the script. It is the user's explicit request that authorizes flashing; don't flash unasked.
3. Verify with `--monitor` when the change touches boot, display, WiFi or MQTT. In the log, look for:
   - crashes: `panicked at`, `Backtrace:`, `Guru Meditation`, boot loops (repeated `ESP-ROM:` / `rst:`)
   - errors/warnings: `ERROR` or repeated `WARN` lines (e.g. WiFi connect or MQTT auth failures)
   - healthy: `Weather station ready`, `WiFi: acquired IPv4`, `MQTT: connected to broker`, `MQTT: subscribed to all 6 topics`, incoming sensor values
4. Report: port, flashed or error, and what the boot log showed (quote error lines, never log credentials).

## How the script works

- Builds the Rust `no_std` firmware natively via `cargo build --release` for `riscv32imac-unknown-none-elf`
  (outputs `target/riscv32imac-unknown-none-elf/release/esp-weather-display`).
- Flashes the Waveshare ESP32-C6-LCD-1.47 (8 MB flash) at 460800 baud with
  `espflash flash --chip esp32c6 --port PORT --baud 460800 --flash-size 8mb --partition-table partitions.csv --non-interactive`.
- `--monitor` resets via RTS and reads 115200 baud serial output for N seconds using `pyserial`
  (via local `python3` or `uvx --with pyserial python`), tolerating USB-Serial/JTAG re-enumeration.
  Never run interactive `espflash monitor` from an agent.
