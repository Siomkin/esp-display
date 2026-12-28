//! Two-hour outside-temperature trend ring buffer and auto-scaled Y axis calculation.

/// Number of 1-minute samples retained in the trend buffer (2 hours).
pub const TREND_CAPACITY: usize = 120;

/// Sampling interval between consecutive trend points (60 seconds).
pub const TREND_PERIOD_MS: u64 = 60 * 1000;

/// Minimum Y-axis span in tenths of °C (1.0 °C) to prevent magnifying sensor noise.
pub const MIN_SPAN_TENTHS: i32 = 10;

/// Auto-scaled Y-axis range in tenths of °C.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct YRange {
    /// Minimum Y value in tenths of °C.
    pub min_tenths: i32,
    /// Maximum Y value in tenths of °C.
    pub max_tenths: i32,
}

impl YRange {
    /// Returns the total span (`max_tenths - min_tenths`) in tenths of °C.
    #[must_use]
    pub const fn span_tenths(self) -> i32 {
        self.max_tenths - self.min_tenths
    }
}

/// Converts a temperature in °C to rounded tenths of a degree (half away from zero).
///
/// Returns `None` if `temp_c` is non-finite or outside the `i16` tenths range.
#[must_use]
pub fn temp_to_tenths(temp_c: f32) -> Option<i16> {
    if !temp_c.is_finite() {
        return None;
    }
    // Multiply in f32 first to match C `(int32_t)lroundf(temp * 10)`.
    let scaled = f64::from(temp_c * 10.0);
    if !scaled.is_finite() {
        return None;
    }
    let rounded = if scaled >= 0.0 {
        scaled + 0.5
    } else {
        scaled - 0.5
    };
    if rounded < f64::from(i16::MIN) || rounded > f64::from(i16::MAX) {
        return None;
    }
    Some(rounded as i16)
}

/// 120-sample shift ring buffer storing outside temperatures in tenths of °C.
///
/// Missing or stale minutes are stored as `None` so gaps are preserved rather than
/// repeating stale readings.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TrendBuffer {
    samples: [Option<i16>; TREND_CAPACITY],
    head: usize,
    last_sample_ms: Option<u64>,
    revision: u64,
    pending_fill_utc_minute: Option<i32>,
}

impl TrendBuffer {
    /// Creates an empty trend buffer containing only gaps (`None`).
    #[must_use]
    pub const fn new() -> Self {
        Self {
            samples: [None; TREND_CAPACITY],
            head: 0,
            last_sample_ms: None,
            revision: 0,
            pending_fill_utc_minute: None,
        }
    }

    /// Returns the fixed sample capacity (`120`).
    #[must_use]
    pub const fn capacity(&self) -> usize {
        TREND_CAPACITY
    }

    /// Returns the number of non-gap (`Some`) samples currently in the buffer.
    #[must_use]
    pub fn sample_count(&self) -> usize {
        self.samples.iter().filter(|s| s.is_some()).count()
    }

    /// Returns `true` if no valid samples are currently stored.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.sample_count() == 0
    }

    /// Returns `true` once the initial sample has been captured.
    #[must_use]
    pub const fn started(&self) -> bool {
        self.last_sample_ms.is_some()
    }

    /// Returns a monotonic revision counter incremented whenever a sample is pushed.
    #[must_use]
    pub const fn revision(&self) -> u64 {
        self.revision
    }

    /// Appends one sample (in tenths of °C, or `None` for a gap), evicting the oldest slot.
    pub fn push(&mut self, sample: Option<i16>) {
        self.samples[self.head] = sample;
        self.head = (self.head + 1) % TREND_CAPACITY;
        self.pending_fill_utc_minute = None;
        self.revision = self.revision.wrapping_add(1);
    }

    /// Appends one temperature reading in °C (or `None` for a missing/stale minute).
    pub fn push_celsius(&mut self, temp_c: Option<f32>) {
        self.push(temp_c.and_then(temp_to_tenths));
    }

    /// Captures the first valid sample immediately, then records one sample per minute
    /// on a drift-free cadence (without UTC-minute boundary awareness for restored slots).
    ///
    /// Prefer [`Self::poll_with_utc`] when a UTC minute timestamp is available.
    pub fn poll(&mut self, temp_outside: Option<f32>, now_ms: u64) -> bool {
        self.poll_with_utc(temp_outside, now_ms, None)
    }

    /// Captures the first valid sample immediately, then records one sample per minute
    /// on a drift-free cadence.
    ///
    /// - Before the first valid reading arrives, returns `false` without pushing gaps.
    /// - On the first valid reading, immediately pushes it and starts the 1-minute cadence.
    /// - After a UTC-first flash restore (`gap_minutes > 0` without a live reading), fills
    ///   slot `TREND_CAPACITY - 1` in place ONLY while the same `now_utc_minute` associated
    ///   with that restored slot remains active; if `now_utc_minute` has crossed into a later
    ///   minute before the first live reading arrives, advances history by the elapsed UTC
    ///   minutes and realigns the 1-minute cadence to `now_ms`.
    /// - Thereafter, advances `last_sample_ms` by exact multiples of [`TREND_PERIOD_MS`]
    ///   (`elapsed_periods = (now_ms - last_sample_ms) / TREND_PERIOD_MS`), inserting `None`
    ///   gaps for any missed intervals (capped at [`TREND_CAPACITY`]) before recording the
    ///   current sample.
    /// - Once all 120 samples are `None`, emits `true` once on the transition to empty and
    ///   suppresses subsequent `None` updates (returning `false` with no revision bump)
    ///   until a valid reading arrives again.
    ///
    /// Returns `true` if the buffer visibly changed and should be redrawn / persisted.
    pub fn poll_with_utc(
        &mut self,
        temp_outside: Option<f32>,
        now_ms: u64,
        now_utc_minute: Option<i32>,
    ) -> bool {
        match self.last_sample_ms {
            None => {
                let Some(tenths) = temp_outside.and_then(temp_to_tenths) else {
                    return false;
                };
                self.push(Some(tenths));
                self.last_sample_ms = Some(now_ms);
                true
            }
            Some(prev_ms) => {
                let elapsed_ms = now_ms.saturating_sub(prev_ms);
                let current = temp_outside.and_then(temp_to_tenths);

                // Resolve a pending UTC-first restored slot BEFORE entering the normal
                // monotonic cadence, regardless of how much monotonic time elapsed.
                if let Some(pending_utc) = self.pending_fill_utc_minute {
                    if let Some(tenths) = current {
                        if now_utc_minute == Some(pending_utc) {
                            let newest_idx = (self.head + TREND_CAPACITY - 1) % TREND_CAPACITY;
                            self.samples[newest_idx] = Some(tenths);
                            self.pending_fill_utc_minute = None;
                            if elapsed_ms >= TREND_PERIOD_MS {
                                self.last_sample_ms = Some(now_ms);
                            }
                            self.revision = self.revision.wrapping_add(1);
                            return true;
                        }
                        if let Some(now_utc) = now_utc_minute
                            && now_utc > pending_utc
                        {
                            let utc_delta = u64::try_from(now_utc - pending_utc).unwrap_or(1);
                            self.advance_missed_gaps(utc_delta - 1);
                            self.push(Some(tenths));
                            self.last_sample_ms = Some(now_ms);
                            return true;
                        }
                        if elapsed_ms < TREND_PERIOD_MS {
                            return false;
                        }
                    } else if elapsed_ms < TREND_PERIOD_MS {
                        return false;
                    } else if let Some(now_utc) = now_utc_minute
                        && now_utc > pending_utc
                    {
                        let utc_delta = u64::try_from(now_utc - pending_utc).unwrap_or(1);
                        self.pending_fill_utc_minute = None;
                        self.last_sample_ms = Some(now_ms);
                        if self.is_empty() {
                            return false;
                        }
                        self.advance_missed_gaps(utc_delta - 1);
                        self.push(None);
                        return true;
                    }
                } else if elapsed_ms < TREND_PERIOD_MS {
                    return false;
                }

                self.pending_fill_utc_minute = None;

                let elapsed_periods = elapsed_ms / TREND_PERIOD_MS;
                let next_sample_ms =
                    prev_ms.saturating_add(elapsed_periods.saturating_mul(TREND_PERIOD_MS));
                self.last_sample_ms = Some(next_sample_ms);

                let was_empty = self.is_empty();

                if was_empty && current.is_none() {
                    return false;
                }

                if elapsed_periods > 1 && !was_empty {
                    self.advance_missed_gaps(elapsed_periods - 1);
                }

                self.push(current);
                true
            }
        }
    }

    fn advance_missed_gaps(&mut self, missed_count: u64) {
        if missed_count == 0 {
            return;
        }
        let missed = usize::try_from(missed_count)
            .unwrap_or(TREND_CAPACITY)
            .min(TREND_CAPACITY);
        if missed >= TREND_CAPACITY {
            self.samples.fill(None);
            self.head = 0;
        } else {
            for _ in 0..missed {
                self.samples[self.head] = None;
                self.head = (self.head + 1) % TREND_CAPACITY;
            }
        }
    }

    /// Returns all 120 slots in chronological order (`[0]` = oldest, `[119]` = newest).
    #[must_use]
    pub fn samples(&self) -> [Option<i16>; TREND_CAPACITY] {
        let mut out = [None; TREND_CAPACITY];
        for (i, slot) in out.iter_mut().enumerate() {
            *slot = self.samples[(self.head + i) % TREND_CAPACITY];
        }
        out
    }

    /// Restores a previously persisted 120-minute sample snapshot shifted by `gap_minutes`.
    ///
    /// - Rejects and leaves `self` untouched (returning `false`) when `gap_minutes < 0`,
    ///   `gap_minutes >= TREND_CAPACITY as i32`, or no saved `Some` samples survive the shift.
    /// - When `gap_minutes == 0`, copies `saved_samples` verbatim.
    /// - When `1 <= gap_minutes < TREND_CAPACITY`, shifts `saved_samples` left by
    ///   `gap_minutes` (leaving trailing `None` gaps) and writes `current_temp` (when fresh
    ///   and finite) into the newest slot (`TREND_CAPACITY - 1`). If `current_temp` is
    ///   absent, binds slot `TREND_CAPACITY - 1` to `now_utc_minute` so an in-place fill is
    ///   permitted only while `now_utc_minute` remains active.
    ///
    /// Marks the buffer started at `now_ms` and increments [`Self::revision`] on success.
    pub fn reconcile_saved(
        &mut self,
        saved_samples: &[Option<i16>; TREND_CAPACITY],
        gap_minutes: i32,
        current_temp: Option<f32>,
        now_ms: u64,
        now_utc_minute: i32,
    ) -> bool {
        if gap_minutes < 0 || gap_minutes >= TREND_CAPACITY as i32 {
            return false;
        }
        let gap = gap_minutes as usize;
        if !saved_samples[gap..].iter().any(Option::is_some) {
            return false;
        }

        let mut restored = [None; TREND_CAPACITY];
        let keep = TREND_CAPACITY - gap;
        restored[..keep].copy_from_slice(&saved_samples[gap..]);
        let mut pending_fill_utc = None;
        if gap > 0 {
            if let Some(tenths) = current_temp.and_then(temp_to_tenths) {
                restored[TREND_CAPACITY - 1] = Some(tenths);
            } else {
                pending_fill_utc = Some(now_utc_minute);
            }
        }

        self.samples = restored;
        self.head = 0;
        self.last_sample_ms = Some(now_ms);
        self.pending_fill_utc_minute = pending_fill_utc;
        self.revision = self.revision.wrapping_add(1);
        true
    }

    /// Returns the sample at logical `index` (`0` = oldest, `119` = newest).
    #[must_use]
    pub const fn get(&self, index: usize) -> Option<Option<i16>> {
        if index >= TREND_CAPACITY {
            return None;
        }
        Some(self.samples[(self.head + index) % TREND_CAPACITY])
    }

    /// Iterates over all 120 slots from oldest (`index 0`) to newest (`index 119`).
    pub fn iter(&self) -> impl Iterator<Item = Option<i16>> + '_ {
        (0..TREND_CAPACITY).map(|i| self.samples[(self.head + i) % TREND_CAPACITY])
    }

    /// Computes the auto-scaled Y-axis range from all non-gap samples.
    ///
    /// Returns `None` when the buffer has no valid samples. When `hi - lo < 10`
    /// (less than 1.0 °C), pads symmetrically to achieve at least a 1.0 °C span;
    /// otherwise adds ±1 tenth of °C padding.
    #[must_use]
    pub fn y_range(&self) -> Option<YRange> {
        let mut lo = i32::MAX;
        let mut hi = i32::MIN;
        for sample in self.samples.into_iter().flatten() {
            let v = i32::from(sample);
            if v < lo {
                lo = v;
            }
            if v > hi {
                hi = v;
            }
        }
        if lo > hi {
            return None;
        }
        let span = hi - lo;
        let pad = if span < MIN_SPAN_TENTHS {
            (MIN_SPAN_TENTHS - span + 1) / 2
        } else {
            1
        };
        Some(YRange {
            min_tenths: lo - pad,
            max_tenths: hi + pad,
        })
    }
}

impl Default for TrendBuffer {
    fn default() -> Self {
        Self::new()
    }
}

/// Projects a trend sample at logical `idx` (`0..TREND_CAPACITY`) and temperature `val`
/// (in tenths of °C) into pixel coordinates `(x, y)` inside a `width × height` surface
/// inset by `pad` pixels on all four sides.
///
/// Indices beyond `TREND_CAPACITY - 1` are clamped, values outside `range` are clamped
/// to `[range.min_tenths, range.max_tenths]`, and higher temperatures map to smaller `y`
/// (top of the chart).
#[must_use]
pub fn project_point(
    idx: usize,
    val: i16,
    range: YRange,
    width: u32,
    height: u32,
    pad: i32,
) -> (i32, i32) {
    let clamped_idx = i64::try_from(idx.min(TREND_CAPACITY - 1)).unwrap_or(0);
    let plot_w = (i64::from(width) - i64::from(pad) * 2).max(1);
    let plot_h = (i64::from(height) - i64::from(pad) * 2).max(1);
    let span = i64::from(range.span_tenths().max(1));

    let x = i64::from(pad) + (clamped_idx * (plot_w - 1)) / (TREND_CAPACITY as i64 - 1);
    let rel = (i64::from(val) - i64::from(range.min_tenths)).clamp(0, span);
    let y = i64::from(pad) + (plot_h - 1) - (rel * (plot_h - 1)) / span;
    (x as i32, y as i32)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rounding_to_tenths_matches_lroundf() {
        assert_eq!(temp_to_tenths(23.5), Some(235));
        assert_eq!(temp_to_tenths(23.54), Some(235));
        assert_eq!(temp_to_tenths(23.55), Some(236));
        assert_eq!(temp_to_tenths(-1.25), Some(-13));
        assert_eq!(temp_to_tenths(-0.04), Some(0));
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
        use crate::layout::{REGION_TREND, TREND_PAD};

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
}
