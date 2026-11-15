//! Turns text with SGR escapes (bold, dim, colours) into styled rows.
//!
//! The help pages of the session (`UiMsg::Page`, text from our own renderer) and the snippets of
//! diagnostics (annotate-snippets: bold and the 16 basic colours) use it. Everything but the colour sequences `ESC [ ... m` is dropped, so the text cannot
//! steer the terminal.

use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};

/// The rows of `text`.
pub(super) fn lines(text: &str) -> Vec<Line<'static>> {
    text.lines().map(line).collect()
}

/// `text` without any escape sequence or control character.
pub(super) fn strip(text: &str) -> String {
    text.lines()
        .map(|l| {
            let spans = line(l);
            spans
                .spans
                .iter()
                .map(|s| s.content.as_ref())
                .collect::<String>()
        })
        .collect::<Vec<_>>()
        .join("\n")
        + if text.ends_with('\n') { "\n" } else { "" }
}

fn line(l: &str) -> Line<'static> {
    let mut spans = Vec::new();
    let mut style = Style::default();
    let mut text = String::new();
    let mut chars = l.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '\x1b' => {
                if chars.peek() != Some(&'[') {
                    continue;
                }
                chars.next();
                let mut params = String::new();
                let mut fin = None;
                for p in chars.by_ref() {
                    if p.is_ascii_digit() || p == ';' {
                        params.push(p);
                    } else {
                        fin = Some(p);
                        break;
                    }
                }
                if fin == Some('m') {
                    if !text.is_empty() {
                        spans.push(Span::styled(std::mem::take(&mut text), style));
                    }
                    style = apply(style, &params);
                }
            }
            '\t' => text.push(' '),
            c if c.is_control() => {}
            c => text.push(c),
        }
    }
    if !text.is_empty() {
        spans.push(Span::styled(text, style));
    }
    Line::from(spans)
}

fn apply(mut style: Style, params: &str) -> Style {
    for code in params.split(';') {
        style = match code {
            "" | "0" => Style::default(),
            "1" => style.add_modifier(Modifier::BOLD),
            "2" => style.add_modifier(Modifier::DIM),
            "22" => style.remove_modifier(Modifier::BOLD | Modifier::DIM),
            "30" => style.fg(Color::Black),
            "31" => style.fg(Color::Red),
            "32" => style.fg(Color::Green),
            "33" => style.fg(Color::Yellow),
            "34" => style.fg(Color::Blue),
            "35" => style.fg(Color::Magenta),
            "36" => style.fg(Color::Cyan),
            "37" => style.fg(Color::Gray),
            "90" => style.fg(Color::DarkGray),
            "91" => style.fg(Color::LightRed),
            "92" => style.fg(Color::LightGreen),
            "93" => style.fg(Color::LightYellow),
            "94" => style.fg(Color::LightBlue),
            "95" => style.fg(Color::LightMagenta),
            "96" => style.fg(Color::LightCyan),
            "97" => style.fg(Color::White),
            "39" => style.fg(Color::Reset),
            _ => style,
        };
    }
    style
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn colour_sequences_become_styles_and_everything_else_is_dropped() {
        let rows =
            lines("\x1b[1mTITLE\x1b[0m\n  \x1b[36mname\x1b[0m \x1b[2mnote\x1b[0m\x1b[2J\x07");
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].spans[0].content, "TITLE");
        assert!(rows[0].spans[0].style.add_modifier.contains(Modifier::BOLD));
        assert_eq!(rows[1].spans[1].content, "name");
        assert_eq!(rows[1].spans[1].style.fg, Some(Color::Cyan));
        let last = rows[1].spans.last().unwrap();
        assert_eq!(last.content, "note");
        assert!(last.style.add_modifier.contains(Modifier::DIM));
        assert_eq!(strip("\x1b[1mA\x1b[0m b\x1b[31m\n"), "A b\n");
    }
}
