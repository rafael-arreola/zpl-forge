//! Vector shapes, `^FR` reverse-print compositing, bitmaps, and custom color extensions.
//!
//! Renders a `4.0 × 4.5 in` showcase label at `203 DPI` (`812 × 913 px`) to both
//! `examples/04_shapes_and_color.png` and `examples/04_shapes_and_color.pdf`.
//!
//! Showcases:
//! - Row 1: `^GB` hollow boxes with rounded corners (`r = 0, 4, 8`), white-on-black box (`color='W'`), and thick border box.
//! - Row 2: `^GC` odd-diameter hollow circle (`79`) & filled circle (`80`), `^GE` wide & tall ellipses, and `^GD` diagonals (`'R'` & `'L'`).
//! - Row 3: `^FR` reverse-print text & Code 128 barcode inside a dark `^GB`, plus `^FR` text centered inside a filled `^GC`.
//! - Row 4: `~DG` + `^XG` 4× magnified monochrome icon, `^GLC#1D4ED8` / `^GTC#B91C1C` custom RGB colors, and `^GIC` inline 48×48 color Base64 PNG badge.
//!
//! Run with:
//! ```sh
//! cargo run --release --example 04_shapes_and_color
//! ```

use std::collections::HashMap;
use std::time::Instant;

use zpl_forge::forge::pdf_native::PdfNativeBackend;
use zpl_forge::forge::png::PngBackend;
use zpl_forge::{Resolution, Unit, ZplEngine};

/// Valid 396-byte 48×48 RGBA PNG badge embedded inline for `^GIC`.
const BADGE_PNG_B64: &str = "iVBORw0KGgoAAAANSUhEUgAAADAAAAAwCAYAAABXAvmHAAABU0lEQVR42u2aSw6CMBBAy4Qt7kzkSl5Ij4AX8ko1cScH0BWmqaXz6d+0SyjhvSmlUwaleivbBkqn0+X1LgH3uB2GIIFS4BwRqB0eY4Ha4TEmaAHexwatwO8xQuuvUWgp+i7W/xmBLtAFukD5ppdJ6WViXTPWAt7kCOxFnCM0loz2fF2dsPN1rU9gAzXhQuGTC9jRxh4TLnwyAVe0U8BHF8DAY8OLBfQyfW/qe0xSw4sENghKtFPDs9cB6YKTCp4t4LopJpUSXrQScyRSw4tTCYpEDvigXMgnkQteKePTonRTT5nYFHh9Pv5ed38q7HNjcDaKwUnhfcejp9N7kCHw1PPR9gM2bAx4Sr+ouRBnolLhzf6uOdE39V2gCzAKalEnvGeRwvqbrEVHgCrh6wfcsmZuCfu8zQiS2mwuCQzeWyeurWKzF1gIqZLXUOhu/leD3kq3D7QRt5ysVEZ6AAAAAElFTkSuQmCC";

/// 16×16 monochrome warehouse shield/diamond icon (2 bytes/row × 16 rows = 32 bytes).
const ICON_16X16_HEX: &str = concat!(
    "FFFF", "8001", "9FF9", "9009", "9189", "93C9", "97E9", "9E79", "9E79", "97E9", "93C9", "9189",
    "9009", "9FF9", "8001", "FFFF",
);

fn build_zpl() -> String {
    format!(
        "^XA\
         ^CI28\
         ~DGR:ICON.GRF,32,2,{icon}\
         \
         ^FO18,18^GB776,877,3^FS\
         ^FO18,18^GB776,64,64^FS\
         ^FR^FO36,36^A0N,30,30^FDShapes, Reversals & Color Extensions^FS\
         \
         ^FO34,94^A0N,20,20^FH^FDROW 1  _5EGB Graphic Boxes (hollow rounded, W border, thick)^FS\
         ^FO34,118^GB744,2,2^FS\
         \
         ^FO44,132^GB110,96,4,B,0^FS\
         ^FO44,238^A0N,18,18^FB110,1,0,C,0^FH^FD_5EGB r=0^FS\
         \
         ^FO184,132^GB110,96,4,B,4^FS\
         ^FO184,238^A0N,18,18^FB110,1,0,C,0^FH^FD_5EGB r=4^FS\
         \
         ^FO324,132^GB110,96,4,B,8^FS\
         ^FO324,238^A0N,18,18^FB110,1,0,C,0^FH^FD_5EGB r=8^FS\
         \
         ^FO464,132^GB136,96,96,B,2^FS\
         ^FO482,150^GB100,60,4,W,2^FS\
         ^FO464,238^A0N,18,18^FB136,1,0,C,0^FH^FD_5EGB color='W'^FS\
         \
         ^FO630,132^GB128,96,18,B,3^FS\
         ^FO630,238^A0N,18,18^FB128,1,0,C,0^FH^FD_5EGB t=18, r=3^FS\
         \
         ^FO34,274^A0N,20,20^FH^FDROW 2  _5EGC Circles, _5EGE Ellipses & _5EGD Diagonals^FS\
         ^FO34,298^GB744,2,2^FS\
         \
         ^FO48,324^GC79,5,B^FS\
         ^FO36,424^A0N,18,18^FB103,1,0,C,0^FH^FD_5EGC d=79^FS\
         \
         ^FO164,324^GC80,80,B^FS\
         ^FO154,424^A0N,18,18^FB100,1,0,C,0^FH^FD_5EGC fill 80^FS\
         \
         ^FO284,330^GE124,68,4,B^FS\
         ^FO284,424^A0N,18,18^FB124,1,0,C,0^FH^FD_5EGE wide^FS\
         \
         ^FO446,314^GE66,102,4,B^FS\
         ^FO428,424^A0N,18,18^FB102,1,0,C,0^FH^FD_5EGE tall^FS\
         \
         ^FO552,316^GD96,96,6,B,R^FS\
         ^FO552,424^A0N,18,18^FB96,1,0,C,0^FH^FD_5EGD 'R'^FS\
         \
         ^FO676,316^GD96,96,6,B,L^FS\
         ^FO676,424^A0N,18,18^FB96,1,0,C,0^FH^FD_5EGD 'L'^FS\
         \
         ^FO34,462^A0N,20,20^FH^FDROW 3  _5EFR Reverse Print (text, barcode & filled circle)^FS\
         ^FO34,486^GB744,2,2^FS\
         \
         ^FO44,504^GB468,136,136,B,2^FS\
         ^FR^FO44,518^A0N,26,26^FB468,1,0,C,0^FH^FD_5EFR WHITE-ON-BLACK TEXT & BARCODE^FS\
         ^FO160,556^BY2,2,56^FR^BCN,56,N,N,N^FDREV-128^FS\
         ^FO44,648^A0N,18,18^FB468,1,0,C,0^FH^FD_5EFR text & _5EBC inside filled _5EGB^FS\
         \
         ^FO578,504^GC136,136,B^FS\
         ^FR^FO578,546^A0N,26,26^FB136,1,0,C,0^FDREVERSE^FS\
         ^FR^FO578,578^A0N,22,22^FB136,1,0,C,0^FH^FD_5EGC 136^FS\
         ^FO546,648^A0N,18,18^FB200,1,0,C,0^FH^FD_5EFR inside filled _5EGC^FS\
         \
         ^FO34,686^A0N,20,20^FH^FDROW 4  _7EDG/_5EXG Bitmap, _5EGLC/_5EGTC RGB Colors & _5EGIC Inline PNG^FS\
         ^FO34,710^GB744,2,2^FS\
         \
         ^FO66,736^XGR:ICON.GRF,4,4^FS\
         ^FO34,828^A0N,18,18^FB128,1,0,C,0^FH^FD_7EDG + _5EXG 4x^FS\
         ^FO34,850^A0N,15,15^FB128,1,0,C,0^FD(16x16 mono)^FS\
         \
         ^GLC#1D4ED8\
         ^FO206,728^GB122,82,8,B,4^FS\
         ^FO244,746^GC46,6,B^FS\
         ^GLC#000000\
         ^FO184,828^A0N,18,18^FB166,1,0,C,0^FH^FD_5EGLC#1D4ED8^FS\
         ^FO184,850^A0N,15,15^FB166,1,0,C,0^FD(shape/line RGB)^FS\
         \
         ^GTC#B91C1C\
         ^FO374,734^A0N,38,38^FB164,1,0,C,0^FDALERT^FS\
         ^FO374,778^A0N,22,22^FB164,1,0,C,0^FDRGB #B91C1C^FS\
         ^GTC#000000\
         ^FO374,828^A0N,18,18^FB164,1,0,C,0^FH^FD_5EGTC#B91C1C^FS\
         ^FO374,850^A0N,15,15^FB164,1,0,C,0^FD(text RGB)^FS\
         \
         ^FO614,724^GIC90,90,{badge}^FS\
         ^FO564,828^A0N,18,18^FB190,1,0,C,0^FH^FD_5EGIC 48x48 PNG^FS\
         ^FO564,850^A0N,15,15^FB190,1,0,C,0^FD(inline Base64, 90x90)^FS\
         ^XZ",
        icon = ICON_16X16_HEX,
        badge = BADGE_PNG_B64,
    )
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let zpl = build_zpl();
    let engine = ZplEngine::new(
        &zpl,
        Unit::Inches(4.0),
        Unit::Inches(4.5),
        Resolution::Dpi203,
    )?;
    let vars = HashMap::new();

    let t_png = Instant::now();
    let png_bytes = engine.render(PngBackend::new(), &vars)?;
    let png_elapsed = t_png.elapsed();
    let png_path = "examples/04_shapes_and_color.png";
    std::fs::write(png_path, &png_bytes)?;

    let t_pdf = Instant::now();
    let pdf_bytes = engine.render(
        PdfNativeBackend::new().with_title("ZPL-Forge Shapes, Reversals & Color Extensions"),
        &vars,
    )?;
    let pdf_elapsed = t_pdf.elapsed();
    let pdf_path = "examples/04_shapes_and_color.pdf";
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
    Ok(())
}
