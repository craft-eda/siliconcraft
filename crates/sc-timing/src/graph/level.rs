//! Levels by counting in-degrees (A. B. Kahn, "Topological sorting of large networks", CACM
//! 5(11):558-562, 1962, doi 10.1145/368996.369025), a wave at a time in parallel
//! (`craft_kernel::levels`).
//!
//! The level of a vertex is the length of the longest path of counting arcs that ends at it. A
//! vertex without a counting arc in has level 0. An arc counts unless it is a check, is cut
//! (clock to output of a register, data to output of a latch) or is disabled (a broken loop),
//! so the counting arcs form a DAG once loops are broken.

use craft_api::diag::Diagnostic;
use craft_db::Csr;
use craft_kernel::{Job, Levels, compact, csr_from_pairs, map_range};

use super::{ArcKind, ArcTable};
use crate::build::checkpoint;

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
    let list = compact(arcs.len(), |a| counts(arcs, a));
    let pairs = map_range(list.len(), |i| (arcs.from[list[i] as usize], list[i]));
    checkpoint(Some(job), "graph.counting.csr.before")?;
    let csr = csr_from_pairs(n, &pairs)?;
    checkpoint(Some(job), "graph.counting.csr.after")?;
    Ok(csr)
}

/// The levels of the `n` vertices over the counting arcs `out` of `arcs`. A vertex on or behind
/// a cycle has none. The caller charges the waves, at a serial point.
pub(super) fn level_waves(
    n: usize,
    arcs: &ArcTable,
    out: &Csr<u32>,
    job: &Job,
) -> Result<Levels, Diagnostic> {
    craft_kernel::levels(n, &targets(arcs, out), || {
        checkpoint(Some(job), "graph.level.wave")
    })
}

/// The target vertices of the arcs in the rows of `out`, row by row.
fn targets(arcs: &ArcTable, out: &Csr<u32>) -> Csr<u32> {
    Csr {
        offsets: out.offsets.clone(),
        items: map_range(out.items.len(), |k| arcs.to[out.items[k] as usize]),
    }
}

/// Whether each of the `n` vertices can reach a cycle of the counting arcs `out`: the vertices a
/// count of the levels backward leaves without a level.
pub(super) fn reaches_cycle(
    n: usize,
    arcs: &ArcTable,
    out: &Csr<u32>,
    job: &Job,
) -> Result<Vec<bool>, Diagnostic> {
    let pairs = map_range(out.items.len(), |k| {
        let a = out.items[k] as usize;
        (arcs.to[a], arcs.from[a])
    });
    let pred = csr_from_pairs(n, &pairs)?;
    let back = craft_kernel::levels(n, &pred, || checkpoint(Some(job), "graph.level.back"))?;
    Ok(map_range(n, |v| back.level[v] == u32::MAX))
}
