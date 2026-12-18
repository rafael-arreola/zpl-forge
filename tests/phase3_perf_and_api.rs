#[cfg(all(feature = "png", feature = "pdf"))]
use std::collections::HashMap;
#[cfg(all(feature = "png", feature = "pdf"))]
use std::sync::Arc;
#[cfg(all(feature = "png", feature = "pdf"))]
use std::time::Instant;

#[cfg(all(feature = "png", feature = "pdf"))]
use zpl_forge::FontManager;
#[cfg(feature = "png")]
use zpl_forge::ZplForgeBackend;
use zpl_forge::{
    DiagnosticKind, DiagnosticSeverity, FnResolver, MissingVariablePolicy, Resolution, Unit,
    ZplDocument, ZplEngine, to_official_zpl_with,
};

#[cfg(feature = "pdf")]
use zpl_forge::forge::pdf_native::PdfNativeBackend;
#[cfg(feature = "png")]
use zpl_forge::forge::png::PngBackend;

#[cfg(feature = "pdf")]
fn count_pdf_image_xobjects(pdf_bytes: &[u8]) -> usize {
    let doc = lopdf::Document::load_mem(pdf_bytes).expect("generated PDF should parse");
    doc.objects
        .values()
        .filter(|obj| {
            obj.as_stream()
                .ok()
                .and_then(|s| s.dict.get(b"Subtype").ok())
                .and_then(|v| v.as_name().ok())
                == Some(b"Image")
        })
        .count()
}

#[cfg(feature = "png")]
fn png_color_type(png_bytes: &[u8]) -> u8 {
    assert!(png_bytes.starts_with(b"\x89PNG\r\n\x1a\n"));
    assert_eq!(&png_bytes[12..16], b"IHDR");
    png_bytes[25]
}

#[cfg(all(feature = "png", feature = "pdf"))]
fn load_embedded_custom_fonts() -> (Arc<FontManager>, usize, usize) {
    let otf_bytes = include_bytes!("../src/assets/TeXGyreHerosCn-Bold.otf").to_vec();
    let ttf_bytes = include_bytes!("../src/assets/IosevkaTermSlab-Regular.ttf").to_vec();
    let otf_raw_len = otf_bytes.len();
    let ttf_raw_len = ttf_bytes.len();

    let mut fm = FontManager::default();
    fm.register_font_bytes("EmbeddedOTF", otf_bytes, 'K', 'K')
        .expect("TeXGyreHerosCn-Bold.otf should register cleanly");
    fm.register_font_bytes("EmbeddedTTF", ttf_bytes, 'M', 'M')
        .expect("IosevkaTermSlab-Regular.ttf should register cleanly");
    (Arc::new(fm), otf_raw_len, ttf_raw_len)
}

#[cfg(all(feature = "png", feature = "pdf"))]
fn try_load_lato_font_manager() -> Option<(Arc<FontManager>, usize)> {
    let path = std::path::Path::new("examples/fonts/Lato.ttf");
    if !path.exists() {
        return None;
    }
    let font_bytes = std::fs::read(path).expect("examples/fonts/Lato.ttf should be readable");
    let raw_len = font_bytes.len();
    assert!(
        raw_len > 600_000,
        "expected full Lato.ttf (~656 KB), got {raw_len} bytes"
    );
    let mut fm = FontManager::default();
    fm.register_font_bytes("Lato", font_bytes, 'L', 'L')
        .expect("Lato.ttf should register cleanly");
    Some((Arc::new(fm), raw_len))
}

#[cfg(all(feature = "png", feature = "pdf"))]
#[test]
fn custom_font_lato_renders_png_and_subsets_pdf_under_25kb() {
    let (embedded_fm, otf_raw_size, ttf_raw_size) = load_embedded_custom_fonts();
    for (font_id, raw_size, label) in [
        ('K', otf_raw_size, "embedded OTF"),
        ('M', ttf_raw_size, "embedded TTF"),
    ] {
        let zpl = format!("^XA^FO40,40^A{font_id}N,48,48^FDShipping Label #42^FS^XZ");
        let mut engine = ZplEngine::new(
            &zpl,
            Unit::Inches(4.0),
            Unit::Inches(2.0),
            Resolution::Dpi203,
        )
        .unwrap();
        engine.set_fonts(Arc::clone(&embedded_fm));

        let png = engine.render(PngBackend::new(), &HashMap::new()).unwrap();
        assert!(png.starts_with(b"\x89PNG\r\n\x1a\n"));
        assert_eq!(
            png_color_type(&png),
            0,
            "monochrome {label} label should be L8"
        );

        let pdf = engine
            .render(PdfNativeBackend::new(), &HashMap::new())
            .unwrap();
        assert!(pdf.starts_with(b"%PDF-"));
        assert!(
            pdf.len() < 15_000,
            "subsetted PDF ({} B) must be < 15 KB (raw {label} = {} B)",
            pdf.len(),
            raw_size
        );
    }

    if let Some((lato_fm, raw_size)) = try_load_lato_font_manager() {
        let zpl = "^XA^FO40,40^ALN,48,48^FDShipping Label #42^FS^XZ";
        let mut engine = ZplEngine::new(
            zpl,
            Unit::Inches(4.0),
            Unit::Inches(2.0),
            Resolution::Dpi203,
        )
        .unwrap();
        engine.set_fonts(lato_fm);

        let png = engine.render(PngBackend::new(), &HashMap::new()).unwrap();
        assert!(png.starts_with(b"\x89PNG\r\n\x1a\n"));
        assert_eq!(
            png_color_type(&png),
            0,
            "monochrome Lato label should be L8"
        );

        let pdf = engine
            .render(PdfNativeBackend::new(), &HashMap::new())
            .unwrap();
        assert!(pdf.starts_with(b"%PDF-"));
        assert!(
            pdf.len() < 25_000,
            "subsetted PDF ({} B) must be < 25 KB (raw Lato.ttf = {} B)",
            pdf.len(),
            raw_size
        );
    }
}

#[cfg(all(feature = "png", feature = "pdf"))]
#[test]
fn non_winansi_unicode_renders_in_pdf_and_png() {
    let assert_unicode = |fm: Arc<FontManager>, font_id: char, label: &str| {
        let zpl = format!("^XA^CI28^FO30,30^A{font_id}N,42,42^FD€ Ł Ω Ñ^FS^XZ");
        let mut engine = ZplEngine::new(
            &zpl,
            Unit::Inches(4.0),
            Unit::Inches(1.5),
            Resolution::Dpi203,
        )
        .unwrap();
        engine.set_fonts(fm);

        let pdf = engine
            .render_resolved(PdfNativeBackend::new(), &())
            .expect("Unicode € Ł Ω Ñ must render to PDF without FontError");
        assert!(pdf.starts_with(b"%PDF-"));
        let doc = lopdf::Document::load_mem(&pdf).expect("PDF parses");
        let has_tounicode = doc
            .objects
            .values()
            .any(|o| o.as_dict().is_ok_and(|d| d.has(b"ToUnicode")));
        assert!(
            has_tounicode,
            "{label} Unicode PDF should emit /ToUnicode CMap"
        );

        let png = engine
            .render_resolved(PngBackend::new(), &())
            .expect("Unicode € Ł Ω Ñ must render to PNG");
        let img = image::load_from_memory(&png).unwrap().to_luma8();
        assert!(
            img.as_raw().iter().any(|&p| p < 200),
            "{label} PNG should contain visible ink for Unicode text"
        );
    };

    let (embedded_fm, _, _) = load_embedded_custom_fonts();
    assert_unicode(embedded_fm, 'K', "embedded OTF");

    if let Some((lato_fm, _)) = try_load_lato_font_manager() {
        assert_unicode(lato_fm, 'L', "Lato");
    }
}

#[cfg(feature = "pdf")]
#[test]
fn multipage_pdf_deduplicates_identical_gf_logo_xobject() {
    // 16x4 monochrome bitmap (2 bytes/row, 8 bytes total)
    let logo_gf = "^GFA,8,8,2,FFFF80018001FFFF";
    let zpl = format!("^XA^FO30,30{logo_gf}^FS^FO30,80^A0N,28,28^FDPage {{{{n}}}}^FS^XZ");
    let engine = ZplEngine::new(
        &zpl,
        Unit::Inches(4.0),
        Unit::Inches(2.0),
        Resolution::Dpi203,
    )
    .unwrap();

    let pages: Vec<[(&str, &str); 1]> = (1..=10)
        .map(|i| {
            let s: &'static str = Box::leak(i.to_string().into_boxed_str());
            [("n", s)]
        })
        .collect();

    let pdf = engine
        .render_pages(PdfNativeBackend::new(), &pages)
        .expect("10-page PDF render succeeds");
    let doc = lopdf::Document::load_mem(&pdf).expect("PDF parses");
    assert_eq!(doc.get_pages().len(), 10);
    assert_eq!(
        count_pdf_image_xobjects(&pdf),
        1,
        "identical ^GF logo across 10 pages must embed exactly 1 Image XObject"
    );
}

#[cfg(feature = "png")]
#[test]
fn adaptive_png_l8_vs_rgb8_fast_preset_and_render_with_reuse() {
    let mono_engine = ZplEngine::new(
        "^XA^FO20,20^GB100,100,100^FS^XZ",
        Unit::Inches(2.0),
        Unit::Inches(1.0),
        Resolution::Dpi203,
    )
    .unwrap();
    let color_engine = ZplEngine::new(
        "^XA^GTC#FF2244^FO20,20^A0N,36,36^FDColor^FS^XZ",
        Unit::Inches(2.0),
        Unit::Inches(1.0),
        Resolution::Dpi203,
    )
    .unwrap();
    let empty_engine = ZplEngine::new(
        "^XA^FO300,150^GB4,4,4^FS^XZ",
        Unit::Inches(2.0),
        Unit::Inches(1.0),
        Resolution::Dpi203,
    )
    .unwrap();

    let mono_png = mono_engine.render_resolved(PngBackend::new(), &()).unwrap();
    assert_eq!(png_color_type(&mono_png), 0, "monochrome PNG must be L8");

    let fast_png = mono_engine
        .render_resolved(PngBackend::new().fast(), &())
        .unwrap();
    assert_eq!(png_color_type(&fast_png), 0, "fast monochrome PNG is L8");

    let color_png = color_engine
        .render_resolved(PngBackend::new(), &())
        .unwrap();
    assert_eq!(png_color_type(&color_png), 2, "custom color PNG is RGB8");

    // Reuse the same backend across monochrome -> color -> small monochrome without leftover ink.
    let mut backend = PngBackend::new();
    mono_engine.render_with(&mut backend, &()).unwrap();
    let first = backend.finalize().unwrap();
    assert_eq!(png_color_type(&first), 0);

    color_engine.render_with(&mut backend, &()).unwrap();
    let second = backend.finalize().unwrap();
    assert_eq!(png_color_type(&second), 2);

    empty_engine.render_with(&mut backend, &()).unwrap();
    let third = backend.finalize().unwrap();
    assert_eq!(
        png_color_type(&third),
        0,
        "reset backend must revert to L8 after a color label"
    );
    let img = image::load_from_memory(&third).unwrap().to_luma8();
    assert_eq!(
        img.get_pixel(50, 50)[0],
        255,
        "reused backend must not retain ink from previous render"
    );
}

#[test]
fn variable_resolvers_missing_policy_diagnostics_ifc_and_document_ops() {
    // ^IFC bare and comma forms (truthy, negated !, !=, ==, legacy var,val)
    let ifc_zpl = concat!(
        "^XA",
        "^FO10,10^IFCvip^FDVIP_BARE^FS",
        "^FO10,30^IFC!banned^FDNOT_BANNED_BARE^FS",
        "^FO10,50^IFCrole!=guest^FDNOT_GUEST_BARE^FS",
        "^FO10,70^IFCtier==gold^FDGOLD_BARE^FS",
        "^FO10,90^IFCvip,^FDVIP_COMMA^FS",
        "^FO10,110^IFC!banned,^FDNOT_BANNED_COMMA^FS",
        "^FO10,130^IFCrole,!=guest^FDNOT_GUEST_COMMA^FS",
        "^FO10,150^IFCtier,==gold^FDGOLD_COMMA^FS",
        "^FO10,170^IFCtier,gold^FDGOLD_LEGACY^FS",
        "^FO10,190^IFCempty^FDHIDDEN_EMPTY^FS",
        "^FO10,210^IFCmissing^FDHIDDEN_MISSING^FS",
        "^FO10,230^FDHello {{name}} {{missing}}^FS",
        "^XZ"
    );

    // 1. Slice resolver
    let slice_vars = [
        ("vip", "1"),
        ("empty", "   "),
        ("role", "admin"),
        ("tier", "gold"),
        ("name", "Ana"),
    ];
    let out_slice = to_official_zpl_with(ifc_zpl, slice_vars.as_slice()).unwrap();
    for expected in [
        "VIP_BARE",
        "NOT_BANNED_BARE",
        "NOT_GUEST_BARE",
        "GOLD_BARE",
        "VIP_COMMA",
        "NOT_BANNED_COMMA",
        "NOT_GUEST_COMMA",
        "GOLD_COMMA",
        "GOLD_LEGACY",
        "Hello Ana {{missing}}",
    ] {
        assert!(
            out_slice.contains(expected),
            "missing expected `{expected}` in:\n{out_slice}"
        );
    }
    assert!(!out_slice.contains("HIDDEN_EMPTY"));
    assert!(!out_slice.contains("HIDDEN_MISSING"));

    // 2. HashMap resolver
    let map: std::collections::HashMap<String, String> = slice_vars
        .iter()
        .map(|&(k, v)| (k.to_string(), v.to_string()))
        .collect();
    assert_eq!(to_official_zpl_with(ifc_zpl, &map).unwrap(), out_slice);

    // 3. Unit `()` resolver (all missing)
    let out_unit = to_official_zpl_with(ifc_zpl, &()).unwrap();
    assert!(out_unit.contains("NOT_BANNED_BARE"));
    assert!(out_unit.contains("NOT_GUEST_BARE"));
    assert!(!out_unit.contains("VIP_BARE"));
    assert!(!out_unit.contains("GOLD_BARE"));
    assert!(out_unit.contains("Hello {{name}} {{missing}}"));

    // 4. FnResolver
    let fn_res = FnResolver(|key: &str| match key {
        "vip" => Some("yes"),
        "role" => Some("ops"),
        "tier" => Some("gold"),
        "name" => Some("Bob"),
        _ => None,
    });
    let out_fn = to_official_zpl_with(ifc_zpl, &fn_res).unwrap();
    assert!(out_fn.contains("VIP_BARE"));
    assert!(out_fn.contains("Hello Bob {{missing}}"));

    // Engine variables(), diagnostics(), and MissingVariablePolicy
    let diag_zpl =
        "^XA^FO10,10^ZZ123^IFCflag^GTC#FF0000^FD{{first}} {{second}}^FS^FO9000,10^GB10,10,2^FS^XZ";
    let engine = ZplEngine::new(
        diag_zpl,
        Unit::Inches(4.0),
        Unit::Inches(2.0),
        Resolution::Dpi203,
    )
    .unwrap();
    assert_eq!(engine.variables(), vec!["flag", "first", "second"]);

    let diags = engine.diagnostics();
    assert!(diags.iter().any(|d| {
        d.kind == DiagnosticKind::UnsupportedCommand && d.severity == DiagnosticSeverity::Warning
    }));
    assert!(diags.iter().any(|d| {
        d.kind == DiagnosticKind::CustomExtension && d.severity == DiagnosticSeverity::Info
    }));
    assert!(diags.iter().any(|d| {
        d.kind == DiagnosticKind::OutOfBounds && d.severity == DiagnosticSeverity::Warning
    }));

    let partial = [("first", "One")];
    let engine_keep = ZplEngine::new(
        "^XA^FO10,10^FD{{first}} {{second}}^FS^XZ",
        Unit::Inches(4.0),
        Unit::Inches(2.0),
        Resolution::Dpi203,
    )
    .unwrap();
    let keep = engine_keep.to_zpl(&partial).unwrap();
    assert!(keep.contains("One {{second}}"));

    let engine_empty = ZplEngine::new(
        "^XA^FO10,10^FD{{first}}-{{second}}^FS^XZ",
        Unit::Inches(4.0),
        Unit::Inches(2.0),
        Resolution::Dpi203,
    )
    .unwrap()
    .with_missing_variable_policy(MissingVariablePolicy::Empty);
    assert!(engine_empty.to_zpl(&partial).unwrap().contains("One-^FS"));

    let engine_err = ZplEngine::new(
        "^XA^FO10,10^FD{{first}}-{{second}}^FS^XZ",
        Unit::Inches(4.0),
        Unit::Inches(2.0),
        Resolution::Dpi203,
    )
    .unwrap()
    .with_missing_variable_policy(MissingVariablePolicy::Error);
    assert!(engine_err.to_zpl(&partial).is_err());

    // ZplDocument formatting and geometry transforms
    let mut doc = ZplDocument::parse("^XA^FO100,200^A0N,30,30^FDHi^FS^XZ").unwrap();
    let pretty = doc.format_pretty();
    let minified = doc.minify();
    assert!(pretty.contains('\n'));
    assert!(!minified.contains('\n'));

    doc.shift(50, -25);
    assert!(doc.minify().contains("^FO150,175"));

    doc.rescale_dpi(203.0, 300.0);
    let rescaled = doc.minify();
    assert!(
        rescaled.contains("^FO222,259"),
        "expected rescaled FO222,259, got {rescaled}"
    );
    assert!(
        rescaled.contains("^A0N,44,44"),
        "expected rescaled A0N,44,44, got {rescaled}"
    );
}

#[cfg(all(feature = "png", feature = "pdf"))]
#[test]
fn empirical_perf_and_size_measurements() {
    let label_zpl = "^XA\
        ^FO30,30^GB750,1150,4^FS\
        ^FO60,60^A0N,44,44^FDACME LOGISTICS^FS\
        ^FO60,120^A0N,26,26^FDORDER: {{order_id}} | TO: {{city}}^FS\
        ^FO60,180^BY3,2.5,110^BCN,110,Y,N,N^FD{{tracking}}^FS\
        ^FO60,360^BQN,2,6^FDQA,https://example.com/{{tracking}}^FS\
        ^FO300,380^A0N,30,30^FDPRIORITY OVERNIGHT^FS\
        ^FO300,430^A0N,24,24^FDWeight: 2.4 kg^FS\
        ^FO300,470^GFA,8,8,2,FFFF80018001FFFF^FS\
        ^XZ";
    let engine = ZplEngine::new(
        label_zpl,
        Unit::Inches(4.0),
        Unit::Inches(6.0),
        Resolution::Dpi203,
    )
    .unwrap();
    let vars = [
        ("order_id", "ORD-2026-9942"),
        ("city", "Mexico City"),
        ("tracking", "1Z999AA10123456784"),
    ];

    // Warm up caches once (default FontManager + barcode cache)
    let _ = engine.render_resolved(PngBackend::new(), &vars).unwrap();
    let _ = engine
        .render_resolved(PdfNativeBackend::new(), &vars)
        .unwrap();

    // Single-label PNG (default)
    let n = 20;
    let t0 = Instant::now();
    let mut png_default_len = 0;
    for _ in 0..n {
        png_default_len = engine
            .render_resolved(PngBackend::new(), &vars)
            .unwrap()
            .len();
    }
    let png_default_ms = t0.elapsed().as_secs_f64() * 1000.0 / n as f64;

    // Single-label PNG (fast preset)
    let t0 = Instant::now();
    let mut png_fast_len = 0;
    for _ in 0..n {
        png_fast_len = engine
            .render_resolved(PngBackend::new().fast(), &vars)
            .unwrap()
            .len();
    }
    let png_fast_ms = t0.elapsed().as_secs_f64() * 1000.0 / n as f64;

    // Single-label PDF
    let t0 = Instant::now();
    let mut pdf_single_len = 0;
    for _ in 0..n {
        pdf_single_len = engine
            .render_resolved(PdfNativeBackend::new(), &vars)
            .unwrap()
            .len();
    }
    let pdf_single_ms = t0.elapsed().as_secs_f64() * 1000.0 / n as f64;

    // render_with reuse (PNG default & fast)
    let mut png_backend = PngBackend::new();
    let t0 = Instant::now();
    for _ in 0..n {
        engine.render_with(&mut png_backend, &vars).unwrap();
        let _ = png_backend.finalize().unwrap();
    }
    let png_reuse_ms = t0.elapsed().as_secs_f64() * 1000.0 / n as f64;

    let mut png_fast_backend = PngBackend::new().fast();
    let t0 = Instant::now();
    for _ in 0..n {
        engine.render_with(&mut png_fast_backend, &vars).unwrap();
        let _ = png_fast_backend.finalize().unwrap();
    }
    let png_fast_reuse_ms = t0.elapsed().as_secs_f64() * 1000.0 / n as f64;

    // render_with reuse (PDF)
    let mut pdf_backend = PdfNativeBackend::new();
    let t0 = Instant::now();
    for _ in 0..n {
        engine.render_with(&mut pdf_backend, &vars).unwrap();
        let _ = pdf_backend.finalize().unwrap();
    }
    let pdf_reuse_ms = t0.elapsed().as_secs_f64() * 1000.0 / n as f64;

    // 1000-page PDF
    let page_strings: Vec<(String, String, String)> = (0..1000)
        .map(|i| {
            (
                format!("ORD-{i:04}"),
                format!("City-{i:04}"),
                format!("1Z999AA1{:010}", i),
            )
        })
        .collect();
    let page_vars: Vec<[(&str, &str); 3]> = page_strings
        .iter()
        .map(|(o, c, t)| {
            [
                ("order_id", o.as_str()),
                ("city", c.as_str()),
                ("tracking", t.as_str()),
            ]
        })
        .collect();

    let t0 = Instant::now();
    let pdf_1000 = engine
        .render_pages(PdfNativeBackend::new(), &page_vars)
        .expect("1000-page PDF succeeds");
    let pdf_1000_ms = t0.elapsed().as_secs_f64() * 1000.0;
    let doc_1000 = lopdf::Document::load_mem(&pdf_1000).expect("1000-page PDF parses");
    assert_eq!(doc_1000.get_pages().len(), 1000);
    assert_eq!(count_pdf_image_xobjects(&pdf_1000), 1);

    println!("\n=== Phase 3 Empirical Measurements ===");
    println!(
        "Single-label PNG (default): {:>8} B | {:>7.2} ms",
        png_default_len, png_default_ms
    );
    println!(
        "Single-label PNG (fast):    {:>8} B | {:>7.2} ms",
        png_fast_len, png_fast_ms
    );
    println!(
        "PNG render_with (default):           | {:>7.2} ms",
        png_reuse_ms
    );
    println!(
        "PNG render_with (fast):              | {:>7.2} ms",
        png_fast_reuse_ms
    );
    println!(
        "Single-label PDF:           {:>8} B | {:>7.2} ms",
        pdf_single_len, pdf_single_ms
    );
    println!(
        "PDF render_with reuse:               | {:>7.2} ms",
        pdf_reuse_ms
    );
    println!(
        "1000-page PDF:              {:>8} B | {:>7.2} ms ({:.2} ms/page)",
        pdf_1000.len(),
        pdf_1000_ms,
        pdf_1000_ms / 1000.0
    );
}
