use weather_core::backlight::*;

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
