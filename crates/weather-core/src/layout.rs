//! Canonical 320×172 display geometry, dirty-region rectangles, and text baseline anchors.
//!
//! Kept hardware- and graphics-crate-free so both the embedded ST7789 renderer and host
//! layout / glyph-bounds tests share a single source of truth.

/// Landscape display width in pixels.
pub const DISPLAY_WIDTH: u16 = 320;

/// Landscape display height in pixels.
pub const DISPLAY_HEIGHT: u16 = 172;

/// Maximum offscreen scratch buffer capacity in pixels (16 KB RGB565, <= 20 KB budget).
pub const SCRATCH_PIXELS: usize = 8_192;

/// Trend plot inset padding on all four sides to leave room for half of each 4×4 sample dot.
pub const TREND_PAD: i32 = 2;

/// Axis-aligned rectangle in display pixel coordinates.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct RegionRect {
    /// Left X coordinate in pixels.
    pub x: i32,
    /// Top Y coordinate in pixels.
    pub y: i32,
    /// Width in pixels.
    pub width: u32,
    /// Height in pixels.
    pub height: u32,
}

impl RegionRect {
    /// Creates a new display region rectangle.
    #[must_use]
    pub const fn new(x: i32, y: i32, width: u32, height: u32) -> Self {
        Self {
            x,
            y,
            width,
            height,
        }
    }

    /// Returns the exclusive right edge X coordinate (`x + width`).
    #[must_use]
    pub const fn right(self) -> i32 {
        self.x + self.width as i32
    }

    /// Returns the exclusive bottom edge Y coordinate (`y + height`).
    #[must_use]
    pub const fn bottom(self) -> i32 {
        self.y + self.height as i32
    }

    /// Returns the total pixel count (`width * height`).
    #[must_use]
    pub const fn area(self) -> usize {
        (self.width as usize) * (self.height as usize)
    }

    /// Returns `true` if this region is non-empty and fits completely inside
    /// [`DISPLAY_WIDTH`] × [`DISPLAY_HEIGHT`].
    #[must_use]
    pub const fn fits_in_display(self) -> bool {
        self.width > 0
            && self.height > 0
            && self.x >= 0
            && self.y >= 0
            && self.right() <= DISPLAY_WIDTH as i32
            && self.bottom() <= DISPLAY_HEIGHT as i32
    }

    /// Returns `true` if `self` and `other` share at least one pixel.
    ///
    /// Regions that only touch along an edge do not overlap.
    #[must_use]
    pub const fn overlaps(self, other: Self) -> bool {
        self.x < other.right()
            && other.x < self.right()
            && self.y < other.bottom()
            && other.y < self.bottom()
    }
}

/// Region-local baseline anchor coordinate for text rendering.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Anchor {
    /// Horizontal X offset inside the region.
    pub x: i32,
    /// Vertical baseline Y offset inside the region.
    pub y: i32,
}

impl Anchor {
    /// Creates a new region-local anchor point.
    #[must_use]
    pub const fn new(x: i32, y: i32) -> Self {
        Self { x, y }
    }
}

/// Top-left local time region (`134×46`, 6,164 px).
pub const REGION_TIME: RegionRect = RegionRect::new(10, 8, 134, 46);

/// Top-right outside temperature region (`164×46`, 7,544 px).
pub const REGION_TEMP_OUT: RegionRect = RegionRect::new(146, 8, 164, 46);

/// Upper-left date region (`166×26`, 4,316 px).
pub const REGION_DATE: RegionRect = RegionRect::new(14, 58, 166, 26);

/// Upper-right inside temperature region (`122×30`, 3,660 px).
pub const REGION_TEMP_IN: RegionRect = RegionRect::new(188, 64, 122, 30);

/// Middle-left 2-hour outside temperature trend region (`175×46`, 8,050 px — largest region).
pub const REGION_TREND: RegionRect = RegionRect::new(10, 88, 175, 46);

/// Bottom-left relative humidity region (`136×25`, 3,400 px).
pub const REGION_HUMIDITY: RegionRect = RegionRect::new(10, 143, 136, 25);

/// Bottom-right ambient illuminance region (`160×33`, 5,280 px).
pub const REGION_ILLUMINANCE: RegionRect = RegionRect::new(150, 135, 160, 33);

/// All seven dirty-tracked screen regions in top-to-bottom order.
pub const ALL_REGIONS: [RegionRect; 7] = [
    REGION_TIME,
    REGION_TEMP_OUT,
    REGION_DATE,
    REGION_TEMP_IN,
    REGION_TREND,
    REGION_HUMIDITY,
    REGION_ILLUMINANCE,
];

/// Left-aligned baseline anchor for [`REGION_TIME`].
pub const ANCHOR_TIME: Anchor = Anchor::new(0, 44);

/// Left-aligned baseline anchor for [`REGION_DATE`].
pub const ANCHOR_DATE: Anchor = Anchor::new(0, 20);

/// Right-aligned baseline anchor for [`REGION_TEMP_OUT`].
pub const ANCHOR_TEMP_OUT: Anchor = Anchor::new(REGION_TEMP_OUT.width as i32 - 1, 44);

/// Right-aligned baseline anchor for [`REGION_TEMP_IN`].
pub const ANCHOR_TEMP_IN: Anchor = Anchor::new(REGION_TEMP_IN.width as i32 - 1, 28);

/// Left-aligned baseline anchor for [`REGION_HUMIDITY`].
pub const ANCHOR_HUMIDITY: Anchor = Anchor::new(0, 20);

/// Right-aligned baseline anchor for [`REGION_ILLUMINANCE`].
pub const ANCHOR_ILLUMINANCE: Anchor = Anchor::new(REGION_ILLUMINANCE.width as i32 - 1, 30);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn all_seven_regions_fit_within_display_and_scratch_buffer() {
        assert_eq!(ALL_REGIONS.len(), 7);
        for (i, region) in ALL_REGIONS.iter().enumerate() {
            assert!(
                region.fits_in_display(),
                "region {i} ({region:?}) exceeds {DISPLAY_WIDTH}x{DISPLAY_HEIGHT}"
            );
            assert!(
                region.area() <= SCRATCH_PIXELS,
                "region {i} area {} exceeds SCRATCH_PIXELS ({SCRATCH_PIXELS})",
                region.area()
            );
        }
    }

    #[test]
    fn all_twenty_one_region_pairs_are_strictly_non_overlapping() {
        let mut pair_count = 0;
        for (i, &a) in ALL_REGIONS.iter().enumerate() {
            for (j, &b) in ALL_REGIONS.iter().enumerate().skip(i + 1) {
                pair_count += 1;
                assert!(
                    !a.overlaps(b),
                    "regions {i} ({a:?}) and {j} ({b:?}) overlap"
                );
            }
        }
        assert_eq!(pair_count, 21);
    }

    #[test]
    fn overlap_predicate_handles_touching_and_intersecting_rects() {
        let a = RegionRect::new(10, 10, 20, 20);
        let touching_right = RegionRect::new(30, 10, 20, 20);
        let touching_bottom = RegionRect::new(10, 30, 20, 20);
        let intersecting = RegionRect::new(29, 29, 20, 20);

        assert!(!a.overlaps(touching_right));
        assert!(!a.overlaps(touching_bottom));
        assert!(a.overlaps(intersecting));
        assert!(intersecting.overlaps(a));
    }
}
