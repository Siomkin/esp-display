//! Hardware-independent dirty-region offscreen RGB565 renderer for the 320×172
//! weather station layout.
//!
//! Shares production 2-tier `u8g2-fonts` typefaces, optical edge alignment, transactional
//! dirty-region caching, and 2-strip trend rendering between the ESP32-C6 firmware and
//! host verification tests.

#![cfg_attr(not(test), no_std)]

use core::convert::Infallible;
use core::fmt::{self, Debug};

use embedded_graphics::pixelcolor::Rgb565;
use embedded_graphics::prelude::*;
use embedded_graphics::primitives::{Line, PrimitiveStyle, Rectangle};
use u8g2_fonts::types::{FontColor, HorizontalAlignment, VerticalPosition};
use u8g2_fonts::{FontRenderer, fonts};
use weather_core::FixedStr;
use weather_core::clock::{ClockSnapshot, DATE_PLACEHOLDER, TIME_PLACEHOLDER};
use weather_core::layout::{
    ALL_REGIONS, ANCHOR_DATE, ANCHOR_HUMIDITY, ANCHOR_ILLUMINANCE, ANCHOR_TEMP_IN, ANCHOR_TEMP_OUT,
    ANCHOR_TIME, Anchor, REGION_DATE, REGION_HUMIDITY, REGION_ILLUMINANCE, REGION_TEMP_IN,
    REGION_TEMP_OUT, REGION_TIME, REGION_TREND, RegionRect, SCRATCH_PIXELS, TEXT_REGIONS,
    TREND_PAD, TREND_STRIP_COUNT, TREND_STRIP_WIDTH,
};
use weather_core::sensors::{
    HUMIDITY_PLACEHOLDER, ILLUMINANCE_PLACEHOLDER, SensorSnapshot, TEMP_PLACEHOLDER,
    format_humidity, format_illuminance, format_temperature,
};
use weather_core::trend::{TrendBuffer, project_point};

/// Converts 8-bit RGB channels to `Rgb565`.
#[must_use]
pub const fn rgb888(r: u8, g: u8, b: u8) -> Rgb565 {
    Rgb565::new(r >> 3, g >> 2, b >> 3)
}

/// Screen background color (black).
pub const COLOR_BG: Rgb565 = Rgb565::BLACK;

/// Primary white color for time, humidity, and illuminance.
pub const COLOR_WHITE: Rgb565 = Rgb565::WHITE;

/// High-luminance ice-cyan (`#8CEEFF`) for the date row.
pub const COLOR_DATE: Rgb565 = rgb888(140, 238, 255);

/// Gold (`#FFD700`) for outside temperature and trend curve.
pub const COLOR_GOLD: Rgb565 = rgb888(255, 215, 0);

/// Orange (`#FFA500`) for inside temperature.
pub const COLOR_ORANGE: Rgb565 = rgb888(255, 165, 0);

/// Dark gray (`#262626`) for the empty-trend dashed horizontal midline.
pub const COLOR_TREND_EMPTY: Rgb565 = rgb888(38, 38, 38);

/// Primary row proportional font (`logisoso38_tf`, includes U+00B0 `°`).
pub const FONT_LARGE: FontRenderer = FontRenderer::new::<fonts::u8g2_font_logisoso38_tf>();

/// Secondary rows proportional font (`logisoso24_tf`, includes U+00B0 `°`).
pub const FONT_SECONDARY: FontRenderer = FontRenderer::new::<fonts::u8g2_font_logisoso24_tf>();

const fn to_rect(r: RegionRect) -> Rectangle {
    Rectangle::new(Point::new(r.x, r.y), Size::new(r.width, r.height))
}

const fn to_point(a: Anchor) -> Point {
    Point::new(a.x, a.y)
}

const _: () = {
    let mut i = 0;
    while i < ALL_REGIONS.len() {
        assert!(ALL_REGIONS[i].fits_in_display());
        i += 1;
    }

    let mut j = 0;
    while j < TEXT_REGIONS.len() {
        assert!(TEXT_REGIONS[j].area() <= SCRATCH_PIXELS);
        j += 1;
    }

    assert!(TREND_STRIP_WIDTH * (TREND_STRIP_COUNT as u32) == REGION_TREND.width);
    assert!((TREND_STRIP_WIDTH as usize) * (REGION_TREND.height as usize) <= SCRATCH_PIXELS);
};

/// Fallible pixel blitter abstraction for flushing dirty display rectangles.
pub trait RegionBlitter {
    /// Transport or bus error returned when clearing or flushing fails.
    type Error: Debug;

    /// Fills the entire display with `color`.
    ///
    /// # Errors
    ///
    /// Returns `Self::Error` if clearing the display fails.
    fn clear_screen(&mut self, color: Rgb565) -> Result<(), Self::Error>;

    /// Flushes a contiguous row-major RGB565 slice into `rect`.
    ///
    /// # Errors
    ///
    /// Returns `Self::Error` if transferring `pixels` fails.
    fn flush_rect(&mut self, rect: &Rectangle, pixels: &[Rgb565]) -> Result<(), Self::Error>;
}

/// Dirty-tracked screen region identifier.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum UiRegion {
    /// Top-left local time (`HH:MM`).
    Time,
    /// Row 2 left local date (`DAY, DD MON`).
    Date,
    /// Top-right outside temperature.
    TempOut,
    /// Row 2 right inside temperature.
    TempIn,
    /// Bottom-left relative humidity.
    Humidity,
    /// Bottom-right ambient illuminance.
    Illuminance,
    /// Full-width 2-hour outside-temperature trend chart.
    Trend,
}

impl UiRegion {
    /// Returns a concise uppercase identifier for diagnostic logs.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Time => "TIME",
            Self::Date => "DATE",
            Self::TempOut => "TEMP_OUT",
            Self::TempIn => "TEMP_IN",
            Self::Humidity => "HUMIDITY",
            Self::Illuminance => "ILLUMINANCE",
            Self::Trend => "TREND",
        }
    }
}

impl fmt::Display for UiRegion {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Region-tagged display blitter error.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FlushFailure<E> {
    /// Region that failed to flush, or `None` if whole-screen `clear_screen` failed.
    pub region: Option<UiRegion>,
    /// Underlying blitter error.
    pub error: E,
}

/// Summary of one [`WeatherUi::update`] pass across all seven dirty-tracked regions.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct UpdateOutcome<E> {
    /// Number of dirty regions whose pixels were successfully flushed.
    pub flushed_regions: usize,
    /// Number of dirty regions that failed to flush (left dirty for retry on next tick).
    pub failed_count: usize,
    /// First region failure encountered during this update pass, if any.
    pub first_failure: Option<FlushFailure<E>>,
}

impl<E> UpdateOutcome<E> {
    /// Converts this outcome into `Ok(flushed_regions)` when every dirty region succeeded,
    /// or `Err(first_failure)` otherwise.
    ///
    /// # Errors
    ///
    /// Returns the first [`FlushFailure`] encountered during the update pass.
    pub fn into_result(self) -> Result<usize, FlushFailure<E>> {
        match self.first_failure {
            Some(failure) => Err(failure),
            None => Ok(self.flushed_regions),
        }
    }
}

/// Computes an optically edge-aligned baseline anchor so the first/last lit glyph column
/// sits flush against the region margin (`x = 0` for left-aligned, `width - 1` for
/// right-aligned) regardless of proportional-font sidebearings (e.g. `'1'` vs `'M'`).
#[must_use]
pub fn optical_anchor(
    font: &FontRenderer,
    text: &str,
    anchor: Point,
    alignment: HorizontalAlignment,
    region_width: u32,
) -> Point {
    let Ok(Some(bbox)) =
        font.get_rendered_dimensions_aligned(text, anchor, VerticalPosition::Baseline, alignment)
    else {
        return anchor;
    };
    if bbox.size.width == 0 {
        return anchor;
    }
    let dx = match alignment {
        HorizontalAlignment::Left => -bbox.top_left.x,
        HorizontalAlignment::Right => {
            let bbox_right = bbox.top_left.x + bbox.size.width as i32 - 1;
            (region_width as i32 - 1) - bbox_right
        }
        HorizontalAlignment::Center => 0,
    };
    Point::new(anchor.x + dx, anchor.y)
}

/// Static visual layout and styling specification for one text label region.
struct LabelSpec {
    id: UiRegion,
    region: Rectangle,
    font: &'static FontRenderer,
    anchor: Point,
    alignment: HorizontalAlignment,
    color: Rgb565,
}

const SPEC_TIME: LabelSpec = LabelSpec {
    id: UiRegion::Time,
    region: to_rect(REGION_TIME),
    font: &FONT_LARGE,
    anchor: to_point(ANCHOR_TIME),
    alignment: HorizontalAlignment::Left,
    color: COLOR_WHITE,
};

const SPEC_DATE: LabelSpec = LabelSpec {
    id: UiRegion::Date,
    region: to_rect(REGION_DATE),
    font: &FONT_SECONDARY,
    anchor: to_point(ANCHOR_DATE),
    alignment: HorizontalAlignment::Left,
    color: COLOR_DATE,
};

const SPEC_TEMP_OUT: LabelSpec = LabelSpec {
    id: UiRegion::TempOut,
    region: to_rect(REGION_TEMP_OUT),
    font: &FONT_LARGE,
    anchor: to_point(ANCHOR_TEMP_OUT),
    alignment: HorizontalAlignment::Right,
    color: COLOR_GOLD,
};

const SPEC_TEMP_IN: LabelSpec = LabelSpec {
    id: UiRegion::TempIn,
    region: to_rect(REGION_TEMP_IN),
    font: &FONT_SECONDARY,
    anchor: to_point(ANCHOR_TEMP_IN),
    alignment: HorizontalAlignment::Right,
    color: COLOR_ORANGE,
};

const SPEC_HUMIDITY: LabelSpec = LabelSpec {
    id: UiRegion::Humidity,
    region: to_rect(REGION_HUMIDITY),
    font: &FONT_SECONDARY,
    anchor: to_point(ANCHOR_HUMIDITY),
    alignment: HorizontalAlignment::Left,
    color: COLOR_WHITE,
};

const SPEC_ILLUMINANCE: LabelSpec = LabelSpec {
    id: UiRegion::Illuminance,
    region: to_rect(REGION_ILLUMINANCE),
    font: &FONT_SECONDARY,
    anchor: to_point(ANCHOR_ILLUMINANCE),
    alignment: HorizontalAlignment::Right,
    color: COLOR_WHITE,
};

/// Offscreen rectangular RGB565 surface backed by the reusable scratch slice.
struct RegionSurface<'a> {
    width: usize,
    height: usize,
    pixels: &'a mut [Rgb565],
}

impl<'a> RegionSurface<'a> {
    fn new(size: Size, storage: &'a mut [Rgb565; SCRATCH_PIXELS]) -> Self {
        let width = size.width as usize;
        let height = size.height as usize;
        let len = width * height;
        let pixels = &mut storage[..len];
        pixels.fill(COLOR_BG);
        Self {
            width,
            height,
            pixels,
        }
    }

    fn as_slice(&self) -> &[Rgb565] {
        self.pixels
    }
}

impl OriginDimensions for RegionSurface<'_> {
    fn size(&self) -> Size {
        Size::new(self.width as u32, self.height as u32)
    }
}

impl DrawTarget for RegionSurface<'_> {
    type Color = Rgb565;
    type Error = Infallible;

    fn draw_iter<I>(&mut self, pixels: I) -> Result<(), Self::Error>
    where
        I: IntoIterator<Item = Pixel<Self::Color>>,
    {
        for Pixel(point, color) in pixels {
            if point.x >= 0 && point.y >= 0 {
                let x = point.x as usize;
                let y = point.y as usize;
                if x < self.width && y < self.height {
                    self.pixels[y * self.width + x] = color;
                }
            }
        }
        Ok(())
    }

    fn clear(&mut self, color: Self::Color) -> Result<(), Self::Error> {
        self.pixels.fill(color);
        Ok(())
    }
}

/// Dirty-region renderer caching the last successfully flushed label strings and trend revision.
pub struct WeatherUi<'a> {
    scratch: &'a mut [Rgb565; SCRATCH_PIXELS],
    last_time: FixedStr<8>,
    last_date: FixedStr<16>,
    last_temp_out: FixedStr<24>,
    last_temp_in: FixedStr<24>,
    last_humidity: FixedStr<24>,
    last_illuminance: FixedStr<24>,
    last_trend_rev: Option<u64>,
}

impl<'a> WeatherUi<'a> {
    /// Creates a new dirty-region UI renderer backed by the caller-provided 16 KB scratch buffer.
    #[must_use]
    pub fn new(scratch: &'a mut [Rgb565; SCRATCH_PIXELS]) -> Self {
        Self {
            scratch,
            last_time: FixedStr::new(),
            last_date: FixedStr::new(),
            last_temp_out: FixedStr::new(),
            last_temp_in: FixedStr::new(),
            last_humidity: FixedStr::new(),
            last_illuminance: FixedStr::new(),
            last_trend_rev: None,
        }
    }

    /// Clears the screen to black and flushes the initial placeholder frame.
    ///
    /// Resets the dirty cache immediately after `clear_screen` succeeds so retry attempts
    /// always redraw every region cleanly.
    ///
    /// # Errors
    ///
    /// Returns [`FlushFailure`] if clearing the screen or flushing any initial region fails.
    pub fn render_initial<B: RegionBlitter>(
        &mut self,
        blitter: &mut B,
        trend: &TrendBuffer,
    ) -> Result<(), FlushFailure<B::Error>> {
        blitter
            .clear_screen(COLOR_BG)
            .map_err(|error| FlushFailure {
                region: None,
                error,
            })?;
        self.invalidate_cache();

        let initial_clock = ClockSnapshot {
            time_text: FixedStr::try_from_str(TIME_PLACEHOLDER)
                .expect("TIME_PLACEHOLDER fits in FixedStr<8>"),
            date_text: FixedStr::try_from_str(DATE_PLACEHOLDER)
                .expect("DATE_PLACEHOLDER fits in FixedStr<16>"),
            local_hour: None,
            utc_minute: None,
        };
        let empty_sensors = SensorSnapshot {
            temp_outside: None,
            temp_inside: None,
            humidity: None,
            illuminance: None,
            system_time: None,
            system_date: None,
        };

        self.update(blitter, &initial_clock, &empty_sensors, trend)
            .into_result()
            .map(|_| ())
    }

    /// Updates only the screen regions whose text or trend revision changed since the last
    /// successful flush.
    ///
    /// Each region's cache entry is updated transactionally — only after its `flush_rect`
    /// call(s) succeed (both horizontal strips for `REGION_TREND`) — so transient bus errors
    /// automatically retry on the next tick without leaving stale pixels behind.
    #[must_use]
    pub fn update<B: RegionBlitter>(
        &mut self,
        blitter: &mut B,
        clock: &ClockSnapshot,
        sensors: &SensorSnapshot,
        trend: &TrendBuffer,
    ) -> UpdateOutcome<B::Error> {
        let mut flushed_regions = 0;
        let mut failed_count = 0;
        let mut first_failure: Option<FlushFailure<B::Error>> = None;

        if self.last_time != clock.time_text {
            match self.draw_label(blitter, &SPEC_TIME, clock.time_text.as_str()) {
                Ok(()) => {
                    self.last_time = clock.time_text.clone();
                    flushed_regions += 1;
                }
                Err(error) => {
                    failed_count += 1;
                    if first_failure.is_none() {
                        first_failure = Some(FlushFailure {
                            region: Some(SPEC_TIME.id),
                            error,
                        });
                    }
                }
            }
        }

        if self.last_date != clock.date_text {
            match self.draw_label(blitter, &SPEC_DATE, clock.date_text.as_str()) {
                Ok(()) => {
                    self.last_date = clock.date_text.clone();
                    flushed_regions += 1;
                }
                Err(error) => {
                    failed_count += 1;
                    if first_failure.is_none() {
                        first_failure = Some(FlushFailure {
                            region: Some(SPEC_DATE.id),
                            error,
                        });
                    }
                }
            }
        }

        let temp_out = format_temperature(sensors.temp_outside);
        if self.last_temp_out != temp_out {
            match self.draw_label(blitter, &SPEC_TEMP_OUT, temp_out.as_str()) {
                Ok(()) => {
                    self.last_temp_out = temp_out;
                    flushed_regions += 1;
                }
                Err(error) => {
                    failed_count += 1;
                    if first_failure.is_none() {
                        first_failure = Some(FlushFailure {
                            region: Some(SPEC_TEMP_OUT.id),
                            error,
                        });
                    }
                }
            }
        }

        let temp_in = format_temperature(sensors.temp_inside);
        if self.last_temp_in != temp_in {
            match self.draw_label(blitter, &SPEC_TEMP_IN, temp_in.as_str()) {
                Ok(()) => {
                    self.last_temp_in = temp_in;
                    flushed_regions += 1;
                }
                Err(error) => {
                    failed_count += 1;
                    if first_failure.is_none() {
                        first_failure = Some(FlushFailure {
                            region: Some(SPEC_TEMP_IN.id),
                            error,
                        });
                    }
                }
            }
        }

        let humidity = format_humidity(sensors.humidity);
        if self.last_humidity != humidity {
            match self.draw_label(blitter, &SPEC_HUMIDITY, humidity.as_str()) {
                Ok(()) => {
                    self.last_humidity = humidity;
                    flushed_regions += 1;
                }
                Err(error) => {
                    failed_count += 1;
                    if first_failure.is_none() {
                        first_failure = Some(FlushFailure {
                            region: Some(SPEC_HUMIDITY.id),
                            error,
                        });
                    }
                }
            }
        }

        let illuminance = format_illuminance(sensors.illuminance);
        if self.last_illuminance != illuminance {
            match self.draw_label(blitter, &SPEC_ILLUMINANCE, illuminance.as_str()) {
                Ok(()) => {
                    self.last_illuminance = illuminance;
                    flushed_regions += 1;
                }
                Err(error) => {
                    failed_count += 1;
                    if first_failure.is_none() {
                        first_failure = Some(FlushFailure {
                            region: Some(SPEC_ILLUMINANCE.id),
                            error,
                        });
                    }
                }
            }
        }

        let rev = trend.revision();
        if self.last_trend_rev != Some(rev) {
            match self.draw_trend(blitter, trend) {
                Ok(()) => {
                    self.last_trend_rev = Some(rev);
                    flushed_regions += 1;
                }
                Err(error) => {
                    failed_count += 1;
                    if first_failure.is_none() {
                        first_failure = Some(FlushFailure {
                            region: Some(UiRegion::Trend),
                            error,
                        });
                    }
                }
            }
        }

        UpdateOutcome {
            flushed_regions,
            failed_count,
            first_failure,
        }
    }

    fn invalidate_cache(&mut self) {
        self.last_time.clear();
        self.last_date.clear();
        self.last_temp_out.clear();
        self.last_temp_in.clear();
        self.last_humidity.clear();
        self.last_illuminance.clear();
        self.last_trend_rev = None;
    }

    fn draw_label<B: RegionBlitter>(
        &mut self,
        blitter: &mut B,
        spec: &LabelSpec,
        text: &str,
    ) -> Result<(), B::Error> {
        let mut surface = RegionSurface::new(spec.region.size, self.scratch);
        let anchor = optical_anchor(
            spec.font,
            text,
            spec.anchor,
            spec.alignment,
            spec.region.size.width,
        );
        let _ = spec.font.render_aligned(
            text,
            anchor,
            VerticalPosition::Baseline,
            spec.alignment,
            FontColor::Transparent(spec.color),
            &mut surface,
        );
        blitter.flush_rect(&spec.region, surface.as_slice())
    }

    fn draw_trend<B: RegionBlitter>(
        &mut self,
        blitter: &mut B,
        trend: &TrendBuffer,
    ) -> Result<(), B::Error> {
        let strip_size = Size::new(TREND_STRIP_WIDTH, REGION_TREND.height);
        let y_range = trend.y_range();
        let midline_y = (REGION_TREND.height / 2) as i32;

        for strip_idx in 0..TREND_STRIP_COUNT {
            let strip_x_offset = (strip_idx as i32) * (TREND_STRIP_WIDTH as i32);
            let strip_rect = Rectangle::new(
                Point::new(REGION_TREND.x + strip_x_offset, REGION_TREND.y),
                strip_size,
            );
            let mut surface = RegionSurface::new(strip_size, self.scratch);

            if let Some(range) = y_range {
                let line_style = PrimitiveStyle::with_stroke(COLOR_GOLD, 2);
                let dot_style = PrimitiveStyle::with_fill(COLOR_GOLD);
                let mut prev_point: Option<Point> = None;

                for (idx, sample) in trend.iter().enumerate() {
                    let Some(val) = sample else {
                        prev_point = None;
                        continue;
                    };

                    let (x, y) = project_point(
                        idx,
                        val,
                        range,
                        REGION_TREND.width,
                        REGION_TREND.height,
                        TREND_PAD,
                    );
                    let cur = Point::new(x - strip_x_offset, y);

                    if let Some(prev) = prev_point {
                        let _ = Line::new(prev, cur)
                            .into_styled(line_style)
                            .draw(&mut surface);
                    }

                    // 4×4 indicator square centered on the sample point (visible from minute 1)
                    let dot = Rectangle::new(Point::new(cur.x - 2, cur.y - 2), Size::new(4, 4));
                    let _ = dot.into_styled(dot_style).draw(&mut surface);

                    prev_point = Some(cur);
                }
            } else {
                // Dashed horizontal midline (4 px dash / 4 px gap) while awaiting samples.
                for local_x in 0..TREND_STRIP_WIDTH as i32 {
                    let global_x = strip_x_offset + local_x;
                    if (global_x % 8) < 4 {
                        let _ = Pixel(Point::new(local_x, midline_y), COLOR_TREND_EMPTY)
                            .draw(&mut surface);
                    }
                }
            }

            blitter.flush_rect(&strip_rect, surface.as_slice())?;
        }

        Ok(())
    }
}

// Keep placeholder constants referenced cleanly for documentation parity.
const _: [&str; 3] = [
    TEMP_PLACEHOLDER,
    HUMIDITY_PLACEHOLDER,
    ILLUMINANCE_PLACEHOLDER,
];
