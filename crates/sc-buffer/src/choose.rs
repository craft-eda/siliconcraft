//! The choice of a buffer for a cluster.
//!
//! Our rule: the buffer with the smallest area (ties: the lower cell ID) whose stage, at the
//! centroid of the cluster, keeps the load, the worst slew and the fanout within `limit_share`
//! times the limits. The gain target `opt.fanout_gain` (that of \[@rezvani03\]) does not enter
//! the choice: it sets the size of the clusters, and a load per input capacitance bound on the
//! choice would force every full cluster onto the largest buffer. When none meets the limits,
//! the largest allowed buffer.

use sc_api::diag::Diagnostic;
use sc_core::geom::Point;

use crate::cluster::Cx;
use crate::stage::{BufferCell, StageSink};

/// The buffers ordered by area, then cell ID: the order the choice tries them in.
#[must_use]
pub fn by_area(buffers: &[BufferCell]) -> Vec<usize> {
    let mut o: Vec<usize> = (0..buffers.len()).collect();
    o.sort_by(|&a, &b| {
        buffers[a]
            .area_um2
            .total_cmp(&buffers[b].area_um2)
            .then(buffers[a].cell.raw().cmp(&buffers[b].cell.raw()))
    });
    o
}

/// The largest allowed buffer: the largest capacitance limit, then the largest input
/// capacitance, then the lower cell ID. An absent limit counts as the largest.
#[must_use]
pub fn largest(buffers: &[BufferCell]) -> usize {
    let mut best = 0;
    for (i, b) in buffers.iter().enumerate().skip(1) {
        let cur = &buffers[best];
        let key = |x: &BufferCell| (x.out_max_cap, x.in_cap_ff);
        let (a, c) = (key(b), key(cur));
        let better = a.0.total_cmp(&c.0).then(a.1.total_cmp(&c.1));
        if better.is_gt() || (better.is_eq() && b.cell.raw() < cur.cell.raw()) {
            best = i;
        }
    }
    best
}

/// A stage to serve: where its buffer sits, its sinks, their fanout load and the smallest
/// transition limit of the sinks.
pub struct Stage<'a> {
    /// The place of the buffer.
    pub at: Point,
    /// The sinks.
    pub sinks: &'a [StageSink],
    /// The sum of the fanout loads of the sinks.
    pub fanout: f64,
    /// The smallest transition limit of the sinks in ps.
    pub min_trans: f64,
}

/// The index in `buffers` of the buffer for `st`; `order` is [`by_area`] and `largest` the
/// fallback.
///
/// # Errors
/// What the stage model reports.
pub fn pick(
    cx: &Cx<'_>,
    buffers: &[BufferCell],
    order: &[usize],
    largest: usize,
    st: &Stage<'_>,
) -> Result<usize, Diagnostic> {
    let cap: f64 = st.sinks.iter().map(|s| s.cap_ff).sum();
    for &i in order {
        let b = &buffers[i];
        // The gain target sizes the clusters (the stage of the largest buffer, `Cx::cut`); the
        // choice is by the limits alone, so a stage of any load within them gets the least area.
        let cap_lim = cx.knobs.share * b.out_max_cap;
        let fo_lim = cx.knobs.share * b.out_max_fanout.min(cx.knobs.max_fanout);
        if cap > cap_lim || st.fanout > fo_lim {
            continue;
        }
        let est = cx
            .model
            .estimate(b.cell, b.out_at(st.at), st.sinks, cx.in_slew(b))?;
        if est.load_ff <= cap_lim
            && est.worst_slew_ps <= cx.knobs.share * b.out_max_trans.min(st.min_trans)
        {
            return Ok(i);
        }
    }
    Ok(largest)
}

/// The largest allowed buffer of `buffers` (see [`largest`]), `None` for an empty list.
#[must_use]
pub fn largest_of(buffers: &[BufferCell]) -> Option<&BufferCell> {
    (!buffers.is_empty()).then(|| &buffers[largest(buffers)])
}
