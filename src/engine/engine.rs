use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use crate::{
    FontManager, ZplError, ZplResult,
    ast::{cmd, parse_zpl},
    engine::{backend, common, font, intr},
    forge::zpl::{
        DiagnosticKind, DiagnosticSeverity, MissingVariablePolicy, VariableResolver, ZplDiagnostic,
        ZplExportOptions, transpile_commands_with_policy,
    },
};

/// One wrapped line produced by `^FB` formatting.
#[derive(Debug, Clone, PartialEq, Eq)]
struct WrappedLine {
    text: String,
    width: u32,
    /// `true` if terminated by `\&` or end-of-block (so `'J'` stays left-aligned).
    is_last_in_paragraph: bool,
}

/// Measures the advance width of `text` in dots for the given ZPL font spec.
fn measure_text_dots(
    fm: &font::FontManager,
    font_char: char,
    height: Option<u32>,
    width: Option<u32>,
    text: &str,
) -> u32 {
    fm.measure_text(font_char, height, width, text)
}

/// Splits `^FB` text into paragraph segments handling `\&` (break), `\_` (space), and `\\` (`\`).
///
/// Returns `(segments, ended_with_break)` so a trailing `\&` does not inflate `block_span`.
fn split_fb_segments(text: &str) -> (Vec<String>, bool) {
    let mut segments = Vec::new();
    let mut current = String::new();
    let mut chars = text.chars().peekable();
    let mut ended_with_break = false;

    while let Some(ch) = chars.next() {
        if ch == '\\' {
            match chars.peek().copied() {
                Some('&') => {
                    chars.next();
                    segments.push(std::mem::take(&mut current));
                    ended_with_break = true;
                    continue;
                }
                Some('_') => {
                    chars.next();
                    current.push(' ');
                    ended_with_break = false;
                    continue;
                }
                Some('\\') => {
                    chars.next();
                    current.push('\\');
                    ended_with_break = false;
                    continue;
                }
                _ => {
                    current.push('\\');
                    ended_with_break = false;
                }
            }
        } else {
            current.push(ch);
            ended_with_break = false;
        }
    }

    if !ended_with_break || segments.is_empty() {
        segments.push(current);
    }

    (segments, ended_with_break)
}

/// Incremental O(W) greedy word-wrap for `^FB`.
///
/// Line 0 wraps within `first_width`; lines 1+ wrap within `cont_width` (`width - indent`).
/// Handles `\&` (explicit break), `\_` (space), and `\\` (literal backslash).
fn wrap_text_block<F: Fn(&str) -> u32>(
    text: &str,
    first_width: u32,
    cont_width: u32,
    measure: F,
) -> Vec<WrappedLine> {
    let (segments, _ended_with_break) = split_fb_segments(text);
    let space_w = measure(" ");
    let mut lines: Vec<WrappedLine> = Vec::new();

    for segment in segments {
        let mut line_max = if lines.is_empty() {
            first_width
        } else {
            cont_width
        };

        if line_max == 0 {
            let trimmed = segment.trim().to_owned();
            let w = if trimmed.is_empty() {
                0
            } else {
                measure(&trimmed)
            };
            lines.push(WrappedLine {
                text: trimmed,
                width: w,
                is_last_in_paragraph: true,
            });
            continue;
        }

        let mut current = String::new();
        let mut current_w = 0u32;

        for word in segment.split_whitespace() {
            let word_w = measure(word);
            let fits_on_current = if current.is_empty() {
                word_w <= line_max
            } else {
                current_w.saturating_add(space_w).saturating_add(word_w) <= line_max
            };

            if fits_on_current {
                if !current.is_empty() {
                    current.push(' ');
                    current_w = current_w.saturating_add(space_w);
                }
                current.push_str(word);
                current_w = current_w.saturating_add(word_w);
                continue;
            }

            if !current.is_empty() {
                lines.push(WrappedLine {
                    text: std::mem::take(&mut current),
                    width: current_w,
                    is_last_in_paragraph: false,
                });
                line_max = cont_width;
            }

            if word_w > line_max && line_max > 0 {
                // Hard-break an overlong word incrementally by character width.
                let mut piece = String::new();
                let mut piece_w = 0u32;
                let mut ch_buf = [0u8; 4];
                for ch in word.chars() {
                    let cw = measure(ch.encode_utf8(&mut ch_buf));
                    if !piece.is_empty() && piece_w.saturating_add(cw) > line_max {
                        lines.push(WrappedLine {
                            text: std::mem::take(&mut piece),
                            width: piece_w,
                            is_last_in_paragraph: false,
                        });
                        piece_w = 0;
                        line_max = cont_width;
                    }
                    piece.push(ch);
                    piece_w = piece_w.saturating_add(cw);
                }
                current = piece;
                current_w = piece_w;
            } else {
                current = word.to_owned();
                current_w = word_w;
            }
        }

        lines.push(WrappedLine {
            text: current,
            width: current_w,
            is_last_in_paragraph: true,
        });
    }

    lines
}

/// Computes the top-left origin from a `^FT` baseline-left coordinate for oriented text.
fn typeset_text_origin(
    x: u32,
    y: u32,
    orientation: char,
    baseline: u32,
    cell_h: u32,
    text_w: u32,
) -> (u32, u32) {
    let descent = cell_h.saturating_sub(baseline);
    match orientation {
        'R' => (x.saturating_sub(descent), y),
        'I' => (x.saturating_sub(text_w), y.saturating_sub(descent)),
        'B' => (x.saturating_sub(baseline), y.saturating_sub(text_w)),
        _ => (x, y.saturating_sub(baseline)),
    }
}

/// Computes the top-left origin from a `^FT` bottom-left coordinate for an oriented box/barcode.
fn typeset_box_origin(x: u32, y: u32, orientation: char, height: u32) -> (u32, u32) {
    match orientation {
        'R' => (x, y),
        'I' => (x, y),
        'B' => (x.saturating_sub(height), y),
        _ => (x, y.saturating_sub(height)),
    }
}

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
        let mut seen = HashSet::new();
        let mut out = Vec::new();
        let mut push = |name: &str| {
            let trimmed = name.trim();
            if !trimmed.is_empty() && seen.insert(trimmed.to_owned()) {
                out.push(trimmed.to_owned());
            }
        };

        for command in &self.commands {
            match command {
                cmd::Command::FieldData { data }
                | cmd::Command::FieldVariableData { data }
                | cmd::Command::CustomImage { data, .. } => {
                    let compiled = common::TemplateString::compile(data);
                    for var in compiled.raw_variables() {
                        push(var);
                    }
                }
                cmd::Command::IfCondition { variable, value } => {
                    let pred = common::IfPredicate::from_parts(variable, value);
                    push(pred.variable());
                }
                _ => {}
            }
        }
        out
    }

    /// Inspects the parsed label and returns non-fatal diagnostics for unsupported commands,
    /// custom `zpl-forge` extensions, and elements positioned outside the label bounds.
    pub fn diagnostics(&self) -> Vec<ZplDiagnostic> {
        let mut diags = Vec::new();

        for command in &self.commands {
            match command {
                cmd::Command::UnsupportedCommand { command, args } => {
                    diags.push(ZplDiagnostic {
                        severity: DiagnosticSeverity::Warning,
                        kind: DiagnosticKind::UnsupportedCommand,
                        message: format!("Unsupported command {command}{args}"),
                    });
                }
                cmd::Command::CustomImage { .. } => {
                    diags.push(ZplDiagnostic {
                        severity: DiagnosticSeverity::Info,
                        kind: DiagnosticKind::CustomExtension,
                        message: "Custom extension command ^GIC used".into(),
                    });
                }
                cmd::Command::GraphicTextColor { .. } => {
                    diags.push(ZplDiagnostic {
                        severity: DiagnosticSeverity::Info,
                        kind: DiagnosticKind::CustomExtension,
                        message: "Custom extension command ^GTC used".into(),
                    });
                }
                cmd::Command::GraphicLineColor { .. } => {
                    diags.push(ZplDiagnostic {
                        severity: DiagnosticSeverity::Info,
                        kind: DiagnosticKind::CustomExtension,
                        message: "Custom extension command ^GLC used".into(),
                    });
                }
                cmd::Command::IfCondition { .. } => {
                    diags.push(ZplDiagnostic {
                        severity: DiagnosticSeverity::Info,
                        kind: DiagnosticKind::CustomExtension,
                        message: "Custom extension command ^IFC used".into(),
                    });
                }
                _ => {}
            }
        }

        if let Ok((label_w, label_h)) = self.page_dimensions() {
            let check_bounds = |diags: &mut Vec<ZplDiagnostic>,
                                x: u32,
                                y: u32,
                                w: u32,
                                h: u32,
                                label: &str| {
                let right = x.saturating_add(w);
                let bottom = y.saturating_add(h);
                if x >= label_w || y >= label_h || right > label_w || bottom > label_h {
                    diags.push(ZplDiagnostic {
                        severity: DiagnosticSeverity::Warning,
                        kind: DiagnosticKind::OutOfBounds,
                        message: format!(
                            "{label} at ({x}, {y}) size {w}x{h} exceeds label bounds {label_w}x{label_h}"
                        ),
                    });
                }
            };

            for instruction in &self.instructions {
                match instruction {
                    common::ZplInstruction::PageBreak => {}
                    common::ZplInstruction::Text { x, y, .. } => {
                        check_bounds(&mut diags, *x, *y, 0, 0, "Text");
                    }
                    common::ZplInstruction::GraphicBox {
                        x,
                        y,
                        width,
                        height,
                        ..
                    } => check_bounds(&mut diags, *x, *y, *width, *height, "GraphicBox"),
                    common::ZplInstruction::GraphicCircle { x, y, radius, .. } => {
                        let d = radius.saturating_mul(2);
                        check_bounds(&mut diags, *x, *y, d, d, "GraphicCircle");
                    }
                    common::ZplInstruction::GraphicEllipse {
                        x,
                        y,
                        width,
                        height,
                        ..
                    } => check_bounds(&mut diags, *x, *y, *width, *height, "GraphicEllipse"),
                    common::ZplInstruction::GraphicDiagonal {
                        x,
                        y,
                        width,
                        height,
                        ..
                    } => check_bounds(&mut diags, *x, *y, *width, *height, "GraphicDiagonal"),
                    common::ZplInstruction::GraphicField {
                        x,
                        y,
                        width,
                        height,
                        ..
                    } => check_bounds(&mut diags, *x, *y, *width, *height, "GraphicField"),
                    common::ZplInstruction::CustomImage {
                        x,
                        y,
                        width,
                        height,
                        ..
                    } => check_bounds(&mut diags, *x, *y, *width, *height, "CustomImage"),
                    common::ZplInstruction::Code128 { x, y, height, .. } => {
                        check_bounds(&mut diags, *x, *y, 0, *height, "Code128");
                    }
                    common::ZplInstruction::Code39 { x, y, height, .. } => {
                        check_bounds(&mut diags, *x, *y, 0, *height, "Code39");
                    }
                    common::ZplInstruction::Barcode1D { x, y, height, .. } => {
                        check_bounds(&mut diags, *x, *y, 0, *height, "Barcode1D");
                    }
                    common::ZplInstruction::QRCode { x, y, .. } => {
                        check_bounds(&mut diags, *x, *y, 0, 0, "QRCode");
                    }
                    common::ZplInstruction::DataMatrix { x, y, .. } => {
                        check_bounds(&mut diags, *x, *y, 0, 0, "DataMatrix");
                    }
                    common::ZplInstruction::Pdf417 { x, y, .. } => {
                        check_bounds(&mut diags, *x, *y, 0, 0, "Pdf417");
                    }
                    common::ZplInstruction::MicroPdf417 { x, y, .. } => {
                        check_bounds(&mut diags, *x, *y, 0, 0, "MicroPdf417");
                    }
                    common::ZplInstruction::AztecCode { x, y, .. } => {
                        check_bounds(&mut diags, *x, *y, 0, 0, "AztecCode");
                    }
                    common::ZplInstruction::GS1DataBar { x, y, .. } => {
                        check_bounds(&mut diags, *x, *y, 0, 0, "GS1DataBar");
                    }
                    common::ZplInstruction::Codablock { x, y, .. } => {
                        check_bounds(&mut diags, *x, *y, 0, 0, "Codablock");
                    }
                    common::ZplInstruction::Code49 { x, y, .. } => {
                        check_bounds(&mut diags, *x, *y, 0, 0, "Code49");
                    }
                    common::ZplInstruction::MaxiCode { x, y, .. } => {
                        check_bounds(&mut diags, *x, *y, 0, 0, "MaxiCode");
                    }
                    common::ZplInstruction::Tlc39 { x, y, .. } => {
                        check_bounds(&mut diags, *x, *y, 0, 0, "Tlc39");
                    }
                }
            }
        }

        diags
    }

    /// Returns the print width specified by `^PW`, if present in the ZPL.
    pub fn print_width(&self) -> Option<u32> {
        self.print_width
    }

    /// Returns the label length specified by `^LL`, if present in the ZPL.
    pub fn label_length(&self) -> Option<u32> {
        self.label_length
    }

    /// Sets the font manager to be used during rendering.
    ///
    /// If no font manager is provided, a default one will be used.
    pub fn set_fonts(&mut self, fonts: Arc<font::FontManager>) {
        self.fonts = Some(fonts);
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
        crate::forge::validate_raster_dimensions(width, height)?;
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

    /// Renders the label directly to native vector PDF bytes using default backend settings.
    #[cfg(feature = "pdf")]
    pub fn to_pdf(&self) -> ZplResult<Vec<u8>> {
        self.render_resolved(crate::forge::pdf_native::PdfNativeBackend::new(), &())
    }

    /// Renders the label directly to PNG image bytes using default backend settings.
    #[cfg(feature = "png")]
    pub fn to_png(&self) -> ZplResult<Vec<u8>> {
        self.render_resolved(crate::forge::png::PngBackend::new(), &())
    }

    /// Exports the parsed template as official, printer-ready ZPL II text using default options.
    pub fn to_zpl<V: VariableResolver + ?Sized>(&self, variables: &V) -> ZplResult<String> {
        self.to_zpl_with_options(variables, &ZplExportOptions::default())
    }

    /// Exports the parsed template as official ZPL II text with custom export options.
    pub fn to_zpl_with_options<V: VariableResolver + ?Sized>(
        &self,
        variables: &V,
        options: &ZplExportOptions,
    ) -> ZplResult<String> {
        transpile_commands_with_policy(
            &self.commands,
            variables,
            options,
            self.missing_variable_policy,
        )
    }

    /// Exports the parsed template multiple times into a single concatenated official ZPL II
    /// stream, using a different variable map for each label.
    pub fn to_zpl_pages<V: VariableResolver>(&self, pages_variables: &[V]) -> ZplResult<String> {
        self.to_zpl_pages_with_options(pages_variables, &ZplExportOptions::default())
    }

    /// Exports multiple templated labels into a single official ZPL II stream with custom options.
    pub fn to_zpl_pages_with_options<V: VariableResolver>(
        &self,
        pages_variables: &[V],
        options: &ZplExportOptions,
    ) -> ZplResult<String> {
        if pages_variables.is_empty() {
            return Ok(String::new());
        }

        let mut output = String::new();
        for (idx, vars) in pages_variables.iter().enumerate() {
            let page_zpl = transpile_commands_with_policy(
                &self.commands,
                vars,
                options,
                self.missing_variable_policy,
            )?;
            if page_zpl.is_empty() {
                continue;
            }
            if idx > 0 && !output.is_empty() {
                output.push('\n');
            }
            output.push_str(&page_zpl);
        }
        Ok(output)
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
                        backend.draw_text(
                            tx,
                            ty,
                            *font,
                            *height,
                            *width,
                            *orientation,
                            &resolved,
                            *reverse_print,
                            color.map(common::format_hex_color),
                        )?;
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
                                    backend.draw_text(
                                        coordinate(base_x, dx)?,
                                        coordinate(base_y, dy)?,
                                        *font,
                                        *height,
                                        *width,
                                        *orientation,
                                        word,
                                        *reverse_print,
                                        color.map(common::format_hex_color),
                                    )?;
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
                        backend.draw_text(
                            coordinate(base_x, dx)?,
                            coordinate(base_y, dy)?,
                            *font,
                            *height,
                            *width,
                            *orientation,
                            &line.text,
                            *reverse_print,
                            color.map(common::format_hex_color),
                        )?;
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
                    backend.draw_graphic_box(
                        gx,
                        gy,
                        *width,
                        *height,
                        *thickness,
                        *color,
                        custom_color.map(common::format_hex_color),
                        *rounding,
                        *reverse_print,
                    )?;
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
                    backend.draw_graphic_circle(
                        gx,
                        gy,
                        *radius,
                        *thickness,
                        *color,
                        custom_color.map(common::format_hex_color),
                        *reverse_print,
                    )?;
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
                    backend.draw_graphic_ellipse(
                        gx,
                        gy,
                        *width,
                        *height,
                        *thickness,
                        *color,
                        custom_color.map(common::format_hex_color),
                        *reverse_print,
                    )?;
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
                    backend.draw_code128_with_config(
                        bx,
                        by,
                        common::Code128Config {
                            orientation: *orientation,
                            height: *height,
                            module_width: *module_width,
                            ratio: *ratio,
                            interpretation_line: *interpretation_line,
                            interpretation_line_above: *interpretation_line_above,
                            check_digit: *check_digit,
                            mode: *mode,
                        },
                        &data.resolve(variables, policy)?,
                        *reverse_print,
                    )?;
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
                    backend.draw_qr_code(
                        *x,
                        *y,
                        *orientation,
                        *model,
                        *magnification,
                        *error_correction,
                        *mask,
                        &data.resolve(variables, policy)?,
                        *reverse_print,
                    )?;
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
                    backend.draw_barcode_1d_with_config(
                        bx,
                        by,
                        common::Barcode1DConfig {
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
                        },
                        &data.resolve(variables, policy)?,
                        *reverse_print,
                    )?;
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
                    backend.draw_graphic_diagonal(
                        gx,
                        gy,
                        *width,
                        *height,
                        *thickness,
                        *color,
                        custom_color.map(common::format_hex_color),
                        *diagonal_orientation,
                        *reverse_print,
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
                    backend.draw_datamatrix_with_config(
                        *x,
                        *y,
                        common::DataMatrixConfig {
                            orientation: *orientation,
                            module_size: *module_size,
                            quality: *quality,
                            columns: *columns,
                            rows: *rows,
                            format_id: *format_id,
                            escape_char: *escape_char,
                            aspect_ratio: *aspect_ratio,
                        },
                        &data.resolve(variables, policy)?,
                        *reverse_print,
                    )?;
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
                    backend.draw_pdf417_with_config(
                        bx,
                        by,
                        common::Pdf417Config {
                            orientation: *orientation,
                            row_height: *row_height,
                            module_width: *module_width,
                            security_level: *security_level,
                            columns: *columns,
                            rows: *rows,
                            truncate: *truncate,
                        },
                        &data.resolve(variables, policy)?,
                        *reverse_print,
                    )?;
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
                    backend.draw_code39(
                        bx,
                        by,
                        *orientation,
                        *check_digit,
                        *height,
                        *module_width,
                        *ratio,
                        *interpretation_line,
                        *interpretation_line_above,
                        &data.resolve(variables, policy)?,
                        *reverse_print,
                    )?;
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
                    backend.draw_graphic_image_custom(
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
                    backend.draw_micropdf417(
                        bx,
                        by,
                        *orientation,
                        *height,
                        *mode,
                        &data.resolve(variables, policy)?,
                        *reverse_print,
                    )?;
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
                    backend.draw_aztec_with_config(
                        *x,
                        *y,
                        common::AztecConfig {
                            orientation: *orientation,
                            magnification: *magnification,
                            extended_channel: *extended_channel,
                            ecc_percent: *ecc_percent,
                            menu_symbol: *menu_symbol,
                            symbols_count: *symbols_count,
                            id_field: id_field.as_deref(),
                        },
                        &data.resolve(variables, policy)?,
                        *reverse_print,
                    )?;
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
                    backend.draw_gs1_databar(
                        bx,
                        by,
                        common::Gs1DataBarConfig {
                            orientation: *orientation,
                            symbology_type: *symbology_type,
                            magnification: *magnification,
                            separator_height: *separator_height,
                            height: *height,
                            segment_width: *segment_width,
                        },
                        &data.resolve(variables, policy)?,
                        *reverse_print,
                    )?;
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
                    backend.draw_codablock(
                        bx,
                        by,
                        common::CodablockConfig {
                            orientation: *orientation,
                            row_height: *row_height,
                            module_width: *module_width,
                            security: *security,
                            columns: *columns,
                            rows: *rows,
                            mode: *mode,
                        },
                        &data.resolve(variables, policy)?,
                        *reverse_print,
                    )?;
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
                    backend.draw_code49(
                        bx,
                        by,
                        common::Code49Config {
                            orientation: *orientation,
                            row_height: *row_height,
                            module_width: *module_width,
                            interpretation_line: *interpretation_line,
                            mode: *mode,
                        },
                        &data.resolve(variables, policy)?,
                        *reverse_print,
                    )?;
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
                    backend.draw_maxicode(
                        *x,
                        *y,
                        common::MaxiCodeConfig {
                            mode: *mode,
                            symbol_number: *symbol_number,
                            total_symbols: *total_symbols,
                        },
                        &data.resolve(variables, policy)?,
                        *reverse_print,
                    )?;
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
                    backend.draw_tlc39(
                        bx,
                        by,
                        common::Tlc39Config {
                            orientation: *orientation,
                            c39_width: *c39_width,
                            c39_ratio: *c39_ratio,
                            c39_height: *c39_height,
                            mpdf_width: *mpdf_width,
                            mpdf_row_height: *mpdf_row_height,
                        },
                        &data.resolve(variables, policy)?,
                        *reverse_print,
                    )?;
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

    #[test]
    fn fb_splits_escapes_and_ignores_trailing_break() {
        let (segs, trailing) = split_fb_segments(r"Line1\_A\\B\&Line2\&");
        assert!(trailing);
        assert_eq!(segs, vec!["Line1 A\\B", "Line2"]);

        let (segs2, trailing2) = split_fb_segments(r"A\&\&B");
        assert!(!trailing2);
        assert_eq!(segs2, vec!["A", "", "B"]);
    }

    #[test]
    fn fb_wraps_with_indent_subtracted_on_continuation_lines() {
        // Fixed 10 dots per char, 10 dots per space.
        let measure = |s: &str| (s.chars().count() as u32) * 10;
        // First line fits 50 dots ("aa bb" = 50), line 2 fits 30 dots ("cc" = 20, "cc dd" = 50 > 30).
        let lines = wrap_text_block("aa bb cc dd", 50, 30, measure);
        assert_eq!(lines.len(), 3);
        assert_eq!(lines[0].text, "aa bb");
        assert!(!lines[0].is_last_in_paragraph);
        assert_eq!(lines[1].text, "cc");
        assert!(!lines[1].is_last_in_paragraph);
        assert_eq!(lines[2].text, "dd");
        assert!(lines[2].is_last_in_paragraph);
    }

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
        colors: Vec<Option<String>>,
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
        fn draw_text(
            &mut self,
            _x: u32,
            _y: u32,
            _font: char,
            _h: Option<u32>,
            _w: Option<u32>,
            _o: char,
            text: &str,
            _rev: bool,
            color: Option<String>,
        ) -> ZplResult<()> {
            self.texts.push(text.to_owned());
            self.colors.push(color);
            Ok(())
        }
        fn draw_graphic_box(
            &mut self,
            _: u32,
            _: u32,
            _: u32,
            _: u32,
            _: u32,
            _: char,
            _: Option<String>,
            _: u32,
            _: bool,
        ) -> ZplResult<()> {
            Ok(())
        }
        fn draw_graphic_circle(
            &mut self,
            _: u32,
            _: u32,
            _: u32,
            _: u32,
            _: char,
            _: Option<String>,
            _: bool,
        ) -> ZplResult<()> {
            Ok(())
        }
        fn draw_graphic_ellipse(
            &mut self,
            _: u32,
            _: u32,
            _: u32,
            _: u32,
            _: u32,
            _: char,
            _: Option<String>,
            _: bool,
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
        fn draw_graphic_image_custom(
            &mut self,
            _: u32,
            _: u32,
            _: u32,
            _: u32,
            _: &str,
        ) -> ZplResult<()> {
            Ok(())
        }
        fn draw_code128(
            &mut self,
            _: u32,
            _: u32,
            _: char,
            _: u32,
            _: u32,
            _: char,
            _: char,
            _: char,
            _: char,
            _: &str,
            _: bool,
        ) -> ZplResult<()> {
            Ok(())
        }
        fn draw_qr_code(
            &mut self,
            _: u32,
            _: u32,
            _: char,
            _: u32,
            _: u32,
            _: char,
            _: u32,
            _: &str,
            _: bool,
        ) -> ZplResult<()> {
            Ok(())
        }
        fn draw_barcode_1d(
            &mut self,
            _: common::Barcode1DKind,
            _: u32,
            _: u32,
            _: char,
            _: u32,
            _: u32,
            _: f32,
            _: char,
            _: char,
            _: char,
            _: &str,
            _: bool,
        ) -> ZplResult<()> {
            Ok(())
        }
        fn draw_graphic_diagonal(
            &mut self,
            _: u32,
            _: u32,
            _: u32,
            _: u32,
            _: u32,
            _: char,
            _: Option<String>,
            _: char,
            _: bool,
        ) -> ZplResult<()> {
            Ok(())
        }
        fn draw_datamatrix(
            &mut self,
            _: u32,
            _: u32,
            _: char,
            _: u32,
            _: &str,
            _: bool,
        ) -> ZplResult<()> {
            Ok(())
        }
        fn draw_pdf417(
            &mut self,
            _: u32,
            _: u32,
            _: char,
            _: u32,
            _: u32,
            _: u32,
            _: &str,
            _: bool,
        ) -> ZplResult<()> {
            Ok(())
        }
        fn draw_code39(
            &mut self,
            _: u32,
            _: u32,
            _: char,
            _: char,
            _: u32,
            _: u32,
            _: f32,
            _: char,
            _: char,
            _: &str,
            _: bool,
        ) -> ZplResult<()> {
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
        assert_eq!(backend.colors[0].as_deref(), Some("#FF00AA"));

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
