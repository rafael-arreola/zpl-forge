//! Pure variable collection and non-fatal diagnostic helpers for `ZplEngine`.

use std::collections::HashSet;

use crate::{
    ast::cmd,
    engine::common,
    template::{DiagnosticKind, DiagnosticSeverity, ZplDiagnostic},
};

/// Collects a deduplicated, insertion-ordered list of template variable names referenced
/// across `^FD`, `^FV`, `^GIC`, and `^IFC` commands.
pub(super) fn collect_variables(commands: &[cmd::Command]) -> Vec<String> {
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    let mut push = |name: &str| {
        let trimmed = name.trim();
        if !trimmed.is_empty() && seen.insert(trimmed.to_owned()) {
            out.push(trimmed.to_owned());
        }
    };

    for command in commands {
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

/// Inspects parsed commands and instructions and returns non-fatal diagnostics for unsupported
/// commands, custom `zpl-forge` extensions, and elements positioned outside label bounds.
pub(super) fn collect_diagnostics(
    commands: &[cmd::Command],
    instructions: &[common::ZplInstruction],
    page_dims: Option<(u32, u32)>,
) -> Vec<ZplDiagnostic> {
    let mut diags = Vec::new();

    for command in commands {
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

    if let Some((label_w, label_h)) = page_dims {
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

        for instruction in instructions {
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
