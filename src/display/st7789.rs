//! Waveshare ESP32-C6-LCD-1.47 ST7789 display driver over SPI2 DMA.

use core::convert::Infallible;
use core::error::Error;
use core::fmt;

use embedded_graphics::pixelcolor::Rgb565;
use embedded_graphics::prelude::*;
use embedded_graphics::primitives::Rectangle;
use embedded_hal_bus::spi::{DeviceError, ExclusiveDevice};
use esp_hal::Blocking;
use esp_hal::delay::Delay;
use esp_hal::gpio::{Level, Output, OutputConfig};
use esp_hal::peripherals::{DMA_CH0, GPIO4, GPIO5, GPIO6, GPIO7, GPIO14, GPIO15, GPIO21, SPI2};
use esp_hal::spi::Mode;
use esp_hal::spi::master::{Config as SpiConfig, Spi, SpiDma};
use esp_hal::time::Rate;
use esp_hal::{dma_rx_buffer, dma_tx_buffer};
use mipidsi::interface::{Interface, SpiError, SpiInterface};
use mipidsi::models::ST7789;
use mipidsi::options::{ColorInversion, ColorOrder, Orientation, Rotation};
use mipidsi::{Builder, Display};
use static_cell::StaticCell;

pub use weather_core::layout::{DISPLAY_HEIGHT, DISPLAY_WIDTH};

/// Native ST7789 panel width inside the 240-column GRAM.
const NATIVE_WIDTH: u16 = 172;

/// Native ST7789 panel height inside the 320-row GRAM.
const NATIVE_HEIGHT: u16 = 320;

/// Horizontal GRAM offset `(240 - 172) / 2 = 34` pixels in portrait coordinates
/// (becomes vertical Y offset 34 once landscape XY swap is active).
const NATIVE_OFFSET_X: u16 = 34;

/// SPI2 pixel clock frequency (40 MHz, matching `ST7789.h`).
const LCD_SPI_FREQ_MHZ: u32 = 40;

/// Staging buffer for `mipidsi::interface::SpiInterface` bulk pixel writes.
const SPI_IFACE_BUF_LEN: usize = 4096;

static SPI_IFACE_BUF: StaticCell<[u8; SPI_IFACE_BUF_LEN]> = StaticCell::new();

/// Board-specific Waveshare ST7789 vendor registers (`ST7789.c`).
///
/// Note: `0xB0` (RAMCTRL little-endian override from LVGL) is intentionally omitted
/// because `mipidsi` transmits `Rgb565` in standard big-endian byte order.
const WAVESHARE_VENDOR_CMDS: &[(u8, &[u8])] = &[
    (0xB2, &[0x0C, 0x0C, 0x00, 0x33, 0x33]), // Porch setting
    (0xB7, &[0x75]),                         // Gate control: Vgh=13.65V, Vgl=-10.43V
    (0xBB, &[0x1A]),                         // VCOM=1.175V
    (0xC0, &[0x80]),                         // LCM control (flips XMX & XBGR vs reset default)
    (0xC2, &[0x01, 0xFF]),                   // VDV and VRH command enable
    (0xC3, &[0x13]),                         // VRH set
    (0xC4, &[0x20]),                         // VDV set
    (0xC6, &[0x0F]),                         // Frame rate 60 Hz
    (0xD0, &[0xA4, 0xA1]),                   // Power control 1: AVDD=6.8V, AVCL=-4.8V, VDDS=2.3V
    (
        0xE0,
        &[
            0xD0, 0x0D, 0x14, 0x0D, 0x0D, 0x09, 0x38, 0x44, 0x4E, 0x3A, 0x17, 0x18, 0x2F, 0x30,
        ],
    ), // Positive gamma
    (
        0xE1,
        &[
            0xD0, 0x09, 0x0F, 0x08, 0x07, 0x14, 0x37, 0x44, 0x4D, 0x38, 0x15, 0x16, 0x2C, 0x2E,
        ],
    ), // Negative gamma
];

/// Hardware peripherals required to initialize the shared SPI2 bus and ST7789 panel.
pub struct DisplayPins {
    /// SPI2 peripheral.
    pub spi: SPI2<'static>,
    /// GDMA channel for SPI2 transfers.
    pub dma: DMA_CH0<'static>,
    /// Shared SPI2 clock (GPIO 7).
    pub sclk: GPIO7<'static>,
    /// Shared SPI2 MOSI (GPIO 6).
    pub mosi: GPIO6<'static>,
    /// Shared SPI2 MISO (GPIO 5).
    pub miso: GPIO5<'static>,
    /// Unmounted SD card chip-select (GPIO 4), held high so SD cards ignore LCD traffic.
    pub sd_cs: GPIO4<'static>,
    /// ST7789 chip-select (GPIO 14).
    pub lcd_cs: GPIO14<'static>,
    /// ST7789 data/command select (GPIO 15).
    pub lcd_dc: GPIO15<'static>,
    /// ST7789 hardware reset (GPIO 21).
    pub lcd_rst: GPIO21<'static>,
}

type InnerSpiDevice = ExclusiveDevice<SpiDma<'static, Blocking>, Output<'static>, Delay>;
type InnerDisplay =
    Display<SpiInterface<'static, InnerSpiDevice, Output<'static>>, ST7789, Output<'static>>;
type RawDisplayError = SpiError<DeviceError<esp_hal::spi::Error, Infallible>, Infallible>;

/// Error returned when an ST7789 SPI display transfer fails.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DisplayError {
    /// Underlying SPI2 DMA bus error during command or pixel transfer.
    Spi(esp_hal::spi::Error),
    /// Chip-select or data/command control-pin signaling error.
    ControlPin,
}

impl fmt::Display for DisplayError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Spi(err) => write!(f, "ST7789 SPI transfer failed: {err:?}"),
            Self::ControlPin => f.write_str("ST7789 control pin signaling failed"),
        }
    }
}

impl Error for DisplayError {}

impl From<RawDisplayError> for DisplayError {
    fn from(err: RawDisplayError) -> Self {
        match err {
            SpiError::Spi(DeviceError::Spi(spi_err)) => Self::Spi(spi_err),
            SpiError::Spi(DeviceError::Cs(_)) | SpiError::Dc(_) => Self::ControlPin,
        }
    }
}

/// Initialized 320×172 landscape ST7789 display owning the SPI2 DMA bus and SD CS guard pin.
pub struct St7789Display {
    display: InnerDisplay,
    // Kept alive so GPIO 4 stays driven high for the lifetime of the firmware.
    _sd_cs: Output<'static>,
}

impl St7789Display {
    /// Initializes SPI2 DMA, holds SD CS (GPIO 4) high, and configures the ST7789 panel
    /// in 320×172 landscape mode.
    ///
    /// Does not turn on the backlight; callers should flush the initial frame before
    /// enabling PWM brightness.
    ///
    /// # Panics
    ///
    /// Panics if SPI2/DMA configuration or ST7789 initialization commands fail.
    pub fn new(pins: DisplayPins) -> Self {
        let sd_cs = Output::new(pins.sd_cs, Level::High, OutputConfig::default());
        let lcd_cs = Output::new(pins.lcd_cs, Level::High, OutputConfig::default());
        let lcd_dc = Output::new(pins.lcd_dc, Level::Low, OutputConfig::default());
        let lcd_rst = Output::new(pins.lcd_rst, Level::High, OutputConfig::default());

        let dma_rx_buf = dma_rx_buffer!(64).expect("valid SPI2 DMA RX buffer");
        let dma_tx_buf = dma_tx_buffer!(4096).expect("valid SPI2 DMA TX buffer");

        let spi_dma = Spi::new(
            pins.spi,
            SpiConfig::default()
                .with_frequency(Rate::from_mhz(LCD_SPI_FREQ_MHZ))
                .with_mode(Mode::_0),
        )
        .expect("SPI2 config at 40 MHz is valid")
        .with_sck(pins.sclk)
        .with_mosi(pins.mosi)
        .with_miso(pins.miso)
        .with_dma(pins.dma)
        .with_buffers(dma_rx_buf, dma_tx_buf);

        let spi_dev = ExclusiveDevice::new(spi_dma, lcd_cs, Delay::new())
            .expect("setting LCD CS high is infallible");
        let iface_buf = SPI_IFACE_BUF.init([0u8; SPI_IFACE_BUF_LEN]);
        let di = SpiInterface::new(spi_dev, lcd_dc, iface_buf);

        // Waveshare 0xC0 = 0x80 flips XMX vs ST7789 reset default; setting MV=1, MY=1, MX=1
        // (Rotation::Deg270 + flip_vertical) produces MADCTL 0xE8 matching ST7789.c + LVGL_Driver.c.
        let orientation = Orientation::new().rotate(Rotation::Deg270).flip_vertical();

        let mut delay = Delay::new();
        let mut display = Builder::new(ST7789, di)
            .reset_pin(lcd_rst)
            .display_size(NATIVE_WIDTH, NATIVE_HEIGHT)
            .display_offset(NATIVE_OFFSET_X, 0)
            .orientation(orientation)
            .color_order(ColorOrder::Bgr)
            .invert_colors(ColorInversion::Inverted)
            .init(&mut delay)
            .expect("ST7789 initialization failed");

        {
            // SAFETY: These Waveshare ST7789 vendor registers configure porch, gate/power
            // voltages, VCOM, frame rate, LCM polarity, and gamma curves without altering
            // mipidsi's tracked pixel format, address window, or sleep state. Orientation
            // (MADCTL) is re-applied immediately afterward.
            let raw_di = unsafe { display.dcs() };
            for &(cmd, args) in WAVESHARE_VENDOR_CMDS {
                raw_di
                    .send_command(cmd, args)
                    .expect("Waveshare ST7789 vendor register write failed");
            }
        }
        display
            .set_orientation(orientation)
            .expect("re-applying ST7789 orientation failed");

        log::info!(
            "ST7789 initialized ({}x{} landscape, 40 MHz SPI2 DMA)",
            DISPLAY_WIDTH,
            DISPLAY_HEIGHT
        );

        Self {
            display,
            _sd_cs: sd_cs,
        }
    }

    /// Fills the entire 320×172 screen with a solid color.
    ///
    /// # Errors
    ///
    /// Returns [`DisplayError`] if the SPI2 DMA transfer to the ST7789 fails.
    pub fn clear_screen(&mut self, color: Rgb565) -> Result<(), DisplayError> {
        self.display.clear(color).map_err(DisplayError::from)
    }

    /// Flushes a contiguous row-major RGB565 slice into the given screen rectangle.
    ///
    /// # Errors
    ///
    /// Returns [`DisplayError`] if the SPI2 DMA transfer to the ST7789 fails.
    pub fn flush_rect(&mut self, area: &Rectangle, pixels: &[Rgb565]) -> Result<(), DisplayError> {
        self.display
            .fill_contiguous(area, pixels.iter().copied())
            .map_err(DisplayError::from)
    }
}

impl OriginDimensions for St7789Display {
    fn size(&self) -> Size {
        Size::new(u32::from(DISPLAY_WIDTH), u32::from(DISPLAY_HEIGHT))
    }
}

impl DrawTarget for St7789Display {
    type Color = Rgb565;
    type Error = DisplayError;

    fn draw_iter<I>(&mut self, pixels: I) -> Result<(), Self::Error>
    where
        I: IntoIterator<Item = Pixel<Self::Color>>,
    {
        self.display.draw_iter(pixels).map_err(DisplayError::from)
    }

    fn fill_contiguous<I>(&mut self, area: &Rectangle, colors: I) -> Result<(), Self::Error>
    where
        I: IntoIterator<Item = Self::Color>,
    {
        self.display
            .fill_contiguous(area, colors)
            .map_err(DisplayError::from)
    }

    fn fill_solid(&mut self, area: &Rectangle, color: Self::Color) -> Result<(), Self::Error> {
        self.display
            .fill_solid(area, color)
            .map_err(DisplayError::from)
    }

    fn clear(&mut self, color: Self::Color) -> Result<(), Self::Error> {
        self.clear_screen(color)
    }
}
