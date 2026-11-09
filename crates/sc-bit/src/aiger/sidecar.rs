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
use crate::ir::BitIr;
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
    let owned;
    let ag = if aig.is_binary_order() {
        aig
    } else {
        owned = aig.reencode();
        if !owned.is_binary_order() {
            return Err(shape("the AIG has a cycle among its ANDs"));
        }
        &owned
    };
    let module = job.module;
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
