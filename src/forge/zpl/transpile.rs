//! Command-level transpilation from `zpl-forge` AST commands to official ZPL II.

use std::borrow::Cow;
use std::fmt::Write as _;

use super::ZplExportOptions;
use crate::ZplResult;
use crate::ast::cmd::Command;
use crate::ast::commons::Barcode1DKind;
use crate::template::{IfPredicate, MissingVariablePolicy, VariableResolver};

/// Luminance threshold above which a custom hex color (`^GLC` / `^GTC`) is treated
/// as white when `ZplExportOptions::preserve_white_colors` is enabled.
const WHITE_LUMA_THRESHOLD: u32 = 240;

/// Replaces `{{key}}` placeholders with values from `variables`.
/// Placeholders whose keys are absent remain untouched.
pub(crate) fn replace_vars<'a, V: VariableResolver + ?Sized>(
    s: &'a str,
    variables: &V,
) -> Cow<'a, str> {
    if !s.contains("{{") {
        return Cow::Borrowed(s);
    }

    let mut result = String::new();
    let mut last_pos = 0;
    let mut found = false;
    let mut cursor = 0;

    while let Some(start_offset) = s[cursor..].find("{{") {
        let start = cursor + start_offset;
        if let Some(end_offset) = s[start + 2..].find("}}") {
            let end = start + 2 + end_offset;
            let key = &s[start + 2..end];
            if let Some(value) = variables.get(key) {
                if !found {
                    result.reserve(s.len());
                    found = true;
                }
                result.push_str(&s[last_pos..start]);
                result.push_str(value);
                last_pos = end + 2;
                cursor = last_pos;
                continue;
            }
        }
        cursor = start + 2;
    }

    if found {
        result.push_str(&s[last_pos..]);
        Cow::Owned(result)
    } else {
        Cow::Borrowed(s)
    }
}

/// Transpiles a slice of parsed AST `Command`s into official ZPL II text using `KeepLiteral`.
pub(crate) fn transpile_commands<V: VariableResolver + ?Sized>(
    commands: &[Command],
    variables: &V,
    options: &ZplExportOptions,
) -> ZplResult<String> {
    transpile_commands_with_policy(
        commands,
        variables,
        options,
        MissingVariablePolicy::KeepLiteral,
    )
}

/// Transpiles a slice of parsed AST `Command`s into official ZPL II text with a missing-variable policy.
pub(crate) fn transpile_commands_with_policy<V: VariableResolver + ?Sized>(
    commands: &[Command],
    variables: &V,
    options: &ZplExportOptions,
    missing_policy: MissingVariablePolicy,
) -> ZplResult<String> {
    let mut output = String::new();

    let mut in_label = false;
    let mut has_explicit_ci = false;
    let mut label_has_non_ascii = false;
    let mut label_reverse = false;
    let mut label_body = String::new();

    let mut custom_text_is_white: Option<bool> = None;
    let mut custom_line_is_white: Option<bool> = None;
    let mut current_field: Vec<&Command> = Vec::new();

    let flush_pending_field = |label_body: &mut String,
                               current_field: &mut Vec<&Command>,
                               has_explicit_ci: &mut bool,
                               label_has_non_ascii: &mut bool,
                               label_reverse: &mut bool,
                               custom_text_is_white: &mut Option<bool>,
                               custom_line_is_white: &mut Option<bool>|
     -> ZplResult<()> {
        if current_field.is_empty() {
            return Ok(());
        }
        let outcome = flush_field(
            label_body,
            current_field,
            variables,
            options,
            missing_policy,
            *label_reverse,
            *custom_text_is_white,
            *custom_line_is_white,
        )?;
        *has_explicit_ci |= outcome.has_explicit_ci;
        *label_has_non_ascii |= outcome.has_non_ascii;
        *label_reverse = outcome.label_reverse;
        *custom_text_is_white = outcome.custom_text_is_white;
        *custom_line_is_white = outcome.custom_line_is_white;
        current_field.clear();
        Ok(())
    };

    let flush_label = |output: &mut String,
                       in_label: bool,
                       closed_with_xz: bool,
                       has_explicit_ci: bool,
                       label_has_non_ascii: bool,
                       label_body: &mut String| {
        if !in_label && label_body.is_empty() && !closed_with_xz {
            return;
        }
        if !output.is_empty() {
            output.push('\n');
        }
        if in_label {
            output.push_str("^XA\n");
        }
        if options.auto_utf8_ci28 && label_has_non_ascii && !has_explicit_ci {
            output.push_str("^CI28\n");
        }
        output.push_str(label_body);
        if closed_with_xz {
            output.push_str("^XZ");
        } else if output.ends_with('\n') {
            output.pop();
        }
        label_body.clear();
    };

    for cmd in commands {
        match cmd {
            Command::StartFormat => {
                // Flush any unclosed field before starting the next label.
                flush_pending_field(
                    &mut label_body,
                    &mut current_field,
                    &mut has_explicit_ci,
                    &mut label_has_non_ascii,
                    &mut label_reverse,
                    &mut custom_text_is_white,
                    &mut custom_line_is_white,
                )?;
                if in_label || !label_body.is_empty() {
                    flush_label(
                        &mut output,
                        in_label,
                        false,
                        has_explicit_ci,
                        label_has_non_ascii,
                        &mut label_body,
                    );
                }
                in_label = true;
                has_explicit_ci = false;
                label_has_non_ascii = false;
                label_reverse = false;
                custom_text_is_white = None;
                custom_line_is_white = None;
            }

            Command::EndFormat => {
                // Flush any unclosed field before closing the label with `^XZ`.
                flush_pending_field(
                    &mut label_body,
                    &mut current_field,
                    &mut has_explicit_ci,
                    &mut label_has_non_ascii,
                    &mut label_reverse,
                    &mut custom_text_is_white,
                    &mut custom_line_is_white,
                )?;
                flush_label(
                    &mut output,
                    in_label,
                    true,
                    has_explicit_ci,
                    label_has_non_ascii,
                    &mut label_body,
                );
                in_label = false;
                has_explicit_ci = false;
                label_has_non_ascii = false;
                label_reverse = false;
                custom_text_is_white = None;
                custom_line_is_white = None;
            }

            // Label-level state commands: emit immediately when no field is open so
            // they stay cleanly ordered and survive neighboring `^IFC`-dropped fields.
            // If a field is already open, buffer them inside `current_field` to
            // preserve exact command ordering.
            _ if is_label_state_command(cmd) && current_field.is_empty() => {
                match cmd {
                    Command::ChangeIntFont { .. } => has_explicit_ci = true,
                    Command::LabelReverse { reverse } => {
                        label_reverse = reverse.map(|r| char::from(r) == 'Y').unwrap_or(false);
                    }
                    _ => {}
                }
                emit_standard_command(&mut label_body, cmd, None);
                label_body.push('\n');
            }

            // Field terminator: evaluate `^IFC` and emit or drop the buffered field.
            Command::FieldSeparator => {
                flush_pending_field(
                    &mut label_body,
                    &mut current_field,
                    &mut has_explicit_ci,
                    &mut label_has_non_ascii,
                    &mut label_reverse,
                    &mut custom_text_is_white,
                    &mut custom_line_is_white,
                )?;
            }

            // Field-scoped commands (including `UnsupportedCommand`, `^GLC`, `^GTC`,
            // and mid-field label-state commands) buffered until `^FS` / `^XZ` / `^XA` / EOF.
            _ => {
                current_field.push(cmd);
            }
        }
    }

    // Flush any unclosed field at EOF before flushing the final label.
    flush_pending_field(
        &mut label_body,
        &mut current_field,
        &mut has_explicit_ci,
        &mut label_has_non_ascii,
        &mut label_reverse,
        &mut custom_text_is_white,
        &mut custom_line_is_white,
    )?;

    if in_label || !label_body.is_empty() {
        flush_label(
            &mut output,
            in_label,
            false,
            has_explicit_ci,
            label_has_non_ascii,
            &mut label_body,
        );
    }

    Ok(output)
}

pub(super) fn is_label_state_command(cmd: &Command) -> bool {
    matches!(
        cmd,
        Command::LabelHome { .. }
            | Command::LabelLength { .. }
            | Command::PrintWidth { .. }
            | Command::FieldOrientation { .. }
            | Command::LabelReverse { .. }
            | Command::FontSpec { .. }
            | Command::BarcodeDefault { .. }
            | Command::ChangeIntFont { .. }
            | Command::DownloadGraphic { .. }
            | Command::PrintQuantity { .. }
            | Command::Comment { .. }
    )
}

fn is_persistent_label_state(cmd: &Command) -> bool {
    matches!(
        cmd,
        Command::LabelHome { .. }
            | Command::LabelLength { .. }
            | Command::PrintWidth { .. }
            | Command::FieldOrientation { .. }
            | Command::LabelReverse { .. }
            | Command::FontSpec { .. }
            | Command::BarcodeDefault { .. }
            | Command::ChangeIntFont { .. }
            | Command::DownloadGraphic { .. }
            | Command::PrintQuantity { .. }
    )
}

struct FieldFlushOutcome {
    has_explicit_ci: bool,
    has_non_ascii: bool,
    label_reverse: bool,
    custom_text_is_white: Option<bool>,
    custom_line_is_white: Option<bool>,
}

/// Evaluates and serializes a single buffered field ending at `^FS` (or flushed
/// at `^XZ`, before `^XA`, or at EOF).
#[allow(clippy::too_many_arguments)]
fn flush_field<V: VariableResolver + ?Sized>(
    out: &mut String,
    field: &[&Command],
    variables: &V,
    options: &ZplExportOptions,
    missing_policy: MissingVariablePolicy,
    mut label_reverse: bool,
    mut custom_text_is_white: Option<bool>,
    mut custom_line_is_white: Option<bool>,
) -> ZplResult<FieldFlushOutcome> {
    // Match `ZplInstructionBuilder`: the last `^IFC` in the field controls visibility.
    let mut condition: Option<(&str, &str)> = None;
    let mut has_non_text_payload = false;
    let mut has_field_reverse = false;

    for cmd in field {
        match cmd {
            Command::IfCondition { variable, value } => {
                condition = Some((variable.as_str(), value.as_str()));
            }
            Command::FieldReverse => {
                has_field_reverse = true;
            }
            Command::GraphicBox { .. }
            | Command::GraphicCircle { .. }
            | Command::GraphicEllipse { .. }
            | Command::GraphicDiagonal { .. }
            | Command::GraphicField { .. }
            | Command::RecallGraphic { .. }
            | Command::CustomImage { .. }
            | Command::Code128 { .. }
            | Command::QRCode { .. }
            | Command::Code39 { .. }
            | Command::Barcode1D { .. }
            | Command::Codabar { .. }
            | Command::Msi { .. }
            | Command::Codablock { .. }
            | Command::Code49 { .. }
            | Command::MaxiCode { .. }
            | Command::Tlc39 { .. }
            | Command::DataMatrix { .. }
            | Command::Pdf417 { .. }
            | Command::MicroPdf417 { .. }
            | Command::AztecCode { .. }
            | Command::GS1DataBar { .. } => {
                has_non_text_payload = true;
            }
            _ => {}
        }
    }

    if let Some((var, expected)) = condition
        && !IfPredicate::from_parts(var, expected).matches(variables)
    {
        // Preserve modal label-level state commands even when the field itself is
        // dropped, while dropping field-scoped commands (including `UnsupportedCommand`,
        // `^GLC`, and `^GTC`).
        let mut has_explicit_ci = false;
        for cmd in field {
            if is_persistent_label_state(cmd) {
                match cmd {
                    Command::ChangeIntFont { .. } => has_explicit_ci = true,
                    Command::LabelReverse { reverse } => {
                        label_reverse = reverse.map(|r| char::from(r) == 'Y').unwrap_or(false);
                    }
                    _ => {}
                }
                emit_standard_command(out, cmd, None);
                out.push('\n');
            }
        }
        return Ok(FieldFlushOutcome {
            has_explicit_ci,
            has_non_ascii: false,
            label_reverse,
            custom_text_is_white,
            custom_line_is_white,
        });
    }

    let mut line = String::new();
    let mut has_explicit_ci = false;
    let mut field_non_ascii = false;
    let mut fr_emitted = false;
    // Track `^FH` strictly in command order so a `^FH` placed *after* `^FD` does
    // not suppress injecting `^FH_` before that `^FD`.
    let mut active_fh: Option<Option<char>> = None;

    for cmd in field {
        match cmd {
            Command::IfCondition { .. } => {}

            // Custom modal color commands take effect only after `^IFC` passes and
            // only for *subsequent* commands, never retroactively.
            Command::GraphicTextColor { color } => {
                let [r, g, b] = crate::forge::parse_hex_color(Some(color))?;
                custom_text_is_white = Some(super::rgb_luma(r, g, b) >= WHITE_LUMA_THRESHOLD);
            }
            Command::GraphicLineColor { color } => {
                let [r, g, b] = crate::forge::parse_hex_color(Some(color))?;
                custom_line_is_white = Some(super::rgb_luma(r, g, b) >= WHITE_LUMA_THRESHOLD);
            }

            Command::ChangeIntFont { .. } => {
                has_explicit_ci = true;
                emit_standard_command(&mut line, cmd, None);
            }

            Command::LabelReverse { reverse } => {
                label_reverse = reverse.map(|r| char::from(r) == 'Y').unwrap_or(false);
                emit_standard_command(&mut line, cmd, None);
            }

            Command::FieldHexEscape { indicator } => {
                active_fh = Some(*indicator);
                emit_standard_command(&mut line, cmd, None);
            }

            Command::CustomImage {
                width,
                height,
                data,
            } => {
                let resolved_b64 = replace_vars(data, variables);
                let gfa = super::gfa_cache::convert_custom_image_to_gfa(
                    *width,
                    *height,
                    &resolved_b64,
                    options.monochrome_mode,
                )?;
                line.push_str(&gfa);
            }

            Command::FieldData { data } | Command::FieldVariableData { data } => {
                let tag = if matches!(cmd, Command::FieldVariableData { .. }) {
                    "^FV"
                } else {
                    "^FD"
                };
                // `^FR` is XOR/invert, not absolute white ink. When `^LR Y` is active,
                // the label is already inverted (white-on-black), so injecting `^FR`
                // would double-invert white text back to black.
                let inject_fr = options.preserve_white_colors
                    && !has_non_text_payload
                    && custom_text_is_white == Some(true)
                    && !has_field_reverse
                    && !label_reverse;
                if inject_fr && !fr_emitted {
                    line.push_str("^FR");
                    fr_emitted = true;
                }
                let (resolved, injected_fh, non_ascii) = resolve_field_data(
                    data,
                    active_fh,
                    variables,
                    options.escape_variable_control_chars,
                    missing_policy,
                )?;
                field_non_ascii |= non_ascii;
                if let Some(ind) = injected_fh {
                    line.push_str("^FH");
                    line.push(ind);
                }
                line.push_str(tag);
                line.push_str(&resolved);
                // Reset `active_fh` after `^FD`/`^FV` so any subsequent one gets `^FH_` if needed.
                active_fh = None;
            }

            other => {
                let effective_line_color = if options.preserve_white_colors {
                    custom_line_is_white
                } else {
                    None
                };
                emit_standard_command(&mut line, other, effective_line_color);
            }
        }
    }

    if !line.is_empty() {
        out.push_str(&line);
        out.push_str("^FS\n");
    }

    Ok(FieldFlushOutcome {
        has_explicit_ci,
        has_non_ascii: field_non_ascii,
        label_reverse,
        custom_text_is_white,
        custom_line_is_white,
    })
}

/// Resolves `{{var}}` placeholders in `^FD` data while optionally escaping
/// ZPL control prefixes (`^`, `~`), line breaks (`\r`, `\n`), and active hex
/// indicator characters introduced by runtime variable values.
///
/// `active_fh` is `Some(indicator_opt)` only if `^FH` appeared *before* this `^FD`.
///
/// Returns `(resolved_data, injected_fh_indicator, contains_non_ascii)`.
fn resolve_field_data<V: VariableResolver + ?Sized>(
    raw: &str,
    active_fh: Option<Option<char>>,
    variables: &V,
    escape_control_chars: bool,
    missing_policy: MissingVariablePolicy,
) -> ZplResult<(String, Option<char>, bool)> {
    let existing_ind = active_fh.map(|opt| opt.unwrap_or('_'));

    // Split into (text, is_from_variable) segments so static template hex escapes
    // remain untouched while runtime values are sanitized when required.
    let mut segments: Vec<(&str, bool)> = Vec::new();
    if !raw.contains("{{") {
        segments.push((raw, false));
    } else {
        let mut last_pos = 0;
        let mut cursor = 0;
        while let Some(start_offset) = raw[cursor..].find("{{") {
            let start = cursor + start_offset;
            if let Some(end_offset) = raw[start + 2..].find("}}") {
                let end = start + 2 + end_offset;
                let key = &raw[start + 2..end];
                if let Some(value) = variables.get(key) {
                    if start > last_pos {
                        segments.push((&raw[last_pos..start], false));
                    }
                    segments.push((value, true));
                    last_pos = end + 2;
                    cursor = last_pos;
                    continue;
                }
                match missing_policy {
                    MissingVariablePolicy::KeepLiteral => {}
                    MissingVariablePolicy::Empty => {
                        if start > last_pos {
                            segments.push((&raw[last_pos..start], false));
                        }
                        last_pos = end + 2;
                        cursor = last_pos;
                        continue;
                    }
                    MissingVariablePolicy::Error => {
                        return Err(crate::ZplError::InstructionError(format!(
                            "Missing template variable: {key}"
                        )));
                    }
                }
            }
            cursor = start + 2;
        }
        if last_pos < raw.len() {
            segments.push((&raw[last_pos..], false));
        }
    }

    let needs_var_escape = escape_control_chars
        && segments.iter().any(|&(seg, from_var)| {
            from_var
                && seg
                    .chars()
                    .any(|c| matches!(c, '^' | '~' | '\r' | '\n') || existing_ind == Some(c))
        });

    let mut out = String::with_capacity(raw.len());
    let mut injected_fh = None;

    if !needs_var_escape {
        for (seg, _) in segments {
            out.push_str(seg);
        }
    } else {
        let ind = existing_ind.unwrap_or('_');
        if existing_ind.is_none() {
            injected_fh = Some(ind);
        }
        for (seg, from_var) in segments {
            if from_var {
                for ch in seg.chars() {
                    if matches!(ch, '^' | '~' | '\r' | '\n') || ch == ind {
                        let _ = write!(out, "{}{:02X}", ind, ch as u32);
                    } else {
                        out.push(ch);
                    }
                }
            } else if existing_ind.is_none() {
                // Static template text had no `^FH` originally, so literal `ind`
                // characters must also be escaped now that `^FH_` is active.
                for ch in seg.chars() {
                    if ch == ind {
                        let _ = write!(out, "{}{:02X}", ind, ch as u32);
                    } else {
                        out.push(ch);
                    }
                }
            } else {
                out.push_str(seg);
            }
        }
    }

    let non_ascii = out.bytes().any(|b| !b.is_ascii());
    Ok((out, injected_fh, non_ascii))
}

/// Zero-allocation representation of an optional positional ZPL parameter.
#[derive(Clone, Copy)]
enum ZplArg<'a> {
    None,
    U32(u32),
    I32(i32),
    F32(f32),
    Char(char),
    BoolYn(bool),
    Str(&'a str),
}

impl ZplArg<'_> {
    #[inline]
    fn is_some(&self) -> bool {
        !matches!(self, Self::None)
    }

    #[inline]
    fn write_to(self, out: &mut String) {
        match self {
            Self::None => {}
            Self::U32(n) => {
                let _ = write!(out, "{n}");
            }
            Self::I32(n) => {
                let _ = write!(out, "{n}");
            }
            Self::F32(n) => {
                if n.is_finite() && n.fract() == 0.0 {
                    let _ = write!(out, "{}", n as i64);
                } else {
                    let _ = write!(out, "{n}");
                }
            }
            Self::Char(c) => out.push(c),
            Self::BoolYn(b) => out.push(if b { 'Y' } else { 'N' }),
            Self::Str(s) => out.push_str(s),
        }
    }
}

/// Formats a list of optional positional ZPL parameters directly into `out`,
/// dropping trailing `None`s while keeping interior `None`s as empty comma slots.
fn push_opt_params(out: &mut String, leading_comma: bool, params: &[ZplArg<'_>]) {
    let Some(last_some) = params.iter().rposition(ZplArg::is_some) else {
        return;
    };
    if leading_comma {
        out.push(',');
    }
    for (idx, &param) in params[..=last_some].iter().enumerate() {
        if idx > 0 {
            out.push(',');
        }
        param.write_to(out);
    }
}

#[inline]
fn opt_u32(v: Option<u32>) -> ZplArg<'static> {
    v.map_or(ZplArg::None, ZplArg::U32)
}

#[inline]
fn opt_i32(v: Option<i32>) -> ZplArg<'static> {
    v.map_or(ZplArg::None, ZplArg::I32)
}

#[inline]
fn opt_char(v: Option<char>) -> ZplArg<'static> {
    v.map_or(ZplArg::None, ZplArg::Char)
}

#[inline]
fn opt_bool_yn(v: Option<bool>) -> ZplArg<'static> {
    v.map_or(ZplArg::None, ZplArg::BoolYn)
}

#[inline]
fn opt_f32(v: Option<f32>) -> ZplArg<'static> {
    v.map_or(ZplArg::None, ZplArg::F32)
}

#[inline]
fn opt_str(v: Option<&str>) -> ZplArg<'_> {
    v.map_or(ZplArg::None, ZplArg::Str)
}

fn resolve_graphic_color(
    explicit: Option<char>,
    custom_line_is_white: Option<bool>,
) -> Option<char> {
    match custom_line_is_white {
        Some(true) => Some('W'),
        Some(false) if explicit == Some('W') => Some('B'),
        _ => explicit,
    }
}

/// Serializes any official ZPL II `Command` variant into `out`.
pub(super) fn emit_standard_command(
    out: &mut String,
    cmd: &Command,
    custom_line_is_white: Option<bool>,
) {
    match cmd {
        Command::StartFormat => out.push_str("^XA"),
        Command::EndFormat => out.push_str("^XZ"),
        Command::FieldSeparator => out.push_str("^FS"),
        Command::FieldReverse => out.push_str("^FR"),

        Command::LabelHome { x, y } => {
            out.push_str("^LH");
            push_opt_params(out, false, &[opt_u32(*x), opt_u32(*y)]);
        }

        Command::LabelLength { length } => {
            out.push_str("^LL");
            if let Some(l) = length {
                let _ = write!(out, "{l}");
            }
        }

        Command::PrintWidth { width } => {
            out.push_str("^PW");
            if let Some(w) = width {
                let _ = write!(out, "{w}");
            }
        }

        Command::FieldOrigin {
            x,
            y,
            justification,
        } => {
            out.push_str("^FO");
            push_opt_params(
                out,
                false,
                &[opt_u32(*x), opt_u32(*y), opt_u32(*justification)],
            );
        }

        Command::FieldTypeset {
            x,
            y,
            justification,
        } => {
            out.push_str("^FT");
            push_opt_params(
                out,
                false,
                &[opt_u32(*x), opt_u32(*y), opt_u32(*justification)],
            );
        }

        Command::FieldOrientation {
            orientation,
            justification,
        } => {
            out.push_str("^FW");
            push_opt_params(
                out,
                false,
                &[opt_char(*orientation), opt_u32(*justification)],
            );
        }

        Command::LabelReverse { reverse } => {
            out.push_str("^LR");
            if let Some(r) = reverse {
                out.push(char::from(*r));
            }
        }

        Command::Comment { text } => {
            out.push_str("^FX");
            if !text.is_empty() {
                out.push(' ');
                out.push_str(text);
            }
        }

        Command::FontSpecFull {
            font_name,
            orientation,
            height,
            width,
        } => {
            out.push_str("^A");
            out.push(*font_name);
            if let Some(o) = orientation {
                out.push(*o);
            }
            push_opt_params(out, true, &[opt_u32(*height), opt_u32(*width)]);
        }

        Command::FontByName {
            orientation,
            height,
            width,
            name,
        } => {
            out.push_str("^A@");
            push_opt_params(
                out,
                false,
                &[
                    opt_char(*orientation),
                    opt_u32(*height),
                    opt_u32(*width),
                    opt_str(name.as_deref()),
                ],
            );
        }

        Command::FontSpec {
            font_name,
            height,
            width,
        } => {
            out.push_str("^CF");
            if let Some(name) = font_name {
                out.push(*name);
            }
            push_opt_params(out, true, &[opt_u32(*height), opt_u32(*width)]);
        }

        Command::FieldData { data } => {
            out.push_str("^FD");
            out.push_str(data);
        }

        Command::FieldVariableData { data } => {
            out.push_str("^FV");
            out.push_str(data);
        }

        Command::FieldBlock {
            width,
            max_lines,
            line_spacing,
            justification,
            indent,
        } => {
            out.push_str("^FB");
            push_opt_params(
                out,
                false,
                &[
                    opt_u32(*width),
                    opt_u32(*max_lines),
                    opt_i32(*line_spacing),
                    justification.map_or(ZplArg::None, |j| ZplArg::Char(char::from(j))),
                    opt_u32(*indent),
                ],
            );
        }

        Command::ChangeIntFont { charset, remaps } => {
            out.push_str("^CI");
            if let Some(c) = charset {
                let _ = write!(out, "{c}");
            }
            for (src, dst) in remaps {
                let _ = write!(out, ",{src},{dst}");
            }
        }

        Command::FieldHexEscape { indicator } => {
            out.push_str("^FH");
            if let Some(ind) = indicator {
                out.push(*ind);
            }
        }

        Command::GraphicBox {
            width,
            height,
            border_thickness,
            line_color,
            corner_rounding,
        } => {
            let color = resolve_graphic_color(*line_color, custom_line_is_white);
            out.push_str("^GB");
            push_opt_params(
                out,
                false,
                &[
                    opt_u32(*width),
                    opt_u32(*height),
                    opt_u32(*border_thickness),
                    opt_char(color),
                    opt_u32(*corner_rounding),
                ],
            );
        }

        Command::GraphicCircle {
            diameter,
            border_thickness,
            line_color,
        } => {
            let color = resolve_graphic_color(*line_color, custom_line_is_white);
            out.push_str("^GC");
            push_opt_params(
                out,
                false,
                &[
                    opt_u32(*diameter),
                    opt_u32(*border_thickness),
                    opt_char(color),
                ],
            );
        }

        Command::GraphicEllipse {
            width,
            height,
            border_thickness,
            line_color,
        } => {
            let color = resolve_graphic_color(*line_color, custom_line_is_white);
            out.push_str("^GE");
            push_opt_params(
                out,
                false,
                &[
                    opt_u32(*width),
                    opt_u32(*height),
                    opt_u32(*border_thickness),
                    opt_char(color),
                ],
            );
        }

        Command::GraphicDiagonal {
            width,
            height,
            thickness,
            line_color,
            diagonal_orientation,
        } => {
            let color = resolve_graphic_color(*line_color, custom_line_is_white);
            out.push_str("^GD");
            push_opt_params(
                out,
                false,
                &[
                    opt_u32(*width),
                    opt_u32(*height),
                    opt_u32(*thickness),
                    opt_char(color),
                    opt_char(*diagonal_orientation),
                ],
            );
        }

        Command::GraphicField {
            compression_type,
            binary_byte_count,
            graphic_field_count,
            bytes_per_row,
            data,
        } => {
            out.push_str("^GF");
            if let Some(c) = compression_type {
                out.push(*c);
            }
            out.push(',');
            if let Some(b) = binary_byte_count {
                let _ = write!(out, "{b}");
            }
            out.push(',');
            if let Some(f) = graphic_field_count {
                let _ = write!(out, "{f}");
            }
            out.push(',');
            if let Some(p) = bytes_per_row {
                let _ = write!(out, "{p}");
            }
            out.push(',');
            out.push_str(data);
        }

        Command::BarcodeDefault {
            module_width,
            ratio,
            height,
        } => {
            out.push_str("^BY");
            push_opt_params(
                out,
                false,
                &[opt_u32(*module_width), opt_f32(*ratio), opt_u32(*height)],
            );
        }

        Command::Code128 {
            orientation,
            height,
            interpretation_line,
            interpretation_line_above,
            check_digit,
            mode,
        } => {
            out.push_str("^BC");
            push_opt_params(
                out,
                false,
                &[
                    opt_char(*orientation),
                    opt_u32(*height),
                    opt_char(*interpretation_line),
                    opt_char(*interpretation_line_above),
                    opt_char(*check_digit),
                    opt_char(*mode),
                ],
            );
        }

        Command::QRCode {
            orientation,
            model,
            magnification,
            error_correction,
            mask,
        } => {
            out.push_str("^BQ");
            push_opt_params(
                out,
                false,
                &[
                    opt_char(*orientation),
                    opt_u32(*model),
                    opt_u32(*magnification),
                    opt_char(*error_correction),
                    opt_u32(*mask),
                ],
            );
        }

        Command::Code39 {
            orientation,
            check_digit,
            height,
            interpretation_line,
            interpretation_line_above,
        } => {
            out.push_str("^B3");
            push_opt_params(
                out,
                false,
                &[
                    opt_char(*orientation),
                    opt_char(*check_digit),
                    opt_u32(*height),
                    opt_char(*interpretation_line),
                    opt_char(*interpretation_line_above),
                ],
            );
        }

        Command::Barcode1D {
            kind,
            orientation,
            height,
            interpretation_line,
            interpretation_line_above,
            check_digit,
        } => {
            let tag = match kind {
                Barcode1DKind::Ean13 => "^BE",
                Barcode1DKind::Ean8 => "^B8",
                Barcode1DKind::UpcA => "^BU",
                Barcode1DKind::UpcE => "^B9",
                Barcode1DKind::Interleaved2of5 => "^B2",
                Barcode1DKind::Code93 => "^BA",
                Barcode1DKind::Codabar => "^BK",
                Barcode1DKind::Msi => "^BM",
                Barcode1DKind::Postnet => "^BZ",
                Barcode1DKind::Extension25 => "^BS",
                Barcode1DKind::GS1DataBar => "^BR",
                Barcode1DKind::Code11 => "^B1",
                Barcode1DKind::Planet => "^B5",
                Barcode1DKind::Industrial2of5 => "^BI",
                Barcode1DKind::Standard2of5 => "^BJ",
                Barcode1DKind::Logmars => "^BL",
                Barcode1DKind::Plessey => "^BP",
            };
            out.push_str(tag);
            match kind {
                // `^B8`, `^BZ`, `^BS`, `^B5`, `^BI`, and `^BJ` take 4 parameters (`o,h,f,g`).
                Barcode1DKind::Ean8
                | Barcode1DKind::Postnet
                | Barcode1DKind::Extension25
                | Barcode1DKind::Planet
                | Barcode1DKind::Industrial2of5
                | Barcode1DKind::Standard2of5 => {
                    push_opt_params(
                        out,
                        false,
                        &[
                            opt_char(*orientation),
                            opt_u32(*height),
                            opt_char(*interpretation_line),
                            opt_char(*interpretation_line_above),
                        ],
                    );
                }
                // `^BL` takes 3 parameters (`o,h,g`).
                Barcode1DKind::Logmars => {
                    push_opt_params(
                        out,
                        false,
                        &[
                            opt_char(*orientation),
                            opt_u32(*height),
                            opt_char(*interpretation_line_above),
                        ],
                    );
                }
                // `^BM`, `^B1`, and `^BP` place `check_digit` before `height` (`o,e,h,f,g`).
                Barcode1DKind::Msi | Barcode1DKind::Code11 | Barcode1DKind::Plessey => {
                    push_opt_params(
                        out,
                        false,
                        &[
                            opt_char(*orientation),
                            opt_char(*check_digit),
                            opt_u32(*height),
                            opt_char(*interpretation_line),
                            opt_char(*interpretation_line_above),
                        ],
                    );
                }
                _ => {
                    push_opt_params(
                        out,
                        false,
                        &[
                            opt_char(*orientation),
                            opt_u32(*height),
                            opt_char(*interpretation_line),
                            opt_char(*interpretation_line_above),
                            opt_char(*check_digit),
                        ],
                    );
                }
            }
        }

        Command::Codabar {
            orientation,
            check_digit,
            height,
            interpretation_line,
            interpretation_line_above,
            start_char,
            stop_char,
        } => {
            out.push_str("^BK");
            push_opt_params(
                out,
                false,
                &[
                    opt_char(*orientation),
                    opt_char(*check_digit),
                    opt_u32(*height),
                    opt_char(*interpretation_line),
                    opt_char(*interpretation_line_above),
                    opt_char(*start_char),
                    opt_char(*stop_char),
                ],
            );
        }

        Command::Msi {
            orientation,
            check_digit,
            height,
            interpretation_line,
            interpretation_line_above,
            print_check_digit,
        } => {
            out.push_str("^BM");
            push_opt_params(
                out,
                false,
                &[
                    opt_char(*orientation),
                    opt_char(*check_digit),
                    opt_u32(*height),
                    opt_char(*interpretation_line),
                    opt_char(*interpretation_line_above),
                    opt_char(*print_check_digit),
                ],
            );
        }

        Command::Codablock {
            orientation,
            height,
            security,
            columns,
            rows,
            mode,
        } => {
            out.push_str("^BB");
            push_opt_params(
                out,
                false,
                &[
                    opt_char(*orientation),
                    opt_u32(*height),
                    opt_char(*security),
                    opt_u32(*columns),
                    opt_u32(*rows),
                    opt_char(*mode),
                ],
            );
        }

        Command::Code49 {
            orientation,
            height,
            interpretation_line,
            mode,
        } => {
            out.push_str("^B4");
            push_opt_params(
                out,
                false,
                &[
                    opt_char(*orientation),
                    opt_u32(*height),
                    opt_char(*interpretation_line),
                    opt_char(*mode),
                ],
            );
        }

        Command::MaxiCode {
            mode,
            symbol_number,
            total_symbols,
        } => {
            out.push_str("^BD");
            push_opt_params(
                out,
                false,
                &[
                    opt_u32(*mode),
                    opt_u32(*symbol_number),
                    opt_u32(*total_symbols),
                ],
            );
        }

        Command::Tlc39 {
            orientation,
            c39_width,
            c39_ratio,
            c39_height,
            mpdf_width,
            mpdf_row_height,
        } => {
            out.push_str("^BT");
            push_opt_params(
                out,
                false,
                &[
                    opt_char(*orientation),
                    opt_u32(*c39_width),
                    opt_f32(*c39_ratio),
                    opt_u32(*c39_height),
                    opt_u32(*mpdf_width),
                    opt_u32(*mpdf_row_height),
                ],
            );
        }

        Command::DataMatrix {
            orientation,
            height,
            quality,
            columns,
            rows,
            format_id,
            escape_char,
            aspect_ratio,
        } => {
            out.push_str("^BX");
            push_opt_params(
                out,
                false,
                &[
                    opt_char(*orientation),
                    opt_u32(*height),
                    opt_u32(*quality),
                    opt_u32(*columns),
                    opt_u32(*rows),
                    opt_u32(*format_id),
                    opt_char(*escape_char),
                    opt_u32(*aspect_ratio),
                ],
            );
        }

        Command::Pdf417 {
            orientation,
            height,
            security_level,
            columns,
            rows,
            truncate,
        } => {
            out.push_str("^B7");
            push_opt_params(
                out,
                false,
                &[
                    opt_char(*orientation),
                    opt_u32(*height),
                    opt_u32(*security_level),
                    opt_u32(*columns),
                    opt_u32(*rows),
                    truncate.map_or(ZplArg::None, |t| ZplArg::Char(char::from(t))),
                ],
            );
        }

        Command::MicroPdf417 {
            orientation,
            height,
            mode,
        } => {
            out.push_str("^BF");
            push_opt_params(
                out,
                false,
                &[opt_char(*orientation), opt_u32(*height), opt_u32(*mode)],
            );
        }

        Command::AztecCode {
            orientation,
            magnification,
            extended_channel,
            ecc_percent,
            menu_symbol,
            symbols_count,
            id_field,
        } => {
            out.push_str("^B0");
            push_opt_params(
                out,
                false,
                &[
                    opt_char(*orientation),
                    opt_u32(*magnification),
                    opt_bool_yn(*extended_channel),
                    opt_u32(*ecc_percent),
                    opt_bool_yn(*menu_symbol),
                    opt_u32(*symbols_count),
                    opt_str(id_field.as_deref()),
                ],
            );
        }

        Command::GS1DataBar {
            orientation,
            symbology_type,
            magnification,
            separator_height,
            height,
            segment_width,
        } => {
            out.push_str("^BR");
            push_opt_params(
                out,
                false,
                &[
                    opt_char(*orientation),
                    opt_u32(*symbology_type),
                    opt_u32(*magnification),
                    opt_u32(*separator_height),
                    opt_u32(*height),
                    opt_u32(*segment_width),
                ],
            );
        }

        Command::DownloadGraphic {
            name,
            total_bytes,
            bytes_per_row,
            data,
        } => {
            let _ = write!(out, "~DG{name},{total_bytes},{bytes_per_row},{data}");
        }

        Command::RecallGraphic { name, mx, my } => {
            out.push_str("^XG");
            out.push_str(name);
            push_opt_params(out, true, &[opt_u32(*mx), opt_u32(*my)]);
        }

        Command::PrintQuantity {
            quantity,
            pause_count,
            replicates,
            override_pause,
            cut_on_error,
        } => {
            out.push_str("^PQ");
            push_opt_params(
                out,
                false,
                &[
                    opt_u32(*quantity),
                    opt_u32(*pause_count),
                    opt_u32(*replicates),
                    override_pause.map_or(ZplArg::None, |v| ZplArg::Char(char::from(v))),
                    cut_on_error.map_or(ZplArg::None, |v| ZplArg::Char(char::from(v))),
                ],
            );
        }

        Command::Serialization {
            starting_value,
            increment,
            leading_zeros,
        } => {
            out.push_str("^SN");
            push_opt_params(
                out,
                false,
                &[
                    opt_str(starting_value.as_deref()),
                    opt_i32(*increment),
                    leading_zeros.map_or(ZplArg::None, |v| ZplArg::Char(char::from(v))),
                ],
            );
        }

        Command::UnsupportedCommand { command, args } => {
            out.push_str(command);
            out.push_str(args);
        }

        // Custom commands are handled before `emit_standard_command`.
        Command::CustomImage { .. }
        | Command::GraphicTextColor { .. }
        | Command::GraphicLineColor { .. }
        | Command::IfCondition { .. } => {}
    }
}

/// Emits any `Command` verbatim, including `zpl-forge` custom extensions (`^GIC`, `^GTC`, `^GLC`, `^IFC`).
pub(super) fn emit_any_command(out: &mut String, cmd: &Command) {
    match cmd {
        Command::CustomImage {
            width,
            height,
            data,
        } => {
            let _ = write!(out, "^GIC{width},{height},{data}");
        }
        Command::GraphicTextColor { color } => {
            out.push_str("^GTC");
            out.push_str(color);
        }
        Command::GraphicLineColor { color } => {
            out.push_str("^GLC");
            out.push_str(color);
        }
        Command::IfCondition { variable, value } => {
            let _ = write!(out, "^IFC{variable},{value}");
        }
        other => emit_standard_command(out, other, None),
    }
}
