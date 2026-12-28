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
use weather_core::sensors::{
    HUMIDITY_PLACEHOLDER, ILLUMINANCE_PLACEHOLDER, SensorSnapshot, TEMP_PLACEHOLDER,
    format_humidity, format_illuminance, format_temperature,
};
use weather_core::trend::{TREND_CAPACITY, TrendBuffer};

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

// Seven non-overlapping screen regions on the 320×172 landscape panel:
//   TIME        (10..144,   8..54)   = 134×46 (6,164 px)
//   TEMP_OUT    (146..310,  8..54)   = 164×46 (7,544 px)
//   DATE        (14..180,  58..84)   = 166×26 (4,316 px)
//   TEMP_IN     (188..310, 64..94)   = 122×30 (3,660 px)
//   TREND       (10..185,  88..134)  = 175×46 (8,050 px — largest region: 16,100 bytes)
//   HUMIDITY    (10..146, 143..168)  = 136×25 (3,400 px)
//   ILLUMINANCE (150..310, 135..168) = 160×33 (5,280 px)
const REGION_TIME: Rectangle = Rectangle::new(Point::new(10, 8), Size::new(134, 46));
const REGION_TEMP_OUT: Rectangle = Rectangle::new(Point::new(146, 8), Size::new(164, 46));
const REGION_DATE: Rectangle = Rectangle::new(Point::new(14, 58), Size::new(166, 26));
const REGION_TEMP_IN: Rectangle = Rectangle::new(Point::new(188, 64), Size::new(122, 30));
const REGION_TREND: Rectangle = Rectangle::new(Point::new(10, 88), Size::new(175, 46));
const REGION_HUMIDITY: Rectangle = Rectangle::new(Point::new(10, 143), Size::new(136, 25));
const REGION_ILLUMINANCE: Rectangle = Rectangle::new(Point::new(150, 135), Size::new(160, 33));

/// Maximum scratch buffer capacity in pixels (16 KB SRAM, <= 20 KB budget).
const SCRATCH_PIXELS: usize = 8192;

const _: () = {
    assert!(134 * 46 <= SCRATCH_PIXELS);
    assert!(164 * 46 <= SCRATCH_PIXELS);
    assert!(166 * 26 <= SCRATCH_PIXELS);
    assert!(122 * 30 <= SCRATCH_PIXELS);
    assert!(175 * 46 <= SCRATCH_PIXELS);
    assert!(136 * 25 <= SCRATCH_PIXELS);
    assert!(160 * 33 <= SCRATCH_PIXELS);
};

// Proportional `_tf` fonts (include U+00B0 `°` degree symbol) in a 4-tier visual hierarchy.
const FONT_LARGE: FontRenderer = FontRenderer::new::<fonts::u8g2_font_logisoso38_tf>();
const FONT_ILLUM: FontRenderer = FontRenderer::new::<fonts::u8g2_font_logisoso28_tf>();
const FONT_INSIDE: FontRenderer = FontRenderer::new::<fonts::u8g2_font_logisoso24_tf>();
const FONT_SMALL: FontRenderer = FontRenderer::new::<fonts::u8g2_font_logisoso18_tf>();

/// Trend plot padding on all four sides to leave room for half of each 4×4 sample dot.
const TREND_PAD: i32 = 2;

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
    region: REGION_TIME,
    font: &FONT_LARGE,
    anchor: Point::new(0, 44),
    alignment: HorizontalAlignment::Left,
    color: COLOR_WHITE,
};

const SPEC_DATE: LabelSpec = LabelSpec {
    region: REGION_DATE,
    font: &FONT_SMALL,
    anchor: Point::new(0, 20),
    alignment: HorizontalAlignment::Left,
    color: COLOR_CYAN,
};

const SPEC_TEMP_OUT: LabelSpec = LabelSpec {
    region: REGION_TEMP_OUT,
    font: &FONT_LARGE,
    anchor: Point::new(REGION_TEMP_OUT.size.width as i32 - 1, 44),
    alignment: HorizontalAlignment::Right,
    color: COLOR_GOLD,
};

const SPEC_TEMP_IN: LabelSpec = LabelSpec {
    region: REGION_TEMP_IN,
    font: &FONT_INSIDE,
    anchor: Point::new(REGION_TEMP_IN.size.width as i32 - 1, 28),
    alignment: HorizontalAlignment::Right,
    color: COLOR_ORANGE,
};

const SPEC_HUMIDITY: LabelSpec = LabelSpec {
    region: REGION_HUMIDITY,
    font: &FONT_SMALL,
    anchor: Point::new(0, 20),
    alignment: HorizontalAlignment::Left,
    color: COLOR_WHITE,
};

const SPEC_ILLUMINANCE: LabelSpec = LabelSpec {
    region: REGION_ILLUMINANCE,
    font: &FONT_ILLUM,
    anchor: Point::new(REGION_ILLUMINANCE.size.width as i32 - 1, 30),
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
        let mut surface = RegionSurface::new(REGION_TREND.size, self.scratch);

        if let Some(range) = trend.y_range() {
            let plot_w = REGION_TREND.size.width as i32 - TREND_PAD * 2;
            let plot_h = REGION_TREND.size.height as i32 - TREND_PAD * 2;
            let span = range.span_tenths().max(1);
            let line_style = PrimitiveStyle::with_stroke(COLOR_GOLD, 2);
            let dot_style = PrimitiveStyle::with_fill(COLOR_GOLD);

            let mut prev_point: Option<Point> = None;

            for (idx, sample) in trend.iter().enumerate() {
                let Some(val) = sample else {
                    prev_point = None;
                    continue;
                };

                let x = TREND_PAD + ((idx as i32) * (plot_w - 1)) / ((TREND_CAPACITY as i32) - 1);
                let rel = (i32::from(val) - range.min_tenths).clamp(0, span);
                let y = TREND_PAD + (plot_h - 1) - (rel * (plot_h - 1)) / span;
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

        display.flush_rect(&REGION_TREND, surface.as_slice());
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
