//! Wear-leveled 256 KB NOR-flash persistence for the 2-hour temperature trend ring.
//!
//! Uses the dedicated `trend` partition (`0x007C_0000..0x0080_0000`, 64 × 4 KB sectors,
//! 1024 slots) reserved in `partitions.csv` at the end of the ESP32-C6FH8's 8 MB flash chip.
//! Dynamically checks `ReadNorFlash::capacity()` at boot and degrades gracefully to a no-op
//! if flash is smaller or if any I/O operation fails.

use embassy_time::{Duration, Instant};
use embedded_storage::nor_flash::{NorFlash, ReadNorFlash};
use esp_hal::peripherals::FLASH;
use esp_storage::{FlashStorage, FlashStorageError};
use weather_core::trend_store::{
    FlashRegion, REGION_SIZE, SECTOR_SIZE, SavedTrend, TREND_PARTITION_OFFSET, TrendRingStore,
};

use crate::state::TrendSaveSignal;

/// Starting byte offset of the 256 KB `trend` partition (last 256 KB of 8 MB flash).
pub const TREND_FLASH_OFFSET: u32 = TREND_PARTITION_OFFSET;

/// Minimum total flash capacity required to safely use [`TREND_FLASH_OFFSET`] (8 MB).
const REQUIRED_FLASH_CAPACITY: usize = TREND_FLASH_OFFSET as usize + REGION_SIZE;

/// Consecutive flash write/erase failures before temporarily skipping writes.
const MAX_CONSECUTIVE_ERRORS: u8 = 3;

/// Backoff duration after [`MAX_CONSECUTIVE_ERRORS`] consecutive flash failures (5 minutes).
const ERROR_BACKOFF_SECS: u64 = 5 * 60;

const _: () = {
    assert!(TREND_FLASH_OFFSET.is_multiple_of(SECTOR_SIZE as u32));
    assert!(REQUIRED_FLASH_CAPACITY == 0x0080_0000);
};

struct FlashSlice<'d> {
    storage: FlashStorage<'d>,
    base_offset: u32,
}

impl FlashRegion for FlashSlice<'_> {
    type Error = FlashStorageError;

    fn read(&mut self, offset: u32, buf: &mut [u8]) -> Result<(), Self::Error> {
        let end = (offset as usize)
            .checked_add(buf.len())
            .ok_or(FlashStorageError::OutOfBounds)?;
        if end > REGION_SIZE {
            return Err(FlashStorageError::OutOfBounds);
        }
        ReadNorFlash::read(&mut self.storage, self.base_offset + offset, buf)
    }

    fn write(&mut self, offset: u32, data: &[u8]) -> Result<(), Self::Error> {
        let end = (offset as usize)
            .checked_add(data.len())
            .ok_or(FlashStorageError::OutOfBounds)?;
        if end > REGION_SIZE {
            return Err(FlashStorageError::OutOfBounds);
        }
        NorFlash::write(&mut self.storage, self.base_offset + offset, data)
    }

    fn erase_sector(&mut self, offset: u32) -> Result<(), Self::Error> {
        let start = offset as usize;
        let end = start
            .checked_add(SECTOR_SIZE)
            .ok_or(FlashStorageError::OutOfBounds)?;
        if !start.is_multiple_of(SECTOR_SIZE) || end > REGION_SIZE {
            return Err(FlashStorageError::OutOfBounds);
        }
        let abs_start = self.base_offset + offset;
        NorFlash::erase(&mut self.storage, abs_start, abs_start + SECTOR_SIZE as u32)
    }
}

struct ActiveStore {
    flash: FlashSlice<'static>,
    store: TrendRingStore,
}

/// Fault-tolerant flash persistence owner for the 2-hour outside-temperature trend.
///
/// Logs I/O warnings instead of panicking so display, WiFi, and MQTT continue operating
/// normally even if flash storage is undersized or unavailable.
pub struct TrendPersistence {
    inner: Option<ActiveStore>,
}

impl TrendPersistence {
    /// Probes flash capacity, scans the 256 KB trend ring, and returns the persistence handle
    /// alongside the latest valid saved trend snapshot (if any).
    pub fn init(flash_peripheral: FLASH<'static>) -> (Self, Option<SavedTrend>) {
        let storage = FlashStorage::new(flash_peripheral);
        let capacity = ReadNorFlash::capacity(&storage);
        if capacity < REQUIRED_FLASH_CAPACITY {
            log::warn!(
                "Flash capacity {} bytes < {} bytes; trend persistence disabled",
                capacity,
                REQUIRED_FLASH_CAPACITY
            );
            return (Self { inner: None }, None);
        }

        let mut slice = FlashSlice {
            storage,
            base_offset: TREND_FLASH_OFFSET,
        };

        match TrendRingStore::load(&mut slice) {
            Ok((store, saved)) => {
                if let Some(ref snap) = saved {
                    let count = snap.samples.iter().filter(|s| s.is_some()).count();
                    log::info!(
                        "Trend flash ready (offset=0x{:06X}, seq={}, next_slot={}, saved_utc_min={}, samples={})",
                        TREND_FLASH_OFFSET,
                        store.last_seq(),
                        store.next_slot(),
                        snap.utc_minute,
                        count,
                    );
                } else {
                    log::info!(
                        "Trend flash ready (offset=0x{:06X}, empty; awaiting first sample)",
                        TREND_FLASH_OFFSET
                    );
                }
                (
                    Self {
                        inner: Some(ActiveStore {
                            flash: slice,
                            store,
                        }),
                    },
                    saved,
                )
            }
            Err(err) => {
                log::warn!(
                    "Trend flash scan failed at 0x{:06X}: {:?}; persistence disabled",
                    TREND_FLASH_OFFSET,
                    err
                );
                (Self { inner: None }, None)
            }
        }
    }

    /// Returns `true` if flash persistence was successfully initialized.
    #[must_use]
    pub const fn is_enabled(&self) -> bool {
        self.inner.is_some()
    }

    /// Appends a new trend snapshot to the wear-leveled flash ring.
    ///
    /// Returns `Ok(Some((seq, next_slot)))` when saved or `Ok(None)` when persistence is disabled.
    ///
    /// # Errors
    ///
    /// Returns [`FlashStorageError`] if reading, erasing, or programming flash fails.
    pub fn save(&mut self, saved: &SavedTrend) -> Result<Option<(u32, usize)>, FlashStorageError> {
        let Some(active) = &mut self.inner else {
            return Ok(None);
        };

        active.store.save(&mut active.flash, saved)?;
        Ok(Some((active.store.last_seq(), active.store.next_slot())))
    }
}

/// Dedicated background task persisting trend snapshots signaled from `ui_task`.
///
/// Decouples blocking NOR flash writes/erases from the 1 Hz LCD rendering loop, measures
/// and logs flash latency, and temporarily backs off after repeated consecutive I/O errors.
#[embassy_executor::task]
pub async fn storage_task(
    mut persistence: TrendPersistence,
    save_signal: &'static TrendSaveSignal,
) {
    if !persistence.is_enabled() {
        core::future::pending::<()>().await;
    }

    let mut consecutive_errors: u8 = 0;
    let mut backoff_until: Option<Instant> = None;

    loop {
        let saved = save_signal.wait().await;
        let now = Instant::now();

        if let Some(until) = backoff_until {
            if now < until {
                log::debug!(
                    "Skipping trend flash save during error backoff ({}s remaining)",
                    (until - now).as_secs()
                );
                continue;
            }
            backoff_until = None;
        }

        let start = Instant::now();
        match persistence.save(&saved) {
            Ok(Some((seq, next_slot))) => {
                let elapsed_ms = start.elapsed().as_millis();
                consecutive_errors = 0;
                log::info!(
                    "Trend saved to flash (seq={}, next_slot={}, utc_min={}, elapsed={} ms)",
                    seq,
                    next_slot,
                    saved.utc_minute,
                    elapsed_ms
                );
            }
            Ok(None) => {}
            Err(err) => {
                let elapsed_ms = start.elapsed().as_millis();
                consecutive_errors = consecutive_errors.saturating_add(1);
                if consecutive_errors >= MAX_CONSECUTIVE_ERRORS {
                    backoff_until = Some(Instant::now() + Duration::from_secs(ERROR_BACKOFF_SECS));
                    log::warn!(
                        "Trend flash save failed ({} consecutive, elapsed={} ms): {:?}; backing off for {}s",
                        consecutive_errors,
                        elapsed_ms,
                        err,
                        ERROR_BACKOFF_SECS
                    );
                } else {
                    log::warn!(
                        "Trend flash save failed ({}/{}, elapsed={} ms): {:?}",
                        consecutive_errors,
                        MAX_CONSECUTIVE_ERRORS,
                        elapsed_ms,
                        err
                    );
                }
            }
        }
    }
}
