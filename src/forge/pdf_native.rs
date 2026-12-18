//! Native vector PDF rendering backend for ZPL label output.
//!
//! This backend renders text, shapes, barcodes and images as native PDF
//! vector operations for maximum quality and minimal file size.

use std::cmp::max;
use std::collections::{HashMap, HashSet};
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
use ab_glyph::{Font, FontArc};
use flate2::Compression;
use flate2::write::ZlibEncoder;
use lopdf::{Document, FontData, Object, Stream, dictionary};

/// Bézier control-point factor for approximating a quarter-circle arc.
const KAPPA: f64 = 0.5522847498;

/// Fraction of symbol height used by POSTNET/PLANET short bars (matches Labelary).
const POSTAL_SHORT_RATIO: f64 = 0.4;

/// Standard MaxiCode outer-to-inner concentric finder ring radii, in horizontal
/// hex pitches (`pitch_x`), matching ISO/IEC 16023 (`0.63..4.43`).
const MAXICODE_BULLSEYE_RINGS: [(f64, f64); 3] = [(0.63, 1.39), (2.15, 2.91), (3.67, 4.43)];

// ─── WinAnsi (CP1252) encoding ──────────────────────────────────────────────
//
// Embedded fonts are declared with /Encoding WinAnsiEncoding, so text shown
// with `Tj` must be CP1252 bytes — not UTF-8. This is what makes accented
// characters (ñ, á, é...) render and copy correctly.

/// Unicode characters for CP1252 codes 0x80..=0x9F (`\u{0}` = undefined).
const CP1252_80_9F: [char; 32] = [
    '\u{20AC}', '\u{0}', '\u{201A}', '\u{0192}', '\u{201E}', '\u{2026}', '\u{2020}', '\u{2021}',
    '\u{02C6}', '\u{2030}', '\u{0160}', '\u{2039}', '\u{0152}', '\u{0}', '\u{017D}', '\u{0}',
    '\u{0}', '\u{2018}', '\u{2019}', '\u{201C}', '\u{201D}', '\u{2022}', '\u{2013}', '\u{2014}',
    '\u{02DC}', '\u{2122}', '\u{0161}', '\u{203A}', '\u{0153}', '\u{0}', '\u{017E}', '\u{0178}',
];

/// Encodes a Unicode char to its CP1252 byte, when representable.
fn char_to_winansi(c: char) -> Option<u8> {
    let cp = c as u32;
    match cp {
        0x20..=0x7E => Some(cp as u8),
        // CP1252 0xA0..=0xFF is identical to Latin-1.
        0xA0..=0xFF => Some(cp as u8),
        _ => CP1252_80_9F
            .iter()
            .position(|&m| m == c && m != '\u{0}')
            .map(|i| 0x80 + i as u8),
    }
}

/// Decodes a CP1252 byte back to its Unicode char, when defined.
fn winansi_to_char(code: u8) -> Option<char> {
    match code {
        0x20..=0x7E => Some(code as char),
        0xA0..=0xFF => Some(code as char),
        0x80..=0x9F => {
            let c = CP1252_80_9F[(code - 0x80) as usize];
            (c != '\u{0}').then_some(c)
        }
        _ => None,
    }
}

/// Builds a ToUnicode CMap stream body for the WinAnsi code range.
fn build_tounicode_cmap() -> Vec<u8> {
    let mut s = String::with_capacity(4096);
    s.push_str(
        "/CIDInit /ProcSet findresource begin\n12 dict begin\nbegincmap\n\
         /CIDSystemInfo << /Registry (Adobe) /Ordering (UCS) /Supplement 0 >> def\n\
         /CMapName /Adobe-Identity-UCS def\n/CMapType 2 def\n\
         1 begincodespacerange\n<20> <FF>\nendcodespacerange\n",
    );
    let entries: Vec<(u8, char)> = (0x20..=0xFFu32)
        .filter_map(|c| winansi_to_char(c as u8).map(|ch| (c as u8, ch)))
        .collect();
    for chunk in entries.chunks(100) {
        s.push_str(&format!("{} beginbfchar\n", chunk.len()));
        for (code, ch) in chunk {
            s.push_str(&format!("<{:02X}> <{:04X}>\n", code, *ch as u32));
        }
        s.push_str("endbfchar\n");
    }
    s.push_str("endcmap\nCMapName currentdict /CMap defineresource pop\nend\nend\n");
    s.into_bytes()
}

// ─── Internal types ─────────────────────────────────────────────────────────

type PdfColor = (f64, f64, f64);

enum PdfFontFormat<'a> {
    TrueType,
    OpenTypeCff(&'a [u8]),
}

/// Classify by SFNT signature and outline tables, not the file extension.
fn pdf_font_format(bytes: &[u8]) -> ZplResult<PdfFontFormat<'_>> {
    let invalid = || ZplError::FontError("Invalid SFNT font table directory".into());
    let header = bytes.get(..12).ok_or_else(invalid)?;
    let signature = &header[..4];
    if !matches!(signature, b"\x00\x01\x00\x00" | b"true" | b"OTTO") {
        return Err(ZplError::FontError(
            "PDF embedding requires a standalone TrueType or OpenType/CFF font; collections and other formats are unsupported".into(),
        ));
    }

    let table_count = u16::from_be_bytes([header[4], header[5]]) as usize;
    let records = bytes.get(12..12 + table_count * 16).ok_or_else(invalid)?;
    let mut has_glyf = false;
    let mut has_loca = false;
    let mut cff = None;
    for record in records.as_chunks::<16>().0 {
        let offset = u32::from_be_bytes([record[8], record[9], record[10], record[11]]) as usize;
        let length = u32::from_be_bytes([record[12], record[13], record[14], record[15]]) as usize;
        let end = offset.checked_add(length).ok_or_else(invalid)?;
        let table = bytes.get(offset..end).ok_or_else(invalid)?;
        match &record[..4] {
            b"glyf" => has_glyf = true,
            b"loca" => has_loca = true,
            b"CFF " => {
                if cff.replace(table).is_some() {
                    return Err(invalid());
                }
            }
            b"CFF2" => {
                return Err(ZplError::FontError(
                    "CFF2 fonts are not supported by the native PDF backend".into(),
                ));
            }
            _ => {}
        }
    }

    match signature {
        b"\x00\x01\x00\x00" | b"true" if has_glyf && has_loca && cff.is_none() => {
            Ok(PdfFontFormat::TrueType)
        }
        b"OTTO" if !has_glyf && !has_loca => {
            let cff = cff.ok_or_else(|| {
                ZplError::FontError("OpenType font has no supported CFF outline table".into())
            })?;
            Ok(PdfFontFormat::OpenTypeCff(cff_font_name(cff)?))
        }
        _ => Err(ZplError::FontError(
            "SFNT signature and outline tables do not identify a supported PDF font format".into(),
        )),
    }
}

/// OpenType CFF has one Name INDEX entry and one Top DICT INDEX entry.
fn cff_single_index(data: &[u8]) -> ZplResult<(&[u8], &[u8])> {
    let invalid = || ZplError::FontError("Invalid single-font CFF index".into());
    let header = data.get(..3).ok_or_else(invalid)?;
    if u16::from_be_bytes([header[0], header[1]]) != 1 {
        return Err(invalid());
    }
    let off_size = header[2] as usize;
    if !(1..=4).contains(&off_size) {
        return Err(invalid());
    }
    let base = 3 + 2 * off_size;
    let offsets = data.get(3..base).ok_or_else(invalid)?;
    let read_offset = |bytes: &[u8]| {
        bytes
            .iter()
            .fold(0usize, |offset, byte| (offset << 8) | *byte as usize)
    };
    let first = read_offset(&offsets[..off_size]);
    let last = read_offset(&offsets[off_size..]);
    if first != 1 || last <= first {
        return Err(invalid());
    }
    let end = base.checked_add(last - 1).ok_or_else(invalid)?;
    let entry = data.get(base..end).ok_or_else(invalid)?;
    let rest = data.get(end..).ok_or_else(invalid)?;
    Ok((entry, rest))
}

/// Gate simple Type1 embedding on a named, non-CID CFF1 font. Skip DICT
/// operands so an integer or real containing 12/30 is not mistaken for ROS.
fn cff_font_name(cff: &[u8]) -> ZplResult<&[u8]> {
    let invalid = || ZplError::FontError("Invalid CFF font header or Top DICT".into());
    let header = cff.get(..4).ok_or_else(invalid)?;
    if header[0] != 1 || header[1] != 0 || header[2] < 4 || !(1..=4).contains(&header[3]) {
        return Err(invalid());
    }
    let data = cff.get(header[2] as usize..).ok_or_else(invalid)?;
    let (name, rest) = cff_single_index(data)?;
    if name.len() > 127
        || name
            .iter()
            .any(|byte| !(33..=126).contains(byte) || b"()<>[]{}/%".contains(byte))
    {
        return Err(ZplError::FontError(
            "Invalid CFF PostScript font name".into(),
        ));
    }
    let (dict, _) = cff_single_index(rest)?;
    let mut pos = 0;
    while pos < dict.len() {
        let byte = dict[pos];
        pos += 1;
        let extra = match byte {
            28 => 2,
            29 => 4,
            30 => {
                loop {
                    let byte = *dict.get(pos).ok_or_else(invalid)?;
                    pos += 1;
                    if byte >> 4 == 0xF || byte & 0xF == 0xF {
                        break;
                    }
                    if byte >> 4 == 0xD || byte & 0xF == 0xD {
                        return Err(invalid());
                    }
                }
                continue;
            }
            32..=246 => 0,
            247..=254 => 1,
            12 => {
                let operator = *dict.get(pos).ok_or_else(invalid)?;
                pos += 1;
                if operator == 30 {
                    return Err(ZplError::FontError(
                        "CID-keyed CFF fonts require composite PDF fonts and are unsupported"
                            .into(),
                    ));
                }
                continue;
            }
            0..=11 | 13..=21 => 0,
            _ => return Err(invalid()),
        };
        pos = pos
            .checked_add(extra)
            .filter(|&end| end <= dict.len())
            .ok_or_else(invalid)?;
    }
    Ok(name)
}

/// Collected image data to be embedded as a PDF XObject during [`PdfNativeBackend::finalize`].
struct ImageXObject {
    name: String,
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
    image_counter: usize,
    /// Tracks which font identifiers (e.g. 'A', 'B', '0') have been used during rendering.
    used_fonts: HashSet<char>,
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
            image_counter: 0,
            used_fonts: HashSet::new(),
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

    /// Write a number with up to 3 decimals, trimming trailing zeros.
    fn put_num(buf: &mut Vec<u8>, v: f64) {
        if v == v.trunc() && v.abs() < 1e12 {
            let mut itoa = [0u8; 20];
            let mut n = v as i64;
            if n < 0 {
                buf.push(b'-');
                n = -n;
            }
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
        } else {
            let mut s = format!("{:.3}", v);
            while s.ends_with('0') {
                s.pop();
            }
            if s.ends_with('.') {
                s.pop();
            }
            buf.extend_from_slice(s.as_bytes());
        }
    }

    /// Emit `n1 n2 ... op\n`.
    fn emit_nums(&mut self, nums: &[f64], op: &str) {
        for n in nums {
            Self::put_num(&mut self.content, *n);
            self.content.push(b' ');
        }
        self.content.extend_from_slice(op.as_bytes());
        self.content.push(b'\n');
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

    /// Emit `(escaped) Tj\n` from text already validated and encoded as WinAnsi.
    fn emit_tj(&mut self, text: &[u8]) {
        self.content.push(b'(');
        for &b in text {
            match b {
                b'(' | b')' | b'\\' => {
                    self.content.push(b'\\');
                    self.content.push(b);
                }
                _ => self.content.push(b),
            }
        }
        self.content.extend_from_slice(b") Tj\n");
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

    /// Store raw RGB image data as a future XObject and emit the `cm` + `Do`
    /// operators that place it on the page.
    fn embed_rgb_image(
        &mut self,
        x_dots: f64,
        y_dots: f64,
        img_w: u32,
        img_h: u32,
        rgb_data: Vec<u8>,
    ) {
        let name = format!("Im{}", self.image_counter);
        self.image_counter += 1;

        let px = self.x_pt(x_dots);
        let py = self.y_pt_bottom(y_dots, img_h as f64);
        let pw = self.d2pt(img_w as f64);
        let ph = self.d2pt(img_h as f64);

        self.save_state();
        self.emit_nums(&[pw, 0.0, 0.0, ph, px, py], "cm");
        self.emit_name_op(&name, "Do");
        self.restore_state();

        self.images.push(ImageXObject {
            name,
            data: rgb_data,
            width: img_w,
            height: img_h,
            is_mask: false,
        });
    }

    /// Store 1-bit bitmap data as a future stencil-mask XObject and emit the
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
        let name = format!("Im{}", self.image_counter);
        self.image_counter += 1;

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
        self.emit_name_op(&name, "Do");
        self.restore_state();

        self.images.push(ImageXObject {
            name,
            data: bits,
            width: img_w,
            height: img_h,
            is_mask: true,
        });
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
        let metrics @ (_, text_h, _, gap) =
            crate::engine::font::interpretation_metrics(module_width.max(1));
        let band = (text_h.saturating_add(gap)) as f64;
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
        let (draw_w, draw_h) = if matches!(orientation, 'R' | 'B') {
            (total_h.ceil() as u32, sym_w.ceil() as u32)
        } else {
            (sym_w.ceil() as u32, total_h.ceil() as u32)
        };
        Self::validate_barcode_bounds(x, y, draw_w.max(1), draw_h.max(1))?;

        let guard_ext = if guard_extend && hri.is_some_and(|h| !h.above) {
            (mw * 5.0).min(hri_metrics.map_or(0.0, |(_, th, _, gap)| (th + gap) as f64))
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
                x as f64,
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
                x,
                y,
                orientation,
                mw,
                sym_w,
                total_h,
                text_ly,
                spec,
                metrics,
                Some(bars),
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
                x as f64,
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
                x,
                y,
                orientation,
                mw,
                sym_w,
                total_h,
                text_ly,
                spec,
                metrics,
                None,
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
                    x as f64,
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
                x,
                y,
                orientation,
                cw,
                sym_w,
                total_h,
                text_ly,
                spec,
                metrics,
                None,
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
                    x as f64,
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
                x,
                y,
                orientation,
                unit,
                sym_w,
                total_h,
                text_ly,
                spec,
                metrics,
                None,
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

    /// Computes EAN/UPC data group spans `(left_start, left_end, right_start, right_end)`
    /// in dot coordinates directly from `BarKind::Guard` bars.
    fn ean_upc_group_spans(bars: &[LinearBar], total_modules: f64) -> (f64, f64, f64, f64) {
        let first_normal = bars.iter().position(|b| b.kind == BarKind::Normal);
        let last_normal = bars.iter().rposition(|b| b.kind == BarKind::Normal);
        let (Some(fn_idx), Some(ln_idx)) = (first_normal, last_normal) else {
            return (0.0, total_modules * 0.5, total_modules * 0.5, total_modules);
        };
        let left_start = bars[fn_idx].x as f64;
        let right_end = (bars[ln_idx].x + bars[ln_idx].width) as f64;
        let center_guards: Vec<&LinearBar> = bars[fn_idx..=ln_idx]
            .iter()
            .filter(|b| b.kind == BarKind::Guard)
            .collect();
        if let (Some(first_c), Some(last_c)) = (center_guards.first(), center_guards.last()) {
            let left_end = first_c.x as f64;
            let right_start = (last_c.x + last_c.width) as f64;
            (left_start, left_end, right_start, right_end)
        } else {
            (left_start, right_end, right_end, right_end)
        }
    }

    /// Emits a rotated HRI text segment transformed from local barcode coordinates.
    #[allow(clippy::too_many_arguments)]
    fn emit_hri_segment(
        &mut self,
        x: u32,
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
            x as f64,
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
        x: u32,
        y: u32,
        orientation: char,
        module_width: f64,
        sym_w: f64,
        total_h: f64,
        text_ly: f64,
        spec: &HriSpec,
        metrics: (char, u32, u32, u32),
        bars: Option<&[LinearBar]>,
        reverse_print: bool,
    ) -> ZplResult<()> {
        let (font_char, text_h, text_w, _) = metrics;
        let eff_orient = if matches!(spec.orientation, 'N' | 'R' | 'I' | 'B') {
            spec.orientation
        } else {
            orientation
        };

        if !spec.above
            && let (Some(split), Some(bar_slice)) = (spec.split_segments.as_ref(), bars)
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
                bar_slice,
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

    /// Positions split EAN/UPC guard and group digits relative to the guard bars.
    #[allow(clippy::too_many_arguments)]
    fn draw_split_hri(
        &mut self,
        x: u32,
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
        bars: &[LinearBar],
        reverse_print: bool,
    ) -> ZplResult<()> {
        let total_modules = sym_w / module_width;
        let (ls, le, rs, re) = Self::ean_upc_group_spans(bars, total_modules);
        let pad = (module_width * 1.5).max(2.0);

        if let Some(lg) = &split.left_guard {
            let w = self.get_text_width(lg, font_char, Some(text_h), Some(text_w)) as f64;
            self.emit_hri_segment(
                x,
                y,
                orientation,
                -(w + pad),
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
            let span_start = ls * module_width;
            let span_w = (le - ls) * module_width;
            let w = self.get_text_width(&split.left_group, font_char, Some(text_h), Some(text_w))
                as f64;
            let lx = span_start + ((span_w - w) / 2.0).max(0.0);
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
        if !split.right_group.is_empty() {
            let span_start = rs * module_width;
            let span_w = (re - rs) * module_width;
            let w = self.get_text_width(&split.right_group, font_char, Some(text_h), Some(text_w))
                as f64;
            let lx = span_start + ((span_w - w) / 2.0).max(0.0);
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
        if let Some(rg) = &split.right_guard {
            self.emit_hri_segment(
                x,
                y,
                orientation,
                sym_w + pad,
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

    fn setup_font_manager(&mut self, font_manager: &FontManager) {
        self.font_manager = Some(Arc::new(font_manager.clone()));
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

        // Reject unsupported text before emitting q/BT, keeping the stream valid
        // if the caller handles the error and continues drawing.
        let encoded_text = text
            .chars()
            .map(|c| {
                char_to_winansi(c).ok_or_else(|| {
                    ZplError::FontError(format!(
                        "Character U+{:04X} is not representable in PDF WinAnsi encoding",
                        c as u32
                    ))
                })
            })
            .collect::<ZplResult<Vec<u8>>>()?;
        let (r, g, b) = Self::parse_hex_color_f64(&color)?;

        let layout = {
            let fm = self
                .font_manager
                .as_ref()
                .ok_or_else(|| ZplError::FontError("Font manager not initialized".into()))?;
            fm.text_layout(font, height, width)
                .ok_or_else(|| ZplError::FontError(format!("Font not found: {}", font)))?
                .1
        };

        self.used_fonts.insert(font);

        // PDF text space: `Tf 1` + a Tm scale of `s` renders a glyph em of
        // `s` points, so the matrix carries the em sizes (not the ^A values).
        let em_x_pt = self.d2pt(layout.em_x as f64);
        let em_y_pt = self.d2pt(layout.em_y as f64);
        // Distance from the character-cell top to the baseline, in dots.
        let baseline_dots = layout.baseline as f64;
        let h_dots = layout.cell_h as f64;
        let x = x as f64;
        let y = y as f64;

        // Text width anchors 'I'/'B' rotations.
        let tw_dots = if orientation == 'I' || orientation == 'B' {
            self.get_text_width(text, font, height, width) as f64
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
                self.x_pt(x + h_dots - baseline_dots),
                self.height_pt - y * self.scale,
            ],
            'I' => [
                -em_x_pt,
                0.0,
                0.0,
                -em_y_pt,
                self.x_pt(x + tw_dots),
                self.height_pt - (y + h_dots - baseline_dots) * self.scale,
            ],
            'B' => [
                0.0,
                em_x_pt,
                -em_y_pt,
                0.0,
                self.x_pt(x + baseline_dots),
                self.height_pt - (y + tw_dots) * self.scale,
            ],
            _ => [
                em_x_pt,
                0.0,
                0.0,
                em_y_pt,
                self.x_pt(x),
                self.height_pt - (y + baseline_dots) * self.scale,
            ],
        };

        self.save_state();
        if reverse_print {
            // White glyph fills under /BM /Difference invert every covered pixel
            // including ascenders/descenders, matching PNG alpha-blended XOR.
            self.begin_reverse_print();
        } else {
            self.set_fill_color(r, g, b);
        }

        self.emit_op("BT");
        self.emit_nums(&tm, "Tm");
        let font_resource_name = format!("F_{}", font);
        self.emit_name_op(&format!("{} 1", font_resource_name), "Tf");
        self.emit_tj(&encoded_text);
        self.emit_op("ET");
        self.restore_state();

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
            let inner_r = self.d2pt((r_dots - t).max(0.0));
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
        let rh = cfg.row_height.max(1);
        let mut h = ParamsHash::new();
        h.write_char(cfg.orientation);
        h.write_char(cfg.interpretation_line);
        h.write_char(cfg.mode);
        let key = CacheKey::new(CACHE_CODE49, h.finish(), data);
        let encoded = get_or_encode(key, || barcodes::encode_code49(&cfg, data))?;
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
        let t = (max(thickness, 1) as f64).min(w);
        let x = x as f64;
        let y = y as f64;

        // Filled parallelogram with horizontal thickness `t`.
        let pts: [(f64, f64); 4] = if diagonal_orientation == 'L' {
            // '\' top-left → bottom-right
            [(x, y), (x + t, y), (x + w, y + h), (x + w - t, y + h)]
        } else {
            // '/' bottom-left → top-right
            [(x, y + h), (x + t, y + h), (x + w, y), (x + w - t, y)]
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
        let mut doc = Document::with_version("1.6");
        let pages_id = doc.new_object_id();

        // ── embed fonts ────────────────────────────────────────────
        //
        // Font objects are built manually instead of using `lopdf::Document::
        // add_font`, which omits /Widths and /ToUnicode and stores descriptor
        // metrics in raw font units. Here every metric is normalized to the
        // 1000/em glyph space and a ToUnicode CMap makes text extraction
        // (copy/paste, search) work for the full WinAnsi range.
        let default_font_bytes: &[u8] = include_bytes!("../assets/IosevkaTermSlab-Regular.ttf");
        let mut font_dict = lopdf::Dictionary::new();
        // Dedup: multiple ZPL identifiers often map to the same font.
        let mut embedded_fonts: HashMap<String, lopdf::ObjectId> = HashMap::new();
        let tounicode_id = doc.add_object(Stream::new(dictionary! {}, build_tounicode_cmap()));

        for &font_char in &self.used_fonts {
            let resource_name = format!("F_{}", font_char);

            let actual_name = self
                .font_manager
                .as_ref()
                .and_then(|fm| fm.resolve_font_name(font_char).map(|s| s.to_string()))
                .unwrap_or_else(|| "Iosevka Term Slab".to_string());

            if let Some(font_id) = embedded_fonts.get(&actual_name) {
                font_dict.set(resource_name.as_str(), *font_id);
                continue;
            }

            let raw_bytes = self
                .font_manager
                .as_ref()
                .and_then(|fm| fm.resolve_font_bytes(font_char))
                .unwrap_or(default_font_bytes);

            let (font_subtype, font_file_key, font_name, stream_dict) =
                match pdf_font_format(raw_bytes)? {
                    PdfFontFormat::TrueType => (
                        "TrueType",
                        "FontFile2",
                        actual_name.as_bytes(),
                        dictionary! { "Length1" => raw_bytes.len() as i64 },
                    ),
                    PdfFontFormat::OpenTypeCff(name) => (
                        "Type1",
                        "FontFile3",
                        name,
                        dictionary! { "Subtype" => "OpenType" },
                    ),
                };
            let face = FontArc::try_from_vec(raw_bytes.to_vec())
                .map_err(|e| ZplError::FontError(format!("Invalid font data: {}", e)))?;
            let upem = face
                .units_per_em()
                .ok_or_else(|| ZplError::FontError("Font has no units-per-em value".into()))?
                as f64;
            if !upem.is_finite() || upem <= 0.0 {
                return Err(ZplError::FontError(
                    "Invalid font units-per-em value".into(),
                ));
            }
            let to_glyph_space = |v: f64| (v * 1000.0 / upem).round() as i64;

            // /Widths for the WinAnsi code range 32..=255.
            let widths: Vec<Object> = (0x20..=0xFFu32)
                .map(|code| {
                    let w = winansi_to_char(code as u8)
                        .map(|ch| to_glyph_space(face.h_advance_unscaled(face.glyph_id(ch)) as f64))
                        .unwrap_or(0);
                    w.into()
                })
                .collect();

            // Bounding box and style metrics via ttf-parser (lopdf::FontData).
            let fd = FontData::new(raw_bytes, actual_name.clone());

            let font_stream = Stream::new(stream_dict, raw_bytes.to_vec());
            let font_file_id = doc.add_object(font_stream);

            let mut descriptor = dictionary! {
                "Type" => "FontDescriptor",
                "FontName" => Object::Name(font_name.to_vec()),
                "Flags" => 32_i64,
                "FontBBox" => vec![
                    to_glyph_space(fd.font_bbox.0 as f64).into(),
                    to_glyph_space(fd.font_bbox.1 as f64).into(),
                    to_glyph_space(fd.font_bbox.2 as f64).into(),
                    to_glyph_space(fd.font_bbox.3 as f64).into(),
                ],
                "ItalicAngle" => fd.italic_angle,
                "Ascent" => to_glyph_space(fd.ascent as f64),
                "Descent" => to_glyph_space(fd.descent as f64),
                "CapHeight" => to_glyph_space(fd.cap_height as f64),
                "StemV" => 80_i64,
            };
            descriptor.set(font_file_key, font_file_id);
            let descriptor_id = doc.add_object(descriptor);

            let font_id = doc.add_object(dictionary! {
                "Type" => "Font",
                "Subtype" => font_subtype,
                "BaseFont" => Object::Name(font_name.to_vec()),
                "FirstChar" => 32_i64,
                "LastChar" => 255_i64,
                "Widths" => widths,
                "FontDescriptor" => descriptor_id,
                "Encoding" => "WinAnsiEncoding",
                "ToUnicode" => tounicode_id,
            });

            font_dict.set(resource_name.as_str(), font_id);
            embedded_fonts.insert(actual_name, font_id);
        }

        // ── XObject images ─────────────────────────────────────────
        let mut xobject_dict = lopdf::Dictionary::new();
        for img in &self.images {
            let mut encoder = ZlibEncoder::new(Vec::new(), self.compression);
            encoder
                .write_all(&img.data)
                .map_err(|e| ZplError::BackendError(e.to_string()))?;
            let compressed = encoder
                .finish()
                .map_err(|e| ZplError::BackendError(e.to_string()))?;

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
                    "Filter" => "FlateDecode",
                }
            } else {
                dictionary! {
                    "Type" => "XObject",
                    "Subtype" => "Image",
                    "Width" => img.width as i64,
                    "Height" => img.height as i64,
                    "ColorSpace" => "DeviceRGB",
                    "BitsPerComponent" => 8,
                    "Filter" => "FlateDecode",
                }
            };
            let img_stream = Stream::new(dict, compressed);
            let img_id = doc.add_object(img_stream);
            xobject_dict.set(img.name.as_str(), img_id);
        }

        // ── resources ──────────────────────────────────────────────
        let mut page_contents = std::mem::take(&mut self.finished_pages);
        page_contents.push(std::mem::take(&mut self.content));
        let mut page_reverse = std::mem::take(&mut self.finished_page_reverse);
        page_reverse.push(std::mem::replace(&mut self.uses_reverse_print, false));
        let any_reverse = page_reverse.iter().any(|&v| v);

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
        let mut kids: Vec<Object> = Vec::with_capacity(page_contents.len());
        for (mut content_bytes, is_reverse) in page_contents.into_iter().zip(page_reverse) {
            if is_reverse {
                // Guarantee an opaque white DeviceRGB backdrop inside the page
                // transparency group so `/BM /Difference` inverts white to black
                // consistently across viewers and RIPs.
                let mut white_bg = Vec::with_capacity(64 + content_bytes.len());
                white_bg.extend_from_slice(b"q\n1 1 1 rg\n0 0 ");
                Self::put_num(&mut white_bg, self.width_pt);
                white_bg.push(b' ');
                Self::put_num(&mut white_bg, self.height_pt);
                white_bg.extend_from_slice(b" re\nf\nQ\n");
                white_bg.extend_from_slice(&content_bytes);
                content_bytes = white_bg;
            }
            let content_id = doc.add_object(Stream::new(dictionary! {}, content_bytes));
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

        doc.compress();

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
        backend.setup_font_manager(&FontManager::default());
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

        // Orientation 'R': Tm must be rotated 90° CW ([0, -em_x, em_y, 0, ...]).
        let mut br = new_pdf(400, 400);
        br.draw_code128(20, 20, 'R', 40, 2, 'Y', 'N', 'N', 'N', "AB12", false)
            .unwrap();
        let sr = String::from_utf8_lossy(&br.content);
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
        // Should emit 3 split HRI Tj operators (left guard, left group, right group).
        assert_eq!(s.matches(" Tj\n").count(), 3);
        // Guard bars must be taller than normal bars (60 dots + 10 dot guard ext = 70 dots).
        let heights: Vec<f64> = s
            .lines()
            .filter_map(|l| l.strip_suffix(" re"))
            .map(|l| l.split_whitespace().nth(3).unwrap().parse().unwrap())
            .collect();
        let min_h = heights.iter().copied().fold(f64::INFINITY, f64::min);
        let max_h = heights.iter().copied().fold(0.0_f64, f64::max);
        assert!((min_h - b.d2pt(60.0)).abs() < 0.05);
        assert!((max_h - b.d2pt(70.0)).abs() < 0.05);
    }
}
