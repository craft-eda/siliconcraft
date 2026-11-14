//! The area cover: library cells that implement a module's logic for minimum area.
//!
//! Every demanded literal (a module output, a register pin, a cell or instance input, a
//! tri-state pin: the outputs of `sc_check::comb_cut`) is implemented by a cell, a wire or an
//! inverter. A node has two phases, the node and its complement, and each phase is chosen on
//! its own (Rudell89):
//!
//! - a cut of the node whose function matches a cell implements the phase that the match gives
//!   (`Match::out_neg`), with an inverter on every leaf the match needs negated;
//! - the other phase is that cell plus one inverter, whichever is cheaper than a cell of its
//!   own. A node needed in both phases has one inverter, never two.
//!   When both phases are used and one is the inverter of the other, the exact passes also try
//!   the swap of the two (`State::swap`): the cell for the inverter phase and an inverter on it
//!   for the other, priced together by reference counts.
//!
//! The cover is found in three passes. The first minimises area flow (the area of the cell plus
//! the flow of its leaves divided by their estimated uses) from the inputs to the outputs
//! (Manohararajah06). Each of the two next passes replaces the implementation of every used
//! node by the one that adds the least exact area, counting the cells that only it uses
//! (reference counting, the exact local area of (Mishchenko07)). A node keeps its choice unless
//! another is cheaper, so a pass never increases the area.
//!
//! Three kinds of cut need no cell, and a cut is reduced to the leaves its function depends on
//! before it is matched:
//!
//! - a constant stays a constant: a consumer reads `Lit::FALSE` or `Lit::TRUE` as it would an
//!   RTL constant, and the tie cells come later from `synth.insert_ties`;
//! - a function of one leaf is a wire to that leaf, or to its complement (an inverter, shared
//!   with the other users of that phase);
//! - a node whose cuts all match no cell makes the cover fail: `SYN0405` (`SYN0407` when all
//!   are special-purpose) when only cells that may not be chosen would cover it, `SYN0401` when
//!   no cell at all would. `SYN0408` when a node reads a node that has no implementation yet
//!   (cuts that do not belong to the IR).

#![allow(
    clippy::cast_possible_truncation,
    clippy::expect_used,
    reason = "a module has fewer than MAX_NODES nodes, a cut has at most six leaves, and every node a lookup asks for is in the sorted ID list that the cuts and the demands built"
)]

use std::collections::BTreeMap;

use sc_api::diag::Diagnostic;
use sc_api::live::{Live, PhaseGuard};
use sc_bit::{BModuleId, BitIr, Lit, NodeId};
use sc_check::comb_cut;
use sc_core::id::LibCellId;

use super::cost::{CostKind, CostModel, Site};
use super::cuts::{Cut, Cuts};
use super::delay::{
    FS_INF, Fs, Loads, MatchDelay, ModuleTimes, add, node_load, sink_pins, sinks_of, sub,
};
use super::engine::{CoverInput, CoverResult, EngineStats};
use super::multi::Group;
use crate::codes::{SYN0401, SYN0405, SYN0407, SYN0408, SYN0411, SYN0413};
use crate::matchlib::{Excluded, FlopTwin, Match, MatchLib, Reason};
use crate::timing::WireModel;

/// One cell of the cover.
///
/// A cell has one output, or several (a full or half adder): each output that a signal reads is
/// a root, and the outputs are the output pins of the master in pin order, counted from 0
/// (`out`). An output that nothing reads is not a root and stays unconnected in the netlist.
///
/// A literal may be driven by several copies of a gate (a duplicated gate: each copy has the
/// same cell and function and its own readers). A copy is named by its root literal and its
/// `copy` number, counted from 0; the cover lists the gates ascending by (root, copy). A
/// consumer that names no copy reads copy 0: output ports, registers, tri-state cells and the
/// demands of the cover. A gate reads copy 0 of an input unless `input_copies` says otherwise.
#[derive(Clone, Debug, PartialEq)]
pub struct Gate {
    /// The literal that the first connected output of the cell carries: `Lit::new(n, false)` is
    /// the node `n`, `Lit::new(n, true)` its complement.
    pub root: Lit,
    /// The cell.
    pub cell: LibCellId,
    /// The literals that feed the cell, one per input pin, in master pin order. Each is the
    /// literal of a signal that is a module source or the root of another gate; wires are
    /// already followed.
    pub inputs: Vec<Lit>,
    /// The position of the output of `root` among the output pins of the master, in pin order.
    /// 0 for a cell with one output.
    pub root_out: u8,
    /// The other connected outputs: position among the output pins of the master (ascending,
    /// each above `root_out`) and the literal. Empty for a cell with one output; no allocation.
    pub partners: Vec<(u8, Lit)>,
    /// The copy of the root that this gate is, counted from 0. All outputs of a cell with
    /// several outputs are of this copy.
    pub copy: u16,
    /// The copy of the driver of each input, one per input: input `i` reads copy
    /// `input_copies[i]` of the gate that drives `inputs[i]`. Empty: every input reads copy 0
    /// (a cover without copies, no allocation). A copy of a literal that no gate drives
    /// is a source: only copy 0 exists.
    pub input_copies: Vec<u16>,
}

impl Gate {
    /// A gate of a cell with one output.
    #[must_use]
    pub fn single(root: Lit, cell: LibCellId, inputs: Vec<Lit>) -> Gate {
        Gate {
            root,
            cell,
            inputs,
            root_out: 0,
            partners: Vec::new(),
            copy: 0,
            input_copies: Vec::new(),
        }
    }

    /// The copy of the driver of input `i` that this gate reads: 0 without `input_copies`.
    /// With `input_copies` of another length than `inputs` the writer refuses the gate
    /// (`SYN0538`); a position past the end names copy `u16::MAX`, which no gate drives, so a
    /// lookup fails and never reads copy 0 by mistake.
    #[must_use]
    pub fn input_copy(&self, i: usize) -> u16 {
        if self.input_copies.is_empty() {
            0
        } else {
            self.input_copies.get(i).copied().unwrap_or(u16::MAX)
        }
    }

    /// The connected outputs as (position among the output pins, literal), ascending by
    /// position.
    pub fn outputs(&self) -> impl Iterator<Item = (u8, Lit)> + '_ {
        std::iter::once((self.root_out, self.root)).chain(self.partners.iter().copied())
    }

    /// The literals of the connected outputs, in output order.
    pub fn roots(&self) -> impl Iterator<Item = Lit> + '_ {
        self.outputs().map(|o| o.1)
    }

    /// The root that decides the group: the one of the node that comes last in the node order
    /// (the highest node ID). The cell takes the region tag of that node.
    #[must_use]
    pub fn deciding_root(&self) -> Lit {
        self.roots()
            .max_by_key(|l| l.node().raw())
            .unwrap_or(self.root)
    }

    /// The origin of the cell: the origin of the root of its cut. A cell with several roots
    /// takes the origin of the deciding root.
    #[must_use]
    pub fn origin(&self, ir: &BitIr) -> u32 {
        ir.node_origin(self.deciding_root().node())
    }
}

/// The complement of a flop that the second output of its twin cell drives, in place of an
/// inverter on the flop output.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct FlopComplement {
    /// The literal of the complement: the node of the flop, negated.
    pub lit: Lit,
    /// The twin cell, which replaces the cell of the flop.
    pub twin: LibCellId,
    /// The output of the twin that carries the complement, an index in its `Master::pins`.
    pub qn_pin: u16,
}

/// The cover of one module.
///
/// A constant is no cell: a consumer that reads `Lit::FALSE` or `Lit::TRUE`, directly or
/// through [`Cover::driver`], is driven by the constant, and the tie cells are placed by
/// `synth.insert_ties` after mapping.
#[derive(Clone, Debug, PartialEq)]
pub struct Cover {
    /// The cells, ascending by (`root`, `copy`) (a cell with several outputs stands at its
    /// first root). A root appears once for each of its copies, in all cells together; a
    /// mapper that makes no copies has copy 0 only.
    pub gates: Vec<Gate>,
    /// The wires: a literal of a node that is implemented by a plain connection, and the
    /// literal of the signal it is connected to. Ascending by the first literal. See
    /// [`Cover::driver`].
    pub wires: Vec<(Lit, Lit)>,
    /// The complements of flop sources that the second output of the flop's twin cell
    /// carries (`CoverInput::flop_qn`): no gate drives them, the writer puts the twin cell in
    /// place of the flop. Ascending by literal.
    pub flop_qn: Vec<FlopComplement>,
    /// The total cell area in square microns: the cells of `gates`, from the Liberty areas
    /// whatever cost model chose them.
    pub area: f64,
    /// The objective of the cost model after each pass: the area-flow pass first, then each
    /// exact pass (the cell area for the model `area`).
    pub objective_passes: Vec<f64>,
    /// The times of a cover made by [`cover_timed`]; `None` for an area cover.
    pub timing: Option<CoverTiming>,
}

/// The times of a cover made by [`cover_timed`], in femtoseconds.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CoverTiming {
    /// The arrival of each demanded literal in the final cover, in the order of the demands
    /// (a literal demanded twice appears twice).
    pub arrival: Vec<(Lit, Fs)>,
    /// The required time each demand was held to: its required time from the module times, or
    /// its pass-D arrival when that was later (relaxed), or with [`Relax::Worst`] the worst
    /// pass-D arrival of the module when a demand missed; [`FS_INF`] when unconstrained.
    pub required: Vec<(Lit, Fs)>,
    /// The demands whose pass-D arrival was later than their required time (relaxed).
    pub relaxed: u32,
    /// Of the missed demands, the one of the latest pass-D arrival: that arrival and its own
    /// required time. `(0, 0)` without a miss.
    pub latest_miss: (Fs, Fs),
    /// The latest arrival of a demand after pass D, and after each later pass.
    pub worst: Vec<Fs>,
}

/// What [`cover_timed`] reads besides the cuts and the library.
#[derive(Clone, Copy)]
pub struct Timed<'a> {
    /// The delay of a match.
    pub model: &'a dyn MatchDelay,
    /// The wire model of the structural load.
    pub wire: &'a dyn WireModel,
    /// The arrivals at the inputs and the required times of the outputs of the module.
    pub times: &'a ModuleTimes,
    /// The capacitance in fF of the sink of each demand, by position (`netlist::demand_caps`);
    /// `None` prices every demand at [`MatchDelay::c_ref_ff`].
    pub sink_caps: Option<&'a [f64]>,
    /// The loads of the nets estimated from an earlier cover of the module (`map.load_rounds`):
    /// a phase with an estimate takes it in place of the structural load of its node, with the
    /// wire capacitance of the structural shape added. `None`: every phase has the structural
    /// load.
    pub loads: Option<&'a Loads>,
    /// How the outputs that pass D cannot meet are relaxed.
    pub relax: Relax,
}

/// How [`cover_timed`] relaxes the outputs whose pass-D arrival misses their required time.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Relax {
    /// Each missed output is relaxed to its own pass-D arrival (`map.relax = per_output`).
    #[default]
    PerOutput,
    /// When an output is missed, every output is relaxed to at least the worst pass-D arrival
    /// of the module (`map.relax = worst`); an output with a later required time keeps it.
    Worst,
}

impl Cover {
    /// The literal of the signal that carries `l`: `l` itself, or the target of its wire.
    /// Consumers of the module (ports, registers, cells) are connected to the driver of the
    /// literal they read.
    #[must_use]
    pub fn driver(&self, l: Lit) -> Lit {
        self.wires
            .binary_search_by_key(&l.raw(), |w| w.0.raw())
            .map_or(l, |i| self.wires[i].1)
    }
}

/// The area cover of module `m` with one area-flow pass and two exact passes.
///
/// `cuts` are the priority cuts of `m` (use `enumerate_priced` for the area flow to rank them
/// by cell area).
///
/// # Errors
/// `SYN0405` (`SYN0407` when all are special-purpose cells) when only cells that may not be
/// chosen cover a node, `SYN0401` when no cell covers it.
pub fn cover(ir: &BitIr, m: BModuleId, cuts: &Cuts, lib: &MatchLib) -> Result<Cover, Diagnostic> {
    cover_passes(ir, m, cuts, lib, 2)
}

/// As [`cover`], with `exact` exact passes after the area-flow pass.
///
/// # Errors
/// As [`cover`].
pub fn cover_passes(
    ir: &BitIr,
    m: BModuleId,
    cuts: &Cuts,
    lib: &MatchLib,
    exact: u8,
) -> Result<Cover, Diagnostic> {
    let demands: Vec<Lit> = comb_cut(ir, m).outputs.iter().map(|o| o.1).collect();
    cover_demands(ir, m, cuts, lib, exact, &demands)
}

/// As [`cover_passes`], for the literals in `demands` instead of the outputs of `comb_cut`.
/// The caller lists every literal the module reads, for example `SeqMap::demands` after
/// `map_seq`, which replaces the control literals of the sequential elements by the literals
/// that drive the pins of their cells.
///
/// # Errors
/// As [`cover`].
pub fn cover_demands(
    ir: &BitIr,
    m: BModuleId,
    cuts: &Cuts,
    lib: &MatchLib,
    exact: u8,
    demands: &[Lit],
) -> Result<Cover, Diagnostic> {
    cover_groups(ir, m, cuts, lib, exact, demands, &[])
}

/// As [`cover_demands`], with cells that have several outputs: each [`Group`] is a candidate for
/// both of its roots, and the cover charges its cell once.
///
/// A group has a reference count and a table entry of its own. It is referenced by every used
/// (node, phase) that it implements; the cell area and the references to its leaves are taken
/// when the count goes from 0 to 1 and released when it goes from 1 to 0. The area-flow pass
/// gives each root its share of the group (its estimated uses over the uses of both roots). In an
/// exact pass the root that comes later in the visit order decides the group: the cover is
/// priced for the groups as they are (keep), with each used root on its best alternative (drop,
/// the roots priced together), and with each used root on the group (take), and the cheapest
/// wins (a change needs more than 1e-9 um2). A group with one output used is a candidate; the
/// open output stays unconnected. A node is a root of at most one group (the caller's
/// [`select`](super::multi::select)); a group that breaks this is left out.
///
/// # Errors
/// As [`cover`].
pub fn cover_groups(
    ir: &BitIr,
    m: BModuleId,
    cuts: &Cuts,
    lib: &MatchLib,
    exact: u8,
    demands: &[Lit],
    groups: &[Group],
) -> Result<Cover, Diagnostic> {
    cover_groups_counted(ir, m, cuts, lib, exact, demands, groups).map(|c| c.0)
}

/// As [`cover_groups`], and the number of groups that the last exact pass found to cost exactly
/// as much as their alternative (a tie within 1e-9 um2, which keeps the alternative).
///
/// # Errors
/// As [`cover`].
pub fn cover_groups_counted(
    ir: &BitIr,
    m: BModuleId,
    cuts: &Cuts,
    lib: &MatchLib,
    exact: u8,
    demands: &[Lit],
    groups: &[Group],
) -> Result<(Cover, u64), Diagnostic> {
    let input = CoverInput {
        ir,
        module: m,
        cuts,
        lib,
        demands,
        groups,
        exact,
        flop_qn: &[],
        timed: None,
        live: None,
    };
    let r = CostKind::Area.mapper(lib).cover(&input)?;
    Ok((r.cover, r.stats.ties))
}

/// The phase `name` of the step when the cover is timed (`CoverInput::live`).
pub(super) fn phase(live: Option<&Live>, name: &'static str) -> Option<PhaseGuard> {
    live.map(|l| l.phase(name))
}

/// The phase of each exact pass (the area cover runs two); a later pass would share the last.
pub(super) const EXACT_PHASES: [&str; 2] = ["exact_1", "exact_2"];

/// The area cover of the engine (`AreaFlowEngine`) with the prices of `cost`.
pub(super) fn area_cover(
    input: &CoverInput<'_>,
    cost: &dyn CostModel,
) -> Result<CoverResult, Diagnostic> {
    let CoverInput {
        ir,
        module: m,
        cuts,
        lib,
        demands,
        groups,
        exact,
        flop_qn,
        live,
        ..
    } = *input;
    let mut st = {
        let _p = phase(live, "candidates");
        State::new(ir, cuts, lib, demands, groups, flop_qn, cost)
    };
    {
        let _p = phase(live, "flow");
        st.flow();
    }
    if let Some(d) = demands
        .iter()
        .find(|d| !st.ok[st.loc(d.node().raw())][usize::from(d.is_compl())])
    {
        return Err(st.explain(ir, m, cuts, lib, *d));
    }
    {
        let _p = phase(live, "references");
        st.select(demands);
    }
    let mut passes = vec![st.objective()];
    for i in 0..exact {
        let _p = phase(
            live,
            EXACT_PHASES[usize::from(i).min(EXACT_PHASES.len() - 1)],
        );
        st.exact();
        passes.push(st.objective());
    }
    let (gates, wires, flop_qn) = {
        let _p = phase(live, "emit");
        st.emit()
    };
    let cell_area = st.cell_area(lib);
    let objective = st.objective();
    let cover = Cover {
        gates,
        wires,
        flop_qn,
        area: cell_area,
        objective_passes: passes,
        timing: None,
    };
    Ok(CoverResult {
        cover,
        cell_area,
        objective,
        stats: EngineStats { ties: st.ties },
        notes: Vec::new(),
    })
}

/// The cover of `demands` for delay, then for area under required times: pass D chooses per
/// node and phase the candidate of least arrival (ties by area flow, then candidate order);
/// demands whose pass-D arrival misses their required time are relaxed (to their own arrival,
/// or to the worst arrival of the module, see [`Relax`]); required times
/// are propagated backwards over the chosen cover; then the area-flow pass and `exact` exact
/// passes choose only among candidates whose arrival meets the required time of their node,
/// with required times recomputed before each exact pass. After each pass a forward walk
/// checks every demand against its required time.
///
/// The arrival of a candidate is the latest over its leaves of the leaf arrival plus the pin
/// delay of the model ([`MatchDelay::pin_delay`]), plus the fanout delay of its root cell at
/// the node load ([`MatchDelay::fanout_delay`]) and the wire delay. The load of a node is
/// [`MatchDelay::c_ref_ff`] per fanin of a logic node plus the capacitance of the sink of each
/// of its demands ([`Timed::sink_caps`]), one `C_ref` without sinks, plus the wire
/// capacitance of the wire model for that shape. With [`Timed::loads`] a phase takes the load
/// estimated from an earlier cover in place of the pin part of that load. A cell with a pin the
/// model gives no delay for is no candidate.
///
/// # Errors
/// As [`cover`]; `SYN0411` when a demand misses its required time after a pass.
pub fn cover_timed(
    ir: &BitIr,
    m: BModuleId,
    cuts: &Cuts,
    lib: &MatchLib,
    exact: u8,
    demands: &[Lit],
    timed: &Timed<'_>,
) -> Result<Cover, Diagnostic> {
    cover_timed_groups(ir, m, cuts, lib, exact, demands, timed, &[])
}

/// As [`cover_timed`], with cells that have several outputs: each [`Group`] is a candidate for
/// both of its roots, as in [`cover_groups`], and the cell is charged once.
///
/// The arrival of a root on a group is the latest over the inputs the root's function depends on
/// of the leaf arrival plus the delay of the arc from that input pin to the output pin
/// ([`MatchDelay::arc_delay`]), plus the fanout delay of the cell at the load of the root. A
/// root reads the group only through its own output, so the arrival of one root does not depend
/// on the other root. Pass D gives each root the candidate of least arrival, the group
/// included, so a root takes the group only when the group arrives no later than its best cell
/// and the partner is not made later. The area-flow pass takes the group for a root only where
/// that root meets its required time. In an exact pass the group is decided at its later root as
/// in the area cover (keep, drop, take), and a change is taken only when every used root meets
/// its required time with it and the earlier root, whose readers the pass has visited already,
/// is not later than it was. A group whose cell has no delay for an arc that a root depends on
/// is no candidate.
///
/// # Errors
/// As [`cover_timed`].
#[allow(
    clippy::too_many_arguments,
    reason = "the arguments of cover_timed and the groups"
)]
pub fn cover_timed_groups(
    ir: &BitIr,
    m: BModuleId,
    cuts: &Cuts,
    lib: &MatchLib,
    exact: u8,
    demands: &[Lit],
    timed: &Timed<'_>,
    groups: &[Group],
) -> Result<Cover, Diagnostic> {
    let input = CoverInput {
        ir,
        module: m,
        cuts,
        lib,
        demands,
        groups,
        exact,
        flop_qn: &[],
        timed: Some(timed),
        live: None,
    };
    Ok(CostKind::Area.mapper(lib).cover(&input)?.cover)
}

/// The delay cover of the engine (`AreaFlowEngine`) with the prices of `cost`.
pub(super) fn timed_cover(
    input: &CoverInput<'_>,
    timed: &Timed<'_>,
    cost: &dyn CostModel,
) -> Result<CoverResult, Diagnostic> {
    let CoverInput {
        ir,
        module: m,
        cuts,
        lib,
        demands,
        groups,
        exact,
        flop_qn,
        ..
    } = *input;
    let mut st = State::new(ir, cuts, lib, demands, groups, flop_qn, cost);
    let mut t = Clock::new(&st, ir, lib, demands, timed);
    st.flow_timed(&mut t, true);
    if let Some(d) = demands
        .iter()
        .find(|d| !st.ok[st.loc(d.node().raw())][usize::from(d.is_compl())])
    {
        let d = *d;
        st.flow();
        if st.ok[st.loc(d.node().raw())][usize::from(d.is_compl())] {
            return Err(st.no_delay(ir, m, &t, d));
        }
        return Err(st.explain(ir, m, cuts, lib, d));
    }
    st.select(demands);
    st.forward(&mut t);
    // Relax the demands that pass D cannot meet.
    let mut relaxed = 0;
    let mut latest_miss = (0, 0);
    let mut required = Vec::with_capacity(demands.len());
    let arrival = |d: &Lit| t.arr[st.loc(d.node().raw())][usize::from(d.is_compl())];
    let missed = demands
        .iter()
        .any(|d| arrival(d) > timed.times.required(*d));
    let floor = match timed.relax {
        Relax::Worst if missed => demands.iter().map(arrival).max().unwrap_or(0),
        _ => 0,
    };
    for d in demands {
        let a = arrival(d);
        let r = timed.times.required(*d);
        if a > r {
            relaxed += 1;
            latest_miss = latest_miss.max((a, r));
        }
        required.push((*d, r.max(a).max(floor)));
    }
    let mut worst = vec![st.worst(&t, demands)];
    st.backward(&mut t, &required);
    st.flow_timed(&mut t, false);
    st.select(demands);
    let mut passes = vec![st.objective()];
    st.forward(&mut t);
    st.check(ir, m, &t, &required, "the area-flow pass")?;
    worst.push(st.worst(&t, demands));
    for i in 0..exact {
        st.backward(&mut t, &required);
        st.exact_timed(&mut t);
        passes.push(st.objective());
        st.forward(&mut t);
        st.check(ir, m, &t, &required, &format!("exact pass {}", i + 1))?;
        worst.push(st.worst(&t, demands));
    }
    let (gates, wires, flop_qn) = st.emit();
    let arrival = demands
        .iter()
        .map(|d| (*d, t.arr[st.loc(d.node().raw())][usize::from(d.is_compl())]))
        .collect();
    let cell_area = st.cell_area(lib);
    let objective = st.objective();
    let cover = Cover {
        gates,
        wires,
        flop_qn,
        area: cell_area,
        objective_passes: passes,
        timing: Some(CoverTiming {
            arrival,
            required,
            relaxed,
            latest_miss,
            worst,
        }),
    };
    Ok(CoverResult {
        cover,
        cell_area,
        objective,
        stats: EngineStats { ties: st.ties },
        notes: Vec::new(),
    })
}

// ---- candidates -------------------------------------------------------------------------------

/// How a candidate implements a phase of a node.
#[derive(Clone, Copy, Debug)]
enum Kind {
    /// A library cell. It gives the node when `out_neg` is false and its complement when true.
    Gate { cell: LibCellId, out_neg: bool },
    /// A wire to `leaf`, complemented when `flip`. A constant is a wire to node 0.
    Alias { leaf: u32, flip: bool },
}

/// One way to implement a node: a reduced cut and a cell (or wire) for it, as
/// [`State::cand`] reads it from a [`Packed`].
#[derive(Clone, Copy, Debug)]
struct Cand {
    kind: Kind,
    len: u8,
    /// The literals that feed the cell, in master pin order. For a wire, the leaf.
    ins: [Lit; 6],
}

/// A [`Cand`] as the cover stores it: the leaves are positions in the cut of the node that it
/// was made from, and the cell an entry of `State::cells`, so a candidate takes 12 bytes and
/// not the 48 of a [`Cand`]. A node has tens of candidates.
#[derive(Clone, Copy, Debug)]
struct Packed {
    /// The entry of the cell in `State::cells`; 0 for a wire.
    cell: u32,
    /// Four bits per input, in master pin order: the position of its leaf in the cut (three
    /// bits), then whether it is negated. For a wire to a leaf, the position of the leaf.
    ins: u32,
    /// The position of the cut in the cuts of the node.
    cut: u16,
    /// The input count (bits 0 to 2), a wire (`WIRE`), the output negation of a cell or the
    /// complement of a wire (`NEG`), a wire to the constant (`CONST`).
    flags: u8,
}

impl Packed {
    const WIRE: u8 = 1 << 3;
    const NEG: u8 = 1 << 4;
    const CONST: u8 = 1 << 5;
}

const _: () = assert!(std::mem::size_of::<Packed>() == 12);

impl Cand {
    fn inputs(&self) -> &[Lit] {
        &self.ins[..usize::from(self.len)]
    }
}

/// What implements one phase of a node.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Imp {
    /// Nothing covers the phase.
    None,
    /// The node is a source and the phase is its signal.
    Source,
    /// An inverter on the other phase.
    Inv,
    /// Candidate `i` of the node.
    Cand(u32),
    /// An output of group `g` of `State::groups`.
    Group(u32),
}

/// A cut with the leaves its function does not depend on removed: the positions in the cut of
/// the leaves kept, and the function over them.
pub(super) fn reduce(c: &Cut) -> (Vec<usize>, u64) {
    let k = usize::from(c.size());
    let tt = c.tt();
    let depends = |i: usize| {
        (0..1usize << k)
            .filter(|r| r >> i & 1 == 0)
            .any(|r| tt >> r & 1 != tt >> (r | 1 << i) & 1)
    };
    let keep: Vec<usize> = (0..k).filter(|&i| depends(i)).collect();
    if keep.len() == k {
        return (keep, tt);
    }
    let mut t = 0u64;
    for r in 0..1usize << keep.len() {
        let row = keep
            .iter()
            .enumerate()
            .fold(0usize, |acc, (j, &i)| acc | (r >> j & 1) << i);
        t |= (tt >> row & 1) << r;
    }
    (keep, t)
}

// ---- the state --------------------------------------------------------------------------------

/// Every table is indexed by a dense local index, the position of the node in `ids`, so a module
/// costs memory in proportion to its own size and not to the size of the design. The local
/// order is the order of the node IDs. The candidates of all nodes are in one list.
struct State<'a> {
    inv_cell: LibCellId,
    /// The price of every cell, inverter and group, and the tie tolerance.
    cost: &'a dyn CostModel,
    /// The estimated number of uses of each node, fixed for the run (`State::estimate`).
    uses: Vec<f64>,
    /// The cuts the candidates were made from.
    cuts: &'a Cuts,
    /// The cells that the candidates name, in the order first seen.
    cells: Vec<LibCellId>,
    /// The IDs of the nodes the cover knows, ascending: those of the cuts and of the demands.
    ids: Vec<u32>,
    /// Logic nodes (local indices), fanins first.
    order: Vec<u32>,
    logic: Vec<bool>,
    /// Where the cuts of each logic node start in the list of all cuts (`Cuts::first`).
    first_cut: Vec<usize>,
    /// The candidates of the nodes, one after the other: those of node `n` are
    /// `cands[cand_at[n]..cand_at[n + 1]]`.
    cands: Vec<Packed>,
    cand_at: Vec<usize>,
    imp: Vec<[Imp; 2]>,
    ok: Vec<[bool; 2]>,
    af: Vec<[f64; 2]>,
    refs: Vec<[u32; 2]>,
    /// The groups (cells with several outputs), and the number of used (node, phase) pairs that
    /// each implements.
    groups: Vec<GInfo>,
    grefs: Vec<u32>,
    /// The group of each node, `NO_GROUP` for none (a node is a root of at most one group).
    group_at: Vec<u32>,
    /// The groups of the last exact pass that cost as much as their alternative.
    ties: u64,
    /// The flop sources whose complement can be the second output of a twin cell, as (local
    /// index, twin), ascending: a few entries, searched, so no table per node.
    qn: Vec<(usize, FlopTwin)>,
}

/// No group.
const NO_GROUP: u32 = u32::MAX;

/// A root of a group in local terms.
#[derive(Clone, Copy, Debug)]
struct GRoot {
    /// The local index of the node.
    node: u32,
    /// The phase of the node that the output carries.
    phase: u8,
    /// The position of the output among the output pins of the cell.
    pos: u8,
}

/// A group in local terms: the cell, its area, the literals that feed it in cell input order
/// and its two roots.
#[derive(Clone, Copy, Debug)]
struct GInfo {
    cell: LibCellId,
    len: u8,
    ins: [Lit; 6],
    roots: [GRoot; 2],
    /// The index in `roots` of the root that comes later in the visit order: it decides.
    late: u8,
}

const INF: f64 = f64::INFINITY;

impl<'a> State<'a> {
    fn new(
        ir: &BitIr,
        cuts: &'a Cuts,
        lib: &MatchLib,
        demands: &[Lit],
        groups: &[Group],
        flop_qn: &[(u32, FlopTwin)],
        cost: &'a dyn CostModel,
    ) -> State<'a> {
        let mut ids: Vec<u32> = cuts.known().to_vec();
        ids.extend(demands.iter().map(|d| d.node().raw()));
        ids.sort_unstable();
        ids.dedup();
        let n_nodes = ids.len();
        let inv_cell = lib.inverter().0;
        let mut st = State {
            inv_cell,
            cost,
            uses: Vec::new(),
            cuts,
            cells: Vec::new(),
            ids,
            order: Vec::new(),
            logic: vec![false; n_nodes],
            first_cut: vec![0; n_nodes],
            cands: Vec::new(),
            cand_at: Vec::with_capacity(n_nodes + 1),
            imp: vec![[Imp::None; 2]; n_nodes],
            ok: vec![[false; 2]; n_nodes],
            af: vec![[INF; 2]; n_nodes],
            refs: vec![[0; 2]; n_nodes],
            groups: Vec::new(),
            grefs: Vec::new(),
            group_at: vec![NO_GROUP; n_nodes],
            ties: 0,
            qn: Vec::new(),
        };
        for &(node, twin) in flop_qn {
            if let Ok(i) = st.ids.binary_search(&node) {
                st.qn.push((i, twin));
            }
        }
        st.order = topological(ir, cuts)
            .into_iter()
            .map(|n| st.loc(n) as u32)
            .collect();
        for &n in &st.order {
            st.logic[n as usize] = true;
        }
        // The candidates in local order: those of a node do not depend on the order in which
        // the nodes are visited.
        let mut matcher: BTreeMap<(u8, u64), Vec<Match>> = BTreeMap::new();
        let mut cell_ix: BTreeMap<LibCellId, u32> = BTreeMap::new();
        let mut cells: Vec<LibCellId> = Vec::new();
        for n in 0..n_nodes {
            st.cand_at.push(st.cands.len());
            if !st.logic[n] {
                continue;
            }
            let node = st.node(n);
            st.first_cut[n] = cuts.first(node).expect("a logic node has cuts");
            let mut intern = |cell: LibCellId| {
                *cell_ix.entry(cell).or_insert_with(|| {
                    cells.push(cell);
                    (cells.len() - 1) as u32
                })
            };
            candidates(
                cuts.mappable(node),
                lib,
                &mut matcher,
                &mut intern,
                &mut st.cands,
            );
        }
        st.cand_at.push(st.cands.len());
        st.cands.shrink_to_fit();
        st.cells = cells;
        st.add_groups(lib, groups);
        st.uses = st.estimate(ir, demands);
        st
    }

    /// Enters `groups` in the table: those whose roots and leaves the cover knows and whose
    /// roots are logic nodes that no earlier group has taken.
    fn add_groups(&mut self, lib: &MatchLib, groups: &[Group]) {
        if groups.is_empty() {
            return;
        }
        let mut rank = vec![u32::MAX; self.ids.len()];
        for (i, &n) in self.order.iter().enumerate() {
            rank[n as usize] = i as u32;
        }
        for g in groups {
            let Some(cell) = lib.multi_cells().iter().find(|c| c.cell == g.cell) else {
                continue;
            };
            let pad = 3 - usize::from(g.size);
            let mut ins = [Lit::FALSE; 6];
            let mut known = true;
            for (i, slot) in ins.iter_mut().enumerate().take(usize::from(g.size)) {
                let leaf = g.leaves[pad + usize::from(g.perm[i])];
                known &= self.ids.binary_search(&leaf).is_ok();
                *slot = Lit::new(NodeId::new(leaf), g.in_neg >> i & 1 == 1);
            }
            let mut roots = [GRoot {
                node: 0,
                phase: 0,
                pos: 0,
            }; 2];
            for (slot, r) in roots.iter_mut().zip(&g.roots) {
                let (Ok(n), Some(pos)) = (
                    self.ids.binary_search(&r.node),
                    cell.outputs.iter().position(|o| o.pin == r.pin),
                ) else {
                    known = false;
                    break;
                };
                known &= self.logic[n] && self.group_at[n] == NO_GROUP;
                *slot = GRoot {
                    node: n as u32,
                    phase: u8::from(r.compl),
                    pos: pos as u8,
                };
            }
            if !known || roots[0].node == roots[1].node {
                continue;
            }
            let late = u8::from(rank[roots[1].node as usize] > rank[roots[0].node as usize]);
            let gi = self.groups.len() as u32;
            for r in &roots {
                self.group_at[r.node as usize] = gi;
            }
            self.groups.push(GInfo {
                cell: g.cell,
                len: g.size,
                ins,
                roots,
                late,
            });
        }
        self.grefs = vec![0; self.groups.len()];
    }

    /// The number of candidates of node `n`.
    fn count(&self, n: usize) -> usize {
        self.cand_at[n + 1] - self.cand_at[n]
    }

    /// Candidate `i` of node `n`.
    fn cand(&self, n: usize, i: usize) -> Cand {
        let p = self.cands[self.cand_at[n] + i];
        let cut = self.cuts.at(self.first_cut[n] + usize::from(p.cut));
        let leaf = |slot: usize| cut.leaves()[(p.ins >> (4 * slot) & 0b111) as usize];
        let neg = p.flags & Packed::NEG != 0;
        let mut ins = [Lit::FALSE; 6];
        if p.flags & Packed::WIRE != 0 {
            let leaf = if p.flags & Packed::CONST != 0 {
                NodeId::new(0)
            } else {
                leaf(0)
            };
            ins[0] = Lit::new(leaf, false);
            return Cand {
                kind: Kind::Alias {
                    leaf: leaf.raw(),
                    flip: neg,
                },
                len: 1,
                ins,
            };
        }
        let len = p.flags & 0b111;
        for (slot, x) in ins.iter_mut().enumerate().take(usize::from(len)) {
            *x = Lit::new(leaf(slot), p.ins >> (4 * slot + 3) & 1 == 1);
        }
        let cell = self.cells[p.cell as usize];
        Cand {
            kind: Kind::Gate { cell, out_neg: neg },
            len,
            ins,
        }
    }

    /// The candidates of node `n`, in order.
    fn cands_of(&self, n: usize) -> impl Iterator<Item = Cand> + '_ {
        (0..self.count(n)).map(move |i| self.cand(n, i))
    }

    /// The local index of the node with ID `raw`.
    fn loc(&self, raw: u32) -> usize {
        self.ids
            .binary_search(&raw)
            .expect("a node the cover knows")
    }

    /// The node of a local index.
    fn node(&self, n: usize) -> NodeId {
        NodeId::new(self.ids[n])
    }

    fn is_logic(&self, n: usize) -> bool {
        self.logic[n]
    }

    /// The estimated number of uses of each node: the fanins of the logic nodes and the
    /// demands, at least one.
    fn estimate(&self, ir: &BitIr, demands: &[Lit]) -> Vec<f64> {
        let mut uses = vec![0u32; self.ids.len()];
        for &n in &self.order {
            for f in ir.fanins(self.node(n as usize)) {
                uses[self.loc(f.node().raw())] += 1;
            }
        }
        for d in demands {
            uses[self.loc(d.node().raw())] += 1;
        }
        uses.into_iter().map(|u| f64::from(u.max(1))).collect()
    }

    /// The site of a price at node `n` (local index) for the phase `phase`.
    fn site<'s>(&self, n: usize, phase: u8, leaves: &'s [Lit]) -> Site<'s> {
        Site {
            node: self.ids[n],
            phase,
            leaves,
            est_uses: self.uses[n],
        }
    }

    /// The twin cell of flop source `n`, if it has one.
    fn twin(&self, n: usize) -> Option<FlopTwin> {
        self.qn
            .binary_search_by_key(&n, |x| x.0)
            .ok()
            .map(|i| self.qn[i].1)
    }

    /// The own price of the inverter of phase `p` of node `n`, which reads the other phase.
    fn inv_price(&self, n: usize, p: usize) -> f64 {
        let leaf = [Lit::new(self.node(n), p == 0)];
        let at = self.site(n, p as u8, &leaf);
        match self.twin(n) {
            // The complement of a source with a twin cell: its second output.
            Some(t) if p == 1 => self.cost.flop_complement(t.extra_um2, at),
            _ => self.cost.inverter(at),
        }
    }

    /// The own price of the cell of group `g`, asked at its deciding root.
    fn group_price(&self, g: &GInfo) -> f64 {
        let r = &g.roots[usize::from(g.late)];
        let at = self.site(r.node as usize, r.phase, &g.ins[..usize::from(g.len)]);
        self.cost.group(g.cell, at)
    }

    // ---- the area-flow pass ----

    /// Sets `af`, `ok` and `imp` of a node from the cost of its best implementation of each
    /// phase: the direct ones, then the other phase plus an inverter.
    fn settle(&mut self, n: usize, direct: [(f64, Imp); 2]) {
        for p in 0..2 {
            let alt = direct[1 - p].0 + self.inv_price(n, p);
            let (cost, imp) = if direct[p].0 <= alt && direct[p].0.is_finite() {
                direct[p]
            } else if alt.is_finite() {
                (alt, Imp::Inv)
            } else {
                (INF, Imp::None)
            };
            self.af[n][p] = cost;
            self.imp[n][p] = imp;
            self.ok[n][p] = cost.is_finite();
        }
    }

    fn flow(&mut self) {
        // A constant is free in both values.
        self.settle(0, [(0.0, Imp::Source), (0.0, Imp::Source)]);
        for n in 0..self.ids.len() {
            if n != 0 && !self.is_logic(n) {
                self.settle(n, [(0.0, Imp::Source), (INF, Imp::None)]);
            }
        }
        for oi in 0..self.order.len() {
            let n = self.order[oi] as usize;
            let mut direct = [(INF, Imp::None); 2];
            for (ci, c) in self.cands_of(n).enumerate() {
                let spread = |lits: &[(Lit, usize)]| -> Option<f64> {
                    let mut s = 0.0;
                    for (l, ph) in lits {
                        let x = self.loc(l.node().raw());
                        if !self.ok[x][*ph] {
                            return None;
                        }
                        s += self.cost.share(self.af[x][*ph], self.uses[x]);
                    }
                    Some(s)
                };
                match c.kind {
                    Kind::Gate { cell, out_neg } => {
                        let lits: Vec<(Lit, usize)> = c
                            .inputs()
                            .iter()
                            .map(|l| (*l, usize::from(l.is_compl())))
                            .collect();
                        let p = usize::from(out_neg);
                        if let Some(s) = spread(&lits) {
                            let cost = self
                                .cost
                                .cell(cell, self.site(n, out_neg.into(), c.inputs()))
                                + s;
                            if cost < direct[p].0 {
                                direct[p] = (cost, Imp::Cand(ci as u32));
                            }
                        }
                    }
                    Kind::Alias { leaf, flip } => {
                        for (p, d) in direct.iter_mut().enumerate() {
                            let lp = p ^ usize::from(flip);
                            if let Some(s) = spread(&[(Lit::new(NodeId::new(leaf), false), lp)])
                                && s < d.0
                            {
                                *d = (s, Imp::Cand(ci as u32));
                            }
                        }
                    }
                }
            }
            if let Some((gi, p, cost)) = self.group_flow(n)
                && cost < direct[p].0
            {
                direct[p] = (cost, Imp::Group(gi));
            }
            self.settle(n, direct);
        }
    }

    /// The area flow that node `n` would have as a root of its group: the cell area plus the
    /// flow of its leaves, shared by the roots in proportion to their estimated uses. The group,
    /// the phase of `n` it carries and the flow; `None` for a node without a group or with a
    /// leaf that has no implementation yet.
    fn group_flow(&self, n: usize) -> Option<(u32, usize, f64)> {
        let gi = self.group_at[n];
        if gi == NO_GROUP {
            return None;
        }
        let g = &self.groups[gi as usize];
        let mut total = self.group_price(g);
        for l in &g.ins[..usize::from(g.len)] {
            let x = self.loc(l.node().raw());
            let ph = usize::from(l.is_compl());
            if !self.ok[x][ph] {
                return None;
            }
            total += self.cost.share(self.af[x][ph], self.uses[x]);
        }
        let uses = |r: &GRoot| self.uses[r.node as usize];
        let sum = uses(&g.roots[0]) + uses(&g.roots[1]);
        // `group_at` is set at the two roots only, so `n` is one of them.
        let me = &g.roots[usize::from(g.roots[0].node as usize != n)];
        Some((
            gi,
            usize::from(me.phase),
            self.cost.group_share(total, uses(me), sum),
        ))
    }

    // ---- reference counting ----

    /// The (node, phase) pairs that implementation `imp` of phase `p` of node `n` uses.
    fn children(&self, n: usize, p: usize, imp: Imp) -> Vec<(usize, usize)> {
        match imp {
            Imp::None | Imp::Source | Imp::Group(_) => Vec::new(),
            Imp::Inv => vec![(n, 1 - p)],
            Imp::Cand(i) => {
                let c = self.cand(n, i as usize);
                match c.kind {
                    Kind::Gate { .. } => c
                        .inputs()
                        .iter()
                        .map(|l| (self.loc(l.node().raw()), usize::from(l.is_compl())))
                        .collect(),
                    Kind::Alias { leaf, flip } => vec![(self.loc(leaf), p ^ usize::from(flip))],
                }
            }
        }
    }

    /// Adds (`up`) or removes one use of (`n`, `p`). Returns the area of the cells that this
    /// starts or stops using.
    fn bump(&mut self, n: usize, p: usize, up: bool) -> f64 {
        let mut total = 0.0;
        let mut stack = vec![(n, p)];
        while let Some((n, p)) = stack.pop() {
            let r = &mut self.refs[n][p];
            if up {
                *r += 1;
                if *r != 1 {
                    continue;
                }
            } else {
                *r -= 1;
                if *r != 0 {
                    continue;
                }
            }
            let imp = self.imp[n][p];
            let (own, kids) = self.own_and_children(n, p, imp);
            total += own;
            if let Imp::Group(g) = imp {
                total += self.group_ref(g as usize, up, &mut stack);
            }
            stack.extend(kids);
        }
        total
    }

    /// Adds or removes one use of group `g`. When its count changes between 0 and 1 the cell
    /// area is returned and the literals that feed the cell go on `stack` to be bumped the same
    /// way.
    fn group_ref(&mut self, g: usize, up: bool, stack: &mut Vec<(usize, usize)>) -> f64 {
        let r = &mut self.grefs[g];
        if up {
            *r += 1;
            if *r != 1 {
                return 0.0;
            }
        } else {
            *r -= 1;
            if *r != 0 {
                return 0.0;
            }
        }
        let info = self.groups[g];
        for l in &info.ins[..usize::from(info.len)] {
            stack.push((self.loc(l.node().raw()), usize::from(l.is_compl())));
        }
        self.group_price(&info)
    }

    /// Adds or removes one use of group `g` with all that follows from it: the area that this
    /// starts or stops using.
    fn group_apply(&mut self, g: usize, up: bool) -> f64 {
        let mut stack = Vec::new();
        let mut total = self.group_ref(g, up, &mut stack);
        for (c, q) in stack {
            total += self.bump(c, q, up);
        }
        total
    }

    /// Resets the uses and takes one for each demand.
    fn select(&mut self, demands: &[Lit]) {
        self.refs.iter_mut().for_each(|r| *r = [0; 2]);
        self.grefs.iter_mut().for_each(|r| *r = 0);
        for d in demands {
            self.bump(self.loc(d.node().raw()), usize::from(d.is_compl()), true);
        }
    }

    /// The objective of the cells in use, summed in node order: the sum of their prices.
    fn objective(&self) -> f64 {
        let mut a = 0.0;
        for n in 0..self.refs.len() {
            for p in 0..2 {
                if self.refs[n][p] > 0 {
                    a += self.own_of(n, p, self.imp[n][p]);
                }
            }
        }
        for (g, info) in self.groups.iter().enumerate() {
            if self.grefs[g] > 0 {
                a += self.group_price(info);
            }
        }
        a
    }

    /// The Liberty area of the cells in use, summed in the order of [`State::objective`].
    fn cell_area(&self, lib: &MatchLib) -> f64 {
        let area = |cell: LibCellId| {
            let a = lib.cell_area(cell);
            debug_assert!(a.is_some(), "the cover placed a cell without an area");
            a.unwrap_or(0.0)
        };
        let mut a = 0.0;
        for n in 0..self.refs.len() {
            for p in 0..2 {
                if self.refs[n][p] > 0 {
                    a += match self.imp[n][p] {
                        Imp::Inv => match self.twin(n) {
                            Some(t) if p == 1 => t.extra_um2,
                            _ => lib.inverter().1,
                        },
                        Imp::Cand(i) => {
                            let c = self.cands[self.cand_at[n] + i as usize];
                            if c.flags & Packed::WIRE == 0 {
                                area(self.cells[c.cell as usize])
                            } else {
                                0.0
                            }
                        }
                        Imp::None | Imp::Source | Imp::Group(_) => 0.0,
                    };
                }
            }
        }
        for (g, info) in self.groups.iter().enumerate() {
            if self.grefs[g] > 0 {
                a += area(info.cell);
            }
        }
        a
    }

    // ---- the exact pass ----

    /// The implementations that phase `p` of node `n` can have now.
    fn options(&self, n: usize, p: usize) -> Vec<Imp> {
        let mut v = Vec::new();
        for (ci, c) in self.cands_of(n).enumerate() {
            let valid = match c.kind {
                Kind::Gate { out_neg, .. } => {
                    usize::from(out_neg) == p
                        && c.inputs()
                            .iter()
                            .all(|l| self.ok[self.loc(l.node().raw())][usize::from(l.is_compl())])
                }
                Kind::Alias { leaf, flip } => self.ok[self.loc(leaf)][p ^ usize::from(flip)],
            };
            if valid {
                v.push(Imp::Cand(ci as u32));
            }
        }
        // The inverter of the other phase, unless that phase is itself the inverter: at most
        // one phase of a node is an inverter, so no inverter reads an inverter.
        if n != 0 && self.imp[n][1 - p] != Imp::Inv && self.ok[n][1 - p] {
            v.push(Imp::Inv);
        }
        if !self.is_logic(n) && n != 0 && p == 0 {
            v.push(Imp::Source);
        }
        v
    }

    fn exact(&mut self) {
        self.ties = 0;
        for oi in 0..self.order.len() {
            let n = self.order[oi] as usize;
            // A group root on its group keeps it until the later root decides.
            let (held, decide) = self.group_role(n);
            for p in 0..2 {
                if self.refs[n][p] == 0 || held == Some(p) {
                    continue;
                }
                let cur = self.imp[n][p];
                let mut best = (self.release(n, p, cur), cur);
                for opt in self.options(n, p) {
                    if opt == cur {
                        continue;
                    }
                    let a = self.trial(n, p, opt);
                    if a < best.0 - self.cost.tie() {
                        best = (a, opt);
                    }
                }
                self.imp[n][p] = best.1;
                self.acquire(n, p, best.1);
            }
            if let Some(gi) = decide {
                self.decide(gi, None);
            }
            if self.group_at[n] == NO_GROUP {
                self.swap(n, None);
            }
        }
    }

    /// The joint move of the two phases of node `n` when one is a cell (or a wire) and the other
    /// an inverter on it: the pair {direct `q`, inverter on it for `p`} against the pair now,
    /// {direct `p`, inverter on it for `q`} (`q` is the phase that is the inverter now). The
    /// single-phase moves cannot make it: `options` gives no inverter for `p` while `q` is an
    /// inverter, and `q` alone as a cell adds a cell without freeing `p`. Both phases must be
    /// read by something other than the inverter. Every candidate of `q` is priced with the
    /// exact reference counts of the pair together (`set_imp` and `undo`, so a shared leaf or a
    /// leaf phase that is already in use costs nothing again) and the cheapest is taken when it
    /// saves more than 1e-9 um2. With a clock a state is a candidate only when `q` arrives by
    /// the earlier of its required time and that of `p` less the inverter, which also holds `p`
    /// through the inverter to its own (the checks of [`State::req_eff`]).
    fn swap(&mut self, n: usize, mut clock: Option<&mut Clock<'_>>) {
        let q = if self.imp[n][0] == Imp::Inv {
            0
        } else if self.imp[n][1] == Imp::Inv {
            1
        } else {
            return;
        };
        let p = 1 - q;
        // `p` is read by the inverter of `q` and by something else; `q` by something.
        if n == 0 || self.refs[n][q] == 0 || self.refs[n][p] < 2 {
            return;
        }
        // `p` must still meet what its other users ask of it, through the inverter now.
        let mut limit = None;
        if let Some(ck) = clock.as_deref() {
            let Some(inv) = self.inv_delay(ck, n, p) else {
                return;
            };
            limit = Some(sub(ck.req_own[n][p], inv).min(ck.req[n][q]));
        }
        let mut log = Vec::new();
        let mut best: Option<(f64, Imp)> = None;
        for opt in self.options(n, q) {
            if matches!(opt, Imp::Inv | Imp::Source) {
                continue;
            }
            if let (Some(ck), Some(limit)) = (clock.as_deref_mut(), limit) {
                match self.arrival_of(ck, n, q, opt) {
                    Some(at) if at <= limit => {}
                    _ => continue,
                }
            }
            let delta = self.set_imp(n, q, opt, &mut log) + self.set_imp(n, p, Imp::Inv, &mut log);
            self.undo(&mut log, 0);
            if delta < best.map_or(-self.cost.tie(), |prev| prev.0 - self.cost.tie()) {
                best = Some((delta, opt));
            }
        }
        let Some((_, opt)) = best else {
            return;
        };
        self.set_imp(n, q, opt, &mut log);
        self.set_imp(n, p, Imp::Inv, &mut log);
        if let Some(ck) = clock {
            ck.arr[n][q] = self.arrival_of(ck, n, q, opt).unwrap_or(FS_INF);
            ck.arr[n][p] = self.arrival_of(ck, n, p, Imp::Inv).unwrap_or(FS_INF);
        }
    }

    /// For node `n`: the phase that is on its group (kept until the later root decides), and the
    /// group when `n` is the later root and decides it.
    fn group_role(&self, n: usize) -> (Option<usize>, Option<usize>) {
        let mut held = None;
        let mut decide = None;
        let gi = self.group_at[n];
        if gi != NO_GROUP {
            let g = self.groups[gi as usize];
            let me = usize::from(g.roots[0].node as usize != n);
            let phase = usize::from(g.roots[me].phase);
            if matches!(self.imp[n][phase], Imp::Group(_)) {
                held = Some(phase);
            }
            if me == usize::from(g.late) {
                decide = Some(gi as usize);
            }
        }
        (held, decide)
    }

    /// The group `gi` is decided at its later root: keep it as it is, give each used root its
    /// best alternative (priced together), or give each used root to the group. The cheapest
    /// wins; a change needs to save more than 1e-9 um2.
    ///
    /// A root is used when its group phase has uses. A root whose other phase has uses (and
    /// reads nothing of the group yet) takes the group through an inverter when the group is
    /// taken.
    ///
    /// With a clock (the exact pass under required times) a state is a candidate only when
    /// [`State::fits`] holds for it.
    fn decide(&mut self, gi: usize, mut t: Option<&mut Clock<'_>>) {
        let g = self.groups[gi];
        let roots: Vec<(usize, usize)> = g
            .roots
            .iter()
            .map(|r| (r.node as usize, usize::from(r.phase)))
            .collect();
        let used: Vec<(usize, usize)> = roots
            .iter()
            .copied()
            .filter(|&(n, p)| self.refs[n][p] > 0)
            .collect();
        let latent: Vec<(usize, usize)> = roots
            .iter()
            .copied()
            .filter(|&(n, p)| self.refs[n][p] == 0 && self.refs[n][1 - p] > 0)
            .collect();
        if used.is_empty() && latent.is_empty() {
            return;
        }
        let leaves_ok = g.ins[..usize::from(g.len)]
            .iter()
            .all(|l| self.ok[self.loc(l.node().raw())][usize::from(l.is_compl())]);
        let mut log = Vec::new();
        let drop = self
            .price_drop(&used, &mut log)
            .filter(|_| self.fits(&g, t.as_deref_mut()));
        self.undo(&mut log, 0);
        let stale: Vec<(usize, usize, Imp)> = latent
            .iter()
            .map(|&(n, p)| (n, p, self.imp[n][p]))
            .collect();
        let take = leaves_ok
            .then(|| {
                let a = self.take_all(gi, &used, &latent, &mut log);
                let fits = self.fits(&g, t.as_deref_mut());
                self.undo(&mut log, 0);
                for &(n, p, old) in &stale {
                    self.imp[n][p] = old;
                }
                fits.then_some(a)
            })
            .flatten();
        if let (Some(d), Some(t)) = (drop, take)
            && (d - t).abs() <= self.cost.tie()
        {
            self.ties += 1;
        }
        let mut best = (0.0, 0);
        if let Some(d) = drop
            && d < best.0 - self.cost.tie()
        {
            best = (d, 1);
        }
        if let Some(t) = take
            && t < best.0 - self.cost.tie()
        {
            best = (t, 2);
        }
        match best.1 {
            1 => {
                self.price_drop(&used, &mut log);
            }
            2 => {
                self.take_all(gi, &used, &latent, &mut log);
            }
            _ => {}
        }
        if best.1 != 0
            && let Some(t) = t
        {
            for r in g.roots {
                self.refresh(t, r.node as usize);
            }
        }
    }

    /// Whether the roots of group `g` meet their required times in the current (trial) state of
    /// the cover: every used phase of both roots arrives by its effective required time, and
    /// the earlier root, whose readers the pass has visited already, is no later than it was.
    /// The arrivals are those of the leaves as they are now; `t.arr` of the two roots is left
    /// as it was. Without a clock every state fits.
    fn fits(&self, g: &GInfo, t: Option<&mut Clock<'_>>) -> bool {
        let Some(t) = t else {
            return true;
        };
        let nodes = [g.roots[0].node as usize, g.roots[1].node as usize];
        let early = 1 - usize::from(g.late);
        let saved = [t.arr[nodes[0]], t.arr[nodes[1]]];
        for &n in &nodes {
            self.refresh(t, n);
        }
        let mut ok = true;
        for (i, &n) in nodes.iter().enumerate() {
            for (p, &old) in saved[i].iter().enumerate() {
                if self.refs[n][p] == 0 {
                    continue;
                }
                let a = t.arr[n][p];
                if a == FS_INF || a > self.req_eff(t, n, p) || (i == early && a > old) {
                    ok = false;
                }
            }
        }
        t.arr[nodes[0]] = saved[0];
        t.arr[nodes[1]] = saved[1];
        ok
    }

    /// Sets the arrivals of both phases of node `n` from its implementations, the phase that is
    /// not an inverter first.
    fn refresh(&self, t: &mut Clock<'_>, n: usize) {
        for p in self.phase_order(n) {
            t.arr[n][p] = self.arrival_of(t, n, p, self.imp[n][p]).unwrap_or(FS_INF);
        }
    }

    /// Gives every used root of group `gi` to the group, and every latent root (whose group
    /// phase has no uses) an inverter on its group phase; returns the area added.
    fn take_all(
        &mut self,
        gi: usize,
        used: &[(usize, usize)],
        latent: &[(usize, usize)],
        log: &mut Vec<(usize, usize, Imp)>,
    ) -> f64 {
        let group = Imp::Group(gi as u32);
        let mut sum = 0.0;
        for &(n, p) in used {
            if self.refs[n][p] == 0 {
                continue;
            }
            if self.imp[n][p] != group {
                sum += self.set_imp(n, p, group, log);
            }
            sum += self.try_inverter(n, 1 - p, log);
        }
        for &(n, p) in latent {
            // The phase has no uses, so its implementation is the group's and nothing is
            // released; the other phase reads it through an inverter when that saves area.
            // Taking the used roots may have released the uses of the other phase.
            if self.refs[n][p] != 0 || self.refs[n][1 - p] == 0 {
                continue;
            }
            let old = self.imp[n][p];
            self.imp[n][p] = group;
            let d = self.try_inverter(n, 1 - p, log);
            if self.imp[n][1 - p] != Imp::Inv {
                self.imp[n][p] = old;
            }
            sum += d;
        }
        sum
    }

    /// Gives phase `q` of node `n`, when it has uses and no inverter, an inverter on the other
    /// phase if that adds less than 0 area; otherwise changes nothing. Returns the area added.
    fn try_inverter(&mut self, n: usize, q: usize, log: &mut Vec<(usize, usize, Imp)>) -> f64 {
        if self.refs[n][q] == 0 || self.imp[n][q] == Imp::Inv || !self.ok[n][1 - q] {
            return 0.0;
        }
        let mark = log.len();
        let d = self.set_imp(n, q, Imp::Inv, log);
        if d < -self.cost.tie() {
            d
        } else {
            self.undo(log, mark);
            0.0
        }
    }

    /// Moves every used root in `used` off its group, in order, and returns the area that this
    /// adds (negative: saves), or `None` when a root has no alternative. Every change is in
    /// `log`.
    fn price_drop(
        &mut self,
        used: &[(usize, usize)],
        log: &mut Vec<(usize, usize, Imp)>,
    ) -> Option<f64> {
        let mut sum = 0.0;
        for &(n, p) in used {
            if self.refs[n][p] == 0 {
                continue;
            }
            let Some(d) = self.drop_root(n, p, log) else {
                self.undo(log, 0);
                return None;
            };
            sum += d;
        }
        Some(sum)
    }

    /// Gives phase `p` of node `n` its best implementation that is not a group: its own cut, or
    /// an inverter on the other phase. When the other phase is an inverter on this one, which
    /// the group made cheap, the two phases may swap: the other phase takes a cell and this one
    /// the inverter (at most one phase of a node is an inverter). Returns the area added.
    fn drop_root(&mut self, n: usize, p: usize, log: &mut Vec<(usize, usize, Imp)>) -> Option<f64> {
        let q = 1 - p;
        let mark = log.len();
        let mut best: Option<(f64, bool)> = self.move_off(n, p, false, log).map(|d| (d, false));
        self.undo(log, mark);
        if self.imp[n][q] == Imp::Inv && self.refs[n][q] > 0 {
            let swapped = self.move_off(n, q, true, log).and_then(|d1| {
                if self.refs[n][p] == 0 {
                    return Some(d1);
                }
                self.move_off(n, p, false, log).map(|d2| d1 + d2)
            });
            self.undo(log, mark);
            if let Some(d) = swapped
                && best.is_none_or(|b| d < b.0 - self.cost.tie())
            {
                best = Some((d, true));
            }
        }
        let (cost, swap) = best?;
        if swap {
            self.move_off(n, q, true, log);
            if self.refs[n][p] > 0 {
                self.move_off(n, p, false, log);
            }
        } else {
            self.move_off(n, p, false, log);
        }
        Some(cost)
    }

    /// Gives (`n`, `p`) the implementation of least added area among its cells, wires and, unless
    /// `no_inv`, the inverter; a group is no option. `None` (nothing changed) when there is none.
    fn move_off(
        &mut self,
        n: usize,
        p: usize,
        no_inv: bool,
        log: &mut Vec<(usize, usize, Imp)>,
    ) -> Option<f64> {
        let cur = self.imp[n][p];
        let freed = self.release(n, p, cur);
        let mut best: Option<(f64, Imp)> = None;
        for opt in self.options(n, p) {
            if no_inv && opt == Imp::Inv {
                continue;
            }
            let a = self.trial(n, p, opt);
            if best.is_none_or(|b| a < b.0 - self.cost.tie()) {
                best = Some((a, opt));
            }
        }
        let Some((a, opt)) = best else {
            self.acquire(n, p, cur);
            return None;
        };
        self.imp[n][p] = opt;
        self.acquire(n, p, opt);
        log.push((n, p, cur));
        Some(a - freed)
    }

    /// Gives (`n`, `p`) the implementation `new`; returns the area added.
    fn set_imp(&mut self, n: usize, p: usize, new: Imp, log: &mut Vec<(usize, usize, Imp)>) -> f64 {
        let cur = self.imp[n][p];
        let freed = self.release(n, p, cur);
        self.imp[n][p] = new;
        let added = self.acquire(n, p, new);
        log.push((n, p, cur));
        added - freed
    }

    /// Undoes the changes of `log` after `mark`, last first: the uses come back exactly.
    fn undo(&mut self, log: &mut Vec<(usize, usize, Imp)>, mark: usize) {
        for (n, p, old) in log.drain(mark..).rev() {
            let cur = self.imp[n][p];
            self.release(n, p, cur);
            self.imp[n][p] = old;
            self.acquire(n, p, old);
        }
    }

    /// Stops using what `imp` uses and returns the area that frees, with the cell of `imp`
    /// itself (for a group: its cell when this was its last use).
    fn release(&mut self, n: usize, p: usize, imp: Imp) -> f64 {
        if let Imp::Group(g) = imp {
            return self.group_apply(g as usize, false);
        }
        let (own, kids) = self.own_and_children(n, p, imp);
        own + kids
            .into_iter()
            .map(|(c, q)| self.bump(c, q, false))
            .sum::<f64>()
    }

    /// Starts using what `imp` uses and returns the area that adds, with the cell of `imp`
    /// itself.
    fn acquire(&mut self, n: usize, p: usize, imp: Imp) -> f64 {
        if let Imp::Group(g) = imp {
            return self.group_apply(g as usize, true);
        }
        let (own, kids) = self.own_and_children(n, p, imp);
        let mut a = own;
        for (c, q) in kids {
            a += self.bump(c, q, true);
        }
        a
    }

    /// The area that implementing (`n`, `p`) by `imp` would add, leaving the uses as they are.
    fn trial(&mut self, n: usize, p: usize, imp: Imp) -> f64 {
        let a = self.acquire(n, p, imp);
        if let Imp::Group(g) = imp {
            self.group_apply(g as usize, false);
            return a;
        }
        for (c, q) in self.children(n, p, imp) {
            self.bump(c, q, false);
        }
        a
    }

    /// The own price of `imp` and the (node, phase) pairs it uses, with one decode of the
    /// candidate.
    fn own_and_children(&self, n: usize, p: usize, imp: Imp) -> (f64, Vec<(usize, usize)>) {
        let Imp::Cand(i) = imp else {
            return (self.own_of(n, p, imp), self.children(n, p, imp));
        };
        let c = self.cand(n, i as usize);
        match c.kind {
            Kind::Gate { cell, out_neg } => {
                let own = self
                    .cost
                    .cell(cell, self.site(n, out_neg.into(), c.inputs()));
                let kids = c
                    .inputs()
                    .iter()
                    .map(|l| (self.loc(l.node().raw()), usize::from(l.is_compl())))
                    .collect();
                (own, kids)
            }
            Kind::Alias { leaf, flip } => (0.0, vec![(self.loc(leaf), p ^ usize::from(flip))]),
        }
    }

    /// The own price of the cell of `imp` for phase `p` of node `n`, not counting what it uses.
    fn own_of(&self, n: usize, p: usize, imp: Imp) -> f64 {
        match imp {
            Imp::None | Imp::Source | Imp::Group(_) => 0.0,
            Imp::Inv => self.inv_price(n, p),
            Imp::Cand(i) => {
                let c = self.cand(n, i as usize);
                match c.kind {
                    Kind::Gate { cell, out_neg } => self
                        .cost
                        .cell(cell, self.site(n, out_neg.into(), c.inputs())),
                    Kind::Alias { .. } => 0.0,
                }
            }
        }
    }

    // ---- the result ----

    /// The signal that carries (`n`, `p`) once wires are followed.
    fn resolve(&self, mut n: usize, mut p: usize) -> Lit {
        while let Imp::Cand(i) = self.imp[n][p] {
            let c = self.cand(n, i as usize);
            let Kind::Alias { leaf, flip } = c.kind else {
                break;
            };
            p ^= usize::from(flip);
            n = self.loc(leaf);
        }
        Lit::new(self.node(n), p == 1)
    }

    fn emit(&self) -> (Vec<Gate>, Vec<(Lit, Lit)>, Vec<FlopComplement>) {
        let mut gates = Vec::new();
        let mut flop_qn = Vec::new();
        let mut wires = Vec::new();
        // The used outputs of each group: position and literal.
        let mut outs: Vec<Vec<(u8, Lit)>> = vec![Vec::new(); self.groups.len()];
        for n in 0..self.refs.len() {
            for p in 0..2 {
                if self.refs[n][p] == 0 {
                    continue;
                }
                let root = Lit::new(self.node(n), p == 1);
                match self.imp[n][p] {
                    Imp::None | Imp::Source => {}
                    Imp::Group(g) => {
                        let info = &self.groups[g as usize];
                        if let Some(r) = info.roots.iter().find(|r| r.node as usize == n) {
                            outs[g as usize].push((r.pos, root));
                        }
                    }
                    Imp::Inv if p == 1 && self.twin(n).is_some() => {
                        let t = self.twin(n).expect("checked by the guard");
                        flop_qn.push(FlopComplement {
                            lit: root,
                            twin: t.cell,
                            qn_pin: t.qn_pin,
                        });
                    }
                    Imp::Inv => gates.push(Gate::single(
                        root,
                        self.inv_cell,
                        vec![self.resolve(n, 1 - p)],
                    )),
                    Imp::Cand(i) => {
                        let c = self.cand(n, i as usize);
                        match c.kind {
                            Kind::Gate { cell, .. } => gates.push(Gate::single(
                                root,
                                cell,
                                c.inputs()
                                    .iter()
                                    .map(|l| {
                                        self.resolve(
                                            self.loc(l.node().raw()),
                                            usize::from(l.is_compl()),
                                        )
                                    })
                                    .collect(),
                            )),
                            Kind::Alias { .. } => wires.push((root, self.resolve(n, p))),
                        }
                    }
                }
            }
        }
        for (info, mut o) in self.groups.iter().zip(outs) {
            if o.is_empty() {
                continue;
            }
            o.sort_by_key(|x| x.0);
            gates.push(Gate {
                root: o[0].1,
                cell: info.cell,
                inputs: info.ins[..usize::from(info.len)]
                    .iter()
                    .map(|l| self.resolve(self.loc(l.node().raw()), usize::from(l.is_compl())))
                    .collect(),
                root_out: o[0].0,
                partners: o[1..].to_vec(),
                copy: 0,
                input_copies: Vec::new(),
            });
        }
        gates.sort_by_key(|g| g.root.raw());
        flop_qn.sort_by_key(|c| c.lit.raw());
        (gates, wires, flop_qn)
    }

    // ---- failure ----

    /// `SYN0408` for the lowest failing node that has a candidate reading a node that the visit
    /// order reaches later (the lowest such node), so the node saw it unimplemented.
    fn unordered(&self, ir: &BitIr, m: BModuleId, d: Lit) -> Diagnostic {
        let failed = |x: usize| !self.ok[x][0] && !self.ok[x][1];
        let mut rank = vec![usize::MAX; self.ids.len()];
        for (i, &n) in self.order.iter().enumerate() {
            rank[n as usize] = i;
        }
        let mut seen = vec![false; self.ids.len()];
        let mut stack = vec![self.loc(d.node().raw())];
        let mut found: Option<(usize, usize)> = None;
        while let Some(x) = stack.pop() {
            if std::mem::replace(&mut seen[x], true) || !failed(x) {
                continue;
            }
            let ins: Vec<Lit> = self.cands_of(x).flat_map(|c| c.inputs().to_vec()).collect();
            for l in ins {
                let y = self.loc(l.node().raw());
                if self.is_logic(y) && rank[y] > rank[x] && found.is_none_or(|f| (x, y) < f) {
                    found = Some((x, y));
                }
                stack.push(y);
            }
        }
        let (x, y) = found.unwrap_or((self.loc(d.node().raw()), self.loc(d.node().raw())));
        let (x, y) = (self.ids[x] as usize, self.ids[y] as usize);
        let module = ir.module_name(m);
        Diagnostic::new(
            SYN0408,
            format!(
                "module `{module}`: node {x} has cuts that read node {y}, which the cover visits after node {x}, so node {y} has no implementation when node {x} is visited"
            ),
        )
        .with_payload(serde_json::json!({ "module": module, "node": x, "input": y }))
    }

    /// The error for the demanded literal `d`, which no cover implements: the failing node that
    /// the demand reaches, lowest node ID first.
    fn explain(&self, ir: &BitIr, m: BModuleId, cuts: &Cuts, lib: &MatchLib, d: Lit) -> Diagnostic {
        let failed = |x: usize| !self.ok[x][0] && !self.ok[x][1];
        let mut seen = vec![false; self.ids.len()];
        let mut stack = vec![self.loc(d.node().raw())];
        let mut culprit: Option<usize> = None;
        while let Some(x) = stack.pop() {
            if std::mem::replace(&mut seen[x], true) || !failed(x) {
                continue;
            }
            if self.count(x) == 0 {
                culprit = Some(culprit.map_or(x, |c| c.min(x)));
            }
            for c in self.cands_of(x) {
                stack.extend(c.inputs().iter().map(|l| self.loc(l.node().raw())));
            }
            if self.is_logic(x) {
                stack.extend(
                    ir.fanins(self.node(x))
                        .iter()
                        .map(|l| self.loc(l.node().raw())),
                );
            }
        }
        let Some(n) = culprit else {
            // Every failing node has candidates, so one reads a node that was not covered
            // before it: the order and the cuts do not belong together.
            return self.unordered(ir, m, d);
        };
        let module = ir.module_name(m);
        let node = self.node(n);
        let n = node.raw() as usize;
        let mut cells: BTreeMap<LibCellId, &Excluded> = BTreeMap::new();
        let what;
        {
            let mut smallest: Option<(usize, u64)> = None;
            for c in cuts.mappable(node) {
                let (leaves, tt) = reduce(c);
                for e in lib.excluded(tt, leaves.len() as u8) {
                    cells.insert(e.cell, e);
                }
                if smallest.is_none_or(|(k, _)| leaves.len() < k) {
                    smallest = Some((leaves.len(), tt));
                }
            }
            what = smallest.map_or_else(
                || format!("node {n}"),
                |(k, tt)| {
                    format!("node {n}, whose smallest cut has the function {tt:#x} of {k} inputs")
                },
            );
        }
        if cells.is_empty() {
            return Diagnostic::new(
                SYN0401,
                format!(
                    "module `{module}`: no cell of the libraries, usable or not, implements {what}, in any input order or phase"
                ),
            )
            .with_payload(serde_json::json!({ "module": module, "node": n }));
        }
        let shown: Vec<String> = cells
            .values()
            .take(6)
            .map(|e| format!("`{}` ({})", e.name, e.reason.text()))
            .collect();
        let more = cells.len().saturating_sub(shown.len());
        let names: Vec<&str> = cells.values().map(|e| e.name.as_str()).collect();
        // Cells kept out by the flag or a pattern are SYN0405; if every one is a cell with a
        // special purpose, SYN0407.
        let code = if cells.values().all(|e| e.reason == Reason::Special) {
            SYN0407
        } else {
            SYN0405
        };
        Diagnostic::new(
            code,
            format!(
                "module `{module}`: no usable cell implements {what}; only cells that may not be chosen do: {}{}",
                shown.join(", "),
                if more > 0 {
                    format!(" and {more} more")
                } else {
                    String::new()
                }
            ),
        )
        .with_payload(serde_json::json!({ "module": module, "node": n, "cells": names }))
    }
}

// ---- times ------------------------------------------------------------------------------------

/// The times of a timed cover, by local index, next to the [`State`].
struct Clock<'a> {
    model: &'a dyn MatchDelay,
    /// The master pin of each input slot of each entry of `State::cells`.
    pins: Vec<[u16; 6]>,
    inv_pin: u16,
    /// The load of each phase of each node in fF (the structural load of the node, or the
    /// estimate of an earlier cover), and the delay the wire of the node adds.
    load: Vec<[f64; 2]>,
    wire_d: Vec<Fs>,
    /// The arrival at each source node.
    src: Vec<Fs>,
    arr: Vec<[Fs; 2]>,
    req: Vec<[Fs; 2]>,
    /// The required time of each phase from its users other than an inverter on it: `req`
    /// without the part that comes through the inverter of the other phase.
    req_own: Vec<[Fs; 2]>,
    /// The pins of each group of `State::groups`.
    gt: Vec<GroupPins>,
}

/// The pins of a group's cell: the master pin of each input slot, the master pin of the output
/// of each root, and whether the function of that output depends on that input.
struct GroupPins {
    ins: [u16; 6],
    outs: [u16; 2],
    dep: [[bool; 6]; 2],
}

/// Whether the table `bits` of `k` variables depends on variable `i`.
fn depends(bits: u64, k: usize, i: usize) -> bool {
    (0..1usize << k)
        .filter(|r| r >> i & 1 == 0)
        .any(|r| bits >> r & 1 != bits >> (r | 1 << i) & 1)
}

impl<'a> Clock<'a> {
    fn new(
        st: &State<'_>,
        ir: &BitIr,
        lib: &MatchLib,
        demands: &[Lit],
        timed: &Timed<'a>,
    ) -> Clock<'a> {
        let sorted = |cell: LibCellId| {
            let mut out = [0u16; 6];
            if let Some(p) = lib.var_pins(cell) {
                let mut p = p.to_vec();
                p.sort_unstable();
                for (o, x) in out.iter_mut().zip(p) {
                    *o = x;
                }
            }
            out
        };
        let pins = st.cells.iter().map(|&c| sorted(c)).collect();
        let inv_pin = sorted(st.inv_cell)[0];
        let c_ref = timed.model.c_ref_ff();
        let n = st.ids.len();
        let mut logic = vec![0u32; n];
        for &x in &st.order {
            for f in ir.fanins(st.node(x as usize)) {
                logic[st.loc(f.node().raw())] += 1;
            }
        }
        let sinks = sinks_of(&logic, demands, timed.sink_caps, c_ref, |raw| {
            Some(st.loc(raw))
        });
        let mut load = Vec::with_capacity(n);
        let mut wire_d = Vec::with_capacity(n);
        for (x, s) in sinks.into_iter().enumerate() {
            let (l, d) = node_load(s, c_ref, timed.wire);
            // A node the buffered-net model selects keeps its structural load: that load is
            // the driver of a buffered net, not its pins plus a wire.
            let est = timed
                .loads
                .filter(|_| timed.wire.buffered().is_none())
                .and_then(|e| e.of(st.node(x).raw()));
            // The wire capacitance of the structural shape: the structural load less the
            // capacitance of its pins.
            let wire_cap = l - sink_pins(s, c_ref).1;
            load.push(match est {
                Some(e) => e.map(|c| if c > 0.0 { c + wire_cap } else { l }),
                None => [l, l],
            });
            wire_d.push(d);
        }
        let src = (0..n)
            .map(|x| {
                let node = st.node(x);
                let a = [false, true]
                    .into_iter()
                    .filter_map(|c| timed.times.arrival(Lit::new(node, c)))
                    .max();
                if x == 0 { 0 } else { a.unwrap_or(0) }
            })
            .collect();
        let gt = st
            .groups
            .iter()
            .map(|g| {
                let mut out = GroupPins {
                    ins: [0; 6],
                    outs: [0; 2],
                    dep: [[false; 6]; 2],
                };
                if let Some(c) = lib.multi_cells().iter().find(|c| c.cell == g.cell) {
                    for (o, x) in out.ins.iter_mut().zip(&c.inputs) {
                        *o = *x;
                    }
                    for (i, r) in g.roots.iter().enumerate() {
                        let Some(o) = c.outputs.get(usize::from(r.pos)) else {
                            continue;
                        };
                        out.outs[i] = o.pin;
                        for s in 0..usize::from(g.len).min(c.inputs.len()) {
                            out.dep[i][s] = depends(o.bits, c.inputs.len(), s);
                        }
                    }
                }
                out
            })
            .collect();
        Clock {
            model: timed.model,
            gt,
            pins,
            inv_pin,
            load,
            wire_d,
            src,
            arr: vec![[FS_INF; 2]; n],
            req: vec![[FS_INF; 2]; n],
            req_own: vec![[FS_INF; 2]; n],
        }
    }
}

/// A best implementation of a phase found so far: area flow, arrival, the implementation.
type Best = (f64, Fs, Imp);

impl Clock<'_> {
    /// The delay of the fanout and the wire of node `n` driven by `cell`.
    fn fo(&self, n: usize, p: usize, cell: LibCellId) -> Fs {
        add(
            self.model.fanout_delay(self.load[n][p], cell),
            self.wire_d[n],
        )
    }
}

#[allow(
    clippy::many_single_char_names,
    reason = "n is a node, p a phase, t the clock, r a required and a an arrival time throughout"
)]
impl State<'_> {
    /// The delay through the inverter that drives phase `p` of node `n`, fanout included.
    fn inv_delay(&self, t: &Clock<'_>, n: usize, p: usize) -> Option<Fs> {
        let d = t.model.pin_delay(self.inv_cell, t.inv_pin, t.load[n][p])?;
        Some(add(d, t.fo(n, p, self.inv_cell)))
    }

    /// The arrival of phase `p` of node `n` implemented by `imp`, from the arrivals of what it
    /// reads; `None` when it reads a phase without an implementation or the model has no delay
    /// for one of its arcs.
    fn arrival_of(&self, t: &Clock<'_>, n: usize, p: usize, imp: Imp) -> Option<Fs> {
        match imp {
            Imp::None => None,
            Imp::Group(g) => {
                let info = &self.groups[g as usize];
                let ri = info.roots.iter().position(|r| r.node as usize == n)?;
                if usize::from(info.roots[ri].phase) != p {
                    return None;
                }
                let gt = &t.gt[g as usize];
                let mut a = Fs::MIN;
                let mut any = false;
                for (slot, l) in info.ins[..usize::from(info.len)].iter().enumerate() {
                    let x = self.loc(l.node().raw());
                    let q = usize::from(l.is_compl());
                    if !self.ok[x][q] {
                        return None;
                    }
                    if !gt.dep[ri][slot] {
                        continue;
                    }
                    let d =
                        t.model
                            .arc_delay(info.cell, gt.ins[slot], gt.outs[ri], t.load[n][p])?;
                    a = a.max(add(t.arr[x][q], d));
                    any = true;
                }
                any.then(|| add(a, t.fo(n, p, info.cell)))
            }
            Imp::Source => (p == 0).then(|| t.src[n]),
            Imp::Inv => {
                if !self.ok[n][1 - p] {
                    return None;
                }
                Some(add(t.arr[n][1 - p], self.inv_delay(t, n, p)?))
            }
            Imp::Cand(i) => {
                let pk = self.cands[self.cand_at[n] + i as usize];
                let c = self.cand(n, i as usize);
                match c.kind {
                    Kind::Alias { leaf, flip } => {
                        let x = self.loc(leaf);
                        let q = p ^ usize::from(flip);
                        self.ok[x][q].then(|| t.arr[x][q])
                    }
                    Kind::Gate { cell, out_neg } => {
                        if usize::from(out_neg) != p {
                            return None;
                        }
                        let mut a = Fs::MIN;
                        for (slot, l) in c.inputs().iter().enumerate() {
                            let x = self.loc(l.node().raw());
                            let q = usize::from(l.is_compl());
                            if !self.ok[x][q] {
                                return None;
                            }
                            let pin = t.pins[pk.cell as usize][slot];
                            let d = t.model.pin_delay(cell, pin, t.load[n][p])?;
                            a = a.max(add(t.arr[x][q], d));
                        }
                        Some(add(a, t.fo(n, p, cell)))
                    }
                }
            }
        }
    }

    /// The required time phase `p` of node `n` must meet now: its own, and when the other
    /// phase is a used inverter on it, that phase's required time less the inverter.
    fn req_eff(&self, t: &Clock<'_>, n: usize, p: usize) -> Fs {
        let mut r = t.req[n][p];
        if self.imp[n][1 - p] == Imp::Inv && self.refs[n][1 - p] > 0 {
            let d = self.inv_delay(t, n, 1 - p).unwrap_or(0);
            r = r.min(sub(t.req[n][1 - p], d));
        }
        r
    }

    /// Chooses the implementation of each phase of `n` among the best direct ones and the
    /// other phase plus an inverter; sets `af`, `ok`, `imp` and the arrival. By arrival then
    /// area flow when `by_arrival`, else by area flow among those that meet the required time.
    fn settle_timed(&mut self, t: &mut Clock<'_>, n: usize, direct: [Best; 2], by_arrival: bool) {
        let inv = [self.inv_delay(t, n, 0), self.inv_delay(t, n, 1)];
        let mut pick: [Best; 2] = [(INF, FS_INF, Imp::None); 2];
        for p in 0..2 {
            let o = direct[1 - p];
            let alt = match inv[p] {
                Some(d) if o.0.is_finite() && n != 0 => {
                    let a = add(o.1, d);
                    (by_arrival || a <= t.req[n][p]).then_some((
                        o.0 + self.inv_price(n, p),
                        a,
                        Imp::Inv,
                    ))
                }
                _ => None,
            };
            let dp = direct[p];
            pick[p] = match alt {
                None => dp,
                Some(alt) if !dp.0.is_finite() => alt,
                Some(alt) => {
                    let keep = if by_arrival {
                        (dp.1, dp.0) <= (alt.1, alt.0)
                    } else {
                        dp.0 <= alt.0
                    };
                    if keep { dp } else { alt }
                }
            };
        }
        // Each inverter reads the direct implementation of the other phase; never both.
        if pick[0].2 == Imp::Inv && pick[1].2 == Imp::Inv {
            let q = usize::from(direct[1].0 < direct[0].0);
            pick[q] = direct[q];
        }
        for (p, best) in pick.iter().enumerate() {
            self.af[n][p] = best.0;
            self.imp[n][p] = best.2;
            self.ok[n][p] = best.0.is_finite();
        }
        for p in self.phase_order(n) {
            t.arr[n][p] = self.arrival_of(t, n, p, self.imp[n][p]).unwrap_or(FS_INF);
        }
    }

    /// The phases of `n`, the one that is not an inverter first.
    fn phase_order(&self, n: usize) -> [usize; 2] {
        if self.imp[n][0] == Imp::Inv {
            [1, 0]
        } else {
            [0, 1]
        }
    }

    /// The area-flow pass with times: pass D when `by_arrival`, else the area-flow pass under
    /// the required times of `t`.
    fn flow_timed(&mut self, t: &mut Clock<'_>, by_arrival: bool) {
        self.settle(0, [(0.0, Imp::Source), (0.0, Imp::Source)]);
        t.arr[0] = [0, 0];
        for n in 1..self.ids.len() {
            if !self.is_logic(n) {
                self.settle_timed(
                    t,
                    n,
                    [(0.0, t.src[n], Imp::Source), (INF, FS_INF, Imp::None)],
                    true,
                );
            }
        }
        for oi in 0..self.order.len() {
            let n = self.order[oi] as usize;
            let mut direct: [Best; 2] = [(INF, FS_INF, Imp::None); 2];
            for ci in 0..self.count(n) {
                let c = self.cand(n, ci);
                let spread = |lits: &mut dyn Iterator<Item = (Lit, usize)>| -> Option<f64> {
                    let mut s = 0.0;
                    for (l, ph) in lits {
                        let x = self.loc(l.node().raw());
                        if !self.ok[x][ph] {
                            return None;
                        }
                        s += self.cost.share(self.af[x][ph], self.uses[x]);
                    }
                    Some(s)
                };
                let phases: Vec<(usize, f64)> = match c.kind {
                    Kind::Gate { cell, out_neg } => {
                        let mut it = c.inputs().iter().map(|l| (*l, usize::from(l.is_compl())));
                        spread(&mut it)
                            .map(|s| {
                                let at = self.site(n, out_neg.into(), c.inputs());
                                (usize::from(out_neg), self.cost.cell(cell, at) + s)
                            })
                            .into_iter()
                            .collect()
                    }
                    Kind::Alias { leaf, flip } => (0..2)
                        .filter_map(|p| {
                            let lp = p ^ usize::from(flip);
                            let mut it = std::iter::once((Lit::new(NodeId::new(leaf), false), lp));
                            spread(&mut it).map(|s| (p, s))
                        })
                        .collect(),
                };
                for (p, cost) in phases {
                    let imp = Imp::Cand(ci as u32);
                    let Some(a) = self.arrival_of(t, n, p, imp) else {
                        continue;
                    };
                    let better = if by_arrival {
                        (a, cost) < (direct[p].1, direct[p].0)
                    } else {
                        a <= t.req[n][p] && cost < direct[p].0
                    };
                    if better {
                        direct[p] = (cost, a, imp);
                    }
                }
            }
            if let Some((gi, p, cost)) = self.group_flow(n) {
                let imp = Imp::Group(gi);
                if let Some(a) = self.arrival_of(t, n, p, imp) {
                    let better = if by_arrival {
                        (a, cost) < (direct[p].1, direct[p].0)
                    } else {
                        a <= t.req[n][p] && cost < direct[p].0
                    };
                    if better {
                        direct[p] = (cost, a, imp);
                    }
                }
            }
            self.settle_timed(t, n, direct, by_arrival);
        }
    }

    /// The exact pass under required times: as [`State::exact`], each used phase choosing only
    /// among the implementations whose arrival meets its required time. Arrivals are kept
    /// current in visit order.
    fn exact_timed(&mut self, t: &mut Clock<'_>) {
        for oi in 0..self.order.len() {
            let n = self.order[oi] as usize;
            // The leaves of `n` may have moved earlier in this pass: both phases from them first,
            // so an inverter option reads the arrival of the other phase as it is now.
            for p in self.phase_order(n) {
                t.arr[n][p] = self.arrival_of(t, n, p, self.imp[n][p]).unwrap_or(FS_INF);
            }
            let (held, decide) = self.group_role(n);
            for p in self.phase_order(n) {
                if self.refs[n][p] == 0 || held == Some(p) {
                    t.arr[n][p] = self.arrival_of(t, n, p, self.imp[n][p]).unwrap_or(FS_INF);
                    continue;
                }
                let r = self.req_eff(t, n, p);
                let cur = self.imp[n][p];
                let mut best = (self.release(n, p, cur), cur);
                for opt in self.options(n, p) {
                    if opt == cur {
                        continue;
                    }
                    match self.arrival_of(t, n, p, opt) {
                        Some(a) if a <= r => {}
                        _ => continue,
                    }
                    let a = self.trial(n, p, opt);
                    if a < best.0 - self.cost.tie() {
                        best = (a, opt);
                    }
                }
                self.imp[n][p] = best.1;
                for (cn, cp) in self.children(n, p, best.1) {
                    self.bump(cn, cp, true);
                }
                t.arr[n][p] = self.arrival_of(t, n, p, best.1).unwrap_or(FS_INF);
            }
            if let Some(gi) = decide {
                self.decide(gi, Some(&mut *t));
                self.refresh(t, n);
            }
            if self.group_at[n] == NO_GROUP {
                self.swap(n, Some(&mut *t));
            }
            for p in 0..2 {
                if self.imp[n][p] == Imp::Inv {
                    t.arr[n][p] = self.arrival_of(t, n, p, Imp::Inv).unwrap_or(FS_INF);
                }
            }
        }
    }

    /// The required times of the used phases: `required` at the demands, then backwards over
    /// the chosen cover in reverse visit order, `req(leaf) = min over users of (req(user) -
    /// delay)`, the inverter phase of a node before the phase it reads.
    fn backward(&mut self, t: &mut Clock<'_>, required: &[(Lit, Fs)]) {
        t.req.iter_mut().for_each(|r| *r = [FS_INF; 2]);
        t.req_own.iter_mut().for_each(|r| *r = [FS_INF; 2]);
        for (d, r) in required {
            let x = self.loc(d.node().raw());
            let p = usize::from(d.is_compl());
            t.req[x][p] = t.req[x][p].min(*r);
            t.req_own[x][p] = t.req_own[x][p].min(*r);
        }
        let nodes: Vec<usize> = (0..self.ids.len()).filter(|&n| !self.is_logic(n)).collect();
        let order: Vec<usize> = self.order.iter().rev().map(|&n| n as usize).collect();
        for n in order.into_iter().chain(nodes) {
            let [a, b] = self.phase_order(n);
            for p in [b, a] {
                let r = t.req[n][p];
                if self.refs[n][p] == 0 || r == FS_INF {
                    continue;
                }
                match self.imp[n][p] {
                    Imp::None | Imp::Source => {}
                    Imp::Group(g) => {
                        let info = self.groups[g as usize];
                        let Some(ri) = info.roots.iter().position(|r| r.node as usize == n) else {
                            continue;
                        };
                        let r = sub(r, t.fo(n, p, info.cell));
                        for (slot, l) in info.ins[..usize::from(info.len)].iter().enumerate() {
                            if !t.gt[g as usize].dep[ri][slot] {
                                continue;
                            }
                            let x = self.loc(l.node().raw());
                            let q = usize::from(l.is_compl());
                            let (pin, out) =
                                (t.gt[g as usize].ins[slot], t.gt[g as usize].outs[ri]);
                            let d = t
                                .model
                                .arc_delay(info.cell, pin, out, t.load[n][p])
                                .unwrap_or(0);
                            t.req[x][q] = t.req[x][q].min(sub(r, d));
                            t.req_own[x][q] = t.req_own[x][q].min(sub(r, d));
                        }
                    }
                    Imp::Inv => {
                        let d = self.inv_delay(t, n, p).unwrap_or(0);
                        t.req[n][1 - p] = t.req[n][1 - p].min(sub(r, d));
                    }
                    Imp::Cand(i) => {
                        let pk = self.cands[self.cand_at[n] + i as usize];
                        let c = self.cand(n, i as usize);
                        match c.kind {
                            Kind::Alias { leaf, flip } => {
                                let x = self.loc(leaf);
                                let q = p ^ usize::from(flip);
                                t.req[x][q] = t.req[x][q].min(r);
                                t.req_own[x][q] = t.req_own[x][q].min(r);
                            }
                            Kind::Gate { cell, .. } => {
                                let r = sub(r, t.fo(n, p, cell));
                                for (slot, l) in c.inputs().iter().enumerate() {
                                    let x = self.loc(l.node().raw());
                                    let q = usize::from(l.is_compl());
                                    let pin = t.pins[pk.cell as usize][slot];
                                    let d = t.model.pin_delay(cell, pin, t.load[n][p]).unwrap_or(0);
                                    t.req[x][q] = t.req[x][q].min(sub(r, d));
                                    t.req_own[x][q] = t.req_own[x][q].min(sub(r, d));
                                }
                            }
                        }
                    }
                }
            }
        }
    }

    /// The arrivals of every node and phase from the chosen implementations, from scratch in
    /// visit order.
    fn forward(&self, t: &mut Clock<'_>) {
        t.arr[0] = [0, 0];
        let sources: Vec<usize> = (1..self.ids.len()).filter(|&n| !self.is_logic(n)).collect();
        let logic: Vec<usize> = self.order.iter().map(|&n| n as usize).collect();
        for n in sources.into_iter().chain(logic) {
            for p in self.phase_order(n) {
                t.arr[n][p] = self.arrival_of(t, n, p, self.imp[n][p]).unwrap_or(FS_INF);
            }
        }
    }

    /// The latest arrival of a demand.
    fn worst(&self, t: &Clock<'_>, demands: &[Lit]) -> Fs {
        demands
            .iter()
            .map(|d| t.arr[self.loc(d.node().raw())][usize::from(d.is_compl())])
            .max()
            .unwrap_or(0)
    }

    /// `SYN0413` for demand `d`, which the area cover implements and the delay cover cannot:
    /// the cells the model gives no delay for, by name.
    fn no_delay(&self, ir: &BitIr, m: BModuleId, t: &Clock<'_>, d: Lit) -> Diagnostic {
        let mut cells: Vec<LibCellId> = self
            .cells
            .iter()
            .enumerate()
            .filter(|(e, c)| {
                (0..6).any(|slot| {
                    let pin = t.pins[*e][slot];
                    slot < usize::from(self.cell_inputs(*e))
                        && t.model.pin_delay(**c, pin, 0.0).is_none()
                })
            })
            .map(|(_, c)| *c)
            .collect();
        if t.model.pin_delay(self.inv_cell, t.inv_pin, 0.0).is_none() {
            cells.push(self.inv_cell);
        }
        cells.sort_unstable();
        cells.dedup();
        let module = ir.module_name(m);
        let ids: Vec<u32> = cells.iter().map(|c| c.raw()).collect();
        Diagnostic::new(
            SYN0413,
            format!(
                "module `{module}`: the delay cover cannot implement literal {}: the delay model has no delay for an arc of {} of the cells that would",
                d.raw(),
                cells.len()
            ),
        )
        .with_payload(serde_json::json!({ "module": module, "literal": d.raw(), "cells": ids }))
    }

    /// The input count of the cell of entry `e` of `State::cells`: the inputs of a candidate
    /// that names it.
    fn cell_inputs(&self, e: usize) -> u8 {
        self.cands
            .iter()
            .find(|p| p.flags & Packed::WIRE == 0 && p.cell as usize == e)
            .map_or(0, |p| p.flags & 0b111)
    }

    /// `SYN0411` for the first demand whose arrival exceeds the time it is held to.
    fn check(
        &self,
        ir: &BitIr,
        m: BModuleId,
        t: &Clock<'_>,
        required: &[(Lit, Fs)],
        pass: &str,
    ) -> Result<(), Diagnostic> {
        for (d, r) in required {
            let a = t.arr[self.loc(d.node().raw())][usize::from(d.is_compl())];
            if a > *r {
                let module = ir.module_name(m);
                return Err(Diagnostic::new(
                    SYN0411,
                    format!(
                        "module `{module}`: after {pass} the literal {} arrives at {a} fs, later than its required time {r} fs",
                        d.raw()
                    ),
                )
                .with_payload(serde_json::json!({
                    "module": module, "literal": d.raw(), "arrival_fs": a, "required_fs": r, "pass": pass,
                })));
            }
        }
        Ok(())
    }
}

// ---- building the candidates ------------------------------------------------------------------

/// The logic nodes of the module with fanins first (node IDs): a depth-first post-order from the
/// lowest node ID, so the order is fixed by the IR.
pub(super) fn topological(ir: &BitIr, cuts: &Cuts) -> Vec<u32> {
    let logic = |n: NodeId| !cuts.mappable(n).is_empty();
    let at = |n: NodeId| cuts.index(n).expect("a node the cuts know");
    let mut state = vec![0u8; cuts.known().len()];
    let mut order = Vec::new();
    for root in cuts.nodes() {
        if !logic(root) || state[at(root)] != 0 {
            continue;
        }
        // A node is marked when it is entered, not when it is pushed: a fanin that another
        // fanin of the same node reads must come out first, so the fanins are taken one at a
        // time (`next` is the fanin to look at) and a node is emitted after all of them.
        let mut stack = vec![(root, 0usize)];
        state[at(root)] = 1;
        while let Some(&mut (n, ref mut next)) = stack.last_mut() {
            let fanins = ir.fanins(n);
            let mut entered = None;
            while *next < fanins.len() {
                let c = fanins[*next].node();
                *next += 1;
                if logic(c) && state[at(c)] == 0 {
                    entered = Some(c);
                    break;
                }
            }
            if let Some(c) = entered {
                state[at(c)] = 1;
                stack.push((c, 0));
            } else {
                stack.pop();
                state[at(n)] = 2;
                order.push(n.raw());
            }
        }
    }
    order
}

/// The ways to implement a node from its cuts, cheapest cells first within a cut, added to
/// `out`. One candidate per distinct way: the same wire, or the same output phase on the same
/// leaf literals (the first, hence the smallest, cell wins). `intern` gives the entry of a
/// cell in `State::cells`.
fn candidates(
    cuts: &[Cut],
    lib: &MatchLib,
    matcher: &mut BTreeMap<(u8, u64), Vec<Match>>,
    intern: &mut dyn FnMut(LibCellId) -> u32,
    out: &mut Vec<Packed>,
) {
    let mut seen: Vec<(Option<bool>, Vec<u32>)> = Vec::new();
    for (ci, c) in cuts.iter().enumerate() {
        let (keep, tt) = reduce(c);
        let leaves: Vec<NodeId> = keep.iter().map(|&i| c.leaves()[i]).collect();
        match leaves.len() {
            0 => {
                let key = (None, vec![0, u32::from(tt & 1 == 1)]);
                if !seen.contains(&key) {
                    seen.push(key);
                    out.push(alias(ci, None, tt & 1 == 1));
                }
            }
            1 => {
                let flip = tt & 0b11 == 0b01;
                let key = (None, vec![leaves[0].raw(), u32::from(flip)]);
                if !seen.contains(&key) {
                    seen.push(key);
                    out.push(alias(ci, Some(keep[0]), flip));
                }
            }
            k => {
                let found = matcher
                    .entry((k as u8, tt))
                    .or_insert_with(|| lib.matches_all(tt, k as u8));
                for mt in found.iter() {
                    // Every matched cell is a combinational cell of `k` variables, each a pin.
                    let pins = lib.var_pins(mt.cell).filter(|p| p.len() == k);
                    debug_assert!(pins.is_some(), "no pins for the matched cell {:?}", mt.cell);
                    let Some(pins) = pins else {
                        continue;
                    };
                    let mut vars: Vec<usize> = (0..k).collect();
                    vars.sort_by_key(|&i| pins[i]);
                    let mut ins = [Lit::FALSE; 6];
                    let mut packed = 0u32;
                    for (slot, &i) in vars.iter().enumerate() {
                        let leaf = usize::from(mt.perm[i]);
                        let neg = mt.in_neg >> i & 1 == 1;
                        ins[slot] = Lit::new(leaves[leaf], neg);
                        packed |= (keep[leaf] as u32 | u32::from(neg) << 3) << (4 * slot);
                    }
                    let mut key: Vec<u32> = ins[..k].iter().map(|l| l.raw()).collect();
                    key.sort_unstable();
                    let key = (Some(mt.out_neg), key);
                    if seen.contains(&key) {
                        continue;
                    }
                    seen.push(key);
                    out.push(Packed {
                        cell: intern(mt.cell),
                        ins: packed,
                        cut: u16::try_from(ci).expect("a node has at most u16::MAX cuts"),
                        flags: k as u8 | if mt.out_neg { Packed::NEG } else { 0 },
                    });
                }
            }
        }
    }
}

/// A wire from cut `cut` to the leaf at position `leaf` of it, or to the constant (`None`),
/// complemented when `flip`.
fn alias(cut: usize, leaf: Option<usize>, flip: bool) -> Packed {
    Packed {
        cell: 0,
        ins: leaf.unwrap_or(0) as u32,
        cut: u16::try_from(cut).expect("a node has at most u16::MAX cuts"),
        flags: 1
            | Packed::WIRE
            | if flip { Packed::NEG } else { 0 }
            | if leaf.is_none() { Packed::CONST } else { 0 },
    }
}
