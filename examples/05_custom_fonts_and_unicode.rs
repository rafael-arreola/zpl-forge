//! Built-in font families, optional custom TrueType registration, and Unicode parity.
//!
//! Renders a `4.5 × 5.0 in` label at `203 DPI` (`913 × 1015 px`) to both
//! `examples/05_custom_fonts_and_unicode.png` and `examples/05_custom_fonts_and_unicode.pdf`.
//!
//! Works out of the box without any external font downloads:
//! - If `examples/fonts/Lato.ttf` exists, it is registered on scalable ID `'L'` via
//!   [`FontManager::register_font_bytes`] and the example reports the raw font size
//!   versus the subsetted Type0/CIDFont PDF byte size.
//! - Otherwise, it prints a hint pointing to `bash examples/fonts/download_fonts.sh`
//!   and renders cleanly using the embedded default font.
//!
//! Run with:
//! ```sh
//! cargo run --release --example 05_custom_fonts_and_unicode
//! ```

use std::collections::HashMap;
use std::path::Path;
use std::sync::Arc;
use std::time::Instant;

use zpl_forge::forge::pdf_native::PdfNativeBackend;
use zpl_forge::forge::png::PngBackend;
use zpl_forge::{FontManager, Resolution, Unit, ZplEngine};

const LATO_PATH: &str = "examples/fonts/Lato.ttf";

fn build_zpl(has_lato: bool) -> String {
    let custom_font_line = if has_lato {
        "^FO40,798^ALN,36,36^FDLato (ID L): Subsetted Type0 / CIDFont PDF!^FS\n"
    } else {
        "^FO40,802^A0N,26,26^FD(Run examples/fonts/download_fonts.sh to load Lato.ttf on ID L)^FS\n"
    };

    format!(
        "^XA\
         ^CI28\
         ^FO20,20^GB873,975,3^FS\
         ^FO20,20^GB873,66,66^FS\
         ^FR^FO40,38^A0N,30,30^FDZPL-Forge Fonts, Subsetting & Unicode Parity^FS\
         \
         ^FO40,102^A0N,20,20^FH^FDSCALABLE _5EA0 — TeX Gyre Heros Cn (default 0-9)^FS\
         ^FO40,126^GB833,2,2^FS\
         ^FO40,140^A0N,36,36^FDNormal (36x36): Express Logistics 0123456789^FS\
         ^FO40,188^A0N,50,26^FDCondensed (50x26): FAST PARCEL DELIVERY 420941079^FS\
         ^FO40,252^A0N,26,48^FDWide (26x48): PRIORITY AIR^FS\
         \
         ^FO40,298^A0N,20,20^FH^FDBITMAP & OCR — Iosevka Term Slab, OCR-B (_5EAE) & OCR-A (_5EAH)^FS\
         ^FO40,322^GB833,2,2^FS\
         ^FO40,336^AAN,20,12^FDA (20x12): Fixed mono - abcdefghij 0123456789^FS\
         ^FO40,366^ABN,22,12^FDB (22x12): uppercase - mixed case text!^FS\
         ^FO40,398^ADN,26,16^FDD (26x16): Slab mono - Tracking #4209^FS\
         ^FO40,434^AEN,28,18^FDE (OCR-B): 0123456789 ABCDEFG^FS\
         ^FO40,472^AFN,30,16^FDF (30x16): Tall mono - WAREHOUSE BAY 7^FS\
         ^FO40,512^AHN,28,18^FDH (OCR-A): 0123456789 <SERIAL>^FS\
         \
         ^FO40,558^A0N,20,20^FH^FDPROPORTIONAL CONDENSED — _5EAP, _5EAQ, _5EAR, _5EAS^FS\
         ^FO40,582^GB833,2,2^FS\
         ^FO40,596^APN,20,18^FDP (20x18): Compact shipping instructions line^FS\
         ^FO40,624^AQN,24,24^FDQ (24x24): Medium proportional header^FS\
         ^FO40,656^ARN,35,31^FDR (35x31): Large label title^FS\
         ^FO40,696^ASN,40,40^FDS (40x40): Prominent route^FS\
         \
         ^FO40,750^A0N,20,20^FDCUSTOM TRUETYPE — FontManager::register_font_bytes (ID 'L')^FS\
         ^FO40,774^GB833,2,2^FS\
         {custom_font_line}\
         \
         ^FO40,860^GB833,112,2,B,2^FS\
         ^FO58,876^A0N,19,19^FH^FDUNICODE PARITY — UTF-8 (_5ECI28) + /ToUnicode UTF-16BE CMap^FS\
         ^FO58,908^A0N,38,38^FD€ 125.00 | Ł Ω Ñ | áéíóú^FS\
         ^XZ"
    )
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut font_manager = FontManager::default();
    let lato_raw_bytes: Option<usize> = if Path::new(LATO_PATH).exists() {
        let bytes = std::fs::read(LATO_PATH)?;
        let raw_len = bytes.len();
        font_manager.register_font_bytes("Lato", bytes, 'L', 'L')?;
        Some(raw_len)
    } else {
        println!(
            "Note: {LATO_PATH} not found — run `bash examples/fonts/download_fonts.sh` to showcase custom TrueType subsetting."
        );
        None
    };

    let zpl = build_zpl(lato_raw_bytes.is_some());
    let mut engine = ZplEngine::new(
        &zpl,
        Unit::Inches(4.5),
        Unit::Inches(5.0),
        Resolution::Dpi203,
    )?;
    engine.set_fonts(Arc::new(font_manager));

    let vars = HashMap::new();

    let t_png = Instant::now();
    let png_bytes = engine.render(PngBackend::new(), &vars)?;
    let png_elapsed = t_png.elapsed();
    let png_path = "examples/05_custom_fonts_and_unicode.png";
    std::fs::write(png_path, &png_bytes)?;

    let t_pdf = Instant::now();
    let pdf_bytes = engine.render(
        PdfNativeBackend::new().with_title("ZPL-Forge Custom Fonts & Unicode Parity"),
        &vars,
    )?;
    let pdf_elapsed = t_pdf.elapsed();
    let pdf_path = "examples/05_custom_fonts_and_unicode.pdf";
    std::fs::write(pdf_path, &pdf_bytes)?;

    println!(
        "PNG: {png_path} ({} bytes, {:.2} ms)",
        png_bytes.len(),
        png_elapsed.as_secs_f64() * 1000.0
    );
    println!(
        "PDF: {pdf_path} ({} bytes, {:.2} ms)",
        pdf_bytes.len(),
        pdf_elapsed.as_secs_f64() * 1000.0
    );
    if let Some(raw_len) = lato_raw_bytes {
        let savings_pct = (1.0 - (pdf_bytes.len() as f64 / raw_len as f64)) * 100.0;
        println!(
            "Subsetting (Lato.ttf): {:.1} KB raw -> {:.1} KB total PDF ({savings_pct:.1}% smaller than raw font alone)",
            raw_len as f64 / 1024.0,
            pdf_bytes.len() as f64 / 1024.0,
        );
    }
    Ok(())
}
