//! Firmware adapter connecting [`weather_ui::WeatherUi`] to the ST7789 SPI2 DMA driver
//! and static 16 KB offscreen RGB565 scratch buffer.

use embedded_graphics::pixelcolor::Rgb565;
use embedded_graphics::primitives::Rectangle;
use static_cell::StaticCell;
use weather_core::layout::SCRATCH_PIXELS;
pub use weather_ui::{COLOR_BG, RegionBlitter, WeatherUi};

use crate::display::st7789::{DisplayError, St7789Display};

static SCRATCH_STORAGE: StaticCell<[Rgb565; SCRATCH_PIXELS]> = StaticCell::new();

impl RegionBlitter for St7789Display {
    type Error = DisplayError;

    fn clear_screen(&mut self, color: Rgb565) -> Result<(), Self::Error> {
        St7789Display::clear_screen(self, color)
    }

    fn flush_rect(&mut self, rect: &Rectangle, pixels: &[Rgb565]) -> Result<(), Self::Error> {
        St7789Display::flush_rect(self, rect, pixels)
    }
}

/// Initializes the single-owner [`WeatherUi`] backed by the static 16 KB scratch buffer.
///
/// # Panics
///
/// Panics if called more than once (the static scratch buffer is single-owner).
pub fn init_weather_ui() -> WeatherUi<'static> {
    let scratch = SCRATCH_STORAGE.init([COLOR_BG; SCRATCH_PIXELS]);
    WeatherUi::new(scratch)
}
