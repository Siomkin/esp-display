use weather_core::trend::*;

#[test]
fn rounding_to_tenths_matches_lroundf() {
    assert_eq!(temp_to_tenths(23.5), Some(235));
    assert_eq!(temp_to_tenths(23.54), Some(235));
    assert_eq!(temp_to_tenths(23.55), Some(236));
    assert_eq!(temp_to_tenths(-1.25), Some(-13));
    assert_eq!(temp_to_tenths(-0.04), Some(0));
    assert_eq!(temp_to_tenths(-3276.7), Some(-32767));
    // i16::MIN (-32768) is reserved as the flash None sentinel and must never be returned.
    assert_eq!(temp_to_tenths(-3276.75), None);
    assert_eq!(temp_to_tenths(f32::NAN), None);
    assert_eq!(temp_to_tenths(f32::INFINITY), None);
    assert_eq!(temp_to_tenths(5000.0), None);
}

#[test]
fn immediate_first_sample_and_stale_gaps() {
    let mut trend = TrendBuffer::new();
    assert!(trend.is_empty());
    assert!(!trend.started());
    assert_eq!(trend.y_range(), None);

    // Before first reading arrives, polling does not push anything
    assert!(!trend.poll(None, 0));
    assert!(!trend.poll(None, TREND_PERIOD_MS));
    assert!(!trend.started());
    assert_eq!(trend.revision(), 0);

    // First valid reading is captured immediately
    assert!(trend.poll(Some(20.0), 5_000));
    assert!(trend.started());
    assert_eq!(trend.sample_count(), 1);
    assert_eq!(trend.get(TREND_CAPACITY - 1), Some(Some(200)));

    // Within 1 minute, poll does not push again
    assert!(!trend.poll(Some(20.2), 5_000 + TREND_PERIOD_MS - 1));
    assert_eq!(trend.sample_count(), 1);

    // Outside sensor stops for 10 minutes -> 10 None gaps pushed
    let mut now = 5_000;
    for _ in 0..10 {
        now += TREND_PERIOD_MS;
        assert!(trend.poll(None, now));
    }
    assert_eq!(trend.sample_count(), 1);
    assert_eq!(trend.get(TREND_CAPACITY - 11), Some(Some(200)));
    for idx in (TREND_CAPACITY - 10)..TREND_CAPACITY {
        assert_eq!(trend.get(idx), Some(None));
    }

    // Readings return -> trend resumes after the gap
    now += TREND_PERIOD_MS;
    assert!(trend.poll(Some(21.3), now));
    assert_eq!(trend.sample_count(), 2);
    assert_eq!(trend.get(TREND_CAPACITY - 1), Some(Some(213)));
    assert_eq!(trend.get(TREND_CAPACITY - 2), Some(None));
}

#[test]
fn ring_buffer_shifts_and_evicts_oldest_after_120_samples() {
    let mut trend = TrendBuffer::new();
    for i in 0..125_i16 {
        trend.push(Some(i));
    }
    assert_eq!(trend.sample_count(), TREND_CAPACITY);
    assert_eq!(trend.get(0), Some(Some(5)));
    assert_eq!(trend.get(TREND_CAPACITY - 1), Some(Some(124)));
    assert_eq!(trend.get(TREND_CAPACITY), None);

    let collected: Vec<Option<i16>> = trend.iter().collect();
    assert_eq!(collected.len(), TREND_CAPACITY);
    assert_eq!(collected[0], Some(5));
    assert_eq!(collected[119], Some(124));
}

#[test]
fn y_range_pads_small_spans_to_at_least_one_degree_and_large_spans_by_one_tenth() {
    let mut trend = TrendBuffer::new();

    // Single sample 20.0°C -> span 0 -> pad 5 -> [195, 205] (1.0°C)
    trend.push(Some(200));
    let r1 = trend.y_range().unwrap();
    assert_eq!(
        r1,
        YRange {
            min_tenths: 195,
            max_tenths: 205
        }
    );
    assert!(r1.span_tenths() >= MIN_SPAN_TENTHS);

    // Span 3 tenths (20.0..20.3) -> pad (10-3+1)/2 = 4 -> [196, 207] (1.1°C)
    trend.push(Some(203));
    let r2 = trend.y_range().unwrap();
    assert_eq!(
        r2,
        YRange {
            min_tenths: 196,
            max_tenths: 207
        }
    );
    assert!(r2.span_tenths() >= MIN_SPAN_TENTHS);

    // Span 9 tenths (20.0..20.9) -> pad 1 -> [199, 210]
    trend.push(Some(209));
    assert_eq!(
        trend.y_range(),
        Some(YRange {
            min_tenths: 199,
            max_tenths: 210
        })
    );

    // Span >= 10 tenths (15.0..20.9) -> ±1 tenth pad -> [149, 210]
    trend.push(Some(150));
    assert_eq!(
        trend.y_range(),
        Some(YRange {
            min_tenths: 149,
            max_tenths: 210
        })
    );
}

#[test]
fn project_point_handles_edges_y_inversion_clamping_and_dot_bounds() {
    use weather_core::layout::{REGION_TREND, TREND_PAD};

    let w = REGION_TREND.width;
    let h = REGION_TREND.height;
    let range = YRange {
        min_tenths: 100,
        max_tenths: 200,
    };

    // Edge indices and Y-inversion (higher temperature -> smaller y at top)
    assert_eq!(project_point(0, 200, range, w, h, TREND_PAD), (2, 2));
    assert_eq!(project_point(0, 100, range, w, h, TREND_PAD), (2, 41));
    assert_eq!(
        project_point(TREND_CAPACITY - 1, 200, range, w, h, TREND_PAD),
        (297, 2)
    );
    assert_eq!(
        project_point(TREND_CAPACITY - 1, 100, range, w, h, TREND_PAD),
        (297, 41)
    );

    // Midpoint value lands near vertical center
    let (_, mid_y) = project_point(60, 150, range, w, h, TREND_PAD);
    assert!((20..=23).contains(&mid_y), "unexpected mid_y={mid_y}");

    // Out-of-range values and indices clamp cleanly to the padded plot bounds
    assert_eq!(
        project_point(0, 500, range, w, h, TREND_PAD),
        project_point(0, 200, range, w, h, TREND_PAD)
    );
    assert_eq!(
        project_point(0, -500, range, w, h, TREND_PAD),
        project_point(0, 100, range, w, h, TREND_PAD)
    );
    assert_eq!(
        project_point(TREND_CAPACITY + 50, 150, range, w, h, TREND_PAD),
        project_point(TREND_CAPACITY - 1, 150, range, w, h, TREND_PAD)
    );

    // Every 4x4 sample dot [x-2..x+2, y-2..y+2] stays strictly inside 300x44
    let mut prev_x = -1;
    for idx in 0..TREND_CAPACITY {
        for val in [i16::MIN, 90, 100, 150, 200, 250, i16::MAX] {
            let (x, y) = project_point(idx, val, range, w, h, TREND_PAD);
            assert!(
                x - 2 >= 0 && x + 2 <= w as i32,
                "dot X out of bounds for idx={idx}, val={val}: x={x}"
            );
            assert!(
                y - 2 >= 0 && y + 2 <= h as i32,
                "dot Y out of bounds for idx={idx}, val={val}: y={y}"
            );
        }
        let (x, _) = project_point(idx, 150, range, w, h, TREND_PAD);
        assert!(x >= prev_x, "x must be monotonically non-decreasing");
        prev_x = x;
    }
}

#[test]
fn samples_returns_chronological_order_across_ring_wrap() {
    let mut trend = TrendBuffer::new();
    for i in 0..135_i16 {
        trend.push(Some(i));
    }
    let ordered = trend.samples();
    assert_eq!(ordered[0], Some(15));
    assert_eq!(ordered[119], Some(134));
}

#[test]
fn reconcile_saved_handles_zero_positive_boundary_and_invalid_gaps() {
    let mut saved = [None; TREND_CAPACITY];
    saved[115] = Some(195);
    saved[118] = Some(200);
    saved[119] = Some(205);

    // Gap 0: exact copy, started at now_ms, does not overwrite slot 119
    let mut t0 = TrendBuffer::new();
    assert!(t0.reconcile_saved(&saved, 0, Some(25.0), 10_000, 1_000));
    assert!(t0.started());
    assert_eq!(t0.revision(), 1);
    assert_eq!(t0.samples(), saved);
    assert!(!t0.poll(Some(25.0), 10_000 + TREND_PERIOD_MS - 1));

    // Gap 1 with current_temp: shifts left by 1, places current_temp at slot 119
    let mut t1 = TrendBuffer::new();
    assert!(t1.reconcile_saved(&saved, 1, Some(21.0), 20_000, 1_001));
    assert_eq!(t1.get(114), Some(Some(195)));
    assert_eq!(t1.get(117), Some(Some(200)));
    assert_eq!(t1.get(118), Some(Some(205)));
    assert_eq!(t1.get(119), Some(Some(210)));

    // Gap 5 with current_temp: 4 None gaps between old newest (114) and new newest (119)
    let mut t5 = TrendBuffer::new();
    assert!(t5.reconcile_saved(&saved, 5, Some(22.4), 30_000, 1_005));
    assert_eq!(t5.get(110), Some(Some(195)));
    assert_eq!(t5.get(113), Some(Some(200)));
    assert_eq!(t5.get(114), Some(Some(205)));
    for idx in 115..119 {
        assert_eq!(t5.get(idx), Some(None));
    }
    assert_eq!(t5.get(119), Some(Some(224)));

    // Gap 5 without current_temp: all 5 trailing slots are None
    let mut t5_no_temp = TrendBuffer::new();
    assert!(t5_no_temp.reconcile_saved(&saved, 5, None, 30_000, 1_005));
    assert_eq!(t5_no_temp.get(114), Some(Some(205)));
    for idx in 115..120 {
        assert_eq!(t5_no_temp.get(idx), Some(None));
    }

    // Gap 119: newest saved sample lands at index 0
    let mut t119 = TrendBuffer::new();
    assert!(t119.reconcile_saved(&saved, 119, Some(18.0), 40_000, 1_119));
    assert_eq!(t119.get(0), Some(Some(205)));
    for idx in 1..119 {
        assert_eq!(t119.get(idx), Some(None));
    }
    assert_eq!(t119.get(119), Some(Some(180)));

    // Rejected cases leave buffer completely untouched
    let mut untouched = TrendBuffer::new();
    assert!(!untouched.reconcile_saved(&saved, -1, Some(20.0), 50_000, 999));
    assert!(!untouched.reconcile_saved(&saved, 120, Some(20.0), 50_000, 1_120));
    assert!(!untouched.reconcile_saved(&[None; TREND_CAPACITY], 0, Some(20.0), 50_000, 1_000));
    assert!(!untouched.started());
    assert_eq!(untouched.revision(), 0);
    assert!(untouched.is_empty());
}

#[test]
fn outage_persists_empty_transition_once_then_suppresses_until_recovery() {
    let mut trend = TrendBuffer::new();
    let mut now = 0_u64;
    assert!(trend.poll(Some(20.0), now));
    assert_eq!(trend.sample_count(), 1);

    // 119 minutes of None still contain the original sample at slot 0.
    for _ in 0..119 {
        now += TREND_PERIOD_MS;
        assert!(trend.poll(None, now));
    }
    assert_eq!(trend.sample_count(), 1);
    assert_eq!(trend.get(0), Some(Some(200)));

    // 120th None minute evicts the final valid sample -> transitions to empty ONCE.
    now += TREND_PERIOD_MS;
    assert!(trend.poll(None, now));
    assert!(trend.is_empty());
    let empty_rev = trend.revision();

    // Subsequent 200 minutes of None must return false and not bump revision.
    for _ in 0..200 {
        now += TREND_PERIOD_MS;
        assert!(!trend.poll(None, now));
        assert_eq!(trend.revision(), empty_rev);
    }

    // Sensor recovers -> resumes recording immediately on next minute tick.
    now += TREND_PERIOD_MS;
    assert!(trend.poll(Some(19.5), now));
    assert_eq!(trend.sample_count(), 1);
    assert_eq!(trend.get(TREND_CAPACITY - 1), Some(Some(195)));
    assert_eq!(trend.revision(), empty_rev + 1);
}

#[test]
fn utc_first_reconcile_fills_slot_119_in_place_within_same_utc_minute() {
    let mut saved = [None; TREND_CAPACITY];
    saved[118] = Some(195);
    saved[119] = Some(200);

    let mut trend = TrendBuffer::new();
    assert!(trend.reconcile_saved(&saved, 5, None, 1_000, 5));
    let rev_after_restore = trend.revision();
    assert_eq!(trend.get(114), Some(Some(200)));
    assert_eq!(trend.get(119), Some(None));

    // Still no temp at t=1.5s -> no change.
    assert!(!trend.poll_with_utc(None, 1_500, Some(5)));
    assert_eq!(trend.revision(), rev_after_restore);

    // First live temp arrives at t=2s within the SAME UTC minute (5) -> fills slot 119 in-place.
    assert!(trend.poll_with_utc(Some(21.0), 2_000, Some(5)));
    assert_eq!(trend.revision(), rev_after_restore + 1);
    assert_eq!(trend.get(113), Some(Some(195)));
    assert_eq!(trend.get(114), Some(Some(200)));
    assert_eq!(trend.get(118), Some(None));
    assert_eq!(trend.get(119), Some(Some(210)));

    // Second reading in the same minute does not overwrite or shift.
    assert!(!trend.poll_with_utc(Some(22.0), 3_000, Some(5)));
    assert_eq!(trend.get(119), Some(Some(210)));

    // Next minute boundary (1_000 + 60_000) shifts normally.
    assert!(trend.poll_with_utc(Some(22.0), 1_000 + TREND_PERIOD_MS, Some(6)));
    assert_eq!(trend.get(118), Some(Some(210)));
    assert_eq!(trend.get(119), Some(Some(220)));
}

#[test]
fn utc_first_reconcile_advances_history_when_minute_boundary_passes_before_live_temp() {
    let mut saved = [None; TREND_CAPACITY];
    saved[118] = Some(195);
    saved[119] = Some(200);

    let mut trend = TrendBuffer::new();
    // Restored at 00:05:59 (utc_minute = 5, gap = 5 from saved utc_minute = 0).
    assert!(trend.reconcile_saved(&saved, 5, None, 1_000, 5));
    assert_eq!(trend.get(113), Some(Some(195)));
    assert_eq!(trend.get(114), Some(Some(200)));
    assert_eq!(trend.get(119), Some(None));

    // 1 second later at 00:06:00 (utc_minute = 6), first live temp arrives -> must advance
    // history by 1 slot instead of filling minute 5's slot in place.
    assert!(trend.poll_with_utc(Some(21.0), 2_000, Some(6)));
    assert_eq!(trend.get(112), Some(Some(195)));
    assert_eq!(trend.get(113), Some(Some(200)));
    assert_eq!(trend.get(114), Some(None));
    assert_eq!(trend.get(118), Some(None));
    assert_eq!(trend.get(119), Some(Some(210)));

    // Cadence realigned to 2_000 (00:06:00): no duplicate push at 61_000 (00:06:59),
    // pushes next minute at 62_000 (00:07:00).
    assert!(!trend.poll_with_utc(Some(21.5), 61_000, Some(6)));
    assert!(trend.poll_with_utc(Some(21.5), 62_000, Some(7)));
    assert_eq!(trend.get(112), Some(Some(200)));
    assert_eq!(trend.get(118), Some(Some(210)));
    assert_eq!(trend.get(119), Some(Some(215)));
}

#[test]
fn utc_first_reconcile_resolves_utc_delta_even_after_sixty_seconds_elapsed() {
    let mut saved = [None; TREND_CAPACITY];
    saved[118] = Some(195);
    saved[119] = Some(200);

    // Delayed poll: restored at 00:05:59 (utc=5), first live temp arrives 61s later at 00:07:00 (utc=7).
    let mut trend = TrendBuffer::new();
    assert!(trend.reconcile_saved(&saved, 5, None, 1_000, 5));
    assert_eq!(trend.get(114), Some(Some(200)));

    assert!(trend.poll_with_utc(Some(21.0), 62_000, Some(7)));
    assert_eq!(trend.get(111), Some(Some(195)));
    assert_eq!(trend.get(112), Some(Some(200)));
    assert_eq!(trend.get(113), Some(None));
    assert_eq!(trend.get(118), Some(None));
    assert_eq!(trend.get(119), Some(Some(210)));

    // Drift-free cadence resumes from 62_000 -> next sample at 122_000 (utc=8).
    assert!(!trend.poll_with_utc(Some(21.5), 121_999, Some(7)));
    assert!(trend.poll_with_utc(Some(21.5), 122_000, Some(8)));
    assert_eq!(trend.get(111), Some(Some(200)));
    assert_eq!(trend.get(118), Some(Some(210)));
    assert_eq!(trend.get(119), Some(Some(215)));
}

#[test]
fn utc_first_reconcile_retains_pending_utc_across_empty_interval_until_first_live_sample() {
    let mut saved = [None; TREND_CAPACITY];
    saved[118] = Some(195);
    saved[119] = Some(200);

    let mut trend = TrendBuffer::new();
    // 1s: restore at 00:05:59 (utc=5) without temperature.
    assert!(trend.reconcile_saved(&saved, 5, None, 1_000, 5));
    assert_eq!(trend.get(114), Some(Some(200)));

    // 61s: 00:06:59 (utc=6) with None -> records gap and advances pending UTC to 6.
    assert!(trend.poll_with_utc(None, 61_000, Some(6)));
    assert_eq!(trend.get(113), Some(Some(200)));
    assert_eq!(trend.get(119), Some(None));

    // 62s: 00:07:01 (utc=7) with first live temp -> resolves delta (7 - 6 = 1).
    assert!(trend.poll_with_utc(Some(21.0), 62_000, Some(7)));
    assert_eq!(trend.get(112), Some(Some(200)));
    assert_eq!(trend.get(119), Some(Some(210)));

    // 122s: 00:08:01 (utc=8) -> 20.0°C is at index 111 (8 minutes old).
    assert!(trend.poll_with_utc(Some(21.5), 122_000, Some(8)));
    assert_eq!(trend.get(111), Some(Some(200)));
    assert_eq!(trend.get(118), Some(Some(210)));
    assert_eq!(trend.get(119), Some(Some(215)));
}

#[test]
fn utc_first_reconcile_holds_pending_slot_on_same_minute_backward_clock_correction() {
    let mut saved = [None; TREND_CAPACITY];
    saved[118] = Some(195);
    saved[119] = Some(200);

    let mut trend = TrendBuffer::new();
    // 1s: restore at 00:05:00 (utc=5) without temperature.
    assert!(trend.reconcile_saved(&saved, 5, None, 1_000, 5));
    let rev_after_restore = trend.revision();
    assert_eq!(trend.get(114), Some(Some(200)));

    // 61s: 60 monotonic seconds elapsed, but backward clock correction keeps UTC at minute 5.
    assert!(!trend.poll_with_utc(None, 61_000, Some(5)));
    assert_eq!(trend.revision(), rev_after_restore);
    assert_eq!(trend.get(114), Some(Some(200)));

    // 62s: UTC advances to minute 6 with first live temp -> advances by 1 slot cleanly.
    assert!(trend.poll_with_utc(Some(21.0), 62_000, Some(6)));
    assert_eq!(trend.get(113), Some(Some(200)));
    assert_eq!(trend.get(119), Some(Some(210)));
}

#[test]
fn extreme_i32_utc_delta_in_pending_restore_does_not_overflow() {
    let mut saved = [None; TREND_CAPACITY];
    saved[119] = Some(200);

    let mut trend = TrendBuffer::new();
    assert!(trend.reconcile_saved(&saved, 1, None, 1_000, i32::MIN));
    assert!(trend.poll_with_utc(Some(21.5), 2_000, Some(i32::MAX)));
    assert_eq!(trend.sample_count(), 1);
    assert_eq!(trend.get(119), Some(Some(215)));
}

#[test]
fn jittered_one_hour_polling_has_zero_cumulative_drift() {
    let mut trend = TrendBuffer::new();
    let t0 = 5_000_u64;
    assert!(trend.poll(Some(15.0), t0));

    // Poll 60 consecutive minutes with +150ms..+450ms wake jitter each tick.
    for minute in 1..=60_u64 {
        let jitter = 150 + ((minute * 97) % 300);
        let now = t0 + minute * TREND_PERIOD_MS + jitter;
        assert!(
            trend.poll(Some(15.0 + (minute as f32) * 0.1), now),
            "expected sample at minute {minute}"
        );
    }
    assert_eq!(trend.sample_count(), 61);

    // Exact 61st minute with 0ms jitter must still trigger immediately (0 cumulative drift).
    assert!(!trend.poll(Some(21.1), t0 + 61 * TREND_PERIOD_MS - 1));
    assert!(trend.poll(Some(21.1), t0 + 61 * TREND_PERIOD_MS));
    assert_eq!(trend.sample_count(), 62);
    assert_eq!(trend.get(TREND_CAPACITY - 1), Some(Some(211)));
}

#[test]
fn stall_catch_up_inserts_missed_gaps_for_5_minute_and_200_minute_stalls() {
    // 5-minute stall: 4 missed None gaps + current reading at slot 119.
    let mut t5 = TrendBuffer::new();
    assert!(t5.poll(Some(20.0), 10_000));
    assert!(t5.poll(Some(21.5), 10_000 + 5 * TREND_PERIOD_MS + 250));
    assert_eq!(t5.get(TREND_CAPACITY - 6), Some(Some(200)));
    for idx in (TREND_CAPACITY - 5)..(TREND_CAPACITY - 1) {
        assert_eq!(t5.get(idx), Some(None));
    }
    assert_eq!(t5.get(TREND_CAPACITY - 1), Some(Some(215)));
    // Cadence stays aligned to 10_000 + 5 * 60_000 (not +250).
    assert!(t5.poll(Some(21.6), 10_000 + 6 * TREND_PERIOD_MS));

    // 200-minute stall with valid reading: evicts all prior data, keeps only current reading.
    let mut t200 = TrendBuffer::new();
    assert!(t200.poll(Some(18.0), 0));
    assert!(t200.poll(Some(22.0), 200 * TREND_PERIOD_MS));
    assert_eq!(t200.sample_count(), 1);
    for idx in 0..(TREND_CAPACITY - 1) {
        assert_eq!(t200.get(idx), Some(None));
    }
    assert_eq!(t200.get(TREND_CAPACITY - 1), Some(Some(220)));

    // 200-minute stall with None: emits empty transition ONCE, then suppresses further Nones.
    let mut t200_none = TrendBuffer::new();
    assert!(t200_none.poll(Some(18.0), 0));
    assert!(t200_none.poll(None, 200 * TREND_PERIOD_MS));
    assert!(t200_none.is_empty());
    let rev = t200_none.revision();
    assert!(!t200_none.poll(None, 201 * TREND_PERIOD_MS));
    assert_eq!(t200_none.revision(), rev);
}
