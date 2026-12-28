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
        self.revision = self.revision.wrapping_add(1);
    }

    /// Appends one temperature reading in °C (or `None` for a missing/stale minute).
    pub fn push_celsius(&mut self, temp_c: Option<f32>) {
        self.push(temp_c.and_then(temp_to_tenths));
    }

    /// Captures the first valid sample immediately, then records one sample per minute.
    ///
    /// - Before the first valid reading arrives, returns `false` without pushing gaps.
    /// - On the first valid reading, immediately pushes it and starts the 1-minute cadence.
    /// - Thereafter, whenever `now_ms - last_sample_ms >= TREND_PERIOD_MS`, pushes either
    ///   the rounded reading or `None` (a gap) if the reading is missing/stale.
    ///
    /// Returns `true` if a new sample (or gap) was appended.
    pub fn poll(&mut self, temp_outside: Option<f32>, now_ms: u64) -> bool {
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
                if now_ms.saturating_sub(prev_ms) < TREND_PERIOD_MS {
                    return false;
                }
                self.push_celsius(temp_outside);
                self.last_sample_ms = Some(now_ms);
                true
            }
        }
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
        assert_eq!(project_point(0, 100, range, w, h, TREND_PAD), (2, 43));
        assert_eq!(
            project_point(TREND_CAPACITY - 1, 200, range, w, h, TREND_PAD),
            (172, 2)
        );
        assert_eq!(
            project_point(TREND_CAPACITY - 1, 100, range, w, h, TREND_PAD),
            (172, 43)
        );

        // Midpoint value lands near vertical center
        let (_, mid_y) = project_point(60, 150, range, w, h, TREND_PAD);
        assert!((21..=24).contains(&mid_y), "unexpected mid_y={mid_y}");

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

        // Every 4x4 sample dot [x-2..x+2, y-2..y+2] stays strictly inside 175x46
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
}
