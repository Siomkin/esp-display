//! Display formatting and placeholder constants for numeric weather sensor readings.

use core::fmt::Write as _;

use crate::text::FixedStr;

/// Placeholder for missing or stale temperatures.
pub const TEMP_PLACEHOLDER: &str = "--°C";

/// Placeholder for missing or stale humidity.
pub const HUMIDITY_PLACEHOLDER: &str = "Hum: --%";

/// Placeholder for missing or stale illuminance.
pub const ILLUMINANCE_PLACEHOLDER: &str = "-- lx";

/// Formats a temperature reading as `"%.1f°C"` or `"--°C"` when absent/non-finite.
#[must_use]
pub fn format_temperature(temp_c: Option<f32>) -> FixedStr<24> {
    let mut out = FixedStr::new();
    if let Some(val) = temp_c.filter(|v| v.is_finite()) {
        let normalized = if val == 0.0 || (val < 0.0 && val > -0.05) {
            0.0
        } else {
            val
        };
        if write!(out, "{normalized:.1}°C").is_ok() {
            return out;
        }
        out.clear();
    }
    let _ = out.push_str(TEMP_PLACEHOLDER);
    out
}

/// Formats a humidity reading as `"Hum: %.0f%"` or `"Hum: --%"` when absent/non-finite.
#[must_use]
pub fn format_humidity(humidity: Option<f32>) -> FixedStr<24> {
    let mut out = FixedStr::new();
    if let Some(val) = humidity.filter(|v| v.is_finite()) {
        let normalized = if val == 0.0 || (val < 0.0 && val > -0.5) {
            0.0
        } else {
            val
        };
        if write!(out, "Hum: {normalized:.0}%").is_ok() {
            return out;
        }
        out.clear();
    }
    let _ = out.push_str(HUMIDITY_PLACEHOLDER);
    out
}

/// Formats an illuminance reading as `"%.0f lx"` or `"-- lx"` when absent/non-finite.
#[must_use]
pub fn format_illuminance(lux: Option<f32>) -> FixedStr<24> {
    let mut out = FixedStr::new();
    if let Some(val) = lux.filter(|v| v.is_finite()) {
        let normalized = if val == 0.0 || (val < 0.0 && val > -0.5) {
            0.0
        } else {
            val
        };
        if write!(out, "{normalized:.0} lx").is_ok() {
            return out;
        }
        out.clear();
    }
    let _ = out.push_str(ILLUMINANCE_PLACEHOLDER);
    out
}
