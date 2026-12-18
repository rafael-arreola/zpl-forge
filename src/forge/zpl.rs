//! Official ZPL II transpilation / export layer.
//!
//! Lowers parsed `zpl-forge` AST commands (including template variables `{{var}}`
//! and custom extensions `^IFC`, `^GIC`, `^GLC`, `^GTC`) into standard, printer-ready
//! ZPL II text without losing hardware/format commands or barcode parameters.

use std::borrow::Cow;
use std::collections::{BTreeMap, HashMap};
use std::fmt::Write as _;

use crate::ZplResult;
use crate::ast::cmd::Command;
use crate::ast::commons::Barcode1DKind;

/// Zero-copy variable lookup trait for template substitution (`{{var}}`) and `^IFC` conditions.
pub trait VariableResolver {
    /// Returns the replacement value for `key`, or `None` if absent.
    fn get(&self, key: &str) -> Option<&str>;
}

impl<T: VariableResolver + ?Sized> VariableResolver for &T {
    #[inline]
    fn get(&self, key: &str) -> Option<&str> {
        (**self).get(key)
    }
}

impl VariableResolver for HashMap<String, String> {
    #[inline]
    fn get(&self, key: &str) -> Option<&str> {
        HashMap::get(self, key).map(String::as_str)
    }
}

impl VariableResolver for HashMap<&str, &str> {
    #[inline]
    fn get(&self, key: &str) -> Option<&str> {
        HashMap::get(self, key).copied()
    }
}

impl VariableResolver for BTreeMap<String, String> {
    #[inline]
    fn get(&self, key: &str) -> Option<&str> {
        BTreeMap::get(self, key).map(String::as_str)
    }
}

impl VariableResolver for BTreeMap<&str, &str> {
    #[inline]
    fn get(&self, key: &str) -> Option<&str> {
        BTreeMap::get(self, key).copied()
    }
}

impl VariableResolver for [(&str, &str)] {
    #[inline]
    fn get(&self, key: &str) -> Option<&str> {
        self.iter()
            .find_map(|&(k, v)| if k == key { Some(v) } else { None })
    }
}

impl<const N: usize> VariableResolver for [(&str, &str); N] {
    #[inline]
    fn get(&self, key: &str) -> Option<&str> {
        VariableResolver::get(self.as_slice(), key)
    }
}

impl VariableResolver for () {
    #[inline]
    fn get(&self, _key: &str) -> Option<&str> {
        None
    }
}

/// Adapter turning a closure `Fn(&str) -> Option<&'static str>` into a [`VariableResolver`].
///
/// For lookups borrowing non-`'static` state, implement [`VariableResolver`] directly on a struct.
pub struct FnResolver<F>(pub F);

impl<F> VariableResolver for FnResolver<F>
where
    F: Fn(&str) -> Option<&'static str>,
{
    #[inline]
    fn get(&self, key: &str) -> Option<&str> {
        (self.0)(key)
    }
}

/// Policy controlling how missing `{{var}}` placeholders are handled during rendering/export.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum MissingVariablePolicy {
    /// Leave the original `{{var}}` placeholder verbatim (default).
    #[default]
    KeepLiteral,
    /// Replace missing placeholders with an empty string.
    Empty,
    /// Return [`crate::ZplError::InstructionError`] when a placeholder is missing.
    Error,
}

/// Compiled predicate for `^IFC` conditional fields.
///
/// Evaluation rules:
/// - `Eq`: `variables.get(var) == Some(expected)` (`^IFCvar,expected`, `^IFCvar==expected`, `^IFCvar,==expected`).
/// - `NotEq`: `variables.get(var) != Some(expected)` (`^IFCvar!=expected`, `^IFCvar,!=expected`).
/// - `Truthy`: `variables.get(var)` is `Some(v)` and `!v.trim().is_empty()` (`^IFCvar,`).
/// - `Falsy`: `variables.get(var)` is `None` or `v.trim().is_empty()` (`^IFC!var,`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum IfPredicate {
    /// Equality match (`var == expected`).
    Eq { var: String, expected: String },
    /// Inequality match (`var != expected`).
    NotEq { var: String, expected: String },
    /// Truthy check (present and non-empty after trim).
    Truthy { var: String },
    /// Negated check (missing or empty after trim).
    Falsy { var: String },
}

impl IfPredicate {
    /// Parses an `^IFC` `(variable, value)` pair into a structured predicate.
    ///
    /// Supports both legacy `^IFCvar,expected` and extended forms:
    /// - `^IFCvar==expected` (or `^IFCvar,==expected`)
    /// - `^IFCvar!=expected` (or `^IFCvar,!=expected`)
    /// - `^IFCvar` / `^IFCvar,` (truthy: non-empty after trim)
    /// - `^IFC!var` / `^IFC!var,` (falsy: missing or empty after trim)
    pub fn from_parts(variable: &str, value: &str) -> Self {
        let var = variable.trim();
        let val = value.trim();

        if val.is_empty() {
            if let Some((lhs, rhs)) = var.split_once("!=") {
                return Self::NotEq {
                    var: lhs.trim().to_owned(),
                    expected: rhs.trim().to_owned(),
                };
            }
            if let Some((lhs, rhs)) = var.split_once("==") {
                return Self::Eq {
                    var: lhs.trim().to_owned(),
                    expected: rhs.trim().to_owned(),
                };
            }
            if let Some(neg) = var.strip_prefix('!') {
                return Self::Falsy {
                    var: neg.trim().to_owned(),
                };
            }
            return Self::Truthy {
                var: var.to_owned(),
            };
        }

        if let Some(expected) = val.strip_prefix("!=") {
            return Self::NotEq {
                var: var.to_owned(),
                expected: expected.trim().to_owned(),
            };
        }
        if let Some(expected) = val.strip_prefix("==") {
            return Self::Eq {
                var: var.to_owned(),
                expected: expected.trim().to_owned(),
            };
        }

        Self::Eq {
            var: var.to_owned(),
            expected: val.to_owned(),
        }
    }

    /// Returns the variable name referenced by this predicate.
    pub fn variable(&self) -> &str {
        match self {
            Self::Eq { var, .. }
            | Self::NotEq { var, .. }
            | Self::Truthy { var }
            | Self::Falsy { var } => var,
        }
    }

    /// Evaluates this predicate against `variables`.
    pub fn matches<V: VariableResolver + ?Sized>(&self, variables: &V) -> bool {
        match self {
            Self::Eq { var, expected } => variables.get(var) == Some(expected.as_str()),
            Self::NotEq { var, expected } => variables.get(var) != Some(expected.as_str()),
            Self::Truthy { var } => variables.get(var).is_some_and(|v| !v.trim().is_empty()),
            Self::Falsy { var } => variables.get(var).is_none_or(|v| v.trim().is_empty()),
        }
    }
}

/// Severity level for a [`ZplDiagnostic`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum DiagnosticSeverity {
    /// Informational notice (e.g., custom extension command in use).
    Info,
    /// Potential issue (e.g., unsupported command or out-of-bounds element).
    Warning,
}

/// Classification of a [`ZplDiagnostic`] emitted by `ZplEngine::diagnostics`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum DiagnosticKind {
    /// Command not natively recognized by the parser/engine.
    UnsupportedCommand,
    /// Rendered element lies outside the configured label dimensions.
    OutOfBounds,
    /// `zpl-forge` custom extension command (`^GIC`, `^GTC`, `^GLC`, `^IFC`).
    CustomExtension,
}

/// Non-fatal diagnostic emitted when inspecting a parsed ZPL label.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ZplDiagnostic {
    /// Diagnostic severity.
    pub severity: DiagnosticSeverity,
    /// Diagnostic category.
    pub kind: DiagnosticKind,
    /// Human-readable description.
    pub message: String,
}

/// Luminance threshold above which a custom hex color (`^GLC` / `^GTC`) is treated
/// as white when `ZplExportOptions::preserve_white_colors` is enabled.
const WHITE_LUMA_THRESHOLD: u32 = 240;

/// Binarization strategy used when converting custom color images (`^GIC`)
/// into official monochrome `^GFA` graphic fields.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum MonochromeMode {
    /// Simple luminance threshold: pixels with luminance `< threshold` become
    /// black (`1`), otherwise white (`0`). Defaults to `128`, matching `tools::zpl_encode`.
    Threshold(u8),
    /// Floyd-Steinberg error-diffusion dithering, suited for photographs and gradients.
    FloydSteinberg,
}

impl Default for MonochromeMode {
    fn default() -> Self {
        Self::Threshold(128)
    }
}

/// Options controlling how `zpl-forge` templates and custom extensions are
/// lowered into official ZPL II text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ZplExportOptions {
    /// Binarization method for `^GIC` -> `^GFA` conversion.
    pub monochrome_mode: MonochromeMode,
    /// When `true` (default), white/near-white custom colors (e.g. `#FFFFFF`)
    /// are translated to official ZPL equivalents: `'W'` on graphic shapes
    /// (`^GB`, `^GC`, `^GE`, `^GD`) and `^FR` (Field Reverse) on text fields.
    /// When `false`, `^GLC` and `^GTC` are simply stripped.
    pub preserve_white_colors: bool,
    /// When `true` (default), injects `^CI28` right after `^XA` if any `^FD`
    /// field in the label contains non-ASCII UTF-8 characters and the label did
    /// not explicitly declare `^CI`.
    pub auto_utf8_ci28: bool,
    /// When `true` (default), escapes ZPL control prefixes (`^`, `~`) introduced
    /// by template variables using `^FH_` (`_5E`, `_7E`, and `_5F` for literal `_`).
    pub escape_variable_control_chars: bool,
}

impl Default for ZplExportOptions {
    fn default() -> Self {
        Self {
            monochrome_mode: MonochromeMode::default(),
            preserve_white_colors: true,
            auto_utf8_ci28: true,
            escape_variable_control_chars: true,
        }
    }
}

impl ZplExportOptions {
    /// Creates a new `ZplExportOptions` with default settings.
    pub fn new() -> Self {
        Self::default()
    }

    /// Sets the binarization strategy for `^GIC` -> `^GFA` conversion.
    pub fn with_monochrome_mode(mut self, mode: MonochromeMode) -> Self {
        self.monochrome_mode = mode;
        self
    }

    /// Controls whether white/near-white `^GLC`/`^GTC` colors map to `'W'` / `^FR`.
    pub fn with_preserve_white_colors(mut self, preserve: bool) -> Self {
        self.preserve_white_colors = preserve;
        self
    }

    /// Controls automatic `^CI28` injection when non-ASCII UTF-8 text is present.
    pub fn with_auto_utf8_ci28(mut self, enabled: bool) -> Self {
        self.auto_utf8_ci28 = enabled;
        self
    }

    /// Controls automatic `^FH_` escaping of `^` and `~` in substituted variables.
    pub fn with_escape_variable_control_chars(mut self, enabled: bool) -> Self {
        self.escape_variable_control_chars = enabled;
        self
    }
}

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

fn is_label_state_command(cmd: &Command) -> bool {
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

fn rgb_luma(r: u8, g: u8, b: u8) -> u32 {
    (299 * u32::from(r) + 587 * u32::from(g) + 114 * u32::from(b) + 500) / 1000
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
                let [r, g, b] = super::parse_hex_color(Some(color))?;
                custom_text_is_white = Some(rgb_luma(r, g, b) >= WHITE_LUMA_THRESHOLD);
            }
            Command::GraphicLineColor { color } => {
                let [r, g, b] = super::parse_hex_color(Some(color))?;
                custom_line_is_white = Some(rgb_luma(r, g, b) >= WHITE_LUMA_THRESHOLD);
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
                let gfa = convert_custom_image_to_gfa(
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
fn emit_standard_command(out: &mut String, cmd: &Command, custom_line_is_white: Option<bool>) {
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
fn emit_any_command(out: &mut String, cmd: &Command) {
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

#[cfg(any(feature = "png", feature = "pdf"))]
const GIC_CACHE_MAX_ENTRIES: usize = 128;

#[cfg(any(feature = "png", feature = "pdf"))]
const GIC_CACHE_MAX_BYTES: usize = 16 * 1024 * 1024; // 16 MiB total output budget

#[cfg(any(feature = "png", feature = "pdf", test))]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
struct ImageCacheKey {
    width: u32,
    height: u32,
    mode: MonochromeMode,
    data_len: usize,
    fnv_hash: u64,
    sip_hash: u64,
}

#[cfg(any(feature = "png", feature = "pdf", test))]
impl ImageCacheKey {
    fn new(width: u32, height: u32, mode: MonochromeMode, data: &str) -> Self {
        use std::collections::hash_map::DefaultHasher;
        use std::hash::{Hash as _, Hasher as _};

        let bytes = data.as_bytes();

        // FNV-1a 64-bit hash
        let mut fnv: u64 = 0xcbf29ce484222325;
        for &b in bytes {
            fnv ^= u64::from(b);
            fnv = fnv.wrapping_mul(0x100000001b3);
        }

        // Independent SipHash via std DefaultHasher
        let mut hasher = DefaultHasher::new();
        bytes.hash(&mut hasher);
        let sip = hasher.finish();

        Self {
            width,
            height,
            mode,
            data_len: bytes.len(),
            fnv_hash: fnv,
            sip_hash: sip,
        }
    }
}

#[cfg(any(feature = "png", feature = "pdf", test))]
struct GfaCache {
    entries: HashMap<ImageCacheKey, std::sync::Arc<String>>,
    order: std::collections::VecDeque<ImageCacheKey>,
    total_bytes: usize,
    max_bytes: usize,
    max_entries: usize,
}

#[cfg(any(feature = "png", feature = "pdf", test))]
impl GfaCache {
    fn new(max_bytes: usize, max_entries: usize) -> Self {
        Self {
            entries: HashMap::new(),
            order: std::collections::VecDeque::new(),
            total_bytes: 0,
            max_bytes,
            max_entries,
        }
    }

    fn get(&mut self, key: &ImageCacheKey) -> Option<std::sync::Arc<String>> {
        let hit = self.entries.get(key)?.clone();
        if let Some(pos) = self.order.iter().position(|k| k == key) {
            self.order.remove(pos);
            self.order.push_back(*key);
        }
        Some(hit)
    }

    fn insert(&mut self, key: ImageCacheKey, value: std::sync::Arc<String>) {
        let entry_bytes = value.len();
        if self.max_entries == 0 || entry_bytes > self.max_bytes {
            return;
        }
        if let Some(old) = self.entries.remove(&key) {
            self.total_bytes = self.total_bytes.saturating_sub(old.len());
            if let Some(pos) = self.order.iter().position(|k| k == &key) {
                self.order.remove(pos);
            }
        }
        while !self.order.is_empty()
            && (self.total_bytes.saturating_add(entry_bytes) > self.max_bytes
                || self.entries.len() >= self.max_entries)
        {
            if let Some(evicted_key) = self.order.pop_front()
                && let Some(evicted) = self.entries.remove(&evicted_key)
            {
                self.total_bytes = self.total_bytes.saturating_sub(evicted.len());
            }
        }
        self.total_bytes = self.total_bytes.saturating_add(entry_bytes);
        self.entries.insert(key, value);
        self.order.push_back(key);
    }

    #[cfg(test)]
    fn len(&self) -> usize {
        self.entries.len()
    }

    #[cfg(test)]
    fn total_bytes(&self) -> usize {
        self.total_bytes
    }
}

#[cfg(any(feature = "png", feature = "pdf"))]
fn convert_custom_image_to_gfa(
    width: u32,
    height: u32,
    base64_data: &str,
    mode: MonochromeMode,
) -> ZplResult<std::sync::Arc<String>> {
    use std::sync::{Arc, Mutex, OnceLock};

    fn cache() -> &'static Mutex<GfaCache> {
        static CACHE: OnceLock<Mutex<GfaCache>> = OnceLock::new();
        CACHE.get_or_init(|| Mutex::new(GfaCache::new(GIC_CACHE_MAX_BYTES, GIC_CACHE_MAX_ENTRIES)))
    }

    let trimmed = base64_data.trim();
    let key = ImageCacheKey::new(width, height, mode, trimmed);

    if let Ok(mut guard) = cache().lock()
        && let Some(hit) = guard.get(&key)
    {
        return Ok(hit);
    }

    super::validate_raster_dimensions(width.max(1), height.max(1))?;
    let rgb = decode_image_over_white(trimmed)?;
    let (orig_w, orig_h) = rgb.dimensions();
    super::validate_raster_dimensions(orig_w, orig_h)?;

    let (target_w, target_h) = match (width, height) {
        (0, 0) => (orig_w, orig_h),
        (w, 0) => {
            let h = (orig_h as f64 * (w as f64 / orig_w as f64))
                .round()
                .max(1.0) as u32;
            (w, h)
        }
        (0, h) => {
            let w = (orig_w as f64 * (h as f64 / orig_h as f64))
                .round()
                .max(1.0) as u32;
            (w, h)
        }
        (w, h) => (w, h),
    };

    super::validate_raster_dimensions(target_w, target_h)?;
    let total_bytes = super::bitmap_size(target_w, target_h)?;

    let final_img = if target_w != orig_w || target_h != orig_h {
        image::imageops::resize(
            &rgb,
            target_w,
            target_h,
            image::imageops::FilterType::Lanczos3,
        )
    } else {
        rgb
    };

    let bytes_per_row = target_w.div_ceil(8) as usize;
    let bitmap = binarize_rgb(
        &final_img,
        target_w,
        target_h,
        bytes_per_row,
        total_bytes,
        mode,
    );
    let encoded = encode_zpl_bitmap(&bitmap, bytes_per_row, target_h as usize);
    let gfa = Arc::new(format!(
        "^GFA,{total_bytes},{total_bytes},{bytes_per_row},{encoded}"
    ));

    if let Ok(mut guard) = cache().lock() {
        guard.insert(key, gfa.clone());
    }

    Ok(gfa)
}

/// Decodes a Base64 PNG/JPEG image with the crate's security limits and composites
/// any alpha channel onto a white thermal-paper background (`#FFFFFF`).
#[cfg(any(feature = "png", feature = "pdf"))]
fn decode_image_over_white(data: &str) -> ZplResult<image::RgbImage> {
    use base64::{Engine as _, engine::general_purpose};

    if data.len() > crate::tools::MAX_DECODED_SIZE.div_ceil(3) * 4 {
        return Err(crate::ZplError::SecurityLimitExceeded(
            "Encoded image exceeds 10 MiB of binary data".into(),
        ));
    }
    let bytes = general_purpose::STANDARD.decode(data).map_err(|error| {
        crate::ZplError::ImageError(format!("Failed to decode base64: {error}"))
    })?;
    if bytes.len() > crate::tools::MAX_DECODED_SIZE {
        return Err(crate::ZplError::SecurityLimitExceeded(
            "Encoded image binary data exceeds 10 MiB".into(),
        ));
    }

    let mut reader = image::ImageReader::new(std::io::Cursor::new(bytes))
        .with_guessed_format()
        .map_err(|error| {
            crate::ZplError::ImageError(format!("Failed to identify image: {error}"))
        })?;
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(super::MAX_IMAGE_DIMENSION);
    limits.max_image_height = Some(super::MAX_IMAGE_DIMENSION);
    limits.max_alloc = Some(u64::from(super::MAX_IMAGE_DIMENSION).pow(2) * 4);
    reader.limits(limits);

    let decoded = reader
        .decode()
        .map_err(|error| crate::ZplError::ImageError(format!("Failed to decode image: {error}")))?;
    super::validate_raster_dimensions(decoded.width(), decoded.height())?;

    if !decoded.color().has_alpha() {
        return Ok(decoded.to_rgb8());
    }

    let rgba = decoded.to_rgba8();
    let (w, h) = rgba.dimensions();
    let mut rgb = image::RgbImage::new(w, h);
    for (x, y, px) in rgba.enumerate_pixels() {
        let a = u32::from(px.0[3]);
        let out_px = if a == 255 {
            image::Rgb([px.0[0], px.0[1], px.0[2]])
        } else if a == 0 {
            image::Rgb([255, 255, 255])
        } else {
            let inv = 255 - a;
            let blend = |c: u8| ((u32::from(c) * a + 255 * inv + 127) / 255) as u8;
            image::Rgb([blend(px.0[0]), blend(px.0[1]), blend(px.0[2])])
        };
        rgb.put_pixel(x, y, out_px);
    }
    Ok(rgb)
}

#[cfg(any(feature = "png", feature = "pdf"))]
fn binarize_rgb(
    img: &image::RgbImage,
    width: u32,
    height: u32,
    bytes_per_row: usize,
    total_bytes: usize,
    mode: MonochromeMode,
) -> Vec<u8> {
    let mut bitmap = vec![0u8; total_bytes];
    let w = width as usize;
    let h = height as usize;

    match mode {
        MonochromeMode::Threshold(threshold) => {
            let thr = u32::from(threshold);
            for (y, row) in img.rows().enumerate() {
                let row_offset = y * bytes_per_row;
                for (x, px) in row.enumerate() {
                    if rgb_luma(px.0[0], px.0[1], px.0[2]) < thr {
                        bitmap[row_offset + (x / 8)] |= 1 << (7 - (x % 8));
                    }
                }
            }
        }
        MonochromeMode::FloydSteinberg => {
            let mut luma = Vec::with_capacity(w * h);
            for px in img.pixels() {
                luma.push(rgb_luma(px.0[0], px.0[1], px.0[2]) as f32);
            }

            for y in 0..h {
                let row_offset = y * bytes_per_row;
                for x in 0..w {
                    let idx = y * w + x;
                    let old = luma[idx];
                    let new = if old < 128.0 { 0.0 } else { 255.0 };
                    if new == 0.0 {
                        bitmap[row_offset + (x / 8)] |= 1 << (7 - (x % 8));
                    }
                    let err = old - new;
                    if x + 1 < w {
                        luma[idx + 1] += err * (7.0 / 16.0);
                    }
                    if y + 1 < h {
                        if x > 0 {
                            luma[idx + w - 1] += err * (3.0 / 16.0);
                        }
                        luma[idx + w] += err * (5.0 / 16.0);
                        if x + 1 < w {
                            luma[idx + w + 1] += err * (1.0 / 16.0);
                        }
                    }
                }
            }
        }
    }

    bitmap
}

/// Encodes a 1-bit packed bitmap using ZPL II ASCII-hex compression (`G..Y`, `g..z`,
/// row repeat `:`, and trailing-zero `,` / trailing-one `!` terminators).
#[cfg(any(feature = "png", feature = "pdf"))]
fn encode_zpl_bitmap(bitmap: &[u8], bytes_per_row: usize, height: usize) -> String {
    let mut encoded = String::new();
    let mut prev_row: Option<&[u8]> = None;

    for y in 0..height {
        let row = &bitmap[y * bytes_per_row..(y + 1) * bytes_per_row];
        if prev_row == Some(row) {
            encoded.push(':');
            continue;
        }
        prev_row = Some(row);

        let trailing_zeros = row.iter().rev().take_while(|&&b| b == 0x00).count();
        let trailing_ones = row.iter().rev().take_while(|&&b| b == 0xFF).count();

        // Only emit `,` or `!` when a non-empty prefix precedes it so every ZPL
        // decoder (hardware, Labelary, and `tools::zpl_decode`) agrees on row boundaries.
        if trailing_zeros > 0 && trailing_zeros < bytes_per_row {
            push_hex_rle(&mut encoded, &row[..bytes_per_row - trailing_zeros]);
            encoded.push(',');
        } else if trailing_ones > 0 && trailing_ones < bytes_per_row {
            push_hex_rle(&mut encoded, &row[..bytes_per_row - trailing_ones]);
            encoded.push('!');
        } else {
            push_hex_rle(&mut encoded, row);
        }
    }

    encoded
}

#[cfg(any(feature = "png", feature = "pdf"))]
fn push_hex_rle(out: &mut String, bytes: &[u8]) {
    const HEX_UPPER: &[u8; 16] = b"0123456789ABCDEF";
    let nibble_count = bytes.len() * 2;
    let nibble_at = |idx: usize| -> u8 {
        let byte = bytes[idx / 2];
        if idx.is_multiple_of(2) {
            HEX_UPPER[(byte >> 4) as usize]
        } else {
            HEX_UPPER[(byte & 0x0F) as usize]
        }
    };

    let mut i = 0;
    while i < nibble_count {
        let ch = nibble_at(i);
        let mut count = 1usize;
        while i + count < nibble_count && nibble_at(i + count) == ch && count < 400 {
            count += 1;
        }

        if count > 1 {
            let mut remaining = count;
            while remaining >= 20 {
                let factor = (remaining / 20).min(20);
                out.push((b'g' + (factor as u8) - 1) as char);
                remaining -= factor * 20;
            }
            if remaining > 0 {
                out.push((b'G' + (remaining as u8) - 1) as char);
            }
        }
        out.push(ch as char);
        i += count;
    }
}

#[cfg(not(any(feature = "png", feature = "pdf")))]
fn convert_custom_image_to_gfa(
    _width: u32,
    _height: u32,
    _base64_data: &str,
    _mode: MonochromeMode,
) -> ZplResult<std::sync::Arc<String>> {
    Err(crate::ZplError::ImageError(
        "Converting ^GIC to ^GFA requires the `png` or `pdf` feature (image/base64 support)".into(),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ast::commons::YesNo;
    use crate::ast::parse_zpl;

    fn vars(pairs: &[(&str, &str)]) -> HashMap<String, String> {
        pairs
            .iter()
            .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
            .collect()
    }

    fn export(zpl: &str, variables: &HashMap<String, String>) -> String {
        export_with(zpl, variables, &ZplExportOptions::default())
    }

    fn export_with(
        zpl: &str,
        variables: &HashMap<String, String>,
        options: &ZplExportOptions,
    ) -> String {
        let cmds = parse_zpl(zpl).expect("parse_zpl should succeed");
        transpile_commands(&cmds, variables, options).expect("transpile_commands should succeed")
    }

    #[test]
    fn flushes_unclosed_fields_on_xz_xa_and_eof() {
        let out_xz = export("^XA^FO10,20^FDNoFSBeforeXZ^XZ", &vars(&[]));
        assert_eq!(out_xz, "^XA\n^FO10,20^FDNoFSBeforeXZ^FS\n^XZ");

        let out_xa = export("^XA^FO10,20^FDLabel1^XA^FO30,40^FDLabel2^FS^XZ", &vars(&[]));
        assert_eq!(
            out_xa,
            "^XA\n^FO10,20^FDLabel1^FS\n^XA\n^FO30,40^FDLabel2^FS\n^XZ"
        );

        let out_eof = export("^XA^FO5,6^FDAtEOF", &vars(&[]));
        assert_eq!(out_eof, "^XA\n^FO5,6^FDAtEOF^FS");
    }

    #[test]
    fn ifc_prunes_unsupported_and_preserves_field_order() {
        let cmds = vec![
            Command::StartFormat,
            Command::FieldOrigin {
                x: Some(10),
                y: Some(20),
                justification: None,
            },
            Command::IfCondition {
                variable: "show".into(),
                value: "yes".into(),
            },
            Command::UnsupportedCommand {
                command: "^XY".into(),
                args: "1,2".into(),
            },
            Command::FieldData {
                data: "Secret".into(),
            },
            Command::FieldSeparator,
            Command::EndFormat,
        ];

        let dropped = transpile_commands(
            &cmds,
            &vars(&[("show", "no")]),
            &ZplExportOptions::default(),
        )
        .unwrap();
        assert_eq!(dropped, "^XA\n^XZ");
        assert!(!dropped.contains("^XY"));

        let kept = transpile_commands(
            &cmds,
            &vars(&[("show", "yes")]),
            &ZplExportOptions::default(),
        )
        .unwrap();
        assert_eq!(kept, "^XA\n^FO10,20^XY1,2^FDSecret^FS\n^XZ");
    }

    #[test]
    fn ifc_dropped_field_keeps_persistent_label_state() {
        let cmds = vec![
            Command::StartFormat,
            Command::FieldOrigin {
                x: Some(10),
                y: Some(10),
                justification: None,
            },
            Command::IfCondition {
                variable: "show".into(),
                value: "yes".into(),
            },
            Command::ChangeIntFont {
                charset: Some(28),
                remaps: Vec::new(),
            },
            Command::UnsupportedCommand {
                command: "^ZZ".into(),
                args: "9".into(),
            },
            Command::FieldData {
                data: "Hidden".into(),
            },
            Command::FieldSeparator,
            Command::FieldOrigin {
                x: Some(10),
                y: Some(40),
                justification: None,
            },
            Command::FieldData {
                data: "Café".into(),
            },
            Command::FieldSeparator,
            Command::EndFormat,
        ];

        let out = transpile_commands(
            &cmds,
            &vars(&[("show", "no")]),
            &ZplExportOptions::default(),
        )
        .unwrap();
        assert_eq!(out, "^XA\n^CI28\n^FO10,40^FDCafé^FS\n^XZ");
        assert!(!out.contains("^ZZ"));
        assert!(!out.contains("Hidden"));
    }

    #[test]
    fn mid_field_label_state_command_preserves_order_when_emitted() {
        let zpl = "^XA^FO10,10^CF0,30^FDHello^FS^XZ";
        assert_eq!(
            export(zpl, &vars(&[])),
            "^XA\n^FO10,10^CF0,30^FDHello^FS\n^XZ"
        );
    }

    #[test]
    fn gic_cache_key_is_compact_and_distinguishes_inputs() {
        let k1 = ImageCacheKey::new(100, 50, MonochromeMode::Threshold(128), "AAAA");
        let k2 = ImageCacheKey::new(100, 50, MonochromeMode::Threshold(128), "AAAB");
        let k3 = ImageCacheKey::new(100, 50, MonochromeMode::FloydSteinberg, "AAAA");
        let k4 = ImageCacheKey::new(101, 50, MonochromeMode::Threshold(128), "AAAA");
        let k1_dup = ImageCacheKey::new(100, 50, MonochromeMode::Threshold(128), "AAAA");

        assert_eq!(k1, k1_dup);
        assert_ne!(k1, k2);
        assert_ne!(k1, k3);
        assert_ne!(k1, k4);
        assert!(std::mem::size_of::<ImageCacheKey>() <= 48);
    }

    #[test]
    fn gic_cache_enforces_byte_budget_and_lru_eviction() {
        use std::sync::Arc;

        let mut cache = GfaCache::new(10, 128);
        let k1 = ImageCacheKey::new(1, 1, MonochromeMode::Threshold(128), "one");
        let k2 = ImageCacheKey::new(2, 1, MonochromeMode::Threshold(128), "two");
        let k3 = ImageCacheKey::new(3, 1, MonochromeMode::Threshold(128), "three");
        let huge = ImageCacheKey::new(4, 1, MonochromeMode::Threshold(128), "huge");

        cache.insert(k1, Arc::new("1111".into())); // 4 bytes
        cache.insert(k2, Arc::new("2222".into())); // 8 bytes total
        assert_eq!(cache.len(), 2);
        assert_eq!(cache.total_bytes(), 8);

        // Touch k1 so k2 becomes the least recently used entry.
        assert_eq!(cache.get(&k1).as_deref().map(String::as_str), Some("1111"));

        // Inserting 4 bytes exceeds budget 10, so k2 must be evicted while k1 stays.
        cache.insert(k3, Arc::new("3333".into()));
        assert_eq!(cache.len(), 2);
        assert_eq!(cache.total_bytes(), 8);
        assert!(cache.get(&k2).is_none());
        assert!(cache.get(&k1).is_some());
        assert!(cache.get(&k3).is_some());

        // Single entry larger than max_bytes must be ignored without clearing cache.
        cache.insert(huge, Arc::new("0123456789ABCDEF".into()));
        assert_eq!(cache.len(), 2);
        assert_eq!(cache.total_bytes(), 8);
        assert!(cache.get(&huge).is_none());
    }

    #[test]
    fn glc_gtc_scoped_per_label_and_not_retroactive_or_leaked_from_ifc() {
        // Resets across labels.
        let multi_label = "\
            ^XA^GTC#FFFFFF^GLC#FFFFFF^FO10,10^FDWhite^FS^FO10,50^GB40,20,2^FS^XZ\
            ^XA^FO10,10^FDNormal^FS^FO10,50^GB40,20,2^FS^XZ";
        let out = export(multi_label, &vars(&[]));
        assert_eq!(
            out,
            "^XA\n^FO10,10^FR^FDWhite^FS\n^FO10,50^GB40,20,2,W^FS\n^XZ\n\
             ^XA\n^FO10,10^FDNormal^FS\n^FO10,50^GB40,20,2^FS\n^XZ"
        );

        // Dropped `^IFC` field must not leak `^GTC` or `^GLC`.
        let ifc_leak = "\
            ^XA\
            ^FO10,10^IFCshow,no^GTC#FFFFFF^GLC#FFFFFF^FDHidden^FS\
            ^FO10,50^FDVisible^FS\
            ^FO10,90^GB40,20,2^FS\
            ^XZ";
        let out = export(ifc_leak, &vars(&[("show", "yes")]));
        assert_eq!(
            out,
            "^XA\n^FO10,50^FDVisible^FS\n^FO10,90^GB40,20,2^FS\n^XZ"
        );

        // Not retroactive within the same field.
        let order = "^XA^FO10,10^GB50,50,2^GLC#FFFFFF^GB30,30,2^FS^XZ";
        assert_eq!(
            export(order, &vars(&[])),
            "^XA\n^FO10,10^GB50,50,2^GB30,30,2,W^FS\n^XZ"
        );

        let text_order = "^XA^FO10,10^FDFirst^GTC#FFFFFF^FS^FO10,50^FDSecond^FS^XZ";
        assert_eq!(
            export(text_order, &vars(&[])),
            "^XA\n^FO10,10^FDFirst^FS\n^FO10,50^FR^FDSecond^FS\n^XZ"
        );

        // `preserve_white_colors = false` omits both `^FR` and `'W'`.
        let disabled = export_with(
            multi_label,
            &vars(&[]),
            &ZplExportOptions::default().with_preserve_white_colors(false),
        );
        assert!(!disabled.contains("^FR"));
        assert!(!disabled.contains(",W"));
    }

    #[test]
    fn fh_after_fd_does_not_suppress_escape_and_newlines_are_escaped() {
        // `^FH_` placed AFTER `^FD` must NOT prevent injecting `^FH_` before `^FD`.
        let fh_after = "^XA^FO10,10^FD{{val}}^FH_^FS^XZ";
        let out = export(fh_after, &vars(&[("val", "A^B~C\r\nD")]));
        assert_eq!(out, "^XA\n^FO10,10^FH_^FDA_5EB_7EC_0D_0AD^FH_^FS\n^XZ");

        // `^FH\` placed BEFORE `^FD` uses `\` and does not duplicate `^FH`.
        let fh_before = "^XA^FO10,10^FH\\^FD\\41-{{val}}^FS^XZ";
        let out = export(fh_before, &vars(&[("val", "x^y\\z\n")]));
        assert_eq!(out, "^XA\n^FO10,10^FH\\^FD\\41-x\\5Ey\\5Cz\\0A^FS\n^XZ");

        // Static `_` is escaped as `_5F` when `^FH_` is injected.
        let static_underscore = "^XA^FO10,10^FDa_b {{val}}^FS^XZ";
        let out = export(static_underscore, &vars(&[("val", "1^2")]));
        assert_eq!(out, "^XA\n^FO10,10^FH_^FDa_5Fb 1_5E2^FS\n^XZ");

        // Plain `_` in variable without control chars does not trigger `^FH_`.
        let plain_underscore = "^XA^FO10,10^FD{{val}}^FS^XZ";
        assert_eq!(
            export(plain_underscore, &vars(&[("val", "hello_world")])),
            "^XA\n^FO10,10^FDhello_world^FS\n^XZ"
        );
    }

    #[test]
    fn lr_prevents_double_inversion_with_gtc_white_and_resets_per_label() {
        let cmds = vec![
            Command::StartFormat,
            Command::LabelReverse {
                reverse: Some(YesNo::Y),
            },
            Command::GraphicTextColor {
                color: "#FFFFFF".into(),
            },
            Command::FieldOrigin {
                x: Some(10),
                y: Some(10),
                justification: None,
            },
            Command::FieldData {
                data: "WhiteOnLR".into(),
            },
            Command::FieldSeparator,
            Command::EndFormat,
            Command::StartFormat,
            Command::GraphicTextColor {
                color: "#FFFFFF".into(),
            },
            Command::FieldOrigin {
                x: Some(10),
                y: Some(10),
                justification: None,
            },
            Command::FieldData {
                data: "WhiteNormal".into(),
            },
            Command::FieldSeparator,
            Command::EndFormat,
        ];

        let out = transpile_commands(&cmds, &vars(&[]), &ZplExportOptions::default()).unwrap();
        assert_eq!(
            out,
            "^XA\n^LRY\n^FO10,10^FDWhiteOnLR^FS\n^XZ\n\
             ^XA\n^FO10,10^FR^FDWhiteNormal^FS\n^XZ"
        );
    }

    #[test]
    fn auto_ci28_injected_only_when_non_ascii_without_explicit_ci() {
        assert_eq!(
            export("^XA^FO10,10^FD{{msg}}^FS^XZ", &vars(&[("msg", "Niño")])),
            "^XA\n^CI28\n^FO10,10^FDNiño^FS\n^XZ"
        );
        assert_eq!(
            export(
                "^XA^CI27^FO10,10^FD{{msg}}^FS^XZ",
                &vars(&[("msg", "Niño")])
            ),
            "^XA\n^CI27\n^FO10,10^FDNiño^FS\n^XZ"
        );
    }

    #[test]
    fn round_trip_standard_commands_matches_after_reparse() {
        let zpl = "\
            ^XA\
            ^LH10,20\
            ^LL600\
            ^CI28\
            ^CF0,30,25\
            ^BY2,3,80\
            ^FX sample header\
            ^FO20,20^GB400,2,2^FS\
            ^FO20,40^A0N,36,36^FB380,2,4,C,10^FDHello {{name}}^FS\
            ^FO20,120^GC60,3,B^FS\
            ^FO100,120^GE80,50,2,B^FS\
            ^FO200,120^GD50,50,3,B,R^FS\
            ^FO20,200^BCN,60,Y,N,N,A^FD123456^FS\
            ^FO20,300^BQN,2,4,M,7^FDhttps://example.com^FS\
            ^FO200,300^B3N,N,50,Y,N^FDABC123^FS\
            ^FO20,420^B7N,4,2,3,5,N^FDPDF417^FS\
            ^FO200,420^BXN,4,200,16,16^FDDM123^FS\
            ^FO320,420^B0N,3,N,23,N,1,ID1^FDAZTEC^FS\
            ^XZ";

        let v = vars(&[("name", "World")]);
        let first = export(zpl, &v);
        let second = export(&first, &vars(&[]));
        assert_eq!(first, second);
    }

    #[test]
    fn round_trip_new_phase1_command_variants() {
        let zpl = "\
            ^XA\
            ^PW812\
            ^FWB,1\
            ^CI28,21,36\
            ^CF,30\
            ^PQ2,1,0,N,Y\
            ~DGR:LOGO.GRF,4,2,FF00FF00\
            ^FO10,20,1^GB100,,4^FS\
            ^FO10,40^A@N,30,30,E:FONT.TTF^FB200,3,-2,J,5^FV{{var}}^FS\
            ^FO10,80^SN001,1,Y^FS\
            ^FO10,120^XGR:LOGO.GRF,2,2^FS\
            ^FO10,200^BXN,4,200,16,16,1,_,2^FDDM^FS\
            ^XZ";

        let v = vars(&[("var", "A^B\nC")]);
        let first = export(zpl, &v);
        assert!(first.contains("^PW812"));
        assert!(first.contains("^FWB,1"));
        assert!(first.contains("^CI28,21,36"));
        assert!(first.contains("^CF,30"));
        assert!(first.contains("^PQ2,1,0,N,Y"));
        assert!(first.contains("~DGR:LOGO.GRF,4,2,FF00FF00"));
        assert!(first.contains("^GB100,,4"));
        assert!(first.contains("^A@N,30,30,E:FONT.TTF"));
        assert!(first.contains("^FB200,3,-2,J,5"));
        assert!(first.contains("^FH_^FVA_5EB_0AC"));
        assert!(first.contains("^SN001,1,Y"));
        assert!(first.contains("^XGR:LOGO.GRF,2,2"));
        assert!(first.contains("^BXN,4,200,16,16,1,_,2"));
        let second = export(&first, &vars(&[]));
        assert_eq!(first, second);
    }

    #[test]
    fn variable_resolver_builtin_impls_and_missing_policy() {
        let mut h_str = HashMap::new();
        h_str.insert("a", "1");
        assert_eq!(VariableResolver::get(&h_str, "a"), Some("1"));

        let mut b_owned = BTreeMap::new();
        b_owned.insert("a".to_owned(), "2".to_owned());
        assert_eq!(VariableResolver::get(&b_owned, "a"), Some("2"));

        let mut b_str = BTreeMap::new();
        b_str.insert("a", "3");
        assert_eq!(VariableResolver::get(&b_str, "a"), Some("3"));

        let arr = [("a", "4"), ("b", "5")];
        assert_eq!(VariableResolver::get(&arr, "b"), Some("5"));
        let slice: &[(&str, &str)] = &arr[..];
        assert_eq!(VariableResolver::get(slice, "a"), Some("4"));

        assert_eq!(VariableResolver::get(&(), "a"), None);

        let resolver = FnResolver(|k: &str| match k {
            "x" => Some("hi"),
            _ => None,
        });
        assert_eq!(VariableResolver::get(&resolver, "x"), Some("hi"));
        assert_eq!(VariableResolver::get(&resolver, "y"), None);

        let cmds = crate::ast::parse_zpl("^XA^FO10,10^FDHello {{name}}!^FS^XZ").unwrap();
        let keep = transpile_commands_with_policy(
            &cmds,
            &(),
            &ZplExportOptions::default(),
            MissingVariablePolicy::KeepLiteral,
        )
        .unwrap();
        assert_eq!(keep, "^XA\n^FO10,10^FDHello {{name}}!^FS\n^XZ");

        let empty = transpile_commands_with_policy(
            &cmds,
            &(),
            &ZplExportOptions::default(),
            MissingVariablePolicy::Empty,
        )
        .unwrap();
        assert_eq!(empty, "^XA\n^FO10,10^FDHello !^FS\n^XZ");

        let err = transpile_commands_with_policy(
            &cmds,
            &(),
            &ZplExportOptions::default(),
            MissingVariablePolicy::Error,
        );
        assert!(err.is_err());
    }

    #[test]
    fn if_predicate_supports_eq_neq_truthy_and_falsy() {
        let v = [("role", "admin"), ("blank", "   "), ("note", "ok")];

        assert!(IfPredicate::from_parts("role", "admin").matches(&v));
        assert!(!IfPredicate::from_parts("role", "guest").matches(&v));
        assert!(IfPredicate::from_parts("role==admin", "").matches(&v));
        assert!(IfPredicate::from_parts("role", "==admin").matches(&v));
        assert!(IfPredicate::from_parts("role!=guest", "").matches(&v));
        assert!(!IfPredicate::from_parts("role!=admin", "").matches(&v));
        assert!(IfPredicate::from_parts("role", "!=guest").matches(&v));
        assert!(IfPredicate::from_parts("note", "").matches(&v));
        assert!(!IfPredicate::from_parts("blank", "").matches(&v));
        assert!(!IfPredicate::from_parts("missing", "").matches(&v));
        assert!(IfPredicate::from_parts("!missing", "").matches(&v));
        assert!(IfPredicate::from_parts("!blank", "").matches(&v));
        assert!(!IfPredicate::from_parts("!note", "").matches(&v));
        assert!(!IfPredicate::from_parts("missing==", "").matches(&()));
        assert!(IfPredicate::from_parts("empty==", "").matches(&[("empty", "")]));

        let zpl = "^XA\
            ^FO10,10^IFCrole!=guest,^FDNotGuest^FS\
            ^FO10,40^IFC!missing,^FDNoMissing^FS\
            ^FO10,70^IFCblank,^FDHiddenBlank^FS\
            ^FO10,100^IFCnote,^FDShownNote^FS\
            ^XZ";
        let out = export(
            zpl,
            &vars(&[("role", "admin"), ("blank", "   "), ("note", "ok")]),
        );
        assert!(out.contains("NotGuest"));
        assert!(out.contains("NoMissing"));
        assert!(!out.contains("HiddenBlank"));
        assert!(out.contains("ShownNote"));
    }

    #[test]
    fn zpl_document_format_minify_shift_and_rescale() {
        let mut doc = ZplDocument::parse(
            "^XA^PW400^LL600^LH10,20^FX header^BY2,3,80^FO50,60^A0N,30,20^FB200,2,4,L,10^FDHi^FS^FO10,10^GB100,50,2^FS^XZ",
        )
        .unwrap();

        let pretty = doc.format_pretty();
        assert!(pretty.starts_with("^XA\n  ^PW400\n"));
        assert!(pretty.contains("^FX header\n"));
        assert!(pretty.ends_with("^XZ"));

        let mini = doc.minify();
        assert!(!mini.contains('\n'));
        assert!(!mini.contains("^FX"));
        assert!(mini.contains("^FDHi^FS"));

        doc.shift(-100, 15);
        let shifted = doc.minify();
        assert!(shifted.contains("^LH0,35"));
        assert!(shifted.contains("^FO0,75"));

        // Rescale 200 -> 300 DPI (1.5x).
        let mut doc2 = ZplDocument::parse(
            "^XA^PW400^LL600^LH10,20^BY2,3,80^FO50,60^A0N,30,20^FB200,2,4,L,10^FDHi^FS^FO10,10^GB100,50,2^FS^FO20,20^GC40,2^FS^FO30,30^GE60,40,2^FS^FO40,40^GD50,30,2^FS^FO50,50^BCN,60^FD1^FS^XZ",
        )
        .unwrap();
        doc2.rescale_dpi(200.0, 300.0);
        let scaled = doc2.to_zpl();
        assert!(scaled.contains("^PW600"));
        assert!(scaled.contains("^LL900"));
        assert!(scaled.contains("^LH15,30"));
        assert!(scaled.contains("^BY3,3,120"));
        assert!(scaled.contains("^FO75,90"));
        assert!(scaled.contains("^A0N,45,30"));
        assert!(scaled.contains("^FB300,2,6,L,15"));
        assert!(scaled.contains("^GB150,75,3"));
        assert!(scaled.contains("^GC60,3"));
        assert!(scaled.contains("^GE90,60,3"));
        assert!(scaled.contains("^GD75,45,3"));
        assert!(scaled.contains("^BCN,90"));
    }
}
