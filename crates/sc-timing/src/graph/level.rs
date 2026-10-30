//! Levels by counting in-degrees (A. B. Kahn, "Topological sorting of large networks", CACM
//! 5(11):558-562, 1962, doi 10.1145/368996.369025).
//!
//! The level of a vertex is the length of the longest path of counting arcs that ends at it. A
//! vertex without a counting arc in has level 0. An arc counts unless it is a check, is cut
//! (clock to output of a register, data to output of a latch) or is disabled (a broken loop),
//! so the counting arcs form a DAG once loops are broken.

use sc_api::diag::Diagnostic;
use sc_db::Csr;
use sc_kernel::{Job, csr_from_pairs};

use super::{ArcKind, ArcTable};
use crate::build::checkpoint;
use crate::codes::INVARIANT;

/// Whether arc `a` takes part in the levels.
pub(super) fn counts(arcs: &ArcTable, a: usize) -> bool {
    !arcs.cut[a] && !arcs.disabled[a] && !matches!(arcs.kind[a], ArcKind::Check(_))
}

/// The arcs that count, by their start vertex, in arc order.
pub(super) fn counting_fanout(
    n: usize,
    arcs: &ArcTable,
    job: &Job,
) -> Result<Csr<u32>, Diagnostic> {
    checkpoint(Some(job), "graph.counting.entry")?;
    let mut pairs = Vec::new();
    for a in 0..arcs.len() {
        checkpoint(Some(job), "graph.counting.arc")?;
        if counts(arcs, a) {
            pairs.push((arcs.from[a], u32::try_from(a).unwrap_or(u32::MAX)));
        }
    }
    checkpoint(Some(job), "graph.counting.csr.before")?;
    let csr = csr_from_pairs(n, &pairs)?;
    checkpoint(Some(job), "graph.counting.csr.after")?;
    Ok(csr)
}

/// The level of each of `n` vertices.
///
/// One charge of the job per level, with the number of vertices in it.
///
/// # Errors
/// `TIM0001` when the counting arcs have a cycle, which loop breaking rules out.
/// `KRN0002` or `KRN0003` from the job.
pub(super) fn levelise(n: usize, arcs: &ArcTable, job: &Job) -> Result<Vec<u32>, Diagnostic> {
    let out = counting_fanout(n, arcs, job)?;
    let mut indeg = vec![0_u32; n];
    for a in 0..arcs.len() {
        checkpoint(Some(job), "graph.level.indegree")?;
        if counts(arcs, a) {
            indeg[arcs.to[a] as usize] += 1;
        }
    }
    let mut level = vec![0_u32; n];
    let mut wave = Vec::new();
    for (v, &degree) in indeg.iter().enumerate() {
        checkpoint(Some(job), "graph.level.initial")?;
        if degree == 0 {
            wave.push(u32::try_from(v).unwrap_or(u32::MAX));
        }
    }
    let mut done = 0_usize;
    let mut l = 0_u32;
    while !wave.is_empty() {
        job.charge(wave.len() as u64)?;
        done += wave.len();
        let mut next = Vec::new();
        for &v in &wave {
            checkpoint(Some(job), "graph.level.vertex")?;
            for &a in out.row(v as usize) {
                checkpoint(Some(job), "graph.level.arc")?;
                let w = arcs.to[a as usize] as usize;
                level[w] = level[w].max(l + 1);
                indeg[w] -= 1;
                if indeg[w] == 0 {
                    next.push(u32::try_from(w).unwrap_or(u32::MAX));
                }
            }
        }
        wave = next;
        l += 1;
    }
    if done != n {
        return Err(Diagnostic::new(
            INVARIANT,
            format!("{} vertices are on a cycle after loop breaking", n - done),
        ));
    }
    Ok(level)
}
