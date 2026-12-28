//! Pure `no_std` domain logic for the ESP32-C6 weather station.
//!
//! This crate has zero hardware dependencies so all clock, sensor, trend, backlight,
//! and MQTT formatting/parsing rules can be unit-tested on the host.

#![cfg_attr(not(test), no_std)]

pub mod backlight;
pub mod button;
pub mod clock;
pub mod dashboard;
pub mod layout;
pub mod mqtt;
pub mod mqtt_session;
pub mod rgb;
pub mod sensors;
pub mod text;
pub mod trend;
pub mod trend_store;
pub mod wifi;

pub use backlight::{BacklightController, NightWindow, percent_to_duty};
pub use button::{
    BUTTON_DEBOUNCE_MS, BUTTON_LONG_PRESS_MS, ButtonAction, ButtonState, ButtonTracker,
};
pub use clock::{
    CivilDate, ClockSnapshot, ClockTracker, LocalClock, Stamped, TimeOfDay, Weekday,
    evaluate_utc_minute,
};
pub use dashboard::{BacklightChange, Dashboard, DashboardTick, RESTORE_DEFER_MS, RestoreOutcome};
pub use layout::{Anchor, RegionRect};
pub use mqtt::{
    BrokerUri, MQTT_PACKET_BUF_SIZE, connect_packet_len, format_client_id, normalize_credential,
    parse_broker_uri,
};
pub use mqtt_session::{Deadline, KeepAlive, SessionAction};
pub use rgb::{FRAME_INTERVAL_MS, RAINBOW_STEPS, next_step, rainbow_color};
pub use sensors::{
    IngestError, IngestOutcome, IngestedValue, SensorField, SensorSnapshot, SensorState, TopicMap,
    UpdatedFields, format_humidity, format_illuminance, format_temperature, parse_finite_f32,
};
pub use text::FixedStr;
pub use trend::{TrendBuffer, YRange, project_point, temp_to_tenths};
pub use trend_store::{FlashRegion, SavedTrend, TrendRingStore};
pub use wifi::reconnect_delay_ms;
