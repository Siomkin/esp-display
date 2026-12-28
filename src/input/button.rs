//! Debounced BOOT button handler on GPIO 9 (short press = backlight, long press = RGB).

use embassy_time::{Instant, Timer};
use esp_hal::gpio::{Input, InputConfig, Pull};
use esp_hal::peripherals::GPIO9;

use crate::state::{RgbToggleSignal, UiCommand, UiCommandChannel};

/// Contact-settle debounce window in milliseconds (matches `button_handler.h`).
const BUTTON_DEBOUNCE_MS: u64 = 50;

/// Minimum hold duration in milliseconds for a long press (matches `button_handler.h`).
const BUTTON_LONG_PRESS_MS: u64 = 1_000;

/// Configures GPIO 9 (BOOT button) as an active-low input with internal pull-up.
pub fn init(pin: GPIO9<'static>) -> Input<'static> {
    let input = Input::new(pin, InputConfig::default().with_pull(Pull::Up));
    log::info!(
        "BOOT button initialized on GPIO 9 (<{}ms = backlight, >={}ms = RGB)",
        BUTTON_LONG_PRESS_MS,
        BUTTON_LONG_PRESS_MS
    );
    input
}

/// Embassy task handling debounced short and long presses on the BOOT button (GPIO 9).
///
/// Must be spawned immediately after the first frame is rendered so button controls work
/// regardless of WiFi or MQTT connectivity.
#[embassy_executor::task]
pub async fn button_task(
    mut button: Input<'static>,
    ui_cmds: &'static UiCommandChannel,
    rgb_signal: &'static RgbToggleSignal,
) {
    let mut pressed = button.is_low();
    let mut press_start = Instant::now();

    loop {
        button.wait_for_any_edge().await;
        Timer::after_millis(BUTTON_DEBOUNCE_MS).await;

        let now_pressed = button.is_low();
        if now_pressed == pressed {
            continue;
        }
        pressed = now_pressed;

        if pressed {
            press_start = Instant::now();
            log::info!("Button pressed");
            continue;
        }

        let hold_ms = press_start.elapsed().as_millis();
        if hold_ms >= BUTTON_LONG_PRESS_MS {
            log::info!("Long press ({} ms) - toggling RGB LED", hold_ms);
            rgb_signal.signal(());
        } else {
            log::info!("Short press ({} ms) - cycling backlight", hold_ms);
            if ui_cmds.try_send(UiCommand::CycleBacklight).is_err() {
                log::warn!("UI command queue full; dropped backlight cycle");
            }
        }
    }
}
