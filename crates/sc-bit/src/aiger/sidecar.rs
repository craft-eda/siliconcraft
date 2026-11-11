//! Optimisation jobs: the logic between a set of literals and another, exported as an AIG
//! and spliced back in place.
//!
//! A job names a module, an optional datapath region, input literals and output literals.
//! [`export_job`] writes the `and` and `xor` nodes between them as an AIG in binary order,
//! with each `xor` as three ANDs, and a sidecar that lists the literals in AIGER order.
//! [`splice_job`] builds an AIG of the same shape in the module, points the uses of each
//! output literal at the new logic and removes the old logic that nothing reads any more.

use std::collections::{HashMap, HashSet};

use sc_api::diag::Diagnostic;
use sc_core::id::DpRegionId;

use super::convert::Export;
use crate::codes::{BIT0401, BIT0406};
use crate::cut::is_cut_point;
use crate::ids::{BModuleId, NodeId};
use crate::ir::{BitIr, UseIndex};
use crate::kind::NodeKind;
use crate::lit::Lit;
use crate::origin::{FlatScopes, ScopeTree, pick_origin};
use sc_aiger::Aig;

/// An optimisation job: the logic of one module between its input and output literals.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct JobSpec {
    /// The module.
    pub module: BModuleId,
    /// The datapath region tag of the nodes a splice builds.
    pub region: Option<DpRegionId>,
    /// The input literals, in AIGER input order. Their nodes are distinct.
    pub inputs: Vec<Lit>,
    /// The output literals, in AIGER output order.
    pub outputs: Vec<Lit>,
}

/// What a splice changed.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SpliceStats {
    /// New nodes that remain.
    pub added: u32,
    /// Old nodes that were removed.
    pub removed: u32,
    /// Uses of output literals that now read the new logic.
    pub redirected: u32,
}

fn n32(n: usize) -> u32 {
    u32::try_from(n).unwrap_or(u32::MAX)
}

fn not_exportable(msg: impl Into<String>) -> Diagnostic {
    Diagnostic::new(BIT0406, msg)
}

fn shape(msg: impl Into<String>) -> Diagnostic {
    Diagnostic::new(BIT0401, msg)
}

/// Checks the literals of a job before anything is read or changed.
///
/// Every input literal is a live node of the module, none is the constant, no two share a
/// node, every output literal is the constant or a live node of the module, and no input
/// reads an output through logic (the splice would then make a loop).
fn validate(ir: &BitIr, job: &JobSpec) -> Result<(), Diagnostic> {
    let m = job.module;
    if !ir.modules().contains(&m) {
        return Err(not_exportable(format!("{m} is not a live module")));
    }
    let count = ir.node_count();
    let mut seen_in: HashSet<u32> = HashSet::new();
    for &l in &job.inputs {
        let node = l.node();
        if node.raw() == 0
            || node.raw() >= count
            || !ir.is_alive(node)
            || ir.node_module(node) != Some(m)
        {
            return Err(not_exportable(format!(
                "job input {node} is the constant, not live or not in {m}"
            )));
        }
        if !seen_in.insert(node.raw()) {
            return Err(not_exportable(format!(
                "{node} is listed twice in the job inputs"
            )));
        }
    }
    let mut is_out: HashSet<u32> = HashSet::new();
    for &l in &job.outputs {
        let node = l.node();
        if node.raw() != 0
            && (node.raw() >= count || !ir.is_alive(node) || ir.node_module(node) != Some(m))
        {
            return Err(not_exportable(format!(
                "job output {node} is not live or not in {m}"
            )));
        }
        is_out.insert(node.raw());
    }
    // The logic below an input must not hold an output.
    let mut seen: HashSet<u32> = HashSet::new();
    for &l in &job.inputs {
        let mut stack = vec![l.node()];
        let mut first = true;
        while let Some(n) = stack.pop() {
            if !first && is_out.contains(&n.raw()) && !seen_in.contains(&n.raw()) {
                return Err(not_exportable(format!(
                    "job input {} reads the job output {n}; the splice would make a loop",
                    l.node()
                )));
            }
            if !first && !seen.insert(n.raw()) {
                continue;
            }
            first = false;
            if matches!(ir.node_kind(n), NodeKind::And | NodeKind::Xor) {
                stack.extend(ir.fanins(n).iter().map(|f| f.node()));
            }
        }
    }
    Ok(())
}

/// The AIG of a job and its sidecar.
///
/// The AIG has one input per input literal and one output per output literal, in the order of
/// the job, in binary order. An input literal that is complemented gives an input that
/// carries the complemented signal. The sidecar is compact JSON with the keys `module`,
/// `module_id`, `region`, `inputs` and `outputs`; the last two list the raw literals of the
/// job in AIGER order. The same job on the same value gives the same bytes.
///
/// # Errors
/// `BIT0406` for a module that is not live, an input literal that is the constant, not live
/// or of another module, two input literals of one node, an input that reads an output
/// through logic, an output literal that is not live, or logic between the literals that
/// is not an `and` or `xor` node of the module (it reads a source that is not an input of
/// the job) or that has a loop.
pub fn export_job(ir: &BitIr, job: &JobSpec) -> Result<(Aig, Vec<u8>), Diagnostic> {
    validate(ir, job)?;
    let m = job.module;
    let mut e = Export {
        ir,
        m,
        lit_of: HashMap::new(),
        ands: Vec::new(),
        next_var: 1,
    };
    let mut aig = Aig::default();
    for &l in &job.inputs {
        let var = 2 * e.next_var;
        e.next_var += 1;
        e.lit_of
            .insert(l.node().raw(), var ^ u32::from(l.is_compl()));
        aig.inputs.push(var);
    }
    for &l in &job.outputs {
        aig.outputs
            .push(e.export(l).map_err(|d| not_exportable(d.message.clone()))?);
    }
    aig.max_var = e.next_var - 1;
    aig.ands = e.ands;
    let aig = aig.reencode();
    let sidecar = serde_json::json!({
        "module": ir.module_name(m),
        "module_id": m.raw(),
        "region": job.region.map(DpRegionId::raw),
        "inputs": job.inputs.iter().map(|l| l.raw()).collect::<Vec<_>>(),
        "outputs": job.outputs.iter().map(|l| l.raw()).collect::<Vec<_>>(),
    });
    let bytes = serde_json::to_vec(&sidecar)
        .map_err(|e| not_exportable(format!("the sidecar cannot be written: {e}")))?;
    Ok((aig, bytes))
}

/// The job of a whole module: every source that is not logic (input bits, register, cell and
/// instance outputs) is an input, every literal that something other than a gate reads (output
/// ports, register pins, cell and instance inputs, three-state pins) is an output. Constants
/// and repeated literals are left out of the outputs. The AIG of [`export_job`] on it holds all
/// the logic that those sinks read, with each `xor` as three ANDs.
///
/// # Errors
/// `BIT0406` when `m` is not a live module.
pub fn module_job(ir: &BitIr, m: BModuleId) -> Result<JobSpec, Diagnostic> {
    if !ir.modules().contains(&m) {
        return Err(not_exportable(format!("{m} is not a live module")));
    }
    let nodes = ir.nodes_of(m);
    let mut inputs = Vec::new();
    for &n in &nodes {
        if !matches!(
            ir.node_kind(n),
            NodeKind::Const0 | NodeKind::And | NodeKind::Xor
        ) {
            inputs.push(Lit::new(n, false));
        }
    }
    let mut sinks: Vec<Lit> = Vec::new();
    for p in ir.ports_of(m) {
        if ir.ports.dir.get(p.raw()) != &crate::kind::BitPortDir::In {
            sinks.push(Lit::from_raw(*ir.ports.driver.get(p.raw())));
        }
    }
    for &n in &nodes {
        if let Some(s) = ir.seq_of(n) {
            let i = ir.seq_info(s);
            sinks.extend(
                [i.clk, i.en, Some(i.data)]
                    .into_iter()
                    .flatten()
                    .chain(i.async_ctrl.map(|c| c.0))
                    .chain(i.sync_ctrl.map(|c| c.0)),
            );
        }
    }
    for c in ir.cells_of(m) {
        sinks.extend(ir.cell_inputs(c));
    }
    for i in ir.insts_of(m) {
        sinks.extend(ir.inst_inputs(i));
    }
    for t in ir.tris_of(m) {
        sinks.push(ir.tri_en(t));
        sinks.push(ir.tri_data(t));
    }
    // Membership only, never iterated.
    let mut seen: HashSet<u32> = HashSet::new();
    let outputs = sinks
        .into_iter()
        .filter(|l| l.raw() > 1 && seen.insert(l.raw()))
        .collect();
    Ok(JobSpec {
        module: m,
        region: None,
        inputs,
        outputs,
    })
}

/// The `and` and `xor` nodes of module `m` between the literals `roots` and the nodes of
/// `stop`, children before users.
fn cone(ir: &BitIr, m: BModuleId, roots: &[Lit], stop: &[Lit]) -> Vec<NodeId> {
    // Membership only, never iterated: the cost follows the cone, not the design.
    let mut seen: HashSet<u32> = stop.iter().map(|l| l.node().raw()).collect();
    let mut order = Vec::new();
    for root in roots {
        let r = root.node();
        if r.raw() >= ir.node_count() || !seen.insert(r.raw()) {
            continue;
        }
        let mut stack = vec![(r, 0usize)];
        while let Some(&(n, next)) = stack.last() {
            let gate = ir.is_alive(n)
                && ir.node_module(n) == Some(m)
                && matches!(ir.node_kind(n), NodeKind::And | NodeKind::Xor);
            if gate && next < 2 {
                if let Some(top) = stack.last_mut() {
                    top.1 += 1;
                }
                let child = ir.fanins(n)[next].node();
                if child.raw() < ir.node_count() && seen.insert(child.raw()) {
                    stack.push((child, 0));
                }
            } else {
                if gate {
                    order.push(n);
                }
                stack.pop();
            }
        }
    }
    order
}

/// Kills `nodes`, users first, skipping each that something still reads. Returns the number
/// killed.
fn kill_unused(ir: &mut BitIr, nodes: &[NodeId]) -> Result<u32, Diagnostic> {
    ir.kill_unused_gates(nodes)
}

/// The IR literal of the AIG literal `x`.
fn lit_at(lit_of: &[Lit], x: u32) -> Lit {
    let l = lit_of[(x >> 1) as usize];
    if x & 1 == 1 { l.not() } else { l }
}

/// Gives the new gates `fresh` (one per AND of `ag`, in order) their origins. See
/// [`splice_job_scoped`] for the rule.
fn carry_origins(
    ir: &mut BitIr,
    job: &JobSpec,
    ag: &Aig,
    old_cone: &[NodeId],
    fresh: &[NodeId],
    lit_of: &[Lit],
    tree: &dyn ScopeTree,
) -> Result<(), Diagnostic> {
    let n_in = job.inputs.len();
    let n = ag.ands.len();
    // The old gates by operands. Equal operands keep the first (lowest) node.
    let mut old_by_ops: HashMap<[u32; 2], NodeId> = HashMap::with_capacity(old_cone.len());
    for &g in old_cone {
        if ir.node_kind(g) == NodeKind::And {
            let f = ir.fanins(g);
            old_by_ops.entry([f[0].raw(), f[1].raw()]).or_insert(g);
        }
    }
    // The old gate each new gate is, by position. `fresh_at` finds the position of a node.
    let fresh_at: HashMap<u32, usize> = fresh
        .iter()
        .enumerate()
        .map(|(i, n)| (n.raw(), i))
        .collect();
    let mut same: Vec<Option<NodeId>> = vec![None; n];
    let translate = |same: &[Option<NodeId>], l: Lit| -> Option<Lit> {
        match fresh_at.get(&l.node().raw()) {
            None => Some(l),
            Some(&i) => same[i].map(|old| Lit::new(old, l.is_compl())),
        }
    };
    for (i, a) in ag.ands.iter().enumerate() {
        let (x0, x1) = (lit_at(lit_of, a.rhs0), lit_at(lit_of, a.rhs1));
        if let (Some(t0), Some(t1)) = (translate(&same, x0), translate(&same, x1)) {
            let key = if t0 <= t1 {
                [t0.raw(), t1.raw()]
            } else {
                [t1.raw(), t0.raw()]
            };
            same[i] = old_by_ops.get(&key).copied();
        }
    }
    // The votes of the readers, and of the old outputs the gate replaces.
    let mut votes: Vec<Vec<u32>> = vec![Vec::new(); n];
    let mut roots: Vec<Vec<u32>> = vec![Vec::new(); n];
    for (&old, &new) in job.outputs.iter().zip(&ag.outputs) {
        let var = (new >> 1) as usize;
        if var > n_in && old.node().raw() != 0 {
            roots[var - 1 - n_in].push(ir.node_origin(old.node()));
        }
    }
    for i in (0..n).rev() {
        let origin = if let Some(old) = same[i] {
            ir.node_origin(old)
        } else if !roots[i].is_empty() {
            pick_origin(tree, &roots[i])
        } else {
            pick_origin(tree, &votes[i])
        };
        let a = &ag.ands[i];
        for rhs in [a.rhs0, a.rhs1] {
            let var = (rhs >> 1) as usize;
            if var > n_in {
                votes[var - 1 - n_in].push(origin);
            }
        }
        if origin != 0 {
            // A tree that names a scope the module lacks gives the module scope.
            let scopes = ir.module_scopes(job.module);
            let origin = if origin < scopes { origin } else { 0 };
            ir.set_node_origin(fresh[i], origin)?;
        }
    }
    Ok(())
}

/// Redirects the uses of each `(old, new)` pair. An output listed twice (`x` and `!x`) or a
/// replacement that is the node of another output chains, which only the calls in order give,
/// so those take the calls; independent pairs take one pass.
fn redirect(ir: &mut BitIr, pairs: &[(Lit, Lit)]) -> Result<u32, Diagnostic> {
    let mut olds = std::collections::HashSet::new();
    let independent = pairs.iter().all(|(old, _)| olds.insert(old.node()))
        && pairs.iter().all(|(_, new)| !olds.contains(&new.node()));
    if independent {
        ir.replace_uses_many(pairs)
    } else {
        pairs.iter().try_fold(0u32, |n, &(old, new)| {
            ir.replace_uses(old, new).map(|k| n + k)
        })
    }
}

/// The checks of [`splice_job_lits`] that read the module and the answer, in their order.
/// Returns the AIG re-encoded when it was not in binary order.
fn checked(ir: &BitIr, job: &JobSpec, aig: &Aig) -> Result<Option<Aig>, Diagnostic> {
    validate(ir, job)?;
    if aig.inputs.len() != job.inputs.len() || aig.outputs.len() != job.outputs.len() {
        return Err(shape(format!(
            "the job has {} inputs and {} outputs, the AIG has {} and {}",
            job.inputs.len(),
            job.outputs.len(),
            aig.inputs.len(),
            aig.outputs.len()
        )));
    }
    if !aig.latches.is_empty()
        || !aig.bad.is_empty()
        || !aig.constraints.is_empty()
        || !aig.justice.is_empty()
        || !aig.fairness.is_empty()
    {
        return Err(shape(
            "the AIG has a latch, bad state, constraint, justice or fairness item",
        ));
    }
    let owned = if aig.is_binary_order() {
        None
    } else {
        let o = aig.reencode();
        if !o.is_binary_order() {
            return Err(shape("the AIG has a cycle among its ANDs"));
        }
        Some(o)
    };
    let ag = owned.as_ref().unwrap_or(aig);
    let max = 2 * u64::from(ag.max_var) + 1;
    if let Some(&l) = ag.outputs.iter().find(|&&l| u64::from(l) > max) {
        return Err(shape(format!(
            "the AIG output {l} is of an undefined variable"
        )));
    }
    // An output literal that is a cut point is not logic and cannot be rewired: the AIG must
    // hand back the very literal.
    let n_in = job.inputs.len();
    for (k, (&old, &new)) in job.outputs.iter().zip(&ag.outputs).enumerate() {
        if !is_cut_point(ir, old.node()) {
            continue;
        }
        let var = (new >> 1) as usize;
        let base = match var {
            0 => Some(Lit::FALSE),
            v if v <= n_in => Some(job.inputs[v - 1]),
            _ => None,
        };
        let same = base.is_some_and(|b| (if new & 1 == 1 { b.not() } else { b }) == old);
        if !same {
            return Err(shape(format!(
                "output {k} of the job is the cut point {old:?}, but the AIG returns another function for it"
            )));
        }
    }
    Ok(owned)
}

/// Replaces the logic of a job by an AIG of the same shape.
///
/// The AIG's inputs stand for the job's input literals and its outputs for the job's output
/// literals, by position. The AND gates become `and` nodes of the job's module with the
/// job's region tag. Every use of an output literal is redirected, as by [`BitIr::replace_uses`]
/// in output order (in one pass, [`BitIr::replace_uses_many`], when no output node is listed
/// twice and no replacement is another output's node). A refused redirect removes the new nodes
/// again. An output literal that is a cut point (an input, the output of a
/// sequential element, cell or instance, or the constant) must come back as the same
/// literal, and then nothing is redirected, so a sequential element, cell, instance or
/// tri-state node is never changed. Then the old logic that
/// nothing reads is removed, and so are new nodes that nothing reads. An AIG that is not in
/// binary order is re-encoded first.
///
/// # Errors
/// `BIT0406` as [`export_job`] for a job whose literals are not valid. `BIT0401` when the AIG has another number of inputs or outputs than the job, a latch or a
/// property, a cycle, an output literal of an undefined variable, or another function for an output
/// literal that is a cut point; the module is then
/// unchanged. Other errors come from the edits (`BIT0002` at the node limit, `BIT0101` for a
/// literal that is not valid) and leave the module as far as they got.
pub fn splice_job(ir: &mut BitIr, job: &JobSpec, aig: &Aig) -> Result<SpliceStats, Diagnostic> {
    splice_job_scoped(ir, job, aig, &FlatScopes)
}

/// [`splice_job`] with the scope tree of the module, which decides ties between origins.
///
/// Every new gate gets an origin (see [`BitIr::node_origin`]), in this order. A gate with the
/// operands of an old gate of the job's logic (the same literals, compared through the gates
/// already matched) is that gate again and keeps its origin, so an answer that changes nothing
/// moves no origin. Otherwise an output gate takes the origin of the old output it replaces.
/// Any other gate takes the origin that most of its readers took, one vote per reader,
/// counted in one backward pass over the new gates. This approximates the majority root of the
/// cones that hold the gate (a gate that reconverges counts once for each reader, not once
/// for each cone), so that the cost stays linear. A tie goes to the lowest
/// common ancestor of the tied origins in `tree`, then to the lower scope row
/// ([`pick_origin`]). A gate nothing reads is removed anyway and keeps 0. The work is linear
/// in the new and old gates of the job.
///
/// # Errors
/// As [`splice_job`].
pub fn splice_job_scoped(
    ir: &mut BitIr,
    job: &JobSpec,
    aig: &Aig,
    tree: &dyn ScopeTree,
) -> Result<SpliceStats, Diagnostic> {
    splice_job_lits(ir, job, aig, tree).map(|(stats, _)| stats)
}

/// [`splice_job_scoped`] that also returns, for each output of the job in order, the literal
/// that now stands for it: the new logic, or the old literal when the answer returned it.
/// A later splice of a job that produces an input of this job can redirect that literal again
/// when it is an input of the job.
///
/// # Errors
/// As [`splice_job`].
#[allow(
    clippy::too_many_lines,
    reason = "one function so that a failed step can undo it"
)]
pub fn splice_job_lits(
    ir: &mut BitIr,
    job: &JobSpec,
    aig: &Aig,
    tree: &dyn ScopeTree,
) -> Result<(SpliceStats, Vec<Lit>), Diagnostic> {
    let owned = checked(ir, job, aig)?;
    let ag = owned.as_ref().unwrap_or(aig);
    let module = job.module;
    let old_cone = cone(ir, module, &job.outputs, &job.inputs);
    // The IR literal of each AIG variable.
    let mut lit_of: Vec<Lit> = Vec::with_capacity(1 + ag.inputs.len() + ag.ands.len());
    lit_of.push(Lit::FALSE);
    lit_of.extend(job.inputs.iter().copied());
    let mut fresh: Vec<NodeId> = Vec::with_capacity(ag.ands.len());
    for a in &ag.ands {
        let (x0, x1) = (lit_at(&lit_of, a.rhs0), lit_at(&lit_of, a.rhs1));
        match ir.and(module, x0, x1, job.region) {
            Ok(l) => {
                fresh.push(l.node());
                lit_of.push(l);
            }
            Err(diag) => {
                kill_unused(ir, &fresh)?;
                return Err(diag);
            }
        }
    }
    if let Err(diag) = carry_origins(ir, job, ag, &old_cone, &fresh, &lit_of, tree) {
        kill_unused(ir, &fresh)?;
        return Err(diag);
    }
    let mut stats = SpliceStats::default();
    let pairs: Vec<(Lit, Lit)> = job
        .outputs
        .iter()
        .zip(&ag.outputs)
        .map(|(&old, &new)| (old, lit_at(&lit_of, new)))
        .filter(|(old, new)| old != new)
        .collect();
    let redirected = redirect(ir, &pairs);
    match redirected {
        Ok(n) => stats.redirected += n,
        Err(diag) => {
            // The new nodes are unread now; removing them leaves the module as it was.
            kill_unused(ir, &fresh)?;
            return Err(diag);
        }
    }
    stats.removed = kill_unused(ir, &old_cone)?;
    let dropped = kill_unused(ir, &fresh)?;
    stats.added = n32(fresh.len()) - dropped;
    let lits = ag.outputs.iter().map(|&l| lit_at(&lit_of, l)).collect();
    Ok((stats, lits))
}

/// The part of a splice that reads the module as it was and builds nothing: the checks of
/// [`splice_job_lits`], the old logic of the job and the origins of the new gates. Made by
/// [`prepare_splice`] for many jobs in parallel; [`splice_prepared`] then applies it in job
/// order with edits that cost by the job.
#[derive(Clone, Debug)]
pub struct Prepared {
    /// The AIG in binary order, when the answer was not.
    reencoded: Option<Aig>,
    /// The old logic of the job, children before users, with the operands it had.
    cone: Vec<(NodeId, [u32; 2])>,
    /// The origin of each new gate, by position (0 is the module scope).
    origins: Vec<u32>,
}

impl Prepared {
    /// The nodes whose readers the splice needs: the inputs, the outputs and the old logic
    /// of the job. Build the [`UseIndex`] of a batch of jobs over the union of these.
    #[must_use]
    pub fn tracked(&self, job: &JobSpec) -> Vec<NodeId> {
        // Inputs are not listed: a node's readers are read only when the node is replaced
        // (an output) or killed (old logic or a new gate), and a job's input that another job
        // replaces is that job's output.
        let mut v: Vec<NodeId> = job.outputs.iter().map(|l| l.node()).collect();
        v.extend(self.cone.iter().map(|c| c.0));
        v
    }
}

/// The nodes [`Prepared::tracked`] lists for a job, found without the checks and the
/// origins: the outputs and the old logic of the job. It reads only the module, so jobs can
/// run in parallel, and it holds a node id per node, not the prepared state of the job. A job
/// that [`prepare_splice`] refuses is listed too, which only tracks more nodes.
#[must_use]
pub fn tracked_nodes(ir: &BitIr, job: &JobSpec) -> Vec<NodeId> {
    let mut v: Vec<NodeId> = job.outputs.iter().map(|l| l.node()).collect();
    v.extend(cone(ir, job.module, &job.outputs, &job.inputs));
    v
}

/// The origins of the new gates of `ag`, by position, by the rule of [`splice_job_scoped`];
/// the same answers as `carry_origins`, but in terms of positions, so that no new node need
/// exist yet.
fn plan_origins(
    ir: &BitIr,
    job: &JobSpec,
    ag: &Aig,
    old_cone: &[NodeId],
    tree: &dyn ScopeTree,
) -> Vec<u32> {
    let n_in = job.inputs.len();
    let n = ag.ands.len();
    let mut old_by_ops: HashMap<[u32; 2], NodeId> = HashMap::with_capacity(old_cone.len());
    for &g in old_cone {
        if ir.node_kind(g) == NodeKind::And {
            let f = ir.fanins(g);
            old_by_ops.entry([f[0].raw(), f[1].raw()]).or_insert(g);
        }
    }
    let mut same: Vec<Option<NodeId>> = vec![None; n];
    // The literal of an AIG literal in terms of the old gates, when the gate is one of them.
    let translate = |same: &[Option<NodeId>], x: u32| -> Option<Lit> {
        let var = (x >> 1) as usize;
        let base = if var == 0 {
            Lit::FALSE
        } else if var <= n_in {
            job.inputs[var - 1]
        } else {
            Lit::new(same[var - 1 - n_in]?, false)
        };
        Some(if x & 1 == 1 { base.not() } else { base })
    };
    for (i, a) in ag.ands.iter().enumerate() {
        if let (Some(t0), Some(t1)) = (translate(&same, a.rhs0), translate(&same, a.rhs1)) {
            let key = if t0 <= t1 {
                [t0.raw(), t1.raw()]
            } else {
                [t1.raw(), t0.raw()]
            };
            same[i] = old_by_ops.get(&key).copied();
        }
    }
    let mut votes: Vec<Vec<u32>> = vec![Vec::new(); n];
    let mut roots: Vec<Vec<u32>> = vec![Vec::new(); n];
    for (&old, &new) in job.outputs.iter().zip(&ag.outputs) {
        let var = (new >> 1) as usize;
        if var > n_in && old.node().raw() != 0 {
            roots[var - 1 - n_in].push(ir.node_origin(old.node()));
        }
    }
    let scopes = ir.module_scopes(job.module);
    let mut out = vec![0u32; n];
    for i in (0..n).rev() {
        let origin = if let Some(old) = same[i] {
            ir.node_origin(old)
        } else if !roots[i].is_empty() {
            pick_origin(tree, &roots[i])
        } else {
            pick_origin(tree, &votes[i])
        };
        let a = &ag.ands[i];
        for rhs in [a.rhs0, a.rhs1] {
            let var = (rhs >> 1) as usize;
            if var > n_in {
                votes[var - 1 - n_in].push(origin);
            }
        }
        // A tree that names a scope the module lacks gives the module scope.
        out[i] = if origin < scopes { origin } else { 0 };
    }
    out
}

/// Reads the module and the answer of a job and returns what [`splice_prepared`] needs, or
/// `None` when the splice would be refused (the splice then reports the error itself).
/// Reads only; any number of jobs can be prepared in parallel against the same module.
#[must_use]
pub fn prepare_splice(
    ir: &BitIr,
    job: &JobSpec,
    aig: &Aig,
    tree: &dyn ScopeTree,
) -> Option<Prepared> {
    let reencoded = checked(ir, job, aig).ok()?;
    let ag = reencoded.as_ref().unwrap_or(aig);
    let old_cone = cone(ir, job.module, &job.outputs, &job.inputs);
    let origins = plan_origins(ir, job, ag, &old_cone, tree);
    let cone = old_cone
        .iter()
        .map(|&g| {
            let f = ir.fanins(g);
            (g, [f[0].raw(), f[1].raw()])
        })
        .collect();
    Some(Prepared {
        reencoded,
        cone,
        origins,
    })
}

/// Whether the module still is as [`prepare_splice`] saw it where the splice reads it: the
/// inputs and outputs are live, the old logic is live with its operands, and the index
/// tracks what the splice edits. The cost follows the job.
fn still_valid(ir: &BitIr, idx: &UseIndex, job: &JobSpec, prep: &Prepared) -> bool {
    let live = |n: NodeId| n.raw() < ir.node_count() && ir.is_alive(n);
    job.inputs.iter().all(|l| live(l.node()))
        && job
            .outputs
            .iter()
            .all(|l| l.node().raw() == 0 || (live(l.node()) && idx.is_tracked(l.node())))
        && prep.cone.iter().all(|&(g, ops)| {
            live(g) && idx.is_tracked(g) && {
                let f = ir.fanins(g);
                [f[0].raw(), f[1].raw()] == ops
            }
        })
}

/// [`splice_job_lits`] for a job that was prepared, with edits that cost by the job and its
/// readers: the readers come from `idx` (built over [`Prepared::tracked`] of the batch and
/// kept true by every call), so no scan of the design is made. The module, the stats and the
/// literals are those of [`splice_job_lits`] on the same module for the jobs of one pass (jobs
/// that never make a loop through logic, as the job cutter guarantees); the loop check of
/// `validate` is made by [`prepare_splice`] on the module before the batch only.
///
/// The prepared state is a view of the module before the batch. When an earlier splice of the
/// batch changed something the job reads (checked by `still_valid`), or `prep` is `None`,
/// the call is [`splice_job_lits`] itself followed by a new scan of `idx`, which costs a
/// pass over the design; the last item of the result says so.
///
/// # Errors
/// As [`splice_job_lits`].
#[allow(
    clippy::too_many_lines,
    reason = "one function so that a failed step can undo it"
)]
pub fn splice_prepared(
    ir: &mut BitIr,
    idx: &mut UseIndex,
    job: &JobSpec,
    aig: &Aig,
    prep: Option<&Prepared>,
    tree: &dyn ScopeTree,
) -> Result<(SpliceStats, Vec<Lit>, bool), Diagnostic> {
    let Some(prep) = prep.filter(|p| still_valid(ir, idx, job, p)) else {
        let (stats, lits) = splice_job_lits(ir, job, aig, tree)?;
        idx.rescan(ir);
        return Ok((stats, lits, true));
    };
    let ag = prep.reencoded.as_ref().unwrap_or(aig);
    let module = job.module;
    let old_cone: Vec<NodeId> = prep.cone.iter().map(|c| c.0).collect();
    let mut lit_of: Vec<Lit> = Vec::with_capacity(1 + ag.inputs.len() + ag.ands.len());
    lit_of.push(Lit::FALSE);
    lit_of.extend(job.inputs.iter().copied());
    let mut fresh: Vec<NodeId> = Vec::with_capacity(ag.ands.len());
    for a in &ag.ands {
        let (x0, x1) = (lit_at(&lit_of, a.rhs0), lit_at(&lit_of, a.rhs1));
        match ir.and_indexed(idx, module, x0, x1, job.region) {
            Ok(l) => {
                fresh.push(l.node());
                lit_of.push(l);
            }
            Err(diag) => {
                ir.kill_unused_gates_indexed(idx, &fresh)?;
                return Err(diag);
            }
        }
    }
    for (&g, &origin) in fresh.iter().zip(&prep.origins) {
        if origin != 0
            && let Err(diag) = ir.set_node_origin(g, origin)
        {
            ir.kill_unused_gates_indexed(idx, &fresh)?;
            return Err(diag);
        }
    }
    let mut stats = SpliceStats::default();
    let pairs: Vec<(Lit, Lit)> = job
        .outputs
        .iter()
        .zip(&ag.outputs)
        .map(|(&old, &new)| (old, lit_at(&lit_of, new)))
        .filter(|(old, new)| old != new)
        .collect();
    match redirect_indexed(ir, idx, &pairs) {
        Ok(n) => stats.redirected += n,
        Err(diag) => {
            ir.kill_unused_gates_indexed(idx, &fresh)?;
            return Err(diag);
        }
    }
    stats.removed = ir.kill_unused_gates_indexed(idx, &old_cone)?;
    let dropped = ir.kill_unused_gates_indexed(idx, &fresh)?;
    stats.added = n32(fresh.len()) - dropped;
    let lits = ag.outputs.iter().map(|&l| lit_at(&lit_of, l)).collect();
    Ok((stats, lits, false))
}

/// [`redirect`] with the readers from the index.
fn redirect_indexed(
    ir: &mut BitIr,
    idx: &mut UseIndex,
    pairs: &[(Lit, Lit)],
) -> Result<u32, Diagnostic> {
    let mut olds = std::collections::HashSet::new();
    let independent = pairs.iter().all(|(old, _)| olds.insert(old.node()))
        && pairs.iter().all(|(_, new)| !olds.contains(&new.node()));
    if independent {
        ir.replace_uses_many_indexed(idx, pairs)
    } else {
        pairs.iter().try_fold(0u32, |n, &(old, new)| {
            ir.replace_uses_many_indexed(idx, &[(old, new)])
                .map(|k| n + k)
        })
    }
}
