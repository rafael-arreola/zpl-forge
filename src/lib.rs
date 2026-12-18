//! # ZPL-Forge
//!
//! `zpl-forge` is a high-performance engine for parsing, processing, and rendering Zebra Programming Language (ZPL) labels.
//! It transforms raw ZPL strings into an optimized Intermediate Representation (IR), which can then be exported to various
//! formats like PNG images or PDF documents.
//!
//! ## Core Features
//! - **Robust Parsing**: Uses `nom` for fast and safe ZPL command parsing.
//! - **State Machine**: Maintains label state (fonts, positions, barcodes) across commands.
//! - **Multiple Backends**: Native support for PNG (via `imageproc`) and PDF (via `lopdf`).
//! - **Extensible**: Includes custom commands for color support and Base64 image loading.
//! - **Security**: Built-in OOM protection and safe arithmetic for coordinate calculations.
//!
//! ## Quick Start
//!
//! Rendering a simple label to a PNG image:
//!
//! ```rust
//! # fn main() -> zpl_forge::ZplResult<()> {
//! # #[cfg(feature = "png")]
//! # {
//! use zpl_forge::{ZplEngine, Unit, Resolution};
//! use zpl_forge::forge::png::PngBackend;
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
//! - **Image Data**: Decoded bitmap data (`^GF`) and custom-image binary input cannot exceed **10 MiB** per command.
//! - **Raster Allocations**: Image dimensions are validated before temporary rasterization or resizing.
//! - **Invalid Input**: Unsupported compression, invalid colors, and exceeded limits return errors rather than partial output.
//! - **Dimensions**: Rendering rejects zero-sized pages and non-finite or non-positive resolutions.
//!
//! Native PDF text uses WinAnsi (CP1252); characters outside this encoding return a font error.
//! `^CI28` decodes `^FH` byte escapes as UTF-8; the default hex-field decoding retains its byte-to-character mapping.

#![forbid(unsafe_code)]

mod ast;
mod engine;
pub mod error;
pub mod forge;
pub mod tools;

pub use engine::*;
pub use error::{ZplError, ZplResult};
pub use forge::zpl::{
    DiagnosticKind, DiagnosticSeverity, FnResolver, MissingVariablePolicy, MonochromeMode,
    VariableResolver, ZplDiagnostic, ZplDocument, ZplExportOptions,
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
/// Returns [`ZplError::ParseError`] if the ZPL string contains malformed syntax, or [`ZplError::EmptyInput`] if input is empty.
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
/// Returns [`ZplError::ParseError`] if the ZPL string contains malformed syntax, or [`ZplError::EmptyInput`] if input is empty.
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
