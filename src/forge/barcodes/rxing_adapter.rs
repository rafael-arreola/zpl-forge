//! `rxing` 0.9 adapter for 1D and 2D ZPL II symbologies.
//!
//! Covers:
//! - `^BK` ANSI Codabar (custom start/stop chars + optional Mod-16 check digit)
//! - `^B2` Interleaved 2 of 5 (optional Mod-10 check digit + odd-length leading `'0'`)
//! - `^B3` Code 39 (optional Mod-43 check digit in bars & HRI + `^BY` ratio)
//! - `^BA` Code 93
//! - `^BE` EAN-13, `^B8` EAN-8, `^BU` UPC-A, `^B9` UPC-E (check digit calc,
//!   10-digit UPC-A → UPC-E compression, extended guard bars, `HriSplit`)
//! - `^BQ` QR Code (`QrMaskPattern`, ZPL `^FD` mode prefixes & switches)
//! - `^B7` PDF417 (auto compaction, `columns`/`rows`, `truncate`, 4× descale)
//! - `^BX` Data Matrix (`aspect_ratio`, `columns`/`rows`, escape-char translation)
//! - `^B0` / `^BO` Aztec Code (`ecc_percent` → EC% or compact/full layer count)

use rxing::common::BitMatrix;
use rxing::datamatrix::encoder::SymbolShapeHint;
use rxing::pdf417::encoder::Dimensions as Pdf417Dimensions;
use rxing::{BarcodeFormat, Dimension, EncodeHints, MultiFormatWriter, Writer};

use crate::engine::{AztecConfig, Barcode1DConfig, Barcode1DKind, DataMatrixConfig, Pdf417Config};
use crate::{ZplError, ZplResult};

use super::native_1d::{code39_mod43_check, gs1_mod10};
use super::{
    BarKind, BarcodeGeometry, BitGrid, EncodedBarcode, HriSpec, HriSplit, LinearBar,
    build_ean_upc_linear, runs_to_linear_bars,
};

const PDF417_ROW_SCALE: u32 = 4;

fn rxing_encode(format: BarcodeFormat, data: &str, mut hints: EncodeHints) -> ZplResult<BitMatrix> {
    if hints.Margin.is_none() {
        hints.Margin = Some("0".to_string());
    }
    MultiFormatWriter
        .encode_with_hints(data, &format, 0, 0, &hints)
        .map_err(|e| ZplError::BackendError(format!("Barcode encoding error ({format:?}): {e}")))
}

fn bitmatrix_to_row_bools(matrix: &BitMatrix) -> Vec<bool> {
    let w = matrix.getWidth() as usize;
    let mut out = Vec::with_capacity(w);
    for x in 0..w {
        out.push(matrix.get(x as u32, 0));
    }
    out
}

fn bitmatrix_to_grid(matrix: &BitMatrix, row_step: u32) -> BitGrid {
    let w = matrix.getWidth() as usize;
    let raw_h = matrix.getHeight();
    let step = row_step.max(1);
    let h = (raw_h / step).max(1) as usize;
    let mut grid = BitGrid::new(w, h);
    for r in 0..h {
        let src_y = ((r as u32) * step).min(raw_h.saturating_sub(1));
        for x in 0..w {
            if matrix.get(x as u32, src_y) {
                grid.set(x, r, true);
            }
        }
    }
    grid
}

/// Converts row 0 of a two-width 1D matrix (`Code 39`, `ITF`, `Codabar`) into
/// [`LinearBar`] elements with wide elements scaled to `ratio`.
fn matrix_to_two_width_linear(matrix: &BitMatrix, ratio: f32) -> BarcodeGeometry {
    let w = matrix.getWidth();
    if w == 0 {
        return BarcodeGeometry::Linear {
            bars: Vec::new(),
            total_modules: 0.0,
            guard_extend: false,
        };
    }
    let r = ratio.clamp(2.0, 3.0);
    let mut runs = Vec::new();
    let mut run_start = 0u32;
    let mut current = matrix.get(0, 0);
    // Ensure runs start with a bar polarity.
    if !current {
        runs.push(0.0);
    }
    for x in 1..=w {
        let val = if x < w { matrix.get(x, 0) } else { !current };
        if val != current {
            let modules = x - run_start;
            runs.push(if modules > 1 { r } else { 1.0 });
            current = val;
            run_start = x;
        }
    }
    let (bars, total_modules) = runs_to_linear_bars(&runs);
    BarcodeGeometry::Linear {
        bars,
        total_modules,
        guard_extend: false,
    }
}

fn matrix_to_linear(matrix: &BitMatrix) -> BarcodeGeometry {
    let bools = bitmatrix_to_row_bools(matrix);
    let (mut bars, total_modules) = (Vec::new(), bools.len() as f32);
    let mut i = 0;
    while i < bools.len() {
        if bools[i] {
            let start = i;
            while i < bools.len() && bools[i] {
                i += 1;
            }
            bars.push(LinearBar {
                x: start as f32,
                width: (i - start) as f32,
                kind: BarKind::Normal,
            });
        } else {
            i += 1;
        }
    }
    BarcodeGeometry::Linear {
        bars,
        total_modules,
        guard_extend: false,
    }
}

// ---------------------------------------------------------------------------
// Codabar (^BK) Mod-16 check digit helper
// ---------------------------------------------------------------------------

fn codabar_value(c: char) -> Option<u32> {
    match c.to_ascii_uppercase() {
        '0'..='9' => Some(c as u32 - '0' as u32),
        '-' => Some(10),
        '$' => Some(11),
        ':' => Some(12),
        '/' => Some(13),
        '.' => Some(14),
        '+' => Some(15),
        'A' | 'T' => Some(16),
        'B' | 'N' => Some(17),
        'C' | '*' => Some(18),
        'D' | 'E' => Some(19),
        _ => None,
    }
}

const CODABAR_CHECK_CHARS: [char; 16] = [
    '0', '1', '2', '3', '4', '5', '6', '7', '8', '9', '-', '$', ':', '/', '.', '+',
];

fn codabar_mod16_check(start: char, data: &str, stop: char) -> ZplResult<char> {
    let mut sum = codabar_value(start).unwrap_or(16) + codabar_value(stop).unwrap_or(17);
    for c in data.chars() {
        let v = codabar_value(c).ok_or_else(|| {
            ZplError::BackendError(format!("Codabar does not support character {c:?}"))
        })?;
        sum += v;
    }
    Ok(CODABAR_CHECK_CHARS[((16 - (sum % 16)) % 16) as usize])
}

fn is_codabar_guard(c: char) -> bool {
    matches!(
        c.to_ascii_uppercase(),
        'A' | 'B' | 'C' | 'D' | 'T' | 'N' | '*' | 'E'
    )
}

fn is_alt_codabar_guard(c: char) -> bool {
    matches!(c.to_ascii_uppercase(), 'T' | 'N' | '*' | 'E')
}

/// Normalizes Codabar start/stop guards so `rxing` accepts them.
fn normalize_codabar_guards(start: char, stop: char) -> (char, char) {
    let s = start.to_ascii_uppercase();
    let e = stop.to_ascii_uppercase();
    let s = if is_codabar_guard(s) { s } else { 'A' };
    let e = if is_codabar_guard(e) { e } else { 'B' };
    if is_alt_codabar_guard(s) != is_alt_codabar_guard(e) {
        let mapped_e = match e {
            'T' => 'A',
            'N' => 'B',
            '*' => 'C',
            'E' => 'D',
            'A' => 'T',
            'B' => 'N',
            'C' => '*',
            'D' => 'E',
            other => other,
        };
        (s, mapped_e)
    } else {
        (s, e)
    }
}

// ---------------------------------------------------------------------------
// UPC-A <-> UPC-E helpers (^B9)
// ---------------------------------------------------------------------------

/// Compresses a 10-digit (no NS/check) or 11/12-digit UPC-A string to a 7-digit
/// UPC-E string (number system `'0'`/`'1'` + 6 compressed digits).
pub(crate) fn compress_upca_to_upce(digits: &str) -> ZplResult<String> {
    let upca = match digits.len() {
        10 => format!("0{digits}"),
        11 => digits.to_string(),
        12 => digits[..11].to_string(),
        _ => {
            return Err(ZplError::BackendError(format!(
                "Cannot compress {}-digit value to UPC-E",
                digits.len()
            )));
        }
    };
    let b = upca.as_bytes();
    let ns = b[0] as char;
    if ns != '0' && ns != '1' {
        return Err(ZplError::BackendError(
            "UPC-E number system must be 0 or 1".into(),
        ));
    }
    let mfr = &b[1..6];
    let prod = &b[6..11];
    let body = if mfr[2..5] == *b"000" || mfr[2..5] == *b"100" || mfr[2..5] == *b"200" {
        if prod[0..2] != *b"00" {
            return Err(ZplError::BackendError(
                "UPC-A value is not compressible to UPC-E".into(),
            ));
        }
        format!(
            "{}{}{}{}{}{}",
            mfr[0] as char,
            mfr[1] as char,
            prod[2] as char,
            prod[3] as char,
            prod[4] as char,
            mfr[2] as char
        )
    } else if mfr[3..5] == *b"00" {
        if prod[0..3] != *b"000" {
            return Err(ZplError::BackendError(
                "UPC-A value is not compressible to UPC-E".into(),
            ));
        }
        format!(
            "{}{}{}{}{}3",
            mfr[0] as char, mfr[1] as char, mfr[2] as char, prod[3] as char, prod[4] as char
        )
    } else if mfr[4] == b'0' {
        if prod[0..4] != *b"0000" {
            return Err(ZplError::BackendError(
                "UPC-A value is not compressible to UPC-E".into(),
            ));
        }
        format!(
            "{}{}{}{}{}4",
            mfr[0] as char, mfr[1] as char, mfr[2] as char, mfr[3] as char, prod[4] as char
        )
    } else if prod[0..4] == *b"0000" && (b'5'..=b'9').contains(&prod[4]) {
        format!(
            "{}{}{}{}{}{}",
            mfr[0] as char,
            mfr[1] as char,
            mfr[2] as char,
            mfr[3] as char,
            mfr[4] as char,
            prod[4] as char
        )
    } else {
        return Err(ZplError::BackendError(
            "UPC-A value is not compressible to UPC-E".into(),
        ));
    };
    Ok(format!("{ns}{body}"))
}

fn expand_upce7_to_upca11(upce7: &str) -> ZplResult<String> {
    let b = upce7.as_bytes();
    if b.len() < 7 {
        return Err(ZplError::BackendError(
            "UPC-E must be at least 7 digits".into(),
        ));
    }
    let ns = b[0] as char;
    let (d0, d1, d2, d3, d4, last) = (
        b[1] as char,
        b[2] as char,
        b[3] as char,
        b[4] as char,
        b[5] as char,
        b[6] as char,
    );
    Ok(match last {
        '0' | '1' | '2' => format!("{ns}{d0}{d1}{last}0000{d2}{d3}{d4}"),
        '3' => format!("{ns}{d0}{d1}{d2}00000{d3}{d4}"),
        '4' => format!("{ns}{d0}{d1}{d2}{d3}00000{d4}"),
        _ => format!("{ns}{d0}{d1}{d2}{d3}{d4}0000{last}"),
    })
}

fn digit_vec(s: &str) -> Vec<u8> {
    s.bytes().map(|b| b - b'0').collect()
}

fn only_digits(s: &str) -> String {
    s.chars().filter(char::is_ascii_digit).collect()
}

// ---------------------------------------------------------------------------
// Generic 1D dispatcher (^BK, ^B2, ^BA, ^BE, ^B8, ^BU, ^B9)
// ---------------------------------------------------------------------------

/// Encodes `rxing`-backed 1D barcodes (`^BK`, `^B2`, `^BA`, `^BE`, `^B8`, `^BU`, `^B9`).
pub fn encode_barcode_1d(cfg: &Barcode1DConfig, data: &str) -> ZplResult<EncodedBarcode> {
    match cfg.kind {
        Barcode1DKind::Codabar => {
            let (mut start, mut stop) = normalize_codabar_guards(cfg.start_char, cfg.stop_char);
            let mut inner = data.to_string();
            // Strip explicit caller guards if already wrapped so we don't double-wrap.
            let chars: Vec<char> = inner.chars().collect();
            if chars.len() >= 2
                && is_codabar_guard(chars[0])
                && is_codabar_guard(chars[chars.len() - 1])
            {
                start = chars[0].to_ascii_uppercase();
                stop = chars[chars.len() - 1].to_ascii_uppercase();
                inner = chars[1..chars.len() - 1].iter().collect();
            }
            if cfg.check_digit.eq_ignore_ascii_case(&'Y') {
                let check = codabar_mod16_check(start, &inner, stop)?;
                inner.push(check);
            }
            let wrapped = format!("{start}{inner}{stop}");
            let matrix = rxing_encode(BarcodeFormat::CODABAR, &wrapped, EncodeHints::default())?;
            let geometry = matrix_to_two_width_linear(&matrix, cfg.ratio);
            let hri = HriSpec::from_config(
                inner,
                cfg.interpretation_line,
                cfg.interpretation_line_above,
                cfg.orientation,
            );
            Ok(EncodedBarcode { geometry, hri })
        }
        Barcode1DKind::Interleaved2of5 => {
            let mut digits = only_digits(data);
            if digits.is_empty() {
                return Err(ZplError::BackendError(
                    "ITF (^B2) payload must contain digits".into(),
                ));
            }
            if cfg.check_digit.eq_ignore_ascii_case(&'Y') {
                let check = gs1_mod10(&digit_vec(&digits));
                digits.push((b'0' + check) as char);
            }
            if digits.len() % 2 == 1 {
                digits.insert(0, '0');
            }
            let matrix = rxing_encode(BarcodeFormat::ITF, &digits, EncodeHints::default())?;
            let geometry = matrix_to_two_width_linear(&matrix, cfg.ratio);
            let hri = HriSpec::from_config(
                digits,
                cfg.interpretation_line,
                cfg.interpretation_line_above,
                cfg.orientation,
            );
            Ok(EncodedBarcode { geometry, hri })
        }
        Barcode1DKind::Code93 => {
            let matrix = rxing_encode(BarcodeFormat::CODE_93, data, EncodeHints::default())?;
            let geometry = matrix_to_linear(&matrix);
            let hri = HriSpec::from_config(
                data.to_string(),
                cfg.interpretation_line,
                cfg.interpretation_line_above,
                cfg.orientation,
            );
            Ok(EncodedBarcode { geometry, hri })
        }
        Barcode1DKind::Ean13 => {
            let mut digits = only_digits(data);
            if digits.len() == 12 {
                let check = gs1_mod10(&digit_vec(&digits));
                digits.push((b'0' + check) as char);
            }
            let matrix = rxing_encode(BarcodeFormat::EAN_13, &digits, EncodeHints::default())?;
            let bools = bitmatrix_to_row_bools(&matrix);
            let geometry = build_ean_upc_linear(&bools, &[(0, 3), (45, 50), (92, 95)]);
            let split = (digits.len() == 13).then(|| HriSplit {
                left_guard: Some(digits[0..1].to_string()),
                left_group: digits[1..7].to_string(),
                right_group: digits[7..13].to_string(),
                right_guard: None,
                left_guard_x_mod: -6.5,
                left_group_range: (3.0, 45.0),
                right_group_range: Some((50.0, 92.0)),
                right_guard_x_mod: None,
                guard_ext_modules: 6.0,
            });
            let hri = cfg
                .interpretation_line
                .eq_ignore_ascii_case(&'Y')
                .then(|| HriSpec {
                    text: digits,
                    split_segments: split,
                    above: cfg.interpretation_line_above.eq_ignore_ascii_case(&'Y'),
                    orientation: cfg.orientation,
                });
            Ok(EncodedBarcode { geometry, hri })
        }
        Barcode1DKind::Ean8 => {
            let mut digits = only_digits(data);
            if digits.len() == 7 {
                let check = gs1_mod10(&digit_vec(&digits));
                digits.push((b'0' + check) as char);
            }
            let matrix = rxing_encode(BarcodeFormat::EAN_8, &digits, EncodeHints::default())?;
            let bools = bitmatrix_to_row_bools(&matrix);
            let geometry = build_ean_upc_linear(&bools, &[(0, 3), (31, 36), (64, 67)]);
            let split = (digits.len() == 8).then(|| HriSplit {
                left_guard: None,
                left_group: digits[0..4].to_string(),
                right_group: digits[4..8].to_string(),
                right_guard: None,
                left_guard_x_mod: 0.0,
                left_group_range: (3.0, 31.0),
                right_group_range: Some((36.0, 64.0)),
                right_guard_x_mod: None,
                guard_ext_modules: 6.0,
            });
            let hri = cfg
                .interpretation_line
                .eq_ignore_ascii_case(&'Y')
                .then(|| HriSpec {
                    text: digits,
                    split_segments: split,
                    above: cfg.interpretation_line_above.eq_ignore_ascii_case(&'Y'),
                    orientation: cfg.orientation,
                });
            Ok(EncodedBarcode { geometry, hri })
        }
        Barcode1DKind::UpcA => {
            let mut digits = only_digits(data);
            if digits.len() == 11 {
                let check = gs1_mod10(&digit_vec(&digits));
                digits.push((b'0' + check) as char);
            }
            let matrix = rxing_encode(BarcodeFormat::UPC_A, &digits, EncodeHints::default())?;
            let bools = bitmatrix_to_row_bools(&matrix);
            let geometry = build_ean_upc_linear(&bools, &[(0, 10), (45, 50), (85, 95)]);
            let show_check = !cfg.print_check_digit.eq_ignore_ascii_case(&'N');
            let hri = cfg.interpretation_line.eq_ignore_ascii_case(&'Y').then(|| {
                let text = if show_check || digits.len() < 12 {
                    digits.clone()
                } else {
                    digits[..11].to_string()
                };
                let split = (digits.len() == 12).then(|| HriSplit {
                    left_guard: Some(digits[0..1].to_string()),
                    left_group: digits[1..6].to_string(),
                    right_group: digits[6..11].to_string(),
                    right_guard: show_check.then(|| digits[11..12].to_string()),
                    left_guard_x_mod: -6.5,
                    left_group_range: (10.0, 45.0),
                    right_group_range: Some((50.0, 85.0)),
                    right_guard_x_mod: show_check.then_some(97.5),
                    guard_ext_modules: 6.0,
                });
                HriSpec {
                    text,
                    split_segments: split,
                    above: cfg.interpretation_line_above.eq_ignore_ascii_case(&'Y'),
                    orientation: cfg.orientation,
                }
            });
            Ok(EncodedBarcode { geometry, hri })
        }
        Barcode1DKind::UpcE => {
            let raw = only_digits(data);
            let upce7 = match raw.len() {
                6 => format!("0{raw}"),
                7 => raw.clone(),
                8 => raw[..7].to_string(),
                10..=12 => compress_upca_to_upce(&raw)?,
                _ => raw.clone(),
            };
            let upce_input = if raw.len() == 8 {
                raw.clone()
            } else {
                upce7.clone()
            };
            let matrix = rxing_encode(BarcodeFormat::UPC_E, &upce_input, EncodeHints::default())?;
            let bools = bitmatrix_to_row_bools(&matrix);
            let geometry = build_ean_upc_linear(&bools, &[(0, 3), (45, 51)]);

            let full8 = if raw.len() == 8 {
                raw
            } else {
                let expanded = expand_upce7_to_upca11(&upce7)?;
                let check = gs1_mod10(&digit_vec(&expanded));
                format!("{upce7}{check}")
            };
            let show_check = !cfg.print_check_digit.eq_ignore_ascii_case(&'N');
            let hri = cfg.interpretation_line.eq_ignore_ascii_case(&'Y').then(|| {
                let text = if show_check {
                    full8.clone()
                } else {
                    full8[..7].to_string()
                };
                let split = (full8.len() == 8).then(|| HriSplit {
                    left_guard: Some(full8[0..1].to_string()),
                    left_group: full8[1..7].to_string(),
                    right_group: String::new(),
                    right_guard: show_check.then(|| full8[7..8].to_string()),
                    left_guard_x_mod: -6.5,
                    left_group_range: (3.0, 45.0),
                    right_group_range: None,
                    right_guard_x_mod: show_check.then_some(53.5),
                    guard_ext_modules: 6.0,
                });
                HriSpec {
                    text,
                    split_segments: split,
                    above: cfg.interpretation_line_above.eq_ignore_ascii_case(&'Y'),
                    orientation: cfg.orientation,
                }
            });
            Ok(EncodedBarcode { geometry, hri })
        }
        other => Err(ZplError::BackendError(format!(
            "Symbology {other:?} is not handled by rxing_adapter"
        ))),
    }
}

/// Encodes a `^B3` Code 39 barcode with optional Mod-43 check digit in both bars and HRI.
pub fn encode_code39(
    orientation: char,
    check_digit: char,
    ratio: f32,
    interpretation_line: char,
    interpretation_line_above: char,
    data: &str,
) -> ZplResult<EncodedBarcode> {
    let mut payload = data.trim_matches('*').to_ascii_uppercase();
    if check_digit.eq_ignore_ascii_case(&'Y') {
        let check = code39_mod43_check(&payload)?;
        payload.push(check);
    }
    let matrix = rxing_encode(BarcodeFormat::CODE_39, &payload, EncodeHints::default())?;
    let geometry = matrix_to_two_width_linear(&matrix, ratio);
    let hri = HriSpec::from_config(
        payload,
        interpretation_line,
        interpretation_line_above,
        orientation,
    );
    Ok(EncodedBarcode { geometry, hri })
}

// ---------------------------------------------------------------------------
// 2D Symbologies: ^BQ QR Code, ^BX Data Matrix, ^B7 PDF417, ^B0/^BO Aztec
// ---------------------------------------------------------------------------

/// Parses a ZPL `^BQ` `^FD` payload, extracting the error-correction level
/// and stripping mode/switch prefixes (`QA,`, `MM,`, `>N`/`>A`/`>Bxxxx`/`>K`, `D...`).
pub(crate) fn parse_qr_field_data(data: &str, default_ec: char) -> (char, String) {
    let bytes = data.as_bytes();
    let (ec, mut rest) = if bytes.len() >= 3
        && matches!(bytes[0], b'H' | b'Q' | b'M' | b'L')
        && matches!(bytes[1], b'A' | b'M')
        && bytes[2] == b','
    {
        (bytes[0] as char, &data[3..])
    } else if bytes.len() >= 2 && matches!(bytes[0], b'H' | b'Q' | b'M' | b'L') && bytes[1] == b','
    {
        (bytes[0] as char, &data[2..])
    } else {
        (default_ec, data)
    };

    // Strip optional structured-append prefix `D<seq><total><parity>,`.
    if let Some(after_d) = rest.strip_prefix('D')
        && let Some(comma) = after_d.find(',')
        && (2..=8).contains(&comma)
        && after_d[..comma].bytes().all(|b| b.is_ascii_alphanumeric())
    {
        rest = &after_d[comma + 1..];
    }

    // Handle leading manual-mode single-segment switches (`N`, `A`, `Bxxxx`, `K`)
    // when manual mode was specified (`MM,` / `QM,` / `HM,` / `LM,`).
    let is_manual_prefix = bytes.len() >= 3 && bytes[1] == b'M' && bytes[2] == b',';
    if is_manual_prefix {
        rest = strip_qr_mode_prefix(rest);
    }

    // Strip inline `>N`, `>A`, `>Bxxxx`, `>K` segment switches into clean payload.
    let mut out = String::with_capacity(rest.len());
    let mut s = rest;
    while let Some(pos) = s.find('>') {
        out.push_str(&s[..pos]);
        let after = &s[pos + 1..];
        if let Some(tail) = after.strip_prefix('B') {
            // `>Bxxxx` carries a 4-digit byte count; skip switch + count.
            if tail.len() >= 4 && tail[..4].bytes().all(|b| b.is_ascii_digit()) {
                s = &tail[4..];
                continue;
            }
        } else if let Some(tail) = after
            .strip_prefix('N')
            .or_else(|| after.strip_prefix('A'))
            .or_else(|| after.strip_prefix('K'))
        {
            s = tail;
            continue;
        }
        out.push('>');
        s = after;
    }
    out.push_str(s);
    (ec, out)
}

fn strip_qr_mode_prefix(s: &str) -> &str {
    if let Some(tail) = s.strip_prefix('B')
        && tail.len() >= 4
        && tail[..4].bytes().all(|b| b.is_ascii_digit())
    {
        return &tail[4..];
    }
    if let Some(tail) = s
        .strip_prefix('N')
        .or_else(|| s.strip_prefix('A'))
        .or_else(|| s.strip_prefix('K'))
        && !tail.is_empty()
    {
        return tail;
    }
    s
}

/// Encodes a `^BQ` QR Code barcode into a packed [`BitGrid`].
pub fn encode_qrcode(
    ecc: char,
    _model: u32,
    _mag: u32,
    mask: Option<u32>,
    data: &str,
) -> ZplResult<EncodedBarcode> {
    let (ec_char, payload) = parse_qr_field_data(data, ecc);
    let ec_level = match ec_char.to_ascii_uppercase() {
        'L' => "L",
        'Q' => "Q",
        'H' => "H",
        _ => "M",
    };
    let explicit_mask = mask.filter(|&m| m <= 7);
    #[cfg(feature = "extended-barcodes")]
    if explicit_mask.is_none()
        && let Some(grid) = super::extended::encode_qrcode_auto_mask(ec_level, &payload)
    {
        return Ok(EncodedBarcode {
            geometry: BarcodeGeometry::BitGrid(grid),
            hri: None,
        });
    }
    let mut hints = EncodeHints {
        ErrorCorrection: Some(ec_level.to_string()),
        ..Default::default()
    };
    if let Some(m) = explicit_mask {
        hints.QrMaskPattern = Some(m.to_string());
    }
    let matrix = rxing_encode(BarcodeFormat::QR_CODE, &payload, hints)?;
    Ok(EncodedBarcode {
        geometry: BarcodeGeometry::BitGrid(bitmatrix_to_grid(&matrix, 1)),
        hri: None,
    })
}

/// Translates ZPL `^BX` Data Matrix escape sequences (`_1`/`~1` → GS1 FNC1,
/// `_dNNN`/`~dNNN` → decimal byte, doubled escape → literal escape char).
pub(crate) fn translate_datamatrix_escapes(data: &str, esc: char) -> (String, bool) {
    let mut out = String::with_capacity(data.len());
    let mut gs1 = false;
    let mut chars = data.chars().peekable();
    while let Some(c) = chars.next() {
        if c == esc {
            match chars.peek().copied() {
                Some('1') => {
                    chars.next();
                    // Leading FNC1 marks the symbol as GS1 DataMatrix; internal FNC1 is GS (0x1D).
                    if out.is_empty() {
                        gs1 = true;
                    } else {
                        out.push('\x1d');
                    }
                }
                Some('d') => {
                    chars.next();
                    let d1 = chars.next();
                    let d2 = chars.next();
                    let d3 = chars.next();
                    if let (Some(a), Some(b), Some(c3)) = (d1, d2, d3)
                        && a.is_ascii_digit()
                        && b.is_ascii_digit()
                        && c3.is_ascii_digit()
                    {
                        let code = u16::from(a as u8 - b'0') * 100
                            + u16::from(b as u8 - b'0') * 10
                            + u16::from(c3 as u8 - b'0');
                        if code <= 255 {
                            out.push(code as u8 as char);
                        } else {
                            out.push(esc);
                            out.push('d');
                            out.push(a);
                            out.push(b);
                            out.push(c3);
                        }
                    } else {
                        out.push(esc);
                        out.push('d');
                        if let Some(a) = d1 {
                            out.push(a);
                        }
                        if let Some(b) = d2 {
                            out.push(b);
                        }
                        if let Some(c3) = d3 {
                            out.push(c3);
                        }
                    }
                }
                Some(next) if next == esc => {
                    chars.next();
                    out.push(esc);
                }
                _ => out.push(c),
            }
        } else {
            out.push(c);
        }
    }
    (out, gs1)
}

/// Encodes a `^BX` Data Matrix (ECC 200) barcode into a packed [`BitGrid`].
#[allow(deprecated)]
pub fn encode_datamatrix(cfg: &DataMatrixConfig, data: &str) -> ZplResult<EncodedBarcode> {
    let esc = cfg.escape_char.unwrap_or('_');
    let (payload, gs1) = translate_datamatrix_escapes(data, esc);

    let explicit_rect =
        matches!((cfg.columns, cfg.rows), (Some(c), Some(r)) if c > 0 && r > 0 && c != r);
    let shape = match cfg.aspect_ratio {
        Some(1) => SymbolShapeHint::FORCE_SQUARE,
        Some(2) => SymbolShapeHint::FORCE_RECTANGLE,
        // ZPL II `^BX` defaults parameter `a` (aspect ratio) to 1 (square) unless
        // explicit rectangular `columns != rows` dimensions were specified.
        None if explicit_rect => SymbolShapeHint::FORCE_NONE,
        None => SymbolShapeHint::FORCE_SQUARE,
        _ => SymbolShapeHint::FORCE_NONE,
    };
    let mut hints = EncodeHints {
        DataMatrixShape: Some(shape),
        ..Default::default()
    };
    if gs1 {
        hints.DataMatrixCompact = Some(true);
        hints.Gs1Format = Some(true);
    }
    if let (Some(cols), Some(rows)) = (cfg.columns, cfg.rows)
        && cols > 0
        && rows > 0
    {
        let dim = Dimension::new(cols as usize, rows as usize);
        hints.MinSize = Some(dim);
        hints.MaxSize = Some(dim);
    }

    let matrix = rxing_encode(BarcodeFormat::DATA_MATRIX, &payload, hints)?;
    Ok(EncodedBarcode {
        geometry: BarcodeGeometry::BitGrid(bitmatrix_to_grid(&matrix, 1)),
        hri: None,
    })
}

/// Encodes a `^B7` PDF417 barcode into a descaled packed [`BitGrid`].
pub fn encode_pdf417(cfg: &Pdf417Config, data: &str) -> ZplResult<EncodedBarcode> {
    let explicit_cols = cfg.columns.filter(|c| (1..=30).contains(c));
    let explicit_rows = cfg.rows.filter(|r| (3..=90).contains(r));

    #[cfg(feature = "extended-barcodes")]
    if explicit_rows.is_none()
        && let Some(grid) = super::extended::encode_pdf417_iso(
            cfg.security_level.min(8) as u8,
            explicit_cols,
            cfg.truncate,
            data,
        )
    {
        return Ok(EncodedBarcode {
            geometry: BarcodeGeometry::BitGrid(grid),
            hri: None,
        });
    }

    let (min_r, max_r) = match explicit_rows {
        Some(r) => (r as usize, r as usize),
        None => (3, 90),
    };

    let make_hints = |min_c: usize, max_c: usize| {
        let mut hints = EncodeHints {
            ErrorCorrection: Some(cfg.security_level.min(8).to_string()),
            Pdf417Dimensions: Some(Pdf417Dimensions::new(min_c, max_c, min_r, max_r)),
            ..Default::default()
        };
        if cfg.truncate {
            hints.Pdf417Compact = Some("true".to_string());
        }
        // Auto compaction is `rxing`'s default (do NOT hardcode TEXT compaction).
        hints
    };

    let matrix = match (explicit_cols, explicit_rows) {
        (Some(c), _) => rxing_encode(
            BarcodeFormat::PDF_417,
            data,
            make_hints(c as usize, c as usize),
        )?,
        // Match Zebra/Labelary default: prefer 1 data column when neither columns nor rows
        // are specified, expanding to 2..=30 only if 1 column fails or exceeds 90 rows.
        (None, None) => rxing_encode(BarcodeFormat::PDF_417, data, make_hints(1, 1))
            .or_else(|_| rxing_encode(BarcodeFormat::PDF_417, data, make_hints(2, 30)))?,
        (None, Some(_)) => rxing_encode(BarcodeFormat::PDF_417, data, make_hints(1, 30))?,
    };
    Ok(EncodedBarcode {
        geometry: BarcodeGeometry::BitGrid(bitmatrix_to_grid(&matrix, PDF417_ROW_SCALE)),
        hri: None,
    })
}

/// Encodes a `^B0` / `^BO` Aztec Code barcode into a packed [`BitGrid`].
pub fn encode_aztec(cfg: &AztecConfig<'_>, data: &str) -> ZplResult<EncodedBarcode> {
    let mut hints = EncodeHints::default();
    match cfg.ecc_percent {
        0 => {} // default 23%
        1..=99 => hints.ErrorCorrection = Some(cfg.ecc_percent.to_string()),
        101..=104 => {
            hints.AztecLayers = Some(-(cfg.ecc_percent as i32 - 100));
            // Explicit layer count in ZPL fills remaining codewords with ECC rather than
            // rejecting data that falls below rxing's default 33% capacity check.
            hints.ErrorCorrection = Some("0".to_string());
        }
        201..=232 => {
            hints.AztecLayers = Some(cfg.ecc_percent as i32 - 200);
            hints.ErrorCorrection = Some("0".to_string());
        }
        _ => {}
    }

    let matrix = rxing_encode(BarcodeFormat::AZTEC, data, hints)?;
    Ok(EncodedBarcode {
        geometry: BarcodeGeometry::BitGrid(bitmatrix_to_grid(&matrix, 1)),
        hri: None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn b1d(kind: Barcode1DKind) -> Barcode1DConfig {
        Barcode1DConfig {
            kind,
            orientation: 'N',
            height: 80,
            module_width: 2,
            ratio: 3.0,
            check_digit: 'N',
            print_check_digit: 'Y',
            interpretation_line: 'Y',
            interpretation_line_above: 'N',
            start_char: 'A',
            stop_char: 'B',
        }
    }

    #[test]
    fn codabar_honors_start_stop_and_mod16_check() {
        let mut cfg = b1d(Barcode1DKind::Codabar);
        cfg.start_char = 'C';
        cfg.stop_char = 'D';
        cfg.check_digit = 'N';
        let plain = encode_barcode_1d(&cfg, "12345").unwrap();
        assert_eq!(plain.hri.as_ref().unwrap().text, "12345");

        cfg.check_digit = 'Y';
        let checked = encode_barcode_1d(&cfg, "12345").unwrap();
        assert_eq!(checked.hri.as_ref().unwrap().text.len(), 6);
    }

    #[test]
    fn itf_check_digit_and_odd_length_padding() {
        let mut cfg = b1d(Barcode1DKind::Interleaved2of5);
        cfg.check_digit = 'Y';
        // "1234" + check digit = 5 digits -> padded to 6 digits with leading '0'
        let enc = encode_barcode_1d(&cfg, "1234").unwrap();
        let hri = enc.hri.unwrap().text;
        assert_eq!(hri.len(), 6);
        assert!(hri.starts_with('0'));
    }

    #[test]
    fn code39_mod43_check_digit_in_hri() {
        let enc = encode_code39('N', 'Y', 3.0, 'Y', 'N', "CODE39").unwrap();
        let expected = code39_mod43_check("CODE39").unwrap();
        assert_eq!(enc.hri.unwrap().text, format!("CODE39{expected}"));
    }

    #[test]
    fn ean_upc_guard_bars_and_split_hri() {
        let ean13 = encode_barcode_1d(&b1d(Barcode1DKind::Ean13), "590123412345").unwrap();
        let BarcodeGeometry::Linear {
            bars,
            guard_extend,
            total_modules,
        } = ean13.geometry
        else {
            panic!("expected Linear");
        };
        assert!(guard_extend);
        assert_eq!(total_modules as u32, 95);
        assert!(bars.iter().any(|b| b.kind == BarKind::Guard));
        let split = ean13.hri.unwrap().split_segments.unwrap();
        assert_eq!(split.left_guard.as_deref(), Some("5"));
        assert_eq!(split.left_guard_x_mod, -6.5);
        assert_eq!(split.left_group_range, (3.0, 45.0));
        assert_eq!(split.right_group_range, Some((50.0, 92.0)));
        assert_eq!(split.right_guard_x_mod, None);
        assert_eq!(split.guard_ext_modules, 6.0);
        assert_eq!(split.left_group.len(), 6);
        assert_eq!(split.right_group.len(), 6);

        let ean8 = encode_barcode_1d(&b1d(Barcode1DKind::Ean8), "9638507").unwrap();
        let split8 = ean8.hri.unwrap().split_segments.unwrap();
        assert_eq!(split8.left_group.len(), 4);
        assert_eq!(split8.right_group.len(), 4);
        assert_eq!(split8.left_group_range, (3.0, 31.0));
        assert_eq!(split8.right_group_range, Some((36.0, 64.0)));
        assert_eq!(split8.guard_ext_modules, 6.0);

        let upca = encode_barcode_1d(&b1d(Barcode1DKind::UpcA), "03600029145").unwrap();
        let split_a = upca.hri.unwrap().split_segments.unwrap();
        assert_eq!(split_a.left_guard.as_deref(), Some("0"));
        assert_eq!(split_a.left_guard_x_mod, -6.5);
        assert_eq!(split_a.left_group_range, (10.0, 45.0));
        assert_eq!(split_a.right_group_range, Some((50.0, 85.0)));
        assert_eq!(split_a.right_guard_x_mod, Some(97.5));
        assert_eq!(split_a.guard_ext_modules, 6.0);
        assert_eq!(split_a.left_group.len(), 5);
        assert_eq!(split_a.right_group.len(), 5);
        assert_eq!(split_a.right_guard.as_deref(), Some("2"));

        // 10-digit UPC-A compressed to UPC-E
        let upce = encode_barcode_1d(&b1d(Barcode1DKind::UpcE), "1234500009").unwrap();
        let split_e = upce.hri.unwrap().split_segments.unwrap();
        assert_eq!(split_e.left_guard.as_deref(), Some("0"));
        assert_eq!(split_e.left_guard_x_mod, -6.5);
        assert_eq!(split_e.left_group_range, (3.0, 45.0));
        assert_eq!(split_e.right_group_range, None);
        assert_eq!(split_e.right_guard_x_mod, Some(53.5));
        assert_eq!(split_e.guard_ext_modules, 6.0);
        assert_eq!(split_e.left_group, "123459");
        assert!(split_e.right_guard.is_some());
    }

    #[test]
    fn qr_mask_and_prefixes() {
        let (ec, payload) = parse_qr_field_data("QM,>B0005HELLO", 'Q');
        assert_eq!(ec, 'Q');
        assert_eq!(payload, "HELLO");

        let (ec2, payload2) = parse_qr_field_data("HA,WORLD", 'M');
        assert_eq!(ec2, 'H');
        assert_eq!(payload2, "WORLD");

        let qr_m0 = encode_qrcode('M', 2, 4, Some(0), "QA,MASKTEST").unwrap();
        let qr_m7 = encode_qrcode('M', 2, 4, Some(7), "QA,MASKTEST").unwrap();
        assert_ne!(qr_m0.geometry, qr_m7.geometry);
    }

    #[test]
    fn datamatrix_escapes_and_aspect_ratio() {
        let (translated, gs1) = translate_datamatrix_escapes("~10101234567890128~110ABC~d065", '~');
        assert!(gs1);
        assert!(translated.contains('\x1d'));
        assert!(translated.ends_with('A'));

        let rect = encode_datamatrix(
            &DataMatrixConfig {
                orientation: 'N',
                module_size: 4,
                quality: 200,
                columns: None,
                rows: None,
                format_id: None,
                escape_char: Some('~'),
                aspect_ratio: Some(2),
            },
            "RECT1234",
        )
        .unwrap();
        let BarcodeGeometry::BitGrid(g) = rect.geometry else {
            panic!("expected BitGrid");
        };
        assert!(g.width > g.height);
    }

    #[test]
    fn pdf417_columns_and_truncate() {
        let normal = encode_pdf417(
            &Pdf417Config {
                orientation: 'N',
                row_height: 10,
                module_width: 2,
                security_level: 1,
                columns: Some(4),
                rows: None,
                truncate: false,
            },
            "PDF417 TEST DATA 1234567890",
        )
        .unwrap();
        let compact = encode_pdf417(
            &Pdf417Config {
                orientation: 'N',
                row_height: 10,
                module_width: 2,
                security_level: 1,
                columns: Some(4),
                rows: None,
                truncate: true,
            },
            "PDF417 TEST DATA 1234567890",
        )
        .unwrap();
        let (BarcodeGeometry::BitGrid(gn), BarcodeGeometry::BitGrid(gc)) =
            (normal.geometry, compact.geometry)
        else {
            panic!("expected BitGrid");
        };
        assert!(gc.width < gn.width);
    }

    #[test]
    fn aztec_compact_and_full_layers() {
        let compact = encode_aztec(
            &AztecConfig {
                orientation: 'N',
                magnification: 4,
                extended_channel: false,
                ecc_percent: 102, // -2 compact layers
                menu_symbol: false,
                symbols_count: 1,
                id_field: None,
            },
            "AZ",
        )
        .unwrap();
        let full = encode_aztec(
            &AztecConfig {
                orientation: 'N',
                magnification: 4,
                extended_channel: false,
                ecc_percent: 202, // +2 full layers
                menu_symbol: false,
                symbols_count: 1,
                id_field: None,
            },
            "AZ",
        )
        .unwrap();
        let (BarcodeGeometry::BitGrid(gc), BarcodeGeometry::BitGrid(gf)) =
            (compact.geometry, full.geometry)
        else {
            panic!("expected BitGrid");
        };
        assert!(gf.width > gc.width);

        // Labelary parity: ecc=201 encodes FULL-AZTEC-DATA in Full Layer 1 (19x19).
        let full_l1 = encode_aztec(
            &AztecConfig {
                orientation: 'N',
                magnification: 5,
                extended_channel: false,
                ecc_percent: 201,
                menu_symbol: false,
                symbols_count: 1,
                id_field: None,
            },
            "FULL-AZTEC-DATA",
        )
        .unwrap();
        let BarcodeGeometry::BitGrid(gl1) = full_l1.geometry else {
            panic!("expected BitGrid");
        };
        assert_eq!((gl1.width, gl1.height), (19, 19));
    }

    #[test]
    fn labelary_parity_defaults_qr_dm_pdf417() {
        // Data Matrix default aspect_ratio: None -> FORCE_SQUARE (18x18 on ZPL-FORGE-DATAMATRIX)
        let dm = encode_datamatrix(
            &DataMatrixConfig {
                orientation: 'N',
                module_size: 8,
                quality: 200,
                columns: None,
                rows: None,
                format_id: None,
                escape_char: None,
                aspect_ratio: None,
            },
            "ZPL-FORGE-DATAMATRIX",
        )
        .unwrap();
        let BarcodeGeometry::BitGrid(dm_grid) = dm.geometry else {
            panic!("expected BitGrid");
        };
        assert_eq!((dm_grid.width, dm_grid.height), (18, 18));

        // QR Code omitted mask selects ISO-optimal mask 5 on QA,https://zplforge.dev
        #[cfg(feature = "extended-barcodes")]
        {
            let qr_auto = encode_qrcode('Q', 2, 6, None, "QA,https://zplforge.dev").unwrap();
            let qr_m5 = encode_qrcode('Q', 2, 6, Some(5), "QA,https://zplforge.dev").unwrap();
            let (BarcodeGeometry::BitGrid(ga), BarcodeGeometry::BitGrid(g5)) =
                (qr_auto.geometry, qr_m5.geometry)
            else {
                panic!("expected BitGrid");
            };
            assert_eq!((ga.width, ga.height), (25, 25));
            assert_eq!(ga, g5);
        }

        // PDF417 omitted columns/rows defaults to 1 data column (86 modules wide)
        let pdf = encode_pdf417(
            &Pdf417Config {
                orientation: 'N',
                row_height: 10,
                module_width: 2,
                security_level: 0,
                columns: None,
                rows: None,
                truncate: false,
            },
            "ZPL-FORGE-PDF417-2D-BARCODE",
        )
        .unwrap();
        let BarcodeGeometry::BitGrid(pg) = pdf.geometry else {
            panic!("expected BitGrid");
        };
        assert_eq!(pg.width, 86);
        #[cfg(feature = "extended-barcodes")]
        assert_eq!(pg.height, 19);
    }
}
