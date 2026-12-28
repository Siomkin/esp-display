//! Backlight level cycle, 13-bit LEDC PWM duty mapping, and auto night-mode dimming.

use core::error::Error;
use core::fmt;

/// Ordered brightness levels (in percent) cycled by short button presses.
pub const LEVELS: [u8; 6] = [0, 1, 5, 10, 25, 100];

/// Index in [`LEVELS`] used on boot (`5%`).
pub const BOOT_LEVEL_INDEX: usize = 2;

/// Index in [`LEVELS`] that enables automatic night-mode dimming (`100%`).
pub const AUTO_LEVEL_INDEX: usize = 5;

/// Brightness percentage applied in auto mode during the night window.
pub const NIGHT_DIM_PERCENT: u8 = 1;

/// Full-scale duty value for 13-bit LEDC PWM (`(1 << 13) - 1`).
pub const PWM_MAX_DUTY: u16 = 8191;

/// Error returned when a night-mode hour is outside `0..=23`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct InvalidHourError {
    /// The out-of-range hour value.
    pub hour: u8,
}

impl fmt::Display for InvalidHourError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "night-mode hour {} out of range 0..=23", self.hour)
    }
}

impl Error for InvalidHourError {}

/// Local-time night-mode window `[start_hour:00, end_hour:00)`.
///
/// Supports windows crossing midnight (e.g. `22..8`), same-day windows (e.g. `1..6`),
/// and disabled night mode when `start_hour == end_hour`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct NightWindow {
    start_hour: u8,
    end_hour: u8,
}

impl NightWindow {
    /// Validates and constructs a night-mode window.
    ///
    /// # Errors
    ///
    /// Returns [`InvalidHourError`] if either hour is greater than `23`.
    pub const fn try_new(start_hour: u8, end_hour: u8) -> Result<Self, InvalidHourError> {
        if start_hour > 23 {
            return Err(InvalidHourError { hour: start_hour });
        }
        if end_hour > 23 {
            return Err(InvalidHourError { hour: end_hour });
        }
        Ok(Self {
            start_hour,
            end_hour,
        })
    }

    /// Returns the window start hour (`0..=23`).
    #[must_use]
    pub const fn start_hour(self) -> u8 {
        self.start_hour
    }

    /// Returns the window end hour (`0..=23`).
    #[must_use]
    pub const fn end_hour(self) -> u8 {
        self.end_hour
    }

    /// Returns `true` if `local_hour` falls inside the night window.
    ///
    /// Returns `false` when `local_hour` is `None` (time unknown), out of range,
    /// or when `start_hour == end_hour` (night mode disabled).
    #[must_use]
    pub const fn is_night(self, local_hour: Option<u8>) -> bool {
        let Some(hour) = local_hour else {
            return false;
        };
        if hour > 23 {
            return false;
        }
        if self.start_hour <= self.end_hour {
            hour >= self.start_hour && hour < self.end_hour
        } else {
            hour >= self.start_hour || hour < self.end_hour
        }
    }
}

/// Converts a brightness percentage (`0..=100`, clamped above 100) to a 13-bit LEDC duty.
///
/// Exact integer math matching the hardware spec: `0% == 0`, `1% == 81`, `100% == 8191`.
#[must_use]
pub const fn percent_to_duty(percent: u8) -> u16 {
    let clamped = if percent > 100 { 100 } else { percent };
    ((PWM_MAX_DUTY as u32 * clamped as u32) / 100) as u16
}

/// Manages the selected backlight level and automatic night-mode dimming.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BacklightController {
    level_index: usize,
    night_window: NightWindow,
    last_local_hour: Option<u8>,
    applied_percent: Option<u8>,
}

impl BacklightController {
    /// Creates a new backlight controller starting at the boot level (`5%`).
    #[must_use]
    pub const fn new(night_window: NightWindow) -> Self {
        Self {
            level_index: BOOT_LEVEL_INDEX,
            night_window,
            last_local_hour: None,
            applied_percent: None,
        }
    }

    /// Returns the boot brightness percentage (`5%`).
    #[must_use]
    pub const fn boot_percent(&self) -> u8 {
        LEVELS[BOOT_LEVEL_INDEX]
    }

    /// Returns the configured level index (`0..LEVELS.len()`).
    #[must_use]
    pub const fn level_index(&self) -> usize {
        self.level_index
    }

    /// Returns the nominal percentage of the currently selected level.
    #[must_use]
    pub const fn selected_level_percent(&self) -> u8 {
        LEVELS[self.level_index]
    }

    /// Returns `true` when the 100% (auto) level is selected.
    #[must_use]
    pub const fn is_auto(&self) -> bool {
        self.level_index == AUTO_LEVEL_INDEX
    }

    /// Returns the effective brightness percentage accounting for night mode.
    #[must_use]
    pub const fn effective_percent(&self) -> u8 {
        if self.is_auto() && self.night_window.is_night(self.last_local_hour) {
            NIGHT_DIM_PERCENT
        } else {
            LEVELS[self.level_index]
        }
    }

    /// Returns the 13-bit LEDC PWM duty for the current effective brightness.
    #[must_use]
    pub const fn effective_duty(&self) -> u16 {
        percent_to_duty(self.effective_percent())
    }

    /// Marks the boot brightness level as applied after the first frame is flushed
    /// and returns that percentage (`5%`).
    pub fn enable_at_boot(&mut self) -> u8 {
        let pct = self.effective_percent();
        self.applied_percent = Some(pct);
        pct
    }

    /// Advances to the next brightness level in the cycle
    /// (`5% -> 10% -> 25% -> 100% (auto) -> 0% -> 1% -> 5%`).
    ///
    /// When entering the auto level during the night window, returns `1%` directly
    /// without ever transitioning through `100%`.
    pub fn cycle(&mut self) -> u8 {
        self.level_index = (self.level_index + 1) % LEVELS.len();
        let target = self.effective_percent();
        self.applied_percent = Some(target);
        target
    }

    /// Updates the known local hour and returns `Some(percent)` if the backlight
    /// brightness must change (only possible in the auto level).
    ///
    /// Passing `None` preserves the previously known local hour so transient clock
    /// outages do not abruptly wake the screen at night.
    pub fn update_local_hour(&mut self, local_hour: Option<u8>) -> Option<u8> {
        if let Some(hour) = local_hour {
            self.last_local_hour = Some(hour);
        }
        if !self.is_auto() {
            return None;
        }
        let target = self.effective_percent();
        if self.applied_percent == Some(target) {
            None
        } else {
            self.applied_percent = Some(target);
            Some(target)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cycle_from_boot_matches_spec_order() {
        let window = NightWindow::try_new(22, 8).unwrap();
        let mut ctrl = BacklightController::new(window);
        assert_eq!(ctrl.enable_at_boot(), 5);

        let sequence: [u8; 6] = core::array::from_fn(|_| ctrl.cycle());
        assert_eq!(sequence, [10, 25, 100, 0, 1, 5]);
    }

    #[test]
    fn pwm_duty_matches_13_bit_full_scale() {
        assert_eq!(percent_to_duty(0), 0);
        assert_eq!(percent_to_duty(1), 81);
        assert_eq!(percent_to_duty(5), 409);
        assert_eq!(percent_to_duty(10), 819);
        assert_eq!(percent_to_duty(25), 2047);
        assert_eq!(percent_to_duty(100), 8191);
        assert_eq!(percent_to_duty(200), 8191);
    }

    #[test]
    fn night_window_crossing_midnight() {
        let window = NightWindow::try_new(22, 8).unwrap();
        assert!(!window.is_night(Some(21)));
        assert!(window.is_night(Some(22)));
        assert!(window.is_night(Some(23)));
        assert!(window.is_night(Some(0)));
        assert!(window.is_night(Some(7)));
        assert!(!window.is_night(Some(8)));
        assert!(!window.is_night(Some(12)));
        assert!(!window.is_night(None));
    }

    #[test]
    fn night_window_within_one_day() {
        let window = NightWindow::try_new(1, 6).unwrap();
        assert!(!window.is_night(Some(0)));
        assert!(window.is_night(Some(1)));
        assert!(window.is_night(Some(3)));
        assert!(window.is_night(Some(5)));
        assert!(!window.is_night(Some(6)));
        assert!(!window.is_night(Some(12)));
    }

    #[test]
    fn equal_hours_disable_night_mode() {
        let window = NightWindow::try_new(22, 22).unwrap();
        for hour in 0..=23 {
            assert!(!window.is_night(Some(hour)));
        }
    }

    #[test]
    fn rejects_invalid_night_hours() {
        assert_eq!(
            NightWindow::try_new(24, 8),
            Err(InvalidHourError { hour: 24 })
        );
        assert_eq!(
            NightWindow::try_new(22, 25),
            Err(InvalidHourError { hour: 25 })
        );
    }

    #[test]
    fn entering_auto_at_night_goes_straight_to_one_percent() {
        let window = NightWindow::try_new(22, 8).unwrap();
        let mut ctrl = BacklightController::new(window);
        ctrl.enable_at_boot();

        // Advance to 25% while local time is 23:30
        assert_eq!(ctrl.cycle(), 10);
        assert_eq!(ctrl.cycle(), 25);
        assert_eq!(ctrl.update_local_hour(Some(23)), None);
        assert_eq!(ctrl.effective_percent(), 25);

        // Press from 25% into Auto: must return 1% immediately, never 100%
        assert_eq!(ctrl.cycle(), 1);
        assert!(ctrl.is_auto());
        assert_eq!(ctrl.effective_duty(), 81);

        // Subsequent 1 Hz updates at the same hour emit no redundant PWM update
        assert_eq!(ctrl.update_local_hour(Some(23)), None);

        // Morning transition restores 100%
        assert_eq!(ctrl.update_local_hour(Some(8)), Some(100));
        assert_eq!(ctrl.effective_duty(), 8191);
    }

    #[test]
    fn entering_auto_before_time_known_stays_100_until_night_arrives() {
        let window = NightWindow::try_new(22, 8).unwrap();
        let mut ctrl = BacklightController::new(window);
        ctrl.enable_at_boot();

        assert_eq!(ctrl.cycle(), 10);
        assert_eq!(ctrl.cycle(), 25);
        assert_eq!(ctrl.cycle(), 100);
        assert!(ctrl.is_auto());

        // Still unknown -> no change
        assert_eq!(ctrl.update_local_hour(None), None);
        assert_eq!(ctrl.effective_percent(), 100);

        // Night time arrives -> dims to 1%
        assert_eq!(ctrl.update_local_hour(Some(23)), Some(1));
        assert_eq!(ctrl.effective_percent(), 1);

        // Clock outage (None) keeps last known night hour
        assert_eq!(ctrl.update_local_hour(None), None);
        assert_eq!(ctrl.effective_percent(), 1);
    }

    #[test]
    fn fixed_level_ignores_night_mode_and_leaving_auto_stays_off() {
        let window = NightWindow::try_new(22, 8).unwrap();
        let mut ctrl = BacklightController::new(window);
        ctrl.enable_at_boot();
        ctrl.update_local_hour(Some(23));

        // 10%, 25% ignore night mode
        assert_eq!(ctrl.cycle(), 10);
        assert_eq!(ctrl.update_local_hour(Some(23)), None);
        assert_eq!(ctrl.cycle(), 25);
        assert_eq!(ctrl.update_local_hour(Some(23)), None);

        // Enter Auto (1%), then press to 0%
        assert_eq!(ctrl.cycle(), 1);
        assert_eq!(ctrl.cycle(), 0);
        assert_eq!(ctrl.update_local_hour(Some(23)), None);
        assert_eq!(ctrl.effective_percent(), 0);
        assert_eq!(ctrl.effective_duty(), 0);
    }
}
