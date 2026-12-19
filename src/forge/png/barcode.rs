//! Barcode geometry and HRI rasterization for [`PngBackend`].

use image::Rgb;
use imageproc::rect::Rect;

use super::PngBackend;
use super::canvas::{HEX_SQRT3_OVER_2, inside_pointy_hex};
use crate::engine::{TextDraw, ZplForgeBackend};
use crate::forge::barcodes::{
    BarKind, BarcodeGeometry, BitGrid, EncodedBarcode, HexGrid, HriSpec, HriSplit, LinearBar,
    PostalBar, PostalBarHeight, StackedRow,
};
use crate::forge::layout::{
    HriLayout, MAXICODE_BULLSEYE_RADII, barcode_anchor_x, compute_hri_layout, transform_rect_i32,
    validate_barcode_bounds,
};
use crate::{ZplError, ZplResult};

/// Fraction of the `^BZ`/`^B5` field height used by half-height postal bars.
const POSTAL_SHORT_RATIO: f32 = 0.4;

#[inline]
#[allow(clippy::too_many_arguments)]
fn transform_rect(
    x: i32,
    y: u32,
    orientation: char,
    full_w: u32,
    full_h: u32,
    lx: i32,
    ly: i32,
    w: u32,
    h: u32,
) -> Rect {
    let (rx, ry, rw, rh) =
        transform_rect_i32(orientation, x, y as i32, lx, ly, w, h, full_w, full_h);
    Rect::at(rx, ry).of_size(rw, rh)
}

#[inline]
fn hri_layout_u32(layout: HriLayout) -> ZplResult<(u32, u32, u32)> {
    if layout.total_h > u32::MAX as f64 {
        return Err(ZplError::BackendError("Barcode height overflows".into()));
    }
    Ok((
        layout.bars_ly as u32,
        layout.total_h as u32,
        layout.text_ly as u32,
    ))
}

impl PngBackend {
    /// Unified renderer for any [`EncodedBarcode`] geometry variant with
    /// orientation (`'N'`, `'R'`, `'I'`, `'B'`), `reverse_print` (XOR), and
    /// rotated / above-anchored / EAN-UPC split HRI.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn render_encoded_barcode(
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

        let layout = compute_hri_layout(hri, mw, bars_h as f64)?;
        let (bars_offset_y, total_h, text_ly) = hri_layout_u32(layout)?;
        let anchor_x = barcode_anchor_x(
            x,
            orientation,
            layout.bars_ly,
            layout.total_h,
            bars_h as f64,
        ) as i32;
        let (draw_w, draw_h) = if matches!(orientation, 'R' | 'B') {
            (total_h, bars_w)
        } else {
            (bars_w, total_h)
        };
        validate_barcode_bounds(x, y, draw_w, draw_h)?;

        let guard_ext = if guard_extend {
            layout
                .metrics
                .filter(|_| hri.is_some_and(|h| !h.above))
                .map_or(0, |_| {
                    let ext_mod = hri
                        .and_then(|h| h.split_segments.as_ref())
                        .map_or(6.0, |s| s.guard_ext_modules);
                    ((ext_mod * mw_f).round() as u32 + 1).min(total_h.saturating_sub(bars_h))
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
                anchor_x,
                y,
                orientation,
                bars_w,
                total_h,
                bx,
                bars_offset_y as i32,
                bw,
                bh,
            );
            self.canvas.paint_rect(rect, reverse_print);
        }

        if let (Some(spec), Some(metrics)) = (hri, layout.metrics) {
            if let Some(split) = &spec.split_segments {
                self.render_hri_split(
                    anchor_x,
                    y,
                    orientation,
                    bars_w,
                    total_h,
                    text_ly,
                    mw_f,
                    metrics.font_char,
                    metrics.text_h,
                    metrics.text_w,
                    split,
                    reverse_print,
                )?;
            } else {
                self.render_hri_plain(
                    anchor_x,
                    y,
                    orientation,
                    bars_w,
                    total_h,
                    text_ly,
                    metrics.font_char,
                    metrics.text_h,
                    metrics.text_w,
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

        let layout = compute_hri_layout(hri, mw, height as f64)?;
        let (bars_offset_y, total_h, text_ly) = hri_layout_u32(layout)?;
        let anchor_x = barcode_anchor_x(
            x,
            orientation,
            layout.bars_ly,
            layout.total_h,
            height as f64,
        ) as i32;
        let (draw_w, draw_h) = if matches!(orientation, 'R' | 'B') {
            (total_h, full_w)
        } else {
            (full_w, total_h)
        };
        validate_barcode_bounds(x, y, draw_w, draw_h)?;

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
                anchor_x,
                y,
                orientation,
                full_w,
                total_h,
                lx,
                (bars_offset_y + top) as i32,
                bw,
                h,
            );
            self.canvas.paint_rect(rect, reverse_print);
        }

        if let (Some(spec), Some(metrics)) = (hri, layout.metrics) {
            self.render_hri_plain(
                anchor_x,
                y,
                orientation,
                full_w,
                total_h,
                text_ly,
                metrics.font_char,
                metrics.text_h,
                metrics.text_w,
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

        let layout = compute_hri_layout(hri, hri_module_width.max(1), full_h as f64)?;
        let (grid_offset_y, total_h, text_ly) = hri_layout_u32(layout)?;
        let anchor_x = barcode_anchor_x(
            x,
            orientation,
            layout.bars_ly,
            layout.total_h,
            full_h as f64,
        ) as i32;
        let (draw_w, draw_h) = if matches!(orientation, 'R' | 'B') {
            (total_h, full_w)
        } else {
            (full_w, total_h)
        };
        validate_barcode_bounds(x, y, draw_w, draw_h)?;

        for gy in 0..grid.height {
            let ly = (grid_offset_y + gy as u32 * ch) as i32;
            for (start_x, run_len) in grid.row_runs(gy) {
                let lx = (start_x as u32 * cw) as i32;
                let run_w = run_len as u32 * cw;
                let rect =
                    transform_rect(anchor_x, y, orientation, full_w, total_h, lx, ly, run_w, ch);
                self.canvas.paint_rect(rect, reverse_print);
            }
        }

        if let (Some(spec), Some(metrics)) = (hri, layout.metrics) {
            self.render_hri_plain(
                anchor_x,
                y,
                orientation,
                full_w,
                total_h,
                text_ly,
                metrics.font_char,
                metrics.text_h,
                metrics.text_w,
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

        let layout = compute_hri_layout(hri, module_width.max(1), full_h as f64)?;
        let (rows_offset_y, total_h, text_ly) = hri_layout_u32(layout)?;
        let anchor_x = barcode_anchor_x(
            x,
            orientation,
            layout.bars_ly,
            layout.total_h,
            full_h as f64,
        ) as i32;
        let (draw_w, draw_h) = if matches!(orientation, 'R' | 'B') {
            (total_h, full_w)
        } else {
            (full_w, total_h)
        };
        validate_barcode_bounds(x, y, draw_w, draw_h)?;

        for row in rows {
            let ry = (row.y_modules * scale).round() as i32;
            let ry2 = ((row.y_modules + row.height_modules) * scale).round() as i32;
            let rh = (ry2 - ry).max(1) as u32;
            let ly = rows_offset_y as i32 + ry;
            for bar in &row.bars {
                let bx = (bar.x * scale).round() as i32;
                let bx2 = ((bar.x + bar.width) * scale).round() as i32;
                let bw = (bx2 - bx).max(1) as u32;
                let rect =
                    transform_rect(anchor_x, y, orientation, full_w, total_h, bx, ly, bw, rh);
                self.canvas.paint_rect(rect, reverse_print);
            }
        }

        if let (Some(spec), Some(metrics)) = (hri, layout.metrics) {
            self.render_hri_plain(
                anchor_x,
                y,
                orientation,
                full_w,
                total_h,
                text_ly,
                metrics.font_char,
                metrics.text_h,
                metrics.text_w,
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
        // Standard MaxiCode 1-inch width (`cols + 0.5` pitch units), matching `pdf_native.rs`.
        let pitch_x = (dpi / (grid.cols as f32 + 0.5)).max(3.0);
        let pitch_y = pitch_x * HEX_SQRT3_OVER_2;
        let hex_r = pitch_x / 3.0_f32.sqrt();
        let draw_r = hex_r * 0.90;
        let draw_ap = draw_r * HEX_SQRT3_OVER_2;

        let sym_w = ((grid.cols as f32 + 0.5) * pitch_x).ceil() as u32;
        let sym_h = ((grid.rows.saturating_sub(1) as f32) * pitch_y + 2.0 * hex_r).ceil() as u32;
        validate_barcode_bounds(x, y, sym_w, sym_h)?;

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
                            self.canvas.paint_pixel(px, py, black, reverse_print);
                        }
                    }
                }
            }
        }

        if grid.bullseye {
            // Standard MaxiCode center sits at row 16 (even), col 14.5 in pitch units.
            let bull_cx = x as f32 + 14.5 * pitch_x;
            let bull_cy = y as f32 + 16.0 * pitch_y + hex_r;
            let outer = MAXICODE_BULLSEYE_RADII[2].1 * pitch_x;
            let px0 = ((bull_cx - outer).floor().max(0.0) as u32).min(cw);
            let px1 = ((bull_cx + outer).ceil().max(0.0) as u32).min(cw);
            let py0 = ((bull_cy - outer).floor().max(0.0) as u32).min(ch);
            let py1 = ((bull_cy + outer).ceil().max(0.0) as u32).min(ch);

            let r1_in = (MAXICODE_BULLSEYE_RADII[0].0 * pitch_x).powi(2);
            let r1_out = (MAXICODE_BULLSEYE_RADII[0].1 * pitch_x).powi(2);
            let r2_in = (MAXICODE_BULLSEYE_RADII[1].0 * pitch_x).powi(2);
            let r2_out = (MAXICODE_BULLSEYE_RADII[1].1 * pitch_x).powi(2);
            let r3_in = (MAXICODE_BULLSEYE_RADII[2].0 * pitch_x).powi(2);
            let r3_out = (MAXICODE_BULLSEYE_RADII[2].1 * pitch_x).powi(2);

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
                        self.canvas.paint_pixel(px, py, black, reverse_print);
                    }
                }
            }
        }
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    fn render_hri_segment(
        &mut self,
        x: i32,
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
        self.draw_text(&TextDraw {
            x: tx,
            y: ty,
            font: font_char,
            height: Some(text_h),
            width: Some(text_w),
            orientation,
            text,
            reverse_print,
            color: None,
        })
    }

    #[allow(clippy::too_many_arguments)]
    fn render_hri_plain(
        &mut self,
        x: i32,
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
        x: i32,
        y: u32,
        orientation: char,
        full_w: u32,
        total_h: u32,
        text_ly: u32,
        mw_f: f32,
        font_char: char,
        text_h: u32,
        text_w: u32,
        split: &HriSplit,
        reverse_print: bool,
    ) -> ZplResult<()> {
        let center_in = |start_mod: f32, end_mod: f32, txt: &str, backend: &Self| -> i32 {
            let tw = backend.get_text_width(txt, font_char, Some(text_h), Some(text_w)) as f32;
            (((start_mod + end_mod) * mw_f - tw) * 0.5).round() as i32
        };

        if let Some(lg) = &split.left_guard {
            let tw = self.get_text_width(lg, font_char, Some(text_h), Some(text_w)) as f32;
            // Font A carries a 1*mw trailing cell gap and -0.5*mw x_offset;
            // compensate so the glyph's ink right edge lands on left_guard_x_mod.
            let lx = (split.left_guard_x_mod * mw_f - tw + 1.5 * mw_f).round() as i32;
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

        if !split.left_group.is_empty() {
            let (s_mod, e_mod) = split.left_group_range;
            let lx_l = center_in(s_mod, e_mod, &split.left_group, self);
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
        }

        if !split.right_group.is_empty()
            && let Some((s_mod, e_mod)) = split.right_group_range
        {
            let lx_r = center_in(s_mod, e_mod, &split.right_group, self);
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
        }

        if let (Some(rg), Some(r_mod)) = (&split.right_guard, split.right_guard_x_mod) {
            let lx = (r_mod * mw_f - 0.5 * mw_f).round() as i32;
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

        Ok(())
    }
}
