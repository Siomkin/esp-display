//! Wear-leveled NOR-flash ring store for persisting 2-hour outside-temperature trends.
//!
//! Stores 256-byte CRC-32-protected records across 64 × 4 KB sectors (1024 slots total, 256 KB).
//! Zero external dependencies and zero `unsafe`, enabling full host unit testing with a
//! strict NOR-flash mock.

use crate::trend::TREND_CAPACITY;

/// Erase size of one NOR flash sector in bytes (4 KB).
pub const SECTOR_SIZE: usize = 4096;

/// Size of one encoded trend record in bytes.
pub const RECORD_SIZE: usize = 256;

/// Number of 256-byte records fitting inside one 4 KB sector (`16`).
pub const SLOTS_PER_SECTOR: usize = SECTOR_SIZE / RECORD_SIZE;

/// Number of 4 KB sectors allocated to the wear-leveled ring (`64` sectors = 256 KB).
pub const SECTOR_COUNT: usize = 64;

/// Total number of ring slots across all sectors (`1024`).
pub const TOTAL_SLOTS: usize = SLOTS_PER_SECTOR * SECTOR_COUNT;

/// Total byte span of the flash persistence region (`262_144` bytes = 256 KB).
pub const REGION_SIZE: usize = SECTOR_SIZE * SECTOR_COUNT;

/// Starting byte offset of the dedicated `trend` partition in 8 MB flash (`0x007C_0000`).
pub const TREND_PARTITION_OFFSET: u32 = 0x007C_0000;

const RECORD_MAGIC: [u8; 4] = *b"WTR1";
const NONE_SENTINEL: i16 = i16::MIN;
const CRC_OFFSET: usize = 252;
/// Number of valid sequence numbers (`1..=u32::MAX - 1`, skipping `0` and `u32::MAX`).
const VALID_SEQ_MOD: u32 = u32::MAX - 1;
const HALF_SEQ_MOD: u32 = VALID_SEQ_MOD / 2;

const _: () = {
    assert!(SECTOR_SIZE.is_multiple_of(RECORD_SIZE));
    assert!(SLOTS_PER_SECTOR == 16);
    assert!(SECTOR_COUNT == 64);
    assert!(TOTAL_SLOTS == 1024);
    assert!(REGION_SIZE == 262_144);
    assert!(TREND_PARTITION_OFFSET.is_multiple_of(SECTOR_SIZE as u32));
    assert!(TREND_PARTITION_OFFSET as usize + REGION_SIZE == 0x0080_0000);
    assert!(4 + 4 + 4 + TREND_CAPACITY * 2 + 4 == RECORD_SIZE);
};

/// 4-byte-aligned record buffer so ESP32 NOR flash I/O avoids 4 KB stack fallback copies.
#[repr(C, align(4))]
struct AlignedRecord([u8; RECORD_SIZE]);

impl AlignedRecord {
    const fn new_erased() -> Self {
        Self([0xFF; RECORD_SIZE])
    }
}

/// Abstract NOR-flash region of [`REGION_SIZE`] bytes with relative offsets `0..REGION_SIZE`.
pub trait FlashRegion {
    /// Underlying flash I/O error type.
    type Error;

    /// Reads `buf.len()` bytes starting at region-relative `offset`.
    ///
    /// # Errors
    ///
    /// Returns the underlying flash error if the read fails or is out of bounds.
    fn read(&mut self, offset: u32, buf: &mut [u8]) -> Result<(), Self::Error>;

    /// Programs `data` starting at region-relative `offset` (NOR flash `1 -> 0` semantics).
    ///
    /// # Errors
    ///
    /// Returns the underlying flash error if programming fails or is out of bounds.
    fn write(&mut self, offset: u32, data: &[u8]) -> Result<(), Self::Error>;

    /// Erases the 4 KB sector starting at sector-aligned region-relative `offset` to `0xFF`.
    ///
    /// # Errors
    ///
    /// Returns the underlying flash error if the erase fails or is out of bounds.
    fn erase_sector(&mut self, offset: u32) -> Result<(), Self::Error>;
}

/// Persisted snapshot of the 120-minute temperature trend and its UTC minute timestamp.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SavedTrend {
    /// Whole minutes since `2000-01-01 00:00 UTC` when the snapshot was captured.
    pub utc_minute: i32,
    /// Chronological 120-minute samples in tenths of °C (`None` = gap).
    ///
    /// Note: `i16::MIN` is reserved as the serialized `None` sentinel.
    pub samples: [Option<i16>; TREND_CAPACITY],
}

/// Wear-leveled append-only ring store over [`TOTAL_SLOTS`] flash slots.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TrendRingStore {
    next_slot: usize,
    last_valid_slot: Option<usize>,
    last_seq: u32,
}

impl TrendRingStore {
    /// Scans all [`TOTAL_SLOTS`] slots in `flash`, returning the initialized store cursor and
    /// the valid snapshot with the newest sequence number (if any), handling sequence wrap-around.
    ///
    /// # Errors
    ///
    /// Returns `F::Error` if reading any slot from `flash` fails.
    pub fn load<F: FlashRegion>(flash: &mut F) -> Result<(Self, Option<SavedTrend>), F::Error> {
        let mut buf = AlignedRecord::new_erased();
        let mut best_seq: u32 = 0;
        let mut best_slot: Option<usize> = None;
        let mut best_saved: Option<SavedTrend> = None;

        for slot in 0..TOTAL_SLOTS {
            let offset = (slot * RECORD_SIZE) as u32;
            flash.read(offset, &mut buf.0)?;
            if let Some((seq, saved)) = decode_record(&buf.0)
                && is_newer_seq(seq, best_seq)
            {
                best_seq = seq;
                best_slot = Some(slot);
                best_saved = Some(saved);
            }
        }

        let next_slot = match best_slot {
            Some(slot) => (slot + 1) % TOTAL_SLOTS,
            None => 0,
        };

        Ok((
            Self {
                next_slot,
                last_valid_slot: best_slot,
                last_seq: best_seq,
            },
            best_saved,
        ))
    }

    /// Appends `saved` to the next usable slot in the ring without ever erasing the sector
    /// containing the most recent valid record.
    ///
    /// Scans forward from `next_slot`:
    /// - If the candidate slot is already all `0xFF`, writes directly there.
    /// - If the candidate slot is dirty/partially programmed and lies in the same sector as
    ///   `last_valid_slot`, skips forward within that sector (wrapping to slot `0` of the
    ///   next sector if no `0xFF` slots remain in the current sector).
    /// - If the candidate slot is dirty and lies in a different sector from `last_valid_slot`,
    ///   reuses the next erased (`0xFF`) slot in that sector when it is already recycled
    ///   (no valid stale records remain anywhere in the sector); otherwise safely erases the
    ///   sector and writes at its slot `0`.
    ///
    /// If `flash.write(...)` returns an error, reads back the target slot to resolve
    /// ambiguous programming completion: if the record actually landed validly on flash,
    /// advances the cursor so its sequence number is never reused and its sector is
    /// protected; if read-back itself fails, burns the attempted sequence number so a later
    /// save cannot create duplicate sequence numbers.
    ///
    /// # Errors
    ///
    /// Returns `F::Error` if reading, erasing, or programming `flash` fails.
    pub fn save<F: FlashRegion>(
        &mut self,
        flash: &mut F,
        saved: &SavedTrend,
    ) -> Result<(), F::Error> {
        let target_slot = self.prepare_write_slot(flash)?;
        let slot_offset = (target_slot * RECORD_SIZE) as u32;

        let seq = next_seq(self.last_seq);
        let mut record = AlignedRecord::new_erased();
        encode_record(seq, saved, &mut record.0);
        if let Err(write_err) = flash.write(slot_offset, &record.0) {
            let mut verify = AlignedRecord::new_erased();
            match flash.read(slot_offset, &mut verify.0) {
                Ok(()) => {
                    if let Some((committed_seq, _)) = decode_record(&verify.0)
                        && is_newer_seq(committed_seq, self.last_seq)
                    {
                        self.last_valid_slot = Some(target_slot);
                        self.last_seq = committed_seq;
                        self.next_slot = (target_slot + 1) % TOTAL_SLOTS;
                    }
                }
                Err(_) => {
                    // Cannot verify whether `seq` landed validly on flash; burn `seq` and
                    // step past `target_slot` so a later save can never reuse `seq`, while
                    // keeping `last_valid_slot` pointing to the last confirmed good sector.
                    self.last_seq = seq;
                    self.next_slot = (target_slot + 1) % TOTAL_SLOTS;
                }
            }
            return Err(write_err);
        }

        self.last_valid_slot = Some(target_slot);
        self.last_seq = seq;
        self.next_slot = (target_slot + 1) % TOTAL_SLOTS;
        Ok(())
    }

    /// Locates (and, if safe, erases) the next erased slot without ever erasing the sector
    /// holding [`Self::last_valid_slot`].
    fn prepare_write_slot<F: FlashRegion>(&self, flash: &mut F) -> Result<usize, F::Error> {
        let last_valid_sector = self.last_valid_slot.map(|slot| slot / SLOTS_PER_SECTOR);
        let mut candidate = self.next_slot;
        let mut existing = AlignedRecord::new_erased();

        loop {
            let candidate_sector = candidate / SLOTS_PER_SECTOR;
            let slot_offset = (candidate * RECORD_SIZE) as u32;
            flash.read(slot_offset, &mut existing.0)?;

            if existing.0.iter().all(|&b| b == 0xFF) {
                return Ok(candidate);
            }

            if last_valid_sector == Some(candidate_sector) {
                // Never erase the sector containing the latest valid snapshot.
                // Advancing past the last slot in this sector naturally wraps to slot 0
                // of `(candidate_sector + 1) % SECTOR_COUNT`.
                candidate = (candidate + 1) % TOTAL_SLOTS;
            } else {
                // If this destination sector was already recycled (no valid stale records
                // exist anywhere in it) and still has erased slots after `candidate`, reuse
                // the next erased slot instead of re-erasing the sector on repeated brownouts.
                if decode_record(&existing.0).is_none()
                    && let Some(blank_slot) =
                        find_blank_slot_in_recycled_sector(flash, candidate_sector, candidate)?
                {
                    return Ok(blank_slot);
                }

                let sector_offset = (candidate_sector * SECTOR_SIZE) as u32;
                flash.erase_sector(sector_offset)?;
                return Ok(candidate_sector * SLOTS_PER_SECTOR);
            }
        }
    }

    /// Returns the index (`0..TOTAL_SLOTS`) of the next slot to be written.
    #[must_use]
    pub const fn next_slot(&self) -> usize {
        self.next_slot
    }

    /// Returns the index (`0..TOTAL_SLOTS`) of the most recent valid record, if any.
    #[must_use]
    pub const fn last_valid_slot(&self) -> Option<usize> {
        self.last_valid_slot
    }

    /// Returns the sequence number of the most recently loaded or saved record (`0` if empty).
    #[must_use]
    pub const fn last_seq(&self) -> u32 {
        self.last_seq
    }
}

const fn next_seq(last_seq: u32) -> u32 {
    let candidate = last_seq.wrapping_add(1);
    if candidate == 0 || candidate == u32::MAX {
        1
    } else {
        candidate
    }
}

/// Verifies that `sector` holds no valid stale records and returns the first erased (`0xFF`)
/// slot after `start_slot` within `sector`, if any.
///
/// Assumes the caller has already checked that `start_slot` is non-erased and fails
/// `decode_record`.
fn find_blank_slot_in_recycled_sector<F: FlashRegion>(
    flash: &mut F,
    sector: usize,
    start_slot: usize,
) -> Result<Option<usize>, F::Error> {
    let sector_start = sector * SLOTS_PER_SECTOR;
    let sector_end = sector_start + SLOTS_PER_SECTOR;
    let mut buf = AlignedRecord::new_erased();
    let mut first_blank = None;

    for slot in sector_start..sector_end {
        if slot == start_slot {
            continue;
        }
        flash.read((slot * RECORD_SIZE) as u32, &mut buf.0)?;
        if buf.0.iter().all(|&b| b == 0xFF) {
            if slot > start_slot && first_blank.is_none() {
                first_blank = Some(slot);
            }
        } else if decode_record(&buf.0).is_some() {
            return Ok(None);
        }
    }

    Ok(first_blank)
}

/// Returns `true` if valid sequence number `candidate` is strictly newer than `current`
/// over the modular valid sequence ring `1..=u32::MAX - 1` (skipping `0` and `u32::MAX`).
#[must_use]
pub const fn is_newer_seq(candidate: u32, current: u32) -> bool {
    if candidate == 0 || candidate == u32::MAX {
        return false;
    }
    if current == 0 || current == u32::MAX {
        return true;
    }
    let a = candidate - 1;
    let b = current - 1;
    let dist = if a >= b { a - b } else { VALID_SEQ_MOD - b + a };
    dist > 0 && dist <= HALF_SEQ_MOD
}

/// Encodes `(seq, saved)` into a 256-byte little-endian record with trailing IEEE CRC-32.
fn encode_record(seq: u32, saved: &SavedTrend, out: &mut [u8; RECORD_SIZE]) {
    out[0..4].copy_from_slice(&RECORD_MAGIC);
    out[4..8].copy_from_slice(&seq.to_le_bytes());
    out[8..12].copy_from_slice(&saved.utc_minute.to_le_bytes());

    for (i, sample) in saved.samples.iter().enumerate() {
        let raw = sample.unwrap_or(NONE_SENTINEL);
        let pos = 12 + i * 2;
        out[pos..pos + 2].copy_from_slice(&raw.to_le_bytes());
    }

    let crc = crc32_ieee(&out[..CRC_OFFSET]);
    out[CRC_OFFSET..RECORD_SIZE].copy_from_slice(&crc.to_le_bytes());
}

/// Validates magic, sequence bounds, and IEEE CRC-32, decoding a 256-byte record.
fn decode_record(raw: &[u8; RECORD_SIZE]) -> Option<(u32, SavedTrend)> {
    if raw[0..4] != RECORD_MAGIC {
        return None;
    }

    let seq = u32::from_le_bytes([raw[4], raw[5], raw[6], raw[7]]);
    if seq == 0 || seq == u32::MAX {
        return None;
    }

    let stored_crc = u32::from_le_bytes([raw[252], raw[253], raw[254], raw[255]]);
    if stored_crc != crc32_ieee(&raw[..CRC_OFFSET]) {
        return None;
    }

    let utc_minute = i32::from_le_bytes([raw[8], raw[9], raw[10], raw[11]]);
    let mut samples = [None; TREND_CAPACITY];
    for (i, slot) in samples.iter_mut().enumerate() {
        let pos = 12 + i * 2;
        let val = i16::from_le_bytes([raw[pos], raw[pos + 1]]);
        *slot = if val == NONE_SENTINEL {
            None
        } else {
            Some(val)
        };
    }

    Some((
        seq,
        SavedTrend {
            utc_minute,
            samples,
        },
    ))
}

/// Computes standard IEEE 802.3 CRC-32 (reflected polynomial `0xEDB8_8320`).
#[must_use]
pub const fn crc32_ieee(bytes: &[u8]) -> u32 {
    let mut crc = 0xFFFF_FFFF_u32;
    let mut i = 0;
    while i < bytes.len() {
        crc ^= bytes[i] as u32;
        let mut bit = 0;
        while bit < 8 {
            let mask = (crc & 1).wrapping_neg();
            crc = (crc >> 1) ^ (0xEDB8_8320 & mask);
            bit += 1;
        }
        i += 1;
    }
    !crc
}

#[cfg(test)]
mod tests {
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
}
