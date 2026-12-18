//! Native vector PDF rendering backend for ZPL label output.
//!
//! This backend renders text, shapes, barcodes and images as native PDF
//! vector operations for maximum quality and minimal file size.

use std::cmp::max;
use std::collections::HashMap;
use std::collections::hash_map::DefaultHasher;
use std::fmt::Write as FmtWrite;
use std::hash::Hasher;
use std::io::Write;
use std::sync::Arc;

use super::barcodes::cache::{
    CACHE_AZTEC, CACHE_BARCODE_1D, CACHE_CODABLOCK, CACHE_CODE39, CACHE_CODE49, CACHE_CODE128,
    CACHE_DATAMATRIX, CACHE_GS1_DATABAR, CACHE_MAXICODE, CACHE_MICROPDF417, CACHE_PDF417,
    CACHE_QRCODE, CACHE_TLC39, CacheKey, ParamsHash, barcode_1d_kind_tag, get_or_encode,
};
use super::barcodes::{
    self, BarKind, BarcodeGeometry, BitGrid, EncodedBarcode, HexGrid, HriSpec, HriSplit, LinearBar,
    PostalBar, PostalBarHeight, StackedRow,
};
use crate::engine::{
    AztecConfig, Barcode1DConfig, Barcode1DKind, CodablockConfig, Code49Config, Code128Config,
    DataMatrixConfig, FontManager, Gs1DataBarConfig, MaxiCodeConfig, Pdf417Config, Tlc39Config,
    ZplForgeBackend,
};
use crate::{ZplError, ZplResult};
use ab_glyph::Font;
use flate2::Compression;
use flate2::write::ZlibEncoder;
use lopdf::{Document, Object, Stream, dictionary};
use subsetter::GlyphRemapper;

/// Bézier control-point factor for approximating a quarter-circle arc.
const KAPPA: f64 = 0.5522847498;

/// Fraction of symbol height used by POSTNET/PLANET short bars (matches Labelary).
const POSTAL_SHORT_RATIO: f64 = 0.4;

/// Standard MaxiCode outer-to-inner concentric finder ring radii, in horizontal
/// hex pitches (`pitch_x`), matching ISO/IEC 16023 (`0.63..4.43`).
const MAXICODE_BULLSEYE_RINGS: [(f64, f64); 3] = [(0.63, 1.39), (2.15, 2.91), (3.67, 4.43)];

// ─── Internal types & helpers ───────────────────────────────────────────────

type PdfColor = (f64, f64, f64);

/// FNV-1a 64-bit hash used for deterministic subset tags and image deduplication.
fn fnv1a_64(bytes: &[u8]) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for &b in bytes {
        h ^= b as u64;
        h = h.wrapping_mul(0x0100_0000_01b3);
    }
    h
}

/// Content-based deduplication key for PDF Image XObjects.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
struct ImageDedupKey {
    width: u32,
    height: u32,
    is_mask: bool,
    len: usize,
    fnv1a: u64,
    siphash: u64,
}

fn image_dedup_key(width: u32, height: u32, is_mask: bool, data: &[u8]) -> ImageDedupKey {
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

/// Extracts the raw `CFF ` table slice from a standalone `OTTO` OpenType font.
fn extract_cff_table(bytes: &[u8]) -> Option<&[u8]> {
    let header = bytes.get(..12)?;
    if &header[..4] != b"OTTO" {
        return None;
    }
    let table_count = u16::from_be_bytes([header[4], header[5]]) as usize;
    let records_end = 12usize.checked_add(table_count.checked_mul(16)?)?;
    let records = bytes.get(12..records_end)?;
    for record in records.as_chunks::<16>().0 {
        if &record[..4] == b"CFF " {
            let offset =
                u32::from_be_bytes([record[8], record[9], record[10], record[11]]) as usize;
            let length =
                u32::from_be_bytes([record[12], record[13], record[14], record[15]]) as usize;
            let end = offset.checked_add(length)?;
            return bytes.get(offset..end);
        }
    }
    None
}

/// Sanitizes a font name into a valid PDF Name token (ASCII, no whitespace or delimiters).
fn sanitize_pdf_font_name(name: &str) -> String {
    let mut out = String::with_capacity(name.len());
    for b in name.bytes() {
        if b == b' ' {
            out.push('-');
        } else if (33..=126).contains(&b) && !b"()<>[]{}/%#".contains(&b) {
            out.push(b as char);
        }
    }
    if out.is_empty() {
        out.push_str("Font");
    }
    out
}

/// Computes a deterministic 6-letter uppercase subset tag (`A..=Z`) per ISO 32000-1 §9.6.4.
fn subset_tag(font_name: &str, remapper: &GlyphRemapper) -> [u8; 6] {
    let mut h: u64 = fnv1a_64(font_name.as_bytes());
    for gid in remapper.remapped_gids() {
        for b in gid.to_le_bytes() {
            h ^= b as u64;
            h = h.wrapping_mul(0x0100_0000_01b3);
        }
    }
    let mut tag = [b'A'; 6];
    for slot in &mut tag {
        *slot = b'A' + (h % 26) as u8;
        h /= 26;
    }
    tag
}

/// Builds a per-font `/ToUnicode` CMap mapping `<new_gid_hex>` → `<utf16be_hex>`.
///
/// Handles both BMP code points and non-BMP UTF-16 surrogate pairs.
fn build_font_tounicode_cmap(entries: &[(u16, char)]) -> Vec<u8> {
    let mut s = String::with_capacity(320 + entries.len() * 16);
    s.push_str(
        "/CIDInit /ProcSet findresource begin\n12 dict begin\nbegincmap\n\
         /CIDSystemInfo << /Registry (Adobe) /Ordering (UCS) /Supplement 0 >> def\n\
         /CMapName /Adobe-Identity-UCS def\n/CMapType 2 def\n\
         1 begincodespacerange\n<0000> <FFFF>\nendcodespacerange\n",
    );
    let mut utf16 = [0u16; 2];
    for chunk in entries.chunks(100) {
        let _ = writeln!(s, "{} beginbfchar", chunk.len());
        for &(gid, ch) in chunk {
            let units = ch.encode_utf16(&mut utf16);
            let _ = write!(s, "<{gid:04X}> <");
            for u in units {
                let _ = write!(s, "{u:04X}");
            }
            s.push_str(">\n");
        }
        s.push_str("endbfchar\n");
    }
    s.push_str("endcmap\nCMapName currentdict /CMap defineresource pop\nend\nend\n");
    s.into_bytes()
}

/// Tracks glyph usage for one resolved font across all pages in the PDF.
struct FontUsage {
    /// Numeric resource index emitted as `/F{resource_idx}` in content streams.
    resource_idx: usize,
    /// Representative ZPL identifier that resolved to this font entry.
    lookup_char: char,
    /// Remaps original font GIDs to contiguous subset GIDs (`.notdef` at GID 0).
    remapper: GlyphRemapper,
    /// Maps subset GID → Unicode scalar value for `/ToUnicode`.
    gid_to_unicode: HashMap<u16, char>,
}

/// Collected image data to be embedded as a PDF XObject during [`PdfNativeBackend::finalize`].
struct ImageXObject {
    data: Vec<u8>,
    width: u32,
    height: u32,
    /// `true` for 1-bit stencil masks (`^GF` bitmaps), `false` for 8-bit RGB.
    is_mask: bool,
}

// ─── Public struct ──────────────────────────────────────────────────────────

/// A rendering backend that produces PDF documents with native vector operations.
///
/// Text uses embedded TrueType or OpenType/CFF fonts; shapes are PDF paths
/// with Bézier curves, and barcodes are composed of filled rectangles.
/// Bitmap data (graphic fields, custom images) is embedded as compressed
/// XObject image streams.
pub struct PdfNativeBackend {
    width_dots: f64,
    height_dots: f64,
    width_pt: f64,
    height_pt: f64,
    resolution: f32,
    /// `72.0 / dpi` – multiplier that converts dots to PDF points.
    scale: f64,
    /// Raw PDF content-stream bytes for the page currently being drawn.
    content: Vec<u8>,
    /// Content streams of pages already finished via [`ZplForgeBackend::new_page`].
    finished_pages: Vec<Vec<u8>>,
    /// Whether each finished page used `^FR` (reverse print).
    finished_page_reverse: Vec<bool>,
    /// Whether the current page used `^FR` (reverse print).
    uses_reverse_print: bool,
    font_manager: Option<Arc<FontManager>>,
    images: Vec<ImageXObject>,
    /// Deduplicates `^GF` and `^GIC` images by content hash across all pages.
    image_dedup: HashMap<ImageDedupKey, usize>,
    /// Tracks glyph usage per resolved font name across all pages.
    used_fonts: HashMap<String, FontUsage>,
    /// Deterministic insertion order of resolved font names.
    font_order: Vec<String>,
    compression: Compression,
    /// Optional document title for the PDF Info dictionary.
    title: Option<String>,
}

impl Default for PdfNativeBackend {
    fn default() -> Self {
        Self::new()
    }
}

// ─── Construction ───────────────────────────────────────────────────────────

impl PdfNativeBackend {
    /// Creates a new `PdfNativeBackend` with default settings.
    pub fn new() -> Self {
        Self {
            width_dots: 0.0,
            height_dots: 0.0,
            width_pt: 0.0,
            height_pt: 0.0,
            resolution: 0.0,
            scale: 0.0,
            content: Vec::with_capacity(4096),
            finished_pages: Vec::new(),
            finished_page_reverse: Vec::new(),
            uses_reverse_print: false,
            font_manager: None,
            images: Vec::new(),
            image_dedup: HashMap::new(),
            used_fonts: HashMap::new(),
            font_order: Vec::new(),
            compression: Compression::default(),
            title: None,
        }
    }

    /// Sets the zlib compression level for the PDF output (builder pattern).
    pub fn with_compression(mut self, compression: Compression) -> Self {
        self.compression = compression;
        self
    }

    /// Sets the document title written to the PDF Info dictionary (builder pattern).
    pub fn with_title(mut self, title: impl Into<String>) -> Self {
        self.title = Some(title.into());
        self
    }
}

// ─── Private helpers ────────────────────────────────────────────────────────

impl PdfNativeBackend {
    // ── coordinate helpers ──────────────────────────────────────────

    /// Convert a measurement in dots to PDF points.
    #[inline]
    fn d2pt(&self, dots: f64) -> f64 {
        dots * self.scale
    }

    /// ZPL x-dot → PDF x-point (origin stays at the left).
    #[inline]
    fn x_pt(&self, x: f64) -> f64 {
        x * self.scale
    }

    /// PDF y for the **bottom** edge of an object whose top-left is at ZPL row
    /// `y` with height `h` (both in dots).
    #[inline]
    fn y_pt_bottom(&self, y: f64, h: f64) -> f64 {
        self.height_pt - (y + h) * self.scale
    }

    // ── colour helpers ─────────────────────────────────────────────

    /// Parse a validated colour into PDF components in 0.0 – 1.0.
    /// An absent colour is black; malformed values return an error.
    fn parse_hex_color_f64(color: &Option<String>) -> ZplResult<PdfColor> {
        let [r, g, b] = super::parse_hex_color(color.as_deref())?;
        Ok((r as f64 / 255.0, g as f64 / 255.0, b as f64 / 255.0))
    }

    /// Resolves shape stroke colour for `^GB`/`^GC`/`^GE`/`^GD`.
    ///
    /// Returns `Ok(None)` for white shapes with `reverse_print` enabled (white
    /// has no black ink to invert).
    fn resolve_shape_color(
        color: char,
        custom_color: &Option<String>,
        reverse_print: bool,
    ) -> ZplResult<Option<PdfColor>> {
        if custom_color.is_some() {
            return Ok(Some(Self::parse_hex_color_f64(custom_color)?));
        }
        if color == 'W' {
            return if reverse_print {
                Ok(None)
            } else {
                Ok(Some((1.0, 1.0, 1.0)))
            };
        }
        Ok(Some((0.0, 0.0, 0.0)))
    }

    // ── low-level PDF operation emitters ────────────────────────────
    //
    // Operators are written directly as content-stream bytes instead of
    // accumulating `lopdf::content::Operation` values: barcodes and QR codes
    // emit thousands of `re` rectangles, and the per-operation allocations
    // dominated render time.

    /// Write a `usize` in decimal without allocating.
    #[inline]
    fn put_usize(buf: &mut Vec<u8>, mut n: usize) {
        let mut itoa = [0u8; 20];
        let mut i = itoa.len();
        loop {
            i -= 1;
            itoa[i] = b'0' + (n % 10) as u8;
            n /= 10;
            if n == 0 {
                break;
            }
        }
        buf.extend_from_slice(&itoa[i..]);
    }

    /// Write an `i64` in decimal without allocating.
    #[inline]
    fn put_i64(buf: &mut Vec<u8>, mut n: i64) {
        if n < 0 {
            buf.push(b'-');
            n = n.wrapping_neg();
        }
        Self::put_usize(buf, n as usize);
    }

    /// Write a `u16` as 4 uppercase hex digits without allocating.
    #[inline]
    fn put_hex_u16(buf: &mut Vec<u8>, v: u16) {
        const HEX: &[u8; 16] = b"0123456789ABCDEF";
        buf.push(HEX[((v >> 12) & 0xF) as usize]);
        buf.push(HEX[((v >> 8) & 0xF) as usize]);
        buf.push(HEX[((v >> 4) & 0xF) as usize]);
        buf.push(HEX[(v & 0xF) as usize]);
    }

    /// Write a number with up to 3 decimals using zero-alloc fixed-point formatting,
    /// trimming trailing zeros and any trailing decimal point.
    fn put_num(buf: &mut Vec<u8>, v: f64) {
        if !v.is_finite() {
            buf.push(b'0');
            return;
        }
        let scaled = (v * 1000.0).round();
        if scaled.abs() >= 1e15 {
            let s = format!("{v:.0}");
            buf.extend_from_slice(s.as_bytes());
            return;
        }
        let mut n = scaled as i64;
        if n == 0 {
            buf.push(b'0');
            return;
        }
        if n < 0 {
            buf.push(b'-');
            n = -n;
        }
        let int_part = (n / 1000) as u64;
        let frac_part = (n % 1000) as u32;

        let mut itoa = [0u8; 20];
        let mut i = itoa.len();
        let mut q = int_part;
        loop {
            i -= 1;
            itoa[i] = b'0' + (q % 10) as u8;
            q /= 10;
            if q == 0 {
                break;
            }
        }
        buf.extend_from_slice(&itoa[i..]);

        if frac_part != 0 {
            buf.push(b'.');
            let d1 = (frac_part / 100) as u8;
            let d2 = ((frac_part / 10) % 10) as u8;
            let d3 = (frac_part % 10) as u8;
            buf.push(b'0' + d1);
            if d2 != 0 || d3 != 0 {
                buf.push(b'0' + d2);
                if d3 != 0 {
                    buf.push(b'0' + d3);
                }
            }
        }
    }

    /// Emit `n1 n2 ... op\n`.
    fn emit_nums_to(buf: &mut Vec<u8>, nums: &[f64], op: &str) {
        for n in nums {
            Self::put_num(buf, *n);
            buf.push(b' ');
        }
        buf.extend_from_slice(op.as_bytes());
        buf.push(b'\n');
    }

    /// Emit `n1 n2 ... op\n`.
    fn emit_nums(&mut self, nums: &[f64], op: &str) {
        Self::emit_nums_to(&mut self.content, nums, op);
    }

    /// Emit a bare operator: `op\n`.
    fn emit_op(&mut self, op: &str) {
        self.content.extend_from_slice(op.as_bytes());
        self.content.push(b'\n');
    }

    /// Emit `/Name op\n`.
    fn emit_name_op(&mut self, name: &str, op: &str) {
        self.content.push(b'/');
        self.content.extend_from_slice(name.as_bytes());
        self.content.push(b' ');
        self.content.extend_from_slice(op.as_bytes());
        self.content.push(b'\n');
    }

    /// Builds a PDF [`Stream`] compressing `data` directly with `self.compression`.
    /// When `self.compression` is `Compression::none()` (level 0), stores bytes raw
    /// without `/Filter` to avoid zlib header overhead.
    fn make_stream(&self, mut dict: lopdf::Dictionary, data: &[u8]) -> ZplResult<Stream> {
        if self.compression.level() == 0 {
            return Ok(Stream::new(dict, data.to_vec()));
        }
        let mut encoder = ZlibEncoder::new(Vec::new(), self.compression);
        encoder
            .write_all(data)
            .map_err(|e| ZplError::BackendError(e.to_string()))?;
        let compressed = encoder
            .finish()
            .map_err(|e| ZplError::BackendError(e.to_string()))?;
        dict.set("Filter", "FlateDecode");
        Ok(Stream::new(dict, compressed))
    }

    fn set_fill_color(&mut self, r: f64, g: f64, b: f64) {
        self.emit_nums(&[r, g, b], "rg");
    }

    fn save_state(&mut self) {
        self.emit_op("q");
    }

    fn restore_state(&mut self) {
        self.emit_op("Q");
    }

    // ── reverse-print (/BM /Difference) ───────────────────────────
    //
    // ZPL `^FR` inverts the element against whatever lies beneath it (boxes,
    // circles, ellipses, diagonals, bitmaps, barcodes, text). Painting solid
    // white with PDF `/BM /Difference` inside an isolated transparency page
    // group with an opaque white base computes `|backdrop - 1.0| = 1.0 - backdrop`,
    // which is exact color inversion over black, white, and RGB.

    /// Activates `/BM /Difference` blend mode with white paint for the current
    /// `q ... Q` graphics state.
    fn begin_reverse_print(&mut self) {
        self.uses_reverse_print = true;
        self.emit_name_op("GS_Diff", "gs");
        self.set_fill_color(1.0, 1.0, 1.0);
    }

    // ── path construction ──────────────────────────────────────────

    /// Append path operators for a rounded rectangle.
    ///
    /// `(x, y)` is the **bottom-left** corner in PDF coordinates; `w` and `h`
    /// extend to the right and upward.
    fn push_rounded_rect_path(&mut self, x: f64, y: f64, w: f64, h: f64, r: f64) {
        let r = r.min(w / 2.0).min(h / 2.0).max(0.0);
        if r < 0.001 {
            self.emit_nums(&[x, y, w, h], "re");
            return;
        }
        let kr = KAPPA * r;
        // bottom-left → right along bottom edge
        self.emit_nums(&[x + r, y], "m");
        self.emit_nums(&[x + w - r, y], "l");
        // bottom-right corner
        self.emit_nums(&[x + w - r + kr, y, x + w, y + r - kr, x + w, y + r], "c");
        // right edge upward
        self.emit_nums(&[x + w, y + h - r], "l");
        // top-right corner
        self.emit_nums(
            &[
                x + w,
                y + h - r + kr,
                x + w - r + kr,
                y + h,
                x + w - r,
                y + h,
            ],
            "c",
        );
        // top edge leftward
        self.emit_nums(&[x + r, y + h], "l");
        // top-left corner
        self.emit_nums(&[x + r - kr, y + h, x, y + h - r + kr, x, y + h - r], "c");
        // left edge downward
        self.emit_nums(&[x, y + r], "l");
        // bottom-left corner
        self.emit_nums(&[x, y + r - kr, x + r - kr, y, x + r, y], "c");
        self.emit_op("h");
    }

    /// Append path operators for an ellipse centred at `(cx, cy)` with radii
    /// `(rx, ry)`, approximated by four cubic Bézier curves.
    fn push_ellipse_path(&mut self, cx: f64, cy: f64, rx: f64, ry: f64) {
        let kx = KAPPA * rx;
        let ky = KAPPA * ry;
        // start at 3-o'clock
        self.emit_nums(&[cx + rx, cy], "m");
        // → 12-o'clock
        self.emit_nums(&[cx + rx, cy + ky, cx + kx, cy + ry, cx, cy + ry], "c");
        // → 9-o'clock
        self.emit_nums(&[cx - kx, cy + ry, cx - rx, cy + ky, cx - rx, cy], "c");
        // → 6-o'clock
        self.emit_nums(&[cx - rx, cy - ky, cx - kx, cy - ry, cx, cy - ry], "c");
        // → back to 3-o'clock
        self.emit_nums(&[cx + kx, cy - ry, cx + rx, cy - ky, cx + rx, cy], "c");
        self.emit_op("h");
    }

    // ── font / text helpers ────────────────────────────────

    fn get_text_width(
        &self,
        text: &str,
        font_char: char,
        height: Option<u32>,
        width: Option<u32>,
    ) -> u32 {
        match self.font_manager.as_ref() {
            Some(fm) => fm.measure_text(font_char, height, width, text),
            None => 0,
        }
    }

    // ── image embedding ────────────────────────────────────────────

    /// Deduplicate an image XObject by content hash and return its resource index.
    fn register_image(&mut self, width: u32, height: u32, is_mask: bool, data: Vec<u8>) -> usize {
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
    fn embed_rgb_image(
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
    fn embed_mask_image(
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

    // ── barcode orientation transforms ─────────────────────────────

    fn validate_barcode_bounds(x: u32, y: u32, width: u32, height: u32) -> ZplResult<()> {
        super::validate_raster_dimensions(width, height)?;
        let right = x
            .checked_add(width)
            .ok_or_else(|| ZplError::BackendError("Barcode x coordinates overflow".into()))?;
        let bottom = y
            .checked_add(height)
            .ok_or_else(|| ZplError::BackendError("Barcode y coordinates overflow".into()))?;
        // The rotation helpers use i32; validate before converting coordinates.
        if right > i32::MAX as u32 || bottom > i32::MAX as u32 {
            return Err(ZplError::BackendError(format!(
                "Barcode bounds exceed supported coordinates: ({x}, {y}), {width}x{height}"
            )));
        }
        Ok(())
    }

    /// Map a local rectangle `(lx, ly, w, h)` inside a `(full_w, full_h)` symbol
    /// box anchored at `(base_x, base_y)` to absolute dot coordinates according
    /// to ZPL `orientation` (`'N'`, `'R'`, `'I'`, `'B'`).
    #[allow(clippy::too_many_arguments)]
    fn transform_rect(
        orientation: char,
        base_x: f64,
        base_y: f64,
        lx: f64,
        ly: f64,
        w: f64,
        h: f64,
        full_w: f64,
        full_h: f64,
    ) -> (f64, f64, f64, f64) {
        match orientation {
            'R' => (base_x + (full_h - (ly + h)), base_y + lx, h, w),
            'I' => (
                base_x + (full_w - (lx + w)),
                base_y + (full_h - (ly + h)),
                w,
                h,
            ),
            'B' => (base_x + ly, base_y + (full_w - (lx + w)), h, w),
            _ => (base_x + lx, base_y + ly, w, h),
        }
    }

    /// Anchors bars at `^FO.x` for `'R'` (90° CW) so HRI below the bars sits to
    /// the left of `x`, matching Labelary's `^BCR` placement.
    #[inline]
    fn barcode_anchor_x(x: u32, orientation: char, bars_ly: f64, total_h: f64, bars_h: f64) -> f64 {
        if orientation == 'R' {
            x as f64 - (total_h - (bars_ly + bars_h)).max(0.0)
        } else {
            x as f64
        }
    }

    /// Computes vertical HRI layout inside local unrotated coordinates.
    ///
    /// Returns `(bars_ly, text_ly, total_h, metrics)` where `metrics` is
    /// `Some((font_char, text_h, text_w, gap))` when HRI should be drawn.
    /// When `above == true` (`g=Y`), HRI is anchored at local `y = 0` and bars
    /// are shifted down by `text_h + gap`.
    #[allow(clippy::type_complexity)]
    fn hri_layout(
        hri: Option<&HriSpec>,
        module_width: u32,
        sym_h: f64,
    ) -> (f64, f64, f64, Option<(char, u32, u32, u32)>) {
        let Some(spec) = hri else {
            return (0.0, 0.0, sym_h, None);
        };
        if spec.text.is_empty() {
            return (0.0, 0.0, sym_h, None);
        }
        let (font_char, text_h, text_w, base_gap) =
            crate::engine::font::interpretation_metrics(module_width.max(1));
        let gap = if spec.split_segments.is_some() {
            base_gap.min(4)
        } else {
            base_gap
        };
        let band = (text_h.saturating_add(gap)) as f64;
        let metrics = (font_char, text_h, text_w, gap);
        if spec.above {
            (band, 0.0, sym_h + band, Some(metrics))
        } else {
            (0.0, sym_h + gap as f64, sym_h + band, Some(metrics))
        }
    }

    /// Dispatches rendering of any encoded barcode geometry plus optional HRI.
    #[allow(clippy::too_many_arguments)]
    fn render_encoded_barcode(
        &mut self,
        encoded: &EncodedBarcode,
        x: u32,
        y: u32,
        orientation: char,
        module_width: f64,
        bar_height: f64,
        cell_h: f64,
        reverse_print: bool,
    ) -> ZplResult<()> {
        let mw_u32 = (module_width.round() as u32).max(1);
        match &encoded.geometry {
            BarcodeGeometry::Linear {
                bars,
                total_modules,
                guard_extend,
            } => self.draw_linear_geometry(
                x,
                y,
                orientation,
                module_width,
                bar_height,
                bars,
                *total_modules as f64,
                *guard_extend,
                encoded.hri.as_ref(),
                mw_u32,
                reverse_print,
            ),
            BarcodeGeometry::Postal {
                bars,
                total_width_modules,
            } => self.draw_postal_geometry(
                x,
                y,
                orientation,
                module_width,
                bar_height,
                bars,
                *total_width_modules as f64,
                encoded.hri.as_ref(),
                mw_u32,
                reverse_print,
            ),
            BarcodeGeometry::BitGrid(grid) => self.draw_bitgrid_geometry(
                x,
                y,
                orientation,
                module_width,
                cell_h,
                grid,
                encoded.hri.as_ref(),
                mw_u32,
                reverse_print,
            ),
            BarcodeGeometry::StackedRows { rows } => self.draw_stacked_rows_geometry(
                x,
                y,
                orientation,
                module_width,
                rows,
                encoded.hri.as_ref(),
                mw_u32,
                reverse_print,
            ),
            BarcodeGeometry::HexGrid(grid) => self.draw_hexgrid_geometry(x, y, grid, reverse_print),
        }
    }

    /// Emits a `BarcodeGeometry::Linear` symbol with optional extended EAN/UPC
    /// guard bars and rotated/split HRI.
    #[allow(clippy::too_many_arguments)]
    fn draw_linear_geometry(
        &mut self,
        x: u32,
        y: u32,
        orientation: char,
        module_width: f64,
        bar_height: f64,
        bars: &[LinearBar],
        total_modules: f64,
        guard_extend: bool,
        hri: Option<&HriSpec>,
        hri_mw: u32,
        reverse_print: bool,
    ) -> ZplResult<()> {
        let mw = module_width.max(1.0);
        let bh = bar_height.max(1.0);
        let sym_w = (total_modules * mw).max(1.0);
        let (bars_ly, text_ly, total_h, hri_metrics) = Self::hri_layout(hri, hri_mw, bh);
        let anchor_x = Self::barcode_anchor_x(x, orientation, bars_ly, total_h, bh);
        let (draw_w, draw_h) = if matches!(orientation, 'R' | 'B') {
            (total_h.ceil() as u32, sym_w.ceil() as u32)
        } else {
            (sym_w.ceil() as u32, total_h.ceil() as u32)
        };
        Self::validate_barcode_bounds(x, y, draw_w.max(1), draw_h.max(1))?;

        let guard_ext = if guard_extend && hri.is_some_and(|h| !h.above) {
            let ext_mod = hri
                .and_then(|h| h.split_segments.as_ref())
                .map_or(6.0, |s| s.guard_ext_modules as f64);
            ((ext_mod * mw).round() + 1.0)
                .min(hri_metrics.map_or(0.0, |(_, th, _, gap)| (th + gap) as f64))
        } else {
            0.0
        };

        self.save_state();
        if reverse_print {
            self.begin_reverse_print();
        } else {
            self.set_fill_color(0.0, 0.0, 0.0);
        }
        for bar in bars {
            let ext = if guard_extend && bar.kind == BarKind::Guard {
                guard_ext
            } else {
                0.0
            };
            let (rx, ry, rw, rh) = Self::transform_rect(
                orientation,
                anchor_x,
                y as f64,
                bar.x as f64 * mw,
                bars_ly,
                bar.width as f64 * mw,
                bh + ext,
                sym_w,
                total_h,
            );
            let px = self.d2pt(rx);
            let py = self.height_pt - self.d2pt(ry + rh);
            self.emit_nums(&[px, py, self.d2pt(rw), self.d2pt(rh)], "re");
        }
        self.emit_op("f");
        self.restore_state();

        if let (Some(spec), Some(metrics)) = (hri, hri_metrics) {
            self.draw_hri_spec(
                anchor_x,
                y,
                orientation,
                mw,
                sym_w,
                total_h,
                text_ly,
                spec,
                metrics,
                reverse_print,
            )?;
        }
        Ok(())
    }

    /// Emits a `BarcodeGeometry::Postal` symbol (`^BZ` POSTNET, `^B5` PLANET).
    ///
    /// Short bars are bottom-aligned in `'N'`, placing them on the left edge
    /// in `'R'` (90° CW) and on the right edge in `'B'` (270° CW).
    #[allow(clippy::too_many_arguments)]
    fn draw_postal_geometry(
        &mut self,
        x: u32,
        y: u32,
        orientation: char,
        module_width: f64,
        bar_height: f64,
        bars: &[PostalBar],
        total_width_modules: f64,
        hri: Option<&HriSpec>,
        hri_mw: u32,
        reverse_print: bool,
    ) -> ZplResult<()> {
        let mw = module_width.max(1.0);
        let bh = bar_height.max(1.0);
        let short_h = (bh * POSTAL_SHORT_RATIO).round().max(1.0);
        let sym_w = (total_width_modules * mw).max(1.0);
        let (bars_ly, text_ly, total_h, hri_metrics) = Self::hri_layout(hri, hri_mw, bh);
        let anchor_x = Self::barcode_anchor_x(x, orientation, bars_ly, total_h, bh);
        let (draw_w, draw_h) = if matches!(orientation, 'R' | 'B') {
            (total_h.ceil() as u32, sym_w.ceil() as u32)
        } else {
            (sym_w.ceil() as u32, total_h.ceil() as u32)
        };
        Self::validate_barcode_bounds(x, y, draw_w.max(1), draw_h.max(1))?;

        self.save_state();
        if reverse_print {
            self.begin_reverse_print();
        } else {
            self.set_fill_color(0.0, 0.0, 0.0);
        }
        for bar in bars {
            let h = match bar.height {
                PostalBarHeight::Full => bh,
                PostalBarHeight::Half => short_h,
            };
            let local_y = bars_ly + (bh - h);
            let (rx, ry, rw, rh) = Self::transform_rect(
                orientation,
                anchor_x,
                y as f64,
                bar.x_modules as f64 * mw,
                local_y,
                bar.width_modules as f64 * mw,
                h,
                sym_w,
                total_h,
            );
            let px = self.d2pt(rx);
            let py = self.height_pt - self.d2pt(ry + rh);
            self.emit_nums(&[px, py, self.d2pt(rw), self.d2pt(rh)], "re");
        }
        self.emit_op("f");
        self.restore_state();

        if let (Some(spec), Some(metrics)) = (hri, hri_metrics) {
            self.draw_hri_spec(
                anchor_x,
                y,
                orientation,
                mw,
                sym_w,
                total_h,
                text_ly,
                spec,
                metrics,
                reverse_print,
            )?;
        }
        Ok(())
    }

    /// Emits a `BarcodeGeometry::BitGrid` using horizontal run-length merging
    /// via `grid.row_runs(y)` (one `re` per contiguous dark run).
    #[allow(clippy::too_many_arguments)]
    fn draw_bitgrid_geometry(
        &mut self,
        x: u32,
        y: u32,
        orientation: char,
        cell_w: f64,
        cell_h: f64,
        grid: &BitGrid,
        hri: Option<&HriSpec>,
        hri_mw: u32,
        reverse_print: bool,
    ) -> ZplResult<()> {
        let cw = cell_w.max(1.0);
        let ch = cell_h.max(1.0);
        let sym_w = (grid.width as f64 * cw).max(1.0);
        let sym_h = (grid.height as f64 * ch).max(1.0);
        let (bars_ly, text_ly, total_h, hri_metrics) = Self::hri_layout(hri, hri_mw, sym_h);
        let anchor_x = Self::barcode_anchor_x(x, orientation, bars_ly, total_h, sym_h);
        let (draw_w, draw_h) = if matches!(orientation, 'R' | 'B') {
            (total_h.ceil() as u32, sym_w.ceil() as u32)
        } else {
            (sym_w.ceil() as u32, total_h.ceil() as u32)
        };
        Self::validate_barcode_bounds(x, y, draw_w.max(1), draw_h.max(1))?;

        self.save_state();
        if reverse_print {
            self.begin_reverse_print();
        } else {
            self.set_fill_color(0.0, 0.0, 0.0);
        }
        for gy in 0..grid.height {
            let ly = bars_ly + gy as f64 * ch;
            for (start_x, len) in grid.row_runs(gy) {
                let lx = start_x as f64 * cw;
                let rw = len as f64 * cw;
                let (rx, ry, pw, ph) = Self::transform_rect(
                    orientation,
                    anchor_x,
                    y as f64,
                    lx,
                    ly,
                    rw,
                    ch,
                    sym_w,
                    total_h,
                );
                let px = self.d2pt(rx);
                let py = self.height_pt - self.d2pt(ry + ph);
                self.emit_nums(&[px, py, self.d2pt(pw), self.d2pt(ph)], "re");
            }
        }
        self.emit_op("f");
        self.restore_state();

        if let (Some(spec), Some(metrics)) = (hri, hri_metrics) {
            self.draw_hri_spec(
                anchor_x,
                y,
                orientation,
                cw,
                sym_w,
                total_h,
                text_ly,
                spec,
                metrics,
                reverse_print,
            )?;
        }
        Ok(())
    }

    /// Emits a `BarcodeGeometry::StackedRows` symbol (`^BB` Codablock-F, `^BT` TLC39).
    #[allow(clippy::too_many_arguments)]
    fn draw_stacked_rows_geometry(
        &mut self,
        x: u32,
        y: u32,
        orientation: char,
        unit_dots: f64,
        rows: &[StackedRow],
        hri: Option<&HriSpec>,
        hri_mw: u32,
        reverse_print: bool,
    ) -> ZplResult<()> {
        let unit = unit_dots.max(1.0);
        let sym_w = rows
            .iter()
            .map(|r| r.total_modules as f64 * unit)
            .fold(0.0f64, f64::max)
            .max(1.0);
        let sym_h = rows
            .iter()
            .map(|r| (r.y_modules + r.height_modules) as f64 * unit)
            .fold(0.0f64, f64::max)
            .max(1.0);
        let (bars_ly, text_ly, total_h, hri_metrics) = Self::hri_layout(hri, hri_mw, sym_h);
        let anchor_x = Self::barcode_anchor_x(x, orientation, bars_ly, total_h, sym_h);
        let (draw_w, draw_h) = if matches!(orientation, 'R' | 'B') {
            (total_h.ceil() as u32, sym_w.ceil() as u32)
        } else {
            (sym_w.ceil() as u32, total_h.ceil() as u32)
        };
        Self::validate_barcode_bounds(x, y, draw_w.max(1), draw_h.max(1))?;

        self.save_state();
        if reverse_print {
            self.begin_reverse_print();
        } else {
            self.set_fill_color(0.0, 0.0, 0.0);
        }
        for row in rows {
            let ly = bars_ly + row.y_modules as f64 * unit;
            let rh = (row.height_modules as f64 * unit).max(1.0);
            for bar in &row.bars {
                let (rx, ry, pw, ph) = Self::transform_rect(
                    orientation,
                    anchor_x,
                    y as f64,
                    bar.x as f64 * unit,
                    ly,
                    bar.width as f64 * unit,
                    rh,
                    sym_w,
                    total_h,
                );
                let px = self.d2pt(rx);
                let py = self.height_pt - self.d2pt(ry + ph);
                self.emit_nums(&[px, py, self.d2pt(pw), self.d2pt(ph)], "re");
            }
        }
        self.emit_op("f");
        self.restore_state();

        if let (Some(spec), Some(metrics)) = (hri, hri_metrics) {
            self.draw_hri_spec(
                anchor_x,
                y,
                orientation,
                unit,
                sym_w,
                total_h,
                text_ly,
                spec,
                metrics,
                reverse_print,
            )?;
        }
        Ok(())
    }

    /// Emits a `BarcodeGeometry::HexGrid` (UPS MaxiCode) as true 6-vertex vector
    /// hexagons plus 3 concentric vector bullseye finder rings (even-odd `f*` so
    /// `reverse_print` never paints opaque white gaps).
    ///
    /// Sized to standard MaxiCode 1-inch width (`72.0` pt, DPI-independent).
    fn draw_hexgrid_geometry(
        &mut self,
        x: u32,
        y: u32,
        grid: &HexGrid,
        reverse_print: bool,
    ) -> ZplResult<()> {
        if grid.cols == 0 || grid.rows == 0 {
            return Ok(());
        }
        let symbol_w_pt = 72.0_f64;
        let pitch_x = symbol_w_pt / (grid.cols as f64 + 0.5);
        let sqrt3 = 3.0_f64.sqrt();
        let pitch_y = pitch_x * (sqrt3 / 2.0);
        let r_cell = pitch_x / sqrt3;
        let r_hex = r_cell * 0.90;
        let dx = r_hex * (sqrt3 / 2.0);
        let dy = r_hex * 0.5;
        let symbol_h_pt = (grid.rows.saturating_sub(1) as f64) * pitch_y + 2.0 * r_cell;

        let span_w_dots = (symbol_w_pt / self.scale).ceil().max(1.0) as u32;
        let span_h_dots = (symbol_h_pt / self.scale).ceil().max(1.0) as u32;
        Self::validate_barcode_bounds(x, y, span_w_dots, span_h_dots)?;

        let origin_x = self.x_pt(x as f64);
        let origin_y_top = self.height_pt - self.d2pt(y as f64);

        self.save_state();
        if reverse_print {
            self.begin_reverse_print();
        } else {
            self.set_fill_color(0.0, 0.0, 0.0);
        }

        for row in 0..grid.rows {
            let offset = if HexGrid::row_is_offset(row) {
                0.5
            } else {
                0.0
            };
            let cy = origin_y_top - r_cell - row as f64 * pitch_y;
            for col in 0..grid.cols {
                if !grid.is_set(row, col) {
                    continue;
                }
                let cx = origin_x + (col as f64 + 0.5 + offset) * pitch_x;
                self.emit_nums(&[cx, cy + r_hex], "m");
                self.emit_nums(&[cx + dx, cy + dy], "l");
                self.emit_nums(&[cx + dx, cy - dy], "l");
                self.emit_nums(&[cx, cy - r_hex], "l");
                self.emit_nums(&[cx - dx, cy - dy], "l");
                self.emit_nums(&[cx - dx, cy + dy], "l");
                self.emit_op("h");
            }
        }
        self.emit_op("f");

        if grid.bullseye {
            let bx = origin_x + 14.5 * pitch_x;
            let by = origin_y_top - r_cell - 16.0 * pitch_y;
            for &(r_in, r_out) in &MAXICODE_BULLSEYE_RINGS {
                let outer = r_out * pitch_x;
                let inner = r_in * pitch_x;
                self.push_ellipse_path(bx, by, outer, outer);
                self.push_ellipse_path(bx, by, inner, inner);
            }
            self.emit_op("f*");
        }

        self.restore_state();
        Ok(())
    }

    /// Emits a rotated HRI text segment transformed from local barcode coordinates.
    #[allow(clippy::too_many_arguments)]
    fn emit_hri_segment(
        &mut self,
        x: f64,
        y: u32,
        orientation: char,
        local_x: f64,
        local_y: f64,
        sym_w: f64,
        total_h: f64,
        font_char: char,
        text_h: u32,
        text_w: u32,
        text: &str,
        reverse_print: bool,
    ) -> ZplResult<()> {
        if text.is_empty() {
            return Ok(());
        }
        let seg_w = self.get_text_width(text, font_char, Some(text_h), Some(text_w)) as f64;
        let (tx, ty, _, _) = Self::transform_rect(
            orientation,
            x,
            y as f64,
            local_x,
            local_y,
            seg_w,
            text_h as f64,
            sym_w,
            total_h,
        );
        let draw_x = tx.max(0.0).round() as u32;
        let draw_y = ty.max(0.0).round() as u32;
        self.draw_text(
            draw_x,
            draw_y,
            font_char,
            Some(text_h),
            Some(text_w),
            orientation,
            text,
            reverse_print,
            None,
        )
    }

    /// Renders an [`HriSpec`] (plain centered or split EAN/UPC) rotated to match
    /// the barcode orientation and respecting `above` and `reverse_print`.
    #[allow(clippy::too_many_arguments)]
    fn draw_hri_spec(
        &mut self,
        x: f64,
        y: u32,
        orientation: char,
        module_width: f64,
        sym_w: f64,
        total_h: f64,
        text_ly: f64,
        spec: &HriSpec,
        metrics: (char, u32, u32, u32),
        reverse_print: bool,
    ) -> ZplResult<()> {
        let (font_char, text_h, text_w, _) = metrics;
        let eff_orient = if matches!(spec.orientation, 'N' | 'R' | 'I' | 'B') {
            spec.orientation
        } else {
            orientation
        };

        if !spec.above
            && let Some(split) = spec.split_segments.as_ref()
        {
            self.draw_split_hri(
                x,
                y,
                eff_orient,
                module_width,
                sym_w,
                total_h,
                text_ly,
                font_char,
                text_h,
                text_w,
                split,
                reverse_print,
            )?;
            return Ok(());
        }

        let tw = self.get_text_width(&spec.text, font_char, Some(text_h), Some(text_w)) as f64;
        let local_x = if sym_w > tw { (sym_w - tw) / 2.0 } else { 0.0 };
        self.emit_hri_segment(
            x,
            y,
            eff_orient,
            local_x,
            text_ly,
            sym_w,
            total_h,
            font_char,
            text_h,
            text_w,
            &spec.text,
            reverse_print,
        )
    }

    /// Positions split EAN/UPC guard and group digits using exact [`HriSplit`]
    /// module coordinates.
    #[allow(clippy::too_many_arguments)]
    fn draw_split_hri(
        &mut self,
        x: f64,
        y: u32,
        orientation: char,
        module_width: f64,
        sym_w: f64,
        total_h: f64,
        text_ly: f64,
        font_char: char,
        text_h: u32,
        text_w: u32,
        split: &HriSplit,
        reverse_print: bool,
    ) -> ZplResult<()> {
        if let Some(lg) = &split.left_guard {
            let w = self.get_text_width(lg, font_char, Some(text_h), Some(text_w)) as f64;
            // Font A carries a 1*mw trailing cell gap and -0.5*mw x_offset;
            // compensate so the glyph's ink right edge lands on left_guard_x_mod.
            let lx = split.left_guard_x_mod as f64 * module_width - w + 1.5 * module_width;
            self.emit_hri_segment(
                x,
                y,
                orientation,
                lx,
                text_ly,
                sym_w,
                total_h,
                font_char,
                text_h,
                text_w,
                lg,
                reverse_print,
            )?;
        }
        if !split.left_group.is_empty() {
            let (ls, le) = split.left_group_range;
            let span_start = ls as f64 * module_width;
            let span_w = (le - ls) as f64 * module_width;
            let w = self.get_text_width(&split.left_group, font_char, Some(text_h), Some(text_w))
                as f64;
            let lx = span_start + (span_w - w) * 0.5;
            self.emit_hri_segment(
                x,
                y,
                orientation,
                lx,
                text_ly,
                sym_w,
                total_h,
                font_char,
                text_h,
                text_w,
                &split.left_group,
                reverse_print,
            )?;
        }
        if !split.right_group.is_empty()
            && let Some((rs, re)) = split.right_group_range
        {
            let span_start = rs as f64 * module_width;
            let span_w = (re - rs) as f64 * module_width;
            let w = self.get_text_width(&split.right_group, font_char, Some(text_h), Some(text_w))
                as f64;
            let lx = span_start + (span_w - w) * 0.5;
            self.emit_hri_segment(
                x,
                y,
                orientation,
                lx,
                text_ly,
                sym_w,
                total_h,
                font_char,
                text_h,
                text_w,
                &split.right_group,
                reverse_print,
            )?;
        }
        if let (Some(rg), Some(r_mod)) = (&split.right_guard, split.right_guard_x_mod) {
            let lx = r_mod as f64 * module_width - 0.5 * module_width;
            self.emit_hri_segment(
                x,
                y,
                orientation,
                lx,
                text_ly,
                sym_w,
                total_h,
                font_char,
                text_h,
                text_w,
                rg,
                reverse_print,
            )?;
        }
        Ok(())
    }
}

// ─── ZplForgeBackend ────────────────────────────────────────────────────────

impl ZplForgeBackend for PdfNativeBackend {
    fn setup_page(&mut self, width: f64, height: f64, resolution: f32) {
        let dpi = if resolution == 0.0 { 203.0 } else { resolution };
        self.width_dots = width;
        self.height_dots = height;
        self.resolution = dpi;
        self.scale = 72.0 / dpi as f64;
        self.width_pt = width * self.scale;
        self.height_pt = height * self.scale;
    }

    fn setup_font_manager(&mut self, font_manager: Arc<FontManager>) {
        self.font_manager = Some(font_manager);
    }

    fn reset(&mut self) {
        self.width_dots = 0.0;
        self.height_dots = 0.0;
        self.width_pt = 0.0;
        self.height_pt = 0.0;
        self.resolution = 0.0;
        self.scale = 0.0;
        self.content.clear();
        self.finished_pages.clear();
        self.finished_page_reverse.clear();
        self.uses_reverse_print = false;
        self.images.clear();
        self.image_dedup.clear();
        self.used_fonts.clear();
        self.font_order.clear();
    }

    fn new_page(&mut self) -> ZplResult<()> {
        self.finished_pages.push(std::mem::take(&mut self.content));
        self.finished_page_reverse
            .push(std::mem::replace(&mut self.uses_reverse_print, false));
        Ok(())
    }

    // ── text ───────────────────────────────────────────────────────

    fn draw_text(
        &mut self,
        x: u32,
        y: u32,
        font: char,
        height: Option<u32>,
        width: Option<u32>,
        orientation: char,
        text: &str,
        reverse_print: bool,
        color: Option<String>,
    ) -> ZplResult<()> {
        if text.is_empty() {
            return Ok(());
        }

        let text = crate::engine::font::normalize_font_text(font, text);
        let text = text.as_ref();
        let (r, g, b) = Self::parse_hex_color_f64(&color)?;

        let Self {
            font_manager,
            used_fonts,
            font_order,
            content,
            scale,
            height_pt,
            uses_reverse_print,
            ..
        } = self;

        let fm = font_manager
            .as_ref()
            .ok_or_else(|| ZplError::FontError("Font manager not initialized".into()))?;
        let mut key_buf = [0u8; 4];
        let key = font.encode_utf8(&mut key_buf);
        let (actual_name, entry) = fm
            .resolve_font_entry(key)
            .ok_or_else(|| ZplError::FontError(format!("Font not found: {}", font)))?;

        // Validate SFNT metadata before emitting q/BT so recovered errors keep
        // the PDF content stream balanced.
        let meta = entry.pdf_meta.ok_or_else(|| {
            ZplError::FontError(format!(
                "Font '{}' is not a supported standalone TrueType or OpenType/CFF font for PDF embedding",
                actual_name
            ))
        })?;
        let upem = meta.units_per_em as f64;
        if !upem.is_finite() || upem <= 0.0 {
            return Err(ZplError::FontError(
                "Invalid font units-per-em value".into(),
            ));
        }

        let (_, layout) = fm
            .text_layout(font, height, width)
            .ok_or_else(|| ZplError::FontError(format!("Font not found: {}", font)))?;

        let usage = if let Some(existing) = used_fonts.get_mut(actual_name) {
            existing
        } else {
            let resource_idx = font_order.len();
            let owned = actual_name.to_string();
            font_order.push(owned.clone());
            used_fonts.entry(owned).or_insert_with(|| FontUsage {
                resource_idx,
                lookup_char: font,
                remapper: GlyphRemapper::new(),
                gid_to_unicode: HashMap::new(),
            })
        };

        // PDF text space: `Tf 1` + a Tm scale of `s` renders a glyph em of
        // `s` points, so the matrix carries the em sizes (not the ^A values).
        let scale = *scale;
        let height_pt = *height_pt;
        let em_x_pt = layout.em_x as f64 * scale;
        let em_y_pt = layout.em_y as f64 * scale;
        // Distance from the character-cell top to the baseline, in dots.
        let x_off_dots = layout.x_offset as f64;
        let baseline_dots = layout.baseline as f64;
        let h_dots = layout.cell_h as f64;
        let x = x as f64;
        let y = y as f64;

        // Text width anchors 'I'/'B' rotations.
        let tw_dots = if orientation == 'I' || orientation == 'B' {
            fm.measure_text(font, height, width, text) as f64
        } else {
            0.0
        };

        // Text matrix [a b c d tx ty]: scale plus the ^A rotation, with
        // (x, y) anchoring the top-left corner of the rotated cell.
        let tm = match orientation {
            'R' => [
                0.0,
                -em_x_pt,
                em_y_pt,
                0.0,
                (x + h_dots - baseline_dots) * scale,
                height_pt - (y + x_off_dots) * scale,
            ],
            'I' => [
                -em_x_pt,
                0.0,
                0.0,
                -em_y_pt,
                (x + tw_dots - x_off_dots) * scale,
                height_pt - (y + h_dots - baseline_dots) * scale,
            ],
            'B' => [
                0.0,
                em_x_pt,
                -em_y_pt,
                0.0,
                (x + baseline_dots) * scale,
                height_pt - (y + tw_dots - x_off_dots) * scale,
            ],
            _ => [
                em_x_pt,
                0.0,
                0.0,
                em_y_pt,
                (x + x_off_dots) * scale,
                height_pt - (y + baseline_dots) * scale,
            ],
        };

        content.extend_from_slice(b"q\n");
        if reverse_print {
            // White glyph fills under /BM /Difference invert every covered pixel
            // including ascenders/descenders, matching PNG alpha-blended XOR.
            *uses_reverse_print = true;
            content.extend_from_slice(b"/GS_Diff gs\n");
            Self::emit_nums_to(content, &[1.0, 1.0, 1.0], "rg");
        } else {
            Self::emit_nums_to(content, &[r, g, b], "rg");
        }

        content.extend_from_slice(b"BT\n");
        Self::emit_nums_to(content, &tm, "Tm");
        content.extend_from_slice(b"/F");
        Self::put_usize(content, usage.resource_idx);
        content.extend_from_slice(b" 1 Tf\n[<");

        let mut prev_old: Option<ab_glyph::GlyphId> = None;
        for ch in text.chars() {
            let old_gid = entry.font.glyph_id(ch);
            let new_gid = usage.remapper.remap(old_gid.0);
            if old_gid.0 != 0 {
                usage.gid_to_unicode.entry(new_gid).or_insert(ch);
            }
            if let Some(prev) = prev_old {
                let kern = entry.font.kern_unscaled(prev, old_gid);
                // PDF TJ numbers are in thousandths of text space and subtracted
                // from the horizontal coordinate (positive tightens, negative loosens).
                let tj_adj = (-kern as f64 * 1000.0 / upem).round() as i64;
                if tj_adj != 0 {
                    content.extend_from_slice(b"> ");
                    Self::put_i64(content, tj_adj);
                    content.extend_from_slice(b" <");
                }
            }
            Self::put_hex_u16(content, new_gid);
            prev_old = Some(old_gid);
        }

        content.extend_from_slice(b">] TJ\nET\nQ\n");
        Ok(())
    }

    // ── graphic box (rounded rectangle) ────────────────────────────

    fn draw_graphic_box(
        &mut self,
        x: u32,
        y: u32,
        width: u32,
        height: u32,
        thickness: u32,
        color: char,
        custom_color: Option<String>,
        rounding: u32,
        reverse_print: bool,
    ) -> ZplResult<()> {
        let w = max(max(width, thickness), 1) as f64;
        let h = max(max(height, thickness), 1) as f64;
        let t = thickness as f64;
        let r_dots = (rounding.min(8) as f64 / 8.0) * (w.min(h) / 2.0);

        let Some(draw_color) = Self::resolve_shape_color(color, &custom_color, reverse_print)?
        else {
            return Ok(());
        };

        let bx = self.x_pt(x as f64);
        let by = self.y_pt_bottom(y as f64, h);
        let bw = self.d2pt(w);
        let bh = self.d2pt(h);
        let br = self.d2pt(r_dots);

        let has_inner = t * 2.0 < w && t * 2.0 < h;

        self.save_state();
        if reverse_print {
            self.begin_reverse_print();
        } else {
            let (r, g, b) = draw_color;
            self.set_fill_color(r, g, b);
        }
        self.push_rounded_rect_path(bx, by, bw, bh, br);
        if has_inner {
            let tp = self.d2pt(t);
            // Match Labelary: outer and inner cutouts both apply the same rounding
            // fraction to their own half-minimum dimension.
            let inner_r =
                self.d2pt((rounding.min(8) as f64 / 8.0) * ((w - t * 2.0).min(h - t * 2.0) / 2.0));
            self.push_rounded_rect_path(bx + tp, by + tp, bw - tp * 2.0, bh - tp * 2.0, inner_r);
            // Even-odd fill leaves the interior transparent.
            self.emit_op("f*");
        } else {
            self.emit_op("f");
        }
        self.restore_state();

        Ok(())
    }

    // ── graphic circle ─────────────────────────────────────────────

    fn draw_graphic_circle(
        &mut self,
        x: u32,
        y: u32,
        radius: u32,
        thickness: u32,
        color: char,
        custom_color: Option<String>,
        reverse_print: bool,
    ) -> ZplResult<()> {
        if radius == 0 {
            return Ok(());
        }
        let Some(draw_color) = Self::resolve_shape_color(color, &custom_color, reverse_print)?
        else {
            return Ok(());
        };

        let r_pt = self.d2pt(radius as f64);
        // ZPL (x,y) = top-left of bounding box → centre
        let cx_pt = self.x_pt(x as f64) + r_pt;
        let cy_pt = self.height_pt - (y as f64 + radius as f64) * self.scale;

        self.save_state();
        if reverse_print {
            self.begin_reverse_print();
        } else {
            let (r, g, b) = draw_color;
            self.set_fill_color(r, g, b);
        }
        self.push_ellipse_path(cx_pt, cy_pt, r_pt, r_pt);
        if radius > thickness {
            let inner_r = self.d2pt((radius - thickness) as f64);
            self.push_ellipse_path(cx_pt, cy_pt, inner_r, inner_r);
            self.emit_op("f*");
        } else {
            self.emit_op("f");
        }
        self.restore_state();

        Ok(())
    }

    // ── graphic ellipse ────────────────────────────────────────────

    fn draw_graphic_ellipse(
        &mut self,
        x: u32,
        y: u32,
        width: u32,
        height: u32,
        thickness: u32,
        color: char,
        custom_color: Option<String>,
        reverse_print: bool,
    ) -> ZplResult<()> {
        if width == 0 || height == 0 {
            return Ok(());
        }
        let Some(draw_color) = Self::resolve_shape_color(color, &custom_color, reverse_print)?
        else {
            return Ok(());
        };

        let rx_pt = self.d2pt(width as f64 / 2.0);
        let ry_pt = self.d2pt(height as f64 / 2.0);
        let cx_pt = self.x_pt(x as f64) + rx_pt;
        let cy_pt = self.height_pt - (y as f64 + height as f64 / 2.0) * self.scale;

        let t = thickness as f64;
        let has_inner = (width as f64 / 2.0) > t && (height as f64 / 2.0) > t;

        self.save_state();
        if reverse_print {
            self.begin_reverse_print();
        } else {
            let (r, g, b) = draw_color;
            self.set_fill_color(r, g, b);
        }
        self.push_ellipse_path(cx_pt, cy_pt, rx_pt, ry_pt);
        if has_inner {
            let irx = self.d2pt(width as f64 / 2.0 - t);
            let iry = self.d2pt(height as f64 / 2.0 - t);
            self.push_ellipse_path(cx_pt, cy_pt, irx, iry);
            self.emit_op("f*");
        } else {
            self.emit_op("f");
        }
        self.restore_state();

        Ok(())
    }

    // ── graphic field (1-bit bitmap) ───────────────────────────────

    fn draw_graphic_field(
        &mut self,
        x: u32,
        y: u32,
        width: u32,
        height: u32,
        data: &[u8],
        reverse_print: bool,
    ) -> ZplResult<()> {
        // Match PngBackend: require exact byte count for the validated bitmap.
        let total_bytes = super::bitmap_size(width, height)?;
        if data.len() != total_bytes {
            return Err(ZplError::ImageError(format!(
                "Graphic field data length mismatch: expected {total_bytes}, got {}",
                data.len()
            )));
        }

        self.embed_mask_image(
            x as f64,
            y as f64,
            width,
            height,
            data.to_vec(),
            reverse_print,
        );
        Ok(())
    }

    // ── custom colour image (base64) ───────────────────────────────

    fn draw_graphic_image_custom(
        &mut self,
        x: u32,
        y: u32,
        width: u32,
        height: u32,
        data: &str,
    ) -> ZplResult<()> {
        // Zero requests natural/proportional size, but explicit dimensions
        // must be bounded before decoding or allocating a resized image.
        super::validate_raster_dimensions(width.max(1), height.max(1))?;
        let img = super::decode_color_image(data)?;

        let (orig_w, orig_h) = img.dimensions();
        super::validate_raster_dimensions(orig_w, orig_h)?;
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

        super::validate_raster_dimensions(target_w, target_h)?;
        let final_img = if target_w != orig_w || target_h != orig_h {
            image::imageops::resize(
                &img,
                target_w,
                target_h,
                image::imageops::FilterType::Lanczos3,
            )
        } else {
            img
        };

        let rgb_data = final_img.into_raw();
        self.embed_rgb_image(x as f64, y as f64, target_w, target_h, rgb_data);
        Ok(())
    }

    // ── Code 128 barcode ───────────────────────────────────────────

    fn draw_code128(
        &mut self,
        x: u32,
        y: u32,
        orientation: char,
        height: u32,
        module_width: u32,
        interpretation_line: char,
        interpretation_line_above: char,
        check_digit: char,
        mode: char,
        data: &str,
        reverse_print: bool,
    ) -> ZplResult<()> {
        self.draw_code128_with_config(
            x,
            y,
            Code128Config {
                orientation,
                height,
                module_width,
                ratio: 3.0,
                interpretation_line,
                interpretation_line_above,
                check_digit,
                mode,
            },
            data,
            reverse_print,
        )
    }

    fn draw_code128_with_config(
        &mut self,
        x: u32,
        y: u32,
        cfg: Code128Config,
        data: &str,
        reverse_print: bool,
    ) -> ZplResult<()> {
        let mw = cfg.module_width.max(1);
        super::validate_raster_dimensions(mw, cfg.height)?;
        let mut h = ParamsHash::new();
        h.write_char(cfg.orientation);
        h.write_char(cfg.interpretation_line);
        h.write_char(cfg.interpretation_line_above);
        h.write_char(cfg.check_digit);
        h.write_char(cfg.mode);
        let key = CacheKey::new(CACHE_CODE128, h.finish(), data);
        let encoded = get_or_encode(key, || barcodes::encode_code128(&cfg, data))?;
        self.render_encoded_barcode(
            &encoded,
            x,
            y,
            cfg.orientation,
            mw as f64,
            cfg.height as f64,
            mw as f64,
            reverse_print,
        )
    }

    // ── QR code ────────────────────────────────────────────────────

    fn draw_qr_code(
        &mut self,
        x: u32,
        y: u32,
        orientation: char,
        model: u32,
        magnification: u32,
        error_correction: char,
        mask: u32,
        data: &str,
        reverse_print: bool,
    ) -> ZplResult<()> {
        let mag = max(magnification, 1);
        let mask_opt = (mask <= 7).then_some(mask);
        let mut h = ParamsHash::new();
        h.write_char(error_correction);
        h.write_u32(model);
        h.write_opt_u32(mask_opt);
        let key = CacheKey::new(CACHE_QRCODE, h.finish(), data);
        let encoded = get_or_encode(key, || {
            barcodes::encode_qrcode(error_correction, model, mag, mask_opt, data)
        })?;
        let y = y
            .checked_add(super::QR_ORIGIN_Y_OFFSET)
            .ok_or_else(|| ZplError::BackendError("QR origin coordinates overflow".into()))?;
        self.render_encoded_barcode(
            &encoded,
            x,
            y,
            orientation,
            mag as f64,
            mag as f64,
            mag as f64,
            reverse_print,
        )
    }

    // ── Data Matrix barcode ────────────────────────────────────────

    fn draw_datamatrix(
        &mut self,
        x: u32,
        y: u32,
        orientation: char,
        module_size: u32,
        data: &str,
        reverse_print: bool,
    ) -> ZplResult<()> {
        self.draw_datamatrix_with_config(
            x,
            y,
            DataMatrixConfig {
                orientation,
                module_size,
                quality: 200,
                columns: None,
                rows: None,
                format_id: None,
                escape_char: None,
                aspect_ratio: Some(1),
            },
            data,
            reverse_print,
        )
    }

    fn draw_datamatrix_with_config(
        &mut self,
        x: u32,
        y: u32,
        cfg: DataMatrixConfig,
        data: &str,
        reverse_print: bool,
    ) -> ZplResult<()> {
        let m = max(cfg.module_size, 1);
        let mut h = ParamsHash::new();
        h.write_u32(cfg.quality);
        h.write_opt_u32(cfg.columns);
        h.write_opt_u32(cfg.rows);
        h.write_opt_u32(cfg.format_id);
        h.write_opt_char(cfg.escape_char);
        h.write_opt_u32(cfg.aspect_ratio);
        let key = CacheKey::new(CACHE_DATAMATRIX, h.finish(), data);
        let encoded = get_or_encode(key, || barcodes::encode_datamatrix(&cfg, data))?;
        self.render_encoded_barcode(
            &encoded,
            x,
            y,
            cfg.orientation,
            m as f64,
            m as f64,
            m as f64,
            reverse_print,
        )
    }

    // ── PDF417 barcode ─────────────────────────────────────────────

    fn draw_pdf417(
        &mut self,
        x: u32,
        y: u32,
        orientation: char,
        row_height: u32,
        module_width: u32,
        security_level: u32,
        data: &str,
        reverse_print: bool,
    ) -> ZplResult<()> {
        self.draw_pdf417_with_config(
            x,
            y,
            Pdf417Config {
                orientation,
                row_height,
                module_width,
                security_level,
                columns: None,
                rows: None,
                truncate: false,
            },
            data,
            reverse_print,
        )
    }

    fn draw_pdf417_with_config(
        &mut self,
        x: u32,
        y: u32,
        cfg: Pdf417Config,
        data: &str,
        reverse_print: bool,
    ) -> ZplResult<()> {
        let cw = max(cfg.module_width, 1);
        let ch = max(cfg.row_height, 1);
        let mut h = ParamsHash::new();
        h.write_u32(cfg.security_level);
        h.write_opt_u32(cfg.columns);
        h.write_opt_u32(cfg.rows);
        h.write_bool(cfg.truncate);
        let key = CacheKey::new(CACHE_PDF417, h.finish(), data);
        let encoded = get_or_encode(key, || barcodes::encode_pdf417(&cfg, data))?;
        self.render_encoded_barcode(
            &encoded,
            x,
            y,
            cfg.orientation,
            cw as f64,
            ch as f64,
            ch as f64,
            reverse_print,
        )
    }

    // ── MicroPDF417 barcode ────────────────────────────────────────

    fn draw_micropdf417(
        &mut self,
        x: u32,
        y: u32,
        orientation: char,
        height: u32,
        mode: u32,
        data: &str,
        reverse_print: bool,
    ) -> ZplResult<()> {
        let cw = 2.0;
        let ch = max(height, 1) as f64;
        let mut h = ParamsHash::new();
        h.write_u32(mode);
        let key = CacheKey::new(CACHE_MICROPDF417, h.finish(), data);
        let encoded = get_or_encode(key, || barcodes::encode_micropdf417(mode, data))?;
        self.render_encoded_barcode(&encoded, x, y, orientation, cw, ch, ch, reverse_print)
    }

    // ── Aztec code ─────────────────────────────────────────────────

    fn draw_aztec_code(
        &mut self,
        x: u32,
        y: u32,
        orientation: char,
        magnification: u32,
        data: &str,
        reverse_print: bool,
    ) -> ZplResult<()> {
        self.draw_aztec_with_config(
            x,
            y,
            AztecConfig {
                orientation,
                magnification,
                extended_channel: false,
                ecc_percent: 23,
                menu_symbol: false,
                symbols_count: 1,
                id_field: None,
            },
            data,
            reverse_print,
        )
    }

    fn draw_aztec_with_config(
        &mut self,
        x: u32,
        y: u32,
        cfg: AztecConfig<'_>,
        data: &str,
        reverse_print: bool,
    ) -> ZplResult<()> {
        let m = max(cfg.magnification, 1);
        let mut h = ParamsHash::new();
        h.write_bool(cfg.extended_channel);
        h.write_u32(cfg.ecc_percent);
        h.write_bool(cfg.menu_symbol);
        h.write_u32(cfg.symbols_count);
        if let Some(id) = cfg.id_field {
            h.write_bytes(&[1]);
            h.write_bytes(id.as_bytes());
        } else {
            h.write_bytes(&[0]);
        }
        let key = CacheKey::new(CACHE_AZTEC, h.finish(), data);
        let encoded = get_or_encode(key, || barcodes::encode_aztec(&cfg, data))?;
        self.render_encoded_barcode(
            &encoded,
            x,
            y,
            cfg.orientation,
            m as f64,
            m as f64,
            m as f64,
            reverse_print,
        )
    }

    // ── Code 39 barcode ────────────────────────────────────────────

    fn draw_code39(
        &mut self,
        x: u32,
        y: u32,
        orientation: char,
        check_digit: char,
        height: u32,
        module_width: u32,
        ratio: f32,
        interpretation_line: char,
        interpretation_line_above: char,
        data: &str,
        reverse_print: bool,
    ) -> ZplResult<()> {
        let mw = module_width.max(1);
        super::validate_raster_dimensions(mw, height)?;
        if !ratio.is_finite()
            || ratio <= 0.0
            || ((mw as f32) * ratio).round() > super::MAX_IMAGE_DIMENSION as f32
        {
            return Err(ZplError::BackendError(
                "Invalid barcode wide:narrow ratio".into(),
            ));
        }
        let mut h = ParamsHash::new();
        h.write_char(orientation);
        h.write_char(check_digit);
        h.write_f32(ratio);
        h.write_char(interpretation_line);
        h.write_char(interpretation_line_above);
        let key = CacheKey::new(CACHE_CODE39, h.finish(), data);
        let encoded = get_or_encode(key, || {
            barcodes::rxing_adapter::encode_code39(
                orientation,
                check_digit,
                ratio,
                interpretation_line,
                interpretation_line_above,
                data,
            )
        })?;
        self.render_encoded_barcode(
            &encoded,
            x,
            y,
            orientation,
            mw as f64,
            height as f64,
            mw as f64,
            reverse_print,
        )
    }

    // ── generic 1-D barcodes ───────────────────────────────────────

    fn draw_barcode_1d(
        &mut self,
        kind: Barcode1DKind,
        x: u32,
        y: u32,
        orientation: char,
        height: u32,
        module_width: u32,
        ratio: f32,
        check_digit: char,
        interpretation_line: char,
        interpretation_line_above: char,
        data: &str,
        reverse_print: bool,
    ) -> ZplResult<()> {
        self.draw_barcode_1d_with_config(
            x,
            y,
            Barcode1DConfig {
                kind,
                orientation,
                height,
                module_width,
                ratio,
                check_digit,
                print_check_digit: 'Y',
                interpretation_line,
                interpretation_line_above,
                start_char: 'A',
                stop_char: 'A',
            },
            data,
            reverse_print,
        )
    }

    fn draw_barcode_1d_with_config(
        &mut self,
        x: u32,
        y: u32,
        cfg: Barcode1DConfig,
        data: &str,
        reverse_print: bool,
    ) -> ZplResult<()> {
        let mw = cfg.module_width.max(1);
        super::validate_raster_dimensions(mw, cfg.height)?;
        if !cfg.ratio.is_finite() || cfg.ratio <= 0.0 {
            return Err(ZplError::BackendError(
                "Invalid barcode wide:narrow ratio".into(),
            ));
        }
        let mut h = ParamsHash::new();
        h.write_bytes(&[barcode_1d_kind_tag(cfg.kind)]);
        h.write_char(cfg.orientation);
        h.write_f32(cfg.ratio);
        h.write_char(cfg.check_digit);
        h.write_char(cfg.print_check_digit);
        h.write_char(cfg.interpretation_line);
        h.write_char(cfg.interpretation_line_above);
        h.write_char(cfg.start_char);
        h.write_char(cfg.stop_char);
        let key = CacheKey::new(CACHE_BARCODE_1D, h.finish(), data);
        let encoded = get_or_encode(key, || barcodes::encode_barcode_1d(&cfg, data))?;
        self.render_encoded_barcode(
            &encoded,
            x,
            y,
            cfg.orientation,
            mw as f64,
            cfg.height as f64,
            mw as f64,
            reverse_print,
        )
    }

    // ── GS1 DataBar / RSS (^BR) ────────────────────────────────────

    fn draw_gs1_databar(
        &mut self,
        x: u32,
        y: u32,
        cfg: Gs1DataBarConfig,
        data: &str,
        reverse_print: bool,
    ) -> ZplResult<()> {
        let mag = cfg.magnification.max(1);
        let bh = cfg.height.max(1);
        let mut h = ParamsHash::new();
        h.write_u32(cfg.symbology_type);
        h.write_u32(cfg.separator_height);
        h.write_u32(cfg.segment_width);
        let key = CacheKey::new(CACHE_GS1_DATABAR, h.finish(), data);
        let encoded = get_or_encode(key, || barcodes::encode_gs1_databar(&cfg, data))?;
        self.render_encoded_barcode(
            &encoded,
            x,
            y,
            cfg.orientation,
            mag as f64,
            bh as f64,
            mag as f64,
            reverse_print,
        )
    }

    // ── CODABLOCK-F (^BB) ──────────────────────────────────────────

    fn draw_codablock(
        &mut self,
        x: u32,
        y: u32,
        cfg: CodablockConfig,
        data: &str,
        reverse_print: bool,
    ) -> ZplResult<()> {
        let mw = cfg.module_width.max(1);
        let rh = cfg.row_height.max(1);
        let mut h = ParamsHash::new();
        h.write_u32(rh);
        h.write_u32(mw);
        h.write_char(cfg.security);
        h.write_opt_u32(cfg.columns);
        h.write_opt_u32(cfg.rows);
        h.write_char(cfg.mode);
        let key = CacheKey::new(CACHE_CODABLOCK, h.finish(), data);
        let encoded = get_or_encode(key, || barcodes::encode_codablock(&cfg, data))?;
        self.render_encoded_barcode(
            &encoded,
            x,
            y,
            cfg.orientation,
            mw as f64,
            rh as f64,
            rh as f64,
            reverse_print,
        )
    }

    // ── Code 49 (^B4) ──────────────────────────────────────────────

    fn draw_code49(
        &mut self,
        x: u32,
        y: u32,
        cfg: Code49Config,
        data: &str,
        reverse_print: bool,
    ) -> ZplResult<()> {
        let mw = cfg.module_width.max(1);
        let mut h = ParamsHash::new();
        h.write_char(cfg.orientation);
        h.write_char(cfg.interpretation_line);
        h.write_char(cfg.mode);
        let key = CacheKey::new(CACHE_CODE49, h.finish(), data);
        let encoded = get_or_encode(key, || barcodes::encode_code49(&cfg, data))?;
        // bwipp emits Code 49 as a BitGrid with rowheight=8 and sepheight=1
        // already baked into grid rows; scale uniformly by module_width.
        self.render_encoded_barcode(
            &encoded,
            x,
            y,
            cfg.orientation,
            mw as f64,
            mw as f64,
            mw as f64,
            reverse_print,
        )
    }

    // ── UPS MaxiCode (^BD) ─────────────────────────────────────────

    fn draw_maxicode(
        &mut self,
        x: u32,
        y: u32,
        cfg: MaxiCodeConfig,
        data: &str,
        reverse_print: bool,
    ) -> ZplResult<()> {
        let mut h = ParamsHash::new();
        h.write_u32(cfg.mode);
        h.write_u32(cfg.symbol_number);
        h.write_u32(cfg.total_symbols);
        let key = CacheKey::new(CACHE_MAXICODE, h.finish(), data);
        let encoded = get_or_encode(key, || barcodes::encode_maxicode(&cfg, data))?;
        self.render_encoded_barcode(&encoded, x, y, 'N', 1.0, 1.0, 1.0, reverse_print)
    }

    // ── TLC39 composite (^BT) ──────────────────────────────────────

    fn draw_tlc39(
        &mut self,
        x: u32,
        y: u32,
        cfg: Tlc39Config,
        data: &str,
        reverse_print: bool,
    ) -> ZplResult<()> {
        let unit = cfg.mpdf_width.max(1);
        let mut h = ParamsHash::new();
        h.write_u32(cfg.c39_width);
        h.write_f32(cfg.c39_ratio);
        h.write_u32(cfg.c39_height);
        h.write_u32(cfg.mpdf_width);
        h.write_u32(cfg.mpdf_row_height);
        let key = CacheKey::new(CACHE_TLC39, h.finish(), data);
        let encoded = get_or_encode(key, || barcodes::encode_tlc39(&cfg, data))?;
        self.render_encoded_barcode(
            &encoded,
            x,
            y,
            cfg.orientation,
            unit as f64,
            cfg.mpdf_row_height.max(1) as f64,
            cfg.mpdf_row_height.max(1) as f64,
            reverse_print,
        )
    }

    // ── diagonal line (^GD) ────────────────────────────────────────

    fn draw_graphic_diagonal(
        &mut self,
        x: u32,
        y: u32,
        width: u32,
        height: u32,
        thickness: u32,
        color: char,
        custom_color: Option<String>,
        diagonal_orientation: char,
        reverse_print: bool,
    ) -> ZplResult<()> {
        let Some(draw_color) = Self::resolve_shape_color(color, &custom_color, reverse_print)?
        else {
            return Ok(());
        };

        let w = max(width, 1) as f64;
        let h = max(height, 1) as f64;
        let t = max(thickness, 1) as f64;
        let x = x as f64;
        let y = y as f64;

        // Filled parallelogram matching Labelary/Java2D ^GD:
        // 'L' runs from (x, y)..(x + t, y) to (x + w, y + h)..(x + w + t, y + h),
        // 'R' runs from (x, y + h)..(x + t, y + h) to (x + w, y)..(x + w + t, y).
        let pts: [(f64, f64); 4] = if diagonal_orientation == 'L' {
            // '\' top-left → bottom-right
            [(x, y), (x + t, y), (x + w + t, y + h), (x + w, y + h)]
        } else {
            // '/' bottom-left → top-right
            [(x, y + h), (x + t, y + h), (x + w + t, y), (x + w, y)]
        };

        self.save_state();
        if reverse_print {
            self.begin_reverse_print();
        } else {
            let (r, g, b) = draw_color;
            self.set_fill_color(r, g, b);
        }

        for (i, (dx, dy)) in pts.iter().enumerate() {
            let px = self.x_pt(*dx);
            let py = self.height_pt - dy * self.scale;
            self.emit_nums(&[px, py], if i == 0 { "m" } else { "l" });
        }
        self.emit_op("h");
        self.emit_op("f");
        self.restore_state();

        Ok(())
    }

    // ── finalize ───────────────────────────────────────────────────

    fn finalize(&mut self) -> ZplResult<Vec<u8>> {
        // lopdf serializes MediaBox reals as f32, even when geometry uses f64.
        if !(self.width_pt as f32).is_finite()
            || !(self.height_pt as f32).is_finite()
            || self.width_pt <= 0.0
            || self.height_pt <= 0.0
        {
            return Err(ZplError::BackendError(
                "PDF page dimensions are outside the supported numeric range".into(),
            ));
        }
        let mut doc = Document::with_version("1.4");
        let pages_id = doc.new_object_id();

        // ── embed subsetted Type0/CIDFont fonts (Identity-H) ───────
        let mut font_dict = lopdf::Dictionary::new();
        if !self.font_order.is_empty() {
            let fm = self
                .font_manager
                .as_ref()
                .ok_or_else(|| ZplError::FontError("Font manager not initialized".into()))?;

            for font_name in &self.font_order {
                let Some(usage) = self.used_fonts.get(font_name) else {
                    continue;
                };
                let mut key_buf = [0u8; 4];
                let key = usage.lookup_char.encode_utf8(&mut key_buf);
                let (_, entry) = fm.resolve_font_entry(key).ok_or_else(|| {
                    ZplError::FontError(format!("Font not found: {}", usage.lookup_char))
                })?;
                let meta = entry.pdf_meta.ok_or_else(|| {
                    ZplError::FontError(format!(
                        "Font '{}' is not a supported standalone TrueType or OpenType/CFF font for PDF embedding",
                        font_name
                    ))
                })?;

                let upem = meta.units_per_em as f64;
                if !upem.is_finite() || upem <= 0.0 {
                    return Err(ZplError::FontError(
                        "Invalid font units-per-em value".into(),
                    ));
                }
                let to_glyph_space = |v: f64| (v * 1000.0 / upem).round() as i64;

                let subset_bytes =
                    subsetter::subset(&entry.bytes, 0, &usage.remapper).map_err(|e| {
                        ZplError::FontError(format!("Failed to subset font '{font_name}': {e:?}"))
                    })?;

                let (cid_subtype, font_file_key, stream_dict, raw_font_bytes) = if meta.is_cff {
                    if let Some(cff_slice) = extract_cff_table(&subset_bytes) {
                        (
                            "CIDFontType0",
                            "FontFile3",
                            dictionary! { "Subtype" => "CIDFontType0C" },
                            cff_slice,
                        )
                    } else {
                        doc.version = "1.6".to_string();
                        (
                            "CIDFontType0",
                            "FontFile3",
                            dictionary! { "Subtype" => "OpenType" },
                            subset_bytes.as_slice(),
                        )
                    }
                } else {
                    (
                        "CIDFontType2",
                        "FontFile2",
                        dictionary! { "Length1" => subset_bytes.len() as i64 },
                        subset_bytes.as_slice(),
                    )
                };

                let font_stream = self.make_stream(stream_dict, raw_font_bytes)?;
                let font_file_id = doc.add_object(font_stream);

                let sanitized = sanitize_pdf_font_name(font_name);
                let tag = subset_tag(&sanitized, &usage.remapper);
                let mut base_font_name = Vec::with_capacity(7 + sanitized.len());
                base_font_name.extend_from_slice(&tag);
                base_font_name.push(b'+');
                base_font_name.extend_from_slice(sanitized.as_bytes());

                let mut widths: Vec<Object> =
                    Vec::with_capacity(usage.remapper.num_gids() as usize);
                for old_gid in usage.remapper.remapped_gids() {
                    let adv = entry.font.h_advance_unscaled(ab_glyph::GlyphId(old_gid));
                    let w = if adv.is_finite() {
                        to_glyph_space(adv as f64)
                    } else {
                        0
                    };
                    widths.push(w.into());
                }
                let w_array: Vec<Object> = vec![0_i64.into(), Object::Array(widths)];

                let mut descriptor = dictionary! {
                    "Type" => "FontDescriptor",
                    "FontName" => Object::Name(base_font_name.clone()),
                    "Flags" => meta.flags as i64,
                    "FontBBox" => vec![
                        to_glyph_space(meta.bbox[0] as f64).into(),
                        to_glyph_space(meta.bbox[1] as f64).into(),
                        to_glyph_space(meta.bbox[2] as f64).into(),
                        to_glyph_space(meta.bbox[3] as f64).into(),
                    ],
                    "ItalicAngle" => meta.italic_angle,
                    "Ascent" => to_glyph_space(meta.ascent as f64),
                    "Descent" => to_glyph_space(meta.descent as f64),
                    "CapHeight" => to_glyph_space(meta.cap_height as f64),
                    "StemV" => meta.stem_v as i64,
                };
                descriptor.set(font_file_key, font_file_id);
                let descriptor_id = doc.add_object(descriptor);

                let mut cid_font = dictionary! {
                    "Type" => "Font",
                    "Subtype" => cid_subtype,
                    "BaseFont" => Object::Name(base_font_name.clone()),
                    "CIDSystemInfo" => dictionary! {
                        "Registry" => Object::string_literal("Adobe"),
                        "Ordering" => Object::string_literal("Identity"),
                        "Supplement" => 0_i64,
                    },
                    "FontDescriptor" => descriptor_id,
                    "DW" => 1000_i64,
                    "W" => w_array,
                };
                if !meta.is_cff {
                    cid_font.set("CIDToGIDMap", "Identity");
                }
                let cid_font_id = doc.add_object(cid_font);

                let mut type0 = dictionary! {
                    "Type" => "Font",
                    "Subtype" => "Type0",
                    "BaseFont" => Object::Name(base_font_name),
                    "Encoding" => "Identity-H",
                    "DescendantFonts" => vec![cid_font_id.into()],
                };
                if !usage.gid_to_unicode.is_empty() {
                    let mut entries: Vec<(u16, char)> = usage
                        .gid_to_unicode
                        .iter()
                        .map(|(&gid, &ch)| (gid, ch))
                        .collect();
                    entries.sort_unstable_by_key(|&(gid, _)| gid);
                    let cmap_bytes = build_font_tounicode_cmap(&entries);
                    let cmap_stream = self.make_stream(dictionary! {}, &cmap_bytes)?;
                    let tounicode_id = doc.add_object(cmap_stream);
                    type0.set("ToUnicode", tounicode_id);
                }

                let font_id = doc.add_object(type0);
                let res_name = format!("F{}", usage.resource_idx);
                font_dict.set(res_name.as_str(), font_id);
            }
        }

        // ── XObject images ─────────────────────────────────────────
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

        // ── resources ──────────────────────────────────────────────
        let any_reverse = self.uses_reverse_print || self.finished_page_reverse.iter().any(|&v| v);

        let mut resources = dictionary! {
            "Font" => lopdf::Object::Dictionary(font_dict),
            "XObject" => lopdf::Object::Dictionary(xobject_dict),
        };
        if any_reverse {
            let gs_diff_id = doc.add_object(dictionary! {
                "Type" => "ExtGState",
                "BM" => "Difference",
            });
            let mut ext_gstate = lopdf::Dictionary::new();
            ext_gstate.set("GS_Diff", gs_diff_id);
            resources.set("ExtGState", lopdf::Object::Dictionary(ext_gstate));
        }
        let resources_id = doc.add_object(resources);

        // ── pages (one content stream each, shared resources) ──────
        let total_pages = self.finished_pages.len() + 1;
        let mut kids: Vec<Object> = Vec::with_capacity(total_pages);
        for i in 0..total_pages {
            let (content_bytes, is_reverse) = if i < self.finished_pages.len() {
                (
                    self.finished_pages[i].as_slice(),
                    self.finished_page_reverse[i],
                )
            } else {
                (self.content.as_slice(), self.uses_reverse_print)
            };
            let content_stream = if is_reverse {
                // Guarantee an opaque white DeviceRGB backdrop inside the page
                // transparency group so `/BM /Difference` inverts white to black
                // consistently across viewers and RIPs.
                let mut white_bg = Vec::with_capacity(64 + content_bytes.len());
                white_bg.extend_from_slice(b"q\n1 1 1 rg\n0 0 ");
                Self::put_num(&mut white_bg, self.width_pt);
                white_bg.push(b' ');
                Self::put_num(&mut white_bg, self.height_pt);
                white_bg.extend_from_slice(b" re\nf\nQ\n");
                white_bg.extend_from_slice(content_bytes);
                self.make_stream(dictionary! {}, &white_bg)?
            } else {
                self.make_stream(dictionary! {}, content_bytes)?
            };
            let content_id = doc.add_object(content_stream);
            let mut page_dict = dictionary! {
                "Type" => "Page",
                "Parent" => pages_id,
                "MediaBox" => vec![
                    0.into(),
                    0.into(),
                    Object::Real(self.width_pt as f32),
                    Object::Real(self.height_pt as f32),
                ],
                "Contents" => content_id,
                "Resources" => resources_id,
            };
            if is_reverse {
                page_dict.set(
                    "Group",
                    dictionary! {
                        "Type" => "Group",
                        "S" => "Transparency",
                        "CS" => "DeviceRGB",
                    },
                );
            }
            let page_id = doc.add_object(page_dict);
            kids.push(page_id.into());
        }

        // ── pages tree ─────────────────────────────────────────────
        let pages_dict = dictionary! {
            "Type" => "Pages",
            "Count" => kids.len() as i64,
            "Kids" => kids,
        };
        doc.objects.insert(pages_id, Object::Dictionary(pages_dict));

        // ── catalogue ──────────────────────────────────────────────
        let catalog_id = doc.add_object(dictionary! {
            "Type" => "Catalog",
            "Pages" => pages_id,
        });
        doc.trailer.set("Root", catalog_id);

        // ── document info ──────────────────────────────────────────
        let mut info = lopdf::Dictionary::new();
        info.set(
            "Producer",
            Object::string_literal(concat!("zpl-forge ", env!("CARGO_PKG_VERSION"))),
        );
        if let Some(title) = &self.title {
            info.set("Title", Object::string_literal(title.as_str()));
        }
        let info_id = doc.add_object(Object::Dictionary(info));
        doc.trailer.set("Info", info_id);

        // Clear per-document buffers while retaining allocated capacities for reuse.
        self.content.clear();
        self.finished_pages.clear();
        self.finished_page_reverse.clear();
        self.uses_reverse_print = false;
        self.images.clear();
        self.image_dedup.clear();
        self.used_fonts.clear();
        self.font_order.clear();

        // ── serialize ──────────────────────────────────────────────
        let mut buf = std::io::BufWriter::new(Vec::new());
        doc.save_to(&mut buf)
            .map_err(|e| ZplError::BackendError(format!("Failed to save PDF: {}", e)))?;
        buf.into_inner()
            .map_err(|e| ZplError::BackendError(format!("Failed to flush: {}", e)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn new_pdf(w: u32, h: u32) -> PdfNativeBackend {
        let mut backend = PdfNativeBackend::new().with_compression(Compression::none());
        backend.setup_page(w as f64, h as f64, 0.0);
        backend.setup_font_manager(FontManager::shared_default());
        backend
    }

    #[test]
    fn zero_dpi_defaults_to_203() {
        let b = new_pdf(203, 203);
        assert_eq!(b.resolution, 203.0);
        assert!((b.width_pt - 72.0).abs() < 1e-6);
    }

    #[test]
    fn graphic_field_rejects_length_mismatch() {
        let mut b = new_pdf(100, 100);
        let err = b
            .draw_graphic_field(0, 0, 8, 2, &[0xFF], false)
            .unwrap_err();
        assert!(err.to_string().contains("mismatch"));
    }

    #[test]
    fn hollow_shapes_use_even_odd_fill_and_white_fr_is_noop() {
        let mut b = new_pdf(200, 200);
        b.draw_graphic_box(10, 10, 0, 40, 5, 'B', None, 0, false)
            .unwrap();
        b.draw_graphic_box(20, 20, 60, 40, 4, 'B', None, 8, false)
            .unwrap();
        b.draw_graphic_circle(100, 20, 20, 4, 'B', None, false)
            .unwrap();
        b.draw_graphic_ellipse(20, 80, 60, 40, 4, 'B', None, false)
            .unwrap();
        let before_white_fr = b.content.len();
        b.draw_graphic_box(20, 20, 40, 40, 4, 'W', None, 0, true)
            .unwrap();
        b.draw_graphic_circle(20, 20, 15, 4, 'W', None, true)
            .unwrap();
        b.draw_graphic_ellipse(20, 20, 40, 20, 4, 'W', None, true)
            .unwrap();
        assert_eq!(b.content.len(), before_white_fr);

        let stream = String::from_utf8_lossy(&b.content);
        // Three hollow shapes must emit even-odd fill `f*` with no white interior clear.
        assert_eq!(stream.matches("\nf*\n").count(), 3);
        assert!(!stream.contains("1 1 1 rg"));
    }

    #[test]
    fn reverse_print_emits_difference_extgstate_and_page_group() {
        let mut b = new_pdf(200, 200);
        b.draw_graphic_box(10, 10, 100, 50, 50, 'B', None, 0, false)
            .unwrap();
        b.draw_text(20, 20, '0', Some(24), None, 'N', "HI", true, None)
            .unwrap();
        b.draw_code128(10, 80, 'N', 40, 2, 'Y', 'N', 'N', 'N', "1234", true)
            .unwrap();

        let pdf_bytes = b.finalize().unwrap();
        let doc = Document::load_mem(&pdf_bytes).unwrap();
        let page_id = *doc.get_pages().values().next().unwrap();
        let page = doc.get_dictionary(page_id).unwrap();

        // Page must carry a Transparency DeviceRGB group.
        let group = page.get(b"Group").unwrap().as_dict().unwrap();
        assert_eq!(group.get(b"S").unwrap().as_name().unwrap(), b"Transparency");
        assert_eq!(group.get(b"CS").unwrap().as_name().unwrap(), b"DeviceRGB");

        // Resources must declare /ExtGState /GS_Diff with /BM /Difference.
        let res_id = page.get(b"Resources").unwrap().as_reference().unwrap();
        let res = doc.get_dictionary(res_id).unwrap();
        let gs_dict = res.get(b"ExtGState").unwrap().as_dict().unwrap();
        let gs_id = gs_dict.get(b"GS_Diff").unwrap().as_reference().unwrap();
        let gs = doc.get_dictionary(gs_id).unwrap();
        assert_eq!(gs.get(b"Type").unwrap().as_name().unwrap(), b"ExtGState");
        assert_eq!(gs.get(b"BM").unwrap().as_name().unwrap(), b"Difference");

        // Content stream must start with opaque white fill and emit /GS_Diff gs
        // for both text and barcode HRI.
        let content_id = page.get(b"Contents").unwrap().as_reference().unwrap();
        let stream = doc.get_object(content_id).unwrap().as_stream().unwrap();
        let bytes = stream.decompressed_content().unwrap();
        let s = String::from_utf8_lossy(&bytes);
        assert!(s.starts_with("q\n1 1 1 rg\n0 0 "));
        assert!(s.matches("/GS_Diff gs\n").count() >= 3); // text + barcode bars + HRI
        assert!(!s.contains("7 Tr")); // no clipping mode 7 needed
    }

    #[test]
    fn hexgrid_emits_vector_hexagons_and_bullseye_even_odd() {
        let mut b = new_pdf(400, 400);
        let mut grid = HexGrid::new(30, 33, true);
        grid.set(0, 0, true);
        grid.set(1, 0, true); // odd row (offset by +0.5 pitch)
        let encoded = EncodedBarcode {
            geometry: BarcodeGeometry::HexGrid(grid),
            hri: None,
        };
        b.render_encoded_barcode(&encoded, 20, 20, 'N', 1.0, 1.0, 1.0, true)
            .unwrap();
        let s = String::from_utf8_lossy(&b.content);
        // 2 hexagons: 2 * 5 `l` edges + 2 `h` closes
        assert_eq!(s.matches(" l\n").count(), 10);
        // 3 concentric bullseye rings (6 circles) filled with even-odd `f*`
        assert_eq!(s.matches(" c\n").count(), 24);
        assert!(s.contains("\nf*\n"));
        assert!(s.contains("/GS_Diff gs\n"));
        // Odd row x-origin must be shifted right by +0.5 pitch (approx 1.18 pt)
        let m_lines: Vec<f64> = s
            .lines()
            .filter_map(|line| line.strip_suffix(" m"))
            .filter_map(|coords| coords.split_whitespace().next()?.parse().ok())
            .collect();
        assert!(m_lines.len() >= 2);
        let pitch_x = 72.0 / 30.5;
        assert!(((m_lines[1] - m_lines[0]) - 0.5 * pitch_x).abs() < 0.01);
    }

    #[test]
    fn stacked_rows_render_each_row_at_scaled_y_and_height() {
        let mut b = new_pdf(400, 400);
        let encoded = EncodedBarcode {
            geometry: BarcodeGeometry::StackedRows {
                rows: vec![
                    StackedRow {
                        y_modules: 0.0,
                        height_modules: 5.0,
                        bars: vec![LinearBar {
                            x: 0.0,
                            width: 2.0,
                            kind: BarKind::Normal,
                        }],
                        total_modules: 10.0,
                    },
                    StackedRow {
                        y_modules: 6.0,
                        height_modules: 4.0,
                        bars: vec![LinearBar {
                            x: 3.0,
                            width: 2.0,
                            kind: BarKind::Normal,
                        }],
                        total_modules: 10.0,
                    },
                ],
            },
            hri: None,
        };
        b.render_encoded_barcode(&encoded, 10, 10, 'N', 2.0, 10.0, 10.0, false)
            .unwrap();
        let s = String::from_utf8_lossy(&b.content);
        assert_eq!(s.matches(" re\n").count(), 2);
    }

    #[test]
    fn bitgrid_merges_horizontal_runs() {
        let mut b = new_pdf(200, 200);
        let mut grid = BitGrid::new(10, 2);
        for gx in 0..8 {
            grid.set(gx, 0, true);
        }
        grid.set(0, 1, true);
        grid.set(1, 1, true);
        grid.set(5, 1, true);
        let set_cells = 11;
        let encoded = EncodedBarcode {
            geometry: BarcodeGeometry::BitGrid(grid),
            hri: None,
        };
        b.render_encoded_barcode(&encoded, 10, 10, 'N', 3.0, 3.0, 3.0, false)
            .unwrap();
        let s = String::from_utf8_lossy(&b.content);
        let re_count = s.matches(" re\n").count();
        assert_eq!(re_count, 3);
        assert!(re_count < set_cells);
    }

    #[test]
    fn hri_rotates_with_orientation_and_above_anchors_at_y() {
        // g=Y (above) at y=50: HRI must sit at y=50, bars shifted DOWN by text_h + gap.
        let mut b = new_pdf(400, 400);
        b.draw_code128(20, 50, 'N', 40, 2, 'Y', 'Y', 'N', 'N', "AB12", false)
            .unwrap();
        let s = String::from_utf8_lossy(&b.content);
        // Extract first bar rect top in PDF y, and text baseline y from Tm.
        let re_vals: Vec<f64> = s
            .lines()
            .find_map(|l| l.strip_suffix(" re"))
            .unwrap()
            .split_whitespace()
            .map(|t| t.parse().unwrap())
            .collect();
        let bar_top_pdf = re_vals[1] + re_vals[3];
        let tm_vals: Vec<f64> = s
            .lines()
            .find_map(|l| l.strip_suffix(" Tm"))
            .unwrap()
            .split_whitespace()
            .map(|t| t.parse().unwrap())
            .collect();
        let text_baseline_pdf = tm_vals[5];
        // Text above bars => baseline > bar_top in PDF coordinates (Y-up).
        assert!(text_baseline_pdf > bar_top_pdf);
        // Bars must be shifted down by text_h (18) + gap (6) = 24 dots from y=50.
        let expected_bar_top_pdf = b.height_pt - b.d2pt(50.0 + 24.0);
        assert!((bar_top_pdf - expected_bar_top_pdf).abs() < 0.05);

        // Orientation 'R': Tm must be rotated 90° CW ([0, -em_x, em_y, 0, ...]),
        // bars anchored at ^FO.x (x=40) with HRI placed to the left.
        let mut br = new_pdf(400, 400);
        br.draw_code128(40, 20, 'R', 40, 2, 'Y', 'N', 'N', 'N', "AB12", false)
            .unwrap();
        let sr = String::from_utf8_lossy(&br.content);
        let re_r: Vec<f64> = sr
            .lines()
            .find_map(|l| l.strip_suffix(" re"))
            .unwrap()
            .split_whitespace()
            .map(|t| t.parse().unwrap())
            .collect();
        let expected_bar_left_pt = br.d2pt(40.0);
        assert!(
            (re_r[0] - expected_bar_left_pt).abs() < 0.05,
            "expected 'R' bars anchored at x=40, got {} vs {}",
            re_r[0],
            expected_bar_left_pt
        );
        let tm_r: Vec<f64> = sr
            .lines()
            .find_map(|l| l.strip_suffix(" Tm"))
            .unwrap()
            .split_whitespace()
            .map(|t| t.parse().unwrap())
            .collect();
        assert_eq!(tm_r[0], 0.0);
        assert!(tm_r[1] < 0.0);
        assert!(tm_r[2] > 0.0);
        assert_eq!(tm_r[3], 0.0);
        assert!(tm_r[4] < expected_bar_left_pt);

        // Orientation 'B': Tm must be rotated 270° CW ([0, em_x, -em_y, 0, ...]).
        let mut bb = new_pdf(400, 400);
        bb.draw_code128(20, 20, 'B', 40, 2, 'Y', 'N', 'N', 'N', "AB12", false)
            .unwrap();
        let sb = String::from_utf8_lossy(&bb.content);
        let tm_b: Vec<f64> = sb
            .lines()
            .find_map(|l| l.strip_suffix(" Tm"))
            .unwrap()
            .split_whitespace()
            .map(|t| t.parse().unwrap())
            .collect();
        assert_eq!(tm_b[0], 0.0);
        assert!(tm_b[1] > 0.0);
        assert!(tm_b[2] < 0.0);
        assert_eq!(tm_b[3], 0.0);
    }

    #[test]
    fn postal_orientation_parity_short_bars() {
        let bars = vec![
            PostalBar {
                x_modules: 0.0,
                width_modules: 1.0,
                height: PostalBarHeight::Full,
            },
            PostalBar {
                x_modules: 2.4,
                width_modules: 1.0,
                height: PostalBarHeight::Half,
            },
        ];
        let enc = EncodedBarcode {
            geometry: BarcodeGeometry::Postal {
                bars,
                total_width_modules: 3.4,
            },
            hri: None,
        };
        // 'R': short bar must sit on the LEFT edge (x == base_x).
        let mut br = new_pdf(200, 200);
        br.render_encoded_barcode(&enc, 20, 20, 'R', 2.0, 50.0, 2.0, false)
            .unwrap();
        let sr = String::from_utf8_lossy(&br.content);
        let rects_r: Vec<Vec<f64>> = sr
            .lines()
            .filter_map(|l| l.strip_suffix(" re"))
            .map(|l| l.split_whitespace().map(|t| t.parse().unwrap()).collect())
            .collect();
        assert_eq!(rects_r.len(), 2);
        assert!((rects_r[1][0] - br.d2pt(20.0)).abs() < 0.05);
        assert!((rects_r[1][2] - br.d2pt(20.0)).abs() < 0.05); // 0.4 * 50 = 20 dots wide

        // 'B': short bar must sit on the RIGHT edge (x + w == base_x + 50).
        let mut bb = new_pdf(200, 200);
        bb.render_encoded_barcode(&enc, 20, 20, 'B', 2.0, 50.0, 2.0, false)
            .unwrap();
        let sb = String::from_utf8_lossy(&bb.content);
        let rects_b: Vec<Vec<f64>> = sb
            .lines()
            .filter_map(|l| l.strip_suffix(" re"))
            .map(|l| l.split_whitespace().map(|t| t.parse().unwrap()).collect())
            .collect();
        assert_eq!(rects_b.len(), 2);
        assert!((rects_b[1][0] + rects_b[1][2] - bb.d2pt(70.0)).abs() < 0.05);
    }

    #[test]
    fn ean13_guard_bars_extend_and_split_hri() {
        let mut b = new_pdf(400, 300);
        b.draw_barcode_1d(
            Barcode1DKind::Ean13,
            50,
            20,
            'N',
            60,
            2,
            2.0,
            'N',
            'Y',
            'N',
            "590123412345",
            false,
        )
        .unwrap();
        let s = String::from_utf8_lossy(&b.content);
        // Should emit 3 split HRI TJ operators (left guard, left group, right group).
        assert_eq!(s.matches(" TJ\n").count(), 3);
        // Guard bars must be taller than normal bars (60 dots + 13 dot guard ext = 73 dots).
        let heights: Vec<f64> = s
            .lines()
            .filter_map(|l| l.strip_suffix(" re"))
            .map(|l| l.split_whitespace().nth(3).unwrap().parse().unwrap())
            .collect();
        let min_h = heights.iter().copied().fold(f64::INFINITY, f64::min);
        let max_h = heights.iter().copied().fold(0.0_f64, f64::max);
        assert!((min_h - b.d2pt(60.0)).abs() < 0.05);
        assert!((max_h - b.d2pt(73.0)).abs() < 0.05);
    }

    fn font_dict_for(doc: &Document) -> &lopdf::Dictionary {
        let page_id = *doc.get_pages().values().next().unwrap();
        let page = doc.get_dictionary(page_id).unwrap();
        let res_id = page.get(b"Resources").unwrap().as_reference().unwrap();
        let res = doc.get_dictionary(res_id).unwrap();
        res.get(b"Font").unwrap().as_dict().unwrap()
    }

    fn xobject_dict_for(doc: &Document) -> &lopdf::Dictionary {
        let page_id = *doc.get_pages().values().next().unwrap();
        let page = doc.get_dictionary(page_id).unwrap();
        let res_id = page.get(b"Resources").unwrap().as_reference().unwrap();
        let res = doc.get_dictionary(res_id).unwrap();
        res.get(b"XObject").unwrap().as_dict().unwrap()
    }

    fn assert_valid_subset_tag(name: &[u8]) {
        assert!(
            name.len() > 7,
            "BaseFont too short: {:?}",
            String::from_utf8_lossy(name)
        );
        assert_eq!(
            name[6],
            b'+',
            "missing '+' after subset tag: {:?}",
            String::from_utf8_lossy(name)
        );
        assert!(
            name[..6].iter().all(|b| b.is_ascii_uppercase()),
            "subset tag must be 6 uppercase ASCII letters: {:?}",
            String::from_utf8_lossy(name)
        );
    }

    fn assert_type0_font_structure(
        doc: &Document,
        font_id: lopdf::ObjectId,
        expect_cff: bool,
        expect_compressed: bool,
    ) {
        let type0 = doc.get_dictionary(font_id).unwrap();
        assert_eq!(type0.get(b"Type").unwrap().as_name().unwrap(), b"Font");
        assert_eq!(type0.get(b"Subtype").unwrap().as_name().unwrap(), b"Type0");
        assert_eq!(
            type0.get(b"Encoding").unwrap().as_name().unwrap(),
            b"Identity-H"
        );
        assert_valid_subset_tag(type0.get(b"BaseFont").unwrap().as_name().unwrap());

        // /ToUnicode stream must exist and be valid CMap
        let tu_id = type0.get(b"ToUnicode").unwrap().as_reference().unwrap();
        let tu_stream = doc.get_object(tu_id).unwrap().as_stream().unwrap();
        if expect_compressed {
            assert_eq!(
                tu_stream.dict.get(b"Filter").unwrap().as_name().unwrap(),
                b"FlateDecode"
            );
        }
        let tu_text = String::from_utf8(tu_stream.decompressed_content().unwrap()).unwrap();
        assert!(tu_text.contains("begincodespacerange"));
        assert!(tu_text.contains("beginbfchar"));
        assert!(tu_text.contains("endcmap"));

        // Descendant CIDFont
        let desc_arr = type0.get(b"DescendantFonts").unwrap().as_array().unwrap();
        assert_eq!(desc_arr.len(), 1);
        let cid_id = desc_arr[0].as_reference().unwrap();
        let cid = doc.get_dictionary(cid_id).unwrap();
        assert_eq!(cid.get(b"Type").unwrap().as_name().unwrap(), b"Font");
        assert_valid_subset_tag(cid.get(b"BaseFont").unwrap().as_name().unwrap());

        // /W array must exist
        let w = cid.get(b"W").unwrap().as_array().unwrap();
        assert!(!w.is_empty());

        let fd_id = cid.get(b"FontDescriptor").unwrap().as_reference().unwrap();
        let fd = doc.get_dictionary(fd_id).unwrap();
        assert_eq!(
            fd.get(b"Type").unwrap().as_name().unwrap(),
            b"FontDescriptor"
        );

        if expect_cff {
            assert_eq!(
                cid.get(b"Subtype").unwrap().as_name().unwrap(),
                b"CIDFontType0"
            );
            assert!(cid.get(b"CIDToGIDMap").is_err());
            let ff3_id = fd.get(b"FontFile3").unwrap().as_reference().unwrap();
            let ff3 = doc.get_object(ff3_id).unwrap().as_stream().unwrap();
            let subtype = ff3.dict.get(b"Subtype").unwrap().as_name().unwrap();
            assert_eq!(
                subtype,
                b"CIDFontType0C",
                "expected extracted bare CFF table (CIDFontType0C), got: {:?}",
                String::from_utf8_lossy(subtype)
            );
            if expect_compressed {
                assert_eq!(
                    ff3.dict.get(b"Filter").unwrap().as_name().unwrap(),
                    b"FlateDecode"
                );
            }
            assert!(!ff3.decompressed_content().unwrap().is_empty());
        } else {
            assert_eq!(
                cid.get(b"Subtype").unwrap().as_name().unwrap(),
                b"CIDFontType2"
            );
            assert_eq!(
                cid.get(b"CIDToGIDMap").unwrap().as_name().unwrap(),
                b"Identity"
            );
            let ff2_id = fd.get(b"FontFile2").unwrap().as_reference().unwrap();
            let ff2 = doc.get_object(ff2_id).unwrap().as_stream().unwrap();
            let length1 = ff2.dict.get(b"Length1").unwrap().as_i64().unwrap();
            if expect_compressed {
                assert_eq!(
                    ff2.dict.get(b"Filter").unwrap().as_name().unwrap(),
                    b"FlateDecode"
                );
            }
            let raw = ff2.decompressed_content().unwrap();
            assert_eq!(raw.len() as i64, length1);
        }
    }

    #[test]
    fn type0_subsetting_all_embedded_fonts_and_size_reduction() {
        let cases = [
            ('0', true, "Hello World 123"), // TeXGyreHerosCn-Bold.otf (133 KB CFF)
            ('A', false, "Hello World 123"), // IosevkaTermSlab-Regular.ttf (64 KB TTF)
            ('E', true, "0123456789 ABC"),  // OCRB.otf (25 KB CFF)
            ('H', false, "0123456789 ABC"), // OCRA.ttf (24 KB TTF)
        ];
        for (font_char, is_cff, sample) in cases {
            let mut b = PdfNativeBackend::new();
            b.setup_page(812.0, 1218.0, 203.0);
            b.setup_font_manager(FontManager::shared_default());
            b.draw_text(20, 20, font_char, Some(40), None, 'N', sample, false, None)
                .unwrap();
            let pdf = b.finalize().unwrap();
            let doc = Document::load_mem(&pdf).unwrap();
            let fonts = font_dict_for(&doc);
            assert_eq!(fonts.len(), 1);
            let font_id = fonts.get(b"F0").unwrap().as_reference().unwrap();
            assert_type0_font_structure(&doc, font_id, is_cff, true);

            if font_char == '0' {
                eprintln!(
                    "[subset] font 0 (TeXGyreHerosCn-Bold.otf) PDF size = {} bytes",
                    pdf.len()
                );
                assert!(
                    pdf.len() < 25_000,
                    "expected subsetted font 0 PDF < 25 KB, got {} bytes",
                    pdf.len()
                );
            }
        }
    }

    #[test]
    fn custom_lato_font_subsets_dramatically() {
        let lato_path = format!("{}/examples/fonts/Lato.ttf", env!("CARGO_MANIFEST_DIR"));
        let lato_bytes = std::fs::read(lato_path).unwrap();
        let raw_len = lato_bytes.len();

        let mut fm = FontManager::default();
        fm.register_font_bytes("Lato", lato_bytes, '0', '0')
            .unwrap();

        let mut b = PdfNativeBackend::new();
        b.setup_page(812.0, 1218.0, 203.0);
        b.setup_font_manager(Arc::new(fm));
        b.draw_text(
            20,
            20,
            '0',
            Some(40),
            None,
            'N',
            "Shipping Label #42",
            false,
            None,
        )
        .unwrap();
        let pdf = b.finalize().unwrap();
        eprintln!(
            "[subset] custom Lato.ttf (raw {} B) PDF size = {} bytes",
            raw_len,
            pdf.len()
        );
        assert!(
            pdf.len() < 25_000,
            "expected subsetted Lato PDF < 25 KB, got {} bytes",
            pdf.len()
        );
        let doc = Document::load_mem(&pdf).unwrap();
        let font_id = font_dict_for(&doc)
            .get(b"F0")
            .unwrap()
            .as_reference()
            .unwrap();
        assert_type0_font_structure(&doc, font_id, false, true);
    }

    #[test]
    fn unicode_non_winansi_and_surrogate_tounicode() {
        let mut b = PdfNativeBackend::new();
        b.setup_page(400.0, 200.0, 203.0);
        b.setup_font_manager(FontManager::shared_default());
        b.draw_text(10, 20, '0', Some(30), None, 'N', "€ŁΩÑ", false, None)
            .unwrap();
        let pdf = b.finalize().unwrap();
        let doc = Document::load_mem(&pdf).unwrap();
        let font_id = font_dict_for(&doc)
            .get(b"F0")
            .unwrap()
            .as_reference()
            .unwrap();
        let type0 = doc.get_dictionary(font_id).unwrap();
        let tu_id = type0.get(b"ToUnicode").unwrap().as_reference().unwrap();
        let tu_text = String::from_utf8(
            doc.get_object(tu_id)
                .unwrap()
                .as_stream()
                .unwrap()
                .decompressed_content()
                .unwrap(),
        )
        .unwrap();
        // Verify each Unicode code point appears in the ToUnicode CMap
        for ch in ['€', 'Ł', 'Ω', 'Ñ'] {
            let needle = format!("<{:04X}>", ch as u32);
            assert!(
                tu_text.contains(&needle),
                "missing {needle} in ToUnicode:\n{tu_text}"
            );
        }

        // Non-BMP surrogate pair formatting check (U+1F600 -> D83DDE00)
        let cmap = String::from_utf8(build_font_tounicode_cmap(&[(1, '😀')])).unwrap();
        assert!(
            cmap.contains("<0001> <D83DDE00>"),
            "unexpected surrogate CMap:\n{cmap}"
        );
    }

    #[test]
    fn kerned_tj_emits_adjustments_for_kern_pairs() {
        // Ubuntu.ttf includes a legacy `kern` table read by ab_glyph::Font::kern_unscaled.
        let ubuntu_path = format!("{}/examples/fonts/Ubuntu.ttf", env!("CARGO_MANIFEST_DIR"));
        let ubuntu_bytes = std::fs::read(ubuntu_path).unwrap();
        let mut fm = FontManager::default();
        fm.register_font_bytes("Ubuntu", ubuntu_bytes, '0', '0')
            .unwrap();

        let mut b = PdfNativeBackend::new().with_compression(Compression::none());
        b.setup_page(400.0, 200.0, 203.0);
        b.setup_font_manager(Arc::new(fm));
        b.draw_text(10, 20, '0', Some(40), None, 'N', "AVToWa", false, None)
            .unwrap();
        let s = String::from_utf8_lossy(&b.content);
        assert!(
            s.contains("[<") && s.contains(">] TJ\n"),
            "expected TJ array:\n{s}"
        );
        // At least one kerning adjustment number must appear between hex runs.
        assert!(
            s.contains("> ") && s.contains(" <"),
            "expected kern adjustment in TJ:\n{s}"
        );
    }

    #[test]
    fn no_text_pdf_skips_tounicode_and_fonts() {
        let mut b = PdfNativeBackend::new();
        b.setup_page(200.0, 200.0, 203.0);
        b.setup_font_manager(FontManager::shared_default());
        b.draw_graphic_box(10, 10, 80, 40, 2, 'B', None, 0, false)
            .unwrap();
        let pdf = b.finalize().unwrap();
        let doc = Document::load_mem(&pdf).unwrap();
        assert!(font_dict_for(&doc).is_empty());
        for obj in doc.objects.values() {
            if let Ok(dict) = obj.as_dict() {
                assert!(dict.get(b"ToUnicode").is_err());
            }
        }
    }

    #[test]
    fn multipage_image_xobject_deduplication() {
        let mut b = PdfNativeBackend::new();
        b.setup_page(200.0, 200.0, 203.0);
        b.setup_font_manager(FontManager::shared_default());
        let logo: Vec<u8> = vec![0xAA, 0x55, 0xFF, 0x00];
        let alt_logo: Vec<u8> = vec![0x55, 0xAA, 0x00, 0xFF];
        for page in 0..10 {
            if page > 0 {
                b.new_page().unwrap();
            }
            b.draw_graphic_field(10, 10, 16, 2, &logo, false).unwrap();
            b.draw_graphic_field(10, 30, 16, 2, &logo, false).unwrap();
            if page == 5 {
                b.draw_graphic_field(10, 50, 16, 2, &alt_logo, false)
                    .unwrap();
            }
        }
        let pdf = b.finalize().unwrap();
        let doc = Document::load_mem(&pdf).unwrap();
        assert_eq!(doc.get_pages().len(), 10);
        // Only 2 distinct Image XObjects despite 21 placements across 10 pages.
        assert_eq!(xobject_dict_for(&doc).len(), 2);
    }

    #[test]
    fn compression_level_controls_flate_filter() {
        let mut raw = new_pdf(200, 200);
        raw.draw_text(10, 20, '0', Some(24), None, 'N', "RAW", false, None)
            .unwrap();
        let raw_pdf = raw.finalize().unwrap();
        let raw_doc = Document::load_mem(&raw_pdf).unwrap();
        let page_id = *raw_doc.get_pages().values().next().unwrap();
        let c_id = raw_doc
            .get_dictionary(page_id)
            .unwrap()
            .get(b"Contents")
            .unwrap()
            .as_reference()
            .unwrap();
        assert!(
            raw_doc
                .get_object(c_id)
                .unwrap()
                .as_stream()
                .unwrap()
                .dict
                .get(b"Filter")
                .is_err()
        );

        let mut comp = PdfNativeBackend::new().with_compression(Compression::default());
        comp.setup_page(200.0, 200.0, 203.0);
        comp.setup_font_manager(FontManager::shared_default());
        comp.draw_text(10, 20, '0', Some(24), None, 'N', "ZIP", false, None)
            .unwrap();
        let comp_pdf = comp.finalize().unwrap();
        let comp_doc = Document::load_mem(&comp_pdf).unwrap();
        let page_id = *comp_doc.get_pages().values().next().unwrap();
        let c_id = comp_doc
            .get_dictionary(page_id)
            .unwrap()
            .get(b"Contents")
            .unwrap()
            .as_reference()
            .unwrap();
        assert_eq!(
            comp_doc
                .get_object(c_id)
                .unwrap()
                .as_stream()
                .unwrap()
                .dict
                .get(b"Filter")
                .unwrap()
                .as_name()
                .unwrap(),
            b"FlateDecode"
        );
    }

    #[test]
    fn put_num_zero_alloc_formatting() {
        let cases = [
            (0.0, "0"),
            (-0.0001, "0"),
            (12.300, "12.3"),
            (12.050, "12.05"),
            (12.005, "12.005"),
            (12.9999, "13"),
            (-0.5, "-0.5"),
            (42.0, "42"),
            (f64::NAN, "0"),
            (f64::INFINITY, "0"),
        ];
        let mut buf = Vec::with_capacity(32);
        for (v, expected) in cases {
            buf.clear();
            PdfNativeBackend::put_num(&mut buf, v);
            assert_eq!(std::str::from_utf8(&buf).unwrap(), expected, "for {v}");
        }
    }

    #[test]
    fn reset_clears_state_and_retains_capacity() {
        let mut b = PdfNativeBackend::new();
        b.setup_page(200.0, 200.0, 203.0);
        b.setup_font_manager(FontManager::shared_default());
        b.draw_text(10, 20, '0', Some(24), None, 'N', "PAGE1", false, None)
            .unwrap();
        b.draw_graphic_field(10, 60, 8, 1, &[0xFF], false).unwrap();
        b.new_page().unwrap();
        b.draw_text(10, 20, 'A', Some(18), None, 'N', "PAGE2", true, None)
            .unwrap();

        let cap_content = b.content.capacity();
        let cap_pages = b.finished_pages.capacity();
        let cap_images = b.images.capacity();
        let cap_fonts = b.used_fonts.capacity();

        b.reset();
        assert!(b.content.is_empty());
        assert!(b.finished_pages.is_empty());
        assert!(b.finished_page_reverse.is_empty());
        assert!(!b.uses_reverse_print);
        assert!(b.images.is_empty());
        assert!(b.image_dedup.is_empty());
        assert!(b.used_fonts.is_empty());
        assert!(b.font_order.is_empty());
        assert!(b.content.capacity() >= cap_content);
        assert!(b.finished_pages.capacity() >= cap_pages);
        assert!(b.images.capacity() >= cap_images);
        assert!(b.used_fonts.capacity() >= cap_fonts);

        // Reuse backend cleanly for a brand-new label
        b.setup_page(200.0, 200.0, 203.0);
        b.draw_text(10, 20, 'A', Some(18), None, 'N', "FRESH", false, None)
            .unwrap();
        let pdf = b.finalize().unwrap();
        let doc = Document::load_mem(&pdf).unwrap();
        assert_eq!(doc.get_pages().len(), 1);
        assert_eq!(font_dict_for(&doc).len(), 1);
        assert_eq!(xobject_dict_for(&doc).len(), 0);
    }
}
