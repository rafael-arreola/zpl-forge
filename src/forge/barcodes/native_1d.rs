//! Pure-Rust native encoders for 1D ZPL II symbologies.
//!
//! Covers:
//! - `^BC` Code 128 / GS1-128 (full 107-entry table, modes `N`/`U`/`A`/`D`, inline `>` invocations)
//! - `^B1` Code 11 (1 or 2 Mod-11 check digits)
//! - `^B5` PLANET and `^BZ` POSTNET (shared 5-bar height-modulated postal encoder)
//! - `^BI` Industrial 2 of 5 and `^BJ` Standard 2 of 5
//! - `^BL` LOGMARS (Code 39 with mandatory Mod-43 check digit)
//! - `^BM` MSI / Modified Plessey (honoring `print_check_digit` for HRI)
//! - `^BP` Plessey (hex nibble + 8-bit CRC polynomial `0x1E9`)
//! - `^BS` UPC/EAN 2- and 5-digit supplemental extensions

use crate::engine::{Barcode1DConfig, Code128Config};
use crate::{ZplError, ZplResult};

use super::{
    BarKind, BarcodeGeometry, EncodedBarcode, HriSpec, LinearBar, PostalBar, PostalBarHeight,
    bits_to_linear_bars, runs_to_linear_bars,
};

// ---------------------------------------------------------------------------
// ^BC — Code 128 / GS1-128 (ISO/IEC 15417)
// ---------------------------------------------------------------------------

/// 107-entry Code 128 bar/space width table.
///
/// Entries `0..=105` are 6 alternating bar/space widths summing to 11 modules.
/// Entry `106` is the stop pattern (7 elements summing to 13 modules).
#[rustfmt::skip]
const CODE128_PATTERNS: [[u8; 6]; 106] = [
    [2,1,2,2,2,2], [2,2,2,1,2,2], [2,2,2,2,2,1], [1,2,1,2,2,3], // 0..=3
    [1,2,1,3,2,2], [1,3,1,2,2,2], [1,2,2,2,1,3], [1,2,2,3,1,2], // 4..=7
    [1,3,2,2,1,2], [2,2,1,2,1,3], [2,2,1,3,1,2], [2,3,1,2,1,2], // 8..=11
    [1,1,2,2,3,2], [1,2,2,1,3,2], [1,2,2,2,3,1], [1,1,3,2,2,2], // 12..=15
    [1,2,3,1,2,2], [1,2,3,2,2,1], [2,2,3,2,1,1], [2,2,1,1,3,2], // 16..=19
    [2,2,1,2,3,1], [2,1,3,2,1,2], [2,2,3,1,1,2], [3,1,2,1,3,1], // 20..=23
    [3,1,1,2,2,2], [3,2,1,1,2,2], [3,2,1,2,2,1], [3,1,2,2,1,2], // 24..=27
    [3,2,2,1,1,2], [3,2,2,2,1,1], [2,1,2,1,2,3], [2,1,2,3,2,1], // 28..=31
    [2,3,2,1,2,1], [1,1,1,3,2,3], [1,3,1,1,2,3], [1,3,1,3,2,1], // 32..=35
    [1,1,2,3,1,3], [1,3,2,1,1,3], [1,3,2,3,1,1], [2,1,1,3,1,3], // 36..=39
    [2,3,1,1,1,3], [2,3,1,3,1,1], [1,1,2,1,3,3], [1,1,2,3,3,1], // 40..=43
    [1,3,2,1,3,1], [1,1,3,1,2,3], [1,1,3,3,2,1], [1,3,3,1,2,1], // 44..=47
    [3,1,3,1,2,1], [2,1,1,3,3,1], [2,3,1,1,3,1], [2,1,3,1,1,3], // 48..=51
    [2,1,3,3,1,1], [2,1,3,1,3,1], [3,1,1,1,2,3], [3,1,1,3,2,1], // 52..=55
    [3,3,1,1,2,1], [3,1,2,1,1,3], [3,1,2,3,1,1], [3,3,2,1,1,1], // 56..=59
    [3,1,4,1,1,1], [2,2,1,4,1,1], [4,3,1,1,1,1], [1,1,1,2,2,4], // 60..=63
    [1,1,1,4,2,2], [1,2,1,1,2,4], [1,2,1,4,2,1], [1,4,1,1,2,2], // 64..=67
    [1,4,1,2,2,1], [1,1,2,2,1,4], [1,1,2,4,1,2], [1,2,2,1,1,4], // 68..=71
    [1,2,2,4,1,1], [1,4,2,1,1,2], [1,4,2,2,1,1], [2,4,1,2,1,1], // 72..=75
    [2,2,1,1,1,4], [4,1,3,1,1,1], [2,4,1,1,1,2], [1,3,4,1,1,1], // 76..=79
    [1,1,1,2,4,2], [1,2,1,1,4,2], [1,2,1,2,4,1], [1,1,4,2,1,2], // 80..=83
    [1,2,4,1,1,2], [1,2,4,2,1,1], [4,1,1,2,1,2], [4,2,1,1,1,2], // 84..=87
    [4,2,1,2,1,1], [2,1,2,1,4,1], [2,1,4,1,2,1], [4,1,2,1,2,1], // 88..=91
    [1,1,1,1,4,3], [1,1,1,3,4,1], [1,3,1,1,4,1], [1,1,4,1,1,3], // 92..=95
    [1,1,4,3,1,1], [4,1,1,1,1,3], [4,1,1,3,1,1], [1,1,3,1,4,1], // 96..=99
    [1,1,4,1,3,1], [3,1,1,1,4,1], [4,1,1,1,3,1], [2,1,1,4,1,2], // 100..=103 (Start A)
    [2,1,1,2,1,4], [2,1,1,2,3,2],                               // 104 (Start B), 105 (Start C)
];

const CODE128_STOP: [u8; 7] = [2, 3, 3, 1, 1, 1, 2];

const CW_FNC3: u8 = 96;
const CW_FNC2: u8 = 97;
const CW_SHIFT: u8 = 98;
const CW_CODE_C: u8 = 99;
const CW_CODE_B: u8 = 100;
const CW_CODE_A: u8 = 101;
const CW_FNC1: u8 = 102;
const CW_START_A: u8 = 103;
const CW_START_B: u8 = 104;
const CW_START_C: u8 = 105;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CodeSet {
    A,
    B,
    C,
}

#[inline]
fn code_set_start(set: CodeSet) -> u8 {
    match set {
        CodeSet::A => CW_START_A,
        CodeSet::B => CW_START_B,
        CodeSet::C => CW_START_C,
    }
}

#[inline]
fn code_set_switch(set: CodeSet) -> u8 {
    match set {
        CodeSet::A => CW_CODE_A,
        CodeSet::B => CW_CODE_B,
        CodeSet::C => CW_CODE_C,
    }
}

#[inline]
fn char_value_a(b: u8) -> Option<u8> {
    if (32..=95).contains(&b) {
        Some(b - 32)
    } else if b <= 31 {
        Some(b + 64)
    } else {
        None
    }
}

#[inline]
fn char_value_b(b: u8) -> Option<u8> {
    if (32..=127).contains(&b) {
        Some(b - 32)
    } else {
        None
    }
}

/// Tokenized stream produced from a ZPL `^BC` `^FD` payload.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum C128Token {
    Byte(u8),
    Start(CodeSet),
    Switch(CodeSet),
    Fnc1,
    Fnc2,
    Fnc3,
    Fnc4,
    Shift,
}

/// Parses ZPL `^BC` inline `>` invocation sequences and collects clean HRI text.
fn tokenize_code128(data: &str) -> (Vec<C128Token>, String) {
    let bytes = data.as_bytes();
    let mut tokens = Vec::with_capacity(bytes.len());
    let mut hri = String::with_capacity(bytes.len());
    let mut i = 0;

    while i < bytes.len() {
        let b = bytes[i];
        if b == b'>' && i + 1 < bytes.len() {
            match bytes[i + 1] {
                b'>' => {
                    tokens.push(C128Token::Byte(b'>'));
                    hri.push('>');
                    i += 2;
                    continue;
                }
                b'9' => {
                    tokens.push(C128Token::Start(CodeSet::A));
                    i += 2;
                    continue;
                }
                b':' => {
                    tokens.push(C128Token::Start(CodeSet::B));
                    i += 2;
                    continue;
                }
                b';' => {
                    tokens.push(C128Token::Start(CodeSet::C));
                    i += 2;
                    continue;
                }
                b'5' => {
                    tokens.push(C128Token::Switch(CodeSet::C));
                    i += 2;
                    continue;
                }
                b'6' => {
                    tokens.push(C128Token::Switch(CodeSet::B));
                    i += 2;
                    continue;
                }
                b'7' => {
                    tokens.push(C128Token::Switch(CodeSet::A));
                    i += 2;
                    continue;
                }
                b'8' => {
                    tokens.push(C128Token::Fnc1);
                    i += 2;
                    continue;
                }
                b'0' => {
                    // ZPL `>0` encodes ASCII 62 ('>', codeword 30 in subsets A/B).
                    tokens.push(C128Token::Byte(b'>'));
                    hri.push('>');
                    i += 2;
                    continue;
                }
                b'1' => {
                    tokens.push(C128Token::Fnc4);
                    i += 2;
                    continue;
                }
                b'2' => {
                    tokens.push(C128Token::Fnc3);
                    i += 2;
                    continue;
                }
                b'3' => {
                    tokens.push(C128Token::Fnc2);
                    i += 2;
                    continue;
                }
                b'4' => {
                    tokens.push(C128Token::Shift);
                    i += 2;
                    continue;
                }
                _ => {}
            }
        }
        tokens.push(C128Token::Byte(b));
        if (0x20..=0x7E).contains(&b) {
            hri.push(b as char);
        }
        i += 1;
    }

    (tokens, hri)
}

/// Computes weighted Mod-103 checksum codeword for a Code 128 symbol
/// (where `codewords[0]` is the Start A/B/C codeword).
pub(crate) fn code128_checksum(codewords: &[u8]) -> u8 {
    let mut sum = u32::from(codewords[0]);
    for (i, &cw) in codewords[1..].iter().enumerate() {
        sum += (i as u32 + 1) * u32::from(cw);
    }
    (sum % 103) as u8
}

fn code128_codewords_to_geometry(codewords: &[u8]) -> BarcodeGeometry {
    let check = code128_checksum(codewords);
    let mut bars = Vec::with_capacity((codewords.len() + 1) * 3 + 4);
    let mut x = 0.0f32;

    for &cw in codewords.iter().chain(std::iter::once(&check)) {
        let pat = CODE128_PATTERNS[cw as usize];
        for (idx, &w) in pat.iter().enumerate() {
            if idx % 2 == 0 {
                bars.push(LinearBar {
                    x,
                    width: f32::from(w),
                    kind: BarKind::Normal,
                });
            }
            x += f32::from(w);
        }
    }

    for (idx, &w) in CODE128_STOP.iter().enumerate() {
        if idx % 2 == 0 {
            bars.push(LinearBar {
                x,
                width: f32::from(w),
                kind: BarKind::Normal,
            });
        }
        x += f32::from(w);
    }

    BarcodeGeometry::Linear {
        bars,
        total_modules: x,
        guard_extend: false,
    }
}

/// Encodes `tokens` in explicit manual mode (`'N'`).
fn encode_code128_manual(tokens: &[C128Token]) -> ZplResult<Vec<u8>> {
    let mut idx = 0;
    let mut set = match tokens.first() {
        Some(C128Token::Start(s)) => {
            idx = 1;
            *s
        }
        _ => CodeSet::B,
    };
    let mut cws = Vec::with_capacity(tokens.len() + 2);
    cws.push(code_set_start(set));

    while idx < tokens.len() {
        match tokens[idx] {
            C128Token::Start(s) => {
                if s != set {
                    cws.push(code_set_switch(s));
                    set = s;
                }
                idx += 1;
            }
            C128Token::Switch(s) => {
                if s != set {
                    cws.push(code_set_switch(s));
                    set = s;
                }
                idx += 1;
            }
            C128Token::Fnc1 => {
                cws.push(CW_FNC1);
                idx += 1;
            }
            C128Token::Fnc2 => {
                if set == CodeSet::C {
                    cws.push(CW_CODE_B);
                    set = CodeSet::B;
                }
                cws.push(CW_FNC2);
                idx += 1;
            }
            C128Token::Fnc3 => {
                if set == CodeSet::C {
                    cws.push(CW_CODE_B);
                    set = CodeSet::B;
                }
                cws.push(CW_FNC3);
                idx += 1;
            }
            C128Token::Fnc4 => {
                match set {
                    CodeSet::A => cws.push(CW_CODE_A),
                    CodeSet::B => cws.push(CW_CODE_B),
                    CodeSet::C => {
                        cws.push(CW_CODE_B);
                        set = CodeSet::B;
                        cws.push(CW_CODE_B);
                    }
                }
                idx += 1;
            }
            C128Token::Shift => {
                if set != CodeSet::C {
                    cws.push(CW_SHIFT);
                }
                idx += 1;
            }
            C128Token::Byte(b) => match set {
                CodeSet::A => {
                    if let Some(cw) = char_value_a(b) {
                        cws.push(cw);
                    } else if let Some(cw) = char_value_b(b) {
                        cws.push(CW_CODE_B);
                        set = CodeSet::B;
                        cws.push(cw);
                    } else {
                        return Err(ZplError::BackendError(format!(
                            "Code 128 cannot encode byte 0x{b:02X}"
                        )));
                    }
                    idx += 1;
                }
                CodeSet::B => {
                    if let Some(cw) = char_value_b(b) {
                        cws.push(cw);
                    } else if let Some(cw) = char_value_a(b) {
                        cws.push(CW_CODE_A);
                        set = CodeSet::A;
                        cws.push(cw);
                    } else {
                        return Err(ZplError::BackendError(format!(
                            "Code 128 cannot encode byte 0x{b:02X}"
                        )));
                    }
                    idx += 1;
                }
                CodeSet::C => {
                    if let Some(C128Token::Byte(b2)) = tokens.get(idx + 1)
                        && b.is_ascii_digit()
                        && b2.is_ascii_digit()
                    {
                        cws.push((b - b'0') * 10 + (b2 - b'0'));
                        idx += 2;
                    } else {
                        // Fall back cleanly to subset B for non-pair bytes.
                        let target = if b < 32 { CodeSet::A } else { CodeSet::B };
                        cws.push(code_set_switch(target));
                        set = target;
                    }
                }
            },
        }
    }

    Ok(cws)
}

/// Optimal Code 128 encoder (DP over subsets A/B/C) for mode `'A'` and GS1 mode `'D'`.
fn encode_code128_auto(tokens: &[C128Token], prepend_fnc1: bool) -> ZplResult<Vec<u8>> {
    // Strip explicit Start/Switch tokens in auto mode while keeping FNC tokens and bytes.
    let items: Vec<C128Token> = tokens
        .iter()
        .copied()
        .filter(|t| !matches!(t, C128Token::Start(_) | C128Token::Switch(_)))
        .collect();

    if items.is_empty() {
        let mut cws = vec![CW_START_B];
        if prepend_fnc1 {
            cws.push(CW_FNC1);
        }
        return Ok(cws);
    }

    let n = items.len();
    const INF: usize = usize::MAX / 4;
    // dp[i][s]: minimum number of codewords to encode items[0..i] ending in subset s (0=A,1=B,2=C)
    let mut dp = vec![[INF; 3]; n + 1];
    // parent[i][s] = (prev_i, prev_s, emitted_cw_count, extra_cw)
    type DpParent = (usize, usize, u8, Option<u8>);
    let mut parent: Vec<[DpParent; 3]> = vec![[(0, 0, 0, None); 3]; n + 1];

    // Starting subset costs 1 codeword (Start A/B/C), plus optional FNC1.
    let init_cost = if prepend_fnc1 { 2 } else { 1 };
    dp[0] = [init_cost; 3];

    let set_of = |idx: usize| -> CodeSet {
        match idx {
            0 => CodeSet::A,
            1 => CodeSet::B,
            _ => CodeSet::C,
        }
    };

    for i in 0..n {
        for cur in 0..3 {
            let base = dp[i][cur];
            if base >= INF {
                continue;
            }
            let cur_set = set_of(cur);

            let mut relax =
                |next_i: usize, next_s: usize, cost: usize, cw: u8, extra: Option<u8>| {
                    if base + cost < dp[next_i][next_s] {
                        dp[next_i][next_s] = base + cost;
                        parent[next_i][next_s] = (i, cur, cw, extra);
                    }
                };

            match items[i] {
                C128Token::Fnc1 => relax(i + 1, cur, 1, CW_FNC1, None),
                C128Token::Fnc2 => {
                    if cur_set == CodeSet::C {
                        relax(i + 1, 1, 2, CW_CODE_B, Some(CW_FNC2));
                    } else {
                        relax(i + 1, cur, 1, CW_FNC2, None);
                    }
                }
                C128Token::Fnc3 => {
                    if cur_set == CodeSet::C {
                        relax(i + 1, 1, 2, CW_CODE_B, Some(CW_FNC3));
                    } else {
                        relax(i + 1, cur, 1, CW_FNC3, None);
                    }
                }
                C128Token::Fnc4 => {
                    if cur_set == CodeSet::A {
                        relax(i + 1, 0, 1, CW_CODE_A, None);
                    } else if cur_set == CodeSet::B {
                        relax(i + 1, 1, 1, CW_CODE_B, None);
                    } else {
                        relax(i + 1, 1, 2, CW_CODE_B, Some(CW_CODE_B));
                    }
                }
                C128Token::Shift => relax(i + 1, cur, 1, CW_SHIFT, None),
                C128Token::Byte(b) => {
                    // Subset A
                    if let Some(cw) = char_value_a(b) {
                        if cur == 0 {
                            relax(i + 1, 0, 1, cw, None);
                        } else {
                            relax(i + 1, 0, 2, CW_CODE_A, Some(cw));
                        }
                    }
                    // Subset B
                    if let Some(cw) = char_value_b(b) {
                        if cur == 1 {
                            relax(i + 1, 1, 1, cw, None);
                        } else {
                            relax(i + 1, 1, 2, CW_CODE_B, Some(cw));
                        }
                    }
                    // Subset C (digit pair)
                    if let Some(C128Token::Byte(b2)) = items.get(i + 1)
                        && b.is_ascii_digit()
                        && b2.is_ascii_digit()
                    {
                        let cw = (b - b'0') * 10 + (b2 - b'0');
                        if cur == 2 {
                            relax(i + 2, 2, 1, cw, None);
                        } else {
                            relax(i + 2, 2, 2, CW_CODE_C, Some(cw));
                        }
                    }
                }
                C128Token::Start(_) | C128Token::Switch(_) => {}
            }
        }
    }

    // Prefer subset C > B > A on ties for compact numeric/mixed output.
    let mut best_s = 1;
    let mut best_cost = dp[n][1];
    for s in [2, 0] {
        if dp[n][s] < best_cost {
            best_cost = dp[n][s];
            best_s = s;
        }
    }
    if best_cost >= INF {
        return Err(ZplError::BackendError(
            "Code 128 auto encoder could not encode payload".into(),
        ));
    }

    let mut rev_cws = Vec::with_capacity(best_cost);
    let mut i = n;
    let mut s = best_s;
    while i > 0 {
        let (prev_i, prev_s, cw, extra) = parent[i][s];
        if let Some(e) = extra {
            rev_cws.push(e);
        }
        rev_cws.push(cw);
        i = prev_i;
        s = prev_s;
    }

    let mut cws = Vec::with_capacity(best_cost);
    cws.push(code_set_start(set_of(s)));
    if prepend_fnc1 {
        cws.push(CW_FNC1);
    }
    cws.extend(rev_cws.into_iter().rev());
    Ok(cws)
}

/// Computes GS1/EAN Mod-10 check digit (weights 3, 1 from right).
pub(crate) fn gs1_mod10(digits: &[u8]) -> u8 {
    let sum: u32 = digits
        .iter()
        .rev()
        .enumerate()
        .map(|(i, &d)| u32::from(d) * if i % 2 == 0 { 3 } else { 1 })
        .sum();
    ((10 - (sum % 10)) % 10) as u8
}

/// Encodes a `^BC` Code 128 / GS1-128 barcode.
pub fn encode_code128(cfg: &Code128Config, data: &str) -> ZplResult<EncodedBarcode> {
    let mode = cfg.mode.to_ascii_uppercase();
    let (cws, hri_text) = match mode {
        'U' => {
            // UCC Case Mode: 19 digits (zero-padded left if shorter) + Mod-10 check digit.
            let mut digits: Vec<u8> = data
                .bytes()
                .filter(u8::is_ascii_digit)
                .map(|b| b - b'0')
                .collect();
            if digits.len() > 19 {
                digits.truncate(19);
            } else if digits.len() < 19 {
                let mut padded = vec![0u8; 19 - digits.len()];
                padded.extend(digits);
                digits = padded;
            }
            let check = gs1_mod10(&digits);
            digits.push(check);

            let mut cws = Vec::with_capacity(12);
            cws.push(CW_START_C);
            cws.push(CW_FNC1);
            for pair in digits.as_chunks::<2>().0 {
                cws.push(pair[0] * 10 + pair[1]);
            }
            let hri: String = digits.iter().map(|&d| (b'0' + d) as char).collect();
            (cws, hri)
        }
        'A' => {
            let (tokens, hri) = tokenize_code128(data);
            let cws = encode_code128_auto(&tokens, false)?;
            (cws, hri)
        }
        'D' => {
            // UCC/EAN mode: ensure leading FNC1, strip optional parentheses around AIs for HRI clarity.
            let (tokens, hri) = tokenize_code128(data);
            let has_leading_fnc1 = tokens
                .iter()
                .find(|t| !matches!(t, C128Token::Start(_) | C128Token::Switch(_)))
                .is_some_and(|t| matches!(t, C128Token::Fnc1));
            let cws = encode_code128_auto(&tokens, !has_leading_fnc1)?;
            (cws, hri)
        }
        _ => {
            let (tokens, hri) = tokenize_code128(data);
            let cws = encode_code128_manual(&tokens)?;
            (cws, hri)
        }
    };

    let geometry = code128_codewords_to_geometry(&cws);
    let hri = HriSpec::from_config(
        hri_text,
        cfg.interpretation_line,
        cfg.interpretation_line_above,
        cfg.orientation,
    );
    Ok(EncodedBarcode { geometry, hri })
}

// ---------------------------------------------------------------------------
// ^B1 — Code 11
// ---------------------------------------------------------------------------

/// Code 11 element widths (bar, space, bar, space, bar, inter-char space).
/// `0` = narrow (1 module), `1` = wide (`ratio` modules).
#[rustfmt::skip]
const CODE11_PATTERNS: [[u8; 6]; 12] = [
    [0,0,0,0,1,0], // 0
    [1,0,0,0,1,0], // 1
    [0,1,0,0,1,0], // 2
    [1,1,0,0,0,0], // 3
    [0,0,1,0,1,0], // 4
    [1,0,1,0,0,0], // 5
    [0,1,1,0,0,0], // 6
    [0,0,0,1,1,0], // 7
    [1,0,0,1,0,0], // 8
    [1,0,0,0,0,0], // 9
    [0,0,1,0,0,0], // -
    [0,0,1,1,0,0], // * (start/stop)
];

fn code11_value(c: char) -> ZplResult<u8> {
    match c {
        '0'..='9' => Ok(c as u8 - b'0'),
        '-' => Ok(10),
        _ => Err(ZplError::BackendError(format!(
            "Code 11 does not support character {c:?} (allowed: 0-9, -)"
        ))),
    }
}

fn code11_check_digit(values: &[u8], max_weight: u32) -> u8 {
    let sum: u32 = values
        .iter()
        .rev()
        .enumerate()
        .map(|(i, &v)| ((i as u32 % max_weight) + 1) * u32::from(v))
        .sum();
    (sum % 11) as u8
}

/// Encodes a `^B1` Code 11 barcode.
///
/// Per ZPL II `^B1o,e,h,f,g`: `check_digit == 'Y'` appends 1 check digit (C),
/// while `'N'` appends 2 check digits (C and K).
pub fn encode_code11(cfg: &Barcode1DConfig, data: &str) -> ZplResult<EncodedBarcode> {
    if data.is_empty() {
        return Err(ZplError::BackendError(
            "Code 11 payload must not be empty".into(),
        ));
    }
    let ratio = cfg.ratio.clamp(2.0, 3.0);
    let mut vals: Vec<u8> = data
        .chars()
        .map(code11_value)
        .collect::<ZplResult<Vec<_>>>()?;

    let c = code11_check_digit(&vals, 10);
    vals.push(c);
    if !cfg.check_digit.eq_ignore_ascii_case(&'Y') {
        let k = code11_check_digit(&vals, 9);
        vals.push(k);
    }

    let mut runs = Vec::with_capacity((vals.len() + 2) * 6);
    for &idx in std::iter::once(&11u8)
        .chain(vals.iter())
        .chain(std::iter::once(&11u8))
    {
        for &w in &CODE11_PATTERNS[idx as usize] {
            runs.push(if w == 1 { ratio } else { 1.0 });
        }
    }
    // Trim trailing inter-character space after stop sentinel.
    runs.pop();

    let (bars, total_modules) = runs_to_linear_bars(&runs);
    let hri = HriSpec::from_config(
        data.to_string(),
        cfg.interpretation_line,
        cfg.interpretation_line_above,
        cfg.orientation,
    );
    Ok(EncodedBarcode {
        geometry: BarcodeGeometry::Linear {
            bars,
            total_modules,
            guard_extend: false,
        },
        hri,
    })
}

// ---------------------------------------------------------------------------
// ^BZ POSTNET & ^B5 PLANET (shared 5-bar postal helper)
// ---------------------------------------------------------------------------

/// POSTNET 5-bar patterns (2 full bars out of 5).
/// PLANET is the exact inverse (3 full bars out of 5).
const POSTNET_DIGITS: [[u8; 5]; 10] = [
    [1, 1, 0, 0, 0], // 0
    [0, 0, 0, 1, 1], // 1
    [0, 0, 1, 0, 1], // 2
    [0, 0, 1, 1, 0], // 3
    [0, 1, 0, 0, 1], // 4
    [0, 1, 0, 1, 0], // 5
    [0, 1, 1, 0, 0], // 6
    [1, 0, 0, 0, 1], // 7
    [1, 0, 0, 1, 0], // 8
    [1, 0, 1, 0, 0], // 9
];

/// Pitch in bar-width modules matching Zebra/Labelary (`round(2.4 * bar)`).
const POSTAL_PITCH_MODULES: f32 = 2.4;

fn encode_5bar_postal(
    cfg: &Barcode1DConfig,
    data: &str,
    invert: bool,
) -> ZplResult<EncodedBarcode> {
    let digits: Vec<u8> = data
        .bytes()
        .filter(u8::is_ascii_digit)
        .map(|b| b - b'0')
        .collect();
    if digits.is_empty() {
        return Err(ZplError::BackendError(
            "Postal barcode payload must contain at least one digit".into(),
        ));
    }
    let sum: u32 = digits.iter().map(|&d| u32::from(d)).sum();
    let check = ((10 - (sum % 10)) % 10) as u8;

    let mw = cfg.module_width.max(1) as f32;
    let pitch_dots = (POSTAL_PITCH_MODULES * mw).round().max(mw + 1.0);
    let pitch_modules = pitch_dots / mw;

    let count = digits.len() * 5 + 7;
    let mut bars = Vec::with_capacity(count);
    let mut x = 0.0f32;
    let mut push_bar = |is_full: bool| {
        bars.push(PostalBar {
            x_modules: x,
            width_modules: 1.0,
            height: if is_full {
                PostalBarHeight::Full
            } else {
                PostalBarHeight::Half
            },
        });
        x += pitch_modules;
    };

    push_bar(true); // leading frame bar
    for &d in digits.iter().chain(std::iter::once(&check)) {
        for &bit in &POSTNET_DIGITS[d as usize] {
            let full = if invert { bit == 0 } else { bit == 1 };
            push_bar(full);
        }
    }
    push_bar(true); // trailing frame bar

    let total_width_modules = (x - pitch_modules + 1.0).max(1.0);
    let hri = HriSpec::from_config(
        data.to_string(),
        cfg.interpretation_line,
        cfg.interpretation_line_above,
        cfg.orientation,
    );
    Ok(EncodedBarcode {
        geometry: BarcodeGeometry::Postal {
            bars,
            total_width_modules,
        },
        hri,
    })
}

/// Encodes a `^BZ` POSTNET postal barcode.
pub fn encode_postnet(cfg: &Barcode1DConfig, data: &str) -> ZplResult<EncodedBarcode> {
    encode_5bar_postal(cfg, data, false)
}

/// Encodes a `^B5` PLANET postal barcode (inverted POSTNET bar heights).
pub fn encode_planet(cfg: &Barcode1DConfig, data: &str) -> ZplResult<EncodedBarcode> {
    encode_5bar_postal(cfg, data, true)
}

// ---------------------------------------------------------------------------
// ^BI Industrial 2 of 5 & ^BJ Standard 2 of 5
// ---------------------------------------------------------------------------

/// Industrial/Standard 2 of 5 digit patterns (5 bars interleaved with narrow spaces).
/// Each entry has 5 bar flags (`0` = narrow, `1` = wide).
const CODE2OF5_DIGITS: [[u8; 5]; 10] = [
    [0, 0, 1, 1, 0], // 0
    [1, 0, 0, 0, 1], // 1
    [0, 1, 0, 0, 1], // 2
    [1, 1, 0, 0, 0], // 3
    [0, 0, 1, 0, 1], // 4
    [1, 0, 1, 0, 0], // 5
    [0, 1, 1, 0, 0], // 6
    [0, 0, 0, 1, 1], // 7
    [1, 0, 0, 1, 0], // 8
    [0, 1, 0, 1, 0], // 9
];

fn encode_discrete_2of5(
    cfg: &Barcode1DConfig,
    data: &str,
    name: &str,
    industrial: bool,
) -> ZplResult<EncodedBarcode> {
    let mut digits: Vec<u8> = data
        .bytes()
        .filter(u8::is_ascii_digit)
        .map(|b| b - b'0')
        .collect();
    if digits.is_empty() {
        return Err(ZplError::BackendError(format!(
            "{name} payload must contain digits"
        )));
    }
    if industrial && cfg.check_digit.eq_ignore_ascii_case(&'Y') {
        digits.push(gs1_mod10(&digits));
    }

    let ratio = cfg.ratio.clamp(2.0, 3.0);
    let mut runs = Vec::with_capacity(digits.len() * 10 + 12);

    if industrial {
        // Industrial 2 of 5 start: wide bar, narrow space, wide bar, narrow space, narrow bar, narrow space.
        runs.extend_from_slice(&[ratio, 1.0, ratio, 1.0, 1.0, 1.0]);
    } else {
        // Standard 2 of 5 (^BJ) start: narrow bar, narrow space, narrow bar, narrow space.
        runs.extend_from_slice(&[1.0, 1.0, 1.0, 1.0]);
    }
    for &d in &digits {
        for &bit in &CODE2OF5_DIGITS[d as usize] {
            runs.push(if bit == 1 { ratio } else { 1.0 });
            runs.push(1.0);
        }
    }
    if industrial {
        // Industrial 2 of 5 stop: wide bar, narrow space, narrow bar, narrow space, wide bar.
        runs.extend_from_slice(&[ratio, 1.0, 1.0, 1.0, ratio]);
    } else {
        // Standard 2 of 5 (^BJ) stop: wide bar, narrow space, narrow bar.
        runs.extend_from_slice(&[ratio, 1.0, 1.0]);
    }

    let (bars, total_modules) = runs_to_linear_bars(&runs);
    let hri_text: String = digits.iter().map(|&d| (b'0' + d) as char).collect();
    let hri = HriSpec::from_config(
        hri_text,
        cfg.interpretation_line,
        cfg.interpretation_line_above,
        cfg.orientation,
    );
    Ok(EncodedBarcode {
        geometry: BarcodeGeometry::Linear {
            bars,
            total_modules,
            guard_extend: false,
        },
        hri,
    })
}

/// Encodes a `^BI` Industrial 2 of 5 barcode.
pub fn encode_industrial_2of5(cfg: &Barcode1DConfig, data: &str) -> ZplResult<EncodedBarcode> {
    encode_discrete_2of5(cfg, data, "Industrial 2 of 5", true)
}

/// Encodes a `^BJ` Standard 2 of 5 barcode.
pub fn encode_standard_2of5(cfg: &Barcode1DConfig, data: &str) -> ZplResult<EncodedBarcode> {
    encode_discrete_2of5(cfg, data, "Standard 2 of 5", false)
}

// ---------------------------------------------------------------------------
// ^BL — LOGMARS (Code 39 with mandatory Mod-43 check digit)
// ---------------------------------------------------------------------------

const CODE39_ALPHABET: &[u8; 43] = b"0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZ-. $/+%";

/// Code 39 9-element patterns (bar, space, bar, space, bar, space, bar, space, bar).
/// `0` = narrow, `1` = wide. Index 43 is `*` start/stop.
#[rustfmt::skip]
const CODE39_PATTERNS: [[u8; 9]; 44] = [
    [0,0,0,1,1,0,1,0,0], // 0
    [1,0,0,1,0,0,0,0,1], // 1
    [0,0,1,1,0,0,0,0,1], // 2
    [1,0,1,1,0,0,0,0,0], // 3
    [0,0,0,1,1,0,0,0,1], // 4
    [1,0,0,1,1,0,0,0,0], // 5
    [0,0,1,1,1,0,0,0,0], // 6
    [0,0,0,1,0,0,1,0,1], // 7
    [1,0,0,1,0,0,1,0,0], // 8
    [0,0,1,1,0,0,1,0,0], // 9
    [1,0,0,0,0,1,0,0,1], // A
    [0,0,1,0,0,1,0,0,1], // B
    [1,0,1,0,0,1,0,0,0], // C
    [0,0,0,0,1,1,0,0,1], // D
    [1,0,0,0,1,1,0,0,0], // E
    [0,0,1,0,1,1,0,0,0], // F
    [0,0,0,0,0,1,1,0,1], // G
    [1,0,0,0,0,1,1,0,0], // H
    [0,0,1,0,0,1,1,0,0], // I
    [0,0,0,0,1,1,1,0,0], // J
    [1,0,0,0,0,0,0,1,1], // K
    [0,0,1,0,0,0,0,1,1], // L
    [1,0,1,0,0,0,0,1,0], // M
    [0,0,0,0,1,0,0,1,1], // N
    [1,0,0,0,1,0,0,1,0], // O
    [0,0,1,0,1,0,0,1,0], // P
    [0,0,0,0,0,0,1,1,1], // Q
    [1,0,0,0,0,0,1,1,0], // R
    [0,0,1,0,0,0,1,1,0], // S
    [0,0,0,0,1,0,1,1,0], // T
    [1,1,0,0,0,0,0,0,1], // U
    [0,1,1,0,0,0,0,0,1], // V
    [1,1,1,0,0,0,0,0,0], // W
    [0,1,0,0,1,0,0,0,1], // X
    [1,1,0,0,1,0,0,0,0], // Y
    [0,1,1,0,1,0,0,0,0], // Z
    [0,1,0,0,0,0,1,0,1], // -
    [1,1,0,0,0,0,1,0,0], // .
    [0,1,1,0,0,0,1,0,0], // ' '
    [0,1,0,1,0,1,0,0,0], // $
    [0,1,0,1,0,0,0,1,0], // /
    [0,1,0,0,0,1,0,1,0], // +
    [0,0,0,1,0,1,0,1,0], // %
    [0,1,0,0,1,0,1,0,0], // * (start/stop)
];

/// Computes the Code 39 / LOGMARS Mod-43 check character.
pub(crate) fn code39_mod43_check(data: &str) -> ZplResult<char> {
    let mut sum = 0usize;
    for ch in data.chars() {
        let up = ch.to_ascii_uppercase() as u8;
        let pos = CODE39_ALPHABET
            .iter()
            .position(|&c| c == up)
            .ok_or_else(|| {
                ZplError::BackendError(format!(
                    "Character {ch:?} is not valid in Code 39 / LOGMARS"
                ))
            })?;
        sum += pos;
    }
    Ok(CODE39_ALPHABET[sum % 43] as char)
}

/// Encodes a Code 39 linear bar list at the specified wide:narrow `ratio`.
pub(crate) fn encode_code39_bars(data: &str, ratio: f32) -> ZplResult<(Vec<LinearBar>, f32)> {
    let r = ratio.clamp(2.0, 3.0);
    let trimmed = data.trim_matches('*');
    let mut runs = Vec::with_capacity((trimmed.len() + 2) * 10);

    let push_sym = |idx: usize, runs: &mut Vec<f32>| {
        for &w in &CODE39_PATTERNS[idx] {
            runs.push(if w == 1 { r } else { 1.0 });
        }
    };

    push_sym(43, &mut runs);
    runs.push(1.0); // inter-character narrow space
    for ch in trimmed.chars() {
        let up = ch.to_ascii_uppercase() as u8;
        let pos = CODE39_ALPHABET
            .iter()
            .position(|&c| c == up)
            .ok_or_else(|| {
                ZplError::BackendError(format!("Character {ch:?} is not valid in Code 39"))
            })?;
        push_sym(pos, &mut runs);
        runs.push(1.0);
    }
    push_sym(43, &mut runs);

    Ok(runs_to_linear_bars(&runs))
}

/// Encodes a `^BL` LOGMARS barcode (Code 39 with mandatory Mod-43 check digit).
pub fn encode_logmars(cfg: &Barcode1DConfig, data: &str) -> ZplResult<EncodedBarcode> {
    if data.is_empty() {
        return Err(ZplError::BackendError(
            "LOGMARS payload must not be empty".into(),
        ));
    }
    let clean = data.trim_matches('*').to_ascii_uppercase();
    let check = code39_mod43_check(&clean)?;
    let full = format!("{clean}{check}");
    let (bars, total_modules) = encode_code39_bars(&full, cfg.ratio)?;
    let hri = HriSpec::from_config(
        full,
        cfg.interpretation_line,
        cfg.interpretation_line_above,
        cfg.orientation,
    );
    Ok(EncodedBarcode {
        geometry: BarcodeGeometry::Linear {
            bars,
            total_modules,
            guard_extend: false,
        },
        hri,
    })
}

// ---------------------------------------------------------------------------
// ^BM — MSI / Modified Plessey
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum MsiCheck {
    None,
    Mod10,
    Mod10Twice,
    Mod11Mod10,
}

impl MsiCheck {
    fn from_zpl(c: char) -> Self {
        match c.to_ascii_uppercase() {
            'A' => Self::None,
            'C' => Self::Mod10Twice,
            'D' => Self::Mod11Mod10,
            _ => Self::Mod10,
        }
    }
}

fn msi_mod10(digits: &[u8]) -> u8 {
    let sum = digits
        .iter()
        .rev()
        .enumerate()
        .fold(0u8, |sum, (i, &digit)| {
            let value = if i % 2 == 0 {
                let doubled = digit * 2;
                doubled / 10 + doubled % 10
            } else {
                digit
            };
            (sum + value) % 10
        });
    (10 - sum) % 10
}

fn msi_mod11(digits: impl DoubleEndedIterator<Item = u8>) -> u8 {
    let remainder = digits.rev().enumerate().fold(0u8, |sum, (i, digit)| {
        (sum + digit * (2 + (i % 6) as u8)) % 11
    });
    if remainder == 0 { 0 } else { 11 - remainder }
}

/// Encodes a `^BM` MSI / Modified Plessey barcode.
///
/// Honors `cfg.print_check_digit` (`e` parameter in `^BMo,b,h,f,g,e`): when `'N'`,
/// check digit(s) are encoded into the bars but omitted from the HRI text.
pub fn encode_msi(cfg: &Barcode1DConfig, data: &str) -> ZplResult<EncodedBarcode> {
    let base_digits: Vec<u8> = data
        .bytes()
        .filter(u8::is_ascii_digit)
        .map(|b| b - b'0')
        .collect();
    if base_digits.is_empty() {
        return Err(ZplError::BackendError(
            "MSI payload must contain digits".into(),
        ));
    }

    let check_mode = MsiCheck::from_zpl(cfg.check_digit);
    let mut encoded = base_digits.clone();
    match check_mode {
        MsiCheck::None => {}
        MsiCheck::Mod10 => encoded.push(msi_mod10(&encoded)),
        MsiCheck::Mod10Twice => {
            encoded.push(msi_mod10(&encoded));
            encoded.push(msi_mod10(&encoded));
        }
        MsiCheck::Mod11Mod10 => {
            let check = msi_mod11(encoded.iter().copied());
            if check == 10 {
                encoded.extend_from_slice(&[1, 0]);
            } else {
                encoded.push(check);
            }
            encoded.push(msi_mod10(&encoded));
        }
    }

    let wide = cfg.ratio.clamp(2.0, 3.0);
    let mut runs = Vec::with_capacity(encoded.len() * 8 + 5);
    // Start: wide bar, narrow space.
    runs.push(wide);
    runs.push(1.0);
    for &d in &encoded {
        for shift in (0..4).rev() {
            if (d >> shift) & 1 == 1 {
                runs.push(wide);
                runs.push(1.0);
            } else {
                runs.push(1.0);
                runs.push(wide);
            }
        }
    }
    // Stop: narrow bar, wide space, narrow bar.
    runs.push(1.0);
    runs.push(wide);
    runs.push(1.0);

    let (bars, total_modules) = runs_to_linear_bars(&runs);
    let hri_digits = if cfg.print_check_digit.eq_ignore_ascii_case(&'N') {
        &base_digits
    } else {
        &encoded
    };
    let hri_text: String = hri_digits.iter().map(|&d| (b'0' + d) as char).collect();
    let hri = HriSpec::from_config(
        hri_text,
        cfg.interpretation_line,
        cfg.interpretation_line_above,
        cfg.orientation,
    );
    Ok(EncodedBarcode {
        geometry: BarcodeGeometry::Linear {
            bars,
            total_modules,
            guard_extend: false,
        },
        hri,
    })
}

// ---------------------------------------------------------------------------
// ^BP — Plessey (hex 0-9/A-F + 8-bit CRC 0x1E9)
// ---------------------------------------------------------------------------

/// 8-bit CRC generator polynomial `0x1E9` (`[1, 1, 1, 1, 0, 1, 0, 0, 1]`).
const PLESSEY_POLY: [u8; 9] = [1, 1, 1, 1, 0, 1, 0, 0, 1];

/// Zebra/Labelary 2:1 Plessey bit pairs (`0` = `[1, 2]`, `1` = `[2, 1]`, 3 modules/bit).
const PLESSEY_PATTERNS: [[u8; 8]; 16] = [
    [1, 2, 1, 2, 1, 2, 1, 2], // 0
    [2, 1, 1, 2, 1, 2, 1, 2], // 1
    [1, 2, 2, 1, 1, 2, 1, 2], // 2
    [2, 1, 2, 1, 1, 2, 1, 2], // 3
    [1, 2, 1, 2, 2, 1, 1, 2], // 4
    [2, 1, 1, 2, 2, 1, 1, 2], // 5
    [1, 2, 2, 1, 2, 1, 1, 2], // 6
    [2, 1, 2, 1, 2, 1, 1, 2], // 7
    [1, 2, 1, 2, 1, 2, 2, 1], // 8
    [2, 1, 1, 2, 1, 2, 2, 1], // 9
    [1, 2, 2, 1, 1, 2, 2, 1], // A
    [2, 1, 2, 1, 1, 2, 2, 1], // B
    [1, 2, 1, 2, 2, 1, 2, 1], // C
    [2, 1, 1, 2, 2, 1, 2, 1], // D
    [1, 2, 2, 1, 2, 1, 2, 1], // E
    [2, 1, 2, 1, 2, 1, 2, 1], // F
];
const PLESSEY_START: [u8; 8] = [2, 1, 2, 1, 1, 2, 2, 1];
const PLESSEY_TERM: [u8; 9] = [3, 2, 1, 2, 1, 1, 2, 1, 2];

fn plessey_crc_nibbles(digits: &[u8]) -> (u8, u8) {
    let n_bits = digits.len() * 4;
    let mut bits = vec![0u8; n_bits + 8];
    for (i, &d) in digits.iter().enumerate() {
        bits[i * 4] = d & 1;
        bits[i * 4 + 1] = (d >> 1) & 1;
        bits[i * 4 + 2] = (d >> 2) & 1;
        bits[i * 4 + 3] = (d >> 3) & 1;
    }
    for i in 0..n_bits {
        if bits[i] == 1 {
            for (j, &p) in PLESSEY_POLY.iter().enumerate() {
                bits[i + j] ^= p;
            }
        }
    }
    let mut crc = 0u32;
    for i in 0..8 {
        crc |= u32::from(bits[n_bits + i]) << i;
    }
    ((crc & 0x0F) as u8, ((crc >> 4) & 0x0F) as u8)
}

/// Encodes a `^BP` Plessey hexadecimal barcode with 8-bit CRC check nibbles.
pub fn encode_plessey(cfg: &Barcode1DConfig, data: &str) -> ZplResult<EncodedBarcode> {
    if data.is_empty() {
        return Err(ZplError::BackendError(
            "Plessey payload must not be empty".into(),
        ));
    }
    let upper = data.to_ascii_uppercase();
    let mut digits = Vec::with_capacity(upper.len());
    for c in upper.chars() {
        let v = match c {
            '0'..='9' => c as u8 - b'0',
            'A'..='F' => c as u8 - b'A' + 10,
            _ => {
                return Err(ZplError::BackendError(format!(
                    "Plessey invalid character {c:?} (allowed: 0-9, A-F)"
                )));
            }
        };
        digits.push(v);
    }

    let (c1, c2) = plessey_crc_nibbles(&digits);
    let mut runs = Vec::with_capacity((digits.len() + 4) * 8 + 9);
    for &w in &PLESSEY_START {
        runs.push(f32::from(w));
    }
    for &d in digits.iter().chain([c1, c2].iter()) {
        for &w in &PLESSEY_PATTERNS[d as usize] {
            runs.push(f32::from(w));
        }
    }
    for &w in &PLESSEY_TERM {
        runs.push(f32::from(w));
    }

    let (bars, total_modules) = runs_to_linear_bars(&runs);
    let hri = HriSpec::from_config(
        upper,
        cfg.interpretation_line,
        cfg.interpretation_line_above,
        cfg.orientation,
    );
    Ok(EncodedBarcode {
        geometry: BarcodeGeometry::Linear {
            bars,
            total_modules,
            guard_extend: false,
        },
        hri,
    })
}

// ---------------------------------------------------------------------------
// ^BS — UPC/EAN 2- and 5-digit Supplemental Extensions
// ---------------------------------------------------------------------------

const EAN_L_PATTERNS: [[bool; 7]; 10] = [
    [false, false, false, true, true, false, true], // 0
    [false, false, true, true, false, false, true], // 1
    [false, false, true, false, false, true, true], // 2
    [false, true, true, true, true, false, true],   // 3
    [false, true, false, false, false, true, true], // 4
    [false, true, true, false, false, false, true], // 5
    [false, true, false, true, true, true, true],   // 6
    [false, true, true, true, false, true, true],   // 7
    [false, true, true, false, true, true, true],   // 8
    [false, false, false, true, false, true, true], // 9
];

const EAN_G_PATTERNS: [[bool; 7]; 10] = [
    [false, true, false, false, true, true, true],   // 0
    [false, true, true, false, false, true, true],   // 1
    [false, false, true, true, false, true, true],   // 2
    [false, true, false, false, false, false, true], // 3
    [false, false, true, true, true, false, true],   // 4
    [false, true, true, true, false, false, true],   // 5
    [false, false, false, false, true, false, true], // 6
    [false, false, true, false, false, false, true], // 7
    [false, false, false, true, false, false, true], // 8
    [false, false, true, false, true, true, true],   // 9
];

const EAN2_PARITY: [[bool; 2]; 4] = [
    [false, false], // LL
    [false, true],  // LG
    [true, false],  // GL
    [true, true],   // GG
];

const EAN5_PARITY: [[bool; 5]; 10] = [
    [true, true, false, false, false], // GGLLL
    [true, false, true, false, false], // GLGLL
    [true, false, false, true, false], // GLLGL
    [true, false, false, false, true], // GLLLG
    [false, true, true, false, false], // LGGLL
    [false, false, true, true, false], // LLGGL
    [false, false, false, true, true], // LLLGG
    [false, true, false, true, false], // LGLGL
    [false, true, false, false, true], // LGLLG
    [false, false, true, false, true], // LLGLG
];

/// Encodes a `^BS` UPC/EAN 2-digit or 5-digit supplemental add-on barcode.
pub fn encode_ean_extension(cfg: &Barcode1DConfig, data: &str) -> ZplResult<EncodedBarcode> {
    let digits: Vec<u8> = data
        .bytes()
        .filter(u8::is_ascii_digit)
        .map(|b| b - b'0')
        .collect();

    let parities: &[bool] = match digits.len() {
        2 => {
            let val = usize::from(digits[0]) * 10 + usize::from(digits[1]);
            &EAN2_PARITY[val % 4]
        }
        5 => {
            let sum = usize::from(digits[0] + digits[2] + digits[4]) * 3
                + usize::from(digits[1] + digits[3]) * 9;
            &EAN5_PARITY[sum % 10]
        }
        len => {
            return Err(ZplError::BackendError(format!(
                "UPC/EAN extension (^BS) must be 2 or 5 digits, got {len}"
            )));
        }
    };

    let mut modules = Vec::with_capacity(4 + digits.len() * 9);
    // Start guard: `1011`
    modules.extend_from_slice(&[true, false, true, true]);
    for (i, (&d, &is_g)) in digits.iter().zip(parities.iter()).enumerate() {
        if i > 0 {
            // Delineator: `01`
            modules.extend_from_slice(&[false, true]);
        }
        let pat = if is_g {
            &EAN_G_PATTERNS[d as usize]
        } else {
            &EAN_L_PATTERNS[d as usize]
        };
        modules.extend_from_slice(pat);
    }

    let (bars, total_modules) = bits_to_linear_bars(&modules);
    let hri_text: String = digits.iter().map(|&d| (b'0' + d) as char).collect();
    let hri = HriSpec::from_config(
        hri_text,
        cfg.interpretation_line,
        cfg.interpretation_line_above,
        cfg.orientation,
    );
    Ok(EncodedBarcode {
        geometry: BarcodeGeometry::Linear {
            bars,
            total_modules,
            guard_extend: false,
        },
        hri,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn c128_cfg(mode: char) -> Code128Config {
        Code128Config {
            orientation: 'N',
            height: 80,
            module_width: 2,
            ratio: 3.0,
            interpretation_line: 'Y',
            interpretation_line_above: 'N',
            check_digit: 'N',
            mode,
        }
    }

    fn b1d_cfg(kind: crate::engine::Barcode1DKind) -> Barcode1DConfig {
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
    fn code128_gs1_invocations_and_checksum() {
        // Start C + FNC1 + 01 + 123456 + Switch B + AB + Switch A + CR
        let enc = encode_code128(&c128_cfg('N'), ">;>801123456>6AB>578>7").unwrap();
        let BarcodeGeometry::Linear { total_modules, .. } = enc.geometry else {
            panic!("expected Linear geometry");
        };
        assert!(total_modules > 0.0);
        // Invocation tokens must be stripped from HRI.
        assert_eq!(enc.hri.unwrap().text, "01123456AB78");

        // UCC Case mode ('U') pads/computes Mod-10 check digit (20 digits total).
        let ucc = encode_code128(&c128_cfg('U'), "0001234567890123456").unwrap();
        assert_eq!(ucc.hri.as_ref().unwrap().text.len(), 20);
        let BarcodeGeometry::Linear { total_modules, .. } = ucc.geometry else {
            panic!("expected Linear");
        };
        // Start C (11) + FNC1 (11) + 10 pairs (110) + check (11) + stop (13) = 156 modules.
        assert_eq!(total_modules as u32, 156);

        // Literal `>>` escape preserved in HRI.
        let esc = encode_code128(&c128_cfg('N'), "A>>B").unwrap();
        assert_eq!(esc.hri.unwrap().text, "A>B");

        // Auto mode ('A') picks subset C for long digit runs -> narrower than subset B.
        let manual = encode_code128(&c128_cfg('N'), "123456789012").unwrap();
        let auto = encode_code128(&c128_cfg('A'), "123456789012").unwrap();
        let width_of = |e: EncodedBarcode| match e.geometry {
            BarcodeGeometry::Linear { total_modules, .. } => total_modules,
            _ => unreachable!(),
        };
        assert!(width_of(auto) < width_of(manual));
    }

    #[test]
    fn code128_mode_d_prepends_fnc1() {
        let auto = encode_code128(&c128_cfg('A'), "01123456789012").unwrap();
        let mode_d = encode_code128(&c128_cfg('D'), "01123456789012").unwrap();
        let width_of = |e: EncodedBarcode| match e.geometry {
            BarcodeGeometry::Linear { total_modules, .. } => total_modules,
            _ => unreachable!(),
        };
        // Mode D adds exactly one FNC1 codeword (11 modules).
        assert_eq!((width_of(mode_d) - width_of(auto)) as u32, 11);
    }

    #[test]
    fn code11_check_digits_match_zpl() {
        // e='N' -> 2 check digits (C + K), e='Y' -> 1 check digit (C only).
        let mut cfg_1 = b1d_cfg(crate::engine::Barcode1DKind::Code11);
        cfg_1.check_digit = 'Y';
        let mut cfg_2 = cfg_1;
        cfg_2.check_digit = 'N';

        let one = encode_code11(&cfg_1, "123-45").unwrap();
        let two = encode_code11(&cfg_2, "123-45").unwrap();
        let w = |e: EncodedBarcode| match e.geometry {
            BarcodeGeometry::Linear { total_modules, .. } => total_modules,
            _ => unreachable!(),
        };
        assert!(w(two) > w(one));
    }

    #[test]
    fn postnet_and_planet_are_inverted() {
        let pn = encode_postnet(&b1d_cfg(crate::engine::Barcode1DKind::Postnet), "12345").unwrap();
        let pl = encode_planet(&b1d_cfg(crate::engine::Barcode1DKind::Planet), "12345").unwrap();
        let (
            BarcodeGeometry::Postal { bars: pn_b, .. },
            BarcodeGeometry::Postal { bars: pl_b, .. },
        ) = (pn.geometry, pl.geometry)
        else {
            panic!("expected Postal");
        };
        assert_eq!(pn_b.len(), 32);
        assert_eq!(pl_b.len(), 32);
        // Integer-rounded dot pitch at mw=2: round(2.4 * 2) = 5 dots (2.5 modules), total 157px.
        let BarcodeGeometry::Postal {
            bars: _,
            total_width_modules,
        } = &encode_postnet(
            &Barcode1DConfig {
                module_width: 2,
                ..b1d_cfg(crate::engine::Barcode1DKind::Postnet)
            },
            "12345",
        )
        .unwrap()
        .geometry
        else {
            panic!("expected Postal");
        };
        assert!((pn_b[1].x_modules - pn_b[0].x_modules - 2.5).abs() < 1e-4);
        assert!((*total_width_modules * 2.0 - 157.0).abs() < 1e-3);
        // Frame bars are always full; every inner data/check bar is inverted.
        assert_eq!(pn_b[0].height, PostalBarHeight::Full);
        assert_eq!(pl_b[0].height, PostalBarHeight::Full);
        for i in 1..31 {
            assert_ne!(pn_b[i].height, pl_b[i].height);
        }
    }

    #[test]
    fn msi_honors_print_check_digit() {
        let mut cfg = b1d_cfg(crate::engine::Barcode1DKind::Msi);
        cfg.check_digit = 'B'; // single Mod-10
        cfg.print_check_digit = 'Y';
        assert_eq!(
            encode_msi(&cfg, "123456").unwrap().hri.unwrap().text,
            "1234566"
        );

        cfg.print_check_digit = 'N';
        assert_eq!(
            encode_msi(&cfg, "123456").unwrap().hri.unwrap().text,
            "123456"
        );
    }

    #[test]
    fn plessey_crc_and_logmars_check() {
        assert_eq!(
            plessey_crc_nibbles(&[1, 2, 3, 4]),
            plessey_crc_nibbles(&[1, 2, 3, 4])
        );
        assert_eq!(plessey_crc_nibbles(&[1, 2, 3, 4, 10, 11]), (13, 1));
        let pl = encode_plessey(&b1d_cfg(crate::engine::Barcode1DKind::Plessey), "1234AB").unwrap();
        let BarcodeGeometry::Linear {
            bars,
            total_modules,
            ..
        } = pl.geometry
        else {
            panic!("expected Linear");
        };
        // START (12) + 8 nibbles * 12 (96) + TERM (15) = 123 modules (246px at mw=2), 41 bars.
        assert_eq!(bars.len(), 41);
        assert_eq!(total_modules as u32, 123);
        assert!(encode_plessey(&b1d_cfg(crate::engine::Barcode1DKind::Plessey), "1A2F").is_ok());
        assert!(encode_plessey(&b1d_cfg(crate::engine::Barcode1DKind::Plessey), "12G").is_err());

        let lm = encode_logmars(&b1d_cfg(crate::engine::Barcode1DKind::Logmars), "CODE39").unwrap();
        let expected_check = code39_mod43_check("CODE39").unwrap();
        assert_eq!(lm.hri.unwrap().text, format!("CODE39{expected_check}"));
    }

    #[test]
    fn ean_extensions_2_and_5_digit() {
        let cfg = b1d_cfg(crate::engine::Barcode1DKind::Extension25);
        let e2 = encode_ean_extension(&cfg, "42").unwrap();
        let BarcodeGeometry::Linear {
            total_modules: w2, ..
        } = e2.geometry
        else {
            panic!("expected Linear");
        };
        // 4 (start) + 7 + 2 (sep) + 7 = 20 modules.
        assert_eq!(w2 as u32, 20);

        let e5 = encode_ean_extension(&cfg, "51999").unwrap();
        let BarcodeGeometry::Linear {
            total_modules: w5, ..
        } = e5.geometry
        else {
            panic!("expected Linear");
        };
        // 4 (start) + 5*7 + 4*2 (sep) = 47 modules.
        assert_eq!(w5 as u32, 47);

        assert!(encode_ean_extension(&cfg, "123").is_err());
    }

    #[test]
    fn industrial_and_standard_2of5_encode() {
        let mut cfg_i = b1d_cfg(crate::engine::Barcode1DKind::Industrial2of5);
        cfg_i.ratio = 2.0;
        let mut cfg_s = b1d_cfg(crate::engine::Barcode1DKind::Standard2of5);
        cfg_s.ratio = 2.0;
        let ind = encode_industrial_2of5(&cfg_i, "123456").unwrap();
        let std25 = encode_standard_2of5(&cfg_s, "123456").unwrap();
        let (
            BarcodeGeometry::Linear {
                bars: ind_bars,
                total_modules: ind_w,
                ..
            },
            BarcodeGeometry::Linear {
                bars: std_bars,
                total_modules: std_w,
                ..
            },
        ) = (ind.geometry, std25.geometry)
        else {
            panic!("expected Linear");
        };
        // Industrial 2 of 5: 36 bars, 87 modules (174px at mw=2).
        assert_eq!(ind_bars.len(), 36);
        assert_eq!(ind_w as u32, 87);
        // Standard 2 of 5 (^BJ): 34 bars, 80 modules (160px at mw=2).
        assert_eq!(std_bars.len(), 34);
        assert_eq!(std_w as u32, 80);
    }
}
