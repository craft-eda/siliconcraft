//! Probe: does the terminal honour scroll regions?
//!
//! The inline terminal needs them. Setting a region moves the cursor to the home position on
//! a terminal that supports it, so the probe sets a full-screen region (no visible effect)
//! from the last row and asks where the cursor is. A terminal that ignores the sequence
//! leaves the cursor on the last row; one that does not answer times out. In both cases the
//! caller uses plain mode.

use std::io::{self, Write};

use crossterm::terminal;

/// Whether the terminal on standard output supports scroll regions. False on a timeout, an
/// answer that does not match, or a screen of one row.
#[must_use]
pub fn scroll_regions_work() -> bool {
    let Ok((_, rows)) = terminal::size() else {
        return false;
    };
    if rows < 2 {
        return false;
    }
    let was_raw = terminal::is_raw_mode_enabled().unwrap_or(false);
    if !was_raw && terminal::enable_raw_mode().is_err() {
        return false;
    }
    let reply = ask(rows);
    if !was_raw {
        let _ = terminal::disable_raw_mode();
    }
    region_reply_ok(&reply)
}

fn ask(rows: u16) -> io::Result<(u16, u16)> {
    let mut out = io::stdout();
    // Save the cursor, go to the last row, set a full-screen region, which homes the cursor.
    write!(out, "\x1b7\x1b[{rows};1H\x1b[1;{rows}r")?;
    out.flush()?;
    let position = crossterm::cursor::position();
    // Reset the region and restore the cursor, whatever the answer was.
    write!(out, "\x1b[r\x1b8")?;
    out.flush()?;
    position
}

/// A terminal with scroll regions homes the cursor: the answer is column 0, row 0.
fn region_reply_ok(reply: &io::Result<(u16, u16)>) -> bool {
    matches!(reply, Ok((0, 0)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_homed_cursor_counts() {
        assert!(region_reply_ok(&Ok((0, 0))));
        assert!(!region_reply_ok(&Ok((0, 23))), "region ignored");
        assert!(!region_reply_ok(&Ok((5, 0))));
        let timeout = Err(io::Error::new(io::ErrorKind::TimedOut, "no answer"));
        assert!(!region_reply_ok(&timeout));
    }
}
