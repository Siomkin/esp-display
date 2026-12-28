use weather_core::button::*;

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
