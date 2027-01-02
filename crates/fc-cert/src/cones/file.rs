//! The two files of a check by cones, with their readers and writers.
//!
//! - The **design** (`step.aig` and `step.claims`) comes from the trusted encoder: the graph of one
//!   step in AIGER and what its literals are. Only these two files say what has to hold.
//! - The **certificate** (`cones.cert`) comes from the search and is not trusted: the register map and
//!   the proofs.
//!
//! The certificate is a text line with the version and then numbers as LEB128 with seven bits in a
//! byte, the lowest first, in the shortest form:
//!
//! ```text
//! map       <n>, for each gold register bit: 0 no entry, 1 the constant 0, 2 the constant 1,
//!           else 3 + twice the latch + the complement
//! flops     <n>, for each flop of the netlist that equals another one or a constant: its latch,
//!           then the entry in the same numbers
//! facts     <n>, for each: a list of flops of the netlist, and a list of the values that they hold
//!           together, each one number for each flop: 0, 1, or 2 for any
//! sections  <n>, for each: <0 for one step, or 1 + the step of the reset phase; with several clocks
//!           1 + the number of its question>,
//!           <1 when it is about the claims with the choices put in, plus 2 when it is about the
//!           states in which the facts hold>
//!   leaves    <n>, for each: <kind> <number> <step>
//!   gates     <n>, for each: twice the distance of the first operand + the XOR flag, the distance
//!             of the second (from the literal of the gate)
//!   steps     <n>, for each: <a> <b> <rule> [<argument>]
//!   cuts      <n>, for each: the points and two lists of gates
//!   parities  <n>, for each: the equations and the rest
//!   words     <n>, for each: the number of steps it reads, the bits and the adders
//! choices   the values of undefined bits, one graph for all
//!   leaves    as in a section
//!   gates     as in a section
//!   bits      <n>, for each: <the input that is the undefined bit> <the literal of its value>
//! ```
//!
//! The nodes of a section are the constant 0, the leaves, then the gates. A reader never allocates by
//! a count of the file: a list grows by what was read. It never panics on file content.

use std::fmt;
use std::io::{BufRead, Write};

use super::logic::{Lit, MAX_NODES, Name};
use crate::aiger;

/// The first line of a certificate.
const MAGIC: &[u8] = b"sc-cone-cert 1\n";
/// The first line of the list of literals of a design.
const CLAIMS_MAGIC: &str = "sc-cone-claims 1";

/// Why a file is not read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FileError {
    /// The graph of the design.
    Graph(aiger::ReadError),
    /// The list of the literals of the design, with the line.
    Claims(String),
    /// The certificate.
    Certificate(String),
    /// The file cannot be read.
    Io(String),
}

impl fmt::Display for FileError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Graph(e) => write!(f, "step.aig: {e}"),
            Self::Claims(e) => write!(f, "step.claims: {e}"),
            Self::Certificate(e) => write!(f, "cones.cert: {e}"),
            Self::Io(e) => write!(f, "the file cannot be read: {e}"),
        }
    }
}

// ---------------------------------------------------------------------- the design

/// What a compared bit is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Compared {
    /// A bit of an output port, by the position of the port.
    Output(u32),
    /// The enable of a three-state bit.
    Enable,
    /// A bit of an input pin of a cell that is not modelled.
    Pin,
}

/// A bit that both sides have. The claim is `undefined | (gold == netlist)`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Compare {
    /// What it is.
    pub kind: Compared,
    /// The value of gold.
    pub gold: Lit,
    /// 1 where gold is undefined.
    pub undefined: Lit,
    /// The value of the netlist.
    pub netlist: Lit,
}

/// A register bit of gold.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Register {
    /// Its latch, by position.
    pub latch: u32,
    /// 1 where its next value is undefined.
    pub undefined: Lit,
    /// Whether it has an initial value.
    pub has_init: bool,
}

/// A cell that is not modelled.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Cell {
    /// The compared bits of its input pins, by position.
    pub inputs: Vec<u32>,
    /// The literals of its outputs, which are inputs of the graph.
    pub outputs: Vec<Lit>,
}

/// What the literals of the graph are, in the numbers of `step.aig`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Claims {
    /// The steps of the reset phase, or the edges that each clock has in it at least when there are
    /// clocks.
    pub reset_steps: u32,
    /// The widths of the output ports of gold.
    pub ports: Vec<u32>,
    /// The bits of the input pins of the cells that are not modelled, counted from the models.
    pub pin_bits: u64,
    /// The register bits of gold, counted from the models.
    pub register_bits: u64,
    /// The reset inputs with the level that is active in the reset phase.
    pub resets: Vec<(Lit, bool)>,
    /// The compared bits.
    pub compares: Vec<Compare>,
    /// The register bits of gold. Every other latch is one of the netlist.
    pub registers: Vec<Register>,
    /// The cells that are not modelled.
    pub cells: Vec<Cell>,
    /// The inputs that are undefined bits of gold. No other input may get a value by a choice.
    pub undefined: Vec<Lit>,
    /// The edges of the clocks, when a step can be without them: each an input that is 1 in a step with that
    /// edge. None in a run in which every step is the edge of the one clock.
    pub clocks: Vec<Lit>,
    /// The latches, each with the clock that it is on, by position. All of them when there are clocks.
    pub clocked: Vec<(u32, u32)>,
}

impl Claims {
    /// Writes the list, one line for each entry.
    ///
    /// # Errors
    /// The error of the writer.
    pub fn write(&self, w: &mut impl Write) -> std::io::Result<()> {
        writeln!(w, "{CLAIMS_MAGIC}")?;
        writeln!(w, "reset-steps {}", self.reset_steps)?;
        for p in &self.ports {
            writeln!(w, "port {p}")?;
        }
        writeln!(w, "pin-bits {}", self.pin_bits)?;
        writeln!(w, "register-bits {}", self.register_bits)?;
        for (l, high) in &self.resets {
            writeln!(w, "reset {l} {}", u8::from(*high))?;
        }
        for c in &self.compares {
            let kind = match c.kind {
                Compared::Output(p) => format!("output {p}"),
                Compared::Enable => "enable".to_owned(),
                Compared::Pin => "pin".to_owned(),
            };
            writeln!(w, "{kind} {} {} {}", c.gold, c.undefined, c.netlist)?;
        }
        for r in &self.registers {
            writeln!(
                w,
                "register {} {} {}",
                r.latch,
                r.undefined,
                u8::from(r.has_init)
            )?;
        }
        for c in &self.cells {
            write!(w, "cell {}", c.inputs.len())?;
            for x in c.inputs.iter().chain(&c.outputs) {
                write!(w, " {x}")?;
            }
            writeln!(w)?;
        }
        for l in &self.undefined {
            writeln!(w, "undefined {l}")?;
        }
        for l in &self.clocks {
            writeln!(w, "clock {l}")?;
        }
        for (latch, clock) in &self.clocked {
            writeln!(w, "clocked {latch} {clock}")?;
        }
        writeln!(w, "end")
    }

    /// Reads the list. Every kind of line is known, and the last one is `end`.
    ///
    /// # Errors
    /// [`FileError::Claims`] with the line, or [`FileError::Io`].
    pub fn read(r: impl BufRead) -> Result<Claims, FileError> {
        let mut out = Claims::default();
        let mut seen = [false; 3];
        let mut ended = false;
        let mut lines = r.lines();
        let first = lines.next().transpose().map_err(io)?;
        if first.as_deref() != Some(CLAIMS_MAGIC) {
            return Err(FileError::Claims(format!(
                "the first line is not `{CLAIMS_MAGIC}`"
            )));
        }
        for (at, line) in (2u64..).zip(&mut lines) {
            let line = line.map_err(io)?;
            let bad = || FileError::Claims(format!("line {at}: `{line}` is not known"));
            let mut words = line.split(' ');
            let word = words.next().unwrap_or_default();
            let mut n = Vec::new();
            for x in words {
                n.push(x.parse::<u32>().map_err(|_| bad())?);
            }
            let flag = |x: u32| (x < 2).then_some(x == 1).ok_or_else(bad);
            let mut once = |k: usize| {
                let again = std::mem::replace(&mut seen[k], true);
                if again { Err(bad()) } else { Ok(()) }
            };
            match (word, n.as_slice()) {
                ("reset-steps", &[k]) => {
                    once(0)?;
                    out.reset_steps = k;
                }
                ("pin-bits", &[k]) => {
                    once(1)?;
                    out.pin_bits = u64::from(k);
                }
                ("register-bits", &[k]) => {
                    once(2)?;
                    out.register_bits = u64::from(k);
                }
                ("port", &[k]) => out.ports.push(k),
                ("undefined", &[l]) => out.undefined.push(l),
                ("clock", &[l]) => out.clocks.push(l),
                ("clocked", &[latch, clock]) => out.clocked.push((latch, clock)),
                ("reset", &[l, high]) => out.resets.push((l, flag(high)?)),
                ("output", &[p, gold, undefined, netlist]) => out.compares.push(Compare {
                    kind: Compared::Output(p),
                    gold,
                    undefined,
                    netlist,
                }),
                ("enable" | "pin", &[gold, undefined, netlist]) => out.compares.push(Compare {
                    kind: if word == "pin" {
                        Compared::Pin
                    } else {
                        Compared::Enable
                    },
                    gold,
                    undefined,
                    netlist,
                }),
                ("register", &[latch, undefined, init]) => out.registers.push(Register {
                    latch,
                    undefined,
                    has_init: flag(init)?,
                }),
                ("cell", [k, rest @ ..]) if *k as usize <= rest.len() => {
                    let (inputs, outputs) = rest.split_at(*k as usize);
                    out.cells.push(Cell {
                        inputs: inputs.to_vec(),
                        outputs: outputs.to_vec(),
                    });
                }
                ("end", []) if seen == [true; 3] => {
                    ended = true;
                    break;
                }
                _ => return Err(bad()),
            }
        }
        if ended && lines.next().is_none() {
            Ok(out)
        } else {
            Err(FileError::Claims(
                "the line `end` is not the last one".to_owned(),
            ))
        }
    }
}

#[allow(
    clippy::needless_pass_by_value,
    reason = "used as a function of map_err"
)]
fn io(e: std::io::Error) -> FileError {
    FileError::Io(e.to_string())
}

// ---------------------------------------------------------------------- the certificate

/// What stands for a gold register bit in a state of the netlist.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Entry {
    /// A constant.
    Constant(bool),
    /// A latch of the netlist, or its complement when the flag is set.
    Latch(u32, bool),
}

/// Why a step holds. It says where to look; the checker decides.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Rule {
    /// The kind and operands of the gate of `a` are those of this gate, or 0 for an identity.
    Hash(u32),
    /// Equal truth tables over the points of this entry of [`Section::cuts`].
    Table(u32),
    /// A solver says so.
    Sat,
    /// This entry of [`Section::parities`].
    Parity(u32),
    /// This entry of [`Section::words`].
    Word(u32),
}

/// One equality.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Step {
    /// A literal.
    pub a: Lit,
    /// The literal that it equals for all values of the leaves.
    pub b: Lit,
    /// Why.
    pub by: Rule,
}

/// A gate as an equation over GF(2).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Linear {
    /// The gate is the sum of its operands.
    Xor(u32),
    /// The gate is the product of its operands.
    And(u32),
    /// `g = !(s & !q) & !(!s & q)`, the two inner gates at `on` and `off`: `g = !(q ^ s)`.
    XorOfAnds {
        /// The gate.
        g: u32,
        /// `s & !q`.
        on: u32,
        /// `!s & q`.
        off: u32,
    },
    /// `g = !(s & p) & !(!s & q)` with `p = q ^ r`, the XOR gate `data`: `g = !(q ^ (s & r))`.
    Mux {
        /// The gate.
        g: u32,
        /// `s & p`.
        on: u32,
        /// `!s & q`.
        off: u32,
        /// The gate `q ^ r`.
        data: u32,
    },
}

/// The sum of two literals over GF(2) as equations of gates and a rest that is 0.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Parity {
    /// The equations.
    pub gates: Vec<Linear>,
    /// Products whose sum is 0 for all values, which a solver says.
    pub rest: Vec<[Lit; 2]>,
}

/// One output of an adder.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Adder {
    /// Whether it is the carry (the majority of the inputs) or the sum (their XOR).
    pub carry: bool,
    /// The output.
    pub out: Lit,
    /// The inputs.
    pub of: [Lit; 3],
    /// A gate that is the output or its complement, whose logic shows it.
    pub gate: u32,
    /// The multiple of the equation, as four words of 64 bits, the lowest first.
    pub times: [u64; 4],
}

/// Two words that are one integer.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Word {
    /// The number of steps that it reads nodes through.
    pub after: u32,
    /// The bits, the lowest first.
    pub bits: Vec<[Lit; 2]>,
    /// The adders, each resting on those before it.
    pub adders: Vec<Adder>,
}

/// Why two literals have equal truth tables over a few points.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Cut {
    /// The points, at most six nodes.
    pub points: Vec<u32>,
    /// The gates that give each of the two literals from the points, each reading points and gates
    /// before it. None for a literal that is a point.
    pub gates: [Vec<u32>; 2],
}

/// A group of flops of the netlist that holds one of a few values in every state after the reset
/// phase.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Fact {
    /// The flops, by latch.
    pub flops: Vec<u32>,
    /// The values, each with one bit for each flop; a bit without a value can be 0 or 1.
    pub values: Vec<Vec<Option<bool>>>,
}

/// A graph with a proof about it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Section {
    /// `None` for the claims about one step from any state, else the step of the reset phase, or with
    /// several clocks the number of its question ([`super::order::Question::number`]).
    pub reset_step: Option<u32>,
    /// Whether it is about the claims with the choices put in.
    pub chosen: bool,
    /// Whether it is about the states in which the facts hold.
    pub facts: bool,
    /// The leaves: nodes 1 and on.
    pub leaves: Vec<Name>,
    /// The gates after the leaves: whether it is an XOR, and the operands.
    pub gates: Vec<(bool, [Lit; 2])>,
    /// The equalities, each resting on those before it.
    pub steps: Vec<Step>,
    /// The cuts of the steps by [`Rule::Table`].
    pub cuts: Vec<Cut>,
    /// The parities of the steps by [`Rule::Parity`].
    pub parities: Vec<Parity>,
    /// The words of the steps by [`Rule::Word`].
    pub words: Vec<Word>,
}

/// A value for some of the undefined bits of gold, as functions of the state of the netlist and the
/// inputs of the same step.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Choices {
    /// The leaves of the graph: nodes 1 and on.
    pub leaves: Vec<Name>,
    /// The gates after the leaves, as in a [`Section`].
    pub gates: Vec<(bool, [Lit; 2])>,
    /// The inputs that are undefined bits, by position, each with its value.
    pub bits: Vec<(u32, Lit)>,
}

/// A certificate.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Certificate {
    /// For each gold register bit, in the order of the design, what stands for it.
    pub map: Vec<Option<Entry>>,
    /// The flops of the netlist that equal another one, its complement or a constant in every state
    /// after the reset phase, by latch, in ascending order.
    pub flops: Vec<(u32, Entry)>,
    /// What groups of flops of the netlist hold after the reset phase.
    pub facts: Vec<Fact>,
    /// The proofs.
    pub sections: Vec<Section>,
    /// The values of undefined bits, one for each in the whole certificate.
    pub choices: Choices,
}

struct Out<'a, W>(&'a mut W);

impl<W: Write> Out<'_, W> {
    fn num(&mut self, mut v: u64) -> std::io::Result<()> {
        loop {
            let low = u8::try_from(v & 0x7f).unwrap_or(0);
            v >>= 7;
            self.0.write_all(&[if v == 0 { low } else { low | 0x80 }])?;
            if v == 0 {
                return Ok(());
            }
        }
    }

    fn nums(&mut self, v: &[u32]) -> std::io::Result<()> {
        v.iter().try_for_each(|x| self.num(u64::from(*x)))
    }

    fn list<T>(
        &mut self,
        v: &[T],
        mut each: impl FnMut(&mut Self, &T) -> std::io::Result<()>,
    ) -> std::io::Result<()> {
        self.num(v.len() as u64)?;
        v.iter().try_for_each(|x| each(self, x))
    }

    fn graph(&mut self, leaves: &[Name], gates: &[(bool, [Lit; 2])]) -> std::io::Result<()> {
        self.list(leaves, |o, n| {
            let (kind, number, step) = match *n {
                Name::State(k) => (0, k, 0),
                Name::Input(k, t) => (1, k, t),
                Name::Start(k) => (2, k, 0),
                Name::Free(k, t) => (3, k, t),
            };
            o.nums(&[kind, number, step])
        })?;
        self.num(gates.len() as u64)?;
        for ((xor, [a, b]), k) in gates.iter().zip(0u64..) {
            let own = 2 * (1 + leaves.len() as u64 + k);
            self.num(own.wrapping_sub(u64::from(*a)) << 1 | u64::from(*xor))?;
            self.num(own.wrapping_sub(u64::from(*b)))?;
        }
        Ok(())
    }

    fn choices(&mut self, c: &Choices) -> std::io::Result<()> {
        self.graph(&c.leaves, &c.gates)?;
        self.list(&c.bits, |o, (k, l)| o.nums(&[*k, *l]))
    }

    fn section(&mut self, s: &Section) -> std::io::Result<()> {
        self.num(s.reset_step.map_or(0, |t| u64::from(t) + 1))?;
        self.num(u64::from(s.chosen) + 2 * u64::from(s.facts))?;
        self.graph(&s.leaves, &s.gates)?;
        self.list(&s.steps, |o, s| {
            o.nums(&[s.a, s.b])?;
            match s.by {
                Rule::Hash(k) => o.nums(&[0, k]),
                Rule::Table(k) => o.nums(&[1, k]),
                Rule::Sat => o.num(2),
                Rule::Parity(k) => o.nums(&[3, k]),
                Rule::Word(k) => o.nums(&[4, k]),
            }
        })?;
        self.list(&s.cuts, |o, c| {
            let [a, b] = &c.gates;
            [&c.points, a, b]
                .into_iter()
                .try_for_each(|v| o.list(v, |o, n| o.num(u64::from(*n))))
        })?;
        self.list(&s.parities, |o, p| {
            o.list(&p.gates, |o, e| match *e {
                Linear::Xor(g) => o.nums(&[0, g]),
                Linear::And(g) => o.nums(&[1, g]),
                Linear::XorOfAnds { g, on, off } => o.nums(&[2, g, on, off]),
                Linear::Mux { g, on, off, data } => o.nums(&[3, g, on, off, data]),
            })?;
            o.list(&p.rest, |o, t| o.nums(t))
        })?;
        self.list(&s.words, |o, w| {
            o.num(u64::from(w.after))?;
            o.list(&w.bits, |o, b| o.nums(b))?;
            o.list(&w.adders, |o, a| {
                o.nums(&[u32::from(a.carry), a.out])?;
                o.nums(&a.of)?;
                o.num(u64::from(a.gate))?;
                a.times.iter().try_for_each(|t| o.num(*t))
            })
        })
    }
}

/// The numbers of a certificate.
struct In<R> {
    r: R,
    at: u64,
}

type Got<T> = Result<T, FileError>;

impl<R: BufRead> In<R> {
    fn bad(&self, what: &str) -> FileError {
        FileError::Certificate(format!("{what} at byte {}", self.at))
    }

    fn byte(&mut self) -> Got<Option<u8>> {
        let b = self.r.fill_buf().map_err(io)?.first().copied();
        if b.is_some() {
            self.r.consume(1);
            self.at += 1;
        }
        Ok(b)
    }

    fn long(&mut self) -> Got<u64> {
        let mut v = 0u64;
        let mut shift = 0;
        loop {
            let b = self.byte()?;
            let b = b.ok_or_else(|| self.bad("the file ends early"))?;
            let part = u64::from(b & 0x7f);
            if shift > 63 || part << shift >> shift != part {
                return Err(self.bad("a number is too large"));
            }
            v |= part << shift;
            if b & 0x80 == 0 {
                if b == 0 && shift > 0 {
                    return Err(self.bad("a number is not in its shortest form"));
                }
                return Ok(v);
            }
            shift += 7;
        }
    }

    fn num(&mut self) -> Got<u32> {
        u32::try_from(self.long()?).map_err(|_| self.bad("a number is too large"))
    }

    fn nums<const N: usize>(&mut self) -> Got<[u32; N]> {
        let mut v = [0; N];
        for x in &mut v {
            *x = self.num()?;
        }
        Ok(v)
    }

    /// A list. It grows by what is there, whatever its count says.
    fn list<T>(&mut self, mut each: impl FnMut(&mut Self) -> Got<T>) -> Got<Vec<T>> {
        let n = self.long()?;
        let mut v = Vec::new();
        for _ in 0..n {
            v.push(each(self)?);
        }
        Ok(v)
    }

    fn leaf(&mut self) -> Got<Name> {
        let [kind, number, step] = self.nums()?;
        match (kind, step) {
            (0, 0) => Ok(Name::State(number)),
            (1, _) => Ok(Name::Input(number, step)),
            (2, 0) => Ok(Name::Start(number)),
            (3, _) => Ok(Name::Free(number, step)),
            _ => Err(self.bad("an unknown leaf")),
        }
    }

    /// The gates after `leaves` leaves.
    fn gates(&mut self, leaves: usize) -> Got<Vec<(bool, [Lit; 2])>> {
        let mut own = 2 * (1 + leaves as u64);
        self.list(|s| {
            let (a, b) = (s.long()?, s.long()?);
            let operand = |d: u64| {
                let l = own.checked_sub(d).filter(|l| *l < own);
                l.and_then(|l| u32::try_from(l).ok())
            };
            let (Some(p), Some(q)) = (operand(a >> 1), operand(b)) else {
                return Err(s.bad("a gate reads a node that is not before it"));
            };
            own += 2;
            Ok((a & 1 == 1, [p, q]))
        })
    }

    /// The number of one of `nodes` nodes.
    fn node(&mut self, nodes: u32) -> Got<u32> {
        let n = self.num()?;
        if n < nodes {
            Ok(n)
        } else {
            Err(self.bad("the number of no node"))
        }
    }

    /// A literal of one of `nodes` nodes.
    fn lit(&mut self, nodes: u32) -> Got<Lit> {
        let l = self.num()?;
        if l >> 1 < nodes {
            Ok(l)
        } else {
            Err(self.bad("a literal of no node"))
        }
    }

    fn step(&mut self, nodes: u32) -> Got<Step> {
        let (a, b) = (self.lit(nodes)?, self.lit(nodes)?);
        let by = match self.num()? {
            0 => Rule::Hash(self.node(nodes)?),
            1 => Rule::Table(self.num()?),
            2 => Rule::Sat,
            3 => Rule::Parity(self.num()?),
            4 => Rule::Word(self.num()?),
            _ => return Err(self.bad("an unknown rule")),
        };
        Ok(Step { a, b, by })
    }

    fn cut(&mut self, nodes: u32) -> Got<Cut> {
        let mut list = || self.list(|s| s.node(nodes));
        Ok(Cut {
            points: list()?,
            gates: [list()?, list()?],
        })
    }

    fn equation(&mut self, nodes: u32) -> Got<Linear> {
        let kind = self.num()?;
        let mut next = || self.node(nodes);
        match kind {
            0 => Ok(Linear::Xor(next()?)),
            1 => Ok(Linear::And(next()?)),
            2 => Ok(Linear::XorOfAnds {
                g: next()?,
                on: next()?,
                off: next()?,
            }),
            3 => Ok(Linear::Mux {
                g: next()?,
                on: next()?,
                off: next()?,
                data: next()?,
            }),
            _ => Err(self.bad("an unknown equation")),
        }
    }

    fn adder(&mut self, nodes: u32) -> Got<Adder> {
        let carry = match self.num()? {
            0 => false,
            1 => true,
            _ => return Err(self.bad("an unknown output of an adder")),
        };
        Ok(Adder {
            carry,
            out: self.lit(nodes)?,
            of: [self.lit(nodes)?, self.lit(nodes)?, self.lit(nodes)?],
            gate: self.node(nodes)?,
            times: [self.long()?, self.long()?, self.long()?, self.long()?],
        })
    }

    /// The leaves and gates of a graph, and the number of its nodes.
    #[allow(
        clippy::type_complexity,
        reason = "the two lists of a graph, as its owner has them"
    )]
    fn graph(&mut self) -> Got<(Vec<Name>, Vec<(bool, [Lit; 2])>, u32)> {
        let leaves = self.list(Self::leaf)?;
        let gates = self.gates(leaves.len())?;
        let nodes = 1 + leaves.len() + gates.len();
        if nodes > MAX_NODES {
            return Err(self.bad("a graph has too many nodes"));
        }
        Ok((leaves, gates, u32::try_from(nodes).unwrap_or(u32::MAX)))
    }

    fn choices(&mut self) -> Got<Choices> {
        let (leaves, gates, nodes) = self.graph()?;
        let bits = self.list(|s| Ok((s.num()?, s.lit(nodes)?)))?;
        Ok(Choices {
            leaves,
            gates,
            bits,
        })
    }

    fn fact(&mut self) -> Got<Fact> {
        let flops = self.list(Self::num)?;
        // Without a flop a value has no number, and a count alone would make the list as long.
        if flops.is_empty() {
            return Err(self.bad("a fact about no flop"));
        }
        let values = self.list(|s| {
            let bit = |_| match s.num()? {
                0 => Ok(Some(false)),
                1 => Ok(Some(true)),
                2 => Ok(None),
                _ => Err(s.bad("an unknown value of a flop")),
            };
            flops.iter().map(bit).collect()
        })?;
        Ok(Fact { flops, values })
    }

    fn section(&mut self) -> Got<Section> {
        let reset_step = self.num()?.checked_sub(1);
        let kind = self.num()?;
        if kind > 3 {
            return Err(self.bad("an unknown kind of section"));
        }
        let (leaves, gates, nodes) = self.graph()?;
        let pair = |s: &mut Self| Ok([s.lit(nodes)?, s.lit(nodes)?]);
        let out = Section {
            reset_step,
            chosen: kind & 1 == 1,
            facts: kind & 2 == 2,
            leaves,
            gates,
            steps: self.list(|s| s.step(nodes))?,
            cuts: self.list(|s| s.cut(nodes))?,
            parities: self.list(|s| {
                Ok(Parity {
                    gates: s.list(|s| s.equation(nodes))?,
                    rest: s.list(pair)?,
                })
            })?,
            words: self.list(|s| {
                Ok(Word {
                    after: s.num()?,
                    bits: s.list(pair)?,
                    adders: s.list(|s| s.adder(nodes))?,
                })
            })?,
        };
        let there = |s: &Step| match s.by {
            Rule::Hash(_) | Rule::Sat => true,
            Rule::Table(k) => (k as usize) < out.cuts.len(),
            Rule::Parity(k) => (k as usize) < out.parities.len(),
            Rule::Word(k) => (k as usize) < out.words.len(),
        };
        if !out.steps.iter().all(there) {
            return Err(self.bad("a step names an entry that is not there"));
        }
        Ok(out)
    }
}

impl Certificate {
    /// Writes the file.
    ///
    /// # Errors
    /// The error of the writer.
    pub fn write(&self, w: &mut impl Write) -> std::io::Result<()> {
        w.write_all(MAGIC)?;
        let mut o = Out(w);
        let number = |e: &Entry| match *e {
            Entry::Constant(v) => 1 + u64::from(v),
            Entry::Latch(k, inverted) => 3 + 2 * u64::from(k) + u64::from(inverted),
        };
        o.list(&self.map, |o, e| o.num(e.as_ref().map_or(0, number)))?;
        o.list(&self.flops, |o, (l, e)| {
            o.num(u64::from(*l))?;
            o.num(number(e))
        })?;
        o.list(&self.facts, |o, f| {
            o.list(&f.flops, |o, l| o.num(u64::from(*l)))?;
            o.list(&f.values, |o, v| {
                v.iter().try_for_each(|x| o.num(x.map_or(2, u64::from)))
            })
        })?;
        o.list(&self.sections, Out::section)?;
        o.choices(&self.choices)
    }

    /// Reads the file. Every number that names a node, a step before or an entry is in range
    /// afterwards; nothing else is known.
    ///
    /// # Errors
    /// [`FileError::Certificate`] with the place, or [`FileError::Io`].
    pub fn read(r: impl BufRead) -> Result<Certificate, FileError> {
        let mut s = In { r, at: 0 };
        for want in MAGIC {
            if s.byte()? != Some(*want) {
                return Err(s.bad("another first line"));
            }
        }
        let entry = |s: &mut In<_>| {
            Ok(match s.num()? {
                0 => None,
                1 => Some(Entry::Constant(false)),
                2 => Some(Entry::Constant(true)),
                k => Some(Entry::Latch((k - 3) >> 1, (k - 3) & 1 == 1)),
            })
        };
        let map = s.list(entry)?;
        let flops = s.list(|s| {
            let l = s.num()?;
            let e = entry(s)?.ok_or_else(|| s.bad("a flop without an entry"))?;
            Ok((l, e))
        })?;
        let facts = s.list(In::fact)?;
        let sections = s.list(In::section)?;
        let choices = s.choices()?;
        if s.byte()?.is_some() {
            return Err(s.bad("more after the choices"));
        }
        Ok(Certificate {
            map,
            flops,
            facts,
            sections,
            choices,
        })
    }
}
