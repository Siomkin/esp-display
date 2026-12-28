//! Gregorian calendar arithmetic and stateless UTC-to-local clock evaluation.

use crate::clock::types::{CLOCK_STALE_MS, CivilDate, DATE_STALE_MS, Stamped, TimeOfDay};

pub(super) const SECONDS_PER_DAY: i64 = 86_400;

/// Days between `1970-01-01` and the trend-persistence epoch `2000-01-01`.
const DAYS_2000_01_01: i64 = days_from_civil(2000, 1, 1);

/// Stateless result of converting fresh UTC MQTT time/date readings into local time.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct LocalClock {
    /// Local time of day, or `None` if no fresh time is available.
    pub time: Option<TimeOfDay>,
    /// Local calendar date, or `None` if either time or date is missing or stale.
    pub date: Option<CivilDate>,
}

impl LocalClock {
    /// Returns the resolved local hour (`0..=23`), if fresh time is available.
    #[must_use]
    pub const fn local_hour(self) -> Option<u8> {
        match self.time {
            Some(t) => Some(t.hour()),
            None => None,
        }
    }
}

/// Returns `true` if `year` is a leap year in the proleptic Gregorian calendar.
#[must_use]
pub const fn is_leap_year(year: i32) -> bool {
    (year % 4 == 0) && (year % 100 != 0 || year % 400 == 0)
}

/// Returns the number of days in `month` (`1..=12`) for `year`, or `0` for invalid months.
#[must_use]
pub const fn days_in_month(year: i32, month: u8) -> u8 {
    match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 => {
            if is_leap_year(year) {
                29
            } else {
                28
            }
        }
        _ => 0,
    }
}

/// Converts a Gregorian `(year, month, day)` to signed days since `1970-01-01`.
///
/// Uses Howard Hinnant's branchless civil-from/to-days algorithm.
#[must_use]
pub const fn days_from_civil(year: i32, month: u8, day: u8) -> i64 {
    let y = (year as i64) - if month <= 2 { 1 } else { 0 };
    let era = y.div_euclid(400);
    let yoe = y.rem_euclid(400);
    let m = month as i64;
    let d = day as i64;
    let doy = (153 * (m + if m > 2 { -3 } else { 9 }) + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

/// Converts signed days since `1970-01-01` into a Gregorian [`CivilDate`].
///
/// Uses Howard Hinnant's branchless civil-from-days algorithm.
#[must_use]
pub const fn civil_from_days(days_since_epoch: i64) -> CivilDate {
    let z = days_since_epoch + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = mp + if mp < 10 { 3 } else { -9 };
    let year = y + if m <= 2 { 1 } else { 0 };
    CivilDate::from_validated_parts(year as i32, m as u8, d as u8)
}

/// Computes local time and date from optional timestamped UTC MQTT readings.
///
/// - Time advances by `(now_ms - utc_time.updated_at_ms) / 1000` seconds.
/// - When `utc_time` is absent or stale (`>= CLOCK_STALE_MS`), both fields are `None`.
/// - When `utc_time` is fresh but `utc_date` is absent or stale (`>= DATE_STALE_MS`),
///   `time` wraps modulo 24 hours with `tz_offset_hours` applied and `date` is `None`.
#[must_use]
pub const fn evaluate_local_clock(
    utc_time: Option<Stamped<TimeOfDay>>,
    utc_date: Option<Stamped<CivilDate>>,
    now_ms: u64,
    tz_offset_hours: i8,
) -> LocalClock {
    let Some(t_stamped) = utc_time else {
        return LocalClock {
            time: None,
            date: None,
        };
    };
    if !t_stamped.is_fresh(now_ms, CLOCK_STALE_MS) {
        return LocalClock {
            time: None,
            date: None,
        };
    }

    let elapsed_s = (now_ms.saturating_sub(t_stamped.updated_at_ms) / 1000) as i64;
    let offset_s = (tz_offset_hours as i64) * 3600;
    let time_s = t_stamped.value.seconds_since_midnight();

    let fresh_date = match utc_date {
        Some(d_stamped) if d_stamped.is_fresh(now_ms, DATE_STALE_MS) => Some(d_stamped.value),
        _ => None,
    };

    if let Some(date) = fresh_date {
        let utc_days = days_from_civil(date.year(), date.month(), date.day());
        let local_total_s = utc_days * SECONDS_PER_DAY + time_s + elapsed_s + offset_s;
        let local_days = local_total_s.div_euclid(SECONDS_PER_DAY);
        let sec_of_day = local_total_s.rem_euclid(SECONDS_PER_DAY);
        LocalClock {
            time: Some(TimeOfDay::from_sec_of_day(sec_of_day)),
            date: Some(civil_from_days(local_days)),
        }
    } else {
        let sec_of_day = (time_s + elapsed_s + offset_s).rem_euclid(SECONDS_PER_DAY);
        LocalClock {
            time: Some(TimeOfDay::from_sec_of_day(sec_of_day)),
            date: None,
        }
    }
}

/// Computes whole minutes since `2000-01-01 00:00 UTC` when both UTC time and date are fresh.
///
/// Advances by `(now_ms - utc_time.updated_at_ms) / 1000` elapsed seconds. Returns `None`
/// if either `utc_time` (`>= CLOCK_STALE_MS`) or `utc_date` (`>= DATE_STALE_MS`) is missing
/// or stale, or if the result would overflow `i32`.
#[must_use]
pub const fn evaluate_utc_minute(
    utc_time: Option<Stamped<TimeOfDay>>,
    utc_date: Option<Stamped<CivilDate>>,
    now_ms: u64,
) -> Option<i32> {
    let Some(t_stamped) = utc_time else {
        return None;
    };
    if !t_stamped.is_fresh(now_ms, CLOCK_STALE_MS) {
        return None;
    }
    let Some(d_stamped) = utc_date else {
        return None;
    };
    if !d_stamped.is_fresh(now_ms, DATE_STALE_MS) {
        return None;
    }

    let elapsed_s = (now_ms.saturating_sub(t_stamped.updated_at_ms) / 1000) as i64;
    let time_s = t_stamped.value.seconds_since_midnight();
    let utc_days = days_from_civil(
        d_stamped.value.year(),
        d_stamped.value.month(),
        d_stamped.value.day(),
    );
    let total_s = (utc_days - DAYS_2000_01_01) * SECONDS_PER_DAY + time_s + elapsed_s;
    let minutes = total_s.div_euclid(60);
    if minutes < i32::MIN as i64 || minutes > i32::MAX as i64 {
        return None;
    }
    Some(minutes as i32)
}
