//! Dirty-region offscreen RGB565 renderer for the 320×172 weather station layout.

use core::convert::Infallible;

use embedded_graphics::pixelcolor::Rgb565;
use embedded_graphics::prelude::*;
use embedded_graphics::primitives::{Line, PrimitiveStyle, Rectangle};
use static_cell::StaticCell;
use u8g2_fonts::types::{FontColor, HorizontalAlignment, VerticalPosition};
use u8g2_fonts::{FontRenderer, fonts};
use weather_core::FixedStr;
use weather_core::clock::{ClockSnapshot, DATE_PLACEHOLDER, TIME_PLACEHOLDER};
use weather_core::layout::{
    ALL_REGIONS, ANCHOR_DATE, ANCHOR_HUMIDITY, ANCHOR_ILLUMINANCE, ANCHOR_TEMP_IN, ANCHOR_TEMP_OUT,
    ANCHOR_TIME, Anchor, REGION_DATE, REGION_HUMIDITY, REGION_ILLUMINANCE, REGION_TEMP_IN,
    REGION_TEMP_OUT, REGION_TIME, REGION_TREND, RegionRect, SCRATCH_PIXELS, TREND_PAD,
};
use weather_core::sensors::{
    HUMIDITY_PLACEHOLDER, ILLUMINANCE_PLACEHOLDER, SensorSnapshot, TEMP_PLACEHOLDER,
    format_humidity, format_illuminance, format_temperature,
};
use weather_core::trend::{TrendBuffer, project_point};

use crate::display::st7789::St7789Display;

/// Converts 8-bit RGB channels to `Rgb565`.
const fn rgb888(r: u8, g: u8, b: u8) -> Rgb565 {
    Rgb565::new(r >> 3, g >> 2, b >> 3)
}

const COLOR_BG: Rgb565 = Rgb565::BLACK;
const COLOR_WHITE: Rgb565 = Rgb565::WHITE;
const COLOR_CYAN: Rgb565 = rgb888(0, 200, 255);
const COLOR_GOLD: Rgb565 = rgb888(255, 215, 0);
const COLOR_ORANGE: Rgb565 = rgb888(255, 165, 0);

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
        assert!(ALL_REGIONS[i].area() <= SCRATCH_PIXELS);
        i += 1;
    }
};

// Proportional `_tf` fonts (include U+00B0 `°` degree symbol) in a 4-tier visual hierarchy.
const FONT_LARGE: FontRenderer = FontRenderer::new::<fonts::u8g2_font_logisoso38_tf>();
const FONT_ILLUM: FontRenderer = FontRenderer::new::<fonts::u8g2_font_logisoso28_tf>();
const FONT_INSIDE: FontRenderer = FontRenderer::new::<fonts::u8g2_font_logisoso24_tf>();
const FONT_SMALL: FontRenderer = FontRenderer::new::<fonts::u8g2_font_logisoso18_tf>();

static SCRATCH_STORAGE: StaticCell<[Rgb565; SCRATCH_PIXELS]> = StaticCell::new();

/// Static visual layout and styling specification for one text label region.
struct LabelSpec {
    region: Rectangle,
    font: &'static FontRenderer,
    anchor: Point,
    alignment: HorizontalAlignment,
    color: Rgb565,
}

const SPEC_TIME: LabelSpec = LabelSpec {
    region: to_rect(REGION_TIME),
    font: &FONT_LARGE,
    anchor: to_point(ANCHOR_TIME),
    alignment: HorizontalAlignment::Left,
    color: COLOR_WHITE,
};

const SPEC_DATE: LabelSpec = LabelSpec {
    region: to_rect(REGION_DATE),
    font: &FONT_SMALL,
    anchor: to_point(ANCHOR_DATE),
    alignment: HorizontalAlignment::Left,
    color: COLOR_CYAN,
};

const SPEC_TEMP_OUT: LabelSpec = LabelSpec {
    region: to_rect(REGION_TEMP_OUT),
    font: &FONT_LARGE,
    anchor: to_point(ANCHOR_TEMP_OUT),
    alignment: HorizontalAlignment::Right,
    color: COLOR_GOLD,
};

const SPEC_TEMP_IN: LabelSpec = LabelSpec {
    region: to_rect(REGION_TEMP_IN),
    font: &FONT_INSIDE,
    anchor: to_point(ANCHOR_TEMP_IN),
    alignment: HorizontalAlignment::Right,
    color: COLOR_ORANGE,
};

const SPEC_HUMIDITY: LabelSpec = LabelSpec {
    region: to_rect(REGION_HUMIDITY),
    font: &FONT_SMALL,
    anchor: to_point(ANCHOR_HUMIDITY),
    alignment: HorizontalAlignment::Left,
    color: COLOR_WHITE,
};

const SPEC_ILLUMINANCE: LabelSpec = LabelSpec {
    region: to_rect(REGION_ILLUMINANCE),
    font: &FONT_ILLUM,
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

/// Dirty-region renderer caching the last drawn label strings and trend revision.
pub struct WeatherUi {
    scratch: &'static mut [Rgb565; SCRATCH_PIXELS],
    last_time: FixedStr<8>,
    last_date: FixedStr<16>,
    last_temp_out: FixedStr<24>,
    last_temp_in: FixedStr<24>,
    last_humidity: FixedStr<24>,
    last_illuminance: FixedStr<24>,
    last_trend_rev: Option<u64>,
}

impl WeatherUi {
    /// Creates a new dirty-region UI renderer backed by the static 16 KB scratch buffer.
    ///
    /// # Panics
    ///
    /// Panics if called more than once (the static scratch buffer is single-owner).
    pub fn new() -> Self {
        let scratch = SCRATCH_STORAGE.init([COLOR_BG; SCRATCH_PIXELS]);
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
    /// Must be called before turning on the backlight so no GRAM garbage is ever visible.
    pub fn render_initial(&mut self, display: &mut St7789Display, trend: &TrendBuffer) {
        display.clear_screen(COLOR_BG);

        let initial_clock = ClockSnapshot {
            time_text: FixedStr::try_from_str(TIME_PLACEHOLDER)
                .expect("TIME_PLACEHOLDER fits in FixedStr<8>"),
            date_text: FixedStr::try_from_str(DATE_PLACEHOLDER)
                .expect("DATE_PLACEHOLDER fits in FixedStr<16>"),
            local_hour: None,
        };
        let empty_sensors = SensorSnapshot {
            temp_outside: None,
            temp_inside: None,
            humidity: None,
            illuminance: None,
            system_time: None,
            system_date: None,
        };

        self.update(display, &initial_clock, &empty_sensors, trend);
    }

    /// Updates only the screen regions whose text or trend revision changed since the last draw.
    pub fn update(
        &mut self,
        display: &mut St7789Display,
        clock: &ClockSnapshot,
        sensors: &SensorSnapshot,
        trend: &TrendBuffer,
    ) {
        if self.last_time != clock.time_text {
            self.draw_label(display, &SPEC_TIME, clock.time_text.as_str());
            self.last_time = clock.time_text.clone();
        }

        if self.last_date != clock.date_text {
            self.draw_label(display, &SPEC_DATE, clock.date_text.as_str());
            self.last_date = clock.date_text.clone();
        }

        let temp_out = format_temperature(sensors.temp_outside);
        if self.last_temp_out != temp_out {
            self.draw_label(display, &SPEC_TEMP_OUT, temp_out.as_str());
            self.last_temp_out = temp_out;
        }

        let temp_in = format_temperature(sensors.temp_inside);
        if self.last_temp_in != temp_in {
            self.draw_label(display, &SPEC_TEMP_IN, temp_in.as_str());
            self.last_temp_in = temp_in;
        }

        let humidity = format_humidity(sensors.humidity);
        if self.last_humidity != humidity {
            self.draw_label(display, &SPEC_HUMIDITY, humidity.as_str());
            self.last_humidity = humidity;
        }

        let illuminance = format_illuminance(sensors.illuminance);
        if self.last_illuminance != illuminance {
            self.draw_label(display, &SPEC_ILLUMINANCE, illuminance.as_str());
            self.last_illuminance = illuminance;
        }

        let rev = trend.revision();
        if self.last_trend_rev != Some(rev) {
            self.draw_trend(display, trend);
            self.last_trend_rev = Some(rev);
        }
    }

    fn draw_label(&mut self, display: &mut St7789Display, spec: &LabelSpec, text: &str) {
        let mut surface = RegionSurface::new(spec.region.size, self.scratch);
        let _ = spec.font.render_aligned(
            text,
            spec.anchor,
            VerticalPosition::Baseline,
            spec.alignment,
            FontColor::Transparent(spec.color),
            &mut surface,
        );
        display.flush_rect(&spec.region, surface.as_slice());
    }

    fn draw_trend(&mut self, display: &mut St7789Display, trend: &TrendBuffer) {
        let trend_rect = to_rect(REGION_TREND);
        let mut surface = RegionSurface::new(trend_rect.size, self.scratch);

        if let Some(range) = trend.y_range() {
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
                let cur = Point::new(x, y);

                if let Some(prev) = prev_point {
                    let _ = Line::new(prev, cur)
                        .into_styled(line_style)
                        .draw(&mut surface);
                }

                // 4×4 indicator square centered on the sample point (visible from minute 1)
                let dot = Rectangle::new(Point::new(x - 2, y - 2), Size::new(4, 4));
                let _ = dot.into_styled(dot_style).draw(&mut surface);

                prev_point = Some(cur);
            }
        }

        display.flush_rect(&trend_rect, surface.as_slice());
    }
}

impl Default for WeatherUi {
    fn default() -> Self {
        Self::new()
    }
}

// Keep placeholder constants referenced cleanly for documentation parity.
const _: [&str; 3] = [
    TEMP_PLACEHOLDER,
    HUMIDITY_PLACEHOLDER,
    ILLUMINANCE_PLACEHOLDER,
];
