//! Bounded LRU cache and bitmap conversion helpers for `^GIC` -> `^GFA`.

use super::MonochromeMode;
use crate::ZplResult;

#[cfg(any(feature = "png", feature = "pdf"))]
const GIC_CACHE_MAX_ENTRIES: usize = 128;

#[cfg(any(feature = "png", feature = "pdf"))]
const GIC_CACHE_MAX_BYTES: usize = 16 * 1024 * 1024; // 16 MiB total output budget

#[cfg(any(feature = "png", feature = "pdf", test))]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
struct ImageCacheKey {
    width: u32,
    height: u32,
    mode: MonochromeMode,
    data_len: usize,
    fnv_hash: u64,
    sip_hash: u64,
}

#[cfg(any(feature = "png", feature = "pdf", test))]
impl ImageCacheKey {
    fn new(width: u32, height: u32, mode: MonochromeMode, data: &str) -> Self {
        use std::collections::hash_map::DefaultHasher;
        use std::hash::{Hash as _, Hasher as _};

        let bytes = data.as_bytes();

        // FNV-1a 64-bit hash
        let mut fnv: u64 = 0xcbf29ce484222325;
        for &b in bytes {
            fnv ^= u64::from(b);
            fnv = fnv.wrapping_mul(0x100000001b3);
        }

        // Independent SipHash via std DefaultHasher
        let mut hasher = DefaultHasher::new();
        bytes.hash(&mut hasher);
        let sip = hasher.finish();

        Self {
            width,
            height,
            mode,
            data_len: bytes.len(),
            fnv_hash: fnv,
            sip_hash: sip,
        }
    }
}

#[cfg(any(feature = "png", feature = "pdf", test))]
struct GfaCache {
    inner: crate::limits::BoundedLruCache<ImageCacheKey, std::sync::Arc<String>>,
}

#[cfg(any(feature = "png", feature = "pdf", test))]
impl GfaCache {
    fn new(max_bytes: usize, max_entries: usize) -> Self {
        Self {
            inner: crate::limits::BoundedLruCache::new(max_bytes, max_entries),
        }
    }

    fn get(&mut self, key: &ImageCacheKey) -> Option<std::sync::Arc<String>> {
        self.inner.get(key)
    }

    fn insert(&mut self, key: ImageCacheKey, value: std::sync::Arc<String>) {
        let entry_bytes = value.len();
        self.inner.insert_with_size(key, value, entry_bytes);
    }

    #[cfg(test)]
    fn len(&self) -> usize {
        self.inner.len()
    }

    #[cfg(test)]
    fn total_bytes(&self) -> usize {
        self.inner.total_bytes()
    }
}

#[cfg(any(feature = "png", feature = "pdf"))]
pub(super) fn convert_custom_image_to_gfa(
    width: u32,
    height: u32,
    base64_data: &str,
    mode: MonochromeMode,
) -> ZplResult<std::sync::Arc<String>> {
    use std::sync::{Arc, Mutex, OnceLock};

    fn cache() -> &'static Mutex<GfaCache> {
        static CACHE: OnceLock<Mutex<GfaCache>> = OnceLock::new();
        CACHE.get_or_init(|| Mutex::new(GfaCache::new(GIC_CACHE_MAX_BYTES, GIC_CACHE_MAX_ENTRIES)))
    }

    let trimmed = base64_data.trim();
    let key = ImageCacheKey::new(width, height, mode, trimmed);

    if let Ok(mut guard) = cache().lock()
        && let Some(hit) = guard.get(&key)
    {
        return Ok(hit);
    }

    crate::forge::validate_raster_dimensions(width.max(1), height.max(1))?;
    let rgb = decode_image_over_white(trimmed)?;
    let (orig_w, orig_h) = rgb.dimensions();
    crate::forge::validate_raster_dimensions(orig_w, orig_h)?;

    let (target_w, target_h) = match (width, height) {
        (0, 0) => (orig_w, orig_h),
        (w, 0) => {
            let h = (orig_h as f64 * (w as f64 / orig_w as f64))
                .round()
                .max(1.0) as u32;
            (w, h)
        }
        (0, h) => {
            let w = (orig_w as f64 * (h as f64 / orig_h as f64))
                .round()
                .max(1.0) as u32;
            (w, h)
        }
        (w, h) => (w, h),
    };

    crate::forge::validate_raster_dimensions(target_w, target_h)?;
    let total_bytes = crate::forge::bitmap_size(target_w, target_h)?;

    let final_img = if target_w != orig_w || target_h != orig_h {
        image::imageops::resize(
            &rgb,
            target_w,
            target_h,
            image::imageops::FilterType::Lanczos3,
        )
    } else {
        rgb
    };

    let bytes_per_row = target_w.div_ceil(8) as usize;
    let bitmap = binarize_rgb(
        &final_img,
        target_w,
        target_h,
        bytes_per_row,
        total_bytes,
        mode,
    );
    let encoded = encode_zpl_bitmap(&bitmap, bytes_per_row, target_h as usize);
    let gfa = Arc::new(format!(
        "^GFA,{total_bytes},{total_bytes},{bytes_per_row},{encoded}"
    ));

    if let Ok(mut guard) = cache().lock() {
        guard.insert(key, gfa.clone());
    }

    Ok(gfa)
}

/// Decodes a Base64 PNG/JPEG image with the crate's security limits and composites
/// any alpha channel onto a white thermal-paper background (`#FFFFFF`).
#[cfg(any(feature = "png", feature = "pdf"))]
fn decode_image_over_white(data: &str) -> ZplResult<image::RgbImage> {
    use base64::{Engine as _, engine::general_purpose};

    if data.len() > crate::tools::MAX_DECODED_SIZE.div_ceil(3) * 4 {
        return Err(crate::ZplError::SecurityLimitExceeded(
            "Encoded image exceeds 10 MiB of binary data".into(),
        ));
    }
    let bytes = general_purpose::STANDARD.decode(data).map_err(|error| {
        crate::ZplError::ImageError(format!("Failed to decode base64: {error}"))
    })?;
    if bytes.len() > crate::tools::MAX_DECODED_SIZE {
        return Err(crate::ZplError::SecurityLimitExceeded(
            "Encoded image binary data exceeds 10 MiB".into(),
        ));
    }

    let mut reader = image::ImageReader::new(std::io::Cursor::new(bytes))
        .with_guessed_format()
        .map_err(|error| {
            crate::ZplError::ImageError(format!("Failed to identify image: {error}"))
        })?;
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(crate::forge::MAX_IMAGE_DIMENSION);
    limits.max_image_height = Some(crate::forge::MAX_IMAGE_DIMENSION);
    limits.max_alloc = Some(u64::from(crate::forge::MAX_IMAGE_DIMENSION).pow(2) * 4);
    reader.limits(limits);

    let decoded = reader
        .decode()
        .map_err(|error| crate::ZplError::ImageError(format!("Failed to decode image: {error}")))?;
    crate::forge::validate_raster_dimensions(decoded.width(), decoded.height())?;

    if !decoded.color().has_alpha() {
        return Ok(decoded.to_rgb8());
    }

    let rgba = decoded.to_rgba8();
    let (w, h) = rgba.dimensions();
    let mut rgb = image::RgbImage::new(w, h);
    for (x, y, px) in rgba.enumerate_pixels() {
        let a = u32::from(px.0[3]);
        let out_px = if a == 255 {
            image::Rgb([px.0[0], px.0[1], px.0[2]])
        } else if a == 0 {
            image::Rgb([255, 255, 255])
        } else {
            let inv = 255 - a;
            let blend = |c: u8| ((u32::from(c) * a + 255 * inv + 127) / 255) as u8;
            image::Rgb([blend(px.0[0]), blend(px.0[1]), blend(px.0[2])])
        };
        rgb.put_pixel(x, y, out_px);
    }
    Ok(rgb)
}

#[cfg(any(feature = "png", feature = "pdf"))]
fn binarize_rgb(
    img: &image::RgbImage,
    width: u32,
    height: u32,
    bytes_per_row: usize,
    total_bytes: usize,
    mode: MonochromeMode,
) -> Vec<u8> {
    let mut bitmap = vec![0u8; total_bytes];
    let w = width as usize;
    let h = height as usize;

    match mode {
        MonochromeMode::Threshold(threshold) => {
            let thr = u32::from(threshold);
            for (y, row) in img.rows().enumerate() {
                let row_offset = y * bytes_per_row;
                for (x, px) in row.enumerate() {
                    if super::rgb_luma(px.0[0], px.0[1], px.0[2]) < thr {
                        bitmap[row_offset + (x / 8)] |= 1 << (7 - (x % 8));
                    }
                }
            }
        }
        MonochromeMode::FloydSteinberg => {
            let mut luma = Vec::with_capacity(w * h);
            for px in img.pixels() {
                luma.push(super::rgb_luma(px.0[0], px.0[1], px.0[2]) as f32);
            }

            for y in 0..h {
                let row_offset = y * bytes_per_row;
                for x in 0..w {
                    let idx = y * w + x;
                    let old = luma[idx];
                    let new = if old < 128.0 { 0.0 } else { 255.0 };
                    if new == 0.0 {
                        bitmap[row_offset + (x / 8)] |= 1 << (7 - (x % 8));
                    }
                    let err = old - new;
                    if x + 1 < w {
                        luma[idx + 1] += err * (7.0 / 16.0);
                    }
                    if y + 1 < h {
                        if x > 0 {
                            luma[idx + w - 1] += err * (3.0 / 16.0);
                        }
                        luma[idx + w] += err * (5.0 / 16.0);
                        if x + 1 < w {
                            luma[idx + w + 1] += err * (1.0 / 16.0);
                        }
                    }
                }
            }
        }
    }

    bitmap
}

/// Encodes a 1-bit packed bitmap using ZPL II ASCII-hex compression (`G..Y`, `g..z`,
/// row repeat `:`, and trailing-zero `,` / trailing-one `!` terminators).
#[cfg(any(feature = "png", feature = "pdf"))]
fn encode_zpl_bitmap(bitmap: &[u8], bytes_per_row: usize, height: usize) -> String {
    let mut encoded = String::new();
    let mut prev_row: Option<&[u8]> = None;

    for y in 0..height {
        let row = &bitmap[y * bytes_per_row..(y + 1) * bytes_per_row];
        if prev_row == Some(row) {
            encoded.push(':');
            continue;
        }
        prev_row = Some(row);

        let trailing_zeros = row.iter().rev().take_while(|&&b| b == 0x00).count();
        let trailing_ones = row.iter().rev().take_while(|&&b| b == 0xFF).count();

        // Only emit `,` or `!` when a non-empty prefix precedes it so every ZPL
        // decoder (hardware, Labelary, and `tools::zpl_decode`) agrees on row boundaries.
        if trailing_zeros > 0 && trailing_zeros < bytes_per_row {
            push_hex_rle(&mut encoded, &row[..bytes_per_row - trailing_zeros]);
            encoded.push(',');
        } else if trailing_ones > 0 && trailing_ones < bytes_per_row {
            push_hex_rle(&mut encoded, &row[..bytes_per_row - trailing_ones]);
            encoded.push('!');
        } else {
            push_hex_rle(&mut encoded, row);
        }
    }

    encoded
}

#[cfg(any(feature = "png", feature = "pdf"))]
fn push_hex_rle(out: &mut String, bytes: &[u8]) {
    const HEX_UPPER: &[u8; 16] = b"0123456789ABCDEF";
    let nibble_count = bytes.len() * 2;
    let nibble_at = |idx: usize| -> u8 {
        let byte = bytes[idx / 2];
        if idx.is_multiple_of(2) {
            HEX_UPPER[(byte >> 4) as usize]
        } else {
            HEX_UPPER[(byte & 0x0F) as usize]
        }
    };

    let mut i = 0;
    while i < nibble_count {
        let ch = nibble_at(i);
        let mut count = 1usize;
        while i + count < nibble_count && nibble_at(i + count) == ch && count < 400 {
            count += 1;
        }

        if count > 1 {
            let mut remaining = count;
            while remaining >= 20 {
                let factor = (remaining / 20).min(20);
                out.push((b'g' + (factor as u8) - 1) as char);
                remaining -= factor * 20;
            }
            if remaining > 0 {
                out.push((b'G' + (remaining as u8) - 1) as char);
            }
        }
        out.push(ch as char);
        i += count;
    }
}

#[cfg(not(any(feature = "png", feature = "pdf")))]
pub(super) fn convert_custom_image_to_gfa(
    _width: u32,
    _height: u32,
    _base64_data: &str,
    _mode: MonochromeMode,
) -> ZplResult<std::sync::Arc<String>> {
    Err(crate::ZplError::ImageError(
        "Converting ^GIC to ^GFA requires the `png` or `pdf` feature (image/base64 support)".into(),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gic_cache_key_is_compact_and_distinguishes_inputs() {
        let k1 = ImageCacheKey::new(100, 50, MonochromeMode::Threshold(128), "AAAA");
        let k2 = ImageCacheKey::new(100, 50, MonochromeMode::Threshold(128), "AAAB");
        let k3 = ImageCacheKey::new(100, 50, MonochromeMode::FloydSteinberg, "AAAA");
        let k4 = ImageCacheKey::new(101, 50, MonochromeMode::Threshold(128), "AAAA");
        let k1_dup = ImageCacheKey::new(100, 50, MonochromeMode::Threshold(128), "AAAA");

        assert_eq!(k1, k1_dup);
        assert_ne!(k1, k2);
        assert_ne!(k1, k3);
        assert_ne!(k1, k4);
        assert!(std::mem::size_of::<ImageCacheKey>() <= 48);
    }

    #[test]
    fn gic_cache_enforces_byte_budget_and_lru_eviction() {
        use std::sync::Arc;

        let mut cache = GfaCache::new(10, 128);
        let k1 = ImageCacheKey::new(1, 1, MonochromeMode::Threshold(128), "one");
        let k2 = ImageCacheKey::new(2, 1, MonochromeMode::Threshold(128), "two");
        let k3 = ImageCacheKey::new(3, 1, MonochromeMode::Threshold(128), "three");
        let huge = ImageCacheKey::new(4, 1, MonochromeMode::Threshold(128), "huge");

        cache.insert(k1, Arc::new("1111".into())); // 4 bytes
        cache.insert(k2, Arc::new("2222".into())); // 8 bytes total
        assert_eq!(cache.len(), 2);
        assert_eq!(cache.total_bytes(), 8);

        // Touch k1 so k2 becomes the least recently used entry.
        assert_eq!(cache.get(&k1).as_deref().map(String::as_str), Some("1111"));

        // Inserting 4 bytes exceeds budget 10, so k2 must be evicted while k1 stays.
        cache.insert(k3, Arc::new("3333".into()));
        assert_eq!(cache.len(), 2);
        assert_eq!(cache.total_bytes(), 8);
        assert!(cache.get(&k2).is_none());
        assert!(cache.get(&k1).is_some());
        assert!(cache.get(&k3).is_some());

        // Single entry larger than max_bytes must be ignored without clearing cache.
        cache.insert(huge, Arc::new("0123456789ABCDEF".into()));
        assert_eq!(cache.len(), 2);
        assert_eq!(cache.total_bytes(), 8);
        assert!(cache.get(&huge).is_none());
    }
}
