use weather_core::layout::*;

#[test]
fn all_seven_regions_fit_within_display_and_scratch_budgets() {
    assert_eq!(ALL_REGIONS.len(), 7);
    for (i, region) in ALL_REGIONS.iter().enumerate() {
        assert!(
            region.fits_in_display(),
            "region {i} ({region:?}) exceeds {DISPLAY_WIDTH}x{DISPLAY_HEIGHT}"
        );
    }

    for (i, region) in TEXT_REGIONS.iter().enumerate() {
        assert!(
            region.area() <= SCRATCH_PIXELS,
            "text region {i} area {} exceeds SCRATCH_PIXELS ({SCRATCH_PIXELS})",
            region.area()
        );
    }

    assert_eq!(
        TREND_STRIP_WIDTH * (TREND_STRIP_COUNT as u32),
        REGION_TREND.width,
        "trend strips must cover REGION_TREND width evenly"
    );
    let strip_area = (TREND_STRIP_WIDTH as usize) * (REGION_TREND.height as usize);
    assert!(
        strip_area <= SCRATCH_PIXELS,
        "trend strip area {strip_area} exceeds SCRATCH_PIXELS ({SCRATCH_PIXELS})"
    );
}

#[test]
fn outer_margins_and_row_baselines_are_aligned() {
    // Strict x=10 left margin and right=310 right margin across all rows.
    for left in [REGION_TIME, REGION_DATE, REGION_TREND, REGION_HUMIDITY] {
        assert_eq!(left.x, 10, "left edge must be 10 for {left:?}");
    }
    for right in [
        REGION_TEMP_OUT,
        REGION_TEMP_IN,
        REGION_TREND,
        REGION_ILLUMINANCE,
    ] {
        assert_eq!(right.right(), 310, "right edge must be 310 for {right:?}");
    }

    // Uniform 4 px vertical gaps between consecutive rows.
    assert_eq!(REGION_DATE.y - REGION_TIME.bottom(), 4);
    assert_eq!(REGION_TREND.y - REGION_DATE.bottom(), 4);
    assert_eq!(REGION_HUMIDITY.y - REGION_TREND.bottom(), 4);

    // Shared baselines on each paired text row.
    assert_eq!(
        REGION_TIME.y + ANCHOR_TIME.y,
        REGION_TEMP_OUT.y + ANCHOR_TEMP_OUT.y
    );
    assert_eq!(
        REGION_DATE.y + ANCHOR_DATE.y,
        REGION_TEMP_IN.y + ANCHOR_TEMP_IN.y
    );
    assert_eq!(
        REGION_HUMIDITY.y + ANCHOR_HUMIDITY.y,
        REGION_ILLUMINANCE.y + ANCHOR_ILLUMINANCE.y
    );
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

    // Extreme u32 dimensions must not wrap via `as i32` into false positives.
    let huge = RegionRect::new(0, 0, u32::MAX, 15);
    assert!(!huge.fits_in_display());
    assert_eq!(huge.right(), i32::MAX);
    assert!(huge.overlaps(a));
}
