use weather_core::clock::*;

#[test]
fn offset_crosses_midnight_spec_scenario() {
    // Spec: offset=3, date=2026-09-25, time=22:30 -> 01:30 and SAT, 26 SEP
    let date: CivilDate = "2026-09-25".parse().unwrap();
    let time: TimeOfDay = "22:30".parse().unwrap();
    let mut tracker = ClockTracker::new();

    let snap = tracker.update(
        Some(Stamped::new(time, 1_000)),
        Some(Stamped::new(date, 1_000)),
        1_000,
        3,
    );

    assert_eq!(snap.time_text, "01:30");
    assert_eq!(snap.date_text, "SAT, 26 SEP");
    assert_eq!(snap.local_hour, Some(1));
}

#[test]
fn offset_applied_before_date_arrives_preserves_prior_date() {
    // Spec: offset=3, time=22:30, no date -> 01:30; date keeps previous text
    let time: TimeOfDay = "22:30".parse().unwrap();
    let mut tracker = ClockTracker::new();

    let snap = tracker.update(Some(Stamped::new(time, 0)), None, 0, 3);
    assert_eq!(snap.time_text, "01:30");
    assert_eq!(snap.date_text, DATE_PLACEHOLDER);
    assert_eq!(snap.local_hour, Some(1));

    // Now receive a date, then let the date expire while time stays fresh
    let date: CivilDate = "2026-09-25".parse().unwrap();
    let snap2 = tracker.update(
        Some(Stamped::new(time, 0)),
        Some(Stamped::new(date, 0)),
        0,
        3,
    );
    assert_eq!(snap2.date_text, "SAT, 26 SEP");

    let after_25h = DATE_STALE_MS;
    let fresh_time: TimeOfDay = "23:15".parse().unwrap();
    let snap3 = tracker.update(
        Some(Stamped::new(fresh_time, after_25h)),
        Some(Stamped::new(date, 0)),
        after_25h,
        3,
    );
    assert_eq!(snap3.time_text, "02:15");
    assert_eq!(snap3.date_text, "SAT, 26 SEP");
}

#[test]
fn clock_counts_between_messages_and_corrects_drift() {
    // Spec: 18:33 UTC + 10 min without updates -> local time for 18:43 UTC
    let date: CivilDate = "2026-01-15".parse().unwrap();
    let time: TimeOfDay = "18:33:00".parse().unwrap();
    let t0 = 10_000;
    let mut tracker = ClockTracker::new();

    let snap = tracker.update(
        Some(Stamped::new(time, t0)),
        Some(Stamped::new(date, t0)),
        t0 + 10 * 60 * 1000,
        3,
    );
    assert_eq!(snap.time_text, "21:43");
    assert_eq!(snap.date_text, "THU, 15 JAN");

    // New message corrects drift immediately
    let corrected: TimeOfDay = "18:44:30".parse().unwrap();
    let t1 = t0 + 10 * 60 * 1000;
    let snap_corrected = tracker.update(
        Some(Stamped::new(corrected, t1)),
        Some(Stamped::new(date, t0)),
        t1,
        3,
    );
    assert_eq!(snap_corrected.time_text, "21:44");
}

#[test]
fn clock_counting_rolls_over_midnight_and_year() {
    let date: CivilDate = "2025-12-31".parse().unwrap();
    let time: TimeOfDay = "23:55:00".parse().unwrap();
    let mut tracker = ClockTracker::new();

    let snap = tracker.update(
        Some(Stamped::new(time, 0)),
        Some(Stamped::new(date, 0)),
        10 * 60 * 1000,
        0,
    );
    assert_eq!(snap.time_text, "00:05");
    assert_eq!(snap.date_text, "THU, 01 JAN");
}

#[test]
fn clock_stale_after_one_hour_shows_placeholder_and_keeps_last_date_and_hour() {
    let date: CivilDate = "2026-09-25".parse().unwrap();
    let time: TimeOfDay = "20:00".parse().unwrap();
    let mut tracker = ClockTracker::new();

    let fresh = tracker.update(
        Some(Stamped::new(time, 1_000)),
        Some(Stamped::new(date, 1_000)),
        1_000 + CLOCK_STALE_MS - 1,
        3,
    );
    assert_eq!(fresh.time_text, "23:59");
    assert_eq!(fresh.local_hour, Some(23));

    // 61 minutes without time message -> --:--
    let stale = tracker.update(
        Some(Stamped::new(time, 1_000)),
        Some(Stamped::new(date, 1_000)),
        1_000 + 61 * 60 * 1000,
        3,
    );
    assert_eq!(stale.time_text, TIME_PLACEHOLDER);
    assert_eq!(stale.date_text, "FRI, 25 SEP");
    assert_eq!(stale.local_hour, Some(23));

    // Exact 60-minute boundary is also stale
    let exact = evaluate_local_clock(
        Some(Stamped::new(time, 1_000)),
        Some(Stamped::new(date, 1_000)),
        1_000 + CLOCK_STALE_MS,
        3,
    );
    assert_eq!(exact.time, None);
    assert_eq!(exact.date, None);
}

#[test]
fn leap_year_and_month_rollovers() {
    assert!(is_leap_year(2024));
    assert!(is_leap_year(2000));
    assert!(!is_leap_year(1900));
    assert!(!is_leap_year(2026));

    // 2024-02-28 23:30 UTC + 1h -> 2024-02-29 00:30 (THU, 29 FEB)
    let leap_date: CivilDate = "2024-02-28".parse().unwrap();
    let late: TimeOfDay = "23:30".parse().unwrap();
    let res = evaluate_local_clock(
        Some(Stamped::new(late, 0)),
        Some(Stamped::new(leap_date, 0)),
        0,
        1,
    );
    assert_eq!(res.date, Some(CivilDate::try_new(2024, 2, 29).unwrap()));
    assert_eq!(res.date.unwrap().format_display(), "THU, 29 FEB");

    // 2025-02-28 23:30 UTC + 1h -> 2025-03-01 00:30 (SAT, 01 MAR)
    let non_leap: CivilDate = "2025-02-28".parse().unwrap();
    let res2 = evaluate_local_clock(
        Some(Stamped::new(late, 0)),
        Some(Stamped::new(non_leap, 0)),
        0,
        1,
    );
    assert_eq!(res2.date, Some(CivilDate::try_new(2025, 3, 1).unwrap()));
    assert_eq!(res2.date.unwrap().format_display(), "SAT, 01 MAR");
}

#[test]
fn negative_timezone_rolls_backward_across_year() {
    let date: CivilDate = "2026-01-01".parse().unwrap();
    let time: TimeOfDay = "02:15".parse().unwrap();
    let res = evaluate_local_clock(
        Some(Stamped::new(time, 0)),
        Some(Stamped::new(date, 0)),
        0,
        -5,
    );
    assert_eq!(res.time, Some(TimeOfDay::try_new(21, 15, 0).unwrap()));
    assert_eq!(res.date, Some(CivilDate::try_new(2025, 12, 31).unwrap()));
    assert_eq!(res.date.unwrap().format_display(), "WED, 31 DEC");
}

#[test]
fn missing_date_negative_offset_wraps_cleanly() {
    let time: TimeOfDay = "01:20".parse().unwrap();
    let res = evaluate_local_clock(Some(Stamped::new(time, 0)), None, 0, -5);
    assert_eq!(res.time, Some(TimeOfDay::try_new(20, 20, 0).unwrap()));
    assert_eq!(res.date, None);
}

#[test]
fn civil_date_and_time_of_day_getters_expose_validated_components() {
    let date = CivilDate::try_new(2026, 9, 25).unwrap();
    assert_eq!(date.year(), 2026);
    assert_eq!(date.month(), 9);
    assert_eq!(date.day(), 25);

    let time = TimeOfDay::try_new(22, 30, 45).unwrap();
    assert_eq!(time.hour(), 22);
    assert_eq!(time.minute(), 30);
    assert_eq!(time.second(), 45);
}

#[test]
fn civil_date_round_trips_across_centuries() {
    for days in [-50_000, -1, 0, 1, 19_782, 20_721, 50_000] {
        let c = civil_from_days(days);
        assert_eq!(days_from_civil(c.year(), c.month(), c.day()), days);
    }
}

#[test]
fn rejects_invalid_date_and_time_strings() {
    assert!("2026-02-29".parse::<CivilDate>().is_err());
    assert!("2026-13-01".parse::<CivilDate>().is_err());
    assert!("2026-04-31".parse::<CivilDate>().is_err());
    assert!("26-09-25".parse::<CivilDate>().is_err());
    assert!("2026/09/25".parse::<CivilDate>().is_err());
    assert!("2026-09-25-01".parse::<CivilDate>().is_err());
    assert!("".parse::<CivilDate>().is_err());

    assert!("24:00".parse::<TimeOfDay>().is_err());
    assert!("12:60".parse::<TimeOfDay>().is_err());
    assert!("12:30:60".parse::<TimeOfDay>().is_err());
    assert!("12".parse::<TimeOfDay>().is_err());
    assert!("12:30:00:00".parse::<TimeOfDay>().is_err());
    assert!("12:3a".parse::<TimeOfDay>().is_err());
    assert!("".parse::<TimeOfDay>().is_err());
}

#[test]
fn trims_leading_and_trailing_ascii_whitespace_on_date_and_time() {
    assert_eq!(
        "  2026-01-15 \r\n".parse::<CivilDate>(),
        Ok(CivilDate::try_new(2026, 1, 15).unwrap())
    );
    assert_eq!(
        "\t08:05 \n".parse::<TimeOfDay>(),
        Ok(TimeOfDay::try_new(8, 5, 0).unwrap())
    );
    assert_eq!(
        " 23:59:59\r\n".parse::<TimeOfDay>(),
        Ok(TimeOfDay::try_new(23, 59, 59).unwrap())
    );
}

#[test]
fn utc_minute_computes_epoch_dates_elapsed_rollover_and_staleness() {
    let mut tracker = ClockTracker::new();

    // Epoch: 2000-01-01 00:00 UTC -> 0
    let epoch_date: CivilDate = "2000-01-01".parse().unwrap();
    let midnight: TimeOfDay = "00:00:00".parse().unwrap();
    let snap_epoch = tracker.update(
        Some(Stamped::new(midnight, 0)),
        Some(Stamped::new(epoch_date, 0)),
        0,
        3,
    );
    assert_eq!(snap_epoch.utc_minute, Some(0));

    // 2026-12-28 15:50 UTC -> 9858 days * 1440 + 15*60 + 50 = 14_196_470
    let date_2026: CivilDate = "2026-12-28".parse().unwrap();
    let time_2026: TimeOfDay = "15:50:29".parse().unwrap();
    let snap_2026 = tracker.update(
        Some(Stamped::new(time_2026, 1_000)),
        Some(Stamped::new(date_2026, 1_000)),
        1_000,
        3,
    );
    assert_eq!(snap_2026.utc_minute, Some(9_858 * 1_440 + 15 * 60 + 50));

    // Elapsed seconds roll over minute and midnight boundaries
    let year_end: CivilDate = "2026-12-31".parse().unwrap();
    let late: TimeOfDay = "23:59:30".parse().unwrap();
    let base_min = evaluate_utc_minute(
        Some(Stamped::new(late, 5_000)),
        Some(Stamped::new(year_end, 5_000)),
        5_000,
    )
    .unwrap();
    // +30s advances to 2027-01-01 00:00:00
    let rolled = evaluate_utc_minute(
        Some(Stamped::new(late, 5_000)),
        Some(Stamped::new(year_end, 5_000)),
        35_000,
    );
    assert_eq!(rolled, Some(base_min + 1));

    // Missing or stale time/date yields None
    assert_eq!(
        evaluate_utc_minute(Some(Stamped::new(late, 0)), None, 0),
        None
    );
    assert_eq!(
        evaluate_utc_minute(None, Some(Stamped::new(year_end, 0)), 0),
        None
    );
    assert_eq!(
        evaluate_utc_minute(
            Some(Stamped::new(late, 0)),
            Some(Stamped::new(year_end, 0)),
            CLOCK_STALE_MS,
        ),
        None
    );
    assert_eq!(
        evaluate_utc_minute(
            Some(Stamped::new(late, DATE_STALE_MS)),
            Some(Stamped::new(year_end, 0)),
            DATE_STALE_MS,
        ),
        None
    );
}

#[test]
fn utc_midnight_time_before_date_reconciles_rollover_and_converges() {
    let mut tracker = ClockTracker::new();
    let d1: CivilDate = "2000-01-01".parse().unwrap();
    let d2: CivilDate = "2000-01-02".parse().unwrap();
    let t_late: TimeOfDay = "23:59".parse().unwrap();
    let t_mid: TimeOfDay = "00:00".parse().unwrap();

    // 2000-01-01 23:59 UTC -> minute 1439.
    let s1 = tracker.update(
        Some(Stamped::new(t_late, 1_000)),
        Some(Stamped::new(d1, 1_000)),
        1_000,
        0,
    );
    assert_eq!(s1.utc_minute, Some(1439));
    assert_eq!(s1.date_text, "SAT, 01 JAN");

    // 60s later: 00:00 arrives while date is still 2000-01-01 (delayed).
    let s2 = tracker.update(
        Some(Stamped::new(t_mid, 61_000)),
        Some(Stamped::new(d1, 1_000)),
        61_000,
        0,
    );
    assert_eq!(s2.utc_minute, Some(1440));
    assert_eq!(s2.time_text, "00:00");
    assert_eq!(s2.date_text, "SUN, 02 JAN");

    // Date 2000-01-02 arrives 5s later -> converges smoothly without jumping.
    let s3 = tracker.update(
        Some(Stamped::new(t_mid, 61_000)),
        Some(Stamped::new(d2, 66_000)),
        66_000,
        0,
    );
    assert_eq!(s3.utc_minute, Some(1440));
    assert_eq!(s3.date_text, "SUN, 02 JAN");

    // Also handle HH:MM quantization where 00:00 arrives only 2s after 23:59 (e.g. 23:59:58 -> 00:00:00).
    let mut tracker_q = ClockTracker::new();
    let _ = tracker_q.update(
        Some(Stamped::new(t_late, 1_000)),
        Some(Stamped::new(d1, 1_000)),
        1_000,
        0,
    );
    let sq = tracker_q.update(
        Some(Stamped::new(t_mid, 3_000)),
        Some(Stamped::new(d1, 1_000)),
        3_000,
        0,
    );
    assert_eq!(sq.utc_minute, Some(1440));
    assert_eq!(sq.date_text, "SUN, 02 JAN");
}

#[test]
fn utc_midnight_date_before_time_reconciles_rollover_and_converges() {
    let mut tracker = ClockTracker::new();
    let d1: CivilDate = "2000-01-01".parse().unwrap();
    let d2: CivilDate = "2000-01-02".parse().unwrap();
    let t_late: TimeOfDay = "23:59:50".parse().unwrap();
    let t_late2: TimeOfDay = "23:59:58".parse().unwrap();
    let t_mid: TimeOfDay = "00:00:01".parse().unwrap();

    let s1 = tracker.update(
        Some(Stamped::new(t_late, 1_000)),
        Some(Stamped::new(d1, 1_000)),
        1_000,
        0,
    );
    assert_eq!(s1.utc_minute, Some(1439));
    assert_eq!(s1.date_text, "SAT, 01 JAN");

    // New date 2000-01-02 arrives 5s early while time is still 23:59:50 (elapsed +5s = 23:59:55).
    let s2 = tracker.update(
        Some(Stamped::new(t_late, 1_000)),
        Some(Stamped::new(d2, 6_000)),
        6_000,
        0,
    );
    assert_eq!(s2.utc_minute, Some(1439));
    assert_eq!(s2.date_text, "SAT, 01 JAN");

    // Another pre-midnight time update (23:59:58) still holds 2000-01-01 without jumping +1 day.
    let s3 = tracker.update(
        Some(Stamped::new(t_late2, 9_000)),
        Some(Stamped::new(d2, 6_000)),
        9_000,
        0,
    );
    assert_eq!(s3.utc_minute, Some(1439));
    assert_eq!(s3.date_text, "SAT, 01 JAN");

    // Monotonic counting crosses midnight before 00:00 MQTT message arrives -> minute 1440.
    let s4 = tracker.update(
        Some(Stamped::new(t_late2, 9_000)),
        Some(Stamped::new(d2, 6_000)),
        11_000,
        0,
    );
    assert_eq!(s4.utc_minute, Some(1440));
    assert_eq!(s4.date_text, "SUN, 02 JAN");

    // Post-midnight time 00:00:01 arrives -> converges cleanly on 2000-01-02 minute 1440.
    let s5 = tracker.update(
        Some(Stamped::new(t_mid, 12_000)),
        Some(Stamped::new(d2, 6_000)),
        12_000,
        0,
    );
    assert_eq!(s5.utc_minute, Some(1440));
    assert_eq!(s5.date_text, "SUN, 02 JAN");
}

#[test]
fn subsequent_explicit_date_correction_is_honored() {
    let d1: CivilDate = "2000-01-01".parse().unwrap();
    let d2: CivilDate = "2000-01-02".parse().unwrap();
    let t_mid: TimeOfDay = "00:00:00".parse().unwrap();

    // Case A: Cold boot received stale retained date 2000-01-01 at 00:00:00, then broker
    // publishes corrected date 2000-01-02 5s later -> must adopt 2000-01-02 immediately.
    let mut tracker_a = ClockTracker::new();
    let a1 = tracker_a.update(
        Some(Stamped::new(t_mid, 1_000)),
        Some(Stamped::new(d1, 1_000)),
        1_000,
        0,
    );
    assert_eq!(a1.utc_minute, Some(0));

    let a2 = tracker_a.update(
        Some(Stamped::new(t_mid, 1_000)),
        Some(Stamped::new(d2, 6_000)),
        6_000,
        0,
    );
    assert_eq!(a2.utc_minute, Some(1440));
    assert_eq!(a2.date_text, "SUN, 02 JAN");

    // Case B: After midnight rollover reconciled to 2000-01-02, an explicit newer date
    // message stating 2000-01-01 overrides the rollover adjustment.
    let mut tracker_b = ClockTracker::new();
    let t_late: TimeOfDay = "23:59".parse().unwrap();
    let _ = tracker_b.update(
        Some(Stamped::new(t_late, 1_000)),
        Some(Stamped::new(d1, 1_000)),
        1_000,
        0,
    );
    let b2 = tracker_b.update(
        Some(Stamped::new(t_mid, 61_000)),
        Some(Stamped::new(d1, 1_000)),
        61_000,
        0,
    );
    assert_eq!(b2.utc_minute, Some(1440));

    let b3 = tracker_b.update(
        Some(Stamped::new(t_mid, 61_000)),
        Some(Stamped::new(d1, 65_000)),
        65_000,
        0,
    );
    assert_eq!(b3.utc_minute, Some(0));
    assert_eq!(b3.date_text, "SAT, 01 JAN");
}

#[test]
fn established_rollover_persists_past_01_00_until_new_date_arrives() {
    let mut tracker = ClockTracker::new();
    let d1: CivilDate = "2000-01-01".parse().unwrap();
    let d2: CivilDate = "2000-01-02".parse().unwrap();

    // Start at 23:59 with date 2000-01-01 (ts = 1_000).
    let s0 = tracker.update(
        Some(Stamped::new("23:59".parse().unwrap(), 1_000)),
        Some(Stamped::new(d1, 1_000)),
        1_000,
        0,
    );
    assert_eq!(s0.utc_minute, Some(1439));

    // Simulate time updating every minute from 00:00 through 02:30 while date topic
    // stops updating (remains stamped at ts = 1_000).
    for minute_after_midnight in 0..=150_u64 {
        let now_ms = 1_000 + (minute_after_midnight + 1) * 60_000;
        let hh = (minute_after_midnight / 60) as u8;
        let mm = (minute_after_midnight % 60) as u8;
        let t = TimeOfDay::try_new(hh, mm, 0).unwrap();
        let snap = tracker.update(
            Some(Stamped::new(t, now_ms)),
            Some(Stamped::new(d1, 1_000)),
            now_ms,
            0,
        );
        assert_eq!(
            snap.utc_minute,
            Some(1440 + minute_after_midnight as i32),
            "unexpected jump at {hh:02}:{mm:02}"
        );
        assert_eq!(snap.date_text, "SUN, 02 JAN");
    }

    // Delayed date 2000-01-02 finally arrives at 02:31 -> converges cleanly without jumping.
    let t_final = 1_000 + 152 * 60_000;
    let final_snap = tracker.update(
        Some(Stamped::new(TimeOfDay::try_new(2, 31, 0).unwrap(), t_final)),
        Some(Stamped::new(d2, t_final)),
        t_final,
        0,
    );
    assert_eq!(final_snap.utc_minute, Some(1440 + 151));
    assert_eq!(final_snap.date_text, "SUN, 02 JAN");
}

#[test]
fn established_rollover_survives_time_outage_while_date_stays_fresh() {
    let mut tracker = ClockTracker::new();
    let d1: CivilDate = "2000-01-01".parse().unwrap();

    // Establish rollover at midnight with delayed date.
    let s1 = tracker.update(
        Some(Stamped::new("23:59".parse().unwrap(), 1_000)),
        Some(Stamped::new(d1, 1_000)),
        1_000,
        0,
    );
    assert_eq!(s1.utc_minute, Some(1439));

    let s2 = tracker.update(
        Some(Stamped::new("00:00".parse().unwrap(), 61_000)),
        Some(Stamped::new(d1, 1_000)),
        61_000,
        0,
    );
    assert_eq!(s2.utc_minute, Some(1440));

    // Time topic goes stale after 60 minutes while date (25h freshness) remains unchanged.
    let t_stale = 61_000 + CLOCK_STALE_MS;
    let s_stale = tracker.update(
        Some(Stamped::new("00:00".parse().unwrap(), 61_000)),
        Some(Stamped::new(d1, 1_000)),
        t_stale,
        0,
    );
    assert_eq!(s_stale.utc_minute, None);

    // Time resumes at 01:01 with date still unchanged -> must report 1501 (not 61).
    let t_resume = 61_000 + 61 * 60_000;
    let s_resume = tracker.update(
        Some(Stamped::new("01:01".parse().unwrap(), t_resume)),
        Some(Stamped::new(d1, 1_000)),
        t_resume,
        0,
    );
    assert_eq!(s_resume.utc_minute, Some(1501));
    assert_eq!(s_resume.date_text, "SUN, 02 JAN");
}

#[test]
fn negative_pre_midnight_date_correction_does_not_resurrect_after_23h_time_outage() {
    let mut tracker = ClockTracker::new();
    let d1: CivilDate = "2000-01-01".parse().unwrap();
    let d2: CivilDate = "2000-01-02".parse().unwrap();

    // Establish clock at 2000-01-01 23:59:50, then receive early D+1 (2000-01-02) 5s later.
    let _ = tracker.update(
        Some(Stamped::new("23:59:50".parse().unwrap(), 1_000)),
        Some(Stamped::new(d1, 1_000)),
        1_000,
        0,
    );
    let early = tracker.update(
        Some(Stamped::new("23:59:50".parse().unwrap(), 1_000)),
        Some(Stamped::new(d2, 6_000)),
        6_000,
        0,
    );
    assert_eq!(early.utc_minute, Some(1439));
    assert_eq!(early.date_text, "SAT, 01 JAN");

    // Time drops out until 23:30 the next evening (23h 30m later; d2 is still within 25h).
    // The stale negative -1 day offset must have expired so date stays SUN, 02 JAN (2850),
    // never shifting back 24h to SAT, 01 JAN (1410).
    let t_next_evening = 6_000 + (23 * 60 + 30) * 60_000;
    let resumed = tracker.update(
        Some(Stamped::new("23:30:00".parse().unwrap(), t_next_evening)),
        Some(Stamped::new(d2, 6_000)),
        t_next_evening,
        0,
    );
    assert_eq!(resumed.utc_minute, Some(1440 + 23 * 60 + 30));
    assert_eq!(resumed.date_text, "SUN, 02 JAN");
}
