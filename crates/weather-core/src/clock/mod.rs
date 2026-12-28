//! UTC date/time parsing, Gregorian calendar arithmetic, local-time counting, and formatting.

mod calendar;
mod tracker;
mod types;

pub use calendar::{
    LocalClock, civil_from_days, days_from_civil, days_in_month, evaluate_local_clock,
    evaluate_utc_minute, is_leap_year,
};
pub use tracker::{ClockSnapshot, ClockTracker};
pub use types::{
    CLOCK_STALE_MS, CivilDate, DATE_PLACEHOLDER, DATE_STALE_MS, MAX_TIMEZONE_OFFSET_HOURS,
    MIN_TIMEZONE_OFFSET_HOURS, ParseDateError, ParseTimeError, Stamped, TIME_PLACEHOLDER,
    TimeOfDay, Weekday,
};
