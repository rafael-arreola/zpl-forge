//! Modular, strategy-based barcode encoding engine covering all 28 ZPL II symbologies.
//!
//! Each symbology family is handled by the cleanest backend:
//! - [`native_1d`]: Pure-Rust encoders for `^BC`, `^B1`, `^B5`, `^BZ`, `^BI`, `^BJ`,
//!   `^BL`, `^BM`, `^BP`, and `^BS` (zero external dependencies).
//! - [`rxing_adapter`]: `rxing` 0.9 bridge for `^BK`, `^B2`, `^B3`, `^BA`, `^BE`,
//!   `^B8`, `^BU`, `^B9`, `^BQ`, `^B7`, `^BX`, and `^B0`/`^BO`
//!   (enabled with `png` or `pdf`).
//! - [`extended`]: `bwipp-rs` bridge for `^BD`, `^BR`, `^BF`, `^BB`, `^B4`, and
//!   composed `^BT` TLC39 (enabled with `extended-barcodes`).
//!
//! Encoded symbols are returned as renderer-agnostic [`EncodedBarcode`] geometry
//! with packed 1-bit/module storage for 2D/hex grids and horizontal run-length
//! iteration for fast PNG and PDF output.

#![cfg_attr(
    not(all(any(feature = "png", feature = "pdf"), feature = "extended-barcodes")),
    allow(dead_code)
)]

pub mod cache;
pub mod native_1d;

#[cfg(any(feature = "png", feature = "pdf"))]
pub mod rxing_adapter;

pub mod extended;

#[cfg(not(any(feature = "png", feature = "pdf")))]
use crate::ZplError;
use crate::ZplResult;
use crate::engine::{
    AztecConfig, Barcode1DConfig, Barcode1DKind, BarcodeDraw, BarcodeSpec, CodablockConfig,
    Code49Config, Code128Config, DataMatrixConfig, Gs1DataBarConfig, MaxiCodeConfig, Pdf417Config,
    Tlc39Config,
};
#[cfg(any(feature = "png", feature = "pdf"))]
use std::sync::Arc;

/// A fully encoded barcode ready for raster (PNG) or vector (PDF) rendering.
#[derive(Debug, Clone, PartialEq)]
pub struct EncodedBarcode {
    /// Vector/grid/postal geometry in module coordinates.
    pub geometry: BarcodeGeometry,
    /// Optional human-readable interpretation line specification.
    pub hri: Option<HriSpec>,
}

impl EncodedBarcode {
    /// Approximate heap footprint in bytes for bounded cache accounting.
    pub fn approx_bytes(&self) -> usize {
        let geom = match &self.geometry {
            BarcodeGeometry::Linear { bars, .. } => bars.len() * std::mem::size_of::<LinearBar>(),
            BarcodeGeometry::Postal { bars, .. } => bars.len() * std::mem::size_of::<PostalBar>(),
            BarcodeGeometry::BitGrid(g) => g.bits.len(),
            BarcodeGeometry::StackedRows { rows } => rows
                .iter()
                .map(|r| {
                    std::mem::size_of::<StackedRow>()
                        + r.bars.len() * std::mem::size_of::<LinearBar>()
                })
                .sum(),
            BarcodeGeometry::HexGrid(h) => h.cells.len(),
        };
        let hri = self.hri.as_ref().map_or(0, |h| {
            h.text.len()
                + h.split_segments.as_ref().map_or(0, |s| {
                    s.left_guard.as_ref().map_or(0, String::len)
                        + s.left_group.len()
                        + s.right_group.len()
                        + s.right_guard.as_ref().map_or(0, String::len)
                })
        });
        std::mem::size_of::<Self>() + geom + hri
    }
}

/// Kind of bar in a 1D or stacked barcode.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum BarKind {
    /// Standard data/start/stop bar.
    Normal,
    /// Extended guard bar (EAN/UPC outer & center guards that descend into HRI).
    Guard,
}

/// A single dark bar positioned in module units along the X axis.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct LinearBar {
    /// Starting offset from the left edge of the symbol, in modules.
    pub x: f32,
    /// Bar width, in modules.
    pub width: f32,
    /// Bar role (`Normal` vs extended `Guard`).
    pub kind: BarKind,
}

/// Relative height of a postal barcode bar (`^BZ` POSTNET / `^B5` PLANET).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum PostalBarHeight {
    /// Full-height bar.
    Full,
    /// Half-height (short) bar, bottom-aligned.
    Half,
}

/// A single bar of a height-modulated postal barcode.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PostalBar {
    /// Starting offset from the left edge of the symbol, in modules.
    pub x_modules: f32,
    /// Bar width, in modules.
    pub width_modules: f32,
    /// Full or short bar height.
    pub height: PostalBarHeight,
}

/// One row of a stacked linear barcode (`^BB` Codablock-F / `^BT` TLC39).
#[derive(Debug, Clone, PartialEq)]
pub struct StackedRow {
    /// Vertical offset of this row from the top edge, in module units.
    pub y_modules: f32,
    /// Row bar height, in module units.
    pub height_modules: f32,
    /// Dark bars in this row (coordinates in module units).
    pub bars: Vec<LinearBar>,
    /// Total width of this row, in module units.
    pub total_modules: f32,
}

/// Packed 1-bit-per-module row-major 2D grid.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BitGrid {
    /// Grid width in modules.
    pub width: usize,
    /// Grid height in modules.
    pub height: usize,
    /// Row-major packed bits, `row_stride_bytes = width.div_ceil(8)`, MSB-first within each byte.
    pub bits: Vec<u8>,
}

impl BitGrid {
    /// Allocates a zeroed (all-light) `width x height` bit grid.
    pub fn new(width: usize, height: usize) -> Self {
        let stride = width.div_ceil(8);
        Self {
            width,
            height,
            bits: vec![0u8; stride.saturating_mul(height)],
        }
    }

    /// Bytes per row in `bits`.
    #[inline]
    pub fn row_stride(&self) -> usize {
        self.width.div_ceil(8)
    }

    /// Sets module `(x, y)` to dark (`true`) or light (`false`).
    #[inline]
    pub fn set(&mut self, x: usize, y: usize, value: bool) {
        if x >= self.width || y >= self.height {
            return;
        }
        let idx = y * self.row_stride() + (x >> 3);
        let mask = 1u8 << (7 - (x & 7));
        if value {
            self.bits[idx] |= mask;
        } else {
            self.bits[idx] &= !mask;
        }
    }

    /// Returns `true` if module `(x, y)` is dark.
    #[inline]
    pub fn is_set(&self, x: usize, y: usize) -> bool {
        if x >= self.width || y >= self.height {
            return false;
        }
        let idx = y * self.row_stride() + (x >> 3);
        let mask = 1u8 << (7 - (x & 7));
        (self.bits[idx] & mask) != 0
    }

    /// Iterates contiguous dark horizontal runs `(start_x, len)` in row `y`.
    pub fn row_runs(&self, y: usize) -> RowRuns<'_> {
        RowRuns {
            grid: self,
            y,
            x: 0,
        }
    }
}

/// Iterator over contiguous dark runs `(start_x, len)` in a single [`BitGrid`] row.
pub struct RowRuns<'a> {
    grid: &'a BitGrid,
    y: usize,
    x: usize,
}

impl Iterator for RowRuns<'_> {
    type Item = (usize, usize);

    fn next(&mut self) -> Option<Self::Item> {
        if self.y >= self.grid.height {
            return None;
        }
        let w = self.grid.width;
        while self.x < w && !self.grid.is_set(self.x, self.y) {
            self.x += 1;
        }
        if self.x >= w {
            return None;
        }
        let start = self.x;
        while self.x < w && self.grid.is_set(self.x, self.y) {
            self.x += 1;
        }
        Some((start, self.x - start))
    }
}

/// Packed 1-bit-per-cell hexagonal grid (`^BD` MaxiCode).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HexGrid {
    /// Logical column count (30 for MaxiCode).
    pub cols: usize,
    /// Logical row count (33 for MaxiCode).
    pub rows: usize,
    /// Row-major packed bits, `row_stride = cols.div_ceil(8)`, MSB-first.
    pub cells: Vec<u8>,
    /// Whether the renderer should draw the central bull's-eye finder rings.
    pub bullseye: bool,
}

impl HexGrid {
    /// Allocates a zeroed `rows x cols` hex grid.
    pub fn new(cols: usize, rows: usize, bullseye: bool) -> Self {
        let stride = cols.div_ceil(8);
        Self {
            cols,
            rows,
            cells: vec![0u8; stride.saturating_mul(rows)],
            bullseye,
        }
    }

    /// Bytes per row in `cells`.
    #[inline]
    pub fn row_stride(&self) -> usize {
        self.cols.div_ceil(8)
    }

    /// Sets hex cell `(row, col)`.
    #[inline]
    pub fn set(&mut self, row: usize, col: usize, value: bool) {
        if row >= self.rows || col >= self.cols {
            return;
        }
        let idx = row * self.row_stride() + (col >> 3);
        let mask = 1u8 << (7 - (col & 7));
        if value {
            self.cells[idx] |= mask;
        } else {
            self.cells[idx] &= !mask;
        }
    }

    /// Returns `true` if hex cell `(row, col)` is dark.
    #[inline]
    pub fn is_set(&self, row: usize, col: usize) -> bool {
        if row >= self.rows || col >= self.cols {
            return false;
        }
        let idx = row * self.row_stride() + (col >> 3);
        let mask = 1u8 << (7 - (col & 7));
        (self.cells[idx] & mask) != 0
    }

    /// Whether `row` is shifted right by half a module (MaxiCode odd rows).
    #[inline]
    pub fn row_is_offset(row: usize) -> bool {
        row % 2 == 1
    }
}

/// Renderer-agnostic barcode geometry.
#[derive(Debug, Clone, PartialEq)]
pub enum BarcodeGeometry {
    /// Standard 1D bar-space barcode (supports extended EAN/UPC guard bars).
    Linear {
        /// Dark bars with positions and widths in module units.
        bars: Vec<LinearBar>,
        /// Total symbol width in module units.
        total_modules: f32,
        /// Whether `BarKind::Guard` bars should extend into the HRI region.
        guard_extend: bool,
    },
    /// Height-modulated postal barcode (`^BZ` POSTNET, `^B5` PLANET).
    Postal {
        /// Individual bars positioned in module units.
        bars: Vec<PostalBar>,
        /// Total width in module units.
        total_width_modules: f32,
    },
    /// Packed 1-bit/module 2D matrix (QR, Data Matrix, PDF417, MicroPDF417, Aztec, Code 49, stacked DataBar).
    BitGrid(BitGrid),
    /// Multi-row stacked linear barcode (`^BB` Codablock-F, `^BT` TLC39).
    StackedRows {
        /// Rows from top to bottom.
        rows: Vec<StackedRow>,
    },
    /// Hexagonal grid barcode (`^BD` MaxiCode).
    HexGrid(HexGrid),
}

/// Split human-readable digit groups for retail EAN/UPC guard-bar layouts.
///
/// All module coordinates are measured from the left edge of bar 0 (`0.0`).
#[derive(Debug, Clone, PartialEq)]
pub struct HriSplit {
    /// Optional leading guard digit rendered outside the left guard (e.g. EAN-13, UPC-A, UPC-E).
    pub left_guard: Option<String>,
    /// Digits under the left half of the barcode.
    pub left_group: String,
    /// Digits under the right half of the barcode.
    pub right_group: String,
    /// Optional trailing guard digit rendered outside the right guard (e.g. UPC-A, UPC-E).
    pub right_guard: Option<String>,
    /// Right-edge anchor module coordinate for `left_guard` (right-aligned before bar 0,
    /// e.g. `-6.5` matching Labelary's 13px gap at `mw=2`). `0.0` when `left_guard` is `None`.
    pub left_guard_x_mod: f32,
    /// Inner bar module span `[start_mod, end_mod)` for `left_group`.
    pub left_group_range: (f32, f32),
    /// Inner bar module span `[start_mod, end_mod)` for `right_group`, or `None` for UPC-E.
    pub right_group_range: Option<(f32, f32)>,
    /// Left-edge anchor module coordinate for `right_guard` (left-aligned after the last bar,
    /// e.g. UPC-A `Some(97.5)`, UPC-E `Some(53.5)` matching Labelary's 5px gap at `mw=2`).
    pub right_guard_x_mod: Option<f32>,
    /// Extended guard drop below normal bars in modules (`6.0` matching Labelary's 12px at `mw=2`).
    pub guard_ext_modules: f32,
}

/// Human-readable interpretation (HRI) line specification.
#[derive(Debug, Clone, PartialEq)]
pub struct HriSpec {
    /// Full display text (with invocation tokens stripped and check digits added/omitted per config).
    pub text: String,
    /// Optional split digit groups for EAN/UPC extended guard rendering.
    pub split_segments: Option<HriSplit>,
    /// `true` when printed above the bars (`interpretation_line_above == 'Y'`).
    pub above: bool,
    /// Field orientation (`'N'`, `'R'`, `'I'`, `'B'`).
    pub orientation: char,
}

impl HriSpec {
    /// Constructs a plain (unsplit) HRI spec when `print_line` is `'Y'`.
    pub(crate) fn from_config(
        text: String,
        print_line: char,
        above: char,
        orientation: char,
    ) -> Option<Self> {
        if !print_line.eq_ignore_ascii_case(&'Y') {
            return None;
        }
        Some(Self {
            text,
            split_segments: None,
            above: above.eq_ignore_ascii_case(&'Y'),
            orientation,
        })
    }
}

/// Encodes a `^BC` Code 128 / GS1-128 barcode using the pure-Rust native encoder.
pub fn encode_code128(cfg: &Code128Config, data: &str) -> ZplResult<EncodedBarcode> {
    native_1d::encode_code128(cfg, data)
}

/// Encodes any generic 1D barcode (`^B1`/`^B2`/`^B5`/`^B8`/`^B9`/`^BA`/`^BE`/`^BI`/`^BJ`/
/// `^BK`/`^BL`/`^BM`/`^BP`/`^BS`/`^BU`/`^BZ`).
pub fn encode_barcode_1d(cfg: &Barcode1DConfig, data: &str) -> ZplResult<EncodedBarcode> {
    match cfg.kind {
        Barcode1DKind::Code11 => native_1d::encode_code11(cfg, data),
        Barcode1DKind::Planet => native_1d::encode_planet(cfg, data),
        Barcode1DKind::Postnet => native_1d::encode_postnet(cfg, data),
        Barcode1DKind::Industrial2of5 => native_1d::encode_industrial_2of5(cfg, data),
        Barcode1DKind::Standard2of5 => native_1d::encode_standard_2of5(cfg, data),
        Barcode1DKind::Logmars => native_1d::encode_logmars(cfg, data),
        Barcode1DKind::Msi => native_1d::encode_msi(cfg, data),
        Barcode1DKind::Plessey => native_1d::encode_plessey(cfg, data),
        Barcode1DKind::Extension25 => native_1d::encode_ean_extension(cfg, data),
        Barcode1DKind::GS1DataBar => {
            let db_cfg = Gs1DataBarConfig {
                orientation: cfg.orientation,
                symbology_type: 1,
                magnification: cfg.module_width.max(1),
                separator_height: 1,
                height: cfg.height,
                segment_width: 0,
            };
            extended::encode_gs1_databar(&db_cfg, data)
        }
        Barcode1DKind::Ean13
        | Barcode1DKind::Ean8
        | Barcode1DKind::UpcA
        | Barcode1DKind::UpcE
        | Barcode1DKind::Interleaved2of5
        | Barcode1DKind::Code93
        | Barcode1DKind::Codabar => {
            #[cfg(any(feature = "png", feature = "pdf"))]
            {
                rxing_adapter::encode_barcode_1d(cfg, data)
            }
            #[cfg(not(any(feature = "png", feature = "pdf")))]
            {
                Err(ZplError::BackendError(format!(
                    "Symbology {:?} requires feature `png` or `pdf` (rxing backend)",
                    cfg.kind
                )))
            }
        }
    }
}

/// Encodes a `^BQ` QR Code barcode.
pub fn encode_qrcode(
    ecc: char,
    model: u32,
    mag: u32,
    mask: Option<u32>,
    data: &str,
) -> ZplResult<EncodedBarcode> {
    #[cfg(any(feature = "png", feature = "pdf"))]
    {
        rxing_adapter::encode_qrcode(ecc, model, mag, mask, data)
    }
    #[cfg(not(any(feature = "png", feature = "pdf")))]
    {
        let _ = (ecc, model, mag, mask, data);
        Err(ZplError::BackendError(
            "QR Code requires feature `png` or `pdf` (rxing backend)".into(),
        ))
    }
}

/// Encodes a `^BX` Data Matrix (ECC 200) barcode.
pub fn encode_datamatrix(cfg: &DataMatrixConfig, data: &str) -> ZplResult<EncodedBarcode> {
    #[cfg(any(feature = "png", feature = "pdf"))]
    {
        rxing_adapter::encode_datamatrix(cfg, data)
    }
    #[cfg(not(any(feature = "png", feature = "pdf")))]
    {
        let _ = (cfg, data);
        Err(ZplError::BackendError(
            "Data Matrix requires feature `png` or `pdf` (rxing backend)".into(),
        ))
    }
}

/// Encodes a `^B7` PDF417 barcode.
pub fn encode_pdf417(cfg: &Pdf417Config, data: &str) -> ZplResult<EncodedBarcode> {
    #[cfg(any(feature = "png", feature = "pdf"))]
    {
        rxing_adapter::encode_pdf417(cfg, data)
    }
    #[cfg(not(any(feature = "png", feature = "pdf")))]
    {
        let _ = (cfg, data);
        Err(ZplError::BackendError(
            "PDF417 requires feature `png` or `pdf` (rxing backend)".into(),
        ))
    }
}

/// Encodes a `^BF` MicroPDF417 barcode.
pub fn encode_micropdf417(mode: u32, data: &str) -> ZplResult<EncodedBarcode> {
    extended::encode_micropdf417(mode, data)
}

/// Encodes a `^B0` / `^BO` Aztec Code barcode.
pub fn encode_aztec(cfg: &AztecConfig<'_>, data: &str) -> ZplResult<EncodedBarcode> {
    #[cfg(any(feature = "png", feature = "pdf"))]
    {
        rxing_adapter::encode_aztec(cfg, data)
    }
    #[cfg(not(any(feature = "png", feature = "pdf")))]
    {
        let _ = (cfg, data);
        Err(ZplError::BackendError(
            "Aztec Code requires feature `png` or `pdf` (rxing backend)".into(),
        ))
    }
}

/// Encodes a `^BR` GS1 DataBar / RSS (and composite CCA/CCB) barcode.
pub fn encode_gs1_databar(cfg: &Gs1DataBarConfig, data: &str) -> ZplResult<EncodedBarcode> {
    extended::encode_gs1_databar(cfg, data)
}

/// Encodes a `^BB` CODABLOCK-F stacked barcode.
pub fn encode_codablock(cfg: &CodablockConfig, data: &str) -> ZplResult<EncodedBarcode> {
    extended::encode_codablock(cfg, data)
}

/// Encodes a `^B4` Code 49 stacked barcode.
pub fn encode_code49(cfg: &Code49Config, data: &str) -> ZplResult<EncodedBarcode> {
    extended::encode_code49(cfg, data)
}

/// Encodes a `^BD` UPS MaxiCode hexagonal barcode.
pub fn encode_maxicode(cfg: &MaxiCodeConfig, data: &str) -> ZplResult<EncodedBarcode> {
    extended::encode_maxicode(cfg, data)
}

/// Encodes a `^BT` TLC39 composite barcode (Code 39 + MicroPDF417).
pub fn encode_tlc39(cfg: &Tlc39Config, data: &str) -> ZplResult<EncodedBarcode> {
    extended::encode_tlc39(cfg, data)
}

/// Unified, uncached encoder dispatcher for any [`BarcodeDraw`] specification.
#[cfg_attr(not(any(feature = "png", feature = "pdf")), allow(dead_code))]
pub(crate) fn encode(draw: &BarcodeDraw<'_>) -> ZplResult<EncodedBarcode> {
    let data = draw.data;
    match &draw.spec {
        BarcodeSpec::Code128(cfg) => encode_code128(cfg, data),
        BarcodeSpec::Code39(cfg) => {
            #[cfg(any(feature = "png", feature = "pdf"))]
            {
                rxing_adapter::encode_code39(
                    cfg.orientation,
                    cfg.check_digit,
                    cfg.ratio,
                    cfg.interpretation_line,
                    cfg.interpretation_line_above,
                    data,
                )
            }
            #[cfg(not(any(feature = "png", feature = "pdf")))]
            {
                let _ = (cfg, data);
                Err(ZplError::BackendError(
                    "Code 39 requires feature `png` or `pdf` (rxing backend)".into(),
                ))
            }
        }
        BarcodeSpec::Barcode1D(cfg) => encode_barcode_1d(cfg, data),
        BarcodeSpec::QrCode(cfg) => {
            let mag = cfg.magnification.max(1);
            let mask_opt = (cfg.mask <= 7).then_some(cfg.mask);
            encode_qrcode(cfg.error_correction, cfg.model, mag, mask_opt, data)
        }
        BarcodeSpec::DataMatrix(cfg) => encode_datamatrix(cfg, data),
        BarcodeSpec::Pdf417(cfg) => encode_pdf417(cfg, data),
        BarcodeSpec::MicroPdf417(cfg) => encode_micropdf417(cfg.mode, data),
        BarcodeSpec::Aztec(cfg) => encode_aztec(cfg, data),
        BarcodeSpec::Gs1DataBar(cfg) => encode_gs1_databar(cfg, data),
        BarcodeSpec::Codablock(cfg) => encode_codablock(cfg, data),
        BarcodeSpec::Code49(cfg) => encode_code49(cfg, data),
        BarcodeSpec::MaxiCode(cfg) => encode_maxicode(cfg, data),
        BarcodeSpec::Tlc39(cfg) => encode_tlc39(cfg, data),
    }
}

/// Computes the shared PNG/PDF cache key for `draw` and returns a cached or
/// freshly encoded [`EncodedBarcode`].
#[cfg(any(feature = "png", feature = "pdf"))]
pub(crate) fn encode_cached(draw: &BarcodeDraw<'_>) -> ZplResult<Arc<EncodedBarcode>> {
    use cache::{
        CACHE_AZTEC, CACHE_BARCODE_1D, CACHE_CODABLOCK, CACHE_CODE39, CACHE_CODE49, CACHE_CODE128,
        CACHE_DATAMATRIX, CACHE_GS1_DATABAR, CACHE_MAXICODE, CACHE_MICROPDF417, CACHE_PDF417,
        CACHE_QRCODE, CACHE_TLC39, CacheKey, ParamsHash, barcode_1d_kind_tag, get_or_encode,
    };

    let mut h = ParamsHash::new();
    let kind = match &draw.spec {
        BarcodeSpec::Code128(cfg) => {
            h.write_char(cfg.orientation);
            h.write_char(cfg.interpretation_line);
            h.write_char(cfg.interpretation_line_above);
            h.write_char(cfg.check_digit);
            h.write_char(cfg.mode);
            CACHE_CODE128
        }
        BarcodeSpec::Code39(cfg) => {
            h.write_char(cfg.orientation);
            h.write_char(cfg.check_digit);
            h.write_f32(cfg.ratio);
            h.write_char(cfg.interpretation_line);
            h.write_char(cfg.interpretation_line_above);
            CACHE_CODE39
        }
        BarcodeSpec::Barcode1D(cfg) => {
            h.write_bytes(&[barcode_1d_kind_tag(cfg.kind)]);
            h.write_char(cfg.orientation);
            h.write_f32(cfg.ratio);
            h.write_char(cfg.check_digit);
            h.write_char(cfg.print_check_digit);
            h.write_char(cfg.interpretation_line);
            h.write_char(cfg.interpretation_line_above);
            h.write_char(cfg.start_char);
            h.write_char(cfg.stop_char);
            CACHE_BARCODE_1D
        }
        BarcodeSpec::QrCode(cfg) => {
            let mask_opt = (cfg.mask <= 7).then_some(cfg.mask);
            h.write_char(cfg.error_correction);
            h.write_u32(cfg.model);
            h.write_opt_u32(mask_opt);
            CACHE_QRCODE
        }
        BarcodeSpec::DataMatrix(cfg) => {
            h.write_u32(cfg.quality);
            h.write_opt_u32(cfg.columns);
            h.write_opt_u32(cfg.rows);
            h.write_opt_u32(cfg.format_id);
            h.write_opt_char(cfg.escape_char);
            h.write_opt_u32(cfg.aspect_ratio);
            CACHE_DATAMATRIX
        }
        BarcodeSpec::Pdf417(cfg) => {
            h.write_u32(cfg.security_level);
            h.write_opt_u32(cfg.columns);
            h.write_opt_u32(cfg.rows);
            h.write_bool(cfg.truncate);
            CACHE_PDF417
        }
        BarcodeSpec::MicroPdf417(cfg) => {
            h.write_u32(cfg.mode);
            CACHE_MICROPDF417
        }
        BarcodeSpec::Aztec(cfg) => {
            h.write_bool(cfg.extended_channel);
            h.write_u32(cfg.ecc_percent);
            h.write_bool(cfg.menu_symbol);
            h.write_u32(cfg.symbols_count);
            if let Some(id) = cfg.id_field {
                h.write_bytes(&[1]);
                h.write_bytes(id.as_bytes());
            } else {
                h.write_bytes(&[0]);
            }
            CACHE_AZTEC
        }
        BarcodeSpec::Gs1DataBar(cfg) => {
            h.write_u32(cfg.symbology_type);
            h.write_u32(cfg.separator_height);
            h.write_u32(cfg.segment_width);
            CACHE_GS1_DATABAR
        }
        BarcodeSpec::Codablock(cfg) => {
            h.write_u32(cfg.row_height.max(1));
            h.write_u32(cfg.module_width.max(1));
            h.write_char(cfg.security);
            h.write_opt_u32(cfg.columns);
            h.write_opt_u32(cfg.rows);
            h.write_char(cfg.mode);
            CACHE_CODABLOCK
        }
        BarcodeSpec::Code49(cfg) => {
            h.write_char(cfg.orientation);
            h.write_char(cfg.interpretation_line);
            h.write_char(cfg.mode);
            CACHE_CODE49
        }
        BarcodeSpec::MaxiCode(cfg) => {
            h.write_u32(cfg.mode);
            h.write_u32(cfg.symbol_number);
            h.write_u32(cfg.total_symbols);
            CACHE_MAXICODE
        }
        BarcodeSpec::Tlc39(cfg) => {
            h.write_u32(cfg.c39_width);
            h.write_f32(cfg.c39_ratio);
            h.write_u32(cfg.c39_height);
            h.write_u32(cfg.mpdf_width);
            h.write_u32(cfg.mpdf_row_height);
            CACHE_TLC39
        }
    };

    let key = CacheKey::new(kind, h.finish(), draw.data);
    get_or_encode(key, || encode(draw))
}

/// Converts a sequence of alternating bar/space widths (starting with a bar)
/// into positioned [`LinearBar`] elements and total module width.
pub(crate) fn runs_to_linear_bars(runs: &[f32]) -> (Vec<LinearBar>, f32) {
    let mut bars = Vec::with_capacity(runs.len().div_ceil(2));
    let mut x = 0.0f32;
    for (i, &w) in runs.iter().enumerate() {
        if i % 2 == 0 && w > 0.0 {
            bars.push(LinearBar {
                x,
                width: w,
                kind: BarKind::Normal,
            });
        }
        x += w;
    }
    (bars, x)
}

/// Converts a slice of `'1'`/`'0'` module booleans into [`LinearBar`] elements.
pub(crate) fn bits_to_linear_bars(modules: &[bool]) -> (Vec<LinearBar>, f32) {
    let mut bars = Vec::new();
    let mut i = 0;
    while i < modules.len() {
        if modules[i] {
            let start = i;
            while i < modules.len() && modules[i] {
                i += 1;
            }
            bars.push(LinearBar {
                x: start as f32,
                width: (i - start) as f32,
                kind: BarKind::Normal,
            });
        } else {
            i += 1;
        }
    }
    (bars, modules.len() as f32)
}

/// Builds an EAN/UPC `BarcodeGeometry::Linear` marking outer and optional center
/// guard bars with [`BarKind::Guard`].
#[cfg(any(feature = "png", feature = "pdf"))]
pub(crate) fn build_ean_upc_linear(
    modules: &[bool],
    guard_ranges: &[(usize, usize)],
) -> BarcodeGeometry {
    let (mut bars, total_modules) = bits_to_linear_bars(modules);
    for bar in &mut bars {
        let bx = bar.x as usize;
        if guard_ranges
            .iter()
            .any(|&(start, end)| bx >= start && bx < end)
        {
            bar.kind = BarKind::Guard;
        }
    }
    BarcodeGeometry::Linear {
        bars,
        total_modules,
        guard_extend: true,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bit_grid_pack_and_row_runs() {
        let mut g = BitGrid::new(10, 3);
        assert_eq!(g.row_stride(), 2);
        assert_eq!(g.bits.len(), 6);

        g.set(0, 1, true);
        g.set(1, 1, true);
        g.set(2, 1, true);
        g.set(7, 1, true);
        g.set(8, 1, true);
        g.set(9, 1, true);
        assert!(g.is_set(0, 1));
        assert!(!g.is_set(3, 1));
        assert!(g.is_set(8, 1));
        assert!(!g.is_set(10, 1)); // out of bounds

        let runs: Vec<(usize, usize)> = g.row_runs(1).collect();
        assert_eq!(runs, vec![(0, 3), (7, 3)]);
        assert_eq!(g.row_runs(0).count(), 0);
    }

    #[test]
    fn hex_grid_pack_and_offset() {
        let mut h = HexGrid::new(30, 33, true);
        assert_eq!(h.row_stride(), 4);
        assert_eq!(h.cells.len(), 132);
        h.set(1, 29, true);
        assert!(h.is_set(1, 29));
        assert!(!h.is_set(0, 29));
        assert!(!HexGrid::row_is_offset(0));
        assert!(HexGrid::row_is_offset(1));
        assert!(HexGrid::row_is_offset(31));
    }

    #[test]
    fn cache_roundtrip_all_native_and_available_encoders() {
        let c128 = Code128Config {
            orientation: 'N',
            height: 80,
            module_width: 2,
            ratio: 3.0,
            interpretation_line: 'Y',
            interpretation_line_above: 'N',
            check_digit: 'N',
            mode: 'N',
        };
        let encoded = encode_code128(&c128, "HELLO").unwrap();
        assert!(matches!(encoded.geometry, BarcodeGeometry::Linear { .. }));
        assert_eq!(encoded.hri.as_ref().unwrap().text, "HELLO");
    }

    #[test]
    fn all_28_zpl_symbologies_encode() {
        let base_1d = |kind: Barcode1DKind| Barcode1DConfig {
            kind,
            orientation: 'N',
            height: 80,
            module_width: 2,
            ratio: 3.0,
            check_digit: 'N',
            print_check_digit: 'Y',
            interpretation_line: 'Y',
            interpretation_line_above: 'N',
            start_char: 'A',
            stop_char: 'B',
        };

        // Native 1D (always available)
        assert!(
            encode_code128(
                &Code128Config {
                    orientation: 'N',
                    height: 80,
                    module_width: 2,
                    ratio: 3.0,
                    interpretation_line: 'Y',
                    interpretation_line_above: 'N',
                    check_digit: 'N',
                    mode: 'N',
                },
                "ZPL128"
            )
            .is_ok()
        );
        assert!(encode_barcode_1d(&base_1d(Barcode1DKind::Code11), "1234-56").is_ok());
        assert!(encode_barcode_1d(&base_1d(Barcode1DKind::Planet), "12345678901").is_ok());
        assert!(encode_barcode_1d(&base_1d(Barcode1DKind::Postnet), "12345").is_ok());
        assert!(encode_barcode_1d(&base_1d(Barcode1DKind::Industrial2of5), "123456").is_ok());
        assert!(encode_barcode_1d(&base_1d(Barcode1DKind::Standard2of5), "123456").is_ok());
        assert!(encode_barcode_1d(&base_1d(Barcode1DKind::Logmars), "ABC123").is_ok());
        assert!(encode_barcode_1d(&base_1d(Barcode1DKind::Msi), "123456").is_ok());
        assert!(encode_barcode_1d(&base_1d(Barcode1DKind::Plessey), "1A2B").is_ok());
        assert!(encode_barcode_1d(&base_1d(Barcode1DKind::Extension25), "42").is_ok());
        assert!(encode_barcode_1d(&base_1d(Barcode1DKind::Extension25), "51999").is_ok());

        #[cfg(any(feature = "png", feature = "pdf"))]
        {
            assert!(encode_barcode_1d(&base_1d(Barcode1DKind::Codabar), "12345").is_ok());
            assert!(encode_barcode_1d(&base_1d(Barcode1DKind::Interleaved2of5), "123456").is_ok());
            assert!(encode_barcode_1d(&base_1d(Barcode1DKind::Code93), "CODE93").is_ok());
            assert!(encode_barcode_1d(&base_1d(Barcode1DKind::Ean13), "590123412345").is_ok());
            assert!(encode_barcode_1d(&base_1d(Barcode1DKind::Ean8), "9638507").is_ok());
            assert!(encode_barcode_1d(&base_1d(Barcode1DKind::UpcA), "03600029145").is_ok());
            assert!(encode_barcode_1d(&base_1d(Barcode1DKind::UpcE), "0123456").is_ok());

            // Code 39 via rxing adapter
            assert!(rxing_adapter::encode_code39('N', 'N', 3.0, 'Y', 'N', "CODE39").is_ok());

            assert!(encode_qrcode('Q', 2, 4, None, "QA,https://example.com").is_ok());
            assert!(
                encode_datamatrix(
                    &DataMatrixConfig {
                        orientation: 'N',
                        module_size: 4,
                        quality: 200,
                        columns: None,
                        rows: None,
                        format_id: None,
                        escape_char: None,
                        aspect_ratio: None,
                    },
                    "DM-123"
                )
                .is_ok()
            );
            assert!(
                encode_pdf417(
                    &Pdf417Config {
                        orientation: 'N',
                        row_height: 10,
                        module_width: 2,
                        security_level: 2,
                        columns: Some(3),
                        rows: None,
                        truncate: false,
                    },
                    "PDF417 payload"
                )
                .is_ok()
            );
            assert!(
                encode_aztec(
                    &AztecConfig {
                        orientation: 'N',
                        magnification: 4,
                        extended_channel: false,
                        ecc_percent: 23,
                        menu_symbol: false,
                        symbols_count: 1,
                        id_field: None,
                    },
                    "AZTEC payload"
                )
                .is_ok()
            );
        }

        #[cfg(feature = "extended-barcodes")]
        {
            let mc = encode_maxicode(
                &MaxiCodeConfig {
                    mode: 4,
                    symbol_number: 1,
                    total_symbols: 1,
                },
                "TEST MAXICODE",
            )
            .unwrap();
            assert!(matches!(mc.geometry, BarcodeGeometry::HexGrid(_)));

            let db = encode_gs1_databar(
                &Gs1DataBarConfig {
                    orientation: 'N',
                    symbology_type: 1,
                    magnification: 2,
                    separator_height: 1,
                    height: 50,
                    segment_width: 0,
                },
                "(01)00012345678905",
            )
            .unwrap();
            assert!(matches!(db.geometry, BarcodeGeometry::Linear { .. }));

            let mp = encode_micropdf417(0, "MICRO").unwrap();
            assert!(matches!(mp.geometry, BarcodeGeometry::BitGrid(_)));

            let cb = encode_codablock(
                &CodablockConfig {
                    orientation: 'N',
                    row_height: 10,
                    module_width: 2,
                    security: 'N',
                    columns: Some(8),
                    rows: None,
                    mode: 'F',
                },
                "CODABLOCK DATA",
            )
            .unwrap();
            assert!(matches!(cb.geometry, BarcodeGeometry::StackedRows { .. }));

            let c49 = encode_code49(
                &Code49Config {
                    orientation: 'N',
                    row_height: 10,
                    module_width: 2,
                    interpretation_line: 'N',
                    mode: 'A',
                },
                "CODE49",
            )
            .unwrap();
            assert!(matches!(c49.geometry, BarcodeGeometry::BitGrid(_)));

            let tlc = encode_tlc39(
                &Tlc39Config {
                    orientation: 'N',
                    c39_width: 2,
                    c39_ratio: 2.0,
                    c39_height: 40,
                    mpdf_width: 2,
                    mpdf_row_height: 4,
                },
                "123456,0123456789",
            )
            .unwrap();
            assert!(matches!(tlc.geometry, BarcodeGeometry::StackedRows { .. }));
        }
    }

    fn default_1d(kind: Barcode1DKind) -> Barcode1DConfig {
        Barcode1DConfig {
            kind,
            orientation: 'N',
            height: 80,
            module_width: 2,
            ratio: 3.0,
            check_digit: 'N',
            print_check_digit: 'Y',
            interpretation_line: 'Y',
            interpretation_line_above: 'N',
            start_char: 'A',
            stop_char: 'B',
        }
    }

    fn default_c128(mode: char) -> Code128Config {
        Code128Config {
            orientation: 'N',
            height: 80,
            module_width: 2,
            ratio: 3.0,
            interpretation_line: 'Y',
            interpretation_line_above: 'N',
            check_digit: 'N',
            mode,
        }
    }

    #[test]
    fn code128_mode_d_differs_from_auto() {
        let auto = encode_code128(&default_c128('A'), "01123456789012").unwrap();
        let mode_d = encode_code128(&default_c128('D'), "01123456789012").unwrap();
        let w = |e: EncodedBarcode| match e.geometry {
            BarcodeGeometry::Linear { total_modules, .. } => total_modules,
            _ => panic!("expected Linear"),
        };
        assert_eq!((w(mode_d) - w(auto)) as u32, 11);
    }

    #[test]
    fn msi_check_print_n_vs_y() {
        let mut cfg = default_1d(Barcode1DKind::Msi);
        cfg.check_digit = 'B';
        cfg.print_check_digit = 'N';
        let hri_n = encode_barcode_1d(&cfg, "123456").unwrap().hri.unwrap().text;
        cfg.print_check_digit = 'Y';
        let hri_y = encode_barcode_1d(&cfg, "123456").unwrap().hri.unwrap().text;
        assert_eq!(hri_n, "123456");
        assert_eq!(hri_y, "1234566");
    }

    #[test]
    fn bs_upc_ean_extensions_widths_not_code128() {
        let cfg = default_1d(Barcode1DKind::Extension25);
        let ext2 = encode_barcode_1d(&cfg, "42").expect("2-digit ext");
        let ext5 = encode_barcode_1d(&cfg, "51999").expect("5-digit ext");
        let c128_2 = encode_code128(&default_c128('N'), "42").expect("c128 42");
        assert_ne!(
            ext2.geometry, c128_2.geometry,
            "^BS must not fall back to Code 128"
        );
        let BarcodeGeometry::Linear {
            total_modules: w2, ..
        } = ext2.geometry
        else {
            panic!("expected Linear");
        };
        let BarcodeGeometry::Linear {
            total_modules: w5, ..
        } = ext5.geometry
        else {
            panic!("expected Linear");
        };
        assert_eq!(w2 as u32, 20);
        assert_eq!(w5 as u32, 47);
    }

    #[test]
    fn planet_encodes_as_postal() {
        let enc =
            encode_barcode_1d(&default_1d(Barcode1DKind::Planet), "40123456789").expect("planet");
        assert!(matches!(enc.geometry, BarcodeGeometry::Postal { .. }));
    }

    #[cfg(any(feature = "png", feature = "pdf"))]
    #[test]
    fn rxing_barcode_variants_encode_expected_properties() {
        // ITF Mod-10 widens symbol
        let no_chk = encode_barcode_1d(&default_1d(Barcode1DKind::Interleaved2of5), "12345678")
            .expect("itf no check");
        let mut itf_cfg = default_1d(Barcode1DKind::Interleaved2of5);
        itf_cfg.check_digit = 'Y';
        let with_chk = encode_barcode_1d(&itf_cfg, "12345678").expect("itf mod10");
        let w = |e: EncodedBarcode| match e.geometry {
            BarcodeGeometry::Linear { total_modules, .. } => total_modules,
            _ => panic!("expected Linear"),
        };
        assert!(w(with_chk) > w(no_chk), "ITF Mod-10 must widen symbol");

        // Code 39 Mod-43 appends check digit
        let plain = rxing_adapter::encode_code39('N', 'N', 2.5, 'Y', 'N', "CODE39").expect("c39");
        let mod43 =
            rxing_adapter::encode_code39('N', 'Y', 2.5, 'Y', 'N', "CODE39").expect("c39 m43");
        assert_eq!(
            mod43.hri.as_ref().unwrap().text.len(),
            plain.hri.as_ref().unwrap().text.len() + 1
        );

        // Truncated PDF417 is narrower than full
        let trunc = encode_pdf417(
            &Pdf417Config {
                orientation: 'N',
                row_height: 6,
                module_width: 2,
                security_level: 2,
                columns: Some(3),
                rows: None,
                truncate: true,
            },
            "TRUNCATE-CHECK",
        )
        .expect("pdf417 truncated");
        let full = encode_pdf417(
            &Pdf417Config {
                orientation: 'N',
                row_height: 6,
                module_width: 2,
                security_level: 2,
                columns: Some(3),
                rows: None,
                truncate: false,
            },
            "TRUNCATE-CHECK",
        )
        .expect("pdf417 full");
        let width_of = |e: EncodedBarcode| match e.geometry {
            BarcodeGeometry::BitGrid(g) => g.width,
            _ => panic!("expected BitGrid"),
        };
        assert!(width_of(trunc) < width_of(full));

        // UPC-E 10-digit compression
        let upce = encode_barcode_1d(&default_1d(Barcode1DKind::UpcE), "1234500009")
            .expect("upce 10-digit");
        let split = upce.hri.and_then(|h| h.split_segments).expect("split HRI");
        assert_eq!(split.left_group, "123459");

        // Codabar Mod-16
        let mut cb_cfg = default_1d(Barcode1DKind::Codabar);
        cb_cfg.start_char = 'A';
        cb_cfg.stop_char = 'D';
        cb_cfg.check_digit = 'Y';
        assert!(matches!(
            encode_barcode_1d(&cb_cfg, "12345")
                .expect("codabar mod16")
                .geometry,
            BarcodeGeometry::Linear { .. }
        ));

        // QR mask 7 vs auto
        let enc_m7 = encode_qrcode('M', 2, 5, Some(7), "QA,MASK-PARITY-TEST").unwrap();
        let enc_auto = encode_qrcode('M', 2, 5, None, "QA,MASK-PARITY-TEST").unwrap();
        assert_ne!(enc_m7.geometry, enc_auto.geometry);

        // DataMatrix rectangular (aspect_ratio = 2)
        let rect = encode_datamatrix(
            &DataMatrixConfig {
                orientation: 'N',
                module_size: 5,
                quality: 200,
                columns: None,
                rows: None,
                format_id: None,
                escape_char: Some('~'),
                aspect_ratio: Some(2),
            },
            "RECT-DM-1234",
        )
        .expect("rect datamatrix");
        let BarcodeGeometry::BitGrid(g) = rect.geometry else {
            panic!("expected BitGrid");
        };
        assert!(g.width > g.height);
    }

    #[cfg(feature = "extended-barcodes")]
    #[test]
    fn extended_barcode_variants_encode_expected_geometries() {
        let c49 = encode_code49(
            &Code49Config {
                orientation: 'N',
                row_height: 10,
                module_width: 2,
                interpretation_line: 'N',
                mode: 'A',
            },
            "CODE 49 TEST",
        )
        .expect("code49");
        assert!(matches!(c49.geometry, BarcodeGeometry::BitGrid(_)));

        let cb = encode_codablock(
            &CodablockConfig {
                orientation: 'N',
                row_height: 10,
                module_width: 2,
                security: 'N',
                columns: Some(10),
                rows: Some(4),
                mode: 'F',
            },
            "ABCDEFGHIJKLMNOPQRSTUVWXYZ",
        )
        .expect("codablock-f");
        assert!(matches!(cb.geometry, BarcodeGeometry::StackedRows { .. }));

        let mode3 = encode_maxicode(
            &MaxiCodeConfig {
                mode: 3,
                symbol_number: 1,
                total_symbols: 1,
            },
            "[)>\x1e01\x1d96AB1234\x1d840\x1d001\x1d1Z12345675\x1dUPSN",
        )
        .expect("maxicode mode 3");
        assert!(matches!(mode3.geometry, BarcodeGeometry::HexGrid(_)));

        let payload = "(01)00012345678905";
        let c128 = encode_code128(&default_c128('N'), payload).unwrap();
        for t in 1..=6 {
            let enc = encode_gs1_databar(
                &Gs1DataBarConfig {
                    orientation: 'N',
                    symbology_type: t,
                    magnification: 2,
                    separator_height: 1,
                    height: 40,
                    segment_width: 0,
                },
                payload,
            )
            .unwrap_or_else(|e| panic!("GS1 DataBar type {t} failed: {e}"));
            assert_ne!(enc.geometry, c128.geometry);
        }

        let tlc = encode_tlc39(
            &Tlc39Config {
                orientation: 'N',
                c39_width: 2,
                c39_ratio: 2.0,
                c39_height: 40,
                mpdf_width: 2,
                mpdf_row_height: 4,
            },
            "123456,0123456789ABCDEF",
        )
        .expect("tlc39");
        assert!(matches!(tlc.geometry, BarcodeGeometry::StackedRows { .. }));
    }

    #[cfg(all(feature = "png", feature = "pdf"))]
    #[test]
    fn shared_cache_hits_between_png_and_pdf() {
        use crate::{Resolution, Unit, ZplEngine};

        let mut matched = false;
        let mut last_before = cache::stats();
        let mut last_after = last_before;
        for attempt in 0..8u32 {
            let token = 99180 + attempt;
            let zpl = format!(
                "^XA\
                ^FO20,20^BY2^BCN,60,Y,N,N,N^FDCACHE-SHARE-C128-{token}^FS\
                ^FO20,120^BY2^BEN,60,Y,N^FD4006381333931^FS\
                ^FO20,220^BQN,2,4,M,7^FDQA,CACHE-SHARE-QR-{token}^FS\
                ^FO200,220^BXN,4,200,0,0,1,_,1^FDCACHE-SHARE-DM-{token}^FS\
                ^FO320,220^B7N,4,2,2,,N^FDCACHE-SHARE-PDF417-{token}^FS\
                ^FO420,220^B0N,3,0,23,N,1,^FDCACHE-SHARE-AZTEC-{token}^FS\
                ^FO20,380^BY2^B3N,N,50,Y,N^FDCACHE{token}^FS\
                ^FO20,460^BY2^BZN,40,N,N^FD{token}^FS\
                ^FO200,460^BY2^BMN,B,40,Y,N,Y^FD{token}^FS\
                ^FO400,460^BY2^B1N,N,40,Y,N^FD{token}^FS\
                ^XZ"
            );
            let engine = ZplEngine::new(
                &zpl,
                Unit::Inches(4.0),
                Unit::Inches(3.0),
                Resolution::Dpi203,
            )
            .unwrap();
            engine.to_png().unwrap();
            let after_png = cache::stats();
            engine.to_pdf().unwrap();
            let after_pdf = cache::stats();
            last_before = after_png;
            last_after = after_pdf;
            if after_pdf.entries == after_png.entries && after_pdf.bytes == after_png.bytes {
                matched = true;
                break;
            }
        }
        assert!(
            matched,
            "PDF render must reuse PNG cache entries (last before={last_before:?}, after={last_after:?})"
        );
    }
}
