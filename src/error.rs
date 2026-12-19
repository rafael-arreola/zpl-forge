//! Error handling types and result definitions for ZPL parsing and rendering.

use thiserror::Error;

/// Errors that can occur during ZPL parsing and rendering.
#[non_exhaustive]
#[derive(Debug, Error)]
pub enum ZplError {
    /// Error during the parsing phase (nom).
    #[error(
        "Parse error at line {line}, column {column} (byte {offset}): {message} [near `{snippet}`]"
    )]
    ParseError {
        /// 1-based line number where the error occurred.
        line: usize,
        /// 1-based column number (in Unicode scalar values) where the error occurred.
        column: usize,
        /// 0-based byte offset into the input string where the error occurred.
        offset: usize,
        /// Short excerpt of the input around the error location.
        snippet: String,
        /// Description of the parse failure.
        message: String,
    },

    /// Error building instructions from commands.
    #[error("Instruction builder error: {0}")]
    InstructionError(String),

    /// Error specific to a rendering backend (PNG, PDF, etc).
    #[error("Rendering backend error: {0}")]
    BackendError(String),

    /// Error related to font loading or registration.
    #[error("Font error: {0}")]
    FontError(String),

    /// Input ZPL was empty or only contained whitespace.
    #[error("Empty or invalid ZPL input")]
    EmptyInput,

    /// Errors related to image decoding (Base64 or binary).
    #[error("Image processing error: {0}")]
    ImageError(String),

    /// Security limit reached (e.g., OOM protection).
    #[error("Security limit exceeded: {0}")]
    SecurityLimitExceeded(String),

    /// Generic unexpected error.
    #[error("Unexpected error: {0}")]
    Unexpected(String),
}

/// A specialized Result type for ZPL operations.
pub type ZplResult<T> = Result<T, ZplError>;
