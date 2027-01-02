//! The cover state of the engine: the implementation of every phase of every node, the
//! reference counts, the area-flow pass, the exact passes, the selection from the demands and
//! the emit of the gates, and the entry points of the area and the delay cover over an
//! [`Objective`].
//!
//! Every table is indexed by the dense local index of the module, so the state costs memory in
//! proportion to the module and never to the design.
//!
//! The area cover visits the nodes by level, and inside a level by node ID (`level_order`). The exact local-area step of Mishchenko, Chatterjee and Brayton (TCAD
//! 2007) proceeds in topological order; the source gives no argument for one such order. The
//! delay cover visits in depth-first order (`topological`). The candidates come from
//! [`Candidates`], the values and the prices from the objective. See the module `cover` for
//! what a cover is.

#![allow(
    clippy::cast_possible_truncation,
    clippy::expect_used,
    reason = "a module has fewer than MAX_NODES nodes, a cut has at most six leaves, and every node a lookup asks for is in the sorted ID list that the cuts and the demands built"
)]

use std::collections::BTreeMap;

use craft_api::diag::Diagnostic;
use craft_api::live::{Live, PhaseGuard};
use craft_bit::{BModuleId, BitIr, Lit, NodeId};
use craft_core::id::LibCellId;
use craft_kernel::threads;

use super::cands::{Cand, Candidates, CellSet, Kind, Packed, reduce};
use super::ledger::{Global, Imp, Ledger};
use super::objective::Objective;
use super::rounds::{self, Config, NodeBody, RoundStats};
use super::{CoverInput, CoverResult, EngineStats};
use crate::codes::{SYN0401, SYN0405, SYN0407, SYN0408};
use crate::map::cost::Site;
use crate::map::cover::{Cover, FlopComplement, Gate};
use crate::map::engine::cuts::{Cuts, MAX_LEAVES};
use crate::map::multi::Group;
use crate::matchlib::{Excluded, FlopTwin, Reason};

/// The phase `name` of the step when the cover is timed (`CoverInput::live`).
pub(in crate::map) fn phase(live: Option<&Live>, name: &'static str) -> Option<PhaseGuard> {
    live.map(|l| l.phase(name))
}

/// The phase of the first exact pass and of every exact pass after it.
pub(in crate::map) const EXACT_PHASES: [&str; 2] = ["exact_1", "exact_2"];

/// The cover of the engine under any objective: the flow pass, the reference counts and the
/// exact passes of [`State`], which name no unit. `CoverResult::objective` and `Cover::objective_passes` are the sums of the
/// own costs, `cell_area` the Liberty area.
pub(in crate::map) fn cover_on<O: Objective<Value = f64, Mark = ()>>(
    input: &CoverInput<'_>,
    obj: &O,
) -> Result<CoverResult, Diagnostic> {
    // The rounds run on a pool of more than one thread, and not in a module that runs as one
    // task among others; the cover is the same on every path (see `exact_mode`).
    let mode = exact_mode(input.chunk_cost);
    cover_with(input, obj, mode)
}

/// How the exact passes of the area cover run.
#[derive(Clone, Copy, Debug)]
pub(in crate::map) enum ExactMode {
    /// One visit after the other, on the global state.
    Serial,
    /// In rounds (`engine/rounds.rs`), with the prefix cost of the round. The cover is the
    /// serial one at any prefix cost and any thread count.
    Rounds(u64),
    /// In rounds in which every node after the first is taken as failed, so that each round
    /// commits one node (the worst case of the round path; the cover is still the serial one).
    #[cfg(test)]
    RoundsFailing(u64),
}

/// What a run of the cover engine reads: [`CoverInput`] with the cells given by a [`CellSet`]
/// (the library of the cell mapper, or the virtual cells of the LUT cover).
#[derive(Clone, Copy)]
pub(in crate::map) struct Run<'a, L: CellSet + ?Sized> {
    pub ir: &'a BitIr,
    pub module: BModuleId,
    pub cuts: &'a Cuts,
    pub lib: &'a L,
    pub demands: &'a [Lit],
    pub role_nodes: &'a [u32],
    pub groups: &'a [Group],
    pub exact: u8,
    /// See [`CoverInput::exact_stop`].
    pub exact_stop: bool,
    pub flop_qn: &'a [(u32, FlopTwin)],
    pub live: Option<&'a Live>,
    pub chunk_cost: u64,
}

impl<'a> CoverInput<'a> {
    /// The run over the library of the input.
    pub(in crate::map) fn run(&self) -> Run<'a, crate::matchlib::MatchLib> {
        Run {
            ir: self.ir,
            module: self.module,
            cuts: self.cuts,
            lib: self.lib,
            demands: self.demands,
            role_nodes: self.role_nodes,
            groups: self.groups,
            exact: self.exact,
            exact_stop: self.exact_stop,
            flop_qn: self.flop_qn,
            live: self.live,
            chunk_cost: self.chunk_cost,
        }
    }
}

/// What a cover run gives before the library folds its constants: the cover, the objective, the
/// statistics, and for a set whose cells are tables (`CellSet::TABLES`) the function of each
/// chosen gate as (root node, table), ascending by root.
pub(in crate::map) struct Covered {
    pub cover: Cover,
    pub objective: f64,
    pub stats: EngineStats,
    pub tables: Vec<(u32, u64)>,
}

/// The exact mode of a run: rounds on a pool of more than one thread when the module runs
/// alone, serial otherwise (see [`cover_on`]).
pub(in crate::map) fn exact_mode(chunk_cost: u64) -> ExactMode {
    if threads() > 1 && chunk_cost != u64::MAX {
        ExactMode::Rounds(rounds::PREFIX_COST)
    } else {
        ExactMode::Serial
    }
}

/// [`cover_on`] with the mode of the exact passes given.
pub(in crate::map) fn cover_with<O: Objective<Value = f64, Mark = ()>>(
    input: &CoverInput<'_>,
    obj: &O,
    mode: ExactMode,
) -> Result<CoverResult, Diagnostic> {
    let c = cover_run(&input.run(), obj, mode)?;
    let mut cover = c.cover;
    crate::map::fold::fold_constant_pins(&mut cover, input.lib, &input.external_reads());
    let cell_area = cover.area;
    Ok(CoverResult {
        cover,
        cell_area,
        objective: c.objective,
        stats: c.stats,
        notes: Vec::new(),
    })
}

/// The area cover over any set of cells: the flow pass, the reference counts and the exact
/// passes. The library folds the constant pins of the result afterwards.
pub(in crate::map) fn cover_run<L: CellSet + ?Sized, O: Objective<Value = f64, Mark = ()>>(
    run: &Run<'_, L>,
    obj: &O,
    mode: ExactMode,
) -> Result<Covered, Diagnostic> {
    let Run {
        ir,
        module: m,
        cuts,
        lib,
        demands,
        role_nodes,
        groups,
        exact,
        exact_stop,
        flop_qn,
        live,
        chunk_cost,
    } = *run;
    let (mut st, mut led) = {
        let _p = phase(live, "candidates");
        State::new(
            ir, cuts, lib, demands, groups, flop_qn, obj, chunk_cost, AREA_VISIT,
        )
    };
    {
        let _p = phase(live, "flow");
        st.flow(&mut led);
    }
    if let Some(d) = demands
        .iter()
        .find(|d| !st.ok[st.loc(d.node().raw())][usize::from(d.is_compl())])
    {
        return Err(st.explain(ir, m, cuts, lib, *d));
    }
    let pinned;
    {
        let _p = phase(live, "references");
        st.select(&mut led, demands);
        pinned = st.select_roles(&mut led, role_nodes);
    }
    let mut passes = vec![st.objective(&led)];
    let mut rounds = [RoundStats::default(); 2];
    for i in 0..exact {
        let which = usize::from(i).min(EXACT_PHASES.len() - 1);
        let _p = phase(live, EXACT_PHASES[which]);
        match mode {
            ExactMode::Serial => st.exact(&mut led),
            ExactMode::Rounds(prefix_cost) => {
                let r = st.exact_rounds(&mut led, Config::new(prefix_cost));
                rounds[which].add(&r);
            }
            #[cfg(test)]
            ExactMode::RoundsFailing(prefix_cost) => {
                let cfg = Config::new(prefix_cost).failing_after_first();
                let r = st.exact_rounds(&mut led, cfg);
                rounds[which].add(&r);
            }
        }
        passes.push(st.objective(&led));
        // A pass that did not lower the objective by more than the tolerance of a choice is the
        // last one: a pass takes a cheaper choice only beyond that tolerance, and a choice
        // between equals moves the sum by less.
        if exact_stop && passes[passes.len() - 1] >= passes[passes.len() - 2] - obj.tie() {
            break;
        }
    }
    st.release_roles(&mut led, &pinned);
    let (gates, wires, flop_qn) = {
        let _p = phase(live, "emit");
        st.emit(&led)
    };
    let cell_area = st.cell_area(&led, lib);
    let objective = st.objective(&led);
    let tables = if L::TABLES {
        st.tables(&led)
    } else {
        Vec::new()
    };
    let cover = Cover {
        gates,
        wires,
        flop_qn,
        area: cell_area,
        objective_passes: passes,
        timing: None,
    };
    Ok(Covered {
        cover,
        objective,
        stats: EngineStats {
            ties: led.ties,
            exact: rounds,
            ..st.footprint()
        },
        tables,
    })
}

// ---- the state --------------------------------------------------------------------------------

/// Every table is indexed by a dense local index, the position of the node in `ids`, so a module
/// costs memory in proportion to its own size and not to the size of the design. The local
/// order is the order of the node IDs. The candidates of all nodes are in one list.
pub(in crate::map) struct State<'a, O: Objective> {
    inv_cell: LibCellId,
    /// The values and prices of every cell, inverter and group, and the tie tolerance.
    obj: &'a O,
    /// The estimated number of uses of each node, fixed for the run (`State::estimate`).
    uses: Vec<f64>,
    /// The cuts the candidates were made from.
    cuts: &'a Cuts,
    /// The IDs of the nodes the cover knows, ascending: those of the cuts and of the demands.
    ids: Vec<u32>,
    /// Logic nodes (local indices) in the visit order of the cover (`Visit`), fanins first.
    order: Vec<u32>,
    logic: Vec<bool>,
    /// The candidates of the nodes (the engine's [`Candidates`]).
    cd: Candidates,
    ok: Vec<[bool; 2]>,
    af: Vec<[O::Value; 2]>,
    /// The groups (cells with several outputs).
    groups: Vec<GInfo>,
    /// The group of each node by the phase it carries, `NO_GROUP` for none. A (node, phase) is
    /// the root of at most one group; a node can be the root of two, one for each phase (the
    /// two wirings of a pair that tie, a cell that is its own dual), and the cover chooses.
    group_at: Vec<[u32; 2]>,
    /// The flop sources whose complement can be the second output of a twin cell, as (local
    /// index, twin), ascending: a few entries, searched, so no table per node.
    qn: Vec<(usize, FlopTwin)>,
}

/// The per-node body of the exact area pass as `rounds` runs it.
struct StateVisit<'s, 'a, O: Objective>(&'s State<'a, O>);

impl<O: Objective<Mark = ()>> NodeBody for StateVisit<'_, '_, O> {
    fn visit(&self, n: usize, l: &mut impl Ledger) {
        self.0.visit(n, l);
    }
}

/// No group.
const NO_GROUP: u32 = u32::MAX;

/// The (node, phase) pairs that one implementation uses: at most `MAX_LEAVES` (a cut or a cell
/// has at most that many inputs), in a fixed array, so decoding a candidate allocates nothing.
#[derive(Clone, Copy)]
pub(in crate::map) struct Kids {
    len: u8,
    v: [(usize, usize); MAX_LEAVES],
}

impl Kids {
    fn new() -> Self {
        Kids {
            len: 0,
            v: [(0, 0); MAX_LEAVES],
        }
    }

    fn one(e: (usize, usize)) -> Self {
        let mut k = Kids::new();
        k.push(e);
        k
    }

    pub(in crate::map) fn push(&mut self, e: (usize, usize)) {
        self.v[usize::from(self.len)] = e;
        self.len += 1;
    }

    pub(in crate::map) fn as_slice(&self) -> &[(usize, usize)] {
        &self.v[..usize::from(self.len)]
    }
}

/// What a delay objective sizes its tables by (see `State::shape`).
pub(in crate::map) struct Shape {
    /// The raw IDs of the nodes the cover knows, ascending.
    pub ids: Vec<u32>,
    /// Which of them are logic nodes.
    pub logic: Vec<bool>,
    /// The number of logic fanins that read each.
    pub logic_reads: Vec<u32>,
    /// The cells of the candidates, with the input count of each.
    pub cells: Vec<(LibCellId, u8)>,
    /// The inverter.
    pub inv_cell: LibCellId,
    /// The groups.
    pub groups: Vec<ShapeGroup>,
}

/// A group as the delay model reads it.
pub(in crate::map) struct ShapeGroup {
    pub cell: LibCellId,
    /// The input count.
    pub len: u8,
    /// The two roots: local node, the phase the output carries, the position of the output among
    /// the output pins of the cell.
    pub roots: [(u32, u8, u8); 2],
}

/// What the implementation of a used phase reads, for the required-time walk.
pub(in crate::map) enum Use {
    /// A source or nothing: it reads no phase.
    Leaf,
    /// An inverter on the other phase of the node.
    Inverter,
    /// A wire from phase `q` of local node `x`.
    Wire { x: usize, q: usize },
    /// A cell whose inputs read the (node, phase) pairs `leaves`, in master pin order.
    Cell { cell: LibCellId, leaves: Kids },
    /// The output at position `out` of a cell with several outputs, read through the (node,
    /// phase) pairs `ins` in cell input order.
    Group {
        cell: LibCellId,
        out: usize,
        ins: Kids,
    },
}

/// A read-only view of the cover a pass chose: the visit order, which phases are used and what
/// each implementation reads. The required-time walk of `map/timed.rs` reads the cover through
/// it and changes nothing.
pub(in crate::map) struct CoverView<'s, 'a, O: Objective> {
    st: &'s State<'a, O>,
    led: &'s Global,
}

impl<O: Objective> CoverView<'_, '_, O> {
    /// The number of nodes.
    pub(in crate::map) fn len(&self) -> usize {
        self.st.ids.len()
    }

    /// The local index of the node of `l`.
    pub(in crate::map) fn local(&self, l: Lit) -> usize {
        self.st.loc(l.node().raw())
    }

    /// The nodes in the order of a backward walk: the logic nodes against the visit order, then
    /// the others ascending.
    pub(in crate::map) fn backward_order(&self) -> Vec<usize> {
        let mut v: Vec<usize> = self.st.order.iter().rev().map(|&n| n as usize).collect();
        v.extend((0..self.len()).filter(|&n| !self.st.is_logic(n)));
        v
    }

    /// The two phases of `n`, the inverter first: the order of a backward walk, which sends the
    /// required time of an inverter phase to the phase it reads before that is read itself.
    pub(in crate::map) fn phases_backward(&self, n: usize) -> [usize; 2] {
        if self.led.imp[n][0] == Imp::Inv {
            [0, 1]
        } else {
            [1, 0]
        }
    }

    /// Whether (`n`, `p`) has a user.
    pub(in crate::map) fn used(&self, n: usize, p: usize) -> bool {
        self.led.refs[n][p] > 0
    }

    /// What the implementation of (`n`, `p`) reads.
    pub(in crate::map) fn reads(&self, n: usize, p: usize) -> Use {
        let st = self.st;
        match self.led.imp[n][p] {
            Imp::None | Imp::Source => Use::Leaf,
            Imp::Inv => Use::Inverter,
            Imp::Group(g) => {
                let info = &st.groups[g as usize];
                match info.roots.iter().position(|r| r.node as usize == n) {
                    None => Use::Leaf,
                    Some(ri) => {
                        let mut ins = Kids::new();
                        for l in &info.ins[..usize::from(info.len)] {
                            ins.push((st.loc(l.node().raw()), usize::from(l.is_compl())));
                        }
                        Use::Group {
                            cell: info.cell,
                            out: usize::from(info.roots[ri].pos),
                            ins,
                        }
                    }
                }
            }
            Imp::Cand(i) => {
                let c = st.cand(n, i as usize);
                match c.kind {
                    Kind::Alias { leaf, flip } => Use::Wire {
                        x: st.loc(leaf),
                        q: p ^ usize::from(flip),
                    },
                    Kind::Gate { cell, .. } => Use::Cell {
                        cell,
                        leaves: st.gate_kids(&c),
                    },
                }
            }
        }
    }
}

// During an exact pass the state minus the ledger is only read, so threads may share it: this
// fails to compile if a field is not `Sync`.
#[allow(
    dead_code,
    reason = "the functions are never called: the bounds are checked when they compile"
)]
const _: () = {
    fn sync<T: Sync>() {}
    fn read_only_part<'a, O: Objective + 'a>() {
        sync::<State<'a, O>>();
        sync::<Global>();
    }
};

/// The visit order of the area cover and of the delay cover. Both entry points and the test
/// probe read these, so a change of either shows in the tests.
pub(in crate::map) const AREA_VISIT: Visit = Visit::Level;
pub(in crate::map) const DELAY_VISIT: Visit = Visit::Depth;

/// Which order [`visit_probe`] takes: the one an entry point uses, or one named.
#[cfg(test)]
#[derive(Clone, Copy)]
pub(in crate::map) enum Probe {
    Area,
    Delay,
    Level,
    Depth,
}

/// The visit order of the cover and its area-flow values, as (raw node ID, the value of each
/// phase as bits) in visit order: what a test reads to see which order a cover takes and that
/// the flow values do not depend on it.
#[cfg(test)]
pub(in crate::map) fn visit_probe<O: Objective<Value = f64, Mark = ()>>(
    input: &CoverInput<'_>,
    obj: &O,
    which: Probe,
) -> Vec<(u32, [u64; 2])> {
    let (mut st, mut led) = probe_state(input, obj, which);
    st.flow(&mut led);
    st.order
        .iter()
        .map(|&n| {
            let n = n as usize;
            (st.ids[n], [st.af[n][0].to_bits(), st.af[n][1].to_bits()])
        })
        .collect()
}

/// The state of the cover under the order `which`, for the probes.
#[cfg(test)]
fn probe_state<'a, O: Objective<Value = f64, Mark = ()>>(
    input: &CoverInput<'a>,
    obj: &'a O,
    which: Probe,
) -> (State<'a, O>, Global) {
    let visit = match which {
        Probe::Area => AREA_VISIT,
        Probe::Delay => DELAY_VISIT,
        Probe::Level => Visit::Level,
        Probe::Depth => Visit::Depth,
    };
    State::new(
        input.ir,
        input.cuts,
        input.lib,
        input.demands,
        input.groups,
        input.flop_qn,
        obj,
        input.chunk_cost,
        visit,
    )
}

/// The groups the cover took, as (raw ID of the earlier root, raw ID of the later root) in the
/// order of the groups; the later root decides the group. A test reads it to see which root
/// decides under an order.
#[cfg(test)]
pub(in crate::map) fn group_roots<O: Objective<Value = f64, Mark = ()>>(
    input: &CoverInput<'_>,
    obj: &O,
    which: Probe,
) -> Vec<(u32, u32)> {
    let (st, _) = probe_state(input, obj, which);
    st.groups
        .iter()
        .map(|g| {
            let late = usize::from(g.late);
            (
                st.ids[g.roots[1 - late].node as usize],
                st.ids[g.roots[late].node as usize],
            )
        })
        .collect()
}

/// The order in which the passes visit the logic nodes. Every order is topological (fanins
/// first). The area-flow and the selection passes take any topological order; the exact passes
/// and the choice of the later root of a group depend on it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::map) enum Visit {
    /// Depth-first post-order from the lowest node ID (`topological`): the order of the delay
    /// cover.
    Depth,
    /// By level, then by node ID (`level_order`): the order of the area cover. The pass sees the
    /// whole body; only the order of the visits is fixed.
    Level,
}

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

impl<'a, O: Objective> State<'a, O> {
    #[allow(
        clippy::too_many_arguments,
        reason = "the module's IR, cuts and library, its demands, groups and twins, the objective and the chunk cost of the candidates"
    )]
    pub(in crate::map) fn new<L: CellSet + ?Sized>(
        ir: &BitIr,
        cuts: &'a Cuts,
        lib: &L,
        demands: &[Lit],
        groups: &[Group],
        flop_qn: &[(u32, FlopTwin)],
        obj: &'a O,
        chunk_cost: u64,
        visit: Visit,
    ) -> (State<'a, O>, Global) {
        let mut ids: Vec<u32> = cuts.known().to_vec();
        ids.extend(demands.iter().map(|d| d.node().raw()));
        ids.sort_unstable();
        ids.dedup();
        let n_nodes = ids.len();
        let inv_cell = lib.inverter_cell();
        let mut st = State {
            inv_cell,
            obj,
            uses: Vec::new(),
            cuts,
            cd: Candidates::empty(),
            ids,
            order: Vec::new(),
            logic: vec![false; n_nodes],
            ok: vec![[false; 2]; n_nodes],
            af: vec![[obj.none(); 2]; n_nodes],
            groups: Vec::new(),
            group_at: vec![[NO_GROUP; 2]; n_nodes],
            qn: Vec::new(),
        };
        for &(node, twin) in flop_qn {
            if let Ok(i) = st.ids.binary_search(&node) {
                st.qn.push((i, twin));
            }
        }
        st.order = match visit {
            Visit::Depth => topological(ir, cuts)
                .into_iter()
                .map(|n| st.loc(n) as u32)
                .collect(),
            Visit::Level => st.level_order(ir, cuts, chunk_cost),
        };
        for &n in &st.order {
            st.logic[n as usize] = true;
        }
        // The candidates in local order: those of a node do not depend on the order in which
        // the nodes are visited, so the engine makes them in parallel.
        st.cd = Candidates::build(cuts, lib, &st.ids, &st.logic, chunk_cost);
        st.add_groups(lib, groups);
        st.uses = st.estimate(ir, demands);
        // The implementations and the counts, apart from the tables that a pass only reads.
        let g = Global {
            imp: vec![[Imp::None; 2]; n_nodes],
            refs: vec![[0; 2]; n_nodes],
            grefs: vec![0; st.groups.len()],
            arr: vec![[0; 2]; n_nodes],
            ties: 0,
        };
        (st, g)
    }

    /// The logic nodes by level, then by node ID (see [`Visit::Level`]): the nodes that have
    /// mappable cuts, as local indices. The module's
    /// `chunk_cost`, a number of cuts as for the candidates, decides whether the order is made in
    /// parallel: a module whose cuts fit one chunk (`u64::MAX` for a module that runs as one task
    /// among others) makes it on its own thread and opens no parallel range.
    fn level_order(&self, ir: &BitIr, cuts: &Cuts, chunk_cost: u64) -> Vec<u32> {
        let n = self.ids.len();
        let parallel = cuts.total() as u64 > chunk_cost;
        let is_logic = |i: usize| {
            let n = NodeId::new(self.ids[i]);
            cuts.index(n).is_some() && !cuts.mappable(n).is_empty()
        };
        let logic: Vec<bool> = if parallel {
            craft_kernel::map_range(n, is_logic)
        } else {
            (0..n).map(is_logic).collect()
        };
        super::body::level_order(
            &logic,
            |i| {
                let [a, b] = ir.fanins(NodeId::new(self.ids[i]));
                [
                    self.loc(a.node().raw()) as u32,
                    self.loc(b.node().raw()) as u32,
                ]
            },
            parallel,
        )
    }

    /// Enters `groups` in the table: those whose roots and leaves the cover knows and whose
    /// roots are logic nodes that no earlier group has taken.
    fn add_groups<L: CellSet + ?Sized>(&mut self, lib: &L, groups: &[Group]) {
        if groups.is_empty() {
            return;
        }
        let mut rank = vec![u32::MAX; self.ids.len()];
        for (i, &n) in self.order.iter().enumerate() {
            rank[n as usize] = i as u32;
        }
        for g in groups {
            let Some(cell) = lib.multi_cell(g.cell) else {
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
                known &= self.logic[n] && self.group_at[n][usize::from(r.compl)] == NO_GROUP;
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
                self.group_at[r.node as usize][usize::from(r.phase)] = gi;
            }
            self.groups.push(GInfo {
                cell: g.cell,
                len: g.size,
                ins,
                roots,
                late,
            });
        }
    }

    /// The bytes of the tables and the candidates of the cover and the nodes they are sized
    /// by, as the statistics of the engine (`ties` left at 0).
    pub(in crate::map) fn footprint(&self) -> EngineStats {
        let n = self.ids.len();
        let per_node = std::mem::size_of::<u32>() * 4 // ids, order, group_at (two phases)
            + std::mem::size_of::<f64>() // uses
            + 1 // logic
            + 2 * (std::mem::size_of::<Imp>() + 1 + std::mem::size_of::<u32>())
            + 2 * std::mem::size_of::<O::Value>(); // af
        EngineStats {
            ties: 0,
            bytes: (n * per_node + self.cd.bytes()) as u64,
            nodes: n as u64,
            chunks: self.cd.chunk_count() as u64,
            exact: [RoundStats::default(); 2],
        }
    }

    /// The number of candidates of node `n`.
    fn count(&self, n: usize) -> usize {
        self.cd.count(n)
    }

    /// Candidate `i` of node `n`.
    fn cand(&self, n: usize, i: usize) -> Cand {
        self.cd.cand(self.cuts, n, i)
    }

    /// The candidates of node `n`, in order.
    fn cands_of(&self, n: usize) -> impl Iterator<Item = Cand> + '_ {
        (0..self.count(n)).map(move |i| self.cand(n, i))
    }

    /// The local index of the node with ID `raw`.
    pub(super) fn loc(&self, raw: u32) -> usize {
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
        self.obj.own_inverter(at)
    }

    /// The own price of the cell of group `g`, asked at its deciding root.
    fn group_price(&self, g: &GInfo) -> f64 {
        let r = &g.roots[usize::from(g.late)];
        let at = self.site(r.node as usize, r.phase, &g.ins[..usize::from(g.len)]);
        self.obj.own_group(g.cell, at)
    }

    // ---- the area-flow pass ----

    /// Sets `af`, `ok` and `imp` of a node from the cost of its best implementation of each
    /// phase: the direct ones, then the other phase plus an inverter.
    fn settle(&mut self, led: &mut Global, n: usize, direct: [(O::Value, Imp); 2]) {
        for p in 0..2 {
            let leaf = [Lit::new(self.node(n), p == 0)];
            let alt = self
                .obj
                .inverted(direct[1 - p].0, self.site(n, p as u8, &leaf));
            let (value, imp) =
                if self.obj.is_some(&direct[p].0) && !self.obj.better(&alt, &direct[p].0) {
                    direct[p]
                } else if self.obj.is_some(&alt) {
                    (alt, Imp::Inv)
                } else {
                    (self.obj.none(), Imp::None)
                };
            self.af[n][p] = value;
            led.imp[n][p] = imp;
            self.ok[n][p] = self.obj.is_some(&value);
        }
        self.refresh_arr(led, n);
    }

    /// The area-flow pass. A node's value reads only the values of the leaves of its candidates,
    /// which all lie in its fanin cone, so any topological order gives the same values: the pass
    /// runs in the visit order of the cover without changing a value
    /// (`tests::the_flow_values_do_not_depend_on_the_visit_order`).
    pub(in crate::map) fn flow(&mut self, led: &mut Global) {
        // A constant is free in both values.
        let free = |me: &Self, n: usize, p: u8| me.obj.source(me.site(n, p, &[]));
        self.settle(
            led,
            0,
            [
                (free(self, 0, 0), Imp::Source),
                (free(self, 0, 1), Imp::Source),
            ],
        );
        for n in 0..self.ids.len() {
            if n != 0 && !self.is_logic(n) {
                self.settle(
                    led,
                    n,
                    [
                        (free(self, n, 0), Imp::Source),
                        (self.obj.none(), Imp::None),
                    ],
                );
            }
        }
        // The shared values of the leaves of a candidate, in leaf order.
        let mut shared: Vec<O::Value> = Vec::with_capacity(6);
        for oi in 0..self.order.len() {
            let n = self.order[oi] as usize;
            let mut direct = [(self.obj.none(), Imp::None); 2];
            for (ci, c) in self.cands_of(n).enumerate() {
                let spread = |lits: &[(Lit, usize)], shared: &mut Vec<O::Value>| -> bool {
                    shared.clear();
                    for (l, ph) in lits {
                        let x = self.loc(l.node().raw());
                        if !self.ok[x][*ph] {
                            return false;
                        }
                        shared.push(self.obj.share(self.af[x][*ph], self.uses[x]));
                    }
                    true
                };
                match c.kind {
                    Kind::Gate { cell, out_neg } => {
                        let lits: Vec<(Lit, usize)> = c
                            .inputs()
                            .iter()
                            .map(|l| (*l, usize::from(l.is_compl())))
                            .collect();
                        let p = usize::from(out_neg);
                        if spread(&lits, &mut shared) {
                            let at = self.site(n, out_neg.into(), c.inputs());
                            let v = self.obj.cell(cell, at, &shared);
                            if self.obj.better(&v, &direct[p].0) {
                                direct[p] = (v, Imp::Cand(ci as u32));
                            }
                        }
                    }
                    Kind::Alias { leaf, flip } => {
                        for (p, d) in direct.iter_mut().enumerate() {
                            let lp = p ^ usize::from(flip);
                            if spread(&[(Lit::new(NodeId::new(leaf), false), lp)], &mut shared) {
                                let lits = [Lit::new(NodeId::new(leaf), false)];
                                let v = self.obj.wire(shared[0], self.site(n, p as u8, &lits));
                                if self.obj.better(&v, &d.0) {
                                    *d = (v, Imp::Cand(ci as u32));
                                }
                            }
                        }
                    }
                }
            }
            // Whether a cell, a wire or an inverter on one of them implements the node.
            let alone = !direct.iter().any(|d| self.obj.is_some(&d.0));
            for (gi, p, v) in self.group_flows(n).into_iter().flatten() {
                let cell = self.groups[gi as usize].cell;
                if !self
                    .obj
                    .admits_group(self.site(n, p as u8, &[]), &v, alone, cell)
                {
                    continue;
                }
                if self.obj.better(&v, &direct[p].0) {
                    direct[p] = (v, Imp::Group(gi));
                }
            }
            self.settle(led, n, direct);
        }
    }

    /// The area flow that node `n` would have as a root of each of its groups: the cell area plus the
    /// flow of its leaves, shared by the roots in proportion to their estimated uses. The group,
    /// the phase of `n` it carries and the flow; `None` for a node without a group or with a
    /// leaf that has no implementation yet.
    fn group_flows(&self, n: usize) -> [Option<(u32, usize, O::Value)>; 2] {
        [0, 1].map(|p| self.group_flow(n, p))
    }

    /// The same for the group that `n` is a root of in phase `p`.
    fn group_flow(&self, n: usize, p: usize) -> Option<(u32, usize, O::Value)> {
        let gi = self.group_at[n][p];
        if gi == NO_GROUP {
            return None;
        }
        let g = &self.groups[gi as usize];
        let mut shared: Vec<O::Value> = Vec::with_capacity(6);
        for l in &g.ins[..usize::from(g.len)] {
            let x = self.loc(l.node().raw());
            let ph = usize::from(l.is_compl());
            if !self.ok[x][ph] {
                return None;
            }
            shared.push(self.obj.share(self.af[x][ph], self.uses[x]));
        }
        let uses = |r: &GRoot| self.uses[r.node as usize];
        let sum = uses(&g.roots[0]) + uses(&g.roots[1]);
        // `group_at` is set at the two roots only, so `n` is one of them.
        let me = &g.roots[usize::from(g.roots[0].node as usize != n)];
        let at = self.site(me.node as usize, me.phase, &g.ins[..usize::from(g.len)]);
        Some((
            gi,
            usize::from(me.phase),
            self.obj
                .group(g.cell, usize::from(me.pos), at, &shared, uses(me), sum),
        ))
    }

    // ---- what a delay objective reads of the state ----

    /// The same cover tables under another objective (the values `af` start again as that
    /// objective's `none`, the next flow pass sets them): the tables of the candidates, the
    /// groups and the uses are the state's, not the objective's, so they are not made again.
    pub(in crate::map) fn rebind<'b, P: Objective>(self, obj: &'b P) -> State<'b, P>
    where
        'a: 'b,
    {
        let n = self.ids.len();
        State {
            inv_cell: self.inv_cell,
            obj,
            uses: self.uses,
            cuts: self.cuts,
            ids: self.ids,
            order: self.order,
            logic: self.logic,
            cd: self.cd,
            ok: self.ok,
            af: vec![[obj.none(); 2]; n],
            groups: self.groups,
            group_at: self.group_at,
            qn: self.qn,
        }
    }

    /// What the delay objectives size their own tables by: the nodes the cover knows, which of
    /// them are logic, the number of logic fanins that read each, the cells of the candidates
    /// with their input counts, the inverter and the groups.
    pub(in crate::map) fn shape(&self, ir: &BitIr) -> Shape {
        let mut logic_reads = vec![0u32; self.ids.len()];
        for &x in &self.order {
            for f in ir.fanins(self.node(x as usize)) {
                logic_reads[self.loc(f.node().raw())] += 1;
            }
        }
        let mut inputs = vec![0u8; self.cd.cells().len()];
        let mut seen = vec![false; inputs.len()];
        for p in self.cd.all() {
            let e = p.cell() as usize;
            if p.flags() & Packed::WIRE == 0 && !seen[e] {
                seen[e] = true;
                inputs[e] = p.flags() & 0b111;
            }
        }
        Shape {
            ids: self.ids.clone(),
            logic: self.logic.clone(),
            logic_reads,
            cells: self.cd.cells().iter().copied().zip(inputs).collect(),
            inv_cell: self.inv_cell,
            groups: self
                .groups
                .iter()
                .map(|g| ShapeGroup {
                    cell: g.cell,
                    len: g.len,
                    roots: g.roots.map(|r| (r.node, r.phase, r.pos)),
                })
                .collect(),
        }
    }

    /// The first demand that no implementation covers, if any.
    pub(in crate::map) fn unmet(&self, demands: &[Lit]) -> Option<Lit> {
        demands
            .iter()
            .copied()
            .find(|d| !self.ok[self.loc(d.node().raw())][usize::from(d.is_compl())])
    }

    /// Whether `d` has an implementation.
    pub(in crate::map) fn is_met(&self, d: Lit) -> bool {
        self.ok[self.loc(d.node().raw())][usize::from(d.is_compl())]
    }

    /// A read-only view of the cover `led` holds.
    pub(in crate::map) fn view<'s>(&'s self, led: &'s Global) -> CoverView<'s, 'a, O> {
        CoverView { st: self, led }
    }

    // ---- reference counting ----

    /// The (node, phase) pairs that implementation `imp` of phase `p` of node `n` uses.
    fn children(&self, n: usize, p: usize, imp: Imp) -> Kids {
        match imp {
            Imp::None | Imp::Source | Imp::Group(_) => Kids::new(),
            Imp::Inv => Kids::one((n, 1 - p)),
            Imp::Cand(i) => {
                let c = self.cand(n, i as usize);
                match c.kind {
                    Kind::Gate { .. } => self.gate_kids(&c),
                    Kind::Alias { leaf, flip } => {
                        Kids::one((self.loc(leaf), p ^ usize::from(flip)))
                    }
                }
            }
        }
    }

    /// The (node, phase) pairs that the inputs of the gate candidate `c` read.
    fn gate_kids(&self, c: &Cand) -> Kids {
        let mut k = Kids::new();
        for l in c.inputs() {
            k.push((self.loc(l.node().raw()), usize::from(l.is_compl())));
        }
        k
    }

    /// Adds (`up`) or removes one use of (`n`, `p`). Returns the area of the cells that this
    /// starts or stops using.
    pub(super) fn bump(&self, l: &mut impl Ledger, n: usize, p: usize, up: bool) -> f64 {
        let mut total = 0.0;
        let mut stack = vec![(n, p)];
        while let Some((n, p)) = stack.pop() {
            let edge = if up { l.inc(n, p) } else { l.dec(n, p) };
            if !edge {
                continue;
            }
            let imp = l.imp(n, p);
            let (own, kids) = self.own_and_children(n, p, imp);
            total += own;
            if let Imp::Group(g) = imp {
                total += self.group_ref(l, g as usize, up, &mut stack);
            }
            stack.extend_from_slice(kids.as_slice());
        }
        total
    }

    /// Adds or removes one use of group `g`. When its count changes between 0 and 1 the cell
    /// area is returned and the literals that feed the cell go on `stack` to be bumped the same
    /// way.
    fn group_ref(
        &self,
        l: &mut impl Ledger,
        g: usize,
        up: bool,
        stack: &mut Vec<(usize, usize)>,
    ) -> f64 {
        let edge = if up { l.group_inc(g) } else { l.group_dec(g) };
        if !edge {
            return 0.0;
        }
        let info = self.groups[g];
        for l in &info.ins[..usize::from(info.len)] {
            stack.push((self.loc(l.node().raw()), usize::from(l.is_compl())));
        }
        self.group_price(&info)
    }

    /// Adds or removes one use of group `g` with all that follows from it: the area that this
    /// starts or stops using.
    fn group_apply(&self, l: &mut impl Ledger, g: usize, up: bool) -> f64 {
        let mut stack = Vec::new();
        let mut total = self.group_ref(l, g, up, &mut stack);
        for (c, q) in stack {
            total += self.bump(l, c, q, up);
        }
        total
    }

    /// Resets the uses and takes one for each demand.
    pub(in crate::map) fn select(&self, led: &mut Global, demands: &[Lit]) {
        led.refs.iter_mut().for_each(|r| *r = [0; 2]);
        led.grefs.iter_mut().for_each(|r| *r = 0);
        for d in demands {
            self.bump(
                led,
                self.loc(d.node().raw()),
                usize::from(d.is_compl()),
                true,
            );
        }
    }

    /// Holds one use of each role node, in a phase that exists: the phase a demand already reads
    /// (the positive one when both), else the phase with the better flow value (the positive one
    /// on a tie). The held use keeps the node a net for the exact passes, which may otherwise
    /// absorb it into the cells that read it; it adds no cell when a demand reads the node. The
    /// writer accepts the net of either phase. Call after [`State::select`]; the pairs of node and
    /// phase that it returns go to [`State::release_roles`] after the exact passes.
    pub(in crate::map) fn select_roles(
        &self,
        led: &mut Global,
        roles: &[u32],
    ) -> Vec<(usize, usize)> {
        let mut held = Vec::new();
        for &raw in roles {
            let Ok(n) = self.ids.binary_search(&raw) else {
                continue;
            };
            if !(self.ok[n][0] || self.ok[n][1]) {
                continue;
            }
            let p = if led.refs[n][0] > 0 {
                0
            } else if led.refs[n][1] > 0 {
                1
            } else {
                usize::from(
                    self.ok[n][1]
                        && (!self.ok[n][0] || self.obj.better(&self.af[n][1], &self.af[n][0])),
                )
            };
            self.bump(led, n, p, true);
            held.push((n, p));
        }
        held
    }

    /// Lets go of the held uses of roles that the exact passes made useless, then holds again
    /// what that left without a net. A held phase goes when the pin is its only use and
    /// something other than its own implementation reads the other phase (an inverter on the
    /// other phase is a use of it, and releasing the inverter takes that use away). A release can
    /// take the last use of another role node (the carry of one adder feeds the next), so after
    /// each round the held uses of the nodes with no use in either phase are taken again, in
    /// node order, and the rounds go on until nothing changes (at most one round per role more
    /// than there are roles).
    pub(in crate::map) fn release_roles(&self, led: &mut Global, held: &[(usize, usize)]) {
        let mut released = vec![false; held.len()];
        for _ in 0..=held.len() {
            let mut changed = false;
            for (i, &(n, p)) in held.iter().enumerate() {
                let own = u32::from(led.imp[n][p] == Imp::Inv);
                if !released[i] && led.refs[n][p] == 1 && led.refs[n][1 - p] > own {
                    self.bump(led, n, p, false);
                    released[i] = true;
                    changed = true;
                }
            }
            for (i, &(n, p)) in held.iter().enumerate() {
                if released[i] && led.refs[n] == [0; 2] {
                    self.bump(led, n, p, true);
                    released[i] = false;
                    changed = true;
                }
            }
            if !changed {
                break;
            }
        }
    }

    /// The objective of the cells in use, summed in node order: the sum of their prices.
    pub(in crate::map) fn objective(&self, led: &Global) -> f64 {
        let mut a = 0.0;
        for n in 0..led.refs.len() {
            for p in 0..2 {
                if led.refs[n][p] > 0 {
                    a += self.own_of(n, p, led.imp[n][p]);
                }
            }
        }
        for (g, info) in self.groups.iter().enumerate() {
            if led.grefs[g] > 0 {
                a += self.group_price(info);
            }
        }
        a
    }

    /// The Liberty area of the cells in use, summed in the order of [`State::objective`].
    pub(in crate::map) fn cell_area<L: CellSet + ?Sized>(&self, led: &Global, lib: &L) -> f64 {
        let area = |cell: LibCellId| {
            let a = lib.area_of(cell);
            debug_assert!(a.is_some(), "the cover placed a cell without an area");
            a.unwrap_or(0.0)
        };
        let mut a = 0.0;
        for n in 0..led.refs.len() {
            for p in 0..2 {
                if led.refs[n][p] > 0 {
                    a += match led.imp[n][p] {
                        Imp::Inv => match self.twin(n) {
                            Some(t) if p == 1 => t.extra_um2,
                            _ => lib.inverter_area(),
                        },
                        Imp::Cand(i) => {
                            let c = self.cd.packed(n, i as usize);
                            if c.flags() & Packed::WIRE == 0 {
                                area(self.cd.cells()[c.cell() as usize])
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
            if led.grefs[g] > 0 {
                a += area(info.cell);
            }
        }
        a
    }

    // ---- the exact pass ----

    /// The implementations that phase `p` of node `n` can have now.
    fn options(&self, l: &mut impl Ledger, n: usize, p: usize) -> Vec<Imp> {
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
        if n != 0 && l.imp(n, 1 - p) != Imp::Inv && self.ok[n][1 - p] {
            v.push(Imp::Inv);
        }
        if !self.is_logic(n) && n != 0 && p == 0 {
            v.push(Imp::Source);
        }
        v
    }
}

/// The exact passes in rounds keep nothing next to the counts: they are bound to `Mark = ()`, so a
/// delay objective never takes them.
impl<O: Objective<Mark = ()>> State<'_, O> {
    /// The pass in rounds: the same visits, evaluated speculatively in parallel and committed in
    /// order (see `rounds`). The state equals that of [`State::exact`].
    fn exact_rounds(&self, led: &mut Global, cfg: Config) -> RoundStats {
        led.ties = 0;
        rounds::run(
            led,
            &self.order,
            &|n| 1 + self.count(n) as u64,
            &StateVisit(self),
            cfg,
        )
    }
}

/// The marks of the phases of a cover, by local index: what an exact pass keeps next to the
/// counts (`Objective::Mark`).
type Marks<'m, O> = &'m mut [[<O as Objective>::Mark; 2]];

/// The exact passes, serial. Under a delay objective they keep a mark for each phase and a
/// change is taken only when the objective admits the mark it gives.
impl<O: Objective> State<'_, O> {
    fn exact(&self, led: &mut Global) {
        led.ties = 0;
        for oi in 0..self.order.len() {
            self.visit(self.order[oi] as usize, led);
        }
    }

    /// The visit of node `n` in the exact area pass: the state it changes is `l` alone.
    fn visit(&self, n: usize, l: &mut impl Ledger) {
        // A group root on its group keeps it until the later root decides.
        let (held, decide) = self.group_role(l, n);
        for p in 0..2 {
            if l.le(n, p, 0) || held[p] {
                continue;
            }
            let cur = l.imp(n, p);
            let mut best = (self.release(l, n, p, cur), cur);
            // The arrival and width of the best, found when a tie asks for them.
            let mut best_key = None;
            for opt in self.options(l, n, p) {
                if opt == cur {
                    continue;
                }
                let a = self.trial(l, n, p, opt);
                if a < best.0 - self.obj.tie() {
                    best = (a, opt);
                    best_key = None;
                } else if a <= best.0 + self.obj.tie() && Self::by_tie(opt) {
                    // The same area: the one that arrives earlier, then the one that reads
                    // fewer signals. The earlier candidate stays on a full tie.
                    let key = self.key(l, n, p, opt);
                    let held = *best_key.get_or_insert_with(|| self.key(l, n, p, best.1));
                    if key < held {
                        best = (a.min(best.0), opt);
                        best_key = Some(key);
                    }
                }
            }
            l.put_imp(n, p, best.1);
            self.acquire(l, n, p, best.1);
            let arr = self.arrival(l, n, p, best.1);
            l.put_arr(n, p, arr);
        }
        for gi in decide.into_iter().flatten() {
            self.decide(l, gi, None);
        }
        if !self.has_group(n) {
            self.swap(l, n, None);
        }
        self.refresh_arr(l, n);
    }

    /// Whether a tie may take `imp`: a cell, a wire or a group. An inverter is taken only by a
    /// saving. The phases of a node are then never an inverter on a wire (the complement of a wire
    /// is a wire, which a free inverter ties with), the state the writers cannot follow.
    fn by_tie(imp: Imp) -> bool {
        matches!(imp, Imp::Cand(_) | Imp::Group(_))
    }

    /// The tie key of implementing phase `p` of node `n` by `imp`: its arrival, then the number
    /// of signals it reads. Of two implementations of equal area the smaller key is kept. ABC
    /// orders cuts of equal area by their number of leaves (`If_CutCompareArea` in `ifCut.c` of
    /// YosysHQ/abc at 6c5104934c; its older form `If_ManSortCompare_old` adds the delay last);
    /// the arrival stands first here because the EPFL covers are better that way (the page
    /// `technology-mapping`, section LUT cover).
    fn key(&self, l: &mut impl Ledger, n: usize, p: usize, imp: Imp) -> (u32, usize) {
        (self.arrival(l, n, p, imp), self.width(n, p, imp))
    }

    /// The number of signals that `imp` reads.
    fn width(&self, n: usize, p: usize, imp: Imp) -> usize {
        match imp {
            Imp::Group(g) => usize::from(self.groups[g as usize].len),
            _ => usize::from(self.children(n, p, imp).len),
        }
    }

    /// The arrival of phase `p` of node `n` implemented by `imp`, from the arrivals of what it
    /// reads: a cell is one level after its latest input, a wire has the arrival of its input,
    /// an inverter that costs something is one level and a free one (the complement of a table)
    /// none.
    #[allow(
        clippy::many_single_char_names,
        reason = "l is the ledger, n a node, p a phase, i a candidate and c its decode"
    )]
    fn arrival(&self, l: &mut impl Ledger, n: usize, p: usize, imp: Imp) -> u32 {
        let mut latest = 0;
        match imp {
            Imp::None | Imp::Source => return 0,
            Imp::Inv => {
                let other = l.arr(n, 1 - p);
                return other.saturating_add(u32::from(self.inv_price(n, p) > 0.0));
            }
            Imp::Group(g) => {
                let info = &self.groups[g as usize];
                for lit in &info.ins[..usize::from(info.len)] {
                    latest =
                        latest.max(l.arr(self.loc(lit.node().raw()), usize::from(lit.is_compl())));
                }
            }
            Imp::Cand(i) => {
                let c = self.cand(n, i as usize);
                match c.kind {
                    Kind::Alias { leaf, flip } => {
                        return l.arr(self.loc(leaf), p ^ usize::from(flip));
                    }
                    Kind::Gate { .. } => {
                        for lit in c.inputs() {
                            latest = latest.max(
                                l.arr(self.loc(lit.node().raw()), usize::from(lit.is_compl())),
                            );
                        }
                    }
                }
            }
        }
        latest.saturating_add(1)
    }

    /// Sets the arrival of both phases of node `n` from their implementations, the phase that
    /// is not an inverter first.
    fn refresh_arr(&self, l: &mut impl Ledger, n: usize) {
        for p in Self::phase_order(l, n) {
            let imp = l.imp(n, p);
            let a = self.arrival(l, n, p, imp);
            l.put_arr(n, p, a);
        }
    }

    /// For node `n`: the phase that is on its group (kept until the later root decides), and the
    /// group when `n` is the later root and decides it.
    fn group_role(&self, l: &mut impl Ledger, n: usize) -> ([bool; 2], [Option<usize>; 2]) {
        let mut held = [false; 2];
        let mut decide = [None; 2];
        for phase in 0..2 {
            let gi = self.group_at[n][phase];
            if gi != NO_GROUP {
                let g = self.groups[gi as usize];
                let me = usize::from(g.roots[0].node as usize != n);
                held[phase] = matches!(l.imp(n, phase), Imp::Group(_));
                if me == usize::from(g.late) {
                    decide[phase] = Some(gi as usize);
                }
            }
        }
        (held, decide)
    }

    /// Whether node `n` is a root of a group in either phase.
    fn has_group(&self, n: usize) -> bool {
        self.group_at[n] != [NO_GROUP; 2]
    }

    /// The exact pass under a delay objective: as [`State::exact`], each used phase choosing
    /// only among the implementations whose mark the objective admits. The marks are kept
    /// current in visit order; the objective's required times are fixed for the pass.
    pub(in crate::map) fn exact_marked(&self, led: &mut Global, m: Marks<'_, O>) {
        for oi in 0..self.order.len() {
            let n = self.order[oi] as usize;
            // The leaves of `n` may have moved earlier in this pass: both phases from them
            // first, so an inverter option reads the mark of the other phase as it is now.
            self.refresh(led, m, n);
            let (held, decide) = self.group_role(led, n);
            for p in Self::phase_order(led, n) {
                if led.refs[n][p] == 0 || held[p] {
                    m[n][p] = self.mark_of(m, n, p, led.imp[n][p]);
                    continue;
                }
                let cur = led.imp[n][p];
                let inv = Self::inverter_user(led, n, p);
                let mut best = (self.release(led, n, p, cur), cur);
                for opt in self.options(led, n, p) {
                    if opt == cur {
                        continue;
                    }
                    let mark = self.mark_of(m, n, p, opt);
                    if !self.admits_at(n, p, mark, inv) {
                        continue;
                    }
                    let a = self.trial(led, n, p, opt);
                    if a < best.0 - self.obj.tie() {
                        best = (a, opt);
                    } else if a <= best.0 + self.obj.tie() && best.1 != opt && Self::by_tie(opt) {
                        // The same area: the one that arrives earlier, then the one that
                        // reads fewer signals.
                        let held = self.mark_of(m, n, p, best.1);
                        let wider = self.width(n, p, opt) < self.width(n, p, best.1);
                        if mark < held || (mark == held && wider) {
                            best = (a.min(best.0), opt);
                        }
                    }
                }
                led.imp[n][p] = best.1;
                for &(cn, cp) in self.children(n, p, best.1).as_slice() {
                    self.bump(led, cn, cp, true);
                }
                m[n][p] = self.mark_of(m, n, p, best.1);
            }
            for gi in decide.into_iter().flatten() {
                self.decide(led, gi, Some(&mut *m));
                self.refresh(led, m, n);
            }
            if !self.has_group(n) {
                self.swap(led, n, Some(&mut *m));
            }
            for p in 0..2 {
                if led.imp[n][p] == Imp::Inv {
                    m[n][p] = self.mark_of(m, n, p, Imp::Inv);
                }
            }
        }
    }

    /// The phases of `n`, the one that is not an inverter first.
    fn phase_order(l: &mut impl Ledger, n: usize) -> [usize; 2] {
        if l.imp(n, 0) == Imp::Inv {
            [1, 0]
        } else {
            [0, 1]
        }
    }

    /// The mark of phase `p` of node `n` implemented by `imp`, from the marks `m` of what it
    /// reads; the mark of no implementation when it reads a phase without one.
    #[allow(
        clippy::many_single_char_names,
        reason = "n is a node, p a phase, m the marks, x a leaf node and q its phase"
    )]
    fn mark_of(&self, m: &[[O::Mark; 2]], n: usize, p: usize, imp: Imp) -> O::Mark {
        let none = self.obj.mark_none();
        match imp {
            Imp::None => none,
            Imp::Group(g) => {
                let info = &self.groups[g as usize];
                let Some(ri) = info.roots.iter().position(|r| r.node as usize == n) else {
                    return none;
                };
                if usize::from(info.roots[ri].phase) != p {
                    return none;
                }
                let len = usize::from(info.len);
                let mut marks = [none; MAX_LEAVES];
                for (slot, l) in info.ins[..len].iter().enumerate() {
                    let x = self.loc(l.node().raw());
                    let q = usize::from(l.is_compl());
                    if !self.ok[x][q] {
                        return none;
                    }
                    marks[slot] = m[x][q];
                }
                let at = self.site(n, p as u8, &info.ins[..len]);
                self.obj.mark_group(
                    info.cell,
                    usize::from(info.roots[ri].pos),
                    at,
                    &marks[..len],
                )
            }
            Imp::Source => {
                if p == 0 {
                    self.obj.mark_source(self.site(n, 0, &[]))
                } else {
                    none
                }
            }
            Imp::Inv => {
                if !self.ok[n][1 - p] {
                    return none;
                }
                let leaf = [Lit::new(self.node(n), p == 0)];
                self.obj
                    .mark_inverted(m[n][1 - p], self.site(n, p as u8, &leaf))
            }
            Imp::Cand(i) => {
                let c = self.cand(n, i as usize);
                match c.kind {
                    Kind::Alias { leaf, flip } => {
                        let x = self.loc(leaf);
                        let q = p ^ usize::from(flip);
                        if self.ok[x][q] { m[x][q] } else { none }
                    }
                    Kind::Gate { cell, out_neg } => {
                        if usize::from(out_neg) != p {
                            return none;
                        }
                        let mut marks = [none; MAX_LEAVES];
                        let inputs = c.inputs();
                        for (slot, l) in inputs.iter().enumerate() {
                            let x = self.loc(l.node().raw());
                            let q = usize::from(l.is_compl());
                            if !self.ok[x][q] {
                                return none;
                            }
                            marks[slot] = m[x][q];
                        }
                        self.obj.mark_cell(
                            cell,
                            self.site(n, p as u8, inputs),
                            &marks[..inputs.len()],
                        )
                    }
                }
            }
        }
    }

    /// Sets the marks of both phases of node `n` from its implementations, the phase that is not
    /// an inverter first.
    fn refresh(&self, l: &mut impl Ledger, m: Marks<'_, O>, n: usize) {
        for p in Self::phase_order(l, n) {
            let v = self.mark_of(m, n, p, l.imp(n, p));
            m[n][p] = v;
        }
    }

    /// The marks of every node and phase from the chosen implementations, from scratch in visit
    /// order. The constant carries the mark of a source on both phases.
    pub(in crate::map) fn forward_marks(&self, led: &mut Global, m: Marks<'_, O>) {
        let src = self.obj.mark_source(self.site(0, 0, &[]));
        m[0] = [src, src];
        let sources: Vec<usize> = (1..self.ids.len()).filter(|&n| !self.is_logic(n)).collect();
        let logic: Vec<usize> = self.order.iter().map(|&n| n as usize).collect();
        for n in sources.into_iter().chain(logic) {
            self.refresh(led, m, n);
        }
    }

    /// The marks of a cover before a forward pass: every phase without one.
    pub(in crate::map) fn blank_marks(&self) -> Vec<[O::Mark; 2]> {
        vec![[self.obj.mark_none(); 2]; self.ids.len()]
    }

    /// The mark of the literal `d`.
    pub(in crate::map) fn mark_at(&self, m: &[[O::Mark; 2]], d: Lit) -> O::Mark {
        m[self.loc(d.node().raw())][usize::from(d.is_compl())]
    }

    /// The site of the inverter on phase `p` of node `n` when phase `1 - p` is a used inverter
    /// on it, as an exact pass holds `p` to the required time of what that inverter feeds.
    fn inverter_user(l: &mut impl Ledger, n: usize, p: usize) -> Option<usize> {
        (l.imp(n, 1 - p) == Imp::Inv && !l.le(n, 1 - p, 0)).then_some(1 - p)
    }

    /// Whether phase `p` of node `n` may carry `mark`, the inverter user `inv` (a phase of `n`)
    /// included.
    fn admits_at(&self, n: usize, p: usize, mark: O::Mark, inv: Option<usize>) -> bool {
        let leaf = inv.map(|q| [Lit::new(self.node(n), q == 0)]);
        let inv_at = inv
            .zip(leaf.as_ref())
            .map(|(q, l)| self.site(n, q as u8, l));
        self.obj.admits(self.site(n, p as u8, &[]), mark, inv_at)
    }

    /// The joint move of the two phases of node `n` when one is a cell (or a wire) and the other
    /// an inverter on it: the pair {direct `q`, inverter on it for `p`} against the pair now,
    /// {direct `p`, inverter on it for `q`} (`q` is the phase that is the inverter now). The
    /// single-phase moves cannot make it: `options` gives no inverter for `p` while `q` is an
    /// inverter, and `q` alone as a cell adds a cell without freeing `p`. Both phases must be
    /// read by something other than the inverter. Every candidate of `q` is priced with the
    /// exact reference counts of the pair together (`set_imp` and `undo`, so a shared leaf or a
    /// leaf phase that is already in use costs nothing again) and the cheapest is taken when it
    /// saves more than the tie tolerance. With marks a state is a candidate only when the
    /// objective admits the new mark of `q` with the inverter on it for `p`
    /// (`Objective::admits_swap`), which also holds `p` through the inverter to its own.
    fn swap(&self, l: &mut impl Ledger, n: usize, marks: Option<Marks<'_, O>>) {
        let q = if l.imp(n, 0) == Imp::Inv {
            0
        } else if l.imp(n, 1) == Imp::Inv {
            1
        } else {
            return;
        };
        let p = 1 - q;
        // `p` is read by the inverter of `q` and by something else; `q` by something.
        if n == 0 || l.le(n, q, 0) || l.le(n, p, 1) {
            return;
        }
        let mut log = Vec::new();
        let mut best: Option<(f64, Imp)> = None;
        for opt in self.options(l, n, q) {
            if matches!(opt, Imp::Inv | Imp::Source) {
                continue;
            }
            if let Some(m) = marks.as_deref() {
                let mark = self.mark_of(m, n, q, opt);
                let leaf = [Lit::new(self.node(n), p == 0)];
                if !self.obj.admits_swap(
                    self.site(n, q as u8, &[]),
                    mark,
                    self.site(n, p as u8, &leaf),
                ) {
                    continue;
                }
            }
            let delta =
                self.set_imp(l, n, q, opt, &mut log) + self.set_imp(l, n, p, Imp::Inv, &mut log);
            self.undo(l, &mut log, 0);
            if delta < best.map_or(-self.obj.tie(), |prev| prev.0 - self.obj.tie()) {
                best = Some((delta, opt));
            }
        }
        let Some((_, opt)) = best else {
            return;
        };
        self.set_imp(l, n, q, opt, &mut log);
        self.set_imp(l, n, p, Imp::Inv, &mut log);
        if let Some(m) = marks {
            let at_q = self.mark_of(m, n, q, opt);
            m[n][q] = at_q;
            let at_p = self.mark_of(m, n, p, Imp::Inv);
            m[n][p] = at_p;
        }
    }

    /// The group `gi` is decided at its later root: keep it as it is, give each used root its
    /// best alternative (priced together), or give each used root to the group. The cheapest
    /// wins; a change needs to save more than the tie tolerance.
    ///
    /// A root is used when its group phase has uses. A root whose other phase has uses (and
    /// reads nothing of the group yet) takes the group through an inverter when the group is
    /// taken.
    ///
    /// With marks (the exact pass under a delay objective) a state is a candidate only when
    /// [`State::fits`] holds for it.
    fn decide(&self, l: &mut impl Ledger, gi: usize, mut t: Option<Marks<'_, O>>) {
        let g = self.groups[gi];
        let roots: Vec<(usize, usize)> = g
            .roots
            .iter()
            .map(|r| (r.node as usize, usize::from(r.phase)))
            .collect();
        let used: Vec<(usize, usize)> = roots
            .iter()
            .copied()
            .filter(|&(n, p)| !l.le(n, p, 0))
            .collect();
        let latent: Vec<(usize, usize)> = roots
            .iter()
            .copied()
            .filter(|&(n, p)| l.le(n, p, 0) && !l.le(n, 1 - p, 0))
            .collect();
        if used.is_empty() && latent.is_empty() {
            return;
        }
        let leaves_ok = g.ins[..usize::from(g.len)]
            .iter()
            .all(|l| self.ok[self.loc(l.node().raw())][usize::from(l.is_compl())]);
        let mut log = Vec::new();
        // The group as the cover has it now: whether its roots may stay on it.
        let on_group = used
            .iter()
            .any(|&(n, p)| l.imp(n, p) == Imp::Group(gi as u32));
        // A root with no other implementation takes the group whatever the objective says of
        // the group there. Only an objective with marks is asked.
        let guarded = t.is_some() && self.obj.guards_groups();
        let mut lone = [false; 2];
        if guarded {
            for (slot, root) in lone.iter_mut().zip(&g.roots) {
                let (node, phase) = (root.node as usize, usize::from(root.phase));
                if !l.le(node, phase, 0) {
                    *slot = self.drop_root(l, node, phase, &mut log).is_none();
                    self.undo(l, &mut log, 0);
                }
            }
        }
        // The group goes only for the objective's rule of groups: a state that does not fit
        // for another reason is judged by the prices, as without the rule.
        let stays = !guarded
            || !on_group
            || !self.fits(l, &g, t.as_deref_mut())
            || self.fits_on(l, &g, t.as_deref_mut(), Some(lone));
        let drop = self
            .price_drop(l, &used, &mut log)
            .filter(|_| self.fits(l, &g, t.as_deref_mut()));
        self.undo(l, &mut log, 0);
        let stale: Vec<(usize, usize, Imp)> =
            latent.iter().map(|&(n, p)| (n, p, l.imp(n, p))).collect();
        let take = leaves_ok
            .then(|| {
                let a = self.take_all(l, gi, &used, &latent, &mut log);
                let fits = self.fits_on(l, &g, t.as_deref_mut(), Some(lone));
                self.undo(l, &mut log, 0);
                for &(n, p, old) in &stale {
                    l.put_imp(n, p, old);
                }
                fits.then_some(a)
            })
            .flatten();
        if let (Some(d), Some(t)) = (drop, take)
            && (d - t).abs() <= self.obj.tie()
        {
            l.tie();
        }
        let mut best = (0.0, 0);
        if let Some(d) = drop
            && d < best.0 - self.obj.tie()
        {
            best = (d, 1);
        }
        if let Some(t) = take
            && t < best.0 - self.obj.tie()
        {
            best = (t, 2);
        }
        // A group that the objective no longer admits at a root goes when its roots have
        // another implementation that fits, whatever that costs.
        if !stays && drop.is_some() {
            best.1 = 1;
        }
        match best.1 {
            1 => {
                self.price_drop(l, &used, &mut log);
            }
            2 => {
                self.take_all(l, gi, &used, &latent, &mut log);
            }
            _ => {}
        }
        if best.1 != 0
            && let Some(t) = t
        {
            for r in g.roots {
                self.refresh(l, t, r.node as usize);
            }
        }
    }

    /// Whether the roots of group `g` fit in the current (trial) state of the cover: the
    /// objective admits the mark of every used phase of both roots, and the earlier root, whose
    /// readers the pass has visited already, is no later than it was. The marks are those of the
    /// leaves as they are now; the marks of the two roots are left as they were. Without marks
    /// every state fits.
    fn fits(&self, l: &mut impl Ledger, g: &GInfo, t: Option<Marks<'_, O>>) -> bool {
        self.fits_on(l, g, t, None)
    }

    /// [`State::fits`] for a state whose used roots are on the group when `group` is given:
    /// the objective must then also admit the group at the phase each root carries
    /// (`Objective::admits_group_mark`); `group` says of each root whether it has no other
    /// implementation.
    fn fits_on(
        &self,
        l: &mut impl Ledger,
        g: &GInfo,
        t: Option<Marks<'_, O>>,
        group: Option<[bool; 2]>,
    ) -> bool {
        let Some(t) = t else {
            return true;
        };
        let nodes = [g.roots[0].node as usize, g.roots[1].node as usize];
        let early = 1 - usize::from(g.late);
        let saved = [t[nodes[0]], t[nodes[1]]];
        for &n in &nodes {
            self.refresh(l, t, n);
        }
        let mut ok = true;
        for (i, &n) in nodes.iter().enumerate() {
            for (p, &old) in saved[i].iter().enumerate() {
                if l.le(n, p, 0) {
                    continue;
                }
                let a = t[n][p];
                let inv = Self::inverter_user(l, n, p);
                if !self.admits_at(n, p, a, inv) || (i == early && a > old) {
                    ok = false;
                }
                if let Some(lone) = group
                    && usize::from(g.roots[i].phase) == p
                    && !self
                        .obj
                        .admits_group_mark(self.site(n, p as u8, &[]), a, lone[i], g.cell)
                {
                    ok = false;
                }
            }
        }
        t[nodes[0]] = saved[0];
        t[nodes[1]] = saved[1];
        ok
    }
}

impl<O: Objective> State<'_, O> {
    /// Gives every used root of group `gi` to the group, and every latent root (whose group
    /// phase has no uses) an inverter on its group phase; returns the area added.
    fn take_all(
        &self,
        l: &mut impl Ledger,
        gi: usize,
        used: &[(usize, usize)],
        latent: &[(usize, usize)],
        log: &mut Vec<(usize, usize, Imp)>,
    ) -> f64 {
        let group = Imp::Group(gi as u32);
        let mut sum = 0.0;
        for &(n, p) in used {
            if l.le(n, p, 0) {
                continue;
            }
            if l.imp(n, p) != group {
                sum += self.set_imp(l, n, p, group, log);
            }
            sum += self.try_inverter(l, n, 1 - p, log);
        }
        for &(n, p) in latent {
            // The phase has no uses, so its implementation is the group's and nothing is
            // released; the other phase reads it through an inverter when that saves area.
            // Taking the used roots may have released the uses of the other phase.
            if !l.le(n, p, 0) || l.le(n, 1 - p, 0) {
                continue;
            }
            let old = l.imp(n, p);
            l.put_imp(n, p, group);
            let d = self.try_inverter(l, n, 1 - p, log);
            if l.imp(n, 1 - p) != Imp::Inv {
                l.put_imp(n, p, old);
            }
            sum += d;
        }
        sum
    }

    /// Gives phase `q` of node `n`, when it has uses and no inverter, an inverter on the other
    /// phase if that adds less than 0 area; otherwise changes nothing. Returns the area added.
    fn try_inverter(
        &self,
        l: &mut impl Ledger,
        n: usize,
        q: usize,
        log: &mut Vec<(usize, usize, Imp)>,
    ) -> f64 {
        if l.le(n, q, 0) || l.imp(n, q) == Imp::Inv || !self.ok[n][1 - q] {
            return 0.0;
        }
        let mark = log.len();
        let d = self.set_imp(l, n, q, Imp::Inv, log);
        if d < -self.obj.tie() {
            d
        } else {
            self.undo(l, log, mark);
            0.0
        }
    }

    /// Moves every used root in `used` off its group, in order, and returns the area that this
    /// adds (negative: saves), or `None` when a root has no alternative. Every change is in
    /// `log`.
    fn price_drop(
        &self,
        l: &mut impl Ledger,
        used: &[(usize, usize)],
        log: &mut Vec<(usize, usize, Imp)>,
    ) -> Option<f64> {
        let mut sum = 0.0;
        for &(n, p) in used {
            if l.le(n, p, 0) {
                continue;
            }
            let Some(d) = self.drop_root(l, n, p, log) else {
                self.undo(l, log, 0);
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
    fn drop_root(
        &self,
        l: &mut impl Ledger,
        n: usize,
        p: usize,
        log: &mut Vec<(usize, usize, Imp)>,
    ) -> Option<f64> {
        let q = 1 - p;
        let mark = log.len();
        let mut best: Option<(f64, bool)> = self.move_off(l, n, p, false, log).map(|d| (d, false));
        self.undo(l, log, mark);
        if l.imp(n, q) == Imp::Inv && !l.le(n, q, 0) {
            let swapped = self.move_off(l, n, q, true, log).and_then(|d1| {
                if l.le(n, p, 0) {
                    return Some(d1);
                }
                self.move_off(l, n, p, false, log).map(|d2| d1 + d2)
            });
            self.undo(l, log, mark);
            if let Some(d) = swapped
                && best.is_none_or(|b| d < b.0 - self.obj.tie())
            {
                best = Some((d, true));
            }
        }
        let (cost, swap) = best?;
        if swap {
            self.move_off(l, n, q, true, log);
            if !l.le(n, p, 0) {
                self.move_off(l, n, p, false, log);
            }
        } else {
            self.move_off(l, n, p, false, log);
        }
        Some(cost)
    }

    /// Gives (`n`, `p`) the implementation of least added area among its cells, wires and, unless
    /// `no_inv`, the inverter; a group is no option. `None` (nothing changed) when there is none.
    fn move_off(
        &self,
        l: &mut impl Ledger,
        n: usize,
        p: usize,
        no_inv: bool,
        log: &mut Vec<(usize, usize, Imp)>,
    ) -> Option<f64> {
        let cur = l.imp(n, p);
        let freed = self.release(l, n, p, cur);
        let mut best: Option<(f64, Imp)> = None;
        for opt in self.options(l, n, p) {
            if no_inv && opt == Imp::Inv {
                continue;
            }
            let a = self.trial(l, n, p, opt);
            if best.is_none_or(|b| a < b.0 - self.obj.tie()) {
                best = Some((a, opt));
            }
        }
        let Some((a, opt)) = best else {
            self.acquire(l, n, p, cur);
            return None;
        };
        l.put_imp(n, p, opt);
        self.acquire(l, n, p, opt);
        log.push((n, p, cur));
        Some(a - freed)
    }

    /// Gives (`n`, `p`) the implementation `new`; returns the area added.
    fn set_imp(
        &self,
        l: &mut impl Ledger,
        n: usize,
        p: usize,
        new: Imp,
        log: &mut Vec<(usize, usize, Imp)>,
    ) -> f64 {
        let cur = l.imp(n, p);
        let freed = self.release(l, n, p, cur);
        l.put_imp(n, p, new);
        let added = self.acquire(l, n, p, new);
        log.push((n, p, cur));
        added - freed
    }

    /// Undoes the changes of `log` after `mark`, last first: the uses come back exactly.
    fn undo(&self, l: &mut impl Ledger, log: &mut Vec<(usize, usize, Imp)>, mark: usize) {
        for (n, p, old) in log.drain(mark..).rev() {
            let cur = l.imp(n, p);
            self.release(l, n, p, cur);
            l.put_imp(n, p, old);
            self.acquire(l, n, p, old);
        }
    }

    /// Stops using what `imp` uses and returns the area that frees, with the cell of `imp`
    /// itself (for a group: its cell when this was its last use).
    fn release(&self, l: &mut impl Ledger, n: usize, p: usize, imp: Imp) -> f64 {
        if let Imp::Group(g) = imp {
            return self.group_apply(l, g as usize, false);
        }
        let (own, kids) = self.own_and_children(n, p, imp);
        own + kids
            .as_slice()
            .iter()
            .map(|&(c, q)| self.bump(l, c, q, false))
            .sum::<f64>()
    }

    /// Starts using what `imp` uses and returns the area that adds, with the cell of `imp`
    /// itself.
    fn acquire(&self, l: &mut impl Ledger, n: usize, p: usize, imp: Imp) -> f64 {
        if let Imp::Group(g) = imp {
            return self.group_apply(l, g as usize, true);
        }
        let (own, kids) = self.own_and_children(n, p, imp);
        let mut a = own;
        for &(c, q) in kids.as_slice() {
            a += self.bump(l, c, q, true);
        }
        a
    }

    /// The area that implementing (`n`, `p`) by `imp` would add, leaving the uses as they are.
    fn trial(&self, l: &mut impl Ledger, n: usize, p: usize, imp: Imp) -> f64 {
        let a = self.acquire(l, n, p, imp);
        if let Imp::Group(g) = imp {
            self.group_apply(l, g as usize, false);
            return a;
        }
        for &(c, q) in self.children(n, p, imp).as_slice() {
            self.bump(l, c, q, false);
        }
        a
    }

    /// The own price of `imp` and the (node, phase) pairs it uses, with one decode of the
    /// candidate.
    fn own_and_children(&self, n: usize, p: usize, imp: Imp) -> (f64, Kids) {
        let Imp::Cand(i) = imp else {
            return (self.own_of(n, p, imp), self.children(n, p, imp));
        };
        let c = self.cand(n, i as usize);
        match c.kind {
            Kind::Gate { cell, out_neg } => {
                let own = self
                    .obj
                    .own_cell(cell, self.site(n, out_neg.into(), c.inputs()));
                (own, self.gate_kids(&c))
            }
            Kind::Alias { leaf, flip } => (0.0, Kids::one((self.loc(leaf), p ^ usize::from(flip)))),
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
                        .obj
                        .own_cell(cell, self.site(n, out_neg.into(), c.inputs())),
                    Kind::Alias { .. } => 0.0,
                }
            }
        }
    }

    // ---- the result ----

    /// The signal that carries (`n`, `p`) once wires are followed.
    fn resolve(&self, led: &Global, mut n: usize, mut p: usize) -> Lit {
        while let Imp::Cand(i) = led.imp[n][p] {
            let c = self.cand(n, i as usize);
            let Kind::Alias { leaf, flip } = c.kind else {
                break;
            };
            p ^= usize::from(flip);
            n = self.loc(leaf);
        }
        Lit::new(self.node(n), p == 1)
    }

    /// The function of every chosen gate that a table cover places, as (root node, table over
    /// the leaves of the gate in input order), ascending by root: the cut of the candidate with
    /// the leaves its function does not read removed. Only the true phase carries a gate there.
    pub(in crate::map) fn tables(&self, led: &Global) -> Vec<(u32, u64)> {
        let mut v = Vec::new();
        for n in 0..led.refs.len() {
            if led.refs[n][0] == 0 {
                continue;
            }
            if let Imp::Cand(i) = led.imp[n][0] {
                let p = self.cd.packed(n, i as usize);
                if p.flags() & Packed::WIRE == 0 {
                    let cut = self.cuts.at(self.cd.first_cut(n) + usize::from(p.cut()));
                    v.push((self.ids[n], reduce(cut).1));
                }
            }
        }
        v
    }

    pub(in crate::map) fn emit(
        &self,
        led: &Global,
    ) -> (Vec<Gate>, Vec<(Lit, Lit)>, Vec<FlopComplement>) {
        self.emit_with(led, None)
    }

    /// As [`State::emit`], the inputs of each cell with several outputs wired as the objective
    /// chooses for the marks of its leaves (`Objective::wiring`).
    pub(in crate::map) fn emit_marked(
        &self,
        led: &Global,
        marks: &[[O::Mark; 2]],
    ) -> (Vec<Gate>, Vec<(Lit, Lit)>, Vec<FlopComplement>) {
        self.emit_with(led, Some(marks))
    }

    /// The leaf on each input slot of group `info`: the order of `ins`, or the wiring the
    /// objective chooses for the marks of the leaves.
    fn group_wiring(&self, info: &GInfo, marks: Option<&[[O::Mark; 2]]>) -> [Lit; 6] {
        let len = usize::from(info.len);
        let mut out = info.ins;
        let Some(m) = marks else {
            return out;
        };
        let mut leaf_marks = [self.obj.mark_none(); MAX_LEAVES];
        for (o, l) in leaf_marks.iter_mut().zip(&info.ins[..len]) {
            *o = m[self.loc(l.node().raw())][usize::from(l.is_compl())];
        }
        let root = info.roots[0];
        let at = self.site(root.node as usize, root.phase, &info.ins[..len]);
        let perm = self.obj.wiring(info.cell, at, &leaf_marks[..len]);
        for (slot, o) in out.iter_mut().enumerate().take(len) {
            *o = info.ins[usize::from(perm[slot])];
        }
        out
    }

    fn emit_with(
        &self,
        led: &Global,
        marks: Option<&[[O::Mark; 2]]>,
    ) -> (Vec<Gate>, Vec<(Lit, Lit)>, Vec<FlopComplement>) {
        let mut gates = Vec::new();
        let mut flop_qn = Vec::new();
        let mut wires = Vec::new();
        // The used outputs of each group: position and literal.
        let mut outs: Vec<Vec<(u8, Lit)>> = vec![Vec::new(); self.groups.len()];
        for n in 0..led.refs.len() {
            for p in 0..2 {
                if led.refs[n][p] == 0 {
                    continue;
                }
                let root = Lit::new(self.node(n), p == 1);
                match led.imp[n][p] {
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
                        vec![self.resolve(led, n, 1 - p)],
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
                                            led,
                                            self.loc(l.node().raw()),
                                            usize::from(l.is_compl()),
                                        )
                                    })
                                    .collect(),
                            )),
                            Kind::Alias { .. } => wires.push((root, self.resolve(led, n, p))),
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
            let slots = self.group_wiring(info, marks);
            gates.push(Gate {
                root: o[0].1,
                cell: info.cell,
                inputs: slots[..usize::from(info.len)]
                    .iter()
                    .map(|l| self.resolve(led, self.loc(l.node().raw()), usize::from(l.is_compl())))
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
    pub(in crate::map) fn explain<L: CellSet + ?Sized>(
        &self,
        ir: &BitIr,
        m: BModuleId,
        cuts: &Cuts,
        lib: &L,
        d: Lit,
    ) -> Diagnostic {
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
                for e in lib.excluded_for(tt, leaves.len() as u8) {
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

// ---- building the candidates ------------------------------------------------------------------

/// The logic nodes of the module with fanins first (node IDs): a depth-first post-order from the
/// lowest node ID, so the order is fixed by the IR.
pub(in crate::map) fn topological(ir: &BitIr, cuts: &Cuts) -> Vec<u32> {
    let ids = cuts.known();
    let node = |i: usize| NodeId::new(ids[i]);
    let logic = |i: usize| !cuts.mappable(node(i)).is_empty();
    let dep = |i: usize, k: usize| cuts.index(ir.fanins(node(i))[k].node());
    // The IR has no loop; a loop gives no order, and the cover then finds no implementation
    // for the nodes on it.
    craft_bit::post_order(ids.len(), logic, dep)
        .unwrap_or_default()
        .into_iter()
        .map(|i| ids[i])
        .collect()
}
