//! Validated immutable configuration structs with secret-redacted `Debug` formatting.

use std::fmt;

use weather_core::backlight::NightWindow;

/// Validated device configuration ready for Rust source code generation.
///
/// Fields are private so post-validation invariants cannot be bypassed after parsing.
#[derive(Clone, PartialEq, Eq)]
pub struct AppConfig {
    pub(crate) wifi: WifiConfig,
    pub(crate) mqtt: MqttConfig,
    pub(crate) topics: TopicsConfig,
    pub(crate) display: DisplayConfig,
}

impl AppConfig {
    /// Returns validated WiFi station settings.
    #[must_use]
    pub fn wifi(&self) -> &WifiConfig {
        &self.wifi
    }

    /// Returns validated MQTT client settings.
    #[must_use]
    pub fn mqtt(&self) -> &MqttConfig {
        &self.mqtt
    }

    /// Returns validated MQTT topic paths.
    #[must_use]
    pub fn topics(&self) -> &TopicsConfig {
        &self.topics
    }

    /// Returns validated local timezone and night-mode display settings.
    #[must_use]
    pub fn display(&self) -> &DisplayConfig {
        &self.display
    }
}

impl fmt::Debug for AppConfig {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("AppConfig")
            .field("wifi", &self.wifi)
            .field("mqtt", &self.mqtt)
            .field("topics", &self.topics)
            .field("display", &self.display)
            .finish()
    }
}

/// Validated WiFi station configuration.
#[derive(Clone, PartialEq, Eq)]
pub struct WifiConfig {
    pub(crate) ssid: String,
    pub(crate) password: String,
}

impl WifiConfig {
    /// Returns the validated WiFi SSID (1..=32 bytes).
    #[must_use]
    pub fn ssid(&self) -> &str {
        &self.ssid
    }

    /// Returns the validated WiFi password (0..=64 bytes; empty selects open auth).
    #[must_use]
    pub fn password(&self) -> &str {
        &self.password
    }
}

impl fmt::Debug for WifiConfig {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("WifiConfig")
            .field("ssid", &self.ssid)
            .field("password", &"<redacted>")
            .finish()
    }
}

/// Validated MQTT broker and client configuration.
#[derive(Clone, PartialEq, Eq)]
pub struct MqttConfig {
    pub(crate) broker_uri: String,
    pub(crate) username: Option<String>,
    pub(crate) password: Option<String>,
    pub(crate) client_id: String,
}

impl MqttConfig {
    /// Returns the validated broker URI (`mqtt://host[:port]`).
    #[must_use]
    pub fn broker_uri(&self) -> &str {
        &self.broker_uri
    }

    /// Returns the optional MQTT username (`None` when omitted or empty).
    #[must_use]
    pub fn username(&self) -> Option<&str> {
        self.username.as_deref()
    }

    /// Returns the optional MQTT password (`None` when omitted or empty).
    #[must_use]
    pub fn password(&self) -> Option<&str> {
        self.password.as_deref()
    }

    /// Returns the validated client ID prefix (1..=41 bytes; MAC suffix appended at runtime).
    #[must_use]
    pub fn client_id(&self) -> &str {
        &self.client_id
    }
}

impl fmt::Debug for MqttConfig {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("MqttConfig")
            .field("broker_uri", &self.broker_uri)
            .field("username", &self.username)
            .field("password", &self.password.as_ref().map(|_| "<redacted>"))
            .field("client_id", &self.client_id)
            .finish()
    }
}

/// Validated MQTT topic paths for weather sensors and system clock.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TopicsConfig {
    pub(crate) temp_outside: String,
    pub(crate) temp_inside: String,
    pub(crate) humidity: String,
    pub(crate) illuminance: String,
    pub(crate) system_date: String,
    pub(crate) system_time: String,
}

impl TopicsConfig {
    /// Returns the outside temperature topic path.
    #[must_use]
    pub fn temp_outside(&self) -> &str {
        &self.temp_outside
    }

    /// Returns the inside temperature topic path.
    #[must_use]
    pub fn temp_inside(&self) -> &str {
        &self.temp_inside
    }

    /// Returns the relative humidity topic path.
    #[must_use]
    pub fn humidity(&self) -> &str {
        &self.humidity
    }

    /// Returns the ambient illuminance topic path.
    #[must_use]
    pub fn illuminance(&self) -> &str {
        &self.illuminance
    }

    /// Returns the system UTC date topic path (`YYYY-MM-DD`).
    #[must_use]
    pub fn system_date(&self) -> &str {
        &self.system_date
    }

    /// Returns the system UTC time topic path (`HH:MM[:SS]`).
    #[must_use]
    pub fn system_time(&self) -> &str {
        &self.system_time
    }
}

/// Validated local timezone and night-mode display settings.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DisplayConfig {
    pub(crate) timezone_offset_hours: i8,
    pub(crate) night_window: NightWindow,
}

impl DisplayConfig {
    /// Returns the local timezone offset from UTC in whole hours (`-12..=14`).
    #[must_use]
    pub const fn timezone_offset_hours(self) -> i8 {
        self.timezone_offset_hours
    }

    /// Returns the validated local-time night-mode window (`0..=23`).
    #[must_use]
    pub const fn night_window(self) -> NightWindow {
        self.night_window
    }
}
