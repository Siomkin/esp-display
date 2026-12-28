//! Fallible display blitter trait, region identifiers, outcomes, and offscreen RGB565 surface.

use core::convert::Infallible;
use core::fmt::{self, Debug};

use embedded_graphics::pixelcolor::Rgb565;
use embedded_graphics::prelude::*;
use embedded_graphics::primitives::Rectangle;
use weather_core::layout::SCRATCH_PIXELS;

use crate::style::COLOR_BG;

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

/// Summary of one [`crate::WeatherUi::update`] pass across all seven dirty-tracked regions.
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

/// Offscreen rectangular RGB565 surface backed by the reusable scratch slice.
pub(crate) struct RegionSurface<'a> {
    width: usize,
    height: usize,
    pixels: &'a mut [Rgb565],
}

impl<'a> RegionSurface<'a> {
    pub(crate) fn new(size: Size, storage: &'a mut [Rgb565; SCRATCH_PIXELS]) -> Self {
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

    pub(crate) fn as_slice(&self) -> &[Rgb565] {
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
