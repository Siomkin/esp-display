//! 13-bit 5 kHz LEDC PWM backlight driver on GPIO 22.

use esp_hal::gpio::DriveMode;
use esp_hal::ledc::channel::{self, Channel, ChannelHW, ChannelIFace};
use esp_hal::ledc::timer::{self, Timer, TimerIFace};
use esp_hal::ledc::{LSGlobalClkSource, Ledc, LowSpeed};
use esp_hal::peripherals::{GPIO22, LEDC};
use esp_hal::time::Rate;
use static_cell::StaticCell;
use weather_core::backlight::{PWM_MAX_DUTY, percent_to_duty};

/// Requested LEDC timer frequency in Hz.
///
/// In `esp-hal` 1.2.3 on ESP32-C6, `set_global_slow_clock(APBClk)` selects the 80 MHz
/// `PLL_F80M` hardware source while `ls_freq_hw()` reports the 40 MHz APB clock, rejecting
/// 5 kHz at 13-bit resolution (`divisor = 250 < 256`). Requesting 2.5 kHz yields divisor
/// `500` (`1.953125`), which outputs an actual 5.0 kHz 13-bit PWM on the 80 MHz source
/// (and remains flicker-free at 2.5 kHz if a future `esp-hal` fixes `ls_freq_hw`).
const BACKLIGHT_PWM_TIMER_HZ: u32 = 2_500;

static BACKLIGHT_TIMER: StaticCell<Timer<'static, LowSpeed>> = StaticCell::new();

/// Hardware PWM driver for the LCD backlight (GPIO 22, 13-bit LEDC at 5 kHz).
pub struct BacklightPwm {
    channel: Channel<'static, LowSpeed>,
    _ledc: Ledc<'static>,
}

impl BacklightPwm {
    /// Initializes LEDC timer 0 (13-bit, 5 kHz) and channel 0 on GPIO 22 at duty `0` (off).
    ///
    /// Keeping the backlight off at init prevents displaying uninitialized ST7789 GRAM
    /// before the first UI frame has been flushed.
    ///
    /// # Panics
    ///
    /// Panics if LEDC timer or channel configuration fails.
    pub fn new(ledc: LEDC<'static>, pin: GPIO22<'static>) -> Self {
        let mut ledc = Ledc::new(ledc);
        ledc.set_global_slow_clock(LSGlobalClkSource::APBClk);

        let mut lstimer0 = ledc.timer::<LowSpeed>(timer::Number::Timer0);
        lstimer0
            .configure(timer::config::Config {
                duty: timer::config::Duty::Duty13Bit,
                clock_source: timer::LSClockSource::APBClk,
                frequency: Rate::from_hz(BACKLIGHT_PWM_TIMER_HZ),
            })
            .expect("LEDC 13-bit timer config is valid");

        let timer_ref: &'static Timer<'static, LowSpeed> = BACKLIGHT_TIMER.init(lstimer0);

        let mut channel = ledc.channel::<LowSpeed>(channel::Number::Channel0, pin);
        channel
            .configure(channel::config::Config {
                timer: timer_ref,
                duty_pct: 0,
                drive_mode: DriveMode::PushPull,
            })
            .expect("LEDC channel 0 config on GPIO 22 is valid");
        channel.set_duty_hw(0);

        log::info!("Backlight PWM initialized on GPIO 22 (13-bit 5 kHz, off)");

        Self {
            channel,
            _ledc: ledc,
        }
    }

    /// Sets the backlight brightness using exact 13-bit integer duty scaling
    /// (`0% -> 0`, `1% -> 81/8191`, `5% -> 409/8191`, `100% -> 8191/8191`).
    pub fn set_percent(&mut self, percent: u8) {
        let duty = percent_to_duty(percent);
        self.set_duty_raw(duty);
    }

    /// Sets a raw 13-bit hardware duty value (clamped to `0..=8191`).
    pub fn set_duty_raw(&mut self, duty: u16) {
        let clamped = duty.min(PWM_MAX_DUTY);
        self.channel.set_duty_hw(u32::from(clamped));
    }
}
