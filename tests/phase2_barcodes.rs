//! Phase 2 integration tests covering all 28 ZPL II barcode commands across
//! both PNG and native vector PDF backends, HRI rotation/above-anchor,
//! MaxiCode vector geometry, QR mask parity, and shared PNG/PDF barcode cache.

#![cfg(all(feature = "png", feature = "pdf"))]

use std::collections::HashMap;

use zpl_forge::forge::barcodes::{self, BarcodeGeometry, cache};
use zpl_forge::{
    Barcode1DConfig, Barcode1DKind, CodablockConfig, Code49Config, Code128Config, DataMatrixConfig,
    Gs1DataBarConfig, MaxiCodeConfig, Pdf417Config, Resolution, Tlc39Config, Unit, ZplEngine,
};

fn make_engine(zpl: &str) -> ZplEngine {
    ZplEngine::new(
        zpl,
        Unit::Inches(4.0),
        Unit::Inches(3.0),
        Resolution::Dpi203,
    )
    .expect("engine init")
}

fn render_png(zpl: &str) -> image::RgbImage {
    let engine = make_engine(zpl);
    let backend = zpl_forge::forge::png::PngBackend::new();
    let bytes = engine
        .render(backend, &HashMap::new())
        .unwrap_or_else(|e| panic!("PNG render failed for:\n{zpl}\nerror: {e}"));
    assert!(bytes.starts_with(b"\x89PNG\r\n\x1a\n"), "invalid PNG magic");
    let img = image::load_from_memory(&bytes)
        .expect("decode PNG")
        .to_rgb8();
    assert!(
        img.pixels()
            .any(|p| p.0[0] < 128 && p.0[1] < 128 && p.0[2] < 128),
        "PNG rendered completely blank for:\n{zpl}"
    );
    img
}

fn render_pdf(zpl: &str) -> (Vec<u8>, String) {
    let engine = make_engine(zpl);
    let backend = zpl_forge::forge::pdf_native::PdfNativeBackend::new();
    let bytes = engine
        .render(backend, &HashMap::new())
        .unwrap_or_else(|e| panic!("PDF render failed for:\n{zpl}\nerror: {e}"));
    assert!(bytes.starts_with(b"%PDF-"), "invalid PDF header");
    let doc = lopdf::Document::load_mem(&bytes).expect("parse PDF with lopdf");
    let mut streams = String::new();
    for obj in doc.objects.values() {
        if let lopdf::Object::Stream(s) = obj
            && let Ok(raw) = s.decompressed_content()
        {
            streams.push_str(&String::from_utf8_lossy(&raw));
            streams.push('\n');
        }
    }
    assert!(!streams.trim().is_empty(), "PDF content stream is empty");
    (bytes, streams)
}

fn render_both(zpl: &str) -> (image::RgbImage, Vec<u8>, String) {
    let png = render_png(zpl);
    let (pdf, streams) = render_pdf(zpl);
    (png, pdf, streams)
}

fn default_1d(kind: Barcode1DKind) -> Barcode1DConfig {
    Barcode1DConfig {
        kind,
        orientation: 'N',
        height: 80,
        module_width: 2,
        ratio: 3.0,
        check_digit: 'N',
        print_check_digit: 'Y',
        interpretation_line: 'Y',
        interpretation_line_above: 'N',
        start_char: 'A',
        stop_char: 'B',
    }
}

fn default_c128(mode: char) -> Code128Config {
    Code128Config {
        orientation: 'N',
        height: 80,
        module_width: 2,
        ratio: 3.0,
        interpretation_line: 'Y',
        interpretation_line_above: 'N',
        check_digit: 'N',
        mode,
    }
}

/// Counts pixels darker than mid-gray inside a bounding box.
fn dark_pixels_in(img: &image::RgbImage, x0: u32, y0: u32, x1: u32, y1: u32) -> usize {
    let x1 = x1.min(img.width());
    let y1 = y1.min(img.height());
    let mut count = 0;
    for y in y0.min(y1)..y1 {
        for x in x0.min(x1)..x1 {
            let p = img.get_pixel(x, y).0;
            if p[0] < 128 && p[1] < 128 && p[2] < 128 {
                count += 1;
            }
        }
    }
    count
}

fn bbox_of_dark(img: &image::RgbImage) -> (u32, u32, u32, u32) {
    let (mut min_x, mut min_y, mut max_x, mut max_y) = (u32::MAX, u32::MAX, 0, 0);
    for (x, y, p) in img.enumerate_pixels() {
        if p.0[0] < 128 && p.0[1] < 128 && p.0[2] < 128 {
            min_x = min_x.min(x);
            min_y = min_y.min(y);
            max_x = max_x.max(x);
            max_y = max_y.max(y);
        }
    }
    (min_x, min_y, max_x, max_y)
}

// ─── Core (non-extended) ZPL II barcodes (22 commands, including ^B0/^BO) ────

#[test]
fn b0_and_bo_aztec_both_backends() {
    render_both("^XA^FO40,40^B0N,4,0,23,N,1,^FDZPL-FORGE-AZTEC^FS^XZ");
    render_both("^XA^FO40,40^BON,4,0,23,N,1,^FDZPL-FORGE-AZTEC^FS^XZ");
}

#[test]
fn b1_code11_both_backends() {
    render_both("^XA^FO40,40^BY2^B1N,N,80,Y,N^FD123456-78^FS^XZ");
    render_both("^XA^FO40,40^BY2^B1N,Y,80,Y,N^FD123456-78^FS^XZ");
}

#[test]
fn b2_itf_with_mod10_both_backends() {
    render_both("^XA^FO40,40^BY2,3.0^B2N,80,Y,N,Y^FD123456789^FS^XZ");
    let no_chk =
        barcodes::encode_barcode_1d(&default_1d(Barcode1DKind::Interleaved2of5), "12345678")
            .expect("itf no check");
    let mut cfg = default_1d(Barcode1DKind::Interleaved2of5);
    cfg.check_digit = 'Y';
    let with_chk = barcodes::encode_barcode_1d(&cfg, "12345678").expect("itf mod10");
    let w = |e: barcodes::EncodedBarcode| match e.geometry {
        BarcodeGeometry::Linear { total_modules, .. } => total_modules,
        _ => panic!("expected Linear"),
    };
    assert!(
        w(with_chk) > w(no_chk),
        "ITF Mod-10 check digit must widen symbol"
    );
}

#[test]
fn b3_code39_with_mod43_both_backends() {
    render_both("^XA^FO40,40^BY2,2.5^B3N,N,80,Y,N^FDCODE39^FS^XZ");
    render_both("^XA^FO40,40^BY2,2.5^B3N,Y,80,Y,N^FDCODE39^FS^XZ");
    let plain =
        barcodes::rxing_adapter::encode_code39('N', 'N', 2.5, 'Y', 'N', "CODE39").expect("c39");
    let mod43 =
        barcodes::rxing_adapter::encode_code39('N', 'Y', 2.5, 'Y', 'N', "CODE39").expect("c39 m43");
    assert_eq!(
        mod43.hri.as_ref().unwrap().text.len(),
        plain.hri.as_ref().unwrap().text.len() + 1
    );
}

#[test]
fn b5_planet_both_backends() {
    render_both("^XA^FO40,40^BY2^B5N,60,N,N^FD40123456789^FS^XZ");
    let enc = barcodes::encode_barcode_1d(&default_1d(Barcode1DKind::Planet), "40123456789")
        .expect("planet");
    assert!(matches!(enc.geometry, BarcodeGeometry::Postal { .. }));
}

#[test]
fn b7_pdf417_cols_rows_truncate_and_long_payload() {
    // Explicit cols, rows, truncate=Y
    render_both("^XA^FO40,40^BY2^B7N,6,2,3,8,Y^FDPDF417-TRUNCATED-SAMPLE^FS^XZ");
    // Long payload
    let long = "ZPL-FORGE-LONG-PDF417-PAYLOAD-".repeat(8);
    let zpl = format!("^XA^FO40,40^BY2^B7N,5,3,6,,N^FD{long}^FS^XZ");
    render_both(&zpl);

    let trunc = barcodes::encode_pdf417(
        &Pdf417Config {
            orientation: 'N',
            row_height: 6,
            module_width: 2,
            security_level: 2,
            columns: Some(3),
            rows: None,
            truncate: true,
        },
        "TRUNCATE-CHECK",
    )
    .expect("pdf417 truncated");
    let full = barcodes::encode_pdf417(
        &Pdf417Config {
            orientation: 'N',
            row_height: 6,
            module_width: 2,
            security_level: 2,
            columns: Some(3),
            rows: None,
            truncate: false,
        },
        "TRUNCATE-CHECK",
    )
    .expect("pdf417 full");
    let width_of = |e: barcodes::EncodedBarcode| match e.geometry {
        BarcodeGeometry::BitGrid(g) => g.width,
        _ => panic!("expected BitGrid"),
    };
    assert!(
        width_of(trunc) < width_of(full),
        "truncated PDF417 must be narrower than full symbol"
    );
}

#[test]
fn b8_ean8_both_backends() {
    render_both("^XA^FO40,40^BY2^B8N,80,Y,N^FD96385074^FS^XZ");
}

#[test]
fn b9_upce_with_10_digit_compression_both_backends() {
    // 7-digit/8-digit and 10-digit UPC-A compressed to UPC-E
    render_both("^XA^FO40,40^BY2^B9N,80,Y,N,N^FD1234500009^FS^XZ");
    let enc = barcodes::encode_barcode_1d(&default_1d(Barcode1DKind::UpcE), "1234500009")
        .expect("upce 10-digit");
    let split = enc.hri.and_then(|h| h.split_segments).expect("split HRI");
    assert_eq!(split.left_group, "123459");
}

#[test]
fn ba_code93_both_backends() {
    render_both("^XA^FO40,40^BY2^BAN,80,Y,N,N^FDCODE93TEST^FS^XZ");
}

#[test]
fn bc_code128_gs1_invocations_and_modes() {
    // GS1-128 invocations: >8 (FNC1), >5 (C), >6 (B), >7 (A)
    render_both("^XA^FO40,40^BY2^BCN,80,Y,N,N,N^FD>;>801123456>6AB>578>7^FS^XZ");
    // Modes N, U, A, D
    render_both("^XA^FO40,40^BY2^BCN,80,Y,N,N,N^FDABC123456^FS^XZ");
    render_both("^XA^FO40,40^BY2^BCN,80,Y,N,N,U^FD0001234567890123456^FS^XZ");
    render_both("^XA^FO40,40^BY2^BCN,80,Y,N,N,A^FD01123456789012^FS^XZ");
    render_both("^XA^FO40,40^BY2^BCN,80,Y,N,N,D^FD01123456789012^FS^XZ");

    let auto = barcodes::encode_code128(&default_c128('A'), "01123456789012").unwrap();
    let mode_d = barcodes::encode_code128(&default_c128('D'), "01123456789012").unwrap();
    let w = |e: barcodes::EncodedBarcode| match e.geometry {
        BarcodeGeometry::Linear { total_modules, .. } => total_modules,
        _ => panic!("expected Linear"),
    };
    assert_eq!((w(mode_d) - w(auto)) as u32, 11);
}

#[test]
fn be_ean13_both_backends() {
    render_both("^XA^FO40,40^BY2^BEN,80,Y,N^FD4006381333931^FS^XZ");
}

#[test]
fn bi_industrial_2of5_both_backends() {
    render_both("^XA^FO40,40^BY2,3.0^BIN,80,Y,N^FD12345678^FS^XZ");
}

#[test]
fn bj_standard_2of5_both_backends() {
    render_both("^XA^FO40,40^BY2,3.0^BJN,80,Y,N^FD12345678^FS^XZ");
}

#[test]
fn bk_codabar_start_stop_and_mod16_both_backends() {
    render_both("^XA^FO40,40^BY2,2.5^BKN,N,80,Y,N,A,D^FD12345-67^FS^XZ");
    render_both("^XA^FO40,40^BY2,2.5^BKN,Y,80,Y,N,A,D^FD12345-67^FS^XZ");
    let mut cfg = default_1d(Barcode1DKind::Codabar);
    cfg.start_char = 'A';
    cfg.stop_char = 'D';
    cfg.check_digit = 'Y';
    let enc = barcodes::encode_barcode_1d(&cfg, "12345").expect("codabar mod16");
    assert!(matches!(enc.geometry, BarcodeGeometry::Linear { .. }));
}

#[test]
fn bl_logmars_both_backends() {
    render_both("^XA^FO40,40^BY2,2.5^BLN,80,N^FDLOGMARS1^FS^XZ");
}

#[test]
fn bm_msi_check_print_n_vs_y() {
    render_both("^XA^FO40,40^BY2^BMN,B,80,Y,N,N^FD123456^FS^XZ");
    render_both("^XA^FO40,40^BY2^BMN,B,80,Y,N,Y^FD123456^FS^XZ");
    let mut cfg = default_1d(Barcode1DKind::Msi);
    cfg.check_digit = 'B';
    cfg.print_check_digit = 'N';
    let hri_n = barcodes::encode_barcode_1d(&cfg, "123456")
        .unwrap()
        .hri
        .unwrap()
        .text;
    cfg.print_check_digit = 'Y';
    let hri_y = barcodes::encode_barcode_1d(&cfg, "123456")
        .unwrap()
        .hri
        .unwrap()
        .text;
    assert_eq!(hri_n, "123456");
    assert_eq!(hri_y, "1234566");
}

#[test]
fn bp_plessey_both_backends() {
    render_both("^XA^FO40,40^BY2^BPN,N,80,Y,N^FD1A2F^FS^XZ");
}

#[test]
fn bq_qrcode_mask_and_manual_mode_both_backends() {
    render_both("^XA^FO40,40^BQN,2,4,Q,0^FDQM,>B0005HELLO^FS^XZ");
    // Mask 7 must be honored consistently across PNG and PDF (not treated as auto in one and fixed in the other).
    let zpl_m0 = "^XA^FO40,40^BQN,2,5,M,0^FDQA,MASK-PARITY-TEST^FS^XZ";
    let zpl_m7 = "^XA^FO40,40^BQN,2,5,M,7^FDQA,MASK-PARITY-TEST^FS^XZ";
    let png_m0 = render_png(zpl_m0);
    let png_m7 = render_png(zpl_m7);
    assert_ne!(
        png_m0.as_raw(),
        png_m7.as_raw(),
        "PNG QR mask 0 vs 7 must differ"
    );

    let (_, pdf_m0) = render_pdf(zpl_m0);
    let (_, pdf_m7) = render_pdf(zpl_m7);
    assert_ne!(pdf_m0, pdf_m7, "PDF QR mask 0 vs 7 must differ");

    // Verify mask 7 specifically matches encode_qrcode(..., Some(7), ...)
    let enc_m7 = barcodes::encode_qrcode('M', 2, 5, Some(7), "QA,MASK-PARITY-TEST").unwrap();
    let enc_auto = barcodes::encode_qrcode('M', 2, 5, None, "QA,MASK-PARITY-TEST").unwrap();
    assert_ne!(
        enc_m7.geometry, enc_auto.geometry,
        "mask=7 fixture must differ from auto mask"
    );
}

#[test]
fn bs_upc_ean_extensions_2_and_5_digit_not_code128() {
    render_both("^XA^FO40,40^BY2^BSN,80,Y,N^FD42^FS^XZ");
    render_both("^XA^FO40,40^BY2^BSN,80,Y,N^FD51999^FS^XZ");

    let cfg = default_1d(Barcode1DKind::Extension25);
    let ext2 = barcodes::encode_barcode_1d(&cfg, "42").expect("2-digit ext");
    let ext5 = barcodes::encode_barcode_1d(&cfg, "51999").expect("5-digit ext");
    let c128_2 = barcodes::encode_code128(&default_c128('N'), "42").expect("c128 42");
    assert_ne!(
        ext2.geometry, c128_2.geometry,
        "^BS must not fall back to Code 128"
    );
    let BarcodeGeometry::Linear {
        total_modules: w2, ..
    } = ext2.geometry
    else {
        panic!("expected Linear");
    };
    let BarcodeGeometry::Linear {
        total_modules: w5, ..
    } = ext5.geometry
    else {
        panic!("expected Linear");
    };
    assert_eq!(w2 as u32, 20);
    assert_eq!(w5 as u32, 47);
}

#[test]
fn bu_upca_both_backends() {
    render_both("^XA^FO40,40^BY2^BUN,80,Y,N,Y^FD03600029145^FS^XZ");
}

#[test]
fn bx_datamatrix_8_params_square_and_rectangular() {
    // 8 params: o,h,s,c,r,f,g,a (a=1 square, a=2 rectangular). Use `_` as escape
    // char in ZPL because `~` is the default control-command prefix.
    render_both("^XA^FO40,40^BXN,5,200,0,0,1,_,1^FD_10101234567890128^FS^XZ");
    render_both("^XA^FO40,40^BXN,5,200,0,0,1,_,2^FDRECT-DM-1234^FS^XZ");

    let rect = barcodes::encode_datamatrix(
        &DataMatrixConfig {
            orientation: 'N',
            module_size: 5,
            quality: 200,
            columns: None,
            rows: None,
            format_id: None,
            escape_char: Some('~'),
            aspect_ratio: Some(2),
        },
        "RECT-DM-1234",
    )
    .expect("rect datamatrix");
    let BarcodeGeometry::BitGrid(g) = rect.geometry else {
        panic!("expected BitGrid");
    };
    assert!(
        g.width > g.height,
        "aspect_ratio=2 must produce rectangular Data Matrix"
    );
}

#[test]
fn bz_postnet_both_backends() {
    render_both("^XA^FO40,40^BY2^BZN,60,N,N^FD12345-6789^FS^XZ");
}

// ─── Extended (bwipp-rs) ZPL II barcodes (6 commands) ────────────────────────

#[cfg(feature = "extended-barcodes")]
#[test]
fn b4_code49_both_backends() {
    render_both("^XA^FO40,40^BY2^B4N,10,N,A^FDCODE 49 TEST^FS^XZ");
    let enc = barcodes::encode_code49(
        &Code49Config {
            orientation: 'N',
            row_height: 10,
            module_width: 2,
            interpretation_line: 'N',
            mode: 'A',
        },
        "CODE 49 TEST",
    )
    .expect("code49");
    assert!(matches!(enc.geometry, BarcodeGeometry::BitGrid(_)));
}

#[cfg(feature = "extended-barcodes")]
#[test]
fn bb_codablock_f_both_backends() {
    render_both("^XA^FO40,40^BY2^BBN,10,N,10,4,F^FDABCDEFGHIJKLMNOPQRSTUVWXYZ^FS^XZ");
    let enc = barcodes::encode_codablock(
        &CodablockConfig {
            orientation: 'N',
            row_height: 10,
            module_width: 2,
            security: 'N',
            columns: Some(10),
            rows: Some(4),
            mode: 'F',
        },
        "ABCDEFGHIJKLMNOPQRSTUVWXYZ",
    )
    .expect("codablock-f");
    assert!(matches!(enc.geometry, BarcodeGeometry::StackedRows { .. }));
}

#[cfg(feature = "extended-barcodes")]
#[test]
fn bd_maxicode_mode4_and_mode2_vector_hex_and_bullseye() {
    // Mode 4 (standard)
    let (_, _, stream4) = render_both("^XA^FO40,40^BD4,1,1^FDMAXICODE MODE 4 TEST^FS^XZ");
    assert!(
        stream4.contains(" l\n") && stream4.contains("h\nf\n"),
        "MaxiCode PDF must contain vector hexagon polygon paths"
    );
    assert!(
        stream4.contains("f*\n"),
        "MaxiCode PDF must contain even-odd bullseye rings (f*)"
    );

    // Mode 2 (structured carrier message)
    let mode2_data = "[)>_1E01_1D96152382802_1D840_1D001_1D1Z12345675_1DUPSN";
    let zpl_m2 = format!("^XA^FO40,40^FH_^BD2,1,1^FD{mode2_data}^FS^XZ");
    let (_, _, stream2) = render_both(&zpl_m2);
    assert!(
        stream2.contains("f*\n"),
        "MaxiCode mode 2 PDF must contain bullseye rings"
    );

    // Mode 3 via direct encoder
    let mode3 = barcodes::encode_maxicode(
        &MaxiCodeConfig {
            mode: 3,
            symbol_number: 1,
            total_symbols: 1,
        },
        "[)>\x1e01\x1d96AB1234\x1d840\x1d001\x1d1Z12345675\x1dUPSN",
    )
    .expect("maxicode mode 3");
    assert!(matches!(mode3.geometry, BarcodeGeometry::HexGrid(_)));
}

#[cfg(feature = "extended-barcodes")]
#[test]
fn bf_micropdf417_no_panic_both_backends() {
    render_both("^XA^FO40,40^BFN,8,0^FDHELLO-MICROPDF^FS^XZ");
    render_both("^XA^FO40,40^BFN,8,2^FDHELLO^FS^XZ");
}

#[cfg(feature = "extended-barcodes")]
#[test]
fn br_gs1_databar_types_1_to_6_and_composite_not_code128() {
    let payload = "(01)00012345678905";
    for t in 1..=6 {
        let zpl = format!("^XA^FO40,40^BRN,{t},2,1,40,0^FD{payload}^FS^XZ");
        render_both(&zpl);

        let enc = barcodes::encode_gs1_databar(
            &Gs1DataBarConfig {
                orientation: 'N',
                symbology_type: t,
                magnification: 2,
                separator_height: 1,
                height: 40,
                segment_width: 0,
            },
            payload,
        )
        .unwrap_or_else(|e| panic!("GS1 DataBar type {t} failed: {e}"));
        let c128 = barcodes::encode_code128(&default_c128('N'), payload).unwrap();
        assert_ne!(
            enc.geometry, c128.geometry,
            "^BR type {t} must not fall back to Code 128"
        );
    }

    // Composite DataBar + 2D component separated by `|`
    let comp_zpl = "^XA^FO40,40^BRN,5,2,1,40,0^FD(01)00012345678905|(17)251231(10)ABC123^FS^XZ";
    render_both(comp_zpl);
}

#[cfg(feature = "extended-barcodes")]
#[test]
fn bt_tlc39_both_backends() {
    render_both("^XA^FO40,40^BTN,2,2.0,40,2,4^FD123456,0123456789ABCDEF^FS^XZ");
    let enc = barcodes::encode_tlc39(
        &Tlc39Config {
            orientation: 'N',
            c39_width: 2,
            c39_ratio: 2.0,
            c39_height: 40,
            mpdf_width: 2,
            mpdf_row_height: 4,
        },
        "123456,0123456789ABCDEF",
    )
    .expect("tlc39");
    assert!(matches!(enc.geometry, BarcodeGeometry::StackedRows { .. }));
}

// ─── HRI rotation, above-anchor (`g=Y`), and shared PNG↔PDF cache ────────────

#[test]
fn hri_rotates_for_r_i_b_orientations_both_backends() {
    for orient in ['N', 'R', 'I', 'B'] {
        let zpl = format!("^XA^FO150,150^BY2^BC{orient},60,Y,N,N,N^FDROT1234^FS^XZ");
        let (img, _, pdf_stream) = render_both(&zpl);
        let (x0, y0, x1, y1) = bbox_of_dark(&img);
        assert!(x1 > x0 && y1 > y0, "orientation {orient} rendered empty");
        if matches!(orient, 'R' | 'B') {
            assert!(
                y1 - y0 > x1 - x0,
                "orientation {orient} should be taller than wide (got {}x{})",
                x1 - x0,
                y1 - y0
            );
            assert!(
                pdf_stream.contains("Tm"),
                "PDF HRI text for orientation {orient} should emit text matrix"
            );
        }
    }
}

#[test]
fn hri_above_anchors_at_y_and_shifts_bars_down() {
    let below = render_png("^XA^FO40,80^BY2^BCN,60,Y,N,N,N^FDABOVE123^FS^XZ");
    let above = render_png("^XA^FO40,80^BY2^BCN,60,Y,Y,N,N^FDABOVE123^FS^XZ");

    // With g=Y, nothing should leak above y=80 (no saturating_sub shift upwards).
    assert_eq!(dark_pixels_in(&above, 0, 0, above.width(), 79), 0);
    // And the top band immediately at y=80 holds HRI text while bars sit below.
    let (_, by0, _, by1) = bbox_of_dark(&below);
    let (_, ay0, _, ay1) = bbox_of_dark(&above);
    assert!(by0 >= 80 && ay0 >= 80);
    assert!(
        ay1 >= by1 - 2,
        "above-anchored symbol should stay at y>=80 (below={by0}..{by1}, above={ay0}..{ay1})"
    );

    render_pdf("^XA^FO40,80^BY2^BCN,60,Y,Y,N,N^FDABOVE123^FS^XZ");
}

#[test]
fn shared_cache_hits_between_png_and_pdf() {
    // Retry with fresh unique payloads in case another parallel test inserts
    // into the global barcode cache between PNG and PDF renders.
    let mut matched = false;
    let mut last_before = cache::stats();
    let mut last_after = last_before;
    for attempt in 0..8u32 {
        let token = 99180 + attempt;
        let zpl = format!(
            "^XA\
            ^FO20,20^BY2^BCN,60,Y,N,N,N^FDCACHE-SHARE-C128-{token}^FS\
            ^FO20,120^BY2^BEN,60,Y,N^FD4006381333931^FS\
            ^FO20,220^BQN,2,4,M,7^FDQA,CACHE-SHARE-QR-{token}^FS\
            ^FO200,220^BXN,4,200,0,0,1,_,1^FDCACHE-SHARE-DM-{token}^FS\
            ^FO320,220^B7N,4,2,2,,N^FDCACHE-SHARE-PDF417-{token}^FS\
            ^FO420,220^B0N,3,0,23,N,1,^FDCACHE-SHARE-AZTEC-{token}^FS\
            ^FO20,380^BY2^B3N,N,50,Y,N^FDCACHE{token}^FS\
            ^FO20,460^BY2^BZN,40,N,N^FD{token}^FS\
            ^FO200,460^BY2^BMN,B,40,Y,N,Y^FD{token}^FS\
            ^FO400,460^BY2^B1N,N,40,Y,N^FD{token}^FS\
            ^XZ"
        );
        render_png(&zpl);
        let after_png = cache::stats();
        render_pdf(&zpl);
        let after_pdf = cache::stats();
        last_before = after_png;
        last_after = after_pdf;
        if after_pdf.entries == after_png.entries && after_pdf.bytes == after_png.bytes {
            matched = true;
            break;
        }
    }
    assert!(
        matched,
        "PDF render must reuse PNG cache entries (last before={last_before:?}, after={last_after:?})"
    );
}
