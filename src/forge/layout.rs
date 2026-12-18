//! Shared geometry, HRI layout, color, and bounds helpers for PNG and PDF backends.
//!
//! Pure arithmetic with no backend-specific dependencies so both raster (`png`)
//! and vector (`pdf_native`) renderers stay bit-for-bit aligned on orientation
//! transforms, barcode anchoring, HRI spacing, MaxiCode finder geometry, shape
//! color resolution, and coordinate validation.

#![allow(dead_code)] // Removed once Phase B2 wires png and pdf_native to layout.rs

use crate::engine::font::interpretation_metrics;
use crate::forge::barcodes::HriSpec;
use crate::limits::{parse_hex_color, validate_raster_dimensions};
use crate::{ZplError, ZplResult};

/// Standard MaxiCode concentric finder ring `(inner, outer)` radii in horizontal
/// hex pitches (`pitch_x`), matching ISO/IEC 16023 (`0.63..4.43`).
pub(crate) const MAXICODE_BULLSEYE_RADII: [(f32, f32); 3] =
    [(0.63, 1.39), (2.15, 2.91), (3.67, 4.43)];

/// Maps a local unrotated rectangle `(lx, ly, w, h)` inside a `(full_w, full_h)`
/// symbol box anchored at `(base_x, base_y)` to absolute coordinates matching
/// ZPL orientations `'N'`, `'R'`, `'I'`, and `'B'`.
#[inline]
#[allow(clippy::too_many_arguments)]
pub(crate) fn transform_rect(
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

/// Integer counterpart of [`transform_rect`] for pixel-aligned raster rendering.
#[inline]
#[allow(clippy::too_many_arguments)]
pub(crate) fn transform_rect_i32(
    orientation: char,
    base_x: i32,
    base_y: i32,
    lx: i32,
    ly: i32,
    w: u32,
    h: u32,
    full_w: u32,
    full_h: u32,
) -> (i32, i32, u32, u32) {
    match orientation {
        'R' => {
            let nx = full_h as i32 - (ly + h as i32);
            let ny = lx;
            (base_x + nx, base_y + ny, h, w)
        }
        'I' => {
            let nx = full_w as i32 - (lx + w as i32);
            let ny = full_h as i32 - (ly + h as i32);
            (base_x + nx, base_y + ny, w, h)
        }
        'B' => {
            let nx = ly;
            let ny = full_w as i32 - (lx + w as i32);
            (base_x + nx, base_y + ny, h, w)
        }
        _ => (base_x + lx, base_y + ly, w, h),
    }
}

/// Anchors bars at `^FO.x` for `'R'` (90° CW) so HRI below the bars sits to the
/// left of `x`, matching Labelary's `^BCR` placement.
#[inline]
pub(crate) fn barcode_anchor_x(
    x: u32,
    orientation: char,
    bars_ly: f64,
    total_h: f64,
    bars_h: f64,
) -> f64 {
    if orientation == 'R' {
        x as f64 - (total_h - (bars_ly + bars_h)).max(0.0)
    } else {
        x as f64
    }
}

/// Resolved HRI font metrics in dots.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct HriMetrics {
    pub(crate) font_char: char,
    pub(crate) text_h: u32,
    pub(crate) text_w: u32,
    pub(crate) gap: u32,
}

/// Vertical layout of barcode bars and optional HRI band in local unrotated coordinates.
///
/// When `above == true` (`g=Y`), HRI is anchored at local `y = 0` and bars are
/// shifted down by `text_h + gap`. When `hri` is `None` or has empty text,
/// `bars_ly` is `0.0`, `total_h == sym_h`, and `metrics` is `None`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct HriLayout {
    pub(crate) bars_ly: f64,
    pub(crate) text_ly: f64,
    pub(crate) total_h: f64,
    pub(crate) metrics: Option<HriMetrics>,
}

/// Computes vertical HRI layout inside local unrotated coordinates.
///
/// Uses `checked_add` on the integer HRI band and checks finiteness on `total_h`
/// so extreme module widths or heights fail with `ZplError::BackendError`.
pub(crate) fn compute_hri_layout(
    hri: Option<&HriSpec>,
    module_width: u32,
    sym_h: f64,
) -> ZplResult<HriLayout> {
    let Some(spec) = hri.filter(|s| !s.text.is_empty()) else {
        return Ok(HriLayout {
            bars_ly: 0.0,
            text_ly: 0.0,
            total_h: sym_h,
            metrics: None,
        });
    };
    let (font_char, text_h, text_w, base_gap) = interpretation_metrics(module_width.max(1));
    // Split EAN/UPC HRI sits 4 dots below normal bars (tucked beside extended guard bars).
    let gap = if spec.split_segments.is_some() {
        base_gap.min(4)
    } else {
        base_gap
    };
    let band = text_h
        .checked_add(gap)
        .ok_or_else(|| ZplError::BackendError("Barcode HRI band overflows".into()))?;
    let band_f = band as f64;
    let total_h = sym_h + band_f;
    if !total_h.is_finite() {
        return Err(ZplError::BackendError("Barcode height overflows".into()));
    }
    let metrics = Some(HriMetrics {
        font_char,
        text_h,
        text_w,
        gap,
    });
    if spec.above {
        Ok(HriLayout {
            bars_ly: band_f,
            text_ly: 0.0,
            total_h,
            metrics,
        })
    } else {
        Ok(HriLayout {
            bars_ly: 0.0,
            text_ly: sym_h + gap as f64,
            total_h,
            metrics,
        })
    }
}

/// Resolves shape stroke/fill RGB color for `^GB`/`^GC`/`^GE`/`^GD`.
///
/// Semantics shared by PNG and PDF backends:
/// - `custom_color = Some(hex)` parses `#RGB`/`RGB`/`#RRGGBB`/`RRGGBB` and takes
///   precedence over `color` and `reverse_print`.
/// - `color == 'W'` with `reverse_print == true` returns `Ok(None)` (skip draw:
///   white has no black ink to invert).
/// - `color == 'W'` with `reverse_print == false` returns `Ok(Some([255, 255, 255]))`.
/// - Any other `color` returns `Ok(Some([0, 0, 0]))`.
pub(crate) fn resolve_shape_rgb(
    color: char,
    custom_color: Option<&str>,
    reverse_print: bool,
) -> ZplResult<Option<[u8; 3]>> {
    if let Some(custom) = custom_color {
        return Ok(Some(parse_hex_color(Some(custom))?));
    }
    if color == 'W' {
        return if reverse_print {
            Ok(None)
        } else {
            Ok(Some([255, 255, 255]))
        };
    }
    Ok(Some([0, 0, 0]))
}

/// Validates dimensions against `MAX_RASTER_DIM` and checks that `x + width` and
/// `y + height` fit within `i32::MAX` (required by `i32`-based rotation helpers).
pub(crate) fn validate_draw_bounds(x: u32, y: u32, width: u32, height: u32) -> ZplResult<()> {
    validate_bounds("Drawing", x, y, width, height)
}

/// Validates barcode dimensions against `MAX_RASTER_DIM` and checks that
/// `x + width` and `y + height` fit within `i32::MAX`.
pub(crate) fn validate_barcode_bounds(x: u32, y: u32, width: u32, height: u32) -> ZplResult<()> {
    validate_bounds("Barcode", x, y, width, height)
}

fn validate_bounds(label: &str, x: u32, y: u32, width: u32, height: u32) -> ZplResult<()> {
    validate_raster_dimensions(width, height)?;
    let right = i64::from(x) + i64::from(width);
    let bottom = i64::from(y) + i64::from(height);
    if right > i64::from(i32::MAX) || bottom > i64::from(i32::MAX) {
        return Err(ZplError::BackendError(format!(
            "{label} bounds exceed supported coordinates: ({x}, {y}), {width}x{height}"
        )));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::forge::barcodes::HriSplit;

    fn plain_hri(text: &str, above: bool, orientation: char) -> HriSpec {
        HriSpec {
            text: text.to_string(),
            split_segments: None,
            above,
            orientation,
        }
    }

    #[test]
    fn maxicode_bullseye_radii_match_iso_16023() {
        assert_eq!(
            MAXICODE_BULLSEYE_RADII,
            [(0.63, 1.39), (2.15, 2.91), (3.67, 4.43)]
        );
    }

    #[test]
    fn transform_rect_matches_all_orientations() {
        let (base_x, base_y) = (100.0, 50.0);
        let (lx, ly, w, h) = (10.0, 20.0, 30.0, 15.0);
        let (full_w, full_h) = (200.0, 80.0);

        assert_eq!(
            transform_rect('N', base_x, base_y, lx, ly, w, h, full_w, full_h),
            (110.0, 70.0, 30.0, 15.0)
        );
        assert_eq!(
            transform_rect('R', base_x, base_y, lx, ly, w, h, full_w, full_h),
            (145.0, 60.0, 15.0, 30.0)
        );
        assert_eq!(
            transform_rect('I', base_x, base_y, lx, ly, w, h, full_w, full_h),
            (260.0, 95.0, 30.0, 15.0)
        );
        assert_eq!(
            transform_rect('B', base_x, base_y, lx, ly, w, h, full_w, full_h),
            (120.0, 210.0, 15.0, 30.0)
        );

        // Integer counterpart agrees bit-for-bit on all four orientations.
        for o in ['N', 'R', 'I', 'B', '?'] {
            let (fx, fy, fw, fh) = transform_rect(o, base_x, base_y, lx, ly, w, h, full_w, full_h);
            let (ix, iy, iw, ih) = transform_rect_i32(
                o,
                base_x as i32,
                base_y as i32,
                lx as i32,
                ly as i32,
                w as u32,
                h as u32,
                full_w as u32,
                full_h as u32,
            );
            assert_eq!(
                (ix as f64, iy as f64, iw as f64, ih as f64),
                (fx, fy, fw, fh)
            );
        }
    }

    #[test]
    fn barcode_anchor_x_shifts_only_for_rotated_hri_below() {
        // Below bars in 'R': total_h = 124, bars_ly = 0, bars_h = 100 -> shift left by 24.
        assert_eq!(barcode_anchor_x(200, 'R', 0.0, 124.0, 100.0), 176.0);
        // Above bars in 'R' (g=Y): bars_ly = 24, bars_h = 100 -> no shift.
        assert_eq!(barcode_anchor_x(200, 'R', 24.0, 124.0, 100.0), 200.0);
        // Clamps negative shift to 0.
        assert_eq!(barcode_anchor_x(200, 'R', 30.0, 100.0, 100.0), 200.0);
        // Other orientations always anchor at x.
        for o in ['N', 'I', 'B'] {
            assert_eq!(barcode_anchor_x(200, o, 0.0, 124.0, 100.0), 200.0);
        }
    }

    #[test]
    fn compute_hri_layout_handles_off_empty_below_above_and_split() {
        // Off
        let off = compute_hri_layout(None, 2, 100.0).unwrap();
        assert_eq!(off.bars_ly, 0.0);
        assert_eq!(off.text_ly, 0.0);
        assert_eq!(off.total_h, 100.0);
        assert_eq!(off.metrics, None);

        // Empty text behaves as off
        let empty_spec = plain_hri("", true, 'N');
        let empty = compute_hri_layout(Some(&empty_spec), 2, 100.0).unwrap();
        assert_eq!(empty, off);

        // Below (g=N)
        let (fc, th, tw, base_gap) = interpretation_metrics(2);
        let below_spec = plain_hri("12345", false, 'N');
        let below = compute_hri_layout(Some(&below_spec), 2, 100.0).unwrap();
        assert_eq!(below.bars_ly, 0.0);
        assert_eq!(below.text_ly, 100.0 + base_gap as f64);
        assert_eq!(below.total_h, 100.0 + (th + base_gap) as f64);
        assert_eq!(
            below.metrics,
            Some(HriMetrics {
                font_char: fc,
                text_h: th,
                text_w: tw,
                gap: base_gap,
            })
        );

        // Above (g=Y)
        let above_spec = plain_hri("12345", true, 'R');
        let above = compute_hri_layout(Some(&above_spec), 2, 100.0).unwrap();
        assert_eq!(above.bars_ly, (th + base_gap) as f64);
        assert_eq!(above.text_ly, 0.0);
        assert_eq!(above.total_h, 100.0 + (th + base_gap) as f64);
        assert_eq!(above.metrics, below.metrics);

        // Split EAN/UPC clamps gap to at most 4
        let split_spec = HriSpec {
            text: "12345678".to_string(),
            split_segments: Some(HriSplit {
                left_guard: None,
                left_group: "1234".to_string(),
                right_group: "5678".to_string(),
                right_guard: None,
                left_guard_x_mod: 0.0,
                left_group_range: (3.0, 31.0),
                right_group_range: Some((36.0, 64.0)),
                right_guard_x_mod: None,
                guard_ext_modules: 6.0,
            }),
            above: false,
            orientation: 'N',
        };
        let split = compute_hri_layout(Some(&split_spec), 2, 100.0).unwrap();
        let expected_gap = base_gap.min(4);
        assert_eq!(split.metrics.unwrap().gap, expected_gap);
        assert_eq!(split.text_ly, 100.0 + expected_gap as f64);
        assert_eq!(split.total_h, 100.0 + (th + expected_gap) as f64);

        // Extreme module width whose text_h + gap overflows u32 returns BackendError.
        let (_, unit_h, _, _) = interpretation_metrics(1);
        assert!(matches!(
            compute_hri_layout(Some(&below_spec), u32::MAX / unit_h, 100.0),
            Err(ZplError::BackendError(_))
        ));
    }

    #[test]
    fn resolve_shape_rgb_matches_backend_semantics() {
        assert_eq!(
            resolve_shape_rgb('B', None, false).unwrap(),
            Some([0, 0, 0])
        );
        assert_eq!(resolve_shape_rgb('B', None, true).unwrap(), Some([0, 0, 0]));
        assert_eq!(
            resolve_shape_rgb('W', None, false).unwrap(),
            Some([255, 255, 255])
        );
        assert_eq!(resolve_shape_rgb('W', None, true).unwrap(), None);
        assert_eq!(
            resolve_shape_rgb('W', Some("#1a2b3c"), true).unwrap(),
            Some([0x1a, 0x2b, 0x3c])
        );
        assert_eq!(
            resolve_shape_rgb('B', Some("f0a"), false).unwrap(),
            Some([0xff, 0x00, 0xaa])
        );
        assert!(matches!(
            resolve_shape_rgb('B', Some("nope"), false),
            Err(ZplError::BackendError(_))
        ));
    }

    #[test]
    fn validate_bounds_checks_dimensions_and_i32_overflow() {
        assert!(validate_draw_bounds(10, 20, 100, 200).is_ok());
        assert!(validate_barcode_bounds(10, 20, 100, 200).is_ok());

        // Zero or > MAX_RASTER_DIM rejected
        assert!(validate_barcode_bounds(0, 0, 0, 10).is_err());
        assert!(validate_barcode_bounds(0, 0, crate::limits::MAX_RASTER_DIM + 1, 10).is_err());
        assert!(validate_draw_bounds(0, 0, 10, crate::limits::MAX_RASTER_DIM + 1).is_err());

        // Exact i32::MAX boundary passes; +1 fails
        let max_x = i32::MAX as u32 - 10;
        assert!(validate_barcode_bounds(max_x, 0, 10, 10).is_ok());
        assert!(matches!(
            validate_barcode_bounds(max_x, 0, 11, 10),
            Err(ZplError::BackendError(_))
        ));
        assert!(matches!(
            validate_barcode_bounds(u32::MAX, 0, 10, 10),
            Err(ZplError::BackendError(_))
        ));
        assert!(matches!(
            validate_draw_bounds(0, max_x, 10, 11),
            Err(ZplError::BackendError(_))
        ));
    }
}
