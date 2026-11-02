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

//! Writes finished lines into the terminal scrollback above the viewport.
//!
//! Only the standard strategy of Codex `insert_history.rs` is kept: a scroll region from the
//! top of the screen to the row above the viewport, so a line added at the bottom of the
//! region scrolls the rows above it into the scrollback. Long lines are left to the
//! terminal to wrap. Control characters in the text are dropped: history comes from
//! diagnostics and file contents and must not steer the terminal.

use std::fmt;
use std::io::{self, Write};

use crossterm::Command;
use crossterm::cursor::{MoveDown, MoveTo, MoveToColumn, RestorePosition, SavePosition};
use crossterm::queue;
use crossterm::style::{
    Attribute, Color as CColor, Colors, Print, SetAttribute, SetBackgroundColor, SetColors,
    SetForegroundColor,
};
use crossterm::terminal::{Clear, ClearType};
use ratatui::backend::IntoCrossterm;
use ratatui::layout::{Position, Rect};
use ratatui::style::{Color, Modifier};
use ratatui::text::{Line, Span};

use super::terminal::{InlineTerminal, ModifierDiff};

/// Sets the scroll region to the 1-based rows `start` to `end` (the range is `start..end`
/// in rows of the text, the escape sequence is inclusive).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct SetScrollRegion(pub std::ops::Range<u16>);

impl Command for SetScrollRegion {
    fn write_ansi(&self, f: &mut impl fmt::Write) -> fmt::Result {
        write!(f, "\x1b[{};{}r", self.0.start, self.0.end)
    }
}

/// Resets the scroll region to the whole screen.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct ResetScrollRegion;

impl Command for ResetScrollRegion {
    fn write_ansi(&self, f: &mut impl fmt::Write) -> fmt::Result {
        write!(f, "\x1b[r")
    }
}

/// A line with its control characters removed (a tab becomes a space).
fn clean(line: &Line<'_>) -> Line<'static> {
    let spans: Vec<Span<'static>> = line
        .spans
        .iter()
        .map(|s| {
            let text: String = s
                .content
                .chars()
                .filter_map(|c| match c {
                    '\t' => Some(' '),
                    c if c.is_control() => None,
                    c => Some(c),
                })
                .collect();
            Span::styled(text, s.style.patch(line.style))
        })
        .collect();
    Line::from(spans).style(line.style)
}

/// Inserts `lines` above the viewport of `t`.
pub(super) fn insert<W: Write>(t: &mut InlineTerminal<W>, lines: &[Line<'_>]) -> io::Result<()> {
    let mut area = t.viewport;
    let screen_height = t.screen.height;
    let wrap_width = usize::from(area.width.max(1));
    let lines: Vec<Line<'static>> = lines.iter().map(clean).collect();
    let rows: usize = lines
        .iter()
        .map(|l| l.width().max(1).div_ceil(wrap_width))
        .sum();
    let rows = u16::try_from(rows).unwrap_or(u16::MAX);
    if rows == 0 {
        return Ok(());
    }

    if area.height == 0 {
        return insert_above_empty_viewport(t, &lines, rows, wrap_width);
    }

    let mut lines = lines;
    if t.anchored && fill_room(t, &mut lines, wrap_width, &mut area)? {
        return Ok(());
    }
    let mut last_cursor = t.cursor_pos;
    let writer = &mut t.writer;
    // The row the line feeds start from: the last row above the viewport as it was, so the
    // lines first fill the room a moved viewport leaves, then scroll the rows above.
    let start = area.top().saturating_sub(1);
    if area.bottom() < screen_height {
        // The viewport is not at the bottom: scroll it down to make room, not past the bottom.
        // The region has at least two rows: the viewport and the row below it or more.
        let scroll_amount = rows.min(screen_height - area.bottom());
        queue!(
            writer,
            SetScrollRegion(area.top() + 1..screen_height),
            MoveTo(0, area.top())
        )?;
        for _ in 0..scroll_amount {
            queue!(writer, Print("\x1bM"))?;
        }
        queue!(writer, ResetScrollRegion)?;
        area.y += scroll_amount;
        // The cursor is in the viewport and moved with it.
        last_cursor.y = (last_cursor.y + scroll_amount).min(screen_height - 1);
    }
    let top = area.top();
    if top == 0 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "the screen has no row above the viewport for history",
        ));
    }

    if top == 1 {
        // One row above the viewport: a scroll region of one row is ignored by terminals.
        // Scroll the whole screen one row per line, which moves the row above into the
        // scrollback, write the line on the first row and repaint the viewport.
        for line in &lines {
            queue!(
                writer,
                MoveTo(0, screen_height - 1),
                Print("\n"),
                MoveTo(0, 0)
            )?;
            write_history_line(writer, &truncate(line, usize::from(area.width)), wrap_width)?;
        }
        last_cursor = Position { x: 0, y: top };
        queue!(writer, MoveTo(last_cursor.x, last_cursor.y))?;
        writer.flush()?;
        t.cursor_pos = last_cursor;
        t.dirty = true;
        if area != t.viewport {
            t.set_viewport_area(area);
        }
        return Ok(());
    }

    // Only the rows above the viewport scroll. The cursor sits on the last row above the
    // viewport as it was (the last row of the region unless the viewport moved down) and
    // every line starts with a line feed.
    //
    //   +- screen ---------+
    //   | region (history) |
    //   | #                |  <- cursor
    //   +- viewport -------+
    //   |                  |
    //   +------------------+
    queue!(writer, SetScrollRegion(1..top), MoveTo(0, start))?;
    for line in &lines {
        queue!(writer, Print("\r\n"))?;
        write_history_line(writer, line, wrap_width)?;
    }
    queue!(writer, ResetScrollRegion)?;
    // History insertion leaves the cursor where it was.
    queue!(writer, MoveTo(last_cursor.x, last_cursor.y))?;
    writer.flush()?;

    t.cursor_pos = last_cursor;
    if area != t.viewport {
        t.set_viewport_area(area);
    }
    Ok(())
}

/// The room above the content of an anchored viewport takes lines without scrolling: they
/// are written on its first rows and the viewport starts below them. Takes the lines it
/// wrote off `lines`; true if none is left.
fn fill_room<W: Write>(
    t: &mut InlineTerminal<W>,
    lines: &mut Vec<Line<'static>>,
    wrap_width: usize,
    area: &mut Rect,
) -> io::Result<bool> {
    let screen_height = t.screen.height;
    let cap = if screen_height > 1 {
        screen_height - 1
    } else {
        screen_height
    };
    let rows_of =
        |l: &Line<'_>| u16::try_from(l.width().max(1).div_ceil(wrap_width)).unwrap_or(u16::MAX);
    let mut room = area.height.saturating_sub(t.wanted_height.min(cap));
    let mut taken = 0;
    let mut used = 0;
    for line in lines.iter() {
        let r = rows_of(line);
        if r > room {
            break;
        }
        room -= r;
        used += r;
        taken += 1;
    }
    if taken == 0 {
        return Ok(false);
    }
    let mut y = area.top();
    for line in &lines[..taken] {
        queue!(t.writer, MoveTo(0, y))?;
        write_history_line(&mut t.writer, line, wrap_width)?;
        y += rows_of(line);
    }
    area.y += used;
    area.height -= used;
    t.set_viewport_area(*area);
    t.dirty = true;
    lines.drain(..taken);
    if lines.is_empty() {
        let c = t.cursor_pos;
        queue!(t.writer, MoveTo(c.x, c.y))?;
        t.writer.flush()?;
        return Ok(true);
    }
    Ok(false)
}

/// The viewport has no rows yet: write the lines where it starts, each followed by a line
/// feed (the whole screen scrolls at the bottom), and start the viewport below them.
fn insert_above_empty_viewport<W: Write>(
    t: &mut InlineTerminal<W>,
    lines: &[Line<'static>],
    rows: u16,
    wrap_width: usize,
) -> io::Result<()> {
    let mut area = t.viewport;
    let top = area.top();
    let writer = &mut t.writer;
    queue!(writer, MoveTo(0, top))?;
    for line in lines {
        write_history_line(writer, line, wrap_width)?;
        queue!(writer, Print("\r\n"))?;
    }
    area.y = top
        .saturating_add(rows)
        .min(t.screen.height.saturating_sub(1));
    queue!(writer, MoveTo(0, area.y))?;
    writer.flush()?;
    t.cursor_pos = Position { x: 0, y: area.y };
    t.set_viewport_area(area);
    Ok(())
}

/// `line` cut to `width` columns.
fn truncate(line: &Line<'static>, width: usize) -> Line<'static> {
    let mut used = 0;
    let mut spans = Vec::new();
    for span in &line.spans {
        let mut text = String::new();
        for c in span.content.chars() {
            let w = Span::raw(c.to_string()).width();
            if used + w > width {
                break;
            }
            used += w;
            text.push(c);
        }
        spans.push(Span::styled(text, span.style));
    }
    Line::from(spans).style(line.style)
}

/// Writes one line: clears the continuation rows of a wrapped line, sets the line colours,
/// and writes the spans.
fn write_history_line<W: Write>(
    writer: &mut W,
    line: &Line<'_>,
    wrap_width: usize,
) -> io::Result<()> {
    let physical_rows = u16::try_from(line.width().max(1).div_ceil(wrap_width)).unwrap_or(u16::MAX);
    if physical_rows > 1 {
        queue!(writer, SavePosition)?;
        for _ in 1..physical_rows {
            queue!(
                writer,
                MoveDown(1),
                MoveToColumn(0),
                Clear(ClearType::UntilNewLine)
            )?;
        }
        queue!(writer, RestorePosition)?;
    }
    queue!(
        writer,
        SetColors(Colors::new(
            line.style
                .fg
                .map_or(CColor::Reset, IntoCrossterm::into_crossterm),
            line.style
                .bg
                .map_or(CColor::Reset, IntoCrossterm::into_crossterm),
        )),
        Clear(ClearType::UntilNewLine)
    )?;
    write_spans(writer, &line.spans)
}

fn write_spans<W: Write>(writer: &mut W, spans: &[Span<'_>]) -> io::Result<()> {
    let mut fg = Color::Reset;
    let mut bg = Color::Reset;
    let mut last_modifier = Modifier::empty();
    for span in spans {
        let mut modifier = Modifier::empty();
        modifier.insert(span.style.add_modifier);
        modifier.remove(span.style.sub_modifier);
        if modifier != last_modifier {
            ModifierDiff {
                from: last_modifier,
                to: modifier,
            }
            .queue(writer)?;
            last_modifier = modifier;
        }
        let fg_new = span.style.fg.unwrap_or(Color::Reset);
        let bg_new = span.style.bg.unwrap_or(Color::Reset);
        if fg_new != fg || bg_new != bg {
            queue!(
                writer,
                SetColors(Colors::new(
                    fg_new.into_crossterm(),
                    bg_new.into_crossterm()
                ))
            )?;
            fg = fg_new;
            bg = bg_new;
        }
        queue!(writer, Print(&span.content))?;
    }
    queue!(
        writer,
        SetForegroundColor(CColor::Reset),
        SetBackgroundColor(CColor::Reset),
        SetAttribute(Attribute::Reset),
    )
}

#[cfg(test)]
mod tests {
    use super::super::test_screen::Screen;
    use super::*;
    use ratatui::layout::Size;
    use ratatui::style::Stylize;

    #[test]
    fn writes_bold_then_regular_spans() {
        let spans = ["A".bold(), "B".into()];
        let mut actual: Vec<u8> = Vec::new();
        write_spans(&mut actual, &spans).unwrap();
        let mut expected: Vec<u8> = Vec::new();
        queue!(
            expected,
            SetAttribute(Attribute::Bold),
            Print("A"),
            SetAttribute(Attribute::NormalIntensity),
            Print("B"),
            SetForegroundColor(CColor::Reset),
            SetBackgroundColor(CColor::Reset),
            SetAttribute(Attribute::Reset),
        )
        .unwrap();
        assert_eq!(actual, expected);
    }

    #[test]
    fn control_characters_in_history_do_not_reach_the_terminal() {
        let mut t = InlineTerminal::new(
            Vec::new(),
            Size {
                width: 20,
                height: 6,
            },
            4,
        );
        t.set_viewport_height(1);
        t.draw(|_| {}).unwrap();
        let mark = t.writer().len();
        t.insert_history(&[Line::from("a\x1b[31mb\x07c\td")])
            .unwrap();
        let chunk = String::from_utf8(t.writer()[mark..].to_vec()).unwrap();
        assert!(chunk.contains("a[31mbc d"), "{chunk:?}");
        assert!(!chunk.contains('\x07'));
        assert!(!chunk.contains("a\x1b"));
    }

    #[test]
    fn a_wrapped_line_takes_every_row_it_needs() {
        let mut t = InlineTerminal::new(
            Vec::new(),
            Size {
                width: 10,
                height: 8,
            },
            6,
        );
        t.set_viewport_height(2);
        t.draw(|_| {}).unwrap();
        t.insert_history(&[Line::from("abcdefghijklmnopqrstuvwxy")])
            .unwrap();
        let mut screen = Screen::new(10, 8);
        screen.set_cursor(6, 0);
        screen.feed(t.writer());
        let r = screen.rows();
        assert_eq!(&r[3..6], ["abcdefghij", "klmnopqrst", "uvwxy"]);
    }

    /// A viewport above the bottom moves down to make room, and the lines fill the room it
    /// left, right under the earlier history: no blank row between them.
    #[test]
    fn history_fills_the_room_of_a_viewport_that_moved_down() {
        let mut t = InlineTerminal::new(
            Vec::new(),
            Size {
                width: 10,
                height: 10,
            },
            0,
        );
        t.insert_history(&[Line::from("first")]).unwrap();
        t.set_viewport_height(2);
        t.draw(|_| {}).unwrap();
        t.insert_history(&[Line::from("second")]).unwrap();
        t.insert_history(&[Line::from("third"), Line::from("fourth")])
            .unwrap();
        let mut screen = Screen::new(10, 10);
        screen.feed(t.writer());
        let r = screen.rows();
        assert_eq!(&r[..4], ["first", "second", "third", "fourth"], "{r:?}");
        assert_eq!(t.viewport().y, 4);
    }

    #[test]
    fn a_one_row_screen_has_no_room_for_history() {
        let mut t = InlineTerminal::new(
            Vec::new(),
            Size {
                width: 20,
                height: 1,
            },
            0,
        );
        t.set_viewport_height(1);
        t.draw(|_| {}).unwrap();
        let err = t.insert_history(&[Line::from("lost")]).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::InvalidInput);
        assert!(
            err.to_string().contains("no row above the viewport"),
            "{err}"
        );
    }

    #[test]
    fn c1_and_carriage_return_controls_are_removed() {
        let mut t = InlineTerminal::new(
            Vec::new(),
            Size {
                width: 20,
                height: 6,
            },
            4,
        );
        t.set_viewport_height(1);
        t.draw(|_| {}).unwrap();
        t.insert_history(&[Line::from("a\u{9b}31mb\rc")]).unwrap();
        let text = String::from_utf8(t.writer().clone()).unwrap();
        assert!(text.contains("a31mbc"), "{text:?}");
        assert!(!text.contains('\u{9b}'));
        let mut screen = Screen::new(20, 6);
        screen.set_cursor(4, 0);
        screen.feed(t.writer());
        assert!(
            screen.rows().iter().any(|r| r == "a31mbc"),
            "{:?}",
            screen.rows()
        );
    }
}
