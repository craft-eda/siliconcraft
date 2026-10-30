//! The lexer of the Word IR text form. It reads one line at a time and has no state between
//! lines. Tokens are the forms of the lexical table of the format page.

use sc_api::diag::Code;

use crate::ast::Span;
use crate::codes::{EQV0202, EQV0206};

/// The largest width of a type `iN`.
pub const MAX_WIDTH: u32 = 1 << 24;

/// A failure to read a token: the code, the message and the place.
#[derive(Clone, Debug)]
pub struct Fail {
    /// The code to raise.
    pub code: Code,
    /// What was expected or found.
    pub message: String,
    /// Where.
    pub span: Span,
}

/// The offset `n` as `u32`. A text is at most 2^26 bytes, so the conversion cannot fail for
/// texts the parser accepts; it saturates for any other.
#[must_use]
pub fn off(n: usize) -> u32 {
    u32::try_from(n).unwrap_or(u32::MAX)
}

/// A position in one line of the text.
#[derive(Clone, Debug)]
pub struct Cursor<'a> {
    text: &'a str,
    pos: usize,
    end: usize,
}

impl<'a> Cursor<'a> {
    /// A cursor over `text[start..end]`, `end` being the offset of the line end.
    #[must_use]
    pub fn new(text: &'a str, start: usize, end: usize) -> Self {
        Cursor {
            text,
            pos: start,
            end,
        }
    }

    /// The offset of the cursor in the text.
    #[must_use]
    pub fn pos(&self) -> usize {
        self.pos
    }

    /// The text of the line from the cursor to its end.
    #[must_use]
    pub fn rest(&self) -> &'a str {
        self.text.get(self.pos..self.end).unwrap_or("")
    }

    /// True if the whole line is read.
    #[must_use]
    pub fn at_end(&self) -> bool {
        self.pos >= self.end
    }

    /// The next byte, if any.
    #[must_use]
    pub fn peek(&self) -> Option<u8> {
        if self.at_end() {
            None
        } else {
            self.text.as_bytes().get(self.pos).copied()
        }
    }

    /// The span of the next character (the line end if the line is read).
    #[must_use]
    pub fn here(&self) -> Span {
        let n = self.rest().chars().next().map_or(1, char::len_utf8);
        Span {
            start: off(self.pos),
            end: off(self.pos + n),
        }
    }

    /// A syntax failure at the cursor.
    #[must_use]
    pub fn fail(&self, message: impl Into<String>) -> Fail {
        Fail {
            code: EQV0202,
            message: message.into(),
            span: self.here(),
        }
    }

    /// A syntax failure over `start..self.pos`.
    fn fail_since(&self, start: usize, message: impl Into<String>) -> Fail {
        Fail {
            code: EQV0202,
            message: message.into(),
            span: Span {
                start: off(start),
                end: off(self.pos.max(start + 1)),
            },
        }
    }

    /// Reads `lit` if the line continues with it.
    pub fn eat(&mut self, lit: &str) -> bool {
        if self.rest().starts_with(lit) {
            self.pos += lit.len();
            true
        } else {
            false
        }
    }

    /// Moves the cursor back by `n` bytes, not before the start of the text.
    pub fn back(&mut self, n: usize) {
        self.pos = self.pos.saturating_sub(n);
    }

    /// Reads `lit` or fails.
    ///
    /// # Errors
    ///
    /// `EQV0202` if the line does not continue with `lit`.
    pub fn expect(&mut self, lit: &str) -> Result<(), Fail> {
        if self.eat(lit) {
            Ok(())
        } else {
            Err(self.fail(format!("expected `{}`", lit.escape_debug())))
        }
    }

    /// Fails unless the line is read.
    ///
    /// # Errors
    ///
    /// `EQV0202` if text is left on the line.
    pub fn expect_end(&mut self) -> Result<(), Fail> {
        if self.at_end() {
            Ok(())
        } else {
            Err(self.fail("expected the end of the line"))
        }
    }

    /// Reads a word, `[A-Za-z_][A-Za-z0-9_.]*`.
    pub fn word(&mut self) -> Option<(&'a str, Span)> {
        let start = self.pos;
        let b = self.rest().as_bytes();
        let first = *b.first()?;
        if !(first.is_ascii_alphabetic() || first == b'_') {
            return None;
        }
        let n = b
            .iter()
            .position(|c| !(c.is_ascii_alphanumeric() || *c == b'_' || *c == b'.'))
            .unwrap_or(b.len());
        self.pos += n;
        let w = self.text.get(start..self.pos)?;
        Some((
            w,
            Span {
                start: off(start),
                end: off(self.pos),
            },
        ))
    }

    /// Reads a decimal number: digits without a leading zero, at most 4294967295.
    ///
    /// # Errors
    ///
    /// `EQV0202` for no digit, a leading zero or a number above the maximum.
    pub fn dec(&mut self, what: &str) -> Result<u32, Fail> {
        let start = self.pos;
        let b = self.rest().as_bytes();
        let n = b
            .iter()
            .position(|c| !c.is_ascii_digit())
            .unwrap_or(b.len());
        if n == 0 {
            return Err(self.fail(format!("expected a decimal number for {what}")));
        }
        self.pos += n;
        if n > 1 && b.first() == Some(&b'0') {
            return Err(self.fail_since(start, format!("{what}: a leading zero")));
        }
        let digits = self.text.get(start..self.pos).unwrap_or("");
        digits
            .parse::<u32>()
            .map_err(|_| self.fail_since(start, format!("{what}: a number above 4294967295")))
    }

    /// Reads a type `iN`.
    ///
    /// # Errors
    ///
    /// `EQV0202` if the token is not `i` and a decimal, `EQV0206` if the width is outside 1 to
    /// 2^24.
    pub fn ty(&mut self) -> Result<(u32, Span), Fail> {
        let start = self.pos;
        if !self.eat("i") {
            return Err(self.fail("expected a type `iN`"));
        }
        let width = self.dec("a type width")?;
        let span = Span {
            start: off(start),
            end: off(self.pos),
        };
        if width == 0 || width > MAX_WIDTH {
            return Err(Fail {
                code: EQV0206,
                message: format!("the type width {width} is outside 1 to {MAX_WIDTH}"),
                span,
            });
        }
        Ok((width, span))
    }

    /// Reads a hex constant `0x...`: lower-case digits without a leading zero. Returns the
    /// digits after the `0x`.
    ///
    /// # Errors
    ///
    /// `EQV0202` if the token has another form.
    pub fn hex(&mut self) -> Result<&'a str, Fail> {
        if !self.eat("0x") {
            return Err(self.fail("expected a hex constant `0x...`"));
        }
        let start = self.pos;
        let b = self.rest().as_bytes();
        let n = b
            .iter()
            .position(|c| !matches!(c, b'0'..=b'9' | b'a'..=b'f'))
            .unwrap_or(b.len());
        if n == 0 {
            return Err(self.fail("expected a lower-case hex digit"));
        }
        self.pos += n;
        if n > 1 && b.first() == Some(&b'0') {
            return Err(self.fail_since(start, "a hex constant with a leading zero"));
        }
        Ok(self.text.get(start..self.pos).unwrap_or(""))
    }

    /// Reads a value, `%` and `[A-Za-z0-9_.]+`. Returns the name without the `%`.
    ///
    /// # Errors
    ///
    /// `EQV0202` if the token has another form.
    pub fn value(&mut self) -> Result<(&'a str, Span), Fail> {
        let start = self.pos;
        if !self.eat("%") {
            return Err(self.fail("expected a value `%name`"));
        }
        let b = self.rest().as_bytes();
        let n = b
            .iter()
            .position(|c| !(c.is_ascii_alphanumeric() || *c == b'_' || *c == b'.'))
            .unwrap_or(b.len());
        if n == 0 {
            return Err(self.fail("expected a value name after `%`"));
        }
        self.pos += n;
        let name = self.text.get(start + 1..self.pos).unwrap_or("");
        Ok((
            name,
            Span {
                start: off(start),
                end: off(self.pos),
            },
        ))
    }

    /// Reads a string and decodes its escapes.
    ///
    /// # Errors
    ///
    /// `EQV0202` for a missing quote, a raw control byte or an escape that the page does not
    /// list.
    pub fn string(&mut self) -> Result<(String, Span), Fail> {
        let start = self.pos;
        if !self.eat("\"") {
            return Err(self.fail("expected a string"));
        }
        let mut out = String::new();
        loop {
            let Some(c) = self.rest().chars().next() else {
                return Err(self.fail_since(start, "a string without a closing quote"));
            };
            match c {
                '"' => {
                    self.pos += 1;
                    break;
                }
                '\\' => {
                    let esc = self.pos;
                    self.pos += 1;
                    out.push(self.escape(esc)?);
                }
                c if c.is_ascii_control() => {
                    return Err(self.fail(format!(
                        "a raw control byte 0x{:02x} in a string",
                        u32::from(c)
                    )));
                }
                c => {
                    out.push(c);
                    self.pos += c.len_utf8();
                }
            }
        }
        Ok((
            out,
            Span {
                start: off(start),
                end: off(self.pos),
            },
        ))
    }

    /// Reads the part of an escape after the backslash.
    #[allow(clippy::many_single_char_names)]
    fn escape(&mut self, start: usize) -> Result<char, Fail> {
        let Some(c) = self.rest().chars().next() else {
            return Err(self.fail_since(start, "a string ends in a backslash"));
        };
        match c {
            '"' | '\\' => {
                self.pos += 1;
                Ok(c)
            }
            'n' => {
                self.pos += 1;
                Ok('\n')
            }
            'x' => {
                self.pos += 1;
                let b = self.rest().as_bytes();
                let digit = |i: usize| -> Option<u32> {
                    match b.get(i)? {
                        d @ b'0'..=b'9' => Some(u32::from(d - b'0')),
                        d @ b'a'..=b'f' => Some(u32::from(d - b'a') + 10),
                        _ => None,
                    }
                };
                let (Some(h), Some(l)) = (digit(0), digit(1)) else {
                    return Err(self.fail_since(start, "`\\x` needs two lower-case hex digits"));
                };
                self.pos += 2;
                let v = h * 16 + l;
                if v == 0x0a || !(v <= 0x1f || v == 0x7f) {
                    return Err(self.fail_since(
                        start,
                        format!("`\\x{v:02x}` is not an escape of a control byte"),
                    ));
                }
                char::from_u32(v).ok_or_else(|| self.fail_since(start, "a bad escape"))
            }
            _ => {
                self.pos += c.len_utf8();
                Err(self.fail_since(start, format!("the escape `\\{c}` is not in the page")))
            }
        }
    }
}
