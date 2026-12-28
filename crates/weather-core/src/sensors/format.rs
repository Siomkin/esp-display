//! Display formatting and placeholder constants for numeric weather sensor readings.

use core::fmt::Write as _;

use crate::text::FixedStr;

/// Placeholder for missing or stale temperatures.
pub const TEMP_PLACEHOLDER: &str = "--°C";

/// Placeholder for missing or stale humidity.
pub const HUMIDITY_PLACEHOLDER: &str = "Hum: --%";

/// Placeholder for missing or stale illuminance.
pub const ILLUMINANCE_PLACEHOLDER: &str = "-- lx";

/// Minimum finite temperature rendered directly (`-99.9°C`); lower fault sentinels
/// (e.g. DS18B20 `-127.0°C` or Modbus `-2500.0°C`) render as [`TEMP_PLACEHOLDER`].
const MIN_DISPLAY_TEMP_C: f32 = -99.94;
/// Maximum finite temperature rendered directly (`100.0°C`).
const MAX_DISPLAY_TEMP_C: f32 = 100.04;

/// Minimum/maximum finite humidity rendered directly before falling back to [`HUMIDITY_PLACEHOLDER`].
const MIN_DISPLAY_HUMIDITY: f32 = -99.4;
const MAX_DISPLAY_HUMIDITY: f32 = 999.4;

/// Minimum/maximum finite illuminance rendered directly before falling back to [`ILLUMINANCE_PLACEHOLDER`].
const MIN_DISPLAY_ILLUMINANCE: f32 = -9_999.4;
const MAX_DISPLAY_ILLUMINANCE: f32 = 999_999.4;

/// Formats a temperature reading as `"%.1f°C"` or `"--°C"` when absent, non-finite, or out of range.
#[must_use]
pub fn format_temperature(temp_c: Option<f32>) -> FixedStr<24> {
    let mut out = FixedStr::new();
    if let Some(val) =
        temp_c.filter(|v| v.is_finite() && (MIN_DISPLAY_TEMP_C..=MAX_DISPLAY_TEMP_C).contains(v))
    {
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

/// Formats a humidity reading as `"Hum: %.0f%"` or `"Hum: --%"` when absent, non-finite, or out of range.
#[must_use]
pub fn format_humidity(humidity: Option<f32>) -> FixedStr<24> {
    let mut out = FixedStr::new();
    if let Some(val) = humidity
        .filter(|v| v.is_finite() && (MIN_DISPLAY_HUMIDITY..=MAX_DISPLAY_HUMIDITY).contains(v))
    {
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

/// Formats an illuminance reading as `"%.0f lx"` or `"-- lx"` when absent, non-finite, or out of range.
#[must_use]
pub fn format_illuminance(lux: Option<f32>) -> FixedStr<24> {
    let mut out = FixedStr::new();
    if let Some(val) = lux.filter(|v| {
        v.is_finite() && (MIN_DISPLAY_ILLUMINANCE..=MAX_DISPLAY_ILLUMINANCE).contains(v)
    }) {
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
