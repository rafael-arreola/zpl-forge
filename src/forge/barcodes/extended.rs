//! Extended ZPL II barcode symbologies powered by `bwipp-rs`.
//!
//! Covers:
//! - `^BD` UPS MaxiCode (`HexGrid`, modes 2–6)
//! - `^BR` GS1 DataBar / RSS (types 1–12, including composite CCA/CCB when `|` is present)
//! - `^BF` MicroPDF417 (`BitGrid`, ZPL modes 0–33 mapped to `RxC`)
//! - `^BB` CODABLOCK-F (`StackedRows`, columns 4–62)
//! - `^B4` Code 49 (`BitGrid`)
//! - `^BT` TLC39 (composed Code 39 linear bar row + MicroPDF417 stacked rows)
//!
//! When built without the `extended-barcodes` feature, all functions return an
//! explicit [`ZplError::BackendError`] describing how to enable the feature.

#[cfg(not(feature = "extended-barcodes"))]
use crate::ZplError;
use crate::ZplResult;
use crate::engine::{CodablockConfig, Code49Config, Gs1DataBarConfig, MaxiCodeConfig, Tlc39Config};

use super::EncodedBarcode;

#[cfg(feature = "extended-barcodes")]
mod imp {
    use bwipp::{
        BitMatrix, Encoded, LinearPattern, MaxiCodeSymbol, Options, StackedPattern, Symbology,
    };

    use crate::engine::{
        CodablockConfig, Code49Config, Gs1DataBarConfig, MaxiCodeConfig, Tlc39Config,
    };
    use crate::forge::barcodes::native_1d::encode_code39_bars;
    use crate::forge::barcodes::{
        BarKind, BarcodeGeometry, BitGrid, EncodedBarcode, HexGrid, HriSpec, LinearBar, StackedRow,
        runs_to_linear_bars,
    };
    use crate::{ZplError, ZplResult};

    /// ZPL `^BF` mode (0..=33) to `bwipp` MicroPDF417 `"RxC"` version mapping.
    /// Mode `0` means automatic sizing (`"unset"`).
    const MICROPDF417_VERSIONS: [&str; 34] = [
        "11x1", "14x1", "17x1", "20x1", "24x1", "28x1", // 1..=6 (shifted below)
        "8x2", "11x2", "14x2", "17x2", "20x2", "23x2", "26x2", //
        "6x3", "8x3", "10x3", "12x3", "15x3", "20x3", "26x3", "32x3", "38x3", "44x3", //
        "4x4", "6x4", "8x4", "10x4", "12x4", "15x4", "20x4", "26x4", "32x4", "38x4", "44x4",
    ];

    fn map_bwipp_err(name: &str, err: bwipp::Error) -> ZplError {
        ZplError::BackendError(format!("{name} encoding error: {err}"))
    }

    fn bwipp_matrix_to_bitgrid(matrix: &BitMatrix) -> BitGrid {
        let w = matrix.width();
        let h = matrix.height();
        let mut grid = BitGrid::new(w, h);
        for y in 0..h {
            for x in 0..w {
                if matrix.get(x, y) {
                    grid.set(x, y, true);
                }
            }
        }
        grid
    }

    fn bwipp_linear_to_bars(pat: &LinearPattern) -> (Vec<LinearBar>, f32) {
        let runs: Vec<f32> = pat.bars.iter().map(|&b| f32::from(b)).collect();
        runs_to_linear_bars(&runs)
    }

    fn bwipp_stacked_to_rows(stacked: &StackedPattern, row_height: f32) -> Vec<StackedRow> {
        let rh = row_height.max(1.0);
        let sep = 1.0f32;
        stacked
            .rows
            .iter()
            .enumerate()
            .map(|(i, pat)| {
                let (bars, total_modules) = bwipp_linear_to_bars(pat);
                StackedRow {
                    y_modules: (i as f32) * (rh + sep),
                    height_modules: rh,
                    bars,
                    total_modules,
                }
            })
            .collect()
    }

    fn bwipp_maxicode_to_hex(sym: &MaxiCodeSymbol) -> HexGrid {
        let cols = sym.cols();
        let rows = sym.rows();
        let mut grid = HexGrid::new(cols, rows, true);
        for r in 0..rows {
            for c in 0..cols {
                if sym.is_on(r, c) {
                    grid.set(r, c, true);
                }
            }
        }
        grid
    }

    fn encoded_to_geometry(encoded: Encoded, row_height: f32) -> ZplResult<BarcodeGeometry> {
        match encoded {
            Encoded::Linear(pat) => {
                let (bars, total_modules) = bwipp_linear_to_bars(&pat);
                Ok(BarcodeGeometry::Linear {
                    bars,
                    total_modules,
                    guard_extend: false,
                })
            }
            Encoded::Matrix(m) => Ok(BarcodeGeometry::BitGrid(bwipp_matrix_to_bitgrid(&m))),
            Encoded::Stacked(s) => Ok(BarcodeGeometry::StackedRows {
                rows: bwipp_stacked_to_rows(&s, row_height),
            }),
            Encoded::Hex(h) => Ok(BarcodeGeometry::HexGrid(bwipp_maxicode_to_hex(&h))),
            other => Err(ZplError::BackendError(format!(
                "Unsupported bwipp geometry variant: {other:?}"
            ))),
        }
    }

    /// Encodes a `^BQ` QR Code via `bwipp-rs` (`qrcode` crate) for ISO-optimal auto-masking
    /// matching Zebra/Labelary when no explicit mask (0–7) is requested.
    pub(crate) fn encode_qrcode_auto_mask(ec_level: &str, payload: &str) -> Option<BitGrid> {
        let opts = Options::default().with("eclevel", ec_level);
        match Symbology::QrCode.encode(payload, &opts) {
            Ok(Encoded::Matrix(m)) => Some(bwipp_matrix_to_bitgrid(&m)),
            _ => None,
        }
    }

    /// Encodes a `^B7` PDF417 symbol via `bwipp-rs` for ISO/IEC 15438 compaction parity with
    /// Zebra/Labelary when no explicit `rows` constraint is requested.
    pub(crate) fn encode_pdf417_iso(
        ec_level: u8,
        columns: Option<u32>,
        truncate: bool,
        data: &str,
    ) -> Option<BitGrid> {
        let sym = if truncate {
            Symbology::Pdf417Truncated
        } else {
            Symbology::Pdf417
        };
        let try_cols = |cols: u32| -> Option<BitGrid> {
            let opts = Options::default()
                .with("eclevel", ec_level.min(8).to_string())
                .with("columns", cols.to_string());
            match sym.encode(data, &opts) {
                Ok(Encoded::Matrix(m)) if (3..=90).contains(&m.height()) => {
                    Some(bwipp_matrix_to_bitgrid(&m))
                }
                _ => None,
            }
        };
        match columns {
            Some(c) => try_cols(c),
            // Default to 1 data column (matching Zebra/Labelary), falling back to auto.
            None => try_cols(1).or_else(|| try_cols(0)),
        }
    }

    /// Encodes `^BD` UPS MaxiCode into a packed [`HexGrid`].
    pub fn encode_maxicode(cfg: &MaxiCodeConfig, data: &str) -> ZplResult<EncodedBarcode> {
        let mode = if (2..=6).contains(&cfg.mode) {
            cfg.mode
        } else {
            4
        };
        let opts = Options::default().with("mode", mode.to_string());
        let encoded = Symbology::Maxicode
            .encode(data, &opts)
            .map_err(|e| map_bwipp_err("MaxiCode", e))?;
        Ok(EncodedBarcode {
            geometry: encoded_to_geometry(encoded, 1.0)?,
            hri: None,
        })
    }

    /// Normalizes a GS1 DataBar payload: if it's 13–14 plain digits (no `(01)`
    /// prefix and no composite `|`), wrap with `(01)` for `bwipp-rs`.
    fn normalize_databar_payload(data: &str, symbology: Symbology) -> String {
        let trimmed = data.trim();
        let needs_ai01 = matches!(
            symbology,
            Symbology::DatabarOmni
                | Symbology::DatabarTruncated
                | Symbology::DatabarStacked
                | Symbology::DatabarStackedOmni
                | Symbology::DatabarLimited
                | Symbology::CompositeDatabarOmniCca
                | Symbology::CompositeDatabarOmniCcb
                | Symbology::CompositeDatabarTruncatedCca
                | Symbology::CompositeDatabarTruncatedCcb
                | Symbology::CompositeDatabarStackedCca
                | Symbology::CompositeDatabarStackedCcb
                | Symbology::CompositeDatabarStackedOmniCca
                | Symbology::CompositeDatabarStackedOmniCcb
                | Symbology::CompositeDatabarLimitedCca
                | Symbology::CompositeDatabarLimitedCcb
        );
        if !needs_ai01 || trimmed.starts_with('(') {
            return trimmed.to_string();
        }
        if let Some((linear, comp)) = trimmed.split_once('|') {
            if linear.bytes().all(|b| b.is_ascii_digit()) && (13..=14).contains(&linear.len()) {
                return format!("(01){linear}|{comp}");
            }
            return trimmed.to_string();
        }
        if trimmed.bytes().all(|b| b.is_ascii_digit()) && (13..=14).contains(&trimmed.len()) {
            format!("(01){trimmed}")
        } else {
            trimmed.to_string()
        }
    }

    /// Maps ZPL `^BR` `symbology_type` (1..=12) and composite separator `|` to `bwipp::Symbology`.
    fn databar_symbology(symbology_type: u32, is_composite: bool) -> Symbology {
        if is_composite {
            match symbology_type {
                2 | 8 => Symbology::CompositeDatabarTruncatedCcb,
                3 | 9 => Symbology::CompositeDatabarStackedCcb,
                4 | 10 => Symbology::CompositeDatabarStackedOmniCcb,
                5 | 11 => Symbology::CompositeDatabarLimitedCcb,
                6 => Symbology::CompositeDatabarExpandedCcb,
                7 | 12 => Symbology::CompositeDatabarExpandedStackedCcb,
                _ => Symbology::CompositeDatabarOmniCcb,
            }
        } else {
            match symbology_type {
                2 => Symbology::DatabarTruncated,
                3 => Symbology::DatabarStacked,
                4 => Symbology::DatabarStackedOmni,
                5 => Symbology::DatabarLimited,
                6 => Symbology::DatabarExpanded,
                7 => Symbology::DatabarExpandedStacked,
                8 => Symbology::DatabarTruncated,
                9 => Symbology::DatabarStacked,
                10 => Symbology::DatabarStackedOmni,
                11 => Symbology::DatabarLimited,
                12 => Symbology::DatabarExpanded,
                _ => Symbology::DatabarOmni,
            }
        }
    }

    /// Encodes `^BR` GS1 DataBar / RSS (and composite CCA/CCB when `|` is present).
    pub fn encode_gs1_databar(cfg: &Gs1DataBarConfig, data: &str) -> ZplResult<EncodedBarcode> {
        let is_composite = data.contains('|');
        let sym = databar_symbology(cfg.symbology_type, is_composite);
        let payload = normalize_databar_payload(data, sym);
        let opts = Options::default();
        let encoded = sym
            .encode(&payload, &opts)
            .map_err(|e| map_bwipp_err("GS1 DataBar", e))?;
        Ok(EncodedBarcode {
            geometry: encoded_to_geometry(encoded, 1.0)?,
            hri: None,
        })
    }

    /// Encodes `^BF` MicroPDF417 into a packed [`BitGrid`].
    pub fn encode_micropdf417(mode: u32, data: &str) -> ZplResult<EncodedBarcode> {
        let opts = match mode {
            0 => Options::default(),
            1..=33 => {
                let idx = (mode - 1) as usize;
                Options::default().with("version", MICROPDF417_VERSIONS[idx])
            }
            34 => Options::default().with("version", MICROPDF417_VERSIONS[33]),
            _ => Options::default(),
        };
        let encoded = Symbology::MicroPdf417
            .encode(data, &opts)
            .map_err(|e| map_bwipp_err("MicroPDF417", e))?;
        Ok(EncodedBarcode {
            geometry: encoded_to_geometry(encoded, 1.0)?,
            hri: None,
        })
    }

    /// Encodes `^BB` CODABLOCK-F into [`BarcodeGeometry::StackedRows`].
    pub fn encode_codablock(cfg: &CodablockConfig, data: &str) -> ZplResult<EncodedBarcode> {
        let mut opts = Options::default();
        if let Some(cols) = cfg.columns {
            let clamped = cols.clamp(4, 62);
            opts = opts.with("columns", clamped.to_string());
        }
        let encoded = Symbology::CodablockF
            .encode(data, &opts)
            .map_err(|e| map_bwipp_err("Codablock-F", e))?;
        let row_h = (cfg.row_height as f32 / cfg.module_width.max(1) as f32).max(1.0);
        Ok(EncodedBarcode {
            geometry: encoded_to_geometry(encoded, row_h)?,
            hri: None,
        })
    }

    /// Encodes `^B4` Code 49 into a packed [`BitGrid`].
    pub fn encode_code49(cfg: &Code49Config, data: &str) -> ZplResult<EncodedBarcode> {
        let encoded = Symbology::Code49
            .encode(data, &Options::default())
            .map_err(|e| map_bwipp_err("Code 49", e))?;
        let hri = HriSpec::from_config(
            data.to_string(),
            cfg.interpretation_line,
            'N',
            cfg.orientation,
        );
        Ok(EncodedBarcode {
            geometry: encoded_to_geometry(encoded, 1.0)?,
            hri,
        })
    }

    /// Composes `^BT` TLC39: Code 39 linear bar row + `bwipp` MicroPDF417 stacked rows
    /// separated by a 2-dot gap.
    pub fn encode_tlc39(cfg: &Tlc39Config, data: &str) -> ZplResult<EncodedBarcode> {
        let (c39_part, mpdf_part) = match data.split_once(',') {
            Some((a, b)) => (a.trim(), b.trim()),
            None => (data.trim(), ""),
        };
        if c39_part.is_empty() {
            return Err(ZplError::BackendError(
                "TLC39 (^BT) requires a non-empty Code 39 portion".into(),
            ));
        }

        let unit = cfg.mpdf_width.max(1) as f32;
        let c39_scale = cfg.c39_width.max(1) as f32 / unit;
        let c39_h = (cfg.c39_height.max(1) as f32 / unit).max(1.0);
        let (raw_bars, raw_total) = encode_code39_bars(c39_part, cfg.c39_ratio)?;
        let c39_bars: Vec<LinearBar> = raw_bars
            .into_iter()
            .map(|b| LinearBar {
                x: b.x * c39_scale,
                width: b.width * c39_scale,
                kind: BarKind::Normal,
            })
            .collect();

        let mut rows = Vec::new();
        rows.push(StackedRow {
            y_modules: 0.0,
            height_modules: c39_h,
            bars: c39_bars,
            total_modules: raw_total * c39_scale,
        });

        if !mpdf_part.is_empty() {
            let encoded = Symbology::MicroPdf417
                .encode(mpdf_part, &Options::default())
                .map_err(|e| map_bwipp_err("TLC39 MicroPDF417", e))?;
            if let Encoded::Matrix(m) = encoded {
                let sep_modules = (2.0 / unit).max(1.0);
                let row_h = (cfg.mpdf_row_height.max(1) as f32 / unit).max(1.0);
                let mut y = c39_h + sep_modules;
                let w = m.width();
                for r in 0..m.height() {
                    let mut bars = Vec::new();
                    let mut x = 0usize;
                    while x < w {
                        if m.get(x, r) {
                            let start = x;
                            while x < w && m.get(x, r) {
                                x += 1;
                            }
                            bars.push(LinearBar {
                                x: start as f32,
                                width: (x - start) as f32,
                                kind: BarKind::Normal,
                            });
                        } else {
                            x += 1;
                        }
                    }
                    rows.push(StackedRow {
                        y_modules: y,
                        height_modules: row_h,
                        bars,
                        total_modules: w as f32,
                    });
                    y += row_h;
                }
            }
        }

        Ok(EncodedBarcode {
            geometry: BarcodeGeometry::StackedRows { rows },
            hri: None,
        })
    }
}

#[cfg(not(feature = "extended-barcodes"))]
fn disabled_err(name: &str) -> ZplError {
    ZplError::BackendError(format!(
        "Enable `extended-barcodes` feature to encode {name}"
    ))
}

/// Encodes a `^BD` UPS MaxiCode hexagonal barcode.
pub fn encode_maxicode(cfg: &MaxiCodeConfig, data: &str) -> ZplResult<EncodedBarcode> {
    #[cfg(feature = "extended-barcodes")]
    {
        imp::encode_maxicode(cfg, data)
    }
    #[cfg(not(feature = "extended-barcodes"))]
    {
        let _ = (cfg, data);
        Err(disabled_err("MaxiCode (^BD)"))
    }
}

/// Encodes a `^BR` GS1 DataBar / RSS barcode (and composite CCA/CCB variants).
pub fn encode_gs1_databar(cfg: &Gs1DataBarConfig, data: &str) -> ZplResult<EncodedBarcode> {
    #[cfg(feature = "extended-barcodes")]
    {
        imp::encode_gs1_databar(cfg, data)
    }
    #[cfg(not(feature = "extended-barcodes"))]
    {
        let _ = (cfg, data);
        Err(disabled_err("GS1 DataBar (^BR)"))
    }
}

/// Encodes a `^BF` MicroPDF417 barcode.
pub fn encode_micropdf417(mode: u32, data: &str) -> ZplResult<EncodedBarcode> {
    #[cfg(feature = "extended-barcodes")]
    {
        imp::encode_micropdf417(mode, data)
    }
    #[cfg(not(feature = "extended-barcodes"))]
    {
        let _ = (mode, data);
        Err(disabled_err("MicroPDF417 (^BF)"))
    }
}

/// Encodes a `^BB` CODABLOCK-F stacked barcode.
pub fn encode_codablock(cfg: &CodablockConfig, data: &str) -> ZplResult<EncodedBarcode> {
    #[cfg(feature = "extended-barcodes")]
    {
        imp::encode_codablock(cfg, data)
    }
    #[cfg(not(feature = "extended-barcodes"))]
    {
        let _ = (cfg, data);
        Err(disabled_err("Codablock (^BB)"))
    }
}

/// Encodes a `^B4` Code 49 stacked barcode.
pub fn encode_code49(cfg: &Code49Config, data: &str) -> ZplResult<EncodedBarcode> {
    #[cfg(feature = "extended-barcodes")]
    {
        imp::encode_code49(cfg, data)
    }
    #[cfg(not(feature = "extended-barcodes"))]
    {
        let _ = (cfg, data);
        Err(disabled_err("Code 49 (^B4)"))
    }
}

/// Encodes a `^BT` TLC39 composite barcode (Code 39 + MicroPDF417).
pub fn encode_tlc39(cfg: &Tlc39Config, data: &str) -> ZplResult<EncodedBarcode> {
    #[cfg(feature = "extended-barcodes")]
    {
        imp::encode_tlc39(cfg, data)
    }
    #[cfg(not(feature = "extended-barcodes"))]
    {
        let _ = (cfg, data);
        Err(disabled_err("TLC39 (^BT)"))
    }
}

#[cfg(all(feature = "extended-barcodes", any(feature = "png", feature = "pdf")))]
pub(crate) fn encode_qrcode_auto_mask(ec_level: &str, payload: &str) -> Option<super::BitGrid> {
    imp::encode_qrcode_auto_mask(ec_level, payload)
}

#[cfg(all(feature = "extended-barcodes", any(feature = "png", feature = "pdf")))]
pub(crate) fn encode_pdf417_iso(
    ec_level: u8,
    columns: Option<u32>,
    truncate: bool,
    data: &str,
) -> Option<super::BitGrid> {
    imp::encode_pdf417_iso(ec_level, columns, truncate, data)
}

#[cfg(all(test, feature = "extended-barcodes"))]
mod tests {
    use super::*;
    use crate::forge::barcodes::{BarcodeGeometry, HexGrid};

    #[test]
    fn maxicode_produces_30x33_hexgrid_with_bullseye() {
        let enc = encode_maxicode(
            &MaxiCodeConfig {
                mode: 4,
                symbol_number: 1,
                total_symbols: 1,
            },
            "ZPL FORGE MAXICODE",
        )
        .unwrap();
        let BarcodeGeometry::HexGrid(hex) = enc.geometry else {
            panic!("expected HexGrid");
        };
        assert_eq!(hex.cols, 30);
        assert_eq!(hex.rows, 33);
        assert!(hex.bullseye);
        assert!(HexGrid::row_is_offset(1));
        assert!(!HexGrid::row_is_offset(0));
    }

    #[test]
    fn maxicode_mode2_structured_carrier() {
        let data = "[)>\x1e01\x1d96152382802\x1d840\x1d001\x1d1Z12345675\x1dUPSN";
        let enc = encode_maxicode(
            &MaxiCodeConfig {
                mode: 2,
                symbol_number: 1,
                total_symbols: 1,
            },
            data,
        )
        .unwrap();
        assert!(matches!(enc.geometry, BarcodeGeometry::HexGrid(_)));
    }

    #[test]
    fn gs1_databar_variants_and_not_code128() {
        // Omni (type 1) accepts raw 14 digits or (01)-prefixed
        let omni = encode_gs1_databar(
            &Gs1DataBarConfig {
                orientation: 'N',
                symbology_type: 1,
                magnification: 2,
                separator_height: 1,
                height: 50,
                segment_width: 0,
            },
            "00012345678905",
        )
        .unwrap();
        let BarcodeGeometry::Linear { total_modules, .. } = omni.geometry else {
            panic!("expected Linear for DataBar Omni");
        };
        // bwipp-rs GS1 DataBar Omni returns 95 modules (trailing 1-module space omitted).
        assert_eq!(total_modules as u32, 95);

        // Stacked (type 3) -> BitGrid
        let stacked = encode_gs1_databar(
            &Gs1DataBarConfig {
                orientation: 'N',
                symbology_type: 3,
                magnification: 2,
                separator_height: 1,
                height: 50,
                segment_width: 0,
            },
            "(01)00012345678905",
        )
        .unwrap();
        assert!(matches!(stacked.geometry, BarcodeGeometry::BitGrid(_)));

        // Limited (type 5) -> Linear
        let limited = encode_gs1_databar(
            &Gs1DataBarConfig {
                orientation: 'N',
                symbology_type: 5,
                magnification: 2,
                separator_height: 1,
                height: 50,
                segment_width: 0,
            },
            "(01)00012345678905",
        )
        .unwrap();
        assert!(matches!(limited.geometry, BarcodeGeometry::Linear { .. }));
    }

    #[test]
    fn micropdf417_modes() {
        let auto = encode_micropdf417(0, "HELLO").unwrap();
        let m2 = encode_micropdf417(2, "HELLO").unwrap();
        assert!(matches!(auto.geometry, BarcodeGeometry::BitGrid(_)));
        assert!(matches!(m2.geometry, BarcodeGeometry::BitGrid(_)));
    }

    #[test]
    fn codablock_columns_control_row_count() {
        let narrow = encode_codablock(
            &CodablockConfig {
                orientation: 'N',
                row_height: 10,
                module_width: 2,
                security: 'N',
                columns: Some(6),
                rows: None,
                mode: 'F',
            },
            "ABCDEFGHIJKLMNOPQRSTUVWXYZ",
        )
        .unwrap();
        let wide = encode_codablock(
            &CodablockConfig {
                orientation: 'N',
                row_height: 10,
                module_width: 2,
                security: 'N',
                columns: Some(20),
                rows: None,
                mode: 'F',
            },
            "ABCDEFGHIJKLMNOPQRSTUVWXYZ",
        )
        .unwrap();
        let (BarcodeGeometry::StackedRows { rows: rn }, BarcodeGeometry::StackedRows { rows: rw }) =
            (narrow.geometry, wide.geometry)
        else {
            panic!("expected StackedRows");
        };
        assert!(rn.len() > rw.len());
    }

    #[test]
    fn code49_encodes_bitgrid() {
        let enc = encode_code49(
            &Code49Config {
                orientation: 'N',
                row_height: 10,
                module_width: 2,
                interpretation_line: 'N',
                mode: 'A',
            },
            "CODE 49 TEST",
        )
        .unwrap();
        let BarcodeGeometry::BitGrid(g) = enc.geometry else {
            panic!("expected BitGrid");
        };
        assert!(g.width > 0 && g.height > 0);
    }

    #[test]
    fn tlc39_composes_code39_and_micropdf417() {
        let enc = encode_tlc39(
            &Tlc39Config {
                orientation: 'N',
                c39_width: 2,
                c39_ratio: 2.0,
                c39_height: 40,
                mpdf_width: 2,
                mpdf_row_height: 4,
            },
            "123456,0123456789ABCDEF",
        )
        .unwrap();
        let BarcodeGeometry::StackedRows { rows } = enc.geometry else {
            panic!("expected StackedRows");
        };
        // First row is Code 39, followed by multiple MicroPDF417 rows.
        assert!(rows.len() > 2);
        assert!(rows[1].y_modules > rows[0].height_modules);
    }
}
