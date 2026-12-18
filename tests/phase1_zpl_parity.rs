//! Phase 1 ZPL II parity, export, state-machine, graphics, and PNG↔PDF visual tests.

use std::collections::HashMap;
#[cfg(any(feature = "png", feature = "pdf"))]
use zpl_forge::tools;
use zpl_forge::{
    Barcode1DKind, FontManager, Resolution, Unit, ZplEngine, ZplError, ZplForgeBackend, ZplResult,
    to_official_zpl,
};

// ─── Recording Mock Backend ───────────────────────────────────────────────────

#[derive(Debug, Clone, PartialEq)]
enum DrawCall {
    NewPage,
    Text {
        x: u32,
        y: u32,
        font: char,
        height: Option<u32>,
        width: Option<u32>,
        orientation: char,
        text: String,
        reverse_print: bool,
        color: Option<String>,
    },
    GraphicBox {
        x: u32,
        y: u32,
        width: u32,
        height: u32,
        thickness: u32,
        color: char,
        rounding: u32,
        reverse_print: bool,
    },
    GraphicCircle {
        x: u32,
        y: u32,
        radius: u32,
        thickness: u32,
        color: char,
        reverse_print: bool,
    },
    GraphicEllipse {
        x: u32,
        y: u32,
        width: u32,
        height: u32,
        thickness: u32,
        color: char,
        reverse_print: bool,
    },
    GraphicField {
        x: u32,
        y: u32,
        width: u32,
        height: u32,
        data: Vec<u8>,
        reverse_print: bool,
    },
    AztecCode {
        x: u32,
        y: u32,
        orientation: char,
        magnification: u32,
        data: String,
        reverse_print: bool,
    },
    MicroPdf417 {
        x: u32,
        y: u32,
        orientation: char,
        height: u32,
        mode: u32,
        data: String,
        reverse_print: bool,
    },
    DataMatrix {
        x: u32,
        y: u32,
        orientation: char,
        module_size: u32,
        data: String,
        reverse_print: bool,
    },
    Code128 {
        x: u32,
        y: u32,
        orientation: char,
        height: u32,
        module_width: u32,
        data: String,
        reverse_print: bool,
    },
}

#[derive(Default)]
struct SharedRecorder(std::sync::Arc<std::sync::Mutex<Vec<DrawCall>>>);

impl ZplForgeBackend for SharedRecorder {
    fn setup_page(&mut self, _: f64, _: f64, _: f32) {}

    fn new_page(&mut self) -> ZplResult<()> {
        self.0.lock().unwrap().push(DrawCall::NewPage);
        Ok(())
    }

    fn setup_font_manager(&mut self, _: std::sync::Arc<FontManager>) {}

    fn draw_text(
        &mut self,
        x: u32,
        y: u32,
        font: char,
        height: Option<u32>,
        width: Option<u32>,
        orientation: char,
        text: &str,
        reverse_print: bool,
        color: Option<String>,
    ) -> ZplResult<()> {
        self.0.lock().unwrap().push(DrawCall::Text {
            x,
            y,
            font,
            height,
            width,
            orientation,
            text: text.to_owned(),
            reverse_print,
            color,
        });
        Ok(())
    }

    fn draw_graphic_box(
        &mut self,
        x: u32,
        y: u32,
        width: u32,
        height: u32,
        thickness: u32,
        color: char,
        _: Option<String>,
        rounding: u32,
        reverse_print: bool,
    ) -> ZplResult<()> {
        self.0.lock().unwrap().push(DrawCall::GraphicBox {
            x,
            y,
            width,
            height,
            thickness,
            color,
            rounding,
            reverse_print,
        });
        Ok(())
    }

    fn draw_graphic_circle(
        &mut self,
        x: u32,
        y: u32,
        radius: u32,
        thickness: u32,
        color: char,
        _: Option<String>,
        reverse_print: bool,
    ) -> ZplResult<()> {
        self.0.lock().unwrap().push(DrawCall::GraphicCircle {
            x,
            y,
            radius,
            thickness,
            color,
            reverse_print,
        });
        Ok(())
    }

    fn draw_graphic_ellipse(
        &mut self,
        x: u32,
        y: u32,
        width: u32,
        height: u32,
        thickness: u32,
        color: char,
        _: Option<String>,
        reverse_print: bool,
    ) -> ZplResult<()> {
        self.0.lock().unwrap().push(DrawCall::GraphicEllipse {
            x,
            y,
            width,
            height,
            thickness,
            color,
            reverse_print,
        });
        Ok(())
    }

    fn draw_graphic_field(
        &mut self,
        x: u32,
        y: u32,
        width: u32,
        height: u32,
        data: &[u8],
        reverse_print: bool,
    ) -> ZplResult<()> {
        self.0.lock().unwrap().push(DrawCall::GraphicField {
            x,
            y,
            width,
            height,
            data: data.to_vec(),
            reverse_print,
        });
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
        x: u32,
        y: u32,
        orientation: char,
        height: u32,
        module_width: u32,
        _: char,
        _: char,
        _: char,
        _: char,
        data: &str,
        reverse_print: bool,
    ) -> ZplResult<()> {
        self.0.lock().unwrap().push(DrawCall::Code128 {
            x,
            y,
            orientation,
            height,
            module_width,
            data: data.to_owned(),
            reverse_print,
        });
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
        _: Barcode1DKind,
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
        x: u32,
        y: u32,
        orientation: char,
        module_size: u32,
        data: &str,
        reverse_print: bool,
    ) -> ZplResult<()> {
        self.0.lock().unwrap().push(DrawCall::DataMatrix {
            x,
            y,
            orientation,
            module_size,
            data: data.to_owned(),
            reverse_print,
        });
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

    fn draw_micropdf417(
        &mut self,
        x: u32,
        y: u32,
        orientation: char,
        height: u32,
        mode: u32,
        data: &str,
        reverse_print: bool,
    ) -> ZplResult<()> {
        self.0.lock().unwrap().push(DrawCall::MicroPdf417 {
            x,
            y,
            orientation,
            height,
            mode,
            data: data.to_owned(),
            reverse_print,
        });
        Ok(())
    }

    fn draw_aztec_code(
        &mut self,
        x: u32,
        y: u32,
        orientation: char,
        magnification: u32,
        data: &str,
        reverse_print: bool,
    ) -> ZplResult<()> {
        self.0.lock().unwrap().push(DrawCall::AztecCode {
            x,
            y,
            orientation,
            magnification,
            data: data.to_owned(),
            reverse_print,
        });
        Ok(())
    }

    fn finalize(&mut self) -> ZplResult<Vec<u8>> {
        Ok(Vec::new())
    }
}

fn record_calls(zpl: &str, vars: &HashMap<String, String>) -> Vec<DrawCall> {
    let engine = ZplEngine::new(
        zpl,
        Unit::Inches(4.0),
        Unit::Inches(6.0),
        Resolution::Dpi203,
    )
    .expect("engine should build");
    let shared = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    engine
        .render(SharedRecorder(shared.clone()), vars)
        .expect("render should succeed");
    shared.lock().unwrap().clone()
}

fn empty_vars() -> HashMap<String, String> {
    HashMap::new()
}

// ─── 1. `zpl.rs` Export Parity ────────────────────────────────────────────────

#[test]
fn zpl_export_flushes_unclosed_fields_at_xz_xa_and_eof() {
    let vars = empty_vars();

    let xz = to_official_zpl("^XA^FO10,20^FDNoFS^XZ", &vars).unwrap();
    assert!(xz.contains("^FDNoFS^FS"), "unclosed field before ^XZ: {xz}");

    let xa = to_official_zpl("^XA^FO1,2^FDFirst^XA^FO3,4^FDSecond^FS^XZ", &vars).unwrap();
    assert!(
        xa.contains("^FDFirst^FS"),
        "unclosed field before ^XA: {xa}"
    );
    assert!(xa.contains("^FDSecond^FS"), "second label preserved: {xa}");

    let eof = to_official_zpl("^XA^FO5,6^FDTrailing", &vars).unwrap();
    assert!(
        eof.contains("^FDTrailing^FS"),
        "unclosed field at EOF: {eof}"
    );
}

#[test]
fn zpl_export_ifc_prunes_field_and_unsupported_commands() {
    let mut vars = HashMap::new();
    vars.insert("show".into(), "no".into());
    let zpl = "^XA^IFCshow,yes^FO10,10^ZZ123^FPN,5^FDHidden^FS^FO20,20^FDVisible^FS^XZ";
    let out = to_official_zpl(zpl, &vars).unwrap();
    assert!(!out.contains("^ZZ123"), "unsupported cmd leaked: {out}");
    assert!(!out.contains("^FPN,5"), "field cmd leaked: {out}");
    assert!(!out.contains("Hidden"), "hidden text leaked: {out}");
    assert!(out.contains("Visible"), "visible text missing: {out}");
}

#[test]
fn zpl_export_glc_gtc_scoping_and_lr_fr_white_lowering() {
    let mut vars = HashMap::new();
    vars.insert("cond".into(), "off".into());
    let zpl = concat!(
        "^XA",
        "^IFCcond,on^GTC#FFFFFF^GLC#FFFFFF^FO10,10^FDBlocked^FS",
        "^FO20,20^FDLabel1Normal^FS",
        "^GTC#FFFFFF^FO30,30^FDLabel1White^FS",
        "^XZ",
        "^XA",
        "^FO40,40^FDLabel2Reset^FS",
        "^LRY^GTC#FFFFFF^FO50,50^FDUnderLRY^FS",
        "^XZ",
    );
    let out = to_official_zpl(zpl, &vars).unwrap();
    assert!(!out.contains("Blocked"));

    let l1_normal = out.lines().find(|l| l.contains("Label1Normal")).unwrap();
    assert!(
        !l1_normal.contains("^FR"),
        "dropped ^IFC ^GTC must not leak: {l1_normal}"
    );
    let l1_white = out.lines().find(|l| l.contains("Label1White")).unwrap();
    assert!(
        l1_white.contains("^FR"),
        "white ^GTC should lower to ^FR without ^LRY: {l1_white}"
    );
    let l2_reset = out.lines().find(|l| l.contains("Label2Reset")).unwrap();
    assert!(
        !l2_reset.contains("^FR"),
        "^GTC state must reset across ^XZ/^XA: {l2_reset}"
    );
    let under_lry = out.lines().find(|l| l.contains("UnderLRY")).unwrap();
    assert!(
        !under_lry.contains("^FR"),
        "^LRY + white ^GTC must not emit ^FR: {under_lry}"
    );
}

#[test]
fn zpl_export_fh_ordering_and_newline_escaping() {
    let mut vars = HashMap::new();
    vars.insert("msg".into(), "A\r\nB_C".into());
    // ^FH placed AFTER ^FD must not suppress injecting ^FH_ before ^FD.
    let out = to_official_zpl("^XA^FO10,10^FD{{msg}}^FH_^FS^XZ", &vars).unwrap();
    let line = out.lines().find(|l| l.contains("A_0D_0A")).expect(&out);
    let fh_pos = line.find("^FH_").expect("must inject ^FH_ before ^FD");
    let fd_pos = line.find("^FD").expect("^FD present");
    assert!(fh_pos < fd_pos, "^FH_ must precede ^FD: {line}");
}

// ─── 2. Engine State Machine ──────────────────────────────────────────────────

#[test]
fn engine_label_home_reverse_orientation_and_metadata() {
    let zpl = "^XA^PW600^LL900^LH30,40^LRY^FWR^FO10,20^FDHi^FS^FO,^AZN,20,20^FDZ^FS^XZ";
    let engine = ZplEngine::new(
        zpl,
        Unit::Inches(4.0),
        Unit::Inches(6.0),
        Resolution::Dpi203,
    )
    .unwrap();
    assert_eq!(engine.print_width(), Some(600));
    assert_eq!(engine.label_length(), Some(900));

    let calls = record_calls(zpl, &empty_vars());
    assert_eq!(
        calls[0],
        DrawCall::Text {
            x: 40,
            y: 60,
            font: 'A',
            height: None,
            width: None,
            orientation: 'R',
            text: "Hi".into(),
            reverse_print: true,
            color: None,
        }
    );
    // Omitted ^FO, defaults to (0,0) + ^LH(30,40) = (30,40).
    assert!(matches!(
        &calls[1],
        DrawCall::Text {
            x: 30,
            y: 40,
            font: 'Z',
            orientation: 'N',
            reverse_print: true,
            ..
        }
    ));
}

#[test]
fn engine_cf_vs_field_font_scoping_and_stale_width_cleared() {
    let zpl = "^XA^CF0,40,30^FO0,0^FDDefault^FS^FO0,50^AB,25^FDOverride^FS^FO0,100^FDAgain^FS^XZ";
    let calls = record_calls(zpl, &empty_vars());
    assert_eq!(calls.len(), 3);
    assert!(matches!(
        &calls[0],
        DrawCall::Text { font: '0', height: Some(40), width: Some(30), text, .. } if text == "Default"
    ));
    // ^AB,25 specifies height only — stale width 30 from ^CF must be cleared.
    assert!(matches!(
        &calls[1],
        DrawCall::Text { font: 'B', height: Some(25), width: None, text, .. } if text == "Override"
    ));
    // Next field reverts to ^CF default font.
    assert!(matches!(
        &calls[2],
        DrawCall::Text { font: '0', height: Some(40), width: Some(30), text, .. } if text == "Again"
    ));
}

#[test]
fn engine_multi_label_isolation() {
    let zpl = "^XA^LH50,50^LRY^FWI^CF0,30,30^FO0,0^FDL1^FS^XZ^XA^FO0,0^FDL2^FS^XZ";
    let calls = record_calls(zpl, &empty_vars());
    assert_eq!(calls.len(), 3);
    assert!(matches!(
        &calls[0],
        DrawCall::Text { x: 50, y: 50, font: '0', orientation: 'I', reverse_print: true, text, .. } if text == "L1"
    ));
    assert_eq!(calls[1], DrawCall::NewPage);
    assert!(matches!(
        &calls[2],
        DrawCall::Text { x: 0, y: 0, font: 'A', orientation: 'N', reverse_print: false, text, .. } if text == "L2"
    ));
}

#[test]
fn engine_fr_idempotent_and_propagates_to_aztec_and_micropdf417() {
    let zpl = "^XA^FO10,10^FR^FR^FDText^FS^FO10,50^FR^FR^B0N,4,N,0,N,1,0^FDAz^FS^FO10,100^FR^BFN,4,2^FDMp^FS^XZ";
    let calls = record_calls(zpl, &empty_vars());
    assert!(matches!(
        &calls[0],
        DrawCall::Text {
            reverse_print: true,
            ..
        }
    ));
    assert!(matches!(
        &calls[1],
        DrawCall::AztecCode {
            reverse_print: true,
            ..
        }
    ));
    assert!(matches!(
        &calls[2],
        DrawCall::MicroPdf417 {
            reverse_print: true,
            ..
        }
    ));
}

#[test]
fn engine_mid_field_fx_comment_does_not_reset_field() {
    let zpl = "^XA^FO42,84^A0N,30,30^FX inline note^FS^FR^FDKept^FS^XZ";
    let calls = record_calls(zpl, &empty_vars());
    assert_eq!(calls.len(), 1);
    assert!(matches!(
        &calls[0],
        DrawCall::Text { x: 42, y: 84, font: '0', height: Some(30), reverse_print: true, text, .. } if text == "Kept"
    ));
}

#[test]
fn engine_ft_baseline_differs_from_fo_top_left() {
    let zpl = "^XA^FO100,100^A0N,40,40^FDHi^FS^FT100,100^A0N,40,40^FDHi^FS^XZ";
    let calls = record_calls(zpl, &empty_vars());
    let DrawCall::Text { y: fo_y, .. } = calls[0] else {
        panic!("expected text call")
    };
    let DrawCall::Text { y: ft_y, .. } = calls[1] else {
        panic!("expected text call")
    };
    assert_eq!(fo_y, 100);
    assert!(
        ft_y < fo_y,
        "^FT baseline should shift text upward vs ^FO top-left (ft_y={ft_y}, fo_y={fo_y})"
    );
}

// ─── 3. `^FB` Field Block ─────────────────────────────────────────────────────

#[test]
fn field_block_negative_spacing_indent_justification_and_escapes() {
    // Negative line spacing
    let neg = "^XA^FO0,100^A0N,40,40^FB400,4,-10,L,0^FDLine1\\&Line2^FS^XZ";
    let calls = record_calls(neg, &empty_vars());
    assert_eq!(calls.len(), 2);
    let (
        DrawCall::Text {
            y: y1, text: t1, ..
        },
        DrawCall::Text {
            y: y2, text: t2, ..
        },
    ) = (&calls[0], &calls[1])
    else {
        panic!("expected 2 text calls");
    };
    assert_eq!(t1, "Line1");
    assert_eq!(t2, "Line2");
    assert!(
        *y2 - *y1 < 40,
        "negative line spacing should tighten step: {}",
        y2 - y1
    );

    // Escapes: \&, \_, \\
    let esc = "^XA^FO0,0^A0N,20,20^FB500,3,0,L,0^FDA\\_B\\\\C\\&D^FS^XZ";
    let esc_calls = record_calls(esc, &empty_vars());
    assert_eq!(esc_calls.len(), 2);
    assert!(matches!(&esc_calls[0], DrawCall::Text { text, .. } if text == "A B\\C"));
    assert!(matches!(&esc_calls[1], DrawCall::Text { text, .. } if text == "D"));

    // Continuation indent wrapping
    let ind = "^XA^FO0,0^A0N,20,20^FB220,5,0,L,60^FDalpha beta gamma delta epsilon^FS^XZ";
    let ind_calls = record_calls(ind, &empty_vars());
    assert!(
        ind_calls.len() >= 2,
        "expected wrapped lines: {ind_calls:?}"
    );
    let DrawCall::Text { x: x0, .. } = ind_calls[0] else {
        panic!("expected text")
    };
    let DrawCall::Text { x: x1, .. } = ind_calls[1] else {
        panic!("expected text")
    };
    assert_eq!(x0, 0);
    assert_eq!(x1, 60, "continuation lines must be indented");

    // Full justification 'J' pushes non-final line to fill block width (multiple word calls or spaced)
    let just =
        "^XA^FO0,0^A0N,20,20^FB300,4,0,J,0^FDone two three four five six seven eight nine^FS^XZ";
    let just_calls = record_calls(just, &empty_vars());
    assert!(
        just_calls.len() >= 2,
        "expected justified output to produce lines: {just_calls:?}"
    );
}

// ─── 4. Graphics (`^GF` `:Z64:`, `:B64:`, `^GFB`, `~DG`/`^DG` + `^XG`) ────────

#[cfg(any(feature = "png", feature = "pdf"))]
fn crc16_xmodem(data: &[u8]) -> u16 {
    let mut crc: u16 = 0;
    for &byte in data {
        crc ^= u16::from(byte) << 8;
        for _ in 0..8 {
            if crc & 0x8000 != 0 {
                crc = (crc << 1) ^ 0x1021;
            } else {
                crc <<= 1;
            }
        }
    }
    crc
}

#[cfg(feature = "pdf")]
#[test]
fn graphic_field_z64_decodes_valid_zlib_base64() {
    use base64::{Engine as _, engine::general_purpose};
    use flate2::{Compression, write::ZlibEncoder};
    use std::io::Write;

    let raw = [0xAAu8, 0x55, 0xFF, 0x00];
    let mut enc = ZlibEncoder::new(Vec::new(), Compression::default());
    enc.write_all(&raw).unwrap();
    let compressed = enc.finish().unwrap();
    let b64 = general_purpose::STANDARD.encode(&compressed);
    let crc = crc16_xmodem(b64.as_bytes());
    let payload = format!(":Z64:{b64}:{crc:04X}");

    let decoded = tools::decode_graphic(Some('A'), &payload, 2).unwrap();
    assert_eq!(decoded, raw);

    let zpl = format!("^XA^FO10,20^GFA,4,4,2,{payload}^FS^XZ");
    let calls = record_calls(&zpl, &empty_vars());
    assert_eq!(
        calls[0],
        DrawCall::GraphicField {
            x: 10,
            y: 20,
            width: 16,
            height: 2,
            data: raw.to_vec(),
            reverse_print: false,
        }
    );
}

#[cfg(any(feature = "png", feature = "pdf"))]
#[test]
fn graphic_field_b64_and_binary_gfb() {
    use base64::{Engine as _, engine::general_purpose};

    let raw = [0xF0u8, 0x0F, 0xC3, 0x3C];
    let b64 = general_purpose::STANDARD.encode(raw);
    let crc = crc16_xmodem(b64.as_bytes());
    let payload = format!(":B64:{b64}:{crc:04X}");
    assert_eq!(tools::decode_graphic(Some('A'), &payload, 2).unwrap(), raw);

    // ^GFB raw binary payload
    let bin_str = std::str::from_utf8(&[0x41, 0x42]).unwrap();
    let zpl = format!("^XA^FO0,0^GFB,2,2,1,{bin_str}^FS^XZ");
    let calls = record_calls(&zpl, &empty_vars());
    assert_eq!(
        calls[0],
        DrawCall::GraphicField {
            x: 0,
            y: 0,
            width: 8,
            height: 2,
            data: vec![0x41, 0x42],
            reverse_print: false,
        }
    );
}

#[test]
fn download_and_recall_graphic_with_magnification() {
    // 1 byte per row, 2 rows -> 8x2 bitmap, recalled at 2x3 magnification -> 16x6
    let zpl = "~DGR:BOX.GRF,2,1,FF00^XA^FO10,20^XGR:BOX.GRF,2,3^FS^XZ";
    let calls = record_calls(zpl, &empty_vars());
    assert_eq!(calls.len(), 1);
    let DrawCall::GraphicField {
        x,
        y,
        width,
        height,
        data,
        reverse_print,
    } = &calls[0]
    else {
        panic!("expected GraphicField, got {:?}", calls[0]);
    };
    assert_eq!(
        (*x, *y, *width, *height, *reverse_print),
        (10, 20, 16, 6, false)
    );
    // Rows 0..3 are all 1s (0xFF, 0xFF), rows 3..6 are all 0s (0x00, 0x00)
    assert_eq!(data.len(), 12);
    assert!(data[..6].iter().all(|&b| b == 0xFF));
    assert!(data[6..].iter().all(|&b| b == 0x00));
}

// ─── 5. PNG & PDF Visual Parity ───────────────────────────────────────────────

#[cfg(feature = "png")]
fn decode_png_rgb(bytes: &[u8]) -> image::RgbImage {
    image::load_from_memory_with_format(bytes, image::ImageFormat::Png)
        .expect("valid PNG")
        .to_rgb8()
}

#[cfg(feature = "png")]
#[test]
fn png_hollow_shapes_preserve_underlying_black_ink() {
    let zpl = concat!(
        "^XA",
        // Solid black background 120x120
        "^FO10,10^GB120,120,120,B^FS",
        // Hollow box, circle, and ellipse drawn over the black background
        "^FO20,20^GB40,40,3,B^FS",
        "^FO70,20^GC40,3,B^FS",
        "^FO20,70^GE50,36,3,B^FS",
        "^XZ",
    );
    let engine = ZplEngine::new(
        zpl,
        Unit::Inches(1.0),
        Unit::Inches(1.0),
        Resolution::Dpi203,
    )
    .unwrap();
    let img = decode_png_rgb(&engine.to_png().unwrap());
    // Interiors must remain black (0,0,0), not erased to white.
    assert_eq!(img.get_pixel(40, 40).0, [0, 0, 0], "hollow ^GB erased ink");
    assert_eq!(img.get_pixel(90, 40).0, [0, 0, 0], "hollow ^GC erased ink");
    assert_eq!(img.get_pixel(45, 88).0, [0, 0, 0], "hollow ^GE erased ink");
}

#[cfg(feature = "png")]
#[test]
fn png_gb_rounding_line_clamping_and_white_border() {
    let zpl = concat!(
        "^XA",
        // Vertical line with width=0 clamped to thickness=5
        "^FO10,10^GB0,100,5,B^FS",
        // Rounded box (rounding=8 => full pill/circle corners)
        "^FO40,10^GB60,60,4,B,8^FS",
        // Solid black backdrop + white border box -> interior stays black
        "^FO120,10^GB60,60,60,B^FS",
        "^FO130,20^GB40,40,4,W^FS",
        "^XZ",
    );
    let engine = ZplEngine::new(
        zpl,
        Unit::Inches(1.5),
        Unit::Inches(1.0),
        Resolution::Dpi203,
    )
    .unwrap();
    let img = decode_png_rgb(&engine.to_png().unwrap());

    // Clamped vertical line is drawn at x=12, y=50
    assert_eq!(img.get_pixel(12, 50).0, [0, 0, 0], "^GB0,100,5 must draw");
    // Rounded box outer corner (40,10) stays white
    assert_eq!(img.get_pixel(40, 10).0, [255, 255, 255], "rounded corner");
    // White border draws white on edge, keeps black interior
    assert_eq!(
        img.get_pixel(131, 40).0,
        [255, 255, 255],
        "white border edge"
    );
    assert_eq!(
        img.get_pixel(150, 40).0,
        [0, 0, 0],
        "white border interior stays black"
    );
}

#[cfg(feature = "png")]
#[test]
fn png_fr_inverts_over_non_rect_circle() {
    let zpl = "^XA^FO10,10^GC100,100,B^FS^FO40,40^GB40,40,40,B^FR^FS^XZ";
    let engine = ZplEngine::new(
        zpl,
        Unit::Inches(1.0),
        Unit::Inches(1.0),
        Resolution::Dpi203,
    )
    .unwrap();
    let img = decode_png_rgb(&engine.to_png().unwrap());
    // Inside both circle and ^FR box -> inverted to white
    assert_eq!(img.get_pixel(60, 60).0, [255, 255, 255]);
    // Inside circle outside ^FR box -> remains black
    assert_eq!(img.get_pixel(25, 60).0, [0, 0, 0]);
}

#[cfg(feature = "png")]
#[test]
fn png_backend_rejects_multipage_render_pages() {
    let zpl = "^XA^FO10,10^FDPage^FS^XZ";
    let engine = ZplEngine::new(
        zpl,
        Unit::Inches(1.0),
        Unit::Inches(1.0),
        Resolution::Dpi203,
    )
    .unwrap();
    let pages = vec![empty_vars(), empty_vars()];
    let err = engine
        .render_pages(zpl_forge::forge::png::PngBackend::new(), &pages)
        .unwrap_err();
    assert!(
        matches!(err, ZplError::BackendError(_)),
        "unexpected err: {err}"
    );
}

#[cfg(feature = "pdf")]
#[test]
fn pdf_hollow_evenodd_and_fr_difference_blend() {
    let zpl = concat!(
        "^XA",
        "^FO10,10^GC100,100,B^FS",
        "^FO20,20^GB40,40,4,B,4^FS",
        "^FO70,20^GC30,4,B^FS",
        "^FO20,70^GE40,30,4,B^FS",
        "^FO40,40^GB30,30,30,B^FR^FS",
        "^XZ",
    );
    let engine = ZplEngine::new(
        zpl,
        Unit::Inches(1.0),
        Unit::Inches(1.0),
        Resolution::Dpi203,
    )
    .unwrap();
    let pdf_bytes = engine.to_pdf().unwrap();
    let doc = lopdf::Document::load_mem(&pdf_bytes).expect("valid PDF");
    let raw = String::from_utf8_lossy(&pdf_bytes);

    assert!(raw.contains("/GS_Diff"), "missing /GS_Diff ExtGState");
    assert!(
        raw.contains("/BM /Difference") || raw.contains("/BM/Difference"),
        "missing /BM /Difference"
    );
    assert!(raw.contains("/Group"), "missing transparency /Group");

    // Verify dictionary objects directly as well.
    let page_id = *doc.get_pages().values().next().unwrap();
    let page_dict = doc.get_dictionary(page_id).unwrap();
    let group_dict = page_dict.get(b"Group").unwrap().as_dict().unwrap();
    assert_eq!(
        group_dict.get(b"S").unwrap().as_name().unwrap(),
        b"Transparency"
    );
    assert_eq!(
        group_dict.get(b"CS").unwrap().as_name().unwrap(),
        b"DeviceRGB"
    );

    let res_id = page_dict.get(b"Resources").unwrap().as_reference().unwrap();
    let res_dict = doc.get_dictionary(res_id).unwrap();
    let ext_gs = res_dict.get(b"ExtGState").unwrap().as_dict().unwrap();
    let gs_diff_id = ext_gs.get(b"GS_Diff").unwrap().as_reference().unwrap();
    let gs_diff = doc.get_dictionary(gs_diff_id).unwrap();
    assert_eq!(
        gs_diff.get(b"BM").unwrap().as_name().unwrap(),
        b"Difference"
    );

    // Verify the page stream uses even-odd fill `f*` and activates /GS_Diff.
    let content_bytes = doc.get_page_content(page_id);
    let content = String::from_utf8_lossy(&content_bytes);
    assert!(
        content.contains("\nf*\n") || content.contains(" f*"),
        "missing f* operator: {content}"
    );
    assert!(
        content.contains("/GS_Diff gs"),
        "missing /GS_Diff gs operator"
    );
}

// ─── 6. Parser Hardening ──────────────────────────────────────────────────────

#[test]
fn parser_accepts_phase1_zpl2_syntax() {
    let cases = [
        // Case-insensitive tags + text outside ^XA..^XZ
        "banner text\n^xa^fo10,20^fdHello^fs^xz\ntrailer text",
        // ~ control command (unknown ~SD tolerated)
        "~SD20^XA^FO10,10^FDOK^FS^XZ",
        // ^FO 3rd z param
        "^XA^FO10,20,1^FDOK^FS^XZ",
        // ^GB omitted height
        "^XA^FO10,10^GB100,,4^FS^XZ",
        // ^CF omitted font char
        "^XA^CF,30^FO10,10^FDOK^FS^XZ",
        // ^CI with remap pairs
        "^XA^CI0,21,36^FO10,10^FDOK^FS^XZ",
        // ^BX with all 8 params (use `_` since `~` is the default control prefix)
        "^XA^FO10,10^BXN,5,200,16,16,1,_,1^FD1234^FS^XZ",
        // ^A@ font by name
        "^XA^FO10,10^A@N,30,30,E:FONT.TTF^FDOK^FS^XZ",
        // ^FV field variable data
        "^XA^FO10,10^FVVarData^FS^XZ",
        // ^PQ print quantity
        "^XA^PQ2,0,1,Y,N^FO10,10^FDOK^FS^XZ",
        // ^SN serialization
        "^XA^FO10,10^SN001,1,Y^FS^XZ",
    ];
    for zpl in cases {
        let engine = ZplEngine::new(
            zpl,
            Unit::Inches(4.0),
            Unit::Inches(6.0),
            Resolution::Dpi203,
        );
        assert!(
            engine.is_ok(),
            "failed to parse valid ZPL `{zpl}`: {engine:?}"
        );
    }
}

#[test]
fn parser_error_reports_offset_column_and_snippet() {
    let zpl = "^XA\n^FO10,abc^FDHi^FS^XZ";
    let err = ZplEngine::new(
        zpl,
        Unit::Inches(4.0),
        Unit::Inches(6.0),
        Resolution::Dpi203,
    )
    .unwrap_err();
    match err {
        ZplError::ParseError {
            line,
            column,
            offset,
            snippet,
            ..
        } => {
            assert_eq!(line, 2, "expected error on line 2");
            assert!(column > 1, "expected column > 1, got {column}");
            assert!(offset >= 4, "expected offset >= 4, got {offset}");
            assert!(!snippet.is_empty(), "expected non-empty snippet");
        }
        other => panic!("expected ParseError, got {other:?}"),
    }
}
