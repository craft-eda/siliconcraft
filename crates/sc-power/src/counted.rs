//! What a replay counts for a library cell, as a small graph over the values of its pins in the
//! cycle and in the cycle before.
//!
//! A replay knows the value of every pin of a cell in every cycle, so the power the Liberty
//! groups describe does not need a probability: it needs the number of cycles each group
//! applied. [`cell_parts`] turns the groups of a cell into [`Part`]s, one for the leakage states
//! and one for each pin with internal power. A part is a [`Dag`] of AND, XOR, multiplexer and
//! `prev` nodes over the values of the pins ([`Var`]); the replay evaluates it for every cycle
//! of a trace and counts the ones of each output ([`Item`]). [`crate::power::analyse`] then
//! reads the counts back through the same description, so the nodes and the energy never
//! disagree about what a count means.
//!
//! # Rules
//!
//! A cycle `t` is the sample just before clock edge `t` (the replay samples there). `cur` is the
//! value in cycle `t` and `prev` the value in cycle `t - 1`; the first cycle of a run has no
//! cycle before it and reads its own value, so it holds no transition.
//!
//! - **Conditions.** A `when` condition is read as the power model reads it: an output pin in
//!   it is replaced by its function, `IQ` is the state and `IQN` its complement. The variables
//!   are then input pins and the state. A condition of more than 12 variables, or a function the
//!   truth-table reader refuses, is not counted ([`Skip::TooLarge`]).
//! - **Leakage.** In each cycle, per supply pin, the first group in file order whose condition
//!   holds is the state; the values of the supply pins add. A cycle in which no conditional
//!   group holds is `uncovered` and takes the value of a state no group covers.
//! - **Output pin.** A transition is a change of the output between cycle `t - 1` and `t`. It is
//!   caused by one related pin. For a combinational cell the cause is the first related pin, in
//!   pin order, that changed in the cycle and whose change alone changes the output at the new
//!   values of the other pins; when no changed pin is of that kind, the first related pin that
//!   changed. The Liberty reference gives no rule for inputs that change together: a cell is
//!   characterised for one input event, and simultaneous switching is not supported (CCS Power Library Characterization Guideline v5.0, p. 31). The rule is ours (design page); the cycles where it chose between several changed
//!   related pins are counted ([`Item::Multi`]). The `when` condition is read at the new values.
//!   For a sequential cell the cause is the clock pin of the cell, which changes in every cycle,
//!   and the condition is read at the old values, the state before the edge; a related pin that
//!   is not the clock pin never causes a change (the trace has no asynchronous events).
//! - **Default group.** A group without `when` applies when no group of the same pin and supply
//!   pin that names the same related pin and has a `when` holds.
//! - **Groups without `related_pin`** on an output pin apply to every transition the condition
//!   holds for, at the input slew 0.
//! - **Input pin.** An edge of the pin in the cycle, with the condition at the new values. The
//!   clock pin of a sequential cell has one rising and one falling edge in every cycle; the
//!   rising edge reads the condition at the old values and the falling edge at the new ones.
//! - **Transitions no group covers** are counted ([`Item::Unmatched`]).
//! - **Not counted:** inout pins ([`Skip::Inout`]), supply pins, and a part with a variable the
//!   replay does not know ([`Var`] not resolved): that part takes the probability model of
//!   [`crate::power`].

#![allow(
    clippy::many_single_char_names,
    reason = "nodes, pins, groups and references are a, b, g, p, r in the rules they follow"
)]
#![allow(
    clippy::cast_possible_truncation,
    reason = "the words of the counts are offsets and lengths into a vector in memory, read with `get`"
)]

use std::collections::BTreeMap;

use sc_db::library::{FnVar, Function, Master, MasterClass, PinDirection, PinUse};

use crate::prob::{MAX_VARS, Table};

/// A reference to a node of a [`Dag`] with a complement flag: `2 * id + inverted`. Id 0 is the
/// constant false; ids with the top bit `VAR` set are variables; other ids are `1 +` the position of an
/// operation.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Ref(pub u32);

/// The bit of an id that marks a variable.
const VAR: u32 = 1 << 30;

/// What a [`Ref`] points at.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Node {
    /// The constant false.
    Zero,
    /// A variable, by position in [`Dag::vars`].
    Var(usize),
    /// An operation, by position in [`Dag::ops`].
    Op(usize),
}

impl Ref {
    /// The constant false.
    pub const FALSE: Ref = Ref(0);
    /// The constant true.
    pub const TRUE: Ref = Ref(1);

    /// The node.
    #[must_use]
    pub fn node(self) -> Node {
        let id = self.0 >> 1;
        if id == 0 {
            Node::Zero
        } else if id & VAR != 0 {
            Node::Var((id & !VAR) as usize)
        } else {
            Node::Op(id as usize - 1)
        }
    }

    /// Whether the value is complemented.
    #[must_use]
    pub fn inv(self) -> bool {
        self.0 & 1 == 1
    }

    fn not(self) -> Ref {
        Ref(self.0 ^ 1)
    }

    fn plain(self) -> Ref {
        Ref(self.0 & !1)
    }

    fn of_var(i: usize) -> Ref {
        Ref((u32::try_from(i).unwrap_or(0) | VAR) << 1)
    }

    fn of_op(i: usize) -> Ref {
        Ref((u32::try_from(i).unwrap_or(0) + 1) << 1)
    }
}

/// A value the replay supplies for each cycle.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Var {
    /// The value of the pin with this index in the master.
    Pin(u16),
    /// The state `IQ` of a flop.
    State,
    /// 1 in every cycle but the first, for a clock pin that changes in every cycle (the pin index
    /// says which pin, so that the replay can check its net).
    Tick(u16),
}

/// An operation of a [`Dag`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Op {
    /// `a & b`.
    And(Ref, Ref),
    /// `a ^ b`.
    Xor(Ref, Ref),
    /// `s ? a : b`.
    Mux(Ref, Ref, Ref),
    /// The value of the operand in the cycle before.
    Prev(Ref),
}

/// A graph of operations over variables. The operations are in dependency order.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Dag {
    /// The variables the operations read.
    pub vars: Vec<Var>,
    /// The operations.
    pub ops: Vec<Op>,
    /// The nodes to count, never complemented ([`Builder::finish`]).
    pub outs: Vec<Ref>,
}

impl Dag {
    /// The values of the outputs in each of `cycles` cycles, by direct evaluation: `var(v, t)`
    /// is the value of variable `v` in cycle `t`. A reference for tests; the first cycle reads
    /// its own value for `prev`.
    #[must_use]
    pub fn simulate(&self, cycles: usize, var: impl Fn(Var, usize) -> bool) -> Vec<Vec<bool>> {
        let mut op: Vec<Vec<bool>> = Vec::with_capacity(self.ops.len());
        let get = |op: &[Vec<bool>], r: Ref, t: usize| -> bool {
            let v = match r.node() {
                Node::Zero => false,
                Node::Var(i) => var(self.vars[i], t),
                Node::Op(i) => op[i][t],
            };
            v ^ r.inv()
        };
        for o in &self.ops {
            let row: Vec<bool> = (0..cycles)
                .map(|t| match *o {
                    Op::And(a, b) => get(&op, a, t) & get(&op, b, t),
                    Op::Xor(a, b) => get(&op, a, t) ^ get(&op, b, t),
                    Op::Mux(s, a, b) => {
                        if get(&op, s, t) {
                            get(&op, a, t)
                        } else {
                            get(&op, b, t)
                        }
                    }
                    Op::Prev(a) => get(&op, a, t.saturating_sub(1)),
                })
                .collect();
            op.push(row);
        }
        self.outs
            .iter()
            .map(|&r| (0..cycles).map(|t| get(&op, r, t)).collect())
            .collect()
    }
}

/// Builds a [`Dag`] with constant folding and shared nodes.
#[derive(Debug, Default)]
pub struct Builder {
    vars: Vec<Var>,
    ops: Vec<Op>,
    shared: BTreeMap<Op, Ref>,
}

impl Builder {
    /// An empty builder.
    #[must_use]
    pub fn new() -> Builder {
        Builder::default()
    }

    /// The variable `v`.
    pub fn var(&mut self, v: Var) -> Ref {
        let i = self.vars.iter().position(|x| *x == v).unwrap_or_else(|| {
            self.vars.push(v);
            self.vars.len() - 1
        });
        Ref::of_var(i)
    }

    /// The number of variables so far.
    #[must_use]
    pub fn var_count(&self) -> usize {
        self.vars.len()
    }

    fn op(&mut self, o: Op) -> Ref {
        if let Some(&r) = self.shared.get(&o) {
            return r;
        }
        self.ops.push(o);
        let r = Ref::of_op(self.ops.len() - 1);
        self.shared.insert(o, r);
        r
    }

    /// `a & b`.
    pub fn and(&mut self, a: Ref, b: Ref) -> Ref {
        if a == Ref::FALSE || b == Ref::FALSE || a == b.not() {
            return Ref::FALSE;
        }
        if a == Ref::TRUE || a == b {
            return b;
        }
        if b == Ref::TRUE {
            return a;
        }
        self.op(Op::And(a.min(b), a.max(b)))
    }

    /// `a | b`.
    pub fn or(&mut self, a: Ref, b: Ref) -> Ref {
        self.and(a.not(), b.not()).not()
    }

    /// `a ^ b`.
    pub fn xor(&mut self, a: Ref, b: Ref) -> Ref {
        if a == b {
            return Ref::FALSE;
        }
        if a == b.not() {
            return Ref::TRUE;
        }
        if a == Ref::FALSE {
            return b;
        }
        if b == Ref::FALSE {
            return a;
        }
        if a == Ref::TRUE {
            return b.not();
        }
        if b == Ref::TRUE {
            return a.not();
        }
        let flip = a.inv() != b.inv();
        let (a, b) = (a.plain(), b.plain());
        let r = self.op(Op::Xor(a.min(b), a.max(b)));
        if flip { r.not() } else { r }
    }

    /// `s ? a : b`.
    pub fn mux(&mut self, s: Ref, a: Ref, b: Ref) -> Ref {
        if a == b || s == Ref::TRUE {
            return a;
        }
        if s == Ref::FALSE {
            return b;
        }
        if a == Ref::TRUE {
            return self.or(s, b);
        }
        if a == Ref::FALSE {
            return self.and(s.not(), b);
        }
        if b == Ref::TRUE {
            return self.or(s.not(), a);
        }
        if b == Ref::FALSE {
            return self.and(s, a);
        }
        if a == b.not() {
            return self.xor(s, b);
        }
        if s.inv() {
            return self.op(Op::Mux(s.not(), b, a));
        }
        self.op(Op::Mux(s, a, b))
    }

    /// The value of `a` in the cycle before.
    pub fn prev(&mut self, a: Ref) -> Ref {
        if a == Ref::FALSE || a == Ref::TRUE {
            return a;
        }
        let r = self.op(Op::Prev(a.plain()));
        if a.inv() { r.not() } else { r }
    }

    /// The Dag with `outs` as its outputs. An output that is complemented gets a node of its own
    /// (the replay counts the ones of a row), so the outputs are never complemented.
    #[must_use]
    pub fn finish(mut self, outs: &[Ref]) -> Dag {
        let outs: Vec<Ref> = outs
            .iter()
            .map(|&r| if r.inv() { self.op(Op::And(r, r)) } else { r })
            .collect();
        Dag {
            vars: self.vars,
            ops: self.ops,
            outs,
        }
    }
}

/// What a function is read as: the master it is a function of, whether an output pin in it is
/// replaced by its function, and a pin whose value is complemented (for the Boolean difference).
struct Reading<'a> {
    m: &'a Master,
    subst: bool,
    flip: Option<u16>,
}

impl Reading<'_> {
    fn var(&self, b: &mut Builder, v: FnVar, depth: u8) -> Option<Ref> {
        match v {
            FnVar::State(0) => Some(b.var(Var::State)),
            FnVar::State(1) => {
                let s = b.var(Var::State);
                Some(s.not())
            }
            FnVar::State(_) => None,
            FnVar::Pin(i) => {
                let pin = self.m.pins.get(usize::from(i))?;
                let r = if self.subst
                    && matches!(pin.direction, PinDirection::Output | PinDirection::Inout)
                    && pin.function.is_some()
                {
                    if depth >= 2 {
                        return None;
                    }
                    self.function(b, pin.function.as_ref()?, depth + 1)?
                } else {
                    b.var(Var::Pin(i))
                };
                Some(if self.flip == Some(i) { r.not() } else { r })
            }
        }
    }

    /// The node of `f`, `None` when it has more variables than the model evaluates.
    fn function(&self, b: &mut Builder, f: &Function, depth: u8) -> Option<Ref> {
        match f {
            Function::TruthTable { vars, bits } => {
                if vars.len() > 6 {
                    return None;
                }
                let refs: Option<Vec<Ref>> = vars.iter().map(|&v| self.var(b, v, depth)).collect();
                let rows = 1_usize << vars.len();
                let tt = if rows >= 64 {
                    *bits
                } else {
                    bits & ((1_u64 << rows) - 1)
                };
                Some(expand(b, tt, &refs?))
            }
            Function::Aig(a) => {
                let mut nodes: Vec<Ref> = Vec::with_capacity(1 + a.vars.len() + a.ands.len());
                nodes.push(Ref::FALSE);
                for &v in &a.vars {
                    nodes.push(self.var(b, v, depth)?);
                }
                let lit = |nodes: &[Ref], l: u32| -> Option<Ref> {
                    let r = *nodes.get((l >> 1) as usize)?;
                    Some(if l & 1 == 1 { r.not() } else { r })
                };
                for &[x, y] in &a.ands {
                    let (x, y) = (lit(&nodes, x)?, lit(&nodes, y)?);
                    nodes.push(b.and(x, y));
                }
                lit(&nodes, a.output)
            }
        }
    }
}

/// The Shannon expansion of the table `tt` over `refs` (variable `i` is bit `i` of the row).
fn expand(b: &mut Builder, tt: u64, refs: &[Ref]) -> Ref {
    let k = refs.len();
    if k == 0 {
        return if tt & 1 == 1 { Ref::TRUE } else { Ref::FALSE };
    }
    let half = 1_usize << (k - 1);
    let mask = if half >= 64 {
        u64::MAX
    } else {
        (1_u64 << half) - 1
    };
    let (lo, hi) = (tt & mask, (tt >> half) & mask);
    if lo == hi {
        return expand(b, lo, &refs[..k - 1]);
    }
    let h = expand(b, hi, &refs[..k - 1]);
    let l = expand(b, lo, &refs[..k - 1]);
    b.mux(refs[k - 1], h, l)
}

/// The Dag of the function `f` of the pins of `m`, with one output. Used for the output pins of
/// the replay's graph: `subst` is off, so an output pin in a function stays a variable.
#[must_use]
pub fn function_dag(m: &Master, f: &Function) -> Option<Dag> {
    let rd = Reading {
        m,
        subst: false,
        flip: None,
    };
    let mut b = Builder::new();
    let r = rd.function(&mut b, f, 0)?;
    Some(b.finish(&[r]))
}

/// What a count means.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Item {
    /// Leakage: the cycles in which group `g` (an index of `Master::leakage_states`) is the first
    /// that holds of its supply pin.
    Leak(u16),
    /// Leakage: the cycles in which no conditional group holds.
    Uncovered,
    /// Internal power: the cycles with an output (or input) edge that group `group` of the pin
    /// (an index of `MasterPin::internal`) applies to, caused by `related` (`None`: the group
    /// has none, or the edge is of the input pin itself). `rise` is the edge of the pin.
    Event {
        /// The group of the pin.
        group: u16,
        /// The related pin that caused the edge.
        related: Option<u16>,
        /// The edge of the pin: rising or falling.
        rise: bool,
    },
    /// Output transitions no group applied to.
    Unmatched,
    /// Output transitions for which more than one related pin changed in the cycle, so the rule
    /// of the cause chose.
    Multi,
}

/// What a part is about.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PartKind {
    /// The leakage states of the cell.
    Leakage,
    /// The internal power of this pin.
    Pin(u16),
}

/// A set of counts the replay makes for one cell: the graph and what each output means.
#[derive(Clone, Debug, PartialEq)]
pub struct Part {
    /// What the part is about.
    pub kind: PartKind,
    /// The graph; its outputs are the counts, in the order of `items`.
    pub dag: Dag,
    /// The meaning of each output.
    pub items: Vec<Item>,
}

/// Why a part is not made for a cell.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Skip {
    /// A condition or function has more variables than the model evaluates, or is no function the
    /// reader accepts.
    TooLarge,
    /// An inout pin: the counts of an output and of an input pin do not apply to it.
    Inout,
}

/// The parts of one library cell.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct CellParts {
    /// The parts, the leakage part first, then the pins in pin order.
    pub parts: Vec<Part>,
    /// The parts that are not made, and why.
    pub skipped: Vec<(PartKind, Skip)>,
}

fn supply(p: &sc_db::library::MasterPin) -> bool {
    matches!(p.use_, PinUse::Power | PinUse::Ground)
}

/// The clock pins of a sequential cell, sorted: the pins of its clock condition, and the clock
/// pin of a clock gate.
#[must_use]
pub fn clock_pins(m: &Master) -> Vec<u16> {
    let Some(s) = m.seq.as_ref() else {
        return Vec::new();
    };
    let mut out: Vec<u16> = Vec::new();
    if let Some(g) = &s.clock_gate {
        out.push(g.clock);
    }
    for f in [&s.clocked_on, &s.clocked_on_also].into_iter().flatten() {
        let vars: &[FnVar] = match f {
            Function::TruthTable { vars, .. } => vars,
            Function::Aig(a) => &a.vars,
        };
        out.extend(vars.iter().filter_map(|v| match v {
            FnVar::Pin(p) => Some(*p),
            FnVar::State(_) => None,
        }));
    }
    out.sort_unstable();
    out.dedup();
    out
}

/// The leakage part: `None` when no group has a condition (the cell takes its cell value).
fn leakage(m: &Master) -> Option<Result<Part, Skip>> {
    let mut conds: Vec<usize> = Vec::new();
    for (g, s) in m.leakage_states.iter().enumerate() {
        match Table::of(&s.when) {
            None => return Some(Err(Skip::TooLarge)),
            Some(t) if t.vars().is_empty() => {}
            Some(_) => conds.push(g),
        }
    }
    if conds.is_empty() {
        return None;
    }
    let rd = Reading {
        m,
        subst: true,
        flip: None,
    };
    let mut b = Builder::new();
    let mut w: Vec<(usize, Option<u16>, Ref)> = Vec::new();
    for &g in &conds {
        let Some(r) = rd.function(&mut b, &m.leakage_states[g].when, 0) else {
            return Some(Err(Skip::TooLarge));
        };
        w.push((g, m.leakage_states[g].pg_pin, r));
    }
    if b.var_count() > MAX_VARS {
        return Some(Err(Skip::TooLarge));
    }
    let mut outs = Vec::new();
    let mut items = Vec::new();
    let mut any = Ref::FALSE;
    for (i, &(g, rail, r)) in w.iter().enumerate() {
        // The first group of its supply pin that holds.
        let mut earlier = Ref::FALSE;
        for &(_, rail2, r2) in &w[..i] {
            if rail2 == rail {
                earlier = b.or(earlier, r2);
            }
        }
        let first = b.and(r, earlier.not());
        outs.push(first);
        items.push(Item::Leak(u16::try_from(g).unwrap_or(u16::MAX)));
        any = b.or(any, r);
    }
    outs.push(any.not());
    items.push(Item::Uncovered);
    Some(Ok(Part {
        kind: PartKind::Leakage,
        dag: b.finish(&outs),
        items,
    }))
}

/// The internal power part of pin `p`: `None` for a pin with no group or a supply pin.
#[allow(
    clippy::too_many_lines,
    reason = "the output rule and the input rule of one pin, in the order the module comment gives"
)]
fn pin_part(m: &Master, p: usize) -> Option<Result<Part, Skip>> {
    let pin = &m.pins[p];
    if pin.internal.is_empty() || supply(pin) {
        return None;
    }
    let idx = u16::try_from(p).unwrap_or(u16::MAX);
    let kind = PartKind::Pin(idx);
    let seq = m.seq.is_some();
    let clk = clock_pins(m);
    let rd = Reading {
        m,
        subst: true,
        flip: None,
    };
    let mut b = Builder::new();
    // The condition of every group, read at the new values.
    let mut when: Vec<Option<Ref>> = Vec::new();
    for a in &pin.internal {
        match &a.when {
            None => when.push(None),
            Some(f) => {
                if Table::of(f).is_none() {
                    return Some(Err(Skip::TooLarge));
                }
                let Some(r) = rd.function(&mut b, f, 0) else {
                    return Some(Err(Skip::TooLarge));
                };
                when.push(Some(r));
            }
        }
    }
    let mut outs: Vec<Ref> = Vec::new();
    let mut items: Vec<Item> = Vec::new();
    // The condition a group applies with for a related pin (`None`: the group has none): its
    // own, or for a group without one, that no conditional group of the same supply pin and
    // related pin holds.
    let applies = |b: &mut Builder, g: usize, r: Option<u16>| -> Ref {
        let a = &pin.internal[g];
        if let Some(w) = when[g] {
            return w;
        }
        // No condition: the default group, which applies when no conditional group of the same
        // supply pin and related pin holds.
        let mut any = Ref::FALSE;
        for (h, o) in pin.internal.iter().enumerate() {
            let Some(wh) = when[h] else { continue };
            let same = o.pg_pin == a.pg_pin
                && match r {
                    Some(r) => o.related.contains(&r),
                    None => o.related.is_empty(),
                };
            if same {
                any = b.or(any, wh);
            }
        }
        any.not()
    };
    match pin.direction {
        PinDirection::Input => {
            let ticking = seq && clk.contains(&idx);
            let me = if ticking {
                b.var(Var::Tick(idx))
            } else {
                b.var(Var::Pin(idx))
            };
            let before = b.prev(me);
            let (rise, fall) = if ticking {
                (me, me)
            } else {
                (b.and(me, before.not()), b.and(me.not(), before))
            };
            for g in 0..pin.internal.len() {
                let w = applies(&mut b, g, None);
                let w_old = b.prev(w);
                let rise_w = if ticking { w_old } else { w };
                for (is_rise, e) in [(true, rise), (false, fall)] {
                    let ww = if is_rise { rise_w } else { w };
                    let ev = b.and(e, ww);
                    outs.push(ev);
                    items.push(Item::Event {
                        group: u16::try_from(g).unwrap_or(u16::MAX),
                        related: None,
                        rise: is_rise,
                    });
                }
            }
        }
        PinDirection::Output => {
            let f = pin.function.as_ref();
            let out = match f {
                Some(f) => {
                    if Table::of(f).is_none() {
                        return Some(Err(Skip::TooLarge));
                    }
                    let Some(r) = rd.function(&mut b, f, 0) else {
                        return Some(Err(Skip::TooLarge));
                    };
                    r
                }
                None => b.var(Var::Pin(idx)),
            };
            let before = b.prev(out);
            let rise = b.and(out, before.not());
            let fall = b.and(out.not(), before);
            let toggle = b.xor(out, before);
            // The related pins of the pin, in pin order, and the cause of each.
            let mut rel: Vec<u16> = pin
                .internal
                .iter()
                .flat_map(|a| a.related.iter().copied())
                .collect();
            rel.sort_unstable();
            rel.dedup();
            let mut cause: BTreeMap<u16, Ref> = BTreeMap::new();
            let mut multi = Ref::FALSE;
            if seq {
                let mut earlier = Ref::FALSE;
                for &c in rel.iter().filter(|c| clk.contains(c)) {
                    let t = b.var(Var::Tick(c));
                    cause.insert(c, b.and(t, earlier.not()));
                    earlier = b.or(earlier, t);
                }
            } else {
                let mut tog: Vec<(u16, Ref)> = Vec::new();
                let mut sens: Vec<(u16, Ref)> = Vec::new();
                for &r in &rel {
                    let v = b.var(Var::Pin(r));
                    let pv = b.prev(v);
                    let t = b.xor(v, pv);
                    let flipped = Reading {
                        m,
                        subst: true,
                        flip: Some(r),
                    };
                    let bd = match f {
                        Some(f) => match flipped.function(&mut b, f, 0) {
                            Some(o2) => b.xor(out, o2),
                            None => Ref::FALSE,
                        },
                        None => Ref::FALSE,
                    };
                    tog.push((r, t));
                    sens.push((r, b.and(t, bd)));
                }
                let (mut seen_tog, mut seen_sens) = (Ref::FALSE, Ref::FALSE);
                let mut first_tog: Vec<(u16, Ref)> = Vec::new();
                let mut first_sens: Vec<(u16, Ref)> = Vec::new();
                for ((r, t), (_, s)) in tog.iter().zip(&sens) {
                    first_tog.push((*r, b.and(*t, seen_tog.not())));
                    first_sens.push((*r, b.and(*s, seen_sens.not())));
                    multi = {
                        let both = b.and(*t, seen_tog);
                        b.or(multi, both)
                    };
                    seen_tog = b.or(seen_tog, *t);
                    seen_sens = b.or(seen_sens, *s);
                }
                for ((r, ft), (_, fs)) in first_tog.iter().zip(&first_sens) {
                    let fallback = b.and(*ft, seen_sens.not());
                    cause.insert(*r, b.or(*fs, fallback));
                }
            }
            let mut events: Vec<Ref> = Vec::new();
            for (g, a) in pin.internal.iter().enumerate() {
                let gi = u16::try_from(g).unwrap_or(u16::MAX);
                let mut one = |b: &mut Builder, r: Option<u16>, c: Ref| {
                    let w = applies(b, g, r);
                    // A sequential cell reads the condition before the edge.
                    let w = if seq { b.prev(w) } else { w };
                    let cw = b.and(c, w);
                    for (is_rise, e) in [(true, rise), (false, fall)] {
                        let ev = b.and(e, cw);
                        events.push(ev);
                        outs.push(ev);
                        items.push(Item::Event {
                            group: gi,
                            related: r,
                            rise: is_rise,
                        });
                    }
                };
                if a.related.is_empty() {
                    one(&mut b, None, Ref::TRUE);
                    continue;
                }
                let mut seen: Vec<u16> = Vec::new();
                for &r in &a.related {
                    if seen.contains(&r) {
                        continue;
                    }
                    seen.push(r);
                    if let Some(&c) = cause.get(&r) {
                        one(&mut b, Some(r), c);
                    }
                }
            }
            let mut any = Ref::FALSE;
            for &e in &events {
                any = b.or(any, e);
            }
            let unmatched = b.and(toggle, any.not());
            outs.push(unmatched);
            items.push(Item::Unmatched);
            if !seq && rel.len() > 1 {
                let both = b.and(toggle, multi);
                outs.push(both);
                items.push(Item::Multi);
            }
        }
        PinDirection::Inout => return Some(Err(Skip::Inout)),
        PinDirection::Internal => return None,
    }
    if b.var_count() > MAX_VARS + 2 * clk.len() + 2 {
        return Some(Err(Skip::TooLarge));
    }
    Some(Ok(Part {
        kind,
        dag: b.finish(&outs),
        items,
    }))
}

/// The parts of a cell: the leakage states and the pins with internal power groups. A cell the
/// library gives no Liberty data (a fill or tap cell) has none.
#[must_use]
pub fn cell_parts(m: &Master) -> CellParts {
    let mut out = CellParts::default();
    if !m.has_liberty || m.class == MasterClass::Block {
        return out;
    }
    let mut push = |kind: PartKind, r: Option<Result<Part, Skip>>| match r {
        Some(Ok(p)) => out.parts.push(p),
        Some(Err(s)) => out.skipped.push((kind, s)),
        None => {}
    };
    push(PartKind::Leakage, leakage(m));
    for p in 0..m.pins.len() {
        push(
            PartKind::Pin(u16::try_from(p).unwrap_or(u16::MAX)),
            pin_part(m, p),
        );
    }
    out
}

/// The counts of the parts of the cells of a design, by instance, as a replay made them.
///
/// For each instance with at least one counted part: its words are, for each counted part, the
/// part (an index of [`CellParts::parts`]), the number of counts, and the counts in the order of
/// the items of the part. The counts of the leakage items are cycles; the others are events.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct CellCounts {
    cycles: u64,
    duration_ns: f64,
    insts: Vec<u32>,
    ends: Vec<u64>,
    words: Vec<u64>,
}

impl CellCounts {
    /// The counts of `insts` (design rows, ascending) whose words end at `ends` in `words`, of a
    /// run of `cycles` cycles that lasted `duration_ns`.
    ///
    /// # Panics
    /// When `ends` has another length than `insts`, or an end is not below the next or past the
    /// words.
    #[must_use]
    pub fn new(
        cycles: u64,
        duration_ns: f64,
        insts: Vec<u32>,
        ends: Vec<u64>,
        words: Vec<u64>,
    ) -> CellCounts {
        assert_eq!(insts.len(), ends.len(), "one end for each instance");
        assert!(
            ends.windows(2).all(|w| w[0] <= w[1])
                && ends.last().is_none_or(|&e| e as usize <= words.len()),
            "the ends are ascending and inside the words"
        );
        CellCounts {
            cycles,
            duration_ns,
            insts,
            ends,
            words,
        }
    }

    /// The cycles of the run.
    #[must_use]
    pub fn cycles(&self) -> u64 {
        self.cycles
    }

    /// The duration of the run in ns.
    #[must_use]
    pub fn duration_ns(&self) -> f64 {
        self.duration_ns
    }

    /// The instances with counts.
    #[must_use]
    pub fn len(&self) -> usize {
        self.insts.len()
    }

    /// Whether no instance has counts.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.insts.is_empty()
    }

    /// The instances, the ends of their words, and the words.
    #[must_use]
    pub fn raw(&self) -> (&[u32], &[u64], &[u64]) {
        (&self.insts, &self.ends, &self.words)
    }

    /// The words of the instance in design row `inst`.
    #[must_use]
    pub fn get(&self, inst: u32) -> Option<&[u64]> {
        let i = self.insts.binary_search(&inst).ok()?;
        let lo = if i == 0 { 0 } else { self.ends[i - 1] as usize };
        self.words.get(lo..self.ends[i] as usize)
    }

    /// The counted parts of the words of one instance: the part and its counts. A part that does
    /// not fit the words ends the list.
    pub fn parts(words: &[u64]) -> impl Iterator<Item = (usize, &[u64])> {
        let mut at = 0;
        std::iter::from_fn(move || {
            let part = *words.get(at)? as usize;
            let n = *words.get(at + 1)? as usize;
            let v = words.get(at + 2..at + 2 + n)?;
            at += 2 + n;
            Some((part, v))
        })
    }
}
