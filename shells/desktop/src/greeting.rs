use std::ops::Range;

use gpui::{FontStyle, FontWeight, HighlightStyle, StrikethroughStyle, UnderlineStyle, px, rgb};

#[derive(Clone, Copy, PartialEq, Eq)]
enum Tag {
    Color,
    Bold,
    Italic,
    Underline,
    Strike,
}

struct Markup {
    range: Range<usize>,
    tag: Tag,
    opening: Option<HighlightStyle>,
    matched: bool,
}

/// Decode paired TeamSpeak formatting tags and preserve spaces and unknown markup.
pub(crate) fn parse(input: &str) -> (String, Vec<(Range<usize>, HighlightStyle)>) {
    let mut tags: Vec<Markup> = Vec::new();
    let mut opens: Vec<usize> = Vec::new();
    let mut cursor = 0;
    while let Some(offset) = input[cursor..].find('[') {
        let start = cursor + offset;
        let body = start + 1;
        let Some(offset) = input[body..].find(['[', ']']) else {
            break;
        };
        let end = body + offset;
        if input.as_bytes()[end] == b'[' {
            cursor = end;
            continue;
        }
        cursor = end + 1;
        let content = &input[body..end];
        let (closing, name) = match content.strip_prefix('/') {
            Some(name) => (true, name),
            None => (false, content),
        };
        let (tag, opening) = match name.to_ascii_lowercase().as_str() {
            "color" if closing => (Tag::Color, None),
            "b" => (
                Tag::Bold,
                Some(HighlightStyle {
                    font_weight: Some(FontWeight::BOLD),
                    ..Default::default()
                }),
            ),
            "i" => (
                Tag::Italic,
                Some(HighlightStyle {
                    font_style: Some(FontStyle::Italic),
                    ..Default::default()
                }),
            ),
            "u" => (
                Tag::Underline,
                Some(HighlightStyle {
                    underline: Some(UnderlineStyle {
                        thickness: px(1.),
                        ..Default::default()
                    }),
                    ..Default::default()
                }),
            ),
            "s" => (
                Tag::Strike,
                Some(HighlightStyle {
                    strikethrough: Some(StrikethroughStyle {
                        thickness: px(1.),
                        ..Default::default()
                    }),
                    ..Default::default()
                }),
            ),
            _ if !closing
                && name
                    .get(..6)
                    .is_some_and(|prefix| prefix.eq_ignore_ascii_case("color=")) =>
            {
                let color = parse_color(&name[6..]).map(|color| HighlightStyle {
                    color: Some(rgb(color).into()),
                    ..Default::default()
                });
                (Tag::Color, color)
            }
            _ => continue,
        };
        let mut matched = false;
        if closing {
            if let Some(&open) = opens.last().filter(|&&open| tags[open].tag == tag) {
                opens.pop();
                matched = tags[open].opening.is_some();
                tags[open].matched = matched;
            }
        } else {
            opens.push(tags.len());
        }
        tags.push(Markup {
            range: start..cursor,
            tag,
            opening: if closing { None } else { opening },
            matched,
        });
    }

    let mut output = String::with_capacity(input.len());
    let mut spans = Vec::new();
    let mut active = HighlightStyle::default();
    let mut styles = Vec::new();
    let mut pos = 0;
    for markup in tags {
        append(
            &mut output,
            &mut spans,
            &input[pos..markup.range.start],
            active,
        );
        pos = markup.range.end;
        if !markup.matched {
            append(&mut output, &mut spans, &input[markup.range], active);
        } else if let Some(style) = markup.opening {
            styles.push(active);
            active = active.highlight(style);
        } else {
            active = styles.pop().expect("matched opening tag");
        }
    }
    append(&mut output, &mut spans, &input[pos..], active);
    (output, spans)
}

fn append(
    output: &mut String,
    spans: &mut Vec<(Range<usize>, HighlightStyle)>,
    part: &str,
    style: HighlightStyle,
) {
    let start = output.len();
    for (index, character) in part.char_indices() {
        match character {
            '\t' => output.push_str("    "),
            '\r' if part.as_bytes().get(index + 1) == Some(&b'\n') => {}
            '\r' => output.push('\n'),
            _ => output.push(character),
        }
    }
    if output.len() == start || style == HighlightStyle::default() {
        return;
    }
    if let Some((range, previous)) = spans.last_mut()
        && *previous == style
        && range.end == start
    {
        range.end = output.len();
        return;
    }
    spans.push((start..output.len(), style));
}

fn parse_color(value: &str) -> Option<u32> {
    let value = value.trim();
    if let Some(hex) = value.strip_prefix('#') {
        if !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
            return None;
        }
        let n = u32::from_str_radix(hex, 16).ok()?;
        return match hex.len() {
            3 => Some(((n >> 8) & 15) * 0x110000 | ((n >> 4) & 15) * 0x1100 | (n & 15) * 0x11),
            6 => Some(n),
            _ => None,
        };
    }
    if !value.bytes().all(|b| b.is_ascii_alphabetic()) {
        return None;
    }
    let color = value.to_ascii_lowercase().parse::<svgtypes::Color>().ok()?;
    (color.alpha == 255).then_some(
        (u32::from(color.red) << 16) | (u32::from(color.green) << 8) | u32::from(color.blue),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn colored(color: u32) -> HighlightStyle {
        HighlightStyle {
            color: Some(rgb(color).into()),
            ..Default::default()
        }
    }

    #[test]
    fn combines_styles_inside_a_color_and_keeps_literal_brackets() {
        let (text, spans) = parse("[ [color=red][b][i][u]A[/u][/i][/b] B[/color]");
        assert_eq!(text, "[ A B");
        let emphasized = HighlightStyle {
            font_weight: Some(FontWeight::BOLD),
            font_style: Some(FontStyle::Italic),
            underline: Some(UnderlineStyle {
                thickness: px(1.),
                ..Default::default()
            }),
            ..colored(0xff0000)
        };
        assert_eq!(spans, vec![(2..3, emphasized), (3..5, colored(0xff0000))]);
    }

    #[test]
    fn preserves_whitespace_and_nested_colors_at_utf8_boundaries() {
        let (text, spans) = parse("  [color=red]é [color=#00f]B[/color] C[/color]\n  ");
        assert_eq!(text, "  é B C\n  ");
        assert_eq!(
            spans,
            vec![
                (2..5, colored(0xff0000)),
                (5..6, colored(0x0000ff)),
                (6..8, colored(0xff0000))
            ]
        );
    }

    #[test]
    fn expands_tabs_and_normalizes_line_endings_inside_colored_text() {
        let (text, spans) = parse("[color=red]\r\n  A\tB\r\n\r\nC[/color]");
        assert_eq!(text, "\n  A    B\n\nC");
        assert_eq!(spans, vec![(0..text.len(), colored(0xff0000))]);
    }

    #[test]
    fn retains_unknown_and_unmatched_tags() {
        let input = " [color=unknown]x[/color] [color=red]z";
        assert_eq!(parse(input), (input.to_string(), vec![]));
        let input = "[color=red]a[color=unknown]b[/color]c[/color]";
        let (text, spans) = parse(input);
        assert_eq!(text, "a[color=unknown]b[/color]c");
        assert_eq!(spans, vec![(0..text.len(), colored(0xff0000))]);
    }

    #[test]
    fn rejects_malformed_hex() {
        assert_eq!(parse_color("#+fffff"), None);
        assert_eq!(parse_color("#zzzzzz"), None);
    }

    #[test]
    fn accepts_extended_named_colors() {
        let (text, spans) = parse("[color=LightSkyBlue]ok[/color]");
        assert_eq!(text, "ok");
        assert_eq!(spans, vec![(0..2, colored(0x87cefa))]);
    }

    #[test]
    fn accepts_case_insensitive_tags_and_hex() {
        let (text, spans) = parse("[COLOR=#Fa0]  x [/COLOR]");
        assert_eq!(text, "  x ");
        assert_eq!(spans, vec![(0..4, colored(0xffaa00))]);
    }
}
