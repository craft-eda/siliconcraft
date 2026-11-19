//! Leakage, internal and switching power of every instance, and the totals by group.
//!
//! Units: power in nW, energy in fJ, capacitance in fF, voltage in V, density in toggles per ns.
//! An energy in fJ times a density in 1/ns is a power in uW, so every such product is scaled by
//! [`NW_PER_UW`].
//!
//! The rules, stated in the report of a run and on the design page:
//!
//! - **Leakage.** The states of a cell are the assignments of the pins its `leakage_power`
//!   conditions name. Each state has the probability of its pins (independent, from the
//!   activities) and takes the value of the first group, in file order, whose condition holds;
//!   a state no group covers takes the cell value `cell_leakage_power`, or the group without a
//!   condition when the cell has no cell value, or 0 with a note (`PWR0018`). A condition over
//!   more than 12 pins is not evaluated: the cell takes its cell value (`PWR0022`). The
//!   state variables of a sequential cell have the probability 0.5 (`PWR0023`).
//! - **Internal power of an output pin.** A group counts once per output transition, whatever
//!   the number of its related pins. The output density D is split over the pairs of a group and
//!   a related pin of the pin in proportion to `a = d_r * c`: `d_r` is the density of the related
//!   pin and `c` the probability that the related pin is the one that moves the output while the
//!   `when` condition holds (the Boolean difference of the output function with respect to the
//!   related pin, anded with the condition). A related pin that the output function does not read
//!   (a clock pin of a register) has `c` = the probability of the condition, or 1 without one.
//!   The energy of a pair is the mean of the rise and fall tables at the output load and at the
//!   slew of the related pin (late, the edge of the related pin that causes the output edge: the
//!   same edge for a positive or non-unate function, the other for a negative unate one). Pairs
//!   with no related pin carry no slew: see below. The energy of the pin is `D * sum(a / A * E)`.
//!   When no related pin moves (`A = 0`) the pairs share the transitions equally.
//! - **A group without `related_pin` on an output pin** is counted once per output transition,
//!   times the probability of its condition, at the input slew 0: power the output draws on
//!   every transition whatever moved it (`PWR0019`).
//! - **A group with one edge table** (`rise_power` or `fall_power` only) has the energy 0 for the
//!   missing edge, and the mean still counts both edges (`PWR0020`).
//! - **Input pins.** The energy of a group is the mean of its tables at the slew of the pin (and
//!   the load 0), times the density of the pin and the probability of its condition.
//! - **Switching.** `0.5 * C * V^2 * D` for each output pin, with `C` the late load of the net
//!   from the timer (the pin and port capacitances and the wire capacitance, stored parasitics
//!   when the net has them) and `V` the `nom_voltage` of the library of the cell. A library
//!   without it is the error `PWR0017`.
//! - **Groups**, in this order: macro (a block cell), I/O (a pad), clock network (every output
//!   pin of the cell is in the clock network, so also a cell with no output), registers (the
//!   cell has a sequential description, which a clock gate has), combinational.
//!
//! Parallelism: the work per instance is independent. The instances are cut by cost into tasks of
//! about `TASK_COST` units (`sc_kernel::cost_ranges`; the cost of a cell is its groups times the
//! rows of their conditions, computed once per library cell), which the pool balances by
//! stealing. A task sums its instances by group in instance order; the parts are combined in
//! task order, so the sums and the notes do not depend on the thread count (the cut depends on
//! the costs only). Serial: the combination (a few additions per task and a copy of the lists of
//! instances), the voltage check, which is parallel, and nothing that grows with more than a
//! copy of the output.
//!
//! Memory: the result per instance (an `(InstId, InstPower)`, 32 bytes) held in its task until
//! the combination, per task a few vectors of at most 4096 entries (the rows of one condition
//! set), and the library records, one per library cell. Threads times the largest unit of work
//! for the working set, the output for the rest.

use std::collections::BTreeMap;

use sc_api::diag::Diagnostic;
use sc_core::id::{InstId, LibCellId};
use sc_db::library::{
    FnVar, Function, InternalPowerArc, Master, MasterClass, PinDirection, PinUse,
};
use sc_db::{LibSet, Snapshot};
use sc_kernel::{Job, try_map};
use sc_timing::delay::nldm::lookup_table;
use sc_timing::types::VertexId;
use sc_timing::{El, Rf, Scenario, Timer};

use crate::activity::Activities;
use crate::codes::{
    CONDITION_TOO_LARGE, MISSING_EDGE, NO_LEAKAGE, NO_RELATED_PIN, NO_SLEW, NO_VOLTAGE,
    STATE_VARIABLE,
};
use crate::prob::{MAX_VARS, Table};
use crate::report::{Group, InstPower, PowerReport};
use crate::rules::{NONE, id};

/// nW in one uW: an energy in fJ times a density in 1/ns is a power in uW.
pub const NW_PER_UW: f64 = 1000.0;

/// The probability of a pin the design does not connect, and of a state variable.
const HALF: f64 = 0.5;

/// A row of a condition set: bit `k` is variable `k`.
type Rows = Vec<u8>;

/// What the library gives for a cell that does not depend on the instance.
struct Rec {
    base: Base,
    lib: usize,
    volt: Option<f64>,
    leak: Leak,
    pins: Vec<PinRec>,
    cost: u64,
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
    /// The pins the conditions name.
    vars: Vec<FnVar>,
    /// For each row of `vars`, the index of the first group that holds, or `NONE`.
    winner: Vec<u32>,
    values: Vec<f64>,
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
}

/// How an output pin depends on one related pin.
struct Sens {
    pin: u16,
    /// The function of the pin reads the related pin.
    in_f: bool,
    /// For each row, whether the output changes when the related pin changes.
    rows: Rows,
    /// The function is negative unate in the pin: no row where a rise of the pin raises the
    /// output, and some where it lowers it.
    negative: bool,
}

/// The value of table `t` at each row of the variables `vars`, which include its own.
fn rows_of(t: &Table, vars: &[FnVar]) -> Rows {
    // By construction every variable of `t` is in `vars`; position 0 is never taken.
    let pos: Vec<usize> = t
        .vars()
        .iter()
        .map(|v| vars.iter().position(|u| u == v).unwrap_or(0))
        .collect();
    (0..1_usize << vars.len())
        .map(|r| {
            let mut i = 0;
            for (j, &p) in pos.iter().enumerate() {
                i |= (r >> p & 1) << j;
            }
            u8::from(t.bit(i))
        })
        .collect()
}

fn leak_of(m: &Master) -> Leak {
    let mut uncond = None;
    let mut conds: Vec<(Table, f64)> = Vec::new();
    let mut big = false;
    for (f, v) in &m.leakage_states {
        match Table::of(f) {
            None => big = true,
            Some(t) if t.vars().is_empty() => {
                if t.bit(0) && uncond.is_none() {
                    uncond = Some(*v);
                }
            }
            Some(t) => conds.push((t, *v)),
        }
    }
    let rest = m.leakage_nw.or(uncond);
    let mut vars: Vec<FnVar> = Vec::new();
    for (t, _) in &conds {
        for v in t.vars() {
            if !vars.contains(v) {
                vars.push(*v);
            }
        }
    }
    big |= vars.len() > MAX_VARS;
    if big || conds.is_empty() {
        return Leak {
            rest,
            vars: Vec::new(),
            winner: Vec::new(),
            values: Vec::new(),
            big,
        };
    }
    let tabs: Vec<Rows> = conds.iter().map(|(t, _)| rows_of(t, &vars)).collect();
    let winner = (0..1_usize << vars.len())
        .map(|r| tabs.iter().position(|t| t[r] == 1).map_or(NONE, id))
        .collect();
    Leak {
        rest,
        vars,
        winner,
        values: conds.iter().map(|c| c.1).collect(),
        big,
    }
}

fn pin_rec(func: Option<&Function>, arcs: &[InternalPowerArc]) -> PinRec {
    let mut rec = PinRec {
        vars: Vec::new(),
        big: false,
        whens: Vec::new(),
        sens: Vec::new(),
    };
    if arcs.is_empty() {
        return rec;
    }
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
    let mut vars: Vec<FnVar> = f.as_ref().map(|t| t.vars().to_vec()).unwrap_or_default();
    for t in tabs.iter().flatten() {
        for v in t.vars() {
            if !vars.contains(v) {
                vars.push(*v);
            }
        }
    }
    rec.big |= vars.len() > MAX_VARS;
    if rec.big {
        return rec;
    }
    rec.whens = tabs
        .iter()
        .map(|t| t.as_ref().map(|t| rows_of(t, &vars)))
        .collect();
    let frows = f.as_ref().map(|t| rows_of(t, &vars));
    for a in arcs {
        for &r in &a.related {
            if rec.sens.iter().any(|s| s.pin == r) {
                continue;
            }
            let pos = vars.iter().position(|v| *v == FnVar::Pin(r));
            let sens = match (&frows, pos) {
                (Some(fr), Some(p)) => {
                    let (mut up, mut down) = (false, false);
                    let rows: Rows = (0..fr.len())
                        .map(|row| {
                            let flipped = fr[row ^ (1 << p)];
                            if row >> p & 1 == 0 {
                                up |= fr[row] == 0 && flipped == 1;
                                down |= fr[row] == 1 && flipped == 0;
                            }
                            u8::from(fr[row] != flipped)
                        })
                        .collect();
                    Sens {
                        pin: r,
                        in_f: true,
                        rows,
                        negative: down && !up,
                    }
                }
                _ => Sens {
                    pin: r,
                    in_f: false,
                    rows: Vec::new(),
                    negative: false,
                },
            };
            rec.sens.push(sens);
        }
    }
    rec.vars = vars;
    rec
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
    let leak = leak_of(m);
    let pins: Vec<PinRec> = m
        .pins
        .iter()
        .map(|p| pin_rec(p.function.as_ref(), &p.internal))
        .collect();
    let mut cost = 1 + leak.winner.len() as u64;
    for (p, r) in m.pins.iter().zip(&pins) {
        cost += p.internal.len() as u64 * (1 + (1_u64 << r.vars.len().min(MAX_VARS)));
    }
    Rec {
        base,
        lib,
        volt: libs.libs[lib].library.nom_voltage_v,
        leak,
        pins,
        cost,
    }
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
    missing_edge: u16,
    no_slew: u16,
    state_var: u16,
}

const NOTES: usize = 6;

impl Counts {
    fn all(&self) -> [u16; NOTES] {
        [
            self.no_leakage,
            self.cond_too_large,
            self.no_related,
            self.missing_edge,
            self.no_slew,
            self.state_var,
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
    prob: f64,
    density: f64,
}

struct Item {
    power: InstPower,
    group: Group,
    counts: Counts,
}

/// What one task of the parallel pass returns: its instances and their sums.
struct Part {
    out: Vec<(InstId, InstPower)>,
    groups: [InstPower; 5],
    totals: [u64; NOTES],
    first: [Option<usize>; NOTES],
}

struct Shared<'a> {
    timer: &'a Timer,
    sc: Scenario,
    libs: &'a LibSet,
    recs: &'a [Rec],
    pins: &'a sc_db::Csr<(u16, u32, u32)>,
    acts: &'a Activities,
    /// The late slew by edge of the pins of the clock network, by vertex.
    clock_slews: &'a [(u32, [f64; 2])],
}

fn prob_of(v: FnVar, pa: &[PinAct], counts: &mut Counts) -> f64 {
    match v {
        FnVar::Pin(i) => pa.get(usize::from(i)).map_or(HALF, |p| p.prob),
        FnVar::State(_) => {
            bump(&mut counts.state_var);
            HALF
        }
    }
}

/// The energy of one group at the given slews of the related pin by edge of that pin, in fJ:
/// the mean over the output edges whose slew is known.
fn energy(
    arc: &InternalPowerArc,
    slews: [f64; 2],
    negative: bool,
    load: f64,
    counts: &mut Counts,
) -> f64 {
    let (mut sum, mut n, mut missing) = (0.0, 0_u32, false);
    for to in Rf::ALL {
        let from = if negative { to.flip() } else { to };
        let s = slews[from.idx()];
        if s.is_nan() {
            bump(&mut counts.no_slew);
            continue;
        }
        n += 1;
        match &match to {
            Rf::Rise => &arc.rise,
            Rf::Fall => &arc.fall,
        } {
            Some(t) => {
                sum += lookup_table(t, |v| match v {
                    sc_db::library::TableVar::InputSlewPs => s,
                    sc_db::library::TableVar::LoadFf => load,
                    _ => f64::NAN,
                });
            }
            None => missing = true,
        }
    }
    if missing {
        bump(&mut counts.missing_edge);
    }
    if n == 0 { 0.0 } else { sum / f64::from(n) }
}

impl Shared<'_> {
    fn late_slews(&self, vertex: u32) -> Result<[f64; 2], Diagnostic> {
        if vertex == NONE {
            return Ok([f64::NAN; 2]);
        }
        if let Ok(k) = self.clock_slews.binary_search_by_key(&vertex, |c| c.0) {
            return Ok(self.clock_slews[k].1);
        }
        Ok(self.timer.slew_ready(VertexId(vertex), self.sc)?[El::Late.idx()])
    }

    fn leakage(rec: &Rec, pa: &[PinAct], counts: &mut Counts) -> f64 {
        let l = &rec.leak;
        if l.big {
            bump(&mut counts.cond_too_large);
        }
        if l.winner.is_empty() {
            return l.rest.unwrap_or_else(|| {
                bump(&mut counts.no_leakage);
                0.0
            });
        }
        let p: Vec<f64> = l.vars.iter().map(|&v| prob_of(v, pa, counts)).collect();
        let mut w = Vec::new();
        row_weights(&p, &mut w);
        let mut total = 0.0;
        let mut uncovered = false;
        for (&x, &g) in w.iter().zip(&l.winner) {
            if g == NONE {
                uncovered = true;
                total += x * l.rest.unwrap_or(0.0);
            } else {
                total += x * l.values[g as usize];
            }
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
        pa: &[PinAct],
        density: f64,
        load: f64,
        counts: &mut Counts,
    ) -> Result<f64, Diagnostic> {
        let mut w = Vec::new();
        if pr.big {
            bump(&mut counts.cond_too_large);
        } else {
            let p: Vec<f64> = pr.vars.iter().map(|&v| prob_of(v, pa, counts)).collect();
            row_weights(&p, &mut w);
        }
        let pw = |g: usize| -> f64 {
            match pr.whens.get(g) {
                Some(Some(rows)) => share(&w, rows),
                _ => 1.0,
            }
        };
        // The pairs of a group and a related pin, and the groups without one.
        let mut pairs: Vec<(usize, u16, f64, bool)> = Vec::new();
        let mut alone = 0.0;
        for (g, arc) in arcs.iter().enumerate() {
            if arc.related.is_empty() {
                bump(&mut counts.no_related);
                alone += pw(g) * energy(arc, [0.0; 2], false, load, counts);
                continue;
            }
            for &r in &arc.related {
                let d = pa.get(usize::from(r)).map_or(0.0, |p| p.density);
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
                pairs.push((g, r, d * c, s.is_some_and(|s| s.negative)));
            }
        }
        let total: f64 = pairs.iter().map(|p| p.2).sum();
        let n = f64::from(u32::try_from(pairs.len()).unwrap_or(u32::MAX));
        let mut e = alone;
        for &(g, r, a, neg) in &pairs {
            let weight = if total > 0.0 { a / total } else { 1.0 / n };
            if weight == 0.0 {
                continue;
            }
            let slews = self.late_slews(pa.get(usize::from(r)).map_or(NONE, |p| p.vertex))?;
            e += weight * energy(&arcs[g], slews, neg, load, counts);
        }
        Ok(density * e)
    }

    /// The internal power of an input pin, in fJ per ns.
    fn internal_in(
        &self,
        pr: &PinRec,
        arcs: &[InternalPowerArc],
        pa: &[PinAct],
        me: &PinAct,
        counts: &mut Counts,
    ) -> Result<f64, Diagnostic> {
        let mut w = Vec::new();
        if pr.big {
            bump(&mut counts.cond_too_large);
        } else {
            let p: Vec<f64> = pr.vars.iter().map(|&v| prob_of(v, pa, counts)).collect();
            row_weights(&p, &mut w);
        }
        let slews = self.late_slews(me.vertex)?;
        let mut e = 0.0;
        for (g, arc) in arcs.iter().enumerate() {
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
                prob: HALF,
                density: 0.0,
            };
            m.pins.len()
        ];
        let flat = self.acts.flat();
        let mut out_vertices: Vec<u32> = Vec::new();
        for &(pin, v, net) in row {
            let Some(slot) = pa.get_mut(usize::from(pin)) else {
                continue;
            };
            slot.vertex = v;
            if net != NONE {
                let a = &flat[net as usize];
                slot.prob = a.prob;
                slot.density = a.density;
            }
            let mp = &m.pins[usize::from(pin)];
            // A supply pin is bidirectional in the library and is no output.
            if matches!(mp.direction, PinDirection::Output | PinDirection::Inout)
                && !matches!(mp.use_, PinUse::Power | PinUse::Ground)
            {
                out_vertices.push(v);
            }
        }
        let mut counts = Counts::default();
        let mut power = InstPower {
            leakage_nw: Self::leakage(rec, &pa, &mut counts),
            ..InstPower::default()
        };
        let volt = rec.volt.unwrap_or(0.0);
        let mut internal = 0.0;
        let mut switching = 0.0;
        for (i, (mp, pr)) in m.pins.iter().zip(&rec.pins).enumerate() {
            let me = pa[i];
            if me.vertex == NONE {
                continue;
            }
            match mp.direction {
                PinDirection::Output | PinDirection::Inout => {
                    let load = self
                        .timer
                        .driven_load(self.sc, VertexId(me.vertex))?
                        .unwrap_or(0.0);
                    if me.density > 0.0 {
                        switching += 0.5 * load * volt * volt * me.density;
                        if !mp.internal.is_empty() {
                            internal += self.internal_out(
                                pr,
                                &mp.internal,
                                &pa,
                                me.density,
                                load,
                                &mut counts,
                            )?;
                        }
                    }
                }
                PinDirection::Input => {
                    if me.density > 0.0 && !mp.internal.is_empty() {
                        internal += self.internal_in(pr, &mp.internal, &pa, &me, &mut counts)?;
                    }
                }
                PinDirection::Internal => {}
            }
        }
        power.internal_nw = internal * NW_PER_UW;
        power.switching_nw = switching * NW_PER_UW;
        let group = match rec.base {
            Base::Macro => Group::Macros,
            Base::Pad => Group::Io,
            base => {
                let clock = self.timer.clock_net();
                if out_vertices
                    .iter()
                    .all(|&v| clock.members.contains(VertexId(v)))
                {
                    Group::ClockNetwork
                } else if base == Base::Seq {
                    Group::Registers
                } else {
                    Group::Combinational
                }
            }
        };
        Ok(Item {
            power,
            group,
            counts,
        })
    }
}

/// The power of every instance of library cells in scenario `sc`, and the totals by group.
///
/// The activities are those of [`crate::propagate`] for the same timer. The timer is brought to
/// a state with arrivals and slews (`Timer::forward_ready`) first.
///
/// The notes are in the order of their codes (`PWR0018` to `PWR0023`); each gives the count and
/// the first cell, by instance order. They count the evaluations of pins that toggle.
///
/// # Errors
/// `PWR0017` for a cell of a library without `nom_voltage`, `TIM0001` for a scenario the timer
/// does not have (also `Scenario::WORST`), and the errors of the job and of the timer.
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
    // slew 0, as the timer reads them for the clock-to-output arcs.
    let cpins = timer.clock_network_pins();
    let clock_slews: Vec<(u32, [f64; 2])> = cpins
        .iter()
        .zip(timer.clock_pin_times(sc, &cpins, job)?)
        .map(|(v, t)| (v.0, t.map_or([0.0; 2], |t| t.slew[El::Late.idx()])))
        .collect();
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
    let recs: Vec<Rec> = sc_kernel::map_range(libs.cell_count() as usize, |i| {
        rec_of(libs, LibCellId::new(id(i)))
    });
    job.check()?;

    // The pins of each instance of a library cell: pin of the cell, vertex and net of the
    // activities.
    let cell_vertices = sc_kernel::compact(nv, |v| {
        graph.is_live(id(v))
            && graph.vertex_src[v].0 < n_pins
            && timer.vertex_info(VertexId(id(v))).cell.is_some()
    });
    let pairs: Vec<(u32, (u16, u32, u32))> = sc_kernel::map_range(cell_vertices.len(), |i| {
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
    let pins = sc_kernel::csr_from_pairs(design.insts.name.len() as usize, &pairs)?;
    drop(pairs);
    let insts = sc_kernel::compact(design.insts.name.len() as usize, |i| {
        !pins.row(i).is_empty()
    });
    let cell_of = |inst: u32| -> usize {
        let v = pins.row(inst as usize)[0].1;
        timer
            .vertex_info(VertexId(v))
            .cell
            .map_or(0, LibCellId::index)
    };
    job.check()?;

    // A library without a voltage: the lowest instance that uses it.
    let no_volt = sc_kernel::compact(insts.len(), |i| recs[cell_of(insts[i])].volt.is_none());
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
        clock_slews: &clock_slews,
    };
    // Tasks of about equal cost: the cost of an instance is that of its library cell, capped so
    // that the sum fits 32 bits for any design below 16 million instances (above, tasks of a fixed
    // number of instances). The cut depends on the costs only, not on the thread count.
    let costs: Vec<u32> = sc_kernel::map_range(insts.len(), |k| {
        u32::try_from(recs[cell_of(insts[k])].cost.min(255)).unwrap_or(255)
    });
    let ranges = match sc_kernel::exclusive_scan(&costs) {
        Some(prefix) => sc_kernel::cost_ranges(&prefix),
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
            totals: [0; NOTES],
            first: [None; NOTES],
        };
        for k in r.clone() {
            let it = shared.inst(insts[k])?;
            p.groups[it.group.index()].add(&it.power);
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

    // The combination of the parts: a sum of a few numbers per task and a copy of the lists.
    let mut sums = [InstPower::default(); 5];
    let mut per_inst = Vec::with_capacity(insts.len());
    let mut totals = [0_u64; NOTES];
    let mut first = [None::<usize>; NOTES];
    for p in parts {
        for (s, g) in sums.iter_mut().zip(&p.groups) {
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
    let name_of = |k: usize| {
        libs.master(LibCellId::new(id(cell_of(insts[k]))))
            .name
            .clone()
    };
    let mut diags = Vec::new();
    let mut note = |n: usize, code, text: &str| {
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
        0,
        NO_LEAKAGE,
        "{} evaluations of a cell whose leakage states no group covers and that has no \
         cell_leakage_power: those states take 0 nW",
    );
    note(
        2,
        NO_RELATED_PIN,
        "{} evaluations of an output group without related_pin: counted once per output \
         transition at the input slew 0, times the probability of its condition",
    );
    note(
        3,
        MISSING_EDGE,
        "{} evaluations of a group with only one of rise_power and fall_power: the missing \
         edge has the energy 0 and the mean still counts both edges",
    );
    note(
        4,
        NO_SLEW,
        "{} output edges with no slew at the related pin: left out of the mean of the energy",
    );
    note(
        1,
        CONDITION_TOO_LARGE,
        "{} evaluations of conditions over more than 12 pins: not evaluated, the leakage takes \
         the cell value and the output transitions are shared equally with a condition probability of 1",
    );
    note(
        5,
        STATE_VARIABLE,
        "{} uses of a state variable in a condition: its probability is 0.5",
    );
    let name = timer
        .scenarios()
        .get(usize::from(sc.0))
        .map_or_else(String::new, |s| s.name.clone());
    Ok((
        PowerReport {
            scenario: name,
            groups,
            per_inst,
            activity_share: act.share(),
        },
        diags,
    ))
}
