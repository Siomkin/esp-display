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
    /// Gregorian year (e.g. `2026`).
    pub year: i32,
    /// Month in `1..=12`.
    pub month: u8,
    /// Day of month in `1..=31`.
    pub day: u8,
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
    /// Hour in `0..=23`.
    pub hour: u8,
    /// Minute in `0..=59`.
    pub minute: u8,
    /// Second in `0..=59`.
    pub second: u8,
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

/// Rendered clock strings and tracked local hour for UI updates and night-mode control.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClockSnapshot {
    /// Formatted `HH:MM` local time or `"--:--"`.
    pub time_text: FixedStr<8>,
    /// Formatted `"DAY, DD MON"` local date or preserved previous date text.
    pub date_text: FixedStr<16>,
    /// Most recently known local hour (`0..=23`), kept across transient clock outages.
    pub local_hour: Option<u8>,
}

/// Stateful clock formatter that preserves the last displayed date and local hour
/// when date or time messages are temporarily absent.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClockTracker {
    last_date_text: FixedStr<16>,
    last_local_hour: Option<u8>,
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
        }
    }

    /// Evaluates UTC time/date readings at `now_ms`, updating preserved date/hour state.
    #[must_use]
    pub fn update(
        &mut self,
        utc_time: Option<Stamped<TimeOfDay>>,
        utc_date: Option<Stamped<CivilDate>>,
        now_ms: u64,
        tz_offset_hours: i8,
    ) -> ClockSnapshot {
        let resolved = evaluate_local_clock(utc_time, utc_date, now_ms, tz_offset_hours);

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

        ClockSnapshot {
            time_text,
            date_text: self.last_date_text.clone(),
            local_hour: self.last_local_hour,
        }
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
}
