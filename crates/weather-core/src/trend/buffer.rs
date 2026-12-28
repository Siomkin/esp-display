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
/// Returns `None` if `temp_c` is non-finite or outside `(i16::MIN + 1)..=i16::MAX`
/// (`i16::MIN` is reserved as the serialized `None` sentinel in flash trend records).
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
    if rounded <= f64::from(i16::MIN) || rounded >= f64::from(i16::MAX) + 1.0 {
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
    ///   minutes and realigns the 1-minute cadence to `now_ms`. Empty sampling intervals
    ///   advance and retain the pending UTC reference until the first live sample arrives or
    ///   all restored history expires.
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
                        if let Some(now_utc) = now_utc_minute {
                            if now_utc > pending_utc {
                                let utc_delta = u64::from(now_utc.abs_diff(pending_utc));
                                self.advance_missed_gaps(utc_delta - 1);
                                self.push(Some(tenths));
                                self.last_sample_ms = Some(now_ms);
                                return true;
                            }
                            // UTC stepped backwards below `pending_utc`: preserve alignment
                            // until UTC catches up to `pending_utc` or later.
                            return false;
                        }
                        if elapsed_ms < TREND_PERIOD_MS {
                            return false;
                        }
                    } else if elapsed_ms < TREND_PERIOD_MS {
                        return false;
                    } else if let Some(now_utc) = now_utc_minute {
                        if now_utc <= pending_utc {
                            // 60+ monotonic seconds elapsed without UTC advancing past
                            // `pending_utc` (e.g. a backward clock correction): preserve
                            // the pending slot until UTC advances.
                            return false;
                        }
                        let utc_delta = u64::from(now_utc.abs_diff(pending_utc));
                        let elapsed_periods = elapsed_ms / TREND_PERIOD_MS;
                        let next_sample_ms = if utc_delta == elapsed_periods {
                            prev_ms.saturating_add(elapsed_periods.saturating_mul(TREND_PERIOD_MS))
                        } else {
                            now_ms
                        };
                        self.pending_fill_utc_minute = None;
                        self.last_sample_ms = Some(next_sample_ms);
                        if self.is_empty() {
                            return false;
                        }
                        self.advance_missed_gaps(utc_delta - 1);
                        self.push(None);
                        // Retain pending UTC alignment across empty intervals until the first
                        // live reading arrives or all restored history has expired.
                        if !self.is_empty() {
                            self.pending_fill_utc_minute = Some(now_utc);
                        }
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
