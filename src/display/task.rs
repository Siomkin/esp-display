//! Race-free UI and backlight owner task plus synchronous first-frame boot helper.

use embassy_futures::select::{Either, select};
use embassy_time::{Duration, Instant, Ticker};
use weather_core::backlight::{BacklightController, NightWindow};
use weather_core::clock::ClockTracker;
use weather_core::trend::TrendBuffer;

use crate::display::backlight::BacklightPwm;
use crate::display::st7789::St7789Display;
use crate::display::ui::WeatherUi;
use crate::state::{SharedSensors, UiCommand, UiCommandChannel};

/// Exclusive hardware and domain-state bundle owned by [`ui_task`].
pub struct UiHardware {
    display: St7789Display,
    backlight: BacklightPwm,
    controller: BacklightController,
    ui: WeatherUi,
    clock: ClockTracker,
    trend: TrendBuffer,
}

/// Renders and flushes the initial placeholder screen to the ST7789, then enables the
/// backlight at boot brightness (5%).
///
/// Running this synchronously before spawning tasks guarantees zero GRAM garbage flash
/// on boot and ensures the display is ready before the button and WiFi tasks start.
pub fn render_initial_frame(
    mut display: St7789Display,
    mut backlight: BacklightPwm,
    night_window: NightWindow,
) -> UiHardware {
    let mut ui = WeatherUi::new();
    let clock = ClockTracker::new();
    let trend = TrendBuffer::new();
    let mut controller = BacklightController::new(night_window);

    ui.render_initial(&mut display, &trend);

    let boot_pct = controller.enable_at_boot();
    backlight.set_percent(boot_pct);
    log::info!(
        "First frame rendered; backlight enabled at {}% (duty {}/8191)",
        boot_pct,
        controller.effective_duty()
    );

    UiHardware {
        display,
        backlight,
        controller,
        ui,
        clock,
        trend,
    }
}

/// Embassy task exclusively owning the ST7789 display, LEDC backlight, night-mode
/// controller, clock tracker, and outside-temperature trend buffer.
///
/// Serializing 1 Hz UI updates and [`UiCommand::CycleBacklight`] messages in a single
/// task structurally eliminates the button-vs-UI backlight race condition.
#[embassy_executor::task]
pub async fn ui_task(
    mut hw: UiHardware,
    sensors: &'static SharedSensors,
    ui_cmds: &'static UiCommandChannel,
    tz_offset_hours: i8,
) {
    let mut ticker = Ticker::every(Duration::from_secs(1));

    loop {
        match select(ticker.next(), ui_cmds.receive()).await {
            Either::First(()) => {
                let now_ms = Instant::now().as_millis();
                let snap = {
                    let state = sensors.lock().await;
                    state.snapshot(now_ms)
                };

                let clock_snap =
                    hw.clock
                        .update(snap.system_time, snap.system_date, now_ms, tz_offset_hours);

                if let Some(new_pct) = hw.controller.update_local_hour(clock_snap.local_hour) {
                    hw.backlight.set_percent(new_pct);
                    log::info!(
                        "Auto night-mode backlight -> {}% (duty {}/8191)",
                        new_pct,
                        hw.controller.effective_duty()
                    );
                }

                hw.trend.poll(snap.temp_outside, now_ms);
                hw.ui.update(&mut hw.display, &clock_snap, &snap, &hw.trend);
            }
            Either::Second(UiCommand::CycleBacklight) => {
                let new_pct = hw.controller.cycle();
                hw.backlight.set_percent(new_pct);
                log::info!(
                    "Backlight: {}%{} (effective {}%, duty {}/8191)",
                    hw.controller.selected_level_percent(),
                    if hw.controller.is_auto() {
                        " (Auto)"
                    } else {
                        ""
                    },
                    new_pct,
                    hw.controller.effective_duty()
                );
            }
        }
    }
}
