use std::sync::Arc;

use crate::engine::common::{
    AztecConfig, Barcode1DConfig, CodablockConfig, Code39Config, Code49Config, Code128Config,
    DataMatrixConfig, Gs1DataBarConfig, MaxiCodeConfig, MicroPdf417Config, Pdf417Config,
    QrCodeConfig, Tlc39Config,
};
use crate::{FontManager, ZplResult};

/// Parameters describing a single text draw operation passed to [`ZplForgeBackend::draw_text`].
///
/// `orientation` follows `^A`: `'N'` (normal), `'R'` (rotated 90° clockwise),
/// `'I'` (inverted 180°), `'B'` (read from bottom up, 270° clockwise).
/// `(x, y)` is always the top-left corner of the rendered (rotated) cell.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct TextDraw<'a> {
    /// Absolute X coordinate of the top-left cell corner.
    pub x: u32,
    /// Absolute Y coordinate of the top-left cell corner.
    pub y: u32,
    /// ZPL font identifier (`'0'`–`'9'`, `'A'`–`'Z'`).
    pub font: char,
    /// Character height in dots, if specified.
    pub height: Option<u32>,
    /// Character width in dots, if specified.
    pub width: Option<u32>,
    /// Field orientation (`'N'`, `'R'`, `'I'`, `'B'`).
    pub orientation: char,
    /// Resolved text content.
    pub text: &'a str,
    /// Whether to invert pixels (`^FR` XOR `^LR`).
    pub reverse_print: bool,
    /// Pre-parsed custom RGB color (`^GTC`), or `None` for black.
    pub color: Option<[u8; 3]>,
}

impl<'a> TextDraw<'a> {
    /// Creates a new [`TextDraw`] descriptor.
    #[allow(clippy::too_many_arguments)]
    pub const fn new(
        x: u32,
        y: u32,
        font: char,
        height: Option<u32>,
        width: Option<u32>,
        orientation: char,
        text: &'a str,
        reverse_print: bool,
        color: Option<[u8; 3]>,
    ) -> Self {
        Self {
            x,
            y,
            font,
            height,
            width,
            orientation,
            text,
            reverse_print,
            color,
        }
    }
}

/// Shared stroke/fill styling for geometric shapes (`^GB`, `^GC`, `^GE`, `^GD`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct ShapeStyle {
    /// ZPL line color (`'B'` for black, `'W'` for white).
    pub color: char,
    /// Pre-parsed custom RGB color (`^GLC`), overriding `color` and `reverse_print`.
    pub custom_color: Option<[u8; 3]>,
    /// Whether to invert pixels (`^FR` XOR `^LR`).
    pub reverse_print: bool,
}

impl Default for ShapeStyle {
    fn default() -> Self {
        Self {
            color: 'B',
            custom_color: None,
            reverse_print: false,
        }
    }
}

impl ShapeStyle {
    /// Creates a new [`ShapeStyle`].
    pub const fn new(color: char, custom_color: Option<[u8; 3]>, reverse_print: bool) -> Self {
        Self {
            color,
            custom_color,
            reverse_print,
        }
    }
}

/// Renderer-agnostic barcode specification covering all 28 ZPL II symbologies.
#[derive(Debug, Clone, Copy, PartialEq)]
#[non_exhaustive]
pub enum BarcodeSpec<'a> {
    /// `^BC` — Code 128 / GS1-128.
    Code128(Code128Config),
    /// `^B3` — Code 39.
    Code39(Code39Config),
    /// Generic 1-D symbologies (`^B1`, `^B2`, `^B5`, `^B8`, `^B9`, `^BA`, `^BE`, `^BI`, `^BJ`,
    /// `^BK`, `^BL`, `^BM`, `^BP`, `^BS`, `^BU`, `^BZ`).
    Barcode1D(Barcode1DConfig),
    /// `^BQ` — QR Code.
    QrCode(QrCodeConfig),
    /// `^BX` — Data Matrix (ECC 200).
    DataMatrix(DataMatrixConfig),
    /// `^B7` — PDF417.
    Pdf417(Pdf417Config),
    /// `^BF` — MicroPDF417.
    MicroPdf417(MicroPdf417Config),
    /// `^B0` / `^BO` — Aztec Code.
    Aztec(AztecConfig<'a>),
    /// `^BR` — GS1 DataBar / RSS.
    Gs1DataBar(Gs1DataBarConfig),
    /// `^BB` — CODABLOCK-F.
    Codablock(CodablockConfig),
    /// `^B4` — Code 49.
    Code49(Code49Config),
    /// `^BD` — UPS MaxiCode.
    MaxiCode(MaxiCodeConfig),
    /// `^BT` — TLC39 composite.
    Tlc39(Tlc39Config),
}

/// Parameters describing a single barcode draw operation passed to [`ZplForgeBackend::draw_barcode`].
#[derive(Debug, Clone, Copy, PartialEq)]
#[non_exhaustive]
pub struct BarcodeDraw<'a> {
    /// Absolute X coordinate of the barcode origin.
    pub x: u32,
    /// Absolute Y coordinate of the barcode origin.
    pub y: u32,
    /// Resolved barcode payload.
    pub data: &'a str,
    /// Whether to invert pixels (`^FR` XOR `^LR`).
    pub reverse_print: bool,
    /// Symbology-specific configuration.
    pub spec: BarcodeSpec<'a>,
}

impl<'a> BarcodeDraw<'a> {
    /// Creates a new [`BarcodeDraw`] descriptor.
    pub const fn new(
        x: u32,
        y: u32,
        data: &'a str,
        reverse_print: bool,
        spec: BarcodeSpec<'a>,
    ) -> Self {
        Self {
            x,
            y,
            data,
            reverse_print,
            spec,
        }
    }
}

/// Defines the interface for rendering ZPL instructions.
///
/// Implementing this trait allows `zpl-forge` to output label formats to
/// different targets such as images (PNG), PDF documents, or custom recorders.
pub trait ZplForgeBackend {
    /// Initializes the rendering surface with the specified dimensions.
    fn setup_page(&mut self, width: f64, height: f64, resolution: f32);

    /// Starts a new page, called between consecutive `^XA...^XZ` blocks and
    /// between entries of `render_pages`.
    ///
    /// Multi-page backends (PDF) finish the current page and begin a fresh
    /// one with the same dimensions. Single-surface backends (such as
    /// `PngBackend`) should override this to return an error rather than
    /// silently overdrawing on the same canvas.
    fn new_page(&mut self) -> ZplResult<()> {
        Ok(())
    }

    /// Configures the font manager used for text rendering.
    fn setup_font_manager(&mut self, font_manager: Arc<FontManager>);

    /// Resets per-render state so a backend instance can be reused across
    /// consecutive `render_with` calls without reallocating internal buffers.
    fn reset(&mut self) {}

    /// Renders a single line of text.
    fn draw_text(&mut self, draw: &TextDraw<'_>) -> ZplResult<()>;

    /// Draws a rectangular box (`^GB`).
    #[allow(clippy::too_many_arguments)]
    fn draw_box(
        &mut self,
        x: u32,
        y: u32,
        w: u32,
        h: u32,
        thickness: u32,
        rounding: u32,
        style: &ShapeStyle,
    ) -> ZplResult<()>;

    /// Draws a circle (`^GC`).
    fn draw_circle(
        &mut self,
        x: u32,
        y: u32,
        radius: u32,
        thickness: u32,
        style: &ShapeStyle,
    ) -> ZplResult<()>;

    /// Draws an ellipse (`^GE`).
    fn draw_ellipse(
        &mut self,
        x: u32,
        y: u32,
        w: u32,
        h: u32,
        thickness: u32,
        style: &ShapeStyle,
    ) -> ZplResult<()>;

    /// Draws a diagonal line (`^GD`). `orientation` is `'R'` (`/`) or `'L'` (`\`).
    #[allow(clippy::too_many_arguments)]
    fn draw_diagonal(
        &mut self,
        x: u32,
        y: u32,
        w: u32,
        h: u32,
        thickness: u32,
        orientation: char,
        style: &ShapeStyle,
    ) -> ZplResult<()>;

    /// Renders a raw 1-bit monochrome graphic field (`^GF` / `^XG`).
    fn draw_graphic_field(
        &mut self,
        x: u32,
        y: u32,
        w: u32,
        h: u32,
        data: &[u8],
        reverse_print: bool,
    ) -> ZplResult<()>;

    /// Renders a custom color image from base64 data (`^GIC`).
    ///
    /// If `w` and `h` are `0`, natural size is used.
    /// If one is `0`, the other is scaled proportionally.
    fn draw_custom_image(&mut self, x: u32, y: u32, w: u32, h: u32, data: &str) -> ZplResult<()>;

    /// Renders any ZPL II barcode symbology described by [`BarcodeDraw`].
    fn draw_barcode(&mut self, draw: &BarcodeDraw<'_>) -> ZplResult<()>;

    /// Finalizes the rendering process and returns the resulting bytes.
    fn finalize(&mut self) -> ZplResult<Vec<u8>>;
}
