//! A pull scanner that turns DEF text into tokens with spans.
//!
//! Tokens are separated by whitespace. `#` at the start of a token starts a comment that runs
//! to the end of the line; inside a token it is an ordinary character. A backslash escapes the
//! next byte, so `a\;b` is one token. A double-quoted string is one token and `\"` does not end
//! it. `;` ends a word and is its own token, also when it is glued to the end of a word or a
//! string. The statement markers `-` and `+` and the parentheses are ordinary words: the
//! reader tells them apart by their text. A parenthesis at the start of a word is split off, and
//! so is a final `)` that closes no `(` of the word, so `(IN SD)` reads as `(` `IN` `SD` `)`
//! (the reference writes some examples so and asks for a space only inside a point, Preface
//! p. 9); `a(1)` stays one word.

use craft_api::diag::Diagnostic;

use crate::Span;
use crate::codes::DEF0001;

/// The kind of a token.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    /// A run of non-space bytes up to whitespace or an unescaped `;`.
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

    /// Goes on from `pos`, as if the text before it were read.
    pub(crate) fn seek(&mut self, pos: usize) {
        self.pos = pos.min(self.src.len());
        self.peeked = None;
    }

    /// Where the next token is looked for, when none is looked at already.
    pub(crate) fn rest(&self) -> Option<usize> {
        self.peeked.is_none().then_some(self.pos)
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

    /// The bytes of a token. A string is returned without its quotes and still escaped.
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
    /// `DEF0001` for a string that is not closed.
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
    /// `DEF0001` for a string that is not closed.
    pub fn next_tok(&mut self) -> Result<Option<Tok>, Diagnostic> {
        if let Some(t) = self.peeked.take() {
            return Ok(Some(t));
        }
        self.scan()
    }

    /// Skips raw text up to and including the next `;`, for statements whose body is free text
    /// (`HISTORY`). Returns the `;` token, or `None` at the end of the input.
    pub fn skip_to_semi(&mut self) -> Option<Tok> {
        self.peeked = None;
        let src = self.src;
        while self.pos < src.len() {
            match src[self.pos] {
                b'\\' => self.pos += 2,
                b';' => {
                    let start = self.pos;
                    self.pos += 1;
                    return Some(Tok {
                        kind: Kind::Semi,
                        start,
                        end: self.pos,
                    });
                }
                _ => self.pos += 1,
            }
        }
        self.pos = src.len();
        None
    }

    /// Skips raw text up to and including the word `ENDEXT`, for the free text of a `BEGINEXT`
    /// block. Returns the `ENDEXT` token, or `None` at the end of the input.
    pub fn skip_to_endext(&mut self) -> Option<Tok> {
        self.peeked = None;
        let src = self.src;
        let word = b"ENDEXT";
        let mut i = self.pos;
        while i + word.len() <= src.len() {
            let before = i == 0 || src[i - 1].is_ascii_whitespace();
            let after = src
                .get(i + word.len())
                .is_none_or(|b| b.is_ascii_whitespace() || *b == b';');
            if before && after && &src[i..i + word.len()] == word {
                self.pos = i + word.len();
                return Some(Tok {
                    kind: Kind::Word,
                    start: i,
                    end: self.pos,
                });
            }
            i += 1;
        }
        self.pos = src.len();
        None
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
                let mut i = start + 1;
                while i < src.len() && src[i] != b'"' {
                    i += if src[i] == b'\\' { 2 } else { 1 };
                }
                if i >= src.len() {
                    self.pos = src.len();
                    return Err(Diagnostic::new(DEF0001, "string is not closed")
                        .at(Span::from_range(start, src.len()).loc(self.file)));
                }
                self.pos = i + 1;
                Tok {
                    kind: Kind::Str,
                    start,
                    end: self.pos,
                }
            }
            b'(' | b')' => {
                // A parenthesis at the start of a word is a token of its own: `(IN` is `(` `IN`.
                self.pos += 1;
                Tok {
                    kind: Kind::Word,
                    start,
                    end: self.pos,
                }
            }
            _ => {
                while self.pos < src.len()
                    && !src[self.pos].is_ascii_whitespace()
                    && src[self.pos] != b';'
                {
                    self.pos += if src[self.pos] == b'\\' { 2 } else { 1 };
                }
                self.pos = self.pos.min(src.len());
                // A `)` that closes no `(` of the word ends it: `SI)` is `SI` `)`, `a(1)` stays.
                let w = &src[start..self.pos];
                if w.last() == Some(&b')') && w.len() > 1 && !w.ends_with(b"\\)") {
                    let balance = w.iter().fold(0_i64, |n, b| match b {
                        b'(' => n + 1,
                        b')' => n - 1,
                        _ => n,
                    });
                    if balance < 0 {
                        self.pos -= 1;
                    }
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
        let mut s = Scanner::new(src.as_bytes(), "t.def");
        let mut out = Vec::new();
        while let Some(t) = s.next_tok().unwrap() {
            out.push((t.kind, String::from_utf8_lossy(s.bytes(t)).into_owned()));
        }
        out
    }

    #[test]
    fn glued_semicolon_string_and_markers() {
        let t = all("BUSBITCHARS \"[]\"; # note ; here\n- a + PLACED ( 1 -2 ) N;");
        let words: Vec<_> = t.iter().map(|(k, s)| (*k, s.as_str())).collect();
        assert_eq!(
            words,
            vec![
                (Kind::Word, "BUSBITCHARS"),
                (Kind::Str, "[]"),
                (Kind::Semi, ";"),
                (Kind::Word, "-"),
                (Kind::Word, "a"),
                (Kind::Word, "+"),
                (Kind::Word, "PLACED"),
                (Kind::Word, "("),
                (Kind::Word, "1"),
                (Kind::Word, "-2"),
                (Kind::Word, ")"),
                (Kind::Word, "N"),
                (Kind::Semi, ";"),
            ]
        );
    }

    #[test]
    fn a_glued_parenthesis_is_a_token() {
        let t = all("(IN SD) (OUT QZ )\n)(x a(1) \\(b c\\)");
        let words: Vec<_> = t.iter().map(|(_, s)| s.as_str()).collect();
        assert_eq!(
            words,
            [
                "(", "IN", "SD", ")", "(", "OUT", "QZ", ")", ")", "(", "x", "a(1)", "\\(b", "c\\)"
            ]
        );
    }

    #[test]
    fn escapes_keep_the_token_together() {
        let t = all(r"a\[0\] b\;c \#d x#y");
        let words: Vec<_> = t.iter().map(|(_, s)| s.as_str()).collect();
        assert_eq!(words, [r"a\[0\]", r"b\;c", r"\#d", "x#y"]);
    }

    #[test]
    fn unclosed_string_spans_to_end() {
        let src = b"A \"abc";
        let mut s = Scanner::new(src, "t.def");
        s.next_tok().unwrap();
        let d = s.next_tok().unwrap_err();
        assert_eq!(d.code(), DEF0001);
        assert_eq!(
            d.locations,
            vec![craft_api::diag::Location::Span {
                file: "t.def".into(),
                start: 2,
                end: 6
            }]
        );
    }

    #[test]
    fn escaped_quote_does_not_end_a_string() {
        let t = all(r#"P "a \" b" ;"#);
        assert_eq!(t[1], (Kind::Str, r#"a \" b"#.to_owned()));
    }

    #[test]
    fn trailing_backslash_does_not_overrun() {
        assert_eq!(all("a\\").len(), 1);
        let mut s = Scanner::new(b"\"a\\", "t.def");
        assert!(s.next_tok().is_err());
    }

    #[test]
    fn raw_skips_find_their_terminator() {
        let mut s = Scanner::new(b"HISTORY a \"b ; c ;\nNEXT", "t.def");
        s.next_tok().unwrap();
        let t = s.skip_to_semi().unwrap();
        assert_eq!(t.start, 13);
        assert_eq!(s.next_tok().unwrap().map(|t| t.start), Some(15));
        let mut s = Scanner::new(b"BEGINEXT \"t\" x \" ENDEXT y ENDEXT END", "t.def");
        s.next_tok().unwrap();
        let t = s.skip_to_endext().unwrap();
        assert_eq!(t.start, 17);
    }
}
