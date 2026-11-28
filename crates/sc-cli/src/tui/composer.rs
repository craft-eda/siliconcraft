//! The composer: the input box at the bottom of the terminal UI.
//!
//! Look (after the Codex composer): no border, a dim `›` before the text, a dim placeholder
//! on an empty box, a light tint blended from the terminal background, `↑` and `↓` at the
//! right edge when the text overflows, a completion popup above and a hint row below. The
//! editing is `ratatui-textarea`; completion comes from a [`Completer`], so the composer
//! knows nothing about commands.

use crossterm::event::{KeyCode, KeyEvent, KeyEventKind, KeyModifiers};
use std::cell::Cell;

use ratatui::buffer::Buffer;
use ratatui::layout::{Position, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::widgets::Widget;
use ratatui_textarea::{CursorMove, TextArea, WrapMode};

use super::footer::{self, Context, Mode};
use super::popup::Popup;
use super::terminal::Frame;

/// The most text rows the box grows to; more text scrolls and shows the overflow markers.
const MAX_TEXT_ROWS: usize = 8;
/// Columns before the text (`› `) and after it (the overflow marker).
const GUTTER: u16 = 3;
const MARGIN: u16 = 1;
/// The most history entries kept; the oldest is dropped first.
const MAX_HISTORY: usize = 1000;
/// The longest line kept in the history, in bytes; a longer one is sent but not recorded.
const MAX_HISTORY_ENTRY: usize = 64 * 1024;
/// A paste is cut at this many bytes (after CRLF normalisation).
pub const MAX_PASTE_BYTES: usize = 64 * 1024;
/// A paste is cut at this many lines.
pub const MAX_PASTE_LINES: usize = 1000;
const PLACEHOLDER: &str = "type a command, or \"help\"";

/// One completion: the text that replaces `start..` up to the cursor.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Candidate {
    pub value: String,
    pub description: String,
    /// Byte offset in the line where the replaced word starts.
    pub start: usize,
    /// Whether a space follows the inserted text.
    pub space: bool,
}

/// The source of completions: candidates for the word before byte `pos` of `line`.
pub trait Completer {
    fn complete(&self, line: &str, pos: usize) -> Vec<Candidate>;
}

impl Completer for crate::tui::catalog::Catalog {
    fn complete(&self, line: &str, pos: usize) -> Vec<Candidate> {
        crate::tui::complete::complete(self, line, pos)
            .into_iter()
            .map(|c| Candidate {
                value: c.value,
                description: c.description,
                start: c.start,
                space: c.space,
            })
            .collect()
    }
}

/// What a key press asks of the caller.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ComposerAction {
    None,
    /// A non-blank line (lines joined by `\n`). While a step runs the caller queues it.
    Submit(String),
    /// Cancel the running step.
    Cancel,
    Quit,
    ToggleTrace,
}

struct Search {
    query: String,
    /// Index into the history of the line shown, if any matches.
    at: Option<usize>,
    /// The text before the search, restored on Esc.
    draft: String,
}

pub struct Composer {
    area: TextArea<'static>,
    completer: Box<dyn Completer>,
    history: Vec<String>,
    /// The history entry shown by Up/Down, and the unsent text it replaced.
    recall: Option<(usize, String)>,
    popup: Option<Popup>,
    search: Option<Search>,
    running: Option<String>,
    background: Option<(u8, u8, u8)>,
    /// The text width of the last draw or size query, so a fresh area wraps like the old one.
    body_width: Cell<u16>,
}

fn new_area(text: &str) -> TextArea<'static> {
    let mut a = TextArea::new(text.split('\n').map(str::to_owned).collect());
    a.set_wrap_mode(WrapMode::Glyph);
    a.set_cursor_line_style(Style::default());
    a.set_cursor_style(Style::default());
    a.move_cursor(CursorMove::Bottom);
    a.move_cursor(CursorMove::End);
    a
}

/// The tint of the box: white (dark terminal) or black (light terminal) blended into the
/// terminal background, as the Codex composer does.
fn tint(bg: (u8, u8, u8)) -> Color {
    let luma = (299 * u32::from(bg.0) + 587 * u32::from(bg.1) + 114 * u32::from(bg.2)) / 1000;
    let mix = |b: u8| {
        let b = u32::from(b);
        let v = if luma > 128 {
            b - b * 4 / 100
        } else {
            b + (255 - b) * 12 / 100
        };
        u8::try_from(v).unwrap_or(u8::MAX)
    };
    Color::Rgb(mix(bg.0), mix(bg.1), mix(bg.2))
}

/// A row or column count as `u16`, saturating.
pub(super) fn to_u16(n: usize) -> u16 {
    u16::try_from(n).unwrap_or(u16::MAX)
}

/// Screen rows of `lines` when drawn `width` columns wide, as the text area itself wraps them
/// (a wide character that does not fit moves to the next row; tabs expand). It draws a copy into
/// a scratch buffer and asks where the cursor at the end of the text lands.
fn screen_rows(lines: &[String], width: u16) -> usize {
    let w = width.max(1);
    let mut t = TextArea::new(lines.to_vec());
    t.set_wrap_mode(WrapMode::Glyph);
    let area = Rect::new(0, 0, w, 1);
    let mut buf = Buffer::empty(area);
    // The first draw tells the area its width, so the moves below see the wrapped rows.
    Widget::render(&t, area, &mut buf);
    t.move_cursor(CursorMove::Bottom);
    t.move_cursor(CursorMove::End);
    Widget::render(&t, area, &mut buf);
    t.screen_cursor().row + 1
}

fn text_width(width: u16) -> u16 {
    width.saturating_sub(GUTTER + MARGIN).max(1)
}

impl Composer {
    /// `background` is the terminal background colour, if known; without it the box is not tinted.
    pub fn new(completer: Box<dyn Completer>, background: Option<(u8, u8, u8)>) -> Self {
        Self {
            area: new_area(""),
            completer,
            history: Vec::new(),
            recall: None,
            popup: None,
            search: None,
            running: None,
            background,
            body_width: Cell::new(0),
        }
    }

    /// Tells the composer which step runs, or that none does.
    pub fn set_running(&mut self, step: Option<&str>) {
        self.running = step.map(str::to_owned);
    }

    /// The text of the box, lines joined by `\n`.
    pub fn text(&self) -> String {
        self.area.lines().join("\n")
    }

    fn set_text(&mut self, text: &str) {
        self.area = self.fresh_area(text);
        self.popup = None;
    }

    /// A text area with `text`, told the current width so Up and Down see the wrapped rows
    /// before the next draw.
    fn fresh_area(&self, text: &str) -> TextArea<'static> {
        let a = new_area(text);
        let w = self.body_width.get();
        if w > 0 {
            let r = Rect::new(0, 0, w, 1);
            Widget::render(&a, r, &mut Buffer::empty(r));
        }
        a
    }

    /// Rows the composer needs at `width`: popup, an empty row, the text, an empty row, the hint
    /// row. The empty rows are inside the tint, as in the Codex composer.
    /// Under the block come the context row and the hint row.
    pub fn height(&self, width: u16) -> u16 {
        self.body_width.set(text_width(width));
        let text = screen_rows(self.area.lines(), text_width(width)).clamp(1, MAX_TEXT_ROWS);
        self.popup.as_ref().map_or(0, Popup::height) + to_u16(text) + 4
    }

    /// The candidates in the open popup as `(value, description)`.
    #[cfg(test)]
    #[cfg(test)]
    pub(crate) fn popup_items(&self) -> Vec<(&str, &str)> {
        self.popup.as_ref().map_or_else(Vec::new, |p| {
            p.items()
                .iter()
                .map(|c| (c.value.as_str(), c.description.as_str()))
                .collect()
        })
    }

    pub fn handle_key(&mut self, k: KeyEvent) -> ComposerAction {
        if k.kind == KeyEventKind::Release {
            return ComposerAction::None;
        }
        if self.search.is_some() {
            return self.search_key(k);
        }
        let ctrl = k.modifiers.contains(KeyModifiers::CONTROL);
        let newline = k
            .modifiers
            .intersects(KeyModifiers::SHIFT | KeyModifiers::ALT);
        match k.code {
            KeyCode::Char('t') if ctrl => ComposerAction::ToggleTrace,
            KeyCode::Char('d') if ctrl && self.area.is_empty() => ComposerAction::Quit,
            KeyCode::Char('c') if ctrl => self.cancel_or_clear(),
            KeyCode::Esc if self.running.is_none() && self.popup.is_some() => {
                self.popup = None;
                ComposerAction::None
            }
            KeyCode::Esc => self.cancel_or_clear(),
            KeyCode::Char('r') if ctrl => {
                self.popup = None;
                self.search = Some(Search {
                    query: String::new(),
                    at: None,
                    draft: self.text(),
                });
                ComposerAction::None
            }
            KeyCode::Tab => {
                self.tab();
                ComposerAction::None
            }
            KeyCode::BackTab => {
                if let Some(p) = &mut self.popup {
                    p.prev();
                }
                ComposerAction::None
            }
            KeyCode::Char('j') if ctrl => {
                self.newline();
                ComposerAction::None
            }
            KeyCode::Enter if newline => {
                self.newline();
                ComposerAction::None
            }
            KeyCode::Enter => match self.popup.take() {
                Some(p) => {
                    let c = p.selected().clone();
                    self.apply(&c);
                    ComposerAction::None
                }
                None => self.submit(),
            },
            KeyCode::Up if self.popup.is_some() => {
                if let Some(p) = &mut self.popup {
                    p.prev();
                }
                ComposerAction::None
            }
            KeyCode::Down if self.popup.is_some() => {
                if let Some(p) = &mut self.popup {
                    p.next();
                }
                ComposerAction::None
            }
            // The text area moves by display row, and stays where it is on the first or last
            // row; only then the history is walked.
            KeyCode::Up => {
                let at = self.area.cursor();
                self.area.move_cursor(CursorMove::Up);
                if self.area.cursor() == at {
                    self.older();
                }
                ComposerAction::None
            }
            KeyCode::Down => {
                let at = self.area.cursor();
                self.area.move_cursor(CursorMove::Down);
                if self.area.cursor() == at {
                    self.newer();
                }
                ComposerAction::None
            }
            _ => {
                self.popup = None;
                self.area.input(k);
                ComposerAction::None
            }
        }
    }

    /// Inserts pasted text without submitting it. CRLF and lone CR become `\n`, other control
    /// characters except tab are dropped, and the text is cut at [`MAX_PASTE_BYTES`] bytes and
    /// [`MAX_PASTE_LINES`] lines, so a huge paste cannot stall the screen.
    pub fn paste(&mut self, s: &str) {
        if self.search.is_some() {
            self.search = None;
        }
        self.popup = None;
        let mut out = String::new();
        let mut lines = 1;
        let mut chars = s.chars().peekable();
        while let Some(c) = chars.next() {
            let c = match c {
                '\r' => {
                    if chars.peek() == Some(&'\n') {
                        chars.next();
                    }
                    '\n'
                }
                c if c.is_control() && c != '\n' && c != '\t' => continue,
                c => c,
            };
            if out.len() + c.len_utf8() > MAX_PASTE_BYTES {
                break;
            }
            if c == '\n' {
                if lines == MAX_PASTE_LINES {
                    break;
                }
                lines += 1;
            }
            out.push(c);
        }
        self.area.insert_str(out);
    }

    fn cancel_or_clear(&mut self) -> ComposerAction {
        if self.running.is_some() {
            self.popup = None;
            return ComposerAction::Cancel;
        }
        self.recall = None;
        self.set_text("");
        ComposerAction::None
    }

    fn newline(&mut self) {
        self.popup = None;
        self.area.insert_newline();
    }

    fn submit(&mut self) -> ComposerAction {
        let text = self.text();
        if text.trim().is_empty() {
            return ComposerAction::None;
        }
        if text.len() <= MAX_HISTORY_ENTRY && self.history.last() != Some(&text) {
            self.history.push(text.clone());
            if self.history.len() > MAX_HISTORY {
                self.history.remove(0);
            }
        }
        self.recall = None;
        self.set_text("");
        ComposerAction::Submit(text)
    }

    fn older(&mut self) {
        let at = match &self.recall {
            None if self.history.is_empty() => return,
            None => {
                let draft = self.text();
                self.recall = Some((self.history.len() - 1, draft));
                self.history.len() - 1
            }
            Some((0, _)) => return,
            Some((i, _)) => i - 1,
        };
        if let Some((i, _)) = &mut self.recall {
            *i = at;
        }
        let text = self.history[at].clone();
        self.set_text(&text);
    }

    fn newer(&mut self) {
        let Some((i, draft)) = self.recall.take() else {
            return;
        };
        if i + 1 < self.history.len() {
            let text = self.history[i + 1].clone();
            self.recall = Some((i + 1, draft));
            self.set_text(&text);
        } else {
            self.set_text(&draft);
        }
    }

    fn search_key(&mut self, k: KeyEvent) -> ComposerAction {
        let ctrl = k.modifiers.contains(KeyModifiers::CONTROL);
        // Esc and Ctrl-C leave the search and restore the draft; while a step runs they also
        // cancel it (one press).
        if k.code == KeyCode::Esc || (ctrl && k.code == KeyCode::Char('c')) {
            let draft = self.search.take().map(|s| s.draft).unwrap_or_default();
            self.set_text(&draft);
            return if self.running.is_some() {
                ComposerAction::Cancel
            } else {
                ComposerAction::None
            };
        }
        let Some(s) = &mut self.search else {
            return ComposerAction::None;
        };
        let before = s.at.unwrap_or(self.history.len());
        match k.code {
            KeyCode::Char('t') if ctrl => return ComposerAction::ToggleTrace,
            KeyCode::Char('d') if ctrl => {
                return if s.draft.is_empty() && s.query.is_empty() {
                    ComposerAction::Quit
                } else {
                    ComposerAction::None
                };
            }
            KeyCode::Enter => {
                self.search = None;
                return ComposerAction::None;
            }
            KeyCode::Char('r') if ctrl => {
                s.at = find(&self.history, &s.query, before);
            }
            KeyCode::Backspace => {
                s.query.pop();
                s.at = find(&self.history, &s.query, self.history.len());
            }
            KeyCode::Char(c) if !ctrl => {
                s.query.push(c);
                // The current match stays if it still matches.
                s.at = find(
                    &self.history,
                    &s.query,
                    s.at.map_or(self.history.len(), |i| i + 1),
                );
            }
            _ => return ComposerAction::None,
        }
        if let Some(i) = s.at {
            let text = self.history[i].clone();
            self.area = self.fresh_area(&text);
        }
        ComposerAction::None
    }

    /// The text of the current line before the cursor, and the cursor as a byte offset.
    fn line_and_pos(&self) -> (String, usize) {
        let (row, col) = (self.area.cursor().0, self.area.cursor().1);
        let line = self.area.lines()[row].clone();
        let pos = line.char_indices().nth(col).map_or(line.len(), |(b, _)| b);
        (line, pos)
    }

    fn tab(&mut self) {
        if let Some(p) = &mut self.popup {
            p.next();
            return;
        }
        let (line, pos) = self.line_and_pos();
        let mut cands = self.completer.complete(&line, pos);
        match cands.len() {
            0 => {}
            1 => self.apply(&cands.remove(0)),
            _ => {
                // Insert what all candidates share, then offer the choice.
                let start = cands[0].start;
                let typed = pos - start;
                let common = common_prefix(&cands);
                if common.len() > typed {
                    let first = Candidate {
                        value: common,
                        space: false,
                        ..cands[0].clone()
                    };
                    self.apply(&first);
                }
                self.popup = Some(Popup::new(cands));
            }
        }
    }

    /// Replaces the word before the cursor by the candidate.
    fn apply(&mut self, c: &Candidate) {
        let (line, pos) = self.line_and_pos();
        let typed = line.get(c.start..pos).map_or(0, |s| s.chars().count());
        for _ in 0..typed {
            self.area.move_cursor(CursorMove::Back);
        }
        self.area.delete_str(typed);
        self.area.insert_str(&c.value);
        if c.space {
            self.area.insert_char(' ');
        }
        self.popup = None;
    }

    /// Draws into the frame and places the cursor.
    pub fn draw(&self, f: &mut Frame, area: Rect, ctx: &Context) {
        let cursor = self.render(area, f.buffer_mut(), ctx);
        if let Some(p) = cursor {
            f.set_cursor_position(p);
        }
    }

    /// Renders into `buf`; returns the cursor position (none while searching or if clipped).
    fn render(&self, area: Rect, buf: &mut Buffer, ctx: &Context) -> Option<Position> {
        self.body_width.set(text_width(area.width));
        if area.width == 0 || area.height == 0 {
            return None;
        }
        let footer_h = area.height.saturating_sub(1).min(2);
        let popup_h = self
            .popup
            .as_ref()
            .map_or(0, Popup::height)
            .min(area.height.saturating_sub(1 + footer_h));
        let block = Rect::new(
            area.x,
            area.y + popup_h,
            area.width,
            area.height - popup_h - footer_h,
        );
        // The empty rows above and below the text, when the block has the room.
        let pad = u16::from(block.height >= 3);
        let text = Rect::new(block.x, block.y + pad, block.width, block.height - 2 * pad);
        if let Some(p) = &self.popup {
            p.render(Rect::new(area.x, area.y, area.width, popup_h), buf);
        }
        let body = Rect::new(
            text.x + GUTTER.min(text.width),
            text.y,
            text.width.saturating_sub(GUTTER + MARGIN),
            text.height,
        );
        if let Some(bg) = self.background {
            buf.set_style(block, Style::default().bg(tint(bg)));
        }
        let dim = Style::default().add_modifier(Modifier::DIM);
        let bold = Style::default().add_modifier(Modifier::BOLD);
        let prompt = if self.running.is_some() { dim } else { bold };
        buf.set_stringn(
            text.x + 1,
            text.y,
            "›",
            usize::from(text.width.saturating_sub(1)),
            prompt,
        );
        let mut cursor = None;
        if body.width > 0 {
            Widget::render(&self.area, body, buf);
            if self.area.is_empty() {
                buf.set_stringn(body.x, body.y, PLACEHOLDER, usize::from(body.width), dim);
            }
            let scroll = usize::from(self.area.scroll_offset().0);
            let total = screen_rows(self.area.lines(), body.width);
            if scroll > 0 {
                buf.set_stringn(body.right(), text.y, "↑", 1, dim);
            }
            if scroll + usize::from(body.height) < total {
                buf.set_stringn(body.right(), text.bottom() - 1, "↓", 1, dim);
            }
            let sc = self.area.screen_cursor();
            if self.search.is_none()
                && sc.row >= scroll
                && sc.row - scroll < usize::from(body.height)
            {
                cursor = Some(Position::new(
                    body.x + to_u16(sc.col).min(body.width),
                    body.y + to_u16(sc.row - scroll),
                ));
            }
        }
        let mode = match (&self.search, &self.running) {
            (Some(s), _) => Mode::Search {
                query: &s.query,
                found: s.at.is_some(),
            },
            (None, Some(step)) => Mode::Running(step),
            (None, None) => Mode::Idle,
        };
        if footer_h == 2 {
            footer::render_context(ctx, inset(area, block.bottom()), buf);
        }
        if footer_h >= 1 {
            let y = block.bottom() + footer_h - 1;
            footer::render(&mode, inset(area, y), buf);
        }
        cursor
    }
}

/// The row `y` of `area` with the margin of the footer on the left.
fn inset(area: Rect, y: u16) -> Rect {
    let m = 2.min(area.width / 2);
    Rect::new(area.x + m, y, area.width - m, 1)
}

/// The newest history index below `before` whose line contains `query`.
fn find(history: &[String], query: &str, before: usize) -> Option<usize> {
    history[..before.min(history.len())]
        .iter()
        .rposition(|l| l.contains(query))
}

fn common_prefix(cands: &[Candidate]) -> String {
    let mut p: &str = &cands[0].value;
    for c in &cands[1..] {
        let n = p
            .chars()
            .zip(c.value.chars())
            .take_while(|(a, b)| a == b)
            .map(|(a, _)| a.len_utf8())
            .sum();
        p = &p[..n];
    }
    p.to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;
    use ratatui::text::Span;

    struct Fixed;
    impl Completer for Fixed {
        fn complete(&self, line: &str, pos: usize) -> Vec<Candidate> {
            let start = line[..pos].rfind(' ').map_or(0, |i| i + 1);
            let prefix = &line[start..pos];
            [
                ("db.stats", "print database statistics"),
                ("db.dump", "write the database as text"),
                ("synth.map", "map to library cells"),
            ]
            .iter()
            .filter(|(v, _)| v.starts_with(prefix))
            .map(|(v, d)| Candidate {
                value: (*v).into(),
                description: (*d).into(),
                start,
                space: true,
            })
            .collect()
        }
    }

    fn composer() -> Composer {
        Composer::new(Box::new(Fixed), None)
    }

    fn key(code: KeyCode) -> KeyEvent {
        KeyEvent::new(code, KeyModifiers::NONE)
    }

    fn ctrl(c: char) -> KeyEvent {
        KeyEvent::new(KeyCode::Char(c), KeyModifiers::CONTROL)
    }

    fn type_str(c: &mut Composer, s: &str) {
        for ch in s.chars() {
            c.handle_key(key(KeyCode::Char(ch)));
        }
    }

    fn shown(c: &Composer, w: u16) -> String {
        shown_with(c, w, &Context::default())
    }

    /// A context row as the session draws it: run directory, step, time, counts.
    fn context() -> Context {
        let accent = Style::default().fg(Color::Cyan);
        Context {
            left: vec![Span::styled(
                ".sc/runs/003 \u{b7} 2/4 synth.map \u{b7} 0:42",
                accent,
            )],
            right: vec![Span::raw("\u{26a0} 1 \u{b7} \u{2717} 0")],
        }
    }

    fn shown_with(c: &Composer, w: u16, ctx: &Context) -> String {
        let h = c.height(w);
        let area = Rect::new(0, 0, w, h);
        let mut buf = Buffer::empty(area);
        c.render(area, &mut buf, ctx);
        (0..h)
            .map(|y| {
                let row: String = (0..w).map(|x| buf[(x, y)].symbol().to_owned()).collect();
                row.trim_end().to_owned()
            })
            .collect::<Vec<_>>()
            .join("\n")
    }

    fn snap(got: &str, want: &str) {
        assert_eq!(got, want.trim_end_matches('\n'), "rendered:\n{got}");
    }

    #[test]
    fn tab_offers_command_ids_with_summaries() {
        let mut c = composer();
        type_str(&mut c, "db.");
        c.handle_key(key(KeyCode::Tab));
        assert_eq!(
            c.popup_items(),
            vec![
                ("db.stats", "print database statistics"),
                ("db.dump", "write the database as text")
            ]
        );
        // Enter takes the selected candidate, a second Down+Enter another one.
        c.handle_key(key(KeyCode::Down));
        let a = c.handle_key(key(KeyCode::Enter));
        assert_eq!(a, ComposerAction::None);
        assert_eq!(c.text(), "db.dump ");
    }

    #[test]
    fn tab_offers_the_real_catalog_ids() {
        let mut c = Composer::new(Box::new(crate::tui::line::tests::catalog()), None);
        type_str(&mut c, "db.s");
        c.handle_key(key(KeyCode::Tab));
        let text = c.text();
        let items = c.popup_items();
        // One candidate: taken at once, with a space, and no popup.
        assert_eq!((text.as_str(), items), ("db.stats ", vec![]));
        // Several: the popup lists them with the summaries of the registry.
        let mut c = Composer::new(Box::new(crate::tui::line::tests::catalog()), None);
        type_str(&mut c, "db.");
        c.handle_key(key(KeyCode::Tab));
        let items = c.popup_items();
        assert!(items.len() > 1, "{items:?}");
        assert!(
            items
                .iter()
                .all(|(v, d)| v.starts_with("db.") && !d.is_empty()),
            "{items:?}"
        );
        assert!(items.iter().any(|(v, _)| *v == "db.stats"), "{items:?}");
    }

    #[test]
    fn enter_while_running_says_queued() {
        let mut c = composer();
        c.set_running(Some("synth.map"));
        type_str(&mut c, "db.stats");
        assert_eq!(
            c.handle_key(key(KeyCode::Enter)),
            ComposerAction::Submit("db.stats".into())
        );
        assert_eq!(c.text(), "");
        let s = shown(&c, 100);
        assert!(
            s.contains("⏎ queue (runs after synth.map)"),
            "rendered:\n{s}"
        );
        // Esc cancels the step instead of clearing.
        assert_eq!(c.handle_key(key(KeyCode::Esc)), ComposerAction::Cancel);
        assert_eq!(c.handle_key(ctrl('c')), ComposerAction::Cancel);
        c.set_running(None);
        assert!(shown(&c, 100).contains("Ctrl-D quit"));
    }

    #[test]
    fn shift_enter_adds_a_line_and_grows() {
        let mut c = composer();
        let one = c.height(40);
        type_str(&mut c, "a");
        c.handle_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::SHIFT));
        type_str(&mut c, "b");
        assert_eq!(c.text(), "a\nb");
        assert_eq!(c.height(40), one + 1);
        assert_eq!(
            c.handle_key(key(KeyCode::Enter)),
            ComposerAction::Submit("a\nb".into())
        );
    }

    #[test]
    fn ctrl_d_on_empty_quits() {
        let mut c = composer();
        assert_eq!(c.handle_key(ctrl('d')), ComposerAction::Quit);
        type_str(&mut c, "x");
        assert_eq!(c.handle_key(ctrl('d')), ComposerAction::None);
        assert_eq!(c.handle_key(ctrl('t')), ComposerAction::ToggleTrace);
    }

    #[test]
    fn esc_clears_when_idle() {
        let mut c = composer();
        type_str(&mut c, "abc");
        assert_eq!(c.handle_key(key(KeyCode::Esc)), ComposerAction::None);
        assert_eq!(c.text(), "");
    }

    #[test]
    fn ctrl_r_finds_an_older_line() {
        let mut c = composer();
        for l in ["db.stats a", "synth.map x", "db.stats b"] {
            type_str(&mut c, l);
            c.handle_key(key(KeyCode::Enter));
        }
        c.handle_key(ctrl('r'));
        type_str(&mut c, "stats");
        assert_eq!(c.text(), "db.stats b");
        assert!(shown(&c, 100).contains("search: stats"));
        c.handle_key(ctrl('r'));
        assert_eq!(c.text(), "db.stats a");
        c.handle_key(key(KeyCode::Enter));
        assert_eq!(c.text(), "db.stats a");
        // Esc restores what was typed before.
        type_str(&mut c, "!");
        c.handle_key(ctrl('r'));
        type_str(&mut c, "synth");
        assert_eq!(c.text(), "synth.map x");
        c.handle_key(key(KeyCode::Esc));
        assert_eq!(c.text(), "db.stats a!");
    }

    #[test]
    fn up_and_down_walk_the_history() {
        let mut c = composer();
        for l in ["one", "two"] {
            type_str(&mut c, l);
            c.handle_key(key(KeyCode::Enter));
        }
        type_str(&mut c, "dr");
        c.handle_key(key(KeyCode::Up));
        assert_eq!(c.text(), "two");
        c.handle_key(key(KeyCode::Up));
        assert_eq!(c.text(), "one");
        c.handle_key(key(KeyCode::Down));
        c.handle_key(key(KeyCode::Down));
        assert_eq!(c.text(), "dr");
    }

    #[test]
    fn long_text_scrolls_and_marks_overflow() {
        let mut c = composer();
        for i in 0..12 {
            type_str(&mut c, &format!("line{i}"));
            c.handle_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::SHIFT));
        }
        assert_eq!(c.height(40), to_u16(MAX_TEXT_ROWS) + 4);
        let s = shown(&c, 40);
        assert!(s.lines().nth(1).unwrap().ends_with('↑'), "{s}");
    }

    #[test]
    fn the_box_is_tinted_from_the_background() {
        let c = Composer::new(Box::new(Fixed), Some((0, 0, 0)));
        let area = Rect::new(0, 0, 20, c.height(20));
        let mut buf = Buffer::empty(area);
        c.render(area, &mut buf, &Context::default());
        assert_eq!(buf[(5, 0)].bg, Color::Rgb(30, 30, 30));
        // The empty rows around the text are tinted, the hint row is not.
        assert_eq!(buf[(5, 1)].bg, Color::Rgb(30, 30, 30));
        assert_eq!(buf[(5, 2)].bg, Color::Rgb(30, 30, 30));
        assert_eq!(buf[(5, 3)].bg, Color::Reset);
        assert_eq!(tint((255, 255, 255)), Color::Rgb(245, 245, 245));
    }

    #[test]
    fn tiny_areas_do_not_panic() {
        let mut c = composer();
        type_str(&mut c, "db.");
        c.handle_key(key(KeyCode::Tab));
        let idle = composer();
        for (w, h) in [(0, 0), (1, 1), (3, 2), (10, 1), (200, 3)] {
            for comp in [&c, &idle] {
                let area = Rect::new(0, 0, w, h);
                let mut buf = Buffer::empty(area);
                let _ = comp.render(area, &mut buf, &Context::default());
                let drawn = buf.content().iter().any(|cell| cell.symbol() != " ");
                assert_eq!(drawn, w > 1 && h > 0, "{w}x{h}");
            }
        }
        // One row: only the text row, with its gutter.
        let area = Rect::new(0, 0, 10, 1);
        let mut buf = Buffer::empty(area);
        idle.render(area, &mut buf, &Context::default());
        assert_eq!(buf[(1, 0)].symbol(), "›");
    }

    /// Every character of `text` is visible when the box has the height `height()` asks for.
    fn assert_all_visible(text: &str, width: u16) {
        let mut c = composer();
        c.paste(text);
        let h = c.height(width);
        let area = Rect::new(0, 0, width, h);
        let mut buf = Buffer::empty(area);
        let cursor = c
            .render(area, &mut buf, &Context::default())
            .expect("cursor");
        assert!(
            cursor.y < h - 2,
            "cursor row {} of {h} at {width}",
            cursor.y
        );
        let shown: String = (0..h - 1)
            .flat_map(|y| (3..width - 1).map(move |x| (x, y)))
            .map(|p| buf[p].symbol().to_owned())
            .collect();
        let want: String = text.chars().filter(|ch| !ch.is_whitespace()).collect();
        let got: String = shown.chars().filter(|ch| !ch.is_whitespace()).collect();
        assert_eq!(got, want, "{text:?} at {width}: {h} rows");
    }

    #[test]
    fn wide_characters_and_tabs_get_the_rows_the_text_area_draws() {
        // Width 7 leaves 3 columns for the text: a wide character that does not fit moves
        // down, so four of them need four rows, not three.
        let mut c = composer();
        c.paste("犬犬犬犬");
        assert_eq!(c.height(7), 4 + 4);
        let mut c = composer();
        c.paste("😀😀😀😀");
        assert_eq!(c.height(7), 4 + 4);
        for text in [
            "犬犬犬犬犬",
            "a犬b犬c犬",
            "ab\tcd\tef",
            "\t\t\tx",
            "😀a😀b😀c",
        ] {
            for w in 6..15 {
                assert_all_visible(text, w);
            }
        }
    }

    #[test]
    fn overflow_markers_follow_wide_rows() {
        let mut c = composer();
        // 12 wide characters at 3 columns: 12 rows, 8 shown, cursor at the end.
        c.paste(&"犬".repeat(12));
        assert_eq!(c.height(7), to_u16(MAX_TEXT_ROWS) + 4);
        let s = shown(&c, 7);
        assert!(s.lines().nth(1).unwrap().ends_with('↑'), "{s}");
        let c2 = {
            let mut c = composer();
            c.paste(&"犬".repeat(12));
            c.handle_key(ctrl('a'));
            c
        };
        let s = shown(&c2, 7);
        assert!(s.lines().nth(MAX_TEXT_ROWS).unwrap().ends_with('↓'), "{s}");
    }

    #[test]
    fn paste_inserts_without_submitting_and_normalises_line_ends() {
        let mut c = composer();
        type_str(&mut c, ">");
        c.paste("a\r\nb\rc\nd\x07\te");
        assert_eq!(c.text(), ">a\nb\nc\nd\te");
    }

    #[test]
    fn paste_is_capped() {
        let mut c = composer();
        c.paste(&"x\r\n".repeat(100_000));
        assert_eq!(c.area.lines().len(), MAX_PASTE_LINES);
        assert!(!c.text().contains('\r'));
        let mut c = composer();
        c.paste(&"y".repeat(10 * MAX_PASTE_BYTES));
        assert_eq!(c.text().len(), MAX_PASTE_BYTES);
        let mut c = composer();
        // A multi-byte character is never cut in two.
        c.paste(&"犬".repeat(MAX_PASTE_BYTES));
        assert_eq!(c.text().len(), MAX_PASTE_BYTES / 3 * 3);
        // The box stays cheap to size and draw.
        assert!(c.height(80) <= to_u16(MAX_TEXT_ROWS) + 4);
    }

    #[test]
    fn history_is_capped() {
        let mut c = composer();
        for i in 0..MAX_HISTORY + 100 {
            c.paste(&format!("line{i}"));
            c.handle_key(key(KeyCode::Enter));
        }
        assert_eq!(c.history.len(), MAX_HISTORY);
        assert_eq!(c.history[0], "line100");
        // A line longer than the limit is submitted but not remembered.
        c.area = new_area(&"x".repeat(MAX_HISTORY_ENTRY + 1));
        let a = c.handle_key(key(KeyCode::Enter));
        assert!(matches!(a, ComposerAction::Submit(t) if t.len() == MAX_HISTORY_ENTRY + 1));
        assert_eq!(c.history.len(), MAX_HISTORY);
        assert_eq!(
            c.history.last().unwrap(),
            &format!("line{}", MAX_HISTORY + 99)
        );
        c.area = new_area(&"x".repeat(MAX_HISTORY_ENTRY));
        c.handle_key(key(KeyCode::Enter));
        assert_eq!(c.history.last().unwrap().len(), MAX_HISTORY_ENTRY);
    }

    #[test]
    fn cancel_and_quit_keys_work_in_search_and_with_a_popup() {
        // Search while a step runs: one Ctrl-C or Esc cancels and leaves the search.
        for stop in [ctrl('c'), key(KeyCode::Esc)] {
            let mut c = composer();
            type_str(&mut c, "old");
            c.handle_key(key(KeyCode::Enter));
            c.set_running(Some("s"));
            type_str(&mut c, "draft");
            c.handle_key(ctrl('r'));
            type_str(&mut c, "ol");
            assert_eq!(c.handle_key(stop), ComposerAction::Cancel);
            assert_eq!(c.text(), "draft");
            assert!(!shown(&c, 100).contains("search:"));
        }
        // Idle: they only leave the search.
        let mut c = composer();
        c.handle_key(ctrl('r'));
        assert_eq!(c.handle_key(ctrl('c')), ComposerAction::None);
        assert!(!shown(&c, 100).contains("search:"));
        // Ctrl-T and Ctrl-D (empty box) in search.
        c.handle_key(ctrl('r'));
        assert_eq!(c.handle_key(ctrl('t')), ComposerAction::ToggleTrace);
        assert_eq!(c.handle_key(ctrl('d')), ComposerAction::Quit);
        // With a popup open while a step runs.
        for stop in [ctrl('c'), key(KeyCode::Esc)] {
            let mut c = composer();
            c.set_running(Some("s"));
            type_str(&mut c, "db.");
            c.handle_key(key(KeyCode::Tab));
            assert_ne!(c.popup_items().len(), 0);
            assert_eq!(c.handle_key(stop), ComposerAction::Cancel);
            assert_eq!(c.popup_items().len(), 0);
        }
        let mut c = composer();
        c.handle_key(key(KeyCode::Tab));
        assert_ne!(c.popup_items().len(), 0);
        assert_eq!(c.handle_key(ctrl('t')), ComposerAction::ToggleTrace);
        assert_eq!(c.handle_key(ctrl('d')), ComposerAction::Quit);
        // Idle Esc closes only the popup and keeps the text.
        let mut c = composer();
        type_str(&mut c, "db.");
        c.handle_key(key(KeyCode::Tab));
        c.handle_key(key(KeyCode::Esc));
        assert_eq!(c.popup_items().len(), 0);
        assert_eq!(c.text(), "db.");
    }

    #[test]
    fn up_and_down_move_by_display_row_before_the_history() {
        let mut c = composer();
        type_str(&mut c, "old");
        c.handle_key(key(KeyCode::Enter));
        // 20 characters at 9 text columns: 3 display rows, cursor on the last.
        let long = "a".repeat(20);
        type_str(&mut c, &long);
        let _ = shown(&c, 12);
        c.handle_key(key(KeyCode::Up));
        c.handle_key(key(KeyCode::Up));
        assert_eq!(c.text(), long, "still in the wrapped line");
        c.handle_key(key(KeyCode::Up));
        assert_eq!(c.text(), "old", "first row: the history");
        // Down: back to the draft only from the last display row.
        c.handle_key(key(KeyCode::Down));
        assert_eq!(c.text(), long);
        c.handle_key(key(KeyCode::Up));
        c.handle_key(key(KeyCode::Down));
        c.handle_key(key(KeyCode::Down));
        assert_eq!(c.text(), long);
    }

    #[test]
    fn composer_idle() {
        snap(
            &shown_with(&composer(), 72, &context()),
            include_str!("snapshots/composer_idle.txt"),
        );
    }

    #[test]
    fn composer_running_multiline() {
        let mut c = composer();
        c.set_running(Some("synth.map"));
        type_str(&mut c, "synth.map --effort high");
        c.handle_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::SHIFT));
        type_str(&mut c, "db.stats");
        snap(
            &shown_with(&c, 80, &context()),
            include_str!("snapshots/composer_running_multiline.txt"),
        );
    }

    #[test]
    fn popup_completion() {
        let mut c = composer();
        type_str(&mut c, "d");
        c.handle_key(key(KeyCode::Tab));
        snap(
            &shown(&c, 72),
            include_str!("snapshots/popup_completion.txt"),
        );
    }
}
