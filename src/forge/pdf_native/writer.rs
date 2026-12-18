//! Low-level PDF content-stream writer, coordinate transforms, color/state
//! helpers, and vector path builders.

use std::io::Write;

use flate2::write::ZlibEncoder;
use lopdf::Stream;

use crate::forge::layout::resolve_shape_rgb;
use crate::{ZplError, ZplResult};

use super::PdfNativeBackend;

/// Bézier control-point factor for approximating a quarter-circle arc.
const KAPPA: f64 = 0.5522847498;

/// Normalized PDF DeviceRGB color tuple `(r, g, b)` in `0.0..=1.0`.
pub(super) type PdfColor = (f64, f64, f64);

impl PdfNativeBackend {
    // ── coordinate helpers ──────────────────────────────────────────

    /// Convert a measurement in dots to PDF points.
    #[inline]
    pub(super) fn d2pt(&self, dots: f64) -> f64 {
        dots * self.scale
    }

    /// ZPL x-dot → PDF x-point (origin stays at the left).
    #[inline]
    pub(super) fn x_pt(&self, x: f64) -> f64 {
        x * self.scale
    }

    /// PDF y for the **bottom** edge of an object whose top-left is at ZPL row
    /// `y` with height `h` (both in dots).
    #[inline]
    pub(super) fn y_pt_bottom(&self, y: f64, h: f64) -> f64 {
        self.height_pt - (y + h) * self.scale
    }

    // ── colour helpers ─────────────────────────────────────────────

    /// Parse a validated colour into PDF components in 0.0 – 1.0.
    /// An absent colour is black; malformed values return an error.
    pub(super) fn parse_hex_color_f64(color: &Option<String>) -> ZplResult<PdfColor> {
        let [r, g, b] = crate::forge::parse_hex_color(color.as_deref())?;
        Ok((r as f64 / 255.0, g as f64 / 255.0, b as f64 / 255.0))
    }

    /// Resolves shape stroke colour for `^GB`/`^GC`/`^GE`/`^GD`.
    ///
    /// Returns `Ok(None)` for white shapes with `reverse_print` enabled (white
    /// has no black ink to invert).
    pub(super) fn resolve_shape_color(
        color: char,
        custom_color: &Option<String>,
        reverse_print: bool,
    ) -> ZplResult<Option<PdfColor>> {
        Ok(
            resolve_shape_rgb(color, custom_color.as_deref(), reverse_print)?
                .map(|[r, g, b]| (r as f64 / 255.0, g as f64 / 255.0, b as f64 / 255.0)),
        )
    }

    // ── low-level PDF operation emitters ────────────────────────────
    //
    // Operators are written directly as content-stream bytes instead of
    // accumulating `lopdf::content::Operation` values: barcodes and QR codes
    // emit thousands of `re` rectangles, and the per-operation allocations
    // dominated render time.

    /// Write a `usize` in decimal without allocating.
    #[inline]
    pub(super) fn put_usize(buf: &mut Vec<u8>, mut n: usize) {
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
    pub(super) fn put_i64(buf: &mut Vec<u8>, mut n: i64) {
        if n < 0 {
            buf.push(b'-');
            n = n.wrapping_neg();
        }
        Self::put_usize(buf, n as usize);
    }

    /// Write a `u16` as 4 uppercase hex digits without allocating.
    #[inline]
    pub(super) fn put_hex_u16(buf: &mut Vec<u8>, v: u16) {
        const HEX: &[u8; 16] = b"0123456789ABCDEF";
        buf.push(HEX[((v >> 12) & 0xF) as usize]);
        buf.push(HEX[((v >> 8) & 0xF) as usize]);
        buf.push(HEX[((v >> 4) & 0xF) as usize]);
        buf.push(HEX[(v & 0xF) as usize]);
    }

    /// Write a number with up to 3 decimals using zero-alloc fixed-point formatting,
    /// trimming trailing zeros and any trailing decimal point.
    pub(super) fn put_num(buf: &mut Vec<u8>, v: f64) {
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
    pub(super) fn emit_nums_to(buf: &mut Vec<u8>, nums: &[f64], op: &str) {
        for n in nums {
            Self::put_num(buf, *n);
            buf.push(b' ');
        }
        buf.extend_from_slice(op.as_bytes());
        buf.push(b'\n');
    }

    /// Emit `n1 n2 ... op\n`.
    pub(super) fn emit_nums(&mut self, nums: &[f64], op: &str) {
        Self::emit_nums_to(&mut self.content, nums, op);
    }

    /// Emit a bare operator: `op\n`.
    pub(super) fn emit_op(&mut self, op: &str) {
        self.content.extend_from_slice(op.as_bytes());
        self.content.push(b'\n');
    }

    /// Emit `/Name op\n`.
    pub(super) fn emit_name_op(&mut self, name: &str, op: &str) {
        self.content.push(b'/');
        self.content.extend_from_slice(name.as_bytes());
        self.content.push(b' ');
        self.content.extend_from_slice(op.as_bytes());
        self.content.push(b'\n');
    }

    /// Builds a PDF [`Stream`] compressing `data` directly with `self.compression`.
    /// When `self.compression` is `Compression::none()` (level 0), stores bytes raw
    /// without `/Filter` to avoid zlib header overhead.
    pub(super) fn make_stream(
        &self,
        mut dict: lopdf::Dictionary,
        data: &[u8],
    ) -> ZplResult<Stream> {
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

    pub(super) fn set_fill_color(&mut self, r: f64, g: f64, b: f64) {
        self.emit_nums(&[r, g, b], "rg");
    }

    pub(super) fn save_state(&mut self) {
        self.emit_op("q");
    }

    pub(super) fn restore_state(&mut self) {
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
    pub(super) fn begin_reverse_print(&mut self) {
        self.uses_reverse_print = true;
        self.emit_name_op("GS_Diff", "gs");
        self.set_fill_color(1.0, 1.0, 1.0);
    }

    // ── path construction ──────────────────────────────────────────

    /// Append path operators for a rounded rectangle.
    ///
    /// `(x, y)` is the **bottom-left** corner in PDF coordinates; `w` and `h`
    /// extend to the right and upward.
    pub(super) fn push_rounded_rect_path(&mut self, x: f64, y: f64, w: f64, h: f64, r: f64) {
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
    pub(super) fn push_ellipse_path(&mut self, cx: f64, cy: f64, rx: f64, ry: f64) {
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
}
