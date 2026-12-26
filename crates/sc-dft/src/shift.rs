//! The shift proof: every link of every chain, proved under the shift constants.
//!
//! A chain of `n` cells has `n + 1` links, numbered by position. Link `i < n` is the way into the
//! cell at position `i`; link `n` is the way from the last cell to the scan out port. Each link
//! is proved on its own, in two parts.
//!
//! - **Data**: the net at the scan in pin of cell `i` carries the value of the net at the scan
//!   out pin of cell `i - 1` (for `i = 0` the value of the scan in port, for `i = n` the scan out
//!   port carries the value of the scan out pin of the last cell). Buffers and multiplexers that
//!   the shift constants resolve may sit on the way; an inverter that the record does not name
//!   makes the link differ.
//! - **Cell** (`i < n`): under the same constants, the scan out pin of cell `i` after one clock
//!   edge shows the value at its scan in pin, with the inversion the record names. The next
//!   state of the flop is the function of the master, so this proves that the cell takes its scan
//!   in pin when it shifts, and that the recorded inversion is the one of the cell.
//!
//! # Method
//!
//! The shift constants of the record are propagated through the modules in three-valued logic
//! (`rules/propagate.rs`). Per link, the nets of both sides are encoded as clauses over the cone
//! below them: a known net is a constant, a port of the top, a sequential output and a net that
//! nothing drives is a free variable, and a pin of a module is followed through the instance
//! that holds the module, so a link may cross any number of module boundaries. A cell is
//! encoded over the inputs that its function still reads with the known inputs at their
//! values, so the functional cone behind a multiplexer whose select the constants fix is not
//! part of the link. When both sides
//! are the same literal the link is proved by the propagation; otherwise the solver is asked
//! whether they can differ, with the budget `sat.inproc_conflicts` (conflicts, never time).
//! Refuted fails the step; an undecided link (budget, or a cone of more than [`MAX_CELLS`]
//! cells) is a warning and a count.
//!
//! # Scale
//!
//! The links are proved in parallel (`try_map_costed`, cost by the size of the module of the
//! cell, which bounds the cone; the cost is only a sort key). The local index of a cone is a hash
//! map of its own nets, never an array of the design. Memory: threads times the clauses of the
//! largest cone (at most [`MAX_CELLS`] cells, 64 clauses a cell), plus one byte per net for the
//! constants. The serial part is one read of the record per link, to list the units in record
//! order; it is the size of the record. The result is the same at any thread count: the units
//! are in record order and the results are read in that order.

#![allow(
    clippy::many_single_char_names,
    reason = "literals a, b, o, s, t and the like, as in the cone encoder of the rule check"
)]

use std::collections::HashMap;

use sc_api::diag::Diagnostic;
use sc_core::id::{InstId, PinId, PortId};
use sc_core::names::NameLookup;
use sc_db::library::{Aig, FnVar, Function, Master, MasterClass, SeqKind};
use sc_db::{Design, LibSet};
use sc_kernel::Job;
use sc_sat::{BatSolver, Budget, Lit, SatResult, SatSolver};
use serde_json::json;

use crate::codes::{NO_LIBRARY, NO_TOP, SHIFT_CELL_REFUTED, SHIFT_LINK_REFUTED, SHIFT_UNDECIDED};
use crate::record::{GONE, ScanEnd, ScanRecord};
use crate::rules::TestConstants;
use sc_netlist_logic::model::{Drv, Model};
use sc_netlist_logic::propagate::{Values, propagate};

/// The most cells one cone may have.
pub const MAX_CELLS: usize = 2048;
/// The deepest chain of cells and module boundaries one cone may follow.
const MAX_DEPTH: u32 = 512;
/// The names a message lists.
const SHOWN: usize = 5;

/// Which part of a link failed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Part {
    /// The data of the previous cell (or the scan in port) does not reach the scan in pin, or
    /// the scan out port does not carry the data of the last cell.
    Data,
    /// The cell does not take its scan in pin with the recorded inversion.
    Cell,
}

/// A link that was not proved.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LinkRef {
    /// The chain.
    pub chain: String,
    /// The position: the link into the cell at this position, counted from 0; the length of the
    /// chain for the link to the scan out port.
    pub position: usize,
    /// `path/name` of the cell at the position; empty for the link to the scan out port.
    pub cell: String,
    /// The part that failed.
    pub part: Part,
    /// Why.
    pub why: String,
}

/// What the shift proof found.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ShiftReport {
    /// The chains.
    pub chains: usize,
    /// The links: one more than the cells of each chain.
    pub links: usize,
    /// The links proved.
    pub proved: usize,
    /// Of those, the links that needed the solver (the rest the propagation proved).
    pub solved: usize,
    /// The links the proof refuted, in record order.
    pub refuted: Vec<LinkRef>,
    /// The links not decided, in record order.
    pub undecided: Vec<LinkRef>,
}

impl ShiftReport {
    /// The errors of the refuted links, one per chain and part.
    #[must_use]
    pub fn errors(&self) -> Vec<Diagnostic> {
        let mut out = Vec::new();
        for (part, code, what) in [
            (
                Part::Data,
                SHIFT_LINK_REFUTED,
                "the scan data does not pass the link as recorded",
            ),
            (
                Part::Cell,
                SHIFT_CELL_REFUTED,
                "the cell does not take its scan in pin with the recorded inversion",
            ),
        ] {
            out.extend(group(&code, what, &self.refuted, part));
        }
        out
    }

    /// The warnings of the links that are not decided, one per chain.
    #[must_use]
    pub fn warnings(&self) -> Vec<Diagnostic> {
        group(
            &SHIFT_UNDECIDED,
            "the proof is not decided within the budget of `sat.inproc_conflicts`",
            &self.undecided,
            Part::Data,
        )
    }
}

/// One diagnostic per chain for the links of `part` (all parts for the undecided list).
fn group(code: &sc_api::diag::Code, what: &str, list: &[LinkRef], part: Part) -> Vec<Diagnostic> {
    let undecided = code.as_str() == SHIFT_UNDECIDED.as_str();
    let mut chains: Vec<&str> = list.iter().map(|l| l.chain.as_str()).collect();
    chains.dedup();
    let mut out = Vec::new();
    for chain in chains {
        let at: Vec<&LinkRef> = list
            .iter()
            .filter(|l| l.chain == chain && (undecided || l.part == part))
            .collect();
        if at.is_empty() {
            continue;
        }
        let items = at
            .iter()
            .take(SHOWN)
            .map(|l| {
                if l.cell.is_empty() {
                    format!("{} (scan out port)", l.position)
                } else {
                    format!("{} (`{}`)", l.position, l.cell)
                }
            })
            .collect::<Vec<_>>()
            .join(", ");
        let more = if at.len() > SHOWN {
            format!(" and {} more", at.len() - SHOWN)
        } else {
            String::new()
        };
        out.push(
            Diagnostic::new(
                code.clone(),
                format!(
                    "chain `{chain}`: {what} at {} position{} (counted from 0): {items}{more}; first: {}",
                    at.len(),
                    if at.len() == 1 { "" } else { "s" },
                    at[0].why,
                ),
            )
            .with_payload(json!({
                "chain": chain,
                "count": at.len(),
                "positions": at.iter().take(SHOWN).map(|l| l.position).collect::<Vec<_>>(),
            })),
        );
    }
    out
}

/// What one link gave.
enum Outcome {
    Proved { solved: bool },
    Refuted(Part, String),
    Undecided(String),
}

/// One link to prove.
struct Unit {
    chain: usize,
    pos: usize,
    /// The module row of the cell, for the cost.
    cost: u64,
}

/// Proves every link of every chain of `rec` under its shift constants.
///
/// `conflicts` is the budget of one solver call (`sat.inproc_conflicts`). `threads` is the size
/// of the pool the proof runs in; 0 runs it in the pool of the caller. The result is the same at
/// any thread count.
///
/// # Errors
/// `DFT0017` for a design without a top module, `DFT0018` for one without a library set, and
/// the kernel and solver errors.
pub fn prove(
    design: &Design,
    libs: &LibSet,
    rec: &ScanRecord,
    conflicts: u64,
    threads: usize,
) -> Result<ShiftReport, Diagnostic> {
    if threads == 0 {
        run(design, libs, rec, conflicts)
    } else {
        sc_kernel::run_at(threads, || run(design, libs, rec, conflicts))?
    }
}

fn run(
    design: &Design,
    libs: &LibSet,
    rec: &ScanRecord,
    conflicts: u64,
) -> Result<ShiftReport, Diagnostic> {
    let Some(top) = design.top else {
        return Err(Diagnostic::new(NO_TOP, "the design has no top module"));
    };
    if design.libs.is_none() {
        return Err(Diagnostic::new(
            NO_LIBRARY,
            "the design holds no library set: run `lib.load` first",
        ));
    }
    let m = Model::new(design, libs, top)?;
    let consts = TestConstants::of_record(rec);
    let vals = propagate(&m, &TestConstants::sorted(&consts.shift))?;
    // The units in record order: the one serial read of the record.
    let mut units: Vec<Unit> = Vec::new();
    for (ci, c) in rec.chains.iter().enumerate() {
        for pos in 0..=c.cells.len() {
            let cell = c.cells.get(pos).or_else(|| c.cells.last());
            let cost = cell.and_then(|x| module_cost(&m, x.inst)).unwrap_or(1);
            units.push(Unit {
                chain: ci,
                pos,
                cost,
            });
        }
    }
    let outcomes = sc_kernel::try_map_costed(
        &units,
        |u| u.cost,
        |_, u| prove_unit(&m, &vals, rec, u, conflicts),
    )?;
    let mut report = ShiftReport {
        chains: rec.chains.len(),
        links: units.len(),
        ..ShiftReport::default()
    };
    for (u, o) in units.iter().zip(outcomes) {
        let c = &rec.chains[u.chain];
        let cell = c
            .cells
            .get(u.pos)
            .filter(|x| x.inst.raw() != GONE && x.inst.raw() < design.insts.len())
            .map(|x| full_name(&m, x.inst))
            .unwrap_or_default();
        let at = |part: Part, why: String| LinkRef {
            chain: c.name.clone(),
            position: u.pos,
            cell: cell.clone(),
            part,
            why,
        };
        match o {
            Outcome::Proved { solved } => {
                report.proved += 1;
                report.solved += usize::from(solved);
            }
            Outcome::Refuted(part, why) => report.refuted.push(at(part, why)),
            Outcome::Undecided(why) => report.undecided.push(at(Part::Data, why)),
        }
    }
    Ok(report)
}

/// The cost of a link of a cell: the instances of its module, capped at the cone limit.
fn module_cost(m: &Model<'_>, inst: InstId) -> Option<u64> {
    let d = m.d;
    if inst.raw() == GONE || inst.raw() >= d.insts.len() || !d.insts.is_alive(inst) {
        return None;
    }
    let row = m.row_of(*d.insts.parent.get(inst.raw()))?;
    Some((m.mods[row].insts.len().min(MAX_CELLS) as u64) + 1)
}

/// `path/name` of an instance of any module row.
fn full_name(m: &Model<'_>, inst: InstId) -> String {
    match m.row_of(*m.d.insts.parent.get(inst.raw())) {
        Some(row) => m.full_name(row, inst),
        None => m.inst_name(inst).to_owned(),
    }
}

/// The encoder of one link: one solver, the cone of the nets asked for.
struct Prover<'a, 'm> {
    m: &'a Model<'m>,
    vals: &'a Values,
    s: BatSolver,
    t: Lit,
    /// The literal of a net, by (module row, local net index): the dense index of the cone.
    memo: HashMap<(usize, usize), Lit>,
    /// The state variable of a sequential cell.
    states: HashMap<u32, Lit>,
    cells: usize,
    /// The first reason the encoding was cut short.
    cut: Option<String>,
}

impl<'a, 'm> Prover<'a, 'm> {
    fn new(m: &'a Model<'m>, vals: &'a Values) -> Self {
        let mut s = BatSolver::new();
        let t = Lit::pos(s.new_var());
        s.add_clause(&[t]);
        Prover {
            m,
            vals,
            s,
            t,
            memo: HashMap::new(),
            states: HashMap::new(),
            cells: 0,
            cut: None,
        }
    }

    fn fresh(&mut self) -> Lit {
        Lit::pos(self.s.new_var())
    }

    fn stop(&mut self, why: &str) {
        if self.cut.is_none() {
            self.cut = Some(why.to_owned());
        }
    }

    fn and(&mut self, a: Lit, b: Lit) -> Lit {
        let o = self.fresh();
        self.s.add_clause(&[!o, a]);
        self.s.add_clause(&[!o, b]);
        self.s.add_clause(&[o, !a, !b]);
        o
    }

    fn xor(&mut self, a: Lit, b: Lit) -> Lit {
        let o = self.fresh();
        self.s.add_clause(&[!o, a, b]);
        self.s.add_clause(&[!o, !a, !b]);
        self.s.add_clause(&[o, !a, b]);
        self.s.add_clause(&[o, a, !b]);
        o
    }

    fn state(&mut self, inst: InstId) -> Lit {
        if let Some(&l) = self.states.get(&inst.raw()) {
            return l;
        }
        let l = self.fresh();
        self.states.insert(inst.raw(), l);
        l
    }

    /// The literal of the function `f` over the literals `input` gives its variables, or `None`
    /// for a function with more than 6 table variables.
    fn function(
        &mut self,
        f: &Function,
        input: &mut impl FnMut(&mut Self, &FnVar) -> Lit,
    ) -> Option<Lit> {
        self.function_with(f, &|_| None, input)
    }

    /// [`Self::function`], where `known` gives the value of a variable that the shift constants
    /// fix. A table is cut down by those values first, and `input` is asked only for the
    /// variables the rest of it reads: the data input of a multiplexer whose select the
    /// constants fix is not encoded, so its cone is not part of the link.
    fn function_with(
        &mut self,
        f: &Function,
        known: &dyn Fn(&FnVar) -> Option<bool>,
        input: &mut impl FnMut(&mut Self, &FnVar) -> Lit,
    ) -> Option<Lit> {
        match f {
            Function::TruthTable { vars, bits } if vars.len() <= 6 => {
                let kn: Vec<Option<bool>> = vars.iter().map(known).collect();
                let read = read_vars(&kn, *bits);
                let ins: Vec<Lit> = vars
                    .iter()
                    .enumerate()
                    .map(|(j, v)| match kn[j] {
                        Some(true) => self.t,
                        Some(false) => !self.t,
                        // Not read under the constants: any value gives the same output.
                        None if !read[j] => self.t,
                        None => input(self, v),
                    })
                    .collect();
                if let Some(l) = self.reduce(&ins, *bits) {
                    return Some(l);
                }
                let o = self.fresh();
                for row in 0..(1usize << ins.len()) {
                    let mut clause: Vec<Lit> = ins
                        .iter()
                        .enumerate()
                        .map(|(j, &l)| if row >> j & 1 == 1 { !l } else { l })
                        .collect();
                    clause.push(if bits >> row & 1 == 1 { o } else { !o });
                    self.s.add_clause(&clause);
                }
                Some(o)
            }
            Function::TruthTable { .. } => None,
            Function::Aig(a) => Some(self.aig(a, input)),
        }
    }

    /// The table over `ins` with the constant inputs and the repeated literals folded in: the
    /// constant, or one of the literals or its complement, when the table is one of them. This
    /// keeps a link that the constants resolve free of clauses.
    fn reduce(&self, ins: &[Lit], bits: u64) -> Option<Lit> {
        let mut vars: Vec<Lit> = Vec::new();
        let mut at: Vec<Result<bool, usize>> = Vec::new();
        for &l in ins {
            if l == self.t {
                at.push(Ok(true));
            } else if l == !self.t {
                at.push(Ok(false));
            } else {
                let j = vars.iter().position(|&v| v == l).unwrap_or_else(|| {
                    vars.push(l);
                    vars.len() - 1
                });
                at.push(Err(j));
            }
        }
        let rows = 1usize << vars.len();
        let table: Vec<bool> = (0..rows)
            .map(|a| {
                let mut row = 0usize;
                for (i, x) in at.iter().enumerate() {
                    let v = match x {
                        Ok(b) => *b,
                        Err(j) => a >> j & 1 == 1,
                    };
                    row |= usize::from(v) << i;
                }
                bits >> row & 1 == 1
            })
            .collect();
        if table.iter().all(|&b| b) {
            return Some(self.t);
        }
        if table.iter().all(|&b| !b) {
            return Some(!self.t);
        }
        (0..vars.len()).find_map(|j| {
            if (0..rows).all(|a| table[a] == (a >> j & 1 == 1)) {
                Some(vars[j])
            } else if (0..rows).all(|a| table[a] != (a >> j & 1 == 1)) {
                Some(!vars[j])
            } else {
                None
            }
        })
    }

    fn aig(&mut self, a: &Aig, input: &mut impl FnMut(&mut Self, &FnVar) -> Lit) -> Lit {
        let mut node: Vec<Lit> = Vec::with_capacity(1 + a.vars.len() + a.ands.len());
        node.push(!self.t);
        for v in &a.vars {
            let l = input(self, v);
            node.push(l);
        }
        let mut bad = false;
        let lit = |node: &[Lit], l: u32, fallback: Lit, bad: &mut bool| -> Lit {
            let n = node.get((l >> 1) as usize).copied().unwrap_or_else(|| {
                *bad = true;
                fallback
            });
            if l & 1 == 1 { !n } else { n }
        };
        for [x, y] in &a.ands {
            let (lx, ly) = (
                lit(&node, *x, self.t, &mut bad),
                lit(&node, *y, self.t, &mut bad),
            );
            let o = self.and(lx, ly);
            node.push(o);
        }
        let out = lit(&node, a.output, self.t, &mut bad);
        if bad {
            self.stop("a cell function names a node it does not have");
        }
        out
    }

    /// The literal of the net at local index `ix` of module row `mi`.
    fn net(&mut self, mi: usize, ix: usize, depth: u32) -> Lit {
        if let Some(&l) = self.memo.get(&(mi, ix)) {
            return l;
        }
        let l = match self.vals.get(mi, ix).known() {
            Some(true) => self.t,
            Some(false) => !self.t,
            None => self.driven(mi, ix, depth),
        };
        self.memo.insert((mi, ix), l);
        l
    }

    fn driven(&mut self, mi: usize, ix: usize, depth: u32) -> Lit {
        if depth >= MAX_DEPTH {
            self.stop("the cone is deeper than the limit");
            return self.fresh();
        }
        let m = self.m;
        let md = &m.mods[mi];
        match md.driver[ix] {
            Drv::Port(p) => match md.parent {
                None => self.fresh(),
                Some((pm, inst)) => {
                    if md.instances > 1 {
                        self.stop("a module with several instances");
                        return self.fresh();
                    }
                    let key = (
                        m.d.ports.name.get(p.raw()).raw(),
                        *m.d.ports.bit.get(p.raw()),
                    );
                    let up = m
                        .pin_by_key(inst, key)
                        .and_then(|pin| m.pin_net(pin))
                        .and_then(|n| m.mods[pm].net_ix(n));
                    match up {
                        Some(u) => self.net(pm, u, depth + 1),
                        None => self.fresh(),
                    }
                }
            },
            Drv::Child { pin, inst } => {
                let Some(c) = m.child_of(inst) else {
                    return self.fresh();
                };
                if m.mods[c].instances > 1 {
                    self.stop("a module with several instances");
                    return self.fresh();
                }
                let down = m.mods[c]
                    .port_by_key(m.pin_key(pin))
                    .and_then(|p| m.d.ports.net_of(p))
                    .and_then(|n| m.mods[c].net_ix(n));
                match down {
                    Some(d) => self.net(c, d, depth + 1),
                    None => self.fresh(),
                }
            }
            Drv::Cell { inst, ix: pix, .. } => self.cell_out(mi, inst, usize::from(pix), depth),
            Drv::None | Drv::Multi => self.fresh(),
        }
    }

    /// The literals of the nets on the pins of `inst`, by master pin index.
    fn pin_nets(&self, mi: usize, inst: InstId, master: &Master) -> Vec<Option<usize>> {
        self.m
            .pin_map(inst, master)
            .iter()
            .map(|p| {
                p.and_then(|p| self.m.pin_net(p))
                    .and_then(|n| self.m.mods[mi].net_ix(n))
            })
            .collect()
    }

    fn cell_out(&mut self, mi: usize, inst: InstId, pix: usize, depth: u32) -> Lit {
        let Some(master) = self.m.master(inst) else {
            return self.fresh();
        };
        let mp = &master.pins[pix];
        let (Some(f), None) = (&mp.function, &mp.three_state) else {
            return self.fresh();
        };
        if master.seq.is_some() {
            let s = self.state(inst);
            return self
                .function(f, &mut |enc, v| match v {
                    FnVar::State(0) => s,
                    FnVar::State(_) => !s,
                    FnVar::Pin(_) => enc.fresh(),
                })
                .unwrap_or_else(|| self.fresh());
        }
        if master.class != MasterClass::Core {
            return self.fresh();
        }
        if self.cells >= MAX_CELLS {
            self.stop("the cone has more cells than the limit");
            return self.fresh();
        }
        self.cells += 1;
        let nets = self.pin_nets(mi, inst, master);
        let known = known_pins(self.vals, mi, &nets);
        let o = self.function_with(f, &known, &mut |enc, v| match v {
            FnVar::Pin(p) => match nets.get(usize::from(*p)).copied().flatten() {
                Some(n) => enc.net(mi, n, depth + 1),
                None => enc.fresh(),
            },
            FnVar::State(_) => enc.fresh(),
        });
        if let Some(o) = o {
            o
        } else {
            self.stop("a cell function with more than 6 variables");
            self.fresh()
        }
    }

    /// The literal of the net on `pin`.
    fn pin_lit(&mut self, pin: PinId) -> Result<Lit, String> {
        let d = self.m.d;
        if pin.raw() == GONE || pin.raw() >= d.pins.len() || !*d.pins.alive.get(pin.raw()) {
            return Err("a scan pin of the record is gone".to_owned());
        }
        let inst = *d.pins.inst.get(pin.raw());
        if !d.insts.is_alive(inst) {
            return Err("a cell of the record is gone".to_owned());
        }
        let Some(mi) = self.m.row_of(*d.insts.parent.get(inst.raw())) else {
            return Err("the cell is in a module the top does not reach".to_owned());
        };
        let Some(ix) = self.m.pin_net(pin).and_then(|n| self.m.mods[mi].net_ix(n)) else {
            return Err("a scan pin of the record is not connected".to_owned());
        };
        Ok(self.net(mi, ix, 0))
    }

    /// The literal of the net of a port of the top module.
    fn port_lit(&mut self, port: PortId) -> Result<Lit, String> {
        let d = self.m.d;
        if port.raw() == GONE || port.raw() >= d.ports.len() || !d.ports.is_alive(port) {
            return Err("a port of the record is gone".to_owned());
        }
        let Some(mi) = self.m.row_of(*d.ports.module.get(port.raw())) else {
            return Err("the port is not on a module the top reaches".to_owned());
        };
        let Some(ix) = d.ports.net_of(port).and_then(|n| self.m.mods[mi].net_ix(n)) else {
            return Err("a port of the record is not connected".to_owned());
        };
        Ok(self.net(mi, ix, 0))
    }

    /// The next state of the flop `inst`, from the function of its master.
    fn next_state(&mut self, inst: InstId) -> Result<Lit, String> {
        let d = self.m.d;
        let Some(master) = self.m.master(inst) else {
            return Err("the cell is no library cell".to_owned());
        };
        let Some(seq) = master.seq.as_ref().filter(|s| s.kind == SeqKind::Flop) else {
            return Err("the cell is no flop".to_owned());
        };
        let Some(f) = &seq.next_state else {
            return Err("the library gives the flop no next state function".to_owned());
        };
        let Some(mi) = self.m.row_of(*d.insts.parent.get(inst.raw())) else {
            return Err("the cell is in a module the top does not reach".to_owned());
        };
        let nets = self.pin_nets(mi, inst, master);
        let s = self.state(inst);
        let known = known_pins(self.vals, mi, &nets);
        self.function_with(f, &known, &mut |enc, v| match v {
            FnVar::Pin(p) => match nets.get(usize::from(*p)).copied().flatten() {
                Some(n) => enc.net(mi, n, 0),
                None => enc.fresh(),
            },
            FnVar::State(0) => s,
            FnVar::State(_) => !s,
        })
        .ok_or_else(|| "the next state function has more than 6 variables".to_owned())
    }

    /// The value at `so` after a clock edge when the flop stores `ns`: the function of the pin
    /// over the state, or for a scan cell without one the role of the pin.
    fn so_after(&mut self, cell: InstId, so: PinId, ns: Lit) -> Result<Lit, String> {
        let d = self.m.d;
        if so.raw() == GONE || so.raw() >= d.pins.len() || !*d.pins.alive.get(so.raw()) {
            return Err("the scan out pin of the record is gone".to_owned());
        }
        let inst = *d.pins.inst.get(so.raw());
        if inst != cell {
            return Err("the scan out pin of the record is not a pin of the cell".to_owned());
        }
        let Some(master) = self.m.master(inst) else {
            return Err("the scan out pin is on no library cell".to_owned());
        };
        let name = d.name(*d.pins.port.get(so.raw()));
        let Ok(ix) = master.pins.binary_search_by(|p| p.name.as_str().cmp(name)) else {
            return Err(format!("the cell has no pin `{name}`"));
        };
        if let Some(f) = &master.pins[ix].function {
            return self
                .function(f, &mut |enc, v| match v {
                    FnVar::State(0) => ns,
                    FnVar::State(_) => !ns,
                    FnVar::Pin(_) => enc.fresh(),
                })
                .ok_or_else(|| "the scan out function has more than 6 variables".to_owned());
        }
        match master.seq.as_ref().and_then(|s| s.scan.as_ref()) {
            Some(r) if usize::from(r.scan_out) == ix => Ok(if r.inverted { !ns } else { ns }),
            _ => Err(format!(
                "the output `{name}` has no function and is not the scan out of a scan cell"
            )),
        }
    }

    /// Whether `a` and `b` can differ. `Err` is a solver error.
    fn differ(&mut self, a: Lit, b: Lit, conflicts: u64) -> Result<Diff, Diagnostic> {
        if a == b {
            return Ok(Diff::Same { solved: false });
        }
        let job = Job::new(None);
        let budget = Budget::conflicts(conflicts);
        let x = self.xor(a, b);
        let can = self.s.solve(&[x], budget, &job)?;
        Ok(match can {
            SatResult::Unsat(_) => Diff::Same { solved: true },
            SatResult::Exhausted => Diff::Open,
            SatResult::Sat(_) => {
                // Whether the two are complements: the link inverts.
                let ia = self.s.solve(&[!x], budget, &job)?;
                Diff::Differs {
                    inverted: matches!(ia, SatResult::Unsat(_)),
                }
            }
        })
    }
}

enum Diff {
    Same { solved: bool },
    Differs { inverted: bool },
    Open,
}

/// The value under the shift constants of each pin variable whose net (`nets`, by master pin
/// index, local to module row `mi`) the constants fix.
fn known_pins<'v>(
    vals: &'v Values,
    mi: usize,
    nets: &'v [Option<usize>],
) -> impl Fn(&FnVar) -> Option<bool> + 'v {
    move |v| match v {
        FnVar::Pin(p) => nets
            .get(usize::from(*p))
            .copied()
            .flatten()
            .and_then(|n| vals.get(mi, n).known()),
        FnVar::State(_) => None,
    }
}

/// Which variables of a table over `kn.len()` variables its output reads when the variables
/// with a value in `kn` have that value: flipping the variable changes the output in some row.
fn read_vars(kn: &[Option<bool>], bits: u64) -> Vec<bool> {
    let mut read = vec![false; kn.len()];
    let fits = |row: usize| {
        kn.iter()
            .enumerate()
            .all(|(j, k)| k.is_none_or(|b| (row >> j & 1 == 1) == b))
    };
    for row in (0..(1usize << kn.len())).filter(|&r| fits(r)) {
        for (j, r) in read.iter_mut().enumerate() {
            if kn[j].is_none() && (bits >> row & 1) != (bits >> (row ^ (1 << j)) & 1) {
                *r = true;
            }
        }
    }
    read
}

/// Proves the link `u`.
#[allow(clippy::too_many_lines, reason = "the two parts of one link in order")]
fn prove_unit(
    m: &Model<'_>,
    vals: &Values,
    rec: &ScanRecord,
    u: &Unit,
    conflicts: u64,
) -> Result<Outcome, Diagnostic> {
    let c = &rec.chains[u.chain];
    let n = c.cells.len();
    let mut p = Prover::new(m, vals);
    let mut solved = false;
    // Part 1: the data of the previous cell reaches this side.
    let side = |p: &mut Prover<'_, '_>| -> Result<(Lit, Lit, &'static str), String> {
        let end = |e: ScanEnd| match e {
            ScanEnd::Port(x) | ScanEnd::SharedPort { port: x, .. } => x,
        };
        let so_prev =
            |p: &mut Prover<'_, '_>| -> Result<Lit, String> { p.pin_lit(c.cells[u.pos - 1].so) };
        if u.pos == 0 {
            let a = p.pin_lit(c.cells[0].si).or_else(|e| {
                if n == 0 {
                    p.port_lit(end(c.scan_out))
                } else {
                    Err(e)
                }
            })?;
            let b = p.port_lit(end(c.scan_in))?;
            Ok((
                a,
                b,
                "the scan in port does not reach the scan in pin of the first cell",
            ))
        } else if u.pos == n {
            let a = p.port_lit(end(c.scan_out))?;
            let b = so_prev(p)?;
            Ok((
                a,
                b,
                "the scan out port does not carry the scan out pin of the last cell",
            ))
        } else {
            let a = p.pin_lit(c.cells[u.pos].si)?;
            let b = so_prev(p)?;
            Ok((
                a,
                b,
                "the scan in pin does not carry the scan out pin of the previous cell",
            ))
        }
    };
    let (a, b, text) = match side(&mut p) {
        Ok(x) => x,
        Err(why) => return Ok(Outcome::Refuted(Part::Data, why)),
    };
    if let Some(why) = p.cut.take()
        && a != b
    {
        return Ok(Outcome::Undecided(why));
    }
    match p.differ(a, b, conflicts)? {
        Diff::Same { solved: s } => solved |= s,
        Diff::Open => return Ok(Outcome::Undecided("the budget ran out".to_owned())),
        Diff::Differs { inverted } => {
            let why = if inverted {
                format!("{text}: the value arrives inverted")
            } else {
                text.to_owned()
            };
            return Ok(Outcome::Refuted(Part::Data, why));
        }
    }
    if u.pos >= n {
        return Ok(Outcome::Proved { solved });
    }
    // Part 2: the cell stores the value at its scan in pin, and its scan out pin shows it with
    // the recorded inversion.
    let cell = &c.cells[u.pos];
    let part = |p: &mut Prover<'_, '_>| -> Result<(Lit, Lit), String> {
        if cell.inst.raw() == GONE || cell.inst.raw() >= m.d.insts.len() {
            return Err("the cell is gone".to_owned());
        }
        let ns = p.next_state(cell.inst)?;
        let after = p.so_after(cell.inst, cell.so, ns)?;
        let si = p.pin_lit(cell.si)?;
        let want = if cell.inverted { !si } else { si };
        Ok((after, want))
    };
    let (after, want) = match part(&mut p) {
        Ok(x) => x,
        // What the library cannot say is open; any other failure (no flop, no such pin, a scan
        // out pin on another cell, a pin without a function) is a broken chain.
        Err(why)
            if why.contains("no next state function") || why.contains("more than 6 variables") =>
        {
            return Ok(Outcome::Undecided(why));
        }
        Err(why) => return Ok(Outcome::Refuted(Part::Cell, why)),
    };
    if let Some(why) = p.cut.take()
        && after != want
    {
        return Ok(Outcome::Undecided(why));
    }
    match p.differ(after, want, conflicts)? {
        Diff::Same { solved: s } => solved |= s,
        Diff::Open => return Ok(Outcome::Undecided("the budget ran out".to_owned())),
        Diff::Differs { inverted } => {
            let why = format!(
                "the scan out pin after a clock edge shows the scan in pin {} while the record says {}",
                if inverted {
                    "inverted"
                } else {
                    "in another way"
                },
                if cell.inverted {
                    "inverted"
                } else {
                    "not inverted"
                },
            );
            return Ok(Outcome::Refuted(Part::Cell, why));
        }
    }
    Ok(Outcome::Proved { solved })
}
