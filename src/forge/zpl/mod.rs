//! Official ZPL II transpilation / export layer.
//!
//! Lowers parsed `zpl-forge` AST commands (including template variables `{{var}}`
//! and custom extensions `^IFC`, `^GIC`, `^GLC`, `^GTC`) into standard, printer-ready
//! ZPL II text without losing hardware/format commands or barcode parameters.

mod document;
mod gfa_cache;
mod transpile;

#[cfg(test)]
pub(crate) use crate::template::IfPredicate;
pub use crate::template::{
    DiagnosticKind, DiagnosticSeverity, FnResolver, MissingVariablePolicy, VariableResolver,
    ZplDiagnostic,
};
pub use document::ZplDocument;
pub(crate) use transpile::{transpile_commands, transpile_commands_with_policy};

/// Binarization strategy used when converting custom color images (`^GIC`)
/// into official monochrome `^GFA` graphic fields.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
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
#[non_exhaustive]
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

pub(super) fn rgb_luma(r: u8, g: u8, b: u8) -> u32 {
    (299 * u32::from(r) + 587 * u32::from(g) + 114 * u32::from(b) + 500) / 1000
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ast::cmd::Command;
    use crate::ast::commons::YesNo;
    use crate::ast::parse_zpl;
    use std::collections::{BTreeMap, HashMap};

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
