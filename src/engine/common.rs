use std::sync::Arc;

pub use crate::ast::commons::Barcode1DKind;
pub(crate) use crate::template::{IfPredicate, TemplateString};

/// Represents a self-contained ZPL instruction ready for rendering.
///
/// Unlike AST commands, instructions are calculated based on the cumulative
/// state of the parser (e.g., coordinates are absolute, fonts are resolved).
#[derive(Debug)]
pub(crate) enum ZplInstruction {
    /// Starts a new page. Emitted between consecutive `^XA...^XZ` blocks.
    ///
    /// Backends that support multi-page output (PDF) start a fresh page;
    /// single-surface backends such as `PngBackend` return an explicit error
    /// instead of silently overdrawing.
    PageBreak,
    /// Renders a text field.
    Text {
        /// Absolute X coordinate.
        x: u32,
        /// Absolute Y coordinate.
        y: u32,
        /// Font identifier.
        font: char,
        /// Height in dots.
        height: Option<u32>,
        /// Width in dots.
        width: Option<u32>,
        /// Field orientation from `^A` (N, R, I, B).
        orientation: char,
        /// Pre-compiled text content.
        text: TemplateString,
        /// Whether to print white-on-black.
        reverse_print: bool,
        /// Pre-parsed custom text color (`[R, G, B]`).
        color: Option<[u8; 3]>,
        /// `^FB` block formatting (wrap, max lines, justification).
        block: Option<TextBlock>,
        /// Condition for this instruction.
        condition: Option<IfPredicate>,
    },
    /// Draws a rectangular box.
    GraphicBox {
        x: u32,
        y: u32,
        width: u32,
        height: u32,
        thickness: u32,
        color: char,
        custom_color: Option<[u8; 3]>,
        rounding: u32,
        reverse_print: bool,
        condition: Option<IfPredicate>,
    },
    /// Draws a circle.
    GraphicCircle {
        x: u32,
        y: u32,
        radius: u32,
        thickness: u32,
        color: char,
        custom_color: Option<[u8; 3]>,
        reverse_print: bool,
        condition: Option<IfPredicate>,
    },
    /// Draws an ellipse.
    GraphicEllipse {
        x: u32,
        y: u32,
        width: u32,
        height: u32,
        thickness: u32,
        color: char,
        custom_color: Option<[u8; 3]>,
        reverse_print: bool,
        condition: Option<IfPredicate>,
    },
    /// Renders a bitmap graphic (shared via `Arc<[u8]>`).
    GraphicField {
        x: u32,
        y: u32,
        width: u32,
        height: u32,
        data: Arc<[u8]>,
        reverse_print: bool,
        condition: Option<IfPredicate>,
    },
    /// Renders a custom color image (extension).
    CustomImage {
        /// Absolute X coordinate.
        x: u32,
        /// Absolute Y coordinate.
        y: u32,
        /// Requested width (0 for natural/proportional).
        width: u32,
        /// Requested height (0 for natural/proportional).
        height: u32,
        /// Pre-compiled Base64 encoded image data.
        data: TemplateString,
        condition: Option<IfPredicate>,
    },
    /// Draws a Code 128 barcode.
    Code128 {
        x: u32,
        y: u32,
        orientation: char,
        height: u32,
        module_width: u32,
        /// `^BY` wide:narrow ratio. ZPL defaults to 3.0.
        ratio: f32,
        interpretation_line: char,
        interpretation_line_above: char,
        check_digit: char,
        mode: char,
        data: TemplateString,
        reverse_print: bool,
        condition: Option<IfPredicate>,
    },
    /// Draws a QR Code.
    QRCode {
        x: u32,
        y: u32,
        orientation: char,
        model: u32,
        magnification: u32,
        error_correction: char,
        mask: u32,
        data: TemplateString,
        reverse_print: bool,
        condition: Option<IfPredicate>,
    },
    /// Draws a generic 1-D barcode (EAN-13, EAN-8, UPC-A, UPC-E, ITF, Code 93,
    /// Codabar, MSI, POSTNET, Extension 2/5, Code 11, PLANET, Industrial/Standard 2of5,
    /// LOGMARS, Plessey).
    Barcode1D {
        kind: Barcode1DKind,
        x: u32,
        y: u32,
        orientation: char,
        height: u32,
        module_width: u32,
        /// `^BY` wide:narrow ratio. ZPL defaults to 3.0.
        ratio: f32,
        /// Check-digit mode as spelled by the symbology's own command.
        check_digit: char,
        /// Print check digit in interpretation line (`^BM` `e`, `^B9`/`^BU` `e`).
        print_check_digit: char,
        interpretation_line: char,
        interpretation_line_above: char,
        /// Start character (`^BK` `k`, defaults to `'A'`).
        start_char: char,
        /// Stop character (`^BK` `l`, defaults to `'A'`).
        stop_char: char,
        data: TemplateString,
        reverse_print: bool,
        condition: Option<IfPredicate>,
    },
    /// Draws a MicroPDF417 2D barcode (`^BF`).
    MicroPdf417 {
        x: u32,
        y: u32,
        orientation: char,
        height: u32,
        mode: u32,
        data: TemplateString,
        reverse_print: bool,
        condition: Option<IfPredicate>,
    },
    /// Draws an Aztec Code 2D barcode (`^B0`/`^BO`).
    AztecCode {
        x: u32,
        y: u32,
        orientation: char,
        magnification: u32,
        extended_channel: bool,
        ecc_percent: u32,
        menu_symbol: bool,
        symbols_count: u32,
        id_field: Option<String>,
        data: TemplateString,
        reverse_print: bool,
        condition: Option<IfPredicate>,
    },
    /// Draws a GS1 DataBar / RSS barcode (`^BR`).
    GS1DataBar {
        x: u32,
        y: u32,
        orientation: char,
        symbology_type: u32,
        magnification: u32,
        separator_height: u32,
        height: u32,
        segment_width: u32,
        data: TemplateString,
        reverse_print: bool,
        condition: Option<IfPredicate>,
    },
    /// Draws a CODABLOCK barcode (`^BB`).
    Codablock {
        x: u32,
        y: u32,
        orientation: char,
        row_height: u32,
        module_width: u32,
        security: char,
        columns: Option<u32>,
        rows: Option<u32>,
        mode: char,
        data: TemplateString,
        reverse_print: bool,
        condition: Option<IfPredicate>,
    },
    /// Draws a Code 49 stacked barcode (`^B4`).
    Code49 {
        x: u32,
        y: u32,
        orientation: char,
        row_height: u32,
        module_width: u32,
        interpretation_line: char,
        mode: char,
        data: TemplateString,
        reverse_print: bool,
        condition: Option<IfPredicate>,
    },
    /// Draws a UPS MaxiCode hexagonal barcode (`^BD`).
    MaxiCode {
        x: u32,
        y: u32,
        mode: u32,
        symbol_number: u32,
        total_symbols: u32,
        data: TemplateString,
        reverse_print: bool,
        condition: Option<IfPredicate>,
    },
    /// Draws a TLC39 composite barcode (`^BT`).
    Tlc39 {
        x: u32,
        y: u32,
        orientation: char,
        c39_width: u32,
        c39_ratio: f32,
        c39_height: u32,
        mpdf_width: u32,
        mpdf_row_height: u32,
        data: TemplateString,
        reverse_print: bool,
        condition: Option<IfPredicate>,
    },
    /// Draws a diagonal line (`^GD`).
    GraphicDiagonal {
        x: u32,
        y: u32,
        width: u32,
        height: u32,
        thickness: u32,
        color: char,
        custom_color: Option<[u8; 3]>,
        /// Leaning: 'R' (`/`) or 'L' (`\`).
        diagonal_orientation: char,
        reverse_print: bool,
        condition: Option<IfPredicate>,
    },
    /// Draws a Data Matrix (ECC 200) barcode (`^BX`).
    DataMatrix {
        x: u32,
        y: u32,
        orientation: char,
        /// Module size in dots (`^BX` dimensional height).
        module_size: u32,
        quality: u32,
        columns: Option<u32>,
        rows: Option<u32>,
        format_id: Option<u32>,
        escape_char: Option<char>,
        aspect_ratio: Option<u32>,
        data: TemplateString,
        reverse_print: bool,
        condition: Option<IfPredicate>,
    },
    /// Draws a PDF417 barcode (`^B7`).
    Pdf417 {
        x: u32,
        y: u32,
        orientation: char,
        /// Row height in dots (ZPL default, never raw `^BY` height).
        row_height: u32,
        /// Module width in dots (from `^BY`).
        module_width: u32,
        /// Error correction security level (0-8).
        security_level: u32,
        /// Number of data columns (1-30), if specified.
        columns: Option<u32>,
        /// Number of rows (3-90), if specified.
        rows: Option<u32>,
        /// Whether to emit truncated PDF417.
        truncate: bool,
        data: TemplateString,
        reverse_print: bool,
        condition: Option<IfPredicate>,
    },
    /// Draws a Code 39 barcode.
    Code39 {
        x: u32,
        y: u32,
        orientation: char,
        check_digit: char,
        height: u32,
        module_width: u32,
        /// `^BY` wide:narrow ratio. ZPL defaults to 3.0.
        ratio: f32,
        interpretation_line: char,
        interpretation_line_above: char,
        data: TemplateString,
        reverse_print: bool,
        condition: Option<IfPredicate>,
    },
}

/// Typed configuration for `^BC` Code 128 rendering.
#[derive(Debug, Clone, Copy, PartialEq)]
#[non_exhaustive]
pub struct Code128Config {
    pub orientation: char,
    pub height: u32,
    pub module_width: u32,
    pub ratio: f32,
    pub interpretation_line: char,
    pub interpretation_line_above: char,
    pub check_digit: char,
    pub mode: char,
}

/// Typed configuration for `^B3` Code 39 rendering.
#[derive(Debug, Clone, Copy, PartialEq)]
#[non_exhaustive]
pub struct Code39Config {
    pub orientation: char,
    pub check_digit: char,
    pub height: u32,
    pub module_width: u32,
    pub ratio: f32,
    pub interpretation_line: char,
    pub interpretation_line_above: char,
}

/// Typed configuration for generic 1-D barcode rendering (`^B1`/`^B2`/`^B5`/`^B8`/`^B9`/
/// `^BA`/`^BE`/`^BI`/`^BJ`/`^BK`/`^BL`/`^BM`/`^BP`/`^BS`/`^BU`/`^BZ`).
#[derive(Debug, Clone, Copy, PartialEq)]
#[non_exhaustive]
pub struct Barcode1DConfig {
    pub kind: Barcode1DKind,
    pub orientation: char,
    pub height: u32,
    pub module_width: u32,
    pub ratio: f32,
    pub check_digit: char,
    pub print_check_digit: char,
    pub interpretation_line: char,
    pub interpretation_line_above: char,
    pub start_char: char,
    pub stop_char: char,
}

/// Typed configuration for `^BQ` QR Code rendering.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct QrCodeConfig {
    pub orientation: char,
    pub model: u32,
    pub magnification: u32,
    pub error_correction: char,
    pub mask: u32,
}

/// Typed configuration for `^B7` PDF417 rendering.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct Pdf417Config {
    pub orientation: char,
    pub row_height: u32,
    pub module_width: u32,
    pub security_level: u32,
    pub columns: Option<u32>,
    pub rows: Option<u32>,
    pub truncate: bool,
}

/// Typed configuration for `^BF` MicroPDF417 rendering.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct MicroPdf417Config {
    pub orientation: char,
    pub height: u32,
    pub mode: u32,
}

/// Typed configuration for `^BX` Data Matrix rendering.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct DataMatrixConfig {
    pub orientation: char,
    pub module_size: u32,
    pub quality: u32,
    pub columns: Option<u32>,
    pub rows: Option<u32>,
    pub format_id: Option<u32>,
    pub escape_char: Option<char>,
    pub aspect_ratio: Option<u32>,
}

/// Typed configuration for `^B0` / `^BO` Aztec Code rendering.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct AztecConfig<'a> {
    pub orientation: char,
    pub magnification: u32,
    pub extended_channel: bool,
    pub ecc_percent: u32,
    pub menu_symbol: bool,
    pub symbols_count: u32,
    pub id_field: Option<&'a str>,
}

/// Typed configuration for `^BR` GS1 DataBar / RSS rendering.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct Gs1DataBarConfig {
    pub orientation: char,
    pub symbology_type: u32,
    pub magnification: u32,
    pub separator_height: u32,
    pub height: u32,
    pub segment_width: u32,
}

/// Typed configuration for `^BB` CODABLOCK rendering.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct CodablockConfig {
    pub orientation: char,
    pub row_height: u32,
    pub module_width: u32,
    pub security: char,
    pub columns: Option<u32>,
    pub rows: Option<u32>,
    pub mode: char,
}

/// Typed configuration for `^B4` Code 49 rendering.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct Code49Config {
    pub orientation: char,
    pub row_height: u32,
    pub module_width: u32,
    pub interpretation_line: char,
    pub mode: char,
}

/// Typed configuration for `^BD` UPS MaxiCode rendering.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct MaxiCodeConfig {
    pub mode: u32,
    pub symbol_number: u32,
    pub total_symbols: u32,
}

/// Typed configuration for `^BT` TLC39 composite rendering.
#[derive(Debug, Clone, Copy, PartialEq)]
#[non_exhaustive]
pub struct Tlc39Config {
    pub orientation: char,
    pub c39_width: u32,
    pub c39_ratio: f32,
    pub c39_height: u32,
    pub mpdf_width: u32,
    pub mpdf_row_height: u32,
}

/// `^FB` field-block formatting parameters.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct TextBlock {
    /// Block width in dots; lines wrap to fit it.
    pub width: u32,
    /// Maximum number of lines (default 1).
    pub max_lines: u32,
    /// Extra space added between lines, in dots.
    pub line_spacing: i32,
    /// Justification: 'L', 'C', 'R', or 'J' (full justification).
    pub justification: char,
    /// Hanging indent applied from the second line onwards, in dots.
    pub indent: u32,
}

/// Represents common printer resolutions.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Resolution {
    /// 152 DPI (6 dots/mm)
    Dpi152,
    /// 203 DPI (8 dots/mm) - Zebra Standard
    Dpi203,
    /// 300 DPI (12 dots/mm)
    Dpi300,
    /// 600 DPI (24 dots/mm)
    Dpi600,
    /// Custom DPI value
    Custom(f32),
}

impl Resolution {
    /// Returns the dots per millimeter for this resolution.
    pub fn dpmm(&self) -> f32 {
        match self {
            Resolution::Dpi152 => 6.0,
            Resolution::Dpi203 => 8.0,
            Resolution::Dpi300 => 12.0,
            Resolution::Dpi600 => 24.0,
            Resolution::Custom(val) => val / 25.4,
        }
    }

    /// Returns the dots per inch for this resolution.
    ///
    /// These are the *nominal* ratings Zebra prints on its hardware, not the
    /// exact `dpmm * 25.4` conversions (which would give 203.2 / 304.8 /
    /// 609.6). Firmware maps inches to dots with the nominal value, so a 4 x 6
    /// in label is exactly 812 x 1218 dots at 8 dpmm rather than 813 x 1219.
    /// Using the exact conversion put every canvas one dot over.
    pub fn dpi(&self) -> f32 {
        match self {
            Resolution::Dpi152 => 152.0,
            Resolution::Dpi203 => 203.0,
            Resolution::Dpi300 => 300.0,
            Resolution::Dpi600 => 600.0,
            Resolution::Custom(val) => *val,
        }
    }
}

/// Physical units of measurement supported by the engine.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Unit {
    /// Raw dots.
    Dots(u32),
    /// Inches.
    Inches(f32),
    /// Millimeters.
    Millimeters(f32),
    /// Centimeters.
    Centimeters(f32),
}

impl Unit {
    /// Converts the unit to dots based on the provided resolution.
    pub fn to_dots(&self, resolution: Resolution) -> u32 {
        match self {
            Unit::Dots(dots) => *dots,
            Unit::Inches(inches) => (inches.max(0.0) * resolution.dpi()).round() as u32,
            Unit::Millimeters(mm) => (mm.max(0.0) * resolution.dpmm()).round() as u32,
            Unit::Centimeters(cm) => (cm.max(0.0) * 10.0 * resolution.dpmm()).round() as u32,
        }
    }
}
