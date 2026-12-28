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

/// Horizontal strip width in pixels used to flush the full-width trend chart within
/// [`SCRATCH_PIXELS`].
pub const TREND_STRIP_WIDTH: u32 = 150;

/// Number of horizontal strips composing [`REGION_TREND`] (`2 × 150 = 300 px`).
pub const TREND_STRIP_COUNT: usize = 2;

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

    /// Returns the exclusive right edge X coordinate (`x + width`, saturating at `i32::MAX`).
    #[must_use]
    pub const fn right(self) -> i32 {
        let sum = (self.x as i64) + (self.width as i64);
        if sum > i32::MAX as i64 {
            i32::MAX
        } else {
            sum as i32
        }
    }

    /// Returns the exclusive bottom edge Y coordinate (`y + height`, saturating at `i32::MAX`).
    #[must_use]
    pub const fn bottom(self) -> i32 {
        let sum = (self.y as i64) + (self.height as i64);
        if sum > i32::MAX as i64 {
            i32::MAX
        } else {
            sum as i32
        }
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
        let right = (self.x as i64) + (self.width as i64);
        let bottom = (self.y as i64) + (self.height as i64);
        self.width > 0
            && self.height > 0
            && self.x >= 0
            && self.y >= 0
            && right <= DISPLAY_WIDTH as i64
            && bottom <= DISPLAY_HEIGHT as i64
    }

    /// Returns `true` if `self` and `other` share at least one pixel.
    ///
    /// Regions that only touch along an edge do not overlap.
    #[must_use]
    pub const fn overlaps(self, other: Self) -> bool {
        let self_x = self.x as i64;
        let self_y = self.y as i64;
        let other_x = other.x as i64;
        let other_y = other.y as i64;
        self_x < other_x + (other.width as i64)
            && other_x < self_x + (self.width as i64)
            && self_y < other_y + (other.height as i64)
            && other_y < self_y + (self.height as i64)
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

/// Row 1 left: local time region (`134×46`, 6,164 px, shared baseline `y = 50`).
pub const REGION_TIME: RegionRect = RegionRect::new(10, 6, 134, 46);

/// Row 1 right: outside temperature region (`164×46`, 7,544 px, shared baseline `y = 50`).
pub const REGION_TEMP_OUT: RegionRect = RegionRect::new(146, 6, 164, 46);

/// Row 2 left: date region (`182×30`, 5,460 px, shared baseline `y = 84`).
pub const REGION_DATE: RegionRect = RegionRect::new(10, 56, 182, 30);

/// Row 2 right: inside temperature region (`114×30`, 3,420 px, shared baseline `y = 84`).
pub const REGION_TEMP_IN: RegionRect = RegionRect::new(196, 56, 114, 30);

/// Row 3 full-width: 2-hour outside temperature trend (`300×44`, flushed as 2 × `150×44` strips).
pub const REGION_TREND: RegionRect = RegionRect::new(10, 90, 300, 44);

/// Row 4 left: relative humidity region (`156×30`, 4,680 px, shared baseline `y = 166`).
pub const REGION_HUMIDITY: RegionRect = RegionRect::new(10, 138, 156, 30);

/// Row 4 right: ambient illuminance region (`140×30`, 4,200 px, shared baseline `y = 166`).
pub const REGION_ILLUMINANCE: RegionRect = RegionRect::new(170, 138, 140, 30);

/// All six single-flush text label regions.
pub const TEXT_REGIONS: [RegionRect; 6] = [
    REGION_TIME,
    REGION_TEMP_OUT,
    REGION_DATE,
    REGION_TEMP_IN,
    REGION_HUMIDITY,
    REGION_ILLUMINANCE,
];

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

/// Left-aligned baseline anchor for [`REGION_TIME`] (screen baseline `y = 50`).
pub const ANCHOR_TIME: Anchor = Anchor::new(0, 44);

/// Left-aligned baseline anchor for [`REGION_DATE`] (screen baseline `y = 84`).
pub const ANCHOR_DATE: Anchor = Anchor::new(0, 28);

/// Right-aligned baseline anchor for [`REGION_TEMP_OUT`] (screen baseline `y = 50`).
pub const ANCHOR_TEMP_OUT: Anchor = Anchor::new(REGION_TEMP_OUT.width as i32 - 1, 44);

/// Right-aligned baseline anchor for [`REGION_TEMP_IN`] (screen baseline `y = 84`).
pub const ANCHOR_TEMP_IN: Anchor = Anchor::new(REGION_TEMP_IN.width as i32 - 1, 28);

/// Left-aligned baseline anchor for [`REGION_HUMIDITY`] (screen baseline `y = 166`).
pub const ANCHOR_HUMIDITY: Anchor = Anchor::new(0, 28);

/// Right-aligned baseline anchor for [`REGION_ILLUMINANCE`] (screen baseline `y = 166`).
pub const ANCHOR_ILLUMINANCE: Anchor = Anchor::new(REGION_ILLUMINANCE.width as i32 - 1, 28);
