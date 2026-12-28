//! Timestamped sensor state ingestion, strict finite float parsing, and staleness filtering.

use crate::clock::{CLOCK_STALE_MS, CivilDate, DATE_STALE_MS, Stamped, TimeOfDay};
use crate::sensors::types::{
    IngestError, IngestOutcome, IngestedValue, MAX_PAYLOAD_LEN, MAX_TOPIC_LEN, SensorField,
    SensorSnapshot, TopicMap, UpdatedFields,
};

/// Duration (5 minutes) without an update after which a numeric sensor is stale.
pub const SENSOR_STALE_MS: u64 = 5 * 60 * 1000;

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
