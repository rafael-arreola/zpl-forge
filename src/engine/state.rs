//! # Engine State
//!
//! This module defines the state machine's internal structures used by the
//! engine to track modal settings across ZPL commands.

/// Represents the accumulated state for a single ZPL label and active field.
pub struct ZplInstructionState {
    /// Label home offset (`^LH`), added to every positioned field.
    pub label_home: ZplInstructionPosition,
    /// Label-wide reverse printing flag (`^LR`).
    pub label_reverse: bool,
    /// Default field orientation (`^FW`), initialized to `'N'`.
    pub default_orientation: char,
    /// Default field justification (`^FW`), optional (`0`/`1`/`2`).
    pub default_justification: Option<u32>,
    /// Persistent default font (`^CF`), initialized to `'A'`.
    pub default_font: ZplInstructionFont,
    /// Field origin coordinates (`^FO`).
    pub position: ZplInstructionPosition,
    /// Field typeset coordinates (`^FT`).
    pub typeset: ZplInstructionTypeset,
    /// Dimensions for graphic elements or general metrics.
    pub metrics: ZplInstructionMetrics,
    /// Default barcode metrics (usually set by `^BY`).
    pub barcode_metrics: ZplInstructionMetrics,
    /// Qualitative attributes like orientation and check-digits.
    pub attributes: ZplInstructionAttributes,
    /// Algorithm-specific parameters (e.g., QR masks, rounding).
    pub params: ZplInstructionParams,
    /// Active per-field font configuration (`^A`), reset to `default_font` at `^FS`.
    pub font: ZplInstructionFont,
    /// Whether per-field reverse printing (`^FR`) is active.
    pub reverse: bool,
    /// The string content for text or barcode data.
    pub value: Option<String>,
    /// Raw binary data for graphic fields.
    pub graphic_data: Option<Vec<u8>>,
    /// The type of instruction currently being built.
    pub instruction_type: Option<ZplInstructionType>,
    /// Optional condition for rendering.
    pub condition: Option<(String, String)>,
    /// `^FB` block formatting for the next text field.
    pub field_block: Option<crate::engine::common::TextBlock>,
    /// Hexadecimal escape character indicator (set by `^FH`, e.g., '_').
    pub hex_escape: Option<char>,
    /// Character set encoding ID (set by `^CI`).
    pub charset: u32,
    /// Whether the current field position was defined by `^FT` (baseline origin).
    pub is_typeset: bool,
    /// Tracks whether the immediately preceding command was `^FX`.
    pub just_saw_comment: bool,
}

impl Default for ZplInstructionState {
    fn default() -> Self {
        Self {
            label_home: ZplInstructionPosition::default(),
            label_reverse: false,
            default_orientation: 'N',
            default_justification: None,
            default_font: ZplInstructionFont::default(),
            position: ZplInstructionPosition::default(),
            typeset: ZplInstructionTypeset::default(),
            metrics: ZplInstructionMetrics::default(),
            barcode_metrics: ZplInstructionMetrics::default(),
            attributes: ZplInstructionAttributes::default(),
            params: ZplInstructionParams::default(),
            font: ZplInstructionFont::default(),
            reverse: false,
            value: None,
            graphic_data: None,
            instruction_type: None,
            condition: None,
            field_block: None,
            hex_escape: None,
            charset: 0,
            is_typeset: false,
            just_saw_comment: false,
        }
    }
}

impl ZplInstructionState {
    /// Resets per-field state after `^FS`, preserving label-level defaults and custom colors.
    pub fn reset_field_state(&mut self) {
        let text_color = self.font.color.take();
        let line_color = self.attributes.custom_line_color.take();

        self.position = ZplInstructionPosition::default();
        self.typeset = ZplInstructionTypeset::default();
        self.metrics = ZplInstructionMetrics::default();
        self.attributes = ZplInstructionAttributes {
            custom_line_color: line_color,
            ..ZplInstructionAttributes::default()
        };
        self.params.rounding = 0;
        self.params.model = 0;
        self.params.mask = 0;
        self.font = self.default_font.clone();
        self.font.color = text_color;
        self.reverse = false;
        self.value = None;
        self.graphic_data = None;
        self.instruction_type = None;
        self.condition = None;
        self.field_block = None;
        self.hex_escape = None;
        self.is_typeset = false;
        self.just_saw_comment = false;
    }

    /// Resets all label-scoped state on `^XA` / `^XZ` for clean multi-label isolation.
    pub fn reset_label_state(&mut self) {
        *self = Self::default();
    }
}

/// Represents absolute positioning for a field.
#[derive(Default, Clone, Copy)]
pub struct ZplInstructionPosition {
    /// X coordinate in dots.
    pub x: u32,
    /// Y coordinate in dots.
    pub y: u32,
}

/// Represents typeset positioning for a field.
#[derive(Default, Clone, Copy)]
pub struct ZplInstructionTypeset {
    /// X offset in dots.
    pub x: u32,
    /// Y offset in dots.
    pub y: u32,
}

/// Shared numeric data for various instructions.
#[derive(Default)]
pub struct ZplInstructionMetrics {
    /// Width in dots.
    pub width: u32,
    /// Height in dots.
    pub height: u32,
    /// Thickness, module width, or magnification depending on context.
    pub thickness: u32,
}

/// Qualitative flags and settings for fields.
#[derive(Default)]
pub struct ZplInstructionAttributes {
    /// Field orientation (N, R, I, B).
    pub orientation: Option<char>,
    /// Interpretation line visibility flag.
    pub interpretation_line: Option<char>,
    /// Whether the interpretation line is above the barcode.
    pub interpretation_above: Option<char>,
    /// Check digit verification flag.
    pub check_digit: Option<char>,
    /// Barcode-specific mode (e.g., UCC Case Mode).
    pub mode: Option<char>,
    /// Error correction level (e.g., for QR or PDF417).
    pub error_correction: Option<char>,
    /// Line color identifier ('B' for black, 'W' for white).
    pub line_color: Option<char>,
    /// Custom line color in hex format.
    pub custom_line_color: Option<String>,
}

/// Algorithm-specific values and complex parameters.
#[derive(Default)]
pub struct ZplInstructionParams {
    /// Corner rounding for boxes.
    pub rounding: u32,
    /// Model identifier (e.g., QR model 1 or 2).
    pub model: u32,
    /// Data mask for 2D barcodes.
    pub mask: u32,
    /// Wide-to-narrow bar ratio.
    pub ratio: Option<f64>,
}

/// Font specification state.
#[derive(Clone)]
pub struct ZplInstructionFont {
    /// Font name/identifier (defaults to `'A'`).
    pub font_name: char,
    /// Font orientation.
    pub orientation: Option<char>,
    /// Character height in dots.
    pub height: Option<u32>,
    /// Character width in dots.
    pub width: Option<u32>,
    /// Custom text color in hex format.
    pub color: Option<String>,
}

impl Default for ZplInstructionFont {
    fn default() -> Self {
        Self {
            font_name: 'A',
            orientation: None,
            height: None,
            width: None,
            color: None,
        }
    }
}

/// Supported instruction types for rendering.
#[allow(dead_code)]
pub enum ZplInstructionType {
    /// Plain or formatted text.
    Text,
    /// Rectangular box.
    GraphicBox,
    /// Circle graphic.
    GraphicCircle,
    /// Ellipse graphic.
    GraphicEllipse,
    /// Bitmap image data.
    GraphicField,
    /// Code 128 barcode.
    Code128,
    /// QR Code barcode.
    QRCode,
    /// Code 39 barcode.
    Code39,
    /// Data Matrix barcode.
    DataMatrix,
    /// PDF417 barcode.
    Pdf417,
    /// Generic 1-D barcode (EAN-13, UPC-A, ITF, Code 93, EAN-8, UPC-E, Codabar, MSI, Postnet, GS1 DataBar).
    Barcode1D(crate::engine::common::Barcode1DKind),
    /// MicroPDF417 2D barcode.
    MicroPdf417,
    /// Aztec Code 2D barcode.
    AztecCode,
    /// Diagonal line.
    GraphicDiagonal,
    /// Custom color image data.
    CustomImage,
}
