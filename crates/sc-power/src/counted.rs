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
//! cycle before it and reads its own value, so it holds no transition. `prev` is pushed down to
//! the variables when a graph is built (`prev(f(x)) = f(prev(x))` for a function of the cycle),
//! so a `prev` node only ever reads a variable.
//!
//! - **Conditions.** A `when` condition is read as the power model reads it: an output pin in
//!   it is replaced by its function, `IQ` is the state and `IQN` its complement. The variables
//!   are then input pins and the state. A condition of more than 12 variables, or a function the
//!   truth-table reader refuses, is not counted ([`Skip::TooLarge`]).
//! - **Leakage.** In each cycle, per supply pin, the first group in file order whose condition
//!   holds is the state; the values of the supply pins add. A supply pin with no holding group in
//!   a cycle is uncovered in that cycle ([`Item::Uncovered`], one per supply pin): it takes its
//!   share of the value of a state no group covers (the cell value split equally over the
//!   supply pins that have conditional groups).
//! - **Output pin.** A transition is a change of the output between cycle `t - 1` and `t`. For a
//!   combinational cell, the **decisive** pins are the pins of the function (and the related
//!   pins) that changed in the cycle and whose change alone changes the output at the new values
//!   of the other pins; when none is, the pins that changed. The Liberty reference describes
//!   pins that switch together only through `rising_together_group`, `falling_together_group`,
//!   `switching_together_group` and `switching_interval` (Liberty User Guide Volume 1 R-2020.09,
//!   pp. 327 to 330), which the reader drops, and gives no rule for the groups of several related
//!   pins that change in one cycle. The rule is ours (design page): the energy of the transition is split equally over
//!   the decisive pins, and each decisive pin that is a related pin of a group takes its share of
//!   that group's energy. A count of an event is in units of `1 / SPLIT` event, so the shares
//!   are exact integers ([`SPLIT`]). The cycles where more than one pin was decisive are counted
//!   ([`Item::Multi`]) next to all output changes ([`Item::Changes`]). The `when` condition is
//!   read at the new values. For a sequential cell the cause is the clock pin of the cell,
//!   which changes in every cycle, and the condition is read at the old values, the state
//!   before the edge; a change of the output in a cycle where an asynchronous clear or preset
//!   holds, now or in the cycle before, is no clock event ([`Item::Async`]). Only a flop with
//!   one plain rising clock pin and an integrated clock gate for rising-edge registers are
//!   counted ([`Skip::Clock`] otherwise).
//! - **Default group.** A group without `when` is the default of its pin: the Liberty reference
//!   derives it from the state-dependent groups (`default_value_selection_method`, Liberty User
//!   Guide pp. 330 and 759) and says no more, so the rule is ours: it applies when no group with a
//!   `when` of the same pin and supply pin whose related pins share one with its own (or that
//!   has none, as it has none) holds. The power model reads the same rule.
//! - **Groups without `related_pin`** on an output pin apply to every transition the condition
//!   holds for, at the input slew 0.
//! - **Input pin.** An edge of the pin in the cycle, with the condition at the new values. The
//!   clock pin of a sequential cell has one rising and one falling edge in every cycle that
//!   its net carries a pulse; the rising edge reads the condition at the old values and the
//!   falling edge at the new ones.
//! - **Pulse cells.** A buffer or an inverter on a net that carries a pulse (a clock tree) has
//!   one edge of each kind at its input and one at its output in every pulsing cycle: its
//!   pulse parts ([`PartKind::Pulse`]) count them.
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
    /// The value of a node in the cycle before, by node, so that it is made once.
    before: BTreeMap<Ref, Ref>,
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

    /// The value of `a` in the cycle before. The `prev` is pushed down to the variables
    /// (`prev(f(x)) = f(prev(x))`, lane by lane), so a `prev` node only ever reads a variable and
    /// what two nodes share of the cycle before is built once. A `prev` of a `prev` (two cycles
    /// before) is no node: the rules never ask for it.
    pub fn prev(&mut self, a: Ref) -> Ref {
        let r = match a.node() {
            Node::Zero => return a,
            Node::Var(_) => self.op(Op::Prev(a.plain())),
            Node::Op(j) => {
                if let Some(&p) = self.before.get(&a.plain()) {
                    p
                } else {
                    let p = match self.ops[j] {
                        Op::And(x, y) => {
                            let (x, y) = (self.prev(x), self.prev(y));
                            self.and(x, y)
                        }
                        Op::Xor(x, y) => {
                            let (x, y) = (self.prev(x), self.prev(y));
                            self.xor(x, y)
                        }
                        Op::Mux(s, x, y) => {
                            let (s, x, y) = (self.prev(s), self.prev(x), self.prev(y));
                            self.mux(s, x, y)
                        }
                        Op::Prev(_) => {
                            debug_assert!(false, "the cycle before the cycle before is no node");
                            a.plain()
                        }
                    };
                    self.before.insert(a.plain(), p);
                    p
                }
            }
        };
        if a.inv() { r.not() } else { r }
    }

    /// The variables the cone of `r` reads, in order of first use.
    #[must_use]
    pub fn support(&self, r: Ref) -> Vec<Var> {
        let mut seen_op = vec![false; self.ops.len()];
        let mut seen_var = vec![false; self.vars.len()];
        let mut stack = vec![r];
        while let Some(x) = stack.pop() {
            match x.node() {
                Node::Zero => {}
                Node::Var(i) => seen_var[i] = true,
                Node::Op(j) => {
                    if std::mem::replace(&mut seen_op[j], true) {
                        continue;
                    }
                    match self.ops[j] {
                        Op::And(a, b) | Op::Xor(a, b) => stack.extend([a, b]),
                        Op::Mux(s, a, b) => stack.extend([s, a, b]),
                        Op::Prev(a) => stack.push(a),
                    }
                }
            }
        }
        self.vars
            .iter()
            .zip(seen_var)
            .filter_map(|(v, s)| s.then_some(*v))
            .collect()
    }

    /// The Dag with `outs` as its outputs, complements kept (the evaluator applies them).
    #[must_use]
    pub fn finish_keep(self, outs: &[Ref]) -> Dag {
        Dag {
            vars: self.vars,
            ops: self.ops,
            outs: outs.to_vec(),
        }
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

/// The units of one event in a count: an event is `SPLIT` units, and the energy of a transition
/// that is shared by `k` decisive pins gives `SPLIT / k` units to each. `SPLIT` is the least
/// common multiple of 1 to [`MAX_RELATED`], so every share is an integer and the counts are
/// the same at any thread count.
pub const SPLIT: u64 = 27_720;

/// The most pins an output change is shared over (the pins of the function and the related
/// pins); a pin with more is [`Skip::TooLarge`].
pub const MAX_RELATED: usize = 12;

/// The most parts of a cell the stored counts can name (one bit each).
pub const MAX_PARTS: usize = 64;

/// What a count means.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Item {
    /// Leakage: the cycles in which group `g` (an index of `Master::leakage_states`) is the first
    /// that holds of its supply pin.
    Leak(u16),
    /// Leakage: the cycles in which no conditional group of the supply pin holds; the index is
    /// the supply pin among those with conditional groups, in order of first appearance.
    Uncovered(u16),
    /// Internal power: the units ([`SPLIT`] per event) of edges that group `group` of the pin (an
    /// index of `MasterPin::internal`) applies to, caused by `related` (`None`: the group has
    /// none, or the edge is of the input pin itself). `rise` is the edge of the pin.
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
    /// Output transitions for which more than one pin was decisive, so the energy was split.
    Multi,
    /// All output transitions (cycles in which the output changed).
    Changes,
    /// Output changes of a sequential cell in a cycle where an asynchronous clear or preset held,
    /// now or in the cycle before: they are no clock events and carry no energy.
    Async,
}

impl Item {
    /// A number that names the item, for the fingerprint of a layout.
    fn code(self) -> u64 {
        match self {
            Item::Leak(g) => 1 | u64::from(g) << 8,
            Item::Uncovered(k) => 2 | u64::from(k) << 8,
            Item::Event {
                group,
                related,
                rise,
            } => {
                3 | u64::from(group) << 8
                    | u64::from(related.unwrap_or(0xffff)) << 24
                    | u64::from(rise) << 40
            }
            Item::Unmatched => 4,
            Item::Multi => 5,
            Item::Changes => 6,
            Item::Async => 7,
        }
    }
}

/// What a part is about.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PartKind {
    /// The leakage states of the cell.
    Leakage,
    /// The internal power of this pin.
    Pin(u16),
    /// The internal power of this pin of a buffer or inverter on a net that carries a pulse.
    Pulse(u16),
}

impl PartKind {
    fn code(self) -> u64 {
        match self {
            PartKind::Leakage => 1,
            PartKind::Pin(p) => 2 | u64::from(p) << 8,
            PartKind::Pulse(p) => 3 | u64::from(p) << 8,
        }
    }
}

/// One output of a part: it adds `weight` for each cycle it is 1 to the count of `item`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Term {
    /// The item (an index of [`Part::items`]).
    pub item: u16,
    /// The units each cycle adds.
    pub weight: u32,
}

/// A set of counts the replay makes for one cell: the graph and what each output means.
#[derive(Clone, Debug, PartialEq)]
pub struct Part {
    /// What the part is about.
    pub kind: PartKind,
    /// The graph; its outputs are the terms, in the order of `terms`.
    pub dag: Dag,
    /// The meaning of each count.
    pub items: Vec<Item>,
    /// For each output of the graph, the item it adds to and its weight.
    pub terms: Vec<Term>,
}

impl Part {
    /// The count of each item for `cycles` cycles by direct evaluation of the graph, `var(v, t)`
    /// being the value of variable `v` in cycle `t`: the scalar reference of the replay.
    #[must_use]
    pub fn counts(&self, cycles: usize, var: impl Fn(Var, usize) -> bool) -> Vec<u64> {
        let outs = self.dag.simulate(cycles, var);
        let mut n = vec![0_u64; self.items.len()];
        for (o, t) in outs.iter().zip(&self.terms) {
            n[usize::from(t.item)] += u64::from(t.weight) * o.iter().filter(|&&b| b).count() as u64;
        }
        n
    }
}

/// Why a part is not made for a cell.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Skip {
    /// A condition or function has more variables than the model evaluates, an output change
    /// would be shared over more pins than [`MAX_RELATED`], or the cell has more parts than
    /// [`MAX_PARTS`].
    TooLarge,
    /// An inout pin: the counts of an output and of an input pin do not apply to it.
    Inout,
    /// A sequential cell whose clock is no plain rising clock pin (a falling edge, a second
    /// clock, a latch): the counts read a pulse per cycle.
    Clock,
}

/// The parts of one library cell.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct CellParts {
    /// The parts, the leakage part first, then the pins in pin order, then the pulse parts.
    pub parts: Vec<Part>,
    /// The parts that are not made, and why.
    pub skipped: Vec<(PartKind, Skip)>,
    /// The input pin of a buffer or inverter whose pulse parts exist.
    pub pulse: Option<u16>,
}

fn supply(p: &sc_db::library::MasterPin) -> bool {
    matches!(p.use_, PinUse::Power | PinUse::Ground)
}

fn fn_pins(f: &Function) -> Vec<u16> {
    let vars: &[FnVar] = match f {
        Function::TruthTable { vars, .. } => vars,
        Function::Aig(a) => &a.vars,
    };
    vars.iter()
        .filter_map(|v| match v {
            FnVar::Pin(p) => Some(*p),
            FnVar::State(_) => None,
        })
        .collect()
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
        out.extend(fn_pins(f));
    }
    out.sort_unstable();
    out.dedup();
    out
}

/// Whether the clock of a sequential cell is what the counts read: a flop clocked on one plain
/// pin (no second clock), or a latch-based clock gate for rising-edge registers.
#[must_use]
pub fn plain_rising_clock(m: &Master) -> bool {
    let Some(s) = m.seq.as_ref() else {
        return false;
    };
    if let Some(g) = &s.clock_gate {
        return g.edge == sc_db::library::GateEdge::Rising && gate_enable(m).is_some();
    }
    if s.clocked_on_also.is_some() {
        return false;
    }
    matches!(
        &s.clocked_on,
        Some(Function::TruthTable { vars, bits })
            if matches!(vars.as_slice(), [FnVar::Pin(_)]) && bits & 0b11 == 0b10
    )
}

/// The enable of a clock gate that the counts can follow: a latch-based gate for rising-edge
/// registers passes the clock of a cycle when its enable pin, or its test pin when it has one,
/// was 1 at the sample before the edge (the latch closes at the edge). The function is over the
/// enable pin and the test pin.
#[must_use]
pub fn gate_enable(m: &Master) -> Option<Function> {
    let g = m.seq.as_ref()?.clock_gate.as_ref()?;
    if !g.latch_based || g.edge != sc_db::library::GateEdge::Rising {
        return None;
    }
    Some(match g.test_pin {
        None => Function::TruthTable {
            vars: vec![FnVar::Pin(g.enable)],
            bits: 0b10,
        },
        Some(t) => Function::TruthTable {
            vars: vec![FnVar::Pin(g.enable), FnVar::Pin(t)],
            bits: 0b1110,
        },
    })
}

/// The input pin of a buffer or an inverter: a combinational cell with one signal input, whose
/// outputs are that input or its complement, and whose internal power groups have no condition.
#[must_use]
pub fn pulse_input(m: &Master) -> Option<u16> {
    if m.seq.is_some() || !m.has_liberty || m.class == MasterClass::Block {
        return None;
    }
    let mut ins = m
        .pins
        .iter()
        .enumerate()
        .filter(|(_, p)| p.direction == PinDirection::Input && !supply(p));
    let (a, _) = ins.next()?;
    if ins.next().is_some() {
        return None;
    }
    let a = u16::try_from(a).ok()?;
    let mut outs = 0;
    for p in m.pins.iter().filter(|p| !supply(p)) {
        if p.internal.iter().any(|g| g.when.is_some()) {
            return None;
        }
        if p.direction == PinDirection::Output {
            let Some(Function::TruthTable { vars, bits }) = &p.function else {
                return None;
            };
            if vars.as_slice() != [FnVar::Pin(a)] || !matches!(bits & 0b11, 0b01 | 0b10) {
                return None;
            }
            outs += 1;
        }
    }
    (outs > 0).then_some(a)
}

/// For each group, the groups with a condition whose holding stops it from applying: the groups
/// of the same supply pin whose related pins share a pin with it (or that have none, as it has
/// none). A group with a condition has no peers. The one rule of the default group, for the
/// counts and for the power model.
#[must_use]
pub fn default_peers(arcs: &[sc_db::library::InternalPowerArc]) -> Vec<Vec<usize>> {
    arcs.iter()
        .enumerate()
        .map(|(g, a)| {
            if a.when.is_some() {
                return Vec::new();
            }
            arcs.iter()
                .enumerate()
                .filter(|&(h, o)| {
                    h != g
                        && o.when.is_some()
                        && o.pg_pin == a.pg_pin
                        && ((a.related.is_empty() && o.related.is_empty())
                            || a.related.iter().any(|r| o.related.contains(r)))
                })
                .map(|(h, _)| h)
                .collect()
        })
        .collect()
}

/// The outputs of a part under construction.
#[derive(Default)]
struct Outs {
    refs: Vec<Ref>,
    items: Vec<Item>,
    terms: Vec<Term>,
}

impl Outs {
    fn item(&mut self, it: Item) -> u16 {
        self.items.push(it);
        u16::try_from(self.items.len() - 1).unwrap_or(u16::MAX)
    }

    fn term(&mut self, r: Ref, item: u16, weight: u32) {
        self.refs.push(r);
        self.terms.push(Term { item, weight });
    }

    fn finish(self, kind: PartKind, b: Builder) -> Part {
        Part {
            kind,
            dag: b.finish(&self.refs),
            items: self.items,
            terms: self.terms,
        }
    }
}

/// `eq[j]`: exactly `j` of `bits` are 1, for `j` in `0..=bits.len()`.
fn exactly(b: &mut Builder, bits: &[Ref]) -> Vec<Ref> {
    let mut eq = vec![Ref::TRUE];
    for &d in bits {
        let mut next = vec![Ref::FALSE; eq.len() + 1];
        for (j, &e) in eq.iter().enumerate() {
            let stay = b.and(e, d.not());
            let step = b.and(e, d);
            next[j] = b.or(next[j], stay);
            next[j + 1] = b.or(next[j + 1], step);
        }
        eq = next;
    }
    eq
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
    let mut o = Outs::default();
    let mut rails: Vec<Option<u16>> = Vec::new();
    for &(_, rail, _) in &w {
        if !rails.contains(&rail) {
            rails.push(rail);
        }
    }
    for (i, &(g, rail, r)) in w.iter().enumerate() {
        // The first group of its supply pin that holds.
        let mut earlier = Ref::FALSE;
        for &(_, rail2, r2) in &w[..i] {
            if rail2 == rail {
                earlier = b.or(earlier, r2);
            }
        }
        let first = b.and(r, earlier.not());
        let it = o.item(Item::Leak(u16::try_from(g).unwrap_or(u16::MAX)));
        o.term(first, it, 1);
    }
    for (k, rail) in rails.iter().enumerate() {
        let mut any = Ref::FALSE;
        for &(_, rail2, r2) in &w {
            if rail2 == *rail {
                any = b.or(any, r2);
            }
        }
        let it = o.item(Item::Uncovered(u16::try_from(k).unwrap_or(u16::MAX)));
        o.term(any.not(), it, 1);
    }
    Some(Ok(o.finish(PartKind::Leakage, b)))
}

/// What the cell is, for its pin parts.
struct Cell {
    seq: bool,
    clk: Vec<u16>,
    /// The output pin of a clock gate.
    gate_out: Option<u16>,
    /// The input pin of a buffer or inverter (for the pulse parts).
    pulse: Option<u16>,
}

/// The condition of a group for a related pin, `Ref::TRUE` for a default group with no peer that
/// holds: its own condition, or that none of its peers holds.
fn applies(b: &mut Builder, when: &[Option<Ref>], peers: &[Vec<usize>], g: usize) -> Ref {
    if let Some(w) = when[g] {
        return w;
    }
    let mut any = Ref::FALSE;
    for &h in &peers[g] {
        if let Some(wh) = when[h] {
            any = b.or(any, wh);
        }
    }
    any.not()
}

/// The internal power part of pin `p`: `None` for a pin with no group or a supply pin. `pulse`
/// makes the part of a buffer or an inverter on a net that carries a pulse.
#[allow(
    clippy::too_many_lines,
    reason = "the output rule and the input rule of one pin, in the order the module comment gives"
)]
fn pin_part(m: &Master, p: usize, cx: &Cell, pulse: bool) -> Option<Result<Part, Skip>> {
    let pin = &m.pins[p];
    if pin.internal.is_empty() || supply(pin) {
        return None;
    }
    let idx = u16::try_from(p).unwrap_or(u16::MAX);
    let kind = if pulse {
        PartKind::Pulse(idx)
    } else {
        PartKind::Pin(idx)
    };
    if cx.seq && !pulse && !plain_rising_clock(m) {
        return Some(Err(Skip::Clock));
    }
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
    let peers = default_peers(&pin.internal);
    let mut o = Outs::default();
    match pin.direction {
        PinDirection::Input => {
            let ticking = pulse || (cx.seq && cx.clk.contains(&idx));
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
                let w = applies(&mut b, &when, &peers, g);
                let w_old = b.prev(w);
                let rise_w = if ticking { w_old } else { w };
                for (is_rise, e) in [(true, rise), (false, fall)] {
                    let ww = if is_rise { rise_w } else { w };
                    let ev = b.and(e, ww);
                    let it = o.item(Item::Event {
                        group: u16::try_from(g).unwrap_or(u16::MAX),
                        related: None,
                        rise: is_rise,
                    });
                    o.term(ev, it, u32::try_from(SPLIT).unwrap_or(u32::MAX));
                }
            }
        }
        PinDirection::Output => {
            if let Err(e) = output_part(m, pin, idx, (cx, pulse), &mut b, &when, &peers, &mut o) {
                return Some(Err(e));
            }
        }
        PinDirection::Inout => return Some(Err(Skip::Inout)),
        PinDirection::Internal => return None,
    }
    // The conditions have at most `MAX_VARS` variables each and the pins of the function and the
    // related pins at most `MAX_RELATED` more, plus the state and the clock pulses.
    if b.var_count() > MAX_VARS + MAX_RELATED + cx.clk.len() + 2 {
        return Some(Err(Skip::TooLarge));
    }
    Some(Ok(o.finish(kind, b)))
}

/// The items and outputs of an output pin.
#[allow(
    clippy::too_many_arguments,
    clippy::too_many_lines,
    reason = "the pin, its groups and the outputs of one rule, in the order the module comment gives"
)]
fn output_part(
    m: &Master,
    pin: &sc_db::library::MasterPin,
    idx: u16,
    (cx, pulse): (&Cell, bool),
    b: &mut Builder,
    when: &[Option<Ref>],
    peers: &[Vec<usize>],
    o: &mut Outs,
) -> Result<(), Skip> {
    let rd = Reading {
        m,
        subst: true,
        flip: None,
    };
    let split = u32::try_from(SPLIT).unwrap_or(u32::MAX);
    let seq = cx.seq && !pulse;
    let f = pin.function.as_ref();
    let gate = cx.gate_out == Some(idx);
    // A pulse part and a clock gate read the pulse, not the value of the pin: they make no
    // variable for it.
    let out = match f {
        _ if pulse || gate => Ref::FALSE,
        Some(f) => {
            if Table::of(f).is_none() {
                return Err(Skip::TooLarge);
            }
            rd.function(b, f, 0).ok_or(Skip::TooLarge)?
        }
        None => b.var(Var::Pin(idx)),
    };
    // The related pins of the pin, in pin order.
    let mut rel: Vec<u16> = pin
        .internal
        .iter()
        .flat_map(|a| a.related.iter().copied())
        .collect();
    rel.sort_unstable();
    rel.dedup();
    let (rise, fall, toggle);
    // The cause of each related pin: for a sequential cell the pulse of its clock, for a
    // combinational one the set of decisive pins.
    let mut cause: Vec<(u16, Ref)> = Vec::new();
    let mut eq: Vec<Ref> = Vec::new();
    let mut async_hold = Ref::FALSE;
    if pulse {
        let a = cx.pulse.ok_or(Skip::TooLarge)?;
        let t = b.var(Var::Tick(a));
        (rise, fall, toggle) = (t, t, t);
        cause.extend(rel.iter().filter(|&&r| r == a).map(|&r| (r, Ref::TRUE)));
    } else if gate {
        let t = b.var(Var::Tick(idx));
        (rise, fall, toggle) = (t, t, t);
        let clock = m
            .seq
            .as_ref()
            .and_then(|s| s.clock_gate.as_ref())
            .map(|g| g.clock);
        cause.extend(
            rel.iter()
                .filter(|&&r| Some(r) == clock)
                .map(|&r| (r, Ref::TRUE)),
        );
    } else {
        let before = b.prev(out);
        rise = b.and(out, before.not());
        fall = b.and(out.not(), before);
        toggle = b.xor(out, before);
        if seq {
            let mut earlier = Ref::FALSE;
            for &c in rel.iter().filter(|c| cx.clk.contains(c)) {
                let t = b.var(Var::Tick(c));
                cause.push((c, b.and(t, earlier.not())));
                earlier = b.or(earlier, t);
            }
            if let Some(s) = m.seq.as_ref() {
                for f in [&s.clear, &s.preset].into_iter().flatten() {
                    if Table::of(f).is_none() {
                        return Err(Skip::TooLarge);
                    }
                    let c = rd.function(b, f, 0).ok_or(Skip::TooLarge)?;
                    let old = b.prev(c);
                    let both = b.or(c, old);
                    async_hold = b.or(async_hold, both);
                }
            }
        } else {
            let mut s_pins: Vec<u16> = b
                .support(out)
                .into_iter()
                .filter_map(|v| match v {
                    Var::Pin(p) => Some(p),
                    _ => None,
                })
                .chain(rel.iter().copied())
                .collect();
            s_pins.sort_unstable();
            s_pins.dedup();
            if s_pins.len() > MAX_RELATED {
                return Err(Skip::TooLarge);
            }
            let mut tog: Vec<Ref> = Vec::new();
            let mut sens: Vec<Ref> = Vec::new();
            for &r in &s_pins {
                let v = b.var(Var::Pin(r));
                let pv = b.prev(v);
                let t = b.xor(v, pv);
                let flipped = Reading {
                    m,
                    subst: true,
                    flip: Some(r),
                };
                let bd = match f {
                    Some(f) => match flipped.function(b, f, 0) {
                        Some(o2) => b.xor(out, o2),
                        None => Ref::FALSE,
                    },
                    None => Ref::FALSE,
                };
                tog.push(t);
                sens.push(b.and(t, bd));
            }
            let mut any_sens = Ref::FALSE;
            for &s in &sens {
                any_sens = b.or(any_sens, s);
            }
            let decisive: Vec<Ref> = tog
                .iter()
                .zip(&sens)
                .map(|(&t, &s)| {
                    let fallback = b.and(t, any_sens.not());
                    b.or(s, fallback)
                })
                .collect();
            eq = exactly(b, &decisive);
            for &r in &rel {
                let at = s_pins.iter().position(|&x| x == r).unwrap_or(0);
                cause.push((r, decisive[at]));
            }
        }
    }
    let mut anyev = Ref::FALSE;
    for (g, a) in pin.internal.iter().enumerate() {
        let gi = u16::try_from(g).unwrap_or(u16::MAX);
        let w = applies(b, when, peers, g);
        // A sequential cell (a clock gate too) reads the condition before the edge.
        let w = if seq { b.prev(w) } else { w };
        let mut targets: Vec<(Option<u16>, Ref)> = Vec::new();
        if a.related.is_empty() {
            targets.push((None, Ref::TRUE));
        } else {
            let mut seen: Vec<u16> = Vec::new();
            for &r in &a.related {
                if seen.contains(&r) {
                    continue;
                }
                seen.push(r);
                if let Some(&(_, c)) = cause.iter().find(|x| x.0 == r) {
                    targets.push((Some(r), c));
                }
            }
        }
        for (r, c) in targets {
            let cw = b.and(c, w);
            let cw = if seq { b.and(cw, async_hold.not()) } else { cw };
            for (is_rise, e) in [(true, rise), (false, fall)] {
                let ev = b.and(e, cw);
                anyev = b.or(anyev, ev);
                let it = o.item(Item::Event {
                    group: gi,
                    related: r,
                    rise: is_rise,
                });
                if eq.is_empty() || r.is_none() {
                    o.term(ev, it, split);
                } else {
                    for (j, &e_j) in eq.iter().enumerate().skip(1) {
                        let part = b.and(ev, e_j);
                        o.term(part, it, split / u32::try_from(j).unwrap_or(1));
                    }
                }
            }
        }
    }
    // A change with an asynchronous clear or preset holding is counted apart, not unmatched.
    let covered = b.or(anyev, async_hold);
    let unmatched = b.and(toggle, covered.not());
    let it = o.item(Item::Unmatched);
    o.term(unmatched, it, 1);
    let it = o.item(Item::Changes);
    o.term(toggle, it, 1);
    if !seq && !pulse && !gate {
        // More than one decisive pin: the energy was split.
        let multi = if eq.len() > 2 {
            let one = b.or(eq[0], eq[1]);
            b.and(toggle, one.not())
        } else {
            Ref::FALSE
        };
        let it = o.item(Item::Multi);
        o.term(multi, it, 1);
    }
    if seq && async_hold != Ref::FALSE {
        let a = b.and(toggle, async_hold);
        let it = o.item(Item::Async);
        o.term(a, it, 1);
    }
    Ok(())
}

/// The parts of a cell: the leakage states and the pins with internal power groups. A cell the
/// library gives no Liberty data (a fill or tap cell) has none.
#[must_use]
pub fn cell_parts(m: &Master) -> CellParts {
    let mut out = CellParts::default();
    if !m.has_liberty || m.class == MasterClass::Block {
        return out;
    }
    let cx = Cell {
        seq: m.seq.is_some(),
        clk: clock_pins(m),
        gate_out: m
            .seq
            .as_ref()
            .and_then(|s| s.clock_gate.as_ref())
            .map(|g| g.out),
        pulse: pulse_input(m),
    };
    out.pulse = cx.pulse;
    let mut push = |kind: PartKind, r: Option<Result<Part, Skip>>| match r {
        Some(Ok(p)) => {
            if out.parts.len() < MAX_PARTS {
                out.parts.push(p);
            } else {
                out.skipped.push((kind, Skip::TooLarge));
            }
        }
        Some(Err(s)) => out.skipped.push((kind, s)),
        None => {}
    };
    push(PartKind::Leakage, leakage(m));
    for p in 0..m.pins.len() {
        push(
            PartKind::Pin(u16::try_from(p).unwrap_or(u16::MAX)),
            pin_part(m, p, &cx, false),
        );
    }
    if cx.pulse.is_some() {
        for p in 0..m.pins.len() {
            push(
                PartKind::Pulse(u16::try_from(p).unwrap_or(u16::MAX)),
                pin_part(m, p, &cx, true),
            );
        }
    }
    out
}

impl CellParts {
    /// A number that names the library cell and the layout of its parts (the items of each part,
    /// in order): the counts of a replay are read back only against the same number.
    #[must_use]
    pub fn key(&self, cell: &str) -> u64 {
        const PRIME: u64 = 0x0000_0100_0000_01b3;
        let mut h: u64 = 0xcbf2_9ce4_8422_2325;
        let mut feed = |x: u64| {
            for byte in x.to_le_bytes() {
                h = (h ^ u64::from(byte)).wrapping_mul(PRIME);
            }
        };
        for byte in cell.bytes() {
            feed(u64::from(byte));
        }
        feed(u64::MAX);
        for p in &self.parts {
            feed(p.kind.code());
            feed(p.items.len() as u64);
            for it in &p.items {
                feed(it.code());
            }
        }
        h
    }

    /// The counts of the parts named by `mask` (bit `k` is part `k`), split from `counts`: the
    /// part and its counts. `None` when a bit names no part or the counts are not exactly those
    /// of the parts.
    #[must_use]
    pub fn split<'a>(&self, mask: u64, counts: &'a [u64]) -> Option<Vec<(usize, &'a [u64])>> {
        let mut out = Vec::new();
        let mut rest = counts;
        for k in 0..MAX_PARTS {
            if mask >> k & 1 == 0 {
                continue;
            }
            let n = self.parts.get(k)?.items.len();
            if rest.len() < n {
                return None;
            }
            let (head, tail) = rest.split_at(n);
            out.push((k, head));
            rest = tail;
        }
        rest.is_empty().then_some(out)
    }
}

/// The parts of a cell merged into one graph, so that what the parts share (the value before,
/// the toggles, the conditions) is computed once for an instance.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Program {
    /// The variables, the operations and the outputs of all parts, part after part.
    pub dag: Dag,
    /// The outputs of each part: a range of `dag.outs`.
    pub part_outs: Vec<std::ops::Range<usize>>,
    /// The item and weight of each output.
    pub terms: Vec<Term>,
    /// The first counter of each part, and the number of counters at the end.
    pub item_start: Vec<usize>,
}

impl CellParts {
    /// The program of all parts.
    #[must_use]
    pub fn program(&self) -> Program {
        let mut b = Builder::new();
        let mut outs: Vec<Ref> = Vec::new();
        let mut part_outs = Vec::new();
        let mut terms = Vec::new();
        let mut item_start = vec![0];
        for part in &self.parts {
            let d = &part.dag;
            let mut map: Vec<Ref> = Vec::with_capacity(d.ops.len());
            let at = |b: &mut Builder, map: &[Ref], r: Ref| -> Ref {
                let x = match r.node() {
                    Node::Zero => Ref::FALSE,
                    Node::Var(i) => b.var(d.vars[i]),
                    Node::Op(j) => map[j],
                };
                if r.inv() { x.not() } else { x }
            };
            for op in &d.ops {
                let x = match *op {
                    Op::And(x, y) => {
                        let (x, y) = (at(&mut b, &map, x), at(&mut b, &map, y));
                        b.and(x, y)
                    }
                    Op::Xor(x, y) => {
                        let (x, y) = (at(&mut b, &map, x), at(&mut b, &map, y));
                        b.xor(x, y)
                    }
                    Op::Mux(s, x, y) => {
                        let (s, x, y) = (
                            at(&mut b, &map, s),
                            at(&mut b, &map, x),
                            at(&mut b, &map, y),
                        );
                        b.mux(s, x, y)
                    }
                    Op::Prev(x) => {
                        let x = at(&mut b, &map, x);
                        b.prev(x)
                    }
                };
                map.push(x);
            }
            let from = outs.len();
            for &o in &d.outs {
                let r = at(&mut b, &map, o);
                outs.push(r);
            }
            part_outs.push(from..outs.len());
            terms.extend_from_slice(&part.terms);
            item_start.push(item_start[item_start.len() - 1] + part.items.len());
        }
        // The outputs may be complemented here (a part's output is a node of its own, but a merge
        // can fold it into a complement of a shared node).
        let dag = b.finish_keep(&outs);
        Program {
            dag,
            part_outs,
            terms,
            item_start,
        }
    }
}

/// The counts of the cells of a design, by instance, as a replay made them.
///
/// For each instance with at least one counted part: its words are the key of its library cell
/// and the layout of its parts ([`CellParts::key`]), the mask of the counted parts, and the counts
/// of those parts in part order (the items of each). The counts of the leakage items are cycles;
/// the counts of the events are units ([`SPLIT`] per event).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct CellCounts {
    cycles: u64,
    duration_ns: f64,
    insts: Vec<u32>,
    ends: Vec<u64>,
    words: Vec<u64>,
}

/// The words of one instance, read.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct InstCounts<'a> {
    /// The key of the library cell and its layout.
    pub key: u64,
    /// The counted parts.
    pub mask: u64,
    /// The counts of those parts, in part order.
    pub counts: &'a [u64],
}

impl<'a> InstCounts<'a> {
    /// Reads the words of an instance; `None` when there are fewer than two.
    #[must_use]
    pub fn of(words: &'a [u64]) -> Option<InstCounts<'a>> {
        let (&key, rest) = words.split_first()?;
        let (&mask, counts) = rest.split_first()?;
        Some(InstCounts { key, mask, counts })
    }
}

impl CellCounts {
    /// The counts of `insts` (design rows, ascending) whose words end at `ends` in `words`, of a
    /// run of `cycles` cycles that lasted `duration_ns`.
    ///
    /// # Panics
    /// When `ends` has another length than `insts`, or an end is not above the one before or past
    /// the words.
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
}
