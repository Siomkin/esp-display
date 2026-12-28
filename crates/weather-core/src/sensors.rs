//! MQTT sensor payload validation, per-sensor staleness tracking, and UI formatting.

use core::error::Error;
use core::fmt::{self, Write as _};

use crate::clock::{CLOCK_STALE_MS, CivilDate, DATE_STALE_MS, Stamped, TimeOfDay};
use crate::text::FixedStr;

/// Duration (5 minutes) without an update after which a numeric sensor is stale.
pub const SENSOR_STALE_MS: u64 = 5 * 60 * 1000;

/// Maximum accepted MQTT topic length in bytes (matching the 128-byte C buffer).
pub const MAX_TOPIC_LEN: usize = 127;

/// Maximum accepted MQTT payload length in bytes (matching the 64-byte C buffer).
pub const MAX_PAYLOAD_LEN: usize = 63;

/// Placeholder for missing or stale temperatures.
pub const TEMP_PLACEHOLDER: &str = "--°C";

/// Placeholder for missing or stale humidity.
pub const HUMIDITY_PLACEHOLDER: &str = "Hum: --%";

/// Placeholder for missing or stale illuminance.
pub const ILLUMINANCE_PLACEHOLDER: &str = "-- lx";

/// Configured MQTT topic paths mapped to weather station inputs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct TopicMap<'a> {
    /// Outside temperature topic (`f32` in °C).
    pub temp_outside: &'a str,
    /// Inside temperature topic (`f32` in °C).
    pub temp_inside: &'a str,
    /// Relative humidity topic (`f32` in %).
    pub humidity: &'a str,
    /// Illuminance topic (`f32` in lx).
    pub illuminance: &'a str,
    /// System UTC date topic (`YYYY-MM-DD`).
    pub system_date: &'a str,
    /// System UTC time topic (`HH:MM[:SS]`).
    pub system_time: &'a str,
}

/// Identifies which field in [`SensorState`] was updated by an MQTT message.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SensorField {
    /// Outside temperature reading.
    TempOutside,
    /// Inside temperature reading.
    TempInside,
    /// Relative humidity reading.
    Humidity,
    /// Ambient illuminance reading.
    Illuminance,
    /// System UTC date string.
    SystemDate,
    /// System UTC time string.
    SystemTime,
}

impl SensorField {
    const ALL: [Self; 6] = [
        Self::TempOutside,
        Self::TempInside,
        Self::Humidity,
        Self::Illuminance,
        Self::SystemDate,
        Self::SystemTime,
    ];

    const fn bit(self) -> u8 {
        match self {
            Self::TempOutside => 1 << 0,
            Self::TempInside => 1 << 1,
            Self::Humidity => 1 << 2,
            Self::Illuminance => 1 << 3,
            Self::SystemDate => 1 << 4,
            Self::SystemTime => 1 << 5,
        }
    }
}

/// Bitset of [`SensorField`]s updated by a single MQTT publish event.
///
/// Supports configurations where multiple sensor fields intentionally share the same topic.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub struct UpdatedFields(u8);

impl UpdatedFields {
    /// Returns an empty field set.
    #[must_use]
    pub const fn empty() -> Self {
        Self(0)
    }

    /// Returns a set containing only `field`.
    #[must_use]
    pub const fn single(field: SensorField) -> Self {
        Self(field.bit())
    }

    /// Inserts `field` into the set.
    pub const fn insert(&mut self, field: SensorField) {
        self.0 |= field.bit();
    }

    /// Returns `true` if `field` is present in the set.
    #[must_use]
    pub const fn contains(self, field: SensorField) -> bool {
        (self.0 & field.bit()) != 0
    }

    /// Returns `true` when no fields are set.
    #[must_use]
    pub const fn is_empty(self) -> bool {
        self.0 == 0
    }

    /// Returns the number of fields in the set.
    #[must_use]
    pub const fn len(self) -> usize {
        self.0.count_ones() as usize
    }

    /// Iterates over all updated fields in canonical [`SensorField`] order.
    #[must_use]
    pub const fn iter(self) -> UpdatedFieldsIter {
        UpdatedFieldsIter {
            fields: self,
            index: 0,
        }
    }
}

impl From<SensorField> for UpdatedFields {
    fn from(field: SensorField) -> Self {
        Self::single(field)
    }
}

impl IntoIterator for UpdatedFields {
    type Item = SensorField;
    type IntoIter = UpdatedFieldsIter;

    fn into_iter(self) -> Self::IntoIter {
        self.iter()
    }
}

/// Iterator over the [`SensorField`]s stored in an [`UpdatedFields`] set.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct UpdatedFieldsIter {
    fields: UpdatedFields,
    index: usize,
}

impl Iterator for UpdatedFieldsIter {
    type Item = SensorField;

    fn next(&mut self) -> Option<Self::Item> {
        while self.index < SensorField::ALL.len() {
            let field = SensorField::ALL[self.index];
            self.index += 1;
            if self.fields.contains(field) {
                return Some(field);
            }
        }
        None
    }
}

/// Typed value stored for a single [`SensorField`].
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum IngestedValue {
    /// Finite numeric reading (temperature in °C, humidity in %, or illuminance in lx).
    Number(f32),
    /// Parsed UTC calendar date.
    Date(CivilDate),
    /// Parsed UTC time of day.
    Time(TimeOfDay),
}

/// Result of dispatching a validated MQTT message into [`SensorState`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum IngestOutcome {
    /// Message matched one or more configured topics and updated those fields.
    Updated(UpdatedFields),
    /// Message passed size checks but did not match any configured topic.
    UnknownTopic,
}

/// Error returned when an incoming MQTT message is malformed or out of bounds.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum IngestError {
    /// Topic was empty.
    EmptyTopic,
    /// Topic exceeded [`MAX_TOPIC_LEN`] bytes.
    TopicTooLong {
        /// Observed byte length.
        len: usize,
    },
    /// Payload was empty (for example, a cleared retained topic).
    EmptyPayload,
    /// Payload exceeded [`MAX_PAYLOAD_LEN`] bytes.
    PayloadTooLong {
        /// Observed byte length.
        len: usize,
    },
    /// Payload was not valid UTF-8.
    InvalidUtf8,
    /// Numeric sensor payload was not a finite floating-point number.
    InvalidFloat,
    /// Date payload was not a valid `YYYY-MM-DD` date.
    InvalidDate,
    /// Time payload was not a valid `HH:MM[:SS]` time.
    InvalidTime,
}

impl fmt::Display for IngestError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::EmptyTopic => f.write_str("empty mqtt topic"),
            Self::TopicTooLong { len } => {
                write!(f, "mqtt topic too long ({len} > {MAX_TOPIC_LEN} bytes)")
            }
            Self::EmptyPayload => f.write_str("empty mqtt payload"),
            Self::PayloadTooLong { len } => {
                write!(f, "mqtt payload too long ({len} > {MAX_PAYLOAD_LEN} bytes)")
            }
            Self::InvalidUtf8 => f.write_str("mqtt payload is not valid utf-8"),
            Self::InvalidFloat => f.write_str("invalid or non-finite numeric sensor payload"),
            Self::InvalidDate => f.write_str("invalid system date payload"),
            Self::InvalidTime => f.write_str("invalid system time payload"),
        }
    }
}

impl Error for IngestError {}

/// Freshness-filtered snapshot of all weather station readings at a point in time.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SensorSnapshot {
    /// Fresh outside temperature in °C, or `None` if absent/stale.
    pub temp_outside: Option<f32>,
    /// Fresh inside temperature in °C, or `None` if absent/stale.
    pub temp_inside: Option<f32>,
    /// Fresh relative humidity in %, or `None` if absent/stale.
    pub humidity: Option<f32>,
    /// Fresh illuminance in lx, or `None` if absent/stale.
    pub illuminance: Option<f32>,
    /// Fresh UTC time reading with its receipt timestamp, or `None` if absent/stale.
    pub system_time: Option<Stamped<TimeOfDay>>,
    /// Fresh UTC date reading with its receipt timestamp, or `None` if absent/stale.
    pub system_date: Option<Stamped<CivilDate>>,
}

/// Holds the latest timestamped MQTT readings for all sensors and system clock topics.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct SensorState {
    temp_outside: Option<Stamped<f32>>,
    temp_inside: Option<Stamped<f32>>,
    humidity: Option<Stamped<f32>>,
    illuminance: Option<Stamped<f32>>,
    system_date: Option<Stamped<CivilDate>>,
    system_time: Option<Stamped<TimeOfDay>>,
}

impl SensorState {
    /// Creates an empty sensor state with no readings received yet.
    #[must_use]
    pub const fn new() -> Self {
        Self {
            temp_outside: None,
            temp_inside: None,
            humidity: None,
            illuminance: None,
            system_date: None,
            system_time: None,
        }
    }

    /// Validates and ingests an MQTT publish event at monotonic timestamp `now_ms`.
    ///
    /// Every configured field whose topic matches `topic` is updated atomically. If the
    /// payload fails validation for any matching field, no fields are overwritten.
    ///
    /// # Errors
    ///
    /// Returns [`IngestError`] when the topic or payload is empty, exceeds the size
    /// limits, is not valid UTF-8, or fails field-specific parsing.
    pub fn ingest(
        &mut self,
        topics: &TopicMap<'_>,
        topic: &str,
        payload: impl AsRef<[u8]>,
        now_ms: u64,
    ) -> Result<IngestOutcome, IngestError> {
        let payload = payload.as_ref();
        if topic.is_empty() {
            return Err(IngestError::EmptyTopic);
        }
        if topic.len() > MAX_TOPIC_LEN {
            return Err(IngestError::TopicTooLong { len: topic.len() });
        }
        if payload.is_empty() {
            return Err(IngestError::EmptyPayload);
        }
        if payload.len() > MAX_PAYLOAD_LEN {
            return Err(IngestError::PayloadTooLong { len: payload.len() });
        }

        let text = core::str::from_utf8(payload).map_err(|_| IngestError::InvalidUtf8)?;

        let mut matched = UpdatedFields::empty();
        let mut float_val: Option<f32> = None;
        let mut date_val: Option<CivilDate> = None;
        let mut time_val: Option<TimeOfDay> = None;

        let mut parse_float = || -> Result<f32, IngestError> {
            if let Some(v) = float_val {
                Ok(v)
            } else {
                let v = parse_finite_f32(text).ok_or(IngestError::InvalidFloat)?;
                float_val = Some(v);
                Ok(v)
            }
        };

        if topic == topics.temp_outside {
            parse_float()?;
            matched.insert(SensorField::TempOutside);
        }
        if topic == topics.temp_inside {
            parse_float()?;
            matched.insert(SensorField::TempInside);
        }
        if topic == topics.humidity {
            parse_float()?;
            matched.insert(SensorField::Humidity);
        }
        if topic == topics.illuminance {
            parse_float()?;
            matched.insert(SensorField::Illuminance);
        }
        if topic == topics.system_date {
            let value = text
                .parse::<CivilDate>()
                .map_err(|_| IngestError::InvalidDate)?;
            date_val = Some(value);
            matched.insert(SensorField::SystemDate);
        }
        if topic == topics.system_time {
            let value = text
                .parse::<TimeOfDay>()
                .map_err(|_| IngestError::InvalidTime)?;
            time_val = Some(value);
            matched.insert(SensorField::SystemTime);
        }

        if matched.is_empty() {
            return Ok(IngestOutcome::UnknownTopic);
        }

        if matched.contains(SensorField::TempOutside) {
            self.temp_outside = Some(Stamped::new(
                float_val.expect("float parsed when TempOutside matched"),
                now_ms,
            ));
        }
        if matched.contains(SensorField::TempInside) {
            self.temp_inside = Some(Stamped::new(
                float_val.expect("float parsed when TempInside matched"),
                now_ms,
            ));
        }
        if matched.contains(SensorField::Humidity) {
            self.humidity = Some(Stamped::new(
                float_val.expect("float parsed when Humidity matched"),
                now_ms,
            ));
        }
        if matched.contains(SensorField::Illuminance) {
            self.illuminance = Some(Stamped::new(
                float_val.expect("float parsed when Illuminance matched"),
                now_ms,
            ));
        }
        if matched.contains(SensorField::SystemDate) {
            self.system_date = Some(Stamped::new(
                date_val.expect("date parsed when SystemDate matched"),
                now_ms,
            ));
        }
        if matched.contains(SensorField::SystemTime) {
            self.system_time = Some(Stamped::new(
                time_val.expect("time parsed when SystemTime matched"),
                now_ms,
            ));
        }

        Ok(IngestOutcome::Updated(matched))
    }

    /// Returns the most recently stored value for `field` without evaluating staleness.
    #[must_use]
    pub const fn latest_value(&self, field: SensorField) -> Option<IngestedValue> {
        match field {
            SensorField::TempOutside => match self.temp_outside {
                Some(r) => Some(IngestedValue::Number(r.value)),
                None => None,
            },
            SensorField::TempInside => match self.temp_inside {
                Some(r) => Some(IngestedValue::Number(r.value)),
                None => None,
            },
            SensorField::Humidity => match self.humidity {
                Some(r) => Some(IngestedValue::Number(r.value)),
                None => None,
            },
            SensorField::Illuminance => match self.illuminance {
                Some(r) => Some(IngestedValue::Number(r.value)),
                None => None,
            },
            SensorField::SystemDate => match self.system_date {
                Some(r) => Some(IngestedValue::Date(r.value)),
                None => None,
            },
            SensorField::SystemTime => match self.system_time {
                Some(r) => Some(IngestedValue::Time(r.value)),
                None => None,
            },
        }
    }

    /// Evaluates per-field staleness at `now_ms` and returns a snapshot of fresh readings.
    #[must_use]
    pub const fn snapshot(&self, now_ms: u64) -> SensorSnapshot {
        SensorSnapshot {
            temp_outside: fresh_value(self.temp_outside, now_ms, SENSOR_STALE_MS),
            temp_inside: fresh_value(self.temp_inside, now_ms, SENSOR_STALE_MS),
            humidity: fresh_value(self.humidity, now_ms, SENSOR_STALE_MS),
            illuminance: fresh_value(self.illuminance, now_ms, SENSOR_STALE_MS),
            system_time: fresh_stamped(self.system_time, now_ms, CLOCK_STALE_MS),
            system_date: fresh_stamped(self.system_date, now_ms, DATE_STALE_MS),
        }
    }
}

const fn fresh_value<T: Copy>(
    reading: Option<Stamped<T>>,
    now_ms: u64,
    stale_ms: u64,
) -> Option<T> {
    match reading {
        Some(r) if r.is_fresh(now_ms, stale_ms) => Some(r.value),
        _ => None,
    }
}

const fn fresh_stamped<T: Copy>(
    reading: Option<Stamped<T>>,
    now_ms: u64,
    stale_ms: u64,
) -> Option<Stamped<T>> {
    match reading {
        Some(r) if r.is_fresh(now_ms, stale_ms) => Some(r),
        _ => None,
    }
}

/// Parses a strictly finite `f32` from ASCII-trimmed text.
///
/// Rejects empty or whitespace-only strings, trailing non-whitespace garbage,
/// `NaN`, `inf`, `-inf`, and values that overflow `f32`.
#[must_use]
pub fn parse_finite_f32(input: &str) -> Option<f32> {
    let trimmed = input.trim_ascii();
    if trimmed.is_empty() {
        return None;
    }
    let val = trimmed.parse::<f32>().ok()?;
    val.is_finite().then_some(val)
}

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

#[cfg(test)]
mod tests {
    use super::*;

    const TOPICS: TopicMap<'static> = TopicMap {
        temp_outside: "/devices/outside/controls/temperature",
        temp_inside: "/devices/inside/controls/temperature",
        humidity: "/devices/humidity/controls/humidity",
        illuminance: "/devices/light/controls/illuminance",
        system_date: "/devices/time/controls/date",
        system_time: "/devices/time/controls/time",
    };

    #[test]
    fn placeholders_shown_before_first_reading() {
        let state = SensorState::new();
        let snap = state.snapshot(0);
        assert_eq!(format_temperature(snap.temp_outside), "--°C");
        assert_eq!(format_temperature(snap.temp_inside), "--°C");
        assert_eq!(format_humidity(snap.humidity), "Hum: --%");
        assert_eq!(format_illuminance(snap.illuminance), "-- lx");
    }

    #[test]
    fn ingests_and_formats_all_sensor_readings() {
        let mut state = SensorState::new();
        assert_eq!(
            state.ingest(&TOPICS, TOPICS.temp_outside, "23.5", 1_000),
            Ok(IngestOutcome::Updated(UpdatedFields::single(
                SensorField::TempOutside
            )))
        );
        assert_eq!(
            state.ingest(&TOPICS, TOPICS.temp_inside, " 22.14 \n", 1_000),
            Ok(IngestOutcome::Updated(UpdatedFields::single(
                SensorField::TempInside
            )))
        );
        assert_eq!(
            state.ingest(&TOPICS, TOPICS.humidity, "57.2", 1_000),
            Ok(IngestOutcome::Updated(UpdatedFields::single(
                SensorField::Humidity
            )))
        );
        assert_eq!(
            state.ingest(&TOPICS, TOPICS.illuminance, "1234.4", 1_000),
            Ok(IngestOutcome::Updated(UpdatedFields::single(
                SensorField::Illuminance
            )))
        );

        let snap = state.snapshot(2_000);
        assert_eq!(format_temperature(snap.temp_outside), "23.5°C");
        assert_eq!(format_temperature(snap.temp_inside), "22.1°C");
        assert_eq!(format_humidity(snap.humidity), "Hum: 57%");
        assert_eq!(format_illuminance(snap.illuminance), "1234 lx");
    }

    #[test]
    fn duplicate_topics_update_all_matching_fields_atomically() {
        let aliased = TopicMap {
            temp_outside: "/devices/shared/temp",
            temp_inside: "/devices/shared/temp",
            humidity: "/devices/humidity/controls/humidity",
            illuminance: "/devices/light/controls/illuminance",
            system_date: "/devices/time/controls/date",
            system_time: "/devices/time/controls/time",
        };
        let mut state = SensorState::new();

        let outcome = state
            .ingest(&aliased, "/devices/shared/temp", "21.5", 1_000)
            .unwrap();
        let mut expected = UpdatedFields::empty();
        expected.insert(SensorField::TempOutside);
        expected.insert(SensorField::TempInside);
        assert_eq!(outcome, IngestOutcome::Updated(expected));
        assert_eq!(expected.len(), 2);

        let snap = state.snapshot(1_000);
        assert_eq!(snap.temp_outside, Some(21.5));
        assert_eq!(snap.temp_inside, Some(21.5));

        // Conflicting alias (float + date on the same topic) must not partially update either field.
        let conflicting = TopicMap {
            temp_outside: "/devices/bad",
            system_date: "/devices/bad",
            ..TOPICS
        };
        assert_eq!(
            state.ingest(&conflicting, "/devices/bad", "19.0", 2_000),
            Err(IngestError::InvalidDate)
        );
        assert_eq!(state.snapshot(2_000).temp_outside, Some(21.5));
    }

    #[test]
    fn independent_per_sensor_five_minute_staleness() {
        let mut state = SensorState::new();
        state
            .ingest(&TOPICS, TOPICS.temp_outside, "10.0", 0)
            .unwrap();
        state
            .ingest(&TOPICS, TOPICS.temp_inside, "22.0", 0)
            .unwrap();
        state.ingest(&TOPICS, TOPICS.humidity, "50", 0).unwrap();
        state.ingest(&TOPICS, TOPICS.illuminance, "300", 0).unwrap();

        // Keep other three sensors fresh at 4 minutes
        let t_refresh = 4 * 60 * 1000;
        state
            .ingest(&TOPICS, TOPICS.temp_inside, "22.5", t_refresh)
            .unwrap();
        state
            .ingest(&TOPICS, TOPICS.humidity, "52", t_refresh)
            .unwrap();
        state
            .ingest(&TOPICS, TOPICS.illuminance, "320", t_refresh)
            .unwrap();

        // Just before 5 min: outside temp still fresh
        let before = state.snapshot(SENSOR_STALE_MS - 1);
        assert_eq!(format_temperature(before.temp_outside), "10.0°C");

        // At 5 min: only outside temp goes stale
        let at_5m = state.snapshot(SENSOR_STALE_MS);
        assert_eq!(format_temperature(at_5m.temp_outside), "--°C");
        assert_eq!(format_temperature(at_5m.temp_inside), "22.5°C");
        assert_eq!(format_humidity(at_5m.humidity), "Hum: 52%");
        assert_eq!(format_illuminance(at_5m.illuminance), "320 lx");

        // Sensor comes back immediately on new reading
        let t_back = SENSOR_STALE_MS + 1_000;
        state
            .ingest(&TOPICS, TOPICS.temp_outside, "-4.2", t_back)
            .unwrap();
        let recovered = state.snapshot(t_back);
        assert_eq!(format_temperature(recovered.temp_outside), "-4.2°C");
    }

    #[test]
    fn broker_down_five_minutes_stales_all_four_sensors() {
        let mut state = SensorState::new();
        state
            .ingest(&TOPICS, TOPICS.temp_outside, "15.0", 1_000)
            .unwrap();
        state
            .ingest(&TOPICS, TOPICS.temp_inside, "21.0", 1_000)
            .unwrap();
        state.ingest(&TOPICS, TOPICS.humidity, "45", 1_000).unwrap();
        state
            .ingest(&TOPICS, TOPICS.illuminance, "100", 1_000)
            .unwrap();

        let snap = state.snapshot(1_000 + SENSOR_STALE_MS);
        assert_eq!(snap.temp_outside, None);
        assert_eq!(snap.temp_inside, None);
        assert_eq!(snap.humidity, None);
        assert_eq!(snap.illuminance, None);
    }

    #[test]
    fn rejects_non_finite_empty_and_malformed_floats_without_overwriting() {
        let mut state = SensorState::new();
        state
            .ingest(&TOPICS, TOPICS.temp_outside, "18.5", 1_000)
            .unwrap();

        for bad in [
            "NaN",
            "nan",
            "-NaN",
            "inf",
            "Infinity",
            "-inf",
            "1e40",
            "   ",
            "18.5C",
            "18.5 extra",
            "abc",
        ] {
            assert_eq!(
                state.ingest(&TOPICS, TOPICS.temp_outside, bad, 2_000),
                Err(IngestError::InvalidFloat),
                "expected rejection for {bad:?}"
            );
        }

        // Empty payload is specifically EmptyPayload
        assert_eq!(
            state.ingest(&TOPICS, TOPICS.temp_outside, "", 2_000),
            Err(IngestError::EmptyPayload)
        );

        // Previous valid value was not overwritten
        assert_eq!(state.snapshot(2_000).temp_outside, Some(18.5));
    }

    #[test]
    fn guards_oversized_topics_and_payloads_and_invalid_utf8() {
        let mut state = SensorState::new();
        let topic_127 = "a".repeat(MAX_TOPIC_LEN);
        let topic_128 = "a".repeat(MAX_TOPIC_LEN + 1);
        let payload_63 = "1".repeat(MAX_PAYLOAD_LEN);
        let payload_64 = "1".repeat(MAX_PAYLOAD_LEN + 1);

        assert_eq!(
            state.ingest(&TOPICS, "", "1.0", 0),
            Err(IngestError::EmptyTopic)
        );
        assert_eq!(
            state.ingest(&TOPICS, &topic_127, "1.0", 0),
            Ok(IngestOutcome::UnknownTopic)
        );
        assert_eq!(
            state.ingest(&TOPICS, &topic_128, "1.0", 0),
            Err(IngestError::TopicTooLong { len: 128 })
        );
        assert_eq!(
            state.ingest(&TOPICS, TOPICS.temp_outside, &payload_64, 0),
            Err(IngestError::PayloadTooLong { len: 64 })
        );
        assert_eq!(
            state.ingest(&TOPICS, TOPICS.temp_outside, &payload_63, 0),
            Err(IngestError::InvalidFloat) // 63 ones overflows f32 to inf
        );
        assert_eq!(
            state.ingest(&TOPICS, TOPICS.temp_outside, [0xFF, 0xFE], 0),
            Err(IngestError::InvalidUtf8)
        );
    }

    #[test]
    fn formats_negative_zero_and_extreme_values_safely() {
        assert_eq!(format_temperature(Some(-0.0)), "0.0°C");
        assert_eq!(format_temperature(Some(-0.04)), "0.0°C");
        assert_eq!(format_temperature(Some(-0.05)), "-0.1°C");
        assert_eq!(format_temperature(Some(-40.0)), "-40.0°C");
        assert_eq!(format_temperature(Some(-25.5)), "-25.5°C");
        assert_eq!(format_humidity(Some(-0.0)), "Hum: 0%");
        assert_eq!(format_humidity(Some(-0.4)), "Hum: 0%");
        assert_eq!(format_humidity(Some(-5.0)), "Hum: -5%");
        assert_eq!(format_illuminance(Some(-0.0)), "0 lx");
        assert_eq!(format_illuminance(Some(-0.4)), "0 lx");
        assert_eq!(format_illuminance(Some(-12.0)), "-12 lx");
        assert_eq!(format_illuminance(Some(f32::MAX)), "-- lx");
    }

    #[test]
    fn malformed_date_and_time_do_not_overwrite_prior_valid_readings() {
        let mut state = SensorState::new();
        assert_eq!(
            state.ingest(&TOPICS, TOPICS.system_date, " 2026-09-25 \r\n", 1_000),
            Ok(IngestOutcome::Updated(UpdatedFields::single(
                SensorField::SystemDate
            )))
        );
        assert_eq!(
            state.ingest(&TOPICS, TOPICS.system_time, " 22:30:15 \n", 1_000),
            Ok(IngestOutcome::Updated(UpdatedFields::single(
                SensorField::SystemTime
            )))
        );

        for bad_date in ["2026-02-29", "not-a-date", "2026-13-01", "   "] {
            assert_eq!(
                state.ingest(&TOPICS, TOPICS.system_date, bad_date, 2_000),
                Err(IngestError::InvalidDate),
                "expected InvalidDate for {bad_date:?}"
            );
        }
        for bad_time in ["24:00", "12:60", "bad", "   "] {
            assert_eq!(
                state.ingest(&TOPICS, TOPICS.system_time, bad_time, 2_000),
                Err(IngestError::InvalidTime),
                "expected InvalidTime for {bad_time:?}"
            );
        }

        let snap = state.snapshot(2_000);
        assert_eq!(
            snap.system_date,
            Some(Stamped::new(
                CivilDate::try_new(2026, 9, 25).unwrap(),
                1_000
            ))
        );
        assert_eq!(
            snap.system_time,
            Some(Stamped::new(TimeOfDay::try_new(22, 30, 15).unwrap(), 1_000))
        );
    }
}
