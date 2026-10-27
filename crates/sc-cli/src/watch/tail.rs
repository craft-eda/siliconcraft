//! Follows a growing file and cuts it into lines.
//!
//! The reader never writes to the file, never waits for it and never allocates by a value
//! read from it: one line is at most [`MAX_LINE`] bytes, and one poll reads at most
//! [`MAX_PER_POLL`] bytes.

use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::PathBuf;

/// The longest line kept. A longer line is dropped and reported as [`Line::TooLong`].
pub const MAX_LINE: usize = 1 << 20;
/// The most bytes one [`Tail::poll`] reads, so a large file cannot stall the display.
pub const MAX_PER_POLL: u64 = 4 << 20;
const CHUNK: usize = 64 << 10;

/// One line of the file, without its line end.
#[derive(Debug, PartialEq, Eq)]
pub enum Line<'a> {
    /// A complete, non-empty line.
    Text(&'a [u8]),
    /// A line longer than [`MAX_LINE`]. Its content is dropped.
    TooLong,
}

/// Cuts a byte stream into lines. A last line without a line end waits for more bytes.
#[derive(Default, Debug)]
pub struct LineSplitter {
    buf: Vec<u8>,
    skipping: bool,
}

impl LineSplitter {
    /// Feeds `data` and calls `f` for each line it completes.
    pub fn push(&mut self, data: &[u8], f: &mut impl FnMut(Line<'_>)) {
        for piece in data.split_inclusive(|b| *b == b'\n') {
            let (body, complete) = match piece.strip_suffix(b"\n") {
                Some(body) => (body, true),
                None => (piece, false),
            };
            if self.skipping {
                if complete {
                    self.skipping = false;
                    f(Line::TooLong);
                }
                continue;
            }
            if self.buf.len() + body.len() > MAX_LINE {
                self.buf.clear();
                if complete {
                    f(Line::TooLong);
                } else {
                    self.skipping = true;
                }
                continue;
            }
            self.buf.extend_from_slice(body);
            if complete {
                let line = self.buf.strip_suffix(b"\r").unwrap_or(&self.buf);
                if !line.is_empty() {
                    f(Line::Text(line));
                }
                self.buf.clear();
            }
        }
    }

    /// Forgets a partial line.
    pub fn reset(&mut self) {
        self.buf.clear();
        self.skipping = false;
    }

    /// The bytes of the partial line waiting for its line end.
    #[cfg(test)]
    #[must_use]
    pub fn pending(&self) -> usize {
        self.buf.len()
    }
}

/// What one poll saw.
#[derive(Debug, PartialEq, Eq, Clone, Copy)]
pub enum Poll {
    /// The file does not exist (yet).
    Missing,
    /// The file is there; this many new bytes were read.
    Read(u64),
    /// The file was replaced or is shorter than what was read before, so reading restarts at
    /// the start.
    Truncated,
}

/// A follower of one file. It opens the file read-only on each poll.
#[derive(Debug)]
pub struct Tail {
    path: PathBuf,
    offset: u64,
    /// Device and inode of the file read last, where the platform has them.
    id: Option<(u64, u64)>,
    splitter: LineSplitter,
    chunk: Vec<u8>,
}

#[cfg(unix)]
#[allow(
    clippy::unnecessary_wraps,
    reason = "same signature as the version for other platforms"
)]
fn identity(m: &std::fs::Metadata) -> Option<(u64, u64)> {
    use std::os::unix::fs::MetadataExt;
    Some((m.dev(), m.ino()))
}

#[cfg(not(unix))]
fn identity(_: &std::fs::Metadata) -> Option<(u64, u64)> {
    None
}

impl Tail {
    /// A follower that starts at the beginning of `path`.
    #[must_use]
    pub fn new(path: PathBuf) -> Self {
        Self {
            path,
            offset: 0,
            id: None,
            splitter: LineSplitter::default(),
            chunk: vec![0; CHUNK],
        }
    }

    /// Reads what was appended since the last poll and calls `f` for each complete line.
    ///
    /// # Errors
    ///
    /// Any I/O error other than a missing file, and an error for a path that is not a
    /// regular file (a FIFO would block the reader). The position is kept, so the next poll
    /// retries.
    pub fn poll(&mut self, f: &mut impl FnMut(Line<'_>)) -> std::io::Result<Poll> {
        match std::fs::metadata(&self.path) {
            Ok(m) if !m.is_file() => {
                return Err(std::io::Error::other("not a regular file"));
            }
            Ok(_) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Poll::Missing),
            Err(e) => return Err(e),
        }
        let mut file = match File::open(&self.path) {
            Ok(file) => file,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Poll::Missing),
            Err(e) => return Err(e),
        };
        let meta = file.metadata()?;
        if !meta.is_file() {
            return Err(std::io::Error::other("not a regular file"));
        }
        let id = identity(&meta);
        let replaced = self.id.is_some() && id != self.id;
        self.id = id;
        if replaced || meta.len() < self.offset {
            self.offset = 0;
            self.splitter.reset();
            return Ok(Poll::Truncated);
        }
        file.seek(SeekFrom::Start(self.offset))?;
        let mut file = file.take(MAX_PER_POLL);
        let mut total = 0u64;
        loop {
            let n = file.read(&mut self.chunk)?;
            if n == 0 {
                break;
            }
            self.splitter.push(&self.chunk[..n], f);
            total += n as u64;
            self.offset += n as u64;
        }
        Ok(Poll::Read(total))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    fn lines(s: &mut LineSplitter, data: &[u8]) -> Vec<String> {
        let mut out = Vec::new();
        s.push(data, &mut |l| {
            out.push(match l {
                Line::Text(t) => String::from_utf8_lossy(t).into_owned(),
                Line::TooLong => "<long>".into(),
            });
        });
        out
    }

    #[test]
    fn partial_line_waits_for_its_end() {
        let mut s = LineSplitter::default();
        assert_eq!(lines(&mut s, b"ab"), Vec::<String>::new());
        assert_eq!(s.pending(), 2);
        assert_eq!(lines(&mut s, b"c\nd"), ["abc"]);
        assert_eq!(lines(&mut s, b"e\r\n\n\nf\n"), ["de", "f"]);
        assert_eq!(s.pending(), 0);
    }

    #[test]
    fn long_line_is_dropped_and_reported_once() {
        let mut s = LineSplitter::default();
        let big = vec![b'x'; MAX_LINE + 1];
        assert_eq!(lines(&mut s, &big), Vec::<String>::new());
        assert_eq!(s.pending(), 0, "nothing is kept for a long line");
        assert_eq!(lines(&mut s, b"more\nok\n"), ["<long>", "ok"]);
        // A long line that arrives whole.
        let mut whole = big.clone();
        whole.extend_from_slice(b"\nnext\n");
        assert_eq!(lines(&mut s, &whole), ["<long>", "next"]);
        // The longest allowed line is kept.
        let mut ok = vec![b'y'; MAX_LINE];
        ok.push(b'\n');
        assert_eq!(lines(&mut s, &ok).len(), 1);
    }

    #[test]
    fn tail_follows_appends_and_partial_writes() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("events.jsonl");
        let mut tail = Tail::new(path.clone());
        let mut got = Vec::new();
        let mut poll = |tail: &mut Tail| {
            tail.poll(&mut |l| {
                if let Line::Text(t) = l {
                    got.push(String::from_utf8_lossy(t).into_owned());
                }
            })
            .unwrap()
        };
        assert_eq!(poll(&mut tail), Poll::Missing);
        let mut f = File::create(&path).unwrap();
        f.write_all(b"one\ntw").unwrap();
        assert_eq!(poll(&mut tail), Poll::Read(6));
        f.write_all(b"o\nthree\n").unwrap();
        assert_eq!(poll(&mut tail), Poll::Read(8));
        assert_eq!(poll(&mut tail), Poll::Read(0));
        // The file is replaced by a shorter one.
        std::fs::write(&path, b"x\n").unwrap();
        assert_eq!(poll(&mut tail), Poll::Truncated);
        assert_eq!(poll(&mut tail), Poll::Read(2));
        assert_eq!(got, ["one", "two", "three", "x"]);
    }

    #[test]
    fn following_leaves_the_directory_untouched() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("events.jsonl");
        std::fs::write(&path, b"a\nb\n").unwrap();
        let meta = |p: &std::path::Path| {
            let m = std::fs::metadata(p).unwrap();
            (m.len(), m.modified().unwrap())
        };
        let before = (meta(&path), meta(dir.path()));
        let mut tail = Tail::new(path.clone());
        tail.poll(&mut |_| {}).unwrap();
        tail.poll(&mut |_| {}).unwrap();
        assert_eq!(before, (meta(&path), meta(dir.path())));
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 1);
    }

    #[cfg(unix)]
    #[test]
    fn replaced_file_that_grows_past_the_old_offset_is_detected() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("events.jsonl");
        std::fs::write(&path, b"old1\nold2\n").unwrap();
        let mut tail = Tail::new(path.clone());
        let mut got = Vec::new();
        let mut poll = |tail: &mut Tail| {
            tail.poll(&mut |l| {
                if let Line::Text(t) = l {
                    got.push(String::from_utf8_lossy(t).into_owned());
                }
            })
            .unwrap()
        };
        assert_eq!(poll(&mut tail), Poll::Read(10));
        // A new file, longer than the old offset, renamed over the old one.
        let other = dir.path().join("new");
        std::fs::write(&other, b"new1\nnew2\nnew3\nnew4\n").unwrap();
        std::fs::rename(&other, &path).unwrap();
        assert_eq!(poll(&mut tail), Poll::Truncated);
        assert_eq!(poll(&mut tail), Poll::Read(20));
        assert_eq!(got, ["old1", "old2", "new1", "new2", "new3", "new4"]);
    }

    #[cfg(unix)]
    #[test]
    fn fifo_is_refused_without_blocking() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("events.jsonl");
        let status = std::process::Command::new("mkfifo")
            .arg(&path)
            .status()
            .unwrap();
        assert!(status.success());
        let mut tail = Tail::new(path);
        let e = tail.poll(&mut |_| {}).unwrap_err();
        assert!(e.to_string().contains("not a regular file"), "{e}");
    }

    #[test]
    fn one_poll_reads_a_bounded_amount() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("big");
        let line = format!("{}\n", "z".repeat(1023));
        std::fs::write(&path, line.repeat(6 << 10)).unwrap();
        let mut tail = Tail::new(path);
        let mut n = 0usize;
        let p = tail.poll(&mut |_| n += 1).unwrap();
        assert_eq!(p, Poll::Read(MAX_PER_POLL));
        assert_eq!(n, (MAX_PER_POLL / 1024) as usize);
    }
}
