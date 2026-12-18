# ZPL-Forge Examples & Visual Showcase

Runnable examples, release-mode timings, and visual previews for `zpl-forge`. Only the lightweight PNG previews embedded here and in [`README.md`](../README.md) are tracked in Git; generated PDFs and Labelary diff outputs are excluded via `.gitignore`.

## Showcase Modules

Generated via `cargo run --release --example zpl_showcase` (Apple M1 Max, release mode):

| Module | Preview | PNG Time | Native PDF Time | Highlights |
| :--- | :---: | :---: | :---: | :--- |
| **1. Shipping Label** | <img src="showcase_01_shipping.png" width="220" alt="Shipping Label" /> | `4.45 ms` | `0.51 ms` | Logistics layout, `^FB` wrapping, `^GB` boxes, Code 128 |
| **2. Barcode Gallery** | <img src="showcase_02_barcodes.png" width="220" alt="Barcode Gallery" /> | `19.54 ms` | `1.51 ms` | Multi-column gallery across 1D & 2D symbologies (incl. `^BF` MicroPDF417 & `^BK` Codabar) |
| **3. Graphics & Color** | <img src="showcase_03_graphics.png" width="220" alt="Graphics and Color" /> | `104.12 ms` | `52.28 ms` | `^GF` monochrome bitmap, `^GIC` Base64 color image, `^GTC`/`^GLC` styling |
| **4. Logic & Custom Fonts** | <img src="showcase_04_logic_and_fonts.png" width="220" alt="Logic and Custom Fonts" /> | `8.20 ms` | `0.61 ms` | `{{var}}` templating, `^IFC` conditions, `^GC`/`^GE`/`^GD` shapes, custom TTF subsetting |
| **5. Multi-Page Batch** | *(PDF generated locally)* | — | `186.63 ms` | 1,000-page `showcase_05_multi_page.pdf` (`1.95 MB`, `0.187 ms/page`) with XObject deduplication |

### Custom Fonts Gallery (`examples/custom_fonts.rs`)

<img src="custom_fonts_output.png" width="380" alt="Custom Fonts Output" />

To download the sample TTF files and regenerate this preview:

```bash
bash examples/fonts/download_fonts.sh
cargo run --release --example custom_fonts
```

## Running Examples & Parity Tools

```bash
# 1. Regenerate all showcase PNGs and PDFs locally
cargo run --release --example zpl_showcase

# 2. Run the visual comparison example
cargo run --release --example zpl_comparison

# 3. Generate Labelary parity report (output_comparisons/parity_report.md, gitignored)
python3 tools/parity.py --report
```

## Minimal Code Snippets

### Zero-Copy Variables & Reusable Backend (`render_with`)

```rust
use zpl_forge::forge::png::PngBackend;
use zpl_forge::{Resolution, Unit, ZplEngine, ZplForgeBackend};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let zpl = "^XA^FO50,50^A0N,40,40^FDOrder {{ID}} - {{NAME}}^FS^XZ";
    let engine = ZplEngine::new(zpl, Unit::Inches(4.0), Unit::Inches(2.0), Resolution::Dpi203)?;

    let mut backend = PngBackend::new().fast();
    engine.render_with(&mut backend, &[("ID", "1001"), ("NAME", "Ana")])?;
    let png = backend.finalize()?;
    std::fs::write("order.png", png)?;
    Ok(())
}
```

### Custom Color Extensions (`^GIC`, `^GLC`, `^GTC`) & Official ZPL Export

```rust
use zpl_forge::{render_pdf, render_png, to_official_zpl_with};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let zpl = r#"
        ^XA
        ^GLC#FF5733
        ^FO50,50^GB200,100,5^FS
        ^GTC#2E86C1
        ^CF0,40
        ^FO70,80^FDHello {{TARGET}}^FS
        ^XZ
    "#;

    let _png = render_png(zpl)?;
    let _pdf = render_pdf(zpl)?;
    let _official_zpl = to_official_zpl_with(zpl, &[("TARGET", "World")])?;
    Ok(())
}
```

### Custom TTF/OTF Font with Automatic PDF Subsetting

```rust
use std::collections::HashMap;
use std::sync::Arc;
use zpl_forge::forge::pdf_native::PdfNativeBackend;
use zpl_forge::{FontManager, Resolution, Unit, ZplEngine};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut font_manager = FontManager::default();
    let font_bytes = std::fs::read("examples/fonts/Lato.ttf")?;
    font_manager.register_font_bytes("Lato", font_bytes, 'L', 'L')?;

    let zpl = "^XA^FO50,50^ALN,50,50^FDLato Subsetted PDF^FS^XZ";
    let mut engine = ZplEngine::new(zpl, Unit::Inches(4.0), Unit::Inches(2.0), Resolution::Dpi203)?;
    engine.set_fonts(Arc::new(font_manager));

    let pdf_bytes = engine.render(PdfNativeBackend::new(), &HashMap::new())?;
    std::fs::write("lato.pdf", pdf_bytes)?;
    Ok(())
}
```
