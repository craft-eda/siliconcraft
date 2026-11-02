//! Tie-cell constants (minimal): a net tied to 0 or 1, or driven by a tie cell, is a constant.
//!
//! The graph disables the arcs of such a net (`Graph::build`, the arc enable of scenario 0),
//! so the net and its sinks have no arrival, and an endpoint that only constant nets reach is
//! not timed (`TIM0275`). Constants are not propagated through logic: a gate with one constant
//! input and one timed input is timed through the other (case analysis is #127).

use crate::cons::clocks::ClockNet;
use crate::graph::{ArcKind, Graph, NONE};
use crate::types::VertexId;

/// Whether only constant nets reach each vertex: it is a sink of a constant net (tied, or
/// driven by a tie cell, whose arcs are disabled), or it has fan-in arcs and every one of them
/// is a timed arc from such a vertex. Clock pins and the arcs that start paths (clock to
/// output, latch data to output) never count: they launch. Vertices are visited level by
/// level, so the start of a timed arc is computed first.
pub(crate) fn tied_vertices(graph: &Graph, clk: &ClockNet) -> Vec<bool> {
    let nv = graph.vertices();
    let mut tied = vec![false; nv];
    for n in 0..graph.nets.tie.len() {
        if graph.nets.tie[n] {
            for &s in graph.nets.sinks.row(n) {
                tied[s as usize] = true;
            }
        }
    }
    for v in (0..graph.levels()).flat_map(|l| graph.level_verts(l)) {
        let v = v as usize;
        if tied[v] || clk.is_member(VertexId(u32::try_from(v).unwrap_or(NONE))) {
            continue;
        }
        let mut any = false;
        let mut all = true;
        for &a in graph.fanin.row(v) {
            let ai = a.0 as usize;
            if matches!(graph.arcs.kind[ai], ArcKind::Check(_)) {
                continue;
            }
            any = true;
            let from = graph.arcs.from[ai] as usize;
            if graph.arcs.disabled[ai]
                || graph.arcs.cut[ai]
                || graph.vlevel[from] >= graph.vlevel[v]
                || !tied[from]
            {
                all = false;
            }
        }
        tied[v] = any && all;
    }
    for (v, t) in tied.iter_mut().enumerate() {
        if clk.is_member(VertexId(u32::try_from(v).unwrap_or(NONE))) {
            *t = false;
        }
    }
    tied
}
