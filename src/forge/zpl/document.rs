//! Editable AST document representation for formatting, minifying, shifting, and rescaling ZPL.

use super::transpile::{emit_any_command, is_label_state_command};
use crate::ZplResult;
use crate::ast::cmd::Command;

/// Editable AST representation of a ZPL template/label stream.
///
/// Supports formatting, minification, coordinate shifting, and DPI rescaling
/// without exposing internal `nom` parser types or resorting to fragile regex edits.
#[derive(Debug, Clone)]
pub struct ZplDocument {
    commands: Vec<Command>,
}

impl ZplDocument {
    /// Parses a ZPL string into an editable [`ZplDocument`].
    ///
    /// # Errors
    /// Returns [`crate::ZplError::ParseError`] on malformed syntax or [`crate::ZplError::EmptyInput`] if empty.
    pub fn parse(zpl: &str) -> ZplResult<Self> {
        let commands = crate::ast::parse_zpl(zpl)?;
        if commands.is_empty() {
            return Err(crate::ZplError::EmptyInput);
        }
        Ok(Self { commands })
    }

    /// Formats the document as indented, multi-line ZPL.
    pub fn format_pretty(&self) -> String {
        let mut out = String::new();
        let mut in_label = false;
        let mut in_field = false;

        for cmd in &self.commands {
            match cmd {
                Command::StartFormat => {
                    if !out.is_empty() {
                        if !out.ends_with('\n') {
                            out.push('\n');
                        }
                        out.push('\n');
                    }
                    out.push_str("^XA\n");
                    in_label = true;
                    in_field = false;
                }
                Command::EndFormat => {
                    if in_field {
                        out.push('\n');
                        in_field = false;
                    }
                    out.push_str("^XZ");
                    in_label = false;
                }
                Command::FieldSeparator => {
                    if !in_field && in_label {
                        out.push_str("  ");
                    }
                    out.push_str("^FS\n");
                    in_field = false;
                }
                _ if is_label_state_command(cmd) && !in_field => {
                    if in_label {
                        out.push_str("  ");
                    }
                    emit_any_command(&mut out, cmd);
                    out.push('\n');
                }
                other => {
                    if !in_field {
                        if in_label {
                            out.push_str("  ");
                        }
                        in_field = true;
                    }
                    emit_any_command(&mut out, other);
                }
            }
        }

        if out.ends_with('\n') {
            out.pop();
        }
        out
    }

    /// Emits compact single-line ZPL with `^FX` comments and extra whitespace removed.
    pub fn minify(&self) -> String {
        let mut out = String::new();
        for cmd in &self.commands {
            if matches!(cmd, Command::Comment { .. }) {
                continue;
            }
            emit_any_command(&mut out, cmd);
        }
        out
    }

    /// Shifts `^FO`, `^FT`, and `^LH` coordinates by `(dx, dy)` dots, clamping at `>= 0`.
    pub fn shift(&mut self, dx: i32, dy: i32) {
        let shift_opt = |coord: &mut Option<u32>, delta: i32| {
            if let Some(c) = coord {
                *c = i64::from(*c).saturating_add(i64::from(delta)).max(0) as u32;
            }
        };
        for cmd in &mut self.commands {
            match cmd {
                Command::FieldOrigin { x, y, .. }
                | Command::FieldTypeset { x, y, .. }
                | Command::LabelHome { x, y } => {
                    shift_opt(x, dx);
                    shift_opt(y, dy);
                }
                _ => {}
            }
        }
    }

    /// Rescales coordinates, font dimensions, graphic dimensions, barcode heights,
    /// `^BY` module width, `^PW`/`^LL`/`^LH`, and `^FB` width/spacing/indent from `from_dpi` to `to_dpi`.
    ///
    /// No-op if either DPI is non-finite or non-positive.
    pub fn rescale_dpi(&mut self, from_dpi: f32, to_dpi: f32) {
        if !from_dpi.is_finite() || !to_dpi.is_finite() || from_dpi <= 0.0 || to_dpi <= 0.0 {
            return;
        }
        let scale = f64::from(to_dpi) / f64::from(from_dpi);
        let scale_u32 = |v: u32| -> u32 {
            if v == 0 {
                0
            } else {
                (f64::from(v) * scale).round().max(1.0) as u32
            }
        };
        let scale_opt_u32 = |opt: &mut Option<u32>| {
            if let Some(v) = opt {
                *v = scale_u32(*v);
            }
        };
        let scale_opt_i32 = |opt: &mut Option<i32>| {
            if let Some(v) = opt {
                *v = (f64::from(*v) * scale).round() as i32;
            }
        };

        for cmd in &mut self.commands {
            match cmd {
                Command::LabelHome { x, y }
                | Command::FieldOrigin { x, y, .. }
                | Command::FieldTypeset { x, y, .. } => {
                    scale_opt_u32(x);
                    scale_opt_u32(y);
                }
                Command::PrintWidth { width } => scale_opt_u32(width),
                Command::LabelLength { length } => scale_opt_u32(length),
                Command::FontSpec { height, width, .. }
                | Command::FontSpecFull { height, width, .. }
                | Command::FontByName { height, width, .. } => {
                    scale_opt_u32(height);
                    scale_opt_u32(width);
                }
                Command::FieldBlock {
                    width,
                    line_spacing,
                    indent,
                    ..
                } => {
                    scale_opt_u32(width);
                    scale_opt_i32(line_spacing);
                    scale_opt_u32(indent);
                }
                Command::GraphicBox {
                    width,
                    height,
                    border_thickness,
                    ..
                }
                | Command::GraphicEllipse {
                    width,
                    height,
                    border_thickness,
                    ..
                } => {
                    scale_opt_u32(width);
                    scale_opt_u32(height);
                    scale_opt_u32(border_thickness);
                }
                Command::GraphicCircle {
                    diameter,
                    border_thickness,
                    ..
                } => {
                    scale_opt_u32(diameter);
                    scale_opt_u32(border_thickness);
                }
                Command::GraphicDiagonal {
                    width,
                    height,
                    thickness,
                    ..
                } => {
                    scale_opt_u32(width);
                    scale_opt_u32(height);
                    scale_opt_u32(thickness);
                }
                Command::BarcodeDefault {
                    module_width,
                    height,
                    ..
                } => {
                    scale_opt_u32(module_width);
                    scale_opt_u32(height);
                }
                Command::Code128 { height, .. }
                | Command::Code39 { height, .. }
                | Command::Barcode1D { height, .. }
                | Command::Codabar { height, .. }
                | Command::Msi { height, .. }
                | Command::Codablock { height, .. }
                | Command::Code49 { height, .. }
                | Command::DataMatrix { height, .. }
                | Command::Pdf417 { height, .. }
                | Command::MicroPdf417 { height, .. }
                | Command::GS1DataBar { height, .. } => {
                    scale_opt_u32(height);
                }
                Command::Tlc39 {
                    c39_width,
                    c39_height,
                    mpdf_width,
                    mpdf_row_height,
                    ..
                } => {
                    scale_opt_u32(c39_width);
                    scale_opt_u32(c39_height);
                    scale_opt_u32(mpdf_width);
                    scale_opt_u32(mpdf_row_height);
                }
                Command::CustomImage { width, height, .. } => {
                    *width = scale_u32(*width);
                    *height = scale_u32(*height);
                }
                _ => {}
            }
        }
    }

    /// Serializes the document back to ZPL (preserving custom extensions verbatim).
    pub fn to_zpl(&self) -> String {
        self.format_pretty()
    }
}
