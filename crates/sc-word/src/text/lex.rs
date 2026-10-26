//! Tokens of the text form.

use super::{Span, TextError};
use crate::codes::WRD0201;

/// One token.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum Tok {
    /// A word such as `module`, `add` or `i8`. The text is in the source.
    Ident,
    /// `%name`. The name is the source text after the `%`.
    Value,
    /// `#k`.
    Region(u32),
    /// A quoted string, decoded.
    Str(String),
    /// A decimal number.
    Dec(u32),
    /// `0x` and its digits. The digits are the source text after the `0x`.
    Hex,
    Eq,
    Comma,
    Colon,
    LParen,
    RParen,
    LBrace,
    RBrace,
    DotDot,
    Newline,
    Eof,
}

/// A token and where it is.
#[derive(Clone, Debug)]
pub(super) struct Token {
    pub tok: Tok,
    pub span: Span,
    /// The number of spaces right before the token.
    pub gap: u32,
}

fn syntax(start: usize, end: usize, msg: impl Into<String>) -> TextError {
    TextError {
        code: WRD0201,
        span: Span::from_range(start, end),
        msg: msg.into(),
    }
}

fn no_leading_zero(digits: &str, start: usize, end: usize) -> Result<(), TextError> {
    if digits.len() > 1 && digits.starts_with('0') {
        Err(syntax(start, end, "a number has no leading zeros"))
    } else {
        Ok(())
    }
}

fn is_name_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_' || b == b'.'
}

/// The end of the run of bytes at `start` that satisfy `f`.
fn run(b: &[u8], start: usize, f: impl Fn(u8) -> bool) -> usize {
    let mut i = start;
    while i < b.len() && f(b[i]) {
        i += 1;
    }
    i
}

/// Splits `src` into tokens. The list ends with `Eof`.
///
/// # Errors
/// `WRD0201` for a stray character, a bad number, or a bad string.
pub(super) fn lex(src: &str) -> Result<Vec<Token>, TextError> {
    let b = src.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    let mut gap = 0u32;
    while i < b.len() {
        let c = b[i];
        let start = i;
        let tok = match c {
            b' ' => {
                i += 1;
                gap += 1;
                continue;
            }
            b'\n' => {
                i += 1;
                Tok::Newline
            }
            b'=' | b',' | b':' | b'(' | b')' | b'{' | b'}' => {
                i += 1;
                match c {
                    b'=' => Tok::Eq,
                    b',' => Tok::Comma,
                    b':' => Tok::Colon,
                    b'(' => Tok::LParen,
                    b')' => Tok::RParen,
                    b'{' => Tok::LBrace,
                    _ => Tok::RBrace,
                }
            }
            b'.' if b.get(i + 1) == Some(&b'.') => {
                i += 2;
                Tok::DotDot
            }
            b'"' => {
                let (s, end) = string(src, i)?;
                i = end;
                Tok::Str(s)
            }
            b'%' => {
                i = run(b, i + 1, is_name_byte);
                if i == start + 1 {
                    return Err(syntax(start, i, "a value name is missing after `%`"));
                }
                Tok::Value
            }
            b'#' => {
                i = run(b, i + 1, |x| x.is_ascii_digit());
                no_leading_zero(&src[start + 1..i], start, i)?;
                match src[start + 1..i].parse::<u32>() {
                    Ok(k) => Tok::Region(k),
                    Err(_) => {
                        return Err(syntax(start, i, "a region number is missing or too big"));
                    }
                }
            }
            b'0' if b.get(i + 1) == Some(&b'x') => {
                i = run(b, i + 2, |x| matches!(x, b'0'..=b'9' | b'a'..=b'f'));
                if i == start + 2 {
                    return Err(syntax(start, i, "a constant has no hex digits"));
                }
                Tok::Hex
            }
            b'0'..=b'9' => {
                i = run(b, i, |x| x.is_ascii_digit());
                no_leading_zero(&src[start..i], start, i)?;
                match src[start..i].parse::<u32>() {
                    Ok(n) => Tok::Dec(n),
                    Err(_) => return Err(syntax(start, i, "a number is too big")),
                }
            }
            b'A'..=b'Z' | b'a'..=b'z' | b'_' => {
                i = run(b, i, is_name_byte);
                Tok::Ident
            }
            _ => {
                let len = src[i..].chars().next().map_or(1, char::len_utf8);
                return Err(syntax(start, start + len, "unexpected character"));
            }
        };
        out.push(Token {
            tok,
            span: Span::from_range(start, i),
            gap,
        });
        gap = 0;
    }
    out.push(Token {
        tok: Tok::Eof,
        span: Span::from_range(b.len(), b.len()),
        gap,
    });
    Ok(out)
}

/// Reads the string that starts at the quote at `start`. Returns it and the end offset.
fn string(src: &str, start: usize) -> Result<(String, usize), TextError> {
    let mut out = String::new();
    let mut chars = src[start + 1..].char_indices();
    while let Some((k, c)) = chars.next() {
        let at = start + 1 + k;
        match c {
            '"' => return Ok((out, at + 1)),
            '\n' => break,
            c if (c as u32) < 0x20 || c as u32 == 0x7f => {
                return Err(syntax(
                    at,
                    at + 1,
                    "a control character must be written as `\\xHH`",
                ));
            }
            '\\' => {
                let Some((_, e)) = chars.next() else { break };
                match e {
                    '"' => out.push('"'),
                    '\\' => out.push('\\'),
                    'n' => out.push('\n'),
                    'x' => {
                        let hex = src.get(at + 2..at + 4).unwrap_or("");
                        let v = u8::from_str_radix(hex, 16).ok().filter(|v| {
                            (*v < 0x20 && *v != b'\n' || *v == 0x7f)
                                && hex.bytes().all(|h| matches!(h, b'0'..=b'9' | b'a'..=b'f'))
                        });
                        let Some(v) = v else {
                            return Err(syntax(
                                at,
                                (at + 4).min(src.len()),
                                "`\\x` is for control characters other than newline: two lower-case hex digits",
                            ));
                        };
                        out.push(char::from(v));
                        chars.next();
                        chars.next();
                    }
                    _ => {
                        return Err(syntax(
                            at,
                            at + 1 + e.len_utf8(),
                            "unknown escape in a string",
                        ));
                    }
                }
            }
            c => out.push(c),
        }
    }
    Err(syntax(
        start,
        src.len().min(start + 1),
        "unterminated string",
    ))
}

/// Checks the spaces of the canonical form: no space before `,`, `)`, `..` and the line end
/// or after `(` and `..`, one space elsewhere, and two spaces of indent inside a module.
///
/// # Errors
/// `WRD0201` at the first token with another gap.
pub(super) fn check_layout(toks: &[Token]) -> Result<(), TextError> {
    let mut in_module = false;
    let mut line_start = true;
    for (i, t) in toks.iter().enumerate() {
        if t.tok == Tok::Eof {
            break;
        }
        let prev = i.checked_sub(1).map(|j| &toks[j].tok);
        let want = if line_start {
            if t.tok == Tok::RBrace {
                in_module = false;
            }
            if in_module { 2 } else { 0 }
        } else {
            let tight = matches!(t.tok, Tok::Comma | Tok::RParen | Tok::DotDot | Tok::Newline)
                || matches!(prev, Some(Tok::LParen | Tok::DotDot));
            u32::from(!tight)
        };
        if t.gap != want {
            return Err(TextError {
                code: WRD0201,
                span: t.span,
                msg: format!("expected {want} spaces before this token, found {}", t.gap),
            });
        }
        if t.tok == Tok::LBrace {
            in_module = true;
        }
        line_start = t.tok == Tok::Newline;
    }
    Ok(())
}
