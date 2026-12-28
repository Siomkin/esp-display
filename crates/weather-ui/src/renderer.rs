//! Dirty-region transactional UI renderer caching the last flushed text and trend state.

use embedded_graphics::pixelcolor::Rgb565;
use u8g2_fonts::types::{FontColor, VerticalPosition};
use weather_core::FixedStr;
use weather_core::clock::{ClockSnapshot, DATE_PLACEHOLDER, TIME_PLACEHOLDER};
use weather_core::layout::SCRATCH_PIXELS;
use weather_core::sensors::{
    SensorSnapshot, format_humidity, format_illuminance, format_temperature,
};
use weather_core::trend::TrendBuffer;

use crate::blitter::{FlushFailure, RegionBlitter, RegionSurface, UiRegion, UpdateOutcome};
use crate::style::{
    COLOR_BG, LabelSpec, SPEC_DATE, SPEC_HUMIDITY, SPEC_ILLUMINANCE, SPEC_TEMP_IN, SPEC_TEMP_OUT,
    SPEC_TIME, optical_anchor,
};
use crate::trend_chart::draw_trend;

/// Dirty-region renderer caching the last successfully flushed label strings and trend revision.
pub struct WeatherUi<'a> {
    scratch: &'a mut [Rgb565; SCRATCH_PIXELS],
    last_time: FixedStr<8>,
    last_date: FixedStr<16>,
    last_temp_out: FixedStr<24>,
    last_temp_in: FixedStr<24>,
    last_humidity: FixedStr<24>,
    last_illuminance: FixedStr<24>,
    last_trend_rev: Option<u64>,
}

impl<'a> WeatherUi<'a> {
    /// Creates a new dirty-region UI renderer backed by the caller-provided 16 KB scratch buffer.
    #[must_use]
    pub fn new(scratch: &'a mut [Rgb565; SCRATCH_PIXELS]) -> Self {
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
    /// Resets the dirty cache immediately after `clear_screen` succeeds so retry attempts
    /// always redraw every region cleanly.
    ///
    /// # Errors
    ///
    /// Returns [`FlushFailure`] if clearing the screen or flushing any initial region fails.
    pub fn render_initial<B: RegionBlitter>(
        &mut self,
        blitter: &mut B,
        trend: &TrendBuffer,
    ) -> Result<(), FlushFailure<B::Error>> {
        blitter
            .clear_screen(COLOR_BG)
            .map_err(|error| FlushFailure {
                region: None,
                error,
            })?;
        self.invalidate_cache();

        let initial_clock = ClockSnapshot {
            time_text: FixedStr::try_from_str(TIME_PLACEHOLDER)
                .expect("TIME_PLACEHOLDER fits in FixedStr<8>"),
            date_text: FixedStr::try_from_str(DATE_PLACEHOLDER)
                .expect("DATE_PLACEHOLDER fits in FixedStr<16>"),
            local_hour: None,
            utc_minute: None,
        };
        let empty_sensors = SensorSnapshot {
            temp_outside: None,
            temp_inside: None,
            humidity: None,
            illuminance: None,
            system_time: None,
            system_date: None,
        };

        self.update(blitter, &initial_clock, &empty_sensors, trend)
            .into_result()
            .map(|_| ())
    }

    /// Updates only the screen regions whose text or trend revision changed since the last
    /// successful flush.
    ///
    /// Each region's cache entry is updated transactionally — only after its `flush_rect`
    /// call(s) succeed (both horizontal strips for `REGION_TREND`) — so transient bus errors
    /// automatically retry on the next tick without leaving stale pixels behind.
    #[must_use]
    pub fn update<B: RegionBlitter>(
        &mut self,
        blitter: &mut B,
        clock: &ClockSnapshot,
        sensors: &SensorSnapshot,
        trend: &TrendBuffer,
    ) -> UpdateOutcome<B::Error> {
        let mut flushed_regions = 0;
        let mut failed_count = 0;
        let mut first_failure: Option<FlushFailure<B::Error>> = None;

        update_label(
            self.scratch,
            blitter,
            &SPEC_TIME,
            &mut self.last_time,
            &clock.time_text,
            &mut flushed_regions,
            &mut failed_count,
            &mut first_failure,
        );
        update_label(
            self.scratch,
            blitter,
            &SPEC_DATE,
            &mut self.last_date,
            &clock.date_text,
            &mut flushed_regions,
            &mut failed_count,
            &mut first_failure,
        );

        let temp_out = format_temperature(sensors.temp_outside);
        update_label(
            self.scratch,
            blitter,
            &SPEC_TEMP_OUT,
            &mut self.last_temp_out,
            &temp_out,
            &mut flushed_regions,
            &mut failed_count,
            &mut first_failure,
        );

        let temp_in = format_temperature(sensors.temp_inside);
        update_label(
            self.scratch,
            blitter,
            &SPEC_TEMP_IN,
            &mut self.last_temp_in,
            &temp_in,
            &mut flushed_regions,
            &mut failed_count,
            &mut first_failure,
        );

        let humidity = format_humidity(sensors.humidity);
        update_label(
            self.scratch,
            blitter,
            &SPEC_HUMIDITY,
            &mut self.last_humidity,
            &humidity,
            &mut flushed_regions,
            &mut failed_count,
            &mut first_failure,
        );

        let illuminance = format_illuminance(sensors.illuminance);
        update_label(
            self.scratch,
            blitter,
            &SPEC_ILLUMINANCE,
            &mut self.last_illuminance,
            &illuminance,
            &mut flushed_regions,
            &mut failed_count,
            &mut first_failure,
        );

        let rev = trend.revision();
        if self.last_trend_rev != Some(rev) {
            match draw_trend(self.scratch, blitter, trend) {
                Ok(()) => {
                    self.last_trend_rev = Some(rev);
                    flushed_regions += 1;
                }
                Err(error) => {
                    failed_count += 1;
                    if first_failure.is_none() {
                        first_failure = Some(FlushFailure {
                            region: Some(UiRegion::Trend),
                            error,
                        });
                    }
                }
            }
        }

        UpdateOutcome {
            flushed_regions,
            failed_count,
            first_failure,
        }
    }

    fn invalidate_cache(&mut self) {
        self.last_time.clear();
        self.last_date.clear();
        self.last_temp_out.clear();
        self.last_temp_in.clear();
        self.last_humidity.clear();
        self.last_illuminance.clear();
        self.last_trend_rev = None;
    }
}

#[expect(
    clippy::too_many_arguments,
    reason = "private DRY helper updating one dirty-tracked label region in place"
)]
fn update_label<B: RegionBlitter, const N: usize>(
    scratch: &mut [Rgb565; SCRATCH_PIXELS],
    blitter: &mut B,
    spec: &LabelSpec,
    cached: &mut FixedStr<N>,
    next: &FixedStr<N>,
    flushed_regions: &mut usize,
    failed_count: &mut usize,
    first_failure: &mut Option<FlushFailure<B::Error>>,
) {
    if cached == next {
        return;
    }
    // Guard against silently clipping leading minus signs or digits if an unexpected string
    // exceeds the label box width: render the region's clean placeholder instead.
    let render_text = match spec.font.get_rendered_dimensions_aligned(
        next.as_str(),
        spec.anchor,
        VerticalPosition::Baseline,
        spec.alignment,
    ) {
        Ok(Some(bbox)) if bbox.size.width > spec.region.size.width => spec.placeholder,
        _ => next.as_str(),
    };

    let mut surface = RegionSurface::new(spec.region.size, scratch);
    let anchor = optical_anchor(
        spec.font,
        render_text,
        spec.anchor,
        spec.alignment,
        spec.region.size.width,
    );
    let _ = spec.font.render_aligned(
        render_text,
        anchor,
        VerticalPosition::Baseline,
        spec.alignment,
        FontColor::Transparent(spec.color),
        &mut surface,
    );
    match blitter.flush_rect(&spec.region, surface.as_slice()) {
        Ok(()) => {
            *cached = next.clone();
            *flushed_regions += 1;
        }
        Err(error) => {
            *failed_count += 1;
            if first_failure.is_none() {
                *first_failure = Some(FlushFailure {
                    region: Some(spec.id),
                    error,
                });
            }
        }
    }
}
