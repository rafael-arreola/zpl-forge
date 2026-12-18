//! Carrier shipping label example rendered to both PNG and native vector PDF.
//!
//! Demonstrates a 4.0 x 6.0 inch (812 x 1218 px at 203 DPI) label using:
//! - Outer border and horizontal/vertical grid rules (`^GB`)
//! - Font defaults (`^CF0`, `^CFA`) and per-field overrides (`^A0`)
//! - Inverted badges and footer strips via field reverse (`^FR`)
//! - Wrapped multi-line recipient address via field block (`^FB`)
//! - Tracking QR code (`^BQ`) and GS1-128 barcode (`^BC`)
//!
//! Run with:
//! `cargo run --release --example 01_shipping_label`

use std::collections::HashMap;
use std::fs;
use std::time::Instant;

use zpl_forge::forge::pdf_native::PdfNativeBackend;
use zpl_forge::forge::png::PngBackend;
use zpl_forge::{Resolution, Unit, ZplEngine};

const SHIPPING_LABEL_ZPL: &str = r#"
^XA
^CI28
^PW812
^LL1218

^FX ── Outer Border ──────────────────────────────────────────────
^FO24,24^GB764,1170,4^FS

^FX ── Header & Inverted Priority Badge ──────────────────────────
^FO44,44^A0N,42,42^FDZPL-FORGE EXPRESS^FS
^FO44,102^A0N,28,28^FDMEX-04 / HUB-A^FS

^FO496,44^GB272,58,58^FS
^FR^FO496,59^A0N,30,30^FB272,1,0,C,0^FDPRIORITY 2-DAY^FS
^FO496,112^A0N,22,22^FB272,1,0,C,0^FDEST. DELIVERY: DEC 21^FS

^FO24,154^GB764,4,4^FS

^FX ── Sender Block (FROM) ───────────────────────────────────────
^CF0,22
^FO44,174^A0N,20,20^FDFROM:^FS
^FO44,200^A0N,24,24^FDZPL-Forge Fulfillment Center^FS
^FO44,228^FD742 Evergreen Logistics Pkwy, Dock 4^FS
^FO44,254^FDGuadalajara, JAL 44100, MX^FS

^FO24,292^GB764,3,3^FS

^FX ── Recipient Block (SHIP TO with FB wrap) ────────────────────
^FO44,310^A0N,22,22^FDSHIP TO:^FS
^FO68,342^A0N,32,32^FB680,4,6,L,0^FDAlejandro Morales\&450 Reforma Ave, Suite 1204\&Col. Juarez, Cuauhtemoc\&Ciudad de Mexico, CDMX 06600, MX^FS

^FO24,496^GB764,3,3^FS

^FX ── Metadata Grid (Weight / Ship Date / Order ID) ─────────────
^FO278,496^GB3,80,3^FS
^FO532,496^GB3,80,3^FS

^CFA,20
^FO44,508^FDWEIGHT^FS
^FO44,536^A0N,28,28^FD2.40 KG^FS

^FO298,508^FDSHIP DATE^FS
^FO298,536^A0N,28,28^FD2026-12-18^FS

^FO552,508^FDORDER ID^FS
^FO552,536^A0N,28,28^FDORD-48210^FS

^FO24,576^GB764,3,3^FS

^FX ── Routing Summary & Tracking QR Code ────────────────────────
^FO44,602^A0N,22,22^FDROUTING CODE^FS
^FO44,630^A0N,48,48^FDMEX-04-A^FS
^FO44,696^A0N,22,22^FDSERVICE: PRIORITY 2-DAY AIR^FS
^FO44,728^A0N,22,22^FDPIECES: 1 OF 1   REF: ZF-94107^FS
^FO44,760^A0N,22,22^FDSCAN QR TO TRACK LIVE STATUS^FS
^FO44,792^A0N,20,20^FDhttps://zpl-forge.dev/track/4209410792001^FS

^FO560,596^BQN,2,6^FDQA,https://zpl-forge.dev/track/4209410792001^FS

^FO24,836^GB764,4,4^FS

^FX ── GS1-128 Tracking Barcode ──────────────────────────────────
^FO44,854^A0N,20,20^FDGS1-128 TRACKING NUMBER^FS
^FO70,888^BY3,2,175^BCN,175,Y,N,N^FD>;>80101234567890128>6TRACK42^FS
^FO24,1104^A0N,20,20^FB764,1,0,C,0^FDZPL-FORGE PURE-RUST ENGINE  -  203 DPI^FS

^FX ── Inverted Footer Strip ─────────────────────────────────────
^FO24,1140^GB764,54,54^FS
^FR^FO24,1155^A0N,24,24^FB764,1,0,C,0^FDTHANK YOU FOR SHIPPING WITH ZPL-FORGE EXPRESS^FS

^XZ
"#;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let engine = ZplEngine::new(
        SHIPPING_LABEL_ZPL,
        Unit::Inches(4.0),
        Unit::Inches(6.0),
        Resolution::Dpi203,
    )?;

    let empty_vars = HashMap::new();

    let png_start = Instant::now();
    let png_bytes = engine.render(PngBackend::new(), &empty_vars)?;
    let png_elapsed = png_start.elapsed();
    fs::write("examples/01_shipping_label.png", &png_bytes)?;

    let pdf_start = Instant::now();
    let pdf_bytes = engine.render(PdfNativeBackend::new(), &empty_vars)?;
    let pdf_elapsed = pdf_start.elapsed();
    fs::write("examples/01_shipping_label.pdf", &pdf_bytes)?;

    println!(
        "examples/01_shipping_label.png  {:>7} bytes  ({:>4.2} ms / {} us)",
        png_bytes.len(),
        png_elapsed.as_secs_f64() * 1_000.0,
        png_elapsed.as_micros(),
    );
    println!(
        "examples/01_shipping_label.pdf  {:>7} bytes  ({:>4.2} ms / {} us)",
        pdf_bytes.len(),
        pdf_elapsed.as_secs_f64() * 1_000.0,
        pdf_elapsed.as_micros(),
    );

    Ok(())
}
