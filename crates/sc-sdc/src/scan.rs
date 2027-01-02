//! The scanner: splits SDC text into commands and raw words.
//!
//! It finds where words and brackets start and end, and checks the nesting limit. It does
//! no substitution; the evaluator does that over the byte ranges found here.

use crate::codes::{SDC0001, SDC0009};
use crate::{MAX_DEPTH, Span};
use craft_api::diag::Diagnostic;

/// How a word is written.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Kind {
    /// `{...}`: literal.
    Braced,
    /// `"..."`: substituted.
    Quoted,
    /// Anything else: substituted.
    Bare,
}

/// A word as a byte range of the source, delimiters included.
#[derive(Clone, Copy, Debug)]
pub(super) struct RawWord {
    pub kind: Kind,
    pub start: usize,
    pub end: usize,
}

impl RawWord {
    /// The range between the delimiters.
    pub(crate) fn body(self) -> (usize, usize) {
        match self.kind {
            Kind::Bare => (self.start, self.end),
            Kind::Braced | Kind::Quoted => (self.start + 1, self.end - 1),
        }
    }
}

/// One command: its words and its byte range.
#[derive(Debug)]
pub(super) struct RawCommand {
    pub words: Vec<RawWord>,
    pub start: usize,
    pub end: usize,
}

/// A scan error and where it started, so the scanner can resume after it.
pub(super) struct Bad {
    pub diag: Diagnostic,
    /// Where to resume scanning: the end of the bad token if known, else its start.
    pub at: usize,
}

/// A scanner over `src[pos..end]`.
pub(super) struct Scanner<'a> {
    src: &'a [u8],
    file: &'a str,
    pos: usize,
    end: usize,
}

fn is_blank(b: u8) -> bool {
    matches!(b, b' ' | b'\t' | b'\r')
}

fn fail(file: &str, code: craft_api::diag::Code, msg: &str, start: usize, end: usize) -> Bad {
    Bad {
        diag: Diagnostic::new(code, msg).at(Span::from_range(start, end).loc(file)),
        at: start,
    }
}

/// The end of the backslash-newline continuation at `i` (a backslash), if there is one,
/// after the blanks that follow it. A continuation is also a word separator.
pub(super) fn continuation(src: &[u8], i: usize, end: usize) -> Option<usize> {
    let mut j = match (src.get(i + 1), src.get(i + 2)) {
        (Some(b'\n'), _) if i + 1 < end => i + 2,
        (Some(b'\r'), Some(b'\n')) if i + 2 < end => i + 3,
        _ => return None,
    };
    while j < end && is_blank(src[j]) && src[j] != b'\r' {
        j += 1;
    }
    Some(j)
}

/// Where `skip_*` look for the close of a delimiter: the range and the file for errors.
struct Ctx<'a> {
    src: &'a [u8],
    file: &'a str,
    end: usize,
}

impl Ctx<'_> {
    fn too_deep(&self, at: usize) -> Bad {
        fail(
            self.file,
            SDC0009,
            "brackets and braces are nested too deep",
            at,
            at + 1,
        )
    }

    /// `start` is at `{`. Returns the offset after the matching `}`.
    fn braced(&self, start: usize, depth: usize) -> Result<usize, Bad> {
        let mut open = 1usize;
        let mut i = start + 1;
        if depth + 1 > MAX_DEPTH {
            return Err(self.too_deep(start));
        }
        while i < self.end {
            match self.src[i] {
                b'\\' => i += 1,
                b'{' => {
                    open += 1;
                    if depth + open > MAX_DEPTH {
                        return Err(self.too_deep(i));
                    }
                }
                b'}' => {
                    open -= 1;
                    if open == 0 {
                        return Ok(i + 1);
                    }
                }
                _ => {}
            }
            i += 1;
        }
        Err(fail(self.file, SDC0001, "unclosed brace", start, start + 1))
    }

    /// `start` is at `"`. Returns the offset after the closing quote.
    fn quoted(&self, start: usize, depth: usize) -> Result<usize, Bad> {
        let mut i = start + 1;
        while i < self.end {
            match self.src[i] {
                b'\\' => i += 1,
                b'[' => {
                    i = self.bracket(i, depth)?;
                    continue;
                }
                b'"' => return Ok(i + 1),
                _ => {}
            }
            i += 1;
        }
        Err(fail(self.file, SDC0001, "unclosed quote", start, start + 1))
    }

    /// `start` is at `[`. Returns the offset after the matching `]`.
    fn bracket(&self, start: usize, depth: usize) -> Result<usize, Bad> {
        if depth + 1 > MAX_DEPTH {
            return Err(self.too_deep(start));
        }
        let mut i = start + 1;
        let mut word_start = true;
        while i < self.end {
            let b = self.src[i];
            match b {
                b'\\' => {
                    if let Some(next) = continuation(self.src, i, self.end) {
                        i = next;
                        word_start = true;
                    } else {
                        i += 2;
                        word_start = false;
                    }
                    continue;
                }
                b'[' => {
                    i = self.bracket(i, depth + 1)?;
                    word_start = false;
                    continue;
                }
                b'{' if word_start => {
                    i = self.braced(i, depth + 1)?;
                    word_start = false;
                    continue;
                }
                b'"' if word_start => {
                    i = self.quoted(i, depth + 1)?;
                    word_start = false;
                    continue;
                }
                b']' => return Ok(i + 1),
                _ => {}
            }
            word_start = is_blank(b) || matches!(b, b'\n' | b';');
            i += 1;
        }
        Err(fail(
            self.file,
            SDC0001,
            "unclosed bracket",
            start,
            start + 1,
        ))
    }
}

impl<'a> Scanner<'a> {
    /// A scanner over `src[start..end]`. Offsets stay absolute in `src`.
    pub(crate) fn new(src: &'a [u8], file: &'a str, start: usize, end: usize) -> Self {
        Self {
            src,
            file,
            pos: start,
            end,
        }
    }

    fn ctx(&self) -> Ctx<'a> {
        Ctx {
            src: self.src,
            file: self.file,
            end: self.end,
        }
    }

    /// Whether `i` ends a word.
    fn boundary(&self, i: usize) -> bool {
        i >= self.end || is_blank(self.src[i]) || matches!(self.src[i], b'\n' | b';') || {
            self.src[i] == b'\\' && continuation(self.src, i, self.end).is_some()
        }
    }

    /// The next command, or `None` at the end.
    ///
    /// After an error the scanner resumes at the next newline or `;` after the place the
    /// error started, so one bad command does not hide the rest.
    ///
    /// `depth` is the number of delimiters already open around this range.
    pub(crate) fn next_command(&mut self, depth: usize) -> Result<Option<RawCommand>, Diagnostic> {
        match self.scan_command(depth) {
            Ok(c) => Ok(c),
            Err(bad) => {
                self.pos = self.resume(bad.at);
                Err(bad.diag)
            }
        }
    }

    /// The offset after the next newline or `;` at or after `from`.
    fn resume(&self, from: usize) -> usize {
        let mut i = from;
        while i < self.end {
            match self.src[i] {
                b'\\' => match continuation(self.src, i, self.end) {
                    Some(next) => {
                        i = next;
                        continue;
                    }
                    None => i += 1,
                },
                b'\n' | b';' => return i + 1,
                _ => {}
            }
            i += 1;
        }
        self.end
    }

    fn scan_command(&mut self, depth: usize) -> Result<Option<RawCommand>, Bad> {
        let ctx = self.ctx();
        let mut words: Vec<RawWord> = Vec::new();
        loop {
            // Skip blanks and continuations; newlines and `;` between commands.
            while self.pos < self.end {
                let b = self.src[self.pos];
                if is_blank(b) {
                    self.pos += 1;
                } else if b == b'\\' {
                    match continuation(self.src, self.pos, self.end) {
                        Some(next) => self.pos = next,
                        None => break,
                    }
                } else if matches!(b, b'\n' | b';') {
                    self.pos += 1;
                    if !words.is_empty() {
                        return Ok(Some(finish(words)));
                    }
                } else {
                    break;
                }
            }
            if self.pos >= self.end {
                return Ok((!words.is_empty()).then(|| finish(words)));
            }
            let start = self.pos;
            let b = self.src[start];
            if b == b'#' && words.is_empty() {
                self.comment();
                continue;
            }
            let (kind, end) = match b {
                b'{' => (Kind::Braced, ctx.braced(start, depth)?),
                b'"' => (Kind::Quoted, ctx.quoted(start, depth)?),
                _ => (Kind::Bare, self.bare(start, depth)?),
            };
            if kind != Kind::Bare && !self.boundary(end) {
                let msg = if kind == Kind::Braced {
                    "text after a closing brace"
                } else {
                    "text after a closing quote"
                };
                let mut bad = fail(self.file, SDC0001, msg, start, end);
                bad.at = end;
                return Err(bad);
            }
            words.push(RawWord { kind, start, end });
            self.pos = end;
        }
    }

    /// Skips a comment: to the end of the line; a backslash-newline continues it.
    fn comment(&mut self) {
        while self.pos < self.end && self.src[self.pos] != b'\n' {
            if self.src[self.pos] == b'\\' {
                self.pos = continuation(self.src, self.pos, self.end).unwrap_or(self.pos + 2);
            } else {
                self.pos += 1;
            }
        }
        self.pos = self.pos.min(self.end);
    }

    fn bare(&self, start: usize, depth: usize) -> Result<usize, Bad> {
        let ctx = self.ctx();
        let mut i = start;
        while !self.boundary(i) {
            match self.src[i] {
                b'\\' => i += 2,
                b'[' => i = ctx.bracket(i, depth)?,
                _ => i += 1,
            }
        }
        Ok(i.min(self.end))
    }
}

fn finish(words: Vec<RawWord>) -> RawCommand {
    let start = words[0].start;
    let end = words[words.len() - 1].end;
    RawCommand { words, start, end }
}

/// The offset after the `]` that matches the `[` at `start`, scanning `src[..end]`.
pub(super) fn bracket_end(
    src: &[u8],
    file: &str,
    start: usize,
    end: usize,
    depth: usize,
) -> Result<usize, Diagnostic> {
    Ctx { src, file, end }
        .bracket(start, depth)
        .map_err(|bad| bad.diag)
}

/// The offset after the `}` that matches the `{` at `start`, scanning `src[..end]`.
pub(super) fn braced_end(
    src: &[u8],
    file: &str,
    start: usize,
    end: usize,
    depth: usize,
) -> Result<usize, Diagnostic> {
    Ctx { src, file, end }
        .braced(start, depth)
        .map_err(|bad| bad.diag)
}
