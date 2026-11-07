//! The slews of the design-rule check: the late slew of every pin from every source, whether or
//! not a launch reaches it.
//!
//! The forward pass gives a pin a slew only when a source of the timer starts there or before
//! it: a clock pin, an input port with an input delay, the clock-to-output arc of a clocked
//! register. A slew needs no arrival: it follows from the transition at the input of each arc
//! and the load of its output. So the check takes the slews of the timer and adds what the
//! sources that no launch reaches give: input ports without an input delay (their driving cell
//! at the port load, their `set_input_transition`, or the default 0 of `TIM0209`), and the
//! clock-to-output and data-to-output arcs of registers and latches whose output has no slew in
//! the timer or whose clock or data pin has such a slew. At a pin where both meet the larger slew
//! stays (the late merge of the forward pass). The timer's own values (arrivals, slews, arc
//! delays) are not touched, so its timing does not change; these slews live in the result of
//! [`untimed_slews`] only.
//!
//! The work follows the changed pins. The first sweep starts at the pins with no late slew in
//! the timer on an edge; a pin whose check slew changes puts the pins its net and combinational
//! arcs reach on the work list of their level, so a sweep runs level by level over the forward
//! cone of its start pins and stops early where the bits stay. The arcs evaluated are those of
//! the forward pass, through the same functions (`port_start`, `net_eval`, `eval_cell`). A cut
//! arc (clock-to-output, latch data-to-output) is not levelled, so its input may come later in a
//! sweep: such an arc counts when its input's check slew is not the timer's or its output has no
//! slew in the timer, and the outputs of the cut arcs whose input changed start the next sweep.
//! A recomputed pin starts from its check slew, so the slews only grow. The sweeps stop when no
//! cut arc input changed, or after the number of cut arcs plus two sweeps; the pins then still
//! to recompute are counted ([`Untimed::unsettled`]).
//!
//! Memory: the check slews (16 bytes per vertex), the work list of a sweep and the extras (wire
//! fallbacks, clamped queries) of the pins that have some; the timer's slews are read in place.
//! The pins of one level of a work list run in parallel (`for_chunks_mut`, each reading lower
//! levels and the cut arc inputs as they were before the level), so the result does not depend on
//! the thread count. The serial parts are the scan for the start pins, the copy of the timer's
//! slews being parallel, and the placement of each level's results, in proportion to the vertices
//! and to the work.

use std::collections::{BTreeMap, BTreeSet};

use sc_db::library::ArcKind as LibArcKind;
use sc_kernel::for_chunks_mut;

use super::fwd::{eval_cell, ideal_arc, net_eval, port_start};
use super::{Env, VOut, merge_into, out_edges};
use crate::graph::{ArcKind, NONE, Values};
use crate::types::{El, Rf, VertexId};
use crate::wire::Fallback;

/// The wire fallbacks of one pin: the kind, the net and the residual of a solve.
type Fallbacks = Vec<(Fallback, u32, Option<f64>)>;

/// The slews of the design-rule check.
#[derive(Clone, Debug, Default)]
pub struct Untimed {
    /// The late slew of each vertex by edge (`Rf` index): the timer's slew, or the larger
    /// slew a source no launch reaches gives; NaN where no source reaches the pin.
    pub slew: Vec<[f64; 2]>,
    /// The fallbacks of the wire model found by evaluations the timer did not make (an input
    /// slew that is not the timer's, or an output the timer has no slew at), by pin in vertex
    /// order.
    pub fallbacks: Vec<(Fallback, u32, Option<f64>)>,
    /// The estimate queries outside the fit range among those evaluations (`TIM0303`).
    pub clamped: u64,
    /// The pins still to recompute when the sweeps stopped at their limit: their slews may be
    /// below the settled ones. 0 when the sweeps settled.
    pub unsettled: u64,
}

impl Untimed {
    /// Whether the check slew of vertex `v` for edge `rf` is not the timer's (`vals`, the values
    /// the slews were made from).
    #[must_use]
    pub fn differs(&self, vals: &Values, v: usize, rf: Rf) -> bool {
        self.slew[v][rf.idx()].to_bits() != timed(vals, v)[rf.idx()].to_bits()
    }
}

/// The late slews of the timer at vertex `v`.
fn timed(vals: &Values, v: usize) -> [f64; 2] {
    Rf::ALL.map(|rf| vals.slew[Values::slew_ix(v, El::Late, rf)])
}

/// The result of one vertex.
#[derive(Clone, Debug)]
struct VRes {
    slew: [f64; 2],
    fallbacks: Fallbacks,
    clamped: u32,
}

/// What one level of a sweep reads.
struct Sweep<'a> {
    env: &'a Env<'a>,
    vals: &'a Values,
    check: &'a [[f64; 2]],
}

impl Sweep<'_> {
    fn differs(&self, u: usize, rf: Rf) -> bool {
        self.check[u][rf.idx()].to_bits() != timed(self.vals, u)[rf.idx()].to_bits()
    }

    /// The check slew of vertex `v` from its sources and fan-in, starting from its check slew;
    /// `None` for a pin of the ideal clock network.
    #[allow(
        clippy::too_many_lines,
        clippy::many_single_char_names,
        reason = "one arm per kind of fan-in arc, as in the forward pass; u and v are the ends \
                  of an arc, g the graph, n a net, t and s the timed and the check slew"
    )]
    fn vertex(&self, v: usize) -> Option<VRes> {
        let env = self.env;
        let g = env.graph;
        let vid = VertexId(u32::try_from(v).unwrap_or(NONE));
        if env.clk.is_ideal(vid) {
            return None;
        }
        let t = timed(self.vals, v);
        let mut s = self.check[v];
        let mut scratch = VOut::new();
        let mut fallbacks = Vec::new();
        let mut clamped = 0_u32;
        // An input port: its driving cell or its input transition.
        for rf in Rf::ALL {
            if let Some((_, slew, c, _)) = port_start(env, v, El::Late, rf) {
                merge_into(El::Late, &mut s[rf.idx()], slew);
                if t[rf.idx()].is_nan() {
                    clamped += c;
                }
            }
        }
        for &a in g.fanin.row(v) {
            let ai = a.0 as usize;
            if g.arcs.disabled[ai] {
                continue;
            }
            let u = g.arcs.from[ai] as usize;
            match g.arcs.kind[ai] {
                ArcKind::Check(_) => {}
                ArcKind::Net(n) => {
                    let sinks = g.nets.sinks.row(n.0 as usize);
                    let Ok(sink) = sinks.binary_search_by_key(&g.key(vid.0), |&x| g.key(x)) else {
                        continue;
                    };
                    for rf in Rf::ALL {
                        let s_in = self.check[u][rf.idx()];
                        if !s_in.is_finite() {
                            continue;
                        }
                        let (_, slew, fb) = if ideal_arc(env, u, v) {
                            (0.0, 0.0, None)
                        } else {
                            net_eval(env, n.0, sink, u, v, El::Late, rf, s_in)
                        };
                        merge_into(El::Late, &mut s[rf.idx()], slew);
                        if let Some(f) = fb
                            && (self.differs(u, rf) || t[rf.idx()].is_nan())
                        {
                            fallbacks.push((f, n.0, None));
                        }
                    }
                }
                ArcKind::Cell(m) => {
                    let Some(rec) = env.rec(m) else { continue };
                    let cut = g.arcs.cut[ai];
                    let ins: &[Rf] = if cut {
                        match rec.kind {
                            LibArcKind::RisingEdge => &[Rf::Rise],
                            LibArcKind::FallingEdge => &[Rf::Fall],
                            LibArcKind::Combinational => &Rf::ALL,
                            _ => &[],
                        }
                    } else if env.clk.is_ideal(VertexId(u32::try_from(u).unwrap_or(NONE))) {
                        &[]
                    } else {
                        &Rf::ALL
                    };
                    let ideal = ideal_arc(env, u, v);
                    for &in_rf in ins {
                        let s_in = self.check[u][in_rf.idx()];
                        if !s_in.is_finite() {
                            continue;
                        }
                        let changed = self.differs(u, in_rf);
                        for &out_rf in out_edges(rec.sense, in_rf) {
                            // An evaluation the timer did not make: a changed input, or an
                            // output the timer has no slew at.
                            let fresh = changed || t[out_rf.idx()].is_nan();
                            // A cut arc counts only then: the timer starts its output from the
                            // launches and borrows of its own.
                            if cut && !fresh {
                                continue;
                            }
                            if ideal {
                                merge_into(El::Late, &mut s[out_rf.idx()], 0.0);
                                continue;
                            }
                            let before = scratch.fallbacks.len();
                            let Some(r) =
                                eval_cell(env, rec, v, s_in, El::Late, out_rf, &mut scratch)
                            else {
                                continue;
                            };
                            merge_into(El::Late, &mut s[out_rf.idx()], r.slew);
                            if fresh {
                                clamped += u32::from(r.clamped);
                                fallbacks.extend(scratch.fallbacks.drain(before..));
                            } else {
                                scratch.fallbacks.truncate(before);
                            }
                        }
                    }
                }
            }
        }
        Some(VRes {
            slew: s,
            fallbacks,
            clamped,
        })
    }
}

/// The slews of the design-rule check for the values `vals` of a timer whose forward pass is
/// up to date. See the module documentation.
#[must_use]
pub fn untimed_slews(env: &Env<'_>, vals: &Values, grain: usize) -> Untimed {
    let cut_arcs = (0..env.graph.arcs.len())
        .filter(|&a| env.graph.arcs.cut[a])
        .count();
    untimed_slews_within(env, vals, grain, cut_arcs.saturating_add(2))
}

/// [`untimed_slews`] with at most `most` sweeps.
pub(crate) fn untimed_slews_within(
    env: &Env<'_>,
    vals: &Values,
    grain: usize,
    most: usize,
) -> Untimed {
    let g = env.graph;
    let nv = g.vertices();
    let mut check = vec![[f64::NAN; 2]; nv];
    let mut start = vec![false; nv];
    for_chunks_mut(&mut check, grain, |at, chunk| {
        for (k, t) in chunk.iter_mut().enumerate() {
            *t = timed(vals, at + k);
        }
    });
    for_chunks_mut(&mut start, grain, |at, chunk| {
        for (k, s) in chunk.iter_mut().enumerate() {
            let v = at + k;
            *s = g.is_live(u32::try_from(v).unwrap_or(NONE))
                && timed(vals, v).iter().any(|x| x.is_nan());
        }
    });
    let mut seeds: BTreeSet<u32> = (0..nv)
        .filter(|&v| start[v])
        .filter_map(|v| u32::try_from(v).ok())
        .collect();
    drop(start);
    // The extras of each pin computed: its wire fallbacks and clamped queries, the last
    // computation's.
    let mut extras: BTreeMap<u32, (Fallbacks, u32)> = BTreeMap::new();
    let mut sweeps = 0_usize;
    while !seeds.is_empty() {
        if sweeps == most {
            break;
        }
        sweeps += 1;
        let mut work: BTreeMap<u32, BTreeSet<u32>> = BTreeMap::new();
        for v in std::mem::take(&mut seeds) {
            work.entry(g.vlevel[v as usize]).or_default().insert(v);
        }
        while let Some((_, set)) = work.pop_first() {
            let verts: Vec<u32> = set.into_iter().collect();
            let mut res: Vec<Option<VRes>> = vec![None; verts.len()];
            {
                let sw = Sweep {
                    env,
                    vals,
                    check: &check,
                };
                for_chunks_mut(&mut res, grain, |at, chunk| {
                    for (k, r) in chunk.iter_mut().enumerate() {
                        *r = sw.vertex(verts[at + k] as usize);
                    }
                });
            }
            for (k, r) in res.into_iter().enumerate() {
                let Some(r) = r else { continue };
                let v = verts[k];
                if r.fallbacks.is_empty() && r.clamped == 0 {
                    extras.remove(&v);
                } else {
                    extras.insert(v, (r.fallbacks, r.clamped));
                }
                let vi = v as usize;
                if r.slew.map(f64::to_bits) == check[vi].map(f64::to_bits) {
                    continue;
                }
                check[vi] = r.slew;
                for &a in g.fanout.row(vi) {
                    let ai = a.0 as usize;
                    if g.arcs.disabled[ai] {
                        continue;
                    }
                    let to = g.arcs.to[ai];
                    match g.arcs.kind[ai] {
                        ArcKind::Cell(_) if g.arcs.cut[ai] => {
                            seeds.insert(to);
                        }
                        ArcKind::Net(_) | ArcKind::Cell(_) => {
                            work.entry(g.vlevel[to as usize]).or_default().insert(to);
                        }
                        ArcKind::Check(_) => {}
                    }
                }
            }
        }
    }
    let mut out = Untimed {
        slew: check,
        unsettled: seeds.len() as u64,
        ..Untimed::default()
    };
    for (_, (fbs, c)) in extras {
        out.fallbacks.extend(fbs);
        out.clamped += u64::from(c);
    }
    out
}
