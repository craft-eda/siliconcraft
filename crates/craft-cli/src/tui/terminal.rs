// Copyright 2025 OpenAI
//
// Licensed under the Apache License, Version 2.0 (the "License");
// you may not use this file except in compliance with the License.
// You may obtain a copy of the License at
//
//     http://www.apache.org/licenses/LICENSE-2.0
//
// Unless required by applicable law or agreed to in writing, software
// distributed under the License is distributed on an "AS IS" BASIS,
// WITHOUT WARRANTIES OR CONDITIONS OF ANY KIND, either express or implied.
// See the License for the specific language governing permissions and
// limitations under the License.
//
// Modified for SiliconCraft.
//
// This is derived from `ratatui::Terminal`, which is licensed under the following terms:
//
// The MIT License (MIT)
// Copyright (c) 2016-2022 Florian Dehau
// Copyright (c) 2023-2025 The Ratatui Developers
//
// Permission is hereby granted, free of charge, to any person obtaining a copy
// of this software and associated documentation files (the "Software"), to deal
// in the Software without restriction, including without limitation the rights
// to use, copy, modify, merge, publish, distribute, sublicense, and/or sell
// copies of the Software, and to permit persons to whom the Software is
// furnished to do so, subject to the following conditions:
//
// The above copyright notice and this permission notice shall be included in all
// copies or substantial portions of the Software.
//
// THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
// IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,
// FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE
// AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER
// LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM,
// OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE
// SOFTWARE.

//! An inline terminal: a viewport pinned at the bottom of the screen that is redrawn in
//! place, with finished lines written into the scrollback above it (see
//! [`super::insert_history`]). Adapted from Codex `custom_terminal.rs`; the Zellij,
//! hyperlink, image, Windows and alternate-screen paths are dropped.

use std::io::{self, Write};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use crossterm::cursor::{Hide, MoveTo, Show};
use crossterm::queue;
use crossterm::style::{
    Attribute, Colors, Print, SetAttribute, SetBackgroundColor, SetColors, SetForegroundColor,
};
use crossterm::terminal::{Clear, ClearType};
use ratatui::backend::IntoCrossterm;
use ratatui::buffer::{Buffer, Cell, CellDiffOption};
use ratatui::layout::{Position, Rect, Size};
use ratatui::style::{Color, Modifier};
use ratatui::text::{Line, Span};
use ratatui::widgets::Widget;

use super::insert_history::{self, ResetScrollRegion, SetScrollRegion};

/// What a draw closure draws into: the buffer of the viewport.
pub struct Frame<'a> {
    area: Rect,
    buffer: &'a mut Buffer,
    cursor: Option<Position>,
}

#[cfg(test)]
impl<'a> Frame<'a> {
    /// A frame over `buffer`, for the drawing tests.
    pub(super) fn new(area: Rect, buffer: &'a mut Buffer) -> Self {
        Self {
            area,
            buffer,
            cursor: None,
        }
    }
}

impl Frame<'_> {
    /// The area of the viewport. Rendering must stay inside it.
    #[must_use]
    pub const fn area(&self) -> Rect {
        self.area
    }

    /// Renders `widget` into `area` of the buffer.
    pub fn render_widget<W: Widget>(&mut self, widget: W, area: Rect) {
        widget.render(area, self.buffer);
    }

    /// The buffer of this frame.
    pub fn buffer_mut(&mut self) -> &mut Buffer {
        self.buffer
    }

    /// Shows the cursor at `position` after the frame. Without this call the cursor is hidden.
    pub fn set_cursor_position<P: Into<Position>>(&mut self, position: P) {
        self.cursor = Some(position.into());
    }
}

/// A viewport of the wanted height pinned to the bottom of the screen.
#[allow(
    clippy::struct_excessive_bools,
    reason = "independent terminal state flags"
)]
pub struct InlineTerminal<W: Write> {
    pub(super) writer: W,
    pub(super) screen: Size,
    pub(super) viewport: Rect,
    /// Wanted height of the viewport; the drawn height is clamped to the screen.
    pub(super) wanted_height: u16,
    buffers: [Buffer; 2],
    current: usize,
    hidden_cursor: bool,
    /// Where the cursor was left, so history insertion can put it back.
    pub(super) cursor_pos: Position,
    /// The next draw clears and repaints the whole viewport.
    pub(super) dirty: bool,
    restored: bool,
    /// The viewport always reaches the bottom row of the screen: see [`anchor_bottom`].
    ///
    /// [`anchor_bottom`]: Self::anchor_bottom
    pub(super) anchored: bool,
    /// The first draw of an anchored terminal moved the screen up to the bottom.
    pushed: bool,
    /// Set by the guard after a panic: the screen holds the panic message, so `restore` must
    /// not move the cursor or clear.
    keep_screen: Option<Arc<AtomicBool>>,
}

impl<W: Write> InlineTerminal<W> {
    /// A terminal over `w` of `size`, whose viewport starts at the row `cursor_row` (the row
    /// of the cursor when the program started) and is empty until a height is set.
    pub fn new(w: W, size: Size, cursor_row: u16) -> Self {
        let row = cursor_row.min(size.height.saturating_sub(1));
        Self {
            writer: w,
            screen: size,
            viewport: Rect::new(0, row, size.width, 0),
            wanted_height: 0,
            buffers: [Buffer::empty(Rect::ZERO), Buffer::empty(Rect::ZERO)],
            current: 0,
            hidden_cursor: false,
            cursor_pos: Position { x: 0, y: row },
            dirty: false,
            restored: false,
            anchored: false,
            pushed: false,
            keep_screen: None,
        }
    }

    /// Pins the viewport to the bottom rows of the screen. The viewport then reaches the
    /// bottom row: what the frame draws is placed from the bottom (so a row that is last
    /// stays on the same screen row whatever happens above it), and the rows of the viewport
    /// above that content are blank room. The first draw scrolls the screen up so the viewport
    /// ends at the bottom (what was above goes into the scrollback), history written later
    /// fills the room before it scrolls anything, a taller viewport takes the room before it
    /// scrolls the history, and a resize puts the viewport on the new bottom row.
    #[must_use]
    pub fn anchor_bottom(mut self) -> Self {
        self.anchored = true;
        self
    }

    /// Makes [`restore`](Self::restore) leave the screen as it is once `flag` is set (the
    /// panic hook of the guard sets it after it reset the terminal).
    pub fn keep_screen_when(&mut self, flag: Arc<AtomicBool>) {
        self.keep_screen = Some(flag);
    }

    /// The writer, for tests and for the caller that owns the terminal handle.
    #[cfg(test)]
    pub const fn writer(&self) -> &W {
        &self.writer
    }

    /// The writer, mutable.
    pub fn writer_mut(&mut self) -> &mut W {
        &mut self.writer
    }

    /// The area the viewport occupies now.
    pub const fn viewport(&self) -> Rect {
        self.viewport
    }

    /// The rows of the screen.
    #[must_use]
    pub const fn screen_rows(&self) -> u16 {
        self.screen.height
    }

    /// Sets the wanted height; the next [`draw`](Self::draw) applies it.
    pub fn set_viewport_height(&mut self, h: u16) {
        self.wanted_height = h;
    }

    /// Writes `lines` into the scrollback above the viewport.
    ///
    /// # Errors
    /// Returns the error of the writer.
    pub fn insert_history(&mut self, lines: &[Line<'_>]) -> io::Result<()> {
        insert_history::insert(self, lines)
    }

    /// Takes a new screen size. The next draw repaints the viewport. Several resizes in a row
    /// need only the last one: the caller applies it once, with the cursor row of that size.
    pub fn resize(&mut self, size: Size) {
        self.resize_to(size, None);
    }

    /// [`resize`](Self::resize) when the terminal told where the cursor is now (`cursor_row`).
    /// A terminal moves the rows when its height changes (it pulls rows back from the
    /// scrollback or pushes them into it); the cursor moved with them, so the viewport moves by
    /// the same amount. Without the row, an anchored viewport keeps its distance from the
    /// bottom of a shorter screen.
    pub fn resize_to(&mut self, size: Size, cursor_row: Option<u16>) {
        if self.anchored {
            if let Some(row) = cursor_row {
                let moved = i32::from(row) - i32::from(self.cursor_pos.y);
                let y = (i32::from(self.viewport.y) + moved)
                    .clamp(0, i32::from(size.height.saturating_sub(1)));
                self.viewport.y = u16::try_from(y).unwrap_or(0);
                self.cursor_pos.y = row;
            } else if size.height < self.screen.height {
                let have = self.screen.height.saturating_sub(self.viewport.y);
                self.viewport.y = size
                    .height
                    .saturating_sub(have.min(size.height.saturating_sub(1)));
            }
        }
        self.screen = size;
        self.viewport.width = size.width;
        self.viewport.y = self.viewport.y.min(size.height.saturating_sub(1));
        // The viewport never reaches past the screen (an anchored one ends on its bottom row),
        // so room and history are computed from rows that exist.
        self.viewport.height = if self.anchored {
            size.height - self.viewport.y
        } else {
            self.viewport.height.min(size.height - self.viewport.y)
        };
        let area = self.viewport;
        self.set_viewport_area(area);
        self.dirty = true;
    }

    /// Draws one frame: fits the viewport to the wanted height, runs `f`, and writes the
    /// difference to the previous frame.
    ///
    /// # Errors
    /// Returns the error of the writer.
    pub fn draw(&mut self, f: impl FnOnce(&mut Frame)) -> io::Result<()> {
        self.fit_viewport()?;
        let area = self.viewport;
        let mut frame = Frame {
            area,
            buffer: &mut self.buffers[self.current],
            cursor: None,
        };
        f(&mut frame);
        let cursor = frame.cursor;

        let updates = diff_buffers(&self.buffers[1 - self.current], &self.buffers[self.current]);
        if !updates.is_empty() && !self.hidden_cursor {
            queue!(self.writer, Hide)?;
            self.hidden_cursor = true;
        }
        let last_put = updates.iter().rev().find_map(|u| match *u {
            DrawCommand::Put { x, y, .. } => Some(Position { x, y }),
            DrawCommand::ClearToEnd { .. } => None,
        });
        if let Some(p) = last_put {
            self.cursor_pos = p;
        }
        write_updates(&mut self.writer, updates)?;
        match cursor {
            None if !self.hidden_cursor => {
                queue!(self.writer, Hide)?;
                self.hidden_cursor = true;
            }
            None => {}
            Some(p) => {
                queue!(self.writer, MoveTo(p.x, p.y), Show)?;
                self.cursor_pos = p;
                self.hidden_cursor = false;
            }
        }
        self.buffers[1 - self.current].reset();
        self.current = 1 - self.current;
        self.writer.flush()
    }

    /// Gives the terminal back: resets the scroll region, clears the viewport and leaves the
    /// cursor at its top, shows the cursor and leaves raw mode. Safe to call twice.
    ///
    /// # Errors
    /// Returns the error of the writer.
    pub fn restore(&mut self) -> io::Result<()> {
        if self.restored {
            return Ok(());
        }
        // Best effort: every step runs, the first error is returned, and a failed restore
        // can be tried again.
        let mut first: io::Result<()> = Ok(());
        let mut note = |r: io::Result<()>| {
            if first.is_ok() {
                first = r;
            }
        };
        note(queue!(self.writer, ResetScrollRegion));
        let keep = self
            .keep_screen
            .as_ref()
            .is_some_and(|f| f.load(Ordering::SeqCst));
        if !self.viewport.is_empty() && !keep {
            note(queue!(
                self.writer,
                MoveTo(0, self.viewport.y),
                Clear(ClearType::FromCursorDown)
            ));
        }
        note(queue!(self.writer, SetAttribute(Attribute::Reset), Show));
        note(self.writer.flush());
        // Not in raw mode (a test, a pipe): there is nothing to leave.
        note(crossterm::terminal::disable_raw_mode());
        if first.is_ok() {
            self.hidden_cursor = false;
            self.restored = true;
        }
        first
    }

    /// Fits the viewport to the wanted height and the screen. If it grows past the bottom,
    /// the rows above it scroll up into the scrollback to make room.
    fn fit_viewport(&mut self) -> io::Result<()> {
        if self.anchored {
            return self.fit_anchored();
        }
        let h = self.screen.height;
        // One row stays for history, or a region above the viewport cannot exist.
        let cap = if h > 1 { h - 1 } else { h };
        let mut area = Rect::new(
            0,
            self.viewport.y,
            self.screen.width,
            self.wanted_height.min(cap),
        );
        if area.bottom() > h {
            let over = area.bottom() - h;
            let old_top = self.viewport.y;
            if old_top >= 2 {
                queue!(
                    self.writer,
                    SetScrollRegion(1..old_top),
                    MoveTo(0, old_top - 1)
                )?;
                for _ in 0..over {
                    queue!(self.writer, Print("\n"))?;
                }
                queue!(self.writer, ResetScrollRegion)?;
            } else if old_top == 1 {
                // A region of one row is ignored by terminals: scroll the whole screen.
                queue!(self.writer, MoveTo(0, h - 1))?;
                for _ in 0..over {
                    queue!(self.writer, Print("\n"))?;
                }
            }
            area.y = h - area.height;
        }
        if self.dirty || area != self.viewport {
            queue!(
                self.writer,
                MoveTo(0, area.y),
                Clear(ClearType::FromCursorDown)
            )?;
            self.set_viewport_area(area);
            self.invalidate_viewport();
            self.dirty = false;
        }
        Ok(())
    }

    /// [`fit_viewport`](Self::fit_viewport) of an anchored terminal: the viewport is the rows
    /// from its top to the bottom of the screen, and its top moves up only when the wanted
    /// height needs more rows than it has.
    fn fit_anchored(&mut self) -> io::Result<()> {
        let h = self.screen.height;
        let cap = if h > 1 { h - 1 } else { h };
        let wanted = self.wanted_height.min(cap);
        let mut top = self.viewport.y.min(h.saturating_sub(1));
        if !self.pushed {
            // Start: what is above the viewport becomes scrollback, so the viewport ends at
            // the bottom row. A screen with less above than the room moves up completely.
            self.pushed = true;
            let room = (h - top).saturating_sub(wanted);
            let k = room.min(top);
            if k > 0 {
                queue!(self.writer, MoveTo(0, h - 1))?;
                for _ in 0..k {
                    queue!(self.writer, Print("\n"))?;
                }
                top -= k;
            }
        }
        let have = h - top;
        if have < wanted {
            // The viewport grows past its room: the rows above it scroll up.
            let over = wanted - have;
            if top >= 2 {
                queue!(self.writer, SetScrollRegion(1..top), MoveTo(0, top - 1))?;
                for _ in 0..over {
                    queue!(self.writer, Print("\n"))?;
                }
                queue!(self.writer, ResetScrollRegion)?;
            } else if top == 1 {
                queue!(self.writer, MoveTo(0, h - 1))?;
                for _ in 0..over {
                    queue!(self.writer, Print("\n"))?;
                }
            }
            top = h - wanted;
        }
        let area = Rect::new(0, top, self.screen.width, h - top);
        if self.dirty || area != self.viewport {
            queue!(
                self.writer,
                MoveTo(0, area.y),
                Clear(ClearType::FromCursorDown)
            )?;
            self.set_viewport_area(area);
            self.invalidate_viewport();
            self.dirty = false;
        }
        Ok(())
    }

    pub(super) fn set_viewport_area(&mut self, area: Rect) {
        self.buffers[self.current].resize(area);
        self.buffers[1 - self.current].resize(area);
        self.viewport = area;
    }

    /// Makes the next draw repaint every cell, also the blank ones.
    fn invalidate_viewport(&mut self) {
        let previous = &mut self.buffers[1 - self.current];
        previous.reset();
        for cell in &mut previous.content {
            cell.set_diff_option(CellDiffOption::AlwaysUpdate);
        }
    }
}

impl<W: Write> Drop for InlineTerminal<W> {
    fn drop(&mut self) {
        let _ = self.restore();
    }
}

#[derive(Debug)]
enum DrawCommand {
    Put { x: u16, y: u16, cell: Cell },
    ClearToEnd { x: u16, y: u16, bg: Color },
}

fn cell_width(cell: &Cell) -> usize {
    Span::raw(cell.symbol()).width()
}

/// The cells that differ, with a clear-to-end-of-line for the blank tail of a row.
fn diff_buffers(a: &Buffer, b: &Buffer) -> Vec<DrawCommand> {
    let next = &b.content;
    let mut updates = vec![];
    let mut last_nonblank_columns = vec![0; usize::from(a.area.height)];
    for y in 0..a.area.height {
        let row_start = usize::from(y) * usize::from(a.area.width);
        let row_end = row_start + usize::from(a.area.width);
        let previous_row = &a.content[row_start..row_end];
        let row = &next[row_start..row_end];
        let bg = row.last().map_or(Color::Reset, |cell| cell.bg);

        // The rightmost column that still matters: a non-space glyph, a cell whose bg differs
        // from the row's trailing bg, a modifier, or a cell marked for update. The rest of the
        // row is cleared with one command.
        let mut last_nonblank_column = 0usize;
        let mut column = 0usize;
        while column < row.len() {
            let cell = &row[column];
            let width = cell_width(cell);
            if cell.symbol() != " "
                || cell.bg != bg
                || cell.modifier != Modifier::empty()
                || cell.diff_option == CellDiffOption::AlwaysUpdate
            {
                last_nonblank_column = column + width.saturating_sub(1);
            }
            column += width.max(1);
        }

        let clear_start = last_nonblank_column + 1;
        if clear_start < row.len() {
            let tail_changed = previous_row[clear_start..] != row[clear_start..];
            // A wide glyph before the boundary can overlap the tail.
            let wide_char_overlaps_tail = previous_row[..clear_start]
                .iter()
                .enumerate()
                .rev()
                .find(|(_, cell)| cell.symbol() != " " || cell_width(cell) > 1)
                .is_some_and(|(column, cell)| column + cell_width(cell) > clear_start);
            if tail_changed || wide_char_overlaps_tail {
                let (x, y) = a.pos_of(row_start + clear_start);
                updates.push(DrawCommand::ClearToEnd { x, y, bg });
            }
        }
        last_nonblank_columns[usize::from(y)] = last_nonblank_column;
    }

    let mut cell_updates = a.diff_iter(b).collect::<Vec<_>>();
    cell_updates.sort_unstable_by_key(|(x, y, _)| (*y, *x));
    cell_updates.dedup_by_key(|(x, y, _)| (*y, *x));
    for (x, y, cell) in cell_updates {
        let row = usize::from(y - a.area.y);
        if usize::from(x) <= last_nonblank_columns[row] {
            updates.push(DrawCommand::Put {
                x,
                y,
                cell: cell.clone(),
            });
        }
    }
    updates
}

fn write_updates(writer: &mut impl Write, commands: Vec<DrawCommand>) -> io::Result<()> {
    if commands.is_empty() {
        return Ok(());
    }
    let mut fg = Color::Reset;
    let mut bg = Color::Reset;
    let mut modifier = Modifier::empty();
    let mut last_pos: Option<Position> = None;
    for command in commands {
        let (x, y) = match &command {
            DrawCommand::Put { x, y, .. } | DrawCommand::ClearToEnd { x, y, .. } => (*x, *y),
        };
        // Move the cursor unless the previous cell was right before this one.
        if !matches!(last_pos, Some(p) if x == p.x + 1 && y == p.y) {
            queue!(writer, MoveTo(x, y))?;
        }
        last_pos = Some(Position { x, y });
        match &command {
            DrawCommand::Put { cell, .. } => {
                if cell.modifier != modifier {
                    ModifierDiff {
                        from: modifier,
                        to: cell.modifier,
                    }
                    .queue(writer)?;
                    modifier = cell.modifier;
                }
                if cell.fg != fg || cell.bg != bg {
                    queue!(
                        writer,
                        SetColors(Colors::new(
                            cell.fg.into_crossterm(),
                            cell.bg.into_crossterm()
                        ))
                    )?;
                    fg = cell.fg;
                    bg = cell.bg;
                }
                queue!(writer, Print(cell.symbol()))?;
            }
            DrawCommand::ClearToEnd { bg: clear_bg, .. } => {
                queue!(writer, SetAttribute(Attribute::Reset))?;
                modifier = Modifier::empty();
                queue!(writer, SetBackgroundColor((*clear_bg).into_crossterm()))?;
                bg = *clear_bg;
                queue!(writer, Clear(ClearType::UntilNewLine))?;
            }
        }
    }
    queue!(
        writer,
        SetForegroundColor(crossterm::style::Color::Reset),
        SetBackgroundColor(crossterm::style::Color::Reset),
        SetAttribute(Attribute::Reset),
    )
}

/// The difference between two modifier sets, as the attribute changes that turn one into
/// the other.
pub(super) struct ModifierDiff {
    pub from: Modifier,
    pub to: Modifier,
}

impl ModifierDiff {
    pub(super) fn queue<W: Write>(self, w: &mut W) -> io::Result<()> {
        use Attribute as A;
        let removed = self.from - self.to;
        if removed.contains(Modifier::REVERSED) {
            queue!(w, SetAttribute(A::NoReverse))?;
        }
        if removed.contains(Modifier::BOLD) {
            queue!(w, SetAttribute(A::NormalIntensity))?;
            if self.to.contains(Modifier::DIM) {
                queue!(w, SetAttribute(A::Dim))?;
            }
        }
        if removed.contains(Modifier::ITALIC) {
            queue!(w, SetAttribute(A::NoItalic))?;
        }
        if removed.contains(Modifier::UNDERLINED) {
            queue!(w, SetAttribute(A::NoUnderline))?;
        }
        if removed.contains(Modifier::DIM) {
            queue!(w, SetAttribute(A::NormalIntensity))?;
        }
        if removed.contains(Modifier::CROSSED_OUT) {
            queue!(w, SetAttribute(A::NotCrossedOut))?;
        }
        if removed.contains(Modifier::SLOW_BLINK) || removed.contains(Modifier::RAPID_BLINK) {
            queue!(w, SetAttribute(A::NoBlink))?;
        }

        let added = self.to - self.from;
        if added.contains(Modifier::REVERSED) {
            queue!(w, SetAttribute(A::Reverse))?;
        }
        if added.contains(Modifier::BOLD) {
            queue!(w, SetAttribute(A::Bold))?;
        }
        if added.contains(Modifier::ITALIC) {
            queue!(w, SetAttribute(A::Italic))?;
        }
        if added.contains(Modifier::UNDERLINED) {
            queue!(w, SetAttribute(A::Underlined))?;
        }
        if added.contains(Modifier::DIM) {
            queue!(w, SetAttribute(A::Dim))?;
        }
        if added.contains(Modifier::CROSSED_OUT) {
            queue!(w, SetAttribute(A::CrossedOut))?;
        }
        if added.contains(Modifier::SLOW_BLINK) {
            queue!(w, SetAttribute(A::SlowBlink))?;
        }
        if added.contains(Modifier::RAPID_BLINK) {
            queue!(w, SetAttribute(A::RapidBlink))?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::super::test_screen::Screen;
    use super::*;
    use ratatui::widgets::Paragraph;

    const SIZE: Size = Size {
        width: 20,
        height: 10,
    };

    fn rows(screen: &Screen) -> Vec<String> {
        screen.rows()
    }

    fn draw_lines(t: &mut InlineTerminal<Vec<u8>>, lines: &[&str]) {
        let lines: Vec<Line<'static>> =
            lines.iter().map(|l| Line::from((*l).to_string())).collect();
        t.draw(|f| {
            let area = f.area();
            f.render_widget(Paragraph::new(lines), area);
        })
        .unwrap();
    }

    fn contains(hay: &[u8], needle: &str) -> bool {
        find(hay, needle).is_some()
    }

    fn find(hay: &[u8], needle: &str) -> Option<usize> {
        hay.windows(needle.len())
            .position(|w| w == needle.as_bytes())
    }

    fn rfind(hay: &[u8], needle: &str) -> Option<usize> {
        hay.windows(needle.len())
            .rposition(|w| w == needle.as_bytes())
    }

    #[test]
    fn history_goes_above_the_viewport() {
        let mut t = InlineTerminal::new(Vec::new(), SIZE, 8);
        t.set_viewport_height(2);
        draw_lines(&mut t, &["LIVE", "input"]);
        let mark = t.writer().len();
        t.insert_history(&[Line::from("hello")]).unwrap();
        let chunk = t.writer()[mark..].to_vec();
        // The region is the rows above the viewport (1-based 1 to 8), the text is written
        // inside it, and the region is reset afterwards.
        let set = find(&chunk, "\x1b[1;8r").expect("region set");
        let text = find(&chunk, "hello").expect("history text");
        let reset = rfind(&chunk, "\x1b[r").expect("region reset");
        assert!(set < text && text < reset, "{set} {text} {reset}");
        // The redraw of the viewport follows the history.
        let mark = t.writer().len();
        draw_lines(&mut t, &["LIVE", "input"]);
        assert!(!contains(&t.writer()[mark..], "hello"));

        let mut screen = Screen::new(20, 10);
        screen.put_line(7, "prompt");
        screen.set_cursor(8, 0);
        screen.feed(t.writer());
        let r = rows(&screen);
        assert_eq!(r[6], "prompt");
        assert_eq!(r[7], "hello");
        assert_eq!(r[8], "LIVE");
        assert_eq!(r[9], "input");
    }

    #[test]
    fn viewport_grows_and_shrinks_without_losing_history() {
        let size = Size {
            width: 20,
            height: 8,
        };
        let mut t = InlineTerminal::new(Vec::new(), size, 6);
        t.set_viewport_height(2);
        draw_lines(&mut t, &["A", "B"]);
        t.insert_history(&[Line::from("h1")]).unwrap();
        t.set_viewport_height(5);
        draw_lines(&mut t, &["1", "2", "3", "4", "5"]);
        assert_eq!(t.viewport().y, 3);
        t.insert_history(&[Line::from("h2")]).unwrap();
        draw_lines(&mut t, &["1", "2", "3", "4", "5"]);
        t.set_viewport_height(1);
        draw_lines(&mut t, &["only"]);

        let mut screen = Screen::new(20, 8);
        screen.put_line(5, "prompt");
        screen.set_cursor(6, 0);
        screen.feed(t.writer());
        let all: Vec<String> = screen
            .scrollback()
            .iter()
            .cloned()
            .chain(rows(&screen))
            .filter(|l| !l.is_empty())
            .collect();
        assert_eq!(all, ["prompt", "h1", "h2", "only"], "{:?}", rows(&screen));
        // The shrunk viewport leaves nothing of the larger one below it.
        let r = rows(&screen);
        assert_eq!(r[3], "only");
        assert!(r[4..].iter().all(String::is_empty), "{r:?}");
    }

    #[test]
    fn resize_redraws_the_viewport() {
        let mut t = InlineTerminal::new(Vec::new(), SIZE, 8);
        t.set_viewport_height(2);
        draw_lines(&mut t, &["LIVE", "input"]);
        let mark = t.writer().len();
        draw_lines(&mut t, &["LIVE", "input"]);
        assert!(
            !contains(&t.writer()[mark..], "LIVE"),
            "unchanged: no redraw"
        );

        t.resize(Size {
            width: 30,
            height: 10,
        });
        let mark = t.writer().len();
        draw_lines(&mut t, &["LIVE", "input"]);
        let chunk = &t.writer()[mark..];
        assert!(contains(chunk, "LIVE") && contains(chunk, "input"));
        assert!(contains(chunk, "\x1b[J"), "the viewport is cleared first");
        assert_eq!(t.viewport().width, 30);

        // A much smaller screen: the viewport is clipped to it and nothing panics.
        t.resize(Size {
            width: 20,
            height: 5,
        });
        t.set_viewport_height(9);
        draw_lines(&mut t, &["a", "b", "c", "d", "e", "f", "g", "h", "i"]);
        assert_eq!(t.viewport().height, 4);
        assert!(t.viewport().bottom() <= 5);
    }

    #[test]
    fn restore_resets_the_scroll_region_twice_safely() {
        let mut t = InlineTerminal::new(Vec::new(), SIZE, 8);
        t.set_viewport_height(2);
        draw_lines(&mut t, &["LIVE", "input"]);
        let mark = t.writer().len();
        t.restore().unwrap();
        let first = t.writer()[mark..].to_vec();
        assert!(contains(&first, "\x1b[r"), "region reset");
        assert!(contains(&first, "\x1b[?25h"), "cursor shown");
        let len = t.writer().len();
        t.restore().unwrap();
        assert_eq!(t.writer().len(), len, "the second call writes nothing");
    }

    #[test]
    fn one_row_above_the_viewport_keeps_the_live_area() {
        // 20x5: a viewport of four rows leaves one row for history, where a scroll region
        // would be ignored.
        let size = Size {
            width: 20,
            height: 5,
        };
        let mut t = InlineTerminal::new(Vec::new(), size, 4);
        t.set_viewport_height(4);
        draw_lines(&mut t, &["A", "B", "C", "D"]);
        assert_eq!(t.viewport().y, 1);
        t.insert_history(&[Line::from("hist")]).unwrap();
        draw_lines(&mut t, &["A", "B", "C", "D"]);

        let mut screen = Screen::new(20, 5);
        for (i, text) in ["p0", "p1", "p2", "p3"].iter().enumerate() {
            screen.put_line(i, text);
        }
        screen.set_cursor(4, 0);
        screen.feed(t.writer());
        assert_eq!(rows(&screen), ["hist", "A", "B", "C", "D"]);
        assert_eq!(screen.scrollback(), ["p0", "p1", "p2", "p3"]);
        // A second line pushes the first into the scrollback.
        t.insert_history(&[Line::from("more")]).unwrap();
        draw_lines(&mut t, &["A", "B", "C", "D"]);
        let mut screen = Screen::new(20, 5);
        for (i, text) in ["p0", "p1", "p2", "p3"].iter().enumerate() {
            screen.put_line(i, text);
        }
        screen.set_cursor(4, 0);
        screen.feed(t.writer());
        assert_eq!(rows(&screen), ["more", "A", "B", "C", "D"]);
        assert_eq!(screen.scrollback(), ["p0", "p1", "p2", "p3", "hist"]);
    }

    #[test]
    fn history_before_the_first_draw_lands_above_the_viewport() {
        let mut t = InlineTerminal::new(Vec::new(), SIZE, 3);
        t.insert_history(&[Line::from("one"), Line::from("two")])
            .unwrap();
        assert_eq!(t.viewport().y, 5);
        t.set_viewport_height(2);
        draw_lines(&mut t, &["A", "B"]);
        let mut screen = Screen::new(20, 10);
        screen.put_line(2, "prompt");
        screen.set_cursor(3, 0);
        screen.feed(t.writer());
        let r = rows(&screen);
        assert_eq!(&r[2..7], ["prompt", "one", "two", "A", "B"]);
    }

    #[test]
    fn the_cursor_follows_the_viewport_when_history_moves_it() {
        let mut t = InlineTerminal::new(Vec::new(), SIZE, 2);
        t.set_viewport_height(2);
        t.draw(|f| {
            let area = f.area();
            f.render_widget(Paragraph::new("in"), area);
            f.set_cursor_position((1, 2));
        })
        .unwrap();
        assert_eq!(t.cursor_pos, Position { x: 1, y: 2 });
        t.insert_history(&[Line::from("h")]).unwrap();
        assert_eq!(t.viewport().y, 3);
        assert_eq!(t.cursor_pos, Position { x: 1, y: 3 });
        // The cursor is put back on the shifted row (1-based `4;2`).
        assert!(t.writer().ends_with(b"\x1b[4;2H"), "{:?}", t.writer());
    }

    /// The viewport of an anchored terminal: `live` rows, the input row, a hint row.
    fn draw_input(t: &mut InlineTerminal<Vec<u8>>, live: u16) {
        t.set_viewport_height(live + 2);
        t.draw(|f| {
            let area = f.area();
            let bottom = area.bottom();
            for i in 0..live {
                f.render_widget(
                    Paragraph::new("LIVE"),
                    Rect::new(area.x, bottom - 2 - live + i, area.width, 1),
                );
            }
            f.render_widget(
                Paragraph::new("INPUT"),
                Rect::new(area.x, bottom - 2, 20, 1),
            );
            f.render_widget(Paragraph::new("hint"), Rect::new(area.x, bottom - 1, 20, 1));
        })
        .unwrap();
    }

    fn input_row(screen: &Screen) -> Vec<usize> {
        rows(screen)
            .iter()
            .enumerate()
            .filter(|(_, r)| r.as_str() == "INPUT")
            .map(|(i, _)| i)
            .collect()
    }

    /// The input row is the second last row of the screen after any output: a line, a
    /// hundred lines, a taller live area, and a resize. Without the bottom anchor it follows
    /// the output.
    #[test]
    fn the_input_stays_on_the_same_screen_row() {
        let mut t = InlineTerminal::new(Vec::new(), SIZE, 3).anchor_bottom();
        let mut screen = Screen::new(20, 10);
        for r in 0..3 {
            screen.put_line(r, &format!("prompt{r}"));
        }
        screen.set_cursor(3, 0);
        draw_input(&mut t, 0);
        let mut fed = 0;
        let mut sync = |t: &InlineTerminal<Vec<u8>>, screen: &mut Screen| {
            screen.feed(&t.writer()[fed..]);
            fed = t.writer().len();
        };
        sync(&t, &mut screen);
        assert_eq!(input_row(&screen), [8], "at start: {:?}", rows(&screen));

        t.insert_history(&[Line::from("one line")]).unwrap();
        draw_input(&mut t, 0);
        sync(&t, &mut screen);
        assert_eq!(input_row(&screen), [8], "{:?}", rows(&screen));
        assert!(rows(&screen).contains(&"one line".to_owned()));

        let hundred: Vec<Line> = (0..100).map(|i| Line::from(format!("out{i}"))).collect();
        t.insert_history(&hundred).unwrap();
        draw_input(&mut t, 0);
        sync(&t, &mut screen);
        assert_eq!(input_row(&screen), [8], "{:?}", rows(&screen));
        assert_eq!(rows(&screen)[7], "out99");
        assert_eq!(rows(&screen)[6], "out98");

        // The live area grows upward and the history above it moves up, not the input.
        draw_input(&mut t, 3);
        sync(&t, &mut screen);
        assert_eq!(input_row(&screen), [8], "{:?}", rows(&screen));
        assert_eq!(
            &rows(&screen)[5..8],
            ["LIVE", "LIVE", "LIVE"],
            "{:?}",
            rows(&screen)
        );
        assert_eq!(rows(&screen)[4], "out99");
        // It shrinks again; the input stays and the room above it is blank.
        draw_input(&mut t, 0);
        t.insert_history(&[Line::from("later")]).unwrap();
        draw_input(&mut t, 0);
        sync(&t, &mut screen);
        assert_eq!(input_row(&screen), [8], "{:?}", rows(&screen));
        // The room the live area left takes the new line, right under the older ones.
        assert_eq!(
            &rows(&screen)[4..6],
            ["out99", "later"],
            "{:?}",
            rows(&screen)
        );

        // A taller screen: the input is on its new last-but-one row.
        screen.set_height(14);
        t.resize_to(
            Size {
                width: 20,
                height: 14,
            },
            Some(screen.cursor_row()),
        );
        draw_input(&mut t, 0);
        sync(&t, &mut screen);
        assert_eq!(input_row(&screen), [12], "{:?}", rows(&screen));
        // A shorter one.
        screen.set_height(6);
        t.resize_to(
            Size {
                width: 20,
                height: 6,
            },
            Some(screen.cursor_row()),
        );
        draw_input(&mut t, 0);
        sync(&t, &mut screen);
        assert_eq!(input_row(&screen), [4], "{:?}", rows(&screen));
    }

    /// The same sequence without the anchor moves the input: the test above can fail.
    #[test]
    fn a_floating_viewport_follows_the_output() {
        let mut t = InlineTerminal::new(Vec::new(), SIZE, 3);
        let mut screen = Screen::new(20, 10);
        screen.set_cursor(3, 0);
        draw_input(&mut t, 0);
        screen.feed(t.writer());
        assert_ne!(input_row(&screen), [8]);
    }

    /// After a shrink, more history than the screen has rows in the same turn lands in order:
    /// the room is computed from the screen, not from the viewport of the old height.
    #[test]
    fn history_after_a_shrink_does_not_overwrite_itself() {
        let big = Size {
            width: 20,
            height: 20,
        };
        let mut t = InlineTerminal::new(Vec::new(), big, 18).anchor_bottom();
        draw_input(&mut t, 8);
        assert_eq!(t.viewport().height, 10);
        let small = Size {
            width: 20,
            height: 6,
        };
        t.resize_to(small, None);
        assert_eq!(
            t.viewport().bottom(),
            6,
            "an anchored viewport ends on the last row"
        );
        let mark = t.writer().len();
        let lines: Vec<Line> = (0..12).map(|i| Line::from(format!("h{i}"))).collect();
        t.insert_history(&lines).unwrap();
        draw_input(&mut t, 0);
        let mut screen = Screen::new(20, 6);
        screen.feed(&t.writer()[mark..]);
        let all: Vec<String> = screen
            .scrollback()
            .iter()
            .cloned()
            .chain(rows(&screen))
            .filter(|l| l.starts_with('h') && l != "hint")
            .collect();
        let want: Vec<String> = (0..12).map(|i| format!("h{i}")).collect();
        assert_eq!(all, want, "{:?}", rows(&screen));
        assert_eq!(input_row(&screen), [4], "{:?}", rows(&screen));
    }

    struct Flaky {
        data: Vec<u8>,
        fail: bool,
    }

    impl Write for Flaky {
        fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
            if self.fail {
                return Err(io::ErrorKind::BrokenPipe.into());
            }
            self.data.extend_from_slice(buf);
            Ok(buf.len())
        }

        fn flush(&mut self) -> io::Result<()> {
            if self.fail {
                return Err(io::ErrorKind::BrokenPipe.into());
            }
            Ok(())
        }
    }

    #[test]
    fn a_failed_restore_returns_the_error_and_can_be_retried() {
        let mut t = InlineTerminal::new(
            Flaky {
                data: Vec::new(),
                fail: false,
            },
            SIZE,
            8,
        );
        t.writer_mut().fail = true;
        let err = t.restore().unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::BrokenPipe);
        assert_eq!(t.writer().data.len(), 0);
        t.writer_mut().fail = false;
        t.restore().unwrap();
        let text = String::from_utf8(t.writer().data.clone()).unwrap();
        assert!(
            text.contains("\x1b[r") && text.contains("\x1b[?25h"),
            "{text:?}"
        );
    }

    #[test]
    fn a_narrower_screen_redraws_and_clears_stale_rows() {
        let mut t = InlineTerminal::new(Vec::new(), SIZE, 8);
        t.set_viewport_height(2);
        draw_lines(&mut t, &["LIVE-LONG-LINE-ABCDE", "input"]);
        let mut screen = Screen::new(20, 10);
        screen.put_line(7, "prompt");
        screen.set_cursor(8, 0);
        screen.feed(t.writer());
        assert_eq!(rows(&screen)[8], "LIVE-LONG-LINE-ABCDE");

        screen.set_width(10);
        let mark = t.writer().len();
        t.resize(Size {
            width: 10,
            height: 10,
        });
        t.set_viewport_height(1);
        draw_lines(&mut t, &["x"]);
        screen.feed(&t.writer()[mark..]);
        let r = rows(&screen);
        assert_eq!(r[7], "prompt");
        assert_eq!(r[8], "x");
        assert_eq!(r[9], "", "the old second row is cleared");
    }
}
