//! The hint row below the composer.

use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::{Modifier, Style};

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
