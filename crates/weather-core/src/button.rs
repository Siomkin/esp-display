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
