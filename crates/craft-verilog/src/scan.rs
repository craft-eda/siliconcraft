//! The Verilog scanner: bytes to tokens with spans.
//!
//! Comments and attributes (`(* ... *)`) never become tokens; the spans of attributes are
//! returned beside the tokens. A `` `timescale `` or a directive that the reader rejects takes
//! the rest of its line as one opaque token (a trailing backslash continues the line); an
//! attribute on that line is still returned. A leading UTF-8 byte order mark is skipped.
//! Escaped identifiers must be valid UTF-8.

use craft_api::diag::Diagnostic;

use crate::codes::VLG0001;
use crate::constructs::CONSTRUCTS;
use craft_format::Span;
use craft_format::coverage::{Support, lookup};

/// The kind of a token.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    /// A simple identifier or keyword.
    Ident,
    /// An escaped identifier; the span includes the backslash.
    Escaped,
    /// A decimal integer: digits and `_`.
    Number,
    /// A real number.
    Real,
    /// A base and digits such as `'b10xz`; the span covers the whole token.
    Based,
    /// `'0`, `'1`, `'x` or `'z`.
    Unbased,
    /// A string; the span includes the quotes.
    Str,
    /// A compiler directive; the span includes the backtick.
    Directive,
    /// One other byte.
    Punct(u8),
}

/// A token and where it is: 24 bytes, with 64-bit offsets, so an input may be longer than
/// 4 GiB.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Tok {
    /// The token kind.
    pub kind: Kind,
    /// Start offset in bytes.
    start: usize,
    /// End offset in bytes (exclusive).
    end: usize,
}

impl Tok {
    fn new(kind: Kind, start: usize, end: usize) -> Self {
        Self {
            kind,
            start,
            end: end.max(start),
        }
    }

    /// Start offset in bytes.
    #[must_use]
    pub fn start(self) -> usize {
        self.start
    }

    /// End offset in bytes (exclusive).
    #[must_use]
    pub fn end(self) -> usize {
        self.end
    }

    /// The span of the token.
    #[must_use]
    pub fn span(self) -> Span {
        Span::from_range(self.start(), self.end())
    }
}

/// The result of scanning a file.
#[derive(Debug, Default)]
pub struct Scanned {
    /// The tokens.
    pub toks: Vec<Tok>,
    /// The attribute instances that were skipped.
    pub attributes: Vec<Span>,
}

/// True for the bytes that end an escaped identifier: ASCII white space.
#[must_use]
pub fn ends_escaped(b: u8) -> bool {
    b.is_ascii_whitespace()
}

fn err(file: &str, start: usize, end: usize, msg: &str) -> Diagnostic {
    Diagnostic::new(VLG0001, msg).at(Span::from_range(start, end).loc(file))
}

fn is_ident_start(b: u8) -> bool {
    b.is_ascii_alphabetic() || b == b'_'
}

fn is_ident(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_' || b == b'$'
}

/// Scans `src`. `file` names the input in diagnostics.
///
/// # Errors
///
/// `VLG0001` for an unclosed comment, string or attribute, an escaped identifier that is
/// empty or not UTF-8, a based number without digits, or a byte that starts no token.
pub fn scan(src: &[u8], file: &str) -> Result<Scanned, Diagnostic> {
    let mut out = Scanned::default();
    let mut s = Scanner::new(src, file);
    while let Some(t) = s.next_tok(&mut out.attributes)? {
        out.toks.push(t);
    }
    Ok(out)
}

/// A scanner that gives one token at a time, so a reader can hold the tokens of one module
/// only. It gives the same tokens, attributes and first error as [`scan`].
#[derive(Clone, Debug)]
pub(crate) struct Scanner<'a> {
    src: &'a [u8],
    file: &'a str,
    i: usize,
}

impl<'a> Scanner<'a> {
    /// A scanner at the start of `src`, after a byte order mark. `file` names the input in
    /// diagnostics.
    #[must_use]
    /// A scanner of `src` from byte `i`, where a token starts. `file` names the input in
    /// diagnostics.
    pub(crate) fn at(src: &'a [u8], file: &'a str, i: usize) -> Self {
        if i == 0 {
            return Self::new(src, file);
        }
        Self { src, file, i }
    }

    pub(crate) fn new(src: &'a [u8], file: &'a str) -> Self {
        let i = if src.starts_with(b"\xEF\xBB\xBF") {
            3
        } else {
            0
        };
        Self { src, file, i }
    }

    /// The next token, or `None` at the end. The spans of attributes skipped on the way are
    /// pushed to `attributes`. After an error the scanner should not be used again.
    ///
    /// # Errors
    ///
    /// As [`scan`].
    #[allow(
        clippy::too_many_lines,
        reason = "one match over the first byte of a token"
    )]
    pub(crate) fn next_tok(
        &mut self,
        attributes: &mut Vec<Span>,
    ) -> Result<Option<Tok>, Diagnostic> {
        let (src, file) = (self.src, self.file);
        let mut i = self.i;
        let r = loop {
            if i >= src.len() {
                break Ok(None);
            }
            let b = src[i];
            let start = i;
            if b.is_ascii_whitespace() {
                i += 1;
                continue;
            }
            if b == b'/' && src.get(i + 1) == Some(&b'/') {
                while i < src.len() && src[i] != b'\n' {
                    i += 1;
                }
                continue;
            }
            if b == b'/' && src.get(i + 1) == Some(&b'*') {
                let Some(close) = find(src, i + 2, *b"*/") else {
                    return Err(err(file, start, src.len(), "comment is not closed"));
                };
                i = close + 2;
                continue;
            }
            if b == b'(' && src.get(i + 1) == Some(&b'*') && src.get(i + 2) != Some(&b')') {
                let Some(close) = attribute_end(src, i + 2) else {
                    return Err(err(file, start, src.len(), "attribute is not closed"));
                };
                i = close + 2;
                attributes.push(Span::from_range(start, i));
                continue;
            }
            let kind = match b {
                b'\\' => {
                    i += 1;
                    while i < src.len() && !ends_escaped(src[i]) {
                        i += 1;
                    }
                    if i == start + 1 {
                        return Err(err(file, start, i, "escaped identifier is empty"));
                    }
                    if std::str::from_utf8(&src[start + 1..i]).is_err() {
                        return Err(err(file, start, i, "escaped identifier is not valid UTF-8"));
                    }
                    Kind::Escaped
                }
                b'"' => {
                    i += 1;
                    loop {
                        match src.get(i) {
                            None => {
                                return Err(err(file, start, src.len(), "string is not closed"));
                            }
                            Some(b'"') => break,
                            Some(b'\\') => i += 2,
                            Some(_) => i += 1,
                        }
                    }
                    i += 1;
                    Kind::Str
                }
                b'`' => {
                    i += 1;
                    let name = i;
                    while i < src.len() && is_ident(src[i]) {
                        i += 1;
                    }
                    if i == name {
                        return Err(err(file, start, i, "directive has no name"));
                    }
                    let full = std::str::from_utf8(&src[start..i]).unwrap_or("`");
                    if full == "`timescale"
                        || lookup(CONSTRUCTS, "directive", full)
                            .is_some_and(|c| c.support == Support::Error)
                    {
                        let mut comment = false;
                        while i < src.len() && src[i] != b'\n' {
                            // The line is opaque, but an attribute in it is still seen (a
                            // power intent attribute must not go unseen), unless a `//`
                            // comment has started.
                            if src[i] == b'/' && src.get(i + 1) == Some(&b'/') {
                                comment = true;
                            }
                            if !comment
                                && src[i] == b'('
                                && src.get(i + 1) == Some(&b'*')
                                && src.get(i + 2) != Some(&b')')
                            {
                                let Some(close) = attribute_end(src, i + 2) else {
                                    return Err(err(file, i, src.len(), "attribute is not closed"));
                                };
                                attributes.push(Span::from_range(i, close + 2));
                                i = close + 2;
                                continue;
                            }
                            if src[i] == b'\\' && i + 1 < src.len() {
                                i += 1;
                                if src[i] == b'\r' && src.get(i + 1) == Some(&b'\n') {
                                    i += 1;
                                }
                            }
                            i += 1;
                        }
                        i = i.min(src.len());
                    }
                    Kind::Directive
                }
                b'\'' => {
                    i += 1;
                    let mut j = i;
                    if matches!(src.get(j), Some(b's' | b'S')) {
                        j += 1;
                    }
                    if matches!(
                        src.get(j),
                        Some(b'b' | b'B' | b'o' | b'O' | b'd' | b'D' | b'h' | b'H')
                    ) {
                        j += 1;
                        while j < src.len() && src[j].is_ascii_whitespace() {
                            j += 1;
                        }
                        let digits = j;
                        while j < src.len()
                            && (src[j].is_ascii_hexdigit()
                                || matches!(src[j], b'_' | b'x' | b'X' | b'z' | b'Z' | b'?'))
                        {
                            j += 1;
                        }
                        if j == digits {
                            return Err(err(file, start, j, "based number has no digits"));
                        }
                        i = j;
                        Kind::Based
                    } else if matches!(src.get(i), Some(b'0' | b'1' | b'x' | b'X' | b'z' | b'Z'))
                        && !src.get(i + 1).is_some_and(|&c| is_ident(c))
                    {
                        i += 1;
                        Kind::Unbased
                    } else {
                        return Err(err(file, start, i, "unexpected `'`"));
                    }
                }
                b'0'..=b'9' => {
                    digits(src, &mut i);
                    let mut real = false;
                    if src.get(i) == Some(&b'.') && src.get(i + 1).is_some_and(u8::is_ascii_digit) {
                        i += 1;
                        digits(src, &mut i);
                        real = true;
                    }
                    if matches!(src.get(i), Some(b'e' | b'E')) {
                        let mut j = i + 1;
                        if matches!(src.get(j), Some(b'+' | b'-')) {
                            j += 1;
                        }
                        if src.get(j).is_some_and(u8::is_ascii_digit) {
                            i = j;
                            digits(src, &mut i);
                            real = true;
                        }
                    }
                    if real { Kind::Real } else { Kind::Number }
                }
                _ if is_ident_start(b) => {
                    while i < src.len() && is_ident(src[i]) {
                        i += 1;
                    }
                    Kind::Ident
                }
                _ if b.is_ascii_graphic() => {
                    i += 1;
                    Kind::Punct(b)
                }
                _ => return Err(err(file, start, start + 1, "unexpected byte")),
            };
            break Ok(Some(Tok::new(kind, start, i)));
        };
        self.i = i;
        r
    }
}

/// The offset of the `*)` that closes an attribute whose body starts at `from`. A `*)` inside
/// a string does not close it.
fn attribute_end(src: &[u8], from: usize) -> Option<usize> {
    let mut i = from;
    while i < src.len() {
        match src[i] {
            b'"' => {
                i += 1;
                while i < src.len() && src[i] != b'"' {
                    i += if src[i] == b'\\' { 2 } else { 1 };
                }
            }
            b'*' if src.get(i + 1) == Some(&b')') => return Some(i),
            _ => {}
        }
        i += 1;
    }
    None
}

fn digits(src: &[u8], i: &mut usize) {
    while src
        .get(*i)
        .is_some_and(|&c| c.is_ascii_digit() || c == b'_')
    {
        *i += 1;
    }
}

fn find(src: &[u8], from: usize, pat: [u8; 2]) -> Option<usize> {
    src.get(from..)?
        .windows(2)
        .position(|w| w == pat)
        .map(|p| p + from)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn kinds(src: &str) -> Vec<(Kind, &str)> {
        let s = scan(src.as_bytes(), "t.v").unwrap();
        s.toks
            .iter()
            .map(|t| (t.kind, &src[t.start()..t.end()]))
            .collect()
    }

    #[test]
    fn comments_and_attributes_are_dropped() {
        let s = scan(b"a // x\n/* y */ (* keep *) b", "t.v").unwrap();
        assert_eq!(s.toks.len(), 2);
        assert_eq!(s.attributes, [Span { start: 15, end: 25 }]);
    }

    #[test]
    fn numbers_and_literals() {
        assert_eq!(
            kinds("4'b10xz 8'hA_5 'sd3 '0 12 1.5 1e3 \"s\""),
            [
                (Kind::Number, "4"),
                (Kind::Based, "'b10xz"),
                (Kind::Number, "8"),
                (Kind::Based, "'hA_5"),
                (Kind::Based, "'sd3"),
                (Kind::Unbased, "'0"),
                (Kind::Number, "12"),
                (Kind::Real, "1.5"),
                (Kind::Real, "1e3"),
                (Kind::Str, "\"s\""),
            ]
        );
    }

    #[test]
    fn escaped_identifier_ends_at_space() {
        assert_eq!(
            kinds("\\a[0] b"),
            [(Kind::Escaped, "\\a[0]"), (Kind::Ident, "b")]
        );
    }

    #[test]
    fn timescale_takes_the_line() {
        let t = kinds("`timescale 1ns/1ps\nmodule");
        assert_eq!(t[0], (Kind::Directive, "`timescale 1ns/1ps"));
        assert_eq!(t.len(), 2);
    }

    #[test]
    fn crlf_continues_a_directive_line() {
        let t = kinds("`timescale 1ns \\\r\n/1ps\r\nmodule");
        assert_eq!(t.len(), 2, "{t:?}");
        assert_eq!(t[1], (Kind::Ident, "module"));
    }

    #[test]
    fn bom_is_skipped_and_rejected_directives_take_the_line() {
        let s = scan(b"\xEF\xBB\xBFa", "t.v").unwrap();
        assert_eq!(s.toks[0].start(), 3);
        let t = kinds("`define X \"open\nb");
        assert_eq!(
            t,
            [(Kind::Directive, "`define X \"open"), (Kind::Ident, "b")]
        );
        let t = kinds("`define X 1 \\\n 2\nb");
        assert_eq!(t.len(), 2);
    }

    #[test]
    fn attribute_ends_outside_strings() {
        let s = scan(b"(* a = \"*)\" *) b", "t.v").unwrap();
        assert_eq!(s.toks.len(), 1);
        assert_eq!(s.attributes, [Span { start: 0, end: 14 }]);
    }

    #[test]
    fn unclosed_things_are_syntax_errors() {
        for src in ["/* x", "(* x", "\"x", "`", "\\ a", "4'b", "'"] {
            let d = scan(src.as_bytes(), "t.v").unwrap_err();
            assert_eq!(d.code(), VLG0001, "{src}");
        }
    }
}
