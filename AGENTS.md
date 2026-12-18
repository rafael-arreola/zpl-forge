## 1. Architecture and Module Boundaries

```mermaid
flowchart LR
    ZPL["ZPL II + {{vars}}"] --> AST["src/ast/ (O(1) parser and AST)"]
    TPL["src/template.rs (resolvers & diagnostics)"] --> IR
    TPL --> ZPLOUT["src/forge/zpl/ (transpile, document, gfa_cache)"]
    LIM["src/limits.rs (caps & BoundedLruCache)"] --> PNG
    LIM --> ZPLOUT
    AST --> IR["src/engine/ (state, intr, font, text_block, backend)"]
    AST --> ZPLOUT
    IR --> LAY["src/forge/layout.rs (shared geometry & RGB)"]
    IR --> BC["src/forge/barcodes/ (pub(crate), 28/28 strategies)"]
    LAY --> PNG["src/forge/png/ (mod, canvas, gic_cache, barcode)"]
    LAY --> PDF["src/forge/pdf_native/ (mod, writer, fonts, images, barcode)"]
    BC --> PNG
    BC --> PDF
```

| Module | Responsibility I will maintain | Boundary I will enforce |
| :--- | :--- | :--- |
| `src/ast/` | I will dispatch 3-byte custom commands (`^GIC`, `^GTC`, `^GLC`, `^IFC`) before `O(1)` 2-byte `^` lookup, parse `~` via `parse_tilde_command`, and treat tags and ASCII flags case-insensitively. | I will not couple rendering, `crate::forge`, or variable evaluation into the parser; I will report `column`, `offset`, and `snippet` in `ZplError::ParseError`, and I will route non-`~DG` tilde commands to `UnsupportedCommand`. |
| `src/template.rs` | I will maintain `VariableResolver`, `FnResolver`, `MissingVariablePolicy`, `IfPredicate`, `TemplatePart`, `TemplateString`, `DiagnosticSeverity`, `DiagnosticKind`, and `ZplDiagnostic`. | I will keep this module independent of `crate::forge` and rendering backends so both `src/engine/` and `src/forge/zpl/` share one contract. |
| `src/limits.rs` | I will maintain `MAX_RASTER_DIM`, `MAX_BITMAP_BYTES`, `validate_raster_dimensions`, `bitmap_size`, `parse_hex_color`, and `BoundedLruCache`. | I will reuse `BoundedLruCache` across `GicCache` and `GfaCache` rather than duplicating LRU eviction logic. |
| `src/engine/` | I will maintain `engine.rs`, `intr.rs`, `state.rs`, `font.rs`, `text_block.rs`, `diagnostics.rs`, `common.rs`, and the 13-method `ZplForgeBackend` trait in `backend.rs`. | I will allow zero `crate::forge` imports in `src/engine/` and `src/ast/`; I will keep `Arc<[u8]>` payload sharing inside the IR (`common.rs`, `intr.rs`) while acknowledging that `state.rs` holds `Vec<u8>` and the AST holds raw strings; I will keep the compile-time `Send + Sync` assertions on `ZplEngine`, `FontManager`, `FontEntry`, and `PdfFontMeta`. |
| `src/forge/layout.rs` | I will share backend-neutral geometry calculations and `resolve_shape_rgb(Option<[u8; 3]>)` between PNG and PDF. | I will pass pre-parsed `Option<[u8; 3]>` colors rather than formatting hex strings for backend re-parsing. |
| `src/forge/barcodes/` | I will keep `forge::barcodes` as `pub(crate)` with `encode` and `encode_cached`, isolating all 28 ZPL II symbologies across `native_1d.rs`, `rxing_adapter.rs`, and `extended.rs` behind `BarcodeGeometry` and `HriSplit`. | I will not move encoding logic, check-digit calculation, dispatch hashing, or HRI split math into `src/forge/png/` or `src/forge/pdf_native/`. |
| `src/forge/png/` | I will maintain `mod.rs`, `canvas.rs`, `gic_cache.rs`, and `barcode.rs` to render adaptive `L8`/`Rgb` raster output. | I will not land a geometric or parity fix in `src/forge/png/` without mirroring it in `src/forge/pdf_native/`. |
| `src/forge/pdf_native/` | I will maintain `mod.rs`, `writer.rs`, `fonts.rs`, `images.rs`, and `barcode.rs` to emit native Type0 vector PDFs with subsetted fonts. | I will not land a geometric or parity fix in `src/forge/pdf_native/` without mirroring it in `src/forge/png/`. |
| `src/forge/zpl/` | I will maintain `mod.rs`, `gfa_cache.rs`, `transpile.rs`, and `document.rs` for `to_official_zpl` serialization and structured `ZplDocument` editing. | I will not emit field commands or `UnsupportedCommand` outside the active field buffer, preserving `^IFC` ordering and scope. |
| `src/tools/mod.rs` | I will maintain graphic decoding (`AsciiHex`, `ZebraRle`, `Binary`, `B64`, `Z64`) with a `10 MiB` cap and CRC-16/XMODEM verification. | I will not return partial bitmaps for corrupt payloads or drop RLE repeat counts preceding `,` or `!`. |

## 2. Hard Safety, API, and Feature-Gate Contracts

- I will preserve `#![forbid(unsafe_code)]` in `src/lib.rs`, `#[non_exhaustive]` on `ZplError` in `src/error.rs` and on public enums, configs, options, draw descriptors, and diagnostics (`Barcode1DKind`, `MissingVariablePolicy`, `DiagnosticSeverity`, `DiagnosticKind`, `ZplDiagnostic`, `MonochromeMode`, `ZplExportOptions`, `TextDraw`, `ShapeStyle`, `BarcodeSpec`, `BarcodeDraw`, and barcode configs), and compile-time `Send + Sync` assertions on `ZplEngine` (`src/engine/engine.rs`) and `FontManager`/`FontEntry`/`PdfFontMeta` (`src/engine/font.rs`).
- I will preserve explicit root re-exports in `src/lib.rs` (including `PngBackend` and `PdfNativeBackend` behind their feature gates) instead of wildcard `pub use engine::*;`, and I will keep `ZplEngine::{to_pdf, to_png, to_zpl, to_zpl_with_options, to_zpl_pages, to_zpl_pages_with_options}` implemented in `src/lib.rs` so `src/engine/` remains strictly acyclic.
- I will keep `ZplForgeBackend` at 13 methods (`setup_page`, `new_page`, `setup_font_manager`, `reset`, `draw_text`, `draw_box`, `draw_circle`, `draw_ellipse`, `draw_diagonal`, `draw_graphic_field`, `draw_custom_image`, `draw_barcode`, `finalize`) using `TextDraw`, `ShapeStyle`, `BarcodeDraw`, and `BarcodeSpec` with pre-parsed `Option<[u8; 3]>` RGB colors, and I will keep `ZplEngine::with_fonts` alongside `ZplEngine::set_fonts`.
- I will keep `to_official_zpl`, `to_official_zpl_with_options`, and `ZplEngine::render` taking concrete `&HashMap<String, String>` so callers passing `HashMap::new()` or `.into()` do not trigger `E0283`; I will expose generic `VariableResolver` bounds only on `to_official_zpl_with`, `to_official_zpl_with_options_resolved`, `ZplEngine::render_with`, and `ZplEngine::render_resolved`.
- I will respect the graphic decoder feature gates and detection rules in `src/tools/mod.rs`: `GraphicCompression::detect` never returns `AsciiHex` (only `decode_with_strategy` selects it), `:B64:` requires `png` or `pdf`, and `:Z64:` requires `pdf` exclusively because `Cargo.toml` enables `flate2` only under `pdf`.
- I will treat `^` and `~` as unconditional delimiters because `is_cmd_delim` in `src/ast/parser/mod.rs` splits on `~`; I will therefore keep `^BX` defaulting `escape_char` to `'_'` so payloads do not collide with `~` splitting, and I will keep the comma in `^IFC` optional (`src/ast/parser/custom.rs`).
- I will keep the explicit error in `PngBackend::new_page` so `render_pages` never silently overprints multiple pages onto a single raster canvas.
- I will adopt only pure-Rust dependencies without C FFI under permissive licenses compatible with `MIT OR Apache-2.0` (`MIT`, `Apache-2.0`, `BSD-3-Clause`, `ISC`, `Zlib`, `Unicode-3.0`, `OFL-1.1`). I will not add copyleft (`GPL`, `LGPL`, `MPL`, `AGPL`) or `unknown`-licensed crates, and I will not re-enable unused features such as `imageproc/rayon`.

## 3. ZPL II Semantics and Parity Calibrations

- I will reserve `^BB` for `CODABLOCK-F` and `^BK` for `ANSI Codabar` with parameter order `o,e,h,f,g,k,l`; I must not reassign Codabar to `^BB`.
- I will separate persistent `^CF` font state (initialized to `'A'`) from per-field `^A` overrides, restoring `^CF` on every `^FS` and clearing any prior `width` whenever `^A` supplies only height.
- I will treat `^FR` as idempotent combined via `XOR` with `^LR`, propagate `reverse_print` across every symbology (including `^B0` and `^BF`), and keep `/ExtGState /GS_Diff` with `/BM /Difference` inside each PDF page's transparency `/Group` in `src/forge/pdf_native/mod.rs`.
- I will decode `^FH` escapes exclusively on static literal segments (supporting `^CI0`, `^CI27`, and `^CI28`) without double-decoding `{{var}}` substitutions, keeping `render()` and `to_zpl()` identical.
- I will anchor `^FB` with `'R'` orientation relative to `max_lines` and center `b.justification` `'C'` (`src/engine/engine.rs`; `Justification::C` lives only in private `src/ast/commons.rs`) across the full block width without shifting continuation lines by `indent`.
- I will render `^GB`, `^GC`, and `^GE` as hollow transparent rings (`f*` in PDF and ring rasterization in PNG) so they do not erase underlying ink, applying inner radius `(r / 8) * min(w - 2t, h - 2t) / 2` on `^GB`, exact odd diameters on `^GC` via `GraphicEllipse`, and parallel sweeps on both `'R'` and `'L'` diagonals in `^GD` using strict open-interior sampling (`yc = (py - y) + 0.5`).
- I will preserve these barcode encoding and geometry calibrations against Labelary:
  - I will pass omitted `^BQ` `mask` values as `u32::MAX` so `bwipp` runs ISO auto-masking when `extended-barcodes` enables it, falling back to `rxing` for explicit masks `0..=7`, whenever `extended-barcodes` disables `bwipp`, or whenever `bwipp` returns `None`.
  - I will keep `SymbolShapeHint::FORCE_SQUARE` as the `^BX` default when `aspect_ratio` equals `None` unless `columns != rows`, reserving `FORCE_RECTANGLE` for `a = 2`.
  - I will try `1` column first in `^B7` when both `columns` and `rows` equal `None`: with `extended-barcodes` active I will run `try_cols(1).or_else(|| try_cols(0))` in `bwipp` (`src/forge/barcodes/extended.rs`), falling back to `rxing`'s `(1, 1).or_else((2, 30))` (`src/forge/barcodes/rxing_adapter.rs`) only when `extended-barcodes` disables `bwipp` or `bwipp` returns `None`.
  - I will compose `^BT` TLC39 natively from `native_1d::encode_code39_bars` and `bwipp` MicroPDF417 with a `(2.0 / unit).max(1.0)` vertical gap.
  - I will scale `^B4` Code 49 uniformly by `mw` in both backends because `bwipp` bakes `rowheight=8, sepheight=1`.
  - I will emit `^BD` MaxiCode as a 30×33 `HexGrid` (`bullseye: true`, odd rows offset), ignore `symbol_number` and `total_symbols`, and preserve the hardcoded bullseye radii `[(0.63, 1.39), (2.15, 2.91), (3.67, 4.43)]` in both `src/forge/png/barcode.rs` and `src/forge/pdf_native/barcode.rs`.
  - I will compute `^BZ` and `^B5` pitch as integer dots via `round(2.4 * module_width)`, keep `industrial = false` with dedicated start/stop bars in `^BJ`, preserve 3-module 2:1 bits in `^BP`, and pass `ErrorCorrection = "0"` to `rxing` when `^B0` requests explicit layers (`101..=104` or `201..=232`).
- I will keep explicit module coordinates inside `HriSplit` for `^BE`, `^B8`, `^BU`, and `^B9` without inferring groups from guard bars in the backends; I will anchor `^BCR` bars via `barcode_anchor_x` (shifting `'R'` by `total_h - (bars_offset_y + bars_h)` and placing HRI to the left), and I will anchor `g = Y` HRI at `y` while pushing the bars downward.

## 4. Memory Budgets, Fonts, and Caching

- I will keep the four embedded fonts and license files intact under `src/assets/` (`TeXGyreHerosCn-Bold.otf` for `0`–`9` and `P`–`V`, `IosevkaTermSlab-Regular.ttf` for `A`–`D`, `F`, `G`, and remaining letters, `OCRB.otf` for `E`, and `OCRA.ttf` for `H`), loading them via `Cow::Borrowed` and `FontArc::try_from_slice` inside `FontManager::shared_default()`.
- I will preserve custom font registration via `FontManager::register_font_bytes`, `register_font_file`, `register_font`, `ZplEngine::with_fonts`, and `ZplEngine::set_fonts`, passing `Arc<FontManager>` to `ZplForgeBackend::setup_font_manager` without cloning TTF/OTF bytes across renders.
- I will preserve the bitmap and HRI metric rules in `src/engine/font.rs`: proportional `P`–`V` fonts use `em_y = cell.base_w * mag_h`, fixed `A`–`H` fonts shift by `x_offset = -0.5 * (cell.cell_w - cell.base_w) * mag_w`, `PxScale` multiplies by `px_norm = height_unscaled / units_per_em` (avoiding the 1.41× TeX Gyre / 1.25× Iosevka shortfall), font `'B'` uppercases text, and barcode HRI uses font `'A'` × `mw` with `INTERPRETATION_GAP = 6`.
- I will maintain `Type0` / `CIDFont` (`Identity-H`) subsetting in `src/forge/pdf_native/fonts.rs` and `mod.rs`: `CIDFontType2` for TrueType, `CFF ` extraction as `CIDFontType0C` for OpenType with a fallback to `/Subtype /OpenType` bumping `doc.version` from `"1.4"` to `"1.6"` when `extract_cff_table` returns `None`, full UTF-16BE `/ToUnicode`, `TJ` kerning, hash-based `ImageXObject` deduplication in `src/forge/pdf_native/images.rs`, direct stream compression with `self.compression`, and heap-free `put_num` formatting in `src/forge/pdf_native/writer.rs`.
- I will preserve adaptive `Canvas::Gray` (`L8`) in `src/forge/png/mod.rs` and `canvas.rs` with lazy promotion to `Rgb` on non-gray pixels, `reset()` and `ZplEngine::render_with` buffer reuse, and `PngBackend::new().fast()` (`CompressionType::Fast` + `FilterType::Sub`).
- I will maintain the exact global cache budgets, key shapes, and eviction policies:

| Cache | Location | Limit | Eviction | Key format |
| :--- | :--- | :--- | :--- | :--- |
| Barcode cache | `src/forge/barcodes/cache.rs` (`CACHE_*` tags) | `8 MiB` / `256` entries | FIFO | Hash bucket `(kind, params, data: Box<str>)` |
| PNG graphic cache | `GicCache` in `src/forge/png/gic_cache.rs` (via `BoundedLruCache` in `src/limits.rs`) | `16 MiB` / `64` entries | LRU | Hash-only `GicCacheKey` (no raw payload) |
| ZPL graphic cache | `GfaCache` in `src/forge/zpl/gfa_cache.rs` (via `BoundedLruCache` in `src/limits.rs`) | `16 MiB` / `128` entries | LRU | Hash-only `ImageCacheKey` (no raw payload) |

## 5. Verification, Parity, and Build Traps

| Check | Command | Pass criterion I will require |
| :--- | :--- | :--- |
| Formatting and strict lints | `cargo fmt --all -- --check && cargo clippy --locked --all-targets --all-features -- -D warnings` | I will require exit code `0` with zero diffs or warnings across library, tests, and examples. |
| Full test suite | `cargo test --locked --all-features` | I will require `120` lib, `21` `phase1_zpl_parity`, `30` `phase2_barcodes`, `6` `phase3_perf_and_api`, and `2` doctests to pass offline without requiring optional downloaded fonts. |
| Feature matrix | `cargo check --locked --no-default-features && cargo check --locked --no-default-features --features "png,pdf" && cargo test --locked --no-default-features --features png --lib --tests && cargo test --locked --no-default-features --features pdf --lib --tests` | I will require clean builds and passing tests per combination; `Cargo.toml` sets `required-features` on every `[[example]]` target so single-backend builds remain isolated. |
| Packaging check | `cargo package --allow-dirty` | I will require exit code `0` with no unexpected yanked dependency warnings (`owned_ttf_parser 0.25.1` remains pinned because `0.25.3` breaks `ab_glyph 0.2.32` until `ab_glyph 0.2.33` is approved). |
| Labelary visual parity | `python3 tools/parity.py --report` (or filtered, e.g., `python3 tools/parity.py 13 14 15`) | I will require `34/36` measurable cases at `+0,+0` shift (baseline exceptions: `22_text_bitmap` at `+0,-1`, `25_fb_block` at `+2,+0`), `100.00%` on 1D bars-only and `13`, `14`, `15`, `20`, and `>= 99.8%` on `23`, `27`, `37`, `38a`. |
| Perf, subsetting, and examples | `cargo test --test phase3_perf_and_api --all-features -- --nocapture && cargo run --release --example 02_barcodes_gallery && cargo run --release --example 05_custom_fonts_and_unicode` | I will require subsetted PDFs far below raw font size (`< 15 KB` for embedded OTF/TTF fonts and `< 25 KB` when optional `examples/fonts/Lato.ttf` is present), stable latencies, and clean runs of all standalone examples `01_shipping_label` through `06_batch_multipage_pdf`. |

When reading `output_comparisons/parity_report.md`, I will distinguish three known Labelary limits from real regressions: `tools/parity.py` excludes 5 `UNMEASURABLE` cases where Labelary draws no bars (`^BR`, `^BF`, `^BB`, `^B4`, `^BT`); Labelary boosts ECC and ignores `mask` on `^BQ` (`31_qr_ecc_mag`, `32_qr_modes_masks`) whereas `zpl-forge` follows ZPL II; and text cases (`21`, `22`, `24`, `25`, `35`, `36`) cap IoU due to glyph-outline differences between free fonts and proprietary Zebra fonts once boxes and baselines align within `0–2 px`.

I will keep these build and repository traps in mind before closing a change:

- [ ] I will keep `tests/phase3_perf_and_api.rs` passing offline using embedded `src/assets/` fonts (testing `examples/fonts/Lato.ttf` additionally when present via `bash examples/fonts/download_fonts.sh`), matching `.github/workflows/rust.yml`'s `cargo test --locked --verbose` job.
- [ ] I will preserve `opt-level = 3` in `[profile.dev]` and keep `Cargo.lock` compatible with `bwipp-rs 0.1.1`'s `image <0.25.10` constraint (`Cargo.toml` declares `image = "0.25"`, resolving `0.25.8`).
- [ ] I will preserve the exact `zpl-forge = "0.3.2"` and `version = "0.3.2"` pins in `README.md` until the release workflow bumps them, so `.github/workflows/release-pr.yml` continues matching cleanly.
- [ ] I will inspect `git --no-optional-locks status` against `.gitignore` and `Cargo.toml` `exclude` so generated artifacts stay uncommitted while I keep parity scripts tracked under `tools/`.
- [ ] I will update `README.md` (using absolute GitHub URLs for excluded `examples/` assets so crates.io renders them cleanly) and `examples/EXAMPLES.md` (using relative paths, never `file:///`) whenever supported ZPL commands, `Cargo.toml` features, public APIs (`ZplForgeBackend`, `VariableResolver`, `ZplDocument`, `ZplError`), or `--release` benchmarks change.
