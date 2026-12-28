//! UTC date/time parsing, Gregorian calendar arithmetic, local-time counting, and formatting.

use core::error::Error;
use core::fmt::{self, Write as _};
use core::str::FromStr;

use crate::text::FixedStr;

/// Duration (60 minutes) without a time message after which the clock is stale.
pub const CLOCK_STALE_MS: u64 = 60 * 60 * 1000;

/// Duration (25 hours) without a date message after which the date is stale.
pub const DATE_STALE_MS: u64 = 25 * 60 * 60 * 1000;

/// Placeholder displayed when no fresh time is available.
pub const TIME_PLACEHOLDER: &str = "--:--";

/// Placeholder displayed before any local date has been computed.
pub const DATE_PLACEHOLDER: &str = "---, -- ---";

/// Minimum allowed timezone offset in whole hours (UTC-12).
pub const MIN_TIMEZONE_OFFSET_HOURS: i8 = -12;

/// Maximum allowed timezone offset in whole hours (UTC+14).
pub const MAX_TIMEZONE_OFFSET_HOURS: i8 = 14;

const SECONDS_PER_DAY: i64 = 86_400;

/// Window on either side of UTC midnight (`00:00..00:59` and `23:00..23:59`) during which
/// an out-of-order `system_date` / `system_time` MQTT update can skew the combined date by ±1 day.
const MIDNIGHT_SKEW_WINDOW_SECS: i64 = 60 * 60;

/// Maximum clock drift / `HH:MM` quantization tolerance when matching a ±1 day midnight skew.
const MAX_ROLLOVER_DRIFT_SECS: i64 = 30 * 60;

/// Days between `1970-01-01` and the trend-persistence epoch `2000-01-01`.
const DAYS_2000_01_01: i64 = days_from_civil(2000, 1, 1);

const MONTH_ABBREVS: [&str; 12] = [
    "JAN", "FEB", "MAR", "APR", "MAY", "JUN", "JUL", "AUG", "SEP", "OCT", "NOV", "DEC",
];

/// A value tagged with the monotonic millisecond timestamp at which it was recorded.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Stamped<T> {
    /// Recorded value.
    pub value: T,
    /// Monotonic timestamp in milliseconds when the value was received.
    pub updated_at_ms: u64,
}

impl<T> Stamped<T> {
    /// Creates a new timestamped value.
    #[must_use]
    pub const fn new(value: T, updated_at_ms: u64) -> Self {
        Self {
            value,
            updated_at_ms,
        }
    }

    /// Returns `true` while fewer than `stale_ms` milliseconds have elapsed since `updated_at_ms`.
    #[must_use]
    pub const fn is_fresh(&self, now_ms: u64, stale_ms: u64) -> bool {
        now_ms.saturating_sub(self.updated_at_ms) < stale_ms
    }
}

/// Day of the week.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Weekday {
    /// Sunday.
    Sun,
    /// Monday.
    Mon,
    /// Tuesday.
    Tue,
    /// Wednesday.
    Wed,
    /// Thursday.
    Thu,
    /// Friday.
    Fri,
    /// Saturday.
    Sat,
}

impl Weekday {
    /// Returns the uppercase 3-letter English abbreviation (`"MON"`, `"SAT"`, etc.).
    #[must_use]
    pub const fn as_upper_str(self) -> &'static str {
        match self {
            Self::Sun => "SUN",
            Self::Mon => "MON",
            Self::Tue => "TUE",
            Self::Wed => "WED",
            Self::Thu => "THU",
            Self::Fri => "FRI",
            Self::Sat => "SAT",
        }
    }

    const fn from_days_since_epoch(days: i64) -> Self {
        // 1970-01-01 was a Thursday (index 4 when Sun = 0).
        match (days + 4).rem_euclid(7) {
            0 => Self::Sun,
            1 => Self::Mon,
            2 => Self::Tue,
            3 => Self::Wed,
            4 => Self::Thu,
            5 => Self::Fri,
            _ => Self::Sat,
        }
    }
}

/// Calendar date in the proleptic Gregorian calendar (`YYYY-MM-DD`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct CivilDate {
    year: i32,
    month: u8,
    day: u8,
}

impl CivilDate {
    /// Validates and constructs a Gregorian calendar date.
    ///
    /// # Errors
    ///
    /// Returns [`ParseDateError`] if `month` is outside `1..=12` or `day` is not a
    /// valid day for `(year, month)`.
    pub const fn try_new(year: i32, month: u8, day: u8) -> Result<Self, ParseDateError> {
        if month < 1 || month > 12 {
            return Err(ParseDateError::InvalidMonth);
        }
        let max_day = days_in_month(year, month);
        if day < 1 || day > max_day {
            return Err(ParseDateError::InvalidDay);
        }
        Ok(Self { year, month, day })
    }

    /// Returns the Gregorian year (e.g. `2026`).
    #[must_use]
    pub const fn year(self) -> i32 {
        self.year
    }

    /// Returns the month in `1..=12`.
    #[must_use]
    pub const fn month(self) -> u8 {
        self.month
    }

    /// Returns the day of month in `1..=31`.
    #[must_use]
    pub const fn day(self) -> u8 {
        self.day
    }

    /// Returns the weekday for this Gregorian date.
    #[must_use]
    pub const fn weekday(self) -> Weekday {
        Weekday::from_days_since_epoch(days_from_civil(self.year, self.month, self.day))
    }

    /// Formats this date as uppercase `"DAY, DD MON"` (for example `"SAT, 26 SEP"`).
    #[must_use]
    pub fn format_display(self) -> FixedStr<16> {
        let mut out = FixedStr::new();
        let weekday = self.weekday().as_upper_str();
        let month_idx = usize::from(self.month.saturating_sub(1));
        let month = MONTH_ABBREVS.get(month_idx).copied().unwrap_or("---");
        let _ = write!(out, "{weekday}, {:02} {month}", self.day);
        out
    }
}

impl FromStr for CivilDate {
    type Err = ParseDateError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        let trimmed = s.trim_ascii();
        let mut parts = trimmed.split('-');
        let year_str = parts.next().ok_or(ParseDateError::InvalidFormat)?;
        let month_str = parts.next().ok_or(ParseDateError::InvalidFormat)?;
        let day_str = parts.next().ok_or(ParseDateError::InvalidFormat)?;
        if parts.next().is_some() {
            return Err(ParseDateError::InvalidFormat);
        }

        let year = parse_ascii_u16(year_str).ok_or(ParseDateError::InvalidFormat)?;
        if year_str.len() != 4 {
            return Err(ParseDateError::InvalidFormat);
        }
        let month = parse_ascii_u8(month_str).ok_or(ParseDateError::InvalidFormat)?;
        let day = parse_ascii_u8(day_str).ok_or(ParseDateError::InvalidFormat)?;

        Self::try_new(i32::from(year), month, day)
    }
}

/// Time of day (`HH:MM:SS`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct TimeOfDay {
    hour: u8,
    minute: u8,
    second: u8,
}

impl TimeOfDay {
    /// Validates and constructs a time of day.
    ///
    /// # Errors
    ///
    /// Returns [`ParseTimeError`] if any component is out of range.
    pub const fn try_new(hour: u8, minute: u8, second: u8) -> Result<Self, ParseTimeError> {
        if hour > 23 || minute > 59 || second > 59 {
            return Err(ParseTimeError::OutOfRange);
        }
        Ok(Self {
            hour,
            minute,
            second,
        })
    }

    /// Returns the hour in `0..=23`.
    #[must_use]
    pub const fn hour(self) -> u8 {
        self.hour
    }

    /// Returns the minute in `0..=59`.
    #[must_use]
    pub const fn minute(self) -> u8 {
        self.minute
    }

    /// Returns the second in `0..=59`.
    #[must_use]
    pub const fn second(self) -> u8 {
        self.second
    }

    /// Formats this time as `"HH:MM"`.
    #[must_use]
    pub fn format_hm(self) -> FixedStr<8> {
        let mut out = FixedStr::new();
        let _ = write!(out, "{:02}:{:02}", self.hour, self.minute);
        out
    }

    const fn seconds_since_midnight(self) -> i64 {
        (self.hour as i64) * 3600 + (self.minute as i64) * 60 + (self.second as i64)
    }
}

impl FromStr for TimeOfDay {
    type Err = ParseTimeError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        let trimmed = s.trim_ascii();
        let mut parts = trimmed.split(':');
        let hour_str = parts.next().ok_or(ParseTimeError::InvalidFormat)?;
        let min_str = parts.next().ok_or(ParseTimeError::InvalidFormat)?;
        let sec_str = parts.next();
        if parts.next().is_some() {
            return Err(ParseTimeError::InvalidFormat);
        }

        let hour = parse_ascii_u8(hour_str).ok_or(ParseTimeError::InvalidFormat)?;
        let minute = parse_ascii_u8(min_str).ok_or(ParseTimeError::InvalidFormat)?;
        let second = match sec_str {
            Some(sec) => parse_ascii_u8(sec).ok_or(ParseTimeError::InvalidFormat)?,
            None => 0,
        };

        Self::try_new(hour, minute, second)
    }
}

/// Error returned when parsing a `YYYY-MM-DD` date string fails.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ParseDateError {
    /// Input did not match `YYYY-MM-DD`.
    InvalidFormat,
    /// Month was outside `1..=12`.
    InvalidMonth,
    /// Day was not valid for the given year and month.
    InvalidDay,
}

impl fmt::Display for ParseDateError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidFormat => f.write_str("invalid date format, expected YYYY-MM-DD"),
            Self::InvalidMonth => f.write_str("month out of range 1..=12"),
            Self::InvalidDay => f.write_str("day out of range for month"),
        }
    }
}

impl Error for ParseDateError {}

/// Error returned when parsing an `HH:MM[:SS]` time string fails.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ParseTimeError {
    /// Input did not match `HH:MM` or `HH:MM:SS`.
    InvalidFormat,
    /// Hour, minute, or second component was out of range.
    OutOfRange,
}

impl fmt::Display for ParseTimeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidFormat => f.write_str("invalid time format, expected HH:MM[:SS]"),
            Self::OutOfRange => f.write_str("time component out of range"),
        }
    }
}

impl Error for ParseTimeError {}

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
            Some(t) => Some(t.hour),
            None => None,
        }
    }
}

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
                self.last_local_hour = Some(t.hour);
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

    /// Reconciles ±1 day skew when `system_date` and `system_time` MQTT topics straddle
    /// UTC midnight in either arrival order, preserving an established rollover correction
    /// for that `Stamped<CivilDate>` until a newer date arrives or expires.
    fn reconcile_utc_date(
        &mut self,
        utc_time: Option<Stamped<TimeOfDay>>,
        utc_date: Option<Stamped<CivilDate>>,
        now_ms: u64,
    ) -> Option<Stamped<CivilDate>> {
        let Some(t_stamped) = utc_time else {
            self.last_utc = None;
            self.date_correction = None;
            return utc_date;
        };
        if !t_stamped.is_fresh(now_ms, CLOCK_STALE_MS) {
            self.last_utc = None;
            self.date_correction = None;
            return utc_date;
        }
        let d_stamped = utc_date?;
        if !d_stamped.is_fresh(now_ms, DATE_STALE_MS) {
            self.date_correction = None;
            return utc_date;
        }

        let elapsed_s = (now_ms.saturating_sub(t_stamped.updated_at_ms) / 1000) as i64;
        let time_s = t_stamped.value.seconds_since_midnight();
        let raw_utc_days = days_from_civil(
            d_stamped.value.year,
            d_stamped.value.month,
            d_stamped.value.day,
        );

        // Preserve any established rollover offset bound to this exact stamped date reading.
        // A positive offset (delayed date after midnight) persists until a newer date arrives
        // or expires; a negative offset (early date before midnight) applies only while the
        // time payload is still pre-midnight.
        let mut day_offset = match self.date_correction {
            Some(corr) if corr.source_date == d_stamped => {
                if corr.day_offset < 0 && time_s < SECONDS_PER_DAY - MIDNIGHT_SKEW_WINDOW_SECS {
                    0
                } else {
                    corr.day_offset
                }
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
    CivilDate {
        year: year as i32,
        month: m as u8,
        day: d as u8,
    }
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
        let utc_days = days_from_civil(date.year, date.month, date.day);
        let local_total_s = utc_days * SECONDS_PER_DAY + time_s + elapsed_s + offset_s;
        let local_days = local_total_s.div_euclid(SECONDS_PER_DAY);
        let sec_of_day = local_total_s.rem_euclid(SECONDS_PER_DAY);
        LocalClock {
            time: Some(time_from_sec_of_day(sec_of_day)),
            date: Some(civil_from_days(local_days)),
        }
    } else {
        let sec_of_day = (time_s + elapsed_s + offset_s).rem_euclid(SECONDS_PER_DAY);
        LocalClock {
            time: Some(time_from_sec_of_day(sec_of_day)),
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
        d_stamped.value.year,
        d_stamped.value.month,
        d_stamped.value.day,
    );
    let total_s = (utc_days - DAYS_2000_01_01) * SECONDS_PER_DAY + time_s + elapsed_s;
    let minutes = total_s.div_euclid(60);
    if minutes < i32::MIN as i64 || minutes > i32::MAX as i64 {
        return None;
    }
    Some(minutes as i32)
}

const fn time_from_sec_of_day(sec_of_day: i64) -> TimeOfDay {
    TimeOfDay {
        hour: (sec_of_day / 3600) as u8,
        minute: ((sec_of_day % 3600) / 60) as u8,
        second: (sec_of_day % 60) as u8,
    }
}

fn parse_ascii_u8(s: &str) -> Option<u8> {
    if s.is_empty() || s.len() > 2 || !s.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    s.parse::<u8>().ok()
}

fn parse_ascii_u16(s: &str) -> Option<u16> {
    if s.is_empty() || s.len() > 4 || !s.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    s.parse::<u16>().ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn offset_crosses_midnight_spec_scenario() {
        // Spec: offset=3, date=2026-09-25, time=22:30 -> 01:30 and SAT, 26 SEP
        let date: CivilDate = "2026-09-25".parse().unwrap();
        let time: TimeOfDay = "22:30".parse().unwrap();
        let mut tracker = ClockTracker::new();

        let snap = tracker.update(
            Some(Stamped::new(time, 1_000)),
            Some(Stamped::new(date, 1_000)),
            1_000,
            3,
        );

        assert_eq!(snap.time_text, "01:30");
        assert_eq!(snap.date_text, "SAT, 26 SEP");
        assert_eq!(snap.local_hour, Some(1));
    }

    #[test]
    fn offset_applied_before_date_arrives_preserves_prior_date() {
        // Spec: offset=3, time=22:30, no date -> 01:30; date keeps previous text
        let time: TimeOfDay = "22:30".parse().unwrap();
        let mut tracker = ClockTracker::new();

        let snap = tracker.update(Some(Stamped::new(time, 0)), None, 0, 3);
        assert_eq!(snap.time_text, "01:30");
        assert_eq!(snap.date_text, DATE_PLACEHOLDER);
        assert_eq!(snap.local_hour, Some(1));

        // Now receive a date, then let the date expire while time stays fresh
        let date: CivilDate = "2026-09-25".parse().unwrap();
        let snap2 = tracker.update(
            Some(Stamped::new(time, 0)),
            Some(Stamped::new(date, 0)),
            0,
            3,
        );
        assert_eq!(snap2.date_text, "SAT, 26 SEP");

        let after_25h = DATE_STALE_MS;
        let fresh_time: TimeOfDay = "23:15".parse().unwrap();
        let snap3 = tracker.update(
            Some(Stamped::new(fresh_time, after_25h)),
            Some(Stamped::new(date, 0)),
            after_25h,
            3,
        );
        assert_eq!(snap3.time_text, "02:15");
        assert_eq!(snap3.date_text, "SAT, 26 SEP");
    }

    #[test]
    fn clock_counts_between_messages_and_corrects_drift() {
        // Spec: 18:33 UTC + 10 min without updates -> local time for 18:43 UTC
        let date: CivilDate = "2026-01-15".parse().unwrap();
        let time: TimeOfDay = "18:33:00".parse().unwrap();
        let t0 = 10_000;
        let mut tracker = ClockTracker::new();

        let snap = tracker.update(
            Some(Stamped::new(time, t0)),
            Some(Stamped::new(date, t0)),
            t0 + 10 * 60 * 1000,
            3,
        );
        assert_eq!(snap.time_text, "21:43");
        assert_eq!(snap.date_text, "THU, 15 JAN");

        // New message corrects drift immediately
        let corrected: TimeOfDay = "18:44:30".parse().unwrap();
        let t1 = t0 + 10 * 60 * 1000;
        let snap_corrected = tracker.update(
            Some(Stamped::new(corrected, t1)),
            Some(Stamped::new(date, t0)),
            t1,
            3,
        );
        assert_eq!(snap_corrected.time_text, "21:44");
    }

    #[test]
    fn clock_counting_rolls_over_midnight_and_year() {
        let date: CivilDate = "2025-12-31".parse().unwrap();
        let time: TimeOfDay = "23:55:00".parse().unwrap();
        let mut tracker = ClockTracker::new();

        let snap = tracker.update(
            Some(Stamped::new(time, 0)),
            Some(Stamped::new(date, 0)),
            10 * 60 * 1000,
            0,
        );
        assert_eq!(snap.time_text, "00:05");
        assert_eq!(snap.date_text, "THU, 01 JAN");
    }

    #[test]
    fn clock_stale_after_one_hour_shows_placeholder_and_keeps_last_date_and_hour() {
        let date: CivilDate = "2026-09-25".parse().unwrap();
        let time: TimeOfDay = "20:00".parse().unwrap();
        let mut tracker = ClockTracker::new();

        let fresh = tracker.update(
            Some(Stamped::new(time, 1_000)),
            Some(Stamped::new(date, 1_000)),
            1_000 + CLOCK_STALE_MS - 1,
            3,
        );
        assert_eq!(fresh.time_text, "23:59");
        assert_eq!(fresh.local_hour, Some(23));

        // 61 minutes without time message -> --:--
        let stale = tracker.update(
            Some(Stamped::new(time, 1_000)),
            Some(Stamped::new(date, 1_000)),
            1_000 + 61 * 60 * 1000,
            3,
        );
        assert_eq!(stale.time_text, TIME_PLACEHOLDER);
        assert_eq!(stale.date_text, "FRI, 25 SEP");
        assert_eq!(stale.local_hour, Some(23));

        // Exact 60-minute boundary is also stale
        let exact = evaluate_local_clock(
            Some(Stamped::new(time, 1_000)),
            Some(Stamped::new(date, 1_000)),
            1_000 + CLOCK_STALE_MS,
            3,
        );
        assert_eq!(exact.time, None);
        assert_eq!(exact.date, None);
    }

    #[test]
    fn leap_year_and_month_rollovers() {
        assert!(is_leap_year(2024));
        assert!(is_leap_year(2000));
        assert!(!is_leap_year(1900));
        assert!(!is_leap_year(2026));

        // 2024-02-28 23:30 UTC + 1h -> 2024-02-29 00:30 (THU, 29 FEB)
        let leap_date: CivilDate = "2024-02-28".parse().unwrap();
        let late: TimeOfDay = "23:30".parse().unwrap();
        let res = evaluate_local_clock(
            Some(Stamped::new(late, 0)),
            Some(Stamped::new(leap_date, 0)),
            0,
            1,
        );
        assert_eq!(res.date, Some(CivilDate::try_new(2024, 2, 29).unwrap()));
        assert_eq!(res.date.unwrap().format_display(), "THU, 29 FEB");

        // 2025-02-28 23:30 UTC + 1h -> 2025-03-01 00:30 (SAT, 01 MAR)
        let non_leap: CivilDate = "2025-02-28".parse().unwrap();
        let res2 = evaluate_local_clock(
            Some(Stamped::new(late, 0)),
            Some(Stamped::new(non_leap, 0)),
            0,
            1,
        );
        assert_eq!(res2.date, Some(CivilDate::try_new(2025, 3, 1).unwrap()));
        assert_eq!(res2.date.unwrap().format_display(), "SAT, 01 MAR");
    }

    #[test]
    fn negative_timezone_rolls_backward_across_year() {
        let date: CivilDate = "2026-01-01".parse().unwrap();
        let time: TimeOfDay = "02:15".parse().unwrap();
        let res = evaluate_local_clock(
            Some(Stamped::new(time, 0)),
            Some(Stamped::new(date, 0)),
            0,
            -5,
        );
        assert_eq!(res.time, Some(TimeOfDay::try_new(21, 15, 0).unwrap()));
        assert_eq!(res.date, Some(CivilDate::try_new(2025, 12, 31).unwrap()));
        assert_eq!(res.date.unwrap().format_display(), "WED, 31 DEC");
    }

    #[test]
    fn missing_date_negative_offset_wraps_cleanly() {
        let time: TimeOfDay = "01:20".parse().unwrap();
        let res = evaluate_local_clock(Some(Stamped::new(time, 0)), None, 0, -5);
        assert_eq!(res.time, Some(TimeOfDay::try_new(20, 20, 0).unwrap()));
        assert_eq!(res.date, None);
    }

    #[test]
    fn civil_date_and_time_of_day_getters_expose_validated_components() {
        let date = CivilDate::try_new(2026, 9, 25).unwrap();
        assert_eq!(date.year(), 2026);
        assert_eq!(date.month(), 9);
        assert_eq!(date.day(), 25);

        let time = TimeOfDay::try_new(22, 30, 45).unwrap();
        assert_eq!(time.hour(), 22);
        assert_eq!(time.minute(), 30);
        assert_eq!(time.second(), 45);
    }

    #[test]
    fn civil_date_round_trips_across_centuries() {
        for days in [-50_000, -1, 0, 1, 19_782, 20_721, 50_000] {
            let c = civil_from_days(days);
            assert_eq!(days_from_civil(c.year, c.month, c.day), days);
        }
    }

    #[test]
    fn rejects_invalid_date_and_time_strings() {
        assert!("2026-02-29".parse::<CivilDate>().is_err());
        assert!("2026-13-01".parse::<CivilDate>().is_err());
        assert!("2026-04-31".parse::<CivilDate>().is_err());
        assert!("26-09-25".parse::<CivilDate>().is_err());
        assert!("2026/09/25".parse::<CivilDate>().is_err());
        assert!("2026-09-25-01".parse::<CivilDate>().is_err());
        assert!("".parse::<CivilDate>().is_err());

        assert!("24:00".parse::<TimeOfDay>().is_err());
        assert!("12:60".parse::<TimeOfDay>().is_err());
        assert!("12:30:60".parse::<TimeOfDay>().is_err());
        assert!("12".parse::<TimeOfDay>().is_err());
        assert!("12:30:00:00".parse::<TimeOfDay>().is_err());
        assert!("12:3a".parse::<TimeOfDay>().is_err());
        assert!("".parse::<TimeOfDay>().is_err());
    }

    #[test]
    fn trims_leading_and_trailing_ascii_whitespace_on_date_and_time() {
        assert_eq!(
            "  2026-01-15 \r\n".parse::<CivilDate>(),
            Ok(CivilDate::try_new(2026, 1, 15).unwrap())
        );
        assert_eq!(
            "\t08:05 \n".parse::<TimeOfDay>(),
            Ok(TimeOfDay::try_new(8, 5, 0).unwrap())
        );
        assert_eq!(
            " 23:59:59\r\n".parse::<TimeOfDay>(),
            Ok(TimeOfDay::try_new(23, 59, 59).unwrap())
        );
    }

    #[test]
    fn utc_minute_computes_epoch_dates_elapsed_rollover_and_staleness() {
        let mut tracker = ClockTracker::new();

        // Epoch: 2000-01-01 00:00 UTC -> 0
        let epoch_date: CivilDate = "2000-01-01".parse().unwrap();
        let midnight: TimeOfDay = "00:00:00".parse().unwrap();
        let snap_epoch = tracker.update(
            Some(Stamped::new(midnight, 0)),
            Some(Stamped::new(epoch_date, 0)),
            0,
            3,
        );
        assert_eq!(snap_epoch.utc_minute, Some(0));

        // 2026-12-28 15:50 UTC -> 9858 days * 1440 + 15*60 + 50 = 14_196_470
        let date_2026: CivilDate = "2026-12-28".parse().unwrap();
        let time_2026: TimeOfDay = "15:50:29".parse().unwrap();
        let snap_2026 = tracker.update(
            Some(Stamped::new(time_2026, 1_000)),
            Some(Stamped::new(date_2026, 1_000)),
            1_000,
            3,
        );
        assert_eq!(snap_2026.utc_minute, Some(9_858 * 1_440 + 15 * 60 + 50));

        // Elapsed seconds roll over minute and midnight boundaries
        let year_end: CivilDate = "2026-12-31".parse().unwrap();
        let late: TimeOfDay = "23:59:30".parse().unwrap();
        let base_min = evaluate_utc_minute(
            Some(Stamped::new(late, 5_000)),
            Some(Stamped::new(year_end, 5_000)),
            5_000,
        )
        .unwrap();
        // +30s advances to 2027-01-01 00:00:00
        let rolled = evaluate_utc_minute(
            Some(Stamped::new(late, 5_000)),
            Some(Stamped::new(year_end, 5_000)),
            35_000,
        );
        assert_eq!(rolled, Some(base_min + 1));

        // Missing or stale time/date yields None
        assert_eq!(
            evaluate_utc_minute(Some(Stamped::new(late, 0)), None, 0),
            None
        );
        assert_eq!(
            evaluate_utc_minute(None, Some(Stamped::new(year_end, 0)), 0),
            None
        );
        assert_eq!(
            evaluate_utc_minute(
                Some(Stamped::new(late, 0)),
                Some(Stamped::new(year_end, 0)),
                CLOCK_STALE_MS,
            ),
            None
        );
        assert_eq!(
            evaluate_utc_minute(
                Some(Stamped::new(late, DATE_STALE_MS)),
                Some(Stamped::new(year_end, 0)),
                DATE_STALE_MS,
            ),
            None
        );
    }

    #[test]
    fn utc_midnight_time_before_date_reconciles_rollover_and_converges() {
        let mut tracker = ClockTracker::new();
        let d1: CivilDate = "2000-01-01".parse().unwrap();
        let d2: CivilDate = "2000-01-02".parse().unwrap();
        let t_late: TimeOfDay = "23:59".parse().unwrap();
        let t_mid: TimeOfDay = "00:00".parse().unwrap();

        // 2000-01-01 23:59 UTC -> minute 1439.
        let s1 = tracker.update(
            Some(Stamped::new(t_late, 1_000)),
            Some(Stamped::new(d1, 1_000)),
            1_000,
            0,
        );
        assert_eq!(s1.utc_minute, Some(1439));
        assert_eq!(s1.date_text, "SAT, 01 JAN");

        // 60s later: 00:00 arrives while date is still 2000-01-01 (delayed).
        let s2 = tracker.update(
            Some(Stamped::new(t_mid, 61_000)),
            Some(Stamped::new(d1, 1_000)),
            61_000,
            0,
        );
        assert_eq!(s2.utc_minute, Some(1440));
        assert_eq!(s2.time_text, "00:00");
        assert_eq!(s2.date_text, "SUN, 02 JAN");

        // Date 2000-01-02 arrives 5s later -> converges smoothly without jumping.
        let s3 = tracker.update(
            Some(Stamped::new(t_mid, 61_000)),
            Some(Stamped::new(d2, 66_000)),
            66_000,
            0,
        );
        assert_eq!(s3.utc_minute, Some(1440));
        assert_eq!(s3.date_text, "SUN, 02 JAN");

        // Also handle HH:MM quantization where 00:00 arrives only 2s after 23:59 (e.g. 23:59:58 -> 00:00:00).
        let mut tracker_q = ClockTracker::new();
        let _ = tracker_q.update(
            Some(Stamped::new(t_late, 1_000)),
            Some(Stamped::new(d1, 1_000)),
            1_000,
            0,
        );
        let sq = tracker_q.update(
            Some(Stamped::new(t_mid, 3_000)),
            Some(Stamped::new(d1, 1_000)),
            3_000,
            0,
        );
        assert_eq!(sq.utc_minute, Some(1440));
        assert_eq!(sq.date_text, "SUN, 02 JAN");
    }

    #[test]
    fn utc_midnight_date_before_time_reconciles_rollover_and_converges() {
        let mut tracker = ClockTracker::new();
        let d1: CivilDate = "2000-01-01".parse().unwrap();
        let d2: CivilDate = "2000-01-02".parse().unwrap();
        let t_late: TimeOfDay = "23:59:50".parse().unwrap();
        let t_late2: TimeOfDay = "23:59:58".parse().unwrap();
        let t_mid: TimeOfDay = "00:00:01".parse().unwrap();

        let s1 = tracker.update(
            Some(Stamped::new(t_late, 1_000)),
            Some(Stamped::new(d1, 1_000)),
            1_000,
            0,
        );
        assert_eq!(s1.utc_minute, Some(1439));
        assert_eq!(s1.date_text, "SAT, 01 JAN");

        // New date 2000-01-02 arrives 5s early while time is still 23:59:50 (elapsed +5s = 23:59:55).
        let s2 = tracker.update(
            Some(Stamped::new(t_late, 1_000)),
            Some(Stamped::new(d2, 6_000)),
            6_000,
            0,
        );
        assert_eq!(s2.utc_minute, Some(1439));
        assert_eq!(s2.date_text, "SAT, 01 JAN");

        // Another pre-midnight time update (23:59:58) still holds 2000-01-01 without jumping +1 day.
        let s3 = tracker.update(
            Some(Stamped::new(t_late2, 9_000)),
            Some(Stamped::new(d2, 6_000)),
            9_000,
            0,
        );
        assert_eq!(s3.utc_minute, Some(1439));
        assert_eq!(s3.date_text, "SAT, 01 JAN");

        // Monotonic counting crosses midnight before 00:00 MQTT message arrives -> minute 1440.
        let s4 = tracker.update(
            Some(Stamped::new(t_late2, 9_000)),
            Some(Stamped::new(d2, 6_000)),
            11_000,
            0,
        );
        assert_eq!(s4.utc_minute, Some(1440));
        assert_eq!(s4.date_text, "SUN, 02 JAN");

        // Post-midnight time 00:00:01 arrives -> converges cleanly on 2000-01-02 minute 1440.
        let s5 = tracker.update(
            Some(Stamped::new(t_mid, 12_000)),
            Some(Stamped::new(d2, 6_000)),
            12_000,
            0,
        );
        assert_eq!(s5.utc_minute, Some(1440));
        assert_eq!(s5.date_text, "SUN, 02 JAN");
    }

    #[test]
    fn subsequent_explicit_date_correction_is_honored() {
        let d1: CivilDate = "2000-01-01".parse().unwrap();
        let d2: CivilDate = "2000-01-02".parse().unwrap();
        let t_mid: TimeOfDay = "00:00:00".parse().unwrap();

        // Case A: Cold boot received stale retained date 2000-01-01 at 00:00:00, then broker
        // publishes corrected date 2000-01-02 5s later -> must adopt 2000-01-02 immediately.
        let mut tracker_a = ClockTracker::new();
        let a1 = tracker_a.update(
            Some(Stamped::new(t_mid, 1_000)),
            Some(Stamped::new(d1, 1_000)),
            1_000,
            0,
        );
        assert_eq!(a1.utc_minute, Some(0));

        let a2 = tracker_a.update(
            Some(Stamped::new(t_mid, 1_000)),
            Some(Stamped::new(d2, 6_000)),
            6_000,
            0,
        );
        assert_eq!(a2.utc_minute, Some(1440));
        assert_eq!(a2.date_text, "SUN, 02 JAN");

        // Case B: After midnight rollover reconciled to 2000-01-02, an explicit newer date
        // message stating 2000-01-01 overrides the rollover adjustment.
        let mut tracker_b = ClockTracker::new();
        let t_late: TimeOfDay = "23:59".parse().unwrap();
        let _ = tracker_b.update(
            Some(Stamped::new(t_late, 1_000)),
            Some(Stamped::new(d1, 1_000)),
            1_000,
            0,
        );
        let b2 = tracker_b.update(
            Some(Stamped::new(t_mid, 61_000)),
            Some(Stamped::new(d1, 1_000)),
            61_000,
            0,
        );
        assert_eq!(b2.utc_minute, Some(1440));

        let b3 = tracker_b.update(
            Some(Stamped::new(t_mid, 61_000)),
            Some(Stamped::new(d1, 65_000)),
            65_000,
            0,
        );
        assert_eq!(b3.utc_minute, Some(0));
        assert_eq!(b3.date_text, "SAT, 01 JAN");
    }

    #[test]
    fn established_rollover_persists_past_01_00_until_new_date_arrives() {
        let mut tracker = ClockTracker::new();
        let d1: CivilDate = "2000-01-01".parse().unwrap();
        let d2: CivilDate = "2000-01-02".parse().unwrap();

        // Start at 23:59 with date 2000-01-01 (ts = 1_000).
        let s0 = tracker.update(
            Some(Stamped::new("23:59".parse().unwrap(), 1_000)),
            Some(Stamped::new(d1, 1_000)),
            1_000,
            0,
        );
        assert_eq!(s0.utc_minute, Some(1439));

        // Simulate time updating every minute from 00:00 through 02:30 while date topic
        // stops updating (remains stamped at ts = 1_000).
        for minute_after_midnight in 0..=150_u64 {
            let now_ms = 1_000 + (minute_after_midnight + 1) * 60_000;
            let hh = (minute_after_midnight / 60) as u8;
            let mm = (minute_after_midnight % 60) as u8;
            let t = TimeOfDay::try_new(hh, mm, 0).unwrap();
            let snap = tracker.update(
                Some(Stamped::new(t, now_ms)),
                Some(Stamped::new(d1, 1_000)),
                now_ms,
                0,
            );
            assert_eq!(
                snap.utc_minute,
                Some(1440 + minute_after_midnight as i32),
                "unexpected jump at {hh:02}:{mm:02}"
            );
            assert_eq!(snap.date_text, "SUN, 02 JAN");
        }

        // Delayed date 2000-01-02 finally arrives at 02:31 -> converges cleanly without jumping.
        let t_final = 1_000 + 152 * 60_000;
        let final_snap = tracker.update(
            Some(Stamped::new(TimeOfDay::try_new(2, 31, 0).unwrap(), t_final)),
            Some(Stamped::new(d2, t_final)),
            t_final,
            0,
        );
        assert_eq!(final_snap.utc_minute, Some(1440 + 151));
        assert_eq!(final_snap.date_text, "SUN, 02 JAN");
    }
}
