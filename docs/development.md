# Firmware development

Keep hardware-independent behavior in `weather-core`, rendering in `weather-ui` and build-time configuration in `weather-config`. The [firmware](../src/) connects those crates to the board and Embassy tasks.

## Full verification

Run from the repository root. The firmware checks and release build require a [local device configuration](../README.md#configuration). Host tests exclude the firmware package and can run without device credentials.

```sh
host=$(rustc --print host-tuple)
cargo fmt --check
cargo test --workspace --exclude esp-weather-display --target "$host"
cargo clippy -- -D warnings
cargo clippy --workspace --exclude esp-weather-display --target "$host" --all-targets -- -D warnings
cargo build --release
```

## Focused host tests

Run from the repository root. Cargo otherwise targets the ESP32-C6, even for host-testable crates.

```sh
host=$(rustc --print host-tuple)

# Layout, glyph bounds, SPI retries and chart seams
cargo test --target "$host" -p weather-core --test layout --test ui_layout
cargo test --target "$host" -p weather-ui --test renderer

# Button, brightness and first-frame state
cargo test --target "$host" -p weather-core --test button --test backlight --test dashboard

# Flash ring unit tests, history restoration and partition boundaries
cargo test --target "$host" -p weather-core --lib --test trend --test partition_table

# Configuration, MQTT and sensor ingestion
cargo test --target "$host" -p weather-config --test config_validation
cargo test --target "$host" -p weather-core --test mqtt --test sensors
```

## Common changes

### Add a sensor topic

1. Update the [configuration example](../config/app_config.toml.example) and the [model, validation and code generator](../crates/weather-config/src/). Provide the new key in the local device configuration before building firmware.
2. Extend [sensor mapping and ingestion](../crates/weather-core/src/sensors/), including field tracking, snapshot formatting and stale values.
3. Update both `TOPICS` and `ALL_SUBSCRIPTION_TOPICS` in [the MQTT task](../src/net/mqtt/mod.rs). The [session](../src/net/mqtt/session.rs) subscribes using the latter.
4. For a visible reading, update the layout and renderer. Exercise [MQTT delivery](../README.md#testing-mqtt-topics) on the device when available.

### Change the display

Edit [regions and anchors](../crates/weather-core/src/layout.rs) for geometry and [styles](../crates/weather-ui/src/style.rs) for fonts and colors.
Use the [framebuffer tests](../crates/weather-ui/tests/renderer.rs) to check optical margins, clipping, strip continuity and retries after a failed flush.

The 320×172 display has seven dirty regions. The primary row uses Logisoso 38 and the secondary rows use Logisoso 24. Align the outermost lit pixels to x = 10 and x = 309. Each 150×44 trend strip fits the shared 16 KiB RGB565 buffer. Commit the trend revision only after both strips flush.

![Display regions and text alignment](images/ui-dirty-regions.png)

### Change controls or brightness

Keep press classification in [ButtonTracker](../crates/weather-core/src/button.rs) and GPIO handling in the [button task](../src/input/button.rs).
Route new UI actions through [UiCommand](../src/state.rs) to the [UI task](../src/display/task.rs).
When changing [brightness levels](../crates/weather-core/src/backlight.rs), check the boot and auto indices and test entering auto mode at night.

### Change trend persistence

Check the [flash ring](../crates/weather-core/src/trend/store.rs), [device adapter](../src/storage/trend_flash.rs) and [partition table](../partitions.csv) together.
The [simulated flash tests](../crates/weather-core/src/trend/store_tests.rs) cover recovery after interrupted writes. Include them with `--lib` when selecting integration tests.

## Device verification

After following the [flash-device instructions](../.claude/skills/flash-device/SKILL.md), check the timed boot log for initialization errors and free heap.
For display or startup changes, watch for a bright flash before the first frame and verify that the BOOT button works with WiFi unavailable.
For MQTT diagnostics, set `ESP_LOG=info,esp_weather_display::net::mqtt=debug` at build time. Review logs for private data before sharing.
