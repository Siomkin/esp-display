//! Stateful dashboard controller unifying clock, auto night-mode backlight,
//! 2-hour outside-temperature trend polling, and flash-restore reconciliation.
//!
//! Pure `no_std` with zero hardware dependencies so the complete 1 Hz UI orchestration
//! can be tested deterministically on the host.

use crate::backlight::{BacklightController, NightWindow};
use crate::clock::{CivilDate, ClockSnapshot, ClockTracker, Stamped, TimeOfDay};
use crate::sensors::SensorSnapshot;
use crate::trend::{TREND_CAPACITY, TrendBuffer};
use crate::trend_store::SavedTrend;

/// Window after boot during which live trend polling is deferred while waiting for
/// retained UTC date/time MQTT messages to reconcile a saved flash trend snapshot.
pub const RESTORE_DEFER_MS: u64 = 15_000;

/// Bounded reconciliation window during which a cold-boot `pending_restore` is held
/// (and conflicting persistence writes are suppressed) when the initial UTC timestamp
/// indicates a plausible ±1 day skew around UTC midnight.
///
/// Sized to `75 s` to span a full `60 s` `"HH:MM"` MQTT publish cadence plus jitter.
pub const MIDNIGHT_RESTORE_GRACE_MS: u64 = 75_000;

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

/// Lifecycle state for reconciling a flash-persisted trend snapshot at boot.
#[derive(Debug, Clone, PartialEq, Eq)]
enum RestoreState {
    /// Waiting for initial UTC date/time arrival.
    AwaitingUtc(SavedTrend),
    /// Holding the saved snapshot through a bounded grace window because the initial
    /// cold-boot UTC pair indicates a plausible ±1 day midnight skew.
    Reconciling { saved: SavedTrend, started_ms: u64 },
    /// Grace window expired while the cold-boot `(date, time)` pair was still skewed;
    /// keep `ClockTracker`'s rollover anchor clear and suppress flash persistence until
    /// a trustworthy clock observation resolves the skew.
    AwaitingTrustedClock {
        saved_utc_minute: i32,
        untrusted_date: Option<Stamped<CivilDate>>,
        untrusted_time: Option<Stamped<TimeOfDay>>,
    },
    /// Flash restore and cold-boot clock trust are complete.
    Complete,
}

/// Pure domain controller for the weather station's 1 Hz display, backlight, and trend loop.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Dashboard {
    backlight: BacklightController,
    display_boot_state: DisplayBootState,
    clock: ClockTracker,
    trend: TrendBuffer,
    tz_offset_hours: i8,
    restore_state: RestoreState,
}

impl Dashboard {
    /// Creates a new dashboard controller initialized in [`DisplayBootState::AwaitingFirstFrame`].
    #[must_use]
    pub fn new(
        night_window: NightWindow,
        tz_offset_hours: i8,
        pending_restore: Option<SavedTrend>,
    ) -> Self {
        let restore_state = match pending_restore {
            Some(saved) => RestoreState::AwaitingUtc(saved),
            None => RestoreState::Complete,
        };
        Self {
            backlight: BacklightController::new(night_window),
            display_boot_state: DisplayBootState::AwaitingFirstFrame,
            clock: ClockTracker::new(),
            trend: TrendBuffer::new(),
            tz_offset_hours,
            restore_state,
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
        // midnight relative to the saved snapshot, keep the initial UTC pair provisional
        // (clearing ClockTracker's anchor so an inconsistent pair cannot trigger a false
        // +1 day rollover when 00:00 arrives) and suppress conflicting flash saves for a
        // bounded grace window.
        let prev_restore_state =
            core::mem::replace(&mut self.restore_state, RestoreState::Complete);
        match (clock.utc_minute, prev_restore_state) {
            (Some(now_utc_minute), RestoreState::AwaitingUtc(saved)) => {
                if is_plausible_midnight_skew(saved.utc_minute, now_utc_minute) {
                    self.clock.clear_utc_anchor();
                    self.restore_state = RestoreState::Reconciling {
                        saved,
                        started_ms: now_ms,
                    };
                } else {
                    restore_outcome = Some(self.finalize_restore(
                        &saved,
                        now_utc_minute,
                        sensors.temp_outside,
                        now_ms,
                    ));
                }
            }
            (Some(now_utc_minute), RestoreState::Reconciling { saved, started_ms }) => {
                let still_skewed = is_plausible_midnight_skew(saved.utc_minute, now_utc_minute);
                if still_skewed && now_ms.saturating_sub(started_ms) < MIDNIGHT_RESTORE_GRACE_MS {
                    self.clock.clear_utc_anchor();
                    self.restore_state = RestoreState::Reconciling { saved, started_ms };
                } else {
                    restore_outcome = Some(self.finalize_restore(
                        &saved,
                        now_utc_minute,
                        sensors.temp_outside,
                        now_ms,
                    ));
                    if still_skewed {
                        // Grace expired with unresolved midnight skew: do not commit this
                        // suspicious timestamp as a trusted rollover anchor or persist it
                        // until a fresh non-skewed clock observation arrives.
                        self.clock.clear_utc_anchor();
                        self.restore_state = RestoreState::AwaitingTrustedClock {
                            saved_utc_minute: saved.utc_minute,
                            untrusted_date: sensors.system_date,
                            untrusted_time: sensors.system_time,
                        };
                    }
                }
            }
            (
                Some(now_utc_minute),
                RestoreState::AwaitingTrustedClock {
                    saved_utc_minute,
                    untrusted_date,
                    untrusted_time,
                },
            ) => {
                let unchanged_pair =
                    sensors.system_date == untrusted_date && sensors.system_time == untrusted_time;
                let still_skewed_same_date = sensors.system_date == untrusted_date
                    && is_plausible_midnight_skew(saved_utc_minute, now_utc_minute);
                if unchanged_pair || still_skewed_same_date {
                    self.clock.clear_utc_anchor();
                    self.restore_state = RestoreState::AwaitingTrustedClock {
                        saved_utc_minute,
                        untrusted_date,
                        untrusted_time,
                    };
                }
            }
            (None, RestoreState::Reconciling { saved, started_ms }) => {
                if now_ms.saturating_sub(started_ms) < MIDNIGHT_RESTORE_GRACE_MS {
                    self.restore_state = RestoreState::Reconciling { saved, started_ms };
                } else {
                    self.restore_state = RestoreState::AwaitingUtc(saved);
                }
            }
            (None, RestoreState::AwaitingTrustedClock { .. }) => {}
            (None, state) => {
                self.restore_state = state;
            }
            (Some(_), RestoreState::Complete) => {}
        }

        // Defer live polling briefly at boot while waiting for retained UTC time (or while
        // holding a pending restore across a cold-boot midnight skew grace window).
        let defer_poll = match self.restore_state {
            RestoreState::AwaitingUtc(_) => now_ms < RESTORE_DEFER_MS,
            RestoreState::Reconciling { .. } => true,
            RestoreState::AwaitingTrustedClock { .. } | RestoreState::Complete => false,
        };
        if !defer_poll
            && self
                .trend
                .poll_with_utc(sensors.temp_outside, now_ms, clock.utc_minute)
        {
            if self.trend.revision() >= 2
                && matches!(self.restore_state, RestoreState::AwaitingUtc(_))
            {
                self.restore_state = RestoreState::Complete;
                restore_outcome = Some(RestoreOutcome::DroppedForLiveData);
            }
            if !matches!(
                self.restore_state,
                RestoreState::AwaitingTrustedClock { .. }
            ) && let Some(utc_minute) = clock.utc_minute
            {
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

    /// Returns `true` if a flash-persisted trend snapshot is still waiting for UTC arrival
    /// or cold-boot midnight reconciliation.
    #[must_use]
    pub const fn has_pending_restore(&self) -> bool {
        matches!(
            self.restore_state,
            RestoreState::AwaitingUtc(_) | RestoreState::Reconciling { .. }
        )
    }

    fn finalize_restore(
        &mut self,
        saved: &SavedTrend,
        now_utc_minute: i32,
        temp_outside: Option<f32>,
        now_ms: u64,
    ) -> RestoreOutcome {
        let gap_minutes = now_utc_minute.saturating_sub(saved.utc_minute);
        if self.trend.reconcile_saved(
            &saved.samples,
            gap_minutes,
            temp_outside,
            now_ms,
            now_utc_minute,
        ) {
            RestoreOutcome::Restored {
                gap_minutes,
                sample_count: self.trend.sample_count(),
            }
        } else {
            RestoreOutcome::Discarded {
                gap_minutes,
                saved_utc_minute: saved.utc_minute,
                now_utc_minute,
            }
        }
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

    // Includes both `23:xx` on `D + 1` and `00:xx` on `D + 2` when monotonic counting
    // ticks `23:59:58 + elapsed` across midnight before the `00:00` MQTT message arrives.
    let near_midnight = minute_of_day >= MINUTES_PER_DAY - MIDNIGHT_SKEW_WINDOW_MINUTES
        || minute_of_day < MIDNIGHT_SKEW_WINDOW_MINUTES;
    let early_date_before_midnight = near_midnight
        && gap.saturating_sub(MINUTES_PER_DAY) >= 0
        && gap.saturating_sub(MINUTES_PER_DAY) < TREND_CAPACITY as i32;

    stale_date_after_midnight || early_date_before_midnight
}
