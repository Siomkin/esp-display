//! Color palette, 2-tier font definitions, label layout specs, and optical edge alignment.

use embedded_graphics::pixelcolor::Rgb565;
use embedded_graphics::prelude::*;
use embedded_graphics::primitives::Rectangle;
use u8g2_fonts::types::{HorizontalAlignment, VerticalPosition};
use u8g2_fonts::{FontRenderer, fonts};
use weather_core::clock::{DATE_PLACEHOLDER, TIME_PLACEHOLDER};
use weather_core::layout::{
    ALL_REGIONS, ANCHOR_DATE, ANCHOR_HUMIDITY, ANCHOR_ILLUMINANCE, ANCHOR_TEMP_IN, ANCHOR_TEMP_OUT,
    ANCHOR_TIME, Anchor, REGION_DATE, REGION_HUMIDITY, REGION_ILLUMINANCE, REGION_TEMP_IN,
    REGION_TEMP_OUT, REGION_TIME, REGION_TREND, RegionRect, SCRATCH_PIXELS, TEXT_REGIONS,
    TREND_STRIP_COUNT, TREND_STRIP_WIDTH,
};
use weather_core::sensors::{HUMIDITY_PLACEHOLDER, ILLUMINANCE_PLACEHOLDER, TEMP_PLACEHOLDER};

use crate::blitter::UiRegion;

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
pub(crate) struct LabelSpec {
    pub(crate) id: UiRegion,
    pub(crate) region: Rectangle,
    pub(crate) font: &'static FontRenderer,
    pub(crate) anchor: Point,
    pub(crate) alignment: HorizontalAlignment,
    pub(crate) color: Rgb565,
    pub(crate) placeholder: &'static str,
}

pub(crate) const SPEC_TIME: LabelSpec = LabelSpec {
    id: UiRegion::Time,
    region: to_rect(REGION_TIME),
    font: &FONT_LARGE,
    anchor: to_point(ANCHOR_TIME),
    alignment: HorizontalAlignment::Left,
    color: COLOR_WHITE,
    placeholder: TIME_PLACEHOLDER,
};

pub(crate) const SPEC_DATE: LabelSpec = LabelSpec {
    id: UiRegion::Date,
    region: to_rect(REGION_DATE),
    font: &FONT_SECONDARY,
    anchor: to_point(ANCHOR_DATE),
    alignment: HorizontalAlignment::Left,
    color: COLOR_DATE,
    placeholder: DATE_PLACEHOLDER,
};

pub(crate) const SPEC_TEMP_OUT: LabelSpec = LabelSpec {
    id: UiRegion::TempOut,
    region: to_rect(REGION_TEMP_OUT),
    font: &FONT_LARGE,
    anchor: to_point(ANCHOR_TEMP_OUT),
    alignment: HorizontalAlignment::Right,
    color: COLOR_GOLD,
    placeholder: TEMP_PLACEHOLDER,
};

pub(crate) const SPEC_TEMP_IN: LabelSpec = LabelSpec {
    id: UiRegion::TempIn,
    region: to_rect(REGION_TEMP_IN),
    font: &FONT_SECONDARY,
    anchor: to_point(ANCHOR_TEMP_IN),
    alignment: HorizontalAlignment::Right,
    color: COLOR_ORANGE,
    placeholder: TEMP_PLACEHOLDER,
};

pub(crate) const SPEC_HUMIDITY: LabelSpec = LabelSpec {
    id: UiRegion::Humidity,
    region: to_rect(REGION_HUMIDITY),
    font: &FONT_SECONDARY,
    anchor: to_point(ANCHOR_HUMIDITY),
    alignment: HorizontalAlignment::Left,
    color: COLOR_WHITE,
    placeholder: HUMIDITY_PLACEHOLDER,
};

pub(crate) const SPEC_ILLUMINANCE: LabelSpec = LabelSpec {
    id: UiRegion::Illuminance,
    region: to_rect(REGION_ILLUMINANCE),
    font: &FONT_SECONDARY,
    anchor: to_point(ANCHOR_ILLUMINANCE),
    alignment: HorizontalAlignment::Right,
    color: COLOR_WHITE,
    placeholder: ILLUMINANCE_PLACEHOLDER,
};
