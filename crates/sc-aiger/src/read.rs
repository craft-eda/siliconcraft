//! The AIGER reader.
//!
//! The reader is strict and stops at the first broken rule. It never allocates by a count of
//! the header before it has checked the count against the bytes that are left, and it never
//! allocates by `M`: the variables a file defines are kept in a set that grows with the
//! definitions it reads. Every loop is iterative, so a deep chain of ANDs cannot overflow the
//! stack.

use std::collections::{BTreeMap, HashMap, HashSet};

use sc_api::diag::{Code, Diagnostic, Location};

use crate::codes::{
    BIT0201, BIT0202, BIT0203, BIT0204, BIT0205, BIT0206, BIT0207, BIT0208, BIT0209, BIT0210,
    BIT0211, BIT0212, BIT0213, BIT0214,
};
use crate::model::{Aig, AigAnd, AigLatch, Reset, SymKind, Symbol};

/// A binary file may declare this many implicit inputs per byte of input, plus
/// [`IMPLICIT_SLACK`]. The binary form lists no input, so the counts alone cannot bound the
/// memory of the inputs.
const IMPLICIT_PER_BYTE: u64 = 8;
const IMPLICIT_SLACK: u64 = 1024;

/// A byte range of the input.
#[derive(Clone, Copy, Debug)]
struct Span {
    start: usize,
    end: usize,
}

/// Why a number token failed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum NumErr {
    /// Not a decimal number in the form of the format: empty, a non-digit or a leading zero.
    Form,
    /// A decimal number above `u32::MAX`.
    Overflow,
}

fn num(tok: &[u8]) -> Result<u32, NumErr> {
    if tok.is_empty() || !tok.iter().all(u8::is_ascii_digit) || (tok.len() > 1 && tok[0] == b'0') {
        return Err(NumErr::Form);
    }
    let mut x: u64 = 0;
    for &d in tok {
        x = x * 10 + u64::from(d - b'0');
        if x > u64::from(u32::MAX) {
            return Err(NumErr::Overflow);
        }
    }
    u32::try_from(x).map_err(|_| NumErr::Overflow)
}

/// Decodes the varint at `pos`. Returns the value and the position after it, or the code
/// with the byte range of the fault.
pub(crate) fn decode_varint(data: &[u8], pos: usize) -> Result<(u32, usize), (Code, usize, usize)> {
    let mut x: u64 = 0;
    for i in 0..5usize {
        let Some(&b) = data.get(pos + i) else {
            return Err((BIT0210, pos, data.len()));
        };
        x |= u64::from(b & 0x7f) << (7 * i);
        if b & 0x80 == 0 {
            let end = pos + i + 1;
            if (i > 0 && b == 0) || x > u64::from(u32::MAX) {
                return Err((BIT0208, pos, end));
            }
            return u32::try_from(x)
                .map(|v| (v, end))
                .map_err(|_| (BIT0208, pos, end));
        }
    }
    Err((BIT0208, pos, pos + 5))
}

/// Checks that every byte offset of an input of `len` bytes fits a span.
///
/// # Errors
/// `BIT0214` when `len` is above `u32::MAX`.
pub(crate) fn check_len(len: usize, file: &str) -> Result<(), Diagnostic> {
    if u32::try_from(len).is_ok() {
        return Ok(());
    }
    Err(Diagnostic::new(
        BIT0214,
        format!("the input has {len} bytes, more than {}", u32::MAX),
    )
    .at(Location::Span {
        file: file.to_owned(),
        start: 0,
        end: 0,
    }))
}

/// Reads an AIGER file in either form.
///
/// The file is checked against the rules of the two reports (see the module docs of
/// [`aiger`](super)). The result keeps symbols sorted by kind and position, whatever their
/// order in the file.
///
/// # Errors
/// The first broken rule, as one diagnostic with a span: `BIT0201` header, `BIT0202` count,
/// `BIT0203` literal, `BIT0204` defined twice, `BIT0205` not defined, `BIT0206` cycle,
/// `BIT0207` latch reset, `BIT0208` binary AND, `BIT0209` symbol, `BIT0210` input ends early,
/// `BIT0211` name not UTF-8, `BIT0212` line form.
pub fn read(data: &[u8], file: &str) -> Result<Aig, Vec<Diagnostic>> {
    let mut r = Reader { data, pos: 0, file };
    r.run().map_err(|d| vec![d])
}

struct Header {
    binary: bool,
    m: u32,
    i: u32,
    l: u32,
    o: u32,
    a: u32,
    b: u32,
    c: u32,
    j: u32,
    f: u32,
}

struct Reader<'a> {
    data: &'a [u8],
    pos: usize,
    file: &'a str,
}

impl<'a> Reader<'a> {
    fn err(&self, code: Code, span: Span, msg: impl Into<String>) -> Diagnostic {
        let end = span.end.min(self.data.len());
        let start = span.start.min(end);
        Diagnostic::new(code, msg).at(Location::Span {
            file: self.file.to_owned(),
            start: u32::try_from(start).unwrap_or(u32::MAX),
            end: u32::try_from(end).unwrap_or(u32::MAX),
        })
    }

    fn at_end(&self) -> Span {
        Span {
            start: self.data.len(),
            end: self.data.len(),
        }
    }

    /// The next line without its line feed, with its span.
    fn line(&mut self) -> Result<(&'a [u8], Span), Diagnostic> {
        let rest = &self.data[self.pos..];
        let Some(n) = rest.iter().position(|&b| b == b'\n') else {
            return Err(self.err(
                BIT0210,
                Span {
                    start: self.pos,
                    end: self.data.len(),
                },
                "the input ends before the end of a line",
            ));
        };
        let span = Span {
            start: self.pos,
            end: self.pos + n,
        };
        let line = &rest[..n];
        self.pos += n + 1;
        if line.contains(&b'\r') {
            let msg = if line.last() == Some(&b'\r') {
                "a line ends with a carriage return; lines end with a line feed only"
            } else {
                "a line holds a carriage return; lines use line feeds only"
            };
            return Err(self.err(BIT0212, span, msg));
        }
        Ok((line, span))
    }

    fn remaining(&self) -> u64 {
        (self.data.len() - self.pos) as u64
    }

    #[allow(
        clippy::many_single_char_names,
        reason = "M I L O A B C J F are the names of the header fields"
    )]
    fn header(&mut self) -> Result<(Header, Span), Diagnostic> {
        if self.data.is_empty() {
            return Err(self.err(BIT0201, self.at_end(), "the input is empty"));
        }
        check_len(self.data.len(), self.file)?;
        let (line, span) = self.line()?;
        let toks: Vec<&[u8]> = line.split(|&b| b == b' ').collect();
        let binary = match toks[0] {
            b"aag" => false,
            b"aig" => true,
            _ => {
                return Err(self.err(BIT0201, span, "the file does not start with `aag` or `aig`"));
            }
        };
        if !(6..=10).contains(&toks.len()) {
            return Err(self.err(
                BIT0201,
                span,
                "the header needs 5 to 9 numbers after `aag` or `aig`",
            ));
        }
        let mut v = [0u32; 9];
        for (slot, tok) in v.iter_mut().zip(&toks[1..]) {
            *slot = num(tok).map_err(|_| {
                self.err(
                    BIT0201,
                    span,
                    "a number of the header is not a decimal number of at most 32 bits",
                )
            })?;
        }
        let [m, i, l, o, a, b, c, j, f] = v;
        if m > (u32::MAX - 1) / 2 {
            return Err(self.err(
                BIT0201,
                span,
                format!("M = {m} is too large: the literal 2M + 1 must fit 32 bits"),
            ));
        }
        if binary && u64::from(m) != u64::from(i) + u64::from(l) + u64::from(a) {
            return Err(self.err(
                BIT0201,
                span,
                format!(
                    "the binary form needs M = I + L + A, but M = {m}, I = {i}, L = {l}, A = {a}"
                ),
            ));
        }
        Ok((
            Header {
                binary,
                m,
                i,
                l,
                o,
                a,
                b,
                c,
                j,
                f,
            },
            span,
        ))
    }

    /// Checks that `n` items can fit in the bytes that are left: an item takes at least one
    /// byte. This runs before a section allocates by its count.
    fn room(&self, n: u64, span: Span) -> Result<(), Diagnostic> {
        if n > self.remaining() {
            return Err(self.err(
                BIT0202,
                span,
                format!(
                    "the header declares {n} items for a section, but only {} bytes are left",
                    self.remaining()
                ),
            ));
        }
        Ok(())
    }

    /// A binary file lists no input, so a count of inputs is checked against the size of the
    /// file with a fixed allowance.
    fn check_implicit(&self, h: &Header, span: Span) -> Result<(), Diagnostic> {
        let limit = IMPLICIT_PER_BYTE * (self.data.len() as u64) + IMPLICIT_SLACK;
        if h.binary && u64::from(h.i) > limit {
            return Err(self.err(
                BIT0213,
                span,
                format!(
                    "the header declares {} implicit inputs; the reader accepts at most {limit} for a file of {} bytes ({IMPLICIT_PER_BYTE} per byte plus {IMPLICIT_SLACK}), though the file may be valid",
                    h.i,
                    self.data.len()
                ),
            ));
        }
        Ok(())
    }

    fn run(&mut self) -> Result<Aig, Diagnostic> {
        let (h, header_span) = self.header()?;
        self.check_implicit(&h, header_span)?;
        let hs = header_span;
        let max_lit = 2 * h.m + 1;
        let mut s = Section {
            max_lit,
            defs: HashSet::new(),
            uses: Vec::new(),
        };
        let mut aig = Aig {
            max_var: h.m,
            ..Aig::default()
        };
        let mut and_spans: Vec<Span> = Vec::new();

        if h.binary {
            aig.inputs = (1..=h.i).map(|k| 2 * k).collect();
        } else {
            self.room(u64::from(h.i), hs)?;
            aig.inputs.reserve(h.i as usize);
            for _ in 0..h.i {
                let (line, span) = self.line()?;
                aig.inputs.push(self.def_tok(&mut s, line, span)?);
            }
        }
        self.room(u64::from(h.l), hs)?;
        aig.latches.reserve(h.l as usize);
        for k in 0..h.l {
            let (line, span) = self.line()?;
            let latch = if h.binary {
                self.binary_latch(&mut s, line, span, 2 * (h.i + k + 1))?
            } else {
                self.ascii_latch(&mut s, line, span)?
            };
            aig.latches.push(latch);
        }
        aig.outputs = self.lit_lines(&mut s, h.o, hs)?;
        aig.bad = self.lit_lines(&mut s, h.b, hs)?;
        aig.constraints = self.lit_lines(&mut s, h.c, hs)?;
        aig.justice = self.justice(&mut s, h.j, hs)?;
        aig.fairness = self.lit_lines(&mut s, h.f, hs)?;

        self.room(u64::from(h.a), hs)?;
        aig.ands.reserve(h.a as usize);
        if h.binary {
            for k in 0..h.a {
                let lhs = 2 * (h.i + h.l + k + 1);
                aig.ands.push(self.binary_and(lhs)?);
            }
        } else {
            and_spans.reserve(h.a as usize);
            for _ in 0..h.a {
                let (line, span) = self.line()?;
                let toks: Vec<&[u8]> = line.split(|&b| b == b' ').collect();
                if toks.len() != 3 {
                    return Err(self.err(
                        BIT0212,
                        span,
                        "an AND line has three numbers: the left side and two operands",
                    ));
                }
                let lhs = self.def_tok(&mut s, toks[0], span)?;
                let rhs0 = self.use_tok(&mut s, toks[1], span)?;
                let rhs1 = self.use_tok(&mut s, toks[2], span)?;
                aig.ands.push(AigAnd { lhs, rhs0, rhs1 });
                and_spans.push(span);
            }
            self.check_defined(&s)?;
            self.check_acyclic(&aig.ands, &and_spans)?;
        }
        self.trailer(&h, &mut aig)?;
        Ok(aig)
    }

    fn lit_value(&self, s: &Section, tok: &[u8], span: Span) -> Result<u32, Diagnostic> {
        match num(tok) {
            Ok(x) if x <= s.max_lit => Ok(x),
            Ok(_) | Err(NumErr::Overflow) => Err(self.err(
                BIT0203,
                span,
                format!("a literal is above 2M + 1 = {}", s.max_lit),
            )),
            Err(NumErr::Form) => Err(self.err(
                BIT0212,
                span,
                "a literal is a decimal number with single spaces around it",
            )),
        }
    }

    /// A literal that is used, not defined.
    fn use_tok(&self, s: &mut Section, tok: &[u8], span: Span) -> Result<u32, Diagnostic> {
        let x = self.lit_value(s, tok, span)?;
        s.uses.push((x, span));
        Ok(x)
    }

    /// A literal that a line defines: even, not 0, not defined before.
    fn def_tok(&self, s: &mut Section, tok: &[u8], span: Span) -> Result<u32, Diagnostic> {
        let x = self.lit_value(s, tok, span)?;
        if x & 1 == 1 || x == 0 {
            return Err(self.err(
                BIT0203,
                span,
                format!("{x} cannot be defined: an input, latch or AND literal is even and not 0"),
            ));
        }
        if !s.defs.insert(x >> 1) {
            return Err(self.err(
                BIT0204,
                span,
                format!("variable {} is defined twice", x >> 1),
            ));
        }
        Ok(x)
    }

    fn reset(&self, tok: Option<&[u8]>, lit: u32, span: Span) -> Result<Reset, Diagnostic> {
        match tok {
            None | Some(b"0") => Ok(Reset::Zero),
            Some(b"1") => Ok(Reset::One),
            Some(t) if num(t) == Ok(lit) => Ok(Reset::Uninit),
            Some(_) => Err(self.err(
                BIT0207,
                span,
                format!("a latch reset is 0, 1 or the latch literal {lit}"),
            )),
        }
    }

    fn ascii_latch(
        &self,
        s: &mut Section,
        line: &[u8],
        span: Span,
    ) -> Result<AigLatch, Diagnostic> {
        let toks: Vec<&[u8]> = line.split(|&b| b == b' ').collect();
        if !(2..=3).contains(&toks.len()) {
            return Err(self.err(
                BIT0212,
                span,
                "a latch line has the latch literal, the next literal and an optional reset",
            ));
        }
        let lit = self.def_tok(s, toks[0], span)?;
        let next = self.use_tok(s, toks[1], span)?;
        let reset = self.reset(toks.get(2).copied(), lit, span)?;
        Ok(AigLatch { lit, next, reset })
    }

    fn binary_latch(
        &self,
        s: &mut Section,
        line: &[u8],
        span: Span,
        lit: u32,
    ) -> Result<AigLatch, Diagnostic> {
        let toks: Vec<&[u8]> = line.split(|&b| b == b' ').collect();
        if !(1..=2).contains(&toks.len()) {
            return Err(self.err(
                BIT0212,
                span,
                "a binary latch line has the next literal and an optional reset",
            ));
        }
        let next = self.lit_value(s, toks[0], span)?;
        let reset = self.reset(toks.get(1).copied(), lit, span)?;
        Ok(AigLatch { lit, next, reset })
    }

    /// `n` lines of one literal each.
    fn lit_lines(&mut self, s: &mut Section, n: u32, hs: Span) -> Result<Vec<u32>, Diagnostic> {
        self.room(u64::from(n), hs)?;
        let mut v = Vec::with_capacity(n as usize);
        for _ in 0..n {
            let (line, span) = self.line()?;
            v.push(self.use_tok(s, line, span)?);
        }
        Ok(v)
    }

    fn justice(&mut self, s: &mut Section, n: u32, hs: Span) -> Result<Vec<Vec<u32>>, Diagnostic> {
        self.room(u64::from(n), hs)?;
        let mut sizes = Vec::with_capacity(n as usize);
        for _ in 0..n {
            let (line, span) = self.line()?;
            let size = num(line).map_err(|_| {
                self.err(
                    BIT0212,
                    span,
                    "a justice size is a decimal number of at most 32 bits",
                )
            })?;
            sizes.push((size, span));
        }
        let total: u64 = sizes.iter().map(|&(x, _)| u64::from(x)).sum();
        self.room(total, hs)?;
        let mut out = Vec::with_capacity(sizes.len());
        for (size, _) in sizes {
            out.push(self.lit_lines(s, size, hs)?);
        }
        Ok(out)
    }

    fn binary_and(&mut self, lhs: u32) -> Result<AigAnd, Diagnostic> {
        let start = self.pos;
        let (d0, p) = decode_varint(self.data, self.pos).map_err(|(c, a, b)| {
            self.err(
                c,
                Span { start: a, end: b },
                "the first delta of an AND is not valid",
            )
        })?;
        let (d1, p) = decode_varint(self.data, p).map_err(|(c, a, b)| {
            self.err(
                c,
                Span { start: a, end: b },
                "the second delta of an AND is not valid",
            )
        })?;
        self.pos = p;
        let span = Span { start, end: p };
        if d0 == 0 {
            return Err(self.err(BIT0208, span, "the first delta of an AND is 0"));
        }
        let rhs0 = lhs.checked_sub(d0).ok_or_else(|| {
            self.err(
                BIT0208,
                span,
                "the first delta of an AND is above its left side",
            )
        })?;
        let rhs1 = rhs0.checked_sub(d1).ok_or_else(|| {
            self.err(
                BIT0208,
                span,
                "the second delta of an AND is above its first operand",
            )
        })?;
        Ok(AigAnd { lhs, rhs0, rhs1 })
    }

    /// Every used literal names a defined variable.
    fn check_defined(&self, s: &Section) -> Result<(), Diagnostic> {
        for &(lit, span) in &s.uses {
            if lit >> 1 != 0 && !s.defs.contains(&(lit >> 1)) {
                return Err(self.err(
                    BIT0205,
                    span,
                    format!(
                        "literal {lit} is used, but variable {} is not defined",
                        lit >> 1
                    ),
                ));
            }
        }
        Ok(())
    }

    /// The ANDs do not depend on themselves. An iterative search with three colours.
    fn check_acyclic(&self, ands: &[AigAnd], spans: &[Span]) -> Result<(), Diagnostic> {
        let index: HashMap<u32, usize> = ands
            .iter()
            .enumerate()
            .map(|(k, g)| (g.lhs >> 1, k))
            .collect();
        // 0 white, 1 on the stack, 2 done.
        let mut color = vec![0u8; ands.len()];
        let mut stack: Vec<(usize, u8)> = Vec::new();
        for root in 0..ands.len() {
            if color[root] != 0 {
                continue;
            }
            color[root] = 1;
            stack.push((root, 0));
            while let Some(&mut (k, ref mut next)) = stack.last_mut() {
                if *next == 2 {
                    color[k] = 2;
                    stack.pop();
                    continue;
                }
                let rhs = if *next == 0 {
                    ands[k].rhs0
                } else {
                    ands[k].rhs1
                };
                *next += 1;
                if let Some(&j) = index.get(&(rhs >> 1)) {
                    match color[j] {
                        0 => {
                            color[j] = 1;
                            stack.push((j, 0));
                        }
                        1 => {
                            return Err(self.err(
                                BIT0206,
                                spans[j],
                                format!(
                                    "variable {} depends on itself through ANDs",
                                    ands[j].lhs >> 1
                                ),
                            ));
                        }
                        _ => {}
                    }
                }
            }
        }
        Ok(())
    }

    /// The symbol table and the comment section.
    fn trailer(&mut self, h: &Header, aig: &mut Aig) -> Result<(), Diagnostic> {
        let mut found: BTreeMap<(SymKind, u32), String> = BTreeMap::new();
        while self.pos < self.data.len() {
            // A last line `c` without a line feed is an empty comment section: mockturtle writes
            // its files so, and a file is read as it is.
            if &self.data[self.pos..] == b"c" {
                aig.comment = Some(Vec::new());
                self.pos = self.data.len();
                break;
            }
            let (line, span) = self.line()?;
            if line == b"c" {
                let rest = &self.data[self.pos..];
                if rest.last().is_some_and(|&b| b != b'\n') {
                    return Err(self.err(
                        BIT0210,
                        Span {
                            start: self.pos,
                            end: self.data.len(),
                        },
                        "the comment section does not end with a line feed",
                    ));
                }
                aig.comment = Some(rest.to_vec());
                self.pos = self.data.len();
                break;
            }
            let (kind, pos, name) = self.symbol(h, line, span)?;
            if found.insert((kind, pos), name).is_some() {
                return Err(self.err(
                    BIT0209,
                    span,
                    format!(
                        "there is a second symbol for {}{pos}",
                        char::from(kind.letter())
                    ),
                ));
            }
        }
        aig.symbols = found
            .into_iter()
            .map(|((kind, pos), name)| Symbol { kind, pos, name })
            .collect();
        Ok(())
    }

    fn symbol(
        &self,
        h: &Header,
        line: &[u8],
        span: Span,
    ) -> Result<(SymKind, u32, String), Diagnostic> {
        let bad = |why: &str| self.err(BIT0209, span, format!("symbol line: {why}"));
        let kind = line
            .first()
            .and_then(|&b| SymKind::from_letter(b))
            .ok_or_else(|| bad("the first character is not one of i l o b c j f"))?;
        let Some(sp) = line.iter().position(|&b| b == b' ') else {
            return Err(bad("there is no space and no name after the position"));
        };
        let pos = num(&line[1..sp]).map_err(|_| bad("the position is not a decimal number"))?;
        let count = match kind {
            SymKind::Input => h.i,
            SymKind::Latch => h.l,
            SymKind::Output => h.o,
            SymKind::Bad => h.b,
            SymKind::Constraint => h.c,
            SymKind::Justice => h.j,
            SymKind::Fairness => h.f,
        };
        if pos >= count {
            return Err(bad(&format!(
                "position {pos} is not below the count {count}"
            )));
        }
        let raw = &line[sp + 1..];
        if raw.is_empty() {
            return Err(bad("the name is empty"));
        }
        let name = std::str::from_utf8(raw).map_err(|_| {
            self.err(
                BIT0211,
                Span {
                    start: span.start + sp + 1,
                    end: span.end,
                },
                "the name of a symbol is not UTF-8",
            )
        })?;
        Ok((kind, pos, name.to_owned()))
    }
}

/// What the reader collects while it reads the definitions.
struct Section {
    max_lit: u32,
    defs: HashSet<u32>,
    uses: Vec<(u32, Span)>,
}
