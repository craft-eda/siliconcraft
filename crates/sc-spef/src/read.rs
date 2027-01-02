//! The SPEF reader.
//!
//! The grammar is the one of the SPEF reader of `OpenSTA` (see [`crate::CONSTRUCTS`] for the
//! files and rules). The reader takes the class of every keyword from the construct table:
//! a supported keyword is read, an ignored one is skipped with a fold in one note
//! (`SPF0120`), an error one is rejected.
//!
//! - Units are converted when a value is read: capacitances to fF (`PF` times 1000), resistances
//!   to kOhm (`OHM` divided by 1000, so `1 OHM` is exactly `0.001`).
//! - Names are resolved to the text the model holds: `*<n>` through the name map, the escapes
//!   (`\x` is `x`) removed, the hierarchy divider written as `/`, and a trailing bus bit in
//!   the bus delimiter of the header split from the name. A node `<prefix><delimiter><suffix>`
//!   is an internal node when the suffix is digits and the prefix is the name of a net of the
//!   file, and an instance pin otherwise; a node without a delimiter is a port.
//! - The reader works on a token stream with one token of look-ahead and never allocates by a
//!   number read from the file: the name map and the nets grow with the entries that the bytes
//!   hold. Errors that leave the stream readable (a bad name, a net kind it does not
//!   support) are collected, at most [`MAX_ERRORS`]; the others stop the read. No loop recurses.
//! - The result does not depend on the machine: no hash order is used for output.
//! - [`read_each`] reads a large file on many threads and hands each net over as it is
//!   resolved, so the nets are never all in memory; the header comes first on one thread, then
//!   the text from each line that starts with `*D_NET` is read in parts. A file it cannot read
//!   that way, or that has an error, is read by [`read`]: the result and the messages are
//!   always those of [`read`].

use std::borrow::Cow;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::ops::Range;
use std::sync::Arc;

use rayon::prelude::*;

use craft_api::diag::{Code, Diagnostic, Location};

use crate::codes::{
    SPF0101, SPF0102, SPF0103, SPF0104, SPF0105, SPF0106, SPF0107, SPF0108, SPF0109, SPF0110,
    SPF0111, SPF0112, SPF0113, SPF0114, SPF0115, SPF0117, SPF0118, SPF0119, SPF0120, SPF0121,
};
use crate::constructs::{known, lookup};
use crate::model::{Spef, SpefCap, SpefConn, SpefDir, SpefHeader, SpefNet, SpefNode, SpefPartner};
use craft_api::coverage::{Support, ignored_message};

/// The reader stops after this many errors.
pub const MAX_ERRORS: usize = 100;

/// The header items the reader needs: no default is published for them.
const REQUIRED: &[&str] = &[
    "*SPEF",
    "*DESIGN",
    "*DIVIDER",
    "*DELIMITER",
    "*BUS_DELIMITER",
    "*T_UNIT",
    "*C_UNIT",
    "*R_UNIT",
];

/// A position in the input: byte range and line (counted from 1).
#[derive(Clone, Copy, Debug)]
struct Pos {
    start: usize,
    end: usize,
    line: usize,
}

/// A token of the input.
#[derive(Clone, Copy, Debug)]
struct Tok<'a> {
    text: &'a str,
    quoted: bool,
    pos: Pos,
}

/// A keyword is `*` and a second character that is not a digit; `*<digits>` is a name map
/// index.
fn is_kw(t: &Tok<'_>) -> bool {
    let b = t.text.as_bytes();
    !t.quoted && b.len() > 1 && b[0] == b'*' && !b[1].is_ascii_digit()
}

/// A lexical error: the position and the message of `SPF0102`.
struct LexErr {
    pos: Pos,
    msg: &'static str,
}

struct Lexer<'a> {
    s: &'a str,
    pos: usize,
    line: usize,
}

impl<'a> Lexer<'a> {
    fn next(&mut self) -> Result<Option<Tok<'a>>, LexErr> {
        let bytes = self.s.as_bytes();
        let len = bytes.len();
        loop {
            while self.pos < len && bytes[self.pos].is_ascii_whitespace() {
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
            if first == b'"' {
                let mut i = start + 1;
                loop {
                    let Some(&x) = bytes.get(i) else {
                        return Err(LexErr {
                            pos: Pos {
                                start,
                                end: len,
                                line,
                            },
                            msg: "a quoted string is not closed",
                        });
                    };
                    if x == b'"' {
                        break;
                    }
                    if x == b'\\' {
                        i += 1;
                        if bytes.get(i) == Some(&b'\n') {
                            self.line += 1;
                        }
                    } else if x == b'\n' {
                        self.line += 1;
                    }
                    i += 1;
                }
                self.pos = i + 1;
                return Ok(Some(Tok {
                    text: &self.s[start + 1..i],
                    quoted: true,
                    pos: Pos {
                        start,
                        end: i + 1,
                        line,
                    },
                }));
            }
            let mut i = start;
            while i < len && !bytes[i].is_ascii_whitespace() {
                if bytes[i] == b'\\' {
                    // An escaped character, even a blank, belongs to the token.
                    i += 1;
                    if bytes.get(i) == Some(&b'\n') {
                        self.line += 1;
                    }
                }
                i += 1;
            }
            let end = i.min(len);
            self.pos = end;
            return Ok(Some(Tok {
                text: &self.s[start..end],
                quoted: false,
                pos: Pos { start, end, line },
            }));
        }
    }
}

/// The number form of the format: an optional sign, digits with an optional point, an
/// optional exponent. Not finite after parsing is not a number.
fn number(t: &str) -> Option<f64> {
    let b = t.as_bytes();
    let mut i = 0;
    if matches!(b.first(), Some(b'+' | b'-')) {
        i += 1;
    }
    let mut digits = 0;
    while b.get(i).is_some_and(u8::is_ascii_digit) {
        i += 1;
        digits += 1;
    }
    if b.get(i) == Some(&b'.') {
        i += 1;
        while b.get(i).is_some_and(u8::is_ascii_digit) {
            i += 1;
            digits += 1;
        }
    }
    if digits == 0 {
        return None;
    }
    if matches!(b.get(i), Some(b'e' | b'E')) {
        i += 1;
        if matches!(b.get(i), Some(b'+' | b'-')) {
            i += 1;
        }
        let from = i;
        while b.get(i).is_some_and(u8::is_ascii_digit) {
            i += 1;
        }
        if i == from {
            return None;
        }
    }
    if i != b.len() {
        return None;
    }
    t.parse::<f64>().ok().filter(|v| v.is_finite())
}

/// True if `t` starts like a number: a digit, a point or a sign before one.
fn numeric_like(t: &str) -> bool {
    let b = t.as_bytes();
    match b.first() {
        Some(c) if c.is_ascii_digit() || *c == b'.' => true,
        Some(b'+' | b'-') => b.get(1).is_some_and(|c| c.is_ascii_digit() || *c == b'.'),
        _ => false,
    }
}

/// The quoted text with `\x` read as `x`.
fn unquote(t: &str) -> String {
    let mut out = String::with_capacity(t.len());
    let mut it = t.chars();
    while let Some(c) = it.next() {
        if c == '\\' {
            if let Some(n) = it.next() {
                out.push(n);
            }
        } else {
            out.push(c);
        }
    }
    out
}

/// What the parser does when it cannot go on: the error is already recorded.
struct Stop;

type R<T> = Result<T, Stop>;

/// How often a construct was ignored, and where first.
struct Skipped {
    count: u64,
    first: Pos,
    note: &'static str,
}

/// A port of `*PORTS`.
struct RawPort<'a> {
    name: &'a str,
    dir: SpefDir,
    pos: Pos,
}

enum RawConn<'a> {
    Port {
        name: &'a str,
        dir: SpefDir,
        xy: Option<(f64, f64)>,
        pos: Pos,
    },
    Pin {
        node: &'a str,
        dir: SpefDir,
        xy: Option<(f64, f64)>,
        cell: Option<&'a str>,
        pos: Pos,
    },
}

struct RawCap<'a> {
    a: &'a str,
    b: Option<&'a str>,
    ff: f64,
    pos: Pos,
}

struct RawRes<'a> {
    a: &'a str,
    b: &'a str,
    kohm: f64,
    pos: Pos,
}

struct RawNet<'a> {
    name: &'a str,
    pos: Pos,
    conns: Vec<RawConn<'a>>,
    caps: Vec<RawCap<'a>>,
    res: Vec<RawRes<'a>>,
}

/// The attributes after a port or pin.
#[derive(Default)]
struct Attrs<'a> {
    xy: Option<(f64, f64)>,
    cell: Option<&'a str>,
}

/// How a value is converted.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    Cap,
    Res,
    Plain,
}

/// The header as it is read.
#[derive(Default, Clone)]
struct Header {
    seen: Vec<&'static str>,
    design: String,
    divider: char,
    delimiter: char,
    /// The bus delimiter pair; `None` for `:` and `.`, which have no closing character and
    /// give no bit.
    bus: Option<(char, char)>,
    /// The factor of a capacitance to fF.
    cap_mul: f64,
    /// The factor of a resistance to Ohm and the divisor to kOhm.
    res_mul: f64,
}

/// A net name and its bus bit.
type NetKey = (String, Option<i32>);

/// A resolved node.
enum Node {
    Port(String),
    Pin {
        inst: String,
        pin: String,
    },
    Internal(u32),
    Other {
        net: String,
        bit: Option<i32>,
        n: u32,
    },
}

struct Parser<'a> {
    file: &'a str,
    text: &'a str,
    lx: Lexer<'a>,
    #[allow(
        clippy::option_option,
        reason = "outer: a token was peeked; inner: the file ended"
    )]
    peeked: Option<Option<Tok<'a>>>,
    errors: Vec<Diagnostic>,
    full: bool,
    skipped: BTreeMap<(&'static str, &'static str), Skipped>,
    h: Header,
    name_map: bool,
    names: Arc<HashMap<u64, &'a str>>,
    ports: Vec<RawPort<'a>>,
    nets: Vec<RawNet<'a>>,
}

fn diag(file: &str, code: Code, pos: Pos, msg: &str) -> Diagnostic {
    Diagnostic::new(code, format!("line {}: {msg}", pos.line)).at(Location::Span {
        file: file.to_owned(),
        start: pos.start as u64,
        end: pos.end as u64,
    })
}

/// Reads SPEF text into a [`Spef`] in fF and kOhm.
///
/// The notes (`SPF0120`) of the ignored constructs are returned with the result, in the order
/// of their first line.
///
/// # Errors
///
/// The errors found, at most [`MAX_ERRORS`], in input order (`SPF0101` to `SPF0119`,
/// `SPF0121`). Each has a span; the message starts with the line.
pub fn read(data: &[u8], file: &str) -> Result<(Spef, Vec<Diagnostic>), Vec<Diagnostic>> {
    let text = text_of(data, file)?;
    let mut p = Parser::new(file, text);
    let parsed = p.parse();
    if parsed.is_err() || !p.errors.is_empty() {
        return Err(p.finish_errors());
    }
    let spef = p.resolve();
    if !p.errors.is_empty() {
        return Err(p.finish_errors());
    }
    Ok((spef, p.notes()))
}

/// What [`read_each`] read: the header, and what `each` made of each net, in file order.
#[derive(Debug, Clone, PartialEq)]
pub struct ReadEach<T> {
    /// The header.
    pub header: SpefHeader,
    /// What `each` made of the nets, in file order.
    pub nets: Vec<T>,
    /// The bus delimiter pair of the header, as [`Spef::bus_delimiter`].
    pub bus_delimiter: Option<(char, char)>,
}

/// The bytes of the text read in one step of [`read_each`]: the nets of a step are in memory
/// together.
const STEP_BYTES: usize = 64 << 20;

/// The text of a SPEF file for [`read_each`]: bytes in memory (a mapping), or an open file that
/// is read a range at a time with positioned reads, so that it is neither copied nor mapped.
#[derive(Clone, Copy, Debug)]
pub enum SpefText<'a> {
    /// The bytes of the file.
    Bytes(&'a [u8]),
    /// The file. It is read by position; a file that shrinks while it is read is an error.
    File(&'a std::fs::File),
}

impl SpefText<'_> {
    /// The number of bytes.
    fn len(&self) -> std::io::Result<usize> {
        match self {
            SpefText::Bytes(b) => Ok(b.len()),
            SpefText::File(f) => {
                usize::try_from(f.metadata()?.len()).map_err(std::io::Error::other)
            }
        }
    }

    /// The bytes `range`, which must be in the text.
    fn get(&self, range: Range<usize>) -> std::io::Result<Cow<'_, [u8]>> {
        match self {
            SpefText::Bytes(b) => b
                .get(range)
                .map(Cow::Borrowed)
                .ok_or_else(|| std::io::ErrorKind::UnexpectedEof.into()),
            SpefText::File(f) => {
                let mut buf = vec![0; range.len()];
                std::os::unix::fs::FileExt::read_exact_at(*f, &mut buf, range.start as u64)?;
                Ok(Cow::Owned(buf))
            }
        }
    }
}

/// Reads SPEF text as [`read`] does and gives each net to `each` as soon as it is resolved, on
/// the threads of the current rayon pool; `each` is made by `each_for` from the bus delimiter
/// pair of the header, as [`Spef::bus_delimiter`]. The text of the nets is read three times, to
/// find the nets, to name them and to read them, a range at a time. `done(range)` is told after
/// each time a range of the text is read, so that the pages of a mapping can go; no byte of
/// the header is passed to it.
///
/// The result and the notes are those of [`read`] with `each` applied to its nets, and so are
/// the errors: a file with an error, or one whose nets cannot be read apart, is read by
/// [`read`] (whose text and nets are all in memory at once).
///
/// # Errors
///
/// The errors of [`read`], or `IO0002` when the file cannot be read.
pub fn read_each<T: Send, F: Fn(SpefNet) -> T + Sync + Send>(
    text: SpefText<'_>,
    file: &str,
    each_for: impl Fn(Option<(char, char)>) -> F,
    done: impl Fn(Range<usize>) + Sync,
) -> Result<(ReadEach<T>, Vec<Diagnostic>), Vec<Diagnostic>> {
    let unread = |e: std::io::Error| {
        vec![Diagnostic::new(
            craft_format::IO0002,
            format!("cannot read {file}: {e}"),
        )]
    };
    let len = text.len().map_err(unread)?;
    if let Some(r) = in_parts(text, len, file, &each_for, &done) {
        return Ok(r);
    }
    let data = text.get(0..len).map_err(unread)?;
    read(&data, file).map(|(spef, notes)| {
        let each = each_for(spef.bus_delimiter);
        let nets = spef.nets.into_par_iter().map(&each).collect();
        let r = ReadEach {
            header: spef.header,
            nets,
            bus_delimiter: spef.bus_delimiter,
        };
        (r, notes)
    })
}

/// The notes of a part of the text.
type PartNotes = BTreeMap<(&'static str, &'static str), Skipped>;

/// The nets of a part of the text, as a part reads them alone: the name of each and whether
/// it ends in an escaped closing bus delimiter, and the notes of the part; `None` when the
/// part has an error or more than nets.
fn part_names(
    top: &Parser<'_>,
    (text, base): (&str, usize),
    part: (usize, usize, usize),
) -> Option<(Vec<(NetKey, bool)>, PartNotes)> {
    let mut q = top.part(text, base, part);
    if q.sections(None).is_err() || !q.errors.is_empty() || !q.ports.is_empty() {
        return None;
    }
    for v in q.skipped.values_mut() {
        v.first.start += base;
        v.first.end += base;
    }
    let mut keys = Vec::with_capacity(q.nets.len());
    for n in std::mem::take(&mut q.nets) {
        let mapped = q.mapped(n.name, n.pos)?;
        let escaped = q.ends_escaped(mapped);
        keys.push((q.net_key(mapped, n.pos)?, escaped));
    }
    q.errors.is_empty().then_some((keys, q.skipped))
}

/// The steps of about [`STEP_BYTES`] of text the parts are read in: ranges of parts.
fn steps_of(parts: &[(usize, usize, usize)]) -> Vec<Range<usize>> {
    let mut steps = Vec::new();
    let mut from = 0;
    while from < parts.len() {
        let mut to = from + 1;
        while to < parts.len() && parts[to].1 - parts[from].0 < STEP_BYTES {
            to += 1;
        }
        steps.push(from..to);
        from = to;
    }
    steps
}

/// The bytes looked through at a time for the start of the nets and the parts.
const WINDOW: usize = 1 << 20;

/// Is `rest`, the text after a newline, the start of a net: `*D_NET` and a blank?
fn starts_net(rest: &[u8]) -> bool {
    rest.starts_with(b"*D_NET") && rest.get(6).is_some_and(u8::is_ascii_whitespace)
}

/// The first line that starts with `*D_NET` and a blank: its offset and its line. The header
/// is looked through a window at a time on one thread.
fn first_net(text: SpefText<'_>, len: usize) -> Option<(usize, usize)> {
    let mut line = 1;
    let mut w = 0;
    while w < len {
        let end = (w + WINDOW).min(len);
        let b = text.get(w..(end + 7).min(len)).ok()?;
        for i in 0..end - w {
            if b[i] == b'\n' {
                line += 1;
                if starts_net(&b[i + 1..]) {
                    return Some((w + i + 1, line));
                }
            }
        }
        w = end;
    }
    None
}

/// [`read_each`] of text that is UTF-8, a part at a time; `None` when the file is to be read
/// whole.
#[allow(
    clippy::too_many_lines,
    reason = "header, parts, names, then the nets a step at a time: one sequence"
)]
fn in_parts<T: Send, F: Fn(SpefNet) -> T + Sync>(
    text: SpefText<'_>,
    len: usize,
    file: &str,
    each_for: &impl Fn(Option<(char, char)>) -> F,
    done: &(impl Fn(Range<usize>) + Sync),
) -> Option<(ReadEach<T>, Vec<Diagnostic>)> {
    // The header is all the text before the first net, read whole and kept: the name map
    // holds names in it.
    let (first, line) = first_net(text, len)?;
    let head = text.get(0..first).ok()?;
    let head = std::str::from_utf8(&head).ok()?;
    let mut p = Parser::new(file, head);
    if p.prologue().is_err() || !p.errors.is_empty() || !matches!(p.peek(), Ok(None)) {
        return None;
    }
    let parts = parts_of(text, len, first, line, done)?;
    let steps = steps_of(&parts);
    let bytes = |r: &Range<usize>| parts[r.start].0..parts[r.end - 1].1;
    // The text of a step, and where it starts.
    let step_text = |r: &Range<usize>| {
        let b = bytes(r);
        let t = text.get(b.clone()).ok()?;
        let t = match t {
            Cow::Borrowed(t) => Cow::Borrowed(std::str::from_utf8(t).ok()?),
            Cow::Owned(t) => Cow::Owned(String::from_utf8(t).ok()?),
        };
        Some((t, b.start))
    };
    // The names of all nets first: a node `<net>:<digits>` is an internal node only when
    // `<net>` is a net of the file.
    let mut named: Vec<(Vec<(NetKey, bool)>, PartNotes)> = Vec::with_capacity(parts.len());
    for step in &steps {
        let (t, base) = step_text(step)?;
        let part: Vec<_> = parts[step.clone()]
            .par_iter()
            .map(|&part| part_names(&p, (&t, base), part))
            .collect::<Option<_>>()?;
        named.extend(part);
        done(bytes(step));
    }
    let mut set: HashMap<NetKey, usize> = HashMap::new();
    let mut keys: Vec<(NetKey, bool)> = Vec::new();
    for (names, skipped) in &named {
        for (key, escaped) in names {
            if set.insert(key.clone(), keys.len()).is_some() {
                return None;
            }
            keys.push((key.clone(), *escaped));
        }
        for (k, v) in skipped {
            p.skipped
                .entry(*k)
                .and_modify(|s| s.count += v.count)
                .or_insert(Skipped {
                    count: v.count,
                    first: v.first,
                    note: v.note,
                });
        }
    }
    let header = p.header()?;
    if !p.errors.is_empty() {
        return None;
    }
    // The first net of each part.
    let mut at = Vec::with_capacity(named.len());
    let mut n = 0;
    for (names, _) in &named {
        at.push(n);
        n += names.len();
    }
    drop(named);
    let each = each_for(p.h.bus);
    let mut nets: Vec<T> = Vec::with_capacity(keys.len());
    for step in steps {
        let (t, base) = step_text(&step)?;
        let made: Vec<Vec<T>> = step
            .clone()
            .into_par_iter()
            .map(|i| {
                let mut q = p.part(&t, base, parts[i]);
                if q.sections(None).is_err() || !q.errors.is_empty() {
                    return None;
                }
                let raw = std::mem::take(&mut q.nets);
                let mut out = Vec::with_capacity(raw.len());
                for (k, n) in raw.iter().enumerate() {
                    let (key, escaped) = keys.get(at[i] + k)?.clone();
                    let net = q.resolve_net(n, key, escaped, &set);
                    if !q.errors.is_empty() {
                        return None;
                    }
                    out.push(each(net));
                }
                Some(out)
            })
            .collect::<Option<_>>()?;
        nets.extend(made.into_iter().flatten());
        done(bytes(&step));
    }
    let notes = p.notes();
    Some((
        ReadEach {
            header,
            nets,
            bus_delimiter: p.h.bus,
        },
        notes,
    ))
}

/// The parts of the text from `start`, the first net, which is on line `line`: each from a
/// line that starts with `*D_NET` and a blank up to the next one, with the line it starts on.
/// `None` when the text cannot be read.
fn parts_of(
    text: SpefText<'_>,
    len: usize,
    start: usize,
    line: usize,
    done: &(impl Fn(Range<usize>) + Sync),
) -> Option<Vec<(usize, usize, usize)>> {
    let windows: Vec<usize> = (start..len).step_by(WINDOW).collect();
    // The starts of the parts after the first, and the lines before each window.
    let found: Vec<(Vec<usize>, Vec<usize>)> = windows
        .par_iter()
        .map(|&w| {
            let end = (w + WINDOW).min(len);
            // Past the window: the `*D_NET` after a newline at its end.
            let b = text.get(w..(end + 7).min(len)).ok()?;
            let (mut starts, mut lines) = (Vec::new(), Vec::new());
            let mut newlines = 0;
            for i in 0..end - w {
                if b[i] == b'\n' {
                    newlines += 1;
                    if starts_net(&b[i + 1..]) {
                        starts.push(w + i + 1);
                        lines.push(newlines);
                    }
                }
            }
            lines.push(newlines);
            done(w..end);
            Some((starts, lines))
        })
        .collect::<Option<_>>()?;
    let mut parts = Vec::new();
    let (mut from, mut from_line, mut base) = (start, line, line);
    for (starts, lines) in found {
        for (&s, &l) in starts.iter().zip(&lines) {
            parts.push((from, s, from_line));
            (from, from_line) = (s, base + l);
        }
        base += lines.last().copied().unwrap_or(0);
    }
    parts.push((from, len, from_line));
    Some(parts)
}

/// `data` as text, or the error of [`read`].
fn text_of<'a>(data: &'a [u8], file: &str) -> Result<&'a str, Vec<Diagnostic>> {
    match std::str::from_utf8(data) {
        Ok(t) => Ok(t),
        Err(e) => {
            let at = e.valid_up_to();
            let line = data[..at].split(|&b| b == b'\n').count();
            let pos = Pos {
                start: at,
                end: at + e.error_len().unwrap_or(1),
                line,
            };
            Err(vec![diag(
                file,
                SPF0101,
                pos,
                "the text is not valid UTF-8 here",
            )])
        }
    }
}

impl<'a> Parser<'a> {
    fn new(file: &'a str, text: &'a str) -> Parser<'a> {
        Parser {
            file,
            text,
            lx: Lexer {
                s: text,
                pos: 0,
                line: 1,
            },
            peeked: None,
            errors: Vec::new(),
            full: false,
            skipped: BTreeMap::new(),
            h: Header {
                divider: '/',
                delimiter: ':',
                cap_mul: 1.0,
                res_mul: 1.0,
                ..Header::default()
            },
            name_map: false,
            names: Arc::default(),
            ports: Vec::new(),
            nets: Vec::new(),
        }
    }

    /// A parser of the part `(start, end, line)` of the text after the header, with the
    /// header and the name map of this one. `text` is the text from the byte `base` of the
    /// file on, which holds the part; the positions of the parser count from `base`.
    fn part<'b>(
        &self,
        text: &'b str,
        base: usize,
        (start, end, line): (usize, usize, usize),
    ) -> Parser<'b>
    where
        'a: 'b,
    {
        let text = &text[..end - base];
        let names: Arc<HashMap<u64, &'b str>> = Arc::clone(&self.names);
        Parser {
            file: self.file,
            text,
            lx: Lexer {
                s: text,
                pos: start - base,
                line,
            },
            peeked: None,
            errors: Vec::new(),
            full: false,
            skipped: BTreeMap::new(),
            h: self.h.clone(),
            name_map: self.name_map,
            names,
            ports: Vec::new(),
            nets: Vec::new(),
        }
    }

    fn error(&mut self, code: Code, pos: Pos, msg: &str) {
        if self.full {
            return;
        }
        if self.errors.len() >= MAX_ERRORS {
            self.full = true;
            self.errors.push(diag(
                self.file,
                SPF0117,
                pos,
                &format!("the reader stops after {MAX_ERRORS} errors"),
            ));
            return;
        }
        self.errors.push(diag(self.file, code, pos, msg));
    }

    fn fail<T>(&mut self, code: Code, pos: Pos, msg: &str) -> R<T> {
        self.error(code, pos, msg);
        Err(Stop)
    }

    /// The errors in input order, the ones that stop the read last among equal positions.
    fn finish_errors(&mut self) -> Vec<Diagnostic> {
        let mut errs = std::mem::take(&mut self.errors);
        let start = |d: &Diagnostic| match d.locations.first() {
            Some(Location::Span { start, .. }) => *start,
            _ => 0,
        };
        // The stop error of too many errors stays last.
        let stop = errs
            .last()
            .filter(|d| *d.code() == SPF0117)
            .map(|_| errs.len() - 1);
        let tail = stop.map(|i| errs.remove(i));
        errs.sort_by_key(start);
        errs.extend(tail);
        errs
    }

    fn eof_pos(&self) -> Pos {
        Pos {
            start: self.text.len(),
            end: self.text.len(),
            line: self.lx.line,
        }
    }

    fn lex(&mut self) -> R<Option<Tok<'a>>> {
        if self.full {
            return Err(Stop);
        }
        match self.lx.next() {
            Ok(t) => Ok(t),
            Err(e) => self.fail(SPF0102, e.pos, e.msg),
        }
    }

    fn peek(&mut self) -> R<Option<Tok<'a>>> {
        if let Some(t) = self.peeked {
            return Ok(t);
        }
        let t = self.lex()?;
        self.peeked = Some(t);
        Ok(t)
    }

    fn next(&mut self) -> R<Option<Tok<'a>>> {
        match self.peeked.take() {
            Some(t) => Ok(t),
            None => self.lex(),
        }
    }

    /// The next token, which must exist.
    fn need(&mut self, what: &str) -> R<Tok<'a>> {
        let Some(t) = self.next()? else {
            let pos = self.eof_pos();
            return self.fail(
                SPF0104,
                pos,
                &format!("the file ends where {what} is expected"),
            );
        };
        Ok(t)
    }

    /// The next token, a name: not quoted and not a keyword.
    fn name(&mut self, what: &str) -> R<Tok<'a>> {
        let t = self.need(what)?;
        if t.quoted || is_kw(&t) {
            return self.fail(
                SPF0103,
                t.pos,
                &format!("{what} is expected, found {}", shown(&t)),
            );
        }
        Ok(t)
    }

    fn quoted(&mut self, what: &str) -> R<Tok<'a>> {
        let t = self.need(what)?;
        if !t.quoted {
            return self.fail(
                SPF0103,
                t.pos,
                &format!("{what} in quotes is expected, found {}", shown(&t)),
            );
        }
        Ok(t)
    }

    fn skip_note(&mut self, ctx: &'static str, name: &'static str, pos: Pos) {
        let note = lookup(ctx, name).map_or("", |c| c.note);
        self.skipped
            .entry((ctx, name))
            .and_modify(|s| s.count += 1)
            .or_insert(Skipped {
                count: 1,
                first: pos,
                note,
            });
    }

    fn notes(&self) -> Vec<Diagnostic> {
        let mut v: Vec<(&(&str, &str), &Skipped)> = self.skipped.iter().collect();
        v.sort_by_key(|(_, s)| s.first.start);
        v.into_iter()
            .map(|((ctx, name), s)| {
                let msg = ignored_message(name, ctx, s.count, s.note);
                diag(self.file, SPF0120, s.first, &msg)
            })
            .collect()
    }

    /// The value of the token `t` in the file units, converted by `kind`.
    fn value_of(&mut self, t: Tok<'a>, kind: Kind) -> R<f64> {
        if t.quoted || is_kw(&t) {
            return self.fail(
                SPF0103,
                t.pos,
                &format!("a number is expected, found {}", shown(&t)),
            );
        }
        if numeric_like(t.text) && t.text.contains(':') {
            self.error(
                SPF0113,
                t.pos,
                &format!(
                    "{:?} is a min:typ:max triple, which the reader does not read",
                    t.text
                ),
            );
            return Ok(0.0);
        }
        let Some(v) = number(t.text) else {
            return self.fail(
                SPF0110,
                t.pos,
                &format!("{:?} is not a finite number", t.text),
            );
        };
        let out = match kind {
            Kind::Cap => v * self.h.cap_mul,
            Kind::Res => v * self.h.res_mul / 1000.0,
            Kind::Plain => v,
        };
        if !out.is_finite() {
            return self.fail(
                SPF0110,
                t.pos,
                &format!("{:?} is not finite after the unit is applied", t.text),
            );
        }
        Ok(out)
    }

    fn value(&mut self, kind: Kind) -> R<f64> {
        let t = self.need("a number")?;
        self.value_of(t, kind)
    }

    fn integer(&mut self, what: &str) -> R<u64> {
        let t = self.need(what)?;
        if !t.quoted
            && !t.text.is_empty()
            && t.text.bytes().all(|b| b.is_ascii_digit())
            && let Ok(v) = t.text.parse::<u64>()
        {
            return Ok(v);
        }
        self.fail(
            SPF0110,
            t.pos,
            &format!("{what} is expected, found {}", shown(&t)),
        )
    }

    fn direction(&mut self) -> R<SpefDir> {
        let t = self.need("a direction")?;
        if t.quoted || is_kw(&t) {
            return self.fail(
                SPF0103,
                t.pos,
                &format!("a direction is expected, found {}", shown(&t)),
            );
        }
        Ok(match t.text {
            "I" => SpefDir::Input,
            "O" => SpefDir::Output,
            "B" => SpefDir::Both,
            other => {
                self.error(
                    SPF0111,
                    t.pos,
                    &format!("the direction {other:?} is not I, O or B"),
                );
                SpefDir::Input
            }
        })
    }

    /// The row class of the keyword `t` in `ctx`, or the error for a keyword that has none.
    fn class(&mut self, ctx: &'static str, t: &Tok<'a>) -> R<Support> {
        if let Some(c) = lookup(ctx, t.text) {
            return Ok(c.support);
        }
        if known(t.text) {
            return self.fail(
                SPF0103,
                t.pos,
                &format!("{} is not allowed in {ctx}", t.text),
            );
        }
        if is_kw(t) {
            return self.fail(SPF0121, t.pos, &format!("{} is not a SPEF keyword", t.text));
        }
        self.fail(
            SPF0103,
            t.pos,
            &format!("a keyword is expected in {ctx}, found {}", shown(t)),
        )
    }

    // ----- header -----

    fn parse(&mut self) -> R<()> {
        self.prologue()?;
        self.sections(None)
    }

    /// The header and the sections before the first `*D_NET`, which is the next token after.
    fn prologue(&mut self) -> R<()> {
        loop {
            let Some(t) = self.peek()? else {
                let pos = self.eof_pos();
                return self.check_header(pos);
            };
            if is_kw(&t) && lookup("header", t.text).is_some() {
                self.next()?;
                self.header_item(t)?;
            } else {
                self.check_header(t.pos)?;
                break;
            }
        }
        self.sections(Some("*D_NET"))
    }

    /// The sections after the header, up to the end or up to the first keyword `before`.
    fn sections(&mut self, before: Option<&str>) -> R<()> {
        while let Some(t) = self.peek()? {
            if before.is_some_and(|b| is_kw(&t) && t.text == b) {
                break;
            }
            if !is_kw(&t) {
                return self.fail(
                    SPF0103,
                    t.pos,
                    &format!("a section keyword is expected, found {}", shown(&t)),
                );
            }
            self.class("top", &t)?;
            self.next()?;
            match t.text {
                "*NAME_MAP" => self.name_map_section()?,
                "*PORTS" => self.ports_section()?,
                "*POWER_NETS" | "*GROUND_NETS" => {
                    self.skip_note("top", name_of(t.text), t.pos);
                    while let Some(n) = self.peek()? {
                        if is_kw(&n) {
                            break;
                        }
                        self.next()?;
                    }
                }
                "*PHYSICAL_PORTS" => {
                    self.skip_note("top", "*PHYSICAL_PORTS", t.pos);
                    while let Some(n) = self.peek()? {
                        if is_kw(&n) && lookup("top", n.text).is_some() {
                            break;
                        }
                        self.next()?;
                    }
                }
                "*DEFINE" | "*PDEFINE" => {
                    self.skip_note("top", name_of(t.text), t.pos);
                    loop {
                        let n = self.need("the quoted entity of a definition")?;
                        if n.quoted {
                            break;
                        }
                        if is_kw(&n) {
                            return self.fail(
                                SPF0103,
                                n.pos,
                                &format!("a quoted entity is expected, found {}", shown(&n)),
                            );
                        }
                    }
                }
                "*D_NET" => self.d_net(t)?,
                _ => {
                    // *R_NET, *D_PNET, *R_PNET: rejected as a whole.
                    self.error(
                        SPF0118,
                        t.pos,
                        &format!("{} describes a net the reader does not support", t.text),
                    );
                    loop {
                        let n = self.need("*END")?;
                        if !n.quoted && n.text == "*END" {
                            break;
                        }
                    }
                }
            }
        }
        Ok(())
    }

    fn check_header(&mut self, at: Pos) -> R<()> {
        for r in REQUIRED {
            if !self.h.seen.contains(r) {
                return self.fail(
                    SPF0105,
                    at,
                    &format!("the header has no {r}, which the reader needs"),
                );
            }
        }
        Ok(())
    }

    fn once(&mut self, t: &Tok<'a>) -> R<()> {
        let name = lookup("header", t.text).map_or("", |c| c.name);
        if self.h.seen.contains(&name) {
            return self.fail(SPF0119, t.pos, &format!("{name} occurs twice"));
        }
        self.h.seen.push(name_of_header(name));
        Ok(())
    }

    fn header_item(&mut self, t: Tok<'a>) -> R<()> {
        self.once(&t)?;
        match t.text {
            "*DESIGN" => {
                let q = self.quoted("the name of the design")?;
                self.h.design = unquote(q.text);
            }
            "*SPEF" | "*DATE" | "*VENDOR" | "*PROGRAM" | "*VERSION" => {
                self.quoted("a string")?;
            }
            "*DESIGN_FLOW" => {
                self.quoted("a string")?;
                while self.peek()?.is_some_and(|n| n.quoted) {
                    self.next()?;
                }
            }
            "*DIVIDER" | "*DELIMITER" => {
                let n = self.need("a character")?;
                let c = single(n.text).filter(|c| ".:/|".contains(*c));
                let Some(c) = c.filter(|_| !n.quoted) else {
                    return self.fail(
                        SPF0107,
                        n.pos,
                        &format!("{} is not one of . / | :", shown(&n)),
                    );
                };
                if t.text == "*DIVIDER" {
                    self.h.divider = c;
                } else {
                    self.h.delimiter = c;
                }
                if self.h.seen.contains(&"*DIVIDER")
                    && self.h.seen.contains(&"*DELIMITER")
                    && self.h.divider == self.h.delimiter
                {
                    return self.fail(
                        SPF0107,
                        n.pos,
                        "the divider and the delimiter are the same character",
                    );
                }
            }
            "*BUS_DELIMITER" => self.bus_delimiter()?,
            "*T_UNIT" | "*C_UNIT" | "*R_UNIT" | "*L_UNIT" => self.unit(t)?,
            _ => {}
        }
        Ok(())
    }

    fn bus_delimiter(&mut self) -> R<()> {
        let n = self.need("a bus delimiter")?;
        let mut chars = n.text.chars();
        let (a, b) = (chars.next(), chars.next());
        let rest = chars.next();
        let mut close = b;
        if !n.quoted && a.is_some() && b.is_none() {
            // `[ ]` as two tokens.
            if let Some(m) = self.peek()?
                && !m.quoted
                && m.text.chars().count() == 1
                && a.is_some_and(|a| "[{(<".contains(a))
            {
                self.next()?;
                close = m.text.chars().next();
            }
        }
        let pair = match (a, close, rest) {
            (Some('['), Some(']'), None) => Some(Some(('[', ']'))),
            (Some('{'), Some('}'), None) => Some(Some(('{', '}'))),
            (Some('('), Some(')'), None) => Some(Some(('(', ')'))),
            (Some('<'), Some('>'), None) => Some(Some(('<', '>'))),
            (Some(':' | '.'), None, None) => Some(None),
            _ => None,
        };
        match pair {
            Some(p) if !n.quoted => {
                self.h.bus = p;
                Ok(())
            }
            _ => self.fail(
                SPF0107,
                n.pos,
                &format!("{} is not one of [] {{}} () <> : .", shown(&n)),
            ),
        }
    }

    fn unit(&mut self, t: Tok<'a>) -> R<()> {
        let s = self.need("a unit scale")?;
        let scale = if s.quoted { None } else { number(s.text) };
        let Some(scale) = scale.filter(|v| *v > 0.0) else {
            return self.fail(
                SPF0106,
                s.pos,
                &format!("{} is not a positive unit scale", shown(&s)),
            );
        };
        let w = self.need("a unit word")?;
        let word = w.text.to_ascii_uppercase();
        let ok = match (t.text, word.as_str()) {
            ("*T_UNIT", "NS" | "PS") | ("*L_UNIT", "HENRY" | "MH" | "UH") => true,
            ("*C_UNIT", "PF") => {
                self.h.cap_mul = scale * 1000.0;
                true
            }
            ("*C_UNIT", "FF") => {
                self.h.cap_mul = scale;
                true
            }
            ("*R_UNIT", "OHM") => {
                self.h.res_mul = scale;
                true
            }
            ("*R_UNIT", "KOHM") => {
                self.h.res_mul = scale * 1000.0;
                true
            }
            _ => false,
        };
        if !ok || w.quoted {
            return self.fail(
                SPF0106,
                w.pos,
                &format!("{} is not a unit word of {}", shown(&w), t.text),
            );
        }
        Ok(())
    }

    // ----- name map and ports -----

    fn name_map_section(&mut self) -> R<()> {
        self.name_map = true;
        while let Some(t) = self.peek()? {
            let Some(idx) = index_of(&t) else { break };
            self.next()?;
            let v = self.need("the name of a name map entry")?;
            if is_kw(&v) {
                return self.fail(
                    SPF0103,
                    v.pos,
                    &format!("a name is expected, found {}", shown(&v)),
                );
            }
            match idx {
                Index::Of(i) => {
                    if Arc::make_mut(&mut self.names).insert(i, v.text).is_some() {
                        self.error(
                            SPF0109,
                            t.pos,
                            &format!("the name map index {} is defined twice", t.text),
                        );
                    }
                }
                Index::TooLarge => self.error(
                    SPF0108,
                    t.pos,
                    &format!("{} is too large for a name map index", t.text),
                ),
            }
        }
        Ok(())
    }

    fn ports_section(&mut self) -> R<()> {
        while let Some(t) = self.peek()? {
            if is_kw(&t) {
                break;
            }
            let name = self.name("a port name")?;
            let dir = self.direction()?;
            self.attrs("*PORTS")?;
            self.ports.push(RawPort {
                name: name.text,
                dir,
                pos: t.pos,
            });
        }
        Ok(())
    }

    /// The attributes of a port or pin; a supported one is kept, an ignored one is noted.
    fn attrs(&mut self, ctx: &'static str) -> R<Attrs<'a>> {
        let mut out = Attrs::default();
        while let Some(t) = self.peek()? {
            if !is_kw(&t) || !matches!(t.text, "*C" | "*L" | "*S" | "*D") {
                break;
            }
            self.next()?;
            let keep = self.class(ctx, &t)? == Support::Supported;
            match t.text {
                "*C" => {
                    let x = self.value(Kind::Plain)?;
                    let y = self.value(Kind::Plain)?;
                    if keep {
                        out.xy = Some((x, y));
                    }
                }
                "*L" => {
                    self.value(Kind::Plain)?;
                }
                "*S" => {
                    self.value(Kind::Plain)?;
                    self.value(Kind::Plain)?;
                    for _ in 0..2 {
                        if self
                            .peek()?
                            .is_some_and(|n| !n.quoted && number(n.text).is_some())
                        {
                            self.next()?;
                        }
                    }
                }
                _ => {
                    let c = self.need("a cell name")?;
                    if c.quoted || is_kw(&c) {
                        return self.fail(
                            SPF0103,
                            c.pos,
                            &format!("a cell name is expected, found {}", shown(&c)),
                        );
                    }
                    if keep {
                        out.cell = Some(c.text);
                    }
                }
            }
            if !keep {
                self.skip_note(ctx, name_of(t.text), t.pos);
            }
        }
        Ok(out)
    }

    // ----- nets -----

    fn d_net(&mut self, start: Tok<'a>) -> R<()> {
        let name = self.name("a net name")?;
        self.value(Kind::Plain)?;
        let mut net = RawNet {
            name: name.text,
            pos: name.pos,
            conns: Vec::new(),
            caps: Vec::new(),
            res: Vec::new(),
        };
        let _ = start;
        loop {
            let t = self.need("*END")?;
            if !is_kw(&t) {
                return self.fail(
                    SPF0103,
                    t.pos,
                    &format!("a keyword of the net is expected, found {}", shown(&t)),
                );
            }
            self.class("*D_NET", &t)?;
            match t.text {
                "*END" => break,
                "*V" => {
                    self.integer("a routing confidence")?;
                    self.skip_note("*D_NET", "*V", t.pos);
                }
                "*INDUC" => {
                    self.skip_note("*D_NET", "*INDUC", t.pos);
                    while self.peek()?.is_some_and(|n| !is_kw(&n)) {
                        self.next()?;
                    }
                }
                "*CONN" => self.conn_section(&mut net)?,
                "*CAP" => self.cap_section(&mut net)?,
                _ => self.res_section(&mut net)?,
            }
        }
        self.nets.push(net);
        Ok(())
    }

    fn conn_section(&mut self, net: &mut RawNet<'a>) -> R<()> {
        while let Some(t) = self.peek()? {
            if !is_kw(&t) || !matches!(t.text, "*P" | "*I" | "*N") {
                break;
            }
            self.next()?;
            match t.text {
                "*P" => {
                    let name = self.name("a port name")?;
                    let dir = self.direction()?;
                    let a = self.attrs("*P")?;
                    net.conns.push(RawConn::Port {
                        name: name.text,
                        dir,
                        xy: a.xy,
                        pos: t.pos,
                    });
                }
                "*I" => {
                    let node = self.name("an instance pin")?;
                    let dir = self.direction()?;
                    let a = self.attrs("*I")?;
                    net.conns.push(RawConn::Pin {
                        node: node.text,
                        dir,
                        xy: a.xy,
                        cell: a.cell,
                        pos: t.pos,
                    });
                }
                _ => {
                    self.name("an internal node")?;
                    let c = self.need("*C")?;
                    if c.quoted || c.text != "*C" {
                        return self.fail(
                            SPF0103,
                            c.pos,
                            &format!("*C is expected after an internal node, found {}", shown(&c)),
                        );
                    }
                    self.value(Kind::Plain)?;
                    self.value(Kind::Plain)?;
                    self.skip_note("*CONN", "*N", t.pos);
                }
            }
        }
        Ok(())
    }

    fn cap_section(&mut self, net: &mut RawNet<'a>) -> R<()> {
        while let Some(t) = self.peek()? {
            if is_kw(&t) {
                break;
            }
            self.integer("a capacitor number")?;
            let a = self.name("a node")?;
            let t3 = self.need("a node or a value")?;
            let (b, ff) = if !t3.quoted && numeric_like(t3.text) {
                (None, self.value_of(t3, Kind::Cap)?)
            } else {
                if t3.quoted || is_kw(&t3) {
                    return self.fail(
                        SPF0103,
                        t3.pos,
                        &format!("a node or a value is expected, found {}", shown(&t3)),
                    );
                }
                (Some(t3.text), self.value(Kind::Cap)?)
            };
            net.caps.push(RawCap {
                a: a.text,
                b,
                ff,
                pos: t.pos,
            });
        }
        Ok(())
    }

    fn res_section(&mut self, net: &mut RawNet<'a>) -> R<()> {
        while let Some(t) = self.peek()? {
            if is_kw(&t) {
                break;
            }
            self.integer("a resistor number")?;
            let a = self.name("a node")?;
            let b = self.name("a node")?;
            let kohm = self.value(Kind::Res)?;
            net.res.push(RawRes {
                a: a.text,
                b: b.text,
                kohm,
                pos: t.pos,
            });
        }
        Ok(())
    }

    // ----- names -----

    /// The text a name stands for: `*<n>` through the name map.
    fn mapped(&mut self, raw: &'a str, pos: Pos) -> Option<&'a str> {
        let Some(digits) = raw.strip_prefix('*') else {
            return Some(raw);
        };
        if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
            return Some(raw);
        }
        let found = digits.parse::<u64>().ok().and_then(|i| self.names.get(&i));
        if let Some(v) = found {
            Some(*v)
        } else {
            self.error(
                SPF0108,
                pos,
                &format!("the name map has no entry for {raw}"),
            );
            None
        }
    }

    /// The name without escapes and with the divider written as `/`.
    fn unescape(&mut self, raw: &str, pos: Pos) -> Option<String> {
        let mut out = String::with_capacity(raw.len());
        let mut it = raw.chars();
        while let Some(c) = it.next() {
            if c == '\\' {
                let Some(n) = it.next() else {
                    self.error(
                        SPF0112,
                        pos,
                        &format!("the name {raw:?} ends in a backslash"),
                    );
                    return None;
                };
                out.push(n);
            } else if c == self.h.divider {
                out.push(craft_core::hier_name::SEP);
            } else {
                out.push(c);
            }
        }
        Some(out)
    }

    /// The last character of `raw` that is `c` and not escaped.
    fn last_unescaped(raw: &str, c: char) -> Option<usize> {
        let b = raw.as_bytes();
        let mut i = 0;
        let mut found = None;
        while i < b.len() {
            if b[i] == b'\\' {
                i += 2;
                continue;
            }
            if char::from(b[i]) == c && c.is_ascii() {
                found = Some(i);
            }
            i += 1;
        }
        found
    }

    /// True when `raw` ends in an escaped closing bus delimiter of the header (`a\[1\]` with
    /// `*BUS_DELIMITER [ ]`). Any other escaped last character (`x\z`, `x\/`, a `]` when the
    /// delimiter is `< >`, which the writer escapes in every name) says nothing about a bit.
    fn ends_escaped(&self, raw: &str) -> bool {
        let Some((_, close)) = self.h.bus else {
            return false;
        };
        if !close.is_ascii() || !raw.ends_with(close) {
            return false;
        }
        let b = raw.as_bytes();
        let mut i = 0;
        while i < b.len() {
            if b[i] == b'\\' {
                if i + 2 >= b.len() {
                    return i + 2 == b.len();
                }
                i += 2;
                continue;
            }
            i += 1;
        }
        false
    }

    /// The name and the bus bit of a net text (after the name map).
    fn net_key(&mut self, raw: &str, pos: Pos) -> Option<NetKey> {
        if let Some((open, close)) = self.h.bus
            && raw.ends_with(close)
            && let Some(p) = Self::last_unescaped(raw, open)
            && p + 1 < raw.len() - 1
            && p > 0
            && Self::last_unescaped(raw, close) == Some(raw.len() - 1)
        {
            let inner = &raw[p + 1..raw.len() - 1];
            let digits = inner.strip_prefix('-').unwrap_or(inner);
            // A bit has one written form, as `craft_core::names::split_bus_bit` reads it: `a[03]`
            // and `a[-0]` are scalar names.
            if !digits.is_empty()
                && digits.bytes().all(|b| b.is_ascii_digit())
                && let Ok(bit) = inner.parse::<i32>()
                && bit.to_string() == inner
            {
                return Some((self.unescape(&raw[..p], pos)?, Some(bit)));
            }
        }
        Some((self.unescape(raw, pos)?, None))
    }

    /// A node of the net `cur`.
    fn node(
        &mut self,
        raw: &'a str,
        pos: Pos,
        nets: &HashMap<NetKey, usize>,
        cur: &NetKey,
    ) -> Option<Node> {
        let delim = self.h.delimiter;
        let Some(at) = Self::last_unescaped(raw, delim) else {
            let m = self.mapped(raw, pos)?;
            return self.unescape(m, pos).map(Node::Port);
        };
        let (pre, suf) = (&raw[..at], &raw[at + 1..]);
        if pre.is_empty() || suf.is_empty() {
            self.error(
                SPF0112,
                pos,
                &format!("the node {raw:?} has an empty part before or after the delimiter"),
            );
            return None;
        }
        let pre = self.mapped(pre, pos)?;
        if suf.bytes().all(|b| b.is_ascii_digit()) {
            let key = self.net_key(pre, pos)?;
            if nets.contains_key(&key) {
                let Ok(n) = suf.parse::<u32>() else {
                    self.error(
                        SPF0112,
                        pos,
                        &format!("the node number in {raw:?} does not fit 32 bits"),
                    );
                    return None;
                };
                return Some(if key == *cur {
                    Node::Internal(n)
                } else {
                    Node::Other {
                        net: key.0,
                        bit: key.1,
                        n,
                    }
                });
            }
        }
        let inst = self.unescape(pre, pos)?;
        let pin = self.unescape(suf, pos)?;
        Some(Node::Pin { inst, pin })
    }

    /// A node that must belong to the net.
    fn own(
        &mut self,
        raw: &'a str,
        pos: Pos,
        nets: &HashMap<NetKey, usize>,
        cur: &NetKey,
    ) -> Option<SpefNode> {
        let node = self.node(raw, pos, nets, cur)?;
        self.own_node(node, raw, pos)
    }

    /// `node`, read from `raw`, as a node of the net; a node of another net is `SPF0115`.
    fn own_node(&mut self, node: Node, raw: &str, pos: Pos) -> Option<SpefNode> {
        Some(match node {
            Node::Port(p) => SpefNode::Port(p),
            Node::Pin { inst, pin } => SpefNode::Pin { inst, pin },
            Node::Internal(n) => SpefNode::Internal(n),
            Node::Other { .. } => {
                self.error(
                    SPF0115,
                    pos,
                    &format!("the node {raw:?} is an internal node of another net"),
                );
                return None;
            }
        })
    }

    fn dir_conn(&mut self, c: &RawConn<'a>) -> Option<SpefConn> {
        match c {
            RawConn::Port { name, dir, xy, pos } => {
                let m = self.mapped(name, *pos)?;
                Some(SpefConn::Port {
                    name: self.unescape(m, *pos)?,
                    dir: *dir,
                    xy: *xy,
                })
            }
            RawConn::Pin {
                node,
                dir,
                xy,
                cell,
                pos,
            } => {
                let Some(at) = Self::last_unescaped(node, self.h.delimiter) else {
                    self.error(
                        SPF0112,
                        *pos,
                        &format!("the pin {node:?} has no pin delimiter"),
                    );
                    return None;
                };
                let (pre, suf) = (&node[..at], &node[at + 1..]);
                if pre.is_empty() || suf.is_empty() {
                    self.error(
                        SPF0112,
                        *pos,
                        &format!(
                            "the pin {node:?} has an empty part before or after the delimiter"
                        ),
                    );
                    return None;
                }
                let pre = self.mapped(pre, *pos)?;
                let cell = match cell {
                    Some(c) => {
                        let c = self.mapped(c, *pos)?;
                        Some(self.unescape(c, *pos)?)
                    }
                    None => None,
                };
                Some(SpefConn::Pin {
                    inst: self.unescape(pre, *pos)?,
                    pin: self.unescape(suf, *pos)?,
                    dir: *dir,
                    xy: *xy,
                    cell,
                })
            }
        }
    }

    /// The ports of `*PORTS`, resolved.
    fn header_ports(&mut self) -> Vec<(String, SpefDir)> {
        let ports = std::mem::take(&mut self.ports);
        let mut header_ports = Vec::new();
        for p in &ports {
            let name = self
                .mapped(p.name, p.pos)
                .and_then(|m| self.unescape(m, p.pos));
            if let Some(name) = name {
                header_ports.push((name, p.dir));
            }
        }
        header_ports
    }

    /// The header of the model; `None` when a port has an error.
    fn header(&mut self) -> Option<SpefHeader> {
        let ports = self.header_ports();
        self.errors.is_empty().then(|| SpefHeader {
            design: std::mem::take(&mut self.h.design),
            name_map: self.name_map,
            ports,
        })
    }

    /// The net `n` of the file, whose name is `key`; `escaped` when its name ends in an escaped
    /// closing bus delimiter. `set` holds the names of the nets of the file.
    fn resolve_net(
        &mut self,
        n: &RawNet<'a>,
        key: NetKey,
        escaped: bool,
        set: &HashMap<NetKey, usize>,
    ) -> SpefNet {
        // A bit of the file is never escaped text, and the flag is about a name that also
        // reads as a bus bit (`a\[03\]` is no bit in either spelling).
        let escaped = escaped
            && key.1.is_none()
            && self
                .h
                .bus
                .is_some_and(|b| craft_core::names::split_bus_bit(&key.0, b).is_some());
        let mut conns = Vec::with_capacity(n.conns.len());
        for c in &n.conns {
            conns.extend(self.dir_conn(c));
        }
        // The pins and ports of this net: a coupling capacitor names one of them, and its
        // other node may belong to another net.
        let own_pins: HashSet<(&str, &str)> = conns
            .iter()
            .filter_map(|c| match c {
                SpefConn::Pin { inst, pin, .. } => Some((inst.as_str(), pin.as_str())),
                SpefConn::Port { .. } => None,
            })
            .collect();
        let own_ports: HashSet<&str> = conns
            .iter()
            .filter_map(|c| match c {
                SpefConn::Port { name, .. } => Some(name.as_str()),
                SpefConn::Pin { .. } => None,
            })
            .collect();
        let is_own = |x: &Node| match x {
            Node::Internal(_) => true,
            Node::Pin { inst, pin } => own_pins.contains(&(inst.as_str(), pin.as_str())),
            Node::Port(p) => own_ports.contains(p.as_str()),
            Node::Other { .. } => false,
        };
        let mut caps = Vec::with_capacity(n.caps.len());
        for c in &n.caps {
            let (a, b) = match c.b {
                None => (self.own(c.a, c.pos, set, &key), Some(None)),
                Some(raw) => {
                    let na = self.node(c.a, c.pos, set, &key);
                    let nb = self.node(raw, c.pos, set, &key);
                    match (na, nb) {
                        // A coupling capacitor is symmetric: it is written in the section of
                        // both nets in the same node order, so a node of another net (an
                        // internal node, or a pin or port that is not on this net) may come
                        // first and the node of this net second. Both orders are the same
                        // capacitor.
                        (Some(first), Some(second))
                            if !is_own(&first)
                                && (is_own(&second)
                                    || (matches!(first, Node::Other { .. })
                                        && !matches!(second, Node::Other { .. }))) =>
                        {
                            let partner = match first {
                                Node::Port(p) => SpefPartner::Port(p),
                                Node::Pin { inst, pin } => SpefPartner::Pin { inst, pin },
                                Node::Internal(n) => SpefPartner::Node {
                                    net: key.0.clone(),
                                    bit: key.1,
                                    n,
                                },
                                Node::Other { net, bit, n } => SpefPartner::Node { net, bit, n },
                            };
                            (self.own_node(second, raw, c.pos), Some(Some(partner)))
                        }
                        (na, nb) => (
                            na.and_then(|x| self.own_node(x, c.a, c.pos)),
                            nb.map(|x| {
                                Some(match x {
                                    Node::Port(p) => SpefPartner::Port(p),
                                    Node::Pin { inst, pin } => SpefPartner::Pin { inst, pin },
                                    Node::Internal(i) => SpefPartner::Node {
                                        net: key.0.clone(),
                                        bit: key.1,
                                        n: i,
                                    },
                                    Node::Other { net, bit, n } => {
                                        SpefPartner::Node { net, bit, n }
                                    }
                                })
                            }),
                        ),
                    }
                }
            };
            if let (Some(a), Some(b)) = (a, b) {
                caps.push(SpefCap { a, b, ff: c.ff });
            }
        }
        let mut res = Vec::with_capacity(n.res.len());
        for r in &n.res {
            let a = self.own(r.a, r.pos, set, &key);
            let b = self.own(r.b, r.pos, set, &key);
            if let (Some(a), Some(b)) = (a, b) {
                res.push((a, b, r.kohm));
            }
        }
        SpefNet {
            name: key.0,
            bit: key.1,
            escaped,
            conns,
            caps,
            res,
        }
    }

    fn resolve(&mut self) -> Spef {
        let header_ports = self.header_ports();
        let raw_nets = std::mem::take(&mut self.nets);
        // The names of the nets, with the position of the net in the file.
        let mut keys: Vec<Option<NetKey>> = Vec::with_capacity(raw_nets.len());
        let mut escaped: Vec<bool> = Vec::with_capacity(raw_nets.len());
        let mut set: HashMap<NetKey, usize> = HashMap::new();
        for (i, n) in raw_nets.iter().enumerate() {
            let mapped = self.mapped(n.name, n.pos);
            escaped.push(mapped.is_some_and(|m| self.ends_escaped(m)));
            let key = mapped.and_then(|m| self.net_key(m, n.pos));
            if let Some(k) = &key
                && set.insert(k.clone(), i).is_some()
            {
                self.error(
                    SPF0114,
                    n.pos,
                    &format!("the net {:?} is defined twice", k.0),
                );
            }
            keys.push(key);
        }
        let mut nets = Vec::with_capacity(raw_nets.len());
        for ((n, key), escaped) in raw_nets.iter().zip(keys).zip(escaped) {
            let Some(key) = key else { continue };
            nets.push(self.resolve_net(n, key, escaped, &set));
        }
        Spef {
            header: SpefHeader {
                design: std::mem::take(&mut self.h.design),
                name_map: self.name_map,
                ports: header_ports,
            },
            nets,
            bus_delimiter: self.h.bus,
        }
    }
}

/// The static name of a keyword of the table, for the fold of the notes.
fn name_of(s: &str) -> &'static str {
    crate::constructs::CONSTRUCTS
        .iter()
        .find(|c| c.name == s)
        .map_or("", |c| c.name)
}

fn name_of_header(s: &str) -> &'static str {
    crate::constructs::CONSTRUCTS
        .iter()
        .find(|c| c.context == "header" && c.name == s)
        .map_or("", |c| c.name)
}

/// The only character of `s`.
fn single(s: &str) -> Option<char> {
    let mut it = s.chars();
    let c = it.next()?;
    it.next().is_none().then_some(c)
}

/// The index of a name map token `*<digits>`, if it is one.
fn index_of(t: &Tok<'_>) -> Option<Index> {
    let d = t.text.strip_prefix('*')?;
    if t.quoted || d.is_empty() || !d.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    Some(d.parse::<u64>().map_or(Index::TooLarge, Index::Of))
}

/// A name map index.
enum Index {
    Of(u64),
    TooLarge,
}

/// A token for a message, cut to a short length.
fn shown(t: &Tok<'_>) -> String {
    let s: String = t.text.chars().take(40).collect();
    if t.quoted {
        format!("the string {s:?}")
    } else {
        format!("`{s}`")
    }
}
