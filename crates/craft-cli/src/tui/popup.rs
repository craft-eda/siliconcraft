//! The completion popup above the composer: one row per candidate, the selected one marked.

use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::{Color, Modifier, Style};

use super::composer::Candidate;

/// The most candidate rows shown at once.
pub(super) const MAX_ROWS: usize = 6;
/// The widest value column; longer values are cut.
const MAX_VALUE_COLS: usize = 28;

/// The candidates of one Tab press and the selected one.
pub(super) struct Popup {
    items: Vec<Candidate>,
    selected: usize,
}

impl Popup {
    /// A popup over `items`, which must not be empty.
    pub(super) fn new(items: Vec<Candidate>) -> Self {
        Self { items, selected: 0 }
    }

    #[cfg(test)]
    pub(super) fn items(&self) -> &[Candidate] {
        &self.items
    }

    pub(super) fn selected(&self) -> &Candidate {
        &self.items[self.selected]
    }

    /// Rows needed: one per candidate, at most [`MAX_ROWS`].
    pub(super) fn height(&self) -> u16 {
        super::composer::to_u16(self.items.len().min(MAX_ROWS))
    }

    pub(super) fn next(&mut self) {
        self.selected = (self.selected + 1) % self.items.len();
    }

    pub(super) fn prev(&mut self) {
        self.selected = (self.selected + self.items.len() - 1) % self.items.len();
    }

    pub(super) fn render(&self, area: Rect, buf: &mut Buffer) {
        let rows = usize::from(area.height).min(MAX_ROWS);
        if rows == 0 || area.width == 0 {
            return;
        }
        let first = (self.selected + 1).saturating_sub(rows);
        let col = self
            .items
            .iter()
            .skip(first)
            .take(rows)
            .map(|c| c.value.chars().count())
            .max()
            .unwrap_or(0)
            .min(MAX_VALUE_COLS);
        for (i, c) in self.items.iter().skip(first).take(rows).enumerate() {
            let y = area.y + super::composer::to_u16(i);
            let on = first + i == self.selected;
            let value: String = c.value.chars().take(MAX_VALUE_COLS).collect();
            let text = format!("  {value:<col$}  {}", c.description);
            let style = if on {
                Style::default()
                    .fg(Color::Cyan)
                    .add_modifier(Modifier::BOLD)
            } else {
                Style::default().add_modifier(Modifier::DIM)
            };
            buf.set_stringn(area.x, y, &text, usize::from(area.width), style);
        }
    }
}
