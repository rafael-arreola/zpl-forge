//! End-to-end templating, conditional logic, introspection, and ZPL editing demo.
//!
//! Demonstrates on a 4.0 x 4.5 inch (812 x 913 px at 203 DPI) ticket:
//! - Template placeholders (`{{ORDER_ID}}`, `{{CUSTOMER}}`, `{{ITEM}}`, `{{STATUS}}`, `{{TIER}}`)
//! - Extended `^IFC` conditions: truthy (`badge`), falsy (`!unpaid`), equality (`tier==vip`),
//!   and inequality (`status!=draft`)
//! - Strict `MissingVariablePolicy::Error` with `engine.variables()` and `engine.diagnostics()`
//! - Zero-copy `VariableResolver` (`&[(&str, &str)]`)
//! - Reusable `PngBackend::new().fast()` via `render_with` + `finalize`
//! - Native vector PDF output via `render_resolved`
//! - Programmatic editing with `ZplDocument` (`shift`, `rescale_dpi`, `format_pretty`)
//! - Official ZPL II transpilation via `to_official_zpl_with`
//!
//! Run with:
//! `cargo run --release --example 03_templates_and_logic`

use std::fs;
use std::time::Instant;

use zpl_forge::forge::pdf_native::PdfNativeBackend;
use zpl_forge::forge::png::PngBackend;
use zpl_forge::{
    MissingVariablePolicy, Resolution, Unit, ZplDocument, ZplEngine, ZplForgeBackend,
    to_official_zpl_with,
};

const TICKET_TEMPLATE_ZPL: &str = r#"
^XA
^CI28
^PW812
^LL913

^FX ── Outer Border & Header ─────────────────────────────────────
^FO24,24^GB764,865,4^FS
^FO44,46^A0N,34,34^FDORDER DISPATCH TICKET^FS

^FX Truthy condition: shows VERIFIED badge when `badge` is non-empty
^FO564,42^IFCbadge^GB200,44,3^FS
^FO564,53^IFCbadge^A0N,24,24^FB200,1,0,C,0^FDVERIFIED^FS

^FO24,104^GB764,3,3^FS

^FX Equality condition: inverted banner when `tier == vip`
^FO44,122^IFCtier==vip^GB724,48,48^FS
^FR^FO44,134^IFCtier==vip^A0N,26,26^FB724,1,0,C,0^FD*** VIP PRIORITY SHIPMENT ***^FS

^FX ── Template Data Fields ──────────────────────────────────────
^FO44,196^A0N,22,22^FDORDER ID:^FS
^FO210,194^A0N,26,26^FD{{ORDER_ID}}^FS

^FO44,238^A0N,22,22^FDCUSTOMER:^FS
^FO210,236^A0N,26,26^FD{{CUSTOMER}}^FS

^FO44,280^A0N,22,22^FDITEM:^FS
^FO210,278^A0N,26,26^FD{{ITEM}}^FS

^FO44,322^A0N,22,22^FDSTATUS:^FS
^FO210,320^A0N,26,26^FD{{STATUS}}^FS

^FO44,364^A0N,22,22^FDTIER:^FS
^FO210,362^A0N,26,26^FD{{TIER}}^FS

^FO24,414^GB764,3,3^FS

^FX Falsy condition: shows PAID IN FULL when `unpaid` is missing or empty
^FO44,434^IFC!unpaid^GB350,52,3^FS
^FO44,449^IFC!unpaid^A0N,24,24^FB350,1,0,C,0^FDPAID IN FULL^FS

^FX Inequality condition: shows dispatch badge and barcode when `status != draft`
^FO418,434^IFCstatus!=draft^GB350,52,52^FS
^FR^FO418,449^IFCstatus!=draft^A0N,24,24^FB350,1,0,C,0^FDREADY TO SHIP^FS

^FO44,512^IFCstatus!=draft^A0N,20,20^FB724,1,0,C,0^FDSCAN TO VERIFY DISPATCH^FS
^FO138,546^IFCstatus!=draft^BY3,2,160^BCN,160,Y,N,N^FD{{ORDER_ID}}^FS

^FX ── Footer Strip ──────────────────────────────────────────────
^FO24,835^GB764,54,54^FS
^FR^FO24,851^A0N,22,22^FB764,1,0,C,0^FDSTRICT POLICY  |  ZERO-COPY RESOLVER  |  EXTENDED IFC^FS

^XZ
"#;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let engine = ZplEngine::new(
        TICKET_TEMPLATE_ZPL,
        Unit::Inches(4.0),
        Unit::Inches(4.5),
        Resolution::Dpi203,
    )?
    .with_missing_variable_policy(MissingVariablePolicy::Error);

    println!(
        "Variables ({}): {:?}",
        engine.variables().len(),
        engine.variables()
    );
    let diagnostics = engine.diagnostics();
    println!("Diagnostics ({}):", diagnostics.len());
    for diag in &diagnostics {
        println!("  [{:?} / {:?}] {}", diag.severity, diag.kind, diag.message);
    }

    // Zero-copy slice resolver; no HashMap allocation required.
    let vars: &[(&str, &str)] = &[
        ("ORDER_ID", "ORD-2026-4821"),
        ("CUSTOMER", "Sofia Ramirez"),
        ("ITEM", "Thermal Printhead 203 DPI"),
        ("STATUS", "ready"),
        ("TIER", "vip"),
        ("badge", "1"),
        ("unpaid", ""),
    ];

    // Reuse a fast PNG backend across renders with `render_with` + `finalize`.
    let mut png_backend = PngBackend::new().fast();
    let png_start = Instant::now();
    engine.render_with(&mut png_backend, vars)?;
    let png_bytes = png_backend.finalize()?;
    let png_elapsed = png_start.elapsed();
    fs::write("examples/03_templates_and_logic.png", &png_bytes)?;

    // Native vector PDF using any VariableResolver.
    let pdf_start = Instant::now();
    let pdf_bytes = engine.render_resolved(PdfNativeBackend::new(), vars)?;
    let pdf_elapsed = pdf_start.elapsed();
    fs::write("examples/03_templates_and_logic.pdf", &pdf_bytes)?;

    println!(
        "examples/03_templates_and_logic.png  {:>7} bytes  ({:>4.2} ms / {} us)",
        png_bytes.len(),
        png_elapsed.as_secs_f64() * 1_000.0,
        png_elapsed.as_micros(),
    );
    println!(
        "examples/03_templates_and_logic.pdf  {:>7} bytes  ({:>4.2} ms / {} us)",
        pdf_bytes.len(),
        pdf_elapsed.as_secs_f64() * 1_000.0,
        pdf_elapsed.as_micros(),
    );

    // Programmatic editing with ZplDocument.
    let mut doc = ZplDocument::parse(TICKET_TEMPLATE_ZPL)?;
    doc.shift(10, 10);
    doc.rescale_dpi(203.0, 300.0);
    let pretty = doc.format_pretty();
    let pretty_preview: String = pretty.lines().take(6).collect::<Vec<_>>().join("\n");
    println!(
        "\nZplDocument (shifted +10,+10 and rescaled 203->300 DPI, first 6 lines):\n{pretty_preview}"
    );

    // Export resolved official ZPL II (strips ^IFC and evaluates placeholders).
    let official_zpl = to_official_zpl_with(TICKET_TEMPLATE_ZPL, vars)?;
    let zpl_preview: String = official_zpl.chars().take(180).collect();
    println!(
        "\nOfficial ZPL II preview ({} bytes total):\n{}...",
        official_zpl.len(),
        zpl_preview,
    );

    Ok(())
}
