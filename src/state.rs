//! Shared inter-task state, command channels, and signals for the firmware.

use embassy_sync::blocking_mutex::raw::CriticalSectionRawMutex;
use embassy_sync::channel::Channel;
use embassy_sync::mutex::Mutex;
use embassy_sync::signal::Signal;
use weather_core::sensors::SensorState;

/// Shared sensor state written by `mqtt_task` and snapshotted by `ui_task`.
pub type SharedSensors = Mutex<CriticalSectionRawMutex, SensorState>;

/// Commands sent from user-input tasks to the display/backlight owner task.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UiCommand {
    /// Advance the backlight brightness to the next level in the cycle.
    CycleBacklight,
}

/// Bounded command channel delivering user input actions to `ui_task`.
pub type UiCommandChannel = Channel<CriticalSectionRawMutex, UiCommand, 4>;

/// Signal toggling the WS2812 RGB LED animation on long button press.
pub type RgbToggleSignal = Signal<CriticalSectionRawMutex, ()>;
