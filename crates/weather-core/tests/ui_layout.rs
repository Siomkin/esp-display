//! Host glyph-bounds rendering tests verifying zero clipping across all UI regions.
//!
//! Uses the exact production 2-tier `u8g2-fonts` `_tf` typefaces (`logisoso38_tf` and
//! `logisoso24_tf`), region dimensions, and baseline anchors from `weather_core::layout`
//! to catch any text overflow or missing glyphs (including U+00B0 `°`) on the host.

use core::convert::Infallible;

use embedded_graphics::pixelcolor::BinaryColor;
use embedded_graphics::prelude::*;
use u8g2_fonts::types::{FontColor, HorizontalAlignment, VerticalPosition};
use u8g2_fonts::{FontRenderer, fonts};
use weather_core::clock::{DATE_PLACEHOLDER, TIME_PLACEHOLDER};
use weather_core::layout::{
    ANCHOR_DATE, ANCHOR_HUMIDITY, ANCHOR_ILLUMINANCE, ANCHOR_TEMP_IN, ANCHOR_TEMP_OUT, ANCHOR_TIME,
    Anchor, REGION_DATE, REGION_HUMIDITY, REGION_ILLUMINANCE, REGION_TEMP_IN, REGION_TEMP_OUT,
    REGION_TIME, RegionRect,
};
use weather_core::sensors::{HUMIDITY_PLACEHOLDER, ILLUMINANCE_PLACEHOLDER, TEMP_PLACEHOLDER};

// Keep these 2-tier font bindings in lockstep with `crates/weather-ui/src/style.rs`
// (`FONT_LARGE` = `u8g2_font_logisoso38_tf`, `FONT_SECONDARY` = `u8g2_font_logisoso24_tf`).
// `weather-core` intentionally has zero runtime font dependencies, so this host test
// mirrors the exact production typefaces to verify zero glyph clipping on the host.
const FONT_LARGE: FontRenderer = FontRenderer::new::<fonts::u8g2_font_logisoso38_tf>();
const FONT_SECONDARY: FontRenderer = FontRenderer::new::<fonts::u8g2_font_logisoso24_tf>();

struct BoundsCheckingTarget {
    width: i32,
    height: i32,
    drawn_pixels: usize,
    clipped_pixels: Vec<(i32, i32)>,
}

impl BoundsCheckingTarget {
    fn new(region: RegionRect) -> Self {
        Self {
            width: region.width as i32,
            height: region.height as i32,
            drawn_pixels: 0,
            clipped_pixels: Vec::new(),
        }
    }
}

impl OriginDimensions for BoundsCheckingTarget {
    fn size(&self) -> Size {
        Size::new(self.width as u32, self.height as u32)
    }
}

impl DrawTarget for BoundsCheckingTarget {
    type Color = BinaryColor;
    type Error = Infallible;

    fn draw_iter<I>(&mut self, pixels: I) -> Result<(), Self::Error>
    where
        I: IntoIterator<Item = Pixel<Self::Color>>,
    {
        for Pixel(point, color) in pixels {
            if color == BinaryColor::On {
                if point.x < 0 || point.y < 0 || point.x >= self.width || point.y >= self.height {
                    self.clipped_pixels.push((point.x, point.y));
                } else {
                    self.drawn_pixels += 1;
                }
            }
        }
        Ok(())
    }
}

fn assert_renders_within_bounds(
    label: &str,
    region: RegionRect,
    anchor: Anchor,
    alignment: HorizontalAlignment,
    font: &FontRenderer,
    samples: &[&str],
) {
    for &text in samples {
        let mut target = BoundsCheckingTarget::new(region);
        font.render_aligned(
            text,
            Point::new(anchor.x, anchor.y),
            VerticalPosition::Baseline,
            alignment,
            FontColor::Transparent(BinaryColor::On),
            &mut target,
        )
        .unwrap_or_else(|err| panic!("{label}: failed rendering {text:?}: {err:?}"));

        assert!(
            target.drawn_pixels > 0,
            "{label}: rendered zero pixels for {text:?}"
        );
        assert!(
            target.clipped_pixels.is_empty(),
            "{label}: clipped {} pixels for {text:?} inside {}x{} (anchor {:?}); first clipped: {:?}",
            target.clipped_pixels.len(),
            region.width,
            region.height,
            anchor,
            target.clipped_pixels.first()
        );
    }
}

#[test]
fn time_region_fits_placeholders_and_worst_case_strings() {
    assert_renders_within_bounds(
        "TIME",
        REGION_TIME,
        ANCHOR_TIME,
        HorizontalAlignment::Left,
        &FONT_LARGE,
        &["12:45", "00:00", "23:59", TIME_PLACEHOLDER],
    );
}

#[test]
fn date_region_fits_placeholders_and_worst_case_strings() {
    assert_renders_within_bounds(
        "DATE",
        REGION_DATE,
        ANCHOR_DATE,
        HorizontalAlignment::Left,
        &FONT_SECONDARY,
        &[
            "MON, 15 JAN",
            "WED, 28 SEP",
            "WED, 28 MAY",
            "WED, 28 AUG",
            "THU, 28 NOV",
            "SAT, 28 DEC",
            DATE_PLACEHOLDER,
        ],
    );
}

#[test]
fn outside_temp_region_fits_placeholders_and_worst_case_strings() {
    assert_renders_within_bounds(
        "TEMP_OUT",
        REGION_TEMP_OUT,
        ANCHOR_TEMP_OUT,
        HorizontalAlignment::Right,
        &FONT_LARGE,
        &["23.5°C", "-25.5°C", "100.0°C", TEMP_PLACEHOLDER],
    );
}

#[test]
fn inside_temp_region_fits_placeholders_and_worst_case_strings() {
    assert_renders_within_bounds(
        "TEMP_IN",
        REGION_TEMP_IN,
        ANCHOR_TEMP_IN,
        HorizontalAlignment::Right,
        &FONT_SECONDARY,
        &["22.1°C", "-25.5°C", "100.0°C", TEMP_PLACEHOLDER],
    );
}

#[test]
fn humidity_region_fits_placeholders_and_worst_case_strings() {
    assert_renders_within_bounds(
        "HUMIDITY",
        REGION_HUMIDITY,
        ANCHOR_HUMIDITY,
        HorizontalAlignment::Left,
        &FONT_SECONDARY,
        &["Hum: 57%", "Hum: 100%", HUMIDITY_PLACEHOLDER],
    );
}

#[test]
fn illuminance_region_fits_placeholders_and_worst_case_strings() {
    assert_renders_within_bounds(
        "ILLUMINANCE",
        REGION_ILLUMINANCE,
        ANCHOR_ILLUMINANCE,
        HorizontalAlignment::Right,
        &FONT_SECONDARY,
        &["1234 lx", "99999 lx", ILLUMINANCE_PLACEHOLDER],
    );
}

#[test]
fn degree_symbol_glyph_is_present_in_both_font_tiers() {
    assert_renders_within_bounds(
        "DEGREE_LARGE",
        REGION_TEMP_OUT,
        ANCHOR_TEMP_OUT,
        HorizontalAlignment::Right,
        &FONT_LARGE,
        &["°"],
    );
    assert_renders_within_bounds(
        "DEGREE_SECONDARY",
        REGION_TEMP_IN,
        ANCHOR_TEMP_IN,
        HorizontalAlignment::Right,
        &FONT_SECONDARY,
        &["°"],
    );
}
