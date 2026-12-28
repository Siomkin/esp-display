//! GPIO 8 WS2812 RGB LED driver via RMT and rainbow animation task.

use embassy_futures::select::{Either, select};
use embassy_time::Timer;
use esp_hal::Async;
use esp_hal::peripherals::{GPIO8, RMT};
use esp_hal::rmt::Rmt;
use esp_hal::time::Rate;
use esp_hal_smartled::{RmtSmartLeds, WS2812B_TIMING, buffer_size, color_order};
use smart_leds::{RGB8, SmartLedsWriteAsync};

use crate::state::RgbToggleSignal;

/// RMT base frequency in MHz (10 MHz = 100 ns tick, matching `RGB.c`).
const RMT_FREQ_MHZ: u32 = 10;

/// Number of steps in one full R→G→B→R rainbow cycle (64 per segment).
const RAINBOW_STEPS: u8 = 192;

/// Frame interval in milliseconds while the rainbow animation is active.
const FRAME_INTERVAL_MS: u64 = 20;

const LED_OFF: RGB8 = RGB8::new(0, 0, 0);

type InnerLed = RmtSmartLeds<'static, { buffer_size::<RGB8>(1) }, Async, RGB8, color_order::Grb>;

/// Onboard WS2812 RGB LED on GPIO 8 driven asynchronously by RMT channel 0.
pub struct RgbLed {
    driver: InnerLed,
}

impl RgbLed {
    /// Initializes RMT channel 0 on GPIO 8 and clears the LED to off `(0, 0, 0)`.
    ///
    /// # Panics
    ///
    /// Panics if RMT 10 MHz or channel 0 initialization fails.
    pub async fn init(rmt: RMT<'static>, pin: GPIO8<'static>) -> Self {
        let freq = Rate::from_mhz(RMT_FREQ_MHZ);
        let rmt = Rmt::new(rmt, freq)
            .expect("RMT 10 MHz clock config is valid on ESP32-C6")
            .into_async();
        let actual_freq = rmt.frequency();
        let driver = RmtSmartLeds::new(WS2812B_TIMING, rmt.channel0, pin, actual_freq)
            .expect("RMT channel 0 WS2812 config on GPIO 8 is valid");

        let mut led = Self { driver };
        led.write_color(LED_OFF).await;
        log::info!("RGB LED initialized on GPIO 8 (RMT 10 MHz, off)");
        led
    }

    async fn write_color(&mut self, color: RGB8) {
        if let Err(err) = self.driver.write([color]).await {
            log::warn!("WS2812 RMT transmit failed: {:?}", err);
        }
    }
}

/// Computes the RGB color for rainbow step `0..192` (R→G→B→R, matching `RGB.c`).
const fn rainbow_color(step: u8) -> RGB8 {
    let k = step % 64;
    let a = (64 - k) * 3;
    let b = (k + 1) * 3;
    match step / 64 {
        0 => RGB8::new(a, b, 0),
        1 => RGB8::new(0, a, b),
        _ => RGB8::new(b, 0, a),
    }
}

/// Embassy task driving the WS2812 RGB LED on GPIO 8.
///
/// Sleeps at 0% CPU on `toggle_signal` while disabled. When enabled, runs the 192-step
/// 20 ms rainbow loop and reacts immediately to a disable signal.
#[embassy_executor::task]
pub async fn rgb_task(mut led: RgbLed, toggle_signal: &'static RgbToggleSignal) {
    let mut enabled = false;
    let mut step: u8 = 0;

    loop {
        if !enabled {
            led.write_color(LED_OFF).await;
            toggle_signal.wait().await;
            enabled = true;
            log::info!("RGB LED enabled");
            continue;
        }

        led.write_color(rainbow_color(step)).await;
        step = (step + 1) % RAINBOW_STEPS;

        if let Either::Second(()) =
            select(Timer::after_millis(FRAME_INTERVAL_MS), toggle_signal.wait()).await
        {
            enabled = false;
            log::info!("RGB LED disabled");
        }
    }
}
