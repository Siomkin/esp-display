//! Stateful dashboard controller unifying clock, auto night-mode backlight,
//! 2-hour outside-temperature trend polling, and flash-restore reconciliation.
//!
//! Pure `no_std` with zero hardware dependencies so the complete 1 Hz UI orchestration
//! can be tested deterministically on the host.

use crate::backlight::{BacklightController, NightWindow};
use crate::clock::{ClockSnapshot, ClockTracker};
use crate::sensors::SensorSnapshot;
use crate::trend::{TREND_CAPACITY, TrendBuffer};
use crate::trend_store::SavedTrend;

/// Window after boot during which live trend polling is deferred while waiting for
/// retained UTC date/time MQTT messages to reconcile a saved flash trend snapshot.
pub const RESTORE_DEFER_MS: u64 = 15_000;

/// Bounded reconciliation window during which a cold-boot `pending_restore` is held
/// (and conflicting persistence writes are suppressed) when the initial UTC timestamp
/// indicates a plausible ±1 day skew around UTC midnight.
pub const MIDNIGHT_RESTORE_GRACE_MS: u64 = 15_000;

const MINUTES_PER_DAY: i32 = 24 * 60;
const MIDNIGHT_SKEW_WINDOW_MINUTES: i32 = 60;

/// Lifecycle outcome when handling a flash-persisted trend snapshot.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum RestoreOutcome {
    /// Restored saved trend history shifted by `gap_minutes`.
    Restored {
        /// Whole UTC minutes elapsed between the saved snapshot and current time.
        gap_minutes: i32,
        /// Number of non-gap samples in the restored buffer.
        sample_count: usize,
    },
    /// Discarded saved trend history because the UTC gap was negative, `>= 120` minutes,
    /// or no saved points survived the shift.
    Discarded {
        /// Computed UTC minute delta (`now_utc_minute - saved_utc_minute`).
        gap_minutes: i32,
        /// Timestamp stored in the flash snapshot.
        saved_utc_minute: i32,
        /// Current UTC minute when reconciliation ran.
        now_utc_minute: i32,
    },
    /// Dropped the pending restore after collecting multi-minute live data without UTC.
    DroppedForLiveData,
}

/// Explicit boot-display readiness state preventing backlight activation before the
/// first clean placeholder frame has been flushed to the LCD.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum DisplayBootState {
    /// Initial placeholder frame has not yet been flushed successfully; PWM must stay at `0`.
    AwaitingFirstFrame,
    /// Initial frame succeeded and the backlight is active at the controller's effective level.
    Ready,
}

/// Snapshot of a backlight level transition (boot enable or button cycle).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct BacklightChange {
    /// User-selected level percentage (`0, 1, 5, 10, 25, 100`).
    pub selected_percent: u8,
    /// Effective brightness applied to PWM (`0` while [`DisplayBootState::AwaitingFirstFrame`],
    /// `1` when Auto is active during night mode once ready).
    pub effective_percent: u8,
    /// 13-bit LEDC PWM duty cycle (`0..=8191`).
    pub effective_duty: u16,
    /// `true` when the selected level is Auto (100% with night-mode dimming).
    pub is_auto: bool,
}

/// Outputs produced by a single 1 Hz [`Dashboard::tick`] update.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DashboardTick {
    /// Updated local clock display strings, local hour, and UTC minute.
    pub clock: ClockSnapshot,
    /// New effective backlight percentage if auto night-mode changed brightness while ready.
    pub backlight_percent: Option<u8>,
    /// Trend snapshot to persist to flash when a new 1-minute sample was captured with UTC.
    pub save_trend: Option<SavedTrend>,
    /// Flash trend restore lifecycle event, if one occurred on this tick.
    pub restore_outcome: Option<RestoreOutcome>,
}

/// Pure domain controller for the weather station's 1 Hz display, backlight, and trend loop.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Dashboard {
    backlight: BacklightController,
    display_boot_state: DisplayBootState,
    clock: ClockTracker,
    trend: TrendBuffer,
    tz_offset_hours: i8,
    pending_restore: Option<SavedTrend>,
    midnight_defer_started_ms: Option<u64>,
}

impl Dashboard {
    /// Creates a new dashboard controller initialized in [`DisplayBootState::AwaitingFirstFrame`].
    #[must_use]
    pub fn new(
        night_window: NightWindow,
        tz_offset_hours: i8,
        pending_restore: Option<SavedTrend>,
    ) -> Self {
        Self {
            backlight: BacklightController::new(night_window),
            display_boot_state: DisplayBootState::AwaitingFirstFrame,
            clock: ClockTracker::new(),
            trend: TrendBuffer::new(),
            tz_offset_hours,
            pending_restore,
            midnight_defer_started_ms: None,
        }
    }

    /// Returns the current boot-display readiness state.
    #[must_use]
    pub const fn display_boot_state(&self) -> DisplayBootState {
        self.display_boot_state
    }

    /// Transitions to [`DisplayBootState::Ready`] and enables the backlight at the current
    /// effective level (`5%` by default, or whatever level the user selected while waiting).
    #[must_use]
    pub fn enable_boot_backlight(&mut self) -> BacklightChange {
        self.display_boot_state = DisplayBootState::Ready;
        let effective_percent = self.backlight.enable_at_boot();
        BacklightChange {
            selected_percent: self.backlight.selected_level_percent(),
            effective_percent,
            effective_duty: self.backlight.effective_duty(),
            is_auto: self.backlight.is_auto(),
        }
    }

    /// Cycles to the next backlight level on a short BOOT button press.
    ///
    /// While in [`DisplayBootState::AwaitingFirstFrame`], updates the selected level so the
    /// user's input is preserved, while keeping `effective_percent` and `effective_duty` at `0`
    /// until [`Self::enable_boot_backlight`] transitions the display to [`DisplayBootState::Ready`].
    #[must_use]
    pub fn cycle_backlight(&mut self) -> BacklightChange {
        let active_percent = self.backlight.cycle();
        match self.display_boot_state {
            DisplayBootState::AwaitingFirstFrame => BacklightChange {
                selected_percent: self.backlight.selected_level_percent(),
                effective_percent: 0,
                effective_duty: 0,
                is_auto: self.backlight.is_auto(),
            },
            DisplayBootState::Ready => BacklightChange {
                selected_percent: self.backlight.selected_level_percent(),
                effective_percent: active_percent,
                effective_duty: self.backlight.effective_duty(),
                is_auto: self.backlight.is_auto(),
            },
        }
    }

    /// Advances the clock, auto night-mode backlight, flash trend reconciliation, and
    /// 1-minute trend polling for the current monotonic timestamp `now_ms`.
    #[must_use]
    pub fn tick(&mut self, sensors: &SensorSnapshot, now_ms: u64) -> DashboardTick {
        let clock = self.clock.update(
            sensors.system_time,
            sensors.system_date,
            now_ms,
            self.tz_offset_hours,
        );

        let night_update = self.backlight.update_local_hour(clock.local_hour);
        let backlight_percent = match self.display_boot_state {
            DisplayBootState::AwaitingFirstFrame => None,
            DisplayBootState::Ready => night_update,
        };
        let mut restore_outcome = None;
        let mut save_trend = None;

        // Reconcile any flash-persisted trend history once UTC time & date arrive.
        // If cold-boot retained date/time messages show a plausible ±1 day skew near UTC
        // midnight relative to the saved snapshot, hold `pending_restore` and suppress
        // conflicting flash saves for a bounded grace window so a lagging date update can
        // converge before deciding to discard history.
        if let Some(now_utc_minute) = clock.utc_minute {
            if let Some(saved) = self.pending_restore.take() {
                let gap_minutes = now_utc_minute.saturating_sub(saved.utc_minute);
                let in_midnight_grace =
                    if is_plausible_midnight_skew(saved.utc_minute, now_utc_minute) {
                        let started = *self.midnight_defer_started_ms.get_or_insert(now_ms);
                        now_ms.saturating_sub(started) < MIDNIGHT_RESTORE_GRACE_MS
                    } else {
                        false
                    };

                if in_midnight_grace {
                    self.pending_restore = Some(saved);
                } else {
                    self.midnight_defer_started_ms = None;
                    if self.trend.reconcile_saved(
                        &saved.samples,
                        gap_minutes,
                        sensors.temp_outside,
                        now_ms,
                        now_utc_minute,
                    ) {
                        restore_outcome = Some(RestoreOutcome::Restored {
                            gap_minutes,
                            sample_count: self.trend.sample_count(),
                        });
                    } else {
                        restore_outcome = Some(RestoreOutcome::Discarded {
                            gap_minutes,
                            saved_utc_minute: saved.utc_minute,
                            now_utc_minute,
                        });
                    }
                }
            } else {
                self.midnight_defer_started_ms = None;
            }
        } else if let Some(started) = self.midnight_defer_started_ms
            && now_ms.saturating_sub(started) >= MIDNIGHT_RESTORE_GRACE_MS
        {
            self.midnight_defer_started_ms = None;
        }

        // Defer live polling briefly at boot while waiting for retained UTC time (or while
        // holding a pending restore across a cold-boot midnight skew grace window).
        let defer_poll = self.pending_restore.is_some()
            && (now_ms < RESTORE_DEFER_MS || self.midnight_defer_started_ms.is_some());
        if !defer_poll
            && self
                .trend
                .poll_with_utc(sensors.temp_outside, now_ms, clock.utc_minute)
        {
            if self.trend.revision() >= 2 && self.pending_restore.is_some() {
                self.pending_restore = None;
                restore_outcome = Some(RestoreOutcome::DroppedForLiveData);
            }
            if let Some(utc_minute) = clock.utc_minute {
                save_trend = Some(SavedTrend {
                    utc_minute,
                    samples: self.trend.samples(),
                });
            }
        }

        DashboardTick {
            clock,
            backlight_percent,
            save_trend,
            restore_outcome,
        }
    }

    /// Returns the current 2-hour outside-temperature trend buffer.
    #[must_use]
    pub const fn trend(&self) -> &TrendBuffer {
        &self.trend
    }

    /// Returns the backlight controller state.
    #[must_use]
    pub const fn backlight(&self) -> &BacklightController {
        &self.backlight
    }

    /// Returns `true` if a flash-persisted trend snapshot is still waiting for UTC arrival.
    #[must_use]
    pub const fn has_pending_restore(&self) -> bool {
        self.pending_restore.is_some()
    }
}

/// Returns `true` when `now_utc_minute` sits near UTC midnight and differs from
/// `saved_utc_minute` by ±1 day relative to a restorable `0..TREND_CAPACITY` gap.
const fn is_plausible_midnight_skew(saved_utc_minute: i32, now_utc_minute: i32) -> bool {
    let gap = now_utc_minute.saturating_sub(saved_utc_minute);
    let minute_of_day = now_utc_minute.rem_euclid(MINUTES_PER_DAY);

    let stale_date_after_midnight = minute_of_day < MIDNIGHT_SKEW_WINDOW_MINUTES
        && gap.saturating_add(MINUTES_PER_DAY) >= 0
        && gap.saturating_add(MINUTES_PER_DAY) < TREND_CAPACITY as i32;

    let early_date_before_midnight = minute_of_day
        >= MINUTES_PER_DAY - MIDNIGHT_SKEW_WINDOW_MINUTES
        && gap.saturating_sub(MINUTES_PER_DAY) >= 0
        && gap.saturating_sub(MINUTES_PER_DAY) < TREND_CAPACITY as i32;

    stale_date_after_midnight || early_date_before_midnight
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::clock::{CivilDate, Stamped, TimeOfDay, evaluate_utc_minute};
    use crate::trend::{TREND_CAPACITY, TREND_PERIOD_MS};

    fn make_sensors(
        temp_outside: Option<f32>,
        date: Option<(&str, u64)>,
        time: Option<(&str, u64)>,
    ) -> SensorSnapshot {
        SensorSnapshot {
            temp_outside,
            temp_inside: None,
            humidity: None,
            illuminance: None,
            system_date: date.map(|(s, ts)| Stamped::new(s.parse::<CivilDate>().unwrap(), ts)),
            system_time: time.map(|(s, ts)| Stamped::new(s.parse::<TimeOfDay>().unwrap(), ts)),
        }
    }

    fn make_saved(utc_minute: i32) -> SavedTrend {
        let mut samples = [None; TREND_CAPACITY];
        samples[117] = Some(190);
        samples[118] = Some(195);
        samples[119] = Some(200);
        SavedTrend {
            utc_minute,
            samples,
        }
    }

    #[test]
    fn defers_poll_while_awaiting_utc_then_reconciles_without_double_gap() {
        let night = NightWindow::try_new(22, 8).unwrap();
        let now_date = "2026-12-28".parse::<CivilDate>().unwrap();
        let now_time = "16:00:00".parse::<TimeOfDay>().unwrap();
        let now_utc = evaluate_utc_minute(
            Some(Stamped::new(now_time, 5_000)),
            Some(Stamped::new(now_date, 5_000)),
            5_000,
        )
        .unwrap();

        let saved = make_saved(now_utc - 5);
        let mut dash = Dashboard::new(night, 3, Some(saved));
        let boot = dash.enable_boot_backlight();
        assert_eq!(boot.effective_percent, 5);
        assert_eq!(boot.effective_duty, 409);

        // At t=3s, outside temp arrives BEFORE UTC time/date -> poll must be deferred
        let t3 = dash.tick(&make_sensors(Some(21.5), None, None), 3_000);
        assert!(dash.has_pending_restore());
        assert!(!dash.trend().started());
        assert_eq!(t3.restore_outcome, None);
        assert_eq!(t3.save_trend, None);

        // At t=5s, UTC time & date arrive -> restores shifted history + current temp in slot 119
        let t5 = dash.tick(
            &make_sensors(
                Some(21.5),
                Some(("2026-12-28", 5_000)),
                Some(("16:00:00", 5_000)),
            ),
            5_000,
        );
        assert!(!dash.has_pending_restore());
        assert_eq!(
            t5.restore_outcome,
            Some(RestoreOutcome::Restored {
                gap_minutes: 5,
                sample_count: 4,
            })
        );
        // No redundant flash write on restore tick itself
        assert_eq!(t5.save_trend, None);
        assert_eq!(dash.trend().get(114), Some(Some(200)));
        assert_eq!(dash.trend().get(118), Some(None));
        assert_eq!(dash.trend().get(119), Some(Some(215)));

        // 60 seconds later, poll records next sample and emits save_trend
        let t65 = dash.tick(
            &make_sensors(
                Some(21.7),
                Some(("2026-12-28", 5_000)),
                Some(("16:00:00", 5_000)),
            ),
            5_000 + TREND_PERIOD_MS,
        );
        let saved_out = t65.save_trend.expect("must emit flash save after 1 minute");
        assert_eq!(saved_out.utc_minute, now_utc + 1);
        assert_eq!(saved_out.samples[119], Some(217));
        assert_eq!(saved_out.samples[118], Some(215));
    }

    #[test]
    fn discards_stale_saved_trend_and_immediately_records_fresh_sample() {
        let night = NightWindow::try_new(22, 8).unwrap();
        let now_utc = evaluate_utc_minute(
            Some(Stamped::new("16:00:00".parse().unwrap(), 2_000)),
            Some(Stamped::new("2026-12-28".parse().unwrap(), 2_000)),
            2_000,
        )
        .unwrap();

        let saved = make_saved(now_utc - 180);
        let mut dash = Dashboard::new(night, 3, Some(saved));
        let tick = dash.tick(
            &make_sensors(
                Some(-1.2),
                Some(("2026-12-28", 2_000)),
                Some(("16:00:00", 2_000)),
            ),
            2_000,
        );

        assert_eq!(
            tick.restore_outcome,
            Some(RestoreOutcome::Discarded {
                gap_minutes: 180,
                saved_utc_minute: now_utc - 180,
                now_utc_minute: now_utc,
            })
        );
        assert_eq!(dash.trend().sample_count(), 1);
        assert_eq!(dash.trend().get(119), Some(Some(-12)));
        let saved_out = tick
            .save_trend
            .expect("fresh sample after discard should save");
        assert_eq!(saved_out.utc_minute, now_utc);
    }

    #[test]
    fn drops_pending_restore_after_two_live_samples_without_utc() {
        let night = NightWindow::try_new(22, 8).unwrap();
        let saved = make_saved(14_000_000);
        let mut dash = Dashboard::new(night, 3, Some(saved));

        // Past RESTORE_DEFER_MS (15s), first live sample runs while still keeping pending_restore
        // in case UTC arrives moments later on a slow WiFi boot.
        let t16 = dash.tick(&make_sensors(Some(10.0), None, None), RESTORE_DEFER_MS);
        assert_eq!(dash.trend().sample_count(), 1);
        assert!(dash.has_pending_restore());
        assert_eq!(t16.restore_outcome, None);

        // One minute later (2nd live sample), pending_restore is dropped cleanly.
        let t76 = dash.tick(
            &make_sensors(Some(10.5), None, None),
            RESTORE_DEFER_MS + TREND_PERIOD_MS,
        );
        assert!(!dash.has_pending_restore());
        assert_eq!(
            t76.restore_outcome,
            Some(RestoreOutcome::DroppedForLiveData)
        );
        assert_eq!(dash.trend().sample_count(), 2);
    }

    #[test]
    fn button_cycle_and_auto_night_mode_transitions() {
        let night = NightWindow::try_new(22, 8).unwrap();
        let mut dash = Dashboard::new(night, 3, None);
        assert_eq!(dash.enable_boot_backlight().effective_percent, 5);

        // 20:00 UTC + 3h = 23:00 local (inside 22..8 night window)
        let _ = dash.tick(
            &make_sensors(None, Some(("2026-12-28", 1_000)), Some(("20:00:00", 1_000))),
            1_000,
        );

        assert_eq!(dash.cycle_backlight().effective_percent, 10);
        assert_eq!(dash.cycle_backlight().effective_percent, 25);
        let auto = dash.cycle_backlight();
        assert!(auto.is_auto);
        assert_eq!(auto.selected_percent, 100);
        assert_eq!(auto.effective_percent, 1);
        assert_eq!(auto.effective_duty, 81);

        // Morning arrives: 05:00 UTC + 3h = 08:00 local -> auto jumps to 100%
        let morning = dash.tick(
            &make_sensors(None, Some(("2026-12-29", 2_000)), Some(("05:00:00", 2_000))),
            2_000,
        );
        assert_eq!(morning.backlight_percent, Some(100));
    }

    #[test]
    fn twenty_four_hour_outage_suppresses_redundant_empty_saves() {
        let night = NightWindow::try_new(22, 8).unwrap();
        let mut dash = Dashboard::new(night, 3, None);
        let _ = dash.enable_boot_backlight();

        let mut save_count = 0_usize;
        // 5 minutes of valid outside temperature + 23h55m of None (1440 minutes total).
        for minute in 0..1_440_u64 {
            let now_ms = minute * TREND_PERIOD_MS;
            let temp = if minute < 5 { Some(20.0) } else { None };
            // Refresh UTC time/date every minute so clock stays fresh throughout the 24h test.
            let day = 28 + (minute / 1_440);
            let hh = (minute / 60) % 24;
            let mm = minute % 60;
            let date_str = format!("2026-12-{day:02}");
            let time_str = format!("{hh:02}:{mm:02}:00");
            let tick = dash.tick(
                &make_sensors(
                    temp,
                    Some((date_str.as_str(), now_ms)),
                    Some((time_str.as_str(), now_ms)),
                ),
                now_ms,
            );
            if tick.save_trend.is_some() {
                save_count += 1;
            }
        }

        // 5 valid samples + 119 shifting Nones + 1 final transition-to-empty = 125 saves (never 1,440).
        assert_eq!(save_count, 125);
        assert!(dash.trend().is_empty());

        // Recovery at minute 1440 resumes saving immediately.
        let t_recover = 1_440 * TREND_PERIOD_MS;
        let recovered = dash.tick(
            &make_sensors(
                Some(19.2),
                Some(("2026-12-29", t_recover)),
                Some(("00:00:00", t_recover)),
            ),
            t_recover,
        );
        assert!(recovered.save_trend.is_some());
        assert_eq!(dash.trend().get(119), Some(Some(192)));
    }

    #[test]
    fn utc_first_restore_fills_slot_119_on_first_live_temp_within_same_minute() {
        let night = NightWindow::try_new(22, 8).unwrap();
        let now_utc = evaluate_utc_minute(
            Some(Stamped::new("16:00:00".parse().unwrap(), 1_000)),
            Some(Stamped::new("2026-12-28".parse().unwrap(), 1_000)),
            1_000,
        )
        .unwrap();

        let saved = make_saved(now_utc - 5);
        let mut dash = Dashboard::new(night, 3, Some(saved));
        let _ = dash.enable_boot_backlight();

        // t=1s: UTC date & time arrive before outside temperature -> restores shifted history
        // with slot 119 awaiting the current minute's live reading.
        let t1 = dash.tick(
            &make_sensors(None, Some(("2026-12-28", 1_000)), Some(("16:00:00", 1_000))),
            1_000,
        );
        assert_eq!(
            t1.restore_outcome,
            Some(RestoreOutcome::Restored {
                gap_minutes: 5,
                sample_count: 3,
            })
        );
        assert_eq!(t1.save_trend, None);
        assert_eq!(dash.trend().get(114), Some(Some(200)));
        assert_eq!(dash.trend().get(119), Some(None));

        // t=2s: outside temp 21.0°C arrives -> fills slot 119 in-place without shifting and saves!
        let t2 = dash.tick(
            &make_sensors(
                Some(21.0),
                Some(("2026-12-28", 1_000)),
                Some(("16:00:00", 1_000)),
            ),
            2_000,
        );
        assert_eq!(dash.trend().get(114), Some(Some(200)));
        assert_eq!(dash.trend().get(118), Some(None));
        assert_eq!(dash.trend().get(119), Some(Some(210)));
        let saved_out = t2
            .save_trend
            .expect("in-place slot 119 fill must emit save_trend");
        assert_eq!(saved_out.utc_minute, now_utc);
        assert_eq!(saved_out.samples[119], Some(210));

        // t=3s: another temp update in the same minute does not duplicate save or overwrite.
        let t3 = dash.tick(
            &make_sensors(
                Some(21.4),
                Some(("2026-12-28", 1_000)),
                Some(("16:00:00", 1_000)),
            ),
            3_000,
        );
        assert_eq!(t3.save_trend, None);
        assert_eq!(dash.trend().get(119), Some(Some(210)));
    }

    #[test]
    fn backlight_stays_disabled_while_awaiting_first_frame_and_applies_once_ready() {
        let night = NightWindow::try_new(22, 8).unwrap();
        let mut dash = Dashboard::new(night, 3, None);
        assert_eq!(
            dash.display_boot_state(),
            DisplayBootState::AwaitingFirstFrame
        );

        // Button presses during initial-frame failure update selection while keeping PWM at 0.
        let c1 = dash.cycle_backlight();
        assert_eq!(c1.selected_percent, 10);
        assert_eq!(c1.effective_percent, 0);
        assert_eq!(c1.effective_duty, 0);

        let c2 = dash.cycle_backlight();
        assert_eq!(c2.selected_percent, 25);
        assert_eq!(c2.effective_percent, 0);

        let c3 = dash.cycle_backlight();
        assert!(c3.is_auto);
        assert_eq!(c3.selected_percent, 100);
        assert_eq!(c3.effective_percent, 0);
        assert_eq!(c3.effective_duty, 0);

        // Night time arrives while still awaiting first frame -> tick must NOT enable PWM.
        let night_tick = dash.tick(
            &make_sensors(None, Some(("2026-12-28", 1_000)), Some(("20:00:00", 1_000))),
            1_000,
        );
        assert_eq!(night_tick.backlight_percent, None);
        assert_eq!(
            dash.display_boot_state(),
            DisplayBootState::AwaitingFirstFrame
        );

        // Once initial frame succeeds, enable_boot_backlight transitions to Ready and applies
        // the selected Auto level dimmed to 1% for night mode (honoring prior button presses).
        let ready = dash.enable_boot_backlight();
        assert_eq!(dash.display_boot_state(), DisplayBootState::Ready);
        assert!(ready.is_auto);
        assert_eq!(ready.selected_percent, 100);
        assert_eq!(ready.effective_percent, 1);
        assert_eq!(ready.effective_duty, 81);

        // Morning tick now emits 100% normally.
        let morning = dash.tick(
            &make_sensors(None, Some(("2026-12-29", 2_000)), Some(("05:00:00", 2_000))),
            2_000,
        );
        assert_eq!(morning.backlight_percent, Some(100));
    }

    #[test]
    fn utc_first_restore_crossing_minute_boundary_advances_history_before_save() {
        let night = NightWindow::try_new(22, 8).unwrap();
        // Saved snapshot at 2000-01-01 00:00 UTC (minute 0): slot 118 = 19.5°C, slot 119 = 20.0°C.
        let saved = make_saved(0);
        let mut dash = Dashboard::new(night, 0, Some(saved));
        let _ = dash.enable_boot_backlight();

        // 00:05:59 UTC (minute 5): restore saved history without outside temperature.
        let t1 = dash.tick(
            &make_sensors(None, Some(("2000-01-01", 1_000)), Some(("00:05:59", 1_000))),
            1_000,
        );
        assert_eq!(
            t1.restore_outcome,
            Some(RestoreOutcome::Restored {
                gap_minutes: 5,
                sample_count: 3,
            })
        );
        assert_eq!(t1.save_trend, None);
        assert_eq!(dash.trend().get(114), Some(Some(200)));

        // 1 second later at 00:06:00 UTC (minute 6): first live temp 21.0°C arrives.
        // Because UTC crossed minute 5 -> 6, history must advance by 1 slot so 20.0°C
        // sits at index 113 (6 minutes old) rather than 114 (5 minutes old).
        let t2 = dash.tick(
            &make_sensors(
                Some(21.0),
                Some(("2000-01-01", 1_000)),
                Some(("00:05:59", 1_000)),
            ),
            2_000,
        );
        assert_eq!(t2.clock.utc_minute, Some(6));
        assert_eq!(dash.trend().get(112), Some(Some(195)));
        assert_eq!(dash.trend().get(113), Some(Some(200)));
        assert_eq!(dash.trend().get(118), Some(None));
        assert_eq!(dash.trend().get(119), Some(Some(210)));

        let persisted = t2
            .save_trend
            .expect("crossing minute boundary with first live temp must persist");
        assert_eq!(persisted.utc_minute, 6);
        assert_eq!(persisted.samples[113], Some(200));
        assert_eq!(persisted.samples[119], Some(210));
    }

    #[test]
    fn dashboard_reconciles_utc_midnight_rollover_for_persisted_timestamps() {
        let night = NightWindow::try_new(22, 8).unwrap();

        // Order 1: 00:00 arrives before date 2000-01-02 -> persisted utc_minute must be 1440 (not 0).
        let mut dash1 = Dashboard::new(night, 0, None);
        let _ = dash1.enable_boot_backlight();

        let t1 = dash1.tick(
            &make_sensors(
                Some(18.0),
                Some(("2000-01-01", 1_000)),
                Some(("23:59", 1_000)),
            ),
            1_000,
        );
        assert_eq!(t1.save_trend.as_ref().map(|s| s.utc_minute), Some(1439));

        let t2 = dash1.tick(
            &make_sensors(
                Some(17.8),
                Some(("2000-01-01", 1_000)),
                Some(("00:00", 61_000)),
            ),
            61_000,
        );
        assert_eq!(t2.clock.utc_minute, Some(1440));
        assert_eq!(t2.clock.date_text, "SUN, 02 JAN");
        assert_eq!(t2.save_trend.as_ref().map(|s| s.utc_minute), Some(1440));

        // Subsequent date arrival converges cleanly.
        let t3 = dash1.tick(
            &make_sensors(
                Some(17.6),
                Some(("2000-01-02", 65_000)),
                Some(("00:01", 121_000)),
            ),
            121_000,
        );
        assert_eq!(t3.save_trend.as_ref().map(|s| s.utc_minute), Some(1441));

        // Order 2: date 2000-01-02 arrives before 00:00 -> persisted utc_minute stays 1439 (not 2879).
        let mut dash2 = Dashboard::new(night, 0, None);
        let _ = dash2.enable_boot_backlight();

        let _ = dash2.tick(
            &make_sensors(
                Some(18.0),
                Some(("2000-01-01", 1_000)),
                Some(("23:58:50", 1_000)),
            ),
            1_000,
        );
        let early_date = dash2.tick(
            &make_sensors(
                Some(17.9),
                Some(("2000-01-02", 61_000)),
                Some(("23:59:50", 60_500)),
            ),
            61_000,
        );
        assert_eq!(early_date.clock.utc_minute, Some(1439));
        assert_eq!(
            early_date.save_trend.as_ref().map(|s| s.utc_minute),
            Some(1439)
        );
    }

    #[test]
    fn cold_boot_around_midnight_holds_pending_restore_until_date_converges() {
        let night = NightWindow::try_new(22, 8).unwrap();
        // Last saved snapshot before reboot: 2000-01-01 23:59 UTC (minute 1439).
        let saved = make_saved(1439);
        let mut dash = Dashboard::new(night, 0, Some(saved));
        let _ = dash.enable_boot_backlight();

        // Reboot connects after 12s: retained date is still 2000-01-01 while time is 00:00
        // (calculated gap = -1439). Must NOT discard history or request a minute-0 flash save.
        let t1 = dash.tick(
            &make_sensors(
                Some(20.5),
                Some(("2000-01-01", 12_000)),
                Some(("00:00", 12_000)),
            ),
            12_000,
        );
        assert_eq!(t1.restore_outcome, None);
        assert_eq!(t1.save_trend, None);
        assert!(dash.has_pending_restore());

        // Even past RESTORE_DEFER_MS (t = 16s), midnight grace still protects pending_restore.
        let t2 = dash.tick(
            &make_sensors(
                Some(20.5),
                Some(("2000-01-01", 12_000)),
                Some(("00:00", 12_000)),
            ),
            16_000,
        );
        assert_eq!(t2.restore_outcome, None);
        assert_eq!(t2.save_trend, None);
        assert!(dash.has_pending_restore());

        // Corrected date 2000-01-02 arrives 5s after initial pair (t = 17s) -> gap = +1, restored!
        let t3 = dash.tick(
            &make_sensors(
                Some(20.5),
                Some(("2000-01-02", 17_000)),
                Some(("00:00", 12_000)),
            ),
            17_000,
        );
        assert!(!dash.has_pending_restore());
        assert_eq!(t3.clock.utc_minute, Some(1440));
        assert_eq!(
            t3.restore_outcome,
            Some(RestoreOutcome::Restored {
                gap_minutes: 1,
                sample_count: 4,
            })
        );
        assert_eq!(dash.trend().get(118), Some(Some(200)));
        assert_eq!(dash.trend().get(119), Some(Some(205)));
    }

    #[test]
    fn cold_boot_midnight_grace_expires_and_discards_if_date_never_corrects() {
        let night = NightWindow::try_new(22, 8).unwrap();
        let saved = make_saved(1439);
        let mut dash = Dashboard::new(night, 0, Some(saved));
        let _ = dash.enable_boot_backlight();

        let t1 = dash.tick(
            &make_sensors(
                Some(20.5),
                Some(("2000-01-01", 1_000)),
                Some(("00:00", 1_000)),
            ),
            1_000,
        );
        assert_eq!(t1.restore_outcome, None);
        assert_eq!(t1.save_trend, None);

        // Once MIDNIGHT_RESTORE_GRACE_MS elapses without correction, cleanly discard & record live.
        let t_expire = 1_000 + MIDNIGHT_RESTORE_GRACE_MS;
        let t2 = dash.tick(
            &make_sensors(
                Some(20.5),
                Some(("2000-01-01", 1_000)),
                Some(("00:00", 1_000)),
            ),
            t_expire,
        );
        assert!(!dash.has_pending_restore());
        assert_eq!(
            t2.restore_outcome,
            Some(RestoreOutcome::Discarded {
                gap_minutes: -1439,
                saved_utc_minute: 1439,
                now_utc_minute: 0,
            })
        );
        assert_eq!(dash.trend().sample_count(), 1);
        assert_eq!(t2.save_trend.as_ref().map(|s| s.utc_minute), Some(0));
    }

    #[test]
    fn utc_first_restore_with_delayed_first_temp_preserves_exact_utc_alignment() {
        let night = NightWindow::try_new(22, 8).unwrap();
        let saved = make_saved(0);
        let mut dash = Dashboard::new(night, 0, Some(saved));
        let _ = dash.enable_boot_backlight();

        // 00:05:59 UTC (minute 5): restore without temperature.
        let _ = dash.tick(
            &make_sensors(None, Some(("2000-01-01", 1_000)), Some(("00:05:59", 1_000))),
            1_000,
        );
        assert_eq!(dash.trend().get(114), Some(Some(200)));

        // Regular 1s ticks with no temp until 00:06:58 (t = 60s), then a +1s clock correction
        // arrives at t = 61s putting UTC at 00:07:00 (minute 7) alongside the first live temp.
        for sec in 2..=60_u64 {
            let tick = dash.tick(
                &make_sensors(None, Some(("2000-01-01", 1_000)), Some(("00:05:59", 1_000))),
                sec * 1_000,
            );
            assert_eq!(tick.save_trend, None);
        }

        let t61 = dash.tick(
            &make_sensors(
                Some(21.0),
                Some(("2000-01-01", 1_000)),
                Some(("00:07:00", 61_000)),
            ),
            61_000,
        );
        assert_eq!(t61.clock.utc_minute, Some(7));
        assert_eq!(dash.trend().get(111), Some(Some(195)));
        assert_eq!(dash.trend().get(112), Some(Some(200)));
        assert_eq!(dash.trend().get(119), Some(Some(210)));
        let persisted = t61.save_trend.expect("must persist aligned minute-7 trend");
        assert_eq!(persisted.utc_minute, 7);
        assert_eq!(persisted.samples[112], Some(200));
        assert_eq!(persisted.samples[119], Some(210));
    }
}
