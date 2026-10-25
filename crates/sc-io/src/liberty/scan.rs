//! A pull scanner that turns Liberty text into statement events with spans.

use sc_api::diag::{Code, Diagnostic};
use winnow::Parser;
use winnow::combinator::{alt, delimited, not, opt, preceded, repeat};
use winnow::error::ContextError;
use winnow::stream::{LocatingSlice, Location, Stream};
use winnow::token::{any, one_of, take_till, take_until, take_while};

use crate::{Span, num};

/// Syntax error.
pub const LIB0001: Code = Code::new("LIB0001");
/// Groups nested deeper than [`crate::MAX_DEPTH`].
pub const LIB0002: Code = Code::new("LIB0002");
/// A number that is not finite.
pub const LIB0003: Code = Code::new("LIB0003");

/// A scanned value with its span.
#[derive(Clone, Debug, PartialEq)]
pub struct Value<'a> {
    /// The value.
    pub kind: ValueKind<'a>,
    /// Where it was read.
    pub span: Span,
}

/// The kind of a scanned value.
#[derive(Clone, Debug, PartialEq)]
pub enum ValueKind<'a> {
    /// A quoted string, without the quotes, as raw bytes.
    Str(&'a [u8]),
    /// A number with its source lexeme.
    Num {
        /// The value (finite; zero is never negative).
        value: f64,
        /// The lexeme.
        text: &'a [u8],
    },
    /// An unquoted token that is not a number.
    Word(&'a [u8]),
}

/// One statement event.
#[derive(Clone, Debug, PartialEq)]
pub enum Event<'a> {
    /// `name ( args ) {`.
    GroupStart {
        /// The group name.
        name: &'a [u8],
        /// The group arguments.
        args: Vec<Value<'a>>,
        /// The statement up to and including `{`.
        span: Span,
    },
    /// `}`.
    GroupEnd {
        /// The brace.
        span: Span,
    },
    /// `name : value ;`.
    Simple {
        /// The attribute name.
        name: &'a [u8],
        /// The value.
        value: Value<'a>,
        /// The whole statement.
        span: Span,
    },
    /// `name ( args ) ;`.
    Complex {
        /// The attribute name.
        name: &'a [u8],
        /// The arguments.
        args: Vec<Value<'a>>,
        /// The whole statement.
        span: Span,
    },
}

type In<'a> = LocatingSlice<&'a [u8]>;
type PResult<T> = Result<T, ContextError>;

/// A backslash-newline pair.
fn continuation(i: &mut In<'_>) -> PResult<()> {
    (b'\\', opt(b'\r'), b'\n').void().parse_next(i)
}

/// A complete `/* ... */` comment.
fn comment<'a>(i: &mut In<'a>) -> PResult<&'a [u8]> {
    delimited("/*", take_until(0.., "*/"), "*/").parse_next(i)
}

/// A complete quoted string; returns the bytes between the quotes. A backslash escapes the
/// next byte, so a backslash-newline stays raw.
fn string<'a>(i: &mut In<'a>) -> PResult<&'a [u8]> {
    delimited(
        b'"',
        repeat::<_, _, (), _, _>(
            0..,
            alt((take_till(1.., (b'"', b'\\')).void(), (b'\\', any).void())),
        )
        .take(),
        b'"',
    )
    .parse_next(i)
}

/// A statement name: anything up to whitespace or a structural byte.
fn name<'a>(i: &mut In<'a>) -> PResult<&'a [u8]> {
    take_till(1.., |b: u8| {
        b.is_ascii_whitespace()
            || matches!(b, b':' | b'(' | b')' | b'{' | b'}' | b';' | b',' | b'"')
    })
    .parse_next(i)
}

/// An unquoted value: up to `;`, `,`, `)`, `{`, `}`, a newline, a continuation or a comment.
fn bare<'a>(i: &mut In<'a>) -> PResult<&'a [u8]> {
    repeat::<_, _, (), _, _>(
        1..,
        alt((
            take_till(1.., |b: u8| {
                matches!(b, b';' | b',' | b')' | b'{' | b'}' | b'\n' | b'\\' | b'/')
            })
            .void(),
            continuation.void(),
            preceded(not(alt((continuation, "/*".void()))), one_of((b'\\', b'/'))).void(),
        )),
    )
    .take()
    .parse_next(i)
}

fn attempt<'a, O>(i: &mut In<'a>, mut p: impl Parser<In<'a>, O, ContextError>) -> Option<O> {
    let cp = i.checkpoint();
    if let Ok(o) = p.parse_next(i) {
        Some(o)
    } else {
        i.reset(&cp);
        None
    }
}

/// The scanner. It yields events until the end or the first error.
pub struct Scanner<'a> {
    input: In<'a>,
    file: &'a str,
    len: usize,
    /// Start offsets of the open groups; at most [`crate::MAX_DEPTH`] long.
    open: Vec<u32>,
    started: bool,
    done: bool,
}

impl<'a> Scanner<'a> {
    /// A scanner over `src`; `file` names it in diagnostics.
    #[must_use]
    pub fn new(src: &'a [u8], file: &'a str) -> Scanner<'a> {
        Scanner {
            input: LocatingSlice::new(src),
            file,
            len: src.len(),
            open: Vec::new(),
            started: false,
            done: false,
        }
    }

    fn pos(&self) -> usize {
        self.input.current_token_start()
    }

    fn rest(&self) -> &'a [u8] {
        *self.input
    }

    fn fail(&self, code: Code, msg: &str, start: usize, end: usize) -> Diagnostic {
        Diagnostic::error(code, msg).at(Span::from_range(start, end).loc(self.file))
    }

    fn syntax(&self, msg: &str, start: usize) -> Diagnostic {
        self.fail(LIB0001, msg, start, self.len)
    }

    /// Skips whitespace, comments and continuations. Newlines count as whitespace only when
    /// `newlines` is set.
    fn skip(&mut self, newlines: bool) -> Result<(), Diagnostic> {
        loop {
            let _: PResult<&[u8]> = take_while(0.., |b: u8| {
                matches!(b, b' ' | b'\t' | b'\r') || (newlines && b == b'\n')
            })
            .parse_next(&mut self.input);
            let rest = self.rest();
            if rest.starts_with(b"/*") {
                let start = self.pos();
                if attempt(&mut self.input, comment).is_none() {
                    return Err(self.syntax("unterminated comment", start));
                }
            } else if rest.first() != Some(&b'\\')
                || attempt(&mut self.input, continuation).is_none()
            {
                return Ok(());
            }
        }
    }

    /// Reads a quoted string or an unquoted value. `None` when no value starts here.
    fn value(&mut self) -> Result<Option<Value<'a>>, Diagnostic> {
        let start = self.pos();
        if self.rest().first() == Some(&b'"') {
            let Some(body) = attempt(&mut self.input, string) else {
                return Err(self.syntax("unterminated string", start));
            };
            return Ok(Some(Value {
                kind: ValueKind::Str(body),
                span: Span::from_range(start, self.pos()),
            }));
        }
        let Some(raw) = attempt(&mut self.input, bare) else {
            return Ok(None);
        };
        let text = raw.trim_ascii_end();
        let span = Span::from_range(start, start + text.len());
        let kind = if num::is_lexeme(text) {
            // Lexemes are ASCII.
            let v = std::str::from_utf8(text)
                .ok()
                .and_then(|t| t.parse::<f64>().ok())
                .filter(|v| v.is_finite());
            match v {
                Some(v) => ValueKind::Num {
                    value: if v == 0.0 { 0.0 } else { v },
                    text,
                },
                None => {
                    return Err(self.fail(
                        LIB0003,
                        "number is not finite",
                        start,
                        start + text.len(),
                    ));
                }
            }
        } else {
            ValueKind::Word(text)
        };
        Ok(Some(Value { kind, span }))
    }

    /// Reads `( args )` after the opening parenthesis.
    fn args(&mut self) -> Result<Vec<Value<'a>>, Diagnostic> {
        let mut args = Vec::new();
        self.skip(true)?;
        if self.rest().first() == Some(&b')') {
            self.input.next_token();
            return Ok(args);
        }
        loop {
            self.skip(true)?;
            let at = self.pos();
            let Some(v) = self.value()? else {
                return Err(self.syntax("expected a value", at));
            };
            args.push(v);
            self.skip(true)?;
            let at = self.pos();
            match self.rest().first() {
                Some(b',') => {
                    self.input.next_token();
                }
                Some(b')') => {
                    self.input.next_token();
                    return Ok(args);
                }
                _ => return Err(self.syntax("expected `,` or `)`", at)),
            }
        }
    }

    /// Ends a statement: consumes `;`, or accepts a newline, `}` or the end of input.
    /// Returns whether a `;` was consumed.
    fn terminate(&mut self) -> Result<bool, Diagnostic> {
        self.skip(false)?;
        let at = self.pos();
        match self.rest().first() {
            Some(b';') => {
                self.input.next_token();
                Ok(true)
            }
            None | Some(b'\n' | b'}') => Ok(false),
            Some(_) => Err(self.syntax("expected `;`", at)),
        }
    }

    fn step(&mut self) -> Result<Option<Event<'a>>, Diagnostic> {
        if !self.started {
            self.started = true;
            crate::check_len(*self.input, self.file)?;
        }
        loop {
            self.skip(true)?;
            if self.rest().first() == Some(&b';') {
                self.input.next_token();
            } else {
                break;
            }
        }
        let start = self.pos();
        let Some(&first) = self.rest().first() else {
            if let Some(&open) = self.open.last() {
                return Err(self.syntax("unclosed group", open as usize));
            }
            return Ok(None);
        };
        if first == b'}' {
            self.input.next_token();
            if self.open.pop().is_none() {
                return Err(self.syntax("unmatched `}`", start));
            }
            return Ok(Some(Event::GroupEnd {
                span: Span::from_range(start, start + 1),
            }));
        }
        let Some(nm) = attempt(&mut self.input, name) else {
            return Err(self.syntax("expected a name", start));
        };
        self.skip(true)?;
        let at = self.pos();
        match self.rest().first() {
            Some(b':') => {
                self.input.next_token();
                self.skip(true)?;
                let at = self.pos();
                let Some(value) = self.value()? else {
                    return Err(self.syntax("expected a value", at));
                };
                let end = if self.terminate()? {
                    self.pos()
                } else {
                    value.span.end as usize
                };
                Ok(Some(Event::Simple {
                    name: nm,
                    value,
                    span: Span::from_range(start, end),
                }))
            }
            Some(b'(') => {
                self.input.next_token();
                let args = self.args()?;
                let after = self.input.checkpoint();
                self.skip(true)?;
                if self.rest().first() == Some(&b'{') {
                    self.input.next_token();
                    if self.open.len() >= crate::MAX_DEPTH {
                        let end = self.pos();
                        return Err(self.fail(LIB0002, "groups are nested too deeply", start, end));
                    }
                    self.open.push(u32::try_from(start).unwrap_or(u32::MAX));
                    return Ok(Some(Event::GroupStart {
                        name: nm,
                        args,
                        span: Span::from_range(start, self.pos()),
                    }));
                }
                // Not a group: rewind to just after `)`, newlines included.
                self.input.reset(&after);
                let close = self.pos();
                let end = if self.terminate()? { self.pos() } else { close };
                Ok(Some(Event::Complex {
                    name: nm,
                    args,
                    span: Span::from_range(start, end),
                }))
            }
            _ => Err(self.syntax("expected `:` or `(`", at)),
        }
    }
}

impl<'a> Iterator for Scanner<'a> {
    type Item = Result<Event<'a>, Diagnostic>;

    fn next(&mut self) -> Option<Self::Item> {
        if self.done {
            return None;
        }
        match self.step() {
            Ok(Some(e)) => Some(Ok(e)),
            Ok(None) => {
                self.done = true;
                None
            }
            Err(d) => {
                self.done = true;
                Some(Err(d))
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use sc_api::diag::Location;

    use super::*;

    fn scan(src: &str) -> Vec<Result<Event<'_>, Diagnostic>> {
        Scanner::new(src.as_bytes(), "t.lib").collect()
    }

    fn ok(src: &str) -> Vec<Event<'_>> {
        scan(src).into_iter().map(|r| r.unwrap()).collect()
    }

    fn only_err(src: &str) -> Diagnostic {
        let mut v = scan(src);
        assert!(!v.is_empty(), "no events for {src:?}");
        let e = v.pop().unwrap().unwrap_err();
        assert!(v.iter().all(Result::is_ok), "error must be last");
        e
    }

    fn span_of(d: &Diagnostic) -> (u32, u32) {
        match d.locations[..] {
            [Location::Span { start, end, .. }] => (start, end),
            _ => panic!("expected one span: {d:?}"),
        }
    }

    #[test]
    fn scans_groups_and_attributes() {
        let src = r#"library (x) { time_unit : "1ns" ; cell ("a") { area : 1.5 ; } }"#;
        let ev = ok(src);
        assert_eq!(ev.len(), 6);
        let Event::GroupStart { name, args, .. } = &ev[0] else {
            panic!()
        };
        assert_eq!(*name, b"library");
        assert!(matches!(
            args[..],
            [Value {
                kind: ValueKind::Word(b"x"),
                ..
            }]
        ));
        let Event::Simple { name, value, .. } = &ev[1] else {
            panic!()
        };
        assert_eq!(*name, b"time_unit");
        assert!(matches!(value.kind, ValueKind::Str(b"1ns")));
        let Event::GroupStart { name, args, .. } = &ev[2] else {
            panic!()
        };
        assert_eq!(*name, b"cell");
        assert!(matches!(
            args[..],
            [Value {
                kind: ValueKind::Str(b"a"),
                ..
            }]
        ));
        let Event::Simple { name, value, span } = &ev[3] else {
            panic!()
        };
        assert_eq!(*name, b"area");
        assert!(matches!(
            value.kind,
            ValueKind::Num { value: v, text: b"1.5" } if (v - 1.5).abs() < 1e-12
        ));
        let at = src.find("area").unwrap();
        let end = at + "area : 1.5 ;".len();
        assert_eq!(*span, Span::from_range(at, end));
        assert!(matches!(ev[4], Event::GroupEnd { .. }));
        assert!(matches!(ev[5], Event::GroupEnd { .. }));
    }

    #[test]
    fn complex_attribute_with_continuation() {
        let ev = ok("values (\"1, 2\", \\\n \"3, 4\");");
        assert_eq!(ev.len(), 1);
        let Event::Complex { name, args, .. } = &ev[0] else {
            panic!()
        };
        assert_eq!(*name, b"values");
        assert_eq!(args.len(), 2);
        assert!(matches!(args[0].kind, ValueKind::Str(b"1, 2")));
        assert!(matches!(args[1].kind, ValueKind::Str(b"3, 4")));
    }

    #[test]
    fn missing_semicolon_before_newline_is_accepted() {
        let ev = ok("g () {\n a : 1\n b : x y\n c (1, 2)\n d : 2 }\n");
        let names: Vec<_> = ev
            .iter()
            .map(|e| match e {
                Event::GroupStart { name, .. }
                | Event::Simple { name, .. }
                | Event::Complex { name, .. } => *name,
                Event::GroupEnd { .. } => b"}".as_slice(),
            })
            .collect();
        assert_eq!(names, [b"g".as_slice(), b"a", b"b", b"c", b"d", b"}"]);
        let Event::Simple { value, .. } = &ev[2] else {
            panic!()
        };
        assert!(matches!(value.kind, ValueKind::Word(b"x y")));
    }

    #[test]
    fn comments_and_brace_on_next_line() {
        let ev = ok("/* a */ cell (a) /* b */\n{ /* c */ area : 2 ; /* d */ }");
        assert_eq!(ev.len(), 3);
    }

    #[test]
    fn unterminated_comment_is_error() {
        let src = "g () { /* never closed";
        let e = only_err(src);
        assert_eq!(e.code, LIB0001);
        assert_eq!(span_of(&e).1 as usize, src.len());
    }

    #[test]
    fn unterminated_string_is_error() {
        let src = "g () { a : \"never closed ;";
        let e = only_err(src);
        assert_eq!(e.code, LIB0001);
        assert_eq!(span_of(&e).1 as usize, src.len());
    }

    #[test]
    fn unclosed_group_is_error() {
        let src = "g () { a : 1 ;";
        let e = only_err(src);
        assert_eq!(e.code, LIB0001);
        assert_eq!(span_of(&e).1 as usize, src.len());
    }

    #[test]
    fn syntax_errors_have_in_bounds_spans() {
        for src in [
            "}",
            "a",
            "a :",
            "a : ;",
            "(x);",
            "a (1,,2);",
            "a (1",
            "a b c;",
            "\\",
            "\"",
        ] {
            let e = only_err(src);
            assert_eq!(e.code, LIB0001, "{src:?}");
            let (a, b) = span_of(&e);
            assert!(a <= b && b as usize <= src.len(), "{src:?}");
        }
    }

    #[test]
    fn deep_nesting_is_error() {
        let src = "g(){".repeat(100_000);
        let e = only_err(&src);
        assert_eq!(e.code, LIB0002);
        let (a, b) = span_of(&e);
        assert!(a <= b && b as usize <= src.len());
    }

    #[test]
    fn depth_limit_is_exact() {
        let ok_src = "g(){".repeat(crate::MAX_DEPTH) + &"}".repeat(crate::MAX_DEPTH);
        assert!(scan(&ok_src).iter().all(Result::is_ok));
        let bad = "g(){".repeat(crate::MAX_DEPTH + 1);
        assert_eq!(only_err(&bad).code, LIB0002);
    }

    #[test]
    fn nan_is_error() {
        let ev = ok("x : nan ;");
        let Event::Simple { value, .. } = &ev[0] else {
            panic!()
        };
        assert!(matches!(value.kind, ValueKind::Word(b"nan")));
        let e = only_err("x : 1e999 ;");
        assert_eq!(e.code, LIB0003);
    }

    #[test]
    fn negative_zero_is_zero() {
        let ev = ok("x : -0.0 ;");
        let Event::Simple { value, .. } = &ev[0] else {
            panic!()
        };
        let ValueKind::Num { value: v, text } = value.kind else {
            panic!()
        };
        assert!(v == 0.0 && v.is_sign_positive());
        assert_eq!(text, b"-0.0");
    }

    #[test]
    fn invalid_utf8_names_do_not_panic() {
        let src = b"g (\xff\xfe) { \xc3 : \xff ; }";
        let v: Vec<_> = Scanner::new(src, "t.lib").collect();
        assert_eq!(v.len(), 3);
        assert!(v.iter().all(Result::is_ok));
    }

    #[test]
    fn continuation_inside_unquoted_value() {
        let src = "x : a \\\n b ;";
        let ev = ok(src);
        let Event::Simple { value, span, .. } = &ev[0] else {
            panic!()
        };
        assert!(matches!(value.kind, ValueKind::Word(b"a \\\n b")));
        assert_eq!(*span, Span::from_range(0, src.len()));
    }

    #[test]
    fn huge_tokens_scan_in_bounds() {
        const MIB: usize = 1 << 20;
        let big = "a".repeat(MIB);
        let cases = [
            format!("x : {big} ;"),
            format!("x : \"{big}\" ;"),
            format!("/*{big}*/ x : 1 ;"),
            format!("{big} : 1 ;"),
            format!("x ({big}, \"{big}\") ;"),
        ];
        for src in &cases {
            let ev = ok(src);
            assert_eq!(ev.len(), 1);
        }
        for src in [
            format!("x : \"{big}"),
            format!("/*{big}"),
            format!("x : {big}"),
        ] {
            let v = scan(&src);
            for r in &v {
                if let Err(d) = r {
                    let (a, b) = span_of(d);
                    assert!(a <= b && b as usize <= src.len());
                }
            }
        }
    }

    #[test]
    fn stops_after_first_error() {
        let mut sc = Scanner::new(b"} a : 1 ;", "t.lib");
        assert!(sc.next().unwrap().is_err());
        assert!(sc.next().is_none());
    }

    #[test]
    fn scans_sky130_liberty() {
        let path = crate::testdata::sky130_hd().join("sky130_fd_sc_hd__tt_025C_1v80.lib");
        let src = std::fs::read(path).unwrap();
        let mut depth = 0i64;
        let mut groups = 0usize;
        for ev in Scanner::new(&src, "sky130.lib") {
            match ev.unwrap() {
                Event::GroupStart { .. } => {
                    depth += 1;
                    groups += 1;
                }
                Event::GroupEnd { .. } => depth -= 1,
                _ => {}
            }
        }
        assert_eq!(depth, 0);
        assert!(groups > 1000);
    }
}
