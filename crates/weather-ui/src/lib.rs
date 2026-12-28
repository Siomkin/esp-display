//! Hardware-independent dirty-region offscreen RGB565 renderer for the 320×172
//! weather station layout.
//!
//! Shares production 2-tier `u8g2-fonts` typefaces, optical edge alignment, transactional
//! dirty-region caching, and 2-strip trend rendering between the ESP32-C6 firmware and
//! host verification tests.

#![cfg_attr(not(test), no_std)]

mod blitter;
mod renderer;
mod style;
mod trend_chart;

pub use blitter::{FlushFailure, RegionBlitter, UiRegion, UpdateOutcome};
pub use renderer::WeatherUi;
pub use style::{
    COLOR_BG, COLOR_DATE, COLOR_GOLD, COLOR_ORANGE, COLOR_TREND_EMPTY, COLOR_WHITE, FONT_LARGE,
    FONT_SECONDARY, optical_anchor, rgb888,
};
