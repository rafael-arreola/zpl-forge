//! Barcode gallery rendering 19 featured ZPL II symbologies out of 28 supported.
//!
//! Renders a balanced 2-column sheet (6.0 x 8.5 inches, 1218 x 1725 px at 203 DPI)
//! to both PNG and native vector PDF:
//! - Left column (1D & postal, 9): `^BC`, `^B3`, `^BE`, `^BU`, `^BK`, `^BZ`, `^B5`, `^BP`, `^B2`
//! - Right column (2D & stacked, 10): `^BQ`, `^BX`, `^B7`, `^B0`, `^BD`, `^BF`, `^BR`, `^BB`, `^B4`, `^BT`
//!
//! Run with:
//! `cargo run --release --example 02_barcodes_gallery`

use std::collections::HashMap;
use std::fs;
use std::time::Instant;

use zpl_forge::forge::pdf_native::PdfNativeBackend;
use zpl_forge::forge::png::PngBackend;
use zpl_forge::{Resolution, Unit, ZplEngine};

const GALLERY_ZPL: &str = r#"
^XA
^CI28
^PW1218
^LL1725

^FX ── Header & Column Dividers ──────────────────────────────────
^FO40,28^A0N,34,34^FDZPL-Forge Barcode Gallery — 19 Featured Symbologies of 28 Supported^FS
^FO40,74^GB1138,3,3^FS
^FO608,88^GB2,1595,2^FS

^FO40,92^A0N,22,22^FD1D & POSTAL SYMBOLOGIES (9)^FS
^FO630,92^A0N,22,22^FD2D & STACKED SYMBOLOGIES (10)^FS

^CF0,20

^FX ── Left Column: 1D & Postal (x=40, step=168 px) ──────────────
^FO40,130^FD1. GS1-128 / Code 128 (BC)^FS
^FO40,158^BY2,2,65^BCN,65,Y,N,N^FD>;>80101234567890128>6A1^FS

^FO40,298^FD2. Code 39 - Mod-43 Check Digit (B3)^FS
^FO40,326^BY2,2,65^B3N,Y,65,Y,N^FDZPL-39^FS

^FO40,466^FD3. EAN-13 (BE)^FS
^FO40,494^BY2,2,65^BEN,65,Y,N^FD1234567890128^FS

^FO40,634^FD4. UPC-A (BU)^FS
^FO40,662^BY2,2,65^BUN,65,Y,N,Y^FD012345678905^FS

^FO40,802^FD5. ANSI Codabar - A/B (BK)^FS
^FO40,830^BY2,2,65^BKN,N,65,Y,N,A,B^FD123456^FS

^FO40,970^FD6. POSTNET (BZ)^FS
^FO40,998^BY2,2,45^BZN,45,N,N^FD12345^FS

^FO40,1138^FD7. PLANET (B5)^FS
^FO40,1166^BY2,2,45^B5N,45,N,N^FD12345678901^FS

^FO40,1306^FD8. Plessey (BP)^FS
^FO40,1334^BY2,2,65^BPN,N,65,Y,N^FD1234AB^FS

^FO40,1474^FD9. Interleaved 2 of 5 - Mod-10 (B2)^FS
^FO40,1502^BY2,2,65^B2N,65,Y,N,Y^FD1234567890^FS

^FX ── Right Column: 2D & Stacked (x=630) ────────────────────────
^FO630,130^FD10. QR Code (BQ)^FS
^FO630,158^BQN,2,4^FDQA,https://zpl-forge.dev^FS

^FO630,295^FD11. Data Matrix - Square (BX)^FS
^FO630,323^BXN,5,200^FDZPL-FORGE-DM^FS

^FO630,435^FD12. PDF417 (B7)^FS
^FO630,463^BY2,2,40^B7N,6,2,3,,N^FDZPL-FORGE-PDF417^FS

^FO630,550^FD13. Aztec Code (B0)^FS
^FO630,578^B0N,4,N,0,N,1^FDAZTEC-2D^FS

^FO630,680^FD14. UPS MaxiCode - Mode 4 (BD)^FS
^FO630,708^BD4,1,1^FDZPL-FORGE-MAXICODE^FS

^FO630,930^FD15. GS1 DataBar Omnidirectional (BR)^FS
^FO630,958^BRN,1,2,4,55,1^FD0101234567890128^FS

^FO630,1060^FD16. CODABLOCK-F (BB)^FS
^FO630,1088^BY2^BBN,18,N,10,4,F^FDCODABLOCK-F-DEMO^FS

^FO630,1190^FD17. Code 49 (B4)^FS
^FO630,1218^BY2^B4N,12,N,A^FDCODE49-DEMO^FS

^FO630,1350^FD18. MicroPDF417 (BF)^FS
^FO630,1378^BFN,8,0^FDMICRO-PDF417^FS

^FO880,1350^FD19. TLC39 (BT)^FS
^FO880,1378^BTN,2,2,40,2,8^FD123456,0101234567890128^FS

^XZ
"#;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let engine = ZplEngine::new(
        GALLERY_ZPL,
        Unit::Inches(6.0),
        Unit::Inches(8.5),
        Resolution::Dpi203,
    )?;

    let empty_vars = HashMap::new();

    let png_start = Instant::now();
    let png_bytes = engine.render(PngBackend::new(), &empty_vars)?;
    let png_elapsed = png_start.elapsed();
    fs::write("examples/02_barcodes_gallery.png", &png_bytes)?;

    let pdf_start = Instant::now();
    let pdf_bytes = engine.render(PdfNativeBackend::new(), &empty_vars)?;
    let pdf_elapsed = pdf_start.elapsed();
    fs::write("examples/02_barcodes_gallery.pdf", &pdf_bytes)?;

    println!(
        "examples/02_barcodes_gallery.png  {:>7} bytes  ({:>4.2} ms / {} us)",
        png_bytes.len(),
        png_elapsed.as_secs_f64() * 1_000.0,
        png_elapsed.as_micros(),
    );
    println!(
        "examples/02_barcodes_gallery.pdf  {:>7} bytes  ({:>4.2} ms / {} us)",
        pdf_bytes.len(),
        pdf_elapsed.as_secs_f64() * 1_000.0,
        pdf_elapsed.as_micros(),
    );

    Ok(())
}
