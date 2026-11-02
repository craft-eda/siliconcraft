//! The hint row below the composer.

use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};

/// The context row under the composer: what the session is doing on the left, counts and
/// values on the right. The right side is dropped first on a narrow screen.
#[derive(Default, Clone)]
pub(crate) struct Context {
    pub left: Vec<Span<'static>>,
    pub right: Vec<Span<'static>>,
}

/// Draws the context row: the left side cut to the width, the right side flush right when
/// both fit with two columns between them.
pub(super) fn render_context(c: &Context, area: Rect, buf: &mut Buffer) {
    if area.height == 0 || area.width == 0 {
        return;
    }
    let width = usize::from(area.width);
    let left = Line::from(c.left.clone());
    let right = Line::from(c.right.clone());
    buf.set_line(area.x, area.y, &left, area.width);
    if !c.right.is_empty() && left.width() + 2 + right.width() <= width {
        let x = area.right() - u16::try_from(right.width()).unwrap_or(area.width);
        buf.set_line(x, area.y, &right, area.width);
    }
}

/// What the hint row describes.
pub(super) enum Mode<'a> {
    Idle,
    /// A step is running; the name is shown in the queue hint.
    Running(&'a str),
    /// Reverse search in the history; `found` is false if nothing matches the query.
    Search {
        query: &'a str,
        found: bool,
    },
}

/// The text of the hint row.
pub(super) fn text(mode: &Mode) -> String {
    match mode {
        Mode::Idle => {
            "Tab complete · ↑ history · Ctrl-R search · Ctrl-T trace · Ctrl-D quit".into()
        }
        Mode::Running(step) => {
            format!("⏎ queue (runs after {step}) · ⇧⏎ newline · Tab complete · Esc cancel step")
        }
        Mode::Search { query, found } => {
            let miss = if *found { "" } else { " (no match)" };
            format!("search: {query}{miss} · Ctrl-R older · ⏎ accept · Esc cancel")
        }
    }
}

pub(super) fn render(mode: &Mode, area: Rect, buf: &mut Buffer) {
    if area.height == 0 || area.width == 0 {
        return;
    }
    let style = Style::default().add_modifier(Modifier::DIM);
    buf.set_stringn(area.x, area.y, text(mode), usize::from(area.width), style);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(c: &Context, w: u16) -> String {
        let area = Rect::new(0, 0, w, 1);
        let mut buf = Buffer::empty(area);
        render_context(c, area, &mut buf);
        (0..w).map(|x| buf[(x, 0)].symbol().to_owned()).collect()
    }

    #[test]
    fn the_right_side_is_flush_right_and_dropped_first_when_narrow() {
        let c = Context {
            left: vec![Span::raw("run/001 \u{b7} 1/2 s1")],
            right: vec![Span::raw("\u{26a0} 1")],
        };
        assert_eq!(row(&c, 24), "run/001 \u{b7} 1/2 s1     \u{26a0} 1");
        // Too narrow for both: only the left side, cut at the width, never wrapped.
        assert_eq!(row(&c, 17), "run/001 \u{b7} 1/2 s1 ");
        assert_eq!(row(&c, 10), "run/001 \u{b7} ");
    }
}
