use weather_core::backlight::NightWindow;
use weather_core::dashboard::*;
use weather_core::sensors::SensorSnapshot;
use weather_core::trend_store::SavedTrend;

use weather_core::clock::{CivilDate, Stamped, TimeOfDay, evaluate_utc_minute};
use weather_core::trend::{TREND_CAPACITY, TREND_PERIOD_MS};

fn make_sensors(
    temp_outside: Option<f32>,
    date: Option<(&str, u64)>,
    time: Option<(&str, u64)>,
) -> SensorSnapshot {
    SensorSnapshot {
        temp_outside,
        temp_inside: None,
        humidity: None,
        illuminance: None,
        system_date: date.map(|(s, ts)| Stamped::new(s.parse::<CivilDate>().unwrap(), ts)),
        system_time: time.map(|(s, ts)| Stamped::new(s.parse::<TimeOfDay>().unwrap(), ts)),
    }
}

fn make_saved(utc_minute: i32) -> SavedTrend {
    let mut samples = [None; TREND_CAPACITY];
    samples[117] = Some(190);
    samples[118] = Some(195);
    samples[119] = Some(200);
    SavedTrend {
        utc_minute,
        samples,
    }
}

#[test]
fn defers_poll_while_awaiting_utc_then_reconciles_without_double_gap() {
    let night = NightWindow::try_new(22, 8).unwrap();
    let now_date = "2026-12-28".parse::<CivilDate>().unwrap();
    let now_time = "16:00:00".parse::<TimeOfDay>().unwrap();
    let now_utc = evaluate_utc_minute(
        Some(Stamped::new(now_time, 5_000)),
        Some(Stamped::new(now_date, 5_000)),
        5_000,
    )
    .unwrap();

    let saved = make_saved(now_utc - 5);
    let mut dash = Dashboard::new(night, 3, Some(saved));
    let boot = dash.enable_boot_backlight();
    assert_eq!(boot.effective_percent, 5);
    assert_eq!(boot.effective_duty, 409);

    // At t=3s, outside temp arrives BEFORE UTC time/date -> poll must be deferred
    let t3 = dash.tick(&make_sensors(Some(21.5), None, None), 3_000);
    assert!(dash.has_pending_restore());
    assert!(!dash.trend().started());
    assert_eq!(t3.restore_outcome, None);
    assert_eq!(t3.save_trend, None);

    // At t=5s, UTC time & date arrive -> restores shifted history + current temp in slot 119
    let t5 = dash.tick(
        &make_sensors(
            Some(21.5),
            Some(("2026-12-28", 5_000)),
            Some(("16:00:00", 5_000)),
        ),
        5_000,
    );
    assert!(!dash.has_pending_restore());
    assert_eq!(
        t5.restore_outcome,
        Some(RestoreOutcome::Restored {
            gap_minutes: 5,
            sample_count: 4,
        })
    );
    // No redundant flash write on restore tick itself
    assert_eq!(t5.save_trend, None);
    assert_eq!(dash.trend().get(114), Some(Some(200)));
    assert_eq!(dash.trend().get(118), Some(None));
    assert_eq!(dash.trend().get(119), Some(Some(215)));

    // 60 seconds later, poll records next sample and emits save_trend
    let t65 = dash.tick(
        &make_sensors(
            Some(21.7),
            Some(("2026-12-28", 5_000)),
            Some(("16:00:00", 5_000)),
        ),
        5_000 + TREND_PERIOD_MS,
    );
    let saved_out = t65.save_trend.expect("must emit flash save after 1 minute");
    assert_eq!(saved_out.utc_minute, now_utc + 1);
    assert_eq!(saved_out.samples[119], Some(217));
    assert_eq!(saved_out.samples[118], Some(215));
}

#[test]
fn discards_stale_saved_trend_and_immediately_records_fresh_sample() {
    let night = NightWindow::try_new(22, 8).unwrap();
    let now_utc = evaluate_utc_minute(
        Some(Stamped::new("16:00:00".parse().unwrap(), 2_000)),
        Some(Stamped::new("2026-12-28".parse().unwrap(), 2_000)),
        2_000,
    )
    .unwrap();

    let saved = make_saved(now_utc - 180);
    let mut dash = Dashboard::new(night, 3, Some(saved));
    let tick = dash.tick(
        &make_sensors(
            Some(-1.2),
            Some(("2026-12-28", 2_000)),
            Some(("16:00:00", 2_000)),
        ),
        2_000,
    );

    assert_eq!(
        tick.restore_outcome,
        Some(RestoreOutcome::Discarded {
            gap_minutes: 180,
            saved_utc_minute: now_utc - 180,
            now_utc_minute: now_utc,
        })
    );
    assert_eq!(dash.trend().sample_count(), 1);
    assert_eq!(dash.trend().get(119), Some(Some(-12)));
    let saved_out = tick
        .save_trend
        .expect("fresh sample after discard should save");
    assert_eq!(saved_out.utc_minute, now_utc);
}

#[test]
fn drops_pending_restore_after_two_live_samples_without_utc() {
    let night = NightWindow::try_new(22, 8).unwrap();
    let saved = make_saved(14_000_000);
    let mut dash = Dashboard::new(night, 3, Some(saved));

    // Past RESTORE_DEFER_MS (15s), first live sample runs while still keeping pending_restore
    // in case UTC arrives moments later on a slow WiFi boot.
    let t16 = dash.tick(&make_sensors(Some(10.0), None, None), RESTORE_DEFER_MS);
    assert_eq!(dash.trend().sample_count(), 1);
    assert!(dash.has_pending_restore());
    assert_eq!(t16.restore_outcome, None);

    // One minute later (2nd live sample), pending_restore is dropped cleanly.
    let t76 = dash.tick(
        &make_sensors(Some(10.5), None, None),
        RESTORE_DEFER_MS + TREND_PERIOD_MS,
    );
    assert!(!dash.has_pending_restore());
    assert_eq!(
        t76.restore_outcome,
        Some(RestoreOutcome::DroppedForLiveData)
    );
    assert_eq!(dash.trend().sample_count(), 2);
}

#[test]
fn button_cycle_and_auto_night_mode_transitions() {
    let night = NightWindow::try_new(22, 8).unwrap();
    let mut dash = Dashboard::new(night, 3, None);
    assert_eq!(dash.enable_boot_backlight().effective_percent, 5);

    // 20:00 UTC + 3h = 23:00 local (inside 22..8 night window)
    let _ = dash.tick(
        &make_sensors(None, Some(("2026-12-28", 1_000)), Some(("20:00:00", 1_000))),
        1_000,
    );

    assert_eq!(dash.cycle_backlight().effective_percent, 10);
    assert_eq!(dash.cycle_backlight().effective_percent, 25);
    let auto = dash.cycle_backlight();
    assert!(auto.is_auto);
    assert_eq!(auto.selected_percent, 100);
    assert_eq!(auto.effective_percent, 1);
    assert_eq!(auto.effective_duty, 81);

    // Morning arrives: 05:00 UTC + 3h = 08:00 local -> auto jumps to 100%
    let morning = dash.tick(
        &make_sensors(None, Some(("2026-12-29", 2_000)), Some(("05:00:00", 2_000))),
        2_000,
    );
    assert_eq!(morning.backlight_percent, Some(100));
}

#[test]
fn twenty_four_hour_outage_suppresses_redundant_empty_saves() {
    let night = NightWindow::try_new(22, 8).unwrap();
    let mut dash = Dashboard::new(night, 3, None);
    let _ = dash.enable_boot_backlight();

    let mut save_count = 0_usize;
    // 5 minutes of valid outside temperature + 23h55m of None (1440 minutes total).
    for minute in 0..1_440_u64 {
        let now_ms = minute * TREND_PERIOD_MS;
        let temp = if minute < 5 { Some(20.0) } else { None };
        // Refresh UTC time/date every minute so clock stays fresh throughout the 24h test.
        let day = 28 + (minute / 1_440);
        let hh = (minute / 60) % 24;
        let mm = minute % 60;
        let date_str = format!("2026-12-{day:02}");
        let time_str = format!("{hh:02}:{mm:02}:00");
        let tick = dash.tick(
            &make_sensors(
                temp,
                Some((date_str.as_str(), now_ms)),
                Some((time_str.as_str(), now_ms)),
            ),
            now_ms,
        );
        if tick.save_trend.is_some() {
            save_count += 1;
        }
    }

    // 5 valid samples + 119 shifting Nones + 1 final transition-to-empty = 125 saves (never 1,440).
    assert_eq!(save_count, 125);
    assert!(dash.trend().is_empty());

    // Recovery at minute 1440 resumes saving immediately.
    let t_recover = 1_440 * TREND_PERIOD_MS;
    let recovered = dash.tick(
        &make_sensors(
            Some(19.2),
            Some(("2026-12-29", t_recover)),
            Some(("00:00:00", t_recover)),
        ),
        t_recover,
    );
    assert!(recovered.save_trend.is_some());
    assert_eq!(dash.trend().get(119), Some(Some(192)));
}

#[test]
fn utc_first_restore_fills_slot_119_on_first_live_temp_within_same_minute() {
    let night = NightWindow::try_new(22, 8).unwrap();
    let now_utc = evaluate_utc_minute(
        Some(Stamped::new("16:00:00".parse().unwrap(), 1_000)),
        Some(Stamped::new("2026-12-28".parse().unwrap(), 1_000)),
        1_000,
    )
    .unwrap();

    let saved = make_saved(now_utc - 5);
    let mut dash = Dashboard::new(night, 3, Some(saved));
    let _ = dash.enable_boot_backlight();

    // t=1s: UTC date & time arrive before outside temperature -> restores shifted history
    // with slot 119 awaiting the current minute's live reading.
    let t1 = dash.tick(
        &make_sensors(None, Some(("2026-12-28", 1_000)), Some(("16:00:00", 1_000))),
        1_000,
    );
    assert_eq!(
        t1.restore_outcome,
        Some(RestoreOutcome::Restored {
            gap_minutes: 5,
            sample_count: 3,
        })
    );
    assert_eq!(t1.save_trend, None);
    assert_eq!(dash.trend().get(114), Some(Some(200)));
    assert_eq!(dash.trend().get(119), Some(None));

    // t=2s: outside temp 21.0°C arrives -> fills slot 119 in-place without shifting and saves!
    let t2 = dash.tick(
        &make_sensors(
            Some(21.0),
            Some(("2026-12-28", 1_000)),
            Some(("16:00:00", 1_000)),
        ),
        2_000,
    );
    assert_eq!(dash.trend().get(114), Some(Some(200)));
    assert_eq!(dash.trend().get(118), Some(None));
    assert_eq!(dash.trend().get(119), Some(Some(210)));
    let saved_out = t2
        .save_trend
        .expect("in-place slot 119 fill must emit save_trend");
    assert_eq!(saved_out.utc_minute, now_utc);
    assert_eq!(saved_out.samples[119], Some(210));

    // t=3s: another temp update in the same minute does not duplicate save or overwrite.
    let t3 = dash.tick(
        &make_sensors(
            Some(21.4),
            Some(("2026-12-28", 1_000)),
            Some(("16:00:00", 1_000)),
        ),
        3_000,
    );
    assert_eq!(t3.save_trend, None);
    assert_eq!(dash.trend().get(119), Some(Some(210)));
}

#[test]
fn backlight_stays_disabled_while_awaiting_first_frame_and_applies_once_ready() {
    let night = NightWindow::try_new(22, 8).unwrap();
    let mut dash = Dashboard::new(night, 3, None);
    assert_eq!(
        dash.display_boot_state(),
        DisplayBootState::AwaitingFirstFrame
    );

    // Button presses during initial-frame failure update selection while keeping PWM at 0.
    let c1 = dash.cycle_backlight();
    assert_eq!(c1.selected_percent, 10);
    assert_eq!(c1.effective_percent, 0);
    assert_eq!(c1.effective_duty, 0);

    let c2 = dash.cycle_backlight();
    assert_eq!(c2.selected_percent, 25);
    assert_eq!(c2.effective_percent, 0);

    let c3 = dash.cycle_backlight();
    assert!(c3.is_auto);
    assert_eq!(c3.selected_percent, 100);
    assert_eq!(c3.effective_percent, 0);
    assert_eq!(c3.effective_duty, 0);

    // Night time arrives while still awaiting first frame -> tick must NOT enable PWM.
    let night_tick = dash.tick(
        &make_sensors(None, Some(("2026-12-28", 1_000)), Some(("20:00:00", 1_000))),
        1_000,
    );
    assert_eq!(night_tick.backlight_percent, None);
    assert_eq!(
        dash.display_boot_state(),
        DisplayBootState::AwaitingFirstFrame
    );

    // Once initial frame succeeds, enable_boot_backlight transitions to Ready and applies
    // the selected Auto level dimmed to 1% for night mode (honoring prior button presses).
    let ready = dash.enable_boot_backlight();
    assert_eq!(dash.display_boot_state(), DisplayBootState::Ready);
    assert!(ready.is_auto);
    assert_eq!(ready.selected_percent, 100);
    assert_eq!(ready.effective_percent, 1);
    assert_eq!(ready.effective_duty, 81);

    // Morning tick now emits 100% normally.
    let morning = dash.tick(
        &make_sensors(None, Some(("2026-12-29", 2_000)), Some(("05:00:00", 2_000))),
        2_000,
    );
    assert_eq!(morning.backlight_percent, Some(100));
}

#[test]
fn utc_first_restore_crossing_minute_boundary_advances_history_before_save() {
    let night = NightWindow::try_new(22, 8).unwrap();
    // Saved snapshot at 2000-01-01 00:00 UTC (minute 0): slot 118 = 19.5°C, slot 119 = 20.0°C.
    let saved = make_saved(0);
    let mut dash = Dashboard::new(night, 0, Some(saved));
    let _ = dash.enable_boot_backlight();

    // 00:05:59 UTC (minute 5): restore saved history without outside temperature.
    let t1 = dash.tick(
        &make_sensors(None, Some(("2000-01-01", 1_000)), Some(("00:05:59", 1_000))),
        1_000,
    );
    assert_eq!(
        t1.restore_outcome,
        Some(RestoreOutcome::Restored {
            gap_minutes: 5,
            sample_count: 3,
        })
    );
    assert_eq!(t1.save_trend, None);
    assert_eq!(dash.trend().get(114), Some(Some(200)));

    // 1 second later at 00:06:00 UTC (minute 6): first live temp 21.0°C arrives.
    // Because UTC crossed minute 5 -> 6, history must advance by 1 slot so 20.0°C
    // sits at index 113 (6 minutes old) rather than 114 (5 minutes old).
    let t2 = dash.tick(
        &make_sensors(
            Some(21.0),
            Some(("2000-01-01", 1_000)),
            Some(("00:05:59", 1_000)),
        ),
        2_000,
    );
    assert_eq!(t2.clock.utc_minute, Some(6));
    assert_eq!(dash.trend().get(112), Some(Some(195)));
    assert_eq!(dash.trend().get(113), Some(Some(200)));
    assert_eq!(dash.trend().get(118), Some(None));
    assert_eq!(dash.trend().get(119), Some(Some(210)));

    let persisted = t2
        .save_trend
        .expect("crossing minute boundary with first live temp must persist");
    assert_eq!(persisted.utc_minute, 6);
    assert_eq!(persisted.samples[113], Some(200));
    assert_eq!(persisted.samples[119], Some(210));
}

#[test]
fn dashboard_reconciles_utc_midnight_rollover_for_persisted_timestamps() {
    let night = NightWindow::try_new(22, 8).unwrap();

    // Order 1: 00:00 arrives before date 2000-01-02 -> persisted utc_minute must be 1440 (not 0).
    let mut dash1 = Dashboard::new(night, 0, None);
    let _ = dash1.enable_boot_backlight();

    let t1 = dash1.tick(
        &make_sensors(
            Some(18.0),
            Some(("2000-01-01", 1_000)),
            Some(("23:59", 1_000)),
        ),
        1_000,
    );
    assert_eq!(t1.save_trend.as_ref().map(|s| s.utc_minute), Some(1439));

    let t2 = dash1.tick(
        &make_sensors(
            Some(17.8),
            Some(("2000-01-01", 1_000)),
            Some(("00:00", 61_000)),
        ),
        61_000,
    );
    assert_eq!(t2.clock.utc_minute, Some(1440));
    assert_eq!(t2.clock.date_text, "SUN, 02 JAN");
    assert_eq!(t2.save_trend.as_ref().map(|s| s.utc_minute), Some(1440));

    // Subsequent date arrival converges cleanly.
    let t3 = dash1.tick(
        &make_sensors(
            Some(17.6),
            Some(("2000-01-02", 65_000)),
            Some(("00:01", 121_000)),
        ),
        121_000,
    );
    assert_eq!(t3.save_trend.as_ref().map(|s| s.utc_minute), Some(1441));

    // Order 2: date 2000-01-02 arrives before 00:00 -> persisted utc_minute stays 1439 (not 2879).
    let mut dash2 = Dashboard::new(night, 0, None);
    let _ = dash2.enable_boot_backlight();

    let _ = dash2.tick(
        &make_sensors(
            Some(18.0),
            Some(("2000-01-01", 1_000)),
            Some(("23:58:50", 1_000)),
        ),
        1_000,
    );
    let early_date = dash2.tick(
        &make_sensors(
            Some(17.9),
            Some(("2000-01-02", 61_000)),
            Some(("23:59:50", 60_500)),
        ),
        61_000,
    );
    assert_eq!(early_date.clock.utc_minute, Some(1439));
    assert_eq!(
        early_date.save_trend.as_ref().map(|s| s.utc_minute),
        Some(1439)
    );
}

#[test]
fn cold_boot_around_midnight_holds_pending_restore_until_date_converges() {
    let night = NightWindow::try_new(22, 8).unwrap();
    // Last saved snapshot before reboot: 2000-01-01 23:59 UTC (minute 1439).
    let saved = make_saved(1439);
    let mut dash = Dashboard::new(night, 0, Some(saved));
    let _ = dash.enable_boot_backlight();

    // Reboot connects after 12s: retained date is still 2000-01-01 while time is 00:00
    // (calculated gap = -1439). Must NOT discard history or request a minute-0 flash save.
    let t1 = dash.tick(
        &make_sensors(
            Some(20.5),
            Some(("2000-01-01", 12_000)),
            Some(("00:00", 12_000)),
        ),
        12_000,
    );
    assert_eq!(t1.restore_outcome, None);
    assert_eq!(t1.save_trend, None);
    assert!(dash.has_pending_restore());

    // Even past RESTORE_DEFER_MS (t = 16s), midnight grace still protects pending_restore.
    let t2 = dash.tick(
        &make_sensors(
            Some(20.5),
            Some(("2000-01-01", 12_000)),
            Some(("00:00", 12_000)),
        ),
        16_000,
    );
    assert_eq!(t2.restore_outcome, None);
    assert_eq!(t2.save_trend, None);
    assert!(dash.has_pending_restore());

    // Corrected date 2000-01-02 arrives 5s after initial pair (t = 17s) -> gap = +1, restored!
    let t3 = dash.tick(
        &make_sensors(
            Some(20.5),
            Some(("2000-01-02", 17_000)),
            Some(("00:00", 12_000)),
        ),
        17_000,
    );
    assert!(!dash.has_pending_restore());
    assert_eq!(t3.clock.utc_minute, Some(1440));
    assert_eq!(
        t3.restore_outcome,
        Some(RestoreOutcome::Restored {
            gap_minutes: 1,
            sample_count: 4,
        })
    );
    assert_eq!(dash.trend().get(118), Some(Some(200)));
    assert_eq!(dash.trend().get(119), Some(Some(205)));
}

#[test]
fn cold_boot_midnight_grace_expires_and_discards_if_date_never_corrects() {
    let night = NightWindow::try_new(22, 8).unwrap();
    let saved = make_saved(1439);
    let mut dash = Dashboard::new(night, 0, Some(saved));
    let _ = dash.enable_boot_backlight();

    let t1 = dash.tick(
        &make_sensors(
            Some(20.5),
            Some(("2000-01-01", 1_000)),
            Some(("00:00", 1_000)),
        ),
        1_000,
    );
    assert_eq!(t1.restore_outcome, None);
    assert_eq!(t1.save_trend, None);

    // Once MIDNIGHT_RESTORE_GRACE_MS elapses without correction, cleanly discard saved
    // history and start live display recording, while suppressing flash writes until a
    // trustworthy clock update resolves the suspicious pair.
    let t_expire = 1_000 + MIDNIGHT_RESTORE_GRACE_MS;
    let t2 = dash.tick(
        &make_sensors(
            Some(20.5),
            Some(("2000-01-01", 1_000)),
            Some(("00:00", 1_000)),
        ),
        t_expire,
    );
    assert!(!dash.has_pending_restore());
    assert_eq!(
        t2.restore_outcome,
        Some(RestoreOutcome::Discarded {
            gap_minutes: -1438,
            saved_utc_minute: 1439,
            now_utc_minute: 1,
        })
    );
    assert_eq!(dash.trend().sample_count(), 1);
    assert_eq!(t2.save_trend, None);

    // When corrected date 2000-01-02 arrives later, trust is restored and next minute persists.
    let t3 = dash.tick(
        &make_sensors(
            Some(20.6),
            Some(("2000-01-02", t_expire + 1_000)),
            Some(("00:00", 1_000)),
        ),
        t_expire + 1_000,
    );
    assert_eq!(t3.clock.utc_minute, Some(1441));
    assert_eq!(t3.clock.date_text, "SUN, 02 JAN");

    let t4 = dash.tick(
        &make_sensors(
            Some(20.7),
            Some(("2000-01-02", t_expire + 1_000)),
            Some(("00:00", 1_000)),
        ),
        t_expire + TREND_PERIOD_MS,
    );
    assert_eq!(t4.save_trend.as_ref().map(|s| s.utc_minute), Some(1442));
}

#[test]
fn cold_boot_date_first_hhmm_broker_restores_when_midnight_arrives_45s_later() {
    let night = NightWindow::try_new(22, 8).unwrap();
    // Last saved snapshot: 2000-01-01 23:59 UTC (minute 1439).
    let saved = make_saved(1439);
    let mut dash = Dashboard::new(night, 0, Some(saved));
    let _ = dash.enable_boot_backlight();

    // 1 s: cold boot 45 s before midnight on an HH:MM broker where D+1 arrived before "00:00".
    let t1 = dash.tick(
        &make_sensors(
            Some(20.5),
            Some(("2000-01-02", 1_000)),
            Some(("23:59", 1_000)),
        ),
        1_000,
    );
    assert_eq!(t1.restore_outcome, None);
    assert_eq!(t1.save_trend, None);
    assert!(dash.has_pending_restore());

    // 30 s: past the old 15 s window, still holding provisionally without poisoning the anchor.
    let t30 = dash.tick(
        &make_sensors(
            Some(20.5),
            Some(("2000-01-02", 1_000)),
            Some(("23:59", 1_000)),
        ),
        30_000,
    );
    assert_eq!(t30.restore_outcome, None);
    assert_eq!(t30.save_trend, None);
    assert!(dash.has_pending_restore());

    // 46 s: "00:00" arrives 45 s after boot -> restores saved history at SUN, 02 JAN (minute 1440),
    // never advancing to MON, 03 JAN (minute 2880).
    let t46 = dash.tick(
        &make_sensors(
            Some(20.5),
            Some(("2000-01-02", 1_000)),
            Some(("00:00", 46_000)),
        ),
        46_000,
    );
    assert!(!dash.has_pending_restore());
    assert_eq!(t46.clock.utc_minute, Some(1440));
    assert_eq!(t46.clock.date_text, "SUN, 02 JAN");
    assert_eq!(
        t46.restore_outcome,
        Some(RestoreOutcome::Restored {
            gap_minutes: 1,
            sample_count: 4,
        })
    );
    assert_eq!(dash.trend().get(118), Some(Some(200)));
    assert_eq!(dash.trend().get(119), Some(Some(205)));
}

#[test]
fn late_time_correction_after_date_first_grace_expiry_repairs_clock_and_persists_correct_minute() {
    let night = NightWindow::try_new(22, 8).unwrap();
    let saved = make_saved(1439);
    let mut dash = Dashboard::new(night, 0, Some(saved));
    let _ = dash.enable_boot_backlight();

    // 1 s: cold boot receives January 2 with 23:59:58 (provisional).
    let t1 = dash.tick(
        &make_sensors(
            Some(20.0),
            Some(("2000-01-02", 1_000)),
            Some(("23:59:58", 1_000)),
        ),
        1_000,
    );
    assert_eq!(t1.restore_outcome, None);
    assert_eq!(t1.save_trend, None);

    // Grace expires at 1s + MIDNIGHT_RESTORE_GRACE_MS (76 s) with unresolved skew -> discards
    // saved history, does NOT persist 2881, and keeps the UTC rollover anchor provisional.
    let t_expire = 1_000 + MIDNIGHT_RESTORE_GRACE_MS;
    let t_exp = dash.tick(
        &make_sensors(
            Some(20.0),
            Some(("2000-01-02", 1_000)),
            Some(("23:59:58", 1_000)),
        ),
        t_expire,
    );
    assert!(!dash.has_pending_restore());
    assert_eq!(
        t_exp.restore_outcome,
        Some(RestoreOutcome::Discarded {
            gap_minutes: 1442,
            saved_utc_minute: 1439,
            now_utc_minute: 2881,
        })
    );
    assert_eq!(t_exp.save_trend, None);

    // 1 s after grace expiry: late correct time 00:01:14 arrives -> clock repairs to
    // SUN, 02 JAN (minute 1441), NOT MON, 03 JAN (minute 2881).
    let t_late = t_expire + 1_000;
    let t_repaired = dash.tick(
        &make_sensors(
            Some(20.1),
            Some(("2000-01-02", 1_000)),
            Some(("00:01:14", t_late)),
        ),
        t_late,
    );
    assert_eq!(t_repaired.clock.utc_minute, Some(1441));
    assert_eq!(t_repaired.clock.date_text, "SUN, 02 JAN");

    // 60 s after expiry: next flash save persists minute 1442 (not 2882).
    let t_next = t_expire + TREND_PERIOD_MS;
    let t_saved = dash.tick(
        &make_sensors(
            Some(20.2),
            Some(("2000-01-02", 1_000)),
            Some(("00:01:14", t_late)),
        ),
        t_next,
    );
    assert_eq!(t_saved.clock.utc_minute, Some(1442));
    assert_eq!(t_saved.clock.date_text, "SUN, 02 JAN");
    assert_eq!(
        t_saved.save_trend.as_ref().map(|s| s.utc_minute),
        Some(1442)
    );
}

#[test]
fn utc_first_restore_with_delayed_first_temp_preserves_exact_utc_alignment() {
    let night = NightWindow::try_new(22, 8).unwrap();
    let saved = make_saved(0);
    let mut dash = Dashboard::new(night, 0, Some(saved));
    let _ = dash.enable_boot_backlight();

    // 00:05:59 UTC (minute 5): restore without temperature.
    let _ = dash.tick(
        &make_sensors(None, Some(("2000-01-01", 1_000)), Some(("00:05:59", 1_000))),
        1_000,
    );
    assert_eq!(dash.trend().get(114), Some(Some(200)));

    // Regular 1s ticks with no temp until 00:06:58 (t = 60s), then a +1s clock correction
    // arrives at t = 61s putting UTC at 00:07:00 (minute 7) alongside the first live temp.
    for sec in 2..=60_u64 {
        let tick = dash.tick(
            &make_sensors(None, Some(("2000-01-01", 1_000)), Some(("00:05:59", 1_000))),
            sec * 1_000,
        );
        assert_eq!(tick.save_trend, None);
    }

    let t61 = dash.tick(
        &make_sensors(
            Some(21.0),
            Some(("2000-01-01", 1_000)),
            Some(("00:07:00", 61_000)),
        ),
        61_000,
    );
    assert_eq!(t61.clock.utc_minute, Some(7));
    assert_eq!(dash.trend().get(111), Some(Some(195)));
    assert_eq!(dash.trend().get(112), Some(Some(200)));
    assert_eq!(dash.trend().get(119), Some(Some(210)));
    let persisted = t61.save_trend.expect("must persist aligned minute-7 trend");
    assert_eq!(persisted.utc_minute, 7);
    assert_eq!(persisted.samples[112], Some(200));
    assert_eq!(persisted.samples[119], Some(210));
}

#[test]
fn cold_boot_date_first_around_midnight_restores_without_advancing_extra_day() {
    let night = NightWindow::try_new(22, 8).unwrap();
    // Last saved snapshot before reboot: 2000-01-01 23:59 UTC (minute 1439).
    let saved = make_saved(1439);
    let mut dash = Dashboard::new(night, 0, Some(saved));
    let _ = dash.enable_boot_backlight();

    // t=1s: Cold boot receives next-day date 2000-01-02 alongside pre-midnight 23:59:58.
    let t1 = dash.tick(
        &make_sensors(
            Some(20.5),
            Some(("2000-01-02", 1_000)),
            Some(("23:59:58", 1_000)),
        ),
        1_000,
    );
    assert_eq!(t1.restore_outcome, None);
    assert_eq!(t1.save_trend, None);
    assert!(dash.has_pending_restore());

    // t=2s: 23:59:59 -> still reconciling provisionally.
    let t2 = dash.tick(
        &make_sensors(
            Some(20.5),
            Some(("2000-01-02", 1_000)),
            Some(("23:59:58", 1_000)),
        ),
        2_000,
    );
    assert_eq!(t2.restore_outcome, None);
    assert_eq!(t2.save_trend, None);
    assert!(dash.has_pending_restore());

    // t=3s: Time updates to 00:00:00 while date remains 2000-01-02 (ts=1_000).
    // Because the initial inconsistent pair was provisional, ClockTracker must resolve
    // minute 1440 (2000-01-02 00:00), NOT advance to 2000-01-03 (minute 2880).
    let t3 = dash.tick(
        &make_sensors(
            Some(20.5),
            Some(("2000-01-02", 1_000)),
            Some(("00:00:00", 3_000)),
        ),
        3_000,
    );
    assert!(!dash.has_pending_restore());
    assert_eq!(t3.clock.utc_minute, Some(1440));
    assert_eq!(t3.clock.date_text, "SUN, 02 JAN");
    assert_eq!(
        t3.restore_outcome,
        Some(RestoreOutcome::Restored {
            gap_minutes: 1,
            sample_count: 4,
        })
    );
    assert_eq!(dash.trend().get(118), Some(Some(200)));
    assert_eq!(dash.trend().get(119), Some(Some(205)));
}

#[test]
fn utc_first_restore_retains_alignment_when_temp_arrives_tick_after_empty_interval() {
    let night = NightWindow::try_new(22, 8).unwrap();
    let saved = make_saved(0);
    let mut dash = Dashboard::new(night, 0, Some(saved));
    let _ = dash.enable_boot_backlight();

    // t=1s: 00:05:59 (minute 5) -> restore without temperature.
    let _ = dash.tick(
        &make_sensors(None, Some(("2000-01-01", 1_000)), Some(("00:05:59", 1_000))),
        1_000,
    );
    assert_eq!(dash.trend().get(114), Some(Some(200)));

    // t=61s: 00:06:59 (minute 6) -> empty interval records gap and advances pending UTC to 6.
    let t61 = dash.tick(
        &make_sensors(None, Some(("2000-01-01", 1_000)), Some(("00:05:59", 1_000))),
        61_000,
    );
    assert_eq!(t61.clock.utc_minute, Some(6));
    assert_eq!(dash.trend().get(113), Some(Some(200)));
    assert_eq!(t61.save_trend.as_ref().map(|s| s.utc_minute), Some(6));

    // t=62s: 00:07:01 (minute 7 via +1s clock correction) -> first live temp arrives.
    // Pending UTC reference (6) resolves delta 7 - 6 = 1 so 20.0°C moves to index 112.
    let t62 = dash.tick(
        &make_sensors(
            Some(21.0),
            Some(("2000-01-01", 1_000)),
            Some(("00:07:01", 62_000)),
        ),
        62_000,
    );
    assert_eq!(t62.clock.utc_minute, Some(7));
    assert_eq!(dash.trend().get(112), Some(Some(200)));
    assert_eq!(dash.trend().get(119), Some(Some(210)));
    assert_eq!(t62.save_trend.as_ref().map(|s| s.utc_minute), Some(7));

    // t=122s: 00:08:01 (minute 8) -> next snapshot places 20.0°C at index 111.
    let t122 = dash.tick(
        &make_sensors(
            Some(21.2),
            Some(("2000-01-01", 1_000)),
            Some(("00:07:01", 62_000)),
        ),
        122_000,
    );
    assert_eq!(t122.clock.utc_minute, Some(8));
    let persisted = t122.save_trend.expect("must persist minute-8 trend");
    assert_eq!(persisted.utc_minute, 8);
    assert_eq!(persisted.samples[111], Some(200));
    assert_eq!(persisted.samples[118], Some(210));
    assert_eq!(persisted.samples[119], Some(212));
}

#[test]
fn utc_first_restore_with_backward_clock_correction_does_not_advance_history_twice() {
    let night = NightWindow::try_new(22, 8).unwrap();
    let saved = make_saved(0);
    let mut dash = Dashboard::new(night, 0, Some(saved));
    let _ = dash.enable_boot_backlight();

    // 1 s: 00:05:00 (minute 5) -> restore history without temperature.
    let _ = dash.tick(
        &make_sensors(None, Some(("2000-01-01", 1_000)), Some(("00:05:00", 1_000))),
        1_000,
    );
    assert_eq!(dash.trend().get(114), Some(Some(200)));

    // 61 s: 1-second backward clock correction reports 00:05:59 (still minute 5) with no temp.
    // Must NOT advance history or persist a duplicate minute-5 gap.
    let t61 = dash.tick(
        &make_sensors(
            None,
            Some(("2000-01-01", 1_000)),
            Some(("00:05:59", 61_000)),
        ),
        61_000,
    );
    assert_eq!(t61.clock.utc_minute, Some(5));
    assert_eq!(t61.save_trend, None);
    assert_eq!(dash.trend().get(114), Some(Some(200)));

    // 62 s: 00:06:00 (minute 6) -> first live temperature 21.0°C arrives and advances by 1 slot.
    let t62 = dash.tick(
        &make_sensors(
            Some(21.0),
            Some(("2000-01-01", 1_000)),
            Some(("00:05:59", 61_000)),
        ),
        62_000,
    );
    assert_eq!(t62.clock.utc_minute, Some(6));
    assert_eq!(dash.trend().get(113), Some(Some(200)));
    assert_eq!(dash.trend().get(119), Some(Some(210)));
    let p6 = t62.save_trend.expect("must persist aligned minute-6 trend");
    assert_eq!(p6.utc_minute, 6);
    assert_eq!(p6.samples[113], Some(200));
    assert_eq!(p6.samples[119], Some(210));

    // 122 s: 00:07:00 (minute 7) -> 20.0°C sits at index 112 (7 minutes old).
    let t122 = dash.tick(
        &make_sensors(
            Some(21.2),
            Some(("2000-01-01", 1_000)),
            Some(("00:05:59", 61_000)),
        ),
        122_000,
    );
    let p7 = t122
        .save_trend
        .expect("must persist aligned minute-7 trend");
    assert_eq!(p7.utc_minute, 7);
    assert_eq!(p7.samples[112], Some(200));
    assert_eq!(p7.samples[118], Some(210));
    assert_eq!(p7.samples[119], Some(212));
}
