use std::collections::HashMap;
use std::sync::Arc;

use super::{common, state};
use crate::ast::cmd;
use crate::tools;
use crate::{ZplError, ZplResult};

/// `^BY` wide:narrow ratio applied when a label never sets one.
const DEFAULT_BAR_RATIO: f64 = 3.0;

/// Metadata extracted during instruction building (label size + per-instruction `^FT` flags).
#[derive(Debug, Default, Clone)]
pub(crate) struct LabelMetadata {
    pub print_width: Option<u32>,
    pub label_length: Option<u32>,
    /// Parallel to `instructions`: `true` if the instruction was positioned with `^FT`.
    pub typeset_flags: Vec<bool>,
}

/// Stored graphic downloaded via `~DG` / `^DG` and recalled by `^XG`.
struct StoredGraphic {
    width: u32,
    height: u32,
    bytes_per_row: usize,
    data: Arc<[u8]>,
}

/// Maps Windows-1252 (`^CI27`) bytes `0x80..=0x9F` to their Unicode code points.
fn cp1252_to_char(byte: u8) -> char {
    const HIGH_TABLE: [char; 32] = [
        '\u{20AC}', '\u{0081}', '\u{201A}', '\u{0192}', '\u{201E}', '\u{2026}', '\u{2020}',
        '\u{2021}', '\u{02C6}', '\u{2030}', '\u{0160}', '\u{2039}', '\u{0152}', '\u{008D}',
        '\u{017D}', '\u{008F}', '\u{0090}', '\u{2018}', '\u{2019}', '\u{201C}', '\u{201D}',
        '\u{2022}', '\u{2013}', '\u{2014}', '\u{02DC}', '\u{2122}', '\u{0161}', '\u{203A}',
        '\u{0153}', '\u{009D}', '\u{017E}', '\u{0178}',
    ];
    if (0x80..=0x9F).contains(&byte) {
        HIGH_TABLE[(byte - 0x80) as usize]
    } else {
        byte as char
    }
}

/// Decodes `^FH` hex escape sequences in a static literal slice according to `^CI` charset.
///
/// Supported charsets:
/// - `0` (USA / ISO-8859-1 byte-to-Unicode)
/// - `27` (Windows-1252 / CP1252)
/// - `28` (UTF-8 multi-byte)
fn unescape_hex(data: &str, indicator: char, charset: u32) -> ZplResult<String> {
    if !matches!(charset, 0 | 27 | 28) {
        return Err(ZplError::InstructionError(format!(
            "Hex field decoding does not support ^CI{charset}; supported: ^CI0, ^CI27, ^CI28"
        )));
    }
    let mut result = Vec::with_capacity(data.len());
    let mut chars = data.chars().peekable();
    let mut buffer = [0; 4];

    while let Some(ch) = chars.next() {
        if ch == indicator {
            let mut lookahead = chars.clone();
            if let (Some(first), Some(second)) = (lookahead.next(), lookahead.next())
                && first.is_ascii_hexdigit()
                && second.is_ascii_hexdigit()
            {
                let hex = [first as u8, second as u8];
                let hex = std::str::from_utf8(&hex).map_err(|error| {
                    ZplError::InstructionError(format!("Invalid hex escape: {error}"))
                })?;
                let byte = u8::from_str_radix(hex, 16).map_err(|error| {
                    ZplError::InstructionError(format!("Invalid hex escape: {error}"))
                })?;
                chars = lookahead;
                match charset {
                    28 => result.push(byte),
                    27 => result.extend_from_slice(
                        cp1252_to_char(byte).encode_utf8(&mut buffer).as_bytes(),
                    ),
                    _ => {
                        result.extend_from_slice((byte as char).encode_utf8(&mut buffer).as_bytes())
                    }
                }
                continue;
            }
        }
        result.extend_from_slice(ch.encode_utf8(&mut buffer).as_bytes());
    }
    String::from_utf8(result)
        .map_err(|error| ZplError::InstructionError(format!("Invalid UTF-8 field data: {error}")))
}

/// Decodes `^FH` escape sequences ONLY in static literal segments outside `{{var}}` placeholders.
///
/// Unified `^FH` + `{{var}}` rule (shared with `src/forge/zpl.rs`):
/// 1. `{{...}}` placeholders are copied verbatim so substituted variable values are never
///    double-decoded as `^FH` hex escapes.
/// 2. Static literal text outside `{{...}}` is decoded using the active `^CI` charset (`0`, `27`, `28`).
pub(crate) fn unescape_hex_template(
    data: &str,
    indicator: char,
    charset: u32,
) -> ZplResult<String> {
    if !data.contains("{{") {
        return unescape_hex(data, indicator, charset);
    }

    let mut out = String::with_capacity(data.len());
    let mut rest = data;
    while let Some(start) = rest.find("{{") {
        if let Some(rel_end) = rest[start + 2..].find("}}") {
            let static_part = &rest[..start];
            if !static_part.is_empty() {
                out.push_str(&unescape_hex(static_part, indicator, charset)?);
            }
            let end = start + 2 + rel_end + 2;
            out.push_str(&rest[start..end]);
            rest = &rest[end..];
        } else {
            break;
        }
    }
    if !rest.is_empty() {
        out.push_str(&unescape_hex(rest, indicator, charset)?);
    }
    Ok(out)
}

/// Scales a 1-bpp monochrome bitmap by integer magnification factors `(mx, my)` (clamped to `1..=10`).
fn magnify_bitmap(stored: &StoredGraphic, mx: u32, my: u32) -> ZplResult<(u32, u32, Arc<[u8]>)> {
    let mx = mx.clamp(1, 10);
    let my = my.clamp(1, 10);
    if mx == 1 && my == 1 {
        return Ok((stored.width, stored.height, Arc::clone(&stored.data)));
    }
    let out_w = stored
        .width
        .checked_mul(mx)
        .ok_or_else(|| ZplError::SecurityLimitExceeded("^XG width overflow".into()))?;
    let out_h = stored
        .height
        .checked_mul(my)
        .ok_or_else(|| ZplError::SecurityLimitExceeded("^XG height overflow".into()))?;
    let out_size = crate::limits::bitmap_size(out_w, out_h)?;
    let out_bpr = (out_w as usize).div_ceil(8);
    let mut out = vec![0u8; out_size];

    for y in 0..stored.height as usize {
        let src_row = y * stored.bytes_per_row;
        for x in 0..stored.width as usize {
            let src_byte = stored.data.get(src_row + (x >> 3)).copied().unwrap_or(0);
            if (src_byte & (0x80 >> (x & 7))) == 0 {
                continue;
            }
            let dx_start = x * mx as usize;
            let dy_start = y * my as usize;
            for dy in 0..my as usize {
                let dst_row = (dy_start + dy) * out_bpr;
                for dx in 0..mx as usize {
                    let tx = dx_start + dx;
                    out[dst_row + (tx >> 3)] |= 0x80 >> (tx & 7);
                }
            }
        }
    }
    Ok((out_w, out_h, Arc::from(out)))
}

/// A builder that converts a sequence of AST commands into renderable instructions.
///
/// It maintains a state machine to track the current label configuration (position,
/// font, barcodes, downloaded graphics) and emits a `ZplInstruction` whenever a field
/// separator (`^FS`) is encountered.
pub struct ZplInstructionBuilder<'a> {
    /// The stream of commands parsed from ZPL.
    commands: &'a [cmd::Command],
    /// The current state of the builder.
    state: state::ZplInstructionState,
    /// Downloaded graphics store (`~DG` / `^DG`), keyed by uppercase graphic name.
    graphic_store: HashMap<String, StoredGraphic>,
}

impl<'a> ZplInstructionBuilder<'a> {
    /// Creates a new builder with the given list of commands.
    pub fn new(commands: &'a [cmd::Command]) -> Self {
        Self {
            commands,
            state: state::ZplInstructionState::default(),
            graphic_store: HashMap::new(),
        }
    }

    /// Processes the commands and returns a vector of instructions.
    #[cfg(test)]
    pub fn build(self) -> ZplResult<Vec<common::ZplInstruction>> {
        let (instructions, _meta) = self.build_with_metadata()?;
        Ok(instructions)
    }

    /// Processes the commands and returns both instructions and label metadata.
    pub(crate) fn build_with_metadata(
        mut self,
    ) -> ZplResult<(Vec<common::ZplInstruction>, LabelMetadata)> {
        let mut instructions = Vec::new();
        let mut meta = LabelMetadata::default();
        let mut seen_start_format = false;
        let mut field_font_overridden = false;
        let mut current_text_rgb: Option<[u8; 3]> = None;
        let mut current_line_rgb: Option<[u8; 3]> = None;
        let mut pending_graphic_arc: Option<Arc<[u8]>> = None;

        for command in self.commands {
            let was_comment = self.state.just_saw_comment;
            if !matches!(command, cmd::Command::Comment { .. }) {
                self.state.just_saw_comment = false;
            }

            match command {
                cmd::Command::StartFormat => {
                    if seen_start_format {
                        instructions.push(common::ZplInstruction::PageBreak);
                        meta.typeset_flags.push(false);
                    }
                    seen_start_format = true;
                    self.state.reset_label_state();
                    current_text_rgb = None;
                    current_line_rgb = None;
                    field_font_overridden = false;
                }

                cmd::Command::EndFormat => {
                    self.state.reset_label_state();
                    current_text_rgb = None;
                    current_line_rgb = None;
                    field_font_overridden = false;
                }

                cmd::Command::Comment { .. } => {
                    self.state.just_saw_comment = true;
                }

                cmd::Command::LabelHome { x, y } => {
                    if let Some(x) = *x {
                        self.state.label_home.x = x;
                    }
                    if let Some(y) = *y {
                        self.state.label_home.y = y;
                    }
                }

                cmd::Command::PrintWidth { width } => {
                    if let Some(w) = *width {
                        meta.print_width = Some(w);
                    }
                }

                cmd::Command::LabelLength { length } => {
                    if let Some(l) = *length {
                        meta.label_length = Some(l);
                    }
                }

                cmd::Command::LabelReverse { reverse } => {
                    self.state.label_reverse = reverse.map(bool::from).unwrap_or(false);
                }

                cmd::Command::FieldOrientation {
                    orientation,
                    justification,
                } => {
                    if let Some(o) = *orientation {
                        self.state.default_orientation = o;
                    }
                    if let Some(z) = *justification {
                        self.state.default_justification = Some(z);
                    }
                }

                cmd::Command::FieldOrigin {
                    x,
                    y,
                    justification: _,
                } => {
                    self.state.position.x = x.unwrap_or(0);
                    self.state.position.y = y.unwrap_or(0);
                    self.state.is_typeset = false;
                }

                cmd::Command::FieldTypeset {
                    x,
                    y,
                    justification: _,
                } => {
                    if let Some(x) = *x {
                        self.state.typeset.x = x;
                    }
                    if let Some(y) = *y {
                        self.state.typeset.y = y;
                    }
                    self.state.is_typeset = true;
                }

                cmd::Command::FieldReverse => {
                    // ZPL `^FR` is idempotent (enables reverse print for this field).
                    self.state.reverse = true;
                }

                cmd::Command::FieldHexEscape { indicator } => {
                    self.state.hex_escape = *indicator;
                }

                cmd::Command::ChangeIntFont {
                    charset: Some(c), ..
                } => {
                    self.state.charset = *c;
                }
                cmd::Command::ChangeIntFont { charset: None, .. } => {}

                cmd::Command::FontSpec {
                    font_name,
                    height,
                    width,
                } => {
                    if let Some(name) = *font_name {
                        self.state.default_font.font_name = name;
                    }
                    if let Some(h) = *height {
                        self.state.default_font.height = Some(h);
                        self.state.default_font.width = *width;
                    } else if let Some(w) = *width {
                        self.state.default_font.width = Some(w);
                    }
                    if !field_font_overridden {
                        let color = self.state.font.color.take();
                        self.state.font = self.state.default_font.clone();
                        self.state.font.color = color;
                    }
                }

                cmd::Command::FontSpecFull {
                    font_name,
                    orientation,
                    height,
                    width,
                } => {
                    self.state.font.font_name = *font_name;
                    if let Some(o) = *orientation {
                        self.state.font.orientation = Some(o);
                    }
                    if let Some(h) = *height {
                        self.state.font.height = Some(h);
                        // Clear stale width when `^A` specifies only height.
                        self.state.font.width = *width;
                    } else if let Some(w) = *width {
                        self.state.font.width = Some(w);
                    }
                    field_font_overridden = true;
                }

                cmd::Command::FontByName {
                    orientation,
                    height,
                    width,
                    name,
                } => {
                    if let Some(n) = name
                        && let Some(ch) = n.chars().next()
                        && n.len() == 1
                    {
                        self.state.font.font_name = ch.to_ascii_uppercase();
                    }
                    if let Some(o) = *orientation {
                        self.state.font.orientation = Some(o);
                    }
                    if let Some(h) = *height {
                        self.state.font.height = Some(h);
                        self.state.font.width = *width;
                    } else if let Some(w) = *width {
                        self.state.font.width = Some(w);
                    }
                    field_font_overridden = true;
                }

                cmd::Command::FieldData { data } | cmd::Command::FieldVariableData { data } => {
                    let unescaped = if let Some(indicator) = self.state.hex_escape {
                        unescape_hex_template(data, indicator, self.state.charset)?
                    } else {
                        data.clone()
                    };
                    self.state.value = Some(unescaped);
                }

                cmd::Command::FieldBlock {
                    width,
                    max_lines,
                    line_spacing,
                    justification,
                    indent,
                } => {
                    self.state.field_block = Some(common::TextBlock {
                        width: width.unwrap_or(0),
                        max_lines: max_lines.unwrap_or(1),
                        line_spacing: line_spacing.unwrap_or(0),
                        justification: justification.map(char::from).unwrap_or('L'),
                        indent: indent.unwrap_or(0),
                    });
                }

                cmd::Command::GraphicBox {
                    width,
                    height,
                    border_thickness,
                    line_color,
                    corner_rounding,
                } => {
                    let thickness = border_thickness.unwrap_or(1).max(1);
                    self.state.metrics.width = width.unwrap_or(thickness);
                    self.state.metrics.height = height.unwrap_or(thickness);
                    self.state.metrics.thickness = thickness;
                    self.state.attributes.line_color = *line_color;
                    self.state.params.rounding = corner_rounding.unwrap_or(0);
                    self.state.instruction_type = Some(state::ZplInstructionType::GraphicBox);
                }

                cmd::Command::GraphicCircle {
                    diameter,
                    border_thickness,
                    line_color,
                } => {
                    self.state.metrics.width = diameter.unwrap_or(3).max(3);
                    self.state.metrics.thickness = border_thickness.unwrap_or(1).max(1);
                    self.state.attributes.line_color = *line_color;
                    self.state.instruction_type = Some(state::ZplInstructionType::GraphicCircle);
                }

                cmd::Command::GraphicEllipse {
                    width,
                    height,
                    border_thickness,
                    line_color,
                } => {
                    self.state.metrics.width = width.unwrap_or(3).max(3);
                    self.state.metrics.height = height.unwrap_or(3).max(3);
                    self.state.metrics.thickness = border_thickness.unwrap_or(1).max(1);
                    self.state.attributes.line_color = *line_color;
                    self.state.instruction_type = Some(state::ZplInstructionType::GraphicEllipse);
                }

                cmd::Command::GraphicTextColor { color } => {
                    let rgb = crate::limits::parse_hex_color(Some(color))?;
                    current_text_rgb = Some(rgb);
                    self.state.font.color = Some(color.clone());
                }

                cmd::Command::GraphicLineColor { color } => {
                    let rgb = crate::limits::parse_hex_color(Some(color))?;
                    current_line_rgb = Some(rgb);
                    self.state.attributes.custom_line_color = Some(color.clone());
                }

                cmd::Command::DownloadGraphic {
                    name,
                    total_bytes,
                    bytes_per_row,
                    data,
                } => {
                    if *bytes_per_row == 0 {
                        return Err(ZplError::ImageError(
                            "~DG bytes per row must be positive".into(),
                        ));
                    }
                    if *total_bytes == 0 || *total_bytes % *bytes_per_row != 0 {
                        return Err(ZplError::ImageError(
                            "~DG byte count must be positive and a multiple of bytes per row"
                                .into(),
                        ));
                    }
                    let width = bytes_per_row.checked_mul(8).ok_or_else(|| {
                        ZplError::SecurityLimitExceeded("~DG width overflow".into())
                    })?;
                    let height = total_bytes / bytes_per_row;
                    let size = crate::limits::bitmap_size(width, height)?;
                    let mut bytes = tools::decode_graphic(None, data, *bytes_per_row as usize)?;
                    if bytes.len() > size {
                        return Err(ZplError::ImageError(
                            "~DG data exceeds its declared byte count".into(),
                        ));
                    }
                    bytes.try_reserve(size - bytes.len()).map_err(|error| {
                        ZplError::SecurityLimitExceeded(format!(
                            "Cannot allocate ~DG bitmap: {error}"
                        ))
                    })?;
                    bytes.resize(size, 0);
                    self.graphic_store.insert(
                        name.to_ascii_uppercase(),
                        StoredGraphic {
                            width,
                            height,
                            bytes_per_row: *bytes_per_row as usize,
                            data: Arc::from(bytes),
                        },
                    );
                }

                cmd::Command::RecallGraphic { name, mx, my } => {
                    let key = name.to_ascii_uppercase();
                    let stored = self.graphic_store.get(&key).ok_or_else(|| {
                        ZplError::InstructionError(format!(
                            "Unknown graphic referenced by ^XG: {name}"
                        ))
                    })?;
                    let (width, height, bytes) =
                        magnify_bitmap(stored, mx.unwrap_or(1), my.unwrap_or(1))?;
                    self.state.metrics.width = width;
                    self.state.metrics.height = height;
                    pending_graphic_arc = Some(bytes);
                    self.state.graphic_data = None;
                    self.state.instruction_type = Some(state::ZplInstructionType::GraphicField);
                }

                cmd::Command::GraphicField {
                    compression_type,
                    binary_byte_count: _,
                    graphic_field_count,
                    bytes_per_row,
                    data,
                } => {
                    let compression = compression_type.unwrap_or('A');
                    if !matches!(compression, 'A' | 'B' | 'C') {
                        return Err(ZplError::InstructionError(format!(
                            "Unsupported ^GF compression type: {compression}"
                        )));
                    }
                    let bpr = bytes_per_row.filter(|&value| value > 0).ok_or_else(|| {
                        ZplError::ImageError("^GF bytes per row must be positive".into())
                    })?;
                    let total =
                        graphic_field_count
                            .filter(|&value| value > 0)
                            .ok_or_else(|| {
                                ZplError::ImageError("^GF byte count must be positive".into())
                            })?;
                    if total % bpr != 0 {
                        return Err(ZplError::ImageError(
                            "^GF byte count must contain complete rows".into(),
                        ));
                    }
                    let width = bpr.checked_mul(8).ok_or_else(|| {
                        ZplError::SecurityLimitExceeded("^GF width overflow".into())
                    })?;
                    let height = total / bpr;
                    let size = crate::limits::bitmap_size(width, height)?;
                    let mut bytes = tools::decode_graphic(Some(compression), data, bpr as usize)?;
                    if bytes.len() > size {
                        return Err(ZplError::ImageError(
                            "^GF data exceeds its declared byte count".into(),
                        ));
                    }
                    bytes.try_reserve(size - bytes.len()).map_err(|error| {
                        ZplError::SecurityLimitExceeded(format!(
                            "Cannot allocate ^GF bitmap: {error}"
                        ))
                    })?;
                    bytes.resize(size, 0);
                    self.state.metrics.width = width;
                    self.state.metrics.height = height;
                    pending_graphic_arc = Some(Arc::from(bytes));
                    self.state.graphic_data = None;
                    self.state.instruction_type = Some(state::ZplInstructionType::GraphicField);
                }

                // Barcode
                cmd::Command::BarcodeDefault {
                    module_width,
                    ratio,
                    height,
                } => {
                    if let Some(w) = *module_width {
                        self.state.barcode_metrics.thickness = w;
                    }
                    if let Some(h) = *height {
                        self.state.barcode_metrics.height = h;
                    }
                    if let Some(r) = *ratio {
                        self.state.params.ratio = Some(r as f64);
                    }
                }

                cmd::Command::Code128 {
                    orientation,
                    height,
                    interpretation_line,
                    interpretation_line_above,
                    check_digit,
                    mode,
                } => {
                    self.state.attributes.orientation = *orientation;
                    self.state.metrics.height =
                        height.unwrap_or(if self.state.barcode_metrics.height > 0 {
                            self.state.barcode_metrics.height
                        } else {
                            10
                        });
                    self.state.attributes.interpretation_line = *interpretation_line;
                    self.state.attributes.interpretation_above = *interpretation_line_above;
                    self.state.attributes.check_digit = *check_digit;
                    self.state.attributes.mode = *mode;
                    self.state.instruction_type = Some(state::ZplInstructionType::Code128);
                }

                cmd::Command::Code39 {
                    orientation,
                    check_digit,
                    height,
                    interpretation_line,
                    interpretation_line_above,
                } => {
                    self.state.attributes.orientation = *orientation;
                    self.state.attributes.check_digit = *check_digit;
                    self.state.metrics.height =
                        height.unwrap_or(if self.state.barcode_metrics.height > 0 {
                            self.state.barcode_metrics.height
                        } else {
                            10
                        });
                    self.state.attributes.interpretation_line = *interpretation_line;
                    self.state.attributes.interpretation_above = *interpretation_line_above;
                    self.state.instruction_type = Some(state::ZplInstructionType::Code39);
                }

                cmd::Command::Barcode1D {
                    kind,
                    orientation,
                    height,
                    interpretation_line,
                    interpretation_line_above,
                    check_digit,
                } => {
                    self.state.attributes.orientation = *orientation;
                    self.state.attributes.check_digit = *check_digit;
                    if matches!(
                        kind,
                        common::Barcode1DKind::UpcA | common::Barcode1DKind::UpcE
                    ) {
                        self.state.barcode_extra.print_check_digit =
                            Some(check_digit.unwrap_or('Y'));
                    }
                    self.state.metrics.height =
                        height.unwrap_or(if self.state.barcode_metrics.height > 0 {
                            self.state.barcode_metrics.height
                        } else {
                            10
                        });
                    self.state.attributes.interpretation_line = *interpretation_line;
                    self.state.attributes.interpretation_above = *interpretation_line_above;
                    self.state.instruction_type = Some(state::ZplInstructionType::Barcode1D(*kind));
                }

                cmd::Command::Codabar {
                    orientation,
                    check_digit,
                    height,
                    interpretation_line,
                    interpretation_line_above,
                    start_char,
                    stop_char,
                } => {
                    self.state.attributes.orientation = *orientation;
                    self.state.attributes.check_digit = Some(check_digit.unwrap_or('N'));
                    self.state.metrics.height =
                        height.unwrap_or(if self.state.barcode_metrics.height > 0 {
                            self.state.barcode_metrics.height
                        } else {
                            10
                        });
                    self.state.attributes.interpretation_line = *interpretation_line;
                    self.state.attributes.interpretation_above = *interpretation_line_above;
                    self.state.barcode_extra.start_char = Some(start_char.unwrap_or('A'));
                    self.state.barcode_extra.stop_char = Some(stop_char.unwrap_or('A'));
                    self.state.instruction_type = Some(state::ZplInstructionType::Barcode1D(
                        common::Barcode1DKind::Codabar,
                    ));
                }

                cmd::Command::Msi {
                    orientation,
                    check_digit,
                    height,
                    interpretation_line,
                    interpretation_line_above,
                    print_check_digit,
                } => {
                    self.state.attributes.orientation = *orientation;
                    self.state.attributes.check_digit = Some(check_digit.unwrap_or('B'));
                    self.state.barcode_extra.print_check_digit =
                        Some(print_check_digit.unwrap_or('N'));
                    self.state.metrics.height =
                        height.unwrap_or(if self.state.barcode_metrics.height > 0 {
                            self.state.barcode_metrics.height
                        } else {
                            10
                        });
                    self.state.attributes.interpretation_line = *interpretation_line;
                    self.state.attributes.interpretation_above = *interpretation_line_above;
                    self.state.instruction_type = Some(state::ZplInstructionType::Barcode1D(
                        common::Barcode1DKind::Msi,
                    ));
                }

                cmd::Command::Codablock {
                    orientation,
                    height,
                    security,
                    columns,
                    rows,
                    mode,
                } => {
                    self.state.attributes.orientation = *orientation;
                    self.state.metrics.height = height.unwrap_or(8);
                    self.state.barcode_extra.cb_security = security.unwrap_or('Y');
                    self.state.barcode_extra.cb_columns = *columns;
                    self.state.barcode_extra.cb_rows = *rows;
                    self.state.barcode_extra.cb_mode = mode.unwrap_or('F');
                    self.state.instruction_type = Some(state::ZplInstructionType::Codablock);
                }

                cmd::Command::Code49 {
                    orientation,
                    height,
                    interpretation_line,
                    mode,
                } => {
                    self.state.attributes.orientation = *orientation;
                    self.state.metrics.height = height.unwrap_or(8);
                    self.state.attributes.interpretation_line =
                        Some(interpretation_line.unwrap_or('N'));
                    self.state.attributes.mode = Some(mode.unwrap_or('A'));
                    self.state.instruction_type = Some(state::ZplInstructionType::Code49);
                }

                cmd::Command::MaxiCode {
                    mode,
                    symbol_number,
                    total_symbols,
                } => {
                    self.state.barcode_extra.maxi_mode = mode.unwrap_or(2);
                    self.state.barcode_extra.maxi_symbol_number = symbol_number.unwrap_or(1);
                    self.state.barcode_extra.maxi_total_symbols = total_symbols.unwrap_or(1);
                    self.state.instruction_type = Some(state::ZplInstructionType::MaxiCode);
                }

                cmd::Command::Tlc39 {
                    orientation,
                    c39_width,
                    c39_ratio,
                    c39_height,
                    mpdf_width,
                    mpdf_row_height,
                } => {
                    self.state.attributes.orientation = *orientation;
                    self.state.barcode_extra.tlc_c39_width = c39_width.unwrap_or(2);
                    self.state.barcode_extra.tlc_c39_ratio = c39_ratio.unwrap_or(2.0);
                    self.state.barcode_extra.tlc_c39_height = c39_height.unwrap_or(40);
                    self.state.barcode_extra.tlc_mpdf_width = mpdf_width.unwrap_or(2);
                    self.state.barcode_extra.tlc_mpdf_row_height = mpdf_row_height.unwrap_or(4);
                    self.state.instruction_type = Some(state::ZplInstructionType::Tlc39);
                }

                cmd::Command::GraphicDiagonal {
                    width,
                    height,
                    thickness,
                    line_color,
                    diagonal_orientation,
                } => {
                    self.state.metrics.width = width.unwrap_or(3).max(3);
                    self.state.metrics.height = height.unwrap_or(3).max(3);
                    self.state.metrics.thickness = thickness.unwrap_or(1).max(1);
                    self.state.attributes.line_color = *line_color;
                    self.state.attributes.mode = *diagonal_orientation;
                    self.state.instruction_type = Some(state::ZplInstructionType::GraphicDiagonal);
                }

                cmd::Command::DataMatrix {
                    orientation,
                    height,
                    quality,
                    columns,
                    rows,
                    format_id,
                    escape_char,
                    aspect_ratio,
                } => {
                    self.state.attributes.orientation = *orientation;
                    // ZPL II `^BX` does not inherit `^BY` module width.
                    self.state.metrics.thickness = height.unwrap_or(2);
                    self.state.barcode_extra.dm_quality = quality.unwrap_or(200);
                    self.state.barcode_extra.dm_columns = *columns;
                    self.state.barcode_extra.dm_rows = *rows;
                    self.state.barcode_extra.dm_format_id = *format_id;
                    self.state.barcode_extra.dm_escape_char = *escape_char;
                    self.state.barcode_extra.dm_aspect_ratio = *aspect_ratio;
                    self.state.instruction_type = Some(state::ZplInstructionType::DataMatrix);
                }

                cmd::Command::Pdf417 {
                    orientation,
                    height,
                    security_level,
                    columns,
                    rows,
                    truncate,
                } => {
                    self.state.attributes.orientation = *orientation;
                    // Do NOT inherit raw `^BY` bar height as PDF417 row height.
                    self.state.metrics.height = height.unwrap_or(10);
                    self.state.params.model = security_level.unwrap_or(0);
                    self.state.barcode_extra.pdf_columns = *columns;
                    self.state.barcode_extra.pdf_rows = *rows;
                    self.state.barcode_extra.pdf_truncate =
                        truncate.map(bool::from).unwrap_or(false);
                    self.state.instruction_type = Some(state::ZplInstructionType::Pdf417);
                }

                cmd::Command::QRCode {
                    orientation,
                    model,
                    magnification,
                    error_correction,
                    mask,
                } => {
                    self.state.attributes.orientation = *orientation;
                    self.state.params.model = model.unwrap_or(2);
                    // ZPL II `^BQ` does not inherit `^BY` module width.
                    self.state.metrics.thickness = magnification.unwrap_or(2);
                    self.state.attributes.error_correction = *error_correction;
                    // Preserve omitted `^BQ` mask as `u32::MAX` (auto-select optimal ISO mask).
                    self.state.params.mask = mask.unwrap_or(u32::MAX);
                    self.state.instruction_type = Some(state::ZplInstructionType::QRCode);
                }

                cmd::Command::MicroPdf417 {
                    orientation,
                    height,
                    mode,
                } => {
                    self.state.attributes.orientation = *orientation;
                    self.state.metrics.height = height.unwrap_or(10);
                    self.state.params.model = mode.unwrap_or(0);
                    self.state.instruction_type = Some(state::ZplInstructionType::MicroPdf417);
                }

                cmd::Command::AztecCode {
                    orientation,
                    magnification,
                    extended_channel,
                    ecc_percent,
                    menu_symbol,
                    symbols_count,
                    id_field,
                } => {
                    self.state.attributes.orientation = *orientation;
                    self.state.metrics.thickness = magnification.unwrap_or(2);
                    self.state.barcode_extra.aztec_extended_channel =
                        extended_channel.unwrap_or(false);
                    self.state.barcode_extra.aztec_ecc_percent = ecc_percent.unwrap_or(0);
                    self.state.barcode_extra.aztec_menu_symbol = menu_symbol.unwrap_or(false);
                    self.state.barcode_extra.aztec_symbols_count = symbols_count.unwrap_or(1);
                    self.state.barcode_extra.aztec_id_field = id_field.clone();
                    self.state.instruction_type = Some(state::ZplInstructionType::AztecCode);
                }

                cmd::Command::GS1DataBar {
                    orientation,
                    symbology_type,
                    magnification,
                    separator_height,
                    height,
                    segment_width,
                } => {
                    self.state.attributes.orientation = *orientation;
                    self.state.barcode_extra.databar_type = symbology_type.unwrap_or(1);
                    self.state.barcode_extra.databar_magnification = magnification.unwrap_or(1);
                    self.state.barcode_extra.databar_separator_height =
                        separator_height.unwrap_or(1);
                    self.state.metrics.height = height.unwrap_or(25);
                    self.state.barcode_extra.databar_segment_width = segment_width.unwrap_or(22);
                    self.state.instruction_type = Some(state::ZplInstructionType::GS1DataBar);
                }

                cmd::Command::CustomImage {
                    width,
                    height,
                    data,
                } => {
                    self.state.metrics.width = *width;
                    self.state.metrics.height = *height;
                    self.state.value = Some(data.clone());
                    self.state.instruction_type = Some(state::ZplInstructionType::CustomImage);
                }

                cmd::Command::IfCondition { variable, value } => {
                    self.state.condition = Some((variable.clone(), value.clone()));
                }

                // Apply the instruction with the current state
                cmd::Command::FieldSeparator => {
                    // If `^FX comment^FS` appears mid-field before data/graphic, do not
                    // prematurely flush or reset active field positioning/font state.
                    if was_comment
                        && self.state.instruction_type.is_none()
                        && self.state.value.is_none()
                    {
                        continue;
                    }

                    let is_typeset = self.state.is_typeset;
                    let (raw_x, raw_y) = if is_typeset {
                        (self.state.typeset.x, self.state.typeset.y)
                    } else {
                        (self.state.position.x, self.state.position.y)
                    };
                    let x = raw_x.saturating_add(self.state.label_home.x);
                    let y = raw_y.saturating_add(self.state.label_home.y);

                    let raw_data = self.state.value.take().unwrap_or_default();
                    let is_empty_data = raw_data.is_empty();
                    let data = common::TemplateString::compile(&raw_data);
                    let reverse_print = self.state.reverse ^ self.state.label_reverse;
                    let condition = self
                        .state
                        .condition
                        .take()
                        .map(|(v, e)| common::IfPredicate::from_parts(&v, &e));
                    let default_orient = self.state.default_orientation;

                    let before_len = instructions.len();

                    if let Some(instr_type) = &self.state.instruction_type {
                        match instr_type {
                            state::ZplInstructionType::GraphicBox => {
                                instructions.push(common::ZplInstruction::GraphicBox {
                                    x,
                                    y,
                                    width: self.state.metrics.width,
                                    height: self.state.metrics.height,
                                    thickness: self.state.metrics.thickness,
                                    color: self.state.attributes.line_color.unwrap_or('B'),
                                    custom_color: current_line_rgb,
                                    rounding: self.state.params.rounding,
                                    reverse_print,
                                    condition,
                                });
                            }
                            state::ZplInstructionType::GraphicCircle => {
                                let diameter = self.state.metrics.width;
                                if diameter.is_multiple_of(2) {
                                    instructions.push(common::ZplInstruction::GraphicCircle {
                                        x,
                                        y,
                                        radius: diameter / 2,
                                        thickness: self.state.metrics.thickness,
                                        color: self.state.attributes.line_color.unwrap_or('B'),
                                        custom_color: current_line_rgb,
                                        reverse_print,
                                        condition,
                                    });
                                } else {
                                    // Preserve exact odd diameters (radius * 2 would truncate).
                                    instructions.push(common::ZplInstruction::GraphicEllipse {
                                        x,
                                        y,
                                        width: diameter,
                                        height: diameter,
                                        thickness: self.state.metrics.thickness,
                                        color: self.state.attributes.line_color.unwrap_or('B'),
                                        custom_color: current_line_rgb,
                                        reverse_print,
                                        condition,
                                    });
                                }
                            }
                            state::ZplInstructionType::GraphicEllipse => {
                                instructions.push(common::ZplInstruction::GraphicEllipse {
                                    x,
                                    y,
                                    width: self.state.metrics.width,
                                    height: self.state.metrics.height,
                                    thickness: self.state.metrics.thickness,
                                    color: self.state.attributes.line_color.unwrap_or('B'),
                                    custom_color: current_line_rgb,
                                    reverse_print,
                                    condition,
                                });
                            }
                            state::ZplInstructionType::GraphicField => {
                                let g_data = pending_graphic_arc
                                    .take()
                                    .or_else(|| self.state.graphic_data.take().map(Arc::from));
                                if let Some(g_data) = g_data {
                                    instructions.push(common::ZplInstruction::GraphicField {
                                        x,
                                        y,
                                        width: self.state.metrics.width,
                                        height: self.state.metrics.height,
                                        data: g_data,
                                        reverse_print,
                                        condition,
                                    });
                                }
                            }
                            state::ZplInstructionType::CustomImage => {
                                instructions.push(common::ZplInstruction::CustomImage {
                                    x,
                                    y,
                                    width: self.state.metrics.width,
                                    height: self.state.metrics.height,
                                    data,
                                    condition,
                                });
                            }
                            state::ZplInstructionType::Code128 => {
                                instructions.push(common::ZplInstruction::Code128 {
                                    x,
                                    y,
                                    orientation: self
                                        .state
                                        .attributes
                                        .orientation
                                        .unwrap_or(default_orient),
                                    height: self.state.metrics.height,
                                    module_width: if self.state.barcode_metrics.thickness > 0 {
                                        self.state.barcode_metrics.thickness
                                    } else {
                                        2
                                    },
                                    ratio: self.state.params.ratio.unwrap_or(DEFAULT_BAR_RATIO)
                                        as f32,
                                    interpretation_line: self
                                        .state
                                        .attributes
                                        .interpretation_line
                                        .unwrap_or('Y'),
                                    interpretation_line_above: self
                                        .state
                                        .attributes
                                        .interpretation_above
                                        .unwrap_or('N'),
                                    check_digit: self.state.attributes.check_digit.unwrap_or('N'),
                                    mode: self.state.attributes.mode.unwrap_or('N'),
                                    data,
                                    reverse_print,
                                    condition,
                                });
                            }
                            state::ZplInstructionType::Code39 => {
                                instructions.push(common::ZplInstruction::Code39 {
                                    x,
                                    y,
                                    orientation: self
                                        .state
                                        .attributes
                                        .orientation
                                        .unwrap_or(default_orient),
                                    check_digit: self.state.attributes.check_digit.unwrap_or('N'),
                                    height: self.state.metrics.height,
                                    module_width: if self.state.barcode_metrics.thickness > 0 {
                                        self.state.barcode_metrics.thickness
                                    } else {
                                        2
                                    },
                                    ratio: self.state.params.ratio.unwrap_or(DEFAULT_BAR_RATIO)
                                        as f32,
                                    interpretation_line: self
                                        .state
                                        .attributes
                                        .interpretation_line
                                        .unwrap_or('Y'),
                                    interpretation_line_above: self
                                        .state
                                        .attributes
                                        .interpretation_above
                                        .unwrap_or('N'),
                                    data,
                                    reverse_print,
                                    condition,
                                });
                            }
                            state::ZplInstructionType::Barcode1D(kind) => {
                                instructions.push(common::ZplInstruction::Barcode1D {
                                    kind: *kind,
                                    x,
                                    y,
                                    orientation: self
                                        .state
                                        .attributes
                                        .orientation
                                        .unwrap_or(default_orient),
                                    height: self.state.metrics.height,
                                    module_width: if self.state.barcode_metrics.thickness > 0 {
                                        self.state.barcode_metrics.thickness
                                    } else {
                                        2
                                    },
                                    ratio: self.state.params.ratio.unwrap_or(DEFAULT_BAR_RATIO)
                                        as f32,
                                    check_digit: self.state.attributes.check_digit.unwrap_or('N'),
                                    print_check_digit: self
                                        .state
                                        .barcode_extra
                                        .print_check_digit
                                        .unwrap_or('N'),
                                    interpretation_line: self
                                        .state
                                        .attributes
                                        .interpretation_line
                                        .unwrap_or('Y'),
                                    interpretation_line_above: self
                                        .state
                                        .attributes
                                        .interpretation_above
                                        .unwrap_or('N'),
                                    start_char: self.state.barcode_extra.start_char.unwrap_or('A'),
                                    stop_char: self.state.barcode_extra.stop_char.unwrap_or('A'),
                                    data,
                                    reverse_print,
                                    condition,
                                });
                            }
                            state::ZplInstructionType::GraphicDiagonal => {
                                instructions.push(common::ZplInstruction::GraphicDiagonal {
                                    x,
                                    y,
                                    width: self.state.metrics.width,
                                    height: self.state.metrics.height,
                                    thickness: self.state.metrics.thickness,
                                    color: self.state.attributes.line_color.unwrap_or('B'),
                                    custom_color: current_line_rgb,
                                    diagonal_orientation: self.state.attributes.mode.unwrap_or('R'),
                                    reverse_print,
                                    condition,
                                });
                            }
                            state::ZplInstructionType::DataMatrix => {
                                instructions.push(common::ZplInstruction::DataMatrix {
                                    x,
                                    y,
                                    orientation: self
                                        .state
                                        .attributes
                                        .orientation
                                        .unwrap_or(default_orient),
                                    module_size: self.state.metrics.thickness,
                                    quality: self.state.barcode_extra.dm_quality,
                                    columns: self.state.barcode_extra.dm_columns,
                                    rows: self.state.barcode_extra.dm_rows,
                                    format_id: self.state.barcode_extra.dm_format_id,
                                    escape_char: self.state.barcode_extra.dm_escape_char,
                                    aspect_ratio: self.state.barcode_extra.dm_aspect_ratio,
                                    data,
                                    reverse_print,
                                    condition,
                                });
                            }
                            state::ZplInstructionType::Pdf417 => {
                                instructions.push(common::ZplInstruction::Pdf417 {
                                    x,
                                    y,
                                    orientation: self
                                        .state
                                        .attributes
                                        .orientation
                                        .unwrap_or(default_orient),
                                    row_height: self.state.metrics.height,
                                    module_width: if self.state.barcode_metrics.thickness > 0 {
                                        self.state.barcode_metrics.thickness
                                    } else {
                                        2
                                    },
                                    security_level: self.state.params.model,
                                    columns: self.state.barcode_extra.pdf_columns,
                                    rows: self.state.barcode_extra.pdf_rows,
                                    truncate: self.state.barcode_extra.pdf_truncate,
                                    data,
                                    reverse_print,
                                    condition,
                                });
                            }
                            state::ZplInstructionType::QRCode => {
                                instructions.push(common::ZplInstruction::QRCode {
                                    x,
                                    y,
                                    orientation: self
                                        .state
                                        .attributes
                                        .orientation
                                        .unwrap_or(default_orient),
                                    model: self.state.params.model,
                                    magnification: self.state.metrics.thickness,
                                    error_correction: self
                                        .state
                                        .attributes
                                        .error_correction
                                        .unwrap_or('M'),
                                    mask: self.state.params.mask,
                                    data,
                                    reverse_print,
                                    condition,
                                });
                            }
                            state::ZplInstructionType::MicroPdf417 => {
                                instructions.push(common::ZplInstruction::MicroPdf417 {
                                    x,
                                    y,
                                    orientation: self
                                        .state
                                        .attributes
                                        .orientation
                                        .unwrap_or(default_orient),
                                    height: self.state.metrics.height,
                                    mode: self.state.params.model,
                                    data,
                                    reverse_print,
                                    condition,
                                });
                            }
                            state::ZplInstructionType::AztecCode => {
                                instructions.push(common::ZplInstruction::AztecCode {
                                    x,
                                    y,
                                    orientation: self
                                        .state
                                        .attributes
                                        .orientation
                                        .unwrap_or(default_orient),
                                    magnification: self.state.metrics.thickness,
                                    extended_channel: self
                                        .state
                                        .barcode_extra
                                        .aztec_extended_channel,
                                    ecc_percent: self.state.barcode_extra.aztec_ecc_percent,
                                    menu_symbol: self.state.barcode_extra.aztec_menu_symbol,
                                    symbols_count: self.state.barcode_extra.aztec_symbols_count,
                                    id_field: self.state.barcode_extra.aztec_id_field.take(),
                                    data,
                                    reverse_print,
                                    condition,
                                });
                            }
                            state::ZplInstructionType::GS1DataBar => {
                                instructions.push(common::ZplInstruction::GS1DataBar {
                                    x,
                                    y,
                                    orientation: self
                                        .state
                                        .attributes
                                        .orientation
                                        .unwrap_or(default_orient),
                                    symbology_type: self.state.barcode_extra.databar_type,
                                    magnification: self.state.barcode_extra.databar_magnification,
                                    separator_height: self
                                        .state
                                        .barcode_extra
                                        .databar_separator_height,
                                    height: self.state.metrics.height,
                                    segment_width: self.state.barcode_extra.databar_segment_width,
                                    data,
                                    reverse_print,
                                    condition,
                                });
                            }
                            state::ZplInstructionType::Codablock => {
                                instructions.push(common::ZplInstruction::Codablock {
                                    x,
                                    y,
                                    orientation: self
                                        .state
                                        .attributes
                                        .orientation
                                        .unwrap_or(default_orient),
                                    row_height: self.state.metrics.height,
                                    module_width: if self.state.barcode_metrics.thickness > 0 {
                                        self.state.barcode_metrics.thickness
                                    } else {
                                        2
                                    },
                                    security: self.state.barcode_extra.cb_security,
                                    columns: self.state.barcode_extra.cb_columns,
                                    rows: self.state.barcode_extra.cb_rows,
                                    mode: self.state.barcode_extra.cb_mode,
                                    data,
                                    reverse_print,
                                    condition,
                                });
                            }
                            state::ZplInstructionType::Code49 => {
                                instructions.push(common::ZplInstruction::Code49 {
                                    x,
                                    y,
                                    orientation: self
                                        .state
                                        .attributes
                                        .orientation
                                        .unwrap_or(default_orient),
                                    row_height: self.state.metrics.height,
                                    module_width: if self.state.barcode_metrics.thickness > 0 {
                                        self.state.barcode_metrics.thickness
                                    } else {
                                        2
                                    },
                                    interpretation_line: self
                                        .state
                                        .attributes
                                        .interpretation_line
                                        .unwrap_or('N'),
                                    mode: self.state.attributes.mode.unwrap_or('A'),
                                    data,
                                    reverse_print,
                                    condition,
                                });
                            }
                            state::ZplInstructionType::MaxiCode => {
                                instructions.push(common::ZplInstruction::MaxiCode {
                                    x,
                                    y,
                                    mode: self.state.barcode_extra.maxi_mode,
                                    symbol_number: self.state.barcode_extra.maxi_symbol_number,
                                    total_symbols: self.state.barcode_extra.maxi_total_symbols,
                                    data,
                                    reverse_print,
                                    condition,
                                });
                            }
                            state::ZplInstructionType::Tlc39 => {
                                instructions.push(common::ZplInstruction::Tlc39 {
                                    x,
                                    y,
                                    orientation: self
                                        .state
                                        .attributes
                                        .orientation
                                        .unwrap_or(default_orient),
                                    c39_width: self.state.barcode_extra.tlc_c39_width,
                                    c39_ratio: self.state.barcode_extra.tlc_c39_ratio,
                                    c39_height: self.state.barcode_extra.tlc_c39_height,
                                    mpdf_width: self.state.barcode_extra.tlc_mpdf_width,
                                    mpdf_row_height: self.state.barcode_extra.tlc_mpdf_row_height,
                                    data,
                                    reverse_print,
                                    condition,
                                });
                            }
                            state::ZplInstructionType::Text => {
                                instructions.push(common::ZplInstruction::Text {
                                    x,
                                    y,
                                    font: self.state.font.font_name,
                                    height: self.state.font.height,
                                    width: self.state.font.width,
                                    orientation: self
                                        .state
                                        .font
                                        .orientation
                                        .unwrap_or(default_orient),
                                    text: data,
                                    reverse_print,
                                    color: current_text_rgb,
                                    block: self.state.field_block.take(),
                                    condition,
                                });
                            }
                        }
                    } else if !is_empty_data {
                        instructions.push(common::ZplInstruction::Text {
                            x,
                            y,
                            font: self.state.font.font_name,
                            height: self.state.font.height,
                            width: self.state.font.width,
                            orientation: self.state.font.orientation.unwrap_or(default_orient),
                            text: data,
                            reverse_print,
                            color: current_text_rgb,
                            block: self.state.field_block.take(),
                            condition,
                        });
                    }

                    if instructions.len() > before_len {
                        meta.typeset_flags.push(is_typeset);
                    }

                    pending_graphic_arc = None;
                    self.state.reset_field_state();
                    field_font_overridden = false;
                }

                cmd::Command::PrintQuantity { .. }
                | cmd::Command::Serialization { .. }
                | cmd::Command::UnsupportedCommand { .. } => {}
            }
        }

        Ok((instructions, meta))
    }
}
