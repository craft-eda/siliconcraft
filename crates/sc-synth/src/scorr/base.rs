//! The base of the induction of the register correspondence, at the reference point.
//!
//! The relations hold from the end of the reset phase on: step `N = equiv.reset_steps`, the
//! state after `N` steps from any start, with the listed resets at their active level in those
//! steps and every other input free (design page "Semantics": free start, reset phase, paired
//! start). The step of the induction (`induct.rs`) shows that a set of relations that holds in
//! a state also holds in the next one; this base shows that the set holds at the reference
//! point, whatever the start was. Together they give the relations in every state from step `N`
//! on. The papers check the first frames from a designated initial state \[@mishchenko08,
//! Figure 3.2\]; our designs have none, and the reset phase plays its role. The base is one
//! frame (k = 1) at the reference point, reached by `N` steps.
//!
//! One query per relation: the cones of the registers behind the relation are unrolled `N`
//! steps from free register variables, the listed resets are constants in every step, other
//! inputs are fresh in every step, and the relation is violated at step `N`. A relation that is
//! not violated in any run is proved. With `N = 0` the state is the free start itself, so every
//! relation fails.
//!
//! Nothing is assumed and nothing is substituted: the base is asked on the golden side as the
//! lowering made it (`GoldBase`), before the hold step, before any relation of any run and
//! before any inline of the pass. A relation that holds only in a circuit where an earlier
//! relation or hold constant has been put in from the first step (`r <= a ^ ~a` after `b` was
//! merged into `~a`, `x <= 0` after `h` was replaced by its reset value) does not hold from
//! step `N` on in gold and is refused. The pass and the check ask the same question.
//!
//! Parallel: the relations are cut into tasks by the cost of their cones as in `induct.rs`
//! (`induct::tasks`), one solver and one child job each; the models of the modules are made in
//! parallel by `GoldBase::new`. Memory: threads times one task, whose size is `N` times the
//! cones of its relations, plus the models of all modules of the golden side.

use std::collections::{BTreeMap, HashMap};

use sc_api::diag::Diagnostic;
use sc_bit::{BModuleId, BitIr, NodeId};
use sc_core::hier_name::{Form, HierPath};
use sc_kernel::{Job, try_map, try_map_costed};
use sc_logic::window::Marks;
use sc_sat::{Budget, Lit as SLit, SatResult, SatSolver};

use super::check::Placement;
use super::induct::{Rel, roots_of, tasks};
use super::model::{FrameEnc, Kind, Ll, Model, SatCkt, encode_next};
use crate::codes::SYN1119;

/// The base of one module: the steps and the input nodes (local numbers) that are constants in
/// the reset phase.
#[derive(Clone, Debug, Default)]
pub(super) struct BaseCtx {
    /// The steps of the reset phase.
    pub steps: u32,
    /// The local input nodes with the value they have while their reset is active.
    pub forced: Vec<(u32, bool)>,
}

impl BaseCtx {
    /// The context of module `m` of `ir` under `spec`: the input nodes that follow a listed
    /// reset port get the value that the port's active level gives them (a fact of
    /// `Facts::compute`).
    pub(super) fn new(
        spec: &crate::seq_constprop::HoldInputs,
        facts: &crate::seq_constprop::facts::Facts,
        ir: &sc_bit::BitIr,
        m: sc_bit::BModuleId,
        model: &Model,
    ) -> BaseCtx {
        let mut forced = Vec::new();
        for (k, kind) in model.kind.iter().enumerate() {
            if *kind != Kind::Free || ir.node_kind(model.ids[k]) != sc_bit::NodeKind::Input {
                continue;
            }
            let f = facts.of_lit(ir, m, sc_bit::Lit::new(model.ids[k], false));
            if let Some(r) = f.reset {
                // The node is 1 at the active level unless the fact is inverted.
                forced.push((u32::try_from(k).unwrap_or(u32::MAX), !r.inverted));
            }
        }
        BaseCtx {
            steps: spec.reset_steps,
            forced,
        }
    }
}

/// The registers (indices) of the relations whose base fails, and those that were not decided.
pub(super) type Verdicts = (Vec<u32>, Vec<u32>);

/// The registers that a step of the next-state function of `r` reads, `r` included (the hold of
/// the enable reads the register itself), reusing `seen` and `out`.
pub(super) fn cone_regs_into(m: &Model, r: usize, seen: &mut Marks, out: &mut Vec<u32>) {
    seen.next();
    out.clear();
    out.push(u32::try_from(r).unwrap_or(u32::MAX));
    let mut stack: Vec<usize> = roots_of(m, r).collect();
    while let Some(k) = stack.pop() {
        let k32 = u32::try_from(k).unwrap_or(u32::MAX);
        if seen.is_set(k32) {
            continue;
        }
        seen.set(k32);
        match m.kind[k] {
            Kind::And | Kind::Xor => {
                let [a, b] = m.fan[k];
                stack.push(a.node());
                stack.push(b.node());
            }
            Kind::Reg => {
                let r = m.reg_of[k];
                out.push(r);
                // The output of a flop shows its asynchronous control in the same step.
                let g = &m.regs[r as usize];
                if let (Some(c), false) = (g.asynch, g.cut) {
                    stack.push(c.0.node());
                }
            }
            _ => {}
        }
    }
    out.sort_unstable();
    out.dedup();
}

const BASE_SIM_WORDS: usize = 4;
const BASE_SIM_SEED: u64 = 0x51C0_42BA_5E51_D001;

/// `N`-step SIMD simulation from free start states (`Init::Free`) with listed resets active
/// during steps `0..N`: any relation violated at step `N` fails the base without a SAT call.
pub(super) struct BaseSim {
    nr: usize,
    vals: Vec<u64>,
}

impl BaseSim {
    /// Simulates `ctx.steps` from free start states (`Init::Free`) with `ctx.forced` held active,
    /// recording the next-state words of every register at step `N - 1`.
    pub(super) fn compute(
        m: &Model,
        ctx: &BaseCtx,
        module_name: &str,
        module_key: u32,
    ) -> Result<Self, Diagnostic> {
        Self::compute_words(m, ctx, module_name, module_key, BASE_SIM_WORDS)
    }

    fn compute_words(
        m: &Model,
        ctx: &BaseCtx,
        module_name: &str,
        module_key: u32,
        words: usize,
    ) -> Result<Self, Diagnostic> {
        let nr = m.regs.len();
        if ctx.steps == 0 || nr == 0 {
            return Ok(Self {
                nr,
                vals: Vec::new(),
            });
        }
        let alloc_err = |e: std::collections::TryReserveError| {
            Diagnostic::new(
                SYN1119,
                format!("base simulation of module {module_name} could not allocate: {e}"),
            )
        };
        let mut vals: Vec<u64> = Vec::new();
        match nr.checked_mul(words) {
            Some(len) => {
                vals.try_reserve_exact(len).map_err(alloc_err)?;
                vals.resize(len, 0);
            }
            None => vals.try_reserve_exact(usize::MAX).map_err(alloc_err)?,
        }
        let seq = super::sim::seq_of(m, &ctx.forced, true);
        let seeds: Vec<u64> = (0..words)
            .map(|w| {
                sc_sim::mix(
                    BASE_SIM_SEED ^ sc_sim::mix(u64::from(module_key) + 1) ^ sc_sim::mix(w as u64),
                )
            })
            .collect();
        let stim = sc_sim::Stimulus {
            src: sc_sim::Counter::new(seeds),
            reset_steps: ctx.steps as usize,
            minority: 0,
        };
        let steps = ctx.steps as usize;
        let sched = sc_sim::Schedule {
            steps,
            sample_from: steps - 1,
        };
        sc_sim::run(&seq, &stim, sched, words, words, |t| {
            let sc_sim::Tick::Step { values, .. } = t else {
                return sc_sim::Flow::Go;
            };
            for (r, reg) in seq.regs().iter().enumerate() {
                let row = values.row(reg.next);
                let flip = if reg.inv { !0 } else { 0 };
                let dst = &mut vals[r * words..(r + 1) * words];
                for (d, &s) in dst.iter_mut().zip(row) {
                    *d = s ^ flip;
                }
            }
            sc_sim::Flow::Stop
        })
        .map_err(alloc_err)?;
        Ok(Self { nr, vals })
    }

    fn row(&self, r: usize) -> &[u64] {
        &self.vals[r * BASE_SIM_WORDS..(r + 1) * BASE_SIM_WORDS]
    }

    /// Whether free-start simulation witnesses a counterexample for `rel` on register `r`.
    fn fails(&self, r: usize, rel: Rel) -> bool {
        if self.vals.is_empty() {
            return false;
        }
        let a = self.row(r);
        match rel {
            Rel::Keep => false,
            Rel::Const(v) => {
                let want = if v { !0 } else { 0 };
                a.iter().any(|&x| x != want)
            }
            Rel::Eq { rep, inv } => {
                let b = self.row(rep as usize);
                let flip = if inv { !0 } else { 0 };
                a.iter().zip(b).any(|(&x, &y)| (x ^ y) != flip)
            }
        }
    }

    /// Mixed 64-bit signature of register `r` after `N` steps (optionally inverted), or `None`
    /// when `BaseSim` has no samples.
    fn key(&self, r: usize, flip: bool) -> Option<u64> {
        if self.vals.is_empty() || r >= self.nr {
            return None;
        }
        let m = if flip { !0 } else { 0 };
        let mut h = 0x9E37_79B9_7F4A_7C15u64;
        for &w in self.row(r) {
            h = sc_sim::mix(h ^ (w ^ m));
        }
        Some(h)
    }
}

/// The encoder of one task: `steps` frames of the next-state functions from a free state.
struct Unroll<'a> {
    m: &'a Model,
    ckt: SatCkt,
    forced: HashMap<u32, bool>,
    /// The literal of every gate and free source of each frame, made on demand.
    vals: Vec<HashMap<u32, SLit>>,
    /// The literal of each needed register at each step.
    regs: Vec<HashMap<u32, SLit>>,
    seen: Marks,
}

impl<'a> Unroll<'a> {
    fn new(m: &'a Model, ctx: &BaseCtx) -> Unroll<'a> {
        let frames = ctx.steps as usize + 1;
        Unroll {
            m,
            ckt: SatCkt::new(),
            forced: ctx.forced.iter().copied().collect(),
            vals: vec![HashMap::new(); frames],
            regs: vec![HashMap::new(); frames],
            seen: Marks::new(),
        }
    }

    /// The literal of a leaf (not a gate) at step `t`.
    fn leaf(&mut self, t: usize, k: usize) -> SLit {
        if let Some(&l) = self.vals[t].get(&(k as u32)) {
            return l;
        }
        let tru = self.ckt.tru;
        let l = match self.m.kind[k] {
            Kind::Const => !tru,
            // A flop with an asynchronous control is an item (`cone`), so it is in `vals`; a
            // cut flop shows a free value (`Reg::cut`).
            Kind::Reg if self.m.regs[self.m.reg_of[k] as usize].cut => self.ckt.fresh(),
            Kind::Reg => self.reg_lit(t, self.m.reg_of[k]),
            _ => match self.forced.get(&(k as u32)) {
                Some(true) => tru,
                Some(false) => !tru,
                None => self.ckt.fresh(),
            },
        };
        self.vals[t].insert(k as u32, l);
        l
    }

    /// The literal of register `r` at step `t`.
    fn reg_lit(&mut self, t: usize, r: u32) -> SLit {
        match self.regs[t].get(&r) {
            Some(&l) => l,
            // Not needed by construction; a free value is the safe side.
            None => self.ckt.fresh(),
        }
    }

    fn lit(&mut self, t: usize, l: Ll) -> SLit {
        let k = l.node();
        let v = match self.vals[t].get(&(k as u32)) {
            Some(&lit) => lit,
            None => self.leaf(t, k),
        };
        if l.neg() { !v } else { v }
    }

    /// The value of register `r` at step `t + 1` from the frame `t`: asynchronous control over
    /// synchronous control over enable over data, as the induction computes it.
    fn next(&mut self, t: usize, r: usize) -> SLit {
        encode_next(&mut UnrollFrame { unroll: self, t }, r)
    }
}

struct UnrollFrame<'a, 'b> {
    unroll: &'a mut Unroll<'b>,
    t: usize,
}

impl FrameEnc for UnrollFrame<'_, '_> {
    fn model(&self) -> &Model {
        self.unroll.m
    }

    fn ckt(&mut self) -> &mut SatCkt {
        &mut self.unroll.ckt
    }

    fn seen_mut(&mut self) -> &mut Marks {
        &mut self.unroll.seen
    }

    fn mapped(&self, k: u32) -> Option<SLit> {
        self.unroll.vals[self.t].get(&k).copied()
    }

    fn set_mapped(&mut self, k: u32, v: SLit) {
        self.unroll.vals[self.t].insert(k, v);
    }

    fn resolve_lit(&mut self, l: Ll) -> SLit {
        self.unroll.lit(self.t, l)
    }

    fn reg_stored(&mut self, r: u32, _node: usize) -> SLit {
        self.unroll.reg_lit(self.t, r)
    }
}

/// The relations of `obligations` at step `ctx.steps`: for each, whether it is violated in some
/// run, by one SAT call.
fn run_task(
    m: &Model,
    rel: &[Rel],
    obligations: &[u32],
    ctx: &BaseCtx,
    budget: Budget,
    job: &Job,
) -> Result<(Verdicts, u64), Diagnostic> {
    let n = ctx.steps as usize;
    // The registers needed at each step, from the last back.
    let mut need: Vec<Vec<u32>> = vec![Vec::new(); n + 1];
    for &r in obligations {
        need[n].push(r);
        if let Rel::Eq { rep, .. } = rel[r as usize] {
            need[n].push(rep);
        }
    }
    need[n].sort_unstable();
    need[n].dedup();
    let mut cones: HashMap<u32, Vec<u32>> = HashMap::new();
    let mut seen_regs = Marks::new();
    let mut reg_buf = Vec::new();
    for t in (1..=n).rev() {
        let mut prev: Vec<u32> = Vec::new();
        for &r in &need[t] {
            let c = cones.entry(r).or_insert_with(|| {
                cone_regs_into(m, r as usize, &mut seen_regs, &mut reg_buf);
                reg_buf.clone()
            });
            prev.extend(c.iter().copied());
        }
        prev.sort_unstable();
        prev.dedup();
        need[t - 1] = prev;
    }
    let mut u = Unroll::new(m, ctx);
    for &r in &need[0] {
        let l = u.ckt.fresh();
        u.regs[0].insert(r, l);
    }
    for t in 0..n {
        for &r in &need[t + 1].clone() {
            let l = u.next(t, r as usize);
            u.regs[t + 1].insert(r, l);
        }
    }
    let mut viol: Vec<SLit> = Vec::with_capacity(obligations.len());
    for &r in obligations {
        let x = u.reg_lit(n, r);
        let v = match rel[r as usize] {
            Rel::Keep => !u.ckt.tru,
            Rel::Const(v) => {
                if v {
                    !x
                } else {
                    x
                }
            }
            Rel::Eq { rep, inv } => {
                let y = u.reg_lit(n, rep);
                let y = if inv { !y } else { y };
                u.ckt.xor(x, y)
            }
        };
        viol.push(v);
    }
    let mut failed = Vec::new();
    let mut undecided = Vec::new();
    let mut done = vec![false; obligations.len()];
    for i in 0..obligations.len() {
        if done[i] {
            continue;
        }
        match u.ckt.s.solve(&[viol[i]], budget, job)? {
            SatResult::Unsat(_) => {
                done[i] = true;
                u.ckt.s.add_clause(&[!viol[i]]);
            }
            SatResult::Sat(model) => {
                for (j, v) in viol.iter().enumerate() {
                    if !done[j] && model.lit_value(*v) {
                        done[j] = true;
                        failed.push(obligations[j]);
                    }
                }
            }
            SatResult::Exhausted => {
                done[i] = true;
                undecided.push(obligations[i]);
            }
        }
    }
    Ok(((failed, undecided), job.progress().done))
}

/// The relations of `rel` (those not `Keep` and not `frozen`) whose base fails, and those that
/// are not decided within `budget`, both sorted.
///
/// # Errors
/// The errors of the job.
pub(super) fn failing_with(
    m: &Model,
    rel: &[Rel],
    frozen: &[bool],
    ctx: &BaseCtx,
    sim: Option<&BaseSim>,
    budget: Budget,
    job: &Job,
) -> Result<Verdicts, Diagnostic> {
    if ctx.steps == 0 {
        let failed: Vec<u32> = rel
            .iter()
            .enumerate()
            .filter_map(|(r, x)| {
                if *x == Rel::Keep || frozen[r] {
                    return None;
                }
                if let Rel::Eq { rep, inv } = *x
                    && rep as usize == r
                    && !inv
                {
                    return None;
                }
                Some(u32::try_from(r).unwrap_or(u32::MAX))
            })
            .collect();
        return Ok((failed, Vec::new()));
    }
    let mut failed = Vec::new();
    let mut skip = frozen.to_vec();
    if let Some(sim) = sim {
        for (r, x) in rel.iter().enumerate() {
            if !skip[r] && *x != Rel::Keep && sim.fails(r, *x) {
                skip[r] = true;
                failed.push(u32::try_from(r).unwrap_or(u32::MAX));
            }
        }
    }
    let ts = tasks(m, rel, &skip);
    let results = try_map_costed(
        &ts,
        |t| t.1,
        |_, t| {
            let child = job.child(None);
            run_task(m, rel, &t.0, ctx, budget, &child)
        },
    )?;
    let mut undecided = Vec::new();
    for ((f, u), work) in results {
        job.charge(work)?;
        failed.extend(f);
        undecided.extend(u);
    }
    failed.sort_unstable();
    undecided.sort_unstable();
    Ok((failed, undecided))
}

/// What a recorded relation says about a golden register.
#[derive(Clone, Debug)]
pub(crate) enum Want {
    /// The register is this constant.
    Const(bool),
    /// The register equals `rep`, complemented when `inv`.
    Eq {
        /// The representative.
        rep: NodeId,
        /// Whether the register is the complement.
        inv: bool,
    },
}

/// The verdict of the base for one relation.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub(crate) enum Status {
    /// Holds at the reference point whatever the start.
    Holds,
    /// Does not hold in some run.
    Fails,
    /// Not decided within the conflict budget.
    Undecided,
    /// The module has no model of its flops, or the register is no flop of it.
    NoModel,
}

/// One module of the golden side: its model, base context, and lazy free-start simulation.
struct ModBase {
    model: Option<Model>,
    ctx: BaseCtx,
    sim: std::sync::OnceLock<Result<BaseSim, Diagnostic>>,
}

impl ModBase {
    fn sim(&self, module_name: &str, module_key: u32) -> Result<Option<&BaseSim>, Diagnostic> {
        let Some(model) = self.model.as_ref() else {
            return Ok(None);
        };
        let res = self
            .sim
            .get_or_init(|| BaseSim::compute(model, &self.ctx, module_name, module_key));
        match res {
            Ok(sim) => Ok(Some(sim)),
            Err(diag) => Err(diag.clone()),
        }
    }
}

/// The golden side as the lowering made it: the Bit IR before the hold step, before any relation
/// and before any removal, on which the base of every relation is asked (module doc). The
/// names of its flops are the keys of the record.
///
/// The Bit IR is dropped when `new` has built what it needs: the models, the base contexts, the
/// flop names (`FlopNames`, one text arena for each module), the module names and, for
/// [`GoldBase::new_naming`], the occurrence paths. Memory: `GoldBase` holds the models and, for
/// each live flop, its label bytes plus 16 bytes (offset 8, node 4 and node-order index 4); the
/// table of a module is sized by its own flops. The module names are one string for each
/// module. The occurrence paths (`prefixes`, `new_naming` only) are one string for each
/// occurrence of each module (one for each module of a flat body), joined paths and so sized by
/// the occurrences, not by the cells. Nothing is kept of the gate rows, the port tables or the
/// name pools of the Bit IR.
pub struct GoldBase {
    modules: BTreeMap<String, BModuleId>,
    module_names: BTreeMap<u32, String>,
    names: HashMap<u32, FlopNames>,
    per: HashMap<u32, ModBase>,
    occ: Option<Placement>,
    flat_module: Option<BModuleId>,
    kept: Vec<BModuleId>,
    inputs: crate::seq_constprop::HoldInputs,
    /// The flat path of each occurrence of each module of the golden side, each followed by
    /// `/`; `None` when the base was made by [`GoldBase::new`] (the record is never named) or has
    /// no placement (`occ` is `None`).
    prefixes: Option<BTreeMap<BModuleId, Vec<String>>>,
}

/// The live flops of one module with their labels: the labels are in one text arena, in the
/// order of the labels (so a flop is found by name by binary search), and `by_node` lists the
/// flops by node (so a label is found by node by binary search). 16 bytes and the label bytes
/// for each flop, no allocation for each flop.
struct FlopNames {
    text: String,
    /// `off[i]..off[i + 1]` is the label `i` in `text`.
    off: Vec<usize>,
    /// The flop of label `i`.
    nodes: Vec<NodeId>,
    /// The labels, sorted by the node of the flop.
    by_node: Vec<u32>,
}

impl FlopNames {
    /// The live flops of `m` in `ir`, sorted by label (ties keep the order of the nodes).
    fn of(ir: &BitIr, m: BModuleId) -> FlopNames {
        // The labels are borrowed from `ir`: the sort allocates no string for a flop.
        let mut flops: Vec<(&str, NodeId)> = ir
            .nodes_of(m)
            .into_iter()
            .filter(|&n| ir.is_alive(n) && ir.node_kind(n) == sc_bit::NodeKind::Dff)
            .filter_map(|n| ir.leaf_label(n).map(|(l, _)| (l, n)))
            .collect();
        if flops.len() >= 16_384 {
            sc_kernel::sort_by(&mut flops, |a, b| a.0.cmp(b.0));
        } else {
            flops.sort_by(|a, b| a.0.cmp(b.0));
        }
        let mut text = String::new();
        let mut off = Vec::with_capacity(flops.len() + 1);
        let mut nodes = Vec::with_capacity(flops.len());
        for &(l, n) in &flops {
            off.push(text.len());
            text.push_str(l);
            nodes.push(n);
        }
        off.push(text.len());
        let mut by_node: Vec<u32> = (0u32..).take(nodes.len()).collect();
        by_node.sort_unstable_by_key(|&i| nodes[i as usize].raw());
        FlopNames {
            text,
            off,
            nodes,
            by_node,
        }
    }

    fn label_at(&self, i: usize) -> &str {
        &self.text[self.off[i]..self.off[i + 1]]
    }

    /// The flop with the label `name`; the last one when several flops of the module have it
    /// (what `slice::binary_search_by` finds on a run of equal keys).
    fn flop(&self, name: &str) -> Option<NodeId> {
        // The first label above `name`; the flop before it has the label when it equals `name`.
        let (mut lo, mut hi) = (0, self.nodes.len());
        while lo < hi {
            let mid = lo + (hi - lo) / 2;
            if self.label_at(mid) > name {
                hi = mid;
            } else {
                lo = mid + 1;
            }
        }
        let i = lo.checked_sub(1)?;
        (self.label_at(i) == name).then(|| self.nodes[i])
    }

    /// The label of the flop `n`.
    fn label(&self, n: NodeId) -> Option<&str> {
        let k = self
            .by_node
            .binary_search_by_key(&n.raw(), |&i| self.nodes[i as usize].raw())
            .ok()?;
        Some(self.label_at(self.by_node[k] as usize))
    }
}

/// The flat path of every occurrence of every module of `ir`, each followed by `/` (empty for a
/// root), by module: the walk of `sc_db::occurrence` from each root (a module that no live
/// instance names). On the copy of `hier.mode = shared` an instance of a boundary is named by its
/// path in the parent, so the joined names are the flat path. One table of the occurrences of
/// modules (not of cells), made once by [`GoldBase::new_naming`] and kept for the step.
fn occurrence_prefixes(ir: &BitIr) -> BTreeMap<BModuleId, Vec<String>> {
    let mut out: BTreeMap<BModuleId, Vec<String>> = BTreeMap::new();
    for root in ir.roots() {
        let occ = sc_db::occurrence::occurrences(&ir.hier(root));
        let parents = occ.parents();
        for (o, &m) in (0u32..).zip(occ.modules()) {
            let mut parts = Vec::new();
            let mut cur = o;
            while parents[cur as usize] != sc_db::occurrence::NO_PARENT {
                parts.push(occ.name(cur));
                cur = parents[cur as usize];
            }
            let mut prefix = String::new();
            for seg in parts.into_iter().rev() {
                prefix = sc_core::hier_name::scope_prefix_parts(&prefix, seg).concat();
            }
            out.entry(m).or_default().push(prefix);
        }
    }
    out
}

impl std::fmt::Debug for GoldBase {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("GoldBase")
            .field("modules", &self.modules.len())
            .finish_non_exhaustive()
    }
}

impl GoldBase {
    /// Whether the record can name the registers of this golden side: it was made by
    /// [`GoldBase::new_naming`] and is the flat body (`hier.mode = flat`) or the modules of
    /// `hier.mode = shared`, whose occurrence paths are known. A golden side of the modules as
    /// lowered and nothing more (`GoldMode::Held`), and a base made by [`GoldBase::new`], name
    /// none.
    #[must_use]
    pub fn names_registers(&self) -> bool {
        self.prefixes.is_some()
    }

    /// The base of `ir`. `occ` says where the registers of a recorded module are: the
    /// occurrences of the modules in the flat body when `ir` is one (`hier.mode = flat`), or
    /// the occurrences that the shared copy put into each parent (`hier.mode = shared`); `kept`
    /// are the keep boundaries (never swept).
    ///
    /// This base asks the questions of the check and never names a register for the record
    /// ([`GoldBase::record_names`] and [`GoldBase::flat_names`] give nothing): no occurrence
    /// paths are made.
    ///
    /// # Errors
    /// The errors of the job.
    pub fn new(
        ir: BitIr,
        inputs: &crate::seq_constprop::HoldInputs,
        kept: &[BModuleId],
        occ: Option<Placement>,
    ) -> Result<GoldBase, Diagnostic> {
        Self::build(ir, inputs, kept, occ, false)
    }

    /// [`GoldBase::new`] that also makes the flat path of each occurrence of each module (when
    /// `occ` is given), so that the record can name registers ([`GoldBase::record_names`]).
    ///
    /// # Errors
    /// The errors of the job.
    pub fn new_naming(
        ir: BitIr,
        inputs: &crate::seq_constprop::HoldInputs,
        kept: &[BModuleId],
        occ: Option<Placement>,
    ) -> Result<GoldBase, Diagnostic> {
        Self::build(ir, inputs, kept, occ, true)
    }

    fn build(
        ir: BitIr,
        inputs: &crate::seq_constprop::HoldInputs,
        kept: &[BModuleId],
        occ: Option<Placement>,
        naming: bool,
    ) -> Result<GoldBase, Diagnostic> {
        let facts = crate::seq_constprop::facts::Facts::compute(&ir, inputs, kept);
        let mods = ir.modules();
        let flat_module =
            (matches!(occ, Some(Placement::Flat(_))) && mods.len() == 1).then(|| mods[0]);
        let built = try_map(&mods, |_, &m| {
            let names = FlopNames::of(&ir, m);
            let model = Model::new(&ir, m);
            let ctx = model.as_ref().map_or_else(BaseCtx::default, |x| {
                BaseCtx::new(inputs, &facts, &ir, m, x)
            });
            Ok((
                names,
                ModBase {
                    model,
                    ctx,
                    sim: std::sync::OnceLock::new(),
                },
            ))
        })?;
        let mut names = HashMap::new();
        let mut per = HashMap::new();
        for (&m, (n, b)) in mods.iter().zip(built) {
            names.insert(m.raw(), n);
            per.insert(m.raw(), b);
        }
        let modules = mods
            .iter()
            .map(|&m| (ir.module_name(m).to_owned(), m))
            .collect();
        let module_names = mods
            .iter()
            .map(|&m| (m.raw(), ir.module_name(m).to_owned()))
            .collect();
        let prefixes = (naming && occ.is_some()).then(|| occurrence_prefixes(&ir));
        drop(ir);
        Ok(GoldBase {
            module_names,
            modules,
            names,
            per,
            occ,
            flat_module,
            kept: kept.to_vec(),
            inputs: inputs.clone(),
            prefixes,
        })
    }

    /// The golden Bit IR before any substitution.
    pub(crate) fn inputs(&self) -> &crate::seq_constprop::HoldInputs {
        &self.inputs
    }

    /// The name of module `m` of the golden side (empty for a module it does not have).
    pub(crate) fn module_name(&self, m: BModuleId) -> &str {
        self.module_names.get(&m.raw()).map_or("", String::as_str)
    }

    /// The label of the live flop `n` of module `m`.
    pub(crate) fn label(&self, m: BModuleId, n: NodeId) -> Option<&str> {
        self.names.get(&m.raw())?.label(n)
    }

    /// The flop `name` of module `m`.
    pub(crate) fn flop(&self, m: BModuleId, name: &str) -> Option<NodeId> {
        self.names.get(&m.raw())?.flop(name)
    }

    /// Simulation hash key of `reg` at step `N` (from its first occurrence), or `None` when
    /// `steps == 0` or the register does not resolve.
    ///
    /// # Errors
    /// [`SYN1119`] if initializing `BaseSim` runs out of memory.
    pub(crate) fn base_sim_key(
        &self,
        module: &str,
        flat_row: bool,
        reg: &str,
        flip: bool,
    ) -> Result<Option<u64>, Diagnostic> {
        if self.inputs.reset_steps == 0 {
            return Ok(None);
        }
        let Ok(ts) = self.targets(module, flat_row, reg, "") else {
            return Ok(None);
        };
        let Some(&(gm, node, _)) = ts.first() else {
            return Ok(None);
        };
        let Some(mb) = self.per.get(&gm.raw()) else {
            return Ok(None);
        };
        let Some(model) = mb.model.as_ref() else {
            return Ok(None);
        };
        let Some(r) = model.reg_index(node) else {
            return Ok(None);
        };
        let Some(sim) = mb.sim(self.module_name(gm), gm.raw())? else {
            return Ok(None);
        };
        Ok(sim.key(r as usize, flip))
    }

    /// Whether `reg == rep ^ inv` is already refuted by the free-start base simulation in some
    /// occurrence on the golden side.
    ///
    /// # Errors
    /// [`SYN1119`] if initializing `BaseSim` runs out of memory.
    pub(crate) fn eq_fails_sim(
        &self,
        module: &str,
        flat_row: bool,
        reg: &str,
        rep: &str,
        inv: bool,
    ) -> Result<bool, Diagnostic> {
        if self.inputs.reset_steps == 0 {
            return Ok(true);
        }
        let Ok(ts) = self.targets(module, flat_row, reg, rep) else {
            return Ok(false);
        };
        for (gm, node, repn) in ts {
            let Some(rep_node) = repn else {
                continue;
            };
            let Some(mb) = self.per.get(&gm.raw()) else {
                continue;
            };
            let Some(model) = mb.model.as_ref() else {
                continue;
            };
            let (Some(r), Some(q)) = (model.reg_index(node), model.reg_index(rep_node)) else {
                continue;
            };
            if mb
                .sim(self.module_name(gm), gm.raw())?
                .is_some_and(|sim| sim.fails(r as usize, Rel::Eq { rep: q, inv }))
            {
                return Ok(true);
            }
        }
        Ok(false)
    }

    /// The flat names that the register `reg` of module `module` has on the golden side, one
    /// for each occurrence (a test hook for the expansion of the check).
    #[must_use]
    pub fn flat_names(&self, module: &str, reg: &str) -> Vec<String> {
        self.name_pairs(module, false, reg, "")
            .into_iter()
            .map(|(a, _)| a)
            .collect()
    }

    /// The flat names, on the golden side, of the register `reg` of module `module` and of
    /// `rep` (empty for none), one pair for each occurrence in the whole design
    /// ([`GoldBase::flat_names`] for two registers); empty when the golden side cannot name its
    /// registers ([`GoldBase::names_registers`]), and for a name that is no live flop (the
    /// record is untrusted).
    #[must_use]
    pub fn record_names(
        &self,
        module: &str,
        flat_row: bool,
        reg: &str,
        rep: &str,
    ) -> Vec<(String, String)> {
        if !self.names_registers() {
            return Vec::new();
        }
        self.name_pairs(module, flat_row, reg, rep)
    }

    /// The flat names of the flops that `reg` and `rep` stand for, one pair for each target and
    /// each occurrence of the module of the target (the second is empty without `rep`): the
    /// flat path of the occurrence (empty for a top) and the label of the flop in its module.
    fn name_pairs(
        &self,
        module: &str,
        flat_row: bool,
        reg: &str,
        rep: &str,
    ) -> Vec<(String, String)> {
        let Some(prefixes) = self.prefixes.as_ref() else {
            return Vec::new();
        };
        let Ok(ts) = self.targets(module, flat_row, reg, rep) else {
            return Vec::new();
        };
        let mut out = Vec::new();
        for (m, n, r) in ts {
            let label = |n: NodeId| self.label(m, n).map(str::to_owned);
            let (Some(a), b) = (label(n), r.map(label)) else {
                continue;
            };
            let b = match b {
                Some(Some(b)) => b,
                Some(None) => continue,
                None => String::new(),
            };
            for p in prefixes.get(&m).map_or(&[][..], Vec::as_slice) {
                let rep = if b.is_empty() {
                    String::new()
                } else {
                    format!("{p}{b}")
                };
                out.push((format!("{p}{a}"), rep));
            }
        }
        out
    }

    /// The golden modules and registers that a recorded name stands for: one for a module of a
    /// design kept as it is, one for each occurrence in the flat body. A row of the flat body
    /// (`flat`) holds flat names. Each target is (module, register, representative) with the
    /// names resolved to flops; the text names what fails.
    ///
    /// # Errors
    /// What `synth.check` reports, as `(kind, text)`: `Place` for a module the golden side does
    /// not sweep or does not have, `Flat` when the flat body is not one module, `Name` for a
    /// name that is no live flop.
    #[allow(clippy::type_complexity, reason = "one tuple of the three names")]
    pub(crate) fn targets(
        &self,
        module: &str,
        flat_row: bool,
        reg: &str,
        rep: &str,
    ) -> Result<Vec<(BModuleId, NodeId, Option<NodeId>)>, (Miss, String)> {
        let mut spots: Vec<(BModuleId, String, String)> = Vec::new();
        // The flat name of the register `n` below the occurrence path `p`.
        let join = |p: &str, n: &str| -> Result<String, (Miss, String)> {
            if n.is_empty() {
                return Ok(String::new());
            }
            HierPath::parse(Form::Flat, p)
                .map(|path| path.object(n))
                .map_err(|e| (Miss::Place, format!("the occurrence path {p}: {e}")))
        };
        match &self.occ {
            Some(Placement::Flat(occ)) => {
                let Some(m) = self.flat_module else {
                    return Err((
                        Miss::Flat,
                        "the golden side is not one flat module".to_owned(),
                    ));
                };
                if flat_row {
                    spots.push((m, reg.to_owned(), rep.to_owned()));
                } else {
                    match occ.get(module) {
                        Some(paths) if !paths.is_empty() => {
                            for p in paths {
                                spots.push((m, join(p, reg)?, join(p, rep)?));
                            }
                        }
                        _ => {
                            return Err((
                                Miss::Place,
                                format!("module {module} has no occurrence in the flat body"),
                            ));
                        }
                    }
                }
            }
            occ => match (self.modules.get(module), occ) {
                (Some(&m), _) if !self.kept.contains(&m) => {
                    spots.push((m, reg.to_owned(), rep.to_owned()));
                }
                (Some(_), _) => {
                    return Err((
                        Miss::Place,
                        format!("module {module} is a keep boundary, which the pass never sweeps"),
                    ));
                }
                // A module that the shared copy put into its parents: the register in each of
                // its occurrences there.
                (None, Some(Placement::Shared(copies))) if !flat_row => match copies.get(module) {
                    Some(at) if !at.is_empty() => {
                        for (parent, p) in at {
                            spots.push((*parent, join(p, reg)?, join(p, rep)?));
                        }
                    }
                    _ => {
                        return Err((
                            Miss::Place,
                            format!("module {module} is not in the golden side"),
                        ));
                    }
                },
                (None, _) => {
                    return Err((
                        Miss::Place,
                        format!("module {module} is not in the golden side"),
                    ));
                }
            },
        }
        let mut out = Vec::with_capacity(spots.len());
        for (m, r, q) in spots {
            let Some(node) = self.flop(m, &r) else {
                return Err((Miss::Name, format!("{r} is no live flop")));
            };
            let rep = if q.is_empty() {
                None
            } else {
                match self.flop(m, &q) {
                    Some(n) => Some(n),
                    None => {
                        return Err((
                            Miss::Name,
                            format!("the representative {q} is no live flop"),
                        ));
                    }
                }
            };
            out.push((m, node, rep));
        }
        Ok(out)
    }

    /// The base of each relation `(module, register, relation)` on the golden side: one status
    /// each, in the order given. Modules are proved in parallel.
    ///
    /// # Errors
    /// The errors of the job.
    pub(crate) fn failing(
        &self,
        rows: &[(BModuleId, NodeId, Want)],
        budget: Budget,
        job: &Job,
    ) -> Result<Vec<Status>, Diagnostic> {
        let mut out = vec![Status::NoModel; rows.len()];
        let mut by_mod: BTreeMap<u32, Vec<usize>> = BTreeMap::new();
        for (i, r) in rows.iter().enumerate() {
            by_mod.entry(r.0.raw()).or_default().push(i);
        }
        let items: Vec<(u32, u64)> = by_mod
            .keys()
            .map(|&m| {
                let n = self
                    .per
                    .get(&m)
                    .and_then(|b| b.model.as_ref())
                    .map_or(0, |x| x.ids.len() as u64);
                (m, n)
            })
            .collect();
        let done = try_map_costed(
            &items,
            |x| x.1,
            |_, &(m, _)| {
                let Some(mb) = self.per.get(&m) else {
                    return Ok(Vec::new());
                };
                let Some(model) = mb.model.as_ref() else {
                    return Ok(Vec::new());
                };
                let mut rel = vec![Rel::Keep; model.regs.len()];
                let mut at: HashMap<u32, usize> = HashMap::new();
                for &i in &by_mod[&m] {
                    let (_, n, w) = &rows[i];
                    let Some(r) = model.reg_index(*n) else {
                        continue;
                    };
                    let x = match w {
                        Want::Const(v) => Rel::Const(*v),
                        Want::Eq { rep, inv } => match model.reg_index(*rep) {
                            Some(q) if q != r => Rel::Eq { rep: q, inv: *inv },
                            _ => continue,
                        },
                    };
                    rel[r as usize] = x;
                    at.insert(r, i);
                }
                let frozen = vec![false; rel.len()];
                let any_active = rel.iter().any(|x| *x != Rel::Keep);
                let sim = if mb.ctx.steps > 0 && any_active {
                    mb.sim(self.module_name(BModuleId::new(m)), m)?
                } else {
                    None
                };
                let child = job.child(None);
                let (failed, undecided) =
                    failing_with(model, &rel, &frozen, &mb.ctx, sim, budget, &child)?;
                let mut res: Vec<(usize, Status)> =
                    at.values().map(|&i| (i, Status::Holds)).collect();
                for r in failed {
                    if let Some(&i) = at.get(&r) {
                        res.push((i, Status::Fails));
                    }
                }
                for r in undecided {
                    if let Some(&i) = at.get(&r) {
                        res.push((i, Status::Undecided));
                    }
                }
                Ok(res)
            },
        )?;
        // A later verdict of a row replaces the first (`Holds` is pushed before a failure).
        for res in done {
            for (i, st) in res {
                if out[i] == Status::NoModel || st != Status::Holds {
                    out[i] = st;
                }
            }
        }
        Ok(out)
    }
}

/// Why a recorded name has no place on the golden side.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub(crate) enum Miss {
    /// The module is a keep boundary, is missing, or has no occurrence.
    Place,
    /// The flat body is not one module.
    Flat,
    /// A register or representative that is no live flop.
    Name,
}

#[cfg(test)]
mod tests {
    use sc_bit::{BitIr, DffSpec, SetReset};
    use sc_kernel::Job;
    use sc_sat::Budget;

    use super::{BaseCtx, BaseSim, FlopNames, GoldBase, failing_with};
    use crate::scorr::induct::Rel;
    use crate::scorr::model::Model;

    #[test]
    fn base_sim_matches_sat_and_zero_steps_fails_fast() {
        let mut ir = BitIr::new();
        let m = ir.add_module("top");
        let clk = ir.add_input(m, "clk", 0).unwrap();
        let rst_n = ir.add_input(m, "rst_n", 0).unwrap();
        let x = ir.add_input(m, "x", 0).unwrap();
        let y = ir.add_input(m, "y", 0).unwrap();
        let dff = |ir: &mut BitIr, name: &str, d, async_ctrl| {
            ir.dff(
                m,
                DffSpec {
                    clk,
                    d,
                    en: None,
                    async_ctrl,
                    sync_ctrl: None,
                },
                name,
                None,
            )
            .unwrap()
            .1
        };
        // r0: reset to 0 when rst_n=0; r1, r2: un-reset flops loading distinct inputs x, y.
        let r0 = dff(&mut ir, "r0", x, Some((rst_n.not(), SetReset::Reset)));
        let r1 = dff(&mut ir, "r1", x, None);
        let r2 = dff(&mut ir, "r2", y, None);
        ir.add_output(m, "y0", 0, r0).unwrap();
        ir.add_output(m, "y1", 0, r1).unwrap();
        ir.add_output(m, "y2", 0, r2).unwrap();

        let model = Model::new(&ir, m).unwrap();
        let rst_local = model.ids.iter().position(|&id| id == rst_n.node()).unwrap() as u32;
        let ctx1 = BaseCtx {
            steps: 1,
            forced: vec![(rst_local, false)],
        };
        let rel = [
            Rel::Const(false),
            Rel::Const(false),
            Rel::Eq { rep: 1, inv: false },
        ];
        let frozen = vec![false; 3];
        let sim = BaseSim::compute(&model, &ctx1, "top", 0).unwrap();
        // Free-start simulation refutes r1=0 and r2==r1 while r0=0 passes.
        assert!(!sim.fails(0, rel[0]));
        assert!(sim.fails(1, rel[1]));
        assert!(sim.fails(2, rel[2]));

        let with_sim = failing_with(
            &model,
            &rel,
            &frozen,
            &ctx1,
            Some(&sim),
            Budget::conflicts(100),
            &Job::default(),
        )
        .unwrap();
        let with_sat = failing_with(
            &model,
            &rel,
            &frozen,
            &ctx1,
            None,
            Budget::conflicts(100),
            &Job::default(),
        )
        .unwrap();
        assert_eq!(with_sim, with_sat);
        assert_eq!(with_sim, (vec![1, 2], Vec::new()));

        let ctx0 = BaseCtx {
            steps: 0,
            forced: vec![(rst_local, false)],
        };
        let zero = failing_with(
            &model,
            &rel,
            &frozen,
            &ctx0,
            None,
            Budget::conflicts(0),
            &Job::default(),
        )
        .unwrap();
        assert_eq!(zero, (vec![0, 1, 2], Vec::new()));

        // Oversized simulation buffer allocation returns SYN1119 instead of panicking.
        let Err(err) = BaseSim::compute_words(&model, &ctx1, "top", 0, usize::MAX) else {
            panic!("expected allocation refusal for usize::MAX words");
        };
        assert_eq!(err.code(), crate::codes::SYN1119);
        assert_eq!(err.severity(), sc_api::diag::Severity::Error);
        assert!(err.message.contains("top"), "{}", err.message);
    }

    /// A module `top` with the flops `names` in this order, all loading `x`, and the input `x`.
    fn flops(
        names: &[&str],
    ) -> (
        BitIr,
        sc_bit::BModuleId,
        Vec<sc_bit::NodeId>,
        sc_bit::NodeId,
    ) {
        let mut ir = BitIr::new();
        let m = ir.add_module("top");
        let clk = ir.add_input(m, "clk", 0).unwrap();
        let x = ir.add_input(m, "x", 0).unwrap();
        let mut nodes = Vec::new();
        for (k, name) in names.iter().enumerate() {
            let (_, q) = ir
                .dff(
                    m,
                    DffSpec {
                        clk,
                        d: x,
                        en: None,
                        async_ctrl: None,
                        sync_ctrl: None,
                    },
                    name,
                    None,
                )
                .unwrap();
            ir.add_output(m, &format!("o{k}"), 0, q).unwrap();
            nodes.push(q.node());
        }
        (ir, m, nodes, x.node())
    }

    #[test]
    fn flop_names_find_the_last_of_equal_labels_like_the_slice_search() {
        // Three flops with one label: `slice::binary_search_by` of the list sorted by label
        // answered with the last one, and the record keys are resolved the same way.
        let (ir, m, nodes, _) = flops(&["b", "a", "a", "c", "a"]);
        let names = FlopNames::of(&ir, m);
        assert_eq!(names.flop("a"), Some(nodes[4]));
        assert_eq!(names.flop("b"), Some(nodes[0]));
        assert_eq!(names.flop("c"), Some(nodes[3]));
        assert_eq!(names.flop("0"), None);
        assert_eq!(names.flop("ab"), None);
        assert_eq!(names.flop("z"), None);
        // The labels of the nodes come back by node.
        for (n, l) in nodes.iter().zip(["b", "a", "a", "c", "a"]) {
            assert_eq!(names.label(*n), Some(l));
        }
    }

    #[test]
    fn a_node_that_is_no_flop_has_no_label() {
        let (ir, m, nodes, x) = flops(&["p", "q"]);
        let names = FlopNames::of(&ir, m);
        // An input has a label in the Bit IR, but the table lists flops only.
        assert!(ir.leaf_label(x).is_some());
        assert_eq!(names.label(x), None);
        assert_eq!(names.label(sc_bit::NodeId::new(0)), None);
        assert_eq!(names.label(nodes[0]), Some("p"));
        let base =
            GoldBase::new(ir, &crate::seq_constprop::HoldInputs::default(), &[], None).unwrap();
        assert_eq!(base.label(m, x), None);
        assert_eq!(base.label(m, nodes[1]), Some("q"));
        assert_eq!(base.module_name(m), "top");
        assert_eq!(base.module_name(sc_bit::BModuleId::new(9)), "");
        assert!(!base.names_registers());
    }
}
