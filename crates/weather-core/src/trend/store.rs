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
#[path = "store_tests.rs"]
mod tests;
