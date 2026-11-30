//! The model of the library cells and nets, and the activity rule of one net.
//!
//! The rules are stated in the module comment of [`crate::activity`]. This file holds their
//! code: [`Model::eval`] gives the activity of one net from the activities it reads, which
//! [`Rd`] hands out, so the same code runs on the plain state of the design and inside a
//! strongly connected component (see [`crate::solve`]).

use sc_db::Csr;
use sc_db::library::{FnVar, Function, PinDirection, PinUse, SeqKind, Sequential};

use crate::activity::{Activity, ActivitySource};
use crate::prob::{MAX_VARS, Table};

pub(crate) const NONE: u32 = u32::MAX;

/// An index as a `u32`, `NONE` when it does not fit.
pub(crate) fn id(i: usize) -> u32 {
    u32::try_from(i).unwrap_or(NONE)
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Kind {
    /// The activity is set before the run and does not change.
    Fixed,
    /// A combinational output: evaluated from its function.
    Comb,
    /// A register or latch output.
    Seq,
    /// The output of an integrated clock gate.
    Gate,
    /// Nothing sets it: the default.
    Default,
}

pub(crate) struct SeqRec {
    pub latch: bool,
    pub next: Table,
    pub clk: Table,
}

pub(crate) struct GateRec {
    pub out: u16,
    pub clk: u16,
    pub en: u16,
    pub test: Option<u16>,
    /// The enable is latched (`latch_*`); false for a latch-free gate (`none_*`).
    pub latch_based: bool,
    /// The registers on the output capture on the falling edge (`*_negedge`).
    pub falling: bool,
}

/// The function of one output pin of a library cell.
pub(crate) enum PinFn {
    /// The pin is not an output, or has no function.
    None,
    /// The function has more variables than the method evaluates.
    TooMany,
    Table(Table),
}

/// Why a register or latch cell has no sequential rule: one of its functions is missing or
/// has more variables than the method evaluates. The name is the Liberty attribute.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum SeqBad {
    Missing(&'static str),
    TooLarge(&'static str),
}

/// What a library cell gives the activity: the function of each pin and the sequential record.
/// Made once per cell of the library, so the nets of the design only look it up.
pub(crate) struct MasterRec {
    pub name: String,
    pub pins: Vec<PinFn>,
    pub seq: Option<SeqRec>,
    pub bad: Option<SeqBad>,
    pub gate: Option<GateRec>,
    /// The pins that the asynchronous clear and preset functions of a register read.
    pub async_pins: Vec<u16>,
    /// By pin, whether it is a signal output (an output or inout pin that is no supply pin).
    /// Empty when the record is made from functions alone: then a pin with a function is one.
    pub outputs: Vec<bool>,
}

impl MasterRec {
    /// The record of a cell from the functions of its pins (`None` for a pin without one) and
    /// its sequential description.
    pub(crate) fn build(
        name: &str,
        pin_fns: &[Option<&Function>],
        seq: Option<&Sequential>,
    ) -> MasterRec {
        let pins = pin_fns
            .iter()
            .map(|f| match f {
                None => PinFn::None,
                Some(f) => Table::of(f).map_or(PinFn::TooMany, PinFn::Table),
            })
            .collect();
        let mut rec = MasterRec {
            name: name.to_owned(),
            pins,
            seq: None,
            bad: None,
            gate: None,
            async_pins: Vec::new(),
            outputs: Vec::new(),
        };
        let Some(s) = seq else {
            return rec;
        };
        for f in [&s.clear, &s.preset].into_iter().flatten() {
            let vars = match f {
                Function::TruthTable { vars, .. } => vars,
                Function::Aig(a) => &a.vars,
            };
            for v in vars {
                if let FnVar::Pin(p) = *v
                    && !rec.async_pins.contains(&p)
                {
                    rec.async_pins.push(p);
                }
            }
        }
        if let Some(cg) = &s.clock_gate {
            rec.gate = Some(GateRec {
                out: cg.out,
                clk: cg.clock,
                en: cg.enable,
                test: cg.test_pin,
                latch_based: cg.latch_based,
                falling: cg.edge == sc_db::library::GateEdge::Falling,
            });
        } else if matches!(s.kind, SeqKind::Flop | SeqKind::Latch) {
            let get = |f: &Option<Function>, what: &'static str| -> Result<Table, SeqBad> {
                let f = f.as_ref().ok_or(SeqBad::Missing(what))?;
                Table::of(f).ok_or(SeqBad::TooLarge(what))
            };
            match (
                get(&s.next_state, "next_state"),
                get(&s.clocked_on, "clocked_on"),
            ) {
                (Ok(next), Ok(clk)) => {
                    rec.seq = Some(SeqRec {
                        latch: s.kind == SeqKind::Latch,
                        next,
                        clk,
                    });
                }
                (Err(e), _) | (_, Err(e)) => rec.bad = Some(e),
            }
        }
        rec
    }

    pub(crate) fn of(master: &sc_db::library::Master) -> MasterRec {
        let fns: Vec<Option<&Function>> = master.pins.iter().map(|p| p.function.as_ref()).collect();
        let mut rec = MasterRec::build(&master.name, &fns, master.seq.as_ref());
        rec.outputs = master
            .pins
            .iter()
            .map(|p| {
                matches!(p.direction, PinDirection::Output | PinDirection::Inout)
                    && !matches!(p.use_, PinUse::Power | PinUse::Ground)
            })
            .collect();
        rec
    }

    /// Whether pin `p` is a signal output.
    pub(crate) fn is_output(&self, p: usize) -> bool {
        self.outputs
            .get(p)
            .copied()
            .unwrap_or_else(|| self.pins.get(p).is_some_and(|f| !matches!(f, PinFn::None)))
    }
}

/// What the setup finds out about one net.
#[derive(Clone, Copy)]
pub(crate) struct Class {
    pub kind: Kind,
    pub is_clock: bool,
    /// Why the net takes the default: 1 no function, 2 a function that is too large, 3 a
    /// register without a next-state or clock function.
    pub why: u8,
    /// The function inputs that are not connected.
    pub unconnected: u8,
    pub inst: u32,
    pub lc: u32,
    /// The index in `Model::regs` of a register output.
    pub reg: u32,
    pub pin: u16,
    pub act: Activity,
}

/// The depths, in levels of cells, that the composition of the next-state function tries, the
/// deepest first. A data constant: depth 4 reaches a hold loop behind a multiplexer and a gate
/// or two (a register with an enable and a clear in the data path), and costs at most 4096 rows
/// and 6^4 cells per register; depth 1 and 0 are what is left when the leaves of depth 4 do not
/// fit a table.
const LOOK_THROUGH: [usize; 3] = [4, 1, 0];

/// The next-state function of a register as a function of its stored state and of the nets it
/// reads. Variable 0 of `table` is the state (`FnVar::State(0)`; the complement `State(1)` is
/// replaced by its negation), variable `j + 1` is `FnVar::Pin(j)`, the net `leaves[j]`
/// (`NONE` for an input that is not connected: probability 0.5, density 0).
///
/// The data input is looked through: when the net on a next-state input is the output of a
/// combinational cell that reads an output of the register itself (a hold multiplexer, an
/// inverter of a toggle flop), within [`LOOK_THROUGH`] levels of cells (the deepest that fits a
/// table of 12 variables: four, then one, then none), the functions of those
/// cells are composed into the table, so their reads of the register's own state are the state
/// variable. A loop deeper than that, or that needs more leaves than a table of 12 variables
/// holds, is not looked through: its nets are read as leaves, and the state is then settled by
/// the iteration over the component (see [`crate::solve`]), which converges slowly when the
/// register holds most of the time.
pub(crate) struct RegFn {
    pub table: Table,
    pub leaves: Vec<u32>,
}

pub(crate) struct Model {
    pub class: Vec<Class>,
    pub masters: Vec<MasterRec>,
    pub pins: Csr<(u16, u32)>,
    pub regs: Vec<RegFn>,
    /// The probability of a register that never changes.
    pub default_prob: f64,
    /// The sampling period of the change density, in ns: the shortest clock period of the mode
    /// (1 ns when the mode has no clock).
    pub period: f64,
}

pub(crate) fn table_cost(t: &Table) -> u32 {
    let v = t.vars().len();
    (id(v) << v.min(20)) / 8
}

/// The value of a net as the rules read it: `(probability, density)`.
pub(crate) type Pd = (f64, f64);

/// What a net evaluation reads: the activities of the design, and inside a component the
/// values of the component: `cur` for same-cycle reads (the net is of an earlier wave, already
/// evaluated in this sweep) and `prev` for reads of register inputs (the value of the last
/// sweep).
pub(crate) struct Rd<'a> {
    pub acts: &'a [Activity],
    pub local: Option<Local<'a>>,
}

pub(crate) struct Local<'a> {
    pub comp: u32,
    pub comp_of: &'a [u32],
    pub pos: &'a [u32],
    /// The slots of the members of the earlier waves of the sweep, by position: a same-cycle
    /// read is of one of them.
    pub cur: &'a [Slot],
    pub prev: &'a [Activity],
}

/// The state of one member of a component in the sweeps.
#[derive(Clone, Copy)]
pub(crate) struct Slot {
    /// The value now.
    pub act: Activity,
    /// The value last signalled to the readers.
    pub seen: Activity,
    /// The change of the last evaluation (twice the step of a damped register).
    pub last: f64,
    /// The ratio of the last two changes (valid when [`HIST_RATIO`] is set).
    pub ratio: f64,
    /// The sweep of the last evaluation, 0 for never.
    pub last_sweep: u32,
    /// The signs of the last steps of the probability and the density, and whether the
    /// register takes half steps ([`HIST_DAMPED`]).
    pub hist: u8,
}

/// The register takes half steps: it was seen to oscillate.
pub(crate) const HIST_DAMPED: u8 = 16;
/// The slot has the ratio of its last two changes.
pub(crate) const HIST_RATIO: u8 = 32;

impl Rd<'_> {
    /// The probability and density of `net`; `back` reads a register input.
    pub(crate) fn pd(&self, net: u32, back: bool) -> Pd {
        if net == NONE {
            return (0.5, 0.0);
        }
        let a = match &self.local {
            Some(l) if l.comp_of[net as usize] == l.comp => {
                let i = l.pos[net as usize] as usize;
                if back {
                    &l.prev[i]
                } else {
                    // Every same-cycle read is an arc, so the net is of an earlier wave.
                    l.cur.get(i).map_or(&self.acts[net as usize], |s| &s.act)
                }
            }
            _ => &self.acts[net as usize],
        };
        (a.prob, a.density)
    }
}

/// The change between two activities of a net: the larger of the change of the probability and
/// the relative change of the density.
pub(crate) fn change(old: &Activity, new: &Activity, dscale: f64) -> f64 {
    let dp = (old.prob - new.prob).abs();
    let dd = (old.density - new.density).abs() / (old.density + new.density + dscale);
    dp.max(dd)
}

impl Model {
    pub(crate) fn net_of(&self, inst: u32, pin: u16) -> u32 {
        for &(p, n) in self.pins.row(inst as usize) {
            if p == pin {
                return n;
            }
        }
        NONE
    }

    /// The function of the output of net `n`.
    pub(crate) fn table(&self, c: &Class) -> &Table {
        match &self.masters[c.lc as usize].pins[c.pin as usize] {
            PinFn::Table(t) => t,
            _ => unreachable!("a combinational or register output has a table"),
        }
    }

    pub(crate) fn seq_rec(&self, c: &Class) -> Option<&SeqRec> {
        self.masters[c.lc as usize].seq.as_ref()
    }

    pub(crate) fn cost(&self, n: u32) -> u32 {
        let c = &self.class[n as usize];
        1 + match c.kind {
            Kind::Comb => table_cost(self.table(c)),
            Kind::Seq => {
                table_cost(self.table(c))
                    + self.seq_rec(c).map_or(0, |s| table_cost(&s.clk))
                    + self
                        .regs
                        .get(c.reg as usize)
                        .map_or(0, |r| table_cost(&r.table))
            }
            _ => 0,
        }
    }

    /// The nets the activity of net `n` reads, each with whether it is a register input (a
    /// read of the last sweep, not of the same cycle). A register reads its clock in the same
    /// cycle and the nets of its next-state function (`leaves`) a cycle later.
    pub(crate) fn reads(&self, n: u32, mut visit: impl FnMut(u32, bool)) {
        let c = &self.class[n as usize];
        match c.kind {
            Kind::Comb => self.table_reads(c.inst, self.table(c), false, &mut visit),
            Kind::Gate => {
                // The enable and the test enable are read like the data of a register, a cycle
                // later, for every kind of gate. A gate that latches its enable samples it that
                // way. For a latch-free gate the stationary activity is the same fixed point
                // whatever the order, and a true combinational path from its output back to
                // its enable is not a design anyone builds: the loop of a gate whose enable
                // depends on registers on its own output goes through those registers, and
                // taking it as a combinational loop would drop everything on it to the default.
                if let Some(g) = self.masters[c.lc as usize].gate.as_ref() {
                    for (p, back) in [(Some(g.clk), false), (Some(g.en), true), (g.test, true)] {
                        let m = p.map_or(NONE, |p| self.net_of(c.inst, p));
                        if m != NONE {
                            visit(m, back);
                        }
                    }
                }
            }
            Kind::Seq => {
                if let Some(rec) = self.seq_rec(c) {
                    self.table_reads(c.inst, &rec.clk, false, &mut visit);
                    self.table_reads(c.inst, &rec.next, true, &mut visit);
                    // An input pin that the output function reads is a same-cycle read.
                    self.table_reads(c.inst, self.table(c), false, &mut visit);
                }
            }
            Kind::Fixed | Kind::Default => {}
        }
    }

    fn table_reads(&self, inst: u32, t: &Table, back: bool, visit: &mut impl FnMut(u32, bool)) {
        for v in t.vars() {
            if let FnVar::Pin(p) = *v {
                let m = self.net_of(inst, p);
                if m != NONE {
                    visit(m, back);
                }
            }
        }
    }

    /// The nets that a re-evaluation of net `n` depends on, for the event test of a sweep: as
    /// [`Model::reads`], but a register reads the leaves of its composed next-state function.
    pub(crate) fn event_reads(&self, n: u32, mut visit: impl FnMut(u32, bool)) {
        let c = &self.class[n as usize];
        if c.kind == Kind::Seq {
            if let Some(rec) = self.seq_rec(c) {
                self.table_reads(c.inst, &rec.clk, false, &mut visit);
                self.table_reads(c.inst, self.table(c), false, &mut visit);
            }
            for &m in &self.regs[c.reg as usize].leaves {
                if m != NONE {
                    visit(m, true);
                }
            }
        } else {
            self.reads(n, visit);
        }
    }

    /// The density of the output of `table`: the change density of the period (see
    /// [`Table::change_density`]), or for a function that reads a clock net, which toggles
    /// twice per period, the sum over the inputs of the density times the probability of the
    /// Boolean difference (Najm 1993).
    fn density(&self, table: &Table, clocked: bool, p: &[f64], d: &[f64]) -> f64 {
        if clocked {
            table.density(p, d)
        } else {
            table.change_density(p, d, self.period)
        }
    }

    /// The probability and density of the output of `table` over the nets of `inst`; `state`
    /// is the stored state of a register (`State(1)` is its complement).
    fn eval_pins(
        &self,
        get: &dyn Fn(u32) -> Pd,
        inst: u32,
        table: &Table,
        state: Option<Pd>,
    ) -> Pd {
        let mut probs = [0.0; MAX_VARS];
        let mut dens = [0.0; MAX_VARS];
        let mut clocked = false;
        for (idx, var) in table.vars().iter().enumerate() {
            let (prob, density) = match *var {
                FnVar::Pin(pin) => {
                    let net = self.net_of(inst, pin);
                    clocked |= net != NONE && self.class[net as usize].is_clock;
                    get(net)
                }
                FnVar::State(0) => state.unwrap_or((0.5, 0.0)),
                FnVar::State(_) => {
                    state.map_or((0.5, 0.0), |(prob, density)| (1.0 - prob, density))
                }
            };
            probs[idx] = prob;
            dens[idx] = density;
        }
        let vars = table.vars().len();
        (
            table.prob(&probs[..vars]).clamp(0.0, 1.0),
            self.density(table, clocked, &probs[..vars], &dens[..vars]),
        )
    }

    /// Whether the register output `net` reads the component through its next-state function,
    /// so that its value is a step of the iteration over the component (`in_comp` says whether
    /// a net is in it). A register that reads nothing of it is exact at once.
    pub(crate) fn iterative(&self, net: u32, in_comp: impl Fn(u32) -> bool) -> bool {
        let c = &self.class[net as usize];
        c.kind == Kind::Seq
            && self
                .regs
                .get(c.reg as usize)
                .is_some_and(|r| r.leaves.iter().any(|&l| l != NONE && in_comp(l)))
    }

    /// The activity of net `net` from what `rd` reads: the value of the rule, a step of the
    /// iteration for a register in a component (the solver takes the step, see
    /// [`crate::solve`]).
    pub(crate) fn eval(&self, rd: &Rd<'_>, net: u32) -> Activity {
        let cls = &self.class[net as usize];
        let source = if cls.is_clock {
            ActivitySource::Clock
        } else {
            ActivitySource::Propagated
        };
        let make = |(prob, density): Pd, source: ActivitySource| Activity {
            density,
            prob,
            source,
        };
        match cls.kind {
            Kind::Fixed | Kind::Default => rd.acts[net as usize],
            Kind::Comb => {
                let fwd = |m: u32| rd.pd(m, false);
                make(
                    self.eval_pins(&fwd, cls.inst, self.table(cls), None),
                    source,
                )
            }
            Kind::Seq => self.eval_seq(rd, net, cls, source),
            Kind::Gate => {
                let Some(gate) = self.masters[cls.lc as usize].gate.as_ref() else {
                    return rd.acts[net as usize];
                };
                make(self.eval_gate(rd, cls, gate), source)
            }
        }
    }

    /// The output of an integrated clock gate from its clock, enable and test enable.
    ///
    /// The enable that counts is `e = en or te`, with the probability `1 - (1 - p_en)
    /// (1 - p_te)` and, for independent pins, the density `(1 - p_te) d_en + (1 - p_en) d_te`.
    ///
    /// A latch-based gate holds the enable while the clock is at its idle level, so a change of
    /// the enable adds no edge: the output toggles with the clock while `e` is 1, density
    /// `d_clk P(e)`. A latch-free gate passes the changes of the enable too, the Boolean
    /// difference of the AND (rising) or the OR with the inverted enable (falling). The output
    /// of a gate for rising-edge registers idles at 0 (`P = p_clk P(e)`), for falling-edge
    /// registers at 1 (`P = 1 - (1 - p_clk) P(e)`).
    fn eval_gate(&self, rd: &Rd<'_>, cls: &Class, gate: &GateRec) -> Pd {
        let net = |pin: u16| self.net_of(cls.inst, pin);
        let (p_clk, d_clk) = rd.pd(net(gate.clk), false);
        // The enable and the test enable are register-like reads (a cycle later).
        let (p_en, d_en) = rd.pd(net(gate.en), true);
        let (p_te, d_te) = gate
            .test
            .map(net)
            .filter(|&t| t != NONE)
            .map_or((0.0, 0.0), |t| rd.pd(t, true));
        let p_any = 1.0 - (1.0 - p_en) * (1.0 - p_te);
        let d_any = (1.0 - p_te) * d_en + (1.0 - p_en) * d_te;
        let idle_low = !gate.falling;
        let prob = if idle_low {
            p_clk * p_any
        } else {
            1.0 - (1.0 - p_clk) * p_any
        };
        let density = match (gate.latch_based, idle_low) {
            (true, _) => d_clk * p_any,
            (false, true) => p_any * d_clk + p_clk * d_any,
            (false, false) => p_any * d_clk + (1.0 - p_clk) * d_any,
        };
        (prob, density)
    }

    /// The output of a register or latch.
    ///
    /// Under independence, with `a = P(next = 1 | q = 0)` and `b = P(next = 0 | q = 1)` from the
    /// next-state function with its own state fixed, the state is a two-state chain: its
    /// probability is `p = a / (a + b)` and it changes per capture with the probability
    /// `2ab / (a + b)` (for a next state that does not read the state this is `p = P(D)` and
    /// `2p(1-p)`). A flop captures at half the toggle rate of its clock, so its density is that
    /// probability times `d_clk / 2`. A register that never changes (`a + b = 0`) has no
    /// stationary probability: it takes `power.input_duty`, density 0, and counts as a default.
    ///
    /// Our own bound: when no assignment of the other inputs makes the register toggle by
    /// itself (`N(0) = 1` and `N(1) = 0`), every change of the output follows a change of an
    /// input, so the density is at most `d_in`, the density of the next-state function over
    /// its non-state inputs. A latch is open while its enable is 1: it passes the data while
    /// open and catches up with the data of the closed phase at each opening, so under the same
    /// independence `d = d_in P(G) + changes * d_G / 2`, at most `d_in` (our own rule).
    fn eval_seq(&self, rd: &Rd<'_>, net: u32, cls: &Class, source: ActivitySource) -> Activity {
        let Some(rec) = self.seq_rec(cls) else {
            return rd.acts[net as usize];
        };
        let reg = &self.regs[cls.reg as usize];
        let fwd = |m: u32| rd.pd(m, false);
        let (p_clk, d_clk) = self.eval_pins(&fwd, cls.inst, &rec.clk, None);
        let t = &reg.table;
        let nv = t.vars().len();
        let mut probs = [0.0; MAX_VARS];
        let mut dens = [0.0; MAX_VARS];
        for (j, &l) in reg.leaves.iter().enumerate() {
            let (p, d) = rd.pd(l, true);
            probs[j + 1] = p;
            dens[j + 1] = d;
        }
        probs[0] = 0.0;
        let a = t.prob(&probs[..nv]).clamp(0.0, 1.0);
        probs[0] = 1.0;
        let b = 1.0 - t.prob(&probs[..nv]).clamp(0.0, 1.0);
        let sum = a + b;
        let out = self.table(cls);
        let make = |(prob, density): Pd, source| Activity {
            density,
            prob,
            source,
        };
        if sum <= 0.0 {
            let state = (self.default_prob, 0.0);
            return make(
                self.eval_pins(&fwd, cls.inst, out, Some(state)),
                ActivitySource::Default,
            );
        }
        let p = a / sum;
        let changes = 2.0 * a * b / sum;
        probs[0] = p;
        let clocked = reg
            .leaves
            .iter()
            .any(|&l| l != NONE && self.class[l as usize].is_clock);
        let d_in = self.density(t, clocked, &probs[..nv], &dens[..nv]);
        // Our own bound for every register: a change of the output that no input change
        // causes needs an input assignment that makes the register toggle by itself, at that
        // capture or the one before, so the density is at most `d_in` plus the probability of
        // such an assignment times the capture rate. It is `d_in` for a register that cannot
        // toggle by itself, and no bound for a toggle flop (`flips = 1`).
        let capture = d_clk / 2.0;
        let bound = d_in + t.flips(0, &probs[..nv]) * capture;
        let d_state = if rec.latch {
            (d_in * p_clk + changes * capture).min(bound)
        } else {
            (changes * capture).min(bound)
        };
        make(
            self.eval_pins(&fwd, cls.inst, out, Some((p, d_state))),
            source,
        )
    }

    /// The next-state function of the register output `net` as a [`RegFn`], looking through the
    /// cells on a data input (see [`LOOK_THROUGH`]) that reads the register itself. `None` when the
    /// function has more variables than the method evaluates.
    pub(crate) fn build_reg(&self, net: u32) -> Option<RegFn> {
        let c = &self.class[net as usize];
        let rec = self.seq_rec(c)?;
        // The outputs of the register cell: they carry the stored state.
        let own: Vec<(u32, &Table)> = self
            .pins
            .row(c.inst as usize)
            .iter()
            .map(|&(_, m)| m)
            .filter(|&m| {
                m != NONE
                    && self.class[m as usize].kind == Kind::Seq
                    && self.class[m as usize].inst == c.inst
            })
            .map(|m| (m, self.table(&self.class[m as usize])))
            // An output function that reads an input pin is not a function of the state alone:
            // its net is read as a leaf.
            .filter(|(_, t)| t.vars().iter().all(|v| matches!(v, FnVar::State(_))))
            .collect();
        // Looking through more levels finds more loops and may need more leaves than a table
        // holds: then fewer levels.
        LOOK_THROUGH
            .iter()
            .find_map(|&depth| self.compose(c.inst, rec, &own, depth))
    }

    /// Whether net `m` is an output of the register, or a combinational output that reads one
    /// within `depth` levels.
    fn reaches_own(&self, m: u32, depth: usize, own: &[(u32, &Table)]) -> bool {
        if m == NONE {
            return false;
        }
        if own.iter().any(|&(o, _)| o == m) {
            return true;
        }
        let c = &self.class[m as usize];
        if depth == 0 || c.kind != Kind::Comb {
            return false;
        }
        let mut hit = false;
        self.reads(m, |x, _| hit |= self.reaches_own(x, depth - 1, own));
        hit
    }

    /// The source of net `m` for the composed function: the state, a cell that reads the state
    /// within `depth` levels (composed), or a leaf.
    fn source<'a>(
        &'a self,
        m: u32,
        depth: usize,
        own: &[(u32, &'a Table)],
        leaves: &mut Vec<u32>,
    ) -> Option<Src<'a>> {
        if let Some(&(_, t)) = own.iter().find(|&&(o, _)| o == m) {
            return Some(Src::Own(t));
        }
        if depth > 0 && self.reaches_own(m, depth, own) {
            let g = &self.class[m as usize];
            let gt = self.table(g);
            let mut args = Vec::new();
            for gv in gt.vars() {
                let FnVar::Pin(gp) = *gv else {
                    return None;
                };
                args.push(self.source(self.net_of(g.inst, gp), depth - 1, own, leaves)?);
            }
            return Some(Src::Cell(gt, args));
        }
        Some(leaf(leaves, m))
    }

    fn compose(
        &self,
        inst: u32,
        rec: &SeqRec,
        own: &[(u32, &Table)],
        depth: usize,
    ) -> Option<RegFn> {
        let mut leaves: Vec<u32> = Vec::new();
        let mut args: Vec<Src<'_>> = Vec::new();
        for v in rec.next.vars() {
            args.push(match *v {
                FnVar::State(0) => Src::Q(false),
                FnVar::State(_) => Src::Q(true),
                FnVar::Pin(p) => self.source(self.net_of(inst, p), depth, own, &mut leaves)?,
            });
        }
        let k = leaves.len();
        if k + 1 > MAX_VARS {
            return None;
        }
        let rows = 1_usize << (k + 1);
        let mut words = vec![0_u64; rows.div_ceil(64)];
        for r in 0..rows {
            let q = r & 1 == 1;
            let row = row_of(rec.next.vars().len(), |i| args[i].value(q, r));
            if rec.next.bit(row) {
                words[r / 64] |= 1 << (r % 64);
            }
        }
        let mut vars = vec![FnVar::State(0)];
        vars.extend((0..k).map(|j| FnVar::Pin(u16::try_from(j).unwrap_or(u16::MAX))));
        Some(RegFn {
            table: Table::from_parts(vars, words),
            leaves,
        })
    }
}

/// The leaf of net `m`: the index of an earlier leaf of the same net, else a new one.
fn leaf<'a>(leaves: &mut Vec<u32>, m: u32) -> Src<'a> {
    if let Some(i) = leaves.iter().position(|&x| x == m).filter(|_| m != NONE) {
        return Src::Leaf(i);
    }
    leaves.push(m);
    Src::Leaf(leaves.len() - 1)
}

/// Where the value of a variable of the next-state function comes from, while composing.
enum Src<'a> {
    /// The stored state, or its complement.
    Q(bool),
    /// An output of the register cell: its function of the state.
    Own(&'a Table),
    /// Leaf `i`: bit `i + 1` of the row.
    Leaf(usize),
    /// A combinational cell on a data input, and where its inputs come from.
    Cell(&'a Table, Vec<Src<'a>>),
}

impl Src<'_> {
    fn value(&self, q: bool, r: usize) -> bool {
        match self {
            Src::Q(inv) => q != *inv,
            Src::Own(t) => {
                let row = row_of(t.vars().len(), |i| match t.vars()[i] {
                    FnVar::State(0) => q,
                    _ => !q,
                });
                t.bit(row)
            }
            Src::Leaf(i) => (r >> (i + 1)) & 1 == 1,
            Src::Cell(t, args) => t.bit(row_of(args.len(), |i| args[i].value(q, r))),
        }
    }
}

/// The row index of an assignment of `n` variables, variable `i` at bit `i`.
fn row_of(n: usize, value: impl Fn(usize) -> bool) -> usize {
    (0..n).fold(0, |row, i| row | (usize::from(value(i)) << i))
}
