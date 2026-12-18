//! # ZPL-Forge
//!
//! `zpl-forge` is a pure-Rust engine for parsing, inspecting, editing, transpiling, and rendering Zebra Programming Language (ZPL II) labels.
//! It transforms raw ZPL strings into an optimized Intermediate Representation (IR) that can be exported to adaptive PNG images, native subsetted vector PDFs with full Unicode support, or normalized official ZPL II output.
//!
//! ## Core Features
//! - **O(1) Command Parsing**: Safe `nom`-based parser with O(1) 2-byte `^`/`~` command dispatch and priority handling for 3-byte custom extensions (`^GIC`, `^GLC`, `^GTC`, `^IFC`).
//! - **28 / 28 ZPL II Barcodes**: Native 1D encoders and `rxing`, plus pure-Rust `bwipp-rs` encoders behind the `extended-barcodes` feature (`^B4`, `^BB`, `^BD`, `^BF`, `^BR`, `^BT`, and ISO-exact `^BQ`/`^B7` defaults).
//! - **Adaptive PNG Backend**: Starts as a 1 byte/pixel `L8` grayscale canvas, promotes lazily to `Rgb` only for non-grayscale colors, and offers `PngBackend::new().fast()` for low-latency encoding.
//! - **Native Vector PDF Backend**: Embeds subsetted **Type0 / CIDFont (`Identity-H`)** fonts via `subsetter` (`CIDFontType2` for TrueType, `CIDFontType0C` for CFF/OpenType), full Unicode `/ToUnicode` UTF-16BE CMaps, kerning (`TJ`), and `ImageXObject` deduplication.
//! - **Official ZPL II Export**: Transpile templates and custom extensions to standard ZPL II via [`to_official_zpl`], [`to_official_zpl_with`], [`to_official_zpl_with_options`], and [`to_official_zpl_with_options_resolved`].
//! - **Zero-Copy Templating & Batching**: Pre-compile `{{variable}}` placeholders with [`VariableResolver`], [`FnResolver`], and [`MissingVariablePolicy`]; attach shared fonts with [`ZplEngine::with_fonts`]; reuse backends with [`ZplEngine::render_with`], [`ZplEngine::render_resolved`], and multi-page [`ZplEngine::render_pages`].
//! - **Introspection & Editing**: Inspect templates with [`ZplEngine::variables`] and [`ZplEngine::diagnostics`] ([`ZplDiagnostic`]), and format, shift, or rescale labels programmatically with [`ZplDocument`].
//!
//! ## Cargo Features
//! - **`png`** *(default)*: Enables `PngBackend` (re-exported at the crate root and under `forge::png::PngBackend`) using `image`, `imageproc`, `rxing`, and `base64`.
//! - **`pdf`** *(default)*: Enables `PdfNativeBackend` (re-exported at the crate root and under `forge::pdf_native::PdfNativeBackend`) using `lopdf`, `subsetter`, `flate2`, `image`, `rxing`, and `base64`.
//! - **`extended-barcodes`** *(default)*: Enables pure-Rust `bwipp-rs` encoders for stacked/composite barcodes and ISO-exact `^BQ`/`^B7` defaults.
//! - **`tracing`**: Enables internal debug logging via `tracing`.
//!
//! ## Quick Start
//!
//! Rendering a simple label to a PNG image:
//!
//! ```rust
//! # fn main() -> zpl_forge::ZplResult<()> {
//! # #[cfg(feature = "png")]
//! # {
//! use zpl_forge::{PngBackend, Resolution, Unit, ZplEngine};
//! use std::collections::HashMap;
//!
//! let zpl_input = "^XA^FO50,50^A0N,50,50^FDZPL Forge^FS^XZ";
//!
//! // Create the engine by parsing ZPL data
//! let engine = ZplEngine::new(
//!     zpl_input,
//!     Unit::Inches(4.0),
//!     Unit::Inches(2.0),
//!     Resolution::Dpi203
//! )?;
//!
//! // Render using the PNG backend
//! let backend = PngBackend::new();
//! let png_bytes = engine.render(backend, &HashMap::new())?;
//!
//! // png_bytes now contains the raw PNG data
//! # }
//! # Ok(())
//! # }
//! ```
//!
//! ## Security and Limits
//!
//! To ensure stability and prevent Denial of Service (DoS) attacks via malformed input, `zpl-forge` implements the following restrictions:
//! - **Canvas Size**: Rendering is limited to a maximum of **8192 x 8192 pixels**.
//! - **Image Data & `^GF` Formats**: Decoded bitmap data (`^GF` formats `A`, `B`, `:B64:` on `png`/`pdf`, and `:Z64:` on `pdf`) and custom-image binary input cannot exceed **10 MiB** per command.
//! - **Bounded Caches**: Shared barcode cache (`8 MiB` / 256 entries, FIFO eviction), PNG `^GIC` cache (`16 MiB` / 64 entries, LRU), and ZPL `^GFA` cache (`16 MiB` / 128 entries, LRU).
//! - **Raster Allocations**: Image dimensions are validated before temporary rasterization or resizing.
//! - **Invalid Input**: Unsupported compression, invalid colors, and exceeded limits return errors rather than partial output.
//! - **Dimensions**: Rendering rejects zero-sized pages and non-finite or non-positive resolutions.
//!
//! Native PDF text uses **Type0 / CIDFont (`Identity-H`)** with full Unicode `/ToUnicode` UTF-16BE CMaps and subsetted font programs (`CIDFontType2` / `CIDFontType0C`).
//! `^FH` hex escapes are decoded on static literal segments only (supporting `^CI0`, `^CI27` CP1252, and `^CI28` UTF-8) without double-decoding values substituted from `{{variables}}`.

#![forbid(unsafe_code)]

mod ast;
mod engine;
pub mod error;
pub mod forge;
mod limits;
mod template;
pub mod tools;

pub use engine::{
    AztecConfig, Barcode1DConfig, Barcode1DKind, BarcodeDraw, BarcodeSpec, CodablockConfig,
    Code39Config, Code49Config, Code128Config, DataMatrixConfig, FontManager, Gs1DataBarConfig,
    MaxiCodeConfig, MicroPdf417Config, Pdf417Config, QrCodeConfig, Resolution, ShapeStyle,
    TextDraw, Tlc39Config, Unit, ZplEngine, ZplForgeBackend,
};
pub use error::{ZplError, ZplResult};
#[cfg(feature = "pdf")]
pub use forge::pdf_native::PdfNativeBackend;
#[cfg(feature = "png")]
pub use forge::png::PngBackend;
pub use forge::zpl::{MonochromeMode, ZplDocument, ZplExportOptions};
pub use template::{
    DiagnosticKind, DiagnosticSeverity, FnResolver, MissingVariablePolicy, VariableResolver,
    ZplDiagnostic,
};

#[cfg(feature = "tracing")]
pub(crate) const TARGET: &str = "zpl-forge";

/// Renders a ZPL string directly to native vector PDF bytes using default label dimensions (4x6 inches at 203 DPI).
///
/// # Arguments
/// * `zpl` - The raw ZPL string to render.
///
/// # Returns
/// A `ZplResult<Vec<u8>>` containing the raw PDF document bytes.
///
/// # Errors
/// Returns [`ZplError::ParseError`] on malformed syntax, [`ZplError::EmptyInput`] if the input is
/// empty, or a backend/font/image/dimension/security error if PDF rendering fails.
#[cfg(feature = "pdf")]
pub fn render_pdf(zpl: &str) -> ZplResult<Vec<u8>> {
    let engine = ZplEngine::new(
        zpl,
        Unit::Inches(4.0),
        Unit::Inches(6.0),
        Resolution::Dpi203,
    )?;
    engine.to_pdf()
}

/// Renders a ZPL string directly to PNG image bytes using default label dimensions (4x6 inches at 203 DPI).
///
/// # Arguments
/// * `zpl` - The raw ZPL string to render.
///
/// # Returns
/// A `ZplResult<Vec<u8>>` containing the raw PNG image bytes.
///
/// # Errors
/// Returns [`ZplError::ParseError`] on malformed syntax, [`ZplError::EmptyInput`] if the input is
/// empty, or a backend/font/image/dimension/security error if PNG rendering fails.
#[cfg(feature = "png")]
pub fn render_png(zpl: &str) -> ZplResult<Vec<u8>> {
    let engine = ZplEngine::new(
        zpl,
        Unit::Inches(4.0),
        Unit::Inches(6.0),
        Resolution::Dpi203,
    )?;
    engine.to_png()
}

/// Converts a `zpl-forge` template string (including `{{variables}}` and custom
/// extensions `^IFC`, `^GIC`, `^GLC`, `^GTC`) into official ZPL II text using default options.
///
/// Retains `&HashMap<String, String>` for seamless type inference with `HashMap::new()` and `.into()`.
/// For zero-copy resolvers (`&[(&str, &str)]`, `BTreeMap`, `()`, `FnResolver`), use [`to_official_zpl_with`].
///
/// # Errors
/// Returns [`ZplError::ParseError`] on malformed syntax, [`ZplError::EmptyInput`] if the input
/// contains no commands, or an image/color error if a custom extension is invalid.
pub fn to_official_zpl(
    zpl: &str,
    variables: &std::collections::HashMap<String, String>,
) -> ZplResult<String> {
    to_official_zpl_with_options(zpl, variables, &ZplExportOptions::default())
}

/// Converts a `zpl-forge` template string into official ZPL II text using any [`VariableResolver`].
///
/// # Errors
/// Returns [`ZplError::ParseError`] on malformed syntax, [`ZplError::EmptyInput`] if the input
/// contains no commands, or an image/color error if a custom extension is invalid.
pub fn to_official_zpl_with<V: VariableResolver + ?Sized>(
    zpl: &str,
    variables: &V,
) -> ZplResult<String> {
    to_official_zpl_with_options_resolved(zpl, variables, &ZplExportOptions::default())
}

/// Converts a `zpl-forge` template string into official ZPL II text using custom [`ZplExportOptions`].
///
/// Retains `&HashMap<String, String>` for seamless type inference with `HashMap::new()` and `.into()`.
/// For zero-copy resolvers (`&[(&str, &str)]`, `BTreeMap`, `()`, `FnResolver`), use
/// [`to_official_zpl_with_options_resolved`].
///
/// # Errors
/// Returns [`ZplError::ParseError`] on malformed syntax, [`ZplError::EmptyInput`] if the input
/// contains no commands, or an image/color error if a custom extension is invalid.
pub fn to_official_zpl_with_options(
    zpl: &str,
    variables: &std::collections::HashMap<String, String>,
    options: &ZplExportOptions,
) -> ZplResult<String> {
    to_official_zpl_with_options_resolved(zpl, variables, options)
}

/// Converts a `zpl-forge` template string into official ZPL II text using any [`VariableResolver`]
/// and custom [`ZplExportOptions`].
///
/// # Errors
/// Returns [`ZplError::ParseError`] on malformed syntax, [`ZplError::EmptyInput`] if the input
/// contains no commands, or an image/color error if a custom extension is invalid.
pub fn to_official_zpl_with_options_resolved<V: VariableResolver + ?Sized>(
    zpl: &str,
    variables: &V,
    options: &ZplExportOptions,
) -> ZplResult<String> {
    let commands = ast::parse_zpl(zpl)?;
    if commands.is_empty() {
        return Err(ZplError::EmptyInput);
    }
    forge::zpl::transpile_commands(&commands, variables, options)
}

impl ZplEngine {
    /// Renders the label directly to native vector PDF bytes using default backend settings.
    #[cfg(feature = "pdf")]
    pub fn to_pdf(&self) -> ZplResult<Vec<u8>> {
        self.render_resolved(forge::pdf_native::PdfNativeBackend::new(), &())
    }

    /// Renders the label directly to PNG image bytes using default backend settings.
    #[cfg(feature = "png")]
    pub fn to_png(&self) -> ZplResult<Vec<u8>> {
        self.render_resolved(forge::png::PngBackend::new(), &())
    }

    /// Exports the parsed template as official, printer-ready ZPL II text using default options.
    pub fn to_zpl<V: VariableResolver + ?Sized>(&self, variables: &V) -> ZplResult<String> {
        self.to_zpl_with_options(variables, &ZplExportOptions::default())
    }

    /// Exports the parsed template as official ZPL II text with custom export options.
    pub fn to_zpl_with_options<V: VariableResolver + ?Sized>(
        &self,
        variables: &V,
        options: &ZplExportOptions,
    ) -> ZplResult<String> {
        forge::zpl::transpile_commands_with_policy(
            self.commands(),
            variables,
            options,
            self.missing_variable_policy(),
        )
    }

    /// Exports the parsed template multiple times into a single concatenated official ZPL II
    /// stream, using a different variable map for each label.
    pub fn to_zpl_pages<V: VariableResolver>(&self, pages_variables: &[V]) -> ZplResult<String> {
        self.to_zpl_pages_with_options(pages_variables, &ZplExportOptions::default())
    }

    /// Exports multiple templated labels into a single official ZPL II stream with custom options.
    pub fn to_zpl_pages_with_options<V: VariableResolver>(
        &self,
        pages_variables: &[V],
        options: &ZplExportOptions,
    ) -> ZplResult<String> {
        if pages_variables.is_empty() {
            return Ok(String::new());
        }

        let mut output = String::new();
        for (idx, vars) in pages_variables.iter().enumerate() {
            let page_zpl = forge::zpl::transpile_commands_with_policy(
                self.commands(),
                vars,
                options,
                self.missing_variable_policy(),
            )?;
            if page_zpl.is_empty() {
                continue;
            }
            if idx > 0 && !output.is_empty() {
                output.push('\n');
            }
            output.push_str(&page_zpl);
        }
        Ok(output)
    }
}
