//! PNG rendering backend for ZPL label output.
//!
//! This module provides [`PngBackend`], which rasterizes ZPL commands into
//! RGB PNG images using the `image` and `imageproc` crates.

use std::cmp::max;
use std::sync::Arc;

use ab_glyph::{Font, ScaleFont};
use image::{
    ImageBuffer, Rgb, RgbImage, Rgba, RgbaImage,
    imageops::{overlay, rotate90, rotate180, rotate270},
};
use imageproc::drawing::{draw_filled_rect_mut, draw_text_mut};
use imageproc::rect::Rect;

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

/// `sqrt(3) / 2` for pointy-top hexagonal cell geometry (MaxiCode).
const HEX_SQRT3_OVER_2: f32 = 0.866_025_4;

/// Maps unrotated local rectangle `(lx, ly, w, h)` inside a `(full_w, full_h)`
/// symbol box into rotated canvas coordinates matching ZPL `'N'`/`'R'`/`'I'`/`'B'`.
#[inline]
#[allow(clippy::too_many_arguments)]
fn transform_rect(
    x: u32,
    y: u32,
    orientation: char,
    full_w: u32,
    full_h: u32,
    lx: i32,
    ly: i32,
    w: u32,
    h: u32,
) -> Rect {
    match orientation {
        'R' => {
            let nx = full_h as i32 - (ly + h as i32);
            let ny = lx;
            Rect::at(x as i32 + nx, y as i32 + ny).of_size(h, w)
        }
        'I' => {
            let nx = full_w as i32 - (lx + w as i32);
            let ny = full_h as i32 - (ly + h as i32);
            Rect::at(x as i32 + nx, y as i32 + ny).of_size(w, h)
        }
        'B' => {
            let nx = ly;
            let ny = full_w as i32 - (lx + w as i32);
            Rect::at(x as i32 + nx, y as i32 + ny).of_size(h, w)
        }
        _ => Rect::at(x as i32 + lx, y as i32 + ly).of_size(w, h),
    }
}

/// Returns `true` if point `(dx, dy)` relative to a pointy-top regular hexagon
/// center lies within circumradius `r`.
#[inline]
fn inside_pointy_hex(dx: f32, dy: f32, r: f32) -> bool {
    let ax = dx.abs();
    let ay = dy.abs();
    let ap = r * HEX_SQRT3_OVER_2;
    ax <= ap && ay <= r && (0.5 * ax + HEX_SQRT3_OVER_2 * ay) <= ap
}

/// Fraction of the `^BZ`/`^B5` field height used by half-height postal bars.
const POSTAL_SHORT_RATIO: f32 = 0.4;

/// A rendering backend that produces PNG images.
///
/// This backend uses the `image` and `imageproc` crates to draw ZPL instructions
/// onto an RGB canvas.
pub struct PngBackend {
    canvas: RgbImage,
    font_manager: Option<Arc<FontManager>>,
    resolution: f32,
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
            canvas: ImageBuffer::new(0, 0),
            font_manager: None,
            resolution: 203.0,
        }
    }

    /// Performs an XOR overlay of a source image onto the canvas at (x, y).
    fn xor_overlay(&mut self, src: &RgbImage, x: i64, y: i64) {
        let (sw, sh) = src.dimensions();
        let (cw, ch) = self.canvas.dimensions();

        for sy in 0..sh {
            let dy = y + sy as i64;
            if dy < 0 || dy >= ch as i64 {
                continue;
            }

            for sx in 0..sw {
                let dx = x + sx as i64;
                if dx < 0 || dx >= cw as i64 {
                    continue;
                }

                let src_pixel = src[(sx, sy)];
                if src_pixel.0 != [255, 255, 255] {
                    let dest_pixel = &mut self.canvas[(dx as u32, dy as u32)];
                    dest_pixel.0[0] ^= 255;
                    dest_pixel.0[1] ^= 255;
                    dest_pixel.0[2] ^= 255;
                }
            }
        }
    }

    /// Inverts the colors within a specified rectangular area.
    fn invert_rect(&mut self, rect: Rect) {
        let (cw, ch) = self.canvas.dimensions();
        let left = i64::from(rect.left());
        let top = i64::from(rect.top());
        let x_start = left.clamp(0, i64::from(cw)) as u32;
        let y_start = top.clamp(0, i64::from(ch)) as u32;
        let x_end = (left + i64::from(rect.width())).clamp(0, i64::from(cw)) as u32;
        let y_end = (top + i64::from(rect.height())).clamp(0, i64::from(ch)) as u32;

        for py in y_start..y_end {
            for px in x_start..x_end {
                let pixel = &mut self.canvas[(px, py)];
                pixel.0[0] ^= 255;
                pixel.0[1] ^= 255;
                pixel.0[2] ^= 255;
            }
        }
    }

    fn validate_draw_bounds(x: u32, y: u32, width: u32, height: u32) -> ZplResult<()> {
        super::validate_raster_dimensions(width, height)?;
        let right = i64::from(x) + i64::from(width);
        let bottom = i64::from(y) + i64::from(height);
        if right > i64::from(i32::MAX) || bottom > i64::from(i32::MAX) {
            return Err(ZplError::BackendError(format!(
                "Drawing bounds exceed supported coordinates: ({x}, {y}), {width}x{height}"
            )));
        }
        Ok(())
    }

    fn validate_barcode_input(height: u32, module_width: u32, data: &str) -> ZplResult<()> {
        super::validate_raster_dimensions(module_width.max(1), height)?;
        // Bound native encoding and numeric normalization before they allocate.
        if data.len() > super::MAX_IMAGE_DIMENSION as usize {
            return Err(ZplError::BackendError(
                "Barcode data exceeds the raster input limit".into(),
            ));
        }
        Ok(())
    }

    /// Helper to execute a drawing operation.
    fn draw_wrapper<F>(
        &mut self,
        x: u32,
        y: u32,
        width: u32,
        height: u32,
        reverse_print: bool,
        draw_op: F,
    ) -> ZplResult<()>
    where
        F: FnOnce(&mut RgbImage, i32, i32),
    {
        Self::validate_draw_bounds(x, y, width, height)?;
        if reverse_print {
            let mut temp_buf = ImageBuffer::from_pixel(width, height, Rgb([255, 255, 255]));
            draw_op(&mut temp_buf, 0, 0);
            self.xor_overlay(&temp_buf, x as i64, y as i64);
        } else {
            draw_op(&mut self.canvas, x as i32, y as i32);
        }
        Ok(())
    }

    /// Returns whether continuous point `(px, py)` lies inside the rounded
    /// rectangle `[0, w) x [0, h)` with corner radius `r`.
    #[inline]
    fn inside_rounded_rect(px: f32, py: f32, w: f32, h: f32, r: f32) -> bool {
        if px < 0.0 || py < 0.0 || px >= w || py >= h {
            return false;
        }
        if r <= 0.0 {
            return true;
        }
        let r = r.min(w * 0.5).min(h * 0.5);
        let dx = if px < r {
            r - px
        } else if px > w - r {
            px - (w - r)
        } else {
            0.0
        };
        let dy = if py < r {
            r - py
        } else if py > h - r {
            py - (h - r)
        } else {
            0.0
        };
        dx * dx + dy * dy <= r * r
    }

    #[inline]
    fn paint_pixel(&mut self, px: u32, py: u32, color: Rgb<u8>, reverse_print: bool) {
        let pixel = &mut self.canvas[(px, py)];
        if reverse_print {
            pixel.0[0] ^= 255;
            pixel.0[1] ^= 255;
            pixel.0[2] ^= 255;
        } else {
            *pixel = color;
        }
    }

    /// Resolves shape stroke color for `^GB`/`^GC`/`^GE`/`^GD`.
    ///
    /// Returns `Ok(None)` for white shapes with `reverse_print` enabled (white
    /// has no black ink to invert).
    fn resolve_shape_color(
        color: char,
        custom_color: Option<&str>,
        reverse_print: bool,
    ) -> ZplResult<Option<Rgb<u8>>> {
        if let Some(custom) = custom_color {
            return Ok(Some(Rgb(super::parse_hex_color(Some(custom))?)));
        }
        if color == 'W' {
            return if reverse_print {
                Ok(None)
            } else {
                Ok(Some(Rgb([255, 255, 255])))
            };
        }
        Ok(Some(Rgb([0, 0, 0])))
    }

    /// Rasterizes a solid or hollow ellipse directly onto the canvas without
    /// opaque interior fills or temporary buffers.
    #[allow(clippy::too_many_arguments)]
    fn draw_ellipse_ring(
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
        Self::validate_draw_bounds(x, y, width, height)?;
        let Some(draw_color) =
            Self::resolve_shape_color(color, custom_color.as_deref(), reverse_print)?
        else {
            return Ok(());
        };

        let rx = width as f32 * 0.5;
        let ry = height as f32 * 0.5;
        let t = thickness as f32;
        let has_inner = rx > t && ry > t;
        let irx = rx - t;
        let iry = ry - t;

        let (cw, ch) = self.canvas.dimensions();
        let x_start = x.min(cw);
        let y_start = y.min(ch);
        let x_end = x.saturating_add(width).min(cw);
        let y_end = y.saturating_add(height).min(ch);

        for py in y_start..y_end {
            let dy = (py - y) as f32 + 0.5 - ry;
            let ndy2 = (dy / ry) * (dy / ry);
            let idy2 = if has_inner {
                (dy / iry) * (dy / iry)
            } else {
                2.0
            };
            for px in x_start..x_end {
                let dx = (px - x) as f32 + 0.5 - rx;
                let ndx = dx / rx;
                if ndx * ndx + ndy2 > 1.0 {
                    continue;
                }
                if has_inner {
                    let idx = dx / irx;
                    if idx * idx + idy2 <= 1.0 {
                        continue;
                    }
                }
                self.paint_pixel(px, py, draw_color, reverse_print);
            }
        }
        Ok(())
    }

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
}

impl ZplForgeBackend for PngBackend {
    fn setup_page(&mut self, width: f64, height: f64, resolution: f32) {
        let w = (width as u32).min(super::MAX_IMAGE_DIMENSION);
        let h = (height as u32).min(super::MAX_IMAGE_DIMENSION);
        self.canvas = ImageBuffer::from_pixel(w, h, Rgb([255, 255, 255]));
        self.resolution = if resolution.is_finite() && resolution > 0.0 {
            resolution
        } else {
            203.0
        };
    }

    fn new_page(&mut self) -> ZplResult<()> {
        Err(ZplError::BackendError(
            "PngBackend only supports single-page labels; use PdfNativeBackend for multi-page rendering".into(),
        ))
    }

    fn setup_font_manager(&mut self, font_manager: &FontManager) {
        self.font_manager = Some(Arc::new(font_manager.clone()));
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
        let text_color = Rgb(super::parse_hex_color(color.as_deref())?);
        if text.is_empty() {
            return Ok(());
        }
        super::validate_raster_dimensions(width.unwrap_or(1).max(1), height.unwrap_or(1).max(1))?;

        let fm = self
            .font_manager
            .as_ref()
            .ok_or_else(|| ZplError::FontError("Font manager not initialized".into()))?;
        let (font_arc, layout) = fm
            .text_layout(font, height, width)
            .ok_or_else(|| ZplError::FontError(format!("Font not found: {}", font)))?;
        let font_data = font_arc.clone();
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

        // imageproc places the baseline at `y + ascent`; shift so capital
        // letters start exactly at the ZPL cell top (Zebra behavior).
        let ascent = font_data.as_scaled(scale).ascent();
        let offset = (layout.baseline - ascent).round();
        if !offset.is_finite() || offset.abs() > super::MAX_IMAGE_DIMENSION as f32 {
            return Err(ZplError::FontError(
                "Text baseline offset exceeds raster limits".into(),
            ));
        }
        let y_offset = offset as i32;
        let text = crate::engine::font::normalize_font_text(font, text);
        let text = text.as_ref();
        let text_w = self.get_text_width(text, font, height, width).max(1);
        let font_h = (layout.cell_h.ceil() as u32).max(1);
        super::validate_raster_dimensions(text_w, font_h)?;

        // Ink can rise above the cap line and descend below the character cell.
        // Keep that padding in the mask, then compensate at the blit anchor.
        let top_pad = (-y_offset).max(0) as u32;
        let descent = font_data.as_scaled(scale).descent();
        let ink_bottom = (layout.baseline - descent).ceil();
        if !ink_bottom.is_finite() || ink_bottom.abs() > 2.0 * super::MAX_IMAGE_DIMENSION as f32 {
            return Err(ZplError::FontError(
                "Text ink bounds exceed raster limits".into(),
            ));
        }
        let bottom_pad = (ink_bottom as i32 - font_h as i32).max(0) as u32;
        let temp_h = font_h
            .checked_add(top_pad)
            .and_then(|h| h.checked_add(bottom_pad))
            .ok_or_else(|| ZplError::FontError("Text raster dimensions overflow".into()))?;
        super::validate_raster_dimensions(text_w, temp_h)?;

        if !reverse_print && !matches!(orientation, 'R' | 'I' | 'B') {
            Self::validate_draw_bounds(x, y, text_w, temp_h)?;
            let draw_y = (y as i32)
                .checked_add(y_offset)
                .ok_or_else(|| ZplError::FontError("Text coordinates overflow".into()))?;
            draw_text_mut(
                &mut self.canvas,
                text_color,
                x as i32,
                draw_y,
                scale,
                &font_data,
                text,
            );
            return Ok(());
        }

        // Keep RGB constant under transparent pixels so coverage blending does
        // not multiply an already coverage-weighted color a second time.
        let mut tmp = RgbaImage::from_pixel(
            text_w,
            temp_h,
            Rgba([text_color.0[0], text_color.0[1], text_color.0[2], 0]),
        );
        let text_rgba = Rgba([text_color.0[0], text_color.0[1], text_color.0[2], 255]);
        draw_text_mut(
            &mut tmp,
            text_rgba,
            0,
            y_offset + top_pad as i32,
            scale,
            &font_data,
            text,
        );

        // Only padding landing on the low-index side displaces the cell origin.
        let (rotated, pad_x, pad_y) = match orientation {
            // 90° cw: bottom padding lands on the left.
            'R' => (rotate90(&tmp), bottom_pad, 0),
            // 180°: bottom padding lands on top.
            'I' => (rotate180(&tmp), 0, bottom_pad),
            // 270° cw: top padding lands on the left.
            'B' => (rotate270(&tmp), top_pad, 0),
            _ => (tmp, 0, top_pad),
        };

        let (cw, ch) = self.canvas.dimensions();
        for (sx, sy, p) in rotated.enumerate_pixels() {
            let alpha = u32::from(p.0[3]);
            if alpha == 0 {
                continue;
            }
            let dx = i64::from(x) + i64::from(sx) - i64::from(pad_x);
            let dy = i64::from(y) + i64::from(sy) - i64::from(pad_y);
            if (0..i64::from(cw)).contains(&dx) && (0..i64::from(ch)).contains(&dy) {
                let pixel = &mut self.canvas[(dx as u32, dy as u32)];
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
        Self::validate_draw_bounds(x, y, w, h)?;

        let Some(draw_color) =
            Self::resolve_shape_color(color, custom_color.as_deref(), reverse_print)?
        else {
            return Ok(());
        };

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
                        self.paint_pixel(px, py, draw_color, reverse_print);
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
                            self.paint_pixel(px, py, draw_color, reverse_print);
                        }
                    } else {
                        for px in x_start..inner_x0 {
                            self.paint_pixel(px, py, draw_color, reverse_print);
                        }
                        for px in inner_x1..x_end {
                            self.paint_pixel(px, py, draw_color, reverse_print);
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
        let r_in = (r_out - tf).max(0.0);

        for py in y_start..y_end {
            let cy = (py - y) as f32 + 0.5;
            for px in x_start..x_end {
                let cx = (px - x) as f32 + 0.5;
                if !Self::inside_rounded_rect(cx, cy, wf, hf, r_out) {
                    continue;
                }
                if has_inner && Self::inside_rounded_rect(cx - tf, cy - tf, iw, ih, r_in) {
                    continue;
                }
                self.paint_pixel(px, py, draw_color, reverse_print);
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
        self.draw_ellipse_ring(
            x,
            y,
            diameter,
            diameter,
            thickness,
            color,
            custom_color,
            reverse_print,
        )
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
        self.draw_ellipse_ring(
            x,
            y,
            width,
            height,
            thickness,
            color,
            custom_color,
            reverse_print,
        )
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
        let expected_bytes = super::bitmap_size(width, height)?;
        if data.len() != expected_bytes {
            return Err(ZplError::ImageError(format!(
                "Graphic field data length mismatch: expected {expected_bytes}, got {}",
                data.len()
            )));
        }
        let row_bytes = width.div_ceil(8) as usize;
        let draw_op = |img: &mut RgbImage, px: i32, py: i32| {
            let (img_w, img_h) = (img.width() as i32, img.height() as i32);

            for (row_idx, row_data) in data.chunks(row_bytes).enumerate() {
                let dy = py + row_idx as i32;
                if dy < 0 || dy >= img_h || row_idx as u32 >= height {
                    continue;
                }

                for (byte_idx, &byte) in row_data.iter().enumerate() {
                    if byte == 0 {
                        continue;
                    }
                    let base_x = px + (byte_idx as i32 * 8);
                    for bit_idx in 0..8 {
                        let col_idx = byte_idx as u32 * 8 + bit_idx;
                        if col_idx >= width {
                            break;
                        }

                        if (byte & (0x80 >> bit_idx)) != 0 {
                            let dx = base_x + bit_idx as i32;
                            if dx >= 0 && dx < img_w {
                                img[(dx as u32, dy as u32)] = Rgb([0, 0, 0]);
                            }
                        }
                    }
                }
            }
        };

        self.draw_wrapper(x, y, width, height, reverse_print, draw_op)
    }

    fn draw_graphic_image_custom(
        &mut self,
        x: u32,
        y: u32,
        width: u32,
        height: u32,
        data: &str,
    ) -> ZplResult<()> {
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

        overlay(&mut self.canvas, &resized_img, x as i64, y as i64);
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
            .checked_add(super::QR_ORIGIN_Y_OFFSET)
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
        let Some(draw_color) =
            Self::resolve_shape_color(color, custom_color.as_deref(), reverse_print)?
        else {
            return Ok(());
        };

        let w = max(width, 1);
        let h = max(height, 1);
        let t = max(thickness, 1).min(w);
        Self::validate_draw_bounds(x, y, w, h)?;

        let (cw, ch) = self.canvas.dimensions();
        let x_start = x.min(cw);
        let y_start = y.min(ch);
        let x_end = x.saturating_add(w).min(cw);
        let y_end = y.saturating_add(h).min(ch);

        let wf = w as f32;
        let hf = h as f32;
        let tf = t as f32;
        let span = wf - tf;

        for py in y_start..y_end {
            let cy = (py - y) as f32 + 0.5;
            let x_left = if diagonal_orientation == 'L' {
                (cy / hf) * span
            } else {
                ((hf - cy) / hf) * span
            };
            let x_right = x_left + tf;
            for px in x_start..x_end {
                let cx = (px - x) as f32 + 0.5;
                if cx >= x_left && cx <= x_right {
                    self.paint_pixel(px, py, draw_color, reverse_print);
                }
            }
        }
        Ok(())
    }

    fn finalize(&mut self) -> ZplResult<Vec<u8>> {
        let mut bytes = Vec::new();
        let mut cursor = std::io::Cursor::new(&mut bytes);
        self.canvas
            .write_to(&mut cursor, image::ImageFormat::Png)
            .map_err(|e| ZplError::BackendError(format!("Failed to write PNG: {}", e)))?;
        Ok(bytes)
    }
}

impl PngBackend {
    #[inline]
    fn paint_rect(&mut self, rect: Rect, reverse_print: bool) {
        if rect.width() == 0 || rect.height() == 0 {
            return;
        }
        if reverse_print {
            self.invert_rect(rect);
        } else {
            draw_filled_rect_mut(&mut self.canvas, rect, Rgb([0, 0, 0]));
        }
    }

    /// Unified renderer for any [`EncodedBarcode`] geometry variant with
    /// orientation (`'N'`, `'R'`, `'I'`, `'B'`), `reverse_print` (XOR), and
    /// rotated / above-anchored / EAN-UPC split HRI.
    #[allow(clippy::too_many_arguments)]
    fn render_encoded_barcode(
        &mut self,
        x: u32,
        y: u32,
        orientation: char,
        bar_height: u32,
        module_width: u32,
        cell_w: u32,
        cell_h: u32,
        encoded: &EncodedBarcode,
        reverse_print: bool,
    ) -> ZplResult<()> {
        let hri = encoded.hri.as_ref();
        match &encoded.geometry {
            BarcodeGeometry::Linear {
                bars,
                total_modules,
                guard_extend,
            } => self.render_linear(
                x,
                y,
                orientation,
                bar_height,
                module_width,
                bars,
                *total_modules,
                *guard_extend,
                hri,
                reverse_print,
            ),
            BarcodeGeometry::Postal {
                bars,
                total_width_modules,
            } => self.render_postal(
                x,
                y,
                orientation,
                bar_height,
                module_width,
                bars,
                *total_width_modules,
                hri,
                reverse_print,
            ),
            BarcodeGeometry::BitGrid(grid) => self.render_bit_grid(
                x,
                y,
                orientation,
                cell_w,
                cell_h,
                module_width,
                grid,
                hri,
                reverse_print,
            ),
            BarcodeGeometry::StackedRows { rows } => {
                self.render_stacked_rows(x, y, orientation, module_width, rows, hri, reverse_print)
            }
            BarcodeGeometry::HexGrid(grid) => self.render_hex_grid(x, y, grid, reverse_print),
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn render_linear(
        &mut self,
        x: u32,
        y: u32,
        orientation: char,
        bar_height: u32,
        module_width: u32,
        bars: &[LinearBar],
        total_modules: f32,
        guard_extend: bool,
        hri: Option<&HriSpec>,
        reverse_print: bool,
    ) -> ZplResult<()> {
        let mw = module_width.max(1);
        let mw_f = mw as f32;
        let bars_w = (total_modules * mw_f).ceil().max(0.0) as u32;
        let bars_h = bar_height;
        if bars_w == 0 || bars_h == 0 {
            return Ok(());
        }

        let (bars_offset_y, total_h, hri_metrics) = Self::layout_hri(bars_h, mw, hri)?;
        let (draw_w, draw_h) = if matches!(orientation, 'R' | 'B') {
            (total_h, bars_w)
        } else {
            (bars_w, total_h)
        };
        Self::validate_draw_bounds(x, y, draw_w, draw_h)?;

        let guard_ext = if guard_extend {
            hri_metrics
                .filter(|_| hri.is_some_and(|h| !h.above))
                .map_or(0, |(_, text_h, _, gap)| {
                    (gap + text_h / 2).min(total_h.saturating_sub(bars_h))
                })
        } else {
            0
        };

        for bar in bars {
            let bx = (bar.x * mw_f).round() as i32;
            let bx2 = ((bar.x + bar.width) * mw_f).round() as i32;
            let bw = (bx2 - bx).max(1) as u32;
            let bh = if bar.kind == BarKind::Guard {
                bars_h.saturating_add(guard_ext)
            } else {
                bars_h
            };
            let rect = transform_rect(
                x,
                y,
                orientation,
                bars_w,
                total_h,
                bx,
                bars_offset_y as i32,
                bw,
                bh,
            );
            self.paint_rect(rect, reverse_print);
        }

        if let (Some(spec), Some((font_char, text_h, text_w, gap))) = (hri, hri_metrics) {
            let text_ly = if spec.above { 0 } else { bars_h + gap };
            if let Some(split) = &spec.split_segments {
                let guard_spans = Self::guard_bar_spans(bars, mw_f);
                self.render_hri_split(
                    x,
                    y,
                    orientation,
                    bars_w,
                    total_h,
                    text_ly,
                    mw,
                    font_char,
                    text_h,
                    text_w,
                    &guard_spans,
                    split,
                    spec,
                    reverse_print,
                )?;
            } else {
                self.render_hri_plain(
                    x,
                    y,
                    orientation,
                    bars_w,
                    total_h,
                    text_ly,
                    font_char,
                    text_h,
                    text_w,
                    &spec.text,
                    reverse_print,
                )?;
            }
        }
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    fn render_postal(
        &mut self,
        x: u32,
        y: u32,
        orientation: char,
        height: u32,
        module_width: u32,
        bars: &[PostalBar],
        total_width_modules: f32,
        hri: Option<&HriSpec>,
        reverse_print: bool,
    ) -> ZplResult<()> {
        let mw = module_width.max(1);
        let mw_f = mw as f32;
        let full_w = (total_width_modules * mw_f).ceil().max(0.0) as u32;
        if full_w == 0 || height == 0 || bars.is_empty() {
            return Ok(());
        }

        let (bars_offset_y, total_h, hri_metrics) = Self::layout_hri(height, mw, hri)?;
        let (draw_w, draw_h) = if matches!(orientation, 'R' | 'B') {
            (total_h, full_w)
        } else {
            (full_w, total_h)
        };
        Self::validate_draw_bounds(x, y, draw_w, draw_h)?;

        let short_h = ((height as f32) * POSTAL_SHORT_RATIO).round() as u32;
        if short_h == 0 {
            return Err(ZplError::BackendError(
                "Postal short bars have zero height".into(),
            ));
        }

        for bar in bars {
            let h = match bar.height {
                PostalBarHeight::Full => height,
                PostalBarHeight::Half => short_h,
            };
            // Short bars are bottom-aligned with the full-height bars.
            let top = height.saturating_sub(h);
            let lx = (bar.x_modules * mw_f).round() as i32;
            let bw = (bar.width_modules * mw_f).round().max(1.0) as u32;
            let rect = transform_rect(
                x,
                y,
                orientation,
                full_w,
                total_h,
                lx,
                (bars_offset_y + top) as i32,
                bw,
                h,
            );
            self.paint_rect(rect, reverse_print);
        }

        if let (Some(spec), Some((font_char, text_h, text_w, gap))) = (hri, hri_metrics) {
            let text_ly = if spec.above { 0 } else { height + gap };
            self.render_hri_plain(
                x,
                y,
                orientation,
                full_w,
                total_h,
                text_ly,
                font_char,
                text_h,
                text_w,
                &spec.text,
                reverse_print,
            )?;
        }
        Ok(())
    }

    /// Renders a packed 2D [`BitGrid`] using `grid.row_runs(y)` horizontal
    /// run-length merging (1 filled rectangle per contiguous dark run).
    #[allow(clippy::too_many_arguments)]
    fn render_bit_grid(
        &mut self,
        x: u32,
        y: u32,
        orientation: char,
        cell_w: u32,
        cell_h: u32,
        hri_module_width: u32,
        grid: &BitGrid,
        hri: Option<&HriSpec>,
        reverse_print: bool,
    ) -> ZplResult<()> {
        let cw = cell_w.max(1);
        let ch = cell_h.max(1);
        let bw = u32::try_from(grid.width)
            .map_err(|_| ZplError::BackendError("Barcode grid width overflows".into()))?;
        let bh = u32::try_from(grid.height)
            .map_err(|_| ZplError::BackendError("Barcode grid height overflows".into()))?;
        let full_w = bw
            .checked_mul(cw)
            .ok_or_else(|| ZplError::BackendError("Barcode width overflows".into()))?;
        let full_h = bh
            .checked_mul(ch)
            .ok_or_else(|| ZplError::BackendError("Barcode height overflows".into()))?;
        if full_w == 0 || full_h == 0 {
            return Ok(());
        }

        let (grid_offset_y, total_h, hri_metrics) =
            Self::layout_hri(full_h, hri_module_width.max(1), hri)?;
        let (draw_w, draw_h) = if matches!(orientation, 'R' | 'B') {
            (total_h, full_w)
        } else {
            (full_w, total_h)
        };
        Self::validate_draw_bounds(x, y, draw_w, draw_h)?;

        for gy in 0..grid.height {
            let ly = (grid_offset_y + gy as u32 * ch) as i32;
            for (start_x, run_len) in grid.row_runs(gy) {
                let lx = (start_x as u32 * cw) as i32;
                let run_w = run_len as u32 * cw;
                let rect = transform_rect(x, y, orientation, full_w, total_h, lx, ly, run_w, ch);
                self.paint_rect(rect, reverse_print);
            }
        }

        if let (Some(spec), Some((font_char, text_h, text_w, gap))) = (hri, hri_metrics) {
            let text_ly = if spec.above { 0 } else { full_h + gap };
            self.render_hri_plain(
                x,
                y,
                orientation,
                full_w,
                total_h,
                text_ly,
                font_char,
                text_h,
                text_w,
                &spec.text,
                reverse_print,
            )?;
        }
        Ok(())
    }

    /// Renders multi-row stacked linear barcodes (`^BB` Codablock-F, `^BT` TLC39).
    #[allow(clippy::too_many_arguments)]
    fn render_stacked_rows(
        &mut self,
        x: u32,
        y: u32,
        orientation: char,
        module_width: u32,
        rows: &[StackedRow],
        hri: Option<&HriSpec>,
        reverse_print: bool,
    ) -> ZplResult<()> {
        if rows.is_empty() {
            return Ok(());
        }
        let scale = module_width.max(1) as f32;
        let full_w = rows
            .iter()
            .map(|r| (r.total_modules * scale).ceil().max(0.0) as u32)
            .max()
            .unwrap_or(0);
        let full_h = rows
            .iter()
            .map(|r| ((r.y_modules + r.height_modules) * scale).ceil().max(0.0) as u32)
            .max()
            .unwrap_or(0);
        if full_w == 0 || full_h == 0 {
            return Ok(());
        }

        let (rows_offset_y, total_h, hri_metrics) =
            Self::layout_hri(full_h, module_width.max(1), hri)?;
        let (draw_w, draw_h) = if matches!(orientation, 'R' | 'B') {
            (total_h, full_w)
        } else {
            (full_w, total_h)
        };
        Self::validate_draw_bounds(x, y, draw_w, draw_h)?;

        for row in rows {
            let ry = (row.y_modules * scale).round() as i32;
            let ry2 = ((row.y_modules + row.height_modules) * scale).round() as i32;
            let rh = (ry2 - ry).max(1) as u32;
            let ly = rows_offset_y as i32 + ry;
            for bar in &row.bars {
                let bx = (bar.x * scale).round() as i32;
                let bx2 = ((bar.x + bar.width) * scale).round() as i32;
                let bw = (bx2 - bx).max(1) as u32;
                let rect = transform_rect(x, y, orientation, full_w, total_h, bx, ly, bw, rh);
                self.paint_rect(rect, reverse_print);
            }
        }

        if let (Some(spec), Some((font_char, text_h, text_w, gap))) = (hri, hri_metrics) {
            let text_ly = if spec.above { 0 } else { full_h + gap };
            self.render_hri_plain(
                x,
                y,
                orientation,
                full_w,
                total_h,
                text_ly,
                font_char,
                text_h,
                text_w,
                &spec.text,
                reverse_print,
            )?;
        }
        Ok(())
    }

    /// Renders a UPS MaxiCode hexagonal symbol (`^BD`) with DPI-scaled ~1" × 1"
    /// dimensions, odd-row half-module stagger, and 3 concentric bullseye finder rings.
    fn render_hex_grid(
        &mut self,
        x: u32,
        y: u32,
        grid: &HexGrid,
        reverse_print: bool,
    ) -> ZplResult<()> {
        if grid.cols == 0 || grid.rows == 0 {
            return Ok(());
        }
        let dpi = if self.resolution.is_finite() && self.resolution > 0.0 {
            self.resolution
        } else {
            203.0
        };
        // Standard MaxiCode pitch is ~0.035 in (0.88 mm), yielding a ~1 in × 1 in symbol.
        let pitch_x = (dpi * 0.035).max(3.0);
        let pitch_y = pitch_x * HEX_SQRT3_OVER_2;
        let hex_r = pitch_x / 3.0_f32.sqrt();
        let draw_r = hex_r * 0.92;
        let draw_ap = draw_r * HEX_SQRT3_OVER_2;

        let sym_w = ((grid.cols as f32 + 0.5) * pitch_x).ceil() as u32;
        let sym_h = ((grid.rows.saturating_sub(1) as f32) * pitch_y + 2.0 * hex_r).ceil() as u32;
        Self::validate_draw_bounds(x, y, sym_w, sym_h)?;

        let (cw, ch) = self.canvas.dimensions();
        let black = Rgb([0, 0, 0]);

        for row in 0..grid.rows {
            let cy = y as f32 + row as f32 * pitch_y + hex_r;
            let row_offset = if HexGrid::row_is_offset(row) {
                1.0
            } else {
                0.5
            };
            let py0 = ((cy - draw_r).floor().max(0.0) as u32).min(ch);
            let py1 = ((cy + draw_r).ceil().max(0.0) as u32).min(ch);
            for col in 0..grid.cols {
                if !grid.is_set(row, col) {
                    continue;
                }
                let cx = x as f32 + (col as f32 + row_offset) * pitch_x;
                let px0 = ((cx - draw_ap).floor().max(0.0) as u32).min(cw);
                let px1 = ((cx + draw_ap).ceil().max(0.0) as u32).min(cw);
                for py in py0..py1 {
                    let dy = (py as f32 + 0.5) - cy;
                    for px in px0..px1 {
                        let dx = (px as f32 + 0.5) - cx;
                        if inside_pointy_hex(dx, dy, draw_r) {
                            self.paint_pixel(px, py, black, reverse_print);
                        }
                    }
                }
            }
        }

        if grid.bullseye {
            // Standard MaxiCode center sits at row 16 (even), col 14.5 in pitch units.
            let bull_cx = x as f32 + 14.5 * pitch_x;
            let bull_cy = y as f32 + 16.0 * pitch_y + hex_r;
            let outer = 3.0 * pitch_x;
            let px0 = ((bull_cx - outer).floor().max(0.0) as u32).min(cw);
            let px1 = ((bull_cx + outer).ceil().max(0.0) as u32).min(cw);
            let py0 = ((bull_cy - outer).floor().max(0.0) as u32).min(ch);
            let py1 = ((bull_cy + outer).ceil().max(0.0) as u32).min(ch);

            let r1_in = (0.5 * pitch_x).powi(2);
            let r1_out = (1.0 * pitch_x).powi(2);
            let r2_in = (1.5 * pitch_x).powi(2);
            let r2_out = (2.0 * pitch_x).powi(2);
            let r3_in = (2.5 * pitch_x).powi(2);
            let r3_out = (3.0 * pitch_x).powi(2);

            for py in py0..py1 {
                let dy = (py as f32 + 0.5) - bull_cy;
                let dy2 = dy * dy;
                for px in px0..px1 {
                    let dx = (px as f32 + 0.5) - bull_cx;
                    let d2 = dx * dx + dy2;
                    let in_ring = (r1_in..=r1_out).contains(&d2)
                        || (r2_in..=r2_out).contains(&d2)
                        || (r3_in..=r3_out).contains(&d2);
                    if in_ring {
                        self.paint_pixel(px, py, black, reverse_print);
                    }
                }
            }
        }
        Ok(())
    }

    /// Computes vertical offset for bars, total symbol height including HRI band,
    /// and HRI font metrics when HRI is enabled.
    #[allow(clippy::type_complexity)]
    fn layout_hri(
        bars_h: u32,
        module_width: u32,
        hri: Option<&HriSpec>,
    ) -> ZplResult<(u32, u32, Option<(char, u32, u32, u32)>)> {
        let Some(_spec) = hri else {
            return Ok((0, bars_h, None));
        };
        let (font_char, text_h, text_w, gap) =
            crate::engine::font::interpretation_metrics(module_width);
        let hri_band = text_h
            .checked_add(gap)
            .ok_or_else(|| ZplError::BackendError("Barcode HRI band overflows".into()))?;
        let total_h = bars_h
            .checked_add(hri_band)
            .ok_or_else(|| ZplError::BackendError("Barcode height overflows".into()))?;
        let bars_offset_y = if _spec.above { hri_band } else { 0 };
        Ok((
            bars_offset_y,
            total_h,
            Some((font_char, text_h, text_w, gap)),
        ))
    }

    /// Groups contiguous `BarKind::Guard` bars into `(start_px, end_px)` spans.
    fn guard_bar_spans(bars: &[LinearBar], mw_f: f32) -> Vec<(f32, f32)> {
        let mut spans: Vec<(f32, f32)> = Vec::new();
        for bar in bars {
            if bar.kind != BarKind::Guard {
                continue;
            }
            let s = bar.x * mw_f;
            let e = (bar.x + bar.width) * mw_f;
            if let Some(last) = spans.last_mut()
                && s - last.1 <= 2.0 * mw_f
            {
                last.1 = e;
                continue;
            }
            spans.push((s, e));
        }
        spans
    }

    #[allow(clippy::too_many_arguments)]
    fn render_hri_segment(
        &mut self,
        x: u32,
        y: u32,
        orientation: char,
        full_w: u32,
        total_h: u32,
        lx: i32,
        ly: u32,
        font_char: char,
        text_h: u32,
        text_w: u32,
        text: &str,
        reverse_print: bool,
    ) -> ZplResult<()> {
        if text.is_empty() {
            return Ok(());
        }
        let seg_w = self
            .get_text_width(text, font_char, Some(text_h), Some(text_w))
            .max(1);
        let rect = transform_rect(
            x,
            y,
            orientation,
            full_w,
            total_h,
            lx,
            ly as i32,
            seg_w,
            text_h,
        );
        let tx = rect.left().max(0) as u32;
        let ty = rect.top().max(0) as u32;
        self.draw_text(
            tx,
            ty,
            font_char,
            Some(text_h),
            Some(text_w),
            orientation,
            text,
            reverse_print,
            None,
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn render_hri_plain(
        &mut self,
        x: u32,
        y: u32,
        orientation: char,
        full_w: u32,
        total_h: u32,
        text_ly: u32,
        font_char: char,
        text_h: u32,
        text_w: u32,
        text: &str,
        reverse_print: bool,
    ) -> ZplResult<()> {
        let tw = self.get_text_width(text, font_char, Some(text_h), Some(text_w));
        let lx = if full_w > tw {
            ((full_w - tw) / 2) as i32
        } else {
            0
        };
        self.render_hri_segment(
            x,
            y,
            orientation,
            full_w,
            total_h,
            lx,
            text_ly,
            font_char,
            text_h,
            text_w,
            text,
            reverse_print,
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn render_hri_split(
        &mut self,
        x: u32,
        y: u32,
        orientation: char,
        full_w: u32,
        total_h: u32,
        text_ly: u32,
        mw: u32,
        font_char: char,
        text_h: u32,
        text_w: u32,
        guard_spans: &[(f32, f32)],
        split: &HriSplit,
        spec: &HriSpec,
        reverse_print: bool,
    ) -> ZplResult<()> {
        let center_in = |start: f32, end: f32, txt: &str, backend: &Self| -> i32 {
            let tw = backend.get_text_width(txt, font_char, Some(text_h), Some(text_w)) as f32;
            ((start + end - tw) * 0.5).round() as i32
        };

        if guard_spans.len() >= 3 {
            let (g0s, g0e) = guard_spans[0];
            let (g1s, g1e) = guard_spans[1];
            let (g2s, g2e) = guard_spans[2];
            if let Some(lg) = &split.left_guard {
                let tw = self.get_text_width(lg, font_char, Some(text_h), Some(text_w)) as i32;
                let lx = g0s.round() as i32 - tw - mw as i32;
                self.render_hri_segment(
                    x,
                    y,
                    orientation,
                    full_w,
                    total_h,
                    lx,
                    text_ly,
                    font_char,
                    text_h,
                    text_w,
                    lg,
                    reverse_print,
                )?;
            }
            let lx_l = center_in(g0e, g1s, &split.left_group, self);
            self.render_hri_segment(
                x,
                y,
                orientation,
                full_w,
                total_h,
                lx_l,
                text_ly,
                font_char,
                text_h,
                text_w,
                &split.left_group,
                reverse_print,
            )?;
            let lx_r = center_in(g1e, g2s, &split.right_group, self);
            self.render_hri_segment(
                x,
                y,
                orientation,
                full_w,
                total_h,
                lx_r,
                text_ly,
                font_char,
                text_h,
                text_w,
                &split.right_group,
                reverse_print,
            )?;
            if let Some(rg) = &split.right_guard {
                let lx = g2e.round() as i32 + mw as i32;
                self.render_hri_segment(
                    x,
                    y,
                    orientation,
                    full_w,
                    total_h,
                    lx,
                    text_ly,
                    font_char,
                    text_h,
                    text_w,
                    rg,
                    reverse_print,
                )?;
            }
            return Ok(());
        }

        if guard_spans.len() == 2 {
            let (g0s, g0e) = guard_spans[0];
            let (g1s, g1e) = guard_spans[1];
            if let Some(lg) = &split.left_guard {
                let tw = self.get_text_width(lg, font_char, Some(text_h), Some(text_w)) as i32;
                let lx = g0s.round() as i32 - tw - mw as i32;
                self.render_hri_segment(
                    x,
                    y,
                    orientation,
                    full_w,
                    total_h,
                    lx,
                    text_ly,
                    font_char,
                    text_h,
                    text_w,
                    lg,
                    reverse_print,
                )?;
            }
            let mid = if split.right_group.is_empty() {
                split.left_group.clone()
            } else {
                format!("{}{}", split.left_group, split.right_group)
            };
            let lx_m = center_in(g0e, g1s, &mid, self);
            self.render_hri_segment(
                x,
                y,
                orientation,
                full_w,
                total_h,
                lx_m,
                text_ly,
                font_char,
                text_h,
                text_w,
                &mid,
                reverse_print,
            )?;
            if let Some(rg) = &split.right_guard {
                let lx = g1e.round() as i32 + mw as i32;
                self.render_hri_segment(
                    x,
                    y,
                    orientation,
                    full_w,
                    total_h,
                    lx,
                    text_ly,
                    font_char,
                    text_h,
                    text_w,
                    rg,
                    reverse_print,
                )?;
            }
            return Ok(());
        }

        self.render_hri_plain(
            x,
            y,
            orientation,
            full_w,
            total_h,
            text_ly,
            font_char,
            text_h,
            text_w,
            &spec.text,
            reverse_print,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn new_canvas(w: u32, h: u32) -> PngBackend {
        let mut backend = PngBackend::new();
        backend.setup_page(w as f64, h as f64, 203.0);
        backend.setup_font_manager(&FontManager::default());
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

        assert_eq!(b.canvas[(10, 10)].0, [0, 0, 0]);
        assert_eq!(b.canvas[(30, 30)].0, [255, 0, 0]); // box interior untouched
        assert_eq!(b.canvas[(80, 30)].0, [255, 0, 0]); // circle interior untouched
        assert_eq!(b.canvas[(40, 80)].0, [255, 0, 0]); // ellipse interior untouched
    }

    #[test]
    fn box_line_clamping_and_rounding_formula() {
        let mut b = new_canvas(100, 100);
        // Vertical line with width=0, thickness=5 should render 5px wide.
        b.draw_graphic_box(10, 10, 0, 40, 5, 'B', None, 0, false)
            .unwrap();
        for dx in 0..5 {
            assert_eq!(b.canvas[(10 + dx, 25)].0, [0, 0, 0]);
        }
        assert_eq!(b.canvas[(15, 25)].0, [255, 255, 255]);

        // Rounding=8 on 40x40 square gives radius=20 (corners cut off).
        let mut r = new_canvas(60, 60);
        r.draw_graphic_box(10, 10, 40, 40, 40, 'B', None, 8, false)
            .unwrap();
        assert_eq!(r.canvas[(10, 10)].0, [255, 255, 255]);
        assert_eq!(r.canvas[(30, 10)].0, [0, 0, 0]);
    }

    #[test]
    fn white_shapes_never_fill_interior_black() {
        let mut b = new_canvas(80, 80);
        b.draw_graphic_box(0, 0, 80, 80, 80, 'B', Some("00FF00".into()), 0, false)
            .unwrap();
        b.draw_graphic_box(5, 5, 30, 30, 3, 'W', None, 0, false)
            .unwrap();
        assert_eq!(b.canvas[(5, 5)].0, [255, 255, 255]);
        assert_eq!(b.canvas[(20, 20)].0, [0, 255, 0]);

        // White + ^FR must not invert the interior black.
        b.draw_graphic_box(40, 5, 30, 30, 3, 'W', None, 0, true)
            .unwrap();
        assert_eq!(b.canvas[(55, 20)].0, [0, 255, 0]);
        b.draw_graphic_circle(5, 40, 15, 3, 'W', None, false)
            .unwrap();
        assert_eq!(b.canvas[(20, 55)].0, [0, 255, 0]);
        b.draw_graphic_ellipse(40, 40, 30, 20, 3, 'W', None, false)
            .unwrap();
        assert_eq!(b.canvas[(55, 50)].0, [0, 255, 0]);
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
        assert_eq!(br.canvas[(10, y_r)].0, [0, 0, 0]); // left edge black in 'R'
        assert_eq!(br.canvas[(10 + 39, y_r)].0, [255, 255, 255]); // right edge white in 'R'

        let full_w = (total_width_modules * 2.0).ceil() as u32;
        let lx = (bars[1].x_modules * 2.0).round() as u32;
        let y_b = 10 + (full_w - lx - 2);
        assert_eq!(bb.canvas[(10, y_b)].0, [255, 255, 255]); // left edge white in 'B'
        assert_eq!(bb.canvas[(10 + 39, y_b)].0, [0, 0, 0]); // right edge black in 'B'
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
        assert_eq!(b.canvas[(5, 6)].0, [0, 0, 0]);
        assert_eq!(b.canvas[(10, 8)].0, [0, 0, 0]);
        assert_eq!(b.canvas[(11, 6)].0, [255, 255, 255]);
        // Run (4..6, row 1) -> x in 13..17, y in 9..12.
        assert_eq!(b.canvas[(13, 9)].0, [0, 0, 0]);
        assert_eq!(b.canvas[(16, 11)].0, [0, 0, 0]);
        assert_eq!(b.canvas[(12, 9)].0, [255, 255, 255]);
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
        assert_eq!(b.canvas[(10, 10)].0, [0, 0, 0]);
        assert_eq!(b.canvas[(10, 16)].0, [255, 255, 255]);
        assert_eq!(b.canvas[(14, 18)].0, [0, 0, 0]);
        assert_eq!(b.canvas[(19, 21)].0, [0, 0, 0]);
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
        let black_count = b.canvas.pixels().filter(|p| p.0 == [0, 0, 0]).count();
        // 3 rings at 203 DPI (~833 px) + 2 hex cells (~75 px).
        assert!(
            black_count > 800,
            "expected bullseye + hex cell pixels, got {black_count}"
        );

        let pitch_x = 203.0_f32 * 0.035;
        let pitch_y = pitch_x * HEX_SQRT3_OVER_2;
        let hex_r = pitch_x / 3.0_f32.sqrt();
        // Even row 0 col 0 center is at 0.5 * pitch_x; odd row 1 col 0 shifts to 1.0 * pitch_x.
        assert_eq!(
            b.canvas[((10.0 + 0.5 * pitch_x) as u32, (10.0 + hex_r) as u32)].0,
            [0, 0, 0]
        );
        assert_eq!(
            b.canvas[(
                (10.0 + 1.0 * pitch_x) as u32,
                (10.0 + pitch_y + hex_r) as u32
            )]
                .0,
            [0, 0, 0]
        );
        // Bullseye center at row 16, col 14.5 is light inside ring 1.
        let cx = (10.0 + 14.5 * pitch_x) as u32;
        let cy = (10.0 + 16.0 * pitch_y + hex_r) as u32;
        assert_eq!(b.canvas[(cx, cy)].0, [255, 255, 255]);
        assert_eq!(b.canvas[(cx + (0.75 * pitch_x) as u32, cy)].0, [0, 0, 0]);
        assert_eq!(
            b.canvas[(cx + (1.25 * pitch_x) as u32, cy)].0,
            [255, 255, 255]
        );
        assert_eq!(b.canvas[(cx + (1.75 * pitch_x) as u32, cy)].0, [0, 0, 0]);
        assert_eq!(
            b.canvas[(cx + (2.25 * pitch_x) as u32, cy)].0,
            [255, 255, 255]
        );
        assert_eq!(b.canvas[(cx + (2.75 * pitch_x) as u32, cy)].0, [0, 0, 0]);

        // Reverse print XORs onto a solid black box -> ring pixels become white.
        let mut rev = new_canvas(260, 260);
        rev.draw_graphic_box(0, 0, 260, 260, 260, 'B', None, 0, false)
            .unwrap();
        rev.render_encoded_barcode(10, 10, 'N', 1, 1, 1, 1, &encoded, true)
            .unwrap();
        assert_eq!(rev.canvas[(cx, cy)].0, [0, 0, 0]);
        assert_eq!(
            rev.canvas[(cx + (0.75 * pitch_x) as u32, cy)].0,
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
            (0..20).all(|py| (0..300).all(|px| b.canvas[(px, py)].0 == [255, 255, 255])),
            "HRI above must not paint above y=20"
        );
        // HRI ink lives in [20, 20 + text_h).
        let hri_ink =
            (20..20 + text_h).any(|py| (10..290).any(|px| b.canvas[(px, py)].0 != [255, 255, 255]));
        assert!(hri_ink, "expected HRI ink anchored at y=20");
        // Bars start at y = 20 + text_h + gap.
        let bar_y = 20 + text_h + gap;
        assert_eq!(b.canvas[(10, bar_y)].0, [0, 0, 0]);
        assert_eq!(b.canvas[(10, bar_y - 1)].0, [255, 255, 255]);
    }

    #[test]
    fn hri_rotates_with_barcode_orientation() {
        let mut b = new_canvas(200, 400);
        b.draw_code128(20, 20, 'R', 50, 2, 'Y', 'N', 'N', 'N', "1234", false)
            .unwrap();
        let (_, text_h, _, gap) = crate::engine::font::interpretation_metrics(2);
        // Under 'R' (90 deg CW) with HRI below, bars sit on the right [20+gap+text_h, ...)
        // and rotated HRI sits on the left [20, 20+text_h).
        let hri_ink =
            (20..20 + text_h).any(|px| (20..380).any(|py| b.canvas[(px, py)].0 != [255, 255, 255]));
        let bar_x = 20 + text_h + gap;
        let bar_ink =
            (bar_x..bar_x + 50).any(|px| (20..380).any(|py| b.canvas[(px, py)].0 == [0, 0, 0]));
        assert!(hri_ink, "expected rotated HRI ink on left side for 'R'");
        assert!(bar_ink, "expected rotated bar ink shifted right for 'R'");
    }
}
