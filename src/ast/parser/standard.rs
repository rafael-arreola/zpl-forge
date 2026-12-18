use nom::{
    Parser,
    branch::alt,
    bytes::complete::{tag, take_till},
    combinator::{cut, map, opt},
};

use super::{
    Res, Span, cmd_prefix, finish_args, is_cmd_delim, is_command_end, opt_param, param, parse_char,
    parse_char_upper, parse_f32, parse_i32, parse_u32, parse_xy, parse_xyz, take_cmd_args,
};
use crate::ast::cmd;
use crate::ast::commons::{Barcode1DKind, Justification, YesNo};

/// ^XA - Start Format
pub fn cmd_xa(input: Span) -> Res<cmd::Command> {
    map(cmd_prefix("^XA"), |_| cmd::Command::StartFormat).parse(input)
}

/// ^XZ - End Format
pub fn cmd_xz(input: Span) -> Res<cmd::Command> {
    map(cmd_prefix("^XZ"), |_| cmd::Command::EndFormat).parse(input)
}

/// ^LH - Label Home
pub fn cmd_lh(input: Span) -> Res<cmd::Command> {
    let (input, _) = cmd_prefix("^LH").parse(input)?;
    let (input, (x, y)) = cut(parse_xy).parse(input)?;
    Ok((input, cmd::Command::LabelHome { x, y }))
}

/// ^LL - Label Length
pub fn cmd_ll(input: Span) -> Res<cmd::Command> {
    let (input, _) = cmd_prefix("^LL").parse(input)?;
    let (input, length) = cut(opt_param(parse_u32)).parse(input)?;
    Ok((input, cmd::Command::LabelLength { length }))
}

/// ^PW - Print Width
pub fn cmd_pw(input: Span) -> Res<cmd::Command> {
    let (input, _) = cmd_prefix("^PW").parse(input)?;
    let (input, width) = cut(opt_param(parse_u32)).parse(input)?;
    Ok((input, cmd::Command::PrintWidth { width }))
}

/// ^FO - Field Origin (`^FOx,y,z`)
pub fn cmd_fo(input: Span) -> Res<cmd::Command> {
    let (input, _) = cmd_prefix("^FO").parse(input)?;
    let (input, (x, y, justification)) = cut(parse_xyz).parse(input)?;
    Ok((
        input,
        cmd::Command::FieldOrigin {
            x,
            y,
            justification,
        },
    ))
}

/// ^FT - Field Typeset (`^FTx,y,z`)
pub fn cmd_ft(input: Span) -> Res<cmd::Command> {
    let (input, _) = cmd_prefix("^FT").parse(input)?;
    let (input, (x, y, justification)) = cut(parse_xyz).parse(input)?;
    Ok((
        input,
        cmd::Command::FieldTypeset {
            x,
            y,
            justification,
        },
    ))
}

/// ^FW - Field Orientation (`^FWo,z`)
pub fn cmd_fw(input: Span) -> Res<cmd::Command> {
    let (input, _) = cmd_prefix("^FW").parse(input)?;
    let (input, orientation) = cut(opt_param(parse_char_upper)).parse(input)?;
    let (input, justification) = param(parse_u32).parse(input)?;
    Ok((
        input,
        cmd::Command::FieldOrientation {
            orientation,
            justification,
        },
    ))
}

/// ^FS - Field Separator
pub fn cmd_fs(input: Span) -> Res<cmd::Command> {
    map(cmd_prefix("^FS"), |_| cmd::Command::FieldSeparator).parse(input)
}

/// ^LR - Label Reverse
pub fn cmd_lr(input: Span) -> Res<cmd::Command> {
    let (input, _) = cmd_prefix("^LR").parse(input)?;
    let (input, val_opt) = cut(opt_param(parse_char_upper)).parse(input)?;
    Ok((
        input,
        cmd::Command::LabelReverse {
            reverse: val_opt.map(YesNo::from),
        },
    ))
}

/// ^FX - Comment
pub fn cmd_fx(input: Span) -> Res<cmd::Command> {
    let (input, _) = cmd_prefix("^FX").parse(input)?;
    let (input, data) = take_cmd_args(input)?;
    Ok((
        input,
        cmd::Command::Comment {
            text: data.trim().to_owned(),
        },
    ))
}

/// ^A - Font Specification (Full) (`^Af,o,h,w`)
pub fn cmd_a(input: Span) -> Res<cmd::Command> {
    let (input, _) = cmd_prefix("^A").parse(input)?;
    let (input, font) = cut(parse_char_upper).parse(input)?;
    let (input, orientation_opt) = opt_param(parse_char_upper).parse(input)?;
    let (input, height_opt) = param(parse_u32).parse(input)?;
    let (input, width_opt) = param(parse_u32).parse(input)?;

    Ok((
        input,
        cmd::Command::FontSpecFull {
            font_name: font,
            orientation: orientation_opt,
            height: height_opt,
            width: width_opt,
        },
    ))
}

/// ^A@ - Use Font Name to Call Font (`^A@o,h,w,d:o.x`)
pub fn cmd_a_at(input: Span) -> Res<cmd::Command> {
    let (input, _) = cmd_prefix("^A@").parse(input)?;
    let (rest, args) = cut(take_cmd_args).parse(input)?;
    let (args_input, orientation) = opt_param(parse_char_upper).parse(args)?;
    let (args_input, height) = param(parse_u32).parse(args_input)?;
    let (args_input, width) = param(parse_u32).parse(args_input)?;
    let (args_input, name) = param(take_till(|c| c == ',' || is_cmd_delim(c)))
        .parse(args_input)
        .map(|(i, s)| (i, s.map(|v| v.trim().to_owned()).filter(|v| !v.is_empty())))?;
    finish_args(args_input)?;

    Ok((
        rest,
        cmd::Command::FontByName {
            orientation,
            height,
            width,
            name,
        },
    ))
}

/// ^CF - Change Default Font (`^CFf,h,w`)
pub fn cmd_cf(input: Span) -> Res<cmd::Command> {
    let (input, _) = cmd_prefix("^CF").parse(input)?;
    let (input, font_name) = cut(opt_param(parse_char_upper)).parse(input)?;
    let (input, height_opt) = param(parse_u32).parse(input)?;
    let (input, width_opt) = param(parse_u32).parse(input)?;

    Ok((
        input,
        cmd::Command::FontSpec {
            font_name,
            height: height_opt,
            width: width_opt,
        },
    ))
}

/// ^FD - Field Data
pub fn cmd_fd(input: Span) -> Res<cmd::Command> {
    let (input, _) = cmd_prefix("^FD").parse(input)?;
    let (input, data) = take_cmd_args(input)?;
    Ok((
        input,
        cmd::Command::FieldData {
            data: data.to_owned(),
        },
    ))
}

/// ^FV - Field Variable Data
pub fn cmd_fv(input: Span) -> Res<cmd::Command> {
    let (input, _) = cmd_prefix("^FV").parse(input)?;
    let (input, data) = take_cmd_args(input)?;
    Ok((
        input,
        cmd::Command::FieldVariableData {
            data: data.to_owned(),
        },
    ))
}

/// ^FB - Field Block (`^FBa,b,c,d,e`)
pub fn cmd_fb(input: Span) -> Res<cmd::Command> {
    let (input, _) = cmd_prefix("^FB").parse(input)?;
    let (input, w_opt) = cut(opt_param(parse_u32)).parse(input)?;
    let (input, m_opt) = param(parse_u32).parse(input)?;
    let (input, l_opt) = param(parse_i32).parse(input)?;
    let (input, j_opt) = param(parse_char_upper).parse(input)?;
    let (input, i_opt) = param(parse_u32).parse(input)?;

    Ok((
        input,
        cmd::Command::FieldBlock {
            width: w_opt,
            max_lines: m_opt,
            line_spacing: l_opt,
            justification: j_opt.map(Justification::from),
            indent: i_opt,
        },
    ))
}

/// ^FR - Field Reverse Print
pub fn cmd_fr(input: Span) -> Res<cmd::Command> {
    map(cmd_prefix("^FR"), |_| cmd::Command::FieldReverse).parse(input)
}

/// ^GB - Graphic Box (`^GBw,h,t,c,r`)
pub fn cmd_gb(input: Span) -> Res<cmd::Command> {
    let (input, _) = cmd_prefix("^GB").parse(input)?;
    let (input, width) = cut(opt_param(parse_u32)).parse(input)?;
    let (input, height) = param(parse_u32).parse(input)?;
    let (input, border_thickness) = param(parse_u32).parse(input)?;
    let (input, line_color) = param(parse_char_upper).parse(input)?;
    let (input, corner_rounding) = param(parse_u32).parse(input)?;
    Ok((
        input,
        cmd::Command::GraphicBox {
            width,
            height,
            border_thickness,
            line_color,
            corner_rounding,
        },
    ))
}

/// ^GC - Graphic Circle
pub fn cmd_gc(input: Span) -> Res<cmd::Command> {
    let (input, _) = cmd_prefix("^GC").parse(input)?;
    let (input, diameter) = cut(opt_param(parse_u32)).parse(input)?;
    let (input, border_thickness) = param(parse_u32).parse(input)?;
    let (input, line_color) = param(parse_char_upper).parse(input)?;

    Ok((
        input,
        cmd::Command::GraphicCircle {
            diameter,
            border_thickness,
            line_color,
        },
    ))
}

/// ^GE - Graphic Ellipse
pub fn cmd_ge(input: Span) -> Res<cmd::Command> {
    let (input, _) = cmd_prefix("^GE").parse(input)?;
    let (input, width) = cut(opt_param(parse_u32)).parse(input)?;
    let (input, height) = param(parse_u32).parse(input)?;
    let (input, border_thickness) = param(parse_u32).parse(input)?;
    let (input, line_color) = param(parse_char_upper).parse(input)?;

    Ok((
        input,
        cmd::Command::GraphicEllipse {
            width,
            height,
            border_thickness,
            line_color,
        },
    ))
}

/// ^GF - Graphic Field (`^GFa,b,c,d,data`)
pub fn cmd_gf(input: Span) -> Res<cmd::Command> {
    let (input, _) = cmd_prefix("^GF").parse(input)?;
    let (input, compression_type) = cut(opt_param(parse_char_upper)).parse(input)?;
    let (input, binary_byte_count) = param(parse_u32).parse(input)?;
    let (input, graphic_field_count) = param(parse_u32).parse(input)?;
    let (input, bytes_per_row) = param(parse_u32).parse(input)?;
    let (input, _) = opt(tag(",")).parse(input)?;
    let (input, raw_data) = if compression_type == Some('B') {
        if let Some(count) = binary_byte_count {
            let n = count as usize;
            if n <= input.len() && input.is_char_boundary(n) {
                (&input[n..], &input[..n])
            } else {
                take_cmd_args(input)?
            }
        } else {
            take_cmd_args(input)?
        }
    } else {
        take_cmd_args(input)?
    };
    let data = if compression_type == Some('B') {
        raw_data.to_owned()
    } else {
        raw_data.trim().to_owned()
    };

    Ok((
        input,
        cmd::Command::GraphicField {
            compression_type,
            binary_byte_count,
            graphic_field_count,
            bytes_per_row,
            data,
        },
    ))
}

/// ~DG / ^DG - Download Graphic (`~DGd:o.x,t,w,data`)
pub fn cmd_dg(input: Span) -> Res<cmd::Command> {
    let (input, _) = alt((cmd_prefix("~DG"), cmd_prefix("^DG"))).parse(input)?;
    let (input, name) = cut(take_till(|c| c == ',' || is_cmd_delim(c))).parse(input)?;
    let name = name.trim();
    if name.is_empty() {
        return Err(nom::Err::Failure(nom::error::Error::new(
            input,
            nom::error::ErrorKind::Verify,
        )));
    }
    let (input, total_bytes) = cut(param(parse_u32)).parse(input)?;
    let (input, bytes_per_row) = cut(param(parse_u32)).parse(input)?;
    let (input, _) = opt(tag(",")).parse(input)?;
    let (input, raw_data) = take_cmd_args(input)?;

    Ok((
        input,
        cmd::Command::DownloadGraphic {
            name: name.to_owned(),
            total_bytes: total_bytes.unwrap_or(0),
            bytes_per_row: bytes_per_row.unwrap_or(0),
            data: raw_data.trim().to_owned(),
        },
    ))
}

/// ^XG - Recall Graphic (`^XGd:o.x,mx,my`)
pub fn cmd_xg(input: Span) -> Res<cmd::Command> {
    let (input, _) = cmd_prefix("^XG").parse(input)?;
    let (rest, args) = cut(take_cmd_args).parse(input)?;
    let (args_input, name) = cut(take_till(|c| c == ',' || is_cmd_delim(c))).parse(args)?;
    let name = name.trim();
    if name.is_empty() {
        return Err(nom::Err::Failure(nom::error::Error::new(
            args_input,
            nom::error::ErrorKind::Verify,
        )));
    }
    let (args_input, mx) = param(parse_u32).parse(args_input)?;
    let (args_input, my) = param(parse_u32).parse(args_input)?;
    finish_args(args_input)?;

    Ok((
        rest,
        cmd::Command::RecallGraphic {
            name: name.to_owned(),
            mx,
            my,
        },
    ))
}

/// ^PQ - Print Quantity (`^PQq,p,r,o,e`)
pub fn cmd_pq(input: Span) -> Res<cmd::Command> {
    let (input, _) = cmd_prefix("^PQ").parse(input)?;
    let (rest, args) = cut(take_cmd_args).parse(input)?;
    let (args_input, quantity) = opt_param(parse_u32).parse(args)?;
    let (args_input, pause_count) = param(parse_u32).parse(args_input)?;
    let (args_input, replicates) = param(parse_u32).parse(args_input)?;
    let (args_input, override_pause) = param(parse_char_upper).parse(args_input)?;
    let (args_input, cut_on_error) = param(parse_char_upper).parse(args_input)?;
    finish_args(args_input)?;

    Ok((
        rest,
        cmd::Command::PrintQuantity {
            quantity,
            pause_count,
            replicates,
            override_pause: override_pause.map(YesNo::from),
            cut_on_error: cut_on_error.map(YesNo::from),
        },
    ))
}

/// ^SN - Serialization Data (`^SNv,n,z`)
pub fn cmd_sn(input: Span) -> Res<cmd::Command> {
    let (input, _) = cmd_prefix("^SN").parse(input)?;
    let (rest, args) = cut(take_cmd_args).parse(input)?;
    let (args_input, starting_value) = opt_param(take_till(|c| c == ',' || is_cmd_delim(c)))
        .parse(args)
        .map(|(i, s)| (i, s.map(|v| v.to_owned())))?;
    let (args_input, increment) = param(parse_i32).parse(args_input)?;
    let (args_input, leading_zeros) = param(parse_char_upper).parse(args_input)?;
    finish_args(args_input)?;

    Ok((
        rest,
        cmd::Command::Serialization {
            starting_value,
            increment,
            leading_zeros: leading_zeros.map(YesNo::from),
        },
    ))
}

/// ^BC - Code 128 Barcode
pub fn cmd_bc(input: Span) -> Res<cmd::Command> {
    let (input, _) = cmd_prefix("^BC").parse(input)?;
    let (rest, args) = cut(take_cmd_args).parse(input)?;
    let (args_input, orientation) = opt_param(parse_char_upper).parse(args)?;
    let (args_input, height) = param(parse_u32).parse(args_input)?;
    let (args_input, interpretation_line) = param(parse_char_upper).parse(args_input)?;
    let (args_input, interpretation_line_above) = param(parse_char_upper).parse(args_input)?;
    let (args_input, check_digit) = param(parse_char_upper).parse(args_input)?;
    let (args_input, mode) = param(parse_char_upper).parse(args_input)?;
    finish_args(args_input)?;

    Ok((
        rest,
        cmd::Command::Code128 {
            orientation,
            height,
            interpretation_line,
            interpretation_line_above,
            check_digit,
            mode,
        },
    ))
}

/// ^BQ - QR Code Barcode
pub fn cmd_bq(input: Span) -> Res<cmd::Command> {
    let (input, _) = cmd_prefix("^BQ").parse(input)?;
    let (rest, args) = cut(take_cmd_args).parse(input)?;
    let (args_input, orientation) = opt_param(parse_char_upper).parse(args)?;
    let (args_input, model) = param(parse_u32).parse(args_input)?;
    let (args_input, magnification) = param(parse_u32).parse(args_input)?;
    let (args_input, error_correction) = param(parse_char_upper).parse(args_input)?;
    let (args_input, mask) = param(parse_u32).parse(args_input)?;
    finish_args(args_input)?;

    Ok((
        rest,
        cmd::Command::QRCode {
            orientation,
            model,
            magnification,
            error_correction,
            mask,
        },
    ))
}

/// ^B3 - Code 39 Barcode
pub fn cmd_b3(input: Span) -> Res<cmd::Command> {
    let (input, _) = cmd_prefix("^B3").parse(input)?;
    let (rest, args) = cut(take_cmd_args).parse(input)?;
    let (args_input, orientation) = opt_param(parse_char_upper).parse(args)?;
    let (args_input, check_digit) = param(parse_char_upper).parse(args_input)?;
    let (args_input, height) = param(parse_u32).parse(args_input)?;
    let (args_input, interpretation_line) = param(parse_char_upper).parse(args_input)?;
    let (args_input, interpretation_line_above) = param(parse_char_upper).parse(args_input)?;
    finish_args(args_input)?;

    Ok((
        rest,
        cmd::Command::Code39 {
            orientation,
            check_digit,
            height,
            interpretation_line,
            interpretation_line_above,
        },
    ))
}

/// ^BY - Barcode Field Default
pub fn cmd_by(input: Span) -> Res<cmd::Command> {
    let (input, _) = cmd_prefix("^BY").parse(input)?;
    let (rest, args) = cut(take_cmd_args).parse(input)?;
    let (args_input, module_width) = opt_param(parse_u32).parse(args)?;
    let (args_input, ratio) = param(parse_f32).parse(args_input)?;
    let (args_input, height) = param(parse_u32).parse(args_input)?;
    finish_args(args_input)?;

    Ok((
        rest,
        cmd::Command::BarcodeDefault {
            module_width,
            ratio,
            height,
        },
    ))
}

/// ^BX - Data Matrix Barcode (`^BXo,h,s,c,r,f,g,a`)
pub fn cmd_bx(input: Span) -> Res<cmd::Command> {
    let (input, _) = cmd_prefix("^BX").parse(input)?;
    let (rest, args) = cut(take_cmd_args).parse(input)?;
    let (args_input, orientation) = opt_param(parse_char_upper).parse(args)?;
    let (args_input, height) = param(parse_u32).parse(args_input)?;
    let (args_input, quality) = param(parse_u32).parse(args_input)?;
    let (args_input, columns) = param(parse_u32).parse(args_input)?;
    let (args_input, rows) = param(parse_u32).parse(args_input)?;
    let (args_input, format_id) = param(parse_u32).parse(args_input)?;
    let (args_input, escape_char) = param(parse_char).parse(args_input)?;
    let (args_input, aspect_ratio) = param(parse_u32).parse(args_input)?;
    finish_args(args_input)?;

    Ok((
        rest,
        cmd::Command::DataMatrix {
            orientation,
            height,
            quality,
            columns,
            rows,
            format_id,
            escape_char,
            aspect_ratio,
        },
    ))
}

/// Shared parser body for 1-D barcodes with the `o,h,f,g,e` parameter shape.
fn parse_barcode_1d(input: Span, kind: Barcode1DKind) -> Res<cmd::Command> {
    let (rest, args) = cut(take_cmd_args).parse(input)?;
    let (args_input, orientation) = opt_param(parse_char_upper).parse(args)?;
    let (args_input, height) = param(parse_u32).parse(args_input)?;
    let (args_input, interpretation_line) = param(parse_char_upper).parse(args_input)?;
    let (args_input, interpretation_line_above) = param(parse_char_upper).parse(args_input)?;
    let (args_input, check_digit) = param(parse_char_upper).parse(args_input)?;
    finish_args(args_input)?;

    Ok((
        rest,
        cmd::Command::Barcode1D {
            kind,
            orientation,
            height,
            interpretation_line,
            interpretation_line_above,
            check_digit,
        },
    ))
}

/// ^BE - EAN-13 Barcode
pub fn cmd_be(input: Span) -> Res<cmd::Command> {
    let (input, _) = cmd_prefix("^BE").parse(input)?;
    parse_barcode_1d(input, Barcode1DKind::Ean13)
}

/// ^BU - UPC-A Barcode
pub fn cmd_bu(input: Span) -> Res<cmd::Command> {
    let (input, _) = cmd_prefix("^BU").parse(input)?;
    parse_barcode_1d(input, Barcode1DKind::UpcA)
}

/// ^B2 - Interleaved 2 of 5 Barcode
pub fn cmd_b2(input: Span) -> Res<cmd::Command> {
    let (input, _) = cmd_prefix("^B2").parse(input)?;
    parse_barcode_1d(input, Barcode1DKind::Interleaved2of5)
}

/// ^BA - Code 93 Barcode
pub fn cmd_ba(input: Span) -> Res<cmd::Command> {
    let (input, _) = cmd_prefix("^BA").parse(input)?;
    parse_barcode_1d(input, Barcode1DKind::Code93)
}

/// ^GD - Graphic Diagonal Line
pub fn cmd_gd(input: Span) -> Res<cmd::Command> {
    let (input, _) = cmd_prefix("^GD").parse(input)?;
    let (rest, args) = cut(take_cmd_args).parse(input)?;
    let (args_input, width) = opt_param(parse_u32).parse(args)?;
    let (args_input, height) = param(parse_u32).parse(args_input)?;
    let (args_input, thickness) = param(parse_u32).parse(args_input)?;
    let (args_input, line_color) = param(parse_char_upper).parse(args_input)?;
    let (args_input, diagonal_orientation) = param(parse_char_upper).parse(args_input)?;
    finish_args(args_input)?;

    Ok((
        rest,
        cmd::Command::GraphicDiagonal {
            width,
            height,
            thickness,
            line_color,
            diagonal_orientation,
        },
    ))
}

/// ^B7 - PDF417 Barcode
pub fn cmd_b7(input: Span) -> Res<cmd::Command> {
    let (input, _) = cmd_prefix("^B7").parse(input)?;
    let (rest, args) = cut(take_cmd_args).parse(input)?;
    let (args_input, orientation) = opt_param(parse_char_upper).parse(args)?;
    let (args_input, height) = param(parse_u32).parse(args_input)?;
    let (args_input, security_level) = param(parse_u32).parse(args_input)?;
    let (args_input, columns) = param(parse_u32).parse(args_input)?;
    let (args_input, rows) = param(parse_u32).parse(args_input)?;
    let (args_input, truncate) = param(parse_char_upper).parse(args_input)?;
    finish_args(args_input)?;

    Ok((
        rest,
        cmd::Command::Pdf417 {
            orientation,
            height,
            security_level,
            columns,
            rows,
            truncate: truncate.map(YesNo::from),
        },
    ))
}

/// ^B8 - EAN-8 Barcode (`^B8o,h,f,g`)
pub fn cmd_b8(input: Span) -> Res<cmd::Command> {
    let (input, _) = cmd_prefix("^B8").parse(input)?;
    let (rest, args) = cut(take_cmd_args).parse(input)?;
    let (args_input, orientation) = opt_param(parse_char_upper).parse(args)?;
    let (args_input, height) = param(parse_u32).parse(args_input)?;
    let (args_input, interpretation_line) = param(parse_char_upper).parse(args_input)?;
    let (args_input, interpretation_line_above) = param(parse_char_upper).parse(args_input)?;
    finish_args(args_input)?;

    Ok((
        rest,
        cmd::Command::Barcode1D {
            kind: Barcode1DKind::Ean8,
            orientation,
            height,
            interpretation_line,
            interpretation_line_above,
            check_digit: Some('Y'),
        },
    ))
}

/// ^B9 - UPC-E Barcode (`^B9o,h,f,g,e`)
pub fn cmd_b9(input: Span) -> Res<cmd::Command> {
    let (input, _) = cmd_prefix("^B9").parse(input)?;
    let (rest, args) = cut(take_cmd_args).parse(input)?;
    let (args_input, orientation) = opt_param(parse_char_upper).parse(args)?;
    let (args_input, height) = param(parse_u32).parse(args_input)?;
    let (args_input, interpretation_line) = param(parse_char_upper).parse(args_input)?;
    let (args_input, interpretation_line_above) = param(parse_char_upper).parse(args_input)?;
    let (args_input, check_digit) = param(parse_char_upper).parse(args_input)?;
    finish_args(args_input)?;

    Ok((
        rest,
        cmd::Command::Barcode1D {
            kind: Barcode1DKind::UpcE,
            orientation,
            height,
            interpretation_line,
            interpretation_line_above,
            check_digit,
        },
    ))
}

/// ^BB - CODABLOCK Barcode (`^BBo,h,s,c,r,m`)
pub fn cmd_bb(input: Span) -> Res<cmd::Command> {
    let (input, _) = cmd_prefix("^BB").parse(input)?;
    let (rest, args) = cut(take_cmd_args).parse(input)?;
    let (args_input, orientation) = opt_param(parse_char_upper).parse(args)?;
    let (args_input, height) = param(parse_u32).parse(args_input)?;
    let (args_input, security) = param(parse_char_upper).parse(args_input)?;
    let (args_input, columns) = param(parse_u32).parse(args_input)?;
    let (args_input, rows) = param(parse_u32).parse(args_input)?;
    let (args_input, mode) = param(parse_char_upper).parse(args_input)?;
    finish_args(args_input)?;

    Ok((
        rest,
        cmd::Command::Codablock {
            orientation,
            height,
            security,
            columns,
            rows,
            mode,
        },
    ))
}

/// ^BK - ANSI Codabar Barcode (`^BKo,e,h,f,g,k,l`)
pub fn cmd_bk(input: Span) -> Res<cmd::Command> {
    let (input, _) = cmd_prefix("^BK").parse(input)?;
    let (rest, args) = cut(take_cmd_args).parse(input)?;
    let (args_input, orientation) = opt_param(parse_char_upper).parse(args)?;
    let (args_input, check_digit) = param(parse_char_upper).parse(args_input)?;
    let (args_input, height) = param(parse_u32).parse(args_input)?;
    let (args_input, interpretation_line) = param(parse_char_upper).parse(args_input)?;
    let (args_input, interpretation_line_above) = param(parse_char_upper).parse(args_input)?;
    let (args_input, start_char) = param(parse_char_upper).parse(args_input)?;
    let (args_input, stop_char) = param(parse_char_upper).parse(args_input)?;
    finish_args(args_input)?;

    Ok((
        rest,
        cmd::Command::Codabar {
            orientation,
            check_digit,
            height,
            interpretation_line,
            interpretation_line_above,
            start_char,
            stop_char,
        },
    ))
}

/// ^B1 - Code 11 Barcode (`^B1o,e,h,f,g`)
pub fn cmd_b1(input: Span) -> Res<cmd::Command> {
    let (input, _) = cmd_prefix("^B1").parse(input)?;
    let (rest, args) = cut(take_cmd_args).parse(input)?;
    let (args_input, orientation) = opt_param(parse_char_upper).parse(args)?;
    let (args_input, check_digit) = param(parse_char_upper).parse(args_input)?;
    let (args_input, height) = param(parse_u32).parse(args_input)?;
    let (args_input, interpretation_line) = param(parse_char_upper).parse(args_input)?;
    let (args_input, interpretation_line_above) = param(parse_char_upper).parse(args_input)?;
    finish_args(args_input)?;

    Ok((
        rest,
        cmd::Command::Barcode1D {
            kind: Barcode1DKind::Code11,
            orientation,
            height,
            interpretation_line,
            interpretation_line_above,
            check_digit,
        },
    ))
}

/// ^B4 - Code 49 Barcode (`^B4o,h,f,m`)
pub fn cmd_b4(input: Span) -> Res<cmd::Command> {
    let (input, _) = cmd_prefix("^B4").parse(input)?;
    let (rest, args) = cut(take_cmd_args).parse(input)?;
    let (args_input, orientation) = opt_param(parse_char_upper).parse(args)?;
    let (args_input, height) = param(parse_u32).parse(args_input)?;
    let (args_input, interpretation_line) = param(parse_char_upper).parse(args_input)?;
    let (args_input, mode) = param(parse_char_upper).parse(args_input)?;
    finish_args(args_input)?;

    Ok((
        rest,
        cmd::Command::Code49 {
            orientation,
            height,
            interpretation_line,
            mode,
        },
    ))
}

/// ^B5 - PLANET Code Barcode (`^B5o,h,f,g`)
pub fn cmd_b5(input: Span) -> Res<cmd::Command> {
    let (input, _) = cmd_prefix("^B5").parse(input)?;
    let (rest, args) = cut(take_cmd_args).parse(input)?;
    let (args_input, orientation) = opt_param(parse_char_upper).parse(args)?;
    let (args_input, height) = param(parse_u32).parse(args_input)?;
    let (args_input, interpretation_line) = param(parse_char_upper).parse(args_input)?;
    let (args_input, interpretation_line_above) = param(parse_char_upper).parse(args_input)?;
    finish_args(args_input)?;

    Ok((
        rest,
        cmd::Command::Barcode1D {
            kind: Barcode1DKind::Planet,
            orientation,
            height,
            interpretation_line,
            interpretation_line_above,
            check_digit: Some('Y'),
        },
    ))
}

/// ^BD - UPS MaxiCode Barcode (`^BDm,n,t`)
pub fn cmd_bd(input: Span) -> Res<cmd::Command> {
    let (input, _) = cmd_prefix("^BD").parse(input)?;
    let (rest, args) = cut(take_cmd_args).parse(input)?;
    let (args_input, mode) = opt_param(parse_u32).parse(args)?;
    let (args_input, symbol_number) = param(parse_u32).parse(args_input)?;
    let (args_input, total_symbols) = param(parse_u32).parse(args_input)?;
    finish_args(args_input)?;

    Ok((
        rest,
        cmd::Command::MaxiCode {
            mode,
            symbol_number,
            total_symbols,
        },
    ))
}

/// ^BI - Industrial 2 of 5 Barcode (`^BIo,h,f,g`)
pub fn cmd_bi(input: Span) -> Res<cmd::Command> {
    let (input, _) = cmd_prefix("^BI").parse(input)?;
    let (rest, args) = cut(take_cmd_args).parse(input)?;
    let (args_input, orientation) = opt_param(parse_char_upper).parse(args)?;
    let (args_input, height) = param(parse_u32).parse(args_input)?;
    let (args_input, interpretation_line) = param(parse_char_upper).parse(args_input)?;
    let (args_input, interpretation_line_above) = param(parse_char_upper).parse(args_input)?;
    finish_args(args_input)?;

    Ok((
        rest,
        cmd::Command::Barcode1D {
            kind: Barcode1DKind::Industrial2of5,
            orientation,
            height,
            interpretation_line,
            interpretation_line_above,
            check_digit: Some('N'),
        },
    ))
}

/// ^BJ - Standard 2 of 5 Barcode (`^BJo,h,f,g`)
pub fn cmd_bj(input: Span) -> Res<cmd::Command> {
    let (input, _) = cmd_prefix("^BJ").parse(input)?;
    let (rest, args) = cut(take_cmd_args).parse(input)?;
    let (args_input, orientation) = opt_param(parse_char_upper).parse(args)?;
    let (args_input, height) = param(parse_u32).parse(args_input)?;
    let (args_input, interpretation_line) = param(parse_char_upper).parse(args_input)?;
    let (args_input, interpretation_line_above) = param(parse_char_upper).parse(args_input)?;
    finish_args(args_input)?;

    Ok((
        rest,
        cmd::Command::Barcode1D {
            kind: Barcode1DKind::Standard2of5,
            orientation,
            height,
            interpretation_line,
            interpretation_line_above,
            check_digit: Some('N'),
        },
    ))
}

/// ^BL - LOGMARS Barcode (`^BLo,h,g`)
pub fn cmd_bl(input: Span) -> Res<cmd::Command> {
    let (input, _) = cmd_prefix("^BL").parse(input)?;
    let (rest, args) = cut(take_cmd_args).parse(input)?;
    let (args_input, orientation) = opt_param(parse_char_upper).parse(args)?;
    let (args_input, height) = param(parse_u32).parse(args_input)?;
    let (args_input, interpretation_line_above) = param(parse_char_upper).parse(args_input)?;
    finish_args(args_input)?;

    Ok((
        rest,
        cmd::Command::Barcode1D {
            kind: Barcode1DKind::Logmars,
            orientation,
            height,
            interpretation_line: Some('Y'),
            interpretation_line_above,
            check_digit: Some('N'),
        },
    ))
}

/// ^BP - Plessey Barcode (`^BPo,e,h,f,g`)
pub fn cmd_bp(input: Span) -> Res<cmd::Command> {
    let (input, _) = cmd_prefix("^BP").parse(input)?;
    let (rest, args) = cut(take_cmd_args).parse(input)?;
    let (args_input, orientation) = opt_param(parse_char_upper).parse(args)?;
    let (args_input, check_digit) = param(parse_char_upper).parse(args_input)?;
    let (args_input, height) = param(parse_u32).parse(args_input)?;
    let (args_input, interpretation_line) = param(parse_char_upper).parse(args_input)?;
    let (args_input, interpretation_line_above) = param(parse_char_upper).parse(args_input)?;
    finish_args(args_input)?;

    Ok((
        rest,
        cmd::Command::Barcode1D {
            kind: Barcode1DKind::Plessey,
            orientation,
            height,
            interpretation_line,
            interpretation_line_above,
            check_digit,
        },
    ))
}

/// ^BT - TLC39 Barcode (`^BTo,w1,r1,h1,w2,h2`)
pub fn cmd_bt(input: Span) -> Res<cmd::Command> {
    let (input, _) = cmd_prefix("^BT").parse(input)?;
    let (rest, args) = cut(take_cmd_args).parse(input)?;
    let (args_input, orientation) = opt_param(parse_char_upper).parse(args)?;
    let (args_input, c39_width) = param(parse_u32).parse(args_input)?;
    let (args_input, c39_ratio) = param(parse_f32).parse(args_input)?;
    let (args_input, c39_height) = param(parse_u32).parse(args_input)?;
    let (args_input, mpdf_width) = param(parse_u32).parse(args_input)?;
    let (args_input, mpdf_row_height) = param(parse_u32).parse(args_input)?;
    finish_args(args_input)?;

    Ok((
        rest,
        cmd::Command::Tlc39 {
            orientation,
            c39_width,
            c39_ratio,
            c39_height,
            mpdf_width,
            mpdf_row_height,
        },
    ))
}

/// ^BM - MSI Barcode (`^BMo,b,h,f,g,e`)
pub fn cmd_bm(input: Span) -> Res<cmd::Command> {
    let (input, _) = cmd_prefix("^BM").parse(input)?;
    let (rest, args) = cut(take_cmd_args).parse(input)?;
    let (args_input, orientation) = opt_param(parse_char_upper).parse(args)?;
    let (args_input, check_digit) = param(parse_char_upper).parse(args_input)?;
    let (args_input, height) = param(parse_u32).parse(args_input)?;
    let (args_input, interpretation_line) = param(parse_char_upper).parse(args_input)?;
    let (args_input, interpretation_line_above) = param(parse_char_upper).parse(args_input)?;
    let (args_input, print_check_digit) = param(parse_char_upper).parse(args_input)?;
    finish_args(args_input)?;

    Ok((
        rest,
        cmd::Command::Msi {
            orientation,
            check_digit,
            height,
            interpretation_line,
            interpretation_line_above,
            print_check_digit,
        },
    ))
}

/// ^BZ - POSTNET Barcode (`^BZo,h,f,g`)
pub fn cmd_bz(input: Span) -> Res<cmd::Command> {
    let (input, _) = cmd_prefix("^BZ").parse(input)?;
    let (rest, args) = cut(take_cmd_args).parse(input)?;
    let (args_input, orientation) = opt_param(parse_char_upper).parse(args)?;
    let (args_input, height) = param(parse_u32).parse(args_input)?;
    let (args_input, interpretation_line) = param(parse_char_upper).parse(args_input)?;
    let (args_input, interpretation_line_above) = param(parse_char_upper).parse(args_input)?;
    finish_args(args_input)?;

    Ok((
        rest,
        cmd::Command::Barcode1D {
            kind: Barcode1DKind::Postnet,
            orientation,
            height,
            interpretation_line,
            interpretation_line_above,
            check_digit: Some('Y'),
        },
    ))
}

/// ^BS - UPC/EAN Extensions (`^BSo,h,f,g`)
pub fn cmd_bs(input: Span) -> Res<cmd::Command> {
    let (input, _) = cmd_prefix("^BS").parse(input)?;
    let (rest, args) = cut(take_cmd_args).parse(input)?;
    let (args_input, orientation) = opt_param(parse_char_upper).parse(args)?;
    let (args_input, height) = param(parse_u32).parse(args_input)?;
    let (args_input, interpretation_line) = param(parse_char_upper).parse(args_input)?;
    let (args_input, interpretation_line_above) = param(parse_char_upper).parse(args_input)?;
    finish_args(args_input)?;

    Ok((
        rest,
        cmd::Command::Barcode1D {
            kind: Barcode1DKind::Extension25,
            orientation,
            height,
            interpretation_line,
            interpretation_line_above,
            check_digit: Some('N'),
        },
    ))
}

/// ^B0 / ^BO - Aztec Code Barcode (`^B0a,b,c,d,e,f,g`)
pub fn cmd_b0(input: Span) -> Res<cmd::Command> {
    let (input, _) = alt((cmd_prefix("^B0"), cmd_prefix("^BO"))).parse(input)?;
    let (rest, args) = cut(take_cmd_args).parse(input)?;
    let (args_input, orientation) = opt_param(parse_char_upper).parse(args)?;
    let (args_input, magnification) = param(parse_u32).parse(args_input)?;
    let (args_input, extended_channel) = param(parse_char_upper)
        .parse(args_input)
        .map(|(i, c)| (i, c.map(|ch| ch == 'Y')))?;
    let (args_input, ecc_percent) = param(parse_u32).parse(args_input)?;
    let (args_input, menu_symbol) = param(parse_char_upper)
        .parse(args_input)
        .map(|(i, c)| (i, c.map(|ch| ch == 'Y')))?;
    let (args_input, symbols_count) = param(parse_u32).parse(args_input)?;
    let (args_input, id_field) = param(take_till(|c| c == ',' || is_cmd_delim(c)))
        .parse(args_input)
        .map(|(i, s)| (i, s.map(|val| val.to_string())))?;
    finish_args(args_input)?;

    Ok((
        rest,
        cmd::Command::AztecCode {
            orientation,
            magnification,
            extended_channel,
            ecc_percent,
            menu_symbol,
            symbols_count,
            id_field,
        },
    ))
}

/// ^BF - MicroPDF417 Barcode (`^BFo,h,m`)
pub fn cmd_bf(input: Span) -> Res<cmd::Command> {
    let (input, _) = cmd_prefix("^BF").parse(input)?;
    let (rest, args) = cut(take_cmd_args).parse(input)?;
    let (args_input, orientation) = opt_param(parse_char_upper).parse(args)?;
    let (args_input, height) = param(parse_u32).parse(args_input)?;
    let (args_input, mode) = param(parse_u32).parse(args_input)?;
    finish_args(args_input)?;

    Ok((
        rest,
        cmd::Command::MicroPdf417 {
            orientation,
            height,
            mode,
        },
    ))
}

/// ^BR - GS1 DataBar / RSS Barcode (`^BRa,b,c,d,e,f`)
pub fn cmd_br(input: Span) -> Res<cmd::Command> {
    let (input, _) = cmd_prefix("^BR").parse(input)?;
    let (rest, args) = cut(take_cmd_args).parse(input)?;
    let (args_input, orientation) = opt_param(parse_char_upper).parse(args)?;
    let (args_input, symbology_type) = param(parse_u32).parse(args_input)?;
    let (args_input, magnification) = param(parse_u32).parse(args_input)?;
    let (args_input, separator_height) = param(parse_u32).parse(args_input)?;
    let (args_input, height) = param(parse_u32).parse(args_input)?;
    let (args_input, segment_width) = param(parse_u32).parse(args_input)?;
    finish_args(args_input)?;

    Ok((
        rest,
        cmd::Command::GS1DataBar {
            orientation,
            symbology_type,
            magnification,
            separator_height,
            height,
            segment_width,
        },
    ))
}

/// ^FH - Field Hexadecimal Escape (`^FHi`)
pub fn cmd_fh(input: Span) -> Res<cmd::Command> {
    let (input, _) = cmd_prefix("^FH").parse(input)?;
    let (input, indicator) = opt_param(parse_char).parse(input)?;
    Ok((
        input,
        cmd::Command::FieldHexEscape {
            indicator: indicator.or(Some('_')),
        },
    ))
}

/// ^CI - Change International Font / Encoding (`^CIa,s1,d1,s2,d2,...`)
pub fn cmd_ci(input: Span) -> Res<cmd::Command> {
    let (input, _) = cmd_prefix("^CI").parse(input)?;
    let (rest, args) = cut(take_cmd_args).parse(input)?;
    let (mut args_input, charset) = opt_param(parse_u32).parse(args)?;
    let mut remaps = Vec::new();
    while !is_command_end(args_input) {
        let (next, src) = param(parse_u32).parse(args_input)?;
        let (next, dst) = param(parse_u32).parse(next)?;
        args_input = next;
        if let (Some(s), Some(d)) = (src, dst) {
            remaps.push((s, d));
        }
    }
    finish_args(args_input)?;
    Ok((rest, cmd::Command::ChangeIntFont { charset, remaps }))
}
