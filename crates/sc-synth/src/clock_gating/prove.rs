//! One relation query of the self-check of the clock gate pass.
//!
//! The query is the one of the hold prover (`hold::prove`): the cone of the two literals of the
//! relation is copied into a scratch Bit IR with every leaf (port, register, cell output, gate
//! output) a free input, and the function that must be 0 (`a ^ b` for an equality, `a & !b` for an
//! implication) is compared with the constant 0 by `check_comb`. Every query has a fresh solver
//! and the budget it is given, so its answer depends on the query alone, not on the other queries
//! or on the threads.
//!
//! Memory: one scratch circuit (the cone of the two literals), the cut of it and one solver per
//! query in flight, so threads times the largest pair cone.

use std::collections::{BTreeMap, BTreeSet};

use sc_api::diag::Diagnostic;
use sc_bit::{BitIr, Lit, NodeId, NodeKind};
use sc_check::{CheckOpts, CutPoint, OutStatus, check_comb, comb_cut, id_key, pair};
use sc_kernel::Job;
use sc_sat::BatSolver;

use super::record::{RelKind, Relation};
use crate::codes::SYN1211;
use crate::seq_constprop::prove::{Cone, konst};

/// The answer to one query.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Verdict {
    /// The relation holds for every value of the free signals.
    Holds,
    /// It does not; the text says why, and `cex` gives a value to each leaf of the cone that the
    /// counterexample reads (in node order of the leaf list of the copy).
    Refuted {
        why: String,
        cex: Vec<(NodeId, bool)>,
    },
    /// The solver used its budget without an answer.
    Undecided,
    /// The cone of the relation is on a loop through logic.
    Loop,
}

/// The number of nodes in the cone of the two literals of `rel` (the leaves count), to order
/// the queries by cost. The cost is only a sort key.
pub(crate) fn cone_cost(ir: &BitIr, rel: &Relation) -> u64 {
    let mut seen: BTreeSet<NodeId> = BTreeSet::new();
    let mut stack = vec![rel.a.node(), rel.b.node()];
    while let Some(n) = stack.pop() {
        if !seen.insert(n) {
            continue;
        }
        if matches!(ir.node_kind(n), NodeKind::And | NodeKind::Xor) {
            stack.extend(ir.fanins(n).map(Lit::node));
        }
    }
    seen.len() as u64
}

/// Whether `rel` holds over the cone of its two literals in `ir`, registers and ports free:
/// `a & !b` (implication) or `a ^ b` (equality) against 0, with a fresh solver and the budget of
/// `opts`. The second value is the number of output queries asked (one per call, which is not
/// a count of solver calls).
///
/// # Errors
/// `SYN0912` for a cone on a loop through logic (the caller maps it to its own reason), `SYN1211`
/// when the check gives no answer for the output, and the errors of the check and of the Bit IR
/// edits.
pub(crate) fn prove(
    ir: &BitIr,
    rel: &Relation,
    opts: &CheckOpts,
    job: &Job,
) -> Result<(Verdict, u64), Diagnostic> {
    let sub = BTreeMap::new();
    let mut cone = Cone::new(ir, &sub);
    let left = cone.lit(rel.a)?;
    let right = cone.lit(rel.b)?;
    let module = cone.m;
    let bad = match rel.kind {
        RelKind::Equal => cone.out.xor(module, left, right, None)?,
        RelKind::Implies => cone.out.and(module, left, right.not(), None)?,
    };
    let leaf_nodes = std::mem::take(&mut cone.leaf_nodes);
    let mut scratch = cone.out;
    scratch.add_output(module, "o", 0, bad)?;
    let mut zero = BitIr::new();
    let mz = zero.add_module("q");
    for k in 0..cone.leaves {
        zero.add_input(mz, "i", k)?;
    }
    zero.add_output(mz, "o", 0, konst(false))?;
    let pairs = pair(
        &comb_cut(&scratch, module),
        &comb_cut(&zero, mz),
        &id_key(&scratch),
        &id_key(&zero),
    )?;
    let rep = check_comb(
        (&scratch, module),
        (&zero, mz),
        &pairs,
        opts,
        &mut BatSolver::new(),
        job,
    )?;
    let verdict = match rep.outputs.first().map(|o| &o.1) {
        Some(OutStatus::Equal) => Verdict::Holds,
        Some(OutStatus::Differs(cex)) => Verdict::Refuted {
            why: format!("a counterexample over {} free signals", cex.len()),
            cex: cex
                .iter()
                .filter_map(|&(point, v)| match point {
                    CutPoint::Port { bit, .. } => leaf_nodes.get(bit as usize).map(|&n| (n, v)),
                    _ => None,
                })
                .collect(),
        },
        Some(OutStatus::Undecided) => Verdict::Undecided,
        None => {
            return Err(Diagnostic::new(
                SYN1211,
                "pass clock_gate: the re-proof of a relation gave no answer for its output",
            ));
        }
    };
    Ok((verdict, u64::from(rep.asked)))
}
