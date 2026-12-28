//! Validated calendar date, time-of-day, weekday, and timestamped wrapper types.

use core::error::Error;
use core::fmt::{self, Write as _};
use core::str::FromStr;

use crate::clock::calendar::{days_from_civil, days_in_month};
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

    pub(super) const fn from_days_since_epoch(days: i64) -> Self {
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

    pub(super) const fn from_validated_parts(year: i32, month: u8, day: u8) -> Self {
        Self { year, month, day }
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

    pub(super) const fn from_sec_of_day(sec_of_day: i64) -> Self {
        Self {
            hour: (sec_of_day / 3600) as u8,
            minute: ((sec_of_day % 3600) / 60) as u8,
            second: (sec_of_day % 60) as u8,
        }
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

    pub(super) const fn seconds_since_midnight(self) -> i64 {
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
