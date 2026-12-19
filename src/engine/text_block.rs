//! Pure text-block (`^FB`) wrapping and `^FT` origin geometry helpers.

use crate::engine::font;

/// One wrapped line produced by `^FB` formatting.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct WrappedLine {
    pub(super) text: String,
    pub(super) width: u32,
    /// `true` if terminated by `\&` or end-of-block (so `'J'` stays left-aligned).
    pub(super) is_last_in_paragraph: bool,
}

/// Measures the advance width of `text` in dots for the given ZPL font spec.
pub(super) fn measure_text_dots(
    fm: &font::FontManager,
    font_char: char,
    height: Option<u32>,
    width: Option<u32>,
    text: &str,
) -> u32 {
    fm.measure_text(font_char, height, width, text)
}

/// Splits `^FB` text into paragraph segments handling `\&` (break), `\_` (space), and `\\` (`\`).
///
/// Returns `(segments, ended_with_break)` so a trailing `\&` does not inflate `block_span`.
pub(super) fn split_fb_segments(text: &str) -> (Vec<String>, bool) {
    let mut segments = Vec::new();
    let mut current = String::new();
    let mut chars = text.chars().peekable();
    let mut ended_with_break = false;

    while let Some(ch) = chars.next() {
        if ch == '\\' {
            match chars.peek().copied() {
                Some('&') => {
                    chars.next();
                    segments.push(std::mem::take(&mut current));
                    ended_with_break = true;
                    continue;
                }
                Some('_') => {
                    chars.next();
                    current.push(' ');
                    ended_with_break = false;
                    continue;
                }
                Some('\\') => {
                    chars.next();
                    current.push('\\');
                    ended_with_break = false;
                    continue;
                }
                _ => {
                    current.push('\\');
                    ended_with_break = false;
                }
            }
        } else {
            current.push(ch);
            ended_with_break = false;
        }
    }

    if !ended_with_break || segments.is_empty() {
        segments.push(current);
    }

    (segments, ended_with_break)
}

/// Incremental O(W) greedy word-wrap for `^FB`.
///
/// Line 0 wraps within `first_width`; lines 1+ wrap within `cont_width` (`width - indent`).
/// Handles `\&` (explicit break), `\_` (space), and `\\` (literal backslash).
pub(super) fn wrap_text_block<F: Fn(&str) -> u32>(
    text: &str,
    first_width: u32,
    cont_width: u32,
    measure: F,
) -> Vec<WrappedLine> {
    let (segments, _ended_with_break) = split_fb_segments(text);
    let space_w = measure(" ");
    let mut lines: Vec<WrappedLine> = Vec::new();

    for segment in segments {
        let mut line_max = if lines.is_empty() {
            first_width
        } else {
            cont_width
        };

        if line_max == 0 {
            let trimmed = segment.trim().to_owned();
            let w = if trimmed.is_empty() {
                0
            } else {
                measure(&trimmed)
            };
            lines.push(WrappedLine {
                text: trimmed,
                width: w,
                is_last_in_paragraph: true,
            });
            continue;
        }

        let mut current = String::new();
        let mut current_w = 0u32;

        for word in segment.split_whitespace() {
            let word_w = measure(word);
            let fits_on_current = if current.is_empty() {
                word_w <= line_max
            } else {
                current_w.saturating_add(space_w).saturating_add(word_w) <= line_max
            };

            if fits_on_current {
                if !current.is_empty() {
                    current.push(' ');
                    current_w = current_w.saturating_add(space_w);
                }
                current.push_str(word);
                current_w = current_w.saturating_add(word_w);
                continue;
            }

            if !current.is_empty() {
                lines.push(WrappedLine {
                    text: std::mem::take(&mut current),
                    width: current_w,
                    is_last_in_paragraph: false,
                });
                line_max = cont_width;
            }

            if word_w > line_max && line_max > 0 {
                // Hard-break an overlong word incrementally by character width.
                let mut piece = String::new();
                let mut piece_w = 0u32;
                let mut ch_buf = [0u8; 4];
                for ch in word.chars() {
                    let cw = measure(ch.encode_utf8(&mut ch_buf));
                    if !piece.is_empty() && piece_w.saturating_add(cw) > line_max {
                        lines.push(WrappedLine {
                            text: std::mem::take(&mut piece),
                            width: piece_w,
                            is_last_in_paragraph: false,
                        });
                        piece_w = 0;
                        line_max = cont_width;
                    }
                    piece.push(ch);
                    piece_w = piece_w.saturating_add(cw);
                }
                current = piece;
                current_w = piece_w;
            } else {
                current = word.to_owned();
                current_w = word_w;
            }
        }

        lines.push(WrappedLine {
            text: current,
            width: current_w,
            is_last_in_paragraph: true,
        });
    }

    lines
}

/// Computes the top-left origin from a `^FT` baseline-left coordinate for oriented text.
pub(super) fn typeset_text_origin(
    x: u32,
    y: u32,
    orientation: char,
    baseline: u32,
    cell_h: u32,
    text_w: u32,
) -> (u32, u32) {
    let descent = cell_h.saturating_sub(baseline);
    match orientation {
        'R' => (x.saturating_sub(descent), y),
        'I' => (x.saturating_sub(text_w), y.saturating_sub(descent)),
        'B' => (x.saturating_sub(baseline), y.saturating_sub(text_w)),
        _ => (x, y.saturating_sub(baseline)),
    }
}

/// Computes the top-left origin from a `^FT` bottom-left coordinate for an oriented box/barcode.
pub(super) fn typeset_box_origin(x: u32, y: u32, orientation: char, height: u32) -> (u32, u32) {
    match orientation {
        'R' => (x, y),
        'I' => (x, y),
        'B' => (x.saturating_sub(height), y),
        _ => (x, y.saturating_sub(height)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fb_splits_escapes_and_ignores_trailing_break() {
        let (segs, trailing) = split_fb_segments(r"Line1\_A\\B\&Line2\&");
        assert!(trailing);
        assert_eq!(segs, vec!["Line1 A\\B", "Line2"]);

        let (segs2, trailing2) = split_fb_segments(r"A\&\&B");
        assert!(!trailing2);
        assert_eq!(segs2, vec!["A", "", "B"]);
    }

    #[test]
    fn fb_wraps_with_indent_subtracted_on_continuation_lines() {
        // Fixed 10 dots per char, 10 dots per space.
        let measure = |s: &str| (s.chars().count() as u32) * 10;
        // First line fits 50 dots ("aa bb" = 50), line 2 fits 30 dots ("cc" = 20, "cc dd" = 50 > 30).
        let lines = wrap_text_block("aa bb cc dd", 50, 30, measure);
        assert_eq!(lines.len(), 3);
        assert_eq!(lines[0].text, "aa bb");
        assert!(!lines[0].is_last_in_paragraph);
        assert_eq!(lines[1].text, "cc");
        assert!(!lines[1].is_last_in_paragraph);
        assert_eq!(lines[2].text, "dd");
        assert!(lines[2].is_last_in_paragraph);
    }
}
