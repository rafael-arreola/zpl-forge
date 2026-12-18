//! PNG rendering backend for ZPL label output.
//!
//! This module provides [`PngBackend`], which rasterizes ZPL commands into
//! adaptive monochrome (`L8`) or color (`RGB8`) PNG images using the `image`
//! and `imageproc` crates.

mod barcode;
mod canvas;
mod gic_cache;

use std::cmp::max;
use std::sync::Arc;

use ab_glyph::{Font, FontArc, PxScaleFont, ScaleFont};
use image::{
    ExtendedColorType, ImageBuffer, ImageEncoder, Luma, LumaA, Rgb, Rgba, RgbaImage,
    codecs::png::{CompressionType, FilterType, PngEncoder},
    imageops::{overlay, rotate90, rotate180, rotate270},
};
use imageproc::drawing::draw_text_mut;

use self::canvas::{Canvas, inside_rounded_rect};
use self::gic_cache::{CachedGicImage, decode_resize_gic_cached};
use crate::engine::{
    AztecConfig, Barcode1DConfig, Barcode1DKind, CodablockConfig, Code49Config, Code128Config,
    DataMatrixConfig, FontManager, Gs1DataBarConfig, MaxiCodeConfig, Pdf417Config, Tlc39Config,
    ZplForgeBackend,
};
use crate::forge::barcodes::cache::{
    CACHE_AZTEC, CACHE_BARCODE_1D, CACHE_CODABLOCK, CACHE_CODE39, CACHE_CODE49, CACHE_CODE128,
    CACHE_DATAMATRIX, CACHE_GS1_DATABAR, CACHE_MAXICODE, CACHE_MICROPDF417, CACHE_PDF417,
    CACHE_QRCODE, CACHE_TLC39, CacheKey, ParamsHash, barcode_1d_kind_tag, get_or_encode,
};
use crate::forge::layout::{resolve_shape_rgb, validate_draw_bounds};
use crate::forge::{
    MAX_IMAGE_DIMENSION, QR_ORIGIN_Y_OFFSET, barcodes, bitmap_size, parse_hex_color,
    validate_raster_dimensions,
};
use crate::{ZplError, ZplResult};

#[inline]
fn measure_text_width_scaled(font: &FontArc, scaled: &PxScaleFont<&FontArc>, text: &str) -> u32 {
    let mut w = 0.0_f32;
    let mut last = None;
    for c in text.chars() {
        let gid = font.glyph_id(c);
        if let Some(prev) = last {
            w += scaled.kern(prev, gid);
        }
        w += scaled.h_advance(gid);
        last = Some(gid);
    }
    w.ceil() as u32
}

/// A rendering backend that produces PNG images.
///
/// Pages start as a monochrome 8-bit grayscale canvas (`L8`, 1 byte/pixel) and
/// lazily promote to `RGB8` (3 bytes/pixel) only if a non-grayscale color is
/// actually drawn via `^GTC`, `^GLC`, or a color `^GIC` image.
pub struct PngBackend {
    canvas: Canvas,
    font_manager: Option<Arc<FontManager>>,
    resolution: f32,
    compression: CompressionType,
    filter: FilterType,
    initialized: bool,
    cleared: bool,
    has_color: bool,
}

impl Default for PngBackend {
    fn default() -> Self {
        Self::new()
    }
}

impl PngBackend {
    /// Creates a new `PngBackend` instance with an empty canvas.
    pub fn new() -> Self {
        Self {
            canvas: Canvas::empty(),
            font_manager: None,
            resolution: 203.0,
            compression: CompressionType::Default,
            filter: FilterType::Adaptive,
            initialized: false,
            cleared: false,
            has_color: false,
        }
    }

    /// Configures the PNG deflate compression level used by [`finalize`](ZplForgeBackend::finalize).
    pub fn with_compression(mut self, compression: CompressionType) -> Self {
        self.compression = compression;
        self
    }

    /// Configures the PNG row filter used by [`finalize`](ZplForgeBackend::finalize).
    pub fn with_filter(mut self, filter: FilterType) -> Self {
        self.filter = filter;
        self
    }

    /// Preset favoring encoding speed (`CompressionType::Fast` + `FilterType::Sub`).
    pub fn fast(mut self) -> Self {
        self.compression = CompressionType::Fast;
        self.filter = FilterType::Sub;
        self
    }

    #[inline]
    fn ensure_color(&mut self, rgb: [u8; 3]) {
        self.has_color = self.canvas.ensure_color(rgb);
    }

    fn validate_barcode_input(height: u32, module_width: u32, data: &str) -> ZplResult<()> {
        validate_raster_dimensions(module_width.max(1), height)?;
        // Bound native encoding and numeric normalization before they allocate.
        if data.len() > MAX_IMAGE_DIMENSION as usize {
            return Err(ZplError::BackendError(
                "Barcode data exceeds the raster input limit".into(),
            ));
        }
        Ok(())
    }

    pub(super) fn get_text_width(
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
}

impl ZplForgeBackend for PngBackend {
    fn setup_page(&mut self, width: f64, height: f64, resolution: f32) {
        let w = (width as u32).min(MAX_IMAGE_DIMENSION);
        let h = (height as u32).min(MAX_IMAGE_DIMENSION);
        match &mut self.canvas {
            Canvas::Gray(img) if img.width() == w && img.height() == h => {
                if !self.cleared {
                    img.as_mut().fill(255);
                }
            }
            _ => {
                self.canvas = Canvas::Gray(ImageBuffer::from_pixel(w, h, Luma([255])));
            }
        }
        self.initialized = true;
        self.cleared = false;
        self.has_color = false;
        self.resolution = if resolution.is_finite() && resolution > 0.0 {
            resolution
        } else {
            203.0
        };
    }

    fn reset(&mut self) {
        match &mut self.canvas {
            Canvas::Gray(img) => {
                img.as_mut().fill(255);
                self.cleared = true;
            }
            Canvas::Rgb(_) => {
                // Drop the 3x RGB buffer so the next monochrome label starts as Gray (L8).
                self.canvas = Canvas::empty();
                self.cleared = false;
            }
        }
        self.initialized = false;
        self.has_color = false;
        self.resolution = 203.0;
    }

    fn new_page(&mut self) -> ZplResult<()> {
        Err(ZplError::BackendError(
            "PngBackend only supports single-page labels; use PdfNativeBackend for multi-page rendering".into(),
        ))
    }

    fn setup_font_manager(&mut self, font_manager: Arc<FontManager>) {
        self.font_manager = Some(font_manager);
    }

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
        let text_color = Rgb(parse_hex_color(color.as_deref())?);
        if text.is_empty() {
            return Ok(());
        }
        validate_raster_dimensions(width.unwrap_or(1).max(1), height.unwrap_or(1).max(1))?;

        if !reverse_print {
            self.ensure_color(text_color.0);
        }

        let fm = self
            .font_manager
            .as_ref()
            .ok_or_else(|| ZplError::FontError("Font manager not initialized".into()))?;
        let (font_ref, layout) = fm
            .text_layout(font, height, width)
            .ok_or_else(|| ZplError::FontError(format!("Font not found: {}", font)))?;
        let scale = layout.px;
        if !scale.x.is_finite()
            || !scale.y.is_finite()
            || scale.x <= 0.0
            || scale.y <= 0.0
            || !layout.cell_h.is_finite()
            || layout.cell_h <= 0.0
            || !layout.baseline.is_finite()
        {
            return Err(ZplError::FontError("Invalid text layout dimensions".into()));
        }

        // Reuse a single layout and scaled font handle for metrics, width, and drawing.
        let scaled = font_ref.as_scaled(scale);
        // imageproc places the baseline at `y + ascent`; shift so capital
        // letters start exactly at the ZPL cell top (Zebra behavior).
        let ascent = scaled.ascent();
        let offset = (layout.baseline - ascent).round();
        if !offset.is_finite() || offset.abs() > MAX_IMAGE_DIMENSION as f32 {
            return Err(ZplError::FontError(
                "Text baseline offset exceeds raster limits".into(),
            ));
        }
        let y_offset = offset as i32;
        let x_offset = layout.x_offset.round() as i32;
        let text = crate::engine::font::normalize_font_text(font, text);
        let text = text.as_ref();
        let text_w = measure_text_width_scaled(font_ref, &scaled, text).max(1);
        let font_h = (layout.cell_h.ceil() as u32).max(1);
        validate_raster_dimensions(text_w, font_h)?;

        // Ink can rise above the cap line and descend below the character cell.
        // Keep that padding in the mask, then compensate at the blit anchor.
        let left_pad = (-x_offset).max(0) as u32;
        let top_pad = (-y_offset).max(0) as u32;
        let descent = scaled.descent();
        let ink_bottom = (layout.baseline - descent).ceil();
        if !ink_bottom.is_finite() || ink_bottom.abs() > 2.0 * MAX_IMAGE_DIMENSION as f32 {
            return Err(ZplError::FontError(
                "Text ink bounds exceed raster limits".into(),
            ));
        }
        let bottom_pad = (ink_bottom as i32 - font_h as i32).max(0) as u32;
        let temp_w = text_w
            .checked_add(left_pad)
            .ok_or_else(|| ZplError::FontError("Text raster dimensions overflow".into()))?;
        let temp_h = font_h
            .checked_add(top_pad)
            .and_then(|h| h.checked_add(bottom_pad))
            .ok_or_else(|| ZplError::FontError("Text raster dimensions overflow".into()))?;
        validate_raster_dimensions(temp_w, temp_h)?;

        if !reverse_print && !matches!(orientation, 'R' | 'I' | 'B') {
            validate_draw_bounds(x, y, text_w, temp_h)?;
            let draw_x = (x as i32)
                .checked_add(x_offset)
                .ok_or_else(|| ZplError::FontError("Text coordinates overflow".into()))?;
            let draw_y = (y as i32)
                .checked_add(y_offset)
                .ok_or_else(|| ZplError::FontError("Text coordinates overflow".into()))?;
            match &mut self.canvas {
                Canvas::Gray(img) => draw_text_mut(
                    img,
                    Luma([text_color.0[0]]),
                    draw_x,
                    draw_y,
                    scale,
                    font_ref,
                    text,
                ),
                Canvas::Rgb(img) => {
                    draw_text_mut(img, text_color, draw_x, draw_y, scale, font_ref, text)
                }
            }
            return Ok(());
        }

        match &mut self.canvas {
            Canvas::Gray(img) => {
                // Keep luma constant under transparent pixels so coverage blending
                // does not multiply an already coverage-weighted value a second time.
                let fg_luma = text_color.0[0];
                let mut tmp = ImageBuffer::from_pixel(temp_w, temp_h, LumaA([fg_luma, 0]));
                draw_text_mut(
                    &mut tmp,
                    LumaA([fg_luma, 255]),
                    x_offset + left_pad as i32,
                    y_offset + top_pad as i32,
                    scale,
                    font_ref,
                    text,
                );

                // Only padding landing on the low-index side displaces the cell origin.
                let (rotated, pad_x, pad_y) = match orientation {
                    'R' => (rotate90(&tmp), bottom_pad, left_pad),
                    'I' => (rotate180(&tmp), 0, bottom_pad),
                    'B' => (rotate270(&tmp), top_pad, 0),
                    _ => (tmp, left_pad, top_pad),
                };

                let (cw, ch) = img.dimensions();
                for (sx, sy, p) in rotated.enumerate_pixels() {
                    let alpha = u32::from(p.0[1]);
                    if alpha == 0 {
                        continue;
                    }
                    let dx = i64::from(x) + i64::from(sx) - i64::from(pad_x);
                    let dy = i64::from(y) + i64::from(sy) - i64::from(pad_y);
                    if (0..i64::from(cw)).contains(&dx) && (0..i64::from(ch)).contains(&dy) {
                        let pixel = &mut img[(dx as u32, dy as u32)].0[0];
                        let background = *pixel;
                        let foreground = if reverse_print {
                            background ^ 255
                        } else {
                            p.0[0]
                        };
                        *pixel = ((u32::from(background) * (255 - alpha)
                            + u32::from(foreground) * alpha
                            + 127)
                            / 255) as u8;
                    }
                }
            }
            Canvas::Rgb(img) => {
                // Keep RGB constant under transparent pixels so coverage blending does
                // not multiply an already coverage-weighted color a second time.
                let mut tmp = RgbaImage::from_pixel(
                    temp_w,
                    temp_h,
                    Rgba([text_color.0[0], text_color.0[1], text_color.0[2], 0]),
                );
                let text_rgba = Rgba([text_color.0[0], text_color.0[1], text_color.0[2], 255]);
                draw_text_mut(
                    &mut tmp,
                    text_rgba,
                    x_offset + left_pad as i32,
                    y_offset + top_pad as i32,
                    scale,
                    font_ref,
                    text,
                );

                // Only padding landing on the low-index side displaces the cell origin.
                let (rotated, pad_x, pad_y) = match orientation {
                    // 90° cw: bottom padding lands on the left, left padding on top.
                    'R' => (rotate90(&tmp), bottom_pad, left_pad),
                    // 180°: bottom padding lands on top.
                    'I' => (rotate180(&tmp), 0, bottom_pad),
                    // 270° cw: top padding lands on the left.
                    'B' => (rotate270(&tmp), top_pad, 0),
                    _ => (tmp, left_pad, top_pad),
                };

                let (cw, ch) = img.dimensions();
                for (sx, sy, p) in rotated.enumerate_pixels() {
                    let alpha = u32::from(p.0[3]);
                    if alpha == 0 {
                        continue;
                    }
                    let dx = i64::from(x) + i64::from(sx) - i64::from(pad_x);
                    let dy = i64::from(y) + i64::from(sy) - i64::from(pad_y);
                    if (0..i64::from(cw)).contains(&dx) && (0..i64::from(ch)).contains(&dy) {
                        let pixel = &mut img[(dx as u32, dy as u32)];
                        for channel in 0..3 {
                            let background = pixel.0[channel];
                            let foreground = if reverse_print {
                                background ^ 255
                            } else {
                                p.0[channel]
                            };
                            pixel.0[channel] = ((u32::from(background) * (255 - alpha)
                                + u32::from(foreground) * alpha
                                + 127)
                                / 255) as u8;
                        }
                    }
                }
            }
        }
        Ok(())
    }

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
        let w = max(max(width, thickness), 1);
        let h = max(max(height, thickness), 1);
        let t = thickness;
        let r_out = (rounding.min(8) as f32 / 8.0) * (w.min(h) as f32 * 0.5);
        validate_draw_bounds(x, y, w, h)?;

        let Some(draw_rgb) = resolve_shape_rgb(color, custom_color.as_deref(), reverse_print)?
        else {
            return Ok(());
        };
        let draw_color = Rgb(draw_rgb);
        if !reverse_print {
            self.ensure_color(draw_rgb);
        }

        // Compare before doubling: an oversized thickness simply fills the box.
        let has_inner = t < w.div_ceil(2) && t < h.div_ceil(2);
        let (cw, ch) = self.canvas.dimensions();
        let x_start = x.min(cw);
        let y_start = y.min(ch);
        let x_end = x.saturating_add(w).min(cw);
        let y_end = y.saturating_add(h).min(ch);

        if r_out <= 0.0 {
            if !has_inner {
                for py in y_start..y_end {
                    for px in x_start..x_end {
                        self.canvas.paint_pixel(px, py, draw_color, reverse_print);
                    }
                }
            } else {
                let inner_x0 = x.saturating_add(t).min(x_end);
                let inner_y0 = y.saturating_add(t).min(y_end);
                let inner_x1 = x.saturating_add(w - t).min(x_end);
                let inner_y1 = y.saturating_add(h - t).min(y_end);
                for py in y_start..y_end {
                    if py < inner_y0 || py >= inner_y1 {
                        for px in x_start..x_end {
                            self.canvas.paint_pixel(px, py, draw_color, reverse_print);
                        }
                    } else {
                        for px in x_start..inner_x0 {
                            self.canvas.paint_pixel(px, py, draw_color, reverse_print);
                        }
                        for px in inner_x1..x_end {
                            self.canvas.paint_pixel(px, py, draw_color, reverse_print);
                        }
                    }
                }
            }
            return Ok(());
        }

        let wf = w as f32;
        let hf = h as f32;
        let tf = t as f32;
        let iw = (w.saturating_sub(t.saturating_mul(2))) as f32;
        let ih = (h.saturating_sub(t.saturating_mul(2))) as f32;
        // Match Labelary: outer and inner cutouts both apply the same rounding
        // fraction to their own half-minimum dimension.
        let r_in = (rounding.min(8) as f32 / 8.0) * (iw.min(ih) * 0.5);

        for py in y_start..y_end {
            let cy = (py - y) as f32 + 0.5;
            for px in x_start..x_end {
                let cx = (px - x) as f32 + 0.5;
                if !inside_rounded_rect(cx, cy, wf, hf, r_out) {
                    continue;
                }
                if has_inner && inside_rounded_rect(cx - tf, cy - tf, iw, ih, r_in) {
                    continue;
                }
                self.canvas.paint_pixel(px, py, draw_color, reverse_print);
            }
        }
        Ok(())
    }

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
        let diameter = radius
            .checked_mul(2)
            .ok_or_else(|| ZplError::BackendError("Circle dimensions overflow".into()))?;
        let res = self.canvas.draw_ellipse_ring(
            x,
            y,
            diameter,
            diameter,
            thickness,
            color,
            custom_color,
            reverse_print,
        );
        self.has_color = self.canvas.is_rgb();
        res
    }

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
        let res = self.canvas.draw_ellipse_ring(
            x,
            y,
            width,
            height,
            thickness,
            color,
            custom_color,
            reverse_print,
        );
        self.has_color = self.canvas.is_rgb();
        res
    }

    fn draw_graphic_field(
        &mut self,
        x: u32,
        y: u32,
        width: u32,
        height: u32,
        data: &[u8],
        reverse_print: bool,
    ) -> ZplResult<()> {
        let expected_bytes = bitmap_size(width, height)?;
        if data.len() != expected_bytes {
            return Err(ZplError::ImageError(format!(
                "Graphic field data length mismatch: expected {expected_bytes}, got {}",
                data.len()
            )));
        }
        validate_draw_bounds(x, y, width, height)?;
        let row_bytes = width.div_ceil(8) as usize;
        let (cw, ch) = self.canvas.dimensions();
        let (cw_i, ch_i) = (i64::from(cw), i64::from(ch));
        let (px0, py0) = (i64::from(x), i64::from(y));

        match &mut self.canvas {
            Canvas::Gray(img) => {
                let stride = cw as usize;
                let buf = img.as_mut();
                for (row_idx, row_data) in data.chunks(row_bytes).enumerate() {
                    if row_idx as u32 >= height {
                        break;
                    }
                    let dy = py0 + row_idx as i64;
                    if dy < 0 || dy >= ch_i {
                        continue;
                    }
                    let row_off = dy as usize * stride;
                    for (byte_idx, &byte) in row_data.iter().enumerate() {
                        if byte == 0 {
                            continue;
                        }
                        let base_x = px0 + (byte_idx as i64 * 8);
                        if base_x >= cw_i {
                            break;
                        }
                        for bit_idx in 0..8u32 {
                            if byte_idx as u32 * 8 + bit_idx >= width {
                                break;
                            }
                            if (byte & (0x80 >> bit_idx)) != 0 {
                                let dx = base_x + i64::from(bit_idx);
                                if dx >= 0 && dx < cw_i {
                                    let p = &mut buf[row_off + dx as usize];
                                    if reverse_print {
                                        *p ^= 255;
                                    } else {
                                        *p = 0;
                                    }
                                }
                            }
                        }
                    }
                }
            }
            Canvas::Rgb(img) => {
                for (row_idx, row_data) in data.chunks(row_bytes).enumerate() {
                    if row_idx as u32 >= height {
                        break;
                    }
                    let dy = py0 + row_idx as i64;
                    if dy < 0 || dy >= ch_i {
                        continue;
                    }
                    let dy_u = dy as u32;
                    for (byte_idx, &byte) in row_data.iter().enumerate() {
                        if byte == 0 {
                            continue;
                        }
                        let base_x = px0 + (byte_idx as i64 * 8);
                        if base_x >= cw_i {
                            break;
                        }
                        for bit_idx in 0..8u32 {
                            if byte_idx as u32 * 8 + bit_idx >= width {
                                break;
                            }
                            if (byte & (0x80 >> bit_idx)) != 0 {
                                let dx = base_x + i64::from(bit_idx);
                                if dx >= 0 && dx < cw_i {
                                    let pixel = &mut img[(dx as u32, dy_u)];
                                    if reverse_print {
                                        pixel.0[0] ^= 255;
                                        pixel.0[1] ^= 255;
                                        pixel.0[2] ^= 255;
                                    } else {
                                        *pixel = Rgb([0, 0, 0]);
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
        Ok(())
    }

    fn draw_graphic_image_custom(
        &mut self,
        x: u32,
        y: u32,
        width: u32,
        height: u32,
        data: &str,
    ) -> ZplResult<()> {
        validate_raster_dimensions(width.max(1), height.max(1))?;
        let cached = decode_resize_gic_cached(data, width, height)?;
        match cached.as_ref() {
            CachedGicImage::Gray(src) => match &mut self.canvas {
                Canvas::Gray(dst) => overlay(dst, src, x as i64, y as i64),
                Canvas::Rgb(dst) => {
                    let (sw, sh) = src.dimensions();
                    let (cw, ch) = dst.dimensions();
                    for sy in 0..sh {
                        let dy = y as i64 + sy as i64;
                        if dy < 0 || dy >= ch as i64 {
                            continue;
                        }
                        for sx in 0..sw {
                            let dx = x as i64 + sx as i64;
                            if dx < 0 || dx >= cw as i64 {
                                continue;
                            }
                            let l = src[(sx, sy)].0[0];
                            dst[(dx as u32, dy as u32)] = Rgb([l, l, l]);
                        }
                    }
                }
            },
            CachedGicImage::Rgb(src) => {
                let dst = self.canvas.promote_to_rgb();
                self.has_color = true;
                overlay(dst, src, x as i64, y as i64);
            }
        }
        Ok(())
    }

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
                ratio: 0.0,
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
        Self::validate_barcode_input(cfg.height, cfg.module_width, data)?;
        let mut h = ParamsHash::new();
        h.write_char(cfg.orientation);
        h.write_char(cfg.interpretation_line);
        h.write_char(cfg.interpretation_line_above);
        h.write_char(cfg.check_digit);
        h.write_char(cfg.mode);
        let key = CacheKey::new(CACHE_CODE128, h.finish(), data);
        let encoded = get_or_encode(key, || barcodes::encode_code128(&cfg, data))?;
        self.render_encoded_barcode(
            x,
            y,
            cfg.orientation,
            cfg.height,
            cfg.module_width.max(1),
            cfg.module_width.max(1),
            cfg.height.max(1),
            &encoded,
            reverse_print,
        )
    }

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
        Self::validate_barcode_input(mag, mag, data)?;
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
            .checked_add(QR_ORIGIN_Y_OFFSET)
            .ok_or_else(|| ZplError::BackendError("QR origin coordinates overflow".into()))?;
        self.render_encoded_barcode(
            x,
            y,
            orientation,
            mag,
            mag,
            mag,
            mag,
            &encoded,
            reverse_print,
        )
    }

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
                aspect_ratio: None,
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
        Self::validate_barcode_input(m, m, data)?;
        let mut h = ParamsHash::new();
        h.write_u32(cfg.quality);
        h.write_opt_u32(cfg.columns);
        h.write_opt_u32(cfg.rows);
        h.write_opt_u32(cfg.format_id);
        h.write_opt_char(cfg.escape_char);
        h.write_opt_u32(cfg.aspect_ratio);
        let key = CacheKey::new(CACHE_DATAMATRIX, h.finish(), data);
        let encoded = get_or_encode(key, || barcodes::encode_datamatrix(&cfg, data))?;
        self.render_encoded_barcode(x, y, cfg.orientation, m, m, m, m, &encoded, reverse_print)
    }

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
        Self::validate_barcode_input(ch, cw, data)?;
        let mut h = ParamsHash::new();
        h.write_u32(cfg.security_level);
        h.write_opt_u32(cfg.columns);
        h.write_opt_u32(cfg.rows);
        h.write_bool(cfg.truncate);
        let key = CacheKey::new(CACHE_PDF417, h.finish(), data);
        let encoded = get_or_encode(key, || barcodes::encode_pdf417(&cfg, data))?;
        self.render_encoded_barcode(
            x,
            y,
            cfg.orientation,
            ch,
            cw,
            cw,
            ch,
            &encoded,
            reverse_print,
        )
    }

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
        let ch = max(height, 1);
        let cw = 2u32;
        Self::validate_barcode_input(ch, cw, data)?;
        let mut h = ParamsHash::new();
        h.write_u32(mode);
        let key = CacheKey::new(CACHE_MICROPDF417, h.finish(), data);
        let encoded = get_or_encode(key, || barcodes::encode_micropdf417(mode, data))?;
        self.render_encoded_barcode(x, y, orientation, ch, cw, cw, ch, &encoded, reverse_print)
    }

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
                ecc_percent: 0,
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
        Self::validate_barcode_input(m, m, data)?;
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
        self.render_encoded_barcode(x, y, cfg.orientation, m, m, m, m, &encoded, reverse_print)
    }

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
        Self::validate_barcode_input(height, module_width, data)?;
        let mw = module_width.max(1);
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
            x,
            y,
            orientation,
            height,
            mw,
            mw,
            height.max(1),
            &encoded,
            reverse_print,
        )
    }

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
                stop_char: 'B',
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
        Self::validate_barcode_input(cfg.height, cfg.module_width, data)?;
        let mw = cfg.module_width.max(1);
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
            x,
            y,
            cfg.orientation,
            cfg.height,
            mw,
            mw,
            cfg.height.max(1),
            &encoded,
            reverse_print,
        )
    }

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
        Self::validate_barcode_input(bh, mag, data)?;
        let mut h = ParamsHash::new();
        h.write_u32(cfg.symbology_type);
        h.write_u32(cfg.separator_height);
        h.write_u32(cfg.segment_width);
        let key = CacheKey::new(CACHE_GS1_DATABAR, h.finish(), data);
        let encoded = get_or_encode(key, || barcodes::encode_gs1_databar(&cfg, data))?;
        self.render_encoded_barcode(
            x,
            y,
            cfg.orientation,
            bh,
            mag,
            mag,
            mag,
            &encoded,
            reverse_print,
        )
    }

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
        Self::validate_barcode_input(rh, mw, data)?;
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
            x,
            y,
            cfg.orientation,
            rh,
            mw,
            mw,
            rh,
            &encoded,
            reverse_print,
        )
    }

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
        Self::validate_barcode_input(rh, mw, data)?;
        let mut h = ParamsHash::new();
        h.write_char(cfg.orientation);
        h.write_char(cfg.interpretation_line);
        h.write_char(cfg.mode);
        let key = CacheKey::new(CACHE_CODE49, h.finish(), data);
        let encoded = get_or_encode(key, || barcodes::encode_code49(&cfg, data))?;
        // bwipp emits Code 49 as a BitGrid with rowheight=8 and sepheight=1
        // already baked into grid rows; scale uniformly by module_width.
        self.render_encoded_barcode(
            x,
            y,
            cfg.orientation,
            mw,
            mw,
            mw,
            mw,
            &encoded,
            reverse_print,
        )
    }

    fn draw_maxicode(
        &mut self,
        x: u32,
        y: u32,
        cfg: MaxiCodeConfig,
        data: &str,
        reverse_print: bool,
    ) -> ZplResult<()> {
        Self::validate_barcode_input(1, 1, data)?;
        let mut h = ParamsHash::new();
        h.write_u32(cfg.mode);
        h.write_u32(cfg.symbol_number);
        h.write_u32(cfg.total_symbols);
        let key = CacheKey::new(CACHE_MAXICODE, h.finish(), data);
        let encoded = get_or_encode(key, || barcodes::encode_maxicode(&cfg, data))?;
        self.render_encoded_barcode(x, y, 'N', 1, 1, 1, 1, &encoded, reverse_print)
    }

    fn draw_tlc39(
        &mut self,
        x: u32,
        y: u32,
        cfg: Tlc39Config,
        data: &str,
        reverse_print: bool,
    ) -> ZplResult<()> {
        let unit = cfg.mpdf_width.max(1);
        let ch = cfg.mpdf_row_height.max(1);
        Self::validate_barcode_input(cfg.c39_height.max(ch), unit, data)?;
        let mut h = ParamsHash::new();
        h.write_u32(cfg.c39_width);
        h.write_f32(cfg.c39_ratio);
        h.write_u32(cfg.c39_height);
        h.write_u32(cfg.mpdf_width);
        h.write_u32(cfg.mpdf_row_height);
        let key = CacheKey::new(CACHE_TLC39, h.finish(), data);
        let encoded = get_or_encode(key, || barcodes::encode_tlc39(&cfg, data))?;
        self.render_encoded_barcode(
            x,
            y,
            cfg.orientation,
            ch,
            unit,
            unit,
            ch,
            &encoded,
            reverse_print,
        )
    }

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
        let Some(draw_rgb) = resolve_shape_rgb(color, custom_color.as_deref(), reverse_print)?
        else {
            return Ok(());
        };
        let draw_color = Rgb(draw_rgb);
        if !reverse_print {
            self.ensure_color(draw_rgb);
        }

        let w = max(width, 1);
        let h = max(height, 1);
        let t = max(thickness, 1);
        validate_draw_bounds(x, y, w.saturating_add(t), h)?;

        let (cw, ch) = self.canvas.dimensions();
        let y_start = y.min(ch);
        let y_end = y.saturating_add(h).min(ch);

        let wf = w as f64;
        let hf = h as f64;
        let tf = t as f64;

        // Exact parallelogram matching Labelary/Java2D ^GD:
        // 'L' runs from (x, y)..(x + t, y) to (x + w, y + h)..(x + w + t, y + h),
        // 'R' runs from (x, y + h)..(x + t, y + h) to (x + w, y)..(x + w + t, y).
        // Strict interior sampling matches Labelary's edge rounding (e.g. 5px
        // span on 45-degree 120x120 t=6 vs 6px on 120x60 / 60x120).
        for py in y_start..y_end {
            let yc = (py - y) as f64 + 0.5;
            let xl = if diagonal_orientation == 'L' {
                yc * wf / hf
            } else {
                (hf - yc) * wf / hf
            };
            let xr = xl + tf;
            let mut dx_start = ((xl - 0.5).floor() + 1.0).max(0.0) as u32;
            let mut dx_end = (xr - 0.5).ceil().max(0.0) as u32;
            if dx_end <= dx_start {
                dx_start = xl.round().max(0.0) as u32;
                dx_end = dx_start.saturating_add(1);
            }
            let px_start = x.saturating_add(dx_start).min(cw);
            let px_end = x.saturating_add(dx_end).min(cw);
            for px in px_start..px_end {
                self.canvas.paint_pixel(px, py, draw_color, reverse_print);
            }
        }
        Ok(())
    }

    fn finalize(&mut self) -> ZplResult<Vec<u8>> {
        let (w, h) = self.canvas.dimensions();
        let cap = ((w as usize).saturating_mul(h as usize) / 8).max(4096);
        let mut bytes = Vec::with_capacity(cap);
        let encoder = PngEncoder::new_with_quality(&mut bytes, self.compression, self.filter);
        match &self.canvas {
            Canvas::Gray(img) => encoder
                .write_image(img.as_raw(), w, h, ExtendedColorType::L8)
                .map_err(|e| ZplError::BackendError(format!("Failed to write PNG: {e}")))?,
            Canvas::Rgb(img) => encoder
                .write_image(img.as_raw(), w, h, ExtendedColorType::Rgb8)
                .map_err(|e| ZplError::BackendError(format!("Failed to write PNG: {e}")))?,
        }
        Ok(bytes)
    }
}

#[cfg(test)]
mod tests {
    use super::canvas::HEX_SQRT3_OVER_2;
    use super::gic_cache::{GicCache, GicCacheKey};
    use super::*;
    use crate::forge::barcodes::{
        BarKind, BarcodeGeometry, BitGrid, EncodedBarcode, HexGrid, LinearBar, PostalBarHeight,
        StackedRow,
    };
    use image::{GrayImage, RgbImage};

    fn new_canvas(w: u32, h: u32) -> PngBackend {
        let mut backend = PngBackend::new();
        backend.setup_page(w as f64, h as f64, 203.0);
        backend.setup_font_manager(FontManager::shared_default());
        backend
    }

    #[test]
    fn new_page_returns_error_instead_of_overdrawing() {
        let mut backend = new_canvas(100, 100);
        let err = backend.new_page().unwrap_err();
        assert!(err.to_string().contains("single-page"));
    }

    #[test]
    fn hollow_shapes_keep_interior_transparent() {
        let mut b = new_canvas(120, 120);
        // Paint a colored background block so opaque white clears would be caught.
        b.draw_graphic_box(0, 0, 120, 120, 120, 'B', Some("FF0000".into()), 0, false)
            .unwrap();

        // Hollow box, circle, and ellipse with black border.
        b.draw_graphic_box(10, 10, 40, 40, 3, 'B', None, 0, false)
            .unwrap();
        b.draw_graphic_circle(60, 10, 20, 3, 'B', None, false)
            .unwrap();
        b.draw_graphic_ellipse(10, 60, 61, 41, 3, 'B', None, false)
            .unwrap();

        assert_eq!(b.canvas.pixel_rgb(10, 10), [0, 0, 0]);
        assert_eq!(b.canvas.pixel_rgb(30, 30), [255, 0, 0]); // box interior untouched
        assert_eq!(b.canvas.pixel_rgb(80, 30), [255, 0, 0]); // circle interior untouched
        assert_eq!(b.canvas.pixel_rgb(40, 80), [255, 0, 0]); // ellipse interior untouched
    }

    #[test]
    fn box_line_clamping_and_rounding_formula() {
        let mut b = new_canvas(100, 100);
        // Vertical line with width=0, thickness=5 should render 5px wide.
        b.draw_graphic_box(10, 10, 0, 40, 5, 'B', None, 0, false)
            .unwrap();
        for dx in 0..5 {
            assert_eq!(b.canvas.pixel_rgb(10 + dx, 25), [0, 0, 0]);
        }
        assert_eq!(b.canvas.pixel_rgb(15, 25), [255, 255, 255]);

        // Rounding=8 on 40x40 square gives radius=20 (corners cut off).
        let mut r = new_canvas(60, 60);
        r.draw_graphic_box(10, 10, 40, 40, 40, 'B', None, 8, false)
            .unwrap();
        assert_eq!(r.canvas.pixel_rgb(10, 10), [255, 255, 255]);
        assert_eq!(r.canvas.pixel_rgb(30, 10), [0, 0, 0]);
    }

    #[test]
    fn white_shapes_never_fill_interior_black() {
        let mut b = new_canvas(80, 80);
        b.draw_graphic_box(0, 0, 80, 80, 80, 'B', Some("00FF00".into()), 0, false)
            .unwrap();
        b.draw_graphic_box(5, 5, 30, 30, 3, 'W', None, 0, false)
            .unwrap();
        assert_eq!(b.canvas.pixel_rgb(5, 5), [255, 255, 255]);
        assert_eq!(b.canvas.pixel_rgb(20, 20), [0, 255, 0]);

        // White + ^FR must not invert the interior black.
        b.draw_graphic_box(40, 5, 30, 30, 3, 'W', None, 0, true)
            .unwrap();
        assert_eq!(b.canvas.pixel_rgb(55, 20), [0, 255, 0]);
        b.draw_graphic_circle(5, 40, 15, 3, 'W', None, false)
            .unwrap();
        assert_eq!(b.canvas.pixel_rgb(20, 55), [0, 255, 0]);
        b.draw_graphic_ellipse(40, 40, 30, 20, 3, 'W', None, false)
            .unwrap();
        assert_eq!(b.canvas.pixel_rgb(55, 50), [0, 255, 0]);
    }

    #[test]
    fn postnet_rotated_short_bars_match_transform_1d_bar() {
        // Height 40, short_h = round(40 * 0.4) = 16, top = 24.
        // 'R' (90 deg CW): short bars sit at the LEFT edge (x = 0).
        let mut br = new_canvas(100, 300);
        br.draw_barcode_1d(
            Barcode1DKind::Postnet,
            10,
            10,
            'R',
            40,
            2,
            2.0,
            'N',
            'N',
            'N',
            "12345",
            false,
        )
        .unwrap();
        // 'B' (270 deg CW): short bars sit at the RIGHT edge (x = top = 24).
        let mut bb = new_canvas(100, 300);
        bb.draw_barcode_1d(
            Barcode1DKind::Postnet,
            10,
            10,
            'B',
            40,
            2,
            2.0,
            'N',
            'N',
            'N',
            "12345",
            false,
        )
        .unwrap();

        let cfg = Barcode1DConfig {
            kind: Barcode1DKind::Postnet,
            orientation: 'N',
            height: 40,
            module_width: 2,
            ratio: 2.0,
            check_digit: 'N',
            print_check_digit: 'Y',
            interpretation_line: 'N',
            interpretation_line_above: 'N',
            start_char: 'A',
            stop_char: 'B',
        };
        let encoded = barcodes::encode_barcode_1d(&cfg, "12345").unwrap();
        let BarcodeGeometry::Postal {
            bars,
            total_width_modules,
        } = encoded.geometry
        else {
            panic!("expected Postal geometry");
        };
        // First data bar (index 1, after frame bar): '1' = 00011 -> short bar.
        assert_eq!(bars[1].height, PostalBarHeight::Half);
        let y_r = 10 + (bars[1].x_modules * 2.0).round() as u32;
        assert_eq!(br.canvas.pixel_rgb(10, y_r), [0, 0, 0]); // left edge black in 'R'
        assert_eq!(br.canvas.pixel_rgb(10 + 39, y_r), [255, 255, 255]); // right edge white in 'R'

        let full_w = (total_width_modules * 2.0).ceil() as u32;
        let lx = (bars[1].x_modules * 2.0).round() as u32;
        let y_b = 10 + (full_w - lx - 2);
        assert_eq!(bb.canvas.pixel_rgb(10, y_b), [255, 255, 255]); // left edge white in 'B'
        assert_eq!(bb.canvas.pixel_rgb(10 + 39, y_b), [0, 0, 0]); // right edge black in 'B'
    }

    #[test]
    fn bit_grid_run_merging_renders_exact_cells() {
        let mut grid = BitGrid::new(6, 2);
        grid.set(0, 0, true);
        grid.set(1, 0, true);
        grid.set(2, 0, true);
        grid.set(4, 1, true);
        grid.set(5, 1, true);
        let encoded = EncodedBarcode {
            geometry: BarcodeGeometry::BitGrid(grid),
            hri: None,
        };
        let mut b = new_canvas(40, 40);
        b.render_encoded_barcode(5, 6, 'N', 3, 2, 2, 3, &encoded, false)
            .unwrap();
        // Run (0..3, row 0) -> x in 5..11, y in 6..9.
        assert_eq!(b.canvas.pixel_rgb(5, 6), [0, 0, 0]);
        assert_eq!(b.canvas.pixel_rgb(10, 8), [0, 0, 0]);
        assert_eq!(b.canvas.pixel_rgb(11, 6), [255, 255, 255]);
        // Run (4..6, row 1) -> x in 13..17, y in 9..12.
        assert_eq!(b.canvas.pixel_rgb(13, 9), [0, 0, 0]);
        assert_eq!(b.canvas.pixel_rgb(16, 11), [0, 0, 0]);
        assert_eq!(b.canvas.pixel_rgb(12, 9), [255, 255, 255]);
    }

    #[test]
    fn stacked_rows_renders_offsets_and_heights() {
        let encoded = EncodedBarcode {
            geometry: BarcodeGeometry::StackedRows {
                rows: vec![
                    StackedRow {
                        y_modules: 0.0,
                        height_modules: 3.0,
                        bars: vec![LinearBar {
                            x: 0.0,
                            width: 2.0,
                            kind: BarKind::Normal,
                        }],
                        total_modules: 5.0,
                    },
                    StackedRow {
                        y_modules: 4.0,
                        height_modules: 2.0,
                        bars: vec![LinearBar {
                            x: 2.0,
                            width: 3.0,
                            kind: BarKind::Normal,
                        }],
                        total_modules: 5.0,
                    },
                ],
            },
            hri: None,
        };
        let mut b = new_canvas(40, 40);
        b.render_encoded_barcode(10, 10, 'N', 2, 2, 2, 2, &encoded, false)
            .unwrap();
        // Row 0: x 10..14, y 10..16; Row 1: x 14..20, y 18..22; gap y 16..18 white.
        assert_eq!(b.canvas.pixel_rgb(10, 10), [0, 0, 0]);
        assert_eq!(b.canvas.pixel_rgb(10, 16), [255, 255, 255]);
        assert_eq!(b.canvas.pixel_rgb(14, 18), [0, 0, 0]);
        assert_eq!(b.canvas.pixel_rgb(19, 21), [0, 0, 0]);
    }

    #[test]
    fn hex_grid_renders_bullseye_and_reverse_print() {
        let mut grid = HexGrid::new(30, 33, true);
        grid.set(0, 0, true);
        grid.set(1, 0, true);
        let encoded = EncodedBarcode {
            geometry: BarcodeGeometry::HexGrid(grid),
            hri: None,
        };
        let mut b = new_canvas(260, 260);
        b.render_encoded_barcode(10, 10, 'N', 1, 1, 1, 1, &encoded, false)
            .unwrap();
        let black_count = match &b.canvas {
            Canvas::Gray(img) => img.pixels().filter(|p| p.0[0] == 0).count(),
            Canvas::Rgb(img) => img.pixels().filter(|p| p.0 == [0, 0, 0]).count(),
        };
        // 3 rings at 203 DPI (~833 px) + 2 hex cells (~75 px).
        assert!(
            black_count > 800,
            "expected bullseye + hex cell pixels, got {black_count}"
        );

        let pitch_x = 203.0_f32 / 30.5;
        let pitch_y = pitch_x * HEX_SQRT3_OVER_2;
        let hex_r = pitch_x / 3.0_f32.sqrt();
        // Even row 0 col 0 center is at 0.5 * pitch_x; odd row 1 col 0 shifts to 1.0 * pitch_x.
        assert_eq!(
            b.canvas
                .pixel_rgb((10.0 + 0.5 * pitch_x) as u32, (10.0 + hex_r) as u32),
            [0, 0, 0]
        );
        assert_eq!(
            b.canvas.pixel_rgb(
                (10.0 + 1.0 * pitch_x) as u32,
                (10.0 + pitch_y + hex_r) as u32
            ),
            [0, 0, 0]
        );
        // Bullseye center at row 16, col 14.5 is light inside ISO/IEC 16023 ring 1.
        let cx = (10.0 + 14.5 * pitch_x) as u32;
        let cy = (10.0 + 16.0 * pitch_y + hex_r) as u32;
        assert_eq!(b.canvas.pixel_rgb(cx, cy), [255, 255, 255]);
        assert_eq!(
            b.canvas.pixel_rgb(cx + (1.01 * pitch_x) as u32, cy),
            [0, 0, 0]
        );
        assert_eq!(
            b.canvas.pixel_rgb(cx + (1.77 * pitch_x) as u32, cy),
            [255, 255, 255]
        );
        assert_eq!(
            b.canvas.pixel_rgb(cx + (2.53 * pitch_x) as u32, cy),
            [0, 0, 0]
        );
        assert_eq!(
            b.canvas.pixel_rgb(cx + (3.29 * pitch_x) as u32, cy),
            [255, 255, 255]
        );
        assert_eq!(
            b.canvas.pixel_rgb(cx + (4.05 * pitch_x) as u32, cy),
            [0, 0, 0]
        );

        // Reverse print XORs onto a solid black box -> ring pixels become white.
        let mut rev = new_canvas(260, 260);
        rev.draw_graphic_box(0, 0, 260, 260, 260, 'B', None, 0, false)
            .unwrap();
        rev.render_encoded_barcode(10, 10, 'N', 1, 1, 1, 1, &encoded, true)
            .unwrap();
        assert_eq!(rev.canvas.pixel_rgb(cx, cy), [0, 0, 0]);
        assert_eq!(
            rev.canvas.pixel_rgb(cx + (1.01 * pitch_x) as u32, cy),
            [255, 255, 255]
        );
    }

    #[test]
    fn hri_above_anchors_at_y_and_shifts_bars_down() {
        let mut b = new_canvas(300, 150);
        b.draw_code128(10, 20, 'N', 40, 2, 'Y', 'Y', 'N', 'N', "ABC", false)
            .unwrap();
        let (_, text_h, _, gap) = crate::engine::font::interpretation_metrics(2);
        // Nothing drawn above y=20 (never saturating_sub above ^FO).
        assert!(
            (0..20).all(|py| (0..300).all(|px| b.canvas.pixel_rgb(px, py) == [255, 255, 255])),
            "HRI above must not paint above y=20"
        );
        // HRI ink lives in [20, 20 + text_h).
        let hri_ink = (20..20 + text_h)
            .any(|py| (10..290).any(|px| b.canvas.pixel_rgb(px, py) != [255, 255, 255]));
        assert!(hri_ink, "expected HRI ink anchored at y=20");
        // Bars start at y = 20 + text_h + gap.
        let bar_y = 20 + text_h + gap;
        assert_eq!(b.canvas.pixel_rgb(10, bar_y), [0, 0, 0]);
        assert_eq!(b.canvas.pixel_rgb(10, bar_y - 1), [255, 255, 255]);
    }

    #[test]
    fn hri_rotates_with_barcode_orientation() {
        let mut b = new_canvas(200, 400);
        b.draw_code128(40, 20, 'R', 50, 2, 'Y', 'N', 'N', 'N', "1234", false)
            .unwrap();
        let (_, text_h, _, gap) = crate::engine::font::interpretation_metrics(2);
        // Under 'R' (90 deg CW) with HRI below, Labelary anchors bars at ^FO.x [40, 90)
        // and places rotated HRI to the left [40 - gap - text_h, 40 - gap).
        let hri_x = 40 - gap - text_h;
        let hri_ink = (hri_x..hri_x + text_h)
            .any(|px| (20..380).any(|py| b.canvas.pixel_rgb(px, py) != [255, 255, 255]));
        let bar_ink =
            (40..90).any(|px| (20..380).any(|py| b.canvas.pixel_rgb(px, py) == [0, 0, 0]));
        assert!(hri_ink, "expected rotated HRI ink left of ^FO.x for 'R'");
        assert!(
            bar_ink,
            "expected rotated bar ink anchored at ^FO.x for 'R'"
        );
        let gap_clean = (40 - gap..40)
            .all(|px| (20..380).all(|py| b.canvas.pixel_rgb(px, py) == [255, 255, 255]));
        assert!(gap_clean, "expected clean gap between HRI and bars for 'R'");

        // Near canvas left edge (x < text_h + gap), HRI clamps safely >= 0 without underflow.
        let mut edge = new_canvas(120, 400);
        edge.draw_code128(8, 20, 'R', 50, 2, 'Y', 'N', 'N', 'N', "1234", false)
            .unwrap();
        assert!(
            (8..58).any(|px| (20..380).any(|py| edge.canvas.pixel_rgb(px, py) == [0, 0, 0])),
            "expected edge-clamped 'R' bars still anchored at x=8"
        );
    }

    fn encode_png_b64(img: &RgbImage) -> String {
        use base64::{Engine as _, engine::general_purpose};
        let mut buf = Vec::new();
        img.write_to(&mut std::io::Cursor::new(&mut buf), image::ImageFormat::Png)
            .unwrap();
        general_purpose::STANDARD.encode(buf)
    }

    fn png_color_type(bytes: &[u8]) -> u8 {
        assert_eq!(&bytes[..8], b"\x89PNG\r\n\x1a\n");
        // IHDR starts at byte 8 (len 4, "IHDR" 4, width 4, height 4, bit_depth 1, color_type 1).
        bytes[25]
    }

    #[test]
    fn monochrome_label_stays_gray_and_emits_l8_png() {
        let mut b = new_canvas(160, 120);
        b.draw_graphic_box(10, 10, 60, 40, 3, 'B', None, 0, false)
            .unwrap();
        b.draw_text(15, 60, '0', Some(24), None, 'N', "MONO", false, None)
            .unwrap();
        // Grayscale hex color should keep the canvas monochrome.
        b.draw_text(
            15,
            90,
            '0',
            Some(20),
            None,
            'N',
            "GRAY",
            false,
            Some("808080".into()),
        )
        .unwrap();
        // Grayscale ^GIC image should also stay monochrome.
        let gray_logo = ImageBuffer::from_pixel(4, 4, Rgb([64, 64, 64]));
        b.draw_graphic_image_custom(100, 10, 0, 0, &encode_png_b64(&gray_logo))
            .unwrap();

        assert!(matches!(b.canvas, Canvas::Gray(_)));
        assert!(!b.has_color);
        let png = b.finalize().unwrap();
        assert_eq!(png_color_type(&png), 0, "expected PNG color type 0 (L8)");
        let decoded = image::load_from_memory(&png).unwrap();
        assert_eq!(decoded.color(), image::ColorType::L8);
    }

    #[test]
    fn custom_color_text_and_gic_promote_to_rgb8_png() {
        // Non-gray ^GTC promotes Canvas::Gray -> Canvas::Rgb.
        let mut b_text = new_canvas(120, 80);
        assert!(matches!(b_text.canvas, Canvas::Gray(_)));
        b_text
            .draw_text(
                10,
                10,
                '0',
                Some(24),
                None,
                'N',
                "RED",
                false,
                Some("#FF0000".into()),
            )
            .unwrap();
        assert!(matches!(b_text.canvas, Canvas::Rgb(_)));
        assert!(b_text.has_color);
        let png_text = b_text.finalize().unwrap();
        assert_eq!(
            png_color_type(&png_text),
            2,
            "expected PNG color type 2 (RGB8)"
        );

        // Non-gray ^GIC promotes Canvas::Gray -> Canvas::Rgb.
        let mut b_img = new_canvas(80, 80);
        assert!(matches!(b_img.canvas, Canvas::Gray(_)));
        let color_logo = ImageBuffer::from_pixel(4, 4, Rgb([0, 128, 255]));
        b_img
            .draw_graphic_image_custom(10, 10, 0, 0, &encode_png_b64(&color_logo))
            .unwrap();
        assert!(matches!(b_img.canvas, Canvas::Rgb(_)));
        assert_eq!(b_img.canvas.pixel_rgb(11, 11), [0, 128, 255]);
        let png_img = b_img.finalize().unwrap();
        assert_eq!(
            png_color_type(&png_img),
            2,
            "expected PNG color type 2 (RGB8)"
        );
    }

    #[test]
    fn compression_and_fast_preset_produce_valid_png() {
        let render = |backend: PngBackend| -> Vec<u8> {
            let mut b = backend;
            b.setup_page(240.0, 160.0, 203.0);
            b.setup_font_manager(FontManager::shared_default());
            b.draw_graphic_box(5, 5, 230, 150, 3, 'B', None, 0, false)
                .unwrap();
            b.draw_text(20, 20, '0', Some(32), None, 'N', "PRESET TEST", false, None)
                .unwrap();
            b.draw_code128(20, 70, 'N', 50, 2, 'Y', 'N', 'N', 'N', "12345678", false)
                .unwrap();
            b.finalize().unwrap()
        };

        let png_best = render(
            PngBackend::new()
                .with_compression(CompressionType::Best)
                .with_filter(FilterType::Adaptive),
        );
        let png_fast = render(PngBackend::new().fast());

        let img_best = image::load_from_memory(&png_best).unwrap().to_luma8();
        let img_fast = image::load_from_memory(&png_fast).unwrap().to_luma8();
        assert_eq!(img_best.as_raw(), img_fast.as_raw());
        assert!(png_best.len() <= png_fast.len());
    }

    #[test]
    fn reset_reuses_gray_canvas_without_leftover_ink() {
        let mut b = new_canvas(120, 80);
        b.draw_graphic_box(10, 10, 40, 40, 40, 'B', None, 0, false)
            .unwrap();
        let first_png = b.finalize().unwrap();
        let ptr_before = match &b.canvas {
            Canvas::Gray(img) => img.as_raw().as_ptr(),
            Canvas::Rgb(_) => panic!("expected Gray canvas"),
        };

        b.reset();
        assert!(!b.initialized);
        assert!(!b.has_color);
        assert_eq!(b.resolution, 203.0);

        b.setup_page(120.0, 80.0, 203.0);
        let ptr_after = match &b.canvas {
            Canvas::Gray(img) => img.as_raw().as_ptr(),
            Canvas::Rgb(_) => panic!("expected Gray canvas"),
        };
        assert_eq!(
            ptr_before, ptr_after,
            "expected buffer reuse without realloc"
        );
        assert_eq!(b.canvas.pixel_rgb(20, 20), [255, 255, 255]);

        // Re-drawing the same label produces byte-identical PNG output.
        b.draw_graphic_box(10, 10, 40, 40, 40, 'B', None, 0, false)
            .unwrap();
        let second_png = b.finalize().unwrap();
        assert_eq!(first_png, second_png);

        // After a color label, reset() drops back to Gray so the next monochrome label emits L8.
        b.draw_graphic_box(0, 0, 10, 10, 10, 'B', Some("FF0000".into()), 0, false)
            .unwrap();
        assert!(matches!(b.canvas, Canvas::Rgb(_)));
        b.reset();
        b.setup_page(120.0, 80.0, 203.0);
        assert!(matches!(b.canvas, Canvas::Gray(_)));
        assert_eq!(png_color_type(&b.finalize().unwrap()), 0);
    }

    #[test]
    fn gic_cache_hit_and_byte_budget_eviction() {
        let logo = ImageBuffer::from_pixel(3, 3, Rgb([12, 34, 56]));
        let data = encode_png_b64(&logo);
        let first = decode_resize_gic_cached(&data, 0, 0).unwrap();
        let second = decode_resize_gic_cached(&data, 0, 0).unwrap();
        assert!(
            Arc::ptr_eq(&first, &second),
            "repeated ^GIC decode must return cached Arc"
        );
        assert!(matches!(first.as_ref(), CachedGicImage::Rgb(_)));

        // Byte-budget and entry-count cap enforcement.
        let mut cache = GicCache::new(8, 4);
        let k1 = GicCacheKey::compute("one", 2, 2);
        let k2 = GicCacheKey::compute("two", 2, 2);
        let k3 = GicCacheKey::compute("three", 2, 2);
        let k_big = GicCacheKey::compute("big", 4, 4);
        let small = Arc::new(CachedGicImage::Gray(GrayImage::new(2, 2))); // 4 bytes
        let big = Arc::new(CachedGicImage::Gray(GrayImage::new(4, 4))); // 16 bytes

        cache.insert(k1, Arc::clone(&small));
        cache.insert(k2, Arc::clone(&small));
        assert_eq!(cache.len(), 2);
        assert_eq!(cache.total_bytes(), 8);

        // Touch k1 so k2 becomes the LRU victim.
        assert!(cache.get(&k1).is_some());
        cache.insert(k3, Arc::clone(&small));
        assert!(cache.get(&k2).is_none(), "LRU entry should be evicted");
        assert!(cache.get(&k1).is_some());
        assert!(cache.get(&k3).is_some());
        assert_eq!(cache.total_bytes(), 8);

        // Oversized entry (> max_bytes) must be skipped without evicting existing entries.
        cache.insert(k_big, big);
        assert!(cache.get(&k_big).is_none());
        assert_eq!(cache.len(), 2);
    }
}
