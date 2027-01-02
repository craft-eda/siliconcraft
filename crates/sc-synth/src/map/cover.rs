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
//!   RTL constant, and the tie cells come later from the stage `ties`;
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

use craft_api::diag::Diagnostic;
use craft_bit::{BModuleId, BitIr, Lit};
use craft_core::id::LibCellId;
use sc_check::comb_cut;

use super::delay::Fs;
use super::engine::CoverInput;
use super::engine::area_mapper;
use super::engine::cuts::Cuts;
use super::multi::Group;
use super::timed::DelayInputs;
use crate::matchlib::MatchLib;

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
/// The stage `ties` after mapping.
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
    /// its pass-D arrival when that was later (relaxed), or with [`Relax::Slack`] its required
    /// time moved later by the worst pass-D miss of the module;
    /// [`FS_INF`](super::delay::FS_INF) when unconstrained.
    pub required: Vec<(Lit, Fs)>,
    /// The demands whose pass-D arrival was later than their required time (relaxed).
    pub relaxed: u32,
    /// Of the missed demands, the one of the latest pass-D arrival: that arrival and its own
    /// required time. `(0, 0)` without a miss.
    pub latest_miss: (Fs, Fs),
    /// The latest arrival of a demand after pass D, and after each later pass.
    pub worst: Vec<Fs>,
}

/// How [`cover_timed`] relaxes the outputs whose pass-D arrival misses their required time.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Relax {
    /// Each missed output is relaxed to its own pass-D arrival (`map.relax = per_output`).
    #[default]
    PerOutput,
    /// Every output is relaxed by the worst pass-D slack of the module (`map.relax = slack`):
    /// its required time is moved later by the largest miss of an output, so the area recovery
    /// leaves no output with less slack than the worst that pass D reached. A module without a
    /// miss keeps its required times. With one required time for every output this is the
    /// rule of the published mappers, which require the outputs at the latest delay-optimal
    /// arrival.
    Slack,
    /// A test fault: when an output is missed, every output is relaxed to at least the latest
    /// pass-D arrival of the module, whatever its own required time is, so an output with an
    /// early required time may end with less slack than the worst that pass D reached.
    #[cfg(feature = "testing")]
    Latest,
}

impl Relax {
    /// The mode of a value of the knob `map.relax`, which the knob registry keeps to
    /// `per_output` and `slack`.
    #[must_use]
    pub fn of_knob(value: &str) -> Relax {
        if value == "per_output" {
            Relax::PerOutput
        } else {
            Relax::Slack
        }
    }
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
        role_nodes: &[],
        ir,
        module: m,
        cuts,
        lib,
        demands,
        groups,
        exact,
        exact_stop: false,
        flop_qn: &[],
        timed: None,
        live: None,
        chunk_cost: craft_kernel::TASK_COST,
    };
    let r = area_mapper(lib).cover(&input)?;
    Ok((r.cover, r.stats.ties))
}

/// The cover of `demands` for delay, then for area under required times: pass D chooses per
/// node and phase the candidate of least arrival (ties by area flow, then candidate order);
/// demands whose pass-D arrival misses their required time are relaxed (to their own arrival,
/// or every demand by the worst slack of the module, see [`Relax`]); required times
/// are propagated backwards over the chosen cover; then the area-flow pass and `exact` exact
/// passes choose only among candidates whose arrival meets the required time of their node,
/// with required times recomputed before each exact pass. After each pass a forward walk
/// checks every demand against its required time.
///
/// The arrival of a candidate is the latest over its leaves of the leaf arrival plus the pin
/// delay of the model ([`MatchDelay::pin_delay`](super::delay::MatchDelay::pin_delay)), plus the fanout delay of its root cell at
/// the node load ([`MatchDelay::fanout_delay`](super::delay::MatchDelay::fanout_delay)) and the wire delay. The load of a node is
/// [`MatchDelay::c_ref_ff`](super::delay::MatchDelay::c_ref_ff) per fanin of a logic node plus the capacitance of the sink of each
/// of its demands ([`DelayInputs::sink_caps`]), one `C_ref` without sinks, plus the wire
/// capacitance of the wire model for that shape. A cell with a pin the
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
    timed: &DelayInputs<'_>,
) -> Result<Cover, Diagnostic> {
    cover_timed_groups(ir, m, cuts, lib, exact, demands, timed, &[])
}

/// As [`cover_timed`], with cells that have several outputs: each [`Group`] is a candidate for
/// both of its roots, as in [`cover_groups`], and the cell is charged once.
///
/// The arrival of a root on a group is the latest over the inputs the root's function depends on
/// of the leaf arrival plus the delay of the arc from that input pin to the output pin
/// ([`MatchDelay::arc_delay`](super::delay::MatchDelay::arc_delay)), plus the fanout delay of the cell at the load of the root. A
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
    timed: &DelayInputs<'_>,
    groups: &[Group],
) -> Result<Cover, Diagnostic> {
    let input = CoverInput {
        role_nodes: &[],
        ir,
        module: m,
        cuts,
        lib,
        demands,
        groups,
        exact,
        exact_stop: false,
        flop_qn: &[],
        timed: Some(timed),
        live: None,
        chunk_cost: craft_kernel::TASK_COST,
    };
    Ok(area_mapper(lib).cover(&input)?.cover)
}
