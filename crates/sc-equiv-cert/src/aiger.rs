//! The minimal AIGER reader of the own checker, independent of the writer of the models.
//!
//! It reads the two forms of AIGER 1.9 \[@aiger11\] (`aag` ASCII and `aig` binary) as the
//! certificates use them and keeps only what the checks need:
//!
//! - inputs first, then latches, then gates, numbered in that order (`reencoded`, as the
//!   reference checker requires); the variable count `M` equals `I + L + A`;
//! - every gate reads only smaller variables, so the file is in topological order (the binary
//!   form always is; an ASCII file out of order is refused);
//! - latch reset values `0`, `1` or the latch itself (uninitialised); a reset function is
//!   refused;
//! - no constraint, justice or fairness section (refused);
//! - the properties: the bad-state section, or the outputs when the file has no bad-state
//!   section (old AIGER, the rule of the reference checker);
//! - of the symbol table and the comments only the mappings of a witness, read as the
//!   reference checker reads them: a `=<n>` in the name of an input or latch, and a
//!   `MAPPING <count>` comment with its lines `<witness literal> <model literal>`.
//!
//! Memory: eight bytes per gate and per latch, four per property. The reader never allocates
//! by a count read from the file before the data is there: a vector grows only by values it
//! read. It never panics on file content.
#![allow(
    clippy::many_single_char_names,
    reason = "the field names of the AIGER header (M I L O A B C J F)"
)]

use std::fmt;
use std::io::BufRead;

/// A literal: `2 * var + sign`.
pub type Lit = u32;

/// One latch: its next-state literal and its reset (`0`, `1`, or its own literal).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Latch {
    /// The next-state literal.
    pub next: Lit,
    /// The reset literal: `0`, `1`, or the latch literal for an uninitialised latch.
    pub reset: Lit,
}

/// A circuit as the checks see it.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Aig {
    /// The number of inputs; input `i` is variable `1 + i`.
    pub inputs: u32,
    /// The latches; latch `j` is variable `1 + inputs + j`.
    pub latches: Vec<Latch>,
    /// The gates; gate `k` is variable `1 + inputs + latches + k`, its two operands.
    pub ands: Vec<[Lit; 2]>,
    /// The properties: the bad-state literals, or the outputs when there is no bad state.
    pub props: Vec<Lit>,
    /// The mapping of the symbol table, as the reference checker reads it: for each input
    /// and then each latch whose name has a `=` followed (after white space) by a decimal
    /// number, the pair (its literal, that number). Other names are ignored.
    pub symbol_map: Vec<(Lit, Lit)>,
    /// The mapping of the first comment that starts with `MAPPING `: `None` without one,
    /// `Some(None)` when its count or one of its lines does not parse, else the pairs
    /// (witness literal, model literal) of the lines that follow it.
    pub comment_map: Option<Option<Vec<(Lit, Lit)>>>,
    /// The witness names an intervention mapping (an `INTERVENTION ` comment, or a `<`
    /// followed by a number in the name of an input or latch), which the checker refuses.
    pub intervention: bool,
}

impl Aig {
    /// The variable count `M`.
    #[must_use]
    pub fn maxvar(&self) -> u32 {
        // Bounded at read time: `M` fits in `u32` and equals this sum.
        self.inputs + self.latch_count() + self.and_count()
    }

    /// The number of latches.
    #[must_use]
    pub fn latch_count(&self) -> u32 {
        u32::try_from(self.latches.len()).unwrap_or(u32::MAX)
    }

    /// The number of gates.
    #[must_use]
    pub fn and_count(&self) -> u32 {
        u32::try_from(self.ands.len()).unwrap_or(u32::MAX)
    }

    /// The first variable of the latches.
    #[must_use]
    pub fn first_latch(&self) -> u32 {
        1 + self.inputs
    }

    /// The first variable of the gates.
    #[must_use]
    pub fn first_and(&self) -> u32 {
        1 + self.inputs + self.latch_count()
    }

    /// The kind of variable `v`.
    #[must_use]
    pub fn kind(&self, v: u32) -> Node {
        if v == 0 {
            Node::Const
        } else if v < self.first_latch() {
            Node::Input(v - 1)
        } else if v < self.first_and() {
            Node::Latch(v - self.first_latch())
        } else {
            Node::And(v - self.first_and())
        }
    }

    /// Bytes held by the vectors of this circuit.
    #[must_use]
    pub fn heap_bytes(&self) -> usize {
        self.latches.capacity() * size_of::<Latch>()
            + self.ands.capacity() * size_of::<[Lit; 2]>()
            + self.props.capacity() * size_of::<Lit>()
    }
}

/// The kind of a variable.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Node {
    /// Variable 0, the constant.
    Const,
    /// An input, by index.
    Input(u32),
    /// A latch, by index.
    Latch(u32),
    /// A gate, by index.
    And(u32),
}

/// A section the checker does not support.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Section {
    /// Invariant constraints (`C`).
    Constraint,
    /// Justice properties (`J`).
    Justice,
    /// Fairness constraints (`F`).
    Fairness,
}

/// Why a file was not read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ReadError {
    /// The file has a section the checker refuses.
    Unsupported(Section),
    /// A latch has a reset that is not `0`, `1` or the latch itself.
    ResetFunction {
        /// The latch index.
        latch: u32,
    },
    /// The file is not in the form the checker reads (not reencoded, not in topological
    /// order, unused variables).
    NotReencoded(String),
    /// The file is not AIGER, or it ends early, or a number is out of range.
    Malformed(String),
    /// The file cannot be read.
    Io(String),
}

impl fmt::Display for ReadError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Unsupported(s) => {
                write!(f, "the file has a {s:?} section, which the checker refuses")
            }
            Self::ResetFunction { latch } => {
                write!(
                    f,
                    "latch {latch} has a reset that is not 0, 1 or the latch itself"
                )
            }
            Self::NotReencoded(w) => write!(f, "the file is not reencoded: {w}"),
            Self::Malformed(w) => write!(f, "the file is not valid AIGER: {w}"),
            Self::Io(w) => write!(f, "the file cannot be read: {w}"),
        }
    }
}

fn bad(what: impl Into<String>) -> ReadError {
    ReadError::Malformed(what.into())
}

/// A byte source with one byte of look-ahead and a line counter for messages.
struct Src<R> {
    r: R,
    peeked: Option<u8>,
    line: u64,
}

impl<R: BufRead> Src<R> {
    fn peek(&mut self) -> Result<Option<u8>, ReadError> {
        if self.peeked.is_none() {
            let buf = self
                .r
                .fill_buf()
                .map_err(|e| ReadError::Io(e.to_string()))?;
            let Some(&b) = buf.first() else {
                return Ok(None);
            };
            self.r.consume(1);
            self.peeked = Some(b);
        }
        Ok(self.peeked)
    }

    fn next(&mut self) -> Result<Option<u8>, ReadError> {
        let b = self.peek()?;
        self.peeked = None;
        if b == Some(b'\n') {
            self.line += 1;
        }
        Ok(b)
    }

    fn expect(&mut self, want: u8) -> Result<(), ReadError> {
        match self.next()? {
            Some(b) if b == want => Ok(()),
            got => Err(bad(format!(
                "line {}: expected {:?}, found {:?}",
                self.line + 1,
                want as char,
                got.map(|b| b as char)
            ))),
        }
    }

    /// An unsigned decimal number of at most `u32::MAX`.
    fn num(&mut self) -> Result<u32, ReadError> {
        let mut v: u64 = 0;
        let mut digits = 0;
        while let Some(b) = self.peek()? {
            if !b.is_ascii_digit() {
                break;
            }
            self.peeked = None;
            v = v * 10 + u64::from(b - b'0');
            digits += 1;
            if v > u64::from(u32::MAX) {
                return Err(bad(format!("line {}: number out of range", self.line + 1)));
            }
        }
        if digits == 0 {
            return Err(bad(format!("line {}: expected a number", self.line + 1)));
        }
        // Checked above.
        Ok(u32::try_from(v).unwrap_or(u32::MAX))
    }

    /// Reads a line into `buf` (without the newline). `false` at the end of the file. A line
    /// longer than `cap` or a last line without a newline is malformed, so no line is ever
    /// read in part.
    fn line_into(&mut self, buf: &mut Vec<u8>, cap: usize) -> Result<bool, ReadError> {
        buf.clear();
        while let Some(b) = self.next()? {
            if b == b'\n' {
                return Ok(true);
            }
            if buf.len() >= cap {
                return Err(bad(format!(
                    "line {}: longer than {cap} bytes",
                    self.line + 1
                )));
            }
            buf.push(b);
        }
        if buf.is_empty() {
            Ok(false)
        } else {
            Err(bad("the last line has no newline"))
        }
    }

    /// A variable-length number of the binary gate section.
    fn delta(&mut self) -> Result<u32, ReadError> {
        let mut v: u64 = 0;
        let mut shift = 0;
        loop {
            let Some(b) = self.next()? else {
                return Err(bad("the gate section ends early"));
            };
            v |= u64::from(b & 0x7f) << shift;
            if v > u64::from(u32::MAX) {
                return Err(bad("a gate delta is out of range"));
            }
            if b & 0x80 == 0 {
                return Ok(u32::try_from(v).unwrap_or(u32::MAX));
            }
            shift += 7;
            if shift > 28 {
                return Err(bad("a gate delta is too long"));
            }
        }
    }
}

/// Reads one AIGER file, ASCII or binary.
///
/// Cost: one pass over the bytes; memory as stated in the module documentation.
///
/// # Errors
///
/// A [`ReadError`] for a file that is not read: a refused section, a reset function, a file
/// that is not reencoded or not in topological order, a malformed file, or an I/O error.
pub fn read(r: impl BufRead) -> Result<Aig, ReadError> {
    let mut s = Src {
        r,
        peeked: None,
        line: 0,
    };
    let mut magic = [0u8; 3];
    for m in &mut magic {
        *m = s.next()?.ok_or_else(|| bad("the file is empty"))?;
    }
    let binary = match &magic {
        b"aig" => true,
        b"aag" => false,
        _ => return Err(bad("the header does not start with `aag` or `aig`")),
    };
    let mut head = Vec::new();
    while s.peek()? == Some(b' ') {
        s.next()?;
        head.push(s.num()?);
    }
    s.expect(b'\n')?;
    if head.len() < 5 || head.len() > 9 {
        return Err(bad("the header needs five to nine numbers"));
    }
    let field = |i: usize| head.get(i).copied().unwrap_or(0);
    let (m, i, l, o, a) = (field(0), field(1), field(2), field(3), field(4));
    let (b, c, j, f) = (field(5), field(6), field(7), field(8));
    if c > 0 {
        return Err(ReadError::Unsupported(Section::Constraint));
    }
    if j > 0 {
        return Err(ReadError::Unsupported(Section::Justice));
    }
    if f > 0 {
        return Err(ReadError::Unsupported(Section::Fairness));
    }
    if u64::from(i) + u64::from(l) + u64::from(a) != u64::from(m) {
        return Err(ReadError::NotReencoded(format!(
            "M = {m} is not I + L + A = {}",
            u64::from(i) + u64::from(l) + u64::from(a)
        )));
    }
    if u64::from(m) * 2 + 1 > u64::from(u32::MAX) {
        return Err(bad("M is out of range"));
    }
    let max_lit = 2 * m + 1;
    let lit_ok = |x: u32| -> Result<u32, ReadError> {
        if x > max_lit {
            Err(bad(format!(
                "literal {x} is larger than 2M + 1 = {max_lit}"
            )))
        } else {
            Ok(x)
        }
    };
    let mut aig = Aig {
        inputs: i,
        ..Aig::default()
    };
    if !binary {
        for k in 0..i {
            let x = s.num()?;
            s.expect(b'\n')?;
            if x != 2 * (k + 1) {
                return Err(ReadError::NotReencoded(format!("input {k} is literal {x}")));
            }
        }
    }
    read_latches(&mut s, &mut aig, binary, l, max_lit)?;
    let mut outputs = Vec::new();
    for _ in 0..o {
        outputs.push(lit_ok(s.num()?)?);
        s.expect(b'\n')?;
    }
    for _ in 0..b {
        aig.props.push(lit_ok(s.num()?)?);
        s.expect(b'\n')?;
    }
    if b == 0 {
        aig.props = outputs;
    }
    read_ands(&mut s, &mut aig, binary, a)?;
    read_tail(&mut s, &mut aig, o, b)?;
    Ok(aig)
}

/// The latch section: `l` latches after the inputs of `aig`.
fn read_latches<R: BufRead>(
    s: &mut Src<R>,
    aig: &mut Aig,
    binary: bool,
    l: u32,
    max_lit: u32,
) -> Result<(), ReadError> {
    let i = aig.inputs;
    let lit_ok = |x: u32| -> Result<u32, ReadError> {
        if x > max_lit {
            Err(bad(format!(
                "literal {x} is larger than 2M + 1 = {max_lit}"
            )))
        } else {
            Ok(x)
        }
    };
    for k in 0..l {
        let own = 2 * (i + 1 + k);
        if !binary {
            let x = s.num()?;
            s.expect(b' ')?;
            if x != own {
                return Err(ReadError::NotReencoded(format!("latch {k} is literal {x}")));
            }
        }
        let next = lit_ok(s.num()?)?;
        let mut reset = 0;
        if s.peek()? == Some(b' ') {
            s.next()?;
            reset = lit_ok(s.num()?)?;
        }
        s.expect(b'\n')?;
        if reset != 0 && reset != 1 && reset != own {
            return Err(ReadError::ResetFunction { latch: k });
        }
        aig.latches.push(Latch { next, reset });
    }
    Ok(())
}

/// The gate section: `a` gates after the inputs and latches of `aig`.
fn read_ands<R: BufRead>(
    s: &mut Src<R>,
    aig: &mut Aig,
    binary: bool,
    a: u32,
) -> Result<(), ReadError> {
    let (i, l) = (aig.inputs, aig.latch_count());
    for k in 0..a {
        let lhs = 2 * (i + l + 1 + k);
        let (r0, r1) = if binary {
            let d0 = s.delta()?;
            let d1 = s.delta()?;
            let r0 = lhs
                .checked_sub(d0)
                .ok_or_else(|| bad(format!("gate {k}: delta out of range")))?;
            let r1 = r0
                .checked_sub(d1)
                .ok_or_else(|| bad(format!("gate {k}: delta out of range")))?;
            (r0, r1)
        } else {
            let x = s.num()?;
            s.expect(b' ')?;
            let r0 = s.num()?;
            s.expect(b' ')?;
            let r1 = s.num()?;
            s.expect(b'\n')?;
            if x != lhs {
                return Err(ReadError::NotReencoded(format!("gate {k} is literal {x}")));
            }
            (r0, r1)
        };
        if r0 >= lhs || r1 >= lhs {
            return Err(ReadError::NotReencoded(format!(
                "gate {k} (literal {lhs}) reads a variable that is not smaller"
            )));
        }
        aig.ands.push([r0, r1]);
    }
    Ok(())
}

/// The number at the start of `t` after white space, and the rest, as `std::from_chars` of
/// the reference checker reads it: decimal digits only, no sign, no overflow.
fn parse_num(t: &[u8]) -> Option<(u32, &[u8])> {
    let start = t
        .iter()
        .position(|b| !matches!(b, b' ' | b'\x0c' | b'\n' | b'\r' | b'\t' | b'\x0b'))?;
    let t = &t[start..];
    let digits = t.iter().take_while(|b| b.is_ascii_digit()).count();
    if digits == 0 {
        return None;
    }
    let v: u32 = std::str::from_utf8(&t[..digits]).ok()?.parse().ok()?;
    Some((v, &t[digits..]))
}

/// The symbol table and the comments: only the mappings are kept.
fn read_tail<R: BufRead>(
    s: &mut Src<R>,
    aig: &mut Aig,
    outputs: u32,
    bads: u32,
) -> Result<(), ReadError> {
    let mut buf = Vec::new();
    let mut comments = false;
    // The lines still owed to a `MAPPING` comment.
    let mut owed: u32 = 0;
    let mut named: Vec<(u32, Lit)> = Vec::new();
    // Every symbol by kind and index, to refuse a second symbol for one.
    let mut all: Vec<(u8, u32)> = Vec::new();
    while s.line_into(&mut buf, 1 << 16)? {
        if comments {
            if owed > 0 {
                owed -= 1;
                let pair = parse_num(&buf).and_then(|(w, rest)| Some((w, parse_num(rest)?.0)));
                match (pair, &mut aig.comment_map) {
                    (Some(p), Some(Some(v))) => v.push(p),
                    (None, m) => {
                        *m = Some(None);
                        owed = 0;
                    }
                    _ => {}
                }
            } else if aig.comment_map.is_none() && buf.starts_with(b"MAPPING ") {
                match parse_num(&buf[8..]) {
                    Some((n, _)) => {
                        aig.comment_map = Some(Some(Vec::new()));
                        owed = n;
                    }
                    None => aig.comment_map = Some(None),
                }
            } else if buf.starts_with(b"INTERVENTION ") {
                aig.intervention = true;
            }
            continue;
        }
        let Some(&kind) = buf.first() else {
            return Err(bad(format!("line {}: an empty line", s.line)));
        };
        if kind == b'c' && buf.len() == 1 {
            comments = true;
            continue;
        }
        let count = match kind {
            b'i' => aig.inputs,
            b'l' => aig.latch_count(),
            b'o' => outputs,
            b'b' => bads,
            _ => return Err(bad(format!("line {}: not a symbol or comment", s.line))),
        };
        let at = buf
            .iter()
            .position(|&x| x == b' ')
            .ok_or_else(|| bad(format!("line {}: a symbol without a name", s.line)))?;
        let digits = buf.get(1..at).unwrap_or_default();
        let idx = if !digits.is_empty() && digits.iter().all(u8::is_ascii_digit) {
            std::str::from_utf8(digits)
                .ok()
                .and_then(|t| t.parse::<u32>().ok())
        } else {
            None
        }
        .ok_or_else(|| bad(format!("line {}: a symbol without an index", s.line)))?;
        if idx >= count {
            return Err(bad(format!("line {}: symbol index out of range", s.line)));
        }
        all.push((kind, idx));
        if kind != b'i' && kind != b'l' {
            continue;
        }
        let var = if kind == b'i' {
            1 + idx
        } else {
            aig.first_latch() + idx
        };
        let name = buf.get(at + 1..).unwrap_or_default();
        if let Some(eq) = name.iter().position(|&x| x == b'=') {
            if let Some((n, _)) = parse_num(&name[eq + 1..]) {
                named.push((var, n));
            }
        }
        if let Some(lt) = name.iter().position(|&x| x == b'<') {
            if parse_num(&name[lt + 1..]).is_some() {
                aig.intervention = true;
            }
        }
    }
    if owed > 0 {
        // The comment section ended before every line of the mapping.
        aig.comment_map = Some(None);
    }
    all.sort_unstable();
    if all.windows(2).any(|p| p[0] == p[1]) {
        return Err(bad(
            "a second symbol for one input, latch, output or bad state",
        ));
    }
    named.sort_unstable();
    aig.symbol_map = named.into_iter().map(|(v, n)| (2 * v, n)).collect();
    Ok(())
}
