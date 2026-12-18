use std::borrow::Cow;
use std::collections::HashMap;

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

/// Manages fonts and their mapping to ZPL font identifiers.
///
/// This structure tracks registered fonts and maps them to the single-character
/// identifiers used in ZPL commands (e.g., '^A0', '^AA').
#[derive(Debug, Clone)]
pub struct FontManager {
    /// Maps ZPL font identifiers (as Strings) to internal font names.
    font_map: HashMap<String, String>,
    /// Stores the actual font data indexed by internal font names.
    font_index: HashMap<String, FontArc>,
    /// Stores the raw TTF/OTF bytes indexed by internal font names.
    font_bytes: HashMap<String, Vec<u8>>,
    /// Normalization metrics per internal font name, computed at registration.
    font_metrics: HashMap<String, FontMetrics>,
}

impl Default for FontManager {
    /// Creates a `FontManager` with high-fidelity, lightweight open-source fonts
    /// registered for their respective identifiers.
    ///
    /// - TeX Gyre Heros Cn (GUST Font License) is registered for scalable/sans identifiers ('0' to '9').
    /// - Iosevka Term Slab (SIL Open Font License) is registered for monospace/slab identifiers ('A' to 'Z').
    /// - OCR-A is registered for OCR-A identifier ('H').
    /// - OCR-B is registered for OCR-B identifier ('E').
    fn default() -> Self {
        let mut current = Self {
            font_map: HashMap::new(),
            font_index: HashMap::new(),
            font_bytes: HashMap::new(),
            font_metrics: HashMap::new(),
        };

        // Register default fonts for their respective alphanumeric ZPL identifiers
        let _ = current.register_font("Iosevka Term Slab", MONO_FONT_BYTES, 'A', 'Z');
        let _ = current.register_font("TeX Gyre Heros Cn", SANS_FONT_BYTES, '0', '9');
        let _ = current.register_font("OCR-A", OCR_A_FONT_BYTES, 'H', 'H');
        let _ = current.register_font("OCR-B", OCR_B_FONT_BYTES, 'E', 'E');

        current
    }
}

impl FontManager {
    /// Retrieves the raw TTF/OTF bytes for a font by its ZPL identifier.
    ///
    /// This is used by backends that need the raw font data (e.g., PDF embedding).
    pub fn get_font_bytes(&self, name: &str) -> Option<&[u8]> {
        let font_name = self.font_map.get(name)?;
        self.font_bytes.get(font_name).map(|v| v.as_slice())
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
        let font_name = self.font_map.get(name);
        if let Some(font_name) = font_name {
            self.font_index.get(font_name)
        } else {
            None
        }
    }

    /// Resolves a ZPL font identifier to its internal font name, falling back
    /// to ZPL II default font `'A'` when unmapped.
    pub(crate) fn resolve_font_name(&self, font_char: char) -> Option<&str> {
        let mut buf = [0; 4];
        let key = font_char.encode_utf8(&mut buf);
        self.font_map
            .get(key)
            .or_else(|| self.font_map.get("A"))
            .map(|s| s.as_str())
    }

    /// Resolves raw TTF/OTF bytes for a ZPL font identifier, falling back to
    /// ZPL II default font `'A'` when unmapped.
    #[cfg(feature = "pdf")]
    pub(crate) fn resolve_font_bytes(&self, font_char: char) -> Option<&[u8]> {
        let name = self.resolve_font_name(font_char)?;
        self.font_bytes.get(name).map(|v| v.as_slice())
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
        let name = self.resolve_font_name(font_char)?;
        let font = self.font_index.get(name)?;
        let metrics = self
            .font_metrics
            .get(name)
            .copied()
            .unwrap_or_else(|| FontMetrics::from_font(font));

        let h = height.unwrap_or(DEFAULT_FONT_HEIGHT).max(1) as f32;

        let (em_x, em_y, _baseline, _cell_h) = if let Some(cell) = bitmap_cell(font_char) {
            // Bitmap fonts magnify a fixed dot matrix by integer factors 1..=10.
            let mag_h = (h / cell.base_h).floor().clamp(1.0, 10.0);
            let mag_w = match width {
                Some(w) if w > 0 => (w as f32 / cell.base_w).floor().clamp(1.0, 10.0),
                _ => mag_h,
            };
            let cap_px = cell.baseline * mag_h;
            let em_y = cap_px * metrics.units_per_em / metrics.cap_height;
            let em_x = if cell.proportional {
                em_y * (mag_w / mag_h)
            } else {
                let advance_px = cell.cell_w * mag_w;
                advance_px * metrics.units_per_em / metrics.advance
            };
            (em_x, em_y, cap_px, cell.base_h * mag_h)
        } else {
            // Scalable fonts: caps span SCALABLE_CAP_RATIO of the ^A height.
            let cap_px = SCALABLE_CAP_RATIO * h;
            let em_y = cap_px * metrics.units_per_em / metrics.cap_height;
            let em_x = match width {
                Some(w) if w > 0 => em_y * w as f32 / h,
                _ => em_y,
            };
            (em_x, em_y, cap_px, h)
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
        let font = FontArc::try_from_vec(bytes.to_vec())
            .map_err(|_| ZplError::FontError("Invalid font data".into()))?;
        self.font_metrics
            .insert(name.to_string(), FontMetrics::from_font(&font));
        self.font_index.insert(name.to_string(), font);
        self.font_bytes.insert(name.to_string(), bytes.to_vec());
        self.assign_font(name, from, to);
        Ok(())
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
}
