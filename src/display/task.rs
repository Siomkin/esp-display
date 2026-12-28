//! Race-free UI and backlight owner task plus synchronous first-frame boot helper.

use embassy_futures::select::{Either, select};
use embassy_time::{Duration, Instant, Ticker};
use esp_hal::delay::Delay;
use weather_core::backlight::NightWindow;
use weather_core::dashboard::{Dashboard, DisplayBootState, RestoreOutcome};
use weather_core::trend_store::SavedTrend;

use crate::display::backlight::BacklightPwm;
use crate::display::st7789::St7789Display;
use crate::display::ui::{WeatherUi, init_weather_ui};
use crate::state::{SharedSensors, TrendSaveSignal, UiCommand, UiCommandChannel};

/// Maximum bounded attempts to render the initial placeholder frame before deferring to `ui_task`.
const INITIAL_FRAME_MAX_ATTEMPTS: usize = 3;

/// Delay in milliseconds between initial-frame render retries after a transient SPI error.
const INITIAL_FRAME_RETRY_DELAY_MS: u32 = 20;

/// Exclusive hardware and domain-state bundle owned by [`ui_task`].
pub struct UiHardware {
    display: St7789Display,
    backlight: BacklightPwm,
    ui: WeatherUi<'static>,
    dashboard: Dashboard,
}

/// Renders and flushes the initial placeholder screen to the ST7789, then enables the
/// backlight at boot brightness (5%) ONLY if the initial frame succeeded.
///
/// If all bounded boot render attempts fail, leaves PWM at `0` in
/// [`DisplayBootState::AwaitingFirstFrame`] so [`ui_task`] retries on subsequent 1 Hz ticks
/// without ever illuminating uninitialized GRAM.
pub fn render_initial_frame(
    mut display: St7789Display,
    mut backlight: BacklightPwm,
    night_window: NightWindow,
    tz_offset_hours: i8,
    pending_restore: Option<SavedTrend>,
) -> UiHardware {
    let mut ui = init_weather_ui();
    let mut dashboard = Dashboard::new(night_window, tz_offset_hours, pending_restore);

    let mut rendered = false;
    let delay = Delay::new();
    for attempt in 1..=INITIAL_FRAME_MAX_ATTEMPTS {
        match ui.render_initial(&mut display, dashboard.trend()) {
            Ok(()) => {
                rendered = true;
                break;
            }
            Err(failure) => {
                if attempt < INITIAL_FRAME_MAX_ATTEMPTS {
                    log::warn!(
                        "Initial frame render attempt {attempt}/{INITIAL_FRAME_MAX_ATTEMPTS} failed (region={:?}): {}; retrying",
                        failure.region,
                        failure.error
                    );
                    delay.delay_millis(INITIAL_FRAME_RETRY_DELAY_MS);
                } else {
                    log::error!(
                        "Initial frame render failed after {INITIAL_FRAME_MAX_ATTEMPTS} attempts (region={:?}): {}; keeping backlight OFF until 1 Hz retry succeeds",
                        failure.region,
                        failure.error
                    );
                }
            }
        }
    }

    if rendered {
        let boot = dashboard.enable_boot_backlight();
        backlight.set_percent(boot.effective_percent);
        log::info!(
            "First frame rendered; backlight enabled at {}% (duty {}/8191)",
            boot.effective_percent,
            boot.effective_duty
        );
    } else {
        backlight.set_percent(0);
    }

    UiHardware {
        display,
        backlight,
        ui,
        dashboard,
    }
}

/// Embassy task exclusively owning the ST7789 display, LEDC backlight, dashboard controller,
/// and dirty-region renderer.
///
/// Serializing 1 Hz UI updates and [`UiCommand::CycleBacklight`] messages in a single
/// task structurally eliminates the button-vs-UI backlight race condition. Trend snapshots
/// are handed off non-blockingly via `save_signal` AFTER the LCD flush completes.
#[embassy_executor::task]
pub async fn ui_task(
    mut hw: UiHardware,
    sensors: &'static SharedSensors,
    ui_cmds: &'static UiCommandChannel,
    save_signal: &'static TrendSaveSignal,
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

                let tick = hw.dashboard.tick(&snap, now_ms);

                match tick.restore_outcome {
                    Some(RestoreOutcome::Restored {
                        gap_minutes,
                        sample_count,
                    }) => {
                        log::info!(
                            "Restored saved trend history (gap={} min, samples={})",
                            gap_minutes,
                            sample_count
                        );
                    }
                    Some(RestoreOutcome::Discarded {
                        gap_minutes,
                        saved_utc_minute,
                        now_utc_minute,
                    }) => {
                        log::info!(
                            "Discarded saved trend history (gap={} min, saved_utc_min={}, now_utc_min={})",
                            gap_minutes,
                            saved_utc_minute,
                            now_utc_minute
                        );
                    }
                    Some(RestoreOutcome::DroppedForLiveData) => {
                        log::info!(
                            "Dropping pending flash trend restore after collecting live samples without UTC"
                        );
                    }
                    None => {}
                }

                match hw.dashboard.display_boot_state() {
                    DisplayBootState::AwaitingFirstFrame => {
                        match hw.ui.render_initial(&mut hw.display, hw.dashboard.trend()) {
                            Ok(()) => {
                                let boot = hw.dashboard.enable_boot_backlight();
                                hw.backlight.set_percent(boot.effective_percent);
                                log::info!(
                                    "Initial frame retry succeeded; backlight enabled at {}%{} (effective {}%, duty {}/8191)",
                                    boot.selected_percent,
                                    if boot.is_auto { " (Auto)" } else { "" },
                                    boot.effective_percent,
                                    boot.effective_duty
                                );
                                let outcome = hw.ui.update(
                                    &mut hw.display,
                                    &tick.clock,
                                    &snap,
                                    hw.dashboard.trend(),
                                );
                                if let Some(failure) = outcome.first_failure {
                                    log::warn!(
                                        "UI flush failed ({} region(s), first={:?}): {}",
                                        outcome.failed_count,
                                        failure.region,
                                        failure.error
                                    );
                                }
                            }
                            Err(failure) => {
                                log::warn!(
                                    "Initial frame retry failed (region={:?}): {}; backlight remains OFF",
                                    failure.region,
                                    failure.error
                                );
                            }
                        }
                    }
                    DisplayBootState::Ready => {
                        if let Some(new_pct) = tick.backlight_percent {
                            hw.backlight.set_percent(new_pct);
                            log::info!(
                                "Auto night-mode backlight -> {}% (duty {}/8191)",
                                new_pct,
                                hw.dashboard.backlight().effective_duty()
                            );
                        }

                        let outcome =
                            hw.ui
                                .update(&mut hw.display, &tick.clock, &snap, hw.dashboard.trend());
                        if let Some(failure) = outcome.first_failure {
                            log::warn!(
                                "UI flush failed ({} region(s), first={:?}): {}",
                                outcome.failed_count,
                                failure.region,
                                failure.error
                            );
                        }
                    }
                }

                // Signal flash persistence AFTER LCD rendering/flushing so SPI updates stay crisp.
                if let Some(saved) = tick.save_trend {
                    save_signal.signal(saved);
                }
            }
            Either::Second(UiCommand::CycleBacklight) => {
                let change = hw.dashboard.cycle_backlight();
                hw.backlight.set_percent(change.effective_percent);
                if hw.dashboard.display_boot_state() == DisplayBootState::AwaitingFirstFrame {
                    log::info!(
                        "Backlight selection queued: {}%{} (PWM held at 0% while awaiting first frame)",
                        change.selected_percent,
                        if change.is_auto { " (Auto)" } else { "" },
                    );
                } else {
                    log::info!(
                        "Backlight: {}%{} (effective {}%, duty {}/8191)",
                        change.selected_percent,
                        if change.is_auto { " (Auto)" } else { "" },
                        change.effective_percent,
                        change.effective_duty
                    );
                }
            }
        }
    }
}
