//! Leakage, internal and switching power of every instance, and the totals by group.
//!
//! Units: power in nW, energy in fJ, capacitance in fF, voltage in V, density in toggles per ns.
//! An energy in fJ times a density in 1/ns is a power in uW, so every such product is scaled by
//! [`NW_PER_UW`].
//!
//! The rules, stated in the report of a run and on the design page:
//!
//! - **Cells without Liberty** (`has_liberty` false: fill and tap cells, made from the LEF
//!   alone) have no power data. They are left out of every group and of the voltage check, and
//!   one note counts them (`PWR0025`).
//! - **Conditions and functions.** Every `when` condition and pin function is rewritten before
//!   it is enumerated: an output pin in a condition is replaced by its function, and the state
//!   variables of a register or latch are replaced by the state `IQ` (the second variable,
//!   `IQN`, is its complement). The variables are then input pins and the state. The state
//!   takes the probability of the net of an output pin whose function is the state (or its
//!   complement, for the complemented pin), which the activities give (also for an output pin
//!   no net carries, see below); a state no output pin of the cell carries takes 0.5
//!   (`PWR0023`). An input pin the design does not
//!   connect takes 0.5 (`PWR0026`). Inputs are independent. A rewritten condition over more
//!   than 12 variables is not evaluated (`PWR0022`).
//! - **Supply pins.** A group names the supply pin it draws from (`related_pg_pin`). The groups
//!   of different supply pins add up (Liberty Reference Manual R-2020.09, p301 to p304; User
//!   Guide Volume 1, p308): every rule below is applied per supply pin and the results are
//!   summed. Groups with no supply pin are one rail of their own.
//! - **Leakage.** The states of a cell are the assignments of the variables its `leakage_power`
//!   conditions name. Each state has the probability of its variables and, per supply pin,
//!   takes the value of the first group of that pin, in file order, whose condition holds
//!   (the conditions of a pin must be exclusive, and the build warns if they are not); the
//!   values of the pins add. A state no group covers takes the cell value `cell_leakage_power`
//!   (or the library default, which the build has applied), or the groups without a condition
//!   when the cell has no cell value, or 0 with a note (`PWR0018`). A condition over more than
//!   12 variables is not evaluated: the cell takes its cell value (`PWR0022`).
//! - **Internal power of an output pin.** A group counts once per output transition, whatever
//!   the number of its related pins. The output density D is split over the pairs of a group and
//!   a related pin of the same supply pin in proportion to `a = d_r * c`: `d_r` is the density
//!   of the related pin and `c` the probability that the related pin is the one that moves the
//!   output while the `when` condition holds (the Boolean difference of the output function with
//!   respect to the related pin, anded with the condition). A related pin that the output
//!   function does not read (a clock pin of a register) has `c` = the probability of the
//!   condition, or 1 without one. The energy of a pair is the mean of the rise and fall tables
//!   at the output load and at the slew of the related pin (late, the edge of the related pin
//!   that causes the output edge: the same edge for a positive or non-unate function, the other
//!   for a negative unate one; for a pin the function does not read, the sense of its timing
//!   arc). A group with one edge table has the energy 0 for the missing edge, and the mean still
//!   counts both edges (the build warns of such a group, `LB0123`). The slew of a pin the timer
//!   has none at (a path with no launch) is the slew of the design-rule check; a pair with no
//!   slew at all (a constant net) is left out and the share is split over the other pairs of
//!   its supply pin (`PWR0021` counts the edges that had none). The energy of the pin is
//!   `D * sum(a / A * E)`. When no related pin moves (`A = 0`) the pairs share the transitions
//!   equally.
//! - **A group without `related_pin` on an output pin** is counted once per output transition,
//!   times the probability of its condition, at the input slew 0: power the output draws on
//!   every transition whatever moved it (`PWR0019`).
//! - **Input pins.** The energy of a group is the mean of its tables at the slew of the pin (and
//!   the load 0), times the density of the pin and the probability of its condition. An inout
//!   pin takes this for its groups without `related_pin` and the output rule for the others.
//! - **Output pins no net carries** (left out of the instance, or connected to nothing) have the
//!   activity of the rules of their function, like any output (the activities give them a slot
//!   of their own, see [`crate::activity`]). The internal power of such a pin is taken at the
//!   load 0 and its switching power is 0: no net, no load. A register with no connected output
//!   has its state from the slot.
//! - **Switching.** `0.5 * C * V^2 * D` for each output pin, with `C` the late load of the net
//!   from the timer (the pin and port capacitances and the wire capacitance, stored parasitics
//!   when the net has them) and `V` the `nom_voltage` of the library of the cell. A library
//!   without it is the error `PWR0017`. Supply pins are no output.
//! - **Groups**, in this order: macro (a block cell), I/O (a pad), clock network (every signal
//!   output pin of the cell is in the clock network, so also a cell with no output), registers
//!   (the cell has a sequential description, which a clock gate has), combinational. An output
//!   pin no net carries is in the clock network when an input pin its function reads is (for a
//!   clock gate, its clock pin); a register output reads no pin, so it is not.
//!
//! Parallelism: the work per instance is independent. The instances are cut by cost into tasks of
//! about `TASK_COST` units (`craft_kernel::cost_ranges`; the cost of a cell is its groups times the
//! rows of their conditions, computed once per library cell, and each item is capped at a share
//! of the 32 bits of the prefix sums that depends on the number of instances only), which the pool
//! balances by stealing. A task sums its instances by group in instance order; the parts are
//! combined in task order, so the sums and the notes do not depend on the thread count (the cut
//! depends on the costs only). Serial: the combination (a few additions per task) and the copy
//! of the lists of instances into the one list of the report (32 bytes per instance: a memory
//! copy, as large as the output itself and small beside the evaluation of the instances, which
//! it follows); the voltage check is parallel. The slews of the design-rule check are made in
//! parallel by level (`Timer::untimed_slews_ready`, which states its serial parts) and only the pins
//! no launch reaches cost evaluations.
//!
//! Memory: for the run, the pin table (12 bytes per cell pin of the design, as a CSR by
//! instance), the late slews of the design-rule check (16 bytes per vertex of the timer), the
//! slews of the clock network (24 bytes per pin of it) and the list of instances and their costs
//! (8 bytes per instance), the library cell of each instance (4 bytes). Temporary: the pairs of instance and pin while the table is built
//! (16 bytes per cell pin, dropped before the tasks run). Per library cell one record (its rows
//! at most 4096 entries per condition set). The result per instance (an `(InstId, InstPower)`,
//! 32 bytes) is held in its task until the combination, and per task a few vectors of at most
//! 4096 entries (the rows of one condition set). So threads times the largest unit of work for
//! the working set, and the output and the tables above, which grow with the design, for the
//! rest.

use std::collections::BTreeMap;

use craft_api::diag::Diagnostic;
use craft_core::id::{InstId, LibCellId};
use craft_db::library::{
    ArcKind, FnVar, Function, InternalPowerArc, Master, MasterClass, MasterPin, PinDirection,
    PinUse, Sense, TableVar,
};
use craft_db::{LibSet, PinRole, Snapshot};
use craft_kernel::{Job, try_map};
use sc_timing::types::VertexId;
use sc_timing::{El, Rf, Scenario, Timer};

use crate::activity::Activities;
use crate::codes::{
    CONDITION_TOO_LARGE, NO_LEAKAGE, NO_LIBERTY, NO_RELATED_PIN, NO_SLEW, NO_VOLTAGE,
    STATE_VARIABLE, UNCONNECTED_PIN,
};
use crate::counted::{
    CellCounts, CellParts, InstCounts, Item as CountItem, Part as CountPart, PartKind, SPLIT,
    cell_parts, default_peers,
};
use crate::prob::{MAX_VARS, Table};
use crate::report::{Counted, Group, InstPower, PowerReport};
use crate::rules::{NONE, id};

/// nW in one uW: an energy in fJ times a density in 1/ns is a power in uW.
pub const NW_PER_UW: f64 = 1000.0;

/// The probability of a pin the design does not connect, and of a state with no net.
const HALF: f64 = 0.5;

/// The largest cost of one item of the task cut: the cost of a cell with conditions of 12
/// variables (4097 rows) in several groups stays in proportion up to here.
const COST_CAP: u64 = 65_536;

/// A row of a condition set: bit `k` is variable `k`.
type Rows = Vec<u8>;

/// What the library gives for a cell that does not depend on the instance.
struct Rec {
    base: Base,
    lib: usize,
    volt: Option<f64>,
    has_liberty: bool,
    leak: Leak,
    pins: Vec<PinRec>,
    /// The output pins whose function is the state `IQ` (`false`) or its complement (`true`):
    /// the nets that give the probability of the state, in pin order.
    state: Vec<(u16, bool)>,
    cost: u64,
    /// What a replay counts for the cell, and where: the leakage part and the part of each pin.
    parts: CellParts,
    /// The key of the library cell and the layout of its parts ([`CellParts::key`]).
    key: u64,
    leak_part: Option<usize>,
    pin_part: Vec<Option<usize>>,
    /// The part of each pin of a buffer or inverter on a net that carries a pulse.
    pulse_part: Vec<Option<usize>>,
    /// The cell is sequential: the edge of a related clock pin is its rising edge.
    seq: bool,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Base {
    Macro,
    Pad,
    Seq,
    Plain,
}

/// The leakage states of a cell.
struct Leak {
    /// The value of the states no conditional group covers.
    rest: Option<f64>,
    /// The variables the conditions name, after the rewrite.
    vars: Vec<FnVar>,
    /// For each row of `vars`, the sum over the supply pins of the value of the first group of
    /// the pin that holds.
    value: Vec<f64>,
    /// For each row, the number of supply pins with no holding group.
    unc: Vec<u8>,
    /// The supply pins with conditional groups: a supply pin with no holding group takes this
    /// share of `rest`.
    rails: usize,
    /// A condition has more variables than the method evaluates.
    big: bool,
}

/// The conditions of the internal power groups of a pin, as rows over the variables they and
/// the function of the pin name.
struct PinRec {
    vars: Vec<FnVar>,
    big: bool,
    whens: Vec<Option<Rows>>,
    sens: Vec<Sens>,
    /// The supply pin of each group, as an index into the distinct supply pins of the pin.
    rail: Vec<usize>,
    rails: usize,
}

/// How an output pin depends on one related pin.
struct Sens {
    pin: u16,
    /// The function of the pin reads the related pin.
    in_f: bool,
    /// For each row, whether the output changes when the related pin changes. Empty when the
    /// conditions are too large to evaluate, or the function does not read the pin.
    rows: Rows,
    /// The output falls when the related pin rises: the negative unate sense of the function
    /// when it reads the pin, else that of the timing arcs from the pin.
    negative: bool,
}

/// A pin of the supply: it is bidirectional in the library and is no output.
fn supply(p: &MasterPin) -> bool {
    matches!(p.use_, PinUse::Power | PinUse::Ground)
}

/// Whether pin `k` of the cell is a signal output.
fn drives_pin(m: &Master, k: u16) -> bool {
    m.pins.get(usize::from(k)).is_some_and(drives)
}

/// Whether the pin of the cell may drive a net: the shared pin role, which leaves out the
/// supply pins. A pin with no net asks no net rule.
fn drives(p: &MasterPin) -> bool {
    PinRole::of_master_pin(p).may_drive()
}

/// The literal a variable stands for: the second state variable is the complement of the first.
fn lit(v: FnVar) -> (FnVar, bool) {
    match v {
        FnVar::State(1) => (FnVar::State(0), true),
        v => (v, false),
    }
}

/// The rewrite of the variables of conditions and functions: the function of an output pin
/// replaces the pin, and the state variables become the state `IQ`.
struct Rewrite {
    /// By pin, the function of an output pin as a table, if it has one the method evaluates.
    funcs: Vec<Option<Table>>,
}

/// How a variable of a table is read from a row of the rewritten variables.
enum Src {
    /// A position of the rewritten variables, complemented or not.
    Bit(usize, bool),
    /// The function of an output pin over positions of the rewritten variables.
    Func(Table, Vec<(usize, bool)>),
}

impl Src {
    fn read(&self, row: usize) -> bool {
        match self {
            Src::Bit(pos, neg) => (row >> pos & 1 == 1) != *neg,
            Src::Func(func, at) => {
                let mut index = 0;
                for (k, &(pos, neg)) in at.iter().enumerate() {
                    index |= usize::from((row >> pos & 1 == 1) != neg) << k;
                }
                func.bit(index)
            }
        }
    }
}

impl Rewrite {
    fn of(m: &Master) -> Rewrite {
        Rewrite {
            funcs: m
                .pins
                .iter()
                .map(|p| {
                    if drives(p) {
                        p.function.as_ref().and_then(Table::of)
                    } else {
                        None
                    }
                })
                .collect(),
        }
    }

    fn func(&self, v: FnVar) -> Option<&Table> {
        match v {
            FnVar::Pin(i) => self.funcs.get(usize::from(i)).and_then(Option::as_ref),
            FnVar::State(_) => None,
        }
    }

    /// Adds the variables that `v` stands for to `out`.
    fn expand(&self, v: FnVar, out: &mut Vec<FnVar>) {
        let mut put = |u: FnVar| {
            let u = lit(u).0;
            if !out.contains(&u) {
                out.push(u);
            }
        };
        match self.func(v) {
            Some(t) => t.vars().iter().for_each(|&u| put(u)),
            None => put(v),
        }
    }

    /// The rewritten variables of the tables `ts`, in the order of first use.
    fn vars_of<'a>(&self, ts: impl IntoIterator<Item = &'a Table>) -> Vec<FnVar> {
        let mut out = Vec::new();
        for t in ts {
            for &v in t.vars() {
                self.expand(v, &mut out);
            }
        }
        out
    }

    /// The value of `table` at each row of the variables `vars`, which hold every variable
    /// `table` stands for after the rewrite.
    fn rows(&self, table: &Table, vars: &[FnVar]) -> Rows {
        // By construction every variable is in `vars`; position 0 is never taken.
        let at = |v: FnVar| {
            let (u, neg) = lit(v);
            (vars.iter().position(|x| *x == u).unwrap_or(0), neg)
        };
        let srcs: Vec<Src> = table
            .vars()
            .iter()
            .map(|&v| {
                if let Some(func) = self.func(v) {
                    Src::Func(func.clone(), func.vars().iter().map(|&u| at(u)).collect())
                } else {
                    let (pos, neg) = at(v);
                    Src::Bit(pos, neg)
                }
            })
            .collect();
        (0..1_usize << vars.len())
            .map(|row| {
                let index = srcs
                    .iter()
                    .enumerate()
                    .fold(0, |i, (k, s)| i | usize::from(s.read(row)) << k);
                u8::from(table.bit(index))
            })
            .collect()
    }
}

/// Whether the output of `f` falls when variable `v` rises and never rises: `None` when `f` does
/// not read `v`.
fn negative_in(f: &Table, v: FnVar) -> Option<bool> {
    let p = f.vars().iter().position(|u| *u == v)?;
    let (mut up, mut down) = (false, false);
    for row in 0..1_usize << f.vars().len() {
        if row >> p & 1 == 0 {
            let (lo, hi) = (f.bit(row), f.bit(row | 1 << p));
            up |= !lo && hi;
            down |= lo && !hi;
        }
    }
    Some(down && !up)
}

/// The timing arcs from pin `from` to pin `to` that move the output are all negative unate (and
/// there is one): the sense of a related pin the function does not read, such as a preset.
fn arcs_negative(m: &Master, from: u16, to: u16) -> bool {
    let mut any = false;
    for a in &m.arcs {
        if a.from != from || a.to != to {
            continue;
        }
        if matches!(
            a.kind,
            ArcKind::SetupRising
                | ArcKind::SetupFalling
                | ArcKind::HoldRising
                | ArcKind::HoldFalling
                | ArcKind::RecoveryRising
                | ArcKind::RecoveryFalling
                | ArcKind::RemovalRising
                | ArcKind::RemovalFalling
                | ArcKind::NonSeqSetupRising
                | ArcKind::NonSeqHoldRising
                | ArcKind::MinPulseWidth
        ) {
            continue;
        }
        if a.sense != Sense::Negative {
            return false;
        }
        any = true;
    }
    any
}

fn leak_of(m: &Master, rw: &Rewrite) -> Leak {
    // The first group without a condition of each supply pin, and the groups with one.
    let mut uncond: Vec<(Option<u16>, f64)> = Vec::new();
    let mut conds: Vec<(Table, f64, Option<u16>)> = Vec::new();
    let mut big = false;
    for s in &m.leakage_states {
        match Table::of(&s.when) {
            None => big = true,
            Some(t) if t.vars().is_empty() => {
                if t.bit(0) && !uncond.iter().any(|u| u.0 == s.pg_pin) {
                    uncond.push((s.pg_pin, s.value_nw));
                }
            }
            Some(t) => conds.push((t, s.value_nw, s.pg_pin)),
        }
    }
    let rest = m
        .leakage_nw
        .or_else(|| (!uncond.is_empty()).then(|| uncond.iter().map(|u| u.1).sum()));
    let vars = rw.vars_of(conds.iter().map(|c| &c.0));
    big |= vars.len() > MAX_VARS;
    if big || conds.is_empty() {
        return Leak {
            rest,
            vars: Vec::new(),
            value: Vec::new(),
            unc: Vec::new(),
            rails: 0,
            big,
        };
    }
    let tabs: Vec<Rows> = conds.iter().map(|c| rw.rows(&c.0, &vars)).collect();
    let mut rails: Vec<Option<u16>> = Vec::new();
    for c in &conds {
        if !rails.contains(&c.2) {
            rails.push(c.2);
        }
    }
    let n = 1_usize << vars.len();
    let mut value = vec![0.0; n];
    let mut unc = vec![0_u8; n];
    for rail in &rails {
        for r in 0..n {
            let first = conds
                .iter()
                .zip(&tabs)
                .find(|(c, t)| c.2 == *rail && t[r] == 1);
            if let Some((c, _)) = first {
                value[r] += c.1;
            } else {
                unc[r] += 1;
            }
        }
    }
    Leak {
        rest,
        vars,
        value,
        unc,
        rails: rails.len(),
        big,
    }
}

/// A group without a condition applies when none of its peers holds (the rule of the counts,
/// `crate::counted::default_peers`): its rows are those where no peer's condition holds. A group
/// with no peer keeps no rows (it applies in every state).
fn default_group_rows(arcs: &[InternalPowerArc], vars: usize, whens: &mut [Option<Rows>]) {
    let peers = default_peers(arcs);
    for (g, ps) in peers.iter().enumerate() {
        if ps.is_empty() || whens[g].is_some() {
            continue;
        }
        let rows: Rows = (0..1_usize << vars)
            .map(|row| {
                u8::from(
                    ps.iter()
                        .all(|&h| whens[h].as_ref().is_none_or(|w| w[row] == 0)),
                )
            })
            .collect();
        whens[g] = Some(rows);
    }
}

fn pin_rec(m: &Master, pin: usize, rw: &Rewrite) -> PinRec {
    let arcs: &[InternalPowerArc] = &m.pins[pin].internal;
    let mut rec = PinRec {
        vars: Vec::new(),
        big: false,
        whens: Vec::new(),
        sens: Vec::new(),
        rail: Vec::new(),
        rails: 0,
    };
    if arcs.is_empty() {
        return rec;
    }
    let mut rails: Vec<Option<u16>> = Vec::new();
    for a in arcs {
        let k = rails
            .iter()
            .position(|r| *r == a.pg_pin)
            .unwrap_or_else(|| {
                rails.push(a.pg_pin);
                rails.len() - 1
            });
        rec.rail.push(k);
    }
    rec.rails = rails.len();
    let func = m.pins[pin].function.as_ref();
    let f = func.and_then(Table::of);
    rec.big = func.is_some() && f.is_none();
    let tabs: Vec<Option<Table>> = arcs
        .iter()
        .map(|a| {
            a.when.as_ref().and_then(|w| {
                let t = Table::of(w);
                rec.big |= t.is_none();
                t
            })
        })
        .collect();
    let vars = rw.vars_of(f.iter().chain(tabs.iter().flatten()));
    rec.big |= vars.len() > MAX_VARS;
    let out = u16::try_from(pin).unwrap_or(u16::MAX);
    let frows = (!rec.big)
        .then(|| f.as_ref().map(|t| rw.rows(t, &vars)))
        .flatten();
    if !rec.big {
        rec.whens = tabs
            .iter()
            .map(|t| t.as_ref().map(|t| rw.rows(t, &vars)))
            .collect();
    }
    if !rec.big {
        default_group_rows(arcs, vars.len(), &mut rec.whens);
    }
    for a in arcs {
        for &r in &a.related {
            if rec.sens.iter().any(|s| s.pin == r) {
                continue;
            }
            // The sense does not depend on the conditions, so it is kept when they are too large.
            let read = f.as_ref().and_then(|t| negative_in(t, FnVar::Pin(r)));
            let sens = match read {
                Some(negative) => {
                    let p = vars.iter().position(|v| *v == FnVar::Pin(r));
                    let rows = match (&frows, p) {
                        (Some(fr), Some(p)) => (0..fr.len())
                            .map(|row| u8::from(fr[row] != fr[row ^ (1 << p)]))
                            .collect(),
                        _ => Vec::new(),
                    };
                    Sens {
                        pin: r,
                        in_f: !rows.is_empty(),
                        rows,
                        negative,
                    }
                }
                None => Sens {
                    pin: r,
                    in_f: false,
                    rows: Vec::new(),
                    negative: arcs_negative(m, r, out),
                },
            };
            rec.sens.push(sens);
        }
    }
    if !rec.big {
        rec.vars = vars;
    }
    rec
}

/// The output pins that carry the state `IQ`: a pin whose function is exactly the state or its
/// complement. A pin that is the second state variable is the complement of `IQ`.
fn state_pins(m: &Master) -> Vec<(u16, bool)> {
    let mut out = Vec::new();
    for (i, p) in m.pins.iter().enumerate() {
        if !drives(p) {
            continue;
        }
        let Some(t) = p.function.as_ref().and_then(Table::of) else {
            continue;
        };
        let [v] = t.vars() else {
            continue;
        };
        let (FnVar::State(_), neg) = lit(*v) else {
            continue;
        };
        // Row 1 is the state at 1: the pin follows the variable when it is 1 there only.
        let follows = t.bit(1) && !t.bit(0);
        let inverts = t.bit(0) && !t.bit(1);
        let Ok(i) = u16::try_from(i) else {
            continue;
        };
        if follows || inverts {
            out.push((i, neg != inverts));
        }
    }
    out
}

fn rec_of(libs: &LibSet, cell: LibCellId) -> Rec {
    let m = libs.master(cell);
    let (lib, _) = libs.lib_of(cell);
    let base = if m.class == MasterClass::Block {
        Base::Macro
    } else if m.class == MasterClass::Pad {
        Base::Pad
    } else if m.seq.is_some() {
        Base::Seq
    } else {
        Base::Plain
    };
    let rw = Rewrite::of(m);
    let leak = leak_of(m, &rw);
    let pins: Vec<PinRec> = (0..m.pins.len()).map(|i| pin_rec(m, i, &rw)).collect();
    let mut cost = 1 + leak.value.len() as u64;
    for (p, r) in m.pins.iter().zip(&pins) {
        cost += p.internal.len() as u64 * (1 + (1_u64 << r.vars.len().min(MAX_VARS)));
    }
    let parts = cell_parts(m);
    let leak_part = parts.parts.iter().position(|p| p.kind == PartKind::Leakage);
    let mut pin_part = vec![None; m.pins.len()];
    let mut pulse_part = vec![None; m.pins.len()];
    for (k, p) in parts.parts.iter().enumerate() {
        match p.kind {
            PartKind::Pin(i) => pin_part[usize::from(i)] = Some(k),
            PartKind::Pulse(i) => pulse_part[usize::from(i)] = Some(k),
            PartKind::Leakage => {}
        }
    }
    let key = parts.key(&m.name);
    Rec {
        base,
        lib,
        volt: libs.libs[lib].library.nom_voltage_v,
        has_liberty: m.has_liberty,
        leak,
        pins,
        state: state_pins(m),
        cost,
        parts,
        key,
        leak_part,
        pin_part,
        pulse_part,
        seq: m.seq.is_some(),
    }
}

/// The cap of one item of the cost prefix for `n` items: the sum of `n` capped items fits 32
/// bits, and the cap does not depend on the thread count. 0 above `u32::MAX` items, where an
/// item costs its one unit.
fn cost_cap(n: usize) -> u64 {
    let n = u64::try_from(n).unwrap_or(u64::MAX).max(1);
    (u64::from(u32::MAX) / n).min(COST_CAP)
}

/// The probabilities of rows over `p`: row `r` has bit `k` set for variable `k` at 1.
fn row_weights(p: &[f64], out: &mut Vec<f64>) {
    out.clear();
    out.push(1.0);
    for &pk in p {
        let n = out.len();
        out.resize(2 * n, 0.0);
        for r in 0..n {
            let v = out[r];
            out[r + n] = v * pk;
            out[r] = v * (1.0 - pk);
        }
    }
}

/// The sum of the weights of the rows where `rows` is 1.
fn share(w: &[f64], rows: &Rows) -> f64 {
    w.iter()
        .zip(rows)
        .filter(|(_, r)| **r == 1)
        .map(|(w, _)| w)
        .sum()
}

/// The counts the notes report, for one instance. Each saturates.
#[derive(Clone, Copy, Default)]
struct Counts {
    no_leakage: u16,
    cond_too_large: u16,
    no_related: u16,
    no_slew: u16,
    state_var: u16,
    unconnected: u16,
    stale_parts: u16,
}

const NOTES: usize = 7;

impl Counts {
    fn all(&self) -> [u16; NOTES] {
        [
            self.no_leakage,
            self.cond_too_large,
            self.no_related,
            self.no_slew,
            self.state_var,
            self.unconnected,
            self.stale_parts,
        ]
    }
}

fn bump(c: &mut u16) {
    *c = c.saturating_add(1);
}

/// What an instance pin carries.
#[derive(Clone, Copy)]
struct PinAct {
    vertex: u32,
    /// The pin is on a net of the activities.
    conn: bool,
    /// The pin is an output no net carries, and its activity is the one of its slot.
    slot: bool,
    prob: f64,
    density: f64,
}

/// The pins of one instance and the probability of its state.
struct InstPins {
    pa: Vec<PinAct>,
    state: Option<f64>,
}

impl InstPins {
    fn prob_of(&self, v: FnVar, counts: &mut Counts) -> f64 {
        match v {
            FnVar::Pin(i) => match self.pa.get(usize::from(i)) {
                Some(p) if p.conn => p.prob,
                _ => {
                    bump(&mut counts.unconnected);
                    HALF
                }
            },
            FnVar::State(0) => self.state.unwrap_or_else(|| {
                bump(&mut counts.state_var);
                HALF
            }),
            FnVar::State(_) => {
                bump(&mut counts.state_var);
                HALF
            }
        }
    }

    fn weights(&self, vars: &[FnVar], counts: &mut Counts) -> Vec<f64> {
        let p: Vec<f64> = vars.iter().map(|&v| self.prob_of(v, counts)).collect();
        let mut w = Vec::new();
        row_weights(&p, &mut w);
        w
    }
}

/// Which groups of a pin a rule takes: an inout pin takes the groups tied to an input as output
/// power and the others as input power.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Take {
    All,
    Related,
    Unrelated,
}

impl Take {
    fn has(self, arc: &InternalPowerArc) -> bool {
        match self {
            Take::All => true,
            Take::Related => !arc.related.is_empty(),
            Take::Unrelated => arc.related.is_empty(),
        }
    }
}

struct Item {
    power: InstPower,
    group: Group,
    counts: Counts,
    /// The part of `power` that came from counts.
    counted: Counted,
}

/// What one task of the parallel pass returns: its instances and their sums.
struct Part {
    out: Vec<(InstId, InstPower)>,
    groups: [InstPower; 5],
    counted: [Counted; 5],
    totals: [u64; NOTES],
    first: [Option<usize>; NOTES],
}

struct Shared<'a> {
    timer: &'a Timer,
    sc: Scenario,
    libs: &'a LibSet,
    recs: &'a [Rec],
    pins: &'a craft_db::Csr<(u16, u32, u32)>,
    acts: &'a Activities,
    /// The counts of a replay for the cells.
    cells: &'a CellCounts,
    /// The late slew by edge of the pins of the clock network, by vertex.
    clock_slews: &'a [(u32, [f64; 2])],
    /// The late slews of the design-rule check by edge, by vertex: those of the timer and the
    /// slews of the pins no launch reaches.
    untimed: &'a [[f64; 2]],
}

/// Whether one of the edges of the related pin that cause the output edges has a slew.
fn has_edge(slews: [f64; 2], negative: bool) -> bool {
    Rf::ALL.iter().any(|&to| {
        let from = if negative { to.flip() } else { to };
        !slews[from.idx()].is_nan()
    })
}

/// The energy of one group at the given slews of the related pin by edge of that pin, in fJ:
/// the mean over the output edges whose slew is known. A missing table is the energy 0 of its
/// edge, which the mean counts.
fn energy(
    arc: &InternalPowerArc,
    slews: [f64; 2],
    negative: bool,
    load: f64,
    counts: &mut Counts,
) -> f64 {
    let (mut sum, mut n) = (0.0, 0_u32);
    for to in Rf::ALL {
        let from = if negative { to.flip() } else { to };
        let s = slews[from.idx()];
        if s.is_nan() {
            bump(&mut counts.no_slew);
            continue;
        }
        n += 1;
        let table = match to {
            Rf::Rise => &arc.rise,
            Rf::Fall => &arc.fall,
        };
        if let Some(t) = table {
            sum += t.at(|v| match v {
                craft_db::library::TableVar::InputSlewPs => s,
                craft_db::library::TableVar::LoadFf => load,
                _ => f64::NAN,
            });
        }
    }
    if n == 0 { 0.0 } else { sum / f64::from(n) }
}

/// A group and a related pin of an output pin.
struct Pair {
    group: usize,
    /// The unnormalised share of the output transitions.
    a: f64,
    negative: bool,
    slews: [f64; 2],
}

impl Shared<'_> {
    /// The late slews of a pin by edge: the clock network's or the timer's, and where the pin
    /// has none the slew of the design-rule check, which NaN says no source reaches.
    fn late_slews(&self, vertex: u32) -> Result<[f64; 2], Diagnostic> {
        if vertex == NONE {
            return Ok([f64::NAN; 2]);
        }
        let mut s = match self.clock_slews.binary_search_by_key(&vertex, |c| c.0) {
            Ok(k) => self.clock_slews[k].1,
            Err(_) => self.timer.slew_ready(VertexId(vertex), self.sc)?[El::Late.idx()],
        };
        for (e, x) in s.iter_mut().enumerate() {
            if x.is_nan() {
                *x = self.untimed.get(vertex as usize).map_or(f64::NAN, |u| u[e]);
            }
        }
        Ok(s)
    }

    fn leakage(rec: &Rec, ip: &InstPins, counts: &mut Counts) -> f64 {
        let l = &rec.leak;
        if l.big {
            bump(&mut counts.cond_too_large);
        }
        if l.value.is_empty() {
            return l.rest.unwrap_or_else(|| {
                bump(&mut counts.no_leakage);
                0.0
            });
        }
        let w = ip.weights(&l.vars, counts);
        let mut total = 0.0;
        let mut uncovered = false;
        // A supply pin with no holding group takes its share of the value of the uncovered
        // states.
        let share = l.rest.unwrap_or(0.0) / f64::from(u32::try_from(l.rails.max(1)).unwrap_or(1));
        for ((&x, &v), &u) in w.iter().zip(&l.value).zip(&l.unc) {
            uncovered |= u > 0;
            total += x * (v + f64::from(u) * share);
        }
        if uncovered && l.rest.is_none() {
            bump(&mut counts.no_leakage);
        }
        total
    }

    /// The internal power of an output pin, in fJ per ns.
    #[allow(
        clippy::too_many_arguments,
        reason = "the pin, its groups, the instance and the output state of one evaluation"
    )]
    fn internal_out(
        &self,
        pr: &PinRec,
        arcs: &[InternalPowerArc],
        ip: &InstPins,
        density: f64,
        load: f64,
        take: Take,
        counts: &mut Counts,
    ) -> Result<f64, Diagnostic> {
        let mut w = Vec::new();
        if pr.big {
            bump(&mut counts.cond_too_large);
        } else {
            w = ip.weights(&pr.vars, counts);
        }
        let pw = |g: usize| -> f64 {
            match pr.whens.get(g) {
                Some(Some(rows)) => share(&w, rows),
                _ => 1.0,
            }
        };
        // The pairs of a group and a related pin, and the groups without one.
        let mut pairs: Vec<Pair> = Vec::new();
        let mut alone = 0.0;
        for (g, arc) in arcs.iter().enumerate() {
            if !take.has(arc) {
                continue;
            }
            if arc.related.is_empty() {
                bump(&mut counts.no_related);
                alone += pw(g) * energy(arc, [0.0; 2], false, load, counts);
                continue;
            }
            for &r in &arc.related {
                let me = ip.pa.get(usize::from(r));
                let d = me.map_or(0.0, |p| p.density);
                let s = pr.sens.iter().find(|s| s.pin == r);
                let c = match (pr.big, s) {
                    (true, _) => 1.0,
                    (false, Some(s)) if s.in_f => {
                        let when = pr.whens.get(g).and_then(Option::as_ref);
                        w.iter()
                            .enumerate()
                            .filter(|&(row, _)| {
                                s.rows[row] == 1 && when.is_none_or(|r| r[row] == 1)
                            })
                            .map(|(_, x)| x)
                            .sum::<f64>()
                    }
                    _ => pw(g),
                };
                pairs.push(Pair {
                    group: g,
                    a: d * c,
                    negative: s.is_some_and(|s| s.negative),
                    slews: self.late_slews(me.map_or(NONE, |p| p.vertex))?,
                });
            }
        }
        // The share of each supply pin is split over its pairs. A pair with no slew at either
        // edge is left out and the share goes to the others of its supply pin.
        let rails = pr.rails.max(1);
        let (mut all_a, mut all_n) = (vec![0.0; rails], vec![0_u32; rails]);
        let (mut live_a, mut live_n) = (vec![0.0; rails], vec![0_u32; rails]);
        for p in &pairs {
            let k = pr.rail[p.group];
            all_a[k] += p.a;
            all_n[k] += 1;
            if has_edge(p.slews, p.negative) {
                live_a[k] += p.a;
                live_n[k] += 1;
            }
        }
        let share_of = |a: f64, total: f64, n: u32| {
            if total > 0.0 {
                a / total
            } else {
                1.0 / f64::from(n)
            }
        };
        let mut e = alone;
        for p in &pairs {
            let k = pr.rail[p.group];
            if !has_edge(p.slews, p.negative) {
                if share_of(p.a, all_a[k], all_n[k]) > 0.0 {
                    counts.no_slew = counts.no_slew.saturating_add(2);
                }
                continue;
            }
            let weight = share_of(p.a, live_a[k], live_n[k]);
            if weight == 0.0 {
                continue;
            }
            e += weight * energy(&arcs[p.group], p.slews, p.negative, load, counts);
        }
        Ok(density * e)
    }

    /// The internal power of an input pin, in fJ per ns.
    fn internal_in(
        &self,
        pr: &PinRec,
        arcs: &[InternalPowerArc],
        ip: &InstPins,
        me: &PinAct,
        take: Take,
        counts: &mut Counts,
    ) -> Result<f64, Diagnostic> {
        let mut w = Vec::new();
        if pr.big {
            bump(&mut counts.cond_too_large);
        } else {
            w = ip.weights(&pr.vars, counts);
        }
        let slews = self.late_slews(me.vertex)?;
        let mut e = 0.0;
        for (g, arc) in arcs.iter().enumerate() {
            if !take.has(arc) {
                continue;
            }
            let p = match pr.whens.get(g) {
                Some(Some(rows)) => share(&w, rows),
                _ => 1.0,
            };
            if p > 0.0 {
                e += p * energy(arc, slews, false, 0.0, counts);
            }
        }
        Ok(me.density * e)
    }

    /// Whether output pin `i` of the instance is in the clock network. A pin on a net is when
    /// its vertex is. A pin no net carries has no vertex of use, so it is judged by what drives
    /// it, as the trace of the timer does: it is in the clock network when it is a buffer or an
    /// inverter of an input pin that is, or a clock gate whose clock pin is. A gate with several
    /// inputs leads to no clock pin (the trace cuts it), and a register output reads no pin, so
    /// neither is.
    fn out_in_clock(&self, m: &Master, ip: &InstPins, i: usize) -> bool {
        let clock = self.timer.clock_net();
        let me = ip.pa[i];
        if me.conn {
            return clock.members.contains(VertexId(me.vertex));
        }
        let mut inputs: Vec<u16> = Vec::new();
        if let Some(f) = &m.pins[i].function {
            let vars = match f {
                Function::TruthTable { vars, .. } => vars,
                Function::Aig(a) => &a.vars,
            };
            inputs.extend(vars.iter().filter_map(|v| match *v {
                FnVar::Pin(k) => Some(k),
                FnVar::State(_) => None,
            }));
        }
        inputs.sort_unstable();
        inputs.dedup();
        if inputs.len() != 1 {
            inputs.clear();
        }
        if let Some(g) = m.seq.as_ref().and_then(|s| s.clock_gate.as_ref())
            && usize::from(g.out) == i
        {
            inputs.push(g.clock);
        }
        inputs.iter().any(|&k| {
            ip.pa.get(usize::from(k)).is_some_and(|p| {
                p.vertex != NONE && !drives_pin(m, k) && clock.members.contains(VertexId(p.vertex))
            })
        })
    }

    /// The group of an instance: the rule of the module comment. `outs` says for each signal
    /// output pin of the cell whether it is in the clock network.
    fn group_of(base: Base, outs: &[bool]) -> Group {
        match base {
            Base::Macro => Group::Macros,
            Base::Pad => Group::Io,
            base => {
                if outs.iter().all(|&c| c) {
                    Group::ClockNetwork
                } else if base == Base::Seq {
                    Group::Registers
                } else {
                    Group::Combinational
                }
            }
        }
    }

    /// An output pin no net carries has the activity of its slot.
    fn fill_slots(&self, inst: u32, m: &Master, pa: &mut [PinAct]) {
        let inst_id = InstId::new(inst);
        for (i, mp) in m.pins.iter().enumerate() {
            if pa[i].conn || !drives(mp) {
                continue;
            }
            if let Some(a) = self.acts.pin(inst_id, u16::try_from(i).unwrap_or(u16::MAX)) {
                pa[i].slot = true;
                pa[i].prob = a.prob;
                pa[i].density = a.density;
            }
        }
    }

    #[allow(
        clippy::too_many_lines,
        reason = "the pins of one instance with and without counts, in the order they are read"
    )]
    fn inst(&self, inst: u32) -> Result<Item, Diagnostic> {
        let row = self.pins.row(inst as usize);
        let cell = self
            .timer
            .vertex_info(VertexId(row[0].1))
            .cell
            .unwrap_or(LibCellId::new(0));
        let rec = &self.recs[cell.index()];
        let m = self.libs.master(cell);
        let mut pa = vec![
            PinAct {
                vertex: NONE,
                conn: false,
                slot: false,
                prob: HALF,
                density: 0.0,
            };
            m.pins.len()
        ];
        let flat = self.acts.flat();
        for &(pin, v, net) in row {
            let Some(slot) = pa.get_mut(usize::from(pin)) else {
                continue;
            };
            slot.vertex = v;
            if net != NONE {
                let a = &flat[net as usize];
                slot.conn = true;
                slot.prob = a.prob;
                slot.density = a.density;
            }
        }
        self.fill_slots(inst, m, &mut pa);
        // The probability of the state: the first output pin that carries it (on a net, or
        // given by its slot).
        let state = rec.state.iter().find_map(|&(p, neg)| {
            let a = pa.get(usize::from(p))?;
            (a.conn || a.slot).then_some(if neg { 1.0 - a.prob } else { a.prob })
        });
        let ip = InstPins { pa, state };
        let mut counts = Counts::default();
        let mut counted = Counted::default();
        // The counts of a replay for this instance: the counted parts by part of the cell. Counts
        // made for another library cell, or with another layout of the parts, are stale.
        let words = self.cells.get(inst).unwrap_or(&[]);
        let by_part: Vec<(usize, &[u64])> = match InstCounts::of(words) {
            None if words.is_empty() => Vec::new(),
            Some(ic) if ic.key == rec.key => {
                rec.parts.split(ic.mask, ic.counts).unwrap_or_else(|| {
                    bump(&mut counts.stale_parts);
                    Vec::new()
                })
            }
            _ => {
                bump(&mut counts.stale_parts);
                Vec::new()
            }
        };
        let counts_of = |part: Option<usize>| -> Option<(usize, &[u64])> {
            let k = part?;
            by_part.iter().find(|(p, _)| *p == k).map(|&(p, v)| (p, v))
        };
        let leak = match counts_of(rec.leak_part) {
            Some((k, v)) => {
                let x = self.counted_leakage(rec, m, &rec.parts.parts[k], v, &mut counts);
                counted.leakage_nw = x;
                x
            }
            None => Self::leakage(rec, &ip, &mut counts),
        };
        let mut power = InstPower {
            leakage_nw: leak,
            ..InstPower::default()
        };
        let volt = rec.volt.unwrap_or(0.0);
        let mut internal = 0.0;
        let mut counted_internal = 0.0;
        let mut switching = 0.0;
        for (i, (mp, pr)) in m.pins.iter().zip(&rec.pins).enumerate() {
            let me = ip.pa[i];
            if (me.vertex == NONE && !me.slot) || supply(mp) {
                continue;
            }
            let from_counts = counts_of(rec.pin_part[i]).or_else(|| counts_of(rec.pulse_part[i]));
            let inout = mp.direction == PinDirection::Inout;
            if matches!(mp.direction, PinDirection::Output | PinDirection::Inout) {
                // A pin no net carries drives no load; its own capacitance is in the tables.
                let load = if me.conn {
                    self.timer
                        .driven_load(self.sc, VertexId(me.vertex))?
                        .unwrap_or(0.0)
                } else {
                    0.0
                };
                if me.density > 0.0 {
                    switching += 0.5 * load * volt * volt * me.density;
                }
                match from_counts {
                    Some((k, v)) => {
                        counted_internal += self.counted_internal(
                            (pr, &mp.internal, &ip, rec.seq),
                            (&rec.parts.parts[k], v),
                            (true, &me, load),
                            &mut counts,
                        )?;
                    }
                    None if me.density > 0.0 && !mp.internal.is_empty() => {
                        let take = if inout { Take::Related } else { Take::All };
                        internal += self.internal_out(
                            pr,
                            &mp.internal,
                            &ip,
                            me.density,
                            load,
                            take,
                            &mut counts,
                        )?;
                    }
                    None => {}
                }
            }
            if matches!(mp.direction, PinDirection::Input | PinDirection::Inout) {
                match from_counts {
                    Some((k, v)) if !inout => {
                        counted_internal += self.counted_internal(
                            (pr, &mp.internal, &ip, rec.seq),
                            (&rec.parts.parts[k], v),
                            (false, &me, 0.0),
                            &mut counts,
                        )?;
                    }
                    _ if me.density > 0.0 && !mp.internal.is_empty() => {
                        let take = if inout { Take::Unrelated } else { Take::All };
                        internal +=
                            self.internal_in(pr, &mp.internal, &ip, &me, take, &mut counts)?;
                    }
                    _ => {}
                }
            }
        }
        power.internal_nw = (internal + counted_internal) * NW_PER_UW;
        counted.internal_nw = counted_internal * NW_PER_UW;
        power.switching_nw = switching * NW_PER_UW;
        let outs: Vec<bool> = (0..m.pins.len())
            .filter(|&i| drives(&m.pins[i]))
            .map(|i| self.out_in_clock(m, &ip, i))
            .collect();
        let group = Self::group_of(rec.base, &outs);
        Ok(Item {
            power,
            group,
            counts,
            counted,
        })
    }

    /// The leakage of an instance from the cycles of each state, in nW: each state takes the
    /// value of its group, or the cell value for the cycles no conditional group holds.
    #[allow(
        clippy::cast_precision_loss,
        reason = "counts of cycles are far below 2^52"
    )]
    fn counted_leakage(
        &self,
        rec: &Rec,
        m: &Master,
        part: &CountPart,
        v: &[u64],
        counts: &mut Counts,
    ) -> f64 {
        let mut total = 0.0;
        for (item, &n) in part.items.iter().zip(v) {
            match *item {
                CountItem::Leak(g) => {
                    let value = m
                        .leakage_states
                        .get(usize::from(g))
                        .map_or(0.0, |s| s.value_nw);
                    total += n as f64 * value;
                }
                CountItem::Uncovered(_) if n > 0 => match rec.leak.rest {
                    Some(r) => {
                        total += n as f64 * r
                            / f64::from(u32::try_from(rec.leak.rails.max(1)).unwrap_or(1));
                    }
                    None => bump(&mut counts.no_leakage),
                },
                _ => {}
            }
        }
        total / self.cells.cycles().max(1) as f64
    }

    /// The internal power of a pin from the events of each group, in fJ per ns: each event takes
    /// the energy of its edge at the slew of the related pin that caused it (the same edge, or the
    /// other for a negative unate pair) and the load of the output; a group without a related
    /// pin on an output is at the slew 0, as the model reads it. `ctx` is the pin, its groups and
    /// the instance, `from` the part and its counts, `at` whether the pin is an output, the pin
    /// and the load.
    #[allow(
        clippy::cast_precision_loss,
        reason = "counts of events are far below 2^52"
    )]
    fn counted_internal(
        &self,
        ctx: (&PinRec, &[InternalPowerArc], &InstPins, bool),
        from: (&CountPart, &[u64]),
        at: (bool, &PinAct, f64),
        counts: &mut Counts,
    ) -> Result<f64, Diagnostic> {
        let (pr, arcs, ip, seq) = ctx;
        let (part, v) = from;
        let (output, me, load) = at;
        let mut slews: Vec<(Option<u16>, [f64; 2])> = Vec::new();
        let mut fj = 0.0;
        for (item, &n) in part.items.iter().zip(v) {
            let CountItem::Event {
                group,
                related,
                rise,
            } = *item
            else {
                continue;
            };
            let Some(arc) = arcs.get(usize::from(group)).filter(|_| n > 0) else {
                continue;
            };
            let s = if let Some(&(_, s)) = slews.iter().find(|(r, _)| *r == related) {
                s
            } else {
                let s = match (related, output) {
                    (Some(r), _) => {
                        let vertex = ip.pa.get(usize::from(r)).map_or(NONE, |p| p.vertex);
                        self.late_slews(vertex)?
                    }
                    (None, true) => [0.0; 2],
                    (None, false) => self.late_slews(me.vertex)?,
                };
                slews.push((related, s));
                s
            };
            let to = if rise { Rf::Rise } else { Rf::Fall };
            // A sequential cell is caused by the active (rising) edge of its clock whatever
            // edge the output makes; otherwise the same edge, or the other for a negative
            // unate pair.
            let from = if seq && related.is_some() {
                Rf::Rise
            } else if related
                .and_then(|r| pr.sens.iter().find(|x| x.pin == r))
                .is_some_and(|x| x.negative)
            {
                to.flip()
            } else {
                to
            };
            fj += n as f64 / SPLIT as f64 * edge_energy_from(arc, to, from, s, load, counts);
        }
        Ok(fj / self.cells.duration_ns().max(f64::MIN_POSITIVE))
    }
}

/// The energy of one edge of a group, in fJ: the table of the edge at the slew of the related pin
/// edge that causes it (the same edge, or the other for a negative unate pair) and the load. A
/// missing table is the energy 0, and an edge with no slew is counted and has the energy 0.
fn edge_energy_from(
    arc: &InternalPowerArc,
    to: Rf,
    from: Rf,
    slews: [f64; 2],
    load: f64,
    counts: &mut Counts,
) -> f64 {
    let slew = slews[from.idx()];
    if slew.is_nan() {
        bump(&mut counts.no_slew);
        return 0.0;
    }
    let table = match to {
        Rf::Rise => &arc.rise,
        Rf::Fall => &arc.fall,
    };
    table.as_ref().map_or(0.0, |t| {
        t.at(|v| match v {
            TableVar::InputSlewPs => slew,
            TableVar::LoadFf => load,
            _ => f64::NAN,
        })
    })
}

/// The power of every instance of library cells in scenario `sc`, and the totals by group.
///
/// The activities are those of [`crate::propagate`] for the same timer. The timer is brought to
/// a state with arrivals and slews (`Timer::forward_ready`) first. Instances of cells without
/// Liberty (fill and tap cells) are not in the report.
///
/// The notes are in the order of their codes (`PWR0018`, `PWR0019`, `PWR0021` to `PWR0023`,
/// `PWR0025`, `PWR0026`); each gives the count and the first cell, by instance order. The counts
/// of the leakage and of the conditions are per evaluation of an instance, whether or not its
/// pins toggle; those of the internal power are of the pins that toggle.
///
/// # Errors
/// `PWR0017` for a cell with Liberty data of a library without `nom_voltage`, `TIM0001` for a
/// scenario the timer does not have (also `Scenario::WORST`), and the errors of the job and of
/// the timer.
#[allow(
    clippy::too_many_lines,
    reason = "setup, the parallel pass, the sums and the notes of one run, in the order they happen"
)]
pub fn analyse(
    timer: &mut Timer,
    sc: Scenario,
    snap: &Snapshot,
    act: &Activities,
    job: &Job,
) -> Result<(PowerReport, Vec<Diagnostic>), Diagnostic> {
    // Fails for a scenario the timer does not have.
    timer.sinks_load_ff(sc, &[])?;
    timer.forward_ready(job)?;
    // The clock network has no data slew: a propagated clock has its own, an ideal clock the
    // transition of `set_clock_transition` (the larger of the clocks at the pin), as the timer
    // reads them for the clock-to-output arcs and the checks.
    let cpins = timer.clock_network_pins();
    let clock_slews: Vec<(u32, [f64; 2])> = cpins
        .iter()
        .map(|v| Ok((v.0, timer.clock_slew_ready(*v, sc, El::Late)?)))
        .collect::<Result<_, Diagnostic>>()?;
    // The slews of the pins no launch reaches (an input with no input delay): the design-rule
    // check's, which hold the timer's own where there are any.
    let untimed = timer.untimed_slews_ready(sc)?.slew;
    let timer: &Timer = timer;
    let design = &snap.design;
    let libs: &LibSet = design.libs.as_deref().ok_or_else(|| {
        Diagnostic::new(
            crate::codes::NO_LIBRARY,
            "the design has no library set, so the cell power is unknown",
        )
    })?;
    let graph = timer.graph();
    let nv = graph.vertices();
    let n_pins = design.pins.len();
    let recs: Vec<Rec> = craft_kernel::map_range(libs.cell_count() as usize, |i| {
        rec_of(libs, LibCellId::new(id(i)))
    });
    job.check()?;

    // The pins of each instance of a library cell: pin of the cell, vertex and net of the
    // activities.
    let cell_vertices = craft_kernel::compact(nv, |v| {
        graph.is_live(id(v))
            && graph.vertex_src[v].0 < n_pins
            && timer.vertex_info(VertexId(id(v))).cell.is_some()
    });
    let pairs: Vec<(u32, (u16, u32, u32))> = craft_kernel::map_range(cell_vertices.len(), |i| {
        let v = cell_vertices[i];
        let src = graph.vertex_src[v as usize].0;
        let pin = timer.vertex_info(VertexId(v)).pin;
        let net = design
            .pins
            .net
            .get(src)
            .and_then(|n| timer.graph_net(n))
            .unwrap_or(NONE);
        (design.pins.inst.get(src).raw(), (pin, v, net))
    });
    drop(cell_vertices);
    let pins = craft_kernel::csr_from_pairs(design.insts.len() as usize, &pairs)?;
    drop(pairs);
    // The library cell of each instance with pins (a lookup of the timer once per instance).
    let cell_ids: Vec<u32> = craft_kernel::map_range(design.insts.len() as usize, |i| {
        pins.row(i).first().map_or(NONE, |p| {
            id(timer
                .vertex_info(VertexId(p.1))
                .cell
                .map_or(0, LibCellId::index))
        })
    });
    let cell_of = |inst: u32| -> usize { cell_ids[inst as usize] as usize };
    // Instances of cells without Liberty (fill and tap cells) have no power data: they are
    // counted in one note and left out of the groups and of the voltage check.
    let n_all = design.insts.len() as usize;
    let skipped = craft_kernel::compact(n_all, |i| {
        !pins.row(i).is_empty() && !recs[cell_of(id(i))].has_liberty
    });
    let insts = craft_kernel::compact(n_all, |i| {
        !pins.row(i).is_empty() && recs[cell_of(id(i))].has_liberty
    });
    job.check()?;

    // A library without a voltage: the lowest instance that uses it.
    let no_volt = craft_kernel::compact(insts.len(), |i| recs[cell_of(insts[i])].volt.is_none());
    if let Some(&i) = no_volt.first() {
        let lib = &libs.libs[recs[cell_of(insts[i as usize])].lib];
        return Err(Diagnostic::new(
            NO_VOLTAGE,
            format!(
                "library `{}` ({}) has no nom_voltage, so the switching power has no supply \
                 voltage to use and none is assumed",
                lib.library.name, lib.path
            ),
        ));
    }

    let shared = Shared {
        timer,
        sc,
        libs,
        recs: &recs,
        pins: &pins,
        acts: act,
        cells: act.cell_counts(),
        clock_slews: &clock_slews,
        untimed: &untimed,
    };
    // Tasks of about equal cost: the cost of an instance is that of its library cell, capped
    // so that the sum fits 32 bits (the cap depends on the number of instances only). The cut
    // depends on the costs only, not on the thread count.
    let cap = cost_cap(insts.len());
    let costs: Vec<u32> = craft_kernel::map_range(insts.len(), |k| {
        u32::try_from(recs[cell_of(insts[k])].cost.min(cap)).unwrap_or(u32::MAX)
    });
    let ranges = match craft_kernel::exclusive_scan(&costs) {
        Some(prefix) => craft_kernel::cost_ranges(&prefix),
        None => (0..insts.len())
            .step_by(256)
            .map(|s| s..(s + 256).min(insts.len()))
            .collect(),
    };
    drop(costs);
    // Each task makes the power of its instances and their sums by group and counts for the
    // notes; the parts are combined in task order, so the totals do not depend on the schedule.
    let parts: Vec<Part> = try_map(&ranges, |_, r| {
        let mut p = Part {
            out: Vec::with_capacity(r.len()),
            groups: [InstPower::default(); 5],
            counted: [Counted::default(); 5],
            totals: [0; NOTES],
            first: [None; NOTES],
        };
        for k in r.clone() {
            let it = shared.inst(insts[k])?;
            p.groups[it.group.index()].add(&it.power);
            p.counted[it.group.index()].add(&it.counted);
            p.out.push((InstId::new(insts[k]), it.power));
            for (n, c) in it.counts.all().into_iter().enumerate() {
                if c > 0 {
                    p.totals[n] += u64::from(c);
                    p.first[n].get_or_insert(k);
                }
            }
        }
        Ok(p)
    })?;
    job.check()?;

    // The combination of the parts: a sum of a few numbers per task and the copy of their
    // lists into the one list of the report (a serial memory copy, see the module comment).
    let mut sums = [InstPower::default(); 5];
    let mut counted_sums = [Counted::default(); 5];
    let mut per_inst = Vec::with_capacity(insts.len());
    let mut totals = [0_u64; NOTES];
    let mut first = [None::<usize>; NOTES];
    for p in parts {
        for (s, g) in sums.iter_mut().zip(&p.groups) {
            s.add(g);
        }
        for (s, g) in counted_sums.iter_mut().zip(&p.counted) {
            s.add(g);
        }
        per_inst.extend(p.out);
        for n in 0..NOTES {
            totals[n] += p.totals[n];
            if first[n].is_none() {
                first[n] = p.first[n];
            }
        }
    }
    let groups: BTreeMap<Group, InstPower> =
        Group::ALL.iter().map(|&g| (g, sums[g.index()])).collect();
    let counted: BTreeMap<Group, Counted> = Group::ALL
        .iter()
        .map(|&g| (g, counted_sums[g.index()]))
        .collect();
    let name_of = |k: usize| {
        libs.master(LibCellId::new(id(cell_of(insts[k]))))
            .name
            .clone()
    };
    let mut diags = Vec::new();
    let note = |diags: &mut Vec<Diagnostic>, n: usize, code, text: &str| {
        if let Some(k) = first[n] {
            diags.push(Diagnostic::new(
                code,
                format!(
                    "{} (first: cell {})",
                    text.replace("{}", &totals[n].to_string()),
                    name_of(k)
                ),
            ));
        }
    };
    note(
        &mut diags,
        0,
        NO_LEAKAGE,
        "{} evaluations of a cell whose leakage states no group covers and that has neither \
         cell_leakage_power nor a default: those states take 0 nW, the published default",
    );
    note(
        &mut diags,
        2,
        NO_RELATED_PIN,
        "{} evaluations of an output group without related_pin: counted once per output \
         transition at the input slew 0, times the probability of its condition",
    );
    note(
        &mut diags,
        3,
        NO_SLEW,
        "{} output edges with no slew at the related pin, neither from the timer nor from the \
         design-rule check: left out of the mean of the energy, and a pair with no edge left out \
         of the shares",
    );
    note(
        &mut diags,
        1,
        CONDITION_TOO_LARGE,
        "{} evaluations of conditions over more than 12 pins: not evaluated, the leakage takes \
         the cell value and the output transitions are shared by the densities of the related \
         pins with a condition probability of 1",
    );
    note(
        &mut diags,
        4,
        STATE_VARIABLE,
        "{} uses of a state with no connected output pin that carries it: its probability is 0.5",
    );
    if let Some(&k) = skipped.first() {
        diags.push(Diagnostic::new(
            NO_LIBERTY,
            format!(
                "{} instances of cells without Liberty data (fill and tap cells, made from the \
                 LEF alone) are left out: they have no power data (first: cell {})",
                skipped.len(),
                libs.master(LibCellId::new(id(cell_of(k)))).name
            ),
        ));
    }
    note(
        &mut diags,
        6,
        crate::codes::COUNTS_STALE,
        "{} instances have counts made for another library cell or with another layout of the parts \
         than the library cell has now, so the counts were made with other library data: they take \
         the probability model",
    );
    note(
        &mut diags,
        5,
        UNCONNECTED_PIN,
        "{} uses of an input pin the design does not connect in a condition: its probability \
         is 0.5",
    );
    let name = timer
        .scenarios()
        .get(usize::from(sc.0))
        .map_or_else(String::new, |s| s.name.clone());
    Ok((
        PowerReport {
            scenario: name,
            groups,
            counted,
            per_inst,
            activity_share: act.share(),
        },
        diags,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_cost_cap_keeps_the_sum_in_32_bits_and_the_weight_of_big_conditions() {
        // A cell with 12-variable conditions has the cost of its 4096 rows: not capped at 255.
        assert!(cost_cap(39_098) >= 4097 * 4);
        for n in [1_usize, 255, 39_098, 1_000_000, 16_000_000, 100_000_000] {
            let cap = cost_cap(n);
            assert!(
                u32::try_from(cap * u64::try_from(n).unwrap()).is_ok(),
                "{n}"
            );
            assert!(cap <= COST_CAP, "{n}");
        }
        // The cap still gives every item a few units at 16 million instances.
        assert!(cost_cap(16_000_000) >= 255);
        assert_eq!(cost_cap(0), COST_CAP);
    }

    fn pin(direction: PinDirection, use_: PinUse) -> MasterPin {
        MasterPin {
            must_join_ports: Vec::new(),
            via_in_pin_only: false,
            name: "P".into(),
            direction,
            use_,
            cap_ff: 0.0,
            rise_cap_ff: None,
            fall_cap_ff: None,
            max_transition_ps: None,
            max_cap_ff: None,
            max_fanout: None,
            fanout_load: None,
            function: None,
            three_state: None,
            thresholds: craft_db::library::PinThresholds::default(),
            shapes: Vec::new(),
            pad: None,
            antenna: craft_db::library::PinAntenna::default(),
            internal: Vec::new(),
            supply: None,
            related: craft_db::library::RelatedPins::default(),
            power_down: None,
            low_power: craft_db::library::PinLowPower::default(),
            pulse: craft_db::library::PinPulse::default(),
        }
    }

    #[test]
    fn a_bidirectional_pin_drives_unless_it_is_a_supply_pin() {
        use PinDirection::{Inout, Input, Output};
        assert!(drives(&pin(Output, PinUse::Signal)));
        assert!(drives(&pin(Inout, PinUse::Signal)));
        assert!(!drives(&pin(Input, PinUse::Signal)));
        for supply in [PinUse::Power, PinUse::Ground] {
            assert!(!drives(&pin(Inout, supply)), "{supply:?}");
        }
    }
}
