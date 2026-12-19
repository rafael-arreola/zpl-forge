# ZPL-Forge

A fast, memory-safe, pure-Rust ZPL (Zebra Programming Language) parser, transpiler, and renderer. It converts ZPL II code into adaptive PNG images, native subsetted vector PDFs with full Unicode support, or normalized official ZPL II output.

[![Crates.io](https://img.shields.io/crates/v/zpl-forge.svg)](https://crates.io/crates/zpl-forge)
[![Docs.rs](https://docs.rs/zpl-forge/badge.svg)](https://docs.rs/zpl-forge)

## The Purpose

ZPL-Forge replaces brittle manual PDF layout code for **shipping labels, delivery receipts, warehouse tags, and tickets**. Write a ZPL template once (with optional `{{variables}}` and `^IFC` conditions), inspect or transform it programmatically with `ZplDocument`, and render to PNG, vector PDF, or clean ZPL II.

## The Results

|                              Shipping Label (`01_shipping_label.rs`)                               |                            Shapes, Reversals & Color (`04_shapes_and_color.rs`)                            |
| :---------------------------------------------------------------------------------------------------: | :----------------------------------------------------------------------------------------------------------: |
| <img src="https://raw.githubusercontent.com/rafael-arreola/zpl-forge/main/examples/01_shipping_label.png" width="300" alt="Shipping Label" /> | <img src="https://raw.githubusercontent.com/rafael-arreola/zpl-forge/main/examples/04_shapes_and_color.png" width="300" alt="Shapes, Reversals and Color Extensions" /> |

See [**Visual Documentation (`examples/EXAMPLES.md`)**](https://github.com/rafael-arreola/zpl-forge/blob/main/examples/EXAMPLES.md) for all six standalone, self-contained examples (`01_shipping_label.rs` through `06_batch_multipage_pdf.rs`) and their rendered previews.

## Performance & Memory Efficiency

> **Benchmark Environment:** Measured locally on a **Mac Studio (Apple M1 Max, macOS)** in release mode (`cargo run --release --example <name>`).

- **Single-Label Render Times (embedded fonts cached via `OnceLock<Arc<FontManager>>`):**
  - **Shipping Label (`01_shipping_label`):** PNG **12.19 ms** (`70 KB`) | Native PDF **1.11 ms** (`16 KB`)
  - **19-Symbology Barcode Gallery (`02_barcodes_gallery`):** PNG **20.90 ms** (`71 KB`) | Native PDF **3.29 ms** (`30 KB`)
  - **Templates & Logic (`03_templates_and_logic`):** Fast PNG **2.26 ms** (`73 KB`) | Native PDF **0.94 ms** (`11 KB`)
  - **Shapes & Color (`04_shapes_and_color`):** PNG **22.16 ms** (`97 KB`) | Native PDF **1.52 ms** (`14 KB`)
  - **Fonts & Unicode (`05_custom_fonts_and_unicode`):** PNG **17.58 ms** (`96 KB`) | Native PDF **2.06 ms** (`33 KB` with subsetted `Lato.ttf`)
- **Massive Bulk Batching (`06_batch_multipage_pdf`):**
  - **1,000-Page Vector PDF (`render_pages` + shared `^GF` icon):** **453.90 ms** total (**0.454 ms/page**, **2,203 pages/sec**, **2.54 MB**) with `ImageXObject` deduplication.
- **PDF Font Subsetting (Type0 / CIDFont Identity-H via `subsetter`):**
  - Embedded `TeXGyreHerosCn-Bold.otf` (133 KB raw / 63 KB zlib) → **2.7 KB** total PDF (**-97.9%**)
  - Custom `Lato.ttf` (657 KB raw / 337 KB zlib) → **6.4 KB** total PDF (**-99.0%**)
- **Adaptive Monochrome PNG Canvas:** Starts as 1 byte/pixel `GrayImage` (`L8`, **66% less RAM** than RGB) and lazily promotes to `RgbImage` only when non-grayscale colors are drawn. Use `PngBackend::new().fast()` for ultra-low-latency previews (~**1.27 ms**).
- **Reusable Buffers:** Pass `&mut backend` to `ZplEngine::render_with` to reuse canvas and PDF buffers across high-throughput worker loops without reallocating per label.

## Installation

Add this to your `Cargo.toml`:

```toml
[dependencies]
zpl-forge = "0.4.0"
```

### Cargo Features

| Feature             | Default | Enables                                                                                                           |
| :------------------ | :-----: | :---------------------------------------------------------------------------------------------------------------- |
| `png`               |   ✅    | `PngBackend` adaptive raster output (`image`, `imageproc`, `rxing`, `base64`)                                     |
| `pdf`               |   ✅    | `PdfNativeBackend` vector output with Type0 font subsetting (`lopdf`, `subsetter`, `flate2`, `image`, `rxing`, `base64`) |
| `extended-barcodes` |   ✅    | Pure-Rust `bwipp-rs` encoders for `^BD`, `^BR`, `^BF`, `^BB`, `^B4`, `^BT`, and ISO-exact `^BQ`/`^B7` defaults    |
| `tracing`           |   ❌    | Internal debug logging via the `tracing` crate                                                                    |

Disable defaults if you only need a minimal footprint:

```toml
[dependencies]
zpl-forge = { version = "0.4.0", default-features = false, features = ["pdf"] }
```

## Quick Start

### 1. Render to PNG

```rust
use std::collections::HashMap;
use zpl_forge::{PngBackend, Resolution, Unit, ZplEngine};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let zpl = "^XA^FO50,50^A0N,50,50^FDHello World^FS^XZ";
    let engine = ZplEngine::new(zpl, Unit::Inches(4.0), Unit::Inches(4.0), Resolution::Dpi203)?;

    // Use `PngBackend::new().fast()` for faster encoding at slightly larger file size.
    let png_bytes = engine.render(PngBackend::new(), &HashMap::new())?;
    std::fs::write("label.png", png_bytes)?;
    Ok(())
}
```

### 2. Render to Native Vector PDF

Outputs selectable, searchable vector PDFs with full Unicode support, kerning (`TJ`), font subsetting, and `ImageXObject` deduplication.

```rust
use std::collections::HashMap;
use zpl_forge::{PdfNativeBackend, Resolution, Unit, ZplEngine};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let zpl = "^XA^FO50,50^A0N,50,50^FDSelectable Text € Ł Ω Ñ^FS^XZ";
    let engine = ZplEngine::new(zpl, Unit::Inches(4.0), Unit::Inches(4.0), Resolution::Dpi203)?;

    let pdf_bytes = engine.render(PdfNativeBackend::new(), &HashMap::new())?;
    std::fs::write("label.pdf", pdf_bytes)?;
    Ok(())
}
```

## Templating, Inspection & ZPL Editing

### Zero-Copy Variable Injection (`VariableResolver`)

Templates pre-compile `{{variable}}` segments once at `ZplEngine::new()`. Use `render_resolved` or `render_with` with any `VariableResolver` (`HashMap`, `BTreeMap`, `&[(&str, &str)]`, `()` for fixed labels, or `FnResolver`). Configure missing variables with `MissingVariablePolicy::{KeepLiteral, Empty, Error}`.

```rust
use zpl_forge::{
    MissingVariablePolicy, PngBackend, Resolution, Unit, ZplEngine, ZplForgeBackend,
};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let zpl = "^XA^FO50,50^A0N,50,50^FDHello {{NAME}}^FS^XZ";
    let engine = ZplEngine::new(zpl, Unit::Inches(4.0), Unit::Inches(2.0), Resolution::Dpi203)?
        .with_missing_variable_policy(MissingVariablePolicy::Error);

    assert_eq!(engine.variables(), vec!["NAME".to_string()]);
    let vars = [("NAME", "ZPL-Forge")];

    let mut backend = PngBackend::new().fast();
    engine.render_with(&mut backend, &vars)?;
    let png_bytes = backend.finalize()?;
    std::fs::write("hello.png", png_bytes)?;
    Ok(())
}
```

### Conditional Rendering (`^IFC`)

Conditionally render fields based on variables (works with or without a trailing comma):

- `^IFCvar,value` / `^IFCvar==value` — equality
- `^IFCvar!=value` — inequality
- `^IFCvar` — non-empty (truthy)
- `^IFC!var` — missing or empty (falsy)

### Introspection & Programmatic ZPL Editing (`ZplDocument`)

```rust
use zpl_forge::{to_official_zpl_with, Resolution, Unit, ZplDocument, ZplEngine};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let zpl = "^XA^FO50,50^A0N,40,40^FDOrder {{ID}}^FS^XZ";

    // Inspect template variables & diagnostics
    let engine = ZplEngine::new(zpl, Unit::Inches(4.0), Unit::Inches(2.0), Resolution::Dpi203)?;
    let _vars = engine.variables();
    let _diags = engine.diagnostics();

    // Format, minify, shift origin, or rescale DPI without brittle regexes
    let mut doc = ZplDocument::parse(zpl)?;
    doc.shift(10, 20);
    doc.rescale_dpi(203.0, 300.0);
    let _pretty = doc.format_pretty();

    // Transpile custom extensions (^GIC, ^GLC, ^GTC, ^IFC) to standard ZPL II
    let official = to_official_zpl_with(zpl, &[("ID", "42")])?;
    assert!(official.contains("Order 42"));
    Ok(())
}
```

### Multi-Page PDF Batching (`render_pages`)

Concatenate multiple `^XA...^XZ` blocks in one input or parse a single template once and call `render_pages` with a slice of variable resolvers. Static `^GF` and `^GIC` images are deduplicated into shared PDF `ImageXObject`s. (`PngBackend::new_page` returns an explicit error on multi-page calls instead of silently overdrawing.)

## Custom Fonts

ZPL-Forge ships with four freely distributable, zero-system-dependency fonts in [`src/assets/`](src/assets/):

| Font                  | ZPL identifiers | Role                                                            | License           |
| :-------------------- | :-------------- | :-------------------------------------------------------------- | :---------------- |
| **TeX Gyre Heros Cn** | `0`–`9`, `P`–`V`| Scalable condensed sans (`^A0`, `^CF0`) & proportional `P`–`V`  | GUST Font License |
| **Iosevka Term Slab** | `A`–`Z` (other) | Monospace / bitmap-font emulation (`A`–`D`, `F`, `G`)           | SIL OFL 1.1       |
| **OCR-B**             | `E`             | Machine-readable standard (Zebra `E`)                           | Free (Schwarz)    |
| **OCR-A**             | `H`             | Industrial OCR standard (Zebra `H`)                             | BSD-3-Clause      |

Register custom static TrueType (`.ttf`) or OpenType (`.otf`) fonts via `FontManager::register_font_bytes`, `register_font_file`, or `register_font`, then attach `Arc<FontManager>` with `engine.with_fonts(...)` (builder) or `engine.set_fonts(...)` (mutator). Custom fonts are subsetted into PDFs (`CIDFontType2` for TrueType, `CIDFontType0C` for CFF/OTF) with full Unicode `/ToUnicode` CMaps.

- **Bitmap vs scalable identifiers:** `A`–`H` emulate Zebra's dot-matrix bitmap magnification (font `B` is uppercase-only), `P`–`V` use proportional condensed sans sizing, and `0`–`9` / `I`–`O` / `W`–`Z` are fully scalable. Register brand fonts on scalable identifiers (`0`–`9`, `I`–`O`, `W`–`Z`).
- **Variable fonts:** export static instances per weight (e.g., via `fonttools varLib.instancer`) before registering.

See [`examples/05_custom_fonts_and_unicode.rs`](https://github.com/rafael-arreola/zpl-forge/blob/main/examples/05_custom_fonts_and_unicode.rs) for a standalone custom-font and Unicode demo (it runs out of the box with embedded fonts and loads `examples/fonts/Lato.ttf` when present). Running `bash examples/fonts/download_fonts.sh` is optional and only needed to showcase `Lato.ttf` locally; the test suite runs offline without downloads.

## Supported ZPL II Commands

### Barcodes (28 / 28 Standard ZPL II Symbologies)

| Command       | Symbology              | Notes                                                                  |
| :------------ | :--------------------- | :--------------------------------------------------------------------- |
| `^B0` / `^BO` | Aztec Code             | Compact (`101..104`), Full (`201..232`), ECC `%`, `^FR`                |
| `^B1`         | Code 11                | Native encoder, 1 or 2 Mod-11 check digits, `^BY` ratio                |
| `^B2`         | Interleaved 2 of 5     | Mod-10 check digit (`e=Y`), odd-length zero padding                    |
| `^B3`         | Code 39                | Mod-43 check digit (`e=Y`) in bars and HRI                             |
| `^B4`         | Code 49                | Stacked 2D (`extended-barcodes`)                                       |
| `^B5`         | PLANET                 | Native 5-bar postal encoder, Mod-10 check digit                        |
| `^B7`         | PDF417                 | `columns`, `rows`, `truncate`, ISO-exact defaults (`extended-barcodes`)|
| `^B8`         | EAN-8                  | Extended guard bars, split HRI, auto check digit                       |
| `^B9`         | UPC-E                  | 10-digit UPC-A compression, extended guard bars, split HRI             |
| `^BA`         | Code 93                | Standard encoder                                                       |
| `^BB`         | CODABLOCK-F            | Stacked rows with configurable columns (`extended-barcodes`)           |
| `^BC`         | Code 128 / GS1-128     | Native encoder: modes `N`/`U`/`A`/`D`, inline `>5`..`>9`, `>:`, `>;`, `>>` |
| `^BD`         | UPS MaxiCode           | Hexagonal grid + concentric bullseye rings (`extended-barcodes`)       |
| `^BE`         | EAN-13                 | Extended guard bars, split HRI, auto check digit                       |
| `^BF`         | MicroPDF417            | Modes `0..33` (`extended-barcodes`)                                    |
| `^BI`         | Industrial 2 of 5      | Native encoder, exact `^BY` ratio                                      |
| `^BJ`         | Standard 2 of 5        | Native encoder, exact `^BY` ratio                                      |
| `^BK`         | ANSI Codabar           | Exact ZPL II order `o,e,h,f,g,k,l`, start/stop guards, Mod-16 check    |
| `^BL`         | LOGMARS                | Code 39 with mandatory Mod-43 check digit                              |
| `^BM`         | MSI                    | Native encoder, honors `e` (print check digit in HRI)                  |
| `^BP`         | Plessey                | Native encoder, 8-bit CRC, 2:1 3-module bars                           |
| `^BQ`         | QR Code                | ECC `L`/`M`/`Q`/`H`, masks `0..7` + ISO-exact auto mask via `extended-barcodes` (`bwipp-rs`) when `mask` is omitted, manual modes |
| `^BR`         | GS1 DataBar (RSS)      | Types `1..12` + composite CCA/CCB (`extended-barcodes`)                |
| `^BS`         | UPC/EAN Extensions     | Native 2- and 5-digit add-on encoder                                   |
| `^BT`         | TLC39                  | Native composite of Code 39 + MicroPDF417 (`extended-barcodes`)        |
| `^BU`         | UPC-A                  | Extended guard bars, split HRI, `print_check_digit`                    |
| `^BX`         | Data Matrix (ECC 200)  | 8 params, square (`a=1` default) / rect (`a=2`), GS1 `_1` / `_dNNN`    |
| `^BZ`         | POSTNET                | Native 5-bar postal encoder, integer-rounded dot pitch                 |

> **Breaking changes in `0.3.2`:** `^BB` is now **CODABLOCK-F** and **ANSI Codabar** is **`^BK`** (matching the official Zebra ZPL II specification), `ZplForgeBackend::setup_font_manager` takes `Arc<FontManager>`, and `ZplError` is marked `#[non_exhaustive]`.
>
> **Upcoming major release (`1.0`) API updates:** `PngBackend` and `PdfNativeBackend` are re-exported directly at the crate root (`zpl_forge::PngBackend`, `zpl_forge::PdfNativeBackend`), replacing wildcard `engine::*` exports with explicit SemVer re-exports. `ZplEngine::with_fonts` provides builder-style font attachment, `forge::barcodes` is now `pub(crate)`, and `ZplForgeBackend` is streamlined to 13 methods taking `TextDraw`, `ShapeStyle`, `BarcodeDraw`, and `BarcodeSpec` (with pre-parsed `Option<[u8; 3]>` RGB colors). Public enums, configs, options, draw descriptors, and diagnostics are marked `#[non_exhaustive]` for forward-compatible evolution.

### Layout, Text, Graphics & Control

| Command            | Name                | Notes                                                                          |
| :----------------- | :------------------ | :----------------------------------------------------------------------------- |
| `^A` / `^A@` / `^CF` | Font selection    | Per-field `^A` scoped to `^FS`, persistent `^CF` default (`'A'`), font by name |
| `^BY`              | Barcode defaults    | Module width, wide:narrow ratio, default height                                |
| `^CI`              | Character encoding  | `^CI0`, `^CI27` (CP1252), `^CI28` (UTF-8), optional remap pairs                |
| `^FB`              | Field Block         | `L`/`C`/`R`/`J` justification, signed `line_spacing`, `indent`, `\&`, rotations |
| `^FD` / `^FV`      | Field Data          | Static text, `{{vars}}`, variable data (`^FV`)                                 |
| `^FH`              | Field Hex Escape    | Static-literal hex decoding without double-decoding substituted `{{vars}}`     |
| `^FO` / `^FT`      | Field Origin/Typeset| Supports optional `z` justification; `^FT` anchors to baseline / object bottom |
| `^FR` / `^LR`      | Reverse Print       | Idempotent `^FR` XOR `^LR`; PDF uses `/BM /Difference` transparency group      |
| `^FS` / `^FX`      | Separator / Comment | Mid-field `^FX comment^FS` does not prematurely flush active fields            |
| `^FW`              | Default Orientation | Sets default `N`/`R`/`I`/`B` rotation                                          |
| `^GB` / `^GC` / `^GD` / `^GE` | Graphic shapes | Hollow transparent rings, exact rounding, white borders, odd `^GC`, exact `^GD` |
| `^GF` / `~DG` / `^DG` / `^XG` | Bitmaps       | `A` (ASCII hex/RLE), `B` (binary), `:B64:`, `:Z64:` (zlib+CRC16), graphic store/recall |
| `^LH` / `^LL` / `^PW` | Label metrics    | Label Home offset, Length & Print Width metadata                               |
| `^PQ` / `^SN`      | Print / Serialize   | Parsed cleanly for ZPL round-trip & editing                                    |
| `^XA` / `^XZ`      | Format Start / End  | Full multi-label state isolation                                               |
| `~XX`              | Control commands    | `~DG` parsed; unknown `~` commands recorded as diagnostics without failing     |

## Custom Extensions

| Command | Name         | Description                                                                                 |
| :------ | :----------- | :------------------------------------------------------------------------------------------ |
| `^GIC`  | Custom Image | `w,h,data` — Base64 PNG/JPEG image; transpiled to monochrome `^GFA` (Threshold/Dither) by `to_official_zpl` |
| `^GLC`  | Line Color   | `#RRGGBB` — Custom RGB stroke/fill color for graphic primitives                             |
| `^GTC`  | Text Color   | `#RRGGBB` — Custom RGB color for text fields                                                |
| `^IFC`  | Conditional  | `var`, `!var`, `var==val`, `var!=val` (with or without comma); scopes to the next `^FS`     |

## Labelary Parity

Verify scale and geometry accuracy against Labelary (`8dpmm` / 203 DPI) using the included harness:

```bash
python3 tools/parity.py --report
```

- **Original 19-case baseline:** **91.34%** avg Ink IoU (**94.88%** F1), up from 74.28%.
- **Expanded 36 measurable cases** (41 total; 5 excluded because Labelary does not render `^BR`, `^BF`, `^BB`, `^B4`, or `^BT`): **86.94%** avg Ink IoU (**91.90%** F1), **`+0,+0` shift on 34/36 cases**.
- **Exact 100.00% pixel matches:** `13_qrcode`, `14_datamatrix`, `15_pdf417`, `20_bar_widths`; shapes/graphics `27_lh_gb_round`, `37_shapes_complete`, `38a_gf_dg_xg`, `23_graphics` at **99.86%–99.88%**.
- Generated reference caches (`.parity/`) and visual diff reports (`output_comparisons/parity_report.md` + `*_comparison.png`) are excluded via `.gitignore`.

## Security & Limits

- **Page / Raster Dimensions:** Bounded to `8192 × 8192` dots/pixels.
- **`^GF` & Custom Images:** Decoded payloads capped at **10 MiB** before expansion or resizing.
- **Bounded Caches:** Shared barcode cache (`8 MiB` / 256 entries, **FIFO** eviction, storing compact `data: Box<str>` keys rather than raw base64 images), PNG `^GIC` cache (`16 MiB` / 64 entries, **LRU**, hash keys), and ZPL `^GFA` cache (`16 MiB` / 128 entries, **LRU**, hash keys).
- **PDF Unicode:** Native PDF supports full Unicode via Type0/CIDFont Identity-H + `/ToUnicode` (handles characters outside WinAnsi such as `€`, `Ł`, `Ω`, `Ñ`).
- **`tools::zpl_decode`:** Returns `ZplResult<Vec<u8>>` with strict error reporting on malformed payloads or exceeded limits.

## License

Dual-licensed under either:

- MIT License ([LICENSE-MIT](LICENSE-MIT))
- Apache License, Version 2.0 ([LICENSE-APACHE](LICENSE-APACHE))

All embedded fonts in [`src/assets/`](src/assets/) retain their own permissive licenses (GUST Font License, SIL OFL 1.1, BSD-3-Clause, and Schwarz free distribution).
