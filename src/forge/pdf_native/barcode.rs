//! Vector barcode geometry and HRI emission for the native PDF backend.
//!
//! All orientation transforms, barcode anchoring, HRI spacing, MaxiCode finder
//! geometry, and bounds checks are shared with the PNG backend via
//! [`crate::forge::layout`].

use crate::ZplResult;
use crate::engine::{TextDraw, ZplForgeBackend};
use crate::forge::barcodes::{
    BarKind, BarcodeGeometry, BitGrid, EncodedBarcode, HexGrid, HriSpec, HriSplit, LinearBar,
    PostalBar, PostalBarHeight, StackedRow,
};
use crate::forge::layout::{
    HriMetrics, MAXICODE_BULLSEYE_RADII, barcode_anchor_x, compute_hri_layout, transform_rect,
    validate_barcode_bounds,
};

use super::PdfNativeBackend;

/// Fraction of symbol height used by POSTNET/PLANET short bars (matches Labelary).
const POSTAL_SHORT_RATIO: f64 = 0.4;

impl PdfNativeBackend {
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

    /// Dispatches rendering of any encoded barcode geometry plus optional HRI.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn render_encoded_barcode(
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
        let layout = compute_hri_layout(hri, hri_mw, bh)?;
        let anchor_x = barcode_anchor_x(x, orientation, layout.bars_ly, layout.total_h, bh);
        let (draw_w, draw_h) = if matches!(orientation, 'R' | 'B') {
            (layout.total_h.ceil() as u32, sym_w.ceil() as u32)
        } else {
            (sym_w.ceil() as u32, layout.total_h.ceil() as u32)
        };
        validate_barcode_bounds(x, y, draw_w.max(1), draw_h.max(1))?;

        let guard_ext = if guard_extend && hri.is_some_and(|h| !h.above) {
            let ext_mod = hri
                .and_then(|h| h.split_segments.as_ref())
                .map_or(6.0, |s| s.guard_ext_modules as f64);
            ((ext_mod * mw).round() + 1.0)
                .min(layout.metrics.map_or(0.0, |m| (m.text_h + m.gap) as f64))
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
            let (rx, ry, rw, rh) = transform_rect(
                orientation,
                anchor_x,
                y as f64,
                bar.x as f64 * mw,
                layout.bars_ly,
                bar.width as f64 * mw,
                bh + ext,
                sym_w,
                layout.total_h,
            );
            let px = self.d2pt(rx);
            let py = self.height_pt - self.d2pt(ry + rh);
            self.emit_nums(&[px, py, self.d2pt(rw), self.d2pt(rh)], "re");
        }
        self.emit_op("f");
        self.restore_state();

        if let (Some(spec), Some(metrics)) = (hri, layout.metrics) {
            self.draw_hri_spec(
                anchor_x,
                y,
                orientation,
                mw,
                sym_w,
                layout.total_h,
                layout.text_ly,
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
        let layout = compute_hri_layout(hri, hri_mw, bh)?;
        let anchor_x = barcode_anchor_x(x, orientation, layout.bars_ly, layout.total_h, bh);
        let (draw_w, draw_h) = if matches!(orientation, 'R' | 'B') {
            (layout.total_h.ceil() as u32, sym_w.ceil() as u32)
        } else {
            (sym_w.ceil() as u32, layout.total_h.ceil() as u32)
        };
        validate_barcode_bounds(x, y, draw_w.max(1), draw_h.max(1))?;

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
            let local_y = layout.bars_ly + (bh - h);
            let (rx, ry, rw, rh) = transform_rect(
                orientation,
                anchor_x,
                y as f64,
                bar.x_modules as f64 * mw,
                local_y,
                bar.width_modules as f64 * mw,
                h,
                sym_w,
                layout.total_h,
            );
            let px = self.d2pt(rx);
            let py = self.height_pt - self.d2pt(ry + rh);
            self.emit_nums(&[px, py, self.d2pt(rw), self.d2pt(rh)], "re");
        }
        self.emit_op("f");
        self.restore_state();

        if let (Some(spec), Some(metrics)) = (hri, layout.metrics) {
            self.draw_hri_spec(
                anchor_x,
                y,
                orientation,
                mw,
                sym_w,
                layout.total_h,
                layout.text_ly,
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
        let layout = compute_hri_layout(hri, hri_mw, sym_h)?;
        let anchor_x = barcode_anchor_x(x, orientation, layout.bars_ly, layout.total_h, sym_h);
        let (draw_w, draw_h) = if matches!(orientation, 'R' | 'B') {
            (layout.total_h.ceil() as u32, sym_w.ceil() as u32)
        } else {
            (sym_w.ceil() as u32, layout.total_h.ceil() as u32)
        };
        validate_barcode_bounds(x, y, draw_w.max(1), draw_h.max(1))?;

        self.save_state();
        if reverse_print {
            self.begin_reverse_print();
        } else {
            self.set_fill_color(0.0, 0.0, 0.0);
        }
        for gy in 0..grid.height {
            let ly = layout.bars_ly + gy as f64 * ch;
            for (start_x, len) in grid.row_runs(gy) {
                let lx = start_x as f64 * cw;
                let rw = len as f64 * cw;
                let (rx, ry, pw, ph) = transform_rect(
                    orientation,
                    anchor_x,
                    y as f64,
                    lx,
                    ly,
                    rw,
                    ch,
                    sym_w,
                    layout.total_h,
                );
                let px = self.d2pt(rx);
                let py = self.height_pt - self.d2pt(ry + ph);
                self.emit_nums(&[px, py, self.d2pt(pw), self.d2pt(ph)], "re");
            }
        }
        self.emit_op("f");
        self.restore_state();

        if let (Some(spec), Some(metrics)) = (hri, layout.metrics) {
            self.draw_hri_spec(
                anchor_x,
                y,
                orientation,
                cw,
                sym_w,
                layout.total_h,
                layout.text_ly,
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
        let layout = compute_hri_layout(hri, hri_mw, sym_h)?;
        let anchor_x = barcode_anchor_x(x, orientation, layout.bars_ly, layout.total_h, sym_h);
        let (draw_w, draw_h) = if matches!(orientation, 'R' | 'B') {
            (layout.total_h.ceil() as u32, sym_w.ceil() as u32)
        } else {
            (sym_w.ceil() as u32, layout.total_h.ceil() as u32)
        };
        validate_barcode_bounds(x, y, draw_w.max(1), draw_h.max(1))?;

        self.save_state();
        if reverse_print {
            self.begin_reverse_print();
        } else {
            self.set_fill_color(0.0, 0.0, 0.0);
        }
        for row in rows {
            let ly = layout.bars_ly + row.y_modules as f64 * unit;
            let rh = (row.height_modules as f64 * unit).max(1.0);
            for bar in &row.bars {
                let (rx, ry, pw, ph) = transform_rect(
                    orientation,
                    anchor_x,
                    y as f64,
                    bar.x as f64 * unit,
                    ly,
                    bar.width as f64 * unit,
                    rh,
                    sym_w,
                    layout.total_h,
                );
                let px = self.d2pt(rx);
                let py = self.height_pt - self.d2pt(ry + ph);
                self.emit_nums(&[px, py, self.d2pt(pw), self.d2pt(ph)], "re");
            }
        }
        self.emit_op("f");
        self.restore_state();

        if let (Some(spec), Some(metrics)) = (hri, layout.metrics) {
            self.draw_hri_spec(
                anchor_x,
                y,
                orientation,
                unit,
                sym_w,
                layout.total_h,
                layout.text_ly,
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
        validate_barcode_bounds(x, y, span_w_dots, span_h_dots)?;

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
            for &(r_in, r_out) in &MAXICODE_BULLSEYE_RADII {
                let outer = f64::from(r_out) * pitch_x;
                let inner = f64::from(r_in) * pitch_x;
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
        let (tx, ty, _, _) = transform_rect(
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
        self.draw_text(&TextDraw {
            x: draw_x,
            y: draw_y,
            font: font_char,
            height: Some(text_h),
            width: Some(text_w),
            orientation,
            text,
            reverse_print,
            color: None,
        })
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
        metrics: HriMetrics,
        reverse_print: bool,
    ) -> ZplResult<()> {
        let HriMetrics {
            font_char,
            text_h,
            text_w,
            ..
        } = metrics;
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
