//! Two-strip full-width outside-temperature trend chart renderer.

use embedded_graphics::pixelcolor::Rgb565;
use embedded_graphics::prelude::*;
use embedded_graphics::primitives::{Line, PrimitiveStyle, Rectangle};
use weather_core::layout::{
    REGION_TREND, SCRATCH_PIXELS, TREND_PAD, TREND_STRIP_COUNT, TREND_STRIP_WIDTH,
};
use weather_core::trend::{TrendBuffer, project_point};

use crate::blitter::{RegionBlitter, RegionSurface};
use crate::style::{COLOR_GOLD, COLOR_TREND_EMPTY};

/// Renders and flushes `REGION_TREND` (`300×44`) in two seamless `150×44` horizontal strips.
pub(crate) fn draw_trend<B: RegionBlitter>(
    scratch: &mut [Rgb565; SCRATCH_PIXELS],
    blitter: &mut B,
    trend: &TrendBuffer,
) -> Result<(), B::Error> {
    let strip_size = Size::new(TREND_STRIP_WIDTH, REGION_TREND.height);
    let y_range = trend.y_range();
    let midline_y = (REGION_TREND.height / 2) as i32;

    for strip_idx in 0..TREND_STRIP_COUNT {
        let strip_x_offset = (strip_idx as i32) * (TREND_STRIP_WIDTH as i32);
        let strip_rect = Rectangle::new(
            Point::new(REGION_TREND.x + strip_x_offset, REGION_TREND.y),
            strip_size,
        );
        let mut surface = RegionSurface::new(strip_size, scratch);

        if let Some(range) = y_range {
            let line_style = PrimitiveStyle::with_stroke(COLOR_GOLD, 2);
            let dot_style = PrimitiveStyle::with_fill(COLOR_GOLD);
            let mut prev_point: Option<Point> = None;

            for (idx, sample) in trend.iter().enumerate() {
                let Some(val) = sample else {
                    prev_point = None;
                    continue;
                };

                let (x, y) = project_point(
                    idx,
                    val,
                    range,
                    REGION_TREND.width,
                    REGION_TREND.height,
                    TREND_PAD,
                );
                let cur = Point::new(x - strip_x_offset, y);

                if let Some(prev) = prev_point {
                    let _ = Line::new(prev, cur)
                        .into_styled(line_style)
                        .draw(&mut surface);
                }

                // 4×4 indicator square centered on the sample point (visible from minute 1).
                let dot = Rectangle::new(Point::new(cur.x - 2, cur.y - 2), Size::new(4, 4));
                let _ = dot.into_styled(dot_style).draw(&mut surface);

                prev_point = Some(cur);
            }
        } else {
            // Dashed horizontal midline (4 px dash / 4 px gap) while awaiting samples.
            for local_x in 0..TREND_STRIP_WIDTH as i32 {
                let global_x = strip_x_offset + local_x;
                if (global_x % 8) < 4 {
                    let _ =
                        Pixel(Point::new(local_x, midline_y), COLOR_TREND_EMPTY).draw(&mut surface);
                }
            }
        }

        blitter.flush_rect(&strip_rect, surface.as_slice())?;
    }

    Ok(())
}
