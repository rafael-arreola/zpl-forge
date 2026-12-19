//! Bounded LRU cache for decoded and resized `^GIC` color images.

use std::collections::hash_map::DefaultHasher;
use std::hash::Hasher;
use std::sync::{Arc, Mutex, OnceLock};

use image::{GrayImage, RgbImage};

use super::canvas::is_gray_rgb_image;
use crate::ZplResult;
use crate::forge::{decode_color_image, validate_raster_dimensions};
use crate::limits::BoundedLruCache;

/// Maximum approximate byte footprint of cached `^GIC` images (16 MiB).
const GIC_CACHE_MAX_BYTES: usize = 16 * 1024 * 1024;
/// Maximum number of cached `^GIC` entries.
const GIC_CACHE_MAX_ENTRIES: usize = 64;

/// Compact lookup key for decoded and resized `^GIC` images.
///
/// Never stores raw base64 payloads as keys.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(super) struct GicCacheKey {
    fnv_hash: u64,
    std_hash: u64,
    data_len: usize,
    target_w: u32,
    target_h: u32,
}

impl GicCacheKey {
    pub(super) fn compute(data: &str, target_w: u32, target_h: u32) -> Self {
        let bytes = data.as_bytes();
        let mut fnv: u64 = 0xcbf29ce484222325;
        for &b in bytes {
            fnv ^= u64::from(b);
            fnv = fnv.wrapping_mul(0x100000001b3);
        }
        let mut hasher = DefaultHasher::new();
        hasher.write(bytes);
        Self {
            fnv_hash: fnv,
            std_hash: hasher.finish(),
            data_len: bytes.len(),
            target_w,
            target_h,
        }
    }
}

/// Decoded and resized `^GIC` image stored in minimal channel format.
pub(super) enum CachedGicImage {
    Gray(GrayImage),
    Rgb(RgbImage),
}

impl CachedGicImage {
    fn from_rgb(img: RgbImage) -> Self {
        if is_gray_rgb_image(&img) {
            let (w, h) = img.dimensions();
            let raw = img.into_raw();
            let mut gray = Vec::with_capacity(raw.len() / 3);
            for p in raw.as_chunks::<3>().0 {
                gray.push(p[0]);
            }
            Self::Gray(GrayImage::from_raw(w, h, gray).expect("gray buffer size matches dims"))
        } else {
            Self::Rgb(img)
        }
    }

    fn byte_size(&self) -> usize {
        match self {
            Self::Gray(img) => img.as_raw().len(),
            Self::Rgb(img) => img.as_raw().len(),
        }
    }
}

pub(super) struct GicCache {
    inner: BoundedLruCache<GicCacheKey, Arc<CachedGicImage>>,
}

impl GicCache {
    pub(super) fn new(max_bytes: usize, max_entries: usize) -> Self {
        Self {
            inner: BoundedLruCache::new(max_bytes, max_entries),
        }
    }

    pub(super) fn get(&mut self, key: &GicCacheKey) -> Option<Arc<CachedGicImage>> {
        self.inner.get(key)
    }

    pub(super) fn insert(&mut self, key: GicCacheKey, image: Arc<CachedGicImage>) {
        let byte_size = image.byte_size();
        self.inner.insert_with_size(key, image, byte_size);
    }

    #[cfg(test)]
    pub(super) fn len(&self) -> usize {
        self.inner.len()
    }

    #[cfg(test)]
    pub(super) fn total_bytes(&self) -> usize {
        self.inner.total_bytes()
    }
}

fn global_gic_cache() -> &'static Mutex<GicCache> {
    static CACHE: OnceLock<Mutex<GicCache>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(GicCache::new(GIC_CACHE_MAX_BYTES, GIC_CACHE_MAX_ENTRIES)))
}

pub(super) fn decode_resize_gic_cached(
    data: &str,
    width: u32,
    height: u32,
) -> ZplResult<Arc<CachedGicImage>> {
    let trimmed = data.trim();
    let key = GicCacheKey::compute(trimmed, width, height);
    if let Ok(mut cache) = global_gic_cache().lock()
        && let Some(hit) = cache.get(&key)
    {
        return Ok(hit);
    }

    let img = decode_color_image(trimmed)?;
    let (orig_w, orig_h) = img.dimensions();
    validate_raster_dimensions(orig_w, orig_h)?;
    let (target_w, target_h) = match (width, height) {
        (0, 0) => (orig_w, orig_h),
        (w, 0) => {
            let h = (orig_h as f64 * (w as f64 / orig_w as f64)).round() as u32;
            (w, h)
        }
        (0, h) => {
            let w = (orig_w as f64 * (h as f64 / orig_h as f64)).round() as u32;
            (w, h)
        }
        (w, h) => (w, h),
    };
    validate_raster_dimensions(target_w, target_h)?;
    let resized_img = if target_w != orig_w || target_h != orig_h {
        image::imageops::resize(
            &img,
            target_w,
            target_h,
            image::imageops::FilterType::Lanczos3,
        )
    } else {
        img
    };

    let cached = Arc::new(CachedGicImage::from_rgb(resized_img));
    if let Ok(mut cache) = global_gic_cache().lock() {
        cache.insert(key, Arc::clone(&cached));
    }
    Ok(cached)
}
