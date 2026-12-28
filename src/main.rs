//! ESP32-C6 weather station display firmware entry point.

#![no_std]
#![no_main]

extern crate alloc;

mod config;
mod display;
mod input;
mod led;
mod net;
mod state;
mod storage;

use embassy_executor::Spawner;
use esp_backtrace as _;
use esp_hal::clock::CpuClock;
use esp_hal::timer::timg::TimerGroup;
use weather_core::backlight::NightWindow;
use weather_core::mqtt::format_client_id;
use weather_core::sensors::SensorState;

use crate::display::backlight::BacklightPwm;
use crate::display::st7789::{DisplayPins, St7789Display};
use crate::state::{RgbToggleSignal, SharedSensors, TrendSaveSignal, UiCommandChannel};

esp_bootloader_esp_idf::esp_app_desc!();

static SENSORS: SharedSensors = SharedSensors::new(SensorState::new());
static UI_COMMANDS: UiCommandChannel = UiCommandChannel::new();
static RGB_TOGGLE: RgbToggleSignal = RgbToggleSignal::new();
static TREND_SAVE: TrendSaveSignal = TrendSaveSignal::new();

#[esp_rtos::main]
async fn main(spawner: Spawner) {
    esp_println::logger::init_logger_from_env();

    let hal_config = esp_hal::Config::default().with_cpu_clock(CpuClock::max());
    let peripherals = esp_hal::init(hal_config);

    esp_alloc::heap_allocator!(size: 72 * 1024);

    let timg0 = TimerGroup::new(peripherals.TIMG0);
    esp_rtos::start(timg0.timer0, peripherals.FROM_CPU_INTR0);

    // 1. Initialize WS2812 RGB LED (GPIO 8) and clear pixel to off.
    let rgb_led = led::rgb::RgbLed::init(peripherals.RMT, peripherals.GPIO8).await;

    // 2. Drive LEDC backlight to duty 0 (off) BEFORE ST7789 `DISPON` so uninitialized GRAM
    //    cannot illuminate during the ~300 ms display init sequence.
    let backlight = BacklightPwm::new(peripherals.LEDC, peripherals.GPIO22);
    let display = St7789Display::new(DisplayPins {
        spi: peripherals.SPI2,
        dma: peripherals.DMA_CH0,
        sclk: peripherals.GPIO7,
        mosi: peripherals.GPIO6,
        miso: peripherals.GPIO5,
        sd_cs: peripherals.GPIO4,
        lcd_cs: peripherals.GPIO14,
        lcd_dc: peripherals.GPIO15,
        lcd_rst: peripherals.GPIO21,
    });

    // 3. Probe wear-leveled 256 KB flash trend partition and flush the initial placeholder frame
    //    completely before enabling boot 5% backlight.
    let (trend_persistence, pending_restore) =
        storage::trend_flash::TrendPersistence::init(peripherals.FLASH);
    let night_window =
        NightWindow::try_new(config::NIGHT_MODE_START_HOUR, config::NIGHT_MODE_END_HOUR)
            .expect("night mode hours validated by build.rs");
    let ui_hw = display::task::render_initial_frame(
        display,
        backlight,
        night_window,
        config::TIMEZONE_OFFSET_HOURS,
        pending_restore,
    );

    // 4. Spawn button, RGB, UI, and flash-storage tasks immediately so controls work before WiFi connects.
    let button = input::button::init(peripherals.GPIO9);
    spawner.spawn(
        input::button::button_task(button, &UI_COMMANDS, &RGB_TOGGLE).expect("spawn button_task"),
    );
    spawner.spawn(led::rgb::rgb_task(rgb_led, &RGB_TOGGLE).expect("spawn rgb_task"));
    spawner.spawn(
        display::task::ui_task(ui_hw, &SENSORS, &UI_COMMANDS, &TREND_SAVE).expect("spawn ui_task"),
    );
    spawner.spawn(
        storage::trend_flash::storage_task(trend_persistence, &TREND_SAVE)
            .expect("spawn storage_task"),
    );

    // 5. Bring up WiFi STA, DHCPv4/TCP/DNS network stack, and MQTT client in the background.
    let wifi = net::wifi::init(peripherals.WIFI);
    let client_id = format_client_id(config::MQTT_CLIENT_ID, wifi.sta_mac)
        .expect("MQTT_CLIENT_ID validated by build.rs");

    log::info!(
        "Weather station ready (client_id='{}', tz={:+}h, night={}..{}, free_heap={} bytes)",
        client_id.as_str(),
        config::TIMEZONE_OFFSET_HOURS,
        config::NIGHT_MODE_START_HOUR,
        config::NIGHT_MODE_END_HOUR,
        esp_alloc::HEAP.free(),
    );

    spawner.spawn(net::wifi::net_task(wifi.runner).expect("spawn net_task"));
    spawner.spawn(net::wifi::wifi_task(wifi.controller, wifi.stack).expect("spawn wifi_task"));
    spawner
        .spawn(net::mqtt::mqtt_task(wifi.stack, wifi.sta_mac, &SENSORS).expect("spawn mqtt_task"));

    core::future::pending::<()>().await;
}
