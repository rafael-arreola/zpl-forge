//! Adaptive monochrome/color raster canvas and shape-rasterization primitives
//! for [`PngBackend`](super::PngBackend).

use image::Luma;
use image::{GrayImage, ImageBuffer, Rgb, RgbImage};
use imageproc::drawing::draw_filled_rect_mut;
use imageproc::rect::Rect;

use crate::ZplResult;
use crate::engine::ShapeStyle;
use crate::forge::layout::{resolve_shape_rgb, validate_draw_bounds};

/// `sqrt(3) / 2` for pointy-top hexagonal cell geometry (MaxiCode).
pub(super) const HEX_SQRT3_OVER_2: f32 = 0.866_025_4;

/// Adaptive canvas starting as 1-byte/pixel grayscale (`L8`) and promoting
/// lazily to 3-byte/pixel `RGB8` only when a non-grayscale color is drawn.
pub(super) enum Canvas {
    Gray(GrayImage),
    Rgb(RgbImage),
}

impl Canvas {
    #[inline]
    pub(super) fn empty() -> Self {
        Self::Gray(ImageBuffer::new(0, 0))
    }

    #[inline]
    pub(super) fn dimensions(&self) -> (u32, u32) {
        match self {
            Self::Gray(img) => img.dimensions(),
            Self::Rgb(img) => img.dimensions(),
        }
    }

    #[inline]
    pub(super) fn is_rgb(&self) -> bool {
        matches!(self, Self::Rgb(_))
    }

    #[cfg(test)]
    pub(super) fn pixel_rgb(&self, x: u32, y: u32) -> [u8; 3] {
        match self {
            Self::Gray(img) => {
                let l = img[(x, y)].0[0];
                [l, l, l]
            }
            Self::Rgb(img) => img[(x, y)].0,
        }
    }

    /// Lazily promotes the canvas from `Gray` (`L8`) to `Rgb` (`RGB8`).
    pub(super) fn promote_to_rgb(&mut self) -> &mut RgbImage {
        if matches!(self, Self::Gray(_)) {
            let gray = match std::mem::replace(self, Self::empty()) {
                Self::Gray(g) => g,
                Self::Rgb(_) => unreachable!(),
            };
            let (w, h) = gray.dimensions();
            let raw = gray.into_raw();
            let mut rgb_buf = Vec::with_capacity(raw.len().saturating_mul(3));
            for l in raw {
                rgb_buf.push(l);
                rgb_buf.push(l);
                rgb_buf.push(l);
            }
            let rgb = RgbImage::from_raw(w, h, rgb_buf).expect("RGB buffer size matches dims");
            *self = Self::Rgb(rgb);
        }
        match self {
            Self::Rgb(rgb) => rgb,
            Self::Gray(_) => unreachable!(),
        }
    }

    #[inline]
    pub(super) fn ensure_color(&mut self, rgb: [u8; 3]) -> bool {
        if is_color_rgb(rgb) {
            self.promote_to_rgb();
            true
        } else {
            self.is_rgb()
        }
    }

    #[inline]
    pub(super) fn paint_pixel(&mut self, px: u32, py: u32, color: Rgb<u8>, reverse_print: bool) {
        match self {
            Self::Gray(img) => {
                let p = &mut img[(px, py)].0[0];
                if reverse_print {
                    *p ^= 255;
                } else {
                    *p = color.0[0];
                }
            }
            Self::Rgb(img) => {
                let pixel = &mut img[(px, py)];
                if reverse_print {
                    pixel.0[0] ^= 255;
                    pixel.0[1] ^= 255;
                    pixel.0[2] ^= 255;
                } else {
                    *pixel = color;
                }
            }
        }
    }

    #[inline]
    pub(super) fn paint_rect(&mut self, rect: Rect, reverse_print: bool) {
        if rect.width() == 0 || rect.height() == 0 {
            return;
        }
        if reverse_print {
            self.invert_rect(rect);
        } else {
            match self {
                Self::Gray(img) => draw_filled_rect_mut(img, rect, Luma([0])),
                Self::Rgb(img) => draw_filled_rect_mut(img, rect, Rgb([0, 0, 0])),
            }
        }
    }

    /// Inverts the colors within a specified rectangular area.
    pub(super) fn invert_rect(&mut self, rect: Rect) {
        let (cw, ch) = self.dimensions();
        let left = i64::from(rect.left());
        let top = i64::from(rect.top());
        let x_start = left.clamp(0, i64::from(cw)) as u32;
        let y_start = top.clamp(0, i64::from(ch)) as u32;
        let x_end = (left + i64::from(rect.width())).clamp(0, i64::from(cw)) as u32;
        let y_end = (top + i64::from(rect.height())).clamp(0, i64::from(ch)) as u32;

        match self {
            Self::Gray(img) => {
                let stride = cw as usize;
                let buf = img.as_mut();
                for py in y_start..y_end {
                    let row = py as usize * stride;
                    for p in &mut buf[row + x_start as usize..row + x_end as usize] {
                        *p ^= 255;
                    }
                }
            }
            Self::Rgb(img) => {
                for py in y_start..y_end {
                    for px in x_start..x_end {
                        let pixel = &mut img[(px, py)];
                        pixel.0[0] ^= 255;
                        pixel.0[1] ^= 255;
                        pixel.0[2] ^= 255;
                    }
                }
            }
        }
    }

    /// Rasterizes a solid or hollow ellipse directly onto the canvas without
    /// opaque interior fills or temporary buffers.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn draw_ellipse_ring(
        &mut self,
        x: u32,
        y: u32,
        width: u32,
        height: u32,
        thickness: u32,
        style: &ShapeStyle,
    ) -> ZplResult<()> {
        if width == 0 || height == 0 {
            return Ok(());
        }
        validate_draw_bounds(x, y, width, height)?;
        let Some(draw_rgb) =
            resolve_shape_rgb(style.color, style.custom_color, style.reverse_print)
        else {
            return Ok(());
        };
        let draw_color = Rgb(draw_rgb);
        let reverse_print = style.reverse_print;
        if !reverse_print {
            self.ensure_color(draw_rgb);
        }

        let rx = width as f32 * 0.5;
        let ry = height as f32 * 0.5;
        let t = thickness as f32;
        let has_inner = rx > t && ry > t;
        let irx = rx - t;
        let iry = ry - t;

        let (cw, ch) = self.dimensions();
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
}

/// Returns whether continuous point `(px, py)` lies inside the rounded
/// rectangle `[0, w) x [0, h)` with corner radius `r`.
#[inline]
pub(super) fn inside_rounded_rect(px: f32, py: f32, w: f32, h: f32, r: f32) -> bool {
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

/// Returns `true` if point `(dx, dy)` relative to a pointy-top regular hexagon
/// center lies within circumradius `r`.
#[inline]
pub(super) fn inside_pointy_hex(dx: f32, dy: f32, r: f32) -> bool {
    let ax = dx.abs();
    let ay = dy.abs();
    let ap = r * HEX_SQRT3_OVER_2;
    ax <= ap && ay <= r && (0.5 * ax + HEX_SQRT3_OVER_2 * ay) <= ap
}

#[inline]
pub(super) fn is_color_rgb(rgb: [u8; 3]) -> bool {
    rgb[0] != rgb[1] || rgb[1] != rgb[2]
}

#[inline]
pub(super) fn is_gray_rgb_image(img: &RgbImage) -> bool {
    img.as_raw()
        .as_chunks::<3>()
        .0
        .iter()
        .all(|p| p[0] == p[1] && p[1] == p[2])
}
