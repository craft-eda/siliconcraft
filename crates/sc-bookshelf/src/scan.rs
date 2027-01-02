//! A pull scanner that turns Bookshelf text into tokens with spans.
//!
//! Bookshelf is line based. Tokens are separated by blanks. `#` starts a comment that runs to
//! the end of the line. `:` is its own token. Each line end is a token, so readers can tell
//! the lines apart.

use craft_api::diag::Diagnostic;

use crate::codes::BKS0001;
use craft_format::Span;

/// The kind of a token.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    /// A run of bytes up to a blank, `:`, `#` or the line end.
    Word,
    /// `:`.
    Colon,
    /// The end of a line.
    Eol,
}

/// A token and where it is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Tok {
    /// The token kind.
    pub kind: Kind,
    /// Start offset in bytes.
    pub start: usize,
    /// End offset in bytes (exclusive).
    pub end: usize,
}

impl Tok {
    /// The span of the token.
    #[must_use]
    pub fn span(self) -> Span {
        Span::from_range(self.start, self.end)
    }
}

/// A pull scanner.
pub struct Scanner<'a> {
    src: &'a [u8],
    file: &'a str,
    pos: usize,
}

/// True for the blanks between tokens.
fn is_blank(b: u8) -> bool {
    matches!(b, b' ' | b'\t' | b'\r' | 0x0b | 0x0c)
}

impl<'a> Scanner<'a> {
    /// A scanner at the start of `src`. `file` names the input in diagnostics.
    #[must_use]
    pub fn new(src: &'a [u8], file: &'a str) -> Self {
        Self { src, file, pos: 0 }
    }

    /// The bytes of a token.
    #[must_use]
    pub fn bytes(&self, t: Tok) -> &'a [u8] {
        &self.src[t.start..t.end]
    }

    /// The next token, or `None` at the end of the input.
    ///
    /// # Errors
    ///
    /// `BKS0001` for a control byte, such as NUL, inside a word.
    pub fn next_tok(&mut self) -> Result<Option<Tok>, Diagnostic> {
        let src = self.src;
        while self.pos < src.len() && is_blank(src[self.pos]) {
            self.pos += 1;
        }
        if src.get(self.pos) == Some(&b'#') {
            while self.pos < src.len() && src[self.pos] != b'\n' {
                self.pos += 1;
            }
        }
        let Some(&b) = src.get(self.pos) else {
            return Ok(None);
        };
        let start = self.pos;
        let kind = match b {
            b'\n' => {
                self.pos += 1;
                Kind::Eol
            }
            b':' => {
                self.pos += 1;
                Kind::Colon
            }
            _ => {
                while let Some(&c) = src.get(self.pos) {
                    if is_blank(c) || matches!(c, b':' | b'#' | b'\n') {
                        break;
                    }
                    if c < 0x20 || c == 0x7f {
                        return Err(Diagnostic::new(
                            BKS0001,
                            format!("control byte 0x{c:02x} in the input"),
                        )
                        .at(Span::from_range(self.pos, self.pos + 1).loc(self.file)));
                    }
                    self.pos += 1;
                }
                Kind::Word
            }
        };
        Ok(Some(Tok {
            kind,
            start,
            end: self.pos,
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn all(src: &str) -> Vec<(Kind, String)> {
        let mut sc = Scanner::new(src.as_bytes(), "t");
        let mut v = Vec::new();
        while let Some(t) = sc.next_tok().unwrap() {
            v.push((t.kind, String::from_utf8_lossy(sc.bytes(t)).into_owned()));
        }
        v
    }

    #[test]
    fn splits_words_colons_and_lines() {
        let t = all("a b:c # x\n\nd\r\n");
        let kinds: Vec<_> = t.iter().map(|(k, _)| *k).collect();
        assert_eq!(
            kinds,
            [
                Kind::Word,
                Kind::Word,
                Kind::Colon,
                Kind::Word,
                Kind::Eol,
                Kind::Eol,
                Kind::Word,
                Kind::Eol
            ]
        );
        assert_eq!(t[3].1, "c");
    }

    #[test]
    fn a_comment_ends_a_word() {
        let t = all("a#b\nc");
        assert_eq!(t[0].1, "a");
        assert_eq!(t[1].0, Kind::Eol);
    }

    #[test]
    fn a_nul_byte_is_an_error_with_a_span() {
        let mut sc = Scanner::new(b"ab\0cd", "t");
        let d = sc.next_tok().unwrap_err();
        assert_eq!(d.code(), BKS0001);
        assert_eq!(d.locations, vec![Span { start: 2, end: 3 }.loc("t")]);
    }
}
