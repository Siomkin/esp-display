//! Debounced button press duration state machine.

/// Contact-settle debounce window in milliseconds.
pub const BUTTON_DEBOUNCE_MS: u64 = 50;

/// Minimum hold duration in milliseconds that classifies a press as a long press.
pub const BUTTON_LONG_PRESS_MS: u64 = 1_000;

/// Settled physical state of the BOOT button.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ButtonState {
    /// Button is not pressed (logic high on active-low hardware).
    Released,
    /// Button is held down (logic low on active-low hardware).
    Pressed,
}

/// High-level action emitted when a pressed button is released.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ButtonAction {
    /// Press held for strictly less than [`BUTTON_LONG_PRESS_MS`].
    ShortPress,
    /// Press held for at least [`BUTTON_LONG_PRESS_MS`].
    LongPress,
}

/// Tracks debounced button transitions and classifies releases into short or long presses.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ButtonTracker {
    state: ButtonState,
    press_start_ms: Option<u64>,
    last_hold_ms: Option<u64>,
}

impl ButtonTracker {
    /// Creates a tracker initialized with the button's boot-time state at `now_ms`.
    ///
    /// If the button is already held at boot ([`ButtonState::Pressed`]), timing starts
    /// at `now_ms` so its release is still classified cleanly.
    #[must_use]
    pub const fn new(initial_state: ButtonState, now_ms: u64) -> Self {
        let press_start_ms = match initial_state {
            ButtonState::Pressed => Some(now_ms),
            ButtonState::Released => None,
        };
        Self {
            state: initial_state,
            press_start_ms,
            last_hold_ms: None,
        }
    }

    /// Returns the most recently accepted settled button state.
    #[must_use]
    pub const fn state(&self) -> ButtonState {
        self.state
    }

    /// Returns the measured hold duration in milliseconds of the most recent release, if any.
    #[must_use]
    pub const fn last_hold_ms(&self) -> Option<u64> {
        self.last_hold_ms
    }

    /// Processes a post-debounce settled state sampled at monotonic timestamp `now_ms`.
    ///
    /// - Returns `None` if `settled` matches the current state (contact bounce).
    /// - On `Released -> Pressed`, records `now_ms` as the press start and returns `None`.
    /// - On `Pressed -> Released`, computes saturating hold duration and returns
    ///   [`ButtonAction::LongPress`] when `hold_ms >= BUTTON_LONG_PRESS_MS` or
    ///   [`ButtonAction::ShortPress`] otherwise.
    pub fn on_settled(&mut self, settled: ButtonState, now_ms: u64) -> Option<ButtonAction> {
        if settled == self.state {
            return None;
        }
        self.state = settled;

        match settled {
            ButtonState::Pressed => {
                self.press_start_ms = Some(now_ms);
                None
            }
            ButtonState::Released => {
                let hold_ms = self
                    .press_start_ms
                    .take()
                    .map_or(0, |start| now_ms.saturating_sub(start));
                self.last_hold_ms = Some(hold_ms);
                if hold_ms >= BUTTON_LONG_PRESS_MS {
                    Some(ButtonAction::LongPress)
                } else {
                    Some(ButtonAction::ShortPress)
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_bounces_without_resetting_press_start() {
        let mut tracker = ButtonTracker::new(ButtonState::Released, 0);

        // Bounce while released produces no action
        assert_eq!(tracker.on_settled(ButtonState::Released, 50), None);
        assert_eq!(tracker.state(), ButtonState::Released);

        // Genuine press at t = 100 ms
        assert_eq!(tracker.on_settled(ButtonState::Pressed, 100), None);
        assert_eq!(tracker.state(), ButtonState::Pressed);

        // Bounce while pressed at t = 900 ms must NOT reset press_start_ms
        assert_eq!(tracker.on_settled(ButtonState::Pressed, 900), None);

        // Release at t = 1100 ms -> total hold is 1000 ms (LongPress), not 200 ms
        assert_eq!(
            tracker.on_settled(ButtonState::Released, 1_100),
            Some(ButtonAction::LongPress)
        );
        assert_eq!(tracker.last_hold_ms(), Some(1_000));
    }

    #[test]
    fn classifies_short_presses_below_threshold() {
        for hold_ms in [0_u64, 50, 999] {
            let mut tracker = ButtonTracker::new(ButtonState::Released, 0);
            assert_eq!(tracker.on_settled(ButtonState::Pressed, 1_000), None);
            assert_eq!(
                tracker.on_settled(ButtonState::Released, 1_000 + hold_ms),
                Some(ButtonAction::ShortPress),
                "expected ShortPress for hold_ms={hold_ms}"
            );
            assert_eq!(tracker.last_hold_ms(), Some(hold_ms));
        }
    }

    #[test]
    fn classifies_exact_boundary_and_longer_holds_as_long_press() {
        for hold_ms in [BUTTON_LONG_PRESS_MS, BUTTON_LONG_PRESS_MS + 1, 5_000] {
            let mut tracker = ButtonTracker::new(ButtonState::Released, 0);
            assert_eq!(tracker.on_settled(ButtonState::Pressed, 500), None);
            assert_eq!(
                tracker.on_settled(ButtonState::Released, 500 + hold_ms),
                Some(ButtonAction::LongPress),
                "expected LongPress for hold_ms={hold_ms}"
            );
            assert_eq!(tracker.last_hold_ms(), Some(hold_ms));
        }
    }

    #[test]
    fn handles_button_held_at_boot() {
        let mut short_boot = ButtonTracker::new(ButtonState::Pressed, 10);
        assert_eq!(short_boot.state(), ButtonState::Pressed);
        assert_eq!(
            short_boot.on_settled(ButtonState::Released, 310),
            Some(ButtonAction::ShortPress)
        );
        assert_eq!(short_boot.last_hold_ms(), Some(300));

        let mut long_boot = ButtonTracker::new(ButtonState::Pressed, 10);
        assert_eq!(long_boot.on_settled(ButtonState::Pressed, 500), None);
        assert_eq!(
            long_boot.on_settled(ButtonState::Released, 1_010),
            Some(ButtonAction::LongPress)
        );
        assert_eq!(long_boot.last_hold_ms(), Some(1_000));
    }

    #[test]
    fn handles_sequential_presses() {
        let mut tracker = ButtonTracker::new(ButtonState::Released, 0);

        // First press: short (120 ms)
        assert_eq!(tracker.on_settled(ButtonState::Pressed, 100), None);
        assert_eq!(
            tracker.on_settled(ButtonState::Released, 220),
            Some(ButtonAction::ShortPress)
        );
        assert_eq!(tracker.last_hold_ms(), Some(120));

        // Second press: long (1500 ms)
        assert_eq!(tracker.on_settled(ButtonState::Pressed, 1_000), None);
        assert_eq!(
            tracker.on_settled(ButtonState::Released, 2_500),
            Some(ButtonAction::LongPress)
        );
        assert_eq!(tracker.last_hold_ms(), Some(1_500));

        // Third press: short (999 ms)
        assert_eq!(tracker.on_settled(ButtonState::Pressed, 3_000), None);
        assert_eq!(
            tracker.on_settled(ButtonState::Released, 3_999),
            Some(ButtonAction::ShortPress)
        );
        assert_eq!(tracker.last_hold_ms(), Some(999));
    }

    #[test]
    fn saturates_when_release_timestamp_precedes_press_start() {
        let mut tracker = ButtonTracker::new(ButtonState::Released, 0);
        assert_eq!(tracker.on_settled(ButtonState::Pressed, 5_000), None);
        assert_eq!(
            tracker.on_settled(ButtonState::Released, 4_000),
            Some(ButtonAction::ShortPress)
        );
        assert_eq!(tracker.last_hold_ms(), Some(0));
    }
}
