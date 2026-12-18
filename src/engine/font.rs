use std::borrow::Cow;
use std::collections::HashMap;
use std::path::Path;
use std::sync::{Arc, OnceLock};

use crate::{ZplError, ZplResult};
use ab_glyph::{Font, FontArc, PxScale, ScaleFont};

/// Default fallback font bytes embedded in the binary.
/// This guarantees the library runs on any OS/Platform without C dependencies.
const MONO_FONT_BYTES: &[u8] = include_bytes!("../assets/IosevkaTermSlab-Regular.ttf");

/// High-fidelity default scalable sans font embedded in the binary
/// (TeX Gyre Heros Condensed, a free Helvetica-metric clone derived from
/// URW Nimbus Sans). Used for font identifiers '0'-'9' and standard
/// scalable text fields.
const SANS_FONT_BYTES: &[u8] = include_bytes!("../assets/TeXGyreHerosCn-Bold.otf");

/// Default OCR-A font bytes embedded in the binary.
/// Used for font identifier 'H'.
const OCR_A_FONT_BYTES: &[u8] = include_bytes!("../assets/OCRA.ttf");

/// Default OCR-B font bytes embedded in the binary (Schwarz/Wagner free
/// digitization, distributed without limitation). Used for font identifier 'E'.
const OCR_B_FONT_BYTES: &[u8] = include_bytes!("../assets/OCRB.otf");

/// List of valid ZPL font identifiers (A-Z and 0-9).
const FONT_MAP: &[char] = &[
    'A', 'B', 'C', 'D', 'E', 'F', 'G', 'H', 'I', 'J', 'K', 'L', 'M', 'N', 'O', 'P', 'Q', 'R', 'S',
    'T', 'U', 'V', 'W', 'X', 'Y', 'Z', '0', '1', '2', '3', '4', '5', '6', '7', '8', '9',
];

/// Zebra scalable fonts (e.g. `^A0`): capital letters span ~73% of the `^A`
/// height with the cap top sitting exactly on the field origin.
///
/// Re-calibrated against Labelary by measuring rendered advance width for
/// `^A0` at heights 20/30/50/80/120: the previous 0.75 overshot reference
/// width by a uniform 2.5% once the `PxScale` normalization below was fixed.
const SCALABLE_CAP_RATIO: f32 = 0.7315;

/// Default `^A` height in dots when none was specified (ZPL font A default).
const DEFAULT_FONT_HEIGHT: u32 = 9;

/// Fallback cap height when a font has no 'H' outline, in em units.
const FALLBACK_CAP_RATIO: f32 = 0.7;

/// Geometry of a Zebra built-in bitmap font cell at 203 dpi, in dots.
///
/// `base_h`/`base_w` are the glyph matrix, `cell_w` is the horizontal advance
/// (matrix width + intercharacter gap) and `baseline` is the distance from the
/// cell top to the baseline, which equals the capital-letter height.
/// Values from the ZPL II programming guide font matrices.
struct BitmapCell {
    base_h: f32,
    base_w: f32,
    cell_w: f32,
    baseline: f32,
    /// `true` for Zebra proportional bitmap fonts (P-V), where `base_w` is the
    /// widest glyph box and horizontal advance varies per character.
    proportional: bool,
}

/// Zebra bitmap font matrices for fixed-width identifiers A-H and proportional
/// identifiers P-V. Other identifiers are treated as scalable fonts.
fn bitmap_cell(font_char: char) -> Option<BitmapCell> {
    let (base_h, base_w, cell_w, baseline, proportional) = match font_char {
        'A' => (9.0, 5.0, 6.0, 7.0, false),
        'B' => (11.0, 7.0, 9.0, 11.0, false),
        'C' | 'D' => (18.0, 10.0, 12.0, 14.0, false),
        'E' => (28.0, 15.0, 20.0, 23.0, false),
        'F' => (26.0, 13.0, 16.0, 21.0, false),
        'G' => (60.0, 40.0, 48.0, 48.0, false),
        'H' => (21.0, 13.0, 19.0, 21.0, false),
        // Zebra built-in proportional U-L-D fonts at 203 dpi (8 dpmm).
        'P' => (20.0, 18.0, 18.0, 16.0, true),
        'Q' => (28.0, 24.0, 24.0, 22.0, true),
        'R' => (35.0, 31.0, 31.0, 28.0, true),
        'S' => (40.0, 35.0, 35.0, 32.0, true),
        'T' => (48.0, 42.0, 42.0, 38.0, true),
        'U' => (59.0, 53.0, 53.0, 47.0, true),
        'V' => (80.0, 71.0, 71.0, 64.0, true),
        _ => return None,
    };
    Some(BitmapCell {
        base_h,
        base_w,
        cell_w,
        baseline,
        proportional,
    })
}

/// Applies font-specific text normalization before measuring or rendering.
///
/// Zebra built-in bitmap font `'B'` is uppercase-only.
pub(crate) fn normalize_font_text(font_char: char, text: &str) -> Cow<'_, str> {
    if font_char == 'B' && text.chars().any(char::is_lowercase) {
        Cow::Owned(text.to_uppercase())
    } else {
        Cow::Borrowed(text)
    }
}

/// Normalization metrics extracted once per registered font, in font units.
#[derive(Debug, Clone, Copy)]
struct FontMetrics {
    /// Units per em.
    units_per_em: f32,
    /// `ascent - descent` (what an `ab_glyph::PxScale` maps to its `y` value).
    height_unscaled: f32,
    /// Capital-letter height, measured from the 'H' outline.
    cap_height: f32,
    /// Representative advance width (digit '0'), used to fit monospace cells.
    advance: f32,
}

impl FontMetrics {
    fn from_font(font: &FontArc) -> Self {
        let units_per_em = font.units_per_em().unwrap_or(1000.0);
        // Outline bounds come in screen-style order (min.y holds the glyph
        // top in font units), so take the larger of the two y values.
        let cap_height = font
            .outline(font.glyph_id('H'))
            .map(|o| o.bounds.min.y.max(o.bounds.max.y))
            .filter(|&v| v > 0.0)
            .unwrap_or(units_per_em * FALLBACK_CAP_RATIO);
        let advance = font.h_advance_unscaled(font.glyph_id('0'));
        let advance = if advance > 0.0 {
            advance
        } else {
            units_per_em * 0.5
        };
        Self {
            units_per_em,
            height_unscaled: font.height_unscaled(),
            cap_height,
            advance,
        }
    }
}

/// Resolved scaling for one ZPL text field, in dots.
///
/// Both backends must consume this instead of building an `ab_glyph::PxScale`
/// from the raw `^A` parameters: `PxScale` maps `ascent - descent` (not the
/// em) to its `y` value, which shrinks glyphs and misplaces the baseline.
#[derive(Debug, Clone, Copy)]
pub(crate) struct TextLayout {
    /// Rasterization scale for `ab_glyph`/`imageproc`.
    pub px: PxScale,
    /// Horizontal offset in dots applied to the glyph origin so monospace
    /// bitmap fonts (A-H) center each glyph inside its `base_w` matrix rather
    /// than its full `cell_w` advance, matching Zebra/Labelary positioning.
    #[cfg(any(feature = "png", feature = "pdf"))]
    pub x_offset: f32,
    /// Distance from the top of the ZPL character cell to the baseline.
    /// Capital letters render from the cell top down to this line.
    #[cfg(any(feature = "png", feature = "pdf"))]
    pub baseline: f32,
    /// Em size in dots, horizontal (vector backends: PDF text matrix).
    #[cfg(feature = "pdf")]
    pub em_x: f32,
    /// Em size in dots, vertical.
    #[cfg(feature = "pdf")]
    pub em_y: f32,
    /// Total character-cell height in dots (rotation anchors, reverse boxes).
    #[cfg(any(feature = "png", feature = "pdf"))]
    pub cell_h: f32,
}

/// Interpretation-line geometry for 1-D barcodes, as
/// `(font, height, width, gap)` in dots.
///
/// Zebra draws the interpretation line in built-in bitmap font A magnified by
/// the module width, not in the scalable font: at `^BY2` the digits measure 14
/// dots of cap height (7 x 2) on a 12-dot advance (6 x 2), and at `^BY5` 35-36
/// dots tall, both matching Labelary. The baseline sits a fixed 6 dots below
/// the bars regardless of module width.
///
/// Returning the font A cell dimensions lets [`FontManager::text_layout`]
/// recover a magnification of exactly `module_width`.
#[cfg(any(feature = "png", feature = "pdf"))]
pub(crate) fn interpretation_metrics(module_width: u32) -> (char, u32, u32, u32) {
    let mag = module_width.max(1);
    let cell = bitmap_cell('A').expect("font A has a bitmap cell");
    (
        'A',
        cell.base_h as u32 * mag,
        cell.base_w as u32 * mag,
        INTERPRETATION_GAP,
    )
}

/// Vertical gap in dots between the bottom of the bars and the top of the
/// interpretation line. Measured constant across `^BY` module widths.
#[cfg(any(feature = "png", feature = "pdf"))]
const INTERPRETATION_GAP: u32 = 6;

/// Precomputed SFNT metadata used by the native PDF backend.
///
/// Extracted once when a font is registered so PDF generation never re-parses
/// raw TTF/OTF headers or tables.
#[cfg(feature = "pdf")]
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct PdfFontMeta {
    /// `true` for OpenType/CFF (`CFF ` table), `false` for TrueType (`glyf`/`loca`).
    pub is_cff: bool,
    /// Design units per em from the `head` table.
    pub units_per_em: u16,
    /// Typographic ascender in font units (`hhea`).
    pub ascent: i16,
    /// Typographic descender in font units (`hhea`).
    pub descent: i16,
    /// Capital height in font units (`OS/2.sCapHeight`, falling back to `ascent`).
    pub cap_height: i16,
    /// Global font bounding box `[x_min, y_min, x_max, y_max]` in font units (`head`).
    pub bbox: [i16; 4],
    /// Italic angle in degrees counterclockwise from vertical (`post`).
    pub italic_angle: f32,
    /// PDF FontDescriptor `/Flags` bitfield.
    pub flags: u32,
    /// PDF FontDescriptor `/StemV` estimate.
    pub stem_v: u16,
    /// Exact byte range of the `CFF ` table inside raw OTF bytes, if present.
    pub cff_table_range: Option<(usize, usize)>,
}

#[cfg(feature = "pdf")]
impl PdfFontMeta {
    /// Parses SFNT metadata from standalone TrueType or OpenType/CFF1 font bytes.
    ///
    /// Returns `None` for collections, CFF2, truncated tables, or unsupported formats.
    pub fn from_bytes(bytes: &[u8]) -> Option<Self> {
        let header = bytes.get(..12)?;
        let signature = &header[..4];
        if !matches!(signature, b"\x00\x01\x00\x00" | b"true" | b"OTTO") {
            return None;
        }

        let table_count = u16::from_be_bytes([header[4], header[5]]) as usize;
        let records_end = 12usize.checked_add(table_count.checked_mul(16)?)?;
        let records = bytes.get(12..records_end)?;

        let mut head: Option<&[u8]> = None;
        let mut hhea: Option<&[u8]> = None;
        let mut os2: Option<&[u8]> = None;
        let mut post: Option<&[u8]> = None;
        let mut has_glyf = false;
        let mut has_loca = false;
        let mut cff_table_range: Option<(usize, usize)> = None;

        for record in records.as_chunks::<16>().0 {
            let offset =
                u32::from_be_bytes([record[8], record[9], record[10], record[11]]) as usize;
            let length =
                u32::from_be_bytes([record[12], record[13], record[14], record[15]]) as usize;
            let end = offset.checked_add(length)?;
            let table = bytes.get(offset..end)?;
            match &record[..4] {
                b"head" => head = Some(table),
                b"hhea" => hhea = Some(table),
                b"OS/2" => os2 = Some(table),
                b"post" => post = Some(table),
                b"glyf" => has_glyf = true,
                b"loca" => has_loca = true,
                b"CFF " => {
                    if cff_table_range.replace((offset, end)).is_some() {
                        return None;
                    }
                }
                b"CFF2" => return None,
                _ => {}
            }
        }

        let is_cff = match signature {
            b"\x00\x01\x00\x00" | b"true" if has_glyf && has_loca && cff_table_range.is_none() => {
                false
            }
            b"OTTO" if !has_glyf && !has_loca && cff_table_range.is_some() => true,
            _ => return None,
        };

        let read_i16 = |buf: &[u8], off: usize| -> Option<i16> {
            Some(i16::from_be_bytes(buf.get(off..off + 2)?.try_into().ok()?))
        };
        let read_u16 = |buf: &[u8], off: usize| -> Option<u16> {
            Some(u16::from_be_bytes(buf.get(off..off + 2)?.try_into().ok()?))
        };
        let read_i32 = |buf: &[u8], off: usize| -> Option<i32> {
            Some(i32::from_be_bytes(buf.get(off..off + 4)?.try_into().ok()?))
        };
        let read_u32 = |buf: &[u8], off: usize| -> Option<u32> {
            Some(u32::from_be_bytes(buf.get(off..off + 4)?.try_into().ok()?))
        };

        let head = head?;
        let units_per_em = read_u16(head, 18)?;
        if units_per_em == 0 {
            return None;
        }
        let bbox = [
            read_i16(head, 36)?,
            read_i16(head, 38)?,
            read_i16(head, 40)?,
            read_i16(head, 42)?,
        ];

        let hhea = hhea?;
        let ascent = read_i16(hhea, 4)?;
        let descent = read_i16(hhea, 6)?;

        let (cap_height, weight_class) = if let Some(os2) = os2 {
            let version = read_u16(os2, 0).unwrap_or(0);
            let cap = if version >= 2 {
                read_i16(os2, 88).filter(|&v| v > 0).unwrap_or(ascent)
            } else {
                ascent
            };
            let weight = read_u16(os2, 4);
            (cap, weight)
        } else {
            (ascent, None)
        };

        let (italic_angle, is_fixed_pitch) = if let Some(post) = post {
            let raw_angle = read_i32(post, 4).unwrap_or(0);
            let angle = raw_angle as f32 / 65536.0;
            let fixed = read_u32(post, 12).unwrap_or(0) != 0;
            (angle, fixed)
        } else {
            (0.0, false)
        };

        // Bit 6 (32): Nonsymbolic, bit 1 (1): FixedPitch, bit 7 (64): Italic.
        let mut flags = 32_u32;
        if is_fixed_pitch {
            flags |= 1;
        }
        if italic_angle != 0.0 {
            flags |= 64;
        }

        let stem_v = match weight_class {
            Some(w) if (100..=1000).contains(&w) => (50.0 + (w as f32 / 65.0).powi(2))
                .round()
                .clamp(1.0, 1000.0) as u16,
            _ => 80,
        };

        Some(Self {
            is_cff,
            units_per_em,
            ascent,
            descent,
            cap_height,
            bbox,
            italic_angle,
            flags,
            stem_v,
            cff_table_range,
        })
    }
}

/// Immutable font entry stored inside [`FontManager`] and shared across renders.
#[derive(Debug)]
pub(crate) struct FontEntry {
    /// Raw TTF/OTF bytes: borrowed `'static` for embedded fonts, owned for custom fonts.
    pub bytes: Cow<'static, [u8]>,
    /// Parsed `ab_glyph` font handle for layout and rasterization.
    pub font: FontArc,
    /// Normalization metrics extracted once at registration time.
    metrics: FontMetrics,
    /// Precomputed PDF metadata (only when `feature = "pdf"` is enabled).
    #[cfg(feature = "pdf")]
    pub pdf_meta: Option<PdfFontMeta>,
}

impl FontEntry {
    fn new(bytes: Cow<'static, [u8]>, font: FontArc) -> Self {
        let metrics = FontMetrics::from_font(&font);
        #[cfg(feature = "pdf")]
        let pdf_meta = PdfFontMeta::from_bytes(&bytes);
        Self {
            bytes,
            font,
            metrics,
            #[cfg(feature = "pdf")]
            pdf_meta,
        }
    }
}

/// Lazily initialized default `FontManager` containing the 4 embedded fonts.
static DEFAULT_FONT_MANAGER: OnceLock<Arc<FontManager>> = OnceLock::new();

/// Manages fonts and their mapping to ZPL font identifiers.
///
/// This structure tracks registered fonts and maps them to the single-character
/// identifiers used in ZPL commands (e.g., '^A0', '^AA').
#[derive(Debug, Clone)]
pub struct FontManager {
    /// Maps ZPL font identifiers (as Strings) to internal font names.
    font_map: HashMap<String, String>,
    /// Stores immutable shared font entries indexed by internal font names.
    font_index: HashMap<String, Arc<FontEntry>>,
}

// Compile-time guarantee that FontManager and its entries can be shared across threads.
const _: () = {
    const fn assert_send_sync<T: Send + Sync>() {}
    assert_send_sync::<FontManager>();
    assert_send_sync::<FontEntry>();
    #[cfg(feature = "pdf")]
    assert_send_sync::<PdfFontMeta>();
};

impl Default for FontManager {
    /// Creates a `FontManager` with high-fidelity, lightweight open-source fonts
    /// registered for their respective identifiers.
    ///
    /// - TeX Gyre Heros Cn (GUST Font License) is registered for scalable/sans identifiers ('0' to '9') and proportional bitmap fonts ('P' to 'V').
    /// - Iosevka Term Slab (SIL Open Font License) is registered for monospace/slab identifiers ('A' to 'Z').
    /// - OCR-A is registered for OCR-A identifier ('H').
    /// - OCR-B is registered for OCR-B identifier ('E').
    ///
    /// Embedded fonts are borrowed directly from the binary (`Cow::Borrowed` +
    /// `FontArc::try_from_slice`) with zero heap copy of raw font buffers.
    fn default() -> Self {
        let mut current = Self {
            font_map: HashMap::new(),
            font_index: HashMap::new(),
        };

        // Register default fonts for their respective alphanumeric ZPL identifiers
        let _ = current.register_static_font("Iosevka Term Slab", MONO_FONT_BYTES, 'A', 'Z');
        let _ = current.register_static_font("TeX Gyre Heros Cn", SANS_FONT_BYTES, '0', '9');
        current.assign_font("TeX Gyre Heros Cn", 'P', 'V');
        let _ = current.register_static_font("OCR-A", OCR_A_FONT_BYTES, 'H', 'H');
        let _ = current.register_static_font("OCR-B", OCR_B_FONT_BYTES, 'E', 'E');

        current
    }
}

impl FontManager {
    /// Returns a shared, lazily initialized default `FontManager` backed by a
    /// process-wide `OnceLock` so default renders never re-parse embedded fonts.
    pub fn shared_default() -> Arc<FontManager> {
        DEFAULT_FONT_MANAGER
            .get_or_init(|| Arc::new(Self::default()))
            .clone()
    }

    /// Retrieves the immutable [`FontEntry`] for a font by its ZPL identifier.
    pub(crate) fn get_font_entry(&self, name: &str) -> Option<&FontEntry> {
        let font_name = self.font_map.get(name)?;
        self.font_index.get(font_name).map(Arc::as_ref)
    }

    /// Resolves a ZPL identifier (falling back to ZPL II default font `'A'` when
    /// unmapped) to its `(internal_name, &FontEntry)`.
    pub(crate) fn resolve_font_entry(&self, name: &str) -> Option<(&str, &FontEntry)> {
        let font_name = self
            .font_map
            .get(name)
            .or_else(|| self.font_map.get("A"))?
            .as_str();
        let entry = self.font_index.get(font_name)?.as_ref();
        Some((font_name, entry))
    }

    /// Retrieves the raw TTF/OTF bytes for a font by its ZPL identifier.
    ///
    /// This is used by backends that need the raw font data (e.g., PDF embedding).
    pub fn get_font_bytes(&self, name: &str) -> Option<&[u8]> {
        self.get_font_entry(name).map(|e| e.bytes.as_ref())
    }

    /// Returns the internal font name mapped to a ZPL identifier.
    pub fn get_font_name(&self, name: &str) -> Option<&str> {
        self.font_map.get(name).map(|s| s.as_str())
    }

    /// Retrieves a font by its ZPL identifier.
    ///
    /// # Arguments
    /// * `name` - The ZPL font identifier (e.g., "0", "A").
    pub fn get_font(&self, name: &str) -> Option<&FontArc> {
        self.get_font_entry(name).map(|e| &e.font)
    }

    /// Resolves a ZPL font identifier to its internal font name, falling back
    /// to ZPL II default font `'A'` when unmapped.
    #[cfg(test)]
    pub(crate) fn resolve_font_name(&self, font_char: char) -> Option<&str> {
        let mut buf = [0; 4];
        let key = font_char.encode_utf8(&mut buf);
        self.font_map
            .get(key)
            .or_else(|| self.font_map.get("A"))
            .map(|s| s.as_str())
    }

    /// Resolves a ZPL font identifier (falling back to ZPL II default font `'A'`)
    /// and computes the Zebra-calibrated [`TextLayout`] for the given `^A`
    /// height/width.
    ///
    /// Bitmap identifiers (A-H, P-V) use integer cell magnification clamped to
    /// `1..=10` like real printers; every other identifier uses the
    /// scalable-font model.
    pub(crate) fn text_layout(
        &self,
        font_char: char,
        height: Option<u32>,
        width: Option<u32>,
    ) -> Option<(&FontArc, TextLayout)> {
        let mut buf = [0; 4];
        let key = font_char.encode_utf8(&mut buf);
        let (_, entry) = self.resolve_font_entry(key)?;
        let font = &entry.font;
        let metrics = entry.metrics;

        let h = height.unwrap_or(DEFAULT_FONT_HEIGHT).max(1) as f32;

        let (em_x, em_y, _x_offset, _baseline, _cell_h) = if let Some(cell) = bitmap_cell(font_char)
        {
            // Bitmap fonts magnify a fixed dot matrix by integer factors 1..=10.
            let mag_h = (h / cell.base_h).floor().clamp(1.0, 10.0);
            let mag_w = match width {
                Some(w) if w > 0 => (w as f32 / cell.base_w).floor().clamp(1.0, 10.0),
                _ => mag_h,
            };
            let cap_px = cell.baseline * mag_h;
            let (em_x, em_y, x_offset) = if cell.proportional {
                // Labelary renders proportional bitmap fonts P-V in the condensed
                // sans family with em size equal to `cell.base_w` (yielding cap
                // height ~0.72 * base_w) seated on `cell.baseline`.
                let em_y = cell.base_w * mag_h;
                (em_y * (mag_w / mag_h), em_y, 0.0)
            } else {
                let em_y = cap_px * metrics.units_per_em / metrics.cap_height;
                let advance_px = cell.cell_w * mag_w;
                let x_off = -0.5 * (cell.cell_w - cell.base_w) * mag_w;
                (
                    advance_px * metrics.units_per_em / metrics.advance,
                    em_y,
                    x_off,
                )
            };
            (em_x, em_y, x_offset, cap_px, cell.base_h * mag_h)
        } else {
            // Scalable fonts: caps span SCALABLE_CAP_RATIO of the ^A height.
            let cap_px = SCALABLE_CAP_RATIO * h;
            let em_y = cap_px * metrics.units_per_em / metrics.cap_height;
            let em_x = match width {
                Some(w) if w > 0 => em_y * w as f32 / h,
                _ => em_y,
            };
            (em_x, em_y, 0.0, cap_px, h)
        };

        // `ab_glyph` resolves a `PxScale` against `height_unscaled`
        // (`ascent - descent`), not against the em square: its scale factor is
        // `scale.y / height_unscaled`. Assigning an em size straight to
        // `PxScale` therefore renders it `units_per_em / height_unscaled` times
        // too small - a 1.41x shortfall for TeX Gyre Heros Cn and 1.25x for
        // Iosevka, which is exactly the text undersizing measured against
        // Labelary. Pre-multiply by that ratio so `em_x`/`em_y` land as true
        // em sizes in dots.
        let px_norm = metrics.height_unscaled / metrics.units_per_em;
        let px = PxScale {
            x: em_x * px_norm,
            y: em_y * px_norm,
        };

        Some((
            font,
            TextLayout {
                px,
                #[cfg(any(feature = "png", feature = "pdf"))]
                x_offset: _x_offset,
                #[cfg(any(feature = "png", feature = "pdf"))]
                baseline: _baseline,
                #[cfg(feature = "pdf")]
                em_x,
                #[cfg(feature = "pdf")]
                em_y,
                #[cfg(any(feature = "png", feature = "pdf"))]
                cell_h: _cell_h,
            },
        ))
    }

    /// Measures the advance width of `text` in dots for the given `^A` spec.
    /// Single source of truth for every backend and for `^FB` wrapping.
    pub(crate) fn measure_text(
        &self,
        font_char: char,
        height: Option<u32>,
        width: Option<u32>,
        text: &str,
    ) -> u32 {
        let Some((font, layout)) = self.text_layout(font_char, height, width) else {
            return 0;
        };
        let text = normalize_font_text(font_char, text);
        let scaled = font.as_scaled(layout.px);
        let mut w = 0.0_f32;
        let mut last = None;
        for c in text.chars() {
            let gid = font.glyph_id(c);
            if let Some(prev) = last {
                w += scaled.kern(prev, gid);
            }
            w += scaled.h_advance(gid);
            last = Some(gid);
        }
        w.ceil() as u32
    }

    /// Registers a `'static` embedded font without copying its bytes onto the heap.
    fn register_static_font(
        &mut self,
        name: &str,
        bytes: &'static [u8],
        from: char,
        to: char,
    ) -> ZplResult<()> {
        let font = FontArc::try_from_slice(bytes)
            .map_err(|_| ZplError::FontError("Invalid font data".into()))?;
        self.font_index.insert(
            name.to_string(),
            Arc::new(FontEntry::new(Cow::Borrowed(bytes), font)),
        );
        self.assign_font(name, from, to);
        Ok(())
    }

    /// Registers a font from owned raw bytes (`Cow::Owned`) and maps it to a
    /// range of ZPL identifiers.
    pub fn register_font_bytes(
        &mut self,
        name: &str,
        bytes: Vec<u8>,
        from: char,
        to: char,
    ) -> ZplResult<()> {
        let font = FontArc::try_from_vec(bytes.clone())
            .map_err(|_| ZplError::FontError("Invalid font data".into()))?;
        self.font_index.insert(
            name.to_string(),
            Arc::new(FontEntry::new(Cow::Owned(bytes), font)),
        );
        self.assign_font(name, from, to);
        Ok(())
    }

    /// Registers a font loaded from a file path on disk and maps it to a range
    /// of ZPL identifiers.
    pub fn register_font_file(
        &mut self,
        name: &str,
        path: impl AsRef<Path>,
        from: char,
        to: char,
    ) -> ZplResult<()> {
        let bytes = std::fs::read(path)
            .map_err(|e| ZplError::FontError(format!("Failed to read font file: {e}")))?;
        self.register_font_bytes(name, bytes, from, to)
    }

    /// Registers a new font and maps it to a range of ZPL identifiers.
    ///
    /// Custom fonts must be in TrueType (`.ttf`) or OpenType (`.otf`) format.
    /// Once registered, the font can be used in ZPL commands like `^A` or `^CF`
    /// by referencing the assigned identifiers.
    ///
    /// # Arguments
    /// * `name` - An internal name for the font.
    /// * `bytes` - The raw TrueType/OpenType font data.
    /// * `from` - The starting ZPL identifier in the range (A-Z, 0-9).
    /// * `to` - The ending ZPL identifier in the range (A-Z, 0-9).
    ///
    /// # Errors
    /// Returns an error if the font data is invalid.
    ///
    /// # Example
    ///
    /// ```rust
    /// use zpl_forge::FontManager;
    ///
    /// # fn main() -> Result<(), Box<dyn std::error::Error>> {
    /// let mut font_manager = FontManager::default();
    ///
    /// // Load your font file bytes
    /// // let font_bytes = std::fs::read("fonts/IosevkaTermSlab-Regular.ttf")?;
    ///
    /// // Register it for a range of ZPL identifiers (e.g., from 'A' to 'Z')
    /// // font_manager.register_font("Iosevka Term Slab", &font_bytes, 'A', 'Z')?;
    /// # Ok(())
    /// # }
    /// ```
    pub fn register_font(
        &mut self,
        name: &str,
        bytes: &[u8],
        from: char,
        to: char,
    ) -> ZplResult<()> {
        self.register_font_bytes(name, bytes.to_vec(), from, to)
    }

    /// Internal helper to assign a registered font to a range of ZPL identifiers.
    fn assign_font(&mut self, name: &str, from: char, to: char) {
        let from_idx = FONT_MAP.iter().position(|&x| x == from);
        let to_idx = FONT_MAP.iter().position(|&x| x == to);

        if from_idx.is_none() || to_idx.is_none() {
            return;
        }

        if let (Some(start), Some(end)) = (from_idx, to_idx)
            && start <= end
        {
            for key in &FONT_MAP[start..=end] {
                self.font_map.insert(key.to_string(), name.to_string());
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bitmap_metrics_include_proportional_p_through_v() {
        let expected = [
            ('P', 20.0, 18.0, 16.0),
            ('Q', 28.0, 24.0, 22.0),
            ('R', 35.0, 31.0, 28.0),
            ('S', 40.0, 35.0, 32.0),
            ('T', 48.0, 42.0, 38.0),
            ('U', 59.0, 53.0, 47.0),
            ('V', 80.0, 71.0, 64.0),
        ];
        for (ch, h, w, base) in expected {
            let cell = bitmap_cell(ch).unwrap_or_else(|| panic!("missing bitmap cell for {ch}"));
            assert_eq!(cell.base_h, h);
            assert_eq!(cell.base_w, w);
            assert_eq!(cell.baseline, base);
            assert!(cell.proportional);
        }
        assert!(!bitmap_cell('A').unwrap().proportional);
    }

    #[test]
    fn proportional_p_through_v_use_condensed_sans_sized_by_base_w() {
        let fm = FontManager::default();
        for (ch, bh, bw, base) in [
            ('P', 20, 18, 16.0),
            ('Q', 28, 24, 22.0),
            ('R', 35, 31, 28.0),
            ('S', 40, 35, 32.0),
            ('T', 48, 42, 38.0),
            ('U', 59, 53, 47.0),
            ('V', 80, 71, 64.0),
        ] {
            assert_eq!(fm.resolve_font_name(ch), Some("TeX Gyre Heros Cn"));
            let (font, layout) = fm.text_layout(ch, Some(bh), Some(bw)).unwrap();
            let scaled = font.as_scaled(layout.px);
            let em_y = layout.px.y * font.units_per_em().unwrap() / font.height_unscaled();
            assert!(
                (em_y - bw as f32).abs() < 0.01,
                "font {ch} em_y={em_y} vs {bw}"
            );
            #[cfg(any(feature = "png", feature = "pdf"))]
            assert_eq!(layout.baseline, base);
            assert!(scaled.h_advance(font.glyph_id('V')) > 0.0);
        }
        // Adjacent fixed-width fonts remain unaffected.
        assert_eq!(fm.resolve_font_name('A'), Some("Iosevka Term Slab"));
        assert_eq!(fm.resolve_font_name('H'), Some("OCR-A"));
        assert_eq!(fm.resolve_font_name('E'), Some("OCR-B"));
        assert_eq!(fm.resolve_font_name('O'), Some("Iosevka Term Slab"));
        assert_eq!(fm.resolve_font_name('W'), Some("Iosevka Term Slab"));
    }

    #[test]
    fn font_b_normalizes_to_uppercase() {
        assert_eq!(normalize_font_text('B', "abC123"), "ABC123");
        assert_eq!(normalize_font_text('A', "abC123"), "abC123");
        let fm = FontManager::default();
        assert_eq!(
            fm.measure_text('B', Some(22), Some(14), "hello"),
            fm.measure_text('B', Some(22), Some(14), "HELLO")
        );
    }

    #[test]
    fn bitmap_magnification_floors_and_clamps_1_to_10() {
        let fm = FontManager::default();
        // Font A has base_h=9. 17/9 = 1.88 -> floor = 1 (not round = 2).
        let (_, lay_1x) = fm.text_layout('A', Some(9), None).unwrap();
        let (_, lay_17) = fm.text_layout('A', Some(17), None).unwrap();
        assert_eq!(lay_17.px.y, lay_1x.px.y);

        // 200/9 = 22.2 -> clamped to 10.
        let (_, lay_10x) = fm.text_layout('A', Some(90), None).unwrap();
        let (_, lay_200) = fm.text_layout('A', Some(200), None).unwrap();
        assert_eq!(lay_200.px.y, lay_10x.px.y);
    }

    #[test]
    fn unmapped_font_falls_back_to_font_a() {
        let fm = FontManager::default();
        assert_eq!(fm.resolve_font_name('\0'), fm.get_font_name("A"));
        assert_eq!(fm.resolve_font_name('?'), Some("Iosevka Term Slab"));
        assert_eq!(fm.resolve_font_name('0'), Some("TeX Gyre Heros Cn"));
    }

    #[test]
    fn embedded_fonts_are_borrowed_and_shared_default_is_singleton() {
        let fm1 = FontManager::shared_default();
        let fm2 = FontManager::shared_default();
        assert!(Arc::ptr_eq(&fm1, &fm2));

        for id in ["A", "0", "H", "E"] {
            let entry = fm1.get_font_entry(id).expect("embedded font entry");
            assert!(
                matches!(entry.bytes, Cow::Borrowed(_)),
                "embedded font '{id}' must use Cow::Borrowed"
            );
        }

        let (name, entry) = fm1.resolve_font_entry("?").expect("fallback entry");
        assert_eq!(name, "Iosevka Term Slab");
        assert!(matches!(entry.bytes, Cow::Borrowed(_)));
    }

    #[test]
    fn register_font_bytes_uses_owned_cow() {
        let mut fm = FontManager::default();
        fm.register_font_bytes("CustomMono", MONO_FONT_BYTES.to_vec(), 'Z', 'Z')
            .expect("register custom font bytes");
        let entry = fm.get_font_entry("Z").expect("custom entry");
        assert!(matches!(entry.bytes, Cow::Owned(_)));
    }

    #[cfg(feature = "pdf")]
    #[test]
    fn pdf_font_meta_precomputed_for_all_embedded_fonts() {
        let fm = FontManager::shared_default();

        let mono = fm.get_font_entry("A").unwrap().pdf_meta.expect("mono meta");
        assert!(!mono.is_cff);
        assert!(mono.cff_table_range.is_none());
        assert!(mono.units_per_em > 0);
        assert_ne!(mono.flags & 1, 0, "Iosevka should be marked FixedPitch");

        let sans = fm.get_font_entry("0").unwrap().pdf_meta.expect("sans meta");
        assert!(sans.is_cff);
        assert!(sans.cff_table_range.is_some());
        assert!(sans.units_per_em > 0);

        let ocra = fm.get_font_entry("H").unwrap().pdf_meta.expect("ocra meta");
        assert!(!ocra.is_cff);
        assert!(ocra.cff_table_range.is_none());

        let ocrb = fm.get_font_entry("E").unwrap().pdf_meta.expect("ocrb meta");
        assert!(ocrb.is_cff);
        assert!(ocrb.cff_table_range.is_some());

        // CFF byte range must stay within raw bytes and start with CFF1 header (1, 0).
        let sans_entry = fm.get_font_entry("0").unwrap();
        let (start, end) = sans.cff_table_range.unwrap();
        let cff_slice = &sans_entry.bytes[start..end];
        assert_eq!(&cff_slice[..2], &[1, 0]);
    }
}
