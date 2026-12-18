use super::commons::{Barcode1DKind, Justification, YesNo};

/// Represents the supported ZPL commands in the AST.
#[derive(Debug, Clone)]
#[allow(dead_code, clippy::enum_variant_names)]
pub enum Command {
    /// ^XA - Start Format
    /// Starts the definition of a label format.
    StartFormat,

    /// ^XZ - End Format
    /// Terminates the definition of a label format.
    EndFormat,

    /// ^LH - Label Home
    /// Defines the default home position for the label.
    LabelHome {
        /// X coordinate of the home position (in dots)
        x: Option<u32>,
        /// Y coordinate of the home position (in dots)
        y: Option<u32>,
    },

    /// ^LL - Label Length
    /// Defines the length of the label (Y axis).
    LabelLength {
        /// Length of the label in dots
        length: Option<u32>,
    },

    /// ^PW - Print Width
    /// Sets the label width in dots.
    PrintWidth {
        /// Label width in dots
        width: Option<u32>,
    },

    /// ^FO - Field Origin
    /// Sets the top-left corner of the field area relative to the Label Home.
    FieldOrigin {
        /// X coordinate (in dots)
        x: Option<u32>,
        /// Y coordinate (in dots)
        y: Option<u32>,
        /// Optional justification (0=left, 1=right, 2=auto)
        justification: Option<u32>,
    },

    /// ^FT - Field Typeset
    /// Sets the field position relative to the Label Home, defining the font's base point.
    FieldTypeset {
        /// X coordinate (in dots)
        x: Option<u32>,
        /// Y coordinate (in dots)
        y: Option<u32>,
        /// Optional justification (0=left, 1=right, 2=auto)
        justification: Option<u32>,
    },

    /// ^FW - Field Orientation
    /// Sets the default orientation and justification for subsequent fields.
    FieldOrientation {
        /// Default orientation (N, R, I, B)
        orientation: Option<char>,
        /// Optional default justification (0=left, 1=right, 2=auto)
        justification: Option<u32>,
    },

    /// ^FS - Field Separator
    /// Indicates the end of a field definition.
    FieldSeparator,

    /// ^LR - Label Reverse
    /// Inverts the printing of the entire label (white on black).
    LabelReverse {
        /// Reverse label (Y/N)
        reverse: Option<YesNo>,
    },

    /// ^FX - Comment
    /// A comment that does not print or affect the label.
    Comment {
        /// Comment text
        text: String,
    },

    /// ^A - Font Specification (Full)
    /// Specifies the font to be used in the following text field.
    FontSpecFull {
        /// Font name/letter (A-Z, 0-9)
        font_name: char,
        /// Field orientation (N, R, I, B)
        orientation: Option<char>,
        /// Character height in dots
        height: Option<u32>,
        /// Character width in dots
        width: Option<u32>,
    },

    /// ^A@ - Use Font Name to Call Font
    /// Selects a font by stored name/path (`^A@o,h,w,d:o.x`).
    FontByName {
        /// Field orientation (N, R, I, B)
        orientation: Option<char>,
        /// Character height in dots
        height: Option<u32>,
        /// Character width in dots
        width: Option<u32>,
        /// Stored font name (e.g., `E:FONT.TTF`)
        name: Option<String>,
    },

    /// ^CF - Change Default Font
    /// Sets the default alphanumeric font.
    FontSpec {
        /// Optional font name/letter (omitted keeps current default)
        font_name: Option<char>,
        /// Character height
        height: Option<u32>,
        /// Character width
        width: Option<u32>,
    },

    /// ^FD - Field Data
    /// Defines the data to be printed in the field.
    FieldData {
        /// Data string
        data: String,
    },

    /// ^FV - Field Variable Data
    /// Defines variable data for a stored format field.
    FieldVariableData {
        /// Variable field data string
        data: String,
    },

    /// ^FB - Field Block
    /// Formats a block of text within a defined rectangle.
    FieldBlock {
        /// Width of the text block
        width: Option<u32>,
        /// Maximum number of lines
        max_lines: Option<u32>,
        /// Extra space between lines (signed, -9999..9999)
        line_spacing: Option<i32>,
        /// Text justification (L, C, R, J)
        justification: Option<Justification>,
        /// Indentation for the second line onwards
        indent: Option<u32>,
    },

    /// ^CI - Change International Font/Encoding
    /// Changes the character set or international encoding, with optional remap pairs.
    ChangeIntFont {
        /// Character set identifier
        charset: Option<u32>,
        /// Optional `(source, destination)` character remapping pairs
        remaps: Vec<(u32, u32)>,
    },

    /// ^FR - Field Reverse Print
    /// Prints the field as white on black (inverted).
    FieldReverse,

    /// ^GB - Graphic Box
    /// Draws boxes or lines.
    GraphicBox {
        /// Box width (omitted defaults to thickness)
        width: Option<u32>,
        /// Box height (omitted defaults to thickness)
        height: Option<u32>,
        /// Border thickness
        border_thickness: Option<u32>,
        /// Line color (B=Black, W=White)
        line_color: Option<char>,
        /// Corner rounding (0-8)
        corner_rounding: Option<u32>,
    },

    /// ^GC - Graphic Circle
    /// Draws a circle.
    GraphicCircle {
        /// Circle diameter
        diameter: Option<u32>,
        /// Border thickness
        border_thickness: Option<u32>,
        /// Line color
        line_color: Option<char>,
    },

    /// ^GE - Graphic Ellipse
    /// Draws an ellipse.
    GraphicEllipse {
        /// Ellipse width
        width: Option<u32>,
        /// Ellipse height
        height: Option<u32>,
        /// Border thickness
        border_thickness: Option<u32>,
        /// Line color
        line_color: Option<char>,
    },

    /// ^GF - Graphic Field
    /// Allows downloading graphic data directly to the bitmap buffer.
    GraphicField {
        /// Compression type (A, B, C)
        compression_type: Option<char>,
        /// Total binary data byte count
        binary_byte_count: Option<u32>,
        /// Total graphic field byte count
        graphic_field_count: Option<u32>,
        /// Bytes per data row
        bytes_per_row: Option<u32>,
        /// Image data (hexadecimal or binary)
        data: String,
    },

    /// ^GIC - Custom Image Color (Extension)
    /// Custom command to load color images with width, height and base64 data.
    CustomImage {
        /// Image width
        width: u32,
        /// Image height
        height: u32,
        /// Base64 encoded image data
        data: String,
    },

    /// ^GTC - Custom Text Color (Extension)
    /// Custom command to set the color of subsequent text fields.
    GraphicTextColor {
        /// Color in hex format (e.g., #FF0000)
        color: String,
    },

    /// ^GLC - Custom Line Color (Extension)
    /// Custom command to set the color of subsequent graphic elements.
    GraphicLineColor {
        /// Color in hex format (e.g., #FF0000)
        color: String,
    },

    /// ^IFC - If Condition Custom
    /// Custom command to render the current field only if a variable matches a value.
    IfCondition {
        /// The variable name
        variable: String,
        /// The expected value to match
        value: String,
    },

    /// ^BC - Code 128 Barcode
    /// Code 128 Barcode (Subsets A, B, and C).
    Code128 {
        /// Orientation
        orientation: Option<char>,
        /// Bar height
        height: Option<u32>,
        /// Print interpretation line (Y/N)
        interpretation_line: Option<char>,
        /// Interpretation line above (Y/N)
        interpretation_line_above: Option<char>,
        /// Verify check digit (Y/N)
        check_digit: Option<char>,
        /// Mode (N=Not selected, U=UCC Case Mode, A=Automatic, D=UCC/EAN Display)
        mode: Option<char>,
    },

    /// ^BQ - QR Code Barcode
    /// QR Code Barcode.
    QRCode {
        /// Orientation
        orientation: Option<char>,
        /// Model (1=Original, 2=Enhanced)
        model: Option<u32>,
        /// Magnification factor (1-10)
        magnification: Option<u32>,
        /// Error correction level (H, Q, M, L)
        error_correction: Option<char>,
        /// Data mask (0-7)
        mask: Option<u32>,
    },

    /// ^B3 - Code 39 Barcode
    /// Code 39 Barcode.
    Code39 {
        /// Orientation
        orientation: Option<char>,
        /// Check digit
        check_digit: Option<char>,
        /// Bar height
        height: Option<u32>,
        /// Print interpretation line
        interpretation_line: Option<char>,
        /// Interpretation line above
        interpretation_line_above: Option<char>,
    },

    /// Generic 1-D barcode commands sharing the `o,h,f,g,e` parameter shape:
    /// `^BE` (EAN-13), `^BU` (UPC-A), `^B2` (Interleaved 2 of 5), `^BA` (Code 93),
    /// `^B8` (EAN-8), `^B9` (UPC-E), `^BZ` (POSTNET), `^BS` (Extension 2/5),
    /// `^B1` (Code 11), `^B5` (PLANET), `^BI` (Industrial 2 of 5),
    /// `^BJ` (Standard 2 of 5), `^BL` (LOGMARS), `^BP` (Plessey).
    Barcode1D {
        /// Which symbology this command selects.
        kind: Barcode1DKind,
        /// Orientation (N, R, I, B)
        orientation: Option<char>,
        /// Bar height in dots
        height: Option<u32>,
        /// Print interpretation line (Y/N)
        interpretation_line: Option<char>,
        /// Interpretation line above (Y/N)
        interpretation_line_above: Option<char>,
        /// Check digit (Y/N), where applicable
        check_digit: Option<char>,
    },

    /// `^BK` - ANSI Codabar Barcode (`^BKo,e,h,f,g,k,l`).
    Codabar {
        /// Orientation (N, R, I, B)
        orientation: Option<char>,
        /// Check digit (`e`, currently N)
        check_digit: Option<char>,
        /// Bar height in dots (`h`)
        height: Option<u32>,
        /// Print interpretation line (`f`, Y/N)
        interpretation_line: Option<char>,
        /// Print interpretation line above (`g`, Y/N)
        interpretation_line_above: Option<char>,
        /// Start character (`k`, A/B/C/D)
        start_char: Option<char>,
        /// Stop character (`l`, A/B/C/D)
        stop_char: Option<char>,
    },

    /// `^BM` - MSI Barcode (`^BMo,b,h,f,g,e`).
    Msi {
        /// Orientation (N, R, I, B)
        orientation: Option<char>,
        /// Check digit selection (`b`, A/B/C/D)
        check_digit: Option<char>,
        /// Bar height in dots (`h`)
        height: Option<u32>,
        /// Print interpretation line (`f`, Y/N)
        interpretation_line: Option<char>,
        /// Print interpretation line above (`g`, Y/N)
        interpretation_line_above: Option<char>,
        /// Insert check digit in interpretation line (`e`, Y/N)
        print_check_digit: Option<char>,
    },

    /// `^BB` - CODABLOCK Barcode (`^BBo,h,s,c,r,m`).
    Codablock {
        /// Orientation (N, R, I, B)
        orientation: Option<char>,
        /// Bar height per row in dots (`h`)
        height: Option<u32>,
        /// Security level (`s`, Y/N)
        security: Option<char>,
        /// Number of characters per row (`c`, 2-62)
        columns: Option<u32>,
        /// Number of rows (`r`)
        rows: Option<u32>,
        /// Mode (`m`: A, E, F)
        mode: Option<char>,
    },

    /// `^B4` - Code 49 Barcode (`^B4o,h,f,m`).
    Code49 {
        /// Orientation (N, R, I, B)
        orientation: Option<char>,
        /// Bar height per row in dots (`h`)
        height: Option<u32>,
        /// Interpretation line position (`f`: N, A, B)
        interpretation_line: Option<char>,
        /// Starting mode (`m`: 0-5 or A)
        mode: Option<char>,
    },

    /// `^BD` - UPS MaxiCode Barcode (`^BDm,n,t`).
    MaxiCode {
        /// Mode (`m`: 2-6)
        mode: Option<u32>,
        /// Symbol number (`n`: 1-8)
        symbol_number: Option<u32>,
        /// Total number of symbols (`t`: 1-8)
        total_symbols: Option<u32>,
    },

    /// `^BT` - TLC39 Barcode (`^BTo,w1,r1,h1,w2,h2`).
    Tlc39 {
        /// Orientation (N, R, I, B)
        orientation: Option<char>,
        /// Narrow bar width of the linear Code 39 component (`w1`)
        c39_width: Option<u32>,
        /// Wide-to-narrow bar ratio of the Code 39 component (`r1`)
        c39_ratio: Option<f32>,
        /// Bar height of the Code 39 component (`h1`)
        c39_height: Option<u32>,
        /// Narrow bar width of the MicroPDF417 component (`w2`)
        mpdf_width: Option<u32>,
        /// Row height of the MicroPDF417 component (`h2`)
        mpdf_row_height: Option<u32>,
    },

    /// ^GD - Graphic Diagonal Line
    /// Draws a diagonal line.
    GraphicDiagonal {
        /// Box width in dots
        width: Option<u32>,
        /// Box height in dots
        height: Option<u32>,
        /// Line thickness in dots
        thickness: Option<u32>,
        /// Line color (B/W)
        line_color: Option<char>,
        /// Leaning: 'R' (`/`) or 'L' (`\`)
        diagonal_orientation: Option<char>,
    },

    /// ^BY - Barcode Field Default
    /// Changes the default values for barcodes.
    BarcodeDefault {
        /// Module width (in dots)
        module_width: Option<u32>,
        /// Wide to narrow bar ratio
        ratio: Option<f32>,
        /// Bar height
        height: Option<u32>,
    },

    /// ^BX - Data Matrix Barcode
    /// Two-dimensional Data Matrix Barcode (`^BXo,h,s,c,r,f,g,a`).
    DataMatrix {
        /// Orientation
        orientation: Option<char>,
        /// Dimensional height
        height: Option<u32>,
        /// Quality level
        quality: Option<u32>,
        /// Columns to encode
        columns: Option<u32>,
        /// Rows to encode
        rows: Option<u32>,
        /// Format ID (1-6)
        format_id: Option<u32>,
        /// Escape sequence control character
        escape_char: Option<char>,
        /// Aspect ratio (1=square, 2=rectangular)
        aspect_ratio: Option<u32>,
    },

    /// ^B7 - PDF417 Barcode
    /// Multi-dimensional PDF417 Barcode.
    Pdf417 {
        /// Orientation
        orientation: Option<char>,
        /// Bar height
        height: Option<u32>,
        /// Security level
        security_level: Option<u32>,
        /// Number of data columns
        columns: Option<u32>,
        /// Number of rows
        rows: Option<u32>,
        /// Truncate symbol (Y/N)
        truncate: Option<YesNo>,
    },

    /// ^BF - MicroPDF417 Barcode
    MicroPdf417 {
        /// Orientation (N, R, I, B)
        orientation: Option<char>,
        /// Bar height in dots
        height: Option<u32>,
        /// Mode (0-33)
        mode: Option<u32>,
    },

    /// ^B0 / ^BO - Aztec Code Barcode
    AztecCode {
        /// Orientation (N, R, I, B)
        orientation: Option<char>,
        /// Magnification factor (1-10)
        magnification: Option<u32>,
        /// Extended channel (Y/N)
        extended_channel: Option<bool>,
        /// Error control / ECC percentage (0-99)
        ecc_percent: Option<u32>,
        /// Menu symbol (Y/N)
        menu_symbol: Option<bool>,
        /// Symbols count for structured append
        symbols_count: Option<u32>,
        /// ID field for structured append
        id_field: Option<String>,
    },

    /// ^BR - GS1 DataBar / RSS Barcode
    GS1DataBar {
        /// Orientation (N, R, I, B)
        orientation: Option<char>,
        /// Symbology type (1=RSS14, 2=Truncated, 3=Stacked, etc.)
        symbology_type: Option<u32>,
        /// Magnification (1-10)
        magnification: Option<u32>,
        /// Separator height
        separator_height: Option<u32>,
        /// Barcode height in dots
        height: Option<u32>,
        /// Segment width (even numbers 2-22)
        segment_width: Option<u32>,
    },

    /// ^FH - Field Hexadecimal Escape
    FieldHexEscape {
        /// Hexadecimal indicator character (defaults to '_')
        indicator: Option<char>,
    },

    /// ~DG / ^DG - Download Graphic
    /// Stores a monochrome graphic in printer memory for recall with `^XG`.
    DownloadGraphic {
        /// Graphic name (`d:o.x`, e.g. `R:LOGO.GRF`)
        name: String,
        /// Total uncompressed bytes in the graphic
        total_bytes: u32,
        /// Number of bytes per row
        bytes_per_row: u32,
        /// Encoded graphic data (ASCII hex / Zebra RLE / `:Z64:` / `:B64:`)
        data: String,
    },

    /// ^XG - Recall Graphic
    /// Recalls a graphic previously downloaded with `~DG`/`^DG`.
    RecallGraphic {
        /// Graphic name (`d:o.x`)
        name: String,
        /// Horizontal magnification factor (1-10)
        mx: Option<u32>,
        /// Vertical magnification factor (1-10)
        my: Option<u32>,
    },

    /// ^PQ - Print Quantity
    /// Controls print quantity, pause, and replicate counts.
    PrintQuantity {
        /// Total quantity of labels to print
        quantity: Option<u32>,
        /// Pause and cut value
        pause_count: Option<u32>,
        /// Replicates of each serial number
        replicates: Option<u32>,
        /// Override pause count (Y/N)
        override_pause: Option<YesNo>,
        /// Cut on error label (Y/N)
        cut_on_error: Option<YesNo>,
    },

    /// ^SN - Serialization Data
    /// Generates sequential numbers across repeated labels.
    Serialization {
        /// Starting value
        starting_value: Option<String>,
        /// Increment/decrement value
        increment: Option<i32>,
        /// Add leading zeros (Y/N)
        leading_zeros: Option<YesNo>,
    },

    /// Unsupported or unknown command
    UnsupportedCommand {
        /// Command code (e.g., ^XY, ~SD)
        command: String,
        /// Raw command arguments
        args: String,
    },
}
