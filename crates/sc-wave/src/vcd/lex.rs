//! The text of a VCD in windows of whole words, read from a buffered reader.
//!
//! A word is a run of bytes that are not white space (space, tab, line feed, carriage return,
//! vertical tab, form feed). A window is a part of the file that ends after white space, so
//! every word in it is complete; the bytes after the last white space are kept for the next
//! window. The reader owns one buffer of at most [`WINDOW`] bytes, so a word longer than the
//! window is a limit error, not an allocation.

use std::io::Read;

/// The size of the read buffer, and the longest word of a file.
pub(crate) const WINDOW: usize = 1 << 20;

/// White space of a VCD.
#[inline]
pub(crate) fn is_space(b: u8) -> bool {
    matches!(b, b' ' | b'\t' | b'\n' | b'\r' | 0x0b | 0x0c)
}

/// Why a window could not be read.
#[derive(Debug)]
pub(crate) enum LexError {
    /// The reader failed.
    Io(std::io::Error),
    /// A word is longer than the window: the byte offset of its start.
    WordTooLong(u64),
}

/// The windows of a byte range of a file.
pub(crate) struct Windows {
    r: Box<dyn Read + Send>,
    buf: Vec<u8>,
    filled: usize,
    /// The bytes of the last window, to drop before the next read.
    consumed: usize,
    /// The file offset of `buf[0]`.
    base: u64,
    /// The bytes of the range not read yet.
    left: u64,
    eof: bool,
}

impl Windows {
    /// Reads `len` bytes from `r`, which is positioned at file offset `start`.
    pub(crate) fn new(r: Box<dyn Read + Send>, start: u64, len: u64) -> Self {
        let size = usize::try_from(len).map_or(WINDOW, |l| l.clamp(1, WINDOW));
        Self {
            r,
            buf: vec![0; size],
            filled: 0,
            consumed: 0,
            base: start,
            left: len,
            eof: len == 0,
        }
    }

    /// The next window as `(file offset of its first byte, bytes)`, or `None` at the end of the
    /// range. The bytes end after white space unless the range ends.
    pub(crate) fn next_window(&mut self) -> Result<Option<(u64, &[u8])>, LexError> {
        if self.consumed > 0 {
            self.buf.copy_within(self.consumed..self.filled, 0);
            self.filled -= self.consumed;
            self.base += self.consumed as u64;
            self.consumed = 0;
        }
        while !self.eof && self.filled < self.buf.len() {
            let want = usize::try_from(self.left)
                .unwrap_or(usize::MAX)
                .min(self.buf.len() - self.filled);
            if want == 0 {
                self.eof = true;
                break;
            }
            match self.r.read(&mut self.buf[self.filled..self.filled + want]) {
                Ok(0) => {
                    if self.left > 0 {
                        // The range ends after the end of the file: it was shortened after the
                        // length was read.
                        return Err(LexError::Io(std::io::Error::new(
                            std::io::ErrorKind::UnexpectedEof,
                            "the file is shorter than when it was opened: it changed while it was read",
                        )));
                    }
                    self.eof = true;
                }
                Ok(n) => {
                    self.filled += n;
                    self.left -= n as u64;
                }
                Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
                Err(e) => return Err(LexError::Io(e)),
            }
        }
        if self.filled == 0 {
            return Ok(None);
        }
        let cut = if self.eof {
            self.filled
        } else {
            match self.buf[..self.filled].iter().rposition(|&b| is_space(b)) {
                Some(p) => p + 1,
                None => return Err(LexError::WordTooLong(self.base)),
            }
        };
        self.consumed = cut;
        Ok(Some((self.base, &self.buf[..cut])))
    }
}

/// The words of a window: `(offset in the window, word)`.
pub(crate) struct Words<'a> {
    win: &'a [u8],
    at: usize,
}

impl<'a> Words<'a> {
    pub(crate) fn new(win: &'a [u8]) -> Self {
        Self { win, at: 0 }
    }
}

impl<'a> Iterator for Words<'a> {
    type Item = (usize, &'a [u8]);

    #[inline]
    fn next(&mut self) -> Option<Self::Item> {
        let w = self.win;
        let mut i = self.at;
        while i < w.len() && is_space(w[i]) {
            i += 1;
        }
        if i >= w.len() {
            self.at = i;
            return None;
        }
        let s = i;
        while i < w.len() && !is_space(w[i]) {
            i += 1;
        }
        self.at = i;
        Some((s, &w[s..i]))
    }
}
