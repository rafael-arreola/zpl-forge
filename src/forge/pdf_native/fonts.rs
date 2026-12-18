//! Type0 / CIDFont (`Identity-H`) subsetting, CFF extraction, `/ToUnicode`
//! CMap generation, and font resource finalization for the native PDF backend.

use std::collections::HashMap;
use std::fmt::Write as FmtWrite;

use ab_glyph::Font;
use lopdf::{Document, Object, dictionary};
use subsetter::GlyphRemapper;

use crate::{ZplError, ZplResult};

use super::PdfNativeBackend;
use super::images::fnv1a_64;

/// Tracks glyph usage for one resolved font across all pages in the PDF.
pub(super) struct FontUsage {
    /// Numeric resource index emitted as `/F{resource_idx}` in content streams.
    pub(super) resource_idx: usize,
    /// Representative ZPL identifier that resolved to this font entry.
    pub(super) lookup_char: char,
    /// Remaps original font GIDs to contiguous subset GIDs (`.notdef` at GID 0).
    pub(super) remapper: GlyphRemapper,
    /// Maps subset GID → Unicode scalar value for `/ToUnicode`.
    pub(super) gid_to_unicode: HashMap<u16, char>,
}

/// Extracts the raw `CFF ` table slice from a standalone `OTTO` OpenType font.
pub(super) fn extract_cff_table(bytes: &[u8]) -> Option<&[u8]> {
    let header = bytes.get(..12)?;
    if &header[..4] != b"OTTO" {
        return None;
    }
    let table_count = u16::from_be_bytes([header[4], header[5]]) as usize;
    let records_end = 12usize.checked_add(table_count.checked_mul(16)?)?;
    let records = bytes.get(12..records_end)?;
    for record in records.as_chunks::<16>().0 {
        if &record[..4] == b"CFF " {
            let offset =
                u32::from_be_bytes([record[8], record[9], record[10], record[11]]) as usize;
            let length =
                u32::from_be_bytes([record[12], record[13], record[14], record[15]]) as usize;
            let end = offset.checked_add(length)?;
            return bytes.get(offset..end);
        }
    }
    None
}

/// Sanitizes a font name into a valid PDF Name token (ASCII, no whitespace or delimiters).
pub(super) fn sanitize_pdf_font_name(name: &str) -> String {
    let mut out = String::with_capacity(name.len());
    for b in name.bytes() {
        if b == b' ' {
            out.push('-');
        } else if (33..=126).contains(&b) && !b"()<>[]{}/%#".contains(&b) {
            out.push(b as char);
        }
    }
    if out.is_empty() {
        out.push_str("Font");
    }
    out
}

/// Computes a deterministic 6-letter uppercase subset tag (`A..=Z`) per ISO 32000-1 §9.6.4.
pub(super) fn subset_tag(font_name: &str, remapper: &GlyphRemapper) -> [u8; 6] {
    let mut h: u64 = fnv1a_64(font_name.as_bytes());
    for gid in remapper.remapped_gids() {
        for b in gid.to_le_bytes() {
            h ^= b as u64;
            h = h.wrapping_mul(0x0100_0000_01b3);
        }
    }
    let mut tag = [b'A'; 6];
    for slot in &mut tag {
        *slot = b'A' + (h % 26) as u8;
        h /= 26;
    }
    tag
}

/// Builds a per-font `/ToUnicode` CMap mapping `<new_gid_hex>` → `<utf16be_hex>`.
///
/// Handles both BMP code points and non-BMP UTF-16 surrogate pairs.
pub(super) fn build_font_tounicode_cmap(entries: &[(u16, char)]) -> Vec<u8> {
    let mut s = String::with_capacity(320 + entries.len() * 16);
    s.push_str(
        "/CIDInit /ProcSet findresource begin\n12 dict begin\nbegincmap\n\
         /CIDSystemInfo << /Registry (Adobe) /Ordering (UCS) /Supplement 0 >> def\n\
         /CMapName /Adobe-Identity-UCS def\n/CMapType 2 def\n\
         1 begincodespacerange\n<0000> <FFFF>\nendcodespacerange\n",
    );
    let mut utf16 = [0u16; 2];
    for chunk in entries.chunks(100) {
        let _ = writeln!(s, "{} beginbfchar", chunk.len());
        for &(gid, ch) in chunk {
            let units = ch.encode_utf16(&mut utf16);
            let _ = write!(s, "<{gid:04X}> <");
            for u in units {
                let _ = write!(s, "{u:04X}");
            }
            s.push_str(">\n");
        }
        s.push_str("endbfchar\n");
    }
    s.push_str("endcmap\nCMapName currentdict /CMap defineresource pop\nend\nend\n");
    s.into_bytes()
}

impl PdfNativeBackend {
    /// Subsets and embeds all used fonts as `Type0`/`CIDFont` (`Identity-H`)
    /// objects, returning the page `/Font` resource dictionary.
    pub(super) fn embed_fonts(&self, doc: &mut Document) -> ZplResult<lopdf::Dictionary> {
        let mut font_dict = lopdf::Dictionary::new();
        if self.font_order.is_empty() {
            return Ok(font_dict);
        }
        let fm = self
            .font_manager
            .as_ref()
            .ok_or_else(|| ZplError::FontError("Font manager not initialized".into()))?;

        for font_name in &self.font_order {
            let Some(usage) = self.used_fonts.get(font_name) else {
                continue;
            };
            let mut key_buf = [0u8; 4];
            let key = usage.lookup_char.encode_utf8(&mut key_buf);
            let (_, entry) = fm.resolve_font_entry(key).ok_or_else(|| {
                ZplError::FontError(format!("Font not found: {}", usage.lookup_char))
            })?;
            let meta = entry.pdf_meta.ok_or_else(|| {
                ZplError::FontError(format!(
                    "Font '{}' is not a supported standalone TrueType or OpenType/CFF font for PDF embedding",
                    font_name
                ))
            })?;

            let upem = meta.units_per_em as f64;
            if !upem.is_finite() || upem <= 0.0 {
                return Err(ZplError::FontError(
                    "Invalid font units-per-em value".into(),
                ));
            }
            let to_glyph_space = |v: f64| (v * 1000.0 / upem).round() as i64;

            let subset_bytes =
                subsetter::subset(&entry.bytes, 0, &usage.remapper).map_err(|e| {
                    ZplError::FontError(format!("Failed to subset font '{font_name}': {e:?}"))
                })?;

            let (cid_subtype, font_file_key, stream_dict, raw_font_bytes) = if meta.is_cff {
                if let Some(cff_slice) = extract_cff_table(&subset_bytes) {
                    (
                        "CIDFontType0",
                        "FontFile3",
                        dictionary! { "Subtype" => "CIDFontType0C" },
                        cff_slice,
                    )
                } else {
                    doc.version = "1.6".to_string();
                    (
                        "CIDFontType0",
                        "FontFile3",
                        dictionary! { "Subtype" => "OpenType" },
                        subset_bytes.as_slice(),
                    )
                }
            } else {
                (
                    "CIDFontType2",
                    "FontFile2",
                    dictionary! { "Length1" => subset_bytes.len() as i64 },
                    subset_bytes.as_slice(),
                )
            };

            let font_stream = self.make_stream(stream_dict, raw_font_bytes)?;
            let font_file_id = doc.add_object(font_stream);

            let sanitized = sanitize_pdf_font_name(font_name);
            let tag = subset_tag(&sanitized, &usage.remapper);
            let mut base_font_name = Vec::with_capacity(7 + sanitized.len());
            base_font_name.extend_from_slice(&tag);
            base_font_name.push(b'+');
            base_font_name.extend_from_slice(sanitized.as_bytes());

            let mut widths: Vec<Object> = Vec::with_capacity(usage.remapper.num_gids() as usize);
            for old_gid in usage.remapper.remapped_gids() {
                let adv = entry.font.h_advance_unscaled(ab_glyph::GlyphId(old_gid));
                let w = if adv.is_finite() {
                    to_glyph_space(adv as f64)
                } else {
                    0
                };
                widths.push(w.into());
            }
            let w_array: Vec<Object> = vec![0_i64.into(), Object::Array(widths)];

            let mut descriptor = dictionary! {
                "Type" => "FontDescriptor",
                "FontName" => Object::Name(base_font_name.clone()),
                "Flags" => meta.flags as i64,
                "FontBBox" => vec![
                    to_glyph_space(meta.bbox[0] as f64).into(),
                    to_glyph_space(meta.bbox[1] as f64).into(),
                    to_glyph_space(meta.bbox[2] as f64).into(),
                    to_glyph_space(meta.bbox[3] as f64).into(),
                ],
                "ItalicAngle" => meta.italic_angle,
                "Ascent" => to_glyph_space(meta.ascent as f64),
                "Descent" => to_glyph_space(meta.descent as f64),
                "CapHeight" => to_glyph_space(meta.cap_height as f64),
                "StemV" => meta.stem_v as i64,
            };
            descriptor.set(font_file_key, font_file_id);
            let descriptor_id = doc.add_object(descriptor);

            let mut cid_font = dictionary! {
                "Type" => "Font",
                "Subtype" => cid_subtype,
                "BaseFont" => Object::Name(base_font_name.clone()),
                "CIDSystemInfo" => dictionary! {
                    "Registry" => Object::string_literal("Adobe"),
                    "Ordering" => Object::string_literal("Identity"),
                    "Supplement" => 0_i64,
                },
                "FontDescriptor" => descriptor_id,
                "DW" => 1000_i64,
                "W" => w_array,
            };
            if !meta.is_cff {
                cid_font.set("CIDToGIDMap", "Identity");
            }
            let cid_font_id = doc.add_object(cid_font);

            let mut type0 = dictionary! {
                "Type" => "Font",
                "Subtype" => "Type0",
                "BaseFont" => Object::Name(base_font_name),
                "Encoding" => "Identity-H",
                "DescendantFonts" => vec![cid_font_id.into()],
            };
            if !usage.gid_to_unicode.is_empty() {
                let mut entries: Vec<(u16, char)> = usage
                    .gid_to_unicode
                    .iter()
                    .map(|(&gid, &ch)| (gid, ch))
                    .collect();
                entries.sort_unstable_by_key(|&(gid, _)| gid);
                let cmap_bytes = build_font_tounicode_cmap(&entries);
                let cmap_stream = self.make_stream(dictionary! {}, &cmap_bytes)?;
                let tounicode_id = doc.add_object(cmap_stream);
                type0.set("ToUnicode", tounicode_id);
            }

            let font_id = doc.add_object(type0);
            let res_name = format!("F{}", usage.resource_idx);
            font_dict.set(res_name.as_str(), font_id);
        }

        Ok(font_dict)
    }
}
