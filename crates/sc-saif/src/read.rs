//! The SAIF reader: one pass over the text, one model out.
//!
//! The grammar is Annex I of IEEE Std 1801-2018 (see [`crate::CONSTRUCTS`] for the classes).
//!
//! - The lexer yields parentheses, strings, operators (`! * ^ |`) and words. A word runs to
//!   white space, a parenthesis, a quote or an operator; a backslash takes the next character
//!   into the word (I.2.9). Names are kept as spelled; [`crate::names`] decodes them.
//! - The parser is recursive descent with two tokens of look-ahead. Instances nest to at most
//!   [`MAX_INSTANCE_DEPTH`] and the parentheses and `!` of a conditional expression to
//!   [`MAX_EXPR_DEPTH`]; that bounds the stack. A chain of one operator is one node with all
//!   its operands (a `Vec`), so its length costs memory and no stack, in the parse and in the
//!   drop.
//! - Memory is the model, and the bound is a number per entry. The caller holds the input
//!   bytes. The model adds, for every net, `size_of::<Net>()` = 96 bytes and its name (one
//!   allocation of the name length, rounded up by the allocator), and for every port
//!   `size_of::<Port>()` = 144 bytes and its name; an operand of a condition is a 32-byte
//!   `Expr` and its name. The lists of an instance (nets, ports, leakage, children), of an
//!   RTL instance and of a library and its modules are `Vec`s that double while they grow and
//!   are shrunk to their length at the end of their instance, so the model keeps no spare
//!   capacity there. The shorter lists inside an entry (the items of a `COND`, the operands of
//!   a chain) keep up to twice their length. While a list grows, its old and new buffer can
//!   exist together, at most 3 times its used size (the largest list of one instance; a flat
//!   instance with all nets in one list is the worst case). The only other temporary is the
//!   index of the duplicate-name check: 16 bytes per net or port of one instance, freed at the
//!   end of the instance. No vector or map is sized by a number read from the file.
//! - Errors that leave the stream readable (an unknown keyword, a bad number, a repeated
//!   attribute) are collected, at most [`MAX_ERRORS`]; the others stop the read. The result is
//!   an error as soon as one error is recorded.
//! - The pass is serial: the text is one stream, a split at instance boundaries needs a
//!   pre-scan that costs about as much as the lexing, and the measured cost per entry is on the
//!   design page (the ignored measure test of the crate reproduces it). The serial part is the
//!   whole read, and it grows with the file; the walk of the model by a caller is the part that
//!   goes in parallel, by instance. The model is identical on every run and machine; nothing is
//!   hashed.

use sc_api::diag::{Code, Diagnostic, Location};

use crate::codes::{
    SAF0101, SAF0102, SAF0103, SAF0104, SAF0105, SAF0106, SAF0107, SAF0108, SAF0109, SAF0110,
    SAF0111, SAF0112, SAF0113, SAF0114, SAF0115, SAF0116, SAF0117, SAF0118, SAF0119, SAF0120,
    SAF0121, SAF0122, SAF0123, SAF0124, SAF0125, SAF0126, SAF0127, SAF0128, SAF0129, SAF0130,
    SAF0131, SAF0132,
};
use crate::model::{
    Activity, Attr, Body, CondDirective, CondDirectiveDefault, CondDirectiveItem, CondItem,
    CondToggles, Content, DefaultItem, Edge, Expr, Header, Instance, Kind, Library, Mapping,
    Module, Net, PathDep, PathDirective, PathItem, Port, PortDecl, PortDirective, RtlInstance,
    Saif, StateTiming, TimeUnit, Timescale, TimingDirective, TimingItem, Toggle,
};

/// The reader stops after this many errors.
pub const MAX_ERRORS: usize = 100;
/// The deepest nesting of instances (and RTL instance declarations).
pub const MAX_INSTANCE_DEPTH: usize = 256;
/// The deepest nesting of parentheses and `!` in a conditional expression.
pub const MAX_EXPR_DEPTH: usize = 128;

/// A position in the input: byte range and line (counted from 1).
#[derive(Clone, Copy, Debug)]
struct Pos {
    start: usize,
    end: usize,
    line: usize,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum K {
    Open,
    Close,
    Str,
    Word,
    Op,
}

#[derive(Clone, Copy, Debug)]
struct Tok<'a> {
    k: K,
    /// The text; for a string without its quotes.
    text: &'a str,
    pos: Pos,
}

fn shown(t: &Tok<'_>) -> String {
    match t.k {
        K::Open => "`(`".to_owned(),
        K::Close => "`)`".to_owned(),
        K::Str => format!("the string \"{}\"", clip(t.text)),
        K::Word => format!("`{}`", clip(t.text)),
        K::Op => format!("the operator `{}`", t.text),
    }
}

fn clip(s: &str) -> String {
    const MAX: usize = 40;
    if s.chars().count() <= MAX {
        s.to_owned()
    } else {
        let mut t: String = s.chars().take(MAX).collect();
        t.push_str("...");
        t
    }
}

struct LexErr {
    code: Code,
    pos: Pos,
    msg: &'static str,
}

struct Lexer<'a> {
    s: &'a str,
    pos: usize,
    line: usize,
}

fn is_op(b: u8) -> bool {
    matches!(b, b'!' | b'*' | b'^' | b'|')
}

impl<'a> Lexer<'a> {
    #[allow(clippy::too_many_lines, reason = "one branch per kind of token")]
    fn next(&mut self) -> Result<Option<Tok<'a>>, LexErr> {
        let bytes = self.s.as_bytes();
        let len = bytes.len();
        loop {
            while self.pos < len && matches!(bytes[self.pos], b' ' | b'\t' | b'\n' | b'\r' | 0x0c) {
                if bytes[self.pos] == b'\n' {
                    self.line += 1;
                }
                self.pos += 1;
            }
            if self.pos >= len {
                return Ok(None);
            }
            let start = self.pos;
            let line = self.line;
            let first = bytes[start];
            if first == b'/' && bytes.get(start + 1) == Some(&b'/') {
                while self.pos < len && bytes[self.pos] != b'\n' {
                    self.pos += 1;
                }
                continue;
            }
            if first == b'/' && bytes.get(start + 1) == Some(&b'*') {
                let mut i = start + 2;
                loop {
                    if i + 1 >= len {
                        return Err(LexErr {
                            code: SAF0102,
                            pos: Pos {
                                start,
                                end: len,
                                line,
                            },
                            msg: "a comment is not closed",
                        });
                    }
                    if bytes[i] == b'*' && bytes[i + 1] == b'/' {
                        break;
                    }
                    if bytes[i] == b'\n' {
                        self.line += 1;
                    }
                    i += 1;
                }
                self.pos = i + 2;
                continue;
            }
            let tok = |k, text: &'a str, end| Tok {
                k,
                text,
                pos: Pos { start, end, line },
            };
            match first {
                b'(' => {
                    self.pos += 1;
                    return Ok(Some(tok(K::Open, &self.s[start..=start], start + 1)));
                }
                b')' => {
                    self.pos += 1;
                    return Ok(Some(tok(K::Close, &self.s[start..=start], start + 1)));
                }
                b'"' => {
                    let mut i = start + 1;
                    while i < len && bytes[i] != b'"' && bytes[i] != b'\n' {
                        i += 1;
                    }
                    if i >= len || bytes[i] != b'"' {
                        return Err(LexErr {
                            code: SAF0102,
                            pos: Pos {
                                start,
                                end: i.min(len),
                                line,
                            },
                            msg: "a string is not closed before the end of its line",
                        });
                    }
                    self.pos = i + 1;
                    return Ok(Some(tok(K::Str, &self.s[start + 1..i], i + 1)));
                }
                b if is_op(b) => {
                    self.pos += 1;
                    return Ok(Some(tok(K::Op, &self.s[start..=start], start + 1)));
                }
                _ => {}
            }
            let mut i = start;
            while i < len {
                let b = bytes[i];
                if matches!(b, b' ' | b'\t' | b'\n' | b'\r' | 0x0c | b'(' | b')' | b'"') || is_op(b)
                {
                    break;
                }
                if b == b'\\' {
                    // The next character, in full, belongs to the word.
                    let Some(c) = self.s[i + 1..].chars().next() else {
                        return Err(esc_err(start, len, line));
                    };
                    if c.is_whitespace() {
                        return Err(esc_err(start, i + 1, line));
                    }
                    i += 1 + c.len_utf8();
                } else {
                    i += 1;
                }
            }
            self.pos = i;
            return Ok(Some(tok(K::Word, &self.s[start..i], i)));
        }
    }
}

fn esc_err(start: usize, end: usize, line: usize) -> LexErr {
    LexErr {
        code: SAF0117,
        pos: Pos { start, end, line },
        msg: "a backslash is not followed by a character",
    }
}

/// The parse stopped; the errors are recorded.
struct Stop;
type R<T> = Result<T, Stop>;

/// A construct after its opening parenthesis, or the closing one.
enum Item<'a> {
    Close,
    Group(Tok<'a>),
}

fn parse_rnumber(t: &str) -> Option<f64> {
    let b = t.as_bytes();
    let mut i = 0;
    let mut digits = 0;
    while i < b.len() && b[i].is_ascii_digit() {
        i += 1;
        digits += 1;
    }
    if i < b.len() && b[i] == b'.' {
        i += 1;
        while i < b.len() && b[i].is_ascii_digit() {
            i += 1;
            digits += 1;
        }
    }
    if digits == 0 {
        return None;
    }
    if i < b.len() && (b[i] == b'e' || b[i] == b'E') {
        i += 1;
        if i < b.len() && (b[i] == b'+' || b[i] == b'-') {
            i += 1;
        }
        let s = i;
        while i < b.len() && b[i].is_ascii_digit() {
            i += 1;
        }
        if i == s {
            return None;
        }
    }
    if i != b.len() {
        return None;
    }
    t.parse::<f64>().ok().filter(|v| v.is_finite())
}

fn sat(x: usize) -> u32 {
    u32::try_from(x).unwrap_or(u32::MAX)
}

fn diag(file: &str, code: Code, pos: Pos, msg: &str) -> Diagnostic {
    Diagnostic::new(code, format!("line {}: {msg}", pos.line)).at(Location::Span {
        file: file.to_owned(),
        start: sat(pos.start),
        end: sat(pos.end),
    })
}

/// The header items, in the order of the annex.
const HEADER_KEYS: [&str; 10] = [
    "SAIFVERSION",
    "DIRECTION",
    "DESIGN",
    "DATE",
    "VENDOR",
    "PROGRAM_NAME",
    "PROGRAM_VERSION",
    "DIVIDER",
    "TIMESCALE",
    "DURATION",
];

#[derive(Default)]
struct HeaderBuilder {
    seen: [Option<Pos>; 10],
    version: Option<(String, Option<String>)>,
    direction: Option<String>,
    info: [Option<String>; 5],
    divider: Option<char>,
    timescale: Option<Timescale>,
    duration: Option<f64>,
    /// The index in [`HEADER_KEYS`] of the latest item.
    latest: Option<usize>,
}

/// Names that occur twice among the nets (or ports) of one instance.
#[derive(Default)]
struct Dups {
    count: u64,
    first: Vec<String>,
    pos: Option<Pos>,
}

/// A form outside the grammar that the reader accepts. Each has a note with its own code.
#[derive(Clone, Copy)]
enum Dev {
    Example,
    HeaderOrder,
    InstanceOrder,
    VirtualPorts,
    Empty,
    PortList,
    Name,
}

const DEVS: usize = 7;

/// The code and the text of the note of a [`Dev`], by its index.
fn dev_info(i: usize) -> (Code, &'static str) {
    match i {
        0 => (
            SAF0123,
            "IOPATH in the form of the annex example (pins in their own parentheses)",
        ),
        1 => (
            SAF0126,
            "a header item that is not in the order of the annex",
        ),
        2 => (SAF0127, "a NET, PORT or LEAKAGE after a nested instance"),
        3 => (SAF0128, "a VIRTUAL_INSTANCE with no PORT or more than one"),
        4 => (SAF0129, "a NET, PORT or LEAKAGE construct with no entry"),
        5 => (
            SAF0130,
            "a PORT declaration of a MODULE in the form of the annex example (a list of named ports)",
        ),
        _ => (SAF0131, "a name that is not an identifier by I.2.9"),
    }
}

/// A note that counts its cases and keeps the first position and, for a name, the first text.
#[derive(Default)]
struct Counted {
    count: u64,
    first: Option<Pos>,
    detail: Option<String>,
}

impl Counted {
    fn hit(&mut self, pos: Pos) {
        self.count += 1;
        self.first.get_or_insert(pos);
    }
}

/// True for an identifier of I.2.9, spelled with its escapes: letters, digits and `_` (a
/// backslash takes the next character), not starting with a digit, and an optional `[digits]`
/// at the end.
fn is_identifier(seg: &str) -> bool {
    let mut chars = seg.char_indices();
    while let Some((i, c)) = chars.next() {
        match c {
            '\\' => {
                if chars.next().is_none() {
                    return false;
                }
            }
            '[' if i > 0 => {
                let rest = &seg[i + 1..];
                return rest.len() > 1
                    && rest.ends_with(']')
                    && rest[..rest.len() - 1].bytes().all(|b| b.is_ascii_digit());
            }
            c if c.is_alphanumeric() || c == '_' => {
                if i == 0 && c.is_ascii_digit() {
                    return false;
                }
            }
            _ => return false,
        }
    }
    !seg.is_empty()
}

struct Parser<'a> {
    file: &'a str,
    text: &'a str,
    lx: Lexer<'a>,
    buf: [Option<Tok<'a>>; 2],
    nbuf: usize,
    errors: Vec<Diagnostic>,
    notes: Vec<Diagnostic>,
    full: bool,
    last_line: usize,
    /// The position of the token read last.
    prev: Pos,
    dups: Dups,
    devs: [Counted; DEVS],
    /// The divider of the header, `.` until the header is read.
    divider: char,
}

/// Reads SAIF text of any of the three kinds of file.
///
/// The notes and warnings of the read (`SAF0118` to `SAF0123` and `SAF0126` to `SAF0132`) come
/// with the result, in the order of their position.
///
/// # Errors
///
/// The errors found, at most [`MAX_ERRORS`], in input order (`SAF0101` to `SAF0117`, `SAF0124`
/// and `SAF0125`). Each has a
/// span; the message starts with the line.
pub fn read(data: &[u8], file: &str) -> Result<(Saif, Vec<Diagnostic>), Vec<Diagnostic>> {
    sc_format::check_len(data, file).map_err(|d| vec![d])?;
    let text = match std::str::from_utf8(data) {
        Ok(t) => t,
        Err(e) => {
            let at = e.valid_up_to();
            let line = data[..at].split(|&b| b == b'\n').count();
            let pos = Pos {
                start: at,
                end: at + e.error_len().unwrap_or(1),
                line,
            };
            return Err(vec![diag(
                file,
                SAF0101,
                pos,
                "the text is not valid UTF-8 here",
            )]);
        }
    };
    let mut p = Parser {
        file,
        text,
        lx: Lexer {
            s: text,
            pos: 0,
            line: 1,
        },
        buf: [None; 2],
        nbuf: 0,
        errors: Vec::new(),
        notes: Vec::new(),
        full: false,
        last_line: 1,
        prev: Pos {
            start: 0,
            end: 0,
            line: 1,
        },
        dups: Dups::default(),
        devs: Default::default(),
        divider: '.',
    };
    let parsed = p.file();
    match parsed {
        Ok(saif) if p.errors.is_empty() => {
            p.finish_notes();
            Ok((saif, std::mem::take(&mut p.notes)))
        }
        _ => Err(p.finish_errors()),
    }
}

impl<'a> Parser<'a> {
    // ---- diagnostics ----

    fn error(&mut self, code: Code, pos: Pos, msg: &str) {
        if self.full {
            return;
        }
        if self.errors.len() >= MAX_ERRORS {
            self.full = true;
            let line = pos.line;
            self.errors.push(
                Diagnostic::new(
                    SAF0116,
                    format!("line {line}: the reader stops after {MAX_ERRORS} errors"),
                )
                .at(Location::Span {
                    file: self.file.to_owned(),
                    start: sat(pos.start),
                    end: sat(pos.end),
                }),
            );
            return;
        }
        self.errors.push(diag(self.file, code, pos, msg));
    }

    fn fail<T>(&mut self, code: Code, pos: Pos, msg: &str) -> R<T> {
        self.error(code, pos, msg);
        Err(Stop)
    }

    fn note(&mut self, code: Code, pos: Pos, msg: &str) {
        self.notes.push(diag(self.file, code, pos, msg));
    }

    fn finish_errors(&mut self) -> Vec<Diagnostic> {
        let mut errs = std::mem::take(&mut self.errors);
        let start = |d: &Diagnostic| match d.locations.first() {
            Some(Location::Span { start, .. }) => *start,
            _ => 0,
        };
        let stop = errs
            .last()
            .filter(|d| *d.code() == SAF0116)
            .map(|_| errs.len() - 1);
        let tail = stop.map(|i| errs.remove(i));
        errs.sort_by_key(start);
        errs.extend(tail);
        errs
    }

    fn finish_notes(&mut self) {
        if self.dups.count > 0 {
            let pos = self.dups.pos.unwrap_or(self.eof_pos());
            let names = self.dups.first.join(", ");
            let n = self.dups.count;
            let msg = format!(
                "{n} {} more than once in the NET or PORT lists of an instance (first: {names})",
                if n == 1 { "name occurs" } else { "names occur" },
            );
            self.note_warning(pos, &msg);
        }
        let found: Vec<(Code, Pos, String)> = self
            .devs
            .iter()
            .enumerate()
            .filter_map(|(i, c)| {
                let pos = c.first?;
                let (code, what) = dev_info(i);
                let first = c
                    .detail
                    .as_ref()
                    .map_or_else(String::new, |d| format!(" (first: `{d}`)"));
                let msg = format!("{} of {what}{first}", sc_api::coverage::times(c.count));
                Some((code, pos, msg))
            })
            .collect();
        for (code, pos, msg) in found {
            self.note(code, pos, &msg);
        }
        let start = |d: &Diagnostic| match d.locations.first() {
            Some(Location::Span { start, .. }) => *start,
            _ => 0,
        };
        self.notes.sort_by_key(start);
    }

    fn dev(&mut self, d: Dev, pos: Pos) {
        self.devs[d as usize].hit(pos);
    }

    /// A name that is kept as spelled; it is noted when it is no identifier of I.2.9. A
    /// hierarchical name is split at the divider first, and every segment must be one.
    fn name(&mut self, t: &Tok<'a>, hierarchical: bool) -> Box<str> {
        let ok = if hierarchical {
            crate::names::segments(t.text, self.divider).all(is_identifier)
        } else {
            is_identifier(t.text)
        };
        if !ok {
            self.devs[Dev::Name as usize].hit(t.pos);
            let d = &mut self.devs[Dev::Name as usize];
            if d.detail.is_none() {
                d.detail = Some(clip(t.text));
            }
        }
        t.text.into()
    }

    fn note_warning(&mut self, pos: Pos, msg: &str) {
        self.notes.push(diag(self.file, SAF0118, pos, msg));
    }

    fn eof_pos(&self) -> Pos {
        Pos {
            start: self.text.len(),
            end: self.text.len(),
            line: self.lx.line,
        }
    }

    // ---- tokens ----

    fn fill(&mut self, n: usize) -> R<()> {
        while self.nbuf < n {
            if self.full {
                return Err(Stop);
            }
            match self.lx.next() {
                Ok(Some(t)) => {
                    self.last_line = t.pos.line;
                    self.buf[self.nbuf] = Some(t);
                    self.nbuf += 1;
                }
                Ok(None) => return Ok(()),
                Err(e) => return self.fail(e.code, e.pos, e.msg),
            }
        }
        Ok(())
    }

    /// The token `i` places ahead (0 or 1), or `None` at the end of the text.
    fn peek(&mut self, i: usize) -> R<Option<Tok<'a>>> {
        self.fill(i + 1)?;
        Ok(if i < self.nbuf { self.buf[i] } else { None })
    }

    fn next(&mut self) -> R<Option<Tok<'a>>> {
        self.fill(1)?;
        if self.nbuf == 0 {
            return Ok(None);
        }
        let t = self.buf[0];
        if let Some(t) = t {
            self.prev = t.pos;
        }
        self.buf[0] = self.buf[1];
        self.buf[1] = None;
        self.nbuf -= 1;
        Ok(t)
    }

    fn eof<T>(&mut self, what: &str) -> R<T> {
        let pos = self.eof_pos();
        self.fail(
            SAF0104,
            pos,
            &format!("the text ends inside {what} (line {})", self.last_line),
        )
    }

    /// The next token, which must exist.
    fn need(&mut self, what: &str) -> R<Tok<'a>> {
        match self.next()? {
            Some(t) => Ok(t),
            None => self.eof(what),
        }
    }

    fn unexpected<T>(&mut self, t: &Tok<'a>, expected: &str) -> R<T> {
        let msg = format!("found {}, expected {expected}", shown(t));
        self.fail(SAF0103, t.pos, &msg)
    }

    /// A word where the grammar allows another: SAF0109 for a keyword of Table I.1, SAF0108 for
    /// any other word.
    fn misplaced<T>(&mut self, w: &Tok<'a>, expected: &str) -> R<T> {
        if is_keyword(w.text) {
            let msg = format!("`{}` is not allowed here, expected {expected}", w.text);
            self.fail(SAF0109, w.pos, &msg)
        } else {
            let msg = format!(
                "`{}` is no keyword of the annex, expected {expected}",
                clip(w.text)
            );
            self.fail(SAF0108, w.pos, &msg)
        }
    }

    /// The token `t` stands where a keyword group or `)` is needed: a word, or a group that
    /// starts with one, is misplaced; anything else is SAF0103.
    fn unexpected_group<T>(&mut self, t: &Tok<'a>, expected: &str) -> R<T> {
        match t.k {
            K::Word => self.misplaced(t, expected),
            K::Open => match self.peek(0)? {
                Some(w) if w.k == K::Word => self.misplaced(&w, expected),
                _ => self.unexpected(t, expected),
            },
            _ => self.unexpected(t, expected),
        }
    }

    fn want_close(&mut self, ctx: &str) -> R<()> {
        let t = self.need(ctx)?;
        if t.k == K::Close {
            Ok(())
        } else {
            self.unexpected(&t, &format!("`)` to end {ctx}"))
        }
    }

    /// A `)` that ends `ctx` after its last group: a word, or a group that starts with one, is
    /// misplaced (SAF0109 or SAF0108, as after any other item); anything else is SAF0103.
    fn want_close_group(&mut self, ctx: &str) -> R<()> {
        let t = self.need(ctx)?;
        if t.k == K::Close {
            Ok(())
        } else {
            self.unexpected_group(&t, &format!("`)` to end {ctx}"))
        }
    }

    fn want_word(&mut self, ctx: &str, what: &str) -> R<Tok<'a>> {
        let t = self.need(ctx)?;
        if t.k == K::Word {
            Ok(t)
        } else {
            self.unexpected(&t, what)
        }
    }

    fn want_str(&mut self, ctx: &str, what: &str) -> R<Tok<'a>> {
        let t = self.need(ctx)?;
        if t.k == K::Str {
            Ok(t)
        } else {
            self.unexpected(&t, what)
        }
    }

    /// The next item of a group: its closing parenthesis, or `(` and the word after it.
    fn item(&mut self, ctx: &str) -> R<Item<'a>> {
        let t = self.need(ctx)?;
        match t.k {
            K::Close => Ok(Item::Close),
            K::Open => {
                let w = self.need(ctx)?;
                if w.k == K::Word {
                    Ok(Item::Group(w))
                } else {
                    self.unexpected(&w, "a keyword or a name after `(`")
                }
            }
            K::Word if is_keyword(t.text) => self.misplaced(&t, &format!("`(` or `)` in {ctx}")),
            _ => self.unexpected(&t, &format!("`(` or `)` in {ctx}")),
        }
    }

    /// Skips the rest of the group that is open, to its closing parenthesis.
    fn skip_group(&mut self, ctx: &str) -> R<()> {
        let mut depth = 1usize;
        while depth > 0 {
            match self.need(ctx)?.k {
                K::Open => depth += 1,
                K::Close => depth -= 1,
                _ => {}
            }
        }
        Ok(())
    }

    /// A keyword that is no keyword of the place: an error and the group is skipped.
    fn unknown_group(&mut self, kw: &Tok<'a>, ctx: &str) -> R<()> {
        let known = is_keyword(kw.text);
        let (code, msg) = if known {
            (SAF0109, format!("`{}` is not allowed in {ctx}", kw.text))
        } else {
            (
                SAF0108,
                format!(
                    "`{}` is no keyword of {ctx}; escape the first character of a name that looks like one",
                    clip(kw.text)
                ),
            )
        };
        self.error(code, kw.pos, &msg);
        if self.full {
            return Err(Stop);
        }
        self.skip_group(ctx)
    }

    fn number(&mut self, t: &Tok<'a>) -> f64 {
        if t.k == K::Word
            && let Some(v) = parse_rnumber(t.text)
        {
            return v;
        }
        self.error(
            SAF0107,
            t.pos,
            &format!(
                "{} is not a non-negative decimal or real number that fits a double",
                shown(t)
            ),
        );
        0.0
    }

    // ---- file and header ----

    fn file(&mut self) -> R<Saif> {
        let t = self.need("the file")?;
        if t.k != K::Open {
            return self.unexpected(&t, "`(SAIFILE` at the start of the file");
        }
        let w = self.need("the file")?;
        if w.k != K::Word || w.text != "SAIFILE" {
            return self.unexpected(&w, "`SAIFILE`");
        }
        let mut hb = HeaderBuilder::default();
        let mut state: Option<(Header, Kind)> = None;
        let mut content: Option<Content> = None;
        loop {
            match self.item("SAIFILE")? {
                Item::Close => break,
                Item::Group(kw) => {
                    if let Some(i) = HEADER_KEYS.iter().position(|k| *k == kw.text) {
                        if state.is_some() {
                            self.error(
                                SAF0125,
                                kw.pos,
                                &format!(
                                    "`{}` is a header item and cannot follow the content",
                                    kw.text
                                ),
                            );
                            self.skip_group("the header item")?;
                        } else {
                            self.header_item(&mut hb, i, &kw)?;
                        }
                        continue;
                    }
                    if !matches!(kw.text, "INSTANCE" | "VIRTUAL_INSTANCE" | "LIBRARY") {
                        self.unknown_group(&kw, "the top level of the file")?;
                        continue;
                    }
                    if state.is_none() {
                        let s = self.finish_header(&hb, kw.pos, Some(kw.text))?;
                        content = Some(match s.1 {
                            Kind::Backward => Content::Backward(Vec::new()),
                            Kind::LibraryForward => Content::Library(Vec::new()),
                            Kind::RtlForward => Content::Rtl(Vec::new()),
                        });
                        state = Some(s);
                    }
                    let kind = state.as_ref().map_or(Kind::Backward, |s| s.1);
                    self.top_item(kind, &kw, content.as_mut())?;
                }
            }
        }
        let close = self.prev;
        if let Some(t) = self.next()? {
            return self.unexpected(&t, "the end of the text after the closing `)`");
        }
        let (header, kind) = match state {
            Some(s) => s,
            None => self.finish_header(&hb, close, None)?,
        };
        let content = content.unwrap_or(match kind {
            Kind::Backward => Content::Backward(Vec::new()),
            Kind::LibraryForward => Content::Library(Vec::new()),
            Kind::RtlForward => Content::Rtl(Vec::new()),
        });
        Ok(Saif {
            kind,
            header,
            content,
        })
    }

    fn top_item(&mut self, kind: Kind, kw: &Tok<'a>, content: Option<&mut Content>) -> R<()> {
        match (kind, kw.text, content) {
            (Kind::Backward, "INSTANCE" | "VIRTUAL_INSTANCE", Some(Content::Backward(v))) => {
                let inst = self.instance(0, kw.text == "VIRTUAL_INSTANCE")?;
                v.push(inst);
            }
            (Kind::LibraryForward, "LIBRARY", Some(Content::Library(v))) => {
                let lib = self.library()?;
                v.push(lib);
            }
            (Kind::RtlForward, "INSTANCE", Some(Content::Rtl(v))) => {
                let inst = self.rtl_instance(0)?;
                v.push(inst);
            }
            _ => {
                let place = match kind {
                    Kind::Backward => "a backward file",
                    Kind::LibraryForward => "a library forward file",
                    Kind::RtlForward => "an RTL forward file",
                };
                self.error(
                    SAF0124,
                    kw.pos,
                    &format!(
                        "`{}` belongs to another kind of file and is not allowed in {place}",
                        kw.text
                    ),
                );
                self.skip_group(place)?;
            }
        }
        Ok(())
    }

    fn header_item(&mut self, hb: &mut HeaderBuilder, i: usize, kw: &Tok<'a>) -> R<()> {
        let key = HEADER_KEYS[i];
        if hb.seen[i].is_some() {
            self.error(
                SAF0106,
                kw.pos,
                &format!("`{key}` occurs twice in the header"),
            );
        }
        if hb.seen[i].is_none() {
            if hb.latest.is_some_and(|l| i < l) {
                self.dev(Dev::HeaderOrder, kw.pos);
            }
            hb.latest = Some(hb.latest.map_or(i, |l| l.max(i)));
        }
        hb.seen[i].get_or_insert(kw.pos);
        match key {
            "SAIFVERSION" => {
                let a = self.want_str("SAIFVERSION", "the version string")?;
                let mut second = None;
                let t = self.need("SAIFVERSION")?;
                match t.k {
                    K::Close => {}
                    K::Str => {
                        second = Some(t.text.to_owned());
                        self.want_close("SAIFVERSION")?;
                    }
                    _ => return self.unexpected(&t, "a string or `)`"),
                }
                hb.version = Some((a.text.to_owned(), second));
            }
            "DIRECTION" => {
                let a = self.want_str("DIRECTION", "the direction string")?;
                self.want_close("DIRECTION")?;
                hb.direction = Some(a.text.to_owned());
            }
            "DESIGN" | "DATE" | "VENDOR" | "PROGRAM_NAME" | "PROGRAM_VERSION" => {
                let t = self.need(key)?;
                let v = match t.k {
                    K::Close => None,
                    K::Str => {
                        self.want_close(key)?;
                        Some(t.text.to_owned())
                    }
                    _ => return self.unexpected(&t, "a string or `)`"),
                };
                hb.info[i - 2] = v;
            }
            "DIVIDER" => {
                let t = self.need(key)?;
                match t.k {
                    K::Close => {}
                    K::Word => {
                        let c = match t.text {
                            "/" => Some('/'),
                            "." => Some('.'),
                            _ => None,
                        };
                        if c.is_none() {
                            self.error(SAF0110, t.pos, &format!("{} is not `/` or `.`", shown(&t)));
                        }
                        hb.divider = c;
                        self.want_close(key)?;
                    }
                    _ => return self.unexpected(&t, "`/`, `.` or `)`"),
                }
            }
            "TIMESCALE" => self.timescale(hb)?,
            _ => {
                let t = self.need(key)?;
                if t.k == K::Close {
                    return self.unexpected(&t, "the duration");
                }
                let v = self.number(&t);
                self.want_close(key)?;
                hb.duration = Some(v);
            }
        }
        Ok(())
    }

    fn timescale(&mut self, hb: &mut HeaderBuilder) -> R<()> {
        let a = self.need("TIMESCALE")?;
        if a.k == K::Close {
            return Ok(());
        }
        if a.k != K::Word {
            return self.unexpected(&a, "a factor, or `)`");
        }
        let digits = a.text.bytes().take_while(u8::is_ascii_digit).count();
        let (factor_text, unit_text): (&str, Option<&str>) = if digits > 0 && digits < a.text.len()
        {
            let (f, u) = a.text.split_at(digits);
            self.note(
                SAF0122,
                a.pos,
                &format!("`{}` is read as `{f} {u}`", a.text),
            );
            (f, Some(u))
        } else {
            (a.text, None)
        };
        // A factor is a decimal number (I.2.4), so `010` is 10.
        let factor = match factor_text {
            f if f.bytes().all(|b| b.is_ascii_digit()) => match f.trim_start_matches('0') {
                "1" => Some(1),
                "10" => Some(10),
                "100" => Some(100),
                _ => None,
            },
            _ => None,
        };
        if factor.is_none() {
            self.error(
                SAF0111,
                a.pos,
                &format!("the factor {} is not 1, 10 or 100", shown(&a)),
            );
        }
        let (unit_tok_text, upos) = if let Some(u) = unit_text {
            (u, a.pos)
        } else {
            let u = self.need("TIMESCALE")?;
            if u.k != K::Word {
                self.error(SAF0111, u.pos, &format!("{} is not a time unit", shown(&u)));
                // The time scale is wrong; read to its end if the stream allows.
                if u.k == K::Close {
                    return Ok(());
                }
                self.skip_group("TIMESCALE")?;
                return Ok(());
            }
            (u.text, u.pos)
        };
        let unit = match unit_tok_text {
            "s" => Some(TimeUnit::S),
            "ms" => Some(TimeUnit::Ms),
            "us" => Some(TimeUnit::Us),
            "ns" => Some(TimeUnit::Ns),
            "ps" => Some(TimeUnit::Ps),
            "fs" => Some(TimeUnit::Fs),
            _ => None,
        };
        if unit.is_none() {
            self.error(
                SAF0111,
                upos,
                &format!(
                    "`{}` is not one of s, ms, us, ns, ps, fs",
                    clip(unit_tok_text)
                ),
            );
        }
        self.want_close("TIMESCALE")?;
        if let (Some(factor), Some(unit)) = (factor, unit) {
            hb.timescale = Some(Timescale { factor, unit });
        }
        Ok(())
    }

    #[allow(
        clippy::too_many_lines,
        reason = "one check per header item and kind of file"
    )]
    fn finish_header(
        &mut self,
        hb: &HeaderBuilder,
        at: Pos,
        first: Option<&str>,
    ) -> R<(Header, Kind)> {
        let Some((version, lib_marker)) = hb.version.clone() else {
            return self.fail(SAF0105, at, "the header has no `SAIFVERSION`");
        };
        let Some(direction) = hb.direction.clone() else {
            return self.fail(SAF0105, at, "the header has no `DIRECTION`");
        };
        if version != "2.0" {
            let pos = hb.seen[0].unwrap_or(at);
            self.note(
                SAF0121,
                pos,
                &format!(
                    "the version is \"{}\"; the file is read by the grammar of 2.0",
                    clip(&version)
                ),
            );
        }
        let pos_dir = hb.seen[1].unwrap_or(at);
        let lib = match lib_marker.as_deref() {
            None => false,
            Some("lib" | "LIB") => true,
            Some(other) => {
                let msg = format!(
                    "the second string of SAIFVERSION is \"{}\", not lib or LIB",
                    clip(other)
                );
                self.error(SAF0112, hb.seen[0].unwrap_or(at), &msg);
                false
            }
        };
        let kind = match (direction.as_str(), lib) {
            ("backward", false) => Kind::Backward,
            ("forward", true) => Kind::LibraryForward,
            // The second string of SAIFVERSION is optional (I.4.3.1), so the first construct
            // after the header decides.
            ("forward", false) if first == Some("LIBRARY") => {
                self.note(
                    SAF0132,
                    at,
                    "the header has no `lib` marker and the first construct is a LIBRARY: the file is read as a library forward file",
                );
                Kind::LibraryForward
            }
            ("forward", false) => Kind::RtlForward,
            ("backward", true) => {
                self.error(
                    SAF0112,
                    pos_dir,
                    "the direction is \"backward\" but SAIFVERSION has the `lib` marker of a library forward file",
                );
                Kind::Backward
            }
            (other, true) => {
                self.error(
                    SAF0112,
                    pos_dir,
                    &format!("the direction \"{}\" is not \"forward\", which a library forward file needs", clip(other)),
                );
                Kind::LibraryForward
            }
            (other, false) => {
                self.error(
                    SAF0112,
                    pos_dir,
                    &format!(
                        "the direction \"{}\" is not \"backward\" or \"forward\"",
                        clip(other)
                    ),
                );
                Kind::Backward
            }
        };
        if kind != Kind::Backward {
            for i in [8usize, 9] {
                if let Some(p) = hb.seen[i] {
                    self.error(
                        SAF0109,
                        p,
                        &format!(
                            "`{}` is not part of the header of a forward file",
                            HEADER_KEYS[i]
                        ),
                    );
                }
            }
        }
        let mut defaults = Vec::new();
        if hb.divider.is_none() {
            defaults.push("DIVIDER `.`");
        }
        if kind == Kind::Backward && hb.timescale.is_none() {
            defaults.push("TIMESCALE 1 ns");
        }
        if !defaults.is_empty() {
            let msg = format!(
                "the header gives no value for {}; the default of the annex is used",
                defaults.join(" and ")
            );
            self.note(SAF0120, at, &msg);
        }
        if kind == Kind::Backward && hb.duration.is_none() {
            self.error(SAF0105, at, "the header has no `DURATION`");
        }
        let names = [
            "DESIGN",
            "DATE",
            "VENDOR",
            "PROGRAM_NAME",
            "PROGRAM_VERSION",
        ];
        let absent: Vec<&str> = names
            .iter()
            .zip(&hb.info)
            .filter(|(_, v)| v.is_none())
            .map(|(n, _)| *n)
            .collect();
        if !absent.is_empty() {
            let msg = format!("no string for {}", absent.join(", "));
            self.note(SAF0119, at, &msg);
        }
        let header = Header {
            version,
            lib_marker,
            direction,
            design: hb.info[0].clone(),
            date: hb.info[1].clone(),
            vendor: hb.info[2].clone(),
            program_name: hb.info[3].clone(),
            program_version: hb.info[4].clone(),
            divider: hb.divider.unwrap_or('.'),
            timescale: (kind == Kind::Backward).then(|| hb.timescale.unwrap_or(Timescale::DEFAULT)),
            duration: hb.duration,
        };
        self.divider = header.divider;
        Ok((header, kind))
    }

    // ---- backward instances ----

    fn instance(&mut self, depth: usize, virtual_: bool) -> R<Instance> {
        let at = self.eof_pos();
        let ctx = if virtual_ {
            "VIRTUAL_INSTANCE"
        } else {
            "INSTANCE"
        };
        if depth >= MAX_INSTANCE_DEPTH {
            let pos = self.peek(0)?.map_or(at, |t| t.pos);
            return self.fail(
                SAF0115,
                pos,
                &format!("instances nest deeper than {MAX_INSTANCE_DEPTH}"),
            );
        }
        let mut inst = Instance {
            virtual_type: None,
            cell: None,
            path: Box::from(""),
            nets: Vec::new(),
            ports: Vec::new(),
            leakage: Vec::new(),
            children: Vec::new(),
        };
        let first = self.need(ctx)?;
        let mut start_pos = first.pos;
        let path_tok = match (first.k, virtual_) {
            (K::Str, true) => {
                inst.virtual_type = Some(first.text.into());
                self.want_word(ctx, "the instance path")?
            }
            (K::Str, false) => {
                inst.cell = Some(first.text.into());
                self.want_word(ctx, "the instance path")?
            }
            (K::Word, false) => first,
            _ => {
                let want = if virtual_ {
                    "the type string of the virtual instance"
                } else {
                    "an instance path"
                };
                return self.unexpected(&first, want);
            }
        };
        start_pos.end = path_tok.pos.end;
        inst.path = self.name(&path_tok, true);
        let mut seen_child = false;
        let mut port_specs = 0usize;
        loop {
            match self.item(ctx)? {
                Item::Close => break,
                Item::Group(kw) => match kw.text {
                    "NET" | "PORT" | "LEAKAGE" if !virtual_ || kw.text == "PORT" => {
                        if seen_child {
                            self.dev(Dev::InstanceOrder, kw.pos);
                        }
                        match kw.text {
                            "NET" => self.net_spec(&mut inst, kw.pos)?,
                            "PORT" => {
                                port_specs += 1;
                                self.port_spec(&mut inst, kw.pos)?;
                            }
                            _ => self.leakage_spec(&mut inst, kw.pos)?,
                        }
                    }
                    "INSTANCE" | "VIRTUAL_INSTANCE" if !virtual_ => {
                        seen_child = true;
                        let c = self.instance(depth + 1, kw.text == "VIRTUAL_INSTANCE")?;
                        inst.children.push(c);
                    }
                    _ => {
                        let place = if virtual_ {
                            "a VIRTUAL_INSTANCE (only PORT)"
                        } else {
                            "an INSTANCE"
                        };
                        self.unknown_group(&kw, place)?;
                    }
                },
            }
        }
        if virtual_ && port_specs != 1 {
            self.dev(Dev::VirtualPorts, start_pos);
        }
        self.check_dups(&inst, start_pos);
        inst.nets.shrink_to_fit();
        inst.ports.shrink_to_fit();
        inst.leakage.shrink_to_fit();
        inst.children.shrink_to_fit();
        Ok(inst)
    }

    /// Names that occur more than once in the nets, or in the ports, of one instance. Two
    /// names are one identifier when they have the same escapes removed (I.2.9): `a\[3\]` and
    /// `a[3]`. The index is 16 bytes per entry of this instance and nothing is allocated per
    /// name.
    fn check_dups(&mut self, inst: &Instance, pos: Pos) {
        fn cmp_names(a: &str, b: &str) -> std::cmp::Ordering {
            if a.contains('\\') || b.contains('\\') {
                crate::names::decode_chars(a).cmp(crate::names::decode_chars(b))
            } else {
                a.cmp(b)
            }
        }
        fn dup_names(mut names: Vec<&str>) -> Vec<&str> {
            names.sort_unstable_by(|a, b| cmp_names(a, b));
            let mut out: Vec<&str> = Vec::new();
            for w in names.windows(2) {
                if cmp_names(w[0], w[1]).is_eq()
                    && out.last().is_none_or(|l| cmp_names(l, w[0]).is_ne())
                {
                    out.push(w[0]);
                }
            }
            out
        }
        let nets = dup_names(inst.nets.iter().map(|n| &*n.name).collect());
        let ports = dup_names(inst.ports.iter().map(|n| &*n.name).collect());
        for n in nets.iter().chain(ports.iter()) {
            self.dups.count += 1;
            self.dups.pos.get_or_insert(pos);
            if self.dups.first.len() < 3 {
                self.dups
                    .first
                    .push(format!("`{}` in `{}`", clip(n), clip(&inst.path)));
            }
        }
    }

    fn attr_group(&mut self, kw: &Tok<'a>, act: &mut Activity, ctx: &str) -> R<()> {
        let Some(attr) = Attr::from_keyword(kw.text) else {
            unreachable!("the caller checked the keyword");
        };
        let t = self.need(ctx)?;
        if t.k == K::Close {
            return self.unexpected(&t, &format!("the value of {}", kw.text));
        }
        let v = self.number(&t);
        self.want_close(ctx)?;
        if !act.set(attr, v) {
            self.error(
                SAF0113,
                kw.pos,
                &format!("`{}` occurs twice in one entry of {ctx}", kw.text),
            );
        }
        Ok(())
    }

    fn net_spec(&mut self, inst: &mut Instance, at: Pos) -> R<()> {
        let mut any = false;
        loop {
            match self.item("NET")? {
                Item::Close => {
                    if !any {
                        self.dev(Dev::Empty, at);
                    }
                    return Ok(());
                }
                Item::Group(name) => {
                    any = true;
                    let mut act = Activity::default();
                    loop {
                        match self.item("a net entry")? {
                            Item::Close => break,
                            Item::Group(kw) if Attr::from_keyword(kw.text).is_some() => {
                                self.attr_group(&kw, &mut act, "a net entry")?;
                            }
                            Item::Group(kw) => self.unknown_group(&kw, "a net entry")?,
                        }
                    }
                    let name = self.name(&name, false);
                    inst.nets.push(Net {
                        name,
                        activity: act,
                    });
                }
            }
        }
    }

    fn port_spec(&mut self, inst: &mut Instance, at: Pos) -> R<()> {
        let mut any = false;
        loop {
            match self.item("PORT")? {
                Item::Close => {
                    if !any {
                        self.dev(Dev::Empty, at);
                    }
                    return Ok(());
                }
                Item::Group(name) => {
                    any = true;
                    let mut port = Port {
                        name: self.name(&name, false),
                        activity: Activity::default(),
                        cond: Vec::new(),
                        paths: Vec::new(),
                    };
                    loop {
                        match self.item("a port entry")? {
                            Item::Close => break,
                            Item::Group(kw) if Attr::from_keyword(kw.text).is_some() => {
                                self.attr_group(&kw, &mut port.activity, "a port entry")?;
                            }
                            Item::Group(kw) if kw.text == "COND" => {
                                let c = self.cond_group()?;
                                port.cond.push(c);
                            }
                            Item::Group(kw) if kw.text == "IOPATH" => {
                                let (p, dangling) = self.path_group()?;
                                if dangling.is_some() {
                                    return self.fail(
                                        SAF0103,
                                        kw.pos,
                                        "an IOPATH needs a toggle attribute after its pins",
                                    );
                                }
                                port.paths.push(p);
                            }
                            Item::Group(kw) => self.unknown_group(&kw, "a port entry")?,
                        }
                    }
                    inst.ports.push(port);
                }
            }
        }
    }

    // ---- expressions ----

    // The binary operators build one node per chain, never a tree that is as deep as the
    // chain is long (a left-deep tree would overflow the stack when it is dropped).

    fn expr(&mut self, depth: usize) -> R<Expr> {
        let first = self.xor(depth)?;
        if !self.peek_op(b'|')? {
            return Ok(first);
        }
        let mut v = vec![first];
        while self.peek_op(b'|')? {
            self.next()?;
            v.push(self.xor(depth)?);
        }
        Ok(Expr::Or(v))
    }

    fn xor(&mut self, depth: usize) -> R<Expr> {
        let first = self.and(depth)?;
        if !self.peek_op(b'^')? {
            return Ok(first);
        }
        let mut v = vec![first];
        while self.peek_op(b'^')? {
            self.next()?;
            v.push(self.and(depth)?);
        }
        Ok(Expr::Xor(v))
    }

    fn and(&mut self, depth: usize) -> R<Expr> {
        let first = self.unary(depth)?;
        if !self.peek_op(b'*')? {
            return Ok(first);
        }
        let mut v = vec![first];
        while self.peek_op(b'*')? {
            self.next()?;
            v.push(self.unary(depth)?);
        }
        Ok(Expr::And(v))
    }

    fn peek_op(&mut self, op: u8) -> R<bool> {
        Ok(self
            .peek(0)?
            .is_some_and(|t| t.k == K::Op && t.text.as_bytes() == [op]))
    }

    fn unary(&mut self, depth: usize) -> R<Expr> {
        let t = self.need("a condition")?;
        if depth >= MAX_EXPR_DEPTH && matches!(t.k, K::Open | K::Op) {
            return self.fail(
                SAF0115,
                t.pos,
                &format!("a conditional expression nests deeper than {MAX_EXPR_DEPTH}"),
            );
        }
        match t.k {
            K::Op if t.text == "!" => Ok(Expr::Not(Box::new(self.unary(depth + 1)?))),
            K::Open => {
                let e = self.expr(depth + 1)?;
                self.want_close("a parenthesised condition")?;
                Ok(e)
            }
            K::Word => Ok(Expr::Port(self.name(&t, false))),
            _ => self.unexpected(&t, "a pin name, `!` or `(` in a condition"),
        }
    }

    // ---- toggle forms of a backward file ----

    fn toggle_after_open(&mut self, kw: &Tok<'a>) -> R<Toggle> {
        match Attr::from_keyword(kw.text) {
            Some(a @ (Attr::Tc | Attr::Tg | Attr::Ig | Attr::Ik)) => {
                let t = self.need("a toggle attribute")?;
                if t.k == K::Close {
                    return self.unexpected(&t, &format!("the value of {}", kw.text));
                }
                let value = self.number(&t);
                self.want_close("a toggle attribute")?;
                Ok(Toggle { attr: a, value })
            }
            _ => self.misplaced(kw, "TC, TG, IG or IK"),
        }
    }

    /// A `(TC n)` group.
    fn toggle_group(&mut self) -> R<Toggle> {
        match self.item("a toggle attribute")? {
            Item::Group(kw) => self.toggle_after_open(&kw),
            Item::Close => {
                let pos = self.prev;
                self.fail(SAF0103, pos, "found `)`, expected a toggle attribute")
            }
        }
    }

    fn opt_edge(&mut self) -> R<Option<Edge>> {
        let (Some(a), Some(b)) = (self.peek(0)?, self.peek(1)?) else {
            return Ok(None);
        };
        if a.k == K::Open && b.k == K::Word && matches!(b.text, "RISE" | "FALL") {
            self.next()?;
            self.next()?;
            self.want_close("an edge")?;
            return Ok(Some(if b.text == "RISE" {
                Edge::Rise
            } else {
                Edge::Fall
            }));
        }
        Ok(None)
    }

    fn body(&mut self) -> R<Body> {
        match self.item("a toggle attribute")? {
            Item::Group(kw) if kw.text == "IOPATH" => {
                let (mut pd, dangling) = self.path_group()?;
                if let Some(ports) = dangling {
                    // The form of the annex example: `(IOPATH B) (TC 2)`.
                    let toggle = self.toggle_group()?;
                    self.dev(Dev::Example, kw.pos);
                    pd.items.push(PathItem { ports, toggle });
                }
                Ok(Body::Path(pd))
            }
            Item::Group(kw) => Ok(Body::Simple(self.toggle_after_open(&kw)?)),
            Item::Close => {
                let pos = self.prev;
                self.fail(SAF0103, pos, "found `)`, expected a toggle attribute")
            }
        }
    }

    fn cond_group(&mut self) -> R<CondToggles> {
        let mut items = Vec::new();
        let mut defaults: Vec<DefaultItem> = Vec::new();
        let mut default_pos: Vec<Pos> = Vec::new();
        let mut in_default = false;
        loop {
            if in_default {
                let edge = self.opt_edge()?;
                let body = self.body()?;
                defaults.push(DefaultItem { edge, body });
            } else {
                let cond = self.expr(0)?;
                let edge = self.opt_edge()?;
                let body = self.body()?;
                items.push(CondItem { cond, edge, body });
            }
            let t = self.need("a COND construct")?;
            match (t.k, t.text) {
                (K::Close, _) => break,
                (K::Word, "COND") if !in_default => {}
                (K::Word, "COND_DEFAULT") => {
                    in_default = true;
                    default_pos.push(t.pos);
                }
                _ => {
                    let expected = if in_default {
                        "`COND_DEFAULT` or `)`: a `COND` cannot follow a `COND_DEFAULT`"
                    } else {
                        "`COND`, `COND_DEFAULT` or `)`"
                    };
                    return self.unexpected_group(&t, expected);
                }
            }
        }
        self.check_defaults(&defaults, &default_pos);
        Ok(CondToggles { items, defaults })
    }

    /// The rule of I.3.7 and I.3.9, reported at the first `COND_DEFAULT` that breaks it.
    fn check_defaults(&mut self, defaults: &[DefaultItem], at: &[Pos]) {
        let bad = match defaults {
            [] | [_] => None,
            [
                DefaultItem { edge: Some(a), .. },
                DefaultItem { edge: Some(b), .. },
            ] if a != b => None,
            [_, _] => Some(1),
            _ => Some(2),
        };
        if let Some(pos) = bad.and_then(|i| at.get(i)) {
            self.error(
                SAF0114,
                *pos,
                "the COND_DEFAULT items are not one without an edge, or up to two with different edges",
            );
        }
    }

    /// After `(IOPATH`: the items to the closing parenthesis. The second value holds the pins
    /// of a last item that has no toggle attribute (the form of the annex example).
    fn path_group(&mut self) -> R<(PathDep, Option<Vec<Box<str>>>)> {
        let mut items = Vec::new();
        let mut default = None;
        loop {
            let mut ports: Vec<Box<str>> = Vec::new();
            while let Some(t) = self.peek(0)? {
                if t.k != K::Word {
                    break;
                }
                ports.push(self.name(&t, false));
                self.next()?;
            }
            let t = self.need("IOPATH")?;
            if ports.is_empty() {
                return self.unexpected(&t, "a pin name after IOPATH");
            }
            match t.k {
                K::Close => return Ok((PathDep { items, default }, Some(ports))),
                K::Open => {
                    let w = self.need("IOPATH")?;
                    let toggle = self.toggle_after_open(&w)?;
                    items.push(PathItem { ports, toggle });
                }
                _ => return self.unexpected(&t, "a toggle attribute or `)`"),
            }
            let t = self.need("IOPATH")?;
            match (t.k, t.text) {
                (K::Close, _) => return Ok((PathDep { items, default }, None)),
                (K::Word, "IOPATH") => {}
                (K::Word, "IOPATH_DEFAULT") => {
                    default = Some(self.toggle_group()?);
                    self.want_close_group("IOPATH")?;
                    return Ok((PathDep { items, default }, None));
                }
                _ => return self.unexpected_group(&t, "`IOPATH`, `IOPATH_DEFAULT` or `)`"),
            }
        }
    }

    // ---- leakage ----

    fn sd_attrs(&mut self) -> R<(Option<f64>, Option<f64>)> {
        let (mut t1, mut t0) = (None, None);
        loop {
            let (Some(a), Some(b)) = (self.peek(0)?, self.peek(1)?) else {
                return Ok((t1, t0));
            };
            if !(a.k == K::Open && b.k == K::Word && matches!(b.text, "T1" | "T0")) {
                return Ok((t1, t0));
            }
            self.next()?;
            self.next()?;
            let v = self.need("a timing attribute")?;
            if v.k == K::Close {
                return self.unexpected(&v, &format!("the value of {}", b.text));
            }
            let val = self.number(&v);
            self.want_close("a timing attribute")?;
            let slot = if b.text == "T1" { &mut t1 } else { &mut t0 };
            if slot.replace(val).is_some() {
                self.error(
                    SAF0113,
                    b.pos,
                    &format!("`{}` occurs twice in one set of attributes", b.text),
                );
            }
        }
    }

    fn leakage_spec(&mut self, inst: &mut Instance, at: Pos) -> R<()> {
        let mut any = false;
        loop {
            match self.item("LEAKAGE")? {
                Item::Close => {
                    if !any {
                        self.dev(Dev::Empty, at);
                    }
                    return Ok(());
                }
                Item::Group(kw) if kw.text == "COND" => {
                    any = true;
                    let mut items = Vec::new();
                    let mut default = None;
                    loop {
                        let cond = self.expr(0)?;
                        let (t1, t0) = self.sd_attrs()?;
                        items.push(TimingItem { cond, t1, t0 });
                        let t = self.need("a COND construct")?;
                        match (t.k, t.text) {
                            (K::Close, _) => break,
                            (K::Word, "COND") => {}
                            (K::Word, "COND_DEFAULT") => {
                                default = Some(self.sd_attrs()?);
                                self.want_close_group("a COND construct")?;
                                break;
                            }
                            _ => {
                                return self.unexpected_group(&t, "`COND`, `COND_DEFAULT` or `)`");
                            }
                        }
                    }
                    inst.leakage.push(StateTiming { items, default });
                }
                Item::Group(kw) => self.unknown_group(&kw, "LEAKAGE")?,
            }
        }
    }

    // ---- library forward ----

    fn library(&mut self) -> R<Library> {
        let name = self.want_str("LIBRARY", "the library name string")?;
        let mut dir = None;
        if let Some(t) = self.peek(0)?
            && t.k == K::Str
        {
            self.next()?;
            dir = Some(t.text.into());
        }
        let mut modules = Vec::new();
        loop {
            match self.item("LIBRARY")? {
                Item::Close => break,
                Item::Group(kw) if kw.text == "MODULE" => modules.push(self.module()?),
                Item::Group(kw) => self.unknown_group(&kw, "LIBRARY")?,
            }
        }
        modules.shrink_to_fit();
        Ok(Library {
            name: name.text.into(),
            dir,
            modules,
        })
    }

    fn module(&mut self) -> R<Module> {
        let name = self.want_word("MODULE", "the module name")?;
        let mut m = Module {
            name: self.name(&name, false),
            ports: Vec::new(),
            leakage: Vec::new(),
        };
        loop {
            match self.item("MODULE")? {
                Item::Close => {
                    m.ports.shrink_to_fit();
                    m.leakage.shrink_to_fit();
                    return Ok(m);
                }
                Item::Group(kw) if kw.text == "PORT" => self.port_decls(&mut m, kw.pos)?,
                Item::Group(kw) if kw.text == "LEAKAGE" => loop {
                    match self.item("LEAKAGE")? {
                        Item::Close => break,
                        Item::Group(c) if c.text == "COND" => {
                            let d = self.timing_directive()?;
                            m.leakage.push(d);
                        }
                        Item::Group(c) => self.unknown_group(&c, "LEAKAGE")?,
                    }
                },
                Item::Group(kw) => self.unknown_group(&kw, "MODULE")?,
            }
        }
    }

    fn timing_directive(&mut self) -> R<TimingDirective> {
        let mut conds = Vec::new();
        let mut default = false;
        loop {
            conds.push(self.expr(0)?);
            let t = self.need("a COND directive")?;
            match (t.k, t.text) {
                (K::Close, _) => break,
                (K::Word, "COND") => {}
                (K::Word, "COND_DEFAULT") => {
                    default = true;
                    self.want_close_group("a COND directive")?;
                    break;
                }
                _ => return self.unexpected_group(&t, "`COND`, `COND_DEFAULT` or `)`"),
            }
        }
        Ok(TimingDirective { conds, default })
    }

    /// After `(PORT` of a module: the single-name form of the grammar (`(PORT A (COND ...))`)
    /// or the list form of the annex example (`(PORT (A (COND ...)) (B ...))`).
    fn port_decls(&mut self, m: &mut Module, at: Pos) -> R<()> {
        if let Some(t) = self.peek(0)?
            && t.k == K::Word
        {
            self.next()?;
            let directives = self.port_directives()?;
            m.ports.push(PortDecl {
                name: self.name(&t, false),
                directives,
            });
            return Ok(());
        }
        let mut any = false;
        loop {
            match self.item("PORT")? {
                Item::Close => {
                    if !any {
                        self.dev(Dev::Empty, at);
                    }
                    return Ok(());
                }
                Item::Group(name) => {
                    if !any {
                        self.dev(Dev::PortList, name.pos);
                    }
                    any = true;
                    let directives = self.port_directives()?;
                    m.ports.push(PortDecl {
                        name: self.name(&name, false),
                        directives,
                    });
                }
            }
        }
    }

    /// The directive groups of a port, to the closing parenthesis.
    fn port_directives(&mut self) -> R<Vec<PortDirective>> {
        let mut out = Vec::new();
        loop {
            match self.item("a port declaration")? {
                Item::Close => return Ok(out),
                Item::Group(kw) if kw.text == "COND" => {
                    out.push(PortDirective::Cond(self.cond_directive()?));
                }
                Item::Group(kw) if kw.text == "IOPATH" => {
                    out.push(PortDirective::Path(self.path_directive()?));
                }
                Item::Group(kw) => self.unknown_group(&kw, "a port declaration")?,
            }
        }
    }

    fn opt_word(&mut self, w: &str) -> R<bool> {
        if self.peek(0)?.is_some_and(|t| t.k == K::Word && t.text == w) {
            self.next()?;
            return Ok(true);
        }
        Ok(false)
    }

    fn opt_path_directive(&mut self) -> R<Option<PathDirective>> {
        let (Some(a), Some(b)) = (self.peek(0)?, self.peek(1)?) else {
            return Ok(None);
        };
        if a.k == K::Open && b.k == K::Word && b.text == "IOPATH" {
            self.next()?;
            self.next()?;
            return Ok(Some(self.path_directive()?));
        }
        Ok(None)
    }

    fn cond_directive(&mut self) -> R<CondDirective> {
        let mut items = Vec::new();
        let mut default = None;
        let mut in_default = false;
        loop {
            if in_default {
                let rise_fall = self.opt_word("RISE_FALL")?;
                let paths = self.opt_path_directive()?;
                default = Some(CondDirectiveDefault { rise_fall, paths });
            } else {
                let cond = self.expr(0)?;
                let rise_fall = self.opt_word("RISE_FALL")?;
                let paths = self.opt_path_directive()?;
                items.push(CondDirectiveItem {
                    cond,
                    rise_fall,
                    paths,
                });
            }
            let t = self.need("a COND directive")?;
            match (t.k, t.text) {
                (K::Close, _) => break,
                (K::Word, "COND") if !in_default => {}
                (K::Word, "COND_DEFAULT") if !in_default => in_default = true,
                _ => {
                    let expected = if in_default {
                        "`)`: nothing follows a `COND_DEFAULT` of a directive"
                    } else {
                        "`COND`, `COND_DEFAULT` or `)`"
                    };
                    return self.unexpected_group(&t, expected);
                }
            }
        }
        Ok(CondDirective { items, default })
    }

    /// After `(IOPATH` of a directive.
    fn path_directive(&mut self) -> R<PathDirective> {
        let mut items: Vec<Vec<Box<str>>> = Vec::new();
        let mut cur: Vec<Box<str>> = Vec::new();
        loop {
            let t = self.need("an IOPATH directive")?;
            match (t.k, t.text) {
                (K::Word, "IOPATH" | "IOPATH_DEFAULT") | (K::Close, _) => {
                    if cur.is_empty() {
                        return self.unexpected(&t, "a pin name after IOPATH");
                    }
                    items.push(std::mem::take(&mut cur));
                    match t.text {
                        "IOPATH" => {}
                        "IOPATH_DEFAULT" => {
                            // Syntax 35: `[IOPATH_DEFAULT]` is last.
                            self.want_close_group("IOPATH_DEFAULT")?;
                            return Ok(PathDirective {
                                items,
                                default: true,
                            });
                        }
                        _ => {
                            return Ok(PathDirective {
                                items,
                                default: false,
                            });
                        }
                    }
                }
                (K::Word, _) => cur.push(self.name(&t, false)),
                _ => return self.unexpected(&t, "a pin name, `IOPATH`, `IOPATH_DEFAULT` or `)`"),
            }
        }
    }

    // ---- RTL forward ----

    fn rtl_instance(&mut self, depth: usize) -> R<RtlInstance> {
        if depth >= MAX_INSTANCE_DEPTH {
            let pos = self.peek(0)?.map_or_else(|| self.eof_pos(), |t| t.pos);
            return self.fail(
                SAF0115,
                pos,
                &format!("instances nest deeper than {MAX_INSTANCE_DEPTH}"),
            );
        }
        let first = self.need("INSTANCE")?;
        let (design, name) = match first.k {
            K::Str => {
                let n = self.want_word("INSTANCE", "the instance name")?;
                (Some(Box::from(first.text)), n)
            }
            K::Word => (None, first),
            _ => return self.unexpected(&first, "an instance name"),
        };
        let mut inst = RtlInstance {
            design,
            name: self.name(&name, true),
            ports: Vec::new(),
            nets: Vec::new(),
            children: Vec::new(),
        };
        let mut seen_child = false;
        loop {
            match self.item("INSTANCE")? {
                Item::Close => {
                    inst.ports.shrink_to_fit();
                    inst.nets.shrink_to_fit();
                    inst.children.shrink_to_fit();
                    return Ok(inst);
                }
                Item::Group(kw) if kw.text == "PORT" || kw.text == "NET" => {
                    if seen_child {
                        self.dev(Dev::InstanceOrder, kw.pos);
                    }
                    if kw.text == "PORT" {
                        self.mappings(&mut inst.ports, true)?;
                    } else {
                        self.mappings(&mut inst.nets, false)?;
                    }
                }
                Item::Group(kw) if kw.text == "INSTANCE" => {
                    seen_child = true;
                    let c = self.rtl_instance(depth + 1)?;
                    inst.children.push(c);
                }
                Item::Group(kw) => self.unknown_group(&kw, "an RTL INSTANCE")?,
            }
        }
    }

    fn mappings(&mut self, out: &mut Vec<Mapping>, port: bool) -> R<()> {
        let ctx = if port { "PORT" } else { "NET" };
        loop {
            match self.item(ctx)? {
                Item::Close => return Ok(()),
                Item::Group(rtl) => {
                    let mapped = self.want_word(ctx, "the mapped name")?;
                    let mut virtual_type = None;
                    let t = self.need(ctx)?;
                    match t.k {
                        K::Close => {}
                        K::Str if port => {
                            virtual_type = Some(Box::from(t.text));
                            self.want_close(ctx)?;
                        }
                        _ => return self.unexpected(&t, "`)` after the mapped name"),
                    }
                    let rtl_name = self.name(&rtl, true);
                    let mapped_name = self.name(&mapped, true);
                    out.push(Mapping {
                        rtl_name,
                        mapped_name,
                        virtual_type,
                    });
                }
            }
        }
    }
}

/// True for a keyword of Table I.1: the 34 constructs and the six time units.
fn is_keyword(s: &str) -> bool {
    matches!(
        s,
        "COND"
            | "COND_DEFAULT"
            | "DATE"
            | "DESIGN"
            | "DIRECTION"
            | "DIVIDER"
            | "DURATION"
            | "FALL"
            | "IG"
            | "IK"
            | "INSTANCE"
            | "IOPATH"
            | "IOPATH_DEFAULT"
            | "LEAKAGE"
            | "LIBRARY"
            | "MODULE"
            | "NET"
            | "PORT"
            | "PROGRAM_NAME"
            | "PROGRAM_VERSION"
            | "RISE"
            | "RISE_FALL"
            | "SAIFILE"
            | "SAIFVERSION"
            | "T0"
            | "T1"
            | "TB"
            | "TC"
            | "TG"
            | "TIMESCALE"
            | "TX"
            | "TZ"
            | "VENDOR"
            | "VIRTUAL_INSTANCE"
            | "s"
            | "ms"
            | "us"
            | "ns"
            | "ps"
            | "fs"
    )
}
