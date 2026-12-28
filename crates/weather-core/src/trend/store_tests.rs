use super::*;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum MockFlashError {
    OutOfBounds,
    Unaligned,
    InvalidBitFlip,
    WriteFailed,
    ReadFailed,
}

/// Strict NOR flash simulator: writes may only clear bits (`1 -> 0`) and sector erase sets `0xFF`.
/// Supports injecting a torn/failing write (`fail_next_write = Some(partial_bytes)`) and a
/// failing follow-up read-back (`fail_read_after_failed_write = true`).
struct MockFlash {
    data: [u8; REGION_SIZE],
    erase_counts: [usize; SECTOR_COUNT],
    fail_next_write: Option<usize>,
    fail_read_after_failed_write: bool,
    fail_next_read: bool,
}

impl MockFlash {
    fn new() -> Self {
        Self {
            data: [0xFF; REGION_SIZE],
            erase_counts: [0; SECTOR_COUNT],
            fail_next_write: None,
            fail_read_after_failed_write: false,
            fail_next_read: false,
        }
    }
}

impl FlashRegion for MockFlash {
    type Error = MockFlashError;

    fn read(&mut self, offset: u32, buf: &mut [u8]) -> Result<(), Self::Error> {
        let start = offset as usize;
        let end = start
            .checked_add(buf.len())
            .ok_or(MockFlashError::OutOfBounds)?;
        if end > REGION_SIZE {
            return Err(MockFlashError::OutOfBounds);
        }
        if self.fail_next_read {
            self.fail_next_read = false;
            return Err(MockFlashError::ReadFailed);
        }
        buf.copy_from_slice(&self.data[start..end]);
        Ok(())
    }

    fn write(&mut self, offset: u32, data: &[u8]) -> Result<(), Self::Error> {
        let start = offset as usize;
        let end = start
            .checked_add(data.len())
            .ok_or(MockFlashError::OutOfBounds)?;
        if end > REGION_SIZE {
            return Err(MockFlashError::OutOfBounds);
        }
        if !start.is_multiple_of(4) || !data.len().is_multiple_of(4) {
            return Err(MockFlashError::Unaligned);
        }

        if let Some(partial_bytes) = self.fail_next_write.take() {
            let to_program = partial_bytes.min(data.len());
            for (dst, &src) in self.data[start..start + to_program]
                .iter_mut()
                .zip(data[..to_program].iter())
            {
                if (!*dst & src) != 0 {
                    return Err(MockFlashError::InvalidBitFlip);
                }
                *dst &= src;
            }
            if self.fail_read_after_failed_write {
                self.fail_read_after_failed_write = false;
                self.fail_next_read = true;
            }
            return Err(MockFlashError::WriteFailed);
        }

        for (dst, &src) in self.data[start..end].iter_mut().zip(data.iter()) {
            // Real NOR flash cannot program 0 bits back to 1 without erasing the sector.
            if (!*dst & src) != 0 {
                return Err(MockFlashError::InvalidBitFlip);
            }
            *dst &= src;
        }
        Ok(())
    }

    fn erase_sector(&mut self, offset: u32) -> Result<(), Self::Error> {
        let start = offset as usize;
        if !start.is_multiple_of(SECTOR_SIZE) || start + SECTOR_SIZE > REGION_SIZE {
            return Err(MockFlashError::Unaligned);
        }
        self.data[start..start + SECTOR_SIZE].fill(0xFF);
        self.erase_counts[start / SECTOR_SIZE] += 1;
        Ok(())
    }
}

fn make_trend(utc_minute: i32, seed: i16) -> SavedTrend {
    let mut samples = [None; TREND_CAPACITY];
    for (i, slot) in samples.iter_mut().enumerate() {
        if i % 3 != 0 {
            *slot = Some(seed + (i as i16) - 60);
        }
    }
    SavedTrend {
        utc_minute,
        samples,
    }
}

#[test]
fn crc32_matches_standard_ieee_check_vector() {
    assert_eq!(crc32_ieee(b"123456789"), 0xCBF4_3926);
}

#[test]
fn empty_flash_loads_none_and_starts_at_slot_zero() {
    let mut flash = MockFlash::new();
    let (store, saved) = TrendRingStore::load(&mut flash).unwrap();
    assert_eq!(saved, None);
    assert_eq!(store.next_slot(), 0);
    assert_eq!(store.last_valid_slot(), None);
    assert_eq!(store.last_seq(), 0);
}

#[test]
fn round_trip_save_and_load_preserves_negative_temps_and_gaps() {
    let mut flash = MockFlash::new();
    let (mut store, _) = TrendRingStore::load(&mut flash).unwrap();

    let original = make_trend(14_196_470, -155);
    store.save(&mut flash, &original).unwrap();
    assert_eq!(store.last_seq(), 1);
    assert_eq!(store.last_valid_slot(), Some(0));
    assert_eq!(store.next_slot(), 1);

    let (reloaded_store, loaded) = TrendRingStore::load(&mut flash).unwrap();
    assert_eq!(loaded, Some(original));
    assert_eq!(reloaded_store.last_seq(), 1);
    assert_eq!(reloaded_store.last_valid_slot(), Some(0));
    assert_eq!(reloaded_store.next_slot(), 1);
}

#[test]
fn crc_corruption_is_rejected_and_skips_dirty_slot_without_erasing_valid_sector() {
    let mut flash = MockFlash::new();
    let (mut store, _) = TrendRingStore::load(&mut flash).unwrap();

    let first = make_trend(10_000, 200);
    let second = make_trend(10_001, 210);
    store.save(&mut flash, &first).unwrap();
    store.save(&mut flash, &second).unwrap();

    // Corrupt one payload bit in slot 1 (simulating bit rot or torn write).
    flash.data[RECORD_SIZE + 20] ^= 0x01;

    let (mut recovered, loaded) = TrendRingStore::load(&mut flash).unwrap();
    assert_eq!(loaded, Some(first));
    assert_eq!(recovered.last_seq(), 1);
    assert_eq!(recovered.last_valid_slot(), Some(0));
    assert_eq!(recovered.next_slot(), 1);

    // Saving skips dirty slot 1 (same sector as slot 0) and writes into erased slot 2
    // without erasing sector 0.
    let third = make_trend(10_002, 220);
    recovered.save(&mut flash, &third).unwrap();
    assert_eq!(flash.erase_counts[0], 0);
    assert_eq!(recovered.last_seq(), 2);
    assert_eq!(recovered.last_valid_slot(), Some(2));
    assert_eq!(recovered.next_slot(), 3);

    let (_, loaded_after) = TrendRingStore::load(&mut flash).unwrap();
    assert_eq!(loaded_after, Some(third));
}

#[test]
fn torn_write_followed_by_second_write_failure_still_recovers_previous_record() {
    let mut flash = MockFlash::new();
    let (mut store, _) = TrendRingStore::load(&mut flash).unwrap();

    let snap1 = make_trend(50_000, 100);
    let snap2 = make_trend(50_001, 120);
    store.save(&mut flash, &snap1).unwrap();
    store.save(&mut flash, &snap2).unwrap();

    // Simulate power loss after writing only the first 100 bytes of slot 2.
    let mut partial = [0xFF; RECORD_SIZE];
    encode_record(3, &make_trend(50_002, 140), &mut partial);
    flash
        .write((2 * RECORD_SIZE) as u32, &partial[..100])
        .unwrap();

    let (mut recovered, loaded) = TrendRingStore::load(&mut flash).unwrap();
    assert_eq!(loaded, Some(snap2.clone()));
    assert_eq!(recovered.last_seq(), 2);
    assert_eq!(recovered.last_valid_slot(), Some(1));
    assert_eq!(recovered.next_slot(), 2);

    // Inject a SECOND torn write failure on the next save (targets slot 3, fails after 64 bytes).
    flash.fail_next_write = Some(64);
    let snap3 = make_trend(50_003, 150);
    assert_eq!(
        recovered.save(&mut flash, &snap3),
        Err(MockFlashError::WriteFailed)
    );
    // Sector 0 must NEVER have been erased, and store cursor must NOT advance on error.
    assert_eq!(flash.erase_counts[0], 0);
    assert_eq!(recovered.last_seq(), 2);
    assert_eq!(recovered.last_valid_slot(), Some(1));
    assert_eq!(recovered.next_slot(), 2);

    // Reloading after the second failure MUST still recover #2 (never None!).
    let (mut reloaded, loaded_after_fail) = TrendRingStore::load(&mut flash).unwrap();
    assert_eq!(loaded_after_fail, Some(snap2));
    assert_eq!(reloaded.last_seq(), 2);
    assert_eq!(reloaded.last_valid_slot(), Some(1));
    assert_eq!(reloaded.next_slot(), 2);

    // Next healthy save skips both torn slots (2 and 3) into slot 4, still without erasing sector 0.
    let snap4 = make_trend(50_004, 160);
    reloaded.save(&mut flash, &snap4).unwrap();
    assert_eq!(flash.erase_counts[0], 0);
    assert_eq!(reloaded.last_valid_slot(), Some(4));
    assert_eq!(reloaded.next_slot(), 5);
    assert_eq!(reloaded.last_seq(), 3);

    let (_, final_loaded) = TrendRingStore::load(&mut flash).unwrap();
    assert_eq!(final_loaded, Some(snap4));
}

#[test]
fn torn_write_in_last_slot_of_sector_jumps_to_next_sector_preserving_old_sector() {
    let mut flash = MockFlash::new();
    let (mut store, _) = TrendRingStore::load(&mut flash).unwrap();

    // Populate slots 0..=14 (15 valid records) in sector 0.
    let mut last_valid = make_trend(0, 0);
    for step in 0..15_i32 {
        last_valid = make_trend(60_000 + step, 100 + step as i16);
        store.save(&mut flash, &last_valid).unwrap();
    }
    assert_eq!(store.last_valid_slot(), Some(14));
    assert_eq!(store.next_slot(), 15);

    // Torn write in slot 15 (the last slot of sector 0).
    let mut partial = [0xFF; RECORD_SIZE];
    encode_record(16, &make_trend(60_015, 115), &mut partial);
    flash
        .write((15 * RECORD_SIZE) as u32, &partial[..100])
        .unwrap();

    // Pre-populate a stale valid record in sector 1 slot 0 (slot 16) to verify safe
    // sector-1 erase when wrapping from sector 0.
    let mut stale = [0xFF; RECORD_SIZE];
    encode_record(1, &make_trend(59_000, 90), &mut stale);
    flash.write((16 * RECORD_SIZE) as u32, &stale).unwrap();

    let (mut recovered, loaded) = TrendRingStore::load(&mut flash).unwrap();
    assert_eq!(loaded, Some(last_valid.clone()));
    assert_eq!(recovered.last_valid_slot(), Some(14));
    assert_eq!(recovered.next_slot(), 15);

    // Even if writing to sector 1 fails mid-way, sector 0 stays untouched and slot 14 survives.
    flash.fail_next_write = Some(32);
    assert_eq!(
        recovered.save(&mut flash, &make_trend(60_016, 116)),
        Err(MockFlashError::WriteFailed)
    );
    assert_eq!(flash.erase_counts[0], 0);
    assert_eq!(flash.erase_counts[1], 1);
    let (_, still_valid) = TrendRingStore::load(&mut flash).unwrap();
    assert_eq!(still_valid, Some(last_valid));

    // Healthy save skips dirty slot 15 in sector 0, then skips torn slot 16 in the
    // already-recycled sector 1 into erased slot 17 without re-erasing sector 1.
    let next_snap = make_trend(60_017, 117);
    recovered.save(&mut flash, &next_snap).unwrap();
    assert_eq!(flash.erase_counts[0], 0);
    assert_eq!(flash.erase_counts[1], 1);
    assert_eq!(recovered.last_valid_slot(), Some(17));
    assert_eq!(recovered.next_slot(), 18);
    assert_eq!(recovered.last_seq(), 16);

    let (_, loaded_after) = TrendRingStore::load(&mut flash).unwrap();
    assert_eq!(loaded_after, Some(next_snap));
}

#[test]
fn ambiguous_write_failure_after_full_program_never_creates_duplicate_sequence() {
    let mut flash = MockFlash::new();
    let (mut store, _) = TrendRingStore::load(&mut flash).unwrap();

    let snap50 = make_trend(50, 200);
    let snap51 = make_trend(51, 205);
    let snap52 = make_trend(52, 210);

    // 1. Successful save -> seq 1, minute 50.
    store.save(&mut flash, &snap50).unwrap();
    assert_eq!(store.last_seq(), 1);
    assert_eq!(store.last_valid_slot(), Some(0));

    // 2. All 256 bytes program cleanly, then driver reports WriteFailed.
    flash.fail_next_write = Some(RECORD_SIZE);
    assert_eq!(
        store.save(&mut flash, &snap51),
        Err(MockFlashError::WriteFailed)
    );
    // Read-back detects the committed record and syncs cursor so seq 2 is never reused.
    assert_eq!(store.last_seq(), 2);
    assert_eq!(store.last_valid_slot(), Some(1));
    assert_eq!(store.next_slot(), 2);

    // 3. Next successful save gets seq 3, minute 52 (not duplicate seq 2).
    store.save(&mut flash, &snap52).unwrap();
    assert_eq!(store.last_seq(), 3);
    assert_eq!(store.last_valid_slot(), Some(2));
    assert_eq!(store.next_slot(), 3);

    // 4. Reboot and scan must recover minute 52 (seq 3), never minute 51.
    let (reloaded, loaded) = TrendRingStore::load(&mut flash).unwrap();
    assert_eq!(loaded, Some(snap52));
    assert_eq!(reloaded.last_seq(), 3);
    assert_eq!(reloaded.last_valid_slot(), Some(2));
}

#[test]
fn ambiguous_write_failure_with_unreadable_verify_burns_sequence_without_duplicates() {
    let mut flash = MockFlash::new();
    let (mut store, _) = TrendRingStore::load(&mut flash).unwrap();

    let snap50 = make_trend(50, 200);
    let snap51 = make_trend(51, 205);
    let snap52 = make_trend(52, 210);

    store.save(&mut flash, &snap50).unwrap();

    // Program all 256 bytes, fail write, AND fail the follow-up read-back.
    flash.fail_next_write = Some(RECORD_SIZE);
    flash.fail_read_after_failed_write = true;
    assert_eq!(
        store.save(&mut flash, &snap51),
        Err(MockFlashError::WriteFailed)
    );
    // Store burned seq 2 and stepped past slot 1 while keeping last_valid_slot at slot 0.
    assert_eq!(store.last_seq(), 2);
    assert_eq!(store.last_valid_slot(), Some(0));
    assert_eq!(store.next_slot(), 2);

    // Next save gets seq 3 into slot 2; reboot recovers minute 52 cleanly.
    store.save(&mut flash, &snap52).unwrap();
    assert_eq!(store.last_seq(), 3);
    let (reloaded, loaded) = TrendRingStore::load(&mut flash).unwrap();
    assert_eq!(loaded, Some(snap52));
    assert_eq!(reloaded.last_seq(), 3);
    assert_eq!(reloaded.last_valid_slot(), Some(2));
}

#[test]
fn repeated_interrupted_writes_on_recycled_sector_do_not_re_erase_every_attempt() {
    let mut flash = MockFlash::new();
    let (mut store, _) = TrendRingStore::load(&mut flash).unwrap();

    // Fill the entire 1024-slot ring so the latest valid record is at slot 1023 (sector 63)
    // and sector 0 holds stale valid records from the previous rotation.
    let mut last_valid = make_trend(0, 0);
    for step in 0..TOTAL_SLOTS as i32 {
        last_valid = make_trend(90_000 + step, (step % 300) as i16);
        store.save(&mut flash, &last_valid).unwrap();
    }
    assert_eq!(store.last_valid_slot(), Some(TOTAL_SLOTS - 1));
    assert_eq!(store.next_slot(), 0);
    assert_eq!(flash.erase_counts[0], 0);

    // Simulate 7 consecutive interrupted writes at the start of the next rotation,
    // with full reboot/recovery after every interruption.
    for attempt in 0..7_i32 {
        let (mut recovered, loaded) = TrendRingStore::load(&mut flash).unwrap();
        assert_eq!(loaded, Some(last_valid.clone()));
        assert_eq!(recovered.last_valid_slot(), Some(TOTAL_SLOTS - 1));
        assert_eq!(recovered.next_slot(), 0);

        flash.fail_next_write = Some(64);
        assert_eq!(
            recovered.save(&mut flash, &make_trend(92_000 + attempt, 250)),
            Err(MockFlashError::WriteFailed)
        );
    }

    // Sector 0 should be erased ONLY ONCE (to clear stale records on attempt 0), then
    // attempts 1..6 reuse erased slots 1..6 in the already-recycled sector 0.
    assert_eq!(flash.erase_counts[0], 1);
    assert_eq!(flash.erase_counts[SECTOR_COUNT - 1], 0);

    // Previous valid snapshot in sector 63 is still intact; next healthy save lands in slot 7.
    let (mut recovered, loaded) = TrendRingStore::load(&mut flash).unwrap();
    assert_eq!(loaded, Some(last_valid));
    let fresh = make_trend(92_100, 260);
    recovered.save(&mut flash, &fresh).unwrap();
    assert_eq!(flash.erase_counts[0], 1);
    assert_eq!(recovered.last_valid_slot(), Some(7));
    assert_eq!(recovered.next_slot(), 8);

    let (_, final_loaded) = TrendRingStore::load(&mut flash).unwrap();
    assert_eq!(final_loaded, Some(fresh));

    // Exhausting all 16 slots of a recycled sector with torn writes triggers a second erase
    // cleanly without ever touching the previous valid sector.
    let mut flash2 = MockFlash::new();
    let (mut store2, _) = TrendRingStore::load(&mut flash2).unwrap();
    let mut anchor = make_trend(0, 0);
    for step in 0..TOTAL_SLOTS as i32 {
        anchor = make_trend(100_000 + step, 100);
        store2.save(&mut flash2, &anchor).unwrap();
    }
    for attempt in 0..(SLOTS_PER_SECTOR as i32 + 1) {
        let (mut rec, loaded2) = TrendRingStore::load(&mut flash2).unwrap();
        assert_eq!(loaded2, Some(anchor.clone()));
        flash2.fail_next_write = Some(64);
        assert_eq!(
            rec.save(&mut flash2, &make_trend(102_000 + attempt, 110)),
            Err(MockFlashError::WriteFailed)
        );
    }
    // 16 failures share erase #1; the 17th triggers erase #2 (16x wear reduction).
    assert_eq!(flash2.erase_counts[0], 2);
    assert_eq!(flash2.erase_counts[SECTOR_COUNT - 1], 0);
    let (_, still_anchor) = TrendRingStore::load(&mut flash2).unwrap();
    assert_eq!(still_anchor, Some(anchor));
}

#[test]
fn destination_sector_with_torn_slot_and_stale_valid_record_is_still_erased() {
    let mut flash = MockFlash::new();
    let (mut store, _) = TrendRingStore::load(&mut flash).unwrap();

    // Write 15 valid records in sector 0 (last_valid = slot 14, seq 15) and tear slot 15.
    for step in 0..15_i32 {
        store
            .save(&mut flash, &make_trend(50_000 + step, 100))
            .unwrap();
    }
    let mut torn = [0xFF; RECORD_SIZE];
    encode_record(16, &make_trend(50_015, 100), &mut torn);
    flash.write((15 * RECORD_SIZE) as u32, &torn[..40]).unwrap();

    // Sector 1 has a torn slot 16 AND a stale valid record in slot 18 (seq 1).
    flash.data[16 * RECORD_SIZE] = 0x00;
    let mut stale = [0xFF; RECORD_SIZE];
    encode_record(1, &make_trend(40_000, 50), &mut stale);
    flash.write((18 * RECORD_SIZE) as u32, &stale).unwrap();

    let (mut recovered, _) = TrendRingStore::load(&mut flash).unwrap();
    let fresh = make_trend(50_016, 120);
    recovered.save(&mut flash, &fresh).unwrap();

    // Must erase sector 1 (never leave stale valid record at slot 18) and write slot 16.
    assert_eq!(flash.erase_counts[0], 0);
    assert_eq!(flash.erase_counts[1], 1);
    assert_eq!(recovered.last_valid_slot(), Some(16));
    assert_eq!(
        &flash.data[18 * RECORD_SIZE..19 * RECORD_SIZE],
        &[0xFF; RECORD_SIZE]
    );
}

#[test]
fn wrapping_sequence_numbers_order_correctly_across_u32_boundary() {
    assert!(!is_newer_seq(0, 1));
    assert!(!is_newer_seq(u32::MAX, 1));
    assert!(is_newer_seq(1, 0));
    assert!(is_newer_seq(u32::MAX - 1, u32::MAX - 2));
    assert!(is_newer_seq(1, u32::MAX - 1));
    assert!(is_newer_seq(2, 1));
    assert!(is_newer_seq(2, u32::MAX - 2));
    assert!(!is_newer_seq(u32::MAX - 1, 1));
    assert!(!is_newer_seq(u32::MAX - 2, 2));
    assert!(!is_newer_seq(1, 1));

    // Placement A: wrap spans end-of-ring slots 1022, 1023 -> 0, 1.
    let mut flash = MockFlash::new();
    let records = [
        (1022_usize, u32::MAX - 2, make_trend(70_000, 100)),
        (1023_usize, u32::MAX - 1, make_trend(70_001, 110)),
        (0_usize, 1_u32, make_trend(70_002, 120)),
        (1_usize, 2_u32, make_trend(70_003, 130)),
    ];
    for &(slot, seq, ref snap) in &records {
        let mut buf = [0xFF; RECORD_SIZE];
        encode_record(seq, snap, &mut buf);
        flash.write((slot * RECORD_SIZE) as u32, &buf).unwrap();
    }
    let (store_a, loaded_a) = TrendRingStore::load(&mut flash).unwrap();
    assert_eq!(loaded_a, Some(records[3].2.clone()));
    assert_eq!(store_a.last_seq(), 2);
    assert_eq!(store_a.last_valid_slot(), Some(1));
    assert_eq!(store_a.next_slot(), 2);

    // Placement B: live saves advancing across u32::MAX - 2 -> u32::MAX - 1 -> 1 -> 2.
    let mut flash_b = MockFlash::new();
    let mut seed_buf = [0xFF; RECORD_SIZE];
    encode_record(u32::MAX - 2, &make_trend(80_000, 200), &mut seed_buf);
    flash_b.write(0, &seed_buf).unwrap();

    let (mut store_b, _) = TrendRingStore::load(&mut flash_b).unwrap();
    assert_eq!(store_b.last_seq(), u32::MAX - 2);

    let s1 = make_trend(80_001, 201);
    let s2 = make_trend(80_002, 202);
    let s3 = make_trend(80_003, 203);
    store_b.save(&mut flash_b, &s1).unwrap();
    assert_eq!(store_b.last_seq(), u32::MAX - 1);
    store_b.save(&mut flash_b, &s2).unwrap();
    assert_eq!(store_b.last_seq(), 1);
    store_b.save(&mut flash_b, &s3).unwrap();
    assert_eq!(store_b.last_seq(), 2);

    let (reloaded_b, loaded_b) = TrendRingStore::load(&mut flash_b).unwrap();
    assert_eq!(loaded_b, Some(s3));
    assert_eq!(reloaded_b.last_seq(), 2);
    assert_eq!(reloaded_b.last_valid_slot(), Some(3));
    assert_eq!(reloaded_b.next_slot(), 4);
}

#[test]
fn wear_levels_all_sixty_four_sectors_evenly_across_multiple_ring_wraps() {
    let mut flash = MockFlash::new();
    let (mut store, _) = TrendRingStore::load(&mut flash).unwrap();

    // 2304 saves = 2 full 1024-slot rings + 16 sectors (256 slots).
    // Initial fill (1..=1024) needs 0 erases on fresh 0xFF flash; second pass erases each
    // sector once; extra 16 sectors erase sectors 0..16 a second time -> spread <= 1.
    let mut last_written = make_trend(0, 0);
    for step in 0..2304_i32 {
        last_written = make_trend(14_000_000 + step, (step % 500) as i16);
        store.save(&mut flash, &last_written).unwrap();
    }

    let min_erases = *flash.erase_counts.iter().min().unwrap();
    let max_erases = *flash.erase_counts.iter().max().unwrap();
    assert_eq!(min_erases, 1);
    assert_eq!(max_erases, 2);
    assert!(max_erases - min_erases <= 1);

    let (reloaded, loaded) = TrendRingStore::load(&mut flash).unwrap();
    assert_eq!(loaded, Some(last_written));
    assert_eq!(reloaded.last_seq(), 2304);
    assert_eq!(reloaded.next_slot(), 2304 % TOTAL_SLOTS);
}
