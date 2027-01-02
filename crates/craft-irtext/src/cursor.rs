//! The token cursor and the syntax that every IR text form shares: headers, region lines,
//! values, strings, numbers and the attributes at the end of a line.

use craft_api::diag::Code;

use crate::lex::{Tok, Token};
use crate::span::{Span, TextError};

/// The result of a syntax function.
pub type R<T> = Result<T, TextError>;

/// A `%name` and where it is.
#[derive(Clone, Copy, Debug)]
pub struct Name<'a> {
    /// The name, without the `%`.
    pub name: &'a str,
    /// The token.
    pub span: Span,
}

/// A `dp_region #k "name"` line.
#[derive(Clone, Debug)]
pub struct RegionDecl {
    /// The number after `#`.
    pub key: u32,
    /// The `#k` token.
    pub span: Span,
    /// The region name.
    pub name: String,
}

/// A `loc "file" start..end` attribute.
#[derive(Clone, Debug)]
pub struct Loc {
    /// The file name.
    pub file: String,
    /// The first byte.
    pub start: u32,
    /// The last byte.
    pub end: u32,
}

/// A position in a token list.
pub struct Cursor<'a> {
    /// The source text.
    pub src: &'a str,
    /// The tokens, ending with `Eof`.
    pub toks: &'a [Token],
    /// The index of the next token.
    pub pos: usize,
    /// The code of a syntax error.
    pub syntax: Code,
}

impl<'a> Cursor<'a> {
    /// A cursor at the first token. `toks` must end with `Eof`.
    #[must_use]
    pub fn new(src: &'a str, toks: &'a [Token], syntax: Code) -> Cursor<'a> {
        Cursor {
            src,
            toks,
            pos: 0,
            syntax,
        }
    }

    /// A syntax error at `span`.
    ///
    /// # Errors
    /// Always.
    pub fn fail<T>(&self, span: Span, msg: impl Into<String>) -> R<T> {
        Err(TextError {
            code: self.syntax.clone(),
            span,
            msg: msg.into(),
        })
    }

    /// The next token; `Eof` stays at the end.
    #[must_use]
    pub fn peek(&self) -> &Token {
        // The list ends with `Eof` and `bump` never moves past it.
        &self.toks[self.pos.min(self.toks.len() - 1)]
    }

    /// Takes the next token.
    pub fn bump(&mut self) -> Token {
        let t = self.peek().clone();
        if t.tok != Tok::Eof {
            self.pos += 1;
        }
        t
    }

    /// The source text of `span`.
    #[must_use]
    pub fn text(&self, span: Span) -> &'a str {
        &self.src[span.range()]
    }

    /// Takes the next token, which must be `tok`.
    ///
    /// # Errors
    /// A syntax error `expected <what>`.
    pub fn expect(&mut self, tok: &Tok, what: &str) -> R<Span> {
        let t = self.bump();
        if &t.tok == tok {
            Ok(t.span)
        } else {
            self.fail(t.span, format!("expected {what}"))
        }
    }

    /// Takes a string.
    ///
    /// # Errors
    /// A syntax error `expected <what>`.
    pub fn string(&mut self, what: &str) -> R<(String, Span)> {
        let t = self.bump();
        match t.tok {
            Tok::Str(s) => Ok((s, t.span)),
            _ => self.fail(t.span, format!("expected {what}")),
        }
    }

    /// Takes a decimal number.
    ///
    /// # Errors
    /// A syntax error `expected <what>`.
    pub fn dec(&mut self, what: &str) -> R<(u32, Span)> {
        let t = self.bump();
        match t.tok {
            Tok::Dec(n) => Ok((n, t.span)),
            _ => self.fail(t.span, format!("expected {what}")),
        }
    }

    /// Takes a `%name`.
    ///
    /// # Errors
    /// A syntax error that says a value such as `%0` was expected.
    pub fn value(&mut self) -> R<Name<'a>> {
        let t = self.bump();
        if t.tok == Tok::Value {
            Ok(Name {
                name: &self.text(t.span)[1..],
                span: t.span,
            })
        } else {
            self.fail(t.span, "expected a value such as `%0`")
        }
    }

    /// Whether the next token is the word `word`.
    #[must_use]
    pub fn is_ident(&self, word: &str) -> bool {
        let t = self.peek();
        t.tok == Tok::Ident && self.text(t.span) == word
    }

    /// Takes the word `word` when it is next.
    pub fn eat_ident(&mut self, word: &str) -> bool {
        let found = self.is_ident(word);
        if found {
            self.pos += 1;
        }
        found
    }

    /// Takes the end of a line.
    ///
    /// # Errors
    /// A syntax error when the next token is not a newline.
    pub fn end_of_line(&mut self) -> R<()> {
        let t = self.bump();
        match t.tok {
            Tok::Newline => Ok(()),
            Tok::Eof => self.fail(t.span, "the text must end with a newline"),
            _ => self.fail(t.span, "expected the end of the line"),
        }
    }

    /// One or more values separated by commas.
    ///
    /// # Errors
    /// A syntax error at a token that is not a value.
    pub fn values(&mut self) -> R<Vec<Name<'a>>> {
        let mut v = vec![self.value()?];
        while self.peek().tok == Tok::Comma {
            self.pos += 1;
            v.push(self.value()?);
        }
        Ok(v)
    }

    /// Exactly `n` values separated by commas.
    ///
    /// # Errors
    /// A syntax error at a token that is not a value or a comma.
    pub fn values_n(&mut self, n: usize) -> R<Vec<Name<'a>>> {
        let mut v = vec![self.value()?];
        while v.len() < n {
            self.expect(&Tok::Comma, "`,`")?;
            v.push(self.value()?);
        }
        Ok(v)
    }

    /// The first line: `<magic> <version>`. `bad` is the code of a missing or unsupported
    /// header.
    ///
    /// # Errors
    /// `bad` when the magic word or the version is missing or wrong.
    pub fn header(&mut self, magic: &str, version: u32, bad: &Code) -> R<()> {
        let t = self.bump();
        let fail = |span, msg: &str| {
            Err(TextError {
                code: bad.clone(),
                span,
                msg: msg.to_owned(),
            })
        };
        if t.tok != Tok::Ident || self.text(t.span) != magic {
            return fail(
                t.span,
                &format!("the text must start with `{magic} {version}`"),
            );
        }
        let v = self.bump();
        match v.tok {
            Tok::Dec(n) if n == version => {}
            Tok::Dec(n) => {
                return fail(
                    v.span,
                    &format!("the version {n} is not supported, only {version}"),
                );
            }
            _ => {
                return fail(v.span, &format!("the version is missing after `{magic}`"));
            }
        }
        self.end_of_line()
    }

    /// The rest of a `dp_region` line, after the word: `#k "name"` and the end of the line.
    ///
    /// # Errors
    /// A syntax error.
    pub fn region_decl(&mut self) -> R<RegionDecl> {
        let k = self.bump();
        let Tok::Region(key) = k.tok else {
            return self.fail(k.span, "expected a region such as `#0`");
        };
        let (name, _) = self.string("the region name")?;
        self.end_of_line()?;
        Ok(RegionDecl {
            key,
            span: k.span,
            name,
        })
    }

    /// An optional region tag `#k`.
    pub fn region_tag(&mut self) -> Option<(u32, Span)> {
        if let Tok::Region(k) = self.peek().tok {
            return Some((k, self.bump().span));
        }
        None
    }

    /// An optional `loc "file" start..end`.
    ///
    /// # Errors
    /// A syntax error after the word `loc`.
    pub fn loc(&mut self) -> R<Option<Loc>> {
        if !self.eat_ident("loc") {
            return Ok(None);
        }
        let (file, _) = self.string("the file name")?;
        let (start, _) = self.dec("the first byte")?;
        self.expect(&Tok::DotDot, "`..`")?;
        let (end, _) = self.dec("the last byte")?;
        Ok(Some(Loc { file, start, end }))
    }
}
