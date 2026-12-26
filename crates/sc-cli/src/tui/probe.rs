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

/// Whether the terminal draws a braille pattern (U+2800) in one cell: `Some(true)` or
/// `Some(false)` from the cursor column before and after writing one, `None` when the terminal
/// gave no answer. Call it after [`scroll_regions_work`], which proves that it answers cursor
/// reports. The cell written is blanked again and the cursor restored.
#[must_use]
pub fn braille_works() -> Option<bool> {
    let was_raw = terminal::is_raw_mode_enabled().unwrap_or(false);
    if !was_raw && terminal::enable_raw_mode().is_err() {
        return None;
    }
    let reply = ask_braille();
    if !was_raw {
        let _ = terminal::disable_raw_mode();
    }
    braille_reply(reply.ok())
}

fn ask_braille() -> io::Result<((u16, u16), (u16, u16))> {
    let before = crossterm::cursor::position()?;
    let mut out = io::stdout();
    // Save the cursor, write the pattern and ask where the cursor is.
    write!(out, "\x1b7\u{2800}")?;
    out.flush()?;
    let after = crossterm::cursor::position();
    // Blank the cell and restore the cursor, whatever the answer was.
    write!(out, "\x1b8 \x1b8")?;
    out.flush()?;
    Ok((before, after?))
}

/// One cell wide: the cursor moved one column to the right on the same row.
fn braille_reply(reply: Option<((u16, u16), (u16, u16))>) -> Option<bool> {
    let ((bx, by), (ax, ay)) = reply?;
    Some(ay == by && ax == bx.saturating_add(1))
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

/// How long the terminal has to answer the colour and cursor queries.
#[cfg(unix)]
const QUERY_TIMEOUT_MS: u64 = 300;

/// Asks the terminal for its background colour (OSC 11) and the cursor position (a cursor
/// report) in one write, and reads the answers until the cursor report or a short timeout.
/// A terminal that does not know OSC 11 answers only the cursor report. Call it in raw mode,
/// before anything else reads keys. Returns the colour and the row of the cursor, each if
/// the terminal gave it.
#[cfg(unix)]
#[must_use]
#[allow(clippy::disallowed_methods, reason = "the TUI is not a result")]
pub fn query_background_and_row() -> (Option<(u8, u8, u8)>, Option<u16>) {
    use rustix::event::{PollFd, PollFlags, Timespec, poll};
    use std::os::fd::AsFd;
    use std::time::{Duration, Instant};

    let mut out = io::stdout();
    if write!(out, "\x1b]11;?\x1b\\\x1b[6n")
        .and_then(|()| out.flush())
        .is_err()
    {
        return (None, None);
    }
    let stdin = io::stdin();
    let fd = stdin.as_fd();
    let end = Instant::now() + Duration::from_millis(QUERY_TIMEOUT_MS);
    let mut reply = Vec::new();
    while reply.len() < 1024 && cursor_report(&reply).is_none() {
        let left = end.saturating_duration_since(Instant::now());
        if left.is_zero() {
            break;
        }
        let ts = Timespec {
            tv_sec: 0,
            tv_nsec: i64::from(left.subsec_nanos()),
        };
        let mut fds = [PollFd::new(&fd, PollFlags::IN)];
        match poll(&mut fds, Some(&ts)) {
            Ok(0) => break,
            Ok(_) => {}
            Err(_) => return (None, None),
        }
        let mut buf = [0u8; 64];
        match rustix::io::read(fd, &mut buf) {
            Ok(0) | Err(_) => break,
            Ok(n) => reply.extend_from_slice(&buf[..n]),
        }
    }
    (background_reply(&reply), cursor_report(&reply))
}

/// What a wait for input ended with.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Input {
    /// There may be input to read, or the time is over.
    Open,
    /// The other side is gone: a read gives the end of the file or an error from now on.
    Gone,
}

/// Waits until `fd` has input or hangs up, at most `limit`. Ask it before crossterm reads a
/// terminal: on a terminal that is gone, `crossterm::event::poll` reads the end of the file (or
/// `EIO`) in a loop without an end, whatever its time limit (crossterm 0.29,
/// `event/source/unix/mio.rs`). A signal ends the wait early.
///
/// # Errors
/// The error of the operating system.
#[cfg(unix)]
pub fn wait_input(fd: impl std::os::fd::AsFd, limit: std::time::Duration) -> io::Result<Input> {
    use rustix::event::{PollFd, PollFlags, Timespec, poll};

    let ts = Timespec {
        tv_sec: i64::try_from(limit.as_secs()).unwrap_or(i64::MAX),
        tv_nsec: i64::from(limit.subsec_nanos()),
    };
    let mut fds = [PollFd::new(&fd, PollFlags::IN)];
    match poll(&mut fds, Some(&ts)) {
        Ok(_) => {}
        Err(rustix::io::Errno::INTR) => return Ok(Input::Open),
        Err(e) => return Err(e.into()),
    }
    let gone = PollFlags::HUP | PollFlags::ERR | PollFlags::NVAL;
    Ok(if fds[0].revents().intersects(gone) {
        Input::Gone
    } else {
        Input::Open
    })
}

/// Without unix there is no query.
#[cfg(not(unix))]
#[must_use]
pub fn query_background_and_row() -> (Option<(u8, u8, u8)>, Option<u16>) {
    (None, None)
}

/// The row (from 0) of a cursor report `ESC [ row ; col R` in `reply`.
fn cursor_report(reply: &[u8]) -> Option<u16> {
    let text = String::from_utf8_lossy(reply);
    let at = text.rfind("\x1b[")?;
    let body = text[at + 2..].strip_suffix('R')?;
    let (row, col) = body.split_once(';')?;
    col.parse::<u16>().ok()?;
    row.parse::<u16>().ok()?.checked_sub(1)
}

/// The colour of an OSC 11 answer `ESC ] 11 ; rgb:RRRR/GGGG/BBBB` (ended by BEL or ST) in
/// `reply`, scaled to 8 bits. Each part has one to four hex digits.
fn background_reply(reply: &[u8]) -> Option<(u8, u8, u8)> {
    let text = String::from_utf8_lossy(reply);
    let at = text.find("]11;rgb:")?;
    let rest = &text[at + "]11;rgb:".len()..];
    let end = rest.find(['\x07', '\x1b'])?;
    let mut parts = rest[..end].split('/').map(|p| {
        if p.is_empty() || p.len() > 4 {
            return None;
        }
        let v = u32::from_str_radix(p, 16).ok()?;
        let max = (1u32 << (4 * p.len())) - 1;
        u8::try_from(v * 255 / max).ok()
    });
    let (r, g, b) = (parts.next()??, parts.next()??, parts.next()??);
    parts.next().is_none().then_some((r, g, b))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(unix)]
    #[test]
    fn a_wait_for_input_sees_that_the_other_side_is_gone() {
        use std::time::Duration;
        let (reader, mut writer) = io::pipe().unwrap();
        let wait = |ms| wait_input(&reader, Duration::from_millis(ms)).unwrap();
        assert_eq!(wait(1), Input::Open, "the time is over");
        writer.write_all(b"q").unwrap();
        assert_eq!(wait(60_000), Input::Open, "a key waits");
        drop(writer);
        assert_eq!(wait(60_000), Input::Gone);
    }

    #[test]
    fn only_a_homed_cursor_counts() {
        assert!(region_reply_ok(&Ok((0, 0))));
        assert!(!region_reply_ok(&Ok((0, 23))), "region ignored");
        assert!(!region_reply_ok(&Ok((5, 0))));
        let timeout = Err(io::Error::new(io::ErrorKind::TimedOut, "no answer"));
        assert!(!region_reply_ok(&timeout));
    }

    #[test]
    fn background_and_cursor_replies_parse() {
        let both = b"\x1b]11;rgb:1e1e/2020/ffff\x1b\\\x1b[12;1R";
        assert_eq!(background_reply(both), Some((30, 32, 255)));
        assert_eq!(cursor_report(both), Some(11));
        // BEL ends the colour too; two hex digits a part.
        assert_eq!(
            background_reply(b"\x1b]11;rgb:ff/00/80\x07"),
            Some((255, 0, 128))
        );
        // No colour answer: only the cursor report.
        let only = b"\x1b[3;7R";
        assert_eq!(background_reply(only), None);
        assert_eq!(cursor_report(only), Some(2));
        // Cut off or bad: nothing.
        assert_eq!(background_reply(b"\x1b]11;rgb:ff/00"), None);
        assert_eq!(background_reply(b"\x1b]11;rgb:fffff/0/0\x07"), None);
        assert_eq!(cursor_report(b"\x1b[3;7"), None);
        assert_eq!(cursor_report(b""), None);
    }

    #[test]
    fn braille_is_one_cell_or_the_probe_says_no_or_nothing() {
        assert_eq!(braille_reply(Some(((0, 4), (1, 4)))), Some(true));
        assert_eq!(
            braille_reply(Some(((0, 4), (2, 4)))),
            Some(false),
            "two cells"
        );
        assert_eq!(
            braille_reply(Some(((0, 4), (0, 4)))),
            Some(false),
            "swallowed"
        );
        assert_eq!(
            braille_reply(Some(((79, 4), (0, 5)))),
            Some(false),
            "wrapped"
        );
        assert_eq!(braille_reply(None), None, "no answer");
    }
}
