//! Host integration tests for the production `weather-ui` dirty-region renderer.
//!
//! Exercises a real 320×172 RGB565 framebuffer blitter to verify:
//! - Exact dirty-region flush counts and zero redundant redraws
//! - Transactional cache preservation and automatic retry on transient SPI failures
//!   (including partial 2-strip trend failures)
//! - Optical edge alignment (`min_x == 10` left, `max_x == 309` right) with zero clipping
//! - Seamless 2-strip full-width trend rendering and empty dashed midline continuity

use core::convert::Infallible;

use embedded_graphics::pixelcolor::{BinaryColor, Rgb565};
use embedded_graphics::prelude::*;
use embedded_graphics::primitives::Rectangle;
use u8g2_fonts::FontRenderer;
use u8g2_fonts::types::{FontColor, HorizontalAlignment, VerticalPosition};
use weather_core::FixedStr;
use weather_core::clock::{ClockSnapshot, DATE_PLACEHOLDER, TIME_PLACEHOLDER};
use weather_core::layout::{
    ANCHOR_DATE, ANCHOR_HUMIDITY, ANCHOR_ILLUMINANCE, ANCHOR_TEMP_IN, ANCHOR_TEMP_OUT, ANCHOR_TIME,
    Anchor, DISPLAY_HEIGHT, DISPLAY_WIDTH, REGION_DATE, REGION_HUMIDITY, REGION_ILLUMINANCE,
    REGION_TEMP_IN, REGION_TEMP_OUT, REGION_TIME, REGION_TREND, RegionRect, SCRATCH_PIXELS,
    TREND_STRIP_WIDTH,
};
use weather_core::sensors::{
    HUMIDITY_PLACEHOLDER, ILLUMINANCE_PLACEHOLDER, SensorSnapshot, TEMP_PLACEHOLDER,
};
use weather_core::trend::TrendBuffer;
use weather_ui::{
    COLOR_BG, COLOR_GOLD, COLOR_TREND_EMPTY, FONT_LARGE, FONT_SECONDARY, FlushFailure,
    RegionBlitter, UiRegion, WeatherUi, optical_anchor,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct MockSpiError;

/// Real 320×172 RGB565 framebuffer blitter with flush telemetry and fault injection.
struct MockBlitter {
    fb: Vec<Rgb565>,
    clear_count: usize,
    flushed_rects: Vec<Rectangle>,
    fail_next_flush_index: Option<usize>,
    fail_next_clear: bool,
    flush_attempts: usize,
}

impl MockBlitter {
    fn new() -> Self {
        Self {
            fb: vec![COLOR_BG; usize::from(DISPLAY_WIDTH) * usize::from(DISPLAY_HEIGHT)],
            clear_count: 0,
            flushed_rects: Vec::new(),
            fail_next_flush_index: None,
            fail_next_clear: false,
            flush_attempts: 0,
        }
    }

    fn pixel(&self, x: i32, y: i32) -> Rgb565 {
        let w = usize::from(DISPLAY_WIDTH);
        self.fb[y as usize * w + x as usize]
    }

    fn lit_x_bounds_in_region(&self, region: RegionRect) -> Option<(i32, i32)> {
        let mut min_x = i32::MAX;
        let mut max_x = i32::MIN;
        for y in region.y..region.bottom() {
            for x in region.x..region.right() {
                if self.pixel(x, y) != COLOR_BG {
                    min_x = min_x.min(x);
                    max_x = max_x.max(x);
                }
            }
        }
        if min_x <= max_x {
            Some((min_x, max_x))
        } else {
            None
        }
    }

    fn reset_counts(&mut self) {
        self.flushed_rects.clear();
        self.flush_attempts = 0;
    }
}

impl RegionBlitter for MockBlitter {
    type Error = MockSpiError;

    fn clear_screen(&mut self, color: Rgb565) -> Result<(), Self::Error> {
        if self.fail_next_clear {
            self.fail_next_clear = false;
            return Err(MockSpiError);
        }
        self.clear_count += 1;
        self.fb.fill(color);
        Ok(())
    }

    fn flush_rect(&mut self, rect: &Rectangle, pixels: &[Rgb565]) -> Result<(), Self::Error> {
        let attempt = self.flush_attempts;
        self.flush_attempts += 1;
        if self.fail_next_flush_index == Some(attempt) {
            self.fail_next_flush_index = None;
            return Err(MockSpiError);
        }

        let w = rect.size.width as usize;
        let h = rect.size.height as usize;
        assert_eq!(pixels.len(), w * h, "pixel slice length must match rect");

        let fb_w = usize::from(DISPLAY_WIDTH);
        for row in 0..h {
            for col in 0..w {
                let gx = rect.top_left.x as usize + col;
                let gy = rect.top_left.y as usize + row;
                self.fb[gy * fb_w + gx] = pixels[row * w + col];
            }
        }
        self.flushed_rects.push(*rect);
        Ok(())
    }
}

fn make_clock(time: &str, date: &str) -> ClockSnapshot {
    ClockSnapshot {
        time_text: FixedStr::try_from_str(time).unwrap(),
        date_text: FixedStr::try_from_str(date).unwrap(),
        local_hour: Some(12),
        utc_minute: Some(14_000_000),
    }
}

fn make_sensors(
    temp_out: Option<f32>,
    temp_in: Option<f32>,
    humidity: Option<f32>,
    illuminance: Option<f32>,
) -> SensorSnapshot {
    SensorSnapshot {
        temp_outside: temp_out,
        temp_inside: temp_in,
        humidity,
        illuminance,
        system_time: None,
        system_date: None,
    }
}

#[test]
fn dirty_region_tracking_flushes_only_changed_regions() {
    let mut scratch = [COLOR_BG; SCRATCH_PIXELS];
    let mut ui = WeatherUi::new(&mut scratch);
    let mut blitter = MockBlitter::new();
    let mut trend = TrendBuffer::new();

    // Initial render clears once and flushes 6 text regions + 2 trend strips = 8 rects.
    ui.render_initial(&mut blitter, &trend).unwrap();
    assert_eq!(blitter.clear_count, 1);
    assert_eq!(blitter.flushed_rects.len(), 8);

    // Identical placeholder state -> 0 flushes.
    blitter.reset_counts();
    let placeholder_clock = make_clock(TIME_PLACEHOLDER, DATE_PLACEHOLDER);
    let empty_sensors = make_sensors(None, None, None, None);
    let out = ui.update(&mut blitter, &placeholder_clock, &empty_sensors, &trend);
    assert_eq!(out.flushed_regions, 0);
    assert_eq!(out.failed_count, 0);
    assert!(blitter.flushed_rects.is_empty());

    // Change only outside temperature -> exactly 1 rect flushed (REGION_TEMP_OUT).
    blitter.reset_counts();
    let temp_sensors = make_sensors(Some(23.5), None, None, None);
    let out = ui.update(&mut blitter, &placeholder_clock, &temp_sensors, &trend);
    assert_eq!(out.flushed_regions, 1);
    assert_eq!(out.failed_count, 0);
    assert_eq!(blitter.flushed_rects.len(), 1);
    assert_eq!(blitter.flushed_rects[0].top_left.x, REGION_TEMP_OUT.x);
    assert_eq!(blitter.flushed_rects[0].top_left.y, REGION_TEMP_OUT.y);

    // Push a trend sample -> exactly 2 strip rects flushed covering REGION_TREND.
    blitter.reset_counts();
    trend.push(Some(235));
    let out = ui.update(&mut blitter, &placeholder_clock, &temp_sensors, &trend);
    assert_eq!(out.flushed_regions, 1);
    assert_eq!(out.failed_count, 0);
    assert_eq!(blitter.flushed_rects.len(), 2);
    assert_eq!(blitter.flushed_rects[0].top_left.x, REGION_TREND.x);
    assert_eq!(blitter.flushed_rects[0].size.width, TREND_STRIP_WIDTH);
    assert_eq!(
        blitter.flushed_rects[1].top_left.x,
        REGION_TREND.x + TREND_STRIP_WIDTH as i32
    );
    assert_eq!(blitter.flushed_rects[1].size.width, TREND_STRIP_WIDTH);
}

#[test]
fn transient_spi_failure_preserves_dirty_cache_and_retries_only_failed_region() {
    let mut scratch = [COLOR_BG; SCRATCH_PIXELS];
    let mut ui = WeatherUi::new(&mut scratch);
    let mut blitter = MockBlitter::new();
    let mut trend = TrendBuffer::new();

    ui.render_initial(&mut blitter, &trend).unwrap();
    blitter.reset_counts();

    let clock = make_clock("12:45", "MON, 15 JAN");
    let sensors = make_sensors(Some(23.5), Some(22.1), Some(57.0), Some(1234.0));

    // Inject failure on flush attempt #2 (0=TIME, 1=DATE, 2=TEMP_OUT).
    blitter.fail_next_flush_index = Some(2);
    let first = ui.update(&mut blitter, &clock, &sensors, &trend);
    assert_eq!(first.flushed_regions, 5);
    assert_eq!(first.failed_count, 1);
    assert_eq!(
        first.first_failure,
        Some(FlushFailure {
            region: Some(UiRegion::TempOut),
            error: MockSpiError,
        })
    );

    // Next 1 Hz tick automatically retries ONLY TEMP_OUT (1 flush), not the 5 cached regions.
    blitter.reset_counts();
    let retry = ui.update(&mut blitter, &clock, &sensors, &trend);
    assert_eq!(retry.flushed_regions, 1);
    assert_eq!(retry.failed_count, 0);
    assert_eq!(retry.first_failure, None);
    assert_eq!(blitter.flushed_rects.len(), 1);
    assert_eq!(blitter.flushed_rects[0].top_left.x, REGION_TEMP_OUT.x);

    // Now test failure on the 2nd strip of REGION_TREND: both strips must retry on next tick.
    trend.push(Some(235));
    blitter.reset_counts();
    blitter.fail_next_flush_index = Some(1);
    let trend_fail = ui.update(&mut blitter, &clock, &sensors, &trend);
    assert_eq!(trend_fail.flushed_regions, 0);
    assert_eq!(trend_fail.failed_count, 1);
    assert_eq!(
        trend_fail.first_failure,
        Some(FlushFailure {
            region: Some(UiRegion::Trend),
            error: MockSpiError,
        })
    );

    blitter.reset_counts();
    let trend_retry = ui.update(&mut blitter, &clock, &sensors, &trend);
    assert_eq!(trend_retry.flushed_regions, 1);
    assert_eq!(trend_retry.failed_count, 0);
    assert_eq!(blitter.flushed_rects.len(), 2);
}

#[test]
fn render_initial_retry_after_failure_redraws_complete_frame() {
    let mut scratch = [COLOR_BG; SCRATCH_PIXELS];
    let mut ui = WeatherUi::new(&mut scratch);
    let mut blitter = MockBlitter::new();
    let trend = TrendBuffer::new();

    // Fail mid-way through initial render (on the 4th rect)
    blitter.fail_next_flush_index = Some(3);
    assert!(ui.render_initial(&mut blitter, &trend).is_err());

    // Retrying render_initial clears and invalidates cache, flushing all 8 rects cleanly.
    blitter.reset_counts();
    ui.render_initial(&mut blitter, &trend).unwrap();
    assert_eq!(blitter.clear_count, 2);
    assert_eq!(blitter.flushed_rects.len(), 8);
}

struct ClippingProbe {
    width: i32,
    height: i32,
    min_x: i32,
    max_x: i32,
    clipped: Vec<(i32, i32)>,
}

impl ClippingProbe {
    fn new(region: RegionRect) -> Self {
        Self {
            width: region.width as i32,
            height: region.height as i32,
            min_x: i32::MAX,
            max_x: i32::MIN,
            clipped: Vec::new(),
        }
    }
}

impl OriginDimensions for ClippingProbe {
    fn size(&self) -> Size {
        Size::new(self.width as u32, self.height as u32)
    }
}

impl DrawTarget for ClippingProbe {
    type Color = BinaryColor;
    type Error = Infallible;

    fn draw_iter<I>(&mut self, pixels: I) -> Result<(), Self::Error>
    where
        I: IntoIterator<Item = Pixel<Self::Color>>,
    {
        for Pixel(p, c) in pixels {
            if c == BinaryColor::On {
                if p.x < 0 || p.y < 0 || p.x >= self.width || p.y >= self.height {
                    self.clipped.push((p.x, p.y));
                } else {
                    self.min_x = self.min_x.min(p.x);
                    self.max_x = self.max_x.max(p.x);
                }
            }
        }
        Ok(())
    }
}

fn assert_optical_bounds(
    label: &str,
    region: RegionRect,
    anchor: Anchor,
    alignment: HorizontalAlignment,
    font: &FontRenderer,
    samples: &[&str],
) {
    for &text in samples {
        let mut probe = ClippingProbe::new(region);
        let adjusted = optical_anchor(
            font,
            text,
            Point::new(anchor.x, anchor.y),
            alignment,
            region.width,
        );
        font.render_aligned(
            text,
            adjusted,
            VerticalPosition::Baseline,
            alignment,
            FontColor::Transparent(BinaryColor::On),
            &mut probe,
        )
        .unwrap_or_else(|e| panic!("{label}: render failed for {text:?}: {e:?}"));

        assert!(
            probe.clipped.is_empty(),
            "{label}: optical alignment clipped {} pixels for {text:?} inside {}x{}; first: {:?}",
            probe.clipped.len(),
            region.width,
            region.height,
            probe.clipped.first()
        );

        match alignment {
            HorizontalAlignment::Left => {
                assert_eq!(
                    probe.min_x, 0,
                    "{label}: leftmost lit pixel for {text:?} must be 0, got {}",
                    probe.min_x
                );
            }
            HorizontalAlignment::Right => {
                assert_eq!(
                    probe.max_x,
                    region.width as i32 - 1,
                    "{label}: rightmost lit pixel for {text:?} must be {}, got {}",
                    region.width as i32 - 1,
                    probe.max_x
                );
            }
            HorizontalAlignment::Center => {}
        }
    }
}

#[test]
fn optical_edge_alignment_pins_left_and_right_margins_with_zero_clipping() {
    assert_optical_bounds(
        "TIME",
        REGION_TIME,
        ANCHOR_TIME,
        HorizontalAlignment::Left,
        &FONT_LARGE,
        &["12:45", "11:11", "00:00", "23:59", TIME_PLACEHOLDER],
    );
    assert_optical_bounds(
        "DATE",
        REGION_DATE,
        ANCHOR_DATE,
        HorizontalAlignment::Left,
        &FONT_SECONDARY,
        &[
            "MON, 15 JAN",
            "WED, 28 SEP",
            "WED, 28 MAY",
            DATE_PLACEHOLDER,
        ],
    );
    assert_optical_bounds(
        "HUMIDITY",
        REGION_HUMIDITY,
        ANCHOR_HUMIDITY,
        HorizontalAlignment::Left,
        &FONT_SECONDARY,
        &["Hum: 57%", "Hum: 100%", HUMIDITY_PLACEHOLDER],
    );
    assert_optical_bounds(
        "TEMP_OUT",
        REGION_TEMP_OUT,
        ANCHOR_TEMP_OUT,
        HorizontalAlignment::Right,
        &FONT_LARGE,
        &["23.5°C", "-25.5°C", "100.0°C", TEMP_PLACEHOLDER],
    );
    assert_optical_bounds(
        "TEMP_IN",
        REGION_TEMP_IN,
        ANCHOR_TEMP_IN,
        HorizontalAlignment::Right,
        &FONT_SECONDARY,
        &["22.1°C", "-25.5°C", "100.0°C", TEMP_PLACEHOLDER],
    );
    assert_optical_bounds(
        "ILLUMINANCE",
        REGION_ILLUMINANCE,
        ANCHOR_ILLUMINANCE,
        HorizontalAlignment::Right,
        &FONT_SECONDARY,
        &["1234 lx", "99999 lx", ILLUMINANCE_PLACEHOLDER],
    );

    // End-to-end framebuffer verification through WeatherUi::update:
    // Left column min_x == 10 (even with leading '1' in "12:45") and right column max_x == 309.
    let mut scratch = [COLOR_BG; SCRATCH_PIXELS];
    let mut ui = WeatherUi::new(&mut scratch);
    let mut blitter = MockBlitter::new();
    let trend = TrendBuffer::new();
    let clock = make_clock("12:45", "MON, 15 JAN");
    let sensors = make_sensors(Some(23.5), Some(22.1), Some(57.0), Some(1234.0));

    let out = ui.update(&mut blitter, &clock, &sensors, &trend);
    assert_eq!(out.failed_count, 0);

    assert_eq!(blitter.lit_x_bounds_in_region(REGION_TIME).unwrap().0, 10);
    assert_eq!(blitter.lit_x_bounds_in_region(REGION_DATE).unwrap().0, 10);
    assert_eq!(
        blitter.lit_x_bounds_in_region(REGION_HUMIDITY).unwrap().0,
        10
    );
    assert_eq!(
        blitter.lit_x_bounds_in_region(REGION_TEMP_OUT).unwrap().1,
        309
    );
    assert_eq!(
        blitter.lit_x_bounds_in_region(REGION_TEMP_IN).unwrap().1,
        309
    );
    assert_eq!(
        blitter
            .lit_x_bounds_in_region(REGION_ILLUMINANCE)
            .unwrap()
            .1,
        309
    );
}

#[test]
fn trend_empty_dashed_midline_and_populated_curve_are_seamless_across_strip_boundary() {
    let mut scratch = [COLOR_BG; SCRATCH_PIXELS];
    let mut ui = WeatherUi::new(&mut scratch);
    let mut blitter = MockBlitter::new();
    let mut trend = TrendBuffer::new();

    ui.render_initial(&mut blitter, &trend).unwrap();

    // Verify exact 4px-on / 4px-off dashed midline continuity across all 300px (including x=150 seam).
    let mid_y = REGION_TREND.y + (REGION_TREND.height / 2) as i32;
    for gx in 0..REGION_TREND.width as i32 {
        let expected = if (gx % 8) < 4 {
            COLOR_TREND_EMPTY
        } else {
            COLOR_BG
        };
        assert_eq!(
            blitter.pixel(REGION_TREND.x + gx, mid_y),
            expected,
            "dashed midline mismatch at global trend x={gx}"
        );
    }

    // Populate a ramp across all 120 slots so the line crosses the x=150 strip boundary cleanly.
    for i in 0..120_i16 {
        trend.push(Some(100 + i));
    }
    let clock = make_clock(TIME_PLACEHOLDER, DATE_PLACEHOLDER);
    let sensors = make_sensors(None, None, None, None);
    let out = ui.update(&mut blitter, &clock, &sensors, &trend);
    assert_eq!(out.failed_count, 0);

    // Every single horizontal column across the seam (x=145..155) must contain gold pixels.
    for gx in 145..=155_i32 {
        let has_gold = (REGION_TREND.y..REGION_TREND.bottom())
            .any(|y| blitter.pixel(REGION_TREND.x + gx, y) == COLOR_GOLD);
        assert!(has_gold, "missing trend curve pixels at strip seam gx={gx}");
    }
}

#[test]
fn overflowing_label_text_falls_back_to_placeholder_instead_of_clipping() {
    fn region_pixels(
        blitter: &MockBlitter,
        region: weather_core::layout::RegionRect,
    ) -> Vec<Rgb565> {
        let mut pixels = Vec::with_capacity(region.area());
        for y in region.y..region.bottom() {
            for x in region.x..region.right() {
                pixels.push(blitter.pixel(x, y));
            }
        }
        pixels
    }

    let mut scratch = [COLOR_BG; SCRATCH_PIXELS];
    let mut ui = WeatherUi::new(&mut scratch);
    let mut blitter = MockBlitter::new();
    let trend = TrendBuffer::new();

    // Baseline framebuffer with placeholders rendered.
    ui.render_initial(&mut blitter, &trend).unwrap();
    let placeholder_time_pixels = region_pixels(&blitter, REGION_TIME);
    let placeholder_temp_pixels = region_pixels(&blitter, REGION_TEMP_OUT);

    // Render an intentionally oversized time string ("88888888" > 134 px) and an out-of-range
    // DS18B20 fault temperature (-127.0°C) -> both must render their clean placeholders.
    let overflow_clock = make_clock("88888888", DATE_PLACEHOLDER);
    let fault_sensors = make_sensors(Some(-127.0), None, None, None);
    let out = ui.update(&mut blitter, &overflow_clock, &fault_sensors, &trend);
    assert_eq!(out.failed_count, 0);

    assert_eq!(
        region_pixels(&blitter, REGION_TIME),
        placeholder_time_pixels
    );
    assert_eq!(
        region_pixels(&blitter, REGION_TEMP_OUT),
        placeholder_temp_pixels
    );
}
