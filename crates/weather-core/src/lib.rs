//! Pure `no_std` domain logic for the ESP32-C6 weather station.
//!
//! This crate has zero hardware dependencies so all clock, sensor, trend, backlight,
//! and MQTT formatting/parsing rules can be unit-tested on the host.

#![cfg_attr(not(test), no_std)]

pub mod backlight;
pub mod clock;
pub mod mqtt;
pub mod sensors;
pub mod text;
pub mod trend;

pub use backlight::{BacklightController, NightWindow, percent_to_duty};
pub use clock::{CivilDate, ClockSnapshot, ClockTracker, LocalClock, Stamped, TimeOfDay, Weekday};
pub use mqtt::{BrokerUri, format_client_id, normalize_credential, parse_broker_uri};
pub use sensors::{
    IngestError, IngestOutcome, SensorField, SensorSnapshot, SensorState, TopicMap,
    format_humidity, format_illuminance, format_temperature, parse_finite_f32,
};
pub use text::FixedStr;
pub use trend::{TrendBuffer, YRange, temp_to_tenths};
