//! Security limits, raster dimension validation, color parsing, and bounded LRU caching.

#[cfg(any(feature = "png", feature = "pdf", test))]
use std::collections::HashMap;
#[cfg(any(feature = "png", feature = "pdf", test))]
use std::hash::Hash;

use crate::{ZplError, ZplResult};

/// Maximum permitted raster dimension (width or height) in pixels/dots.
pub(crate) const MAX_RASTER_DIM: u32 = 8192;

/// Maximum permitted decoded bitmap buffer size (10 MiB).
pub(crate) const MAX_BITMAP_BYTES: usize = 10 * 1024 * 1024;

/// Validates that raster dimensions are non-zero and do not exceed [`MAX_RASTER_DIM`].
pub(crate) fn validate_raster_dimensions(width: u32, height: u32) -> ZplResult<()> {
    if width == 0 || height == 0 {
        return Err(ZplError::ImageError(
            "Image dimensions must be positive".into(),
        ));
    }
    if width > MAX_RASTER_DIM || height > MAX_RASTER_DIM {
        return Err(ZplError::SecurityLimitExceeded(format!(
            "Image dimensions {width}x{height} exceed {MAX_RASTER_DIM}x{MAX_RASTER_DIM}"
        )));
    }
    Ok(())
}

/// Computes the byte size of a 1-bpp packed bitmap, enforcing [`MAX_RASTER_DIM`] and [`MAX_BITMAP_BYTES`].
pub(crate) fn bitmap_size(width: u32, height: u32) -> ZplResult<usize> {
    validate_raster_dimensions(width, height)?;
    let size = (width.div_ceil(8) as usize)
        .checked_mul(height as usize)
        .filter(|&size| size <= MAX_BITMAP_BYTES)
        .ok_or_else(|| ZplError::SecurityLimitExceeded("Bitmap exceeds 10 MiB".into()))?;
    Ok(size)
}

/// Parses an optional `#RGB` / `RGB` / `#RRGGBB` / `RRGGBB` hex color, defaulting to black.
pub(crate) fn parse_hex_color(color: Option<&str>) -> ZplResult<[u8; 3]> {
    let Some(color) = color else {
        return Ok([0, 0, 0]);
    };
    let hex = color.strip_prefix('#').unwrap_or(color).as_bytes();
    if !matches!(hex.len(), 3 | 6) || !hex.iter().all(u8::is_ascii_hexdigit) {
        return Err(ZplError::BackendError(format!(
            "Invalid RGB hex color: {color}"
        )));
    }
    let nibble = |c: u8| {
        if c.is_ascii_digit() {
            c - b'0'
        } else {
            c.to_ascii_uppercase() - b'A' + 10
        }
    };
    Ok(if hex.len() == 3 {
        [
            nibble(hex[0]) * 17,
            nibble(hex[1]) * 17,
            nibble(hex[2]) * 17,
        ]
    } else {
        [
            (nibble(hex[0]) << 4) | nibble(hex[1]),
            (nibble(hex[2]) << 4) | nibble(hex[3]),
            (nibble(hex[4]) << 4) | nibble(hex[5]),
        ]
    })
}

#[cfg(any(feature = "png", feature = "pdf", test))]
struct LruEntry<V> {
    value: V,
    byte_size: usize,
    last_used: u64,
}

/// Byte- and entry-bounded LRU cache with touch-on-get eviction.
#[cfg(any(feature = "png", feature = "pdf", test))]
pub(crate) struct BoundedLruCache<K, V> {
    entries: HashMap<K, LruEntry<V>>,
    total_bytes: usize,
    max_bytes: usize,
    max_entries: usize,
    clock: u64,
}

#[cfg(any(feature = "png", feature = "pdf", test))]
impl<K: Eq + Hash + Clone, V> BoundedLruCache<K, V> {
    /// Creates an empty cache capped at `max_bytes` total payload bytes and `max_entries` items.
    pub(crate) fn new(max_bytes: usize, max_entries: usize) -> Self {
        Self {
            entries: HashMap::new(),
            total_bytes: 0,
            max_bytes,
            max_entries,
            clock: 1,
        }
    }

    /// Returns the number of cached entries.
    #[cfg(test)]
    pub(crate) fn len(&self) -> usize {
        self.entries.len()
    }

    /// Returns the tracked total byte footprint of all cached entries.
    #[cfg(test)]
    pub(crate) fn total_bytes(&self) -> usize {
        self.total_bytes
    }

    /// Looks up `key`, marking it as most recently used on hit.
    pub(crate) fn get(&mut self, key: &K) -> Option<V>
    where
        V: Clone,
    {
        let entry = self.entries.get_mut(key)?;
        let tick = self.clock;
        self.clock = self.clock.wrapping_add(1);
        entry.last_used = tick;
        Some(entry.value.clone())
    }

    /// Inserts `value` with accounted size `byte_size`, evicting LRU entries as needed.
    ///
    /// Entries exceeding `max_bytes` (or when `max_entries == 0`) are skipped without evicting
    /// existing cache entries.
    pub(crate) fn insert_with_size(&mut self, key: K, value: V, byte_size: usize) {
        if self.max_entries == 0 || byte_size > self.max_bytes {
            return;
        }
        if let Some(existing) = self.entries.remove(&key) {
            self.total_bytes = self.total_bytes.saturating_sub(existing.byte_size);
        }
        while !self.entries.is_empty()
            && (self.entries.len() >= self.max_entries
                || self.total_bytes.saturating_add(byte_size) > self.max_bytes)
        {
            let Some(victim_key) = self
                .entries
                .iter()
                .min_by_key(|(_, e)| e.last_used)
                .map(|(k, _)| k.clone())
            else {
                break;
            };
            if let Some(victim) = self.entries.remove(&victim_key) {
                self.total_bytes = self.total_bytes.saturating_sub(victim.byte_size);
            }
        }
        let tick = self.clock;
        self.clock = self.clock.wrapping_add(1);
        self.total_bytes = self.total_bytes.saturating_add(byte_size);
        self.entries.insert(
            key,
            LruEntry {
                value,
                byte_size,
                last_used: tick,
            },
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bounded_lru_cache_byte_cap_and_touch_ordering() {
        let mut cache = BoundedLruCache::new(10, 16);
        cache.insert_with_size("a", 1, 4);
        cache.insert_with_size("b", 2, 4);
        assert_eq!(cache.len(), 2);
        assert_eq!(cache.total_bytes(), 8);

        // Touch "a" so "b" becomes LRU.
        assert_eq!(cache.get(&"a"), Some(1));

        cache.insert_with_size("c", 3, 4);
        assert_eq!(cache.len(), 2);
        assert_eq!(cache.total_bytes(), 8);
        assert_eq!(cache.get(&"b"), None);
        assert_eq!(cache.get(&"a"), Some(1));
        assert_eq!(cache.get(&"c"), Some(3));
    }

    #[test]
    fn bounded_lru_cache_entry_cap_eviction() {
        let mut cache = BoundedLruCache::new(1024, 2);
        cache.insert_with_size("a", 1, 4);
        cache.insert_with_size("b", 2, 4);
        assert_eq!(cache.get(&"a"), Some(1));

        cache.insert_with_size("c", 3, 4);
        assert_eq!(cache.len(), 2);
        assert_eq!(cache.total_bytes(), 8);
        assert_eq!(cache.get(&"b"), None);
        assert_eq!(cache.get(&"a"), Some(1));
        assert_eq!(cache.get(&"c"), Some(3));
    }

    #[test]
    fn bounded_lru_cache_rejects_oversized_entry_without_evicting() {
        let mut cache = BoundedLruCache::new(8, 4);
        cache.insert_with_size("a", 1, 4);
        cache.insert_with_size("b", 2, 4);

        cache.insert_with_size("huge", 99, 9);
        assert_eq!(cache.get(&"huge"), None);
        assert_eq!(cache.len(), 2);
        assert_eq!(cache.total_bytes(), 8);
        assert_eq!(cache.get(&"a"), Some(1));
        assert_eq!(cache.get(&"b"), Some(2));

        let mut zero_cap = BoundedLruCache::new(16, 0);
        zero_cap.insert_with_size("x", 1, 1);
        assert_eq!(zero_cap.len(), 0);
        assert_eq!(zero_cap.total_bytes(), 0);
    }

    #[test]
    fn bounded_lru_cache_overwrite_replaces_byte_accounting() {
        let mut cache = BoundedLruCache::new(8, 4);
        cache.insert_with_size("a", 1, 4);
        cache.insert_with_size("a", 2, 6);
        assert_eq!(cache.len(), 1);
        assert_eq!(cache.total_bytes(), 6);
        assert_eq!(cache.get(&"a"), Some(2));
    }
}
