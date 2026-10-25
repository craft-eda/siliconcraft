//! A pull scanner that turns LEF text into tokens with spans.
//!
//! Tokens are separated by whitespace. `#` starts a comment that runs to the end of the
//! line. A double-quoted string is one token. `;` is its own token, also when it is glued to
//! the end of a word or a string.

use sc_api::diag::{Code, Diagnostic};

use crate::Span;

/// Syntax error, including a block opener in the wrong context.
pub const LEF0001: Code = Code::new("LEF0001");

/// The kind of a token.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    /// A run of non-space bytes up to whitespace or `;`.
    Word,
    /// A double-quoted string; the span includes the quotes.
    Str,
    /// `;`.
    Semi,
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

/// A pull scanner with one token of lookahead.
pub struct Scanner<'a> {
    src: &'a [u8],
    file: &'a str,
    pos: usize,
    peeked: Option<Tok>,
}

impl<'a> Scanner<'a> {
    /// A scanner at the start of `src`. `file` names the input in diagnostics.
    #[must_use]
    pub fn new(src: &'a [u8], file: &'a str) -> Self {
        Self {
            src,
            file,
            pos: 0,
            peeked: None,
        }
    }

    /// The input length.
    #[must_use]
    pub fn len(&self) -> usize {
        self.src.len()
    }

    /// True for an empty input.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.src.is_empty()
    }

    /// The bytes of a token. A string is returned without its quotes.
    #[must_use]
    pub fn bytes(&self, t: Tok) -> &'a [u8] {
        match t.kind {
            Kind::Str => &self.src[t.start + 1..t.end - 1],
            _ => &self.src[t.start..t.end],
        }
    }

    /// The next token without consuming it.
    ///
    /// # Errors
    ///
    /// `LEF0001` for a string that is not closed.
    pub fn peek(&mut self) -> Result<Option<Tok>, Diagnostic> {
        if self.peeked.is_none() {
            self.peeked = self.scan()?;
        }
        Ok(self.peeked)
    }

    /// The next token.
    ///
    /// # Errors
    ///
    /// `LEF0001` for a string that is not closed.
    pub fn next_tok(&mut self) -> Result<Option<Tok>, Diagnostic> {
        if let Some(t) = self.peeked.take() {
            return Ok(Some(t));
        }
        self.scan()
    }

    fn scan(&mut self) -> Result<Option<Tok>, Diagnostic> {
        let src = self.src;
        loop {
            while self.pos < src.len() && src[self.pos].is_ascii_whitespace() {
                self.pos += 1;
            }
            if src.get(self.pos) == Some(&b'#') {
                while self.pos < src.len() && src[self.pos] != b'\n' {
                    self.pos += 1;
                }
                continue;
            }
            break;
        }
        let Some(&b) = src.get(self.pos) else {
            return Ok(None);
        };
        let start = self.pos;
        let tok = match b {
            b';' => {
                self.pos += 1;
                Tok {
                    kind: Kind::Semi,
                    start,
                    end: self.pos,
                }
            }
            b'"' => {
                let close = src[start + 1..].iter().position(|&c| c == b'"');
                let Some(close) = close else {
                    self.pos = src.len();
                    return Err(Diagnostic::error(LEF0001, "string is not closed")
                        .at(Span::from_range(start, src.len()).loc(self.file)));
                };
                self.pos = start + 1 + close + 1;
                Tok {
                    kind: Kind::Str,
                    start,
                    end: self.pos,
                }
            }
            _ => {
                while self.pos < src.len()
                    && !src[self.pos].is_ascii_whitespace()
                    && src[self.pos] != b';'
                {
                    self.pos += 1;
                }
                Tok {
                    kind: Kind::Word,
                    start,
                    end: self.pos,
                }
            }
        };
        Ok(Some(tok))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn all(src: &str) -> Vec<(Kind, String)> {
        let mut s = Scanner::new(src.as_bytes(), "t.lef");
        let mut out = Vec::new();
        while let Some(t) = s.next_tok().unwrap() {
            out.push((t.kind, String::from_utf8_lossy(s.bytes(t)).into_owned()));
        }
        out
    }

    #[test]
    fn glued_semicolon_and_string() {
        let t = all("BUSBITCHARS \"[]\"; # note ; here\nSIZE 1.0;");
        let words: Vec<_> = t.iter().map(|(k, s)| (*k, s.as_str())).collect();
        assert_eq!(
            words,
            vec![
                (Kind::Word, "BUSBITCHARS"),
                (Kind::Str, "[]"),
                (Kind::Semi, ";"),
                (Kind::Word, "SIZE"),
                (Kind::Word, "1.0"),
                (Kind::Semi, ";"),
            ]
        );
    }

    #[test]
    fn unclosed_string_spans_to_end() {
        let src = b"A \"abc";
        let mut s = Scanner::new(src, "t.lef");
        s.next_tok().unwrap();
        let d = s.next_tok().unwrap_err();
        assert_eq!(d.code, LEF0001);
        assert_eq!(
            d.locations,
            vec![sc_api::diag::Location::Span {
                file: "t.lef".into(),
                start: 2,
                end: 6
            }]
        );
    }

    #[test]
    fn comment_at_end_without_newline() {
        assert_eq!(all("A # x").len(), 1);
    }
}
