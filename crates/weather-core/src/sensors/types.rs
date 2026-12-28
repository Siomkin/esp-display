//! Sensor topic mappings, field bitsets, snapshots, and ingestion error types.

use core::error::Error;
use core::fmt;

use crate::clock::{CivilDate, Stamped, TimeOfDay};

/// Maximum accepted MQTT topic length in bytes (matching the 128-byte C buffer).
pub const MAX_TOPIC_LEN: usize = 127;

/// Maximum accepted MQTT payload length in bytes (matching the 64-byte C buffer).
pub const MAX_PAYLOAD_LEN: usize = 63;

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

/// Identifies which field in [`crate::sensors::SensorState`] was updated by an MQTT message.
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

/// Result of dispatching a validated MQTT message into [`crate::sensors::SensorState`].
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
