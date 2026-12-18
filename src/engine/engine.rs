use std::collections::HashMap;
use std::sync::Arc;

use crate::{
    FontManager, ZplError, ZplResult,
    ast::{cmd, parse_zpl},
    engine::{
        backend, common, diagnostics, font, intr,
        text_block::{measure_text_dots, typeset_box_origin, typeset_text_origin, wrap_text_block},
    },
    template::{MissingVariablePolicy, VariableResolver, ZplDiagnostic},
};

/// The main entry point for processing and rendering ZPL labels.
///
/// `ZplEngine` holds the parsed instructions, label dimensions, and configuration
/// required to render a label using a specific backend.
#[derive(Debug)]
pub struct ZplEngine {
    commands: Vec<cmd::Command>,
    instructions: Vec<common::ZplInstruction>,
    typeset_flags: Vec<bool>,
    print_width: Option<u32>,
    label_length: Option<u32>,
    width: common::Unit,
    height: common::Unit,
    resolution: common::Resolution,
    fonts: Option<Arc<font::FontManager>>,
    missing_variable_policy: MissingVariablePolicy,
}

const _: () = {
    const fn assert_send_sync<T: Send + Sync>() {}
    assert_send_sync::<ZplEngine>();
};

impl ZplEngine {
    /// Creates a new `ZplEngine` instance by parsing a ZPL string.
    ///
    /// # Arguments
    /// * `zpl` - The raw ZPL string to parse.
    /// * `width` - The physical width of the label.
    /// * `height` - The physical height of the label.
    /// * `resolution` - The printing resolution (DPI).
    ///
    /// # Errors
    /// Returns an error if the ZPL is invalid or if the instruction building fails.
    pub fn new(
        zpl: &str,
        width: common::Unit,
        height: common::Unit,
        resolution: common::Resolution,
    ) -> ZplResult<Self> {
        let commands = parse_zpl(zpl)?;
        if commands.is_empty() {
            return Err(ZplError::EmptyInput);
        }

        let (instructions, meta) =
            intr::ZplInstructionBuilder::new(&commands).build_with_metadata()?;

        Ok(Self {
            commands,
            instructions,
            typeset_flags: meta.typeset_flags,
            print_width: meta.print_width,
            label_length: meta.label_length,
            width,
            height,
            resolution,
            fonts: None,
            missing_variable_policy: MissingVariablePolicy::default(),
        })
    }

    /// Configures how missing `{{var}}` placeholders are handled during rendering and export.
    pub fn with_missing_variable_policy(mut self, policy: MissingVariablePolicy) -> Self {
        self.missing_variable_policy = policy;
        self
    }

    /// Returns a deduplicated, insertion-ordered list of template variable names referenced
    /// across `^FD`, `^FV`, `^GIC`, and `^IFC` commands.
    pub fn variables(&self) -> Vec<String> {
        diagnostics::collect_variables(&self.commands)
    }

    /// Inspects the parsed label and returns non-fatal diagnostics for unsupported commands,
    /// custom `zpl-forge` extensions, and elements positioned outside the label bounds.
    pub fn diagnostics(&self) -> Vec<ZplDiagnostic> {
        diagnostics::collect_diagnostics(
            &self.commands,
            &self.instructions,
            self.page_dimensions().ok(),
        )
    }

    /// Returns the print width specified by `^PW`, if present in the ZPL.
    pub fn print_width(&self) -> Option<u32> {
        self.print_width
    }

    /// Returns the label length specified by `^LL`, if present in the ZPL.
    pub fn label_length(&self) -> Option<u32> {
        self.label_length
    }

    pub(crate) fn commands(&self) -> &[cmd::Command] {
        &self.commands
    }

    pub(crate) fn missing_variable_policy(&self) -> MissingVariablePolicy {
        self.missing_variable_policy
    }

    /// Sets the font manager to be used during rendering.
    ///
    /// If no font manager is provided, a default one will be used.
    pub fn set_fonts(&mut self, fonts: Arc<font::FontManager>) {
        self.fonts = Some(fonts);
    }

    /// Configures the font manager to be used during rendering (builder pattern).
    pub fn with_fonts(mut self, fonts: Arc<font::FontManager>) -> Self {
        self.fonts = Some(fonts);
        self
    }

    fn page_dimensions(&self) -> ZplResult<(u32, u32)> {
        let dpi = self.resolution.dpi();
        if !dpi.is_finite() || dpi <= 0.0 {
            return Err(ZplError::InstructionError(
                "Resolution must be finite and positive".into(),
            ));
        }
        let width = self.width.to_dots(self.resolution);
        let height = self.height.to_dots(self.resolution);
        crate::limits::validate_raster_dimensions(width, height)?;
        Ok((width, height))
    }

    /// Renders the parsed instructions into an existing backend without consuming it.
    ///
    /// Calls `backend.reset()` before configuring page dimensions and fonts so the caller
    /// can reuse the same backend instance across multiple renders.
    pub fn render_with<B: backend::ZplForgeBackend, V: VariableResolver + ?Sized>(
        &self,
        backend: &mut B,
        variables: &V,
    ) -> ZplResult<()> {
        let (w_dots, h_dots) = self.page_dimensions()?;
        let font_manager = match &self.fonts {
            Some(fonts) => fonts.clone(),
            None => FontManager::shared_default(),
        };

        backend.reset();
        backend.setup_page(w_dots as f64, h_dots as f64, self.resolution.dpi());
        backend.setup_font_manager(font_manager.clone());

        self.render_instructions(backend, variables, &font_manager)
    }

    /// Renders the parsed instructions using any [`VariableResolver`] and returns the output bytes.
    pub fn render_resolved<B: backend::ZplForgeBackend, V: VariableResolver + ?Sized>(
        &self,
        mut backend: B,
        variables: &V,
    ) -> ZplResult<Vec<u8>> {
        self.render_with(&mut backend, variables)?;
        backend.finalize()
    }

    /// Renders the parsed instructions using the provided backend.
    ///
    /// Retains `&HashMap<String, String>` to avoid type-inference ambiguity on `&HashMap::new()`.
    /// For zero-copy resolvers (`&[(&str, &str)]`, `BTreeMap`, `()`, `FnResolver`), use
    /// [`Self::render_with`] or [`Self::render_resolved`].
    pub fn render<B: backend::ZplForgeBackend>(
        &self,
        backend: B,
        variables: &HashMap<String, String>,
    ) -> ZplResult<Vec<u8>> {
        self.render_resolved(backend, variables)
    }

    /// Renders the same parsed template multiple times into a single multi-page document,
    /// using a different set of variables for each page.
    pub fn render_pages<B: backend::ZplForgeBackend, V: VariableResolver>(
        &self,
        mut backend: B,
        pages_variables: &[V],
    ) -> ZplResult<Vec<u8>> {
        if pages_variables.is_empty() {
            return Ok(Vec::new());
        }

        let (w_dots, h_dots) = self.page_dimensions()?;
        let font_manager = match &self.fonts {
            Some(fonts) => fonts.clone(),
            None => FontManager::shared_default(),
        };

        backend.setup_page(w_dots as f64, h_dots as f64, self.resolution.dpi());
        backend.setup_font_manager(font_manager.clone());

        for (page_idx, variables) in pages_variables.iter().enumerate() {
            if page_idx > 0 {
                backend.new_page()?;
            }
            self.render_instructions(&mut backend, variables, &font_manager)?;
        }

        backend.finalize()
    }

    /// Helper method to execute the parsed instructions on the provided backend.
    fn render_instructions<B: backend::ZplForgeBackend, V: VariableResolver + ?Sized>(
        &self,
        backend: &mut B,
        variables: &V,
        font_manager: &FontManager,
    ) -> ZplResult<()> {
        for (idx, instruction) in self.instructions.iter().enumerate() {
            let is_typeset = self.typeset_flags.get(idx).copied().unwrap_or(false);

            if let common::ZplInstruction::PageBreak = instruction {
                backend.new_page()?;
                continue;
            }

            let condition = match instruction {
                common::ZplInstruction::PageBreak => continue,
                common::ZplInstruction::Text { condition, .. } => condition,
                common::ZplInstruction::GraphicBox { condition, .. } => condition,
                common::ZplInstruction::GraphicCircle { condition, .. } => condition,
                common::ZplInstruction::GraphicEllipse { condition, .. } => condition,
                common::ZplInstruction::GraphicField { condition, .. } => condition,
                common::ZplInstruction::CustomImage { condition, .. } => condition,
                common::ZplInstruction::Code128 { condition, .. } => condition,
                common::ZplInstruction::QRCode { condition, .. } => condition,
                common::ZplInstruction::Code39 { condition, .. } => condition,
                common::ZplInstruction::DataMatrix { condition, .. } => condition,
                common::ZplInstruction::Pdf417 { condition, .. } => condition,
                common::ZplInstruction::Barcode1D { condition, .. } => condition,
                common::ZplInstruction::GraphicDiagonal { condition, .. } => condition,
                common::ZplInstruction::MicroPdf417 { condition, .. } => condition,
                common::ZplInstruction::AztecCode { condition, .. } => condition,
                common::ZplInstruction::GS1DataBar { condition, .. } => condition,
                common::ZplInstruction::Codablock { condition, .. } => condition,
                common::ZplInstruction::Code49 { condition, .. } => condition,
                common::ZplInstruction::MaxiCode { condition, .. } => condition,
                common::ZplInstruction::Tlc39 { condition, .. } => condition,
            };

            if let Some(predicate) = condition
                && !predicate.matches(variables)
            {
                continue;
            }

            let policy = self.missing_variable_policy;

            match instruction {
                common::ZplInstruction::PageBreak => {}
                common::ZplInstruction::Text {
                    condition: _,
                    x,
                    y,
                    font,
                    height,
                    width,
                    orientation,
                    text,
                    reverse_print,
                    color,
                    block,
                } => {
                    let resolved = text.resolve(variables, policy)?;
                    #[cfg(any(feature = "png", feature = "pdf"))]
                    let (baseline, cell_h) = {
                        let layout = font_manager.text_layout(*font, *height, *width);
                        let b = layout
                            .map(|(_, l)| l.baseline.round().max(0.0) as u32)
                            .unwrap_or_else(|| height.unwrap_or(9));
                        let c = layout
                            .map(|(_, l)| l.cell_h.round().max(1.0) as u32)
                            .unwrap_or_else(|| height.unwrap_or(9));
                        (b, c)
                    };
                    #[cfg(not(any(feature = "png", feature = "pdf")))]
                    let (baseline, cell_h) = {
                        let h = height.unwrap_or(9).max(1);
                        (h, h)
                    };

                    let Some(b) = block else {
                        let (tx, ty) = if is_typeset {
                            let tw =
                                measure_text_dots(font_manager, *font, *height, *width, &resolved);
                            typeset_text_origin(*x, *y, *orientation, baseline, cell_h, tw)
                        } else {
                            (*x, *y)
                        };
                        backend.draw_text(&backend::TextDraw {
                            x: tx,
                            y: ty,
                            font: *font,
                            height: *height,
                            width: *width,
                            orientation: *orientation,
                            text: &resolved,
                            reverse_print: *reverse_print,
                            color: *color,
                        })?;
                        continue;
                    };

                    let (base_x, base_y) = if is_typeset {
                        typeset_text_origin(*x, *y, *orientation, baseline, cell_h, b.width)
                    } else {
                        (*x, *y)
                    };

                    let measure =
                        |s: &str| measure_text_dots(font_manager, *font, *height, *width, s);
                    let cont_width = b.width.saturating_sub(b.indent);
                    let lines = wrap_text_block(&resolved, b.width, cont_width, measure);
                    let max_lines = b.max_lines.max(1) as usize;
                    let n_lines = lines.len().min(max_lines);

                    let line_advance = (i64::from(cell_h) + i64::from(b.line_spacing)).max(1);
                    let block_span = (n_lines.saturating_sub(1) as i64)
                        .checked_mul(line_advance)
                        .ok_or_else(|| {
                            ZplError::InstructionError("Text block span overflow".into())
                        })?;
                    let max_block_span = (max_lines.saturating_sub(1) as i64)
                        .checked_mul(line_advance)
                        .ok_or_else(|| {
                            ZplError::InstructionError("Text block span overflow".into())
                        })?;

                    let coordinate = |origin: u32, offset: i64| {
                        i64::from(origin)
                            .checked_add(offset)
                            .and_then(|value| u32::try_from(value.max(0)).ok())
                            .ok_or_else(|| {
                                ZplError::InstructionError("Text block coordinate overflow".into())
                            })
                    };

                    let rotated_offset = |jx: i64, lw: i64, ly: i64| -> (i64, i64) {
                        match orientation {
                            // Labelary/Zebra anchors ^FB with 'R' to max_lines rather than actual line count.
                            'R' => (max_block_span - ly, jx),
                            'I' => (i64::from(b.width) - jx - lw, block_span - ly),
                            'B' => (ly, i64::from(b.width) - jx - lw),
                            _ => (jx, ly),
                        }
                    };

                    for (i, line) in lines.iter().take(n_lines).enumerate() {
                        if line.text.is_empty() {
                            continue;
                        }
                        let lw = i64::from(line.width);
                        let indent = if i > 0 { i64::from(b.indent) } else { 0 };
                        let avail = (i64::from(b.width) - indent).max(0);
                        let ly = i as i64 * line_advance;

                        if b.justification == 'J' && !line.is_last_in_paragraph {
                            let words: Vec<&str> = line.text.split(' ').collect();
                            if words.len() >= 2 {
                                let word_widths: Vec<i64> =
                                    words.iter().map(|w| i64::from(measure(w))).collect();
                                let words_sum: i64 = word_widths.iter().sum();
                                let gaps = (words.len() - 1) as i64;
                                let total_space = (avail - words_sum).max(0);
                                let base_gap = total_space / gaps;
                                let remainder = total_space % gaps;
                                let mut cursor = indent;

                                for (wi, (word, &ww)) in
                                    words.iter().zip(word_widths.iter()).enumerate()
                                {
                                    let (dx, dy) = rotated_offset(cursor, ww, ly);
                                    backend.draw_text(&backend::TextDraw {
                                        x: coordinate(base_x, dx)?,
                                        y: coordinate(base_y, dy)?,
                                        font: *font,
                                        height: *height,
                                        width: *width,
                                        orientation: *orientation,
                                        text: word,
                                        reverse_print: *reverse_print,
                                        color: *color,
                                    })?;
                                    if (wi as i64) < gaps {
                                        let extra = if (wi as i64) < remainder { 1 } else { 0 };
                                        cursor += ww + base_gap + extra;
                                    }
                                }
                                continue;
                            }
                        }

                        let jx = match b.justification {
                            // Labelary centers continuation lines across full block width without +indent.
                            'C' => (i64::from(b.width) - lw).max(0) / 2,
                            'R' => indent + (avail - lw).max(0),
                            _ => indent,
                        };
                        let (dx, dy) = rotated_offset(jx, lw, ly);
                        backend.draw_text(&backend::TextDraw {
                            x: coordinate(base_x, dx)?,
                            y: coordinate(base_y, dy)?,
                            font: *font,
                            height: *height,
                            width: *width,
                            orientation: *orientation,
                            text: &line.text,
                            reverse_print: *reverse_print,
                            color: *color,
                        })?;
                    }
                }
                common::ZplInstruction::GraphicBox {
                    condition: _,
                    x,
                    y,
                    width,
                    height,
                    thickness,
                    color,
                    custom_color,
                    rounding,
                    reverse_print,
                } => {
                    let (gx, gy) = if is_typeset {
                        typeset_box_origin(*x, *y, 'N', *height)
                    } else {
                        (*x, *y)
                    };
                    let style = backend::ShapeStyle {
                        color: *color,
                        custom_color: *custom_color,
                        reverse_print: *reverse_print,
                    };
                    backend.draw_box(gx, gy, *width, *height, *thickness, *rounding, &style)?;
                }
                common::ZplInstruction::GraphicCircle {
                    condition: _,
                    x,
                    y,
                    radius,
                    thickness,
                    color,
                    custom_color,
                    reverse_print,
                } => {
                    let (gx, gy) = if is_typeset {
                        typeset_box_origin(*x, *y, 'N', radius.saturating_mul(2))
                    } else {
                        (*x, *y)
                    };
                    let style = backend::ShapeStyle {
                        color: *color,
                        custom_color: *custom_color,
                        reverse_print: *reverse_print,
                    };
                    backend.draw_circle(gx, gy, *radius, *thickness, &style)?;
                }
                common::ZplInstruction::GraphicEllipse {
                    condition: _,
                    x,
                    y,
                    width,
                    height,
                    thickness,
                    color,
                    custom_color,
                    reverse_print,
                } => {
                    let (gx, gy) = if is_typeset {
                        typeset_box_origin(*x, *y, 'N', *height)
                    } else {
                        (*x, *y)
                    };
                    let style = backend::ShapeStyle {
                        color: *color,
                        custom_color: *custom_color,
                        reverse_print: *reverse_print,
                    };
                    backend.draw_ellipse(gx, gy, *width, *height, *thickness, &style)?;
                }
                common::ZplInstruction::GraphicField {
                    condition: _,
                    x,
                    y,
                    width,
                    height,
                    data,
                    reverse_print,
                } => {
                    let (gx, gy) = if is_typeset {
                        typeset_box_origin(*x, *y, 'N', *height)
                    } else {
                        (*x, *y)
                    };
                    backend.draw_graphic_field(gx, gy, *width, *height, data, *reverse_print)?;
                }
                common::ZplInstruction::Code128 {
                    condition: _,
                    x,
                    y,
                    orientation,
                    height,
                    module_width,
                    ratio,
                    interpretation_line,
                    interpretation_line_above,
                    check_digit,
                    mode,
                    data,
                    reverse_print,
                } => {
                    let (bx, by) = if is_typeset {
                        typeset_box_origin(*x, *y, *orientation, *height)
                    } else {
                        (*x, *y)
                    };
                    let resolved = data.resolve(variables, policy)?;
                    backend.draw_barcode(&backend::BarcodeDraw {
                        x: bx,
                        y: by,
                        data: &resolved,
                        reverse_print: *reverse_print,
                        spec: backend::BarcodeSpec::Code128(common::Code128Config {
                            orientation: *orientation,
                            height: *height,
                            module_width: *module_width,
                            ratio: *ratio,
                            interpretation_line: *interpretation_line,
                            interpretation_line_above: *interpretation_line_above,
                            check_digit: *check_digit,
                            mode: *mode,
                        }),
                    })?;
                }
                common::ZplInstruction::QRCode {
                    condition: _,
                    x,
                    y,
                    orientation,
                    model,
                    magnification,
                    error_correction,
                    mask,
                    data,
                    reverse_print,
                } => {
                    let resolved = data.resolve(variables, policy)?;
                    backend.draw_barcode(&backend::BarcodeDraw {
                        x: *x,
                        y: *y,
                        data: &resolved,
                        reverse_print: *reverse_print,
                        spec: backend::BarcodeSpec::QrCode(common::QrCodeConfig {
                            orientation: *orientation,
                            model: *model,
                            magnification: *magnification,
                            error_correction: *error_correction,
                            mask: *mask,
                        }),
                    })?;
                }
                common::ZplInstruction::Barcode1D {
                    condition: _,
                    kind,
                    x,
                    y,
                    orientation,
                    height,
                    module_width,
                    ratio,
                    check_digit,
                    print_check_digit,
                    interpretation_line,
                    interpretation_line_above,
                    start_char,
                    stop_char,
                    data,
                    reverse_print,
                } => {
                    let (bx, by) = if is_typeset {
                        typeset_box_origin(*x, *y, *orientation, *height)
                    } else {
                        (*x, *y)
                    };
                    let resolved = data.resolve(variables, policy)?;
                    backend.draw_barcode(&backend::BarcodeDraw {
                        x: bx,
                        y: by,
                        data: &resolved,
                        reverse_print: *reverse_print,
                        spec: backend::BarcodeSpec::Barcode1D(common::Barcode1DConfig {
                            kind: *kind,
                            orientation: *orientation,
                            height: *height,
                            module_width: *module_width,
                            ratio: *ratio,
                            check_digit: *check_digit,
                            print_check_digit: *print_check_digit,
                            interpretation_line: *interpretation_line,
                            interpretation_line_above: *interpretation_line_above,
                            start_char: *start_char,
                            stop_char: *stop_char,
                        }),
                    })?;
                }
                common::ZplInstruction::GraphicDiagonal {
                    condition: _,
                    x,
                    y,
                    width,
                    height,
                    thickness,
                    color,
                    custom_color,
                    diagonal_orientation,
                    reverse_print,
                } => {
                    let (gx, gy) = if is_typeset {
                        typeset_box_origin(*x, *y, 'N', *height)
                    } else {
                        (*x, *y)
                    };
                    let style = backend::ShapeStyle {
                        color: *color,
                        custom_color: *custom_color,
                        reverse_print: *reverse_print,
                    };
                    backend.draw_diagonal(
                        gx,
                        gy,
                        *width,
                        *height,
                        *thickness,
                        *diagonal_orientation,
                        &style,
                    )?;
                }
                common::ZplInstruction::DataMatrix {
                    condition: _,
                    x,
                    y,
                    orientation,
                    module_size,
                    quality,
                    columns,
                    rows,
                    format_id,
                    escape_char,
                    aspect_ratio,
                    data,
                    reverse_print,
                } => {
                    let resolved = data.resolve(variables, policy)?;
                    backend.draw_barcode(&backend::BarcodeDraw {
                        x: *x,
                        y: *y,
                        data: &resolved,
                        reverse_print: *reverse_print,
                        spec: backend::BarcodeSpec::DataMatrix(common::DataMatrixConfig {
                            orientation: *orientation,
                            module_size: *module_size,
                            quality: *quality,
                            columns: *columns,
                            rows: *rows,
                            format_id: *format_id,
                            escape_char: *escape_char,
                            aspect_ratio: *aspect_ratio,
                        }),
                    })?;
                }
                common::ZplInstruction::Pdf417 {
                    condition: _,
                    x,
                    y,
                    orientation,
                    row_height,
                    module_width,
                    security_level,
                    columns,
                    rows,
                    truncate,
                    data,
                    reverse_print,
                } => {
                    let (bx, by) = if is_typeset {
                        typeset_box_origin(*x, *y, *orientation, *row_height)
                    } else {
                        (*x, *y)
                    };
                    let resolved = data.resolve(variables, policy)?;
                    backend.draw_barcode(&backend::BarcodeDraw {
                        x: bx,
                        y: by,
                        data: &resolved,
                        reverse_print: *reverse_print,
                        spec: backend::BarcodeSpec::Pdf417(common::Pdf417Config {
                            orientation: *orientation,
                            row_height: *row_height,
                            module_width: *module_width,
                            security_level: *security_level,
                            columns: *columns,
                            rows: *rows,
                            truncate: *truncate,
                        }),
                    })?;
                }
                common::ZplInstruction::Code39 {
                    condition: _,
                    x,
                    y,
                    orientation,
                    check_digit,
                    height,
                    module_width,
                    ratio,
                    interpretation_line,
                    interpretation_line_above,
                    data,
                    reverse_print,
                } => {
                    let (bx, by) = if is_typeset {
                        typeset_box_origin(*x, *y, *orientation, *height)
                    } else {
                        (*x, *y)
                    };
                    let resolved = data.resolve(variables, policy)?;
                    backend.draw_barcode(&backend::BarcodeDraw {
                        x: bx,
                        y: by,
                        data: &resolved,
                        reverse_print: *reverse_print,
                        spec: backend::BarcodeSpec::Code39(common::Code39Config {
                            orientation: *orientation,
                            check_digit: *check_digit,
                            height: *height,
                            module_width: *module_width,
                            ratio: *ratio,
                            interpretation_line: *interpretation_line,
                            interpretation_line_above: *interpretation_line_above,
                        }),
                    })?;
                }
                common::ZplInstruction::CustomImage {
                    condition: _,
                    x,
                    y,
                    width,
                    height,
                    data,
                } => {
                    let (gx, gy) = if is_typeset {
                        typeset_box_origin(*x, *y, 'N', *height)
                    } else {
                        (*x, *y)
                    };
                    backend.draw_custom_image(
                        gx,
                        gy,
                        *width,
                        *height,
                        &data.resolve(variables, policy)?,
                    )?;
                }
                common::ZplInstruction::MicroPdf417 {
                    condition: _,
                    x,
                    y,
                    orientation,
                    height,
                    mode,
                    data,
                    reverse_print,
                } => {
                    let (bx, by) = if is_typeset {
                        typeset_box_origin(*x, *y, *orientation, *height)
                    } else {
                        (*x, *y)
                    };
                    let resolved = data.resolve(variables, policy)?;
                    backend.draw_barcode(&backend::BarcodeDraw {
                        x: bx,
                        y: by,
                        data: &resolved,
                        reverse_print: *reverse_print,
                        spec: backend::BarcodeSpec::MicroPdf417(common::MicroPdf417Config {
                            orientation: *orientation,
                            height: *height,
                            mode: *mode,
                        }),
                    })?;
                }
                common::ZplInstruction::AztecCode {
                    condition: _,
                    x,
                    y,
                    orientation,
                    magnification,
                    extended_channel,
                    ecc_percent,
                    menu_symbol,
                    symbols_count,
                    id_field,
                    data,
                    reverse_print,
                } => {
                    let resolved = data.resolve(variables, policy)?;
                    backend.draw_barcode(&backend::BarcodeDraw {
                        x: *x,
                        y: *y,
                        data: &resolved,
                        reverse_print: *reverse_print,
                        spec: backend::BarcodeSpec::Aztec(common::AztecConfig {
                            orientation: *orientation,
                            magnification: *magnification,
                            extended_channel: *extended_channel,
                            ecc_percent: *ecc_percent,
                            menu_symbol: *menu_symbol,
                            symbols_count: *symbols_count,
                            id_field: id_field.as_deref(),
                        }),
                    })?;
                }
                common::ZplInstruction::GS1DataBar {
                    condition: _,
                    x,
                    y,
                    orientation,
                    symbology_type,
                    magnification,
                    separator_height,
                    height,
                    segment_width,
                    data,
                    reverse_print,
                } => {
                    let (bx, by) = if is_typeset {
                        typeset_box_origin(*x, *y, *orientation, *height)
                    } else {
                        (*x, *y)
                    };
                    let resolved = data.resolve(variables, policy)?;
                    backend.draw_barcode(&backend::BarcodeDraw {
                        x: bx,
                        y: by,
                        data: &resolved,
                        reverse_print: *reverse_print,
                        spec: backend::BarcodeSpec::Gs1DataBar(common::Gs1DataBarConfig {
                            orientation: *orientation,
                            symbology_type: *symbology_type,
                            magnification: *magnification,
                            separator_height: *separator_height,
                            height: *height,
                            segment_width: *segment_width,
                        }),
                    })?;
                }
                common::ZplInstruction::Codablock {
                    condition: _,
                    x,
                    y,
                    orientation,
                    row_height,
                    module_width,
                    security,
                    columns,
                    rows,
                    mode,
                    data,
                    reverse_print,
                } => {
                    let (bx, by) = if is_typeset {
                        typeset_box_origin(*x, *y, *orientation, *row_height)
                    } else {
                        (*x, *y)
                    };
                    let resolved = data.resolve(variables, policy)?;
                    backend.draw_barcode(&backend::BarcodeDraw {
                        x: bx,
                        y: by,
                        data: &resolved,
                        reverse_print: *reverse_print,
                        spec: backend::BarcodeSpec::Codablock(common::CodablockConfig {
                            orientation: *orientation,
                            row_height: *row_height,
                            module_width: *module_width,
                            security: *security,
                            columns: *columns,
                            rows: *rows,
                            mode: *mode,
                        }),
                    })?;
                }
                common::ZplInstruction::Code49 {
                    condition: _,
                    x,
                    y,
                    orientation,
                    row_height,
                    module_width,
                    interpretation_line,
                    mode,
                    data,
                    reverse_print,
                } => {
                    let (bx, by) = if is_typeset {
                        typeset_box_origin(*x, *y, *orientation, *row_height)
                    } else {
                        (*x, *y)
                    };
                    let resolved = data.resolve(variables, policy)?;
                    backend.draw_barcode(&backend::BarcodeDraw {
                        x: bx,
                        y: by,
                        data: &resolved,
                        reverse_print: *reverse_print,
                        spec: backend::BarcodeSpec::Code49(common::Code49Config {
                            orientation: *orientation,
                            row_height: *row_height,
                            module_width: *module_width,
                            interpretation_line: *interpretation_line,
                            mode: *mode,
                        }),
                    })?;
                }
                common::ZplInstruction::MaxiCode {
                    condition: _,
                    x,
                    y,
                    mode,
                    symbol_number,
                    total_symbols,
                    data,
                    reverse_print,
                } => {
                    let resolved = data.resolve(variables, policy)?;
                    backend.draw_barcode(&backend::BarcodeDraw {
                        x: *x,
                        y: *y,
                        data: &resolved,
                        reverse_print: *reverse_print,
                        spec: backend::BarcodeSpec::MaxiCode(common::MaxiCodeConfig {
                            mode: *mode,
                            symbol_number: *symbol_number,
                            total_symbols: *total_symbols,
                        }),
                    })?;
                }
                common::ZplInstruction::Tlc39 {
                    condition: _,
                    x,
                    y,
                    orientation,
                    c39_width,
                    c39_ratio,
                    c39_height,
                    mpdf_width,
                    mpdf_row_height,
                    data,
                    reverse_print,
                } => {
                    let (bx, by) = if is_typeset {
                        typeset_box_origin(*x, *y, *orientation, *c39_height)
                    } else {
                        (*x, *y)
                    };
                    let resolved = data.resolve(variables, policy)?;
                    backend.draw_barcode(&backend::BarcodeDraw {
                        x: bx,
                        y: by,
                        data: &resolved,
                        reverse_print: *reverse_print,
                        spec: backend::BarcodeSpec::Tlc39(common::Tlc39Config {
                            orientation: *orientation,
                            c39_width: *c39_width,
                            c39_ratio: *c39_ratio,
                            c39_height: *c39_height,
                            mpdf_width: *mpdf_width,
                            mpdf_row_height: *mpdf_row_height,
                        }),
                    })?;
                }
            }
        }

        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ast::parse_zpl;
    use crate::template::{DiagnosticKind, DiagnosticSeverity};

    #[test]
    fn parser_and_state_machine_smoke_tests() {
        let zpl = "preamble text\n^xa^pw812^ll1218^lh10,20^cf,30^fwn^fo50,60,1^gb100,,4^fx mid note^fs^fdHello^fs^xz\ntrailing";
        let cmds = parse_zpl(zpl).unwrap();
        let (instrs, meta) = intr::ZplInstructionBuilder::new(&cmds)
            .build_with_metadata()
            .unwrap();
        assert_eq!(meta.print_width, Some(812));
        assert_eq!(meta.label_length, Some(1218));
        assert!(!instrs.is_empty());
    }

    #[test]
    fn fh_template_does_not_double_decode_vars_and_supports_ci27() {
        let out = intr::unescape_hex_template("_80_{{price}}_20OK", '_', 27).unwrap();
        assert_eq!(out, "€_{{price}} OK");
    }

    #[test]
    fn fr_is_idempotent_and_xors_with_lr() {
        let zpl = "^XA^LRY^FO10,10^FR^FR^FDHi^FS^XZ";
        let cmds = parse_zpl(zpl).unwrap();
        let instrs = intr::ZplInstructionBuilder::new(&cmds).build().unwrap();
        match &instrs[0] {
            common::ZplInstruction::Text { reverse_print, .. } => assert!(!*reverse_print),
            other => panic!("Expected Text, got {other:?}"),
        }
    }

    #[test]
    fn cf_vs_a_preserves_default_and_clears_stale_width() {
        let zpl = "^XA^CF0,30,25^FO10,10^FDOne^FS^FO10,50^A0N,20^FDTwo^FS^FO10,90^FDThree^FS^XZ";
        let cmds = parse_zpl(zpl).unwrap();
        let instrs = intr::ZplInstructionBuilder::new(&cmds).build().unwrap();
        assert_eq!(instrs.len(), 3);
        match (&instrs[0], &instrs[1], &instrs[2]) {
            (
                common::ZplInstruction::Text {
                    font: f1,
                    height: h1,
                    width: w1,
                    ..
                },
                common::ZplInstruction::Text {
                    font: f2,
                    height: h2,
                    width: w2,
                    ..
                },
                common::ZplInstruction::Text {
                    font: f3,
                    height: h3,
                    width: w3,
                    ..
                },
            ) => {
                assert_eq!((*f1, *h1, *w1), ('0', Some(30), Some(25)));
                assert_eq!((*f2, *h2, *w2), ('0', Some(20), None));
                assert_eq!((*f3, *h3, *w3), ('0', Some(30), Some(25)));
            }
            _ => panic!("Expected 3 Text instructions"),
        }
    }

    #[test]
    fn dg_and_xg_magnify_bitmap() {
        let zpl = "~DGR:DOT.GRF,1,1,80^XA^FO10,10^XGR:DOT.GRF,2,3^FS^XZ";
        let cmds = parse_zpl(zpl).unwrap();
        let instrs = intr::ZplInstructionBuilder::new(&cmds).build().unwrap();
        match &instrs[0] {
            common::ZplInstruction::GraphicField {
                x,
                y,
                width,
                height,
                data,
                ..
            } => {
                assert_eq!((*x, *y, *width, *height), (10, 10, 16, 3));
                assert_eq!(&**data, &[0xC0, 0x00, 0xC0, 0x00, 0xC0, 0x00]);
            }
            other => panic!("Expected GraphicField, got {other:?}"),
        }
    }

    struct CountingBackend {
        resets: usize,
        texts: Vec<String>,
        colors: Vec<Option<[u8; 3]>>,
    }

    impl CountingBackend {
        fn new() -> Self {
            Self {
                resets: 0,
                texts: Vec::new(),
                colors: Vec::new(),
            }
        }
    }

    impl backend::ZplForgeBackend for CountingBackend {
        fn setup_page(&mut self, _w: f64, _h: f64, _res: f32) {}
        fn setup_font_manager(&mut self, _fm: Arc<FontManager>) {}
        fn reset(&mut self) {
            self.resets += 1;
            self.texts.clear();
            self.colors.clear();
        }
        fn draw_text(&mut self, draw: &backend::TextDraw<'_>) -> ZplResult<()> {
            self.texts.push(draw.text.to_owned());
            self.colors.push(draw.color);
            Ok(())
        }
        fn draw_box(
            &mut self,
            _: u32,
            _: u32,
            _: u32,
            _: u32,
            _: u32,
            _: u32,
            _: &backend::ShapeStyle,
        ) -> ZplResult<()> {
            Ok(())
        }
        fn draw_circle(
            &mut self,
            _: u32,
            _: u32,
            _: u32,
            _: u32,
            _: &backend::ShapeStyle,
        ) -> ZplResult<()> {
            Ok(())
        }
        fn draw_ellipse(
            &mut self,
            _: u32,
            _: u32,
            _: u32,
            _: u32,
            _: u32,
            _: &backend::ShapeStyle,
        ) -> ZplResult<()> {
            Ok(())
        }
        fn draw_diagonal(
            &mut self,
            _: u32,
            _: u32,
            _: u32,
            _: u32,
            _: u32,
            _: char,
            _: &backend::ShapeStyle,
        ) -> ZplResult<()> {
            Ok(())
        }
        fn draw_graphic_field(
            &mut self,
            _: u32,
            _: u32,
            _: u32,
            _: u32,
            _: &[u8],
            _: bool,
        ) -> ZplResult<()> {
            Ok(())
        }
        fn draw_custom_image(&mut self, _: u32, _: u32, _: u32, _: u32, _: &str) -> ZplResult<()> {
            Ok(())
        }
        fn draw_barcode(&mut self, _: &backend::BarcodeDraw<'_>) -> ZplResult<()> {
            Ok(())
        }
        fn finalize(&mut self) -> ZplResult<Vec<u8>> {
            Ok(Vec::new())
        }
    }

    #[test]
    fn template_string_static_fast_path_and_policies() {
        let stat = common::TemplateString::compile("plain text");
        assert!(stat.is_static());
        assert_eq!(stat.as_static(), Some("plain text"));
        assert_eq!(
            stat.resolve(&(), MissingVariablePolicy::Error).unwrap(),
            "plain text"
        );

        let comp = common::TemplateString::compile("Hi {{name}}, {{role}}!");
        assert!(!comp.is_static());
        let vars: Vec<&str> = comp.raw_variables().collect();
        assert_eq!(vars, vec!["name", "role"]);
        assert_eq!(
            comp.resolve(&[("name", "Ana")], MissingVariablePolicy::KeepLiteral)
                .unwrap(),
            "Hi Ana, {{role}}!"
        );
        assert_eq!(
            comp.resolve(&[("name", "Ana")], MissingVariablePolicy::Empty)
                .unwrap(),
            "Hi Ana, !"
        );
        assert!(
            comp.resolve(&[("name", "Ana")], MissingVariablePolicy::Error)
                .is_err()
        );
    }

    #[test]
    fn render_with_reuses_backend_and_evaluates_colors_and_ifc() {
        let engine = ZplEngine::new(
            "^XA^GTC#f0a^FO10,10^FD{{name}}^FS^FO10,40^IFCvip,^FDVIP^FS^FO10,70^IFC!banned,^FDOK^FS^XZ",
            common::Unit::Dots(200),
            common::Unit::Dots(200),
            common::Resolution::Dpi203,
        )
        .unwrap()
        .with_missing_variable_policy(MissingVariablePolicy::Empty);

        let mut backend = CountingBackend::new();
        engine
            .render_with(&mut backend, &[("name", "Ada"), ("vip", "1")])
            .unwrap();
        assert_eq!(backend.resets, 1);
        assert_eq!(backend.texts, vec!["Ada", "VIP", "OK"]);
        assert_eq!(backend.colors[0], Some([0xFF, 0x00, 0xAA]));

        engine
            .render_with(&mut backend, &[("banned", "yes")])
            .unwrap();
        assert_eq!(backend.resets, 2);
        assert_eq!(backend.texts, vec![""]);
    }

    #[test]
    fn variables_and_diagnostics_report_expected_entries() {
        let engine = ZplEngine::new(
            "^XA^GTC#FF0000^ZZ1^FO10,10^IFCflag,^FD{{a}} {{a}} {{b}}^FS^FO500,10^GB100,20,2^FS^XZ",
            common::Unit::Dots(200),
            common::Unit::Dots(200),
            common::Resolution::Dpi203,
        )
        .unwrap();

        assert_eq!(engine.variables(), vec!["flag", "a", "b"]);

        let diags = engine.diagnostics();
        assert!(
            diags
                .iter()
                .any(|d| d.kind == DiagnosticKind::UnsupportedCommand
                    && d.severity == DiagnosticSeverity::Warning)
        );
        assert!(
            diags
                .iter()
                .any(|d| d.kind == DiagnosticKind::CustomExtension
                    && d.severity == DiagnosticSeverity::Info)
        );
        assert!(
            diags.iter().any(|d| d.kind == DiagnosticKind::OutOfBounds
                && d.severity == DiagnosticSeverity::Warning)
        );
    }

    #[test]
    fn invalid_hex_color_rejected_eagerly_in_ir() {
        let res = ZplEngine::new(
            "^XA^GTC#ZZZZZZ^FO10,10^FDHi^FS^XZ",
            common::Unit::Dots(200),
            common::Unit::Dots(200),
            common::Resolution::Dpi203,
        );
        assert!(res.is_err());
    }
}
