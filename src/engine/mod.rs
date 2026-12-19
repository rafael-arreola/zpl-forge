//! # Engine Layer
//!
//! The engine processes the linear sequence of ZPL commands into a set of
//! self-contained, renderable instructions. It manages the state machine
//! that tracks label configurations like origin, font settings, and barcode
//! defaults.
//!
//! ## Core Workflow
//! 1. Receives a stream of `Command` enums from the AST parser.
//! 2. Updates the internal state as modal commands are processed.
//! 3. Emits a `ZplInstruction` when a field separator (`^FS`) is encountered.
//! 4. Produces a final `Vec<ZplInstruction>` ready for the rendering backends.

mod backend;
mod common;
mod diagnostics;
#[allow(clippy::module_inception)]
mod engine;
pub(crate) mod font;
mod intr;
mod state;
mod text_block;

pub use backend::{BarcodeDraw, BarcodeSpec, ShapeStyle, TextDraw, ZplForgeBackend};
pub use common::{
    AztecConfig, Barcode1DConfig, Barcode1DKind, CodablockConfig, Code39Config, Code49Config,
    Code128Config, DataMatrixConfig, Gs1DataBarConfig, MaxiCodeConfig, MicroPdf417Config,
    Pdf417Config, QrCodeConfig, Resolution, Tlc39Config, Unit,
};
pub use engine::ZplEngine;
pub use font::FontManager;
