//! Host integration test validating the tracked ESP-IDF `partitions.csv` against
//! `weather_core::trend_store` constants (`TREND_PARTITION_OFFSET`, `REGION_SIZE`, `SECTOR_SIZE`).

use std::fs;
use std::path::Path;

use weather_core::trend_store::{REGION_SIZE, SECTOR_SIZE, TREND_PARTITION_OFFSET};

const FLASH_SIZE_8MB: u32 = 0x0080_0000;

#[derive(Debug, Clone, PartialEq, Eq)]
struct PartitionEntry {
    name: String,
    kind: String,
    subtype: String,
    offset: u32,
    size: u32,
}

fn parse_size_or_offset(token: &str) -> u32 {
    let trimmed = token.trim();
    if let Some(hex) = trimmed
        .strip_prefix("0x")
        .or_else(|| trimmed.strip_prefix("0X"))
    {
        u32::from_str_radix(hex, 16)
            .unwrap_or_else(|e| panic!("invalid hex value {trimmed:?} in partitions.csv: {e}"))
    } else if let Some(k) = trimmed.strip_suffix('K') {
        k.parse::<u32>()
            .unwrap_or_else(|e| panic!("invalid K value {trimmed:?}: {e}"))
            * 1024
    } else if let Some(m) = trimmed.strip_suffix('M') {
        m.parse::<u32>()
            .unwrap_or_else(|e| panic!("invalid M value {trimmed:?}: {e}"))
            * 1024
            * 1024
    } else {
        trimmed
            .parse::<u32>()
            .unwrap_or_else(|e| panic!("invalid decimal value {trimmed:?} in partitions.csv: {e}"))
    }
}

fn load_partitions_csv() -> Vec<PartitionEntry> {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../partitions.csv");
    let raw = fs::read_to_string(&path)
        .unwrap_or_else(|e| panic!("failed to read {}: {e}", path.display()));

    let mut entries = Vec::new();
    for (line_no, line) in raw.lines().enumerate() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        let cols: Vec<&str> = trimmed.split(',').collect();
        assert!(
            cols.len() >= 5,
            "partitions.csv line {} must have at least 5 CSV columns: {trimmed:?}",
            line_no + 1
        );
        entries.push(PartitionEntry {
            name: cols[0].trim().to_string(),
            kind: cols[1].trim().to_string(),
            subtype: cols[2].trim().to_string(),
            offset: parse_size_or_offset(cols[3]),
            size: parse_size_or_offset(cols[4]),
        });
    }
    entries
}

#[test]
fn tracked_partitions_csv_reserves_trend_partition_without_overlap() {
    let entries = load_partitions_csv();
    assert!(!entries.is_empty(), "partitions.csv must not be empty");

    // Verify all partitions are non-empty, sorted, non-overlapping, and within 8 MiB flash.
    let mut prev_end = 0_u32;
    for entry in &entries {
        assert!(
            entry.size > 0,
            "partition {:?} must have non-zero size",
            entry.name
        );
        assert!(
            entry.offset >= prev_end,
            "partition {:?} at 0x{:X} overlaps previous end 0x{:X}",
            entry.name,
            entry.offset,
            prev_end
        );
        let end = entry
            .offset
            .checked_add(entry.size)
            .expect("partition offset + size overflowed u32");
        assert!(
            end <= FLASH_SIZE_8MB,
            "partition {:?} end 0x{:X} exceeds 8 MiB flash (0x{:X})",
            entry.name,
            end,
            FLASH_SIZE_8MB
        );
        prev_end = end;
    }

    // Verify factory app partition does not overlap trend.
    let factory = entries
        .iter()
        .find(|p| p.name == "factory")
        .expect("partitions.csv must define a 'factory' app partition");
    assert_eq!(factory.kind, "app");
    assert_eq!(factory.subtype, "factory");
    assert_eq!(factory.offset, 0x0001_0000);
    assert!(
        factory.offset + factory.size <= TREND_PARTITION_OFFSET,
        "factory end 0x{:X} overlaps TREND_PARTITION_OFFSET 0x{:X}",
        factory.offset + factory.size,
        TREND_PARTITION_OFFSET
    );

    // Verify trend data partition matches weather_core::trend_store constants exactly.
    let trend = entries
        .iter()
        .find(|p| p.name == "trend")
        .expect("partitions.csv must define a 'trend' data partition");
    assert_eq!(trend.kind, "data");
    assert_eq!(trend.subtype, "undefined");
    assert_eq!(trend.offset, TREND_PARTITION_OFFSET);
    assert_eq!(trend.size as usize, REGION_SIZE);
    assert_eq!(trend.offset % SECTOR_SIZE as u32, 0);
    assert_eq!(trend.size % SECTOR_SIZE as u32, 0);
    assert_eq!(trend.offset + trend.size, FLASH_SIZE_8MB);
}
