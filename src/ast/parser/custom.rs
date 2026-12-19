use nom::{
    Parser,
    bytes::complete::{tag, take_till},
    combinator::{cut, map_res, opt},
};

use super::{Res, Span, cmd_prefix, is_cmd_delim, param, parse_u32, take_cmd_args};
use crate::ast::cmd;

/// ^GIC - Custom Image Color
/// Format: ^GIC<width>,<height>,<base64>
/// All parameters are mandatory.
pub fn cmd_gic(input: Span) -> Res<cmd::Command> {
    let (input, _) = cmd_prefix("^GIC").parse(input)?;

    let (input, width) = cut(parse_u32).parse(input)?;

    let (input, height) = cut(map_res(param(parse_u32), |opt| {
        opt.ok_or("height is mandatory")
    }))
    .parse(input)?;

    let (input, _) = cut(tag(",")).parse(input)?;

    let (input, data) = cut(map_res(take_cmd_args, |s: &str| {
        let trimmed = s.trim();
        if trimmed.is_empty() {
            Err("base64 data is mandatory")
        } else {
            Ok(trimmed.to_owned())
        }
    }))
    .parse(input)?;

    Ok((
        input,
        cmd::Command::CustomImage {
            width,
            height,
            data,
        },
    ))
}

/// ^GTC - Custom Text Color
/// Format: ^GTC<hex_color>
pub fn cmd_gtc(input: Span) -> Res<cmd::Command> {
    let (input, _) = cmd_prefix("^GTC").parse(input)?;
    let (input, color) = take_cmd_args(input)?;

    Ok((
        input,
        cmd::Command::GraphicTextColor {
            color: color.trim().to_owned(),
        },
    ))
}

/// ^GLC - Custom Line Color
/// Format: ^GLC<hex_color>
pub fn cmd_glc(input: Span) -> Res<cmd::Command> {
    let (input, _) = cmd_prefix("^GLC").parse(input)?;
    let (input, color) = take_cmd_args(input)?;

    Ok((
        input,
        cmd::Command::GraphicLineColor {
            color: color.trim().to_owned(),
        },
    ))
}

/// ^IFC - If Condition
/// Format: ^IFC<variable>[,<value>]
pub fn cmd_ifc(input: Span) -> Res<cmd::Command> {
    let (input, _) = cmd_prefix("^IFC").parse(input)?;
    let (input, variable) = cut(map_res(
        take_till(|c| c == ',' || is_cmd_delim(c)),
        |s: &str| {
            let trimmed = s.trim();
            if trimmed.is_empty() {
                Err("variable is mandatory")
            } else {
                Ok(trimmed.to_owned())
            }
        },
    ))
    .parse(input)?;
    let (input, value) = match opt(tag(",")).parse(input)? {
        (input, Some(_)) => cut(map_res(
            take_cmd_args,
            |s: &str| -> Result<String, &'static str> { Ok(s.trim().to_owned()) },
        ))
        .parse(input)?,
        (input, None) => (input, String::new()),
    };

    Ok((input, cmd::Command::IfCondition { variable, value }))
}
