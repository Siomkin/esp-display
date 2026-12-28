//! Stateful clock tracker with preserved display date/hour and UTC midnight reconciliation.

use crate::clock::calendar::{
    SECONDS_PER_DAY, civil_from_days, days_from_civil, evaluate_local_clock, evaluate_utc_minute,
};
use crate::clock::types::{
    CLOCK_STALE_MS, CivilDate, DATE_PLACEHOLDER, DATE_STALE_MS, Stamped, TIME_PLACEHOLDER,
    TimeOfDay,
};
use crate::text::FixedStr;

/// Window on either side of UTC midnight (`00:00..00:59` and `23:00..23:59`) during which
/// an out-of-order `system_date` / `system_time` MQTT update can skew the combined date by ±1 day.
const MIDNIGHT_SKEW_WINDOW_SECS: i64 = 60 * 60;

/// Maximum clock drift / `HH:MM` quantization tolerance when matching a ±1 day midnight skew.
const MAX_ROLLOVER_DRIFT_SECS: i64 = 30 * 60;

/// Rendered clock strings, tracked local hour, and UTC minute timestamp for UI and persistence.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClockSnapshot {
    /// Formatted `HH:MM` local time or `"--:--"`.
    pub time_text: FixedStr<8>,
    /// Formatted `"DAY, DD MON"` local date or preserved previous date text.
    pub date_text: FixedStr<16>,
    /// Most recently known local hour (`0..=23`), kept across transient clock outages.
    pub local_hour: Option<u8>,
    /// Whole minutes since `2000-01-01 00:00 UTC` when both UTC time and date are fresh.
    pub utc_minute: Option<i32>,
}

/// Previously resolved UTC instant used to reconcile ±1 day skew across UTC midnight
/// when `system_date` and `system_time` MQTT messages arrive independently.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct UtcAnchor {
    /// Reconciled UTC seconds since `1970-01-01 00:00:00 UTC`.
    utc_secs: i64,
    /// Monotonic millisecond timestamp when `utc_secs` was evaluated.
    at_ms: u64,
}

/// Established rollover day correction bound to a specific `Stamped<CivilDate>` reading
/// so a delayed date topic does not snap backward once the midnight window passes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct DateRolloverCorrection {
    source_date: Stamped<CivilDate>,
    day_offset: i64,
}

/// Stateful clock formatter that preserves the last displayed date and local hour
/// when date or time messages are temporarily absent, and reconciles ±1 day UTC midnight
/// skew when `system_date` and `system_time` update in either order over MQTT.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClockTracker {
    last_date_text: FixedStr<16>,
    last_local_hour: Option<u8>,
    last_utc: Option<UtcAnchor>,
    date_correction: Option<DateRolloverCorrection>,
}

impl ClockTracker {
    /// Creates a new tracker initialized with the date placeholder and unknown local hour.
    #[must_use]
    pub fn new() -> Self {
        let last_date_text = FixedStr::try_from_str(DATE_PLACEHOLDER)
            .expect("DATE_PLACEHOLDER fits inside FixedStr<16>");
        Self {
            last_date_text,
            last_local_hour: None,
            last_utc: None,
            date_correction: None,
        }
    }

    /// Evaluates UTC time/date readings at `now_ms`, reconciling independent UTC midnight
    /// message ordering and updating preserved date/hour state.
    #[must_use]
    pub fn update(
        &mut self,
        utc_time: Option<Stamped<TimeOfDay>>,
        utc_date: Option<Stamped<CivilDate>>,
        now_ms: u64,
        tz_offset_hours: i8,
    ) -> ClockSnapshot {
        let reconciled_date = self.reconcile_utc_date(utc_time, utc_date, now_ms);
        let resolved = evaluate_local_clock(utc_time, reconciled_date, now_ms, tz_offset_hours);

        let time_text = match resolved.time {
            Some(t) => {
                self.last_local_hour = Some(t.hour());
                t.format_hm()
            }
            None => FixedStr::try_from_str(TIME_PLACEHOLDER)
                .expect("TIME_PLACEHOLDER fits inside FixedStr<8>"),
        };

        if let Some(d) = resolved.date {
            self.last_date_text = d.format_display();
        }

        let utc_minute = evaluate_utc_minute(utc_time, reconciled_date, now_ms);

        ClockSnapshot {
            time_text,
            date_text: self.last_date_text.clone(),
            local_hour: self.last_local_hour,
            utc_minute,
        }
    }

    /// Clears any provisional UTC rollover anchor and date correction.
    ///
    /// Used by the dashboard while cold-boot midnight reconciliation is still provisional
    /// so an inconsistent retained `(date, time)` pair cannot poison subsequent midnight
    /// rollover detection.
    pub fn clear_utc_anchor(&mut self) {
        self.last_utc = None;
        self.date_correction = None;
    }

    /// Reconciles ±1 day skew when `system_date` and `system_time` MQTT topics straddle
    /// UTC midnight in either arrival order, preserving an established rollover correction
    /// for that `Stamped<CivilDate>` until a newer date arrives or expires (even across
    /// temporary `system_time` outages).
    fn reconcile_utc_date(
        &mut self,
        utc_time: Option<Stamped<TimeOfDay>>,
        utc_date: Option<Stamped<CivilDate>>,
        now_ms: u64,
    ) -> Option<Stamped<CivilDate>> {
        // Date corrections belong to a specific fresh `Stamped<CivilDate>` (25h lifetime)
        // and must survive transient `system_time` outages (1h lifetime).
        match utc_date {
            Some(d) if d.is_fresh(now_ms, DATE_STALE_MS) => {
                if let Some(corr) = self.date_correction
                    && corr.source_date != d
                {
                    self.date_correction = None;
                }
            }
            _ => {
                self.date_correction = None;
            }
        }

        let Some(t_stamped) = utc_time else {
            self.last_utc = None;
            return utc_date;
        };
        if !t_stamped.is_fresh(now_ms, CLOCK_STALE_MS) {
            self.last_utc = None;
            return utc_date;
        }
        let d_stamped = utc_date?;
        if !d_stamped.is_fresh(now_ms, DATE_STALE_MS) {
            return utc_date;
        }

        let elapsed_s = (now_ms.saturating_sub(t_stamped.updated_at_ms) / 1000) as i64;
        let time_s = t_stamped.value.seconds_since_midnight();
        let raw_utc_days = days_from_civil(
            d_stamped.value.year(),
            d_stamped.value.month(),
            d_stamped.value.day(),
        );

        // Preserve any established rollover offset bound to this exact stamped date reading.
        // A positive offset (delayed date after midnight) persists until a newer date arrives
        // or expires; a negative offset (early date before midnight) applies only while the
        // time payload is still pre-midnight AND within one skew window of receiving that date
        // so it cannot resurrect 23 hours later after a time outage.
        let mut day_offset = match self.date_correction {
            Some(corr) if corr.source_date == d_stamped => {
                let neg_expired = corr.day_offset < 0
                    && (time_s < SECONDS_PER_DAY - MIDNIGHT_SKEW_WINDOW_SECS
                        || now_ms.saturating_sub(corr.source_date.updated_at_ms)
                            >= (MIDNIGHT_SKEW_WINDOW_SECS as u64) * 1_000);
                if neg_expired { 0 } else { corr.day_offset }
            }
            _ => 0,
        };

        let candidate_utc_s = (raw_utc_days + day_offset) * SECONDS_PER_DAY + time_s + elapsed_s;
        if let Some(anchor) = self.last_utc
            && now_ms.saturating_sub(anchor.at_ms) < CLOCK_STALE_MS
        {
            let expected_utc_s =
                anchor.utc_secs + (now_ms.saturating_sub(anchor.at_ms) / 1000) as i64;
            let delta_s = candidate_utc_s - expected_utc_s;

            // Order 1: `00:xx` time arrived before the updated UTC date (`D + 1`).
            if time_s < MIDNIGHT_SKEW_WINDOW_SECS
                && d_stamped.updated_at_ms < t_stamped.updated_at_ms
                && (delta_s + SECONDS_PER_DAY).abs() <= MAX_ROLLOVER_DRIFT_SECS
            {
                day_offset += 1;
            }
            // Order 2: New UTC date (`D + 1`) arrived before `time` rolled past `00:00`.
            else if time_s >= SECONDS_PER_DAY - MIDNIGHT_SKEW_WINDOW_SECS
                && d_stamped.updated_at_ms != t_stamped.updated_at_ms
                && (delta_s - SECONDS_PER_DAY).abs() <= MAX_ROLLOVER_DRIFT_SECS
            {
                day_offset -= 1;
            }
        }

        self.date_correction = if day_offset == 0 {
            None
        } else {
            Some(DateRolloverCorrection {
                source_date: d_stamped,
                day_offset,
            })
        };

        let reconciled_days = raw_utc_days + day_offset;
        self.last_utc = Some(UtcAnchor {
            utc_secs: reconciled_days * SECONDS_PER_DAY + time_s + elapsed_s,
            at_ms: now_ms,
        });

        Some(Stamped::new(
            civil_from_days(reconciled_days),
            d_stamped.updated_at_ms,
        ))
    }

    /// Returns the most recently known local hour (`0..=23`), if any.
    #[must_use]
    pub const fn last_local_hour(&self) -> Option<u8> {
        self.last_local_hour
    }
}

impl Default for ClockTracker {
    fn default() -> Self {
        Self::new()
    }
}
