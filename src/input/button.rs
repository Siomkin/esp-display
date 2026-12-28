//! Debounced BOOT button handler on GPIO 9 (short press = backlight, long press = RGB).

use embassy_time::{Instant, Timer};
use esp_hal::gpio::{Input, InputConfig, Pull};
use esp_hal::peripherals::GPIO9;
use weather_core::button::{
    BUTTON_DEBOUNCE_MS, BUTTON_LONG_PRESS_MS, ButtonAction, ButtonState, ButtonTracker,
};

use crate::state::{RgbToggleSignal, UiCommand, UiCommandChannel};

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

fn sample_state(button: &Input<'_>) -> ButtonState {
    if button.is_low() {
        ButtonState::Pressed
    } else {
        ButtonState::Released
    }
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
    let mut tracker = ButtonTracker::new(sample_state(&button), Instant::now().as_millis());

    loop {
        button.wait_for_any_edge().await;
        Timer::after_millis(BUTTON_DEBOUNCE_MS).await;

        let prev = tracker.state();
        let settled = sample_state(&button);
        let now_ms = Instant::now().as_millis();

        match tracker.on_settled(settled, now_ms) {
            Some(ButtonAction::LongPress) => {
                log::info!(
                    "Long press ({} ms) - toggling RGB LED",
                    tracker.last_hold_ms().unwrap_or(0)
                );
                rgb_signal.signal(());
            }
            Some(ButtonAction::ShortPress) => {
                log::info!(
                    "Short press ({} ms) - cycling backlight",
                    tracker.last_hold_ms().unwrap_or(0)
                );
                if ui_cmds.try_send(UiCommand::CycleBacklight).is_err() {
                    log::warn!("UI command queue full; dropped backlight cycle");
                }
            }
            None => {
                if prev == ButtonState::Released && tracker.state() == ButtonState::Pressed {
                    log::info!("Button pressed");
                }
            }
        }
    }
}
