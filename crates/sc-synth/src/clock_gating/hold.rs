//! The search for the hold condition of a flop that has no enable (`synth.clock_gating.hold`),
//! a port of the clock gating of ABC, `cgt` (`Cgt_ManDetectCandidates`,
//! `Cgt_ClockGatingRangeCheck`, `Cgt_SimulationFilter`, `Cgt_CheckImplication`,
//! `Cgt_ManDecideSimple`). The method and its departures are on the design page "Clock gating",
//! section "Hold conditions".
//!
//! For a flop with output `q`, data `d` and synchronous control `r`, a literal `c` is a hold
//! condition when `c & !r & (d ^ q)` is unsatisfiable with every register and port free. The
//! enable that is found is `g = !c`; the relation recorded is `(!g & !r) -> d == q`
//! ([`RelKind::Hold`]).
//!
//! The steps:
//!
//! 1. The searched bits (sorted by module and element) are cut into tasks by cost (the cone
//!    sizes of their data, `TASK_COST`), a register (the bits of one name before `[`) never
//!    split, so a task is a unit of work whose cost follows its cones and a flat design with one
//!    big module still runs in parallel (`try_map_costed`, dearest first).
//! 2. A task builds one `ConeSim` over the cones of its `d`, `q` and `r`, with seeded random
//!    leaf patterns (4 words). For each bit it walks the cone of `d` in post order, first fanin
//!    first, and takes the nodes up to `hold_levels` as candidates (no constant, no node of an
//!    arithmetic region, and the walk stops at one). A bit whose window has more than
//!    `hold_candidates` candidates is skipped (`HoldSkipped`). Each candidate is tried in
//!    direct and then in reverse polarity: the simulation filter drops it when a stored pattern
//!    has `c & !r & (d ^ q)`; the others get one query on the solver of the task under
//!    `hold_conflicts` conflicts (the clause stays on the solver on unsat; an undecided query is
//!    asked once more on a fresh solver when the solver ran earlier queries). The solver is one
//!    `SatCone` that is dropped for a new one at the next bit once it holds `hold_vars`
//!    variables and has served `hold_flops` bits (`Recycled`, `nVarsMin` and `nFlopsMin` of
//!    `cgt`), so its size and the cost of a query do not grow with the task. A refuted query
//!    gives a counterexample, which joins the stored patterns in lazy words of 64.
//! 3. A module with proved conditions is simulated once on `craft-sim` (the whole module as a
//!    `Seq` through `seq_model`, 32 cycles of 32 patterns from the reset state, random inputs):
//!    the ones of each proved condition are counted.
//! 4. The choice, for each register: the condition proved for most of its bits, then the most
//!    ones, then the first in candidate order of the bits in element order. A condition with no
//!    one is never chosen. The enable is written to the bits it is proved for.
//!
//! Parallel work: tasks of step 2 and modules of step 3 run in parallel; the serial parts are
//! the cut of step 1 (one step per searched bit) and the choice of step 4 (one step per proved
//! condition of a register, edit-sized). The output does not depend on the thread count: the
//! tasks are a function of the bits, the patterns are a function of the seed and the nodes, and
//! results are taken in task order. Memory: a task holds its `ConeSim` (its union cone), one
//! solver over the cones it asked about since its last drop (at least `hold_vars` variables
//! before a drop, plus the cones of the bits up to `hold_flops`), the candidate table (at most `hold_candidates` per
//! bit) and the stored pattern words (four plus one for each 64 counterexamples) over that
//! table. A module simulation holds one `Seq` of the module, a dense copy of it, one module at
//! a time for each thread.

use std::collections::{BTreeMap, BTreeSet};

use craft_api::diag::Diagnostic;
use craft_bit::{BModuleId, BitIr, Lit, NodeId, NodeKind, SeqId};
use craft_kernel::{Job, try_map, try_map_costed};
use craft_sim::{Init, Values, keyed_word};
use sc_check::{CheckOpts, ConeSim, LocalIndex, Patterns, Values as ConeValues, keyed};

use super::prove::{Recycle, Recycled, Verdict, prove};
use super::record::{RelKind, Relation};
use super::{ClockGateFault, GateClass};
use crate::codes::SYN1222;
use crate::seq_model::model::Model;
use crate::seq_model::{Scope, seq_edges};

/// The cost of a task: the sum of the cone sizes of the data of its bits, cut at the first
/// register boundary at or above it. Few registers have a cone this large each, so a task of
/// large cones is one register.
pub(super) const TASK_COST: u64 = 20_000;

/// The nodes that the cost walk of one bit counts at most: the cost is an estimate that orders
/// and cuts the tasks, so a cone above it costs this much.
pub(super) const COST_WALK: usize = 4096;

/// The words of counterexamples that one task keeps (64 counterexamples each). A counterexample
/// after them is dropped, so the filter only gets weaker. The stored words are then at most
/// `RANDOM_WORDS + MAX_CEX_WORDS` rows over the candidate table of the task, whose size is at
/// most the nodes of the cones of the task (about `TASK_COST` plus one register): about 70
/// words of 8 bytes for each such node.
const MAX_CEX_WORDS: usize = 64;

/// The words of seeded random patterns of the filter.
const RANDOM_WORDS: u32 = 4;

/// The counterexamples of one stored word.
const CEX_LANES: usize = 64;

/// The cycles and the lanes of the sequential run of the choice.
const CYCLES: u64 = 32;
const LANES_MASK: u64 = (1 << 32) - 1;

/// Salts of the seeds of the counterexample words and of the sequential run.
const CEX_SALT: u64 = 0x401D_C0DE_5EED_0003;
const RUN_SALT: u64 = 0x401D_5EED_0A11_0007;

/// A bit the search looks at.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub(super) struct Searched {
    /// The module.
    pub m: u32,
    /// The flop node.
    pub node: NodeId,
    /// The element.
    pub seq: SeqId,
}

/// The settings of the search.
#[derive(Clone, Debug)]
pub(super) struct HoldOpts {
    /// The most levels of a candidate.
    pub levels: u32,
    /// The most candidates of one bit.
    pub candidates: u32,
    /// The settings of a query (the budget is `hold_conflicts`; the seed seeds the patterns).
    pub prove: CheckOpts,
    /// When the solver of a task is dropped for a new one.
    pub recycle: Recycle,
    /// A test-only fault.
    pub fault: Option<ClockGateFault>,
}

/// The enable found for a bit.
#[derive(Copy, Clone, Debug)]
pub(super) struct Found {
    /// The module.
    pub m: u32,
    /// The flop node.
    pub node: NodeId,
    /// The element.
    pub seq: SeqId,
    /// The enable `g`.
    pub g: Lit,
    /// The relation `(!g & !r) -> d == q` that the enable rests on.
    pub rel: Relation,
}

/// What the search found.
#[derive(Debug, Default)]
pub(super) struct HoldOut {
    /// The bits with an enable, in element order.
    pub found: Vec<Found>,
    /// The bits without one and their class, in element order.
    pub missed: Vec<(Searched, GateClass)>,
    /// The bits of the modules that have no sequential model, searched and left in their class
    /// (no enable), in element order.
    pub no_model: Vec<Searched>,
    /// The queries asked of the solver.
    pub calls: u64,
    /// The solvers of the tasks that were dropped for a new one (`Recycle`).
    pub recycles: u64,
}

/// One bit of a task with what the search reads of it.
struct BitCtx {
    s: Searched,
    d: Lit,
    q: Lit,
    r: Lit,
    /// The enables of the clock gates in front of the flop.
    gates: Vec<Lit>,
}

/// The result of the candidates of one bit.
struct BitOut {
    /// The synchronous control of the bit (`Lit::FALSE` for none).
    r: Lit,
    skipped: bool,
    undecided: bool,
    /// The hold conditions `c` proved, in candidate order.
    proved: Vec<Lit>,
}

/// The result of one task.
struct TaskOut {
    bits: Vec<BitOut>,
    calls: u64,
    recycles: u64,
}

/// The name of a register: the element name before its last `[`.
pub(super) fn register_of(ir: &BitIr, seq: SeqId) -> &str {
    let name = ir.str(ir.seq_name(seq));
    match name.rfind('[') {
        Some(at) if name.ends_with(']') => &name[..at],
        _ => name,
    }
}

/// The cost of a bit: the nodes of the cone of its data, at most `COST_WALK`, plus one.
fn bit_cost(ir: &BitIr, d: Lit) -> u64 {
    let mut seen: craft_core::sorted::SortedSet<NodeId> = craft_core::sorted::SortedSet::new();
    let mut stack = vec![d.node()];
    while let Some(n) = stack.pop() {
        if seen.len() >= COST_WALK || !seen.insert(n) {
            continue;
        }
        if matches!(ir.node_kind(n), NodeKind::And | NodeKind::Xor) {
            stack.extend(ir.fanins(n).map(Lit::node));
        }
    }
    seen.len() as u64 + 1
}

/// A task: the bits `from..to` and its cost.
#[derive(Copy, Clone, Debug)]
pub(super) struct Task {
    pub from: usize,
    pub to: usize,
    pub cost: u64,
}

/// Cuts the sorted bits into tasks of whole registers by cost: the costs of the bits are made
/// in parallel (chunks of `COST_CHUNK` bits), then one serial pass over the bits (a few steps
/// for each bit) cuts at the first change of register or module once a task has `TASK_COST`.
pub(super) fn cut_tasks(ir: &BitIr, bits: &[Searched]) -> Result<Vec<Task>, Diagnostic> {
    let starts: Vec<usize> = (0..bits.len()).step_by(COST_CHUNK).collect();
    let costs: Vec<u64> = try_map(&starts, |_, &lo| {
        let hi = (lo + COST_CHUNK).min(bits.len());
        Ok(bits[lo..hi]
            .iter()
            .map(|s| bit_cost(ir, ir.seq_info(s.seq).data))
            .collect::<Vec<u64>>())
    })?
    .concat();
    let mut tasks = Vec::new();
    let (mut from, mut cost) = (0, 0u64);
    for i in 1..=bits.len() {
        cost += costs[i - 1];
        let end = i == bits.len();
        let split = end
            || bits[i].m != bits[i - 1].m
            || (cost >= TASK_COST
                && register_of(ir, bits[i].seq) != register_of(ir, bits[i - 1].seq));
        if split {
            tasks.push(Task { from, to: i, cost });
            from = i;
            cost = 0;
        }
    }
    Ok(tasks)
}

/// The bits of one chunk of the parallel cost walk.
const COST_CHUNK: usize = 1024;

/// Whether one of the gate enables `gates` (of the clock of a flop with synchronous control `r`)
/// is `g`, or `g | r` (the enable of a gate that the pass made for a flop with a winning
/// reset).
#[allow(
    clippy::many_single_char_names,
    reason = "the enable, the control and the fanins of the OR node"
)]
pub(super) fn gate_present(ir: &BitIr, gates: &[Lit], r: Lit, g: Lit) -> bool {
    gates.iter().any(|&ge| {
        ge == g
            || (r != Lit::FALSE && ge.is_compl() && {
                let n = ge.node();
                ir.node_kind(n) == NodeKind::And && {
                    let [x, y] = ir.fanins(n);
                    (x == g.not() && y == r.not()) || (y == g.not() && x == r.not())
                }
            })
    })
}

/// The enables of the clock gates on the clock of a flop, from the flop outwards.
pub(super) fn gate_enables(ir: &BitIr, clk: Option<Lit>) -> Vec<Lit> {
    let mut out = Vec::new();
    let mut l = clk;
    while let Some(c) = l {
        let n = c.node();
        if ir.node_kind(n) != NodeKind::ClockGate {
            break;
        }
        let Some(s) = ir.seq_of(n) else { break };
        let info = ir.seq_info(s);
        out.extend(info.en);
        l = info.clk;
        if out.len() > 64 {
            break;
        }
    }
    out
}

/// The levels of the nodes of an index: an AND is one level above its deepest fanin, an XOR two,
/// every other node 0 (the arrival of the lowering). Iterative, so a deep cone does not recurse.
pub(super) fn levels(ir: &BitIr, ix: &LocalIndex) -> Vec<u32> {
    let mut level = vec![u32::MAX; ix.len()];
    let mut stack: Vec<(usize, bool)> = Vec::new();
    for start in 0..ix.len() {
        stack.push((start, false));
        while let Some((k, done)) = stack.pop() {
            let n = ix.node(k);
            let kind = ir.node_kind(n);
            let gate = matches!(kind, NodeKind::And | NodeKind::Xor) && n.raw() != 0;
            if done {
                let own = if kind == NodeKind::Xor { 2 } else { 1 };
                level[k] = ir
                    .fanins(n)
                    .iter()
                    .filter_map(|f| ix.get(f.node()))
                    .map(|j| level[j])
                    .max()
                    .unwrap_or(0)
                    + own;
                continue;
            }
            if level[k] != u32::MAX {
                continue;
            }
            if !gate {
                level[k] = 0;
                continue;
            }
            stack.push((k, true));
            for f in ir.fanins(n) {
                if let Some(j) = ix.get(f.node())
                    && level[j] == u32::MAX
                {
                    stack.push((j, false));
                }
            }
        }
    }
    level
}

/// The window of one bit: the candidates, whether the cone reads the flop, whether the cap was
/// passed.
struct Window {
    cands: Vec<NodeId>,
    reads_q: bool,
    over: bool,
}

/// The shared tables of a task's walks.
struct Walk<'a> {
    ir: &'a BitIr,
    ix: &'a LocalIndex,
    level: &'a [u32],
    max_level: u32,
    cap: Option<usize>,
    cross_regions: bool,
}

impl Walk<'_> {
    /// The candidates of the cone of `root`: post order, first fanin first, at most
    /// `max_level` levels, no constant, no node of an arithmetic region, and the walk does not
    /// go through one. `stamp` marks the nodes of the walk with `epoch`.
    #[allow(
        clippy::many_single_char_names,
        reason = "the node, its index and the fanins of a walk read best as single letters"
    )]
    fn window(&self, root: NodeId, q: NodeId, stamp: &mut [u32], epoch: u32) -> Window {
        let mut w = Window {
            cands: Vec::new(),
            reads_q: false,
            over: false,
        };
        let mut stack = vec![(root, false)];
        while let Some((n, done)) = stack.pop() {
            let Some(k) = self.ix.get(n) else { continue };
            if done {
                if self.level[k] <= self.max_level {
                    w.cands.push(n);
                    if self.cap.is_some_and(|c| w.cands.len() > c) {
                        w.over = true;
                        break;
                    }
                }
                continue;
            }
            if stamp[k] == epoch {
                continue;
            }
            stamp[k] = epoch;
            if n == q {
                w.reads_q = true;
            }
            if n.raw() == 0 || (!self.cross_regions && self.ir.node_dp_region(n).is_some()) {
                continue;
            }
            stack.push((n, true));
            if matches!(self.ir.node_kind(n), NodeKind::And | NodeKind::Xor) {
                let [a, b] = self.ir.fanins(n);
                stack.push((b.node(), false));
                stack.push((a.node(), false));
            }
        }
        w
    }
}

/// The stored pattern words of a task: for each word, the value of every candidate node (by the
/// sorted table `tab`) and, for each bit, the lanes where `!r & (d ^ q)`.
struct Stored {
    tab: Vec<NodeId>,
    words: Vec<Vec<u64>>,
    /// Counterexamples not simulated yet.
    pending: Vec<Vec<(NodeId, bool)>>,
    flushes: u64,
}

impl Stored {
    fn add_word(&mut self, vals: &ConeValues, w: u32, bits: &[BitCtx]) {
        let at = |l: Lit| vals.word(l, w).unwrap_or(0);
        let mut row: Vec<u64> = self.tab.iter().map(|&n| at(Lit::new(n, false))).collect();
        row.extend(bits.iter().map(|b| (at(b.d) ^ at(b.q)) & !at(b.r)));
        self.words.push(row);
    }

    /// Whether a stored pattern refutes the condition `c` of bit `b`.
    fn refutes(&self, c: Lit, b: usize) -> bool {
        let Ok(i) = self.tab.binary_search(&c.node()) else {
            return false;
        };
        let flip = if c.is_compl() { !0u64 } else { 0 };
        self.words
            .iter()
            .any(|row| (row[i] ^ flip) & row[self.tab.len() + b] != 0)
    }
}

/// The patterns of one flush: the counterexamples in the lanes, a seeded background elsewhere.
fn cex_patterns(
    cone: &ConeSim<'_>,
    seed: u64,
    flush: u64,
    cexs: &[Vec<(NodeId, bool)>],
) -> Patterns {
    let leaves = cone.leaves();
    let mut rows: Vec<u64> = leaves
        .iter()
        .map(|n| keyed_word(seed ^ CEX_SALT, u64::from(n.raw()), flush))
        .collect();
    for (lane, cex) in cexs.iter().enumerate() {
        for &(n, v) in cex {
            if let Ok(i) = leaves.binary_search(&n) {
                rows[i] = (rows[i] & !(1 << lane)) | (u64::from(v) << lane);
            }
        }
    }
    Patterns::from_rows(1, rows).unwrap_or_else(|| keyed(seed, [], 1))
}

/// The bits of a task: what each reads.
fn bit_ctx(ir: &BitIr, s: Searched) -> BitCtx {
    let info = ir.seq_info(s.seq);
    BitCtx {
        s,
        d: info.data,
        q: Lit::new(s.node, false),
        r: info.sync_ctrl.map_or(Lit::FALSE, |(r, _)| r),
        gates: gate_enables(ir, info.clk),
    }
}

/// The windows of the bits of a task (none for a bit whose data is no gate).
fn windows_of(
    ir: &BitIr,
    cone: &ConeSim<'_>,
    ctx: &[BitCtx],
    opts: &HoldOpts,
) -> Vec<Option<Window>> {
    let level = levels(ir, cone.index());
    let mut stamp = vec![0u32; cone.index().len()];
    let walk = Walk {
        ir,
        ix: cone.index(),
        level: &level,
        max_level: opts.levels,
        cap: (opts.fault != Some(ClockGateFault::SkipCapCheck)).then_some(opts.candidates as usize),
        cross_regions: opts.fault == Some(ClockGateFault::CrossRegion),
    };
    ctx.iter()
        .enumerate()
        .map(|(i, b)| {
            // The data of a register that is an input, a flop or a constant has no candidate.
            let root = b.d.node();
            matches!(ir.node_kind(root), NodeKind::And | NodeKind::Xor).then(|| {
                walk.window(
                    root,
                    b.q.node(),
                    &mut stamp,
                    u32::try_from(i + 1).unwrap_or(u32::MAX),
                )
            })
        })
        .collect()
}

/// One task: the candidates of its bits, the filter and the queries.
fn run_task(
    ir: &BitIr,
    bits: &[Searched],
    opts: &HoldOpts,
    job: &Job,
) -> Result<TaskOut, Diagnostic> {
    let ctx: Vec<BitCtx> = bits.iter().map(|&s| bit_ctx(ir, s)).collect();
    let m = BModuleId::new(bits[0].m);
    let roots: Vec<Lit> = ctx.iter().flat_map(|b| [b.d, b.q, b.r]).collect();
    let cone = ConeSim::new(ir, m, &roots)?;
    // The windows first, so the table of candidate nodes is known.
    let windows = windows_of(ir, &cone, &ctx, opts);
    let mut tab: Vec<NodeId> = windows
        .iter()
        .flatten()
        .filter(|w| !w.over)
        .flat_map(|w| w.cands.iter().copied())
        .collect();
    tab.sort_unstable();
    tab.dedup();
    let mut stored = Stored {
        tab,
        words: Vec::new(),
        pending: Vec::new(),
        flushes: 0,
    };
    let seed = opts.prove.seed;
    let random = keyed(
        seed,
        cone.leaves().iter().map(|n| u64::from(n.raw())),
        RANDOM_WORDS,
    );
    let vals = cone.run(&random)?;
    for w in 0..RANDOM_WORDS {
        stored.add_word(&vals, w, &ctx);
    }
    let mut sat = Recycled::new(ir, m, opts.recycle);
    let mut out = TaskOut {
        bits: Vec::with_capacity(ctx.len()),
        calls: 0,
        recycles: 0,
    };
    let mut asked = Asker {
        ir,
        cone: &cone,
        opts,
        job,
        stored,
        sat: &mut sat,
        calls: 0,
    };
    for (i, (b, w)) in ctx.iter().zip(windows).enumerate() {
        out.bits.push(asked.bit(i, b, w, &ctx)?);
    }
    out.calls = asked.calls + sat.queries();
    out.recycles = sat.recycles();
    Ok(out)
}

/// The state of the queries of one task.
struct Asker<'a, 'b> {
    ir: &'a BitIr,
    cone: &'a ConeSim<'a>,
    opts: &'a HoldOpts,
    job: &'a Job,
    stored: Stored,
    sat: &'b mut Recycled<'a>,
    /// The queries asked on fresh solvers.
    calls: u64,
}

impl Asker<'_, '_> {
    /// The hold conditions of bit `i`.
    fn bit(
        &mut self,
        i: usize,
        b: &BitCtx,
        window: Option<Window>,
        ctx: &[BitCtx],
    ) -> Result<BitOut, Diagnostic> {
        let mut out = BitOut {
            r: b.r,
            skipped: false,
            undecided: false,
            proved: Vec::new(),
        };
        let Some(w) = window else { return Ok(out) };
        if w.over {
            out.skipped = true;
            return Ok(out);
        }
        // A function that does not read the flop holds only where it is constant 0: the hold of
        // a constant is a constant register, which is not this search.
        if !w.reads_q && self.opts.fault != Some(ClockGateFault::SkipQRead) {
            return Ok(out);
        }
        self.sat.next_bit();
        let mut cands: Vec<Lit> = Vec::new();
        if self.opts.fault == Some(ClockGateFault::AllowConstant) {
            cands.push(Lit::FALSE);
        }
        for &n in &w.cands {
            cands.push(Lit::new(n, false));
        }
        for c in cands {
            for c in [c, c.not()] {
                // A proof that ends the candidate may be vacuous when the flop has a reset
                // (`c -> r`), so then both polarities are asked.
                if self.try_one(i, b, c, &mut out, ctx)? && b.r == Lit::FALSE {
                    break;
                }
            }
        }
        Ok(out)
    }

    /// Whether a gate on the clock of the flop has the enable `g`, or `g | r` (the enable of a
    /// gate that this search made for a flop with a winning reset). Free: no query.
    fn has_gate(&self, b: &BitCtx, g: Lit) -> bool {
        gate_present(self.ir, &b.gates, b.r, g)
    }

    /// Whether a gate on the clock of the flop has an enable that implies `g`: that gate stops
    /// the clock in every cycle that a gate on `g` would, so a second gate adds nothing. The
    /// implication is the `Implies` relation of `prove.rs`, asked of the shared solver of the
    /// task, one query per gate, after the hold of the candidate is proved; an answer that is
    /// open or refuted is "no gate". With a reset the enable of the new gate is `g | r` and the
    /// test is the stronger `ge -> g`, so a gate that this search made (`g' | r`) is found by
    /// its literal only ([`Asker::has_gate`]).
    fn implied_by_gate(&mut self, b: &BitCtx, g: Lit) -> Result<bool, Diagnostic> {
        if self.opts.fault == Some(ClockGateFault::GateEqualOnly) {
            return Ok(false);
        }
        for &ge in &b.gates {
            let rel = Relation {
                m: BModuleId::new(b.s.m),
                kind: RelKind::Implies,
                a: ge,
                b: g,
            };
            let (v, _) =
                self.sat
                    .cone()
                    .prove_relation(&rel, self.opts.prove.budget, true, self.job)?;
            if v == Verdict::Holds {
                return Ok(true);
            }
        }
        Ok(false)
    }

    /// Tries the condition `c` of bit `i`. Returns whether it is proved.
    #[allow(
        clippy::many_single_char_names,
        reason = "the bit, the condition, the enable and the verdict of one query"
    )]
    fn try_one(
        &mut self,
        i: usize,
        b: &BitCtx,
        c: Lit,
        out: &mut BitOut,
        ctx: &[BitCtx],
    ) -> Result<bool, Diagnostic> {
        let g = c.not();
        // A gate on the clock of the flop has this enable already.
        if self.opts.fault != Some(ClockGateFault::SkipGateGuard) && self.has_gate(b, g) {
            return Ok(false);
        }
        if c.node().raw() != 0 && self.stored.refutes(c, i) {
            return Ok(false);
        }
        if self.opts.fault == Some(ClockGateFault::TakeUnproved) {
            out.proved.push(c);
            return Ok(true);
        }
        let rel = hold_relation(b, g);
        let budget = self.opts.prove.budget;
        let (mut v, _) = self
            .sat
            .cone()
            .prove_relation(&rel, budget, true, self.job)?;
        if v == Verdict::Undecided && self.sat.cone().queries() > 1 {
            let (fresh, asked) = prove(self.ir, &rel, &self.opts.prove, self.job)?;
            self.calls += asked;
            v = fresh;
        }
        match v {
            Verdict::Holds => {
                // A gate whose enable implies this one already stops the clock there.
                if self.opts.fault != Some(ClockGateFault::SkipGateGuard)
                    && self.implied_by_gate(b, g)?
                {
                    return Ok(false);
                }
                out.proved.push(c);
                Ok(true)
            }
            // A cone on a loop has no answer either: the candidate is dropped and counted.
            Verdict::Undecided | Verdict::Loop => {
                out.undecided = true;
                Ok(false)
            }
            Verdict::Refuted { cex, .. } => {
                // Past the cap of words a counterexample is dropped.
                if self.stored.words.len() < RANDOM_WORDS as usize + MAX_CEX_WORDS {
                    self.stored.pending.push(cex);
                    if self.stored.pending.len() >= CEX_LANES {
                        self.flush(ctx)?;
                    }
                }
                Ok(false)
            }
        }
    }

    /// Simulates the pending counterexamples as one word.
    fn flush(&mut self, ctx: &[BitCtx]) -> Result<(), Diagnostic> {
        let pats = cex_patterns(
            self.cone,
            self.opts.prove.seed,
            self.stored.flushes,
            &self.stored.pending,
        );
        self.stored.flushes += 1;
        self.stored.pending.clear();
        let vals = self.cone.run(&pats)?;
        self.stored.add_word(&vals, 0, ctx);
        Ok(())
    }
}

/// The relation `(!g & !r) -> d == q` of a bit.
fn hold_relation(b: &BitCtx, g: Lit) -> Relation {
    Relation {
        m: BModuleId::new(b.s.m),
        kind: RelKind::Hold { q: b.q, r: b.r },
        a: g,
        b: b.d,
    }
}

/// The sequential run of the choice: 32 cycles of 32 patterns from the reset state of the whole
/// module `m` (the registers start at their reset value or 0, the inputs are random in every
/// cycle). After each cycle `each(step, words)` gets, for each literal of `lits` (literals of
/// `m`), its word of 32 lanes (the low 32 bits). `None` when the module has no sequential
/// model (the caller leaves its bits in their class and notes it, `SYN1224`). Otherwise the
/// answer says for each literal whether the model has its node: a node it lacks is an error
/// unless `lenient`, which gives it the word 0.
///
/// Serial parts: the dense model of the module (`Model::new`) and the kernel graph of the
/// `Seq` (`Seq::levelled` through `seq_model`, as `scorr` builds its own) are one pass over the
/// nodes of the module, a few operations per node, once per module that asks; the fill of the
/// graph and every step are parallel in `craft-sim`. The 32 steps are one sequence. Memory: the
/// model of one module, the kernel graph (24 bytes per node, and 52 more while it is built: the
/// specs and the levels), one word per row of values (8 bytes per node) and one word per
/// literal; the values of the steps are not kept, `each` decides what to keep.
pub(super) fn run_lits(
    ir: &BitIr,
    m: BModuleId,
    lits: &[Lit],
    opts: &HoldOpts,
    lenient: bool,
    mut each: impl FnMut(u64, &[u64]),
) -> Result<Option<Vec<bool>>, Diagnostic> {
    let seed = opts.prove.seed;
    let bad = |what: &str| {
        Diagnostic::new(
            SYN1222,
            format!("pass clock_gate: module {}: {what}", ir.module_name(m)),
        )
    };
    let model = Model::new(ir, m).filter(|_| opts.fault != Some(ClockGateFault::NoModel));
    let Some(model) = model else { return Ok(None) };
    let scope = Scope::all(&model);
    let (seq, edges) = seq_edges(&model, &scope, &[], false);
    let mut values =
        Values::new(seq.graph(), 1).ok_or_else(|| bad("the run does not fit in memory"))?;
    let mut state: Vec<u64> = seq
        .regs()
        .iter()
        .map(|r| if r.init == Init::One { !0 } else { 0 })
        .collect();
    let row_of = |l: &Lit| {
        let at = model
            .ids
            .binary_search(&l.node())
            .ok()
            .and_then(|k| scope.at(k));
        match at {
            Some(at) => {
                let e = edges[at];
                Ok(Some((seq.graph().slot(e.id()), e.inv() ^ l.is_compl())))
            }
            None if lenient => Ok(None),
            None => Err(bad("a hold condition is not a node of the model")),
        }
    };
    let rows = lits
        .iter()
        .map(row_of)
        .collect::<Result<Vec<Option<(usize, bool)>>, Diagnostic>>()?;
    let keys: Vec<u64> = seq.inputs().iter().map(|i| i.key).collect();
    let mut words = vec![0u64; rows.len()];
    for step in 0..CYCLES {
        seq.step(&mut values, &mut state, |i, row| {
            row[0] = keyed_word(seed ^ RUN_SALT, keys[i], step);
        });
        for (w, row) in words.iter_mut().zip(&rows) {
            *w = row.map_or(0, |(slot, inv)| {
                (values.row(slot)[0] ^ if inv { !0 } else { 0 }) & LANES_MASK
            });
        }
        each(step, &words);
    }
    Ok(Some(rows.iter().map(Option::is_some).collect()))
}

/// The ones of the cycles that a gate with the hold condition `c` stops the clock, for each pair
/// `(c, r)` of `pairs` (literals of module `m`): the lanes with `c & !r` in the run of
/// [`run_lits`]. A condition that implies the reset stops nothing, because the gate opens for
/// the reset.
fn ones_of(
    ir: &BitIr,
    m: BModuleId,
    pairs: &[(Lit, Lit)],
    opts: &HoldOpts,
) -> Result<Option<Vec<u32>>, Diagnostic> {
    let lits: Vec<Lit> = pairs.iter().flat_map(|&(c, r)| [c, r]).collect();
    let mut ones = vec![0u32; pairs.len()];
    let ran = run_lits(ir, m, &lits, opts, false, |_, w| {
        for (i, o) in ones.iter_mut().enumerate() {
            *o += (w[2 * i] & !w[2 * i + 1] & LANES_MASK).count_ones();
        }
    })?;
    Ok(ran.map(|_| ones))
}

/// The conditions proved for a register: for each, the bits it covers and its first place in the
/// candidate order of the bits in element order.
#[derive(Default)]
struct Conditions(BTreeMap<u32, (u32, u32, (usize, usize))>);

impl Conditions {
    /// Adds the condition `c` proved for bit `bit` (place `order` in its list), which stops
    /// the clock in `ones` of the cycles.
    fn add(&mut self, bit: usize, order: usize, c: Lit, ones: u32) {
        let e = self.0.entry(c.raw()).or_insert((0, 0, (bit, order)));
        e.0 += 1;
        e.1 += ones;
    }
}

/// The class of a bit without an enable.
fn missed_class(o: &BitOut) -> GateClass {
    if o.skipped {
        GateClass::HoldSkipped
    } else if o.undecided {
        GateClass::HoldUndecided
    } else {
        GateClass::NoHold
    }
}

/// Searches the hold conditions of `bits` (sorted by module and element) in the Bit IR `ir`.
///
/// # Errors
/// The errors of the cones (a loop, a node of another module) and of the queries.
pub(super) fn search(
    ir: &BitIr,
    bits: &[Searched],
    opts: &HoldOpts,
    job: &Job,
) -> Result<HoldOut, Diagnostic> {
    let tasks = cut_tasks(ir, bits)?;
    let done = try_map_costed(
        &tasks,
        |t| t.cost,
        |_, t| run_task(ir, &bits[t.from..t.to], opts, &job.child(None)),
    )?;
    let mut results: Vec<BitOut> = Vec::with_capacity(bits.len());
    let mut hold = HoldOut::default();
    for r in done {
        hold.calls += r.calls;
        hold.recycles += r.recycles;
        results.extend(r.bits);
    }
    // The ones of the proved conditions, a module at a time.
    let modules = modules_of(bits, &results, opts.fault);
    let counted = try_map(&modules, |_, (m, pairs)| {
        ones_of(ir, BModuleId::new(*m), pairs, opts)
    })?;
    let mut no_model: BTreeSet<u32> = BTreeSet::new();
    let mut ones = Ones::new();
    for ((m, pairs), n) in modules.iter().zip(counted) {
        match n {
            None => {
                no_model.insert(*m);
            }
            Some(n) => ones.extend(
                pairs
                    .iter()
                    .zip(n)
                    .map(|(&(c, r), n)| ((*m, c.raw(), r.raw()), n)),
            ),
        }
    }
    choose(ir, bits, &results, (&ones, &no_model), opts, &mut hold);
    Ok(hold)
}

/// The proved conditions of each module with any, ascending and without repeats.
fn modules_of(
    bits: &[Searched],
    results: &[BitOut],
    fault: Option<ClockGateFault>,
) -> Vec<(u32, Vec<(Lit, Lit)>)> {
    let mut by_module: BTreeMap<u32, Vec<(Lit, Lit)>> = BTreeMap::new();
    for (s, o) in bits.iter().zip(results) {
        let r = mask_of(o, fault);
        by_module
            .entry(s.m)
            .or_default()
            .extend(o.proved.iter().map(|&c| (c, r)));
    }
    by_module
        .into_iter()
        .filter(|(_, l)| !l.is_empty())
        .map(|(m, mut l)| {
            l.sort_unstable();
            l.dedup();
            (m, l)
        })
        .collect()
}

/// The control that opens the gate of a bit: its synchronous control. The fault
/// `CountUnmasked` counts the cycles of a condition without it.
fn mask_of(o: &BitOut, fault: Option<ClockGateFault>) -> Lit {
    if fault == Some(ClockGateFault::CountUnmasked) {
        Lit::FALSE
    } else {
        o.r
    }
}

/// The ones of a proved condition `(module, condition, reset)` in the count run.
type Ones = BTreeMap<(u32, u32, u32), u32>;

/// The choice of one condition for each register (the bits in `bits` with one name in one
/// module, in element order).
fn choose(
    ir: &BitIr,
    bits: &[Searched],
    results: &[BitOut],
    (ones, no_model): (&Ones, &BTreeSet<u32>),
    opts: &HoldOpts,
    hold: &mut HoldOut,
) {
    // A condition with no one is never chosen, unless a fault of the tests lets it.
    let zero_ok = matches!(
        opts.fault,
        Some(ClockGateFault::AllowConstant | ClockGateFault::SkipQRead)
    );
    let mut from = 0;
    while from < bits.len() {
        let name = register_of(ir, bits[from].seq);
        let to = from
            + bits[from..]
                .iter()
                .take_while(|s| s.m == bits[from].m && register_of(ir, s.seq) == name)
                .count();
        if no_model.contains(&bits[from].m) {
            hold.no_model.extend_from_slice(&bits[from..to]);
            from = to;
            continue;
        }
        let mut conds = Conditions::default();
        for (i, o) in results[from..to].iter().enumerate() {
            let r = mask_of(o, opts.fault).raw();
            for (k, &c) in o.proved.iter().enumerate() {
                let n = ones.get(&(bits[from].m, c.raw(), r)).copied().unwrap_or(0);
                conds.add(i, k, c, n);
            }
        }
        let best = conds
            .0
            .iter()
            .map(|(&raw, &(cover, n, first))| (cover, n, first, raw))
            .filter(|&(_, n, _, _)| n > 0 || zero_ok)
            .max_by(|a, b| a.0.cmp(&b.0).then(a.1.cmp(&b.1)).then(b.2.cmp(&a.2)));
        for (s, o) in bits[from..to].iter().zip(&results[from..to]) {
            let hit =
                best.and_then(|(_, _, _, raw)| o.proved.iter().copied().find(|c| c.raw() == raw));
            match hit {
                Some(c) => {
                    let b = bit_ctx(ir, *s);
                    let g = c.not();
                    hold.found.push(Found {
                        m: s.m,
                        node: s.node,
                        seq: s.seq,
                        g,
                        rel: hold_relation(&b, g),
                    });
                }
                None => hold.missed.push((*s, missed_class(o))),
            }
        }
        from = to;
    }
}
