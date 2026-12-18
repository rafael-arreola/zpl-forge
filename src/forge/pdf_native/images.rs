//! Content-hash deduplication and PDF `ImageXObject` embedding for `^GF`
//! stencil masks and `^GIC` RGB images.

use std::collections::hash_map::DefaultHasher;
use std::hash::Hasher;

use lopdf::{Document, dictionary};

use crate::ZplResult;

use super::PdfNativeBackend;

/// FNV-1a 64-bit hash used for deterministic subset tags and image deduplication.
pub(super) fn fnv1a_64(bytes: &[u8]) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for &b in bytes {
        h ^= b as u64;
        h = h.wrapping_mul(0x0100_0000_01b3);
    }
    h
}

/// Content-based deduplication key for PDF Image XObjects.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(super) struct ImageDedupKey {
    width: u32,
    height: u32,
    is_mask: bool,
    len: usize,
    fnv1a: u64,
    siphash: u64,
}

pub(super) fn image_dedup_key(
    width: u32,
    height: u32,
    is_mask: bool,
    data: &[u8],
) -> ImageDedupKey {
    let mut hasher = DefaultHasher::new();
    hasher.write(data);
    ImageDedupKey {
        width,
        height,
        is_mask,
        len: data.len(),
        fnv1a: fnv1a_64(data),
        siphash: hasher.finish(),
    }
}

/// Collected image data to be embedded as a PDF XObject during [`PdfNativeBackend::finalize`].
pub(super) struct ImageXObject {
    pub(super) data: Vec<u8>,
    pub(super) width: u32,
    pub(super) height: u32,
    /// `true` for 1-bit stencil masks (`^GF` bitmaps), `false` for 8-bit RGB.
    pub(super) is_mask: bool,
}

impl PdfNativeBackend {
    /// Deduplicate an image XObject by content hash and return its resource index.
    pub(super) fn register_image(
        &mut self,
        width: u32,
        height: u32,
        is_mask: bool,
        data: Vec<u8>,
    ) -> usize {
        let key = image_dedup_key(width, height, is_mask, &data);
        if let Some(&idx) = self.image_dedup.get(&key)
            && self.images[idx].data == data
        {
            return idx;
        }
        let idx = self.images.len();
        self.images.push(ImageXObject {
            data,
            width,
            height,
            is_mask,
        });
        self.image_dedup.entry(key).or_insert(idx);
        idx
    }

    /// Store raw RGB image data as a deduplicated XObject and emit the `cm` + `Do`
    /// operators that place it on the page.
    pub(super) fn embed_rgb_image(
        &mut self,
        x_dots: f64,
        y_dots: f64,
        img_w: u32,
        img_h: u32,
        rgb_data: Vec<u8>,
    ) {
        let img_idx = self.register_image(img_w, img_h, false, rgb_data);

        let px = self.x_pt(x_dots);
        let py = self.y_pt_bottom(y_dots, img_h as f64);
        let pw = self.d2pt(img_w as f64);
        let ph = self.d2pt(img_h as f64);

        self.save_state();
        self.emit_nums(&[pw, 0.0, 0.0, ph, px, py], "cm");
        self.content.extend_from_slice(b"/Im");
        Self::put_usize(&mut self.content, img_idx);
        self.content.extend_from_slice(b" Do\n");
        self.restore_state();
    }

    /// Store 1-bit bitmap data as a deduplicated stencil-mask XObject and emit the
    /// operators that paint it on the page. Set bits (ZPL black) are painted
    /// with the current fill colour; clear bits are transparent.
    pub(super) fn embed_mask_image(
        &mut self,
        x_dots: f64,
        y_dots: f64,
        img_w: u32,
        img_h: u32,
        bits: Vec<u8>,
        reverse_print: bool,
    ) {
        let img_idx = self.register_image(img_w, img_h, true, bits);

        let px = self.x_pt(x_dots);
        let py = self.y_pt_bottom(y_dots, img_h as f64);
        let pw = self.d2pt(img_w as f64);
        let ph = self.d2pt(img_h as f64);

        self.save_state();
        if reverse_print {
            self.begin_reverse_print();
        } else {
            self.set_fill_color(0.0, 0.0, 0.0);
        }
        self.emit_nums(&[pw, 0.0, 0.0, ph, px, py], "cm");
        self.content.extend_from_slice(b"/Im");
        Self::put_usize(&mut self.content, img_idx);
        self.content.extend_from_slice(b" Do\n");
        self.restore_state();
    }

    /// Serializes all deduplicated `ImageXObject` entries into `doc` and returns
    /// the page `/XObject` resource dictionary.
    pub(super) fn embed_xobjects(&self, doc: &mut Document) -> ZplResult<lopdf::Dictionary> {
        let mut xobject_dict = lopdf::Dictionary::new();
        for (idx, img) in self.images.iter().enumerate() {
            let dict = if img.is_mask {
                // Stencil mask: sample 1 paints with the current fill colour
                // (Decode [1 0]), sample 0 leaves the page untouched.
                dictionary! {
                    "Type" => "XObject",
                    "Subtype" => "Image",
                    "Width" => img.width as i64,
                    "Height" => img.height as i64,
                    "ImageMask" => true,
                    "BitsPerComponent" => 1,
                    "Decode" => vec![1.into(), 0.into()],
                }
            } else {
                dictionary! {
                    "Type" => "XObject",
                    "Subtype" => "Image",
                    "Width" => img.width as i64,
                    "Height" => img.height as i64,
                    "ColorSpace" => "DeviceRGB",
                    "BitsPerComponent" => 8,
                }
            };
            let img_stream = self.make_stream(dict, &img.data)?;
            let img_id = doc.add_object(img_stream);
            let name = format!("Im{idx}");
            xobject_dict.set(name.as_str(), img_id);
        }
        Ok(xobject_dict)
    }
}
