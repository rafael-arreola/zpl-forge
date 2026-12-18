use nom::{
    IResult, Offset, Parser,
    branch::alt,
    bytes::complete::{tag, tag_no_case, take, take_till},
    character::complete::{digit1, multispace0, none_of},
    combinator::{all_consuming, cut, map_res, opt, recognize, verify},
    error::{Error, ErrorKind},
};

use crate::ast::cmd;
use crate::{ZplError, ZplResult};

pub mod custom;
pub mod standard;

pub type Span<'a> = &'a str;
pub type Res<'a, T> = IResult<Span<'a>, T, Error<Span<'a>>>;

/// Returns `true` if `c` starts a new ZPL format (`^`) or control (`~`) command.
#[inline]
pub fn is_cmd_delim(c: char) -> bool {
    c == '^' || c == '~'
}

/// Consumes all characters up to the next `^` or `~` command prefix.
#[inline]
pub fn take_cmd_args(input: Span) -> Res<Span> {
    take_till(is_cmd_delim).parse(input)
}

/// Matches a command prefix (e.g. `^FO`, `~DG`, `^GIC`) ASCII case-insensitively.
#[inline]
pub fn cmd_prefix<'a>(prefix: &'static str) -> impl FnMut(Span<'a>) -> Res<'a, Span<'a>> {
    move |input: Span<'a>| tag_no_case(prefix).parse(input)
}

/// Builds a rich [`ZplError::ParseError`] with line, column, byte offset, and a short snippet.
fn build_parse_error(input: &str, err: Error<Span<'_>>) -> ZplError {
    let offset = input.offset(err.input).min(input.len());
    let before = &input[..offset];
    let line = before.bytes().filter(|&b| b == b'\n').count() + 1;
    let line_start = before.rfind('\n').map_or(0, |i| i + 1);
    let column = input[line_start..offset].chars().count() + 1;

    let mut snippet = String::new();
    for ch in input[offset..].chars().take(24) {
        match ch {
            '\r' => snippet.push_str("\\r"),
            '\n' => snippet.push_str("\\n"),
            c => snippet.push(c),
        }
    }

    ZplError::ParseError {
        line,
        column,
        offset,
        snippet,
        message: format!(
            "Invalid or malformed ZPL command (Error code: {:?})",
            err.code
        ),
    }
}

/// Fast O(1) 2-byte command dispatch for `^` and `~` commands (ASCII case-insensitive).
fn parse_command(input: Span) -> Res<cmd::Command> {
    let bytes = input.as_bytes();
    let Some(&prefix) = bytes.first() else {
        return Err(nom::Err::Error(Error::new(input, ErrorKind::Eof)));
    };
    match prefix {
        b'~' => parse_tilde_command(input),
        b'^' => parse_caret_command(input),
        _ => Err(nom::Err::Error(Error::new(input, ErrorKind::Tag))),
    }
}

fn parse_tilde_command(input: Span) -> Res<cmd::Command> {
    let bytes = input.as_bytes();
    if bytes.len() >= 3 {
        let b1 = bytes[1].to_ascii_uppercase();
        let b2 = bytes[2].to_ascii_uppercase();
        if (b1, b2) == (b'D', b'G') {
            return standard::cmd_dg(input);
        }
    }
    cmd_unsupported_tilde(input)
}

fn parse_caret_command(input: Span) -> Res<cmd::Command> {
    let bytes = input.as_bytes();
    if bytes.len() >= 4 {
        let b1 = bytes[1].to_ascii_uppercase();
        let b2 = bytes[2].to_ascii_uppercase();
        let b3 = bytes[3].to_ascii_uppercase();
        match (b1, b2, b3) {
            (b'G', b'I', b'C') => return custom::cmd_gic(input),
            (b'G', b'T', b'C') => return custom::cmd_gtc(input),
            (b'G', b'L', b'C') => return custom::cmd_glc(input),
            (b'I', b'F', b'C') => return custom::cmd_ifc(input),
            _ => {}
        }
    }

    if bytes.len() >= 3 {
        let b1 = bytes[1].to_ascii_uppercase();
        let b2 = bytes[2].to_ascii_uppercase();
        return match (b1, b2) {
            (b'X', b'A') => standard::cmd_xa(input),
            (b'X', b'Z') => standard::cmd_xz(input),
            (b'X', b'G') => standard::cmd_xg(input),
            (b'L', b'H') => standard::cmd_lh(input),
            (b'L', b'L') => standard::cmd_ll(input),
            (b'L', b'R') => standard::cmd_lr(input),
            (b'P', b'W') => standard::cmd_pw(input),
            (b'P', b'Q') => standard::cmd_pq(input),
            (b'F', b'O') => standard::cmd_fo(input),
            (b'F', b'T') => standard::cmd_ft(input),
            (b'F', b'S') => standard::cmd_fs(input),
            (b'F', b'X') => standard::cmd_fx(input),
            (b'F', b'D') => standard::cmd_fd(input),
            (b'F', b'V') => standard::cmd_fv(input),
            (b'F', b'B') => standard::cmd_fb(input),
            (b'F', b'R') => standard::cmd_fr(input),
            (b'F', b'H') => standard::cmd_fh(input),
            (b'F', b'W') => standard::cmd_fw(input),
            (b'C', b'F') => standard::cmd_cf(input),
            (b'C', b'I') => standard::cmd_ci(input),
            (b'D', b'G') => standard::cmd_dg(input),
            (b'S', b'N') => standard::cmd_sn(input),
            (b'G', b'B') => standard::cmd_gb(input),
            (b'G', b'C') => standard::cmd_gc(input),
            (b'G', b'D') => standard::cmd_gd(input),
            (b'G', b'E') => standard::cmd_ge(input),
            (b'G', b'F') => standard::cmd_gf(input),
            (b'B', b'0') | (b'B', b'O') => standard::cmd_b0(input),
            (b'B', b'1') => standard::cmd_b1(input),
            (b'B', b'2') => standard::cmd_b2(input),
            (b'B', b'3') => standard::cmd_b3(input),
            (b'B', b'4') => standard::cmd_b4(input),
            (b'B', b'5') => standard::cmd_b5(input),
            (b'B', b'7') => standard::cmd_b7(input),
            (b'B', b'8') => standard::cmd_b8(input),
            (b'B', b'9') => standard::cmd_b9(input),
            (b'B', b'A') => standard::cmd_ba(input),
            (b'B', b'B') => standard::cmd_bb(input),
            (b'B', b'C') => standard::cmd_bc(input),
            (b'B', b'D') => standard::cmd_bd(input),
            (b'B', b'E') => standard::cmd_be(input),
            (b'B', b'F') => standard::cmd_bf(input),
            (b'B', b'I') => standard::cmd_bi(input),
            (b'B', b'J') => standard::cmd_bj(input),
            (b'B', b'K') => standard::cmd_bk(input),
            (b'B', b'L') => standard::cmd_bl(input),
            (b'B', b'M') => standard::cmd_bm(input),
            (b'B', b'P') => standard::cmd_bp(input),
            (b'B', b'Q') => standard::cmd_bq(input),
            (b'B', b'R') => standard::cmd_br(input),
            (b'B', b'S') => standard::cmd_bs(input),
            (b'B', b'T') => standard::cmd_bt(input),
            (b'B', b'U') => standard::cmd_bu(input),
            (b'B', b'X') => standard::cmd_bx(input),
            (b'B', b'Y') => standard::cmd_by(input),
            (b'B', b'Z') => standard::cmd_bz(input),
            (b'A', b'@') => standard::cmd_a_at(input),
            (b'A', _) => standard::cmd_a(input),
            _ => cmd_unsupported(input),
        };
    }

    cmd_unsupported(input)
}

/// Parses a complete ZPL input string into a vector of [`Command`](cmd::Command) AST nodes.
///
/// Uses an O(1) 2-byte command dispatcher supporting both `^` format and `~` control prefixes.
/// Non-ZPL preamble/postamble text outside `^XA..^XZ` blocks is ignored cleanly.
/// Returns a [`ZplError::ParseError`] with line, column, byte offset, and snippet on failure.
pub fn parse_zpl(input: &str) -> ZplResult<Vec<cmd::Command>> {
    let mut cmds = Vec::new();
    let mut rest = input;
    let mut in_format = false;

    while !rest.is_empty() {
        rest = rest.trim_start_matches([' ', '\t', '\r', '\n']);
        if rest.is_empty() {
            break;
        }

        if !in_format && !rest.starts_with('^') && !rest.starts_with('~') {
            match rest.find(is_cmd_delim) {
                Some(pos) => {
                    rest = &rest[pos..];
                    continue;
                }
                None => break,
            }
        }

        match parse_command(rest) {
            Ok((next, command)) => {
                match command {
                    cmd::Command::StartFormat => in_format = true,
                    cmd::Command::EndFormat => in_format = false,
                    _ => {}
                }
                cmds.push(command);
                rest = next;
            }
            Err(nom::Err::Error(e)) | Err(nom::Err::Failure(e)) => {
                return Err(build_parse_error(input, e));
            }
            Err(nom::Err::Incomplete(_)) => return Err(ZplError::EmptyInput),
        }
    }

    Ok(cmds)
}

/// Parses any unrecognized ZPL command starting with `^` followed by a 2-character ASCII alphanumeric code.
///
/// Captures the uppercased command code and all trailing arguments up to the next `^` or `~`.
/// Returns [`Command::UnsupportedCommand`](cmd::Command::UnsupportedCommand).
pub fn cmd_unsupported(input: Span) -> Res<cmd::Command> {
    let (input, _) = tag("^").parse(input)?;
    let (input, command_code) = cut(verify(take(2usize), |code: &str| {
        code.bytes().all(|c| c.is_ascii_alphanumeric())
    }))
    .parse(input)?;
    let (input, args) = take_cmd_args(input)?;
    Ok((
        input,
        cmd::Command::UnsupportedCommand {
            command: format!("^{}", command_code.to_ascii_uppercase()),
            args: args.trim().to_owned(),
        },
    ))
}

/// Parses any unrecognized ZPL control command starting with `~` followed by a 2-character ASCII alphanumeric code.
///
/// Tolerates control commands cleanly without failing the parse stream.
pub fn cmd_unsupported_tilde(input: Span) -> Res<cmd::Command> {
    let (input, _) = tag("~").parse(input)?;
    let (input, command_code) = cut(verify(take(2usize), |code: &str| {
        code.bytes().all(|c| c.is_ascii_alphanumeric())
    }))
    .parse(input)?;
    let (input, args) = take_cmd_args(input)?;
    Ok((
        input,
        cmd::Command::UnsupportedCommand {
            command: format!("~{}", command_code.to_ascii_uppercase()),
            args: args.trim().to_owned(),
        },
    ))
}

/// Parses a single character that is not a comma, caret, tilde, whitespace, or newline.
///
/// Used to extract single-character parameters (e.g., hex indicator, escape char) from ZPL fields.
pub fn parse_char(input: Span) -> Res<char> {
    none_of(",^~\r\n \t").parse(input)
}

/// Parses a single character and converts it to ASCII uppercase for case-insensitive parameter matching.
pub fn parse_char_upper(input: Span) -> Res<char> {
    let (input, c) = none_of(",^~\r\n \t").parse(input)?;
    Ok((input, c.to_ascii_uppercase()))
}

fn is_command_end(input: Span) -> bool {
    let input = input.trim_start_matches([' ', '\t', '\r', '\n']);
    input.is_empty() || input.starts_with('^') || input.starts_with('~')
}

fn numeric_end(input: Span) -> Res<()> {
    if input.starts_with(',') || is_command_end(input) {
        Ok((input, ()))
    } else {
        Err(nom::Err::Error(Error::new(input, ErrorKind::Verify)))
    }
}

/// Parses a complete unsigned 32-bit decimal parameter without accepting numeric prefixes.
pub fn parse_u32(input: Span) -> Res<u32> {
    let (input, value) = map_res(digit1, |s: Span| s.parse::<u32>()).parse(input)?;
    let (input, _) = numeric_end(input)?;
    Ok((input, value))
}

/// Parses a complete signed 32-bit decimal parameter (accepting optional leading `-` or `+`).
pub fn parse_i32(input: Span) -> Res<i32> {
    let (input, value) = map_res(
        recognize((opt(alt((tag("-"), tag("+")))), digit1)),
        |s: Span| s.parse::<i32>(),
    )
    .parse(input)?;
    let (input, _) = numeric_end(input)?;
    Ok((input, value))
}

/// Parses a 32-bit floating-point number, accepting both integer and decimal forms (e.g., `3` or `2.5`).
pub fn parse_f32(input: Span) -> Res<f32> {
    let (input, value) = verify(
        map_res(recognize((digit1, opt((tag("."), digit1)))), |s: Span| {
            s.parse::<f32>()
        }),
        |value: &f32| value.is_finite(),
    )
    .parse(input)?;
    let (input, _) = numeric_end(input)?;
    Ok((input, value))
}

/// Wraps a parser to make its parameter optional without requiring a leading comma.
///
/// Returns `None` at a comma or command end, allowing trailing formatting whitespace.
/// Otherwise, parses a present value with `cut`, so invalid values cannot backtrack into a fallback.
pub fn opt_param<'a, O, P>(mut parser: P) -> impl FnMut(Span<'a>) -> Res<'a, Option<O>>
where
    P: Parser<Span<'a>, Output = O, Error = Error<Span<'a>>>,
{
    move |input: Span<'a>| {
        if input.starts_with(',') || is_command_end(input) {
            Ok((input, None))
        } else {
            let (input, v) = cut(|i| parser.parse(i)).parse(input)?;
            Ok((input, Some(v)))
        }
    }
}

/// Parses a comma-separated parameter by consuming a leading `,` and then delegating to [`opt_param`].
///
/// Returns `None` at a command end without a comma, or if the value after a comma is absent.
/// A present invalid value or a missing separator produces `Failure`.
pub fn param<'a, O, P>(mut parser: P) -> impl FnMut(Span<'a>) -> Res<'a, Option<O>>
where
    P: Parser<Span<'a>, Output = O, Error = Error<Span<'a>>>,
{
    move |input: Span<'a>| {
        if is_command_end(input) {
            return Ok((input, None));
        }
        let (input, _) = cut(tag(",")).parse(input)?;
        opt_param(|i| parser.parse(i)).parse(input)
    }
}

/// Rejects unconsumed command arguments, allowing only trailing formatting whitespace.
pub fn finish_args(input: Span) -> Res<()> {
    let (input, _) = cut(all_consuming(multispace0)).parse(input)?;
    Ok((input, ()))
}

/// Parses an `x,y` coordinate pair where both values are optional `u32`.
pub fn parse_xy(input: Span) -> Res<(Option<u32>, Option<u32>)> {
    let (input, x_opt) = opt_param(parse_u32).parse(input)?;
    let (input, y_opt) = param(parse_u32).parse(input)?;
    Ok((input, (x_opt, y_opt)))
}

/// Parses an `x,y,z` coordinate triple (where `z` is an optional justification value `0`/`1`/`2`).
pub fn parse_xyz(input: Span) -> Res<(Option<u32>, Option<u32>, Option<u32>)> {
    let (input, (x_opt, y_opt)) = parse_xy(input)?;
    let (input, z_opt) = param(parse_u32).parse(input)?;
    Ok((input, (x_opt, y_opt, z_opt)))
}
