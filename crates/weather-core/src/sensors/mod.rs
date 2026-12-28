//! MQTT sensor payload validation, per-sensor staleness tracking, and UI formatting.

mod format;
mod state;
mod types;

pub use format::{
    HUMIDITY_PLACEHOLDER, ILLUMINANCE_PLACEHOLDER, TEMP_PLACEHOLDER, format_humidity,
    format_illuminance, format_temperature,
};
pub use state::{SENSOR_STALE_MS, SensorState, parse_finite_f32};
pub use types::{
    IngestError, IngestOutcome, IngestedValue, MAX_PAYLOAD_LEN, MAX_TOPIC_LEN, SensorField,
    SensorSnapshot, TopicMap, UpdatedFields, UpdatedFieldsIter,
};
