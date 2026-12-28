#!/usr/bin/env bash
# Build (native Rust no_std) and flash ESP32-C6 weather station firmware via espflash.
set -euo pipefail

CHIP="esp32c6"
BAUD=460800
FLASH_SIZE="8mb"
PARTITION_TABLE="partitions.csv"
TARGET_DIR="${CARGO_TARGET_DIR:-target}"
ELF_PATH="${TARGET_DIR}/riscv32imac-unknown-none-elf/release/esp-weather-display"

PORT=""
MONITOR_SECS=0
PROJECT_ROOT="$(cd "$(dirname "$0")/../../../.." && pwd)"

usage() {
  cat <<'EOF'
Usage: flash.sh [--port /dev/cu.usbmodemXXXX] [--monitor [SECONDS]]

Builds this Rust no_std firmware with `cargo build --release` and flashes it to
the Waveshare ESP32-C6-LCD-1.47 (8 MB flash) with `espflash`.
--monitor captures the serial log for SECONDS (default 20) after a reset and prints it.
EOF
}

while [[ $# -gt 0 ]]; do
  case "$1" in
    --port)
      PORT="${2:-}"
      if [[ -z "$PORT" ]]; then
        echo "--port requires a serial device path" >&2
        exit 2
      fi
      shift 2
      ;;
    --monitor)
      MONITOR_SECS=20
      if [[ "${2:-}" =~ ^[0-9]+$ ]]; then MONITOR_SECS="$2"; shift; fi
      shift
      ;;
    -h|--help)
      usage
      exit 0
      ;;
    *)
      echo "Unknown argument: $1" >&2
      usage >&2
      exit 2
      ;;
  esac
done

list_ports() {
  # Prefer usbmodem (ESP USB-Serial/JTAG); fall back to common USB serial names.
  local p
  for p in /dev/cu.usbmodem* /dev/cu.wchusbserial* /dev/cu.SLAB_USBtoUART* /dev/cu.usbserial*; do
    [[ -e "$p" ]] && echo "$p"
  done
  return 0
}

if [[ -z "$PORT" ]]; then
  PORTS=()
  while IFS= read -r line; do
    [[ -n "$line" ]] && PORTS+=("$line")
  done < <(list_ports)
  if [[ ${#PORTS[@]} -eq 0 ]]; then
    echo "No ESP USB serial port found under /dev/cu.usbmodem*." >&2
    echo "Plug in the board (unplug the other device if flashing a second unit)." >&2
    exit 1
  fi
  if [[ ${#PORTS[@]} -gt 1 ]]; then
    echo "Multiple serial ports found:" >&2
    printf '  %s\n' "${PORTS[@]}" >&2
    echo "Re-run with: flash.sh --port /dev/cu.usbmodemXXXX" >&2
    exit 1
  fi
  PORT="${PORTS[0]}"
fi

if [[ ! -e "$PORT" ]]; then
  echo "Port not found: $PORT" >&2
  exit 1
fi

command -v cargo >/dev/null || { echo "cargo not found in PATH" >&2; exit 1; }
command -v espflash >/dev/null || { echo "espflash not found (install with: brew install espflash or cargo install espflash --locked)" >&2; exit 1; }

cd "$PROJECT_ROOT"
echo "Project: $PROJECT_ROOT"
echo "Port:    $PORT"
echo "Build:   cargo build --release (riscv32imac-unknown-none-elf)"

cargo build --release

if [[ ! -f "$ELF_PATH" ]]; then
  echo "Built ELF not found at $ELF_PATH" >&2
  exit 1
fi

if [[ ! -f "$PARTITION_TABLE" ]]; then
  echo "Partition table not found at $PARTITION_TABLE" >&2
  exit 1
fi

espflash flash \
  --chip "$CHIP" \
  --port "$PORT" \
  --baud "$BAUD" \
  --flash-size "$FLASH_SIZE" \
  --partition-table "$PARTITION_TABLE" \
  --non-interactive \
  --skip-update-check \
  "$ELF_PATH"

echo "Flashed: $PORT"

if [[ "$MONITOR_SECS" -gt 0 ]]; then
  echo "--- serial log (${MONITOR_SECS}s after reset) ---"
  # Non-interactive capture: reset via RTS, then read; USB-Serial-JTAG re-enumerates on reset.
  if python3 -c 'import serial' >/dev/null 2>&1; then
    PY_CMD=(python3)
  elif command -v uvx >/dev/null 2>&1; then
    PY_CMD=(uvx --with pyserial python)
  else
    echo "pyserial (python3 -m pip install pyserial) or uvx is required for --monitor" >&2
    exit 1
  fi

  "${PY_CMD[@]}" - "$PORT" "$MONITOR_SECS" <<'PY'
import serial, sys, time
port, secs = sys.argv[1], float(sys.argv[2])
end = time.time() + secs
reset_done = False
while time.time() < end:
    try:
        s = serial.Serial(port, 115200, timeout=0.2)
        if not reset_done:
            s.dtr = False; s.rts = True; time.sleep(0.1); s.rts = False
            s.close()
            reset_done = True
            time.sleep(0.2)
            continue
        while time.time() < end:
            sys.stdout.write(s.read(4096).decode("utf-8", "replace"))
            sys.stdout.flush()
        s.close()
    except (serial.SerialException, OSError):
        time.sleep(0.2)
PY
fi
