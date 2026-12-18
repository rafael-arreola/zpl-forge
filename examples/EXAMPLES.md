# ZPL-Forge Examples

Every example in this directory is **completely self-contained**: all imports, inline ZPL, rendering, file output, and timing measurements live inside a single `.rs` file with zero shared helpers or external `.zpl` assets.

Only the five lightweight PNG previews (`01`–`05`, ~410 KB total) are tracked in Git. Generated PDFs and Labelary parity reports stay excluded via `.gitignore`.

## Examples Index

Measured on a **Mac Studio (Apple M1 Max, macOS)** in release mode (`--release`):

| # | Source | Command | Preview | PNG Size / Time | PDF Size / Time | Highlights |
| :-: | :--- | :--- | :-: | :---: | :---: | :--- |
| `01` | [`01_shipping_label.rs`](01_shipping_label.rs) | `cargo run --release --example 01_shipping_label` | PNG + PDF | `70 KB` / `16.37 ms` | `16 KB` / `1.37 ms` | 4×6" logistics label, `^FR` badge, `^FB` wrap, `^BQ` QR, `^BC` GS1-128 |
| `02` | [`02_barcodes_gallery.rs`](02_barcodes_gallery.rs) | `cargo run --release --example 02_barcodes_gallery` | PNG + PDF | `71 KB` / `20.57 ms` | `30 KB` / `3.42 ms` | 19 featured symbologies of 28 supported (1D, postal, 2D, stacked, `^BD` MaxiCode, `^BF`, `^BT`) |
| `03` | [`03_templates_and_logic.rs`](03_templates_and_logic.rs) | `cargo run --release --example 03_templates_and_logic` | PNG + PDF | `73 KB` / `2.61 ms` | `11 KB` / `1.03 ms` | Zero-copy `VariableResolver`, `MissingVariablePolicy::Error`, extended `^IFC`, `ZplDocument`, `to_official_zpl_with`, `PngBackend::new().fast()` |
| `04` | [`04_shapes_and_color.rs`](04_shapes_and_color.rs) | `cargo run --release --example 04_shapes_and_color` | PNG + PDF | `97 KB` / `21.32 ms` | `15 KB` / `1.41 ms` | Hollow rounded `^GB`, odd `^GC`, `^GE`, `^GD`, `^FR` over box/circle, `~DG`/`^XG`, `^GLC`/`^GTC`, inline Base64 `^GIC` |
| `05` | [`05_custom_fonts_and_unicode.rs`](05_custom_fonts_and_unicode.rs) | `cargo run --release --example 05_custom_fonts_and_unicode` | PNG + PDF | `96 KB` / `19.06 ms` | `33 KB` / `1.98 ms` | Built-in `0`, `A`–`H`, `E` (OCR-B), `H` (OCR-A), `P`–`V`, optional `Lato.ttf` subsetting (-94.8%), full Unicode (`€ Ł Ω Ñ`) |
| `06` | [`06_batch_multipage_pdf.rs`](06_batch_multipage_pdf.rs) | `cargo run --release --example 06_batch_multipage_pdf` | PDF only | — | `2.54 MB` / `447.05 ms` | 1,000 templated pages (`0.447 ms/page`, `2,237 pages/s`), deduplicated `^GF` `ImageXObject` |

> **Optional sample fonts:** `05_custom_fonts_and_unicode.rs` runs out of the box with embedded fonts, and automatically loads `examples/fonts/Lato.ttf` when present. The test suite also passes offline using embedded fonts (and verifies `Lato.ttf` additionally when present). To fetch the optional sample open-source fonts locally, run:
>
> ```bash
> bash examples/fonts/download_fonts.sh
> ```

---

## Visual Previews & Source Links

### 1. Shipping Label — [`01_shipping_label.rs`](01_shipping_label.rs)

Complete 4×6" carrier shipping label with borders, grid dividers, inverted `^FR` priority banner and footer, wrapped `^FB` recipient address, tracking QR code (`^BQ`), and GS1-128 barcode (`^BC`).

```bash
cargo run --release --example 01_shipping_label
```

<img src="01_shipping_label.png" width="320" alt="01_shipping_label preview" />

### 2. Barcode Gallery — [`02_barcodes_gallery.rs`](02_barcodes_gallery.rs)

Balanced 2-column showcase of 19 featured ZPL II symbologies out of 28 supported: 1D and postal (`^BC`, `^B3`, `^BE`, `^BU`, `^BK`, `^BZ`, `^B5`, `^BP`, `^B2`) plus 2D and stacked (`^BQ`, `^BX`, `^B7`, `^B0`, `^BD` MaxiCode, `^BR` GS1 DataBar, `^BB` CODABLOCK-F, `^B4` Code 49, `^BF` MicroPDF417, `^BT` TLC39). Requires the default `extended-barcodes` feature.

```bash
cargo run --release --example 02_barcodes_gallery
```

<img src="02_barcodes_gallery.png" width="460" alt="02_barcodes_gallery preview" />

### 3. Templates, Logic & ZPL Editing — [`03_templates_and_logic.rs`](03_templates_and_logic.rs)

End-to-end platform workflow: `{{variables}}` bound with a zero-copy slice resolver, `MissingVariablePolicy::Error`, all four `^IFC` predicate forms (`badge`, `!unpaid`, `tier==vip`, `status!=draft`), `engine.variables()`, `engine.diagnostics()`, reusable `engine.render_with` with `PngBackend::new().fast()`, `ZplDocument` (`shift`, `rescale_dpi`, `format_pretty`), and `to_official_zpl_with`.

```bash
cargo run --release --example 03_templates_and_logic
```

<img src="03_templates_and_logic.png" width="320" alt="03_templates_and_logic preview" />

### 4. Shapes, Reversals & Color Extensions — [`04_shapes_and_color.rs`](04_shapes_and_color.rs)

Demonstrates hollow rounded `^GB` boxes, white-bordered boxes over black fills, odd-diameter `^GC` circles (`d=79`), `^GE` ellipses, `^GD` diagonals (`R`/`L`), `^FR` white-on-black text and barcodes over boxes and circles, `~DG`/`^XG` 4× magnified monochrome graphics, custom RGB colors (`^GLC`/`^GTC`), and an inline 48×48 Base64 PNG badge (`^GIC`).

```bash
cargo run --release --example 04_shapes_and_color
```

<img src="04_shapes_and_color.png" width="340" alt="04_shapes_and_color preview" />

### 5. Custom Fonts, Subsetting & Unicode — [`05_custom_fonts_and_unicode.rs`](05_custom_fonts_and_unicode.rs)

Compares scalable `^A0` (normal, condensed, wide), bitmap/OCR fonts (`A`, `B`, `D`, `E`, `F`, `H`), proportional condensed fonts (`P`–`S`), optional custom `Lato.ttf` registration on scalable identifier `'L'` (641 KB raw → 33 KB total subsetted PDF), and full Unicode rendering (`€ 125.00 | Ł Ω Ñ | áéíóú`) in both PNG and Type0/CIDFont PDF.

```bash
cargo run --release --example 05_custom_fonts_and_unicode
```

<img src="05_custom_fonts_and_unicode.png" width="340" alt="05_custom_fonts_and_unicode preview" />

### 6. High-Throughput Batch PDF — [`06_batch_multipage_pdf.rs`](06_batch_multipage_pdf.rs)

PDF-only (`--no-default-features --features pdf` supported) benchmark rendering 1,000 templated labels with a shared `^GF` warehouse icon deduplicated into a single PDF `ImageXObject`. Writes `examples/06_batch_multipage_pdf.pdf` locally (excluded from Git).

```bash
cargo run --release --example 06_batch_multipage_pdf
```

---

## Parity & Diagnostic Utilities

- [`parity_render.rs`](parity_render.rs) — batch renderer invoked by `python3 tools/parity.py --report` (generates gitignored `output_comparisons/parity_report.md` and 3-panel visual diffs).
- [`probe_qr.rs`](probe_qr.rs) — sweeps QR mask patterns `0..7` against a reference matrix.
- [`probe_aztec.rs`](probe_aztec.rs) — sweeps Aztec error-correction and layer combinations against a reference matrix.
