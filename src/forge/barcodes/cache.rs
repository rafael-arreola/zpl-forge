//! Lock-light, byte-budgeted barcode cache shared across renders.
//!
//! Uses a `RwLock` over hash-bucketed entries keyed by `(kind, params_hash, data)`
//! so cache hits borrow `&str` and never allocate owned `String` keys or `EncodeHints`.
//! Evicts the oldest entries when either [`MAX_ENTRIES`] or [`MAX_BYTES`] is reached
//! instead of flushing the entire cache wholesale.

#![cfg_attr(not(any(feature = "png", feature = "pdf")), allow(dead_code))]

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, OnceLock, RwLock};

use super::EncodedBarcode;
use crate::ZplResult;
#[cfg(any(feature = "png", feature = "pdf"))]
use crate::engine::Barcode1DKind;

/// Shared symbology discriminator tags for [`CacheKey`].
///
/// Both PNG and PDF backends use these constants (and identical [`ParamsHash`]
/// field ordering) so identical barcodes share a single cache entry across
/// output formats.
#[cfg(any(feature = "png", feature = "pdf"))]
pub(crate) const CACHE_CODE128: u8 = 1;
#[cfg(any(feature = "png", feature = "pdf"))]
pub(crate) const CACHE_BARCODE_1D: u8 = 2;
#[cfg(any(feature = "png", feature = "pdf"))]
pub(crate) const CACHE_CODE39: u8 = 3;
#[cfg(any(feature = "png", feature = "pdf"))]
pub(crate) const CACHE_QRCODE: u8 = 4;
#[cfg(any(feature = "png", feature = "pdf"))]
pub(crate) const CACHE_DATAMATRIX: u8 = 5;
#[cfg(any(feature = "png", feature = "pdf"))]
pub(crate) const CACHE_PDF417: u8 = 6;
#[cfg(any(feature = "png", feature = "pdf"))]
pub(crate) const CACHE_MICROPDF417: u8 = 7;
#[cfg(any(feature = "png", feature = "pdf"))]
pub(crate) const CACHE_AZTEC: u8 = 8;
#[cfg(any(feature = "png", feature = "pdf"))]
pub(crate) const CACHE_GS1_DATABAR: u8 = 9;
#[cfg(any(feature = "png", feature = "pdf"))]
pub(crate) const CACHE_CODABLOCK: u8 = 10;
#[cfg(any(feature = "png", feature = "pdf"))]
pub(crate) const CACHE_CODE49: u8 = 11;
#[cfg(any(feature = "png", feature = "pdf"))]
pub(crate) const CACHE_MAXICODE: u8 = 12;
#[cfg(any(feature = "png", feature = "pdf"))]
pub(crate) const CACHE_TLC39: u8 = 13;

/// Stable discriminator byte for `Barcode1DKind` cache keys shared by all backends.
#[cfg(any(feature = "png", feature = "pdf"))]
#[inline]
pub(crate) const fn barcode_1d_kind_tag(kind: Barcode1DKind) -> u8 {
    match kind {
        Barcode1DKind::Ean13 => 1,
        Barcode1DKind::Ean8 => 2,
        Barcode1DKind::UpcA => 3,
        Barcode1DKind::UpcE => 4,
        Barcode1DKind::Interleaved2of5 => 5,
        Barcode1DKind::Code93 => 6,
        Barcode1DKind::Codabar => 7,
        Barcode1DKind::Msi => 8,
        Barcode1DKind::Postnet => 9,
        Barcode1DKind::GS1DataBar => 10,
        Barcode1DKind::Extension25 => 11,
        Barcode1DKind::Code11 => 12,
        Barcode1DKind::Planet => 13,
        Barcode1DKind::Industrial2of5 => 14,
        Barcode1DKind::Standard2of5 => 15,
        Barcode1DKind::Logmars => 16,
        Barcode1DKind::Plessey => 17,
    }
}

/// Maximum number of cached barcodes.
pub const MAX_ENTRIES: usize = 256;
/// Maximum approximate memory footprint of cached barcodes (8 MiB).
pub const MAX_BYTES: usize = 8 * 1024 * 1024;

/// Zero-allocation lookup key for [`get_or_encode`].
#[derive(Debug, Clone, Copy)]
pub struct CacheKey<'a> {
    /// Symbology discriminator byte.
    pub kind: u8,
    /// Pre-hashed symbology configuration parameters.
    pub params: u64,
    /// Raw payload string borrowed directly from the caller.
    pub data: &'a str,
}

impl<'a> CacheKey<'a> {
    /// Builds a cache key from a symbology tag, configuration hash, and payload.
    #[inline]
    pub const fn new(kind: u8, params: u64, data: &'a str) -> Self {
        Self { kind, params, data }
    }

    /// Computes a deterministic 64-bit FNV-1a bucket hash without allocating.
    #[inline]
    pub fn bucket_hash(&self) -> u64 {
        let mut h = 0xcbf29ce484222325u64;
        h ^= u64::from(self.kind);
        h = h.wrapping_mul(0x100000001b3);
        h ^= self.params;
        h = h.wrapping_mul(0x100000001b3);
        for &b in self.data.as_bytes() {
            h ^= u64::from(b);
            h = h.wrapping_mul(0x100000001b3);
        }
        h
    }
}

/// FNV-1a helper for building compact `params` hashes without `std::hash` randomization.
#[derive(Debug, Clone, Copy)]
pub struct ParamsHash(u64);

impl Default for ParamsHash {
    fn default() -> Self {
        Self(0xcbf29ce484222325)
    }
}

impl ParamsHash {
    /// Creates a new hasher.
    #[inline]
    pub const fn new() -> Self {
        Self(0xcbf29ce484222325)
    }

    /// Feeds a byte slice into the hash.
    #[inline]
    pub fn write_bytes(&mut self, bytes: &[u8]) {
        for &b in bytes {
            self.0 ^= u64::from(b);
            self.0 = self.0.wrapping_mul(0x100000001b3);
        }
    }

    /// Feeds a `u32`.
    #[inline]
    pub fn write_u32(&mut self, v: u32) {
        self.write_bytes(&v.to_le_bytes());
    }

    /// Feeds a `char`.
    #[inline]
    pub fn write_char(&mut self, c: char) {
        self.write_u32(c as u32);
    }

    /// Feeds a `bool`.
    #[inline]
    pub fn write_bool(&mut self, b: bool) {
        self.write_bytes(&[u8::from(b)]);
    }

    /// Feeds an `Option<u32>`.
    #[inline]
    pub fn write_opt_u32(&mut self, v: Option<u32>) {
        match v {
            Some(x) => {
                self.write_bytes(&[1]);
                self.write_u32(x);
            }
            None => self.write_bytes(&[0]),
        }
    }

    /// Feeds an `Option<char>`.
    #[inline]
    pub fn write_opt_char(&mut self, v: Option<char>) {
        match v {
            Some(x) => {
                self.write_bytes(&[1]);
                self.write_char(x);
            }
            None => self.write_bytes(&[0]),
        }
    }

    /// Feeds an `f32` via its canonical bit pattern (normalizing `-0.0`).
    #[inline]
    pub fn write_f32(&mut self, v: f32) {
        let bits = if v == 0.0 { 0u32 } else { v.to_bits() };
        self.write_u32(bits);
    }

    /// Returns the finalized 64-bit hash.
    #[inline]
    pub const fn finish(self) -> u64 {
        self.0
    }
}

struct CacheEntry {
    kind: u8,
    params: u64,
    data: Box<str>,
    value: Arc<EncodedBarcode>,
    bytes: usize,
    seq: u64,
}

struct CacheState {
    buckets: HashMap<u64, Vec<CacheEntry>>,
    entry_count: usize,
    total_bytes: usize,
}

impl CacheState {
    fn new() -> Self {
        Self {
            buckets: HashMap::new(),
            entry_count: 0,
            total_bytes: 0,
        }
    }

    fn get(&self, hash: u64, key: CacheKey<'_>) -> Option<Arc<EncodedBarcode>> {
        let bucket = self.buckets.get(&hash)?;
        bucket
            .iter()
            .find(|e| e.kind == key.kind && e.params == key.params && e.data.as_ref() == key.data)
            .map(|e| e.value.clone())
    }

    fn insert(&mut self, hash: u64, key: CacheKey<'_>, value: Arc<EncodedBarcode>, seq: u64) {
        let bytes = key.data.len() + value.approx_bytes() + std::mem::size_of::<CacheEntry>();

        // Never cache a single oversized entry that exceeds the whole byte budget.
        if bytes > MAX_BYTES {
            return;
        }

        // Replace existing entry if a concurrent writer beat us.
        if let Some(bucket) = self.buckets.get_mut(&hash)
            && let Some(existing) = bucket.iter_mut().find(|e| {
                e.kind == key.kind && e.params == key.params && e.data.as_ref() == key.data
            })
        {
            self.total_bytes = self.total_bytes.saturating_sub(existing.bytes);
            existing.value = value;
            existing.bytes = bytes;
            existing.seq = seq;
            self.total_bytes = self.total_bytes.saturating_add(bytes);
            return;
        }

        // Evict oldest entries incrementally until within both caps.
        while self.entry_count >= MAX_ENTRIES || self.total_bytes.saturating_add(bytes) > MAX_BYTES
        {
            if !self.evict_oldest() {
                break;
            }
        }

        let entry = CacheEntry {
            kind: key.kind,
            params: key.params,
            data: key.data.into(),
            value,
            bytes,
            seq,
        };
        self.buckets.entry(hash).or_default().push(entry);
        self.entry_count += 1;
        self.total_bytes = self.total_bytes.saturating_add(bytes);
    }

    fn evict_oldest(&mut self) -> bool {
        let mut oldest: Option<(u64, usize, u64)> = None;
        for (&hash, bucket) in &self.buckets {
            for (idx, entry) in bucket.iter().enumerate() {
                if oldest.is_none_or(|(_, _, best_seq)| entry.seq < best_seq) {
                    oldest = Some((hash, idx, entry.seq));
                }
            }
        }
        let Some((hash, idx, _)) = oldest else {
            return false;
        };
        if let Some(bucket) = self.buckets.get_mut(&hash) {
            let removed = bucket.swap_remove(idx);
            self.entry_count = self.entry_count.saturating_sub(1);
            self.total_bytes = self.total_bytes.saturating_sub(removed.bytes);
            if bucket.is_empty() {
                self.buckets.remove(&hash);
            }
            return true;
        }
        false
    }
}

/// Snapshot of cache occupancy for diagnostics and tests.
#[cfg(test)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CacheStats {
    /// Current number of cached entries.
    pub entries: usize,
    /// Approximate memory occupied by cached entries in bytes.
    pub bytes: usize,
}

fn global_cache() -> &'static RwLock<CacheState> {
    static CACHE: OnceLock<RwLock<CacheState>> = OnceLock::new();
    CACHE.get_or_init(|| RwLock::new(CacheState::new()))
}

fn next_seq() -> u64 {
    static SEQ: AtomicU64 = AtomicU64::new(1);
    SEQ.fetch_add(1, Ordering::Relaxed)
}

/// Looks up `key` under a shared read lock without allocating; on a miss,
/// invokes `encode`, caches the result (subject to [`MAX_ENTRIES`] and
/// [`MAX_BYTES`]), and returns an `Arc<EncodedBarcode>`.
pub fn get_or_encode<F>(key: CacheKey<'_>, encode: F) -> ZplResult<Arc<EncodedBarcode>>
where
    F: FnOnce() -> ZplResult<EncodedBarcode>,
{
    let hash = key.bucket_hash();
    if let Ok(guard) = global_cache().read()
        && let Some(hit) = guard.get(hash, key)
    {
        return Ok(hit);
    }

    let encoded = Arc::new(encode()?);
    if let Ok(mut guard) = global_cache().write() {
        guard.insert(hash, key, encoded.clone(), next_seq());
    }
    Ok(encoded)
}

/// Returns the current occupancy of the global barcode cache.
#[cfg(test)]
pub fn stats() -> CacheStats {
    global_cache()
        .read()
        .map(|g| CacheStats {
            entries: g.entry_count,
            bytes: g.total_bytes,
        })
        .unwrap_or(CacheStats {
            entries: 0,
            bytes: 0,
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::forge::barcodes::BarcodeGeometry;

    fn dummy_barcode(payload_len: usize) -> EncodedBarcode {
        EncodedBarcode {
            geometry: BarcodeGeometry::BitGrid(crate::forge::barcodes::BitGrid::new(
                payload_len.max(1),
                1,
            )),
            hri: None,
        }
    }

    #[test]
    fn cache_hit_does_not_reinvoke_encoder() {
        let mut calls = 0usize;
        let key = CacheKey::new(250, 42, "cache-hit-test-unique");
        let a = get_or_encode(key, || {
            calls += 1;
            Ok(dummy_barcode(8))
        })
        .unwrap();
        let b = get_or_encode(key, || {
            calls += 1;
            Ok(dummy_barcode(16))
        })
        .unwrap();
        assert_eq!(calls, 1);
        assert!(Arc::ptr_eq(&a, &b));
    }

    #[test]
    fn local_cache_evicts_oldest_at_max_entries() {
        let mut state = CacheState::new();
        for i in 0..(MAX_ENTRIES + 10) {
            let data = format!("evict-{i}");
            let key = CacheKey::new(251, i as u64, &data);
            state.insert(
                key.bucket_hash(),
                key,
                Arc::new(dummy_barcode(4)),
                i as u64 + 1,
            );
        }
        assert_eq!(state.entry_count, MAX_ENTRIES);
        assert!(state.total_bytes <= MAX_BYTES);
        // Oldest entries (0..10) were evicted; newest entry is still present.
        let old_key = CacheKey::new(251, 0, "evict-0");
        assert!(state.get(old_key.bucket_hash(), old_key).is_none());
        let new_data = format!("evict-{}", MAX_ENTRIES + 9);
        let new_key = CacheKey::new(251, (MAX_ENTRIES + 9) as u64, &new_data);
        assert!(state.get(new_key.bucket_hash(), new_key).is_some());
    }

    #[test]
    fn local_cache_respects_byte_budget() {
        let mut state = CacheState::new();
        let big = 2 * 1024 * 1024; // 2 MiB of grid bits -> fits at most 3-4 entries in 8 MiB
        for i in 0..6u64 {
            let data = format!("big-{i}");
            let key = CacheKey::new(252, i, &data);
            let val = Arc::new(EncodedBarcode {
                geometry: BarcodeGeometry::BitGrid(crate::forge::barcodes::BitGrid {
                    width: big * 8,
                    height: 1,
                    bits: vec![0u8; big],
                }),
                hri: None,
            });
            state.insert(key.bucket_hash(), key, val, i + 1);
        }
        assert!(state.total_bytes <= MAX_BYTES);
        assert!(state.entry_count <= 4);
        assert!(state.entry_count >= 1);
    }
}
