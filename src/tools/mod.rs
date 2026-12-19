//! High-level decoding and data manipulation utilities for ZPL assets.

use crate::{ZplError, ZplResult};
#[cfg(any(feature = "png", feature = "pdf"))]
use image::GenericImageView;

pub(crate) const MAX_DECODED_SIZE: usize = 10 * 1024 * 1024;

/// Compression/encoding strategy for ZPL graphic payloads (`^GF` / `~DG`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GraphicCompression {
    /// Raw ASCII hexadecimal nibbles without Zebra RLE expansion.
    AsciiHex,
    /// Zebra ASCII hexadecimal with RLE repeat characters (`G`–`Y`, `g`–`z`, `:`, `,`, `!`).
    ZebraRle,
    /// Raw binary bytes (`^GFB`).
    Binary,
    /// Base64-encoded bitmap prefixed with `:B64:` and optional trailing `:CRC16`.
    B64,
    /// Zlib-compressed Base64 bitmap prefixed with `:Z64:` and optional trailing `:CRC16`.
    Z64,
}

impl GraphicCompression {
    /// Selects the decoding strategy from an optional `^GF` compression type and payload prefix.
    pub fn detect(compression_type: Option<char>, data: &str) -> Self {
        if compression_type.map(|c| c.to_ascii_uppercase()) == Some('B') {
            return Self::Binary;
        }
        let trimmed = data.trim_start();
        if trimmed.starts_with(":Z64:") || trimmed.starts_with(":z64:") {
            Self::Z64
        } else if trimmed.starts_with(":B64:") || trimmed.starts_with(":b64:") {
            Self::B64
        } else {
            Self::ZebraRle
        }
    }
}

fn reserve_decoded(output: &mut Vec<u8>, additional: usize) -> ZplResult<usize> {
    let size = output
        .len()
        .checked_add(additional)
        .filter(|&size| size <= MAX_DECODED_SIZE)
        .ok_or_else(|| ZplError::SecurityLimitExceeded("Decoded bitmap exceeds 10 MiB".into()))?;
    output.try_reserve(additional).map_err(|error| {
        ZplError::SecurityLimitExceeded(format!("Cannot allocate decoded bitmap: {error}"))
    })?;
    Ok(size)
}

/// Computes CRC-16/CCITT (XMODEM: polynomial `0x1021`, init `0x0000`, no reflect/xor).
///
/// Zebra computes this checksum over the Base64 ASCII payload for `:Z64:` and `:B64:` graphics.
#[cfg_attr(not(any(feature = "png", feature = "pdf")), allow(dead_code))]
pub(crate) fn crc16_xmodem(data: &[u8]) -> u16 {
    let mut crc: u16 = 0;
    for &byte in data {
        crc ^= u16::from(byte) << 8;
        for _ in 0..8 {
            if crc & 0x8000 != 0 {
                crc = (crc << 1) ^ 0x1021;
            } else {
                crc <<= 1;
            }
        }
    }
    crc
}

/// Strips the `:Z64:`/`:B64:` prefix and parses an optional trailing `:HHHH` CRC-16.
#[cfg_attr(not(any(feature = "png", feature = "pdf")), allow(dead_code))]
fn split_b64_payload_and_crc(data: &str, prefix_len: usize) -> ZplResult<(String, Option<u16>)> {
    let body = &data.trim()[prefix_len..];
    let (raw_b64, expected_crc) = match body.rfind(':') {
        Some(pos) => {
            let crc_str = body[pos + 1..].trim();
            if crc_str.is_empty() {
                (&body[..pos], None)
            } else {
                if !crc_str.len().eq(&4) || !crc_str.bytes().all(|b| b.is_ascii_hexdigit()) {
                    return Err(ZplError::ImageError(format!(
                        "Invalid graphic CRC-16 suffix: `{crc_str}`"
                    )));
                }
                let crc = u16::from_str_radix(crc_str, 16).map_err(|error| {
                    ZplError::ImageError(format!("Invalid graphic CRC-16 value: {error}"))
                })?;
                (&body[..pos], Some(crc))
            }
        }
        None => (body, None),
    };

    let cleaned: String = raw_b64
        .chars()
        .filter(|c| !c.is_ascii_whitespace())
        .collect();
    if cleaned.len() > MAX_DECODED_SIZE.div_ceil(3) * 4 {
        return Err(ZplError::SecurityLimitExceeded(
            "Encoded graphic payload exceeds 10 MiB limit".into(),
        ));
    }
    Ok((cleaned, expected_crc))
}

#[cfg(any(feature = "png", feature = "pdf"))]
fn decode_base64_with_crc(data: &str, prefix_len: usize, label: &str) -> ZplResult<Vec<u8>> {
    use base64::{Engine as _, engine::general_purpose};

    let (b64, expected_crc) = split_b64_payload_and_crc(data, prefix_len)?;
    if let Some(expected) = expected_crc {
        let actual = crc16_xmodem(b64.as_bytes());
        if actual != expected {
            return Err(ZplError::ImageError(format!(
                "{label} CRC-16 mismatch: expected {expected:04X}, got {actual:04X}"
            )));
        }
    }
    let decoded = general_purpose::STANDARD.decode(&b64).map_err(|error| {
        ZplError::ImageError(format!("Failed to decode {label} base64 payload: {error}"))
    })?;
    if decoded.len() > MAX_DECODED_SIZE {
        return Err(ZplError::SecurityLimitExceeded(
            "Decoded graphic exceeds 10 MiB".into(),
        ));
    }
    Ok(decoded)
}

/// Decodes a ZPL graphic payload using the specified compression strategy.
pub fn decode_with_strategy(
    strategy: GraphicCompression,
    data: &str,
    bytes_per_row: usize,
) -> ZplResult<Vec<u8>> {
    match strategy {
        GraphicCompression::AsciiHex => decode_ascii_hex(data),
        GraphicCompression::ZebraRle => zpl_decode(data, bytes_per_row),
        GraphicCompression::Binary => decode_binary(data),
        GraphicCompression::B64 => decode_b64(data),
        GraphicCompression::Z64 => decode_z64(data),
    }
}

/// Detects the graphic compression strategy and decodes the payload.
pub fn decode_graphic(
    compression_type: Option<char>,
    data: &str,
    bytes_per_row: usize,
) -> ZplResult<Vec<u8>> {
    let strategy = GraphicCompression::detect(compression_type, data);
    decode_with_strategy(strategy, data, bytes_per_row)
}

/// Decodes raw ASCII hexadecimal nibbles without Zebra RLE compression.
fn decode_ascii_hex(data: &str) -> ZplResult<Vec<u8>> {
    let mut output = Vec::new();
    let mut high_nibble: Option<u8> = None;

    for ch in data.chars() {
        if ch.is_ascii_whitespace() {
            continue;
        }
        let value = ch
            .to_digit(16)
            .ok_or_else(|| ZplError::ImageError(format!("Invalid ASCII hex digit: {ch}")))?
            as u8;
        if let Some(high) = high_nibble.take() {
            reserve_decoded(&mut output, 1)?;
            output.push((high << 4) | value);
        } else {
            high_nibble = Some(value);
        }
    }

    if let Some(high) = high_nibble {
        reserve_decoded(&mut output, 1)?;
        output.push(high << 4);
    }

    Ok(output)
}

/// Decodes raw binary `^GFB` bitmap bytes.
fn decode_binary(data: &str) -> ZplResult<Vec<u8>> {
    let bytes = data.as_bytes();
    if bytes.len() > MAX_DECODED_SIZE {
        return Err(ZplError::SecurityLimitExceeded(
            "Decoded bitmap exceeds 10 MiB".into(),
        ));
    }
    Ok(bytes.to_vec())
}

/// Decodes a `:B64:` Base64 bitmap payload with optional CRC-16/XMODEM validation.
#[cfg(any(feature = "png", feature = "pdf"))]
fn decode_b64(data: &str) -> ZplResult<Vec<u8>> {
    decode_base64_with_crc(data, 5, ":B64:")
}

#[cfg(not(any(feature = "png", feature = "pdf")))]
fn decode_b64(_data: &str) -> ZplResult<Vec<u8>> {
    Err(ZplError::ImageError(
        ":B64: graphic decoding requires the `png` or `pdf` feature (base64)".into(),
    ))
}

/// Decodes a `:Z64:` zlib-compressed Base64 bitmap payload with optional CRC-16/XMODEM validation.
#[cfg(feature = "pdf")]
fn decode_z64(data: &str) -> ZplResult<Vec<u8>> {
    use std::io::Read;

    let compressed = decode_base64_with_crc(data, 5, ":Z64:")?;
    let mut decoder = flate2::read::ZlibDecoder::new(compressed.as_slice());
    let mut decoded = Vec::new();
    decoder
        .by_ref()
        .take((MAX_DECODED_SIZE as u64) + 1)
        .read_to_end(&mut decoded)
        .map_err(|error| {
            ZplError::ImageError(format!("Failed to decompress :Z64: data: {error}"))
        })?;
    if decoded.len() > MAX_DECODED_SIZE {
        return Err(ZplError::SecurityLimitExceeded(
            "Decompressed :Z64: bitmap exceeds 10 MiB".into(),
        ));
    }
    Ok(decoded)
}

#[cfg(not(feature = "pdf"))]
fn decode_z64(_data: &str) -> ZplResult<Vec<u8>> {
    Err(ZplError::ImageError(
        ":Z64: graphic decoding requires the `pdf` feature (flate2)".into(),
    ))
}

/// Decodes ZPL compressed image data, typically used in the `^GF` (Graphic Field) command.
///
/// This function handles:
/// - Hexadecimal nibbles.
/// - Repeat characters: `G..Y` (1..19) and `g..z` (20..400).
/// - Special row markers: `:` (repeat previous row), `,` (fill rest of row with 0x00), and `!` (fill rest of row with 0xFF).
/// - Repeat counts preceding `:`, `,`, or `!`.
///
/// # Arguments
/// * `encoded_str` - The ZPL-encoded string.
/// * `bytes_per_row` - The number of bytes in a single row of the image.
///
/// # Errors
/// Returns an error for invalid data, a zero row size, allocation failure, or
/// decoded data exceeding 10 MiB. No partial bitmap is returned on failure.
pub fn zpl_decode(encoded_str: &str, bytes_per_row: usize) -> ZplResult<Vec<u8>> {
    if bytes_per_row == 0 {
        return Err(ZplError::ImageError(
            "Bitmap row size must be positive".into(),
        ));
    }
    if bytes_per_row > MAX_DECODED_SIZE {
        return Err(ZplError::SecurityLimitExceeded(
            "Bitmap row exceeds 10 MiB".into(),
        ));
    }

    let mut output = Vec::new();
    let mut multiplier = 0usize;
    let mut high_nibble = None;
    let mut last_was_row_terminator = false;

    for c in encoded_str.chars() {
        match c {
            'G'..='Y' | 'g'..='z' => {
                let repeat = if c.is_ascii_uppercase() {
                    c as usize - 'G' as usize + 1
                } else {
                    (c as usize - 'g' as usize + 1) * 20
                };
                multiplier = multiplier.checked_add(repeat).ok_or_else(|| {
                    ZplError::SecurityLimitExceeded("Bitmap repeat count overflow".into())
                })?;
            }
            ':' => {
                if let Some(high) = high_nibble.take() {
                    reserve_decoded(&mut output, 1)?;
                    output.push(high << 4);
                }

                let current_row_pos = output.len() % bytes_per_row;
                let total_repeats = multiplier.max(1);
                let mut repeats_done = 0;
                if current_row_pos > 0 {
                    let missing = bytes_per_row - current_row_pos;
                    let current_row_start = output.len() - current_row_pos;
                    let size = reserve_decoded(&mut output, missing)?;
                    if current_row_start >= bytes_per_row {
                        let previous = current_row_start - bytes_per_row;
                        output.extend_from_within(
                            previous + current_row_pos..previous + bytes_per_row,
                        );
                    } else {
                        output.resize(size, 0);
                    }
                    repeats_done = 1;
                }

                let remaining = total_repeats - repeats_done;
                let additional = bytes_per_row.checked_mul(remaining).ok_or_else(|| {
                    ZplError::SecurityLimitExceeded("Bitmap repeat size overflow".into())
                })?;
                let size = reserve_decoded(&mut output, additional)?;
                if output.len() >= bytes_per_row {
                    let end = output.len();
                    let start = end - bytes_per_row;
                    for _ in 0..remaining {
                        output.extend_from_within(start..end);
                    }
                } else {
                    output.resize(size, 0);
                }
                multiplier = 0;
                last_was_row_terminator = true;
            }
            c if c.is_ascii_hexdigit() => {
                let value = c
                    .to_digit(16)
                    .ok_or_else(|| ZplError::ImageError(format!("Invalid bitmap hex digit: {c}")))?
                    as u8;
                let count = multiplier.max(1);
                let nibbles = count
                    .checked_add(usize::from(high_nibble.is_some()))
                    .ok_or_else(|| {
                        ZplError::SecurityLimitExceeded("Bitmap repeat count overflow".into())
                    })?;
                reserve_decoded(&mut output, nibbles / 2)?;
                for _ in 0..count {
                    if let Some(high) = high_nibble.take() {
                        output.push((high << 4) | value);
                    } else {
                        high_nibble = Some(value);
                    }
                }
                multiplier = 0;
                last_was_row_terminator = false;
            }
            ',' | '!' => {
                let fill = if c == ',' { 0 } else { 0xFF };
                if let Some(high) = high_nibble.take() {
                    reserve_decoded(&mut output, 1)?;
                    output.push((high << 4) | (fill & 0x0F));
                }
                let row_pos = output.len() % bytes_per_row;
                if multiplier > 0 {
                    let mut repeats_done = 0usize;
                    if row_pos != 0 {
                        let missing = bytes_per_row - row_pos;
                        let size = reserve_decoded(&mut output, missing)?;
                        output.resize(size, fill);
                        repeats_done = 1;
                    } else if last_was_row_terminator || output.is_empty() {
                        let size = reserve_decoded(&mut output, bytes_per_row)?;
                        output.resize(size, fill);
                        repeats_done = 1;
                    }
                    let remaining = multiplier.saturating_sub(repeats_done);
                    if remaining > 0 {
                        let additional = bytes_per_row.checked_mul(remaining).ok_or_else(|| {
                            ZplError::SecurityLimitExceeded("Bitmap repeat size overflow".into())
                        })?;
                        let size = reserve_decoded(&mut output, additional)?;
                        output.resize(size, fill);
                    }
                } else {
                    let padding = if row_pos != 0 {
                        bytes_per_row - row_pos
                    } else if last_was_row_terminator || output.is_empty() {
                        bytes_per_row
                    } else {
                        0
                    };
                    let size = reserve_decoded(&mut output, padding)?;
                    output.resize(size, fill);
                }
                multiplier = 0;
                last_was_row_terminator = true;
            }
            c if c.is_ascii_whitespace() => {}
            _ => {
                return Err(ZplError::ImageError(format!(
                    "Invalid bitmap data character: {c}"
                )));
            }
        }
    }

    if multiplier != 0 {
        return Err(ZplError::ImageError(
            "Bitmap repeat count has no following data".into(),
        ));
    }
    if let Some(high) = high_nibble {
        reserve_decoded(&mut output, 1)?;
        output.push(high << 4);
    }
    Ok(output)
}

/// Encodes raw image bytes into a ZPL-compatible hexadecimal string for use with the `^GF` command.
///
/// Converts common image formats (PNG, JPEG, etc.) to a 1-bpp monochrome bitmap and applies
/// Zebra's ASCII RLE compression (`G`–`Y` / `g`–`z`) directly over nibbles without intermediate
/// string or `Vec<char>` allocations.
#[cfg(any(feature = "png", feature = "pdf"))]
pub fn zpl_encode(image_bytes: &[u8]) -> ZplResult<(String, usize, usize)> {
    let img = image::load_from_memory(image_bytes)
        .map_err(|e| ZplError::ImageError(format!("Failed to load image from bytes: {}", e)))?;

    let (width, height) = img.dimensions();
    let luma_img = img.to_luma8();
    let bytes_per_row = (width as usize).div_ceil(8);
    let total_bytes = bytes_per_row * height as usize;
    let mut bitmap = vec![0u8; total_bytes];

    for (y, row) in luma_img.rows().enumerate() {
        let row_offset = y * bytes_per_row;
        for (x, pixel) in row.enumerate() {
            // In ZPL ^GF: 1 is black, 0 is white.
            if pixel.0[0] < 128 {
                let byte_idx = row_offset + (x / 8);
                let bit_idx = 7 - (x % 8);
                bitmap[byte_idx] |= 1 << bit_idx;
            }
        }
    }

    const HEX_UPPER: &[u8; 16] = b"0123456789ABCDEF";
    let total_nibbles = bitmap.len() * 2;
    let nibble_at = |idx: usize| -> u8 {
        let b = bitmap[idx >> 1];
        if idx & 1 == 0 { b >> 4 } else { b & 0x0F }
    };

    let mut encoded = String::new();
    let mut i = 0;
    while i < total_nibbles {
        let cur = nibble_at(i);
        let mut count = 1usize;
        while i + count < total_nibbles && nibble_at(i + count) == cur && count < 400 {
            count += 1;
        }

        if count > 1 {
            let mut remaining = count;
            while remaining >= 20 {
                let factor = (remaining / 20).min(20);
                encoded.push((b'g' + (factor as u8) - 1) as char);
                remaining -= factor * 20;
            }
            if remaining > 0 {
                encoded.push((b'G' + (remaining as u8) - 1) as char);
            }
        }
        encoded.push(HEX_UPPER[cur as usize] as char);
        i += count;
    }

    Ok((encoded, total_bytes, bytes_per_row))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn zpl_decode_respects_repeat_before_comma_and_bang() {
        // 2 bytes/row: `H,` = 2 zero rows = 4 zero bytes; `G!` = 1 full row of 0xFF = 2 bytes.
        let decoded = zpl_decode("H,G!", 2).unwrap();
        assert_eq!(decoded, vec![0x00, 0x00, 0x00, 0x00, 0xFF, 0xFF]);

        // After partial row, `H,` finishes current row and adds 1 more zero row.
        let partial = zpl_decode("AAH,", 2).unwrap();
        assert_eq!(partial, vec![0xAA, 0x00, 0x00, 0x00]);

        // Normal row terminator `AA00,` with no multiplier must not add an extra row.
        let exact = zpl_decode("AA00,", 2).unwrap();
        assert_eq!(exact, vec![0xAA, 0x00]);
    }

    #[cfg(any(feature = "png", feature = "pdf"))]
    #[test]
    fn decode_b64_with_and_without_crc() {
        use base64::{Engine as _, engine::general_purpose};
        let raw = vec![0xDE, 0xAD, 0xBE, 0xEF];
        let b64 = general_purpose::STANDARD.encode(&raw);
        let crc = crc16_xmodem(b64.as_bytes());
        assert_eq!(
            decode_graphic(None, &format!(":B64:{b64}:{crc:04X}"), 2).unwrap(),
            raw
        );
        assert_eq!(
            decode_graphic(None, &format!(":B64:{b64}"), 2).unwrap(),
            raw
        );
        assert!(decode_graphic(None, &format!(":B64:{b64}:0000"), 2).is_err());
    }

    #[cfg(feature = "pdf")]
    #[test]
    fn decode_z64_with_crc() {
        use base64::{Engine as _, engine::general_purpose};
        use flate2::{Compression, write::ZlibEncoder};
        use std::io::Write;

        let raw = vec![0xAA, 0x55, 0xFF, 0x00, 0xAA, 0x55];
        let mut enc = ZlibEncoder::new(Vec::new(), Compression::default());
        enc.write_all(&raw).unwrap();
        let compressed = enc.finish().unwrap();
        let b64 = general_purpose::STANDARD.encode(&compressed);
        let crc = crc16_xmodem(b64.as_bytes());

        let decoded = decode_graphic(None, &format!(":Z64:{b64}:{crc:04X}"), 2).unwrap();
        assert_eq!(decoded, raw);
    }

    #[test]
    fn decode_binary_and_ascii_hex() {
        assert_eq!(decode_graphic(Some('B'), "AB", 2).unwrap(), b"AB");
        assert_eq!(
            decode_with_strategy(GraphicCompression::AsciiHex, "0F A5", 2).unwrap(),
            vec![0x0F, 0xA5]
        );
    }
}
