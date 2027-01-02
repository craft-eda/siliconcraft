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
//! Memory: the check slews (16 bytes per vertex), an index of the extras (wire fallbacks) of each
//! vertex (4 bytes per vertex, the extras themselves only for the pins that have
//! some), the work list of a sweep (4 bytes per pin on it, with repeats) and the
//! timer's slews, read in place.
//! The pins of one level of a work list run in parallel (`for_chunks_mut`, each reading lower
//! levels and the cut arc inputs as they were before the level), so the result does not depend on
//! the thread count or on the order of the pins within a level. The start pins are those with a
//! source or an enabled fan-in arc (the pg pins of a cell have neither and never change). The
//! scan for them, the copy of the timer's slews, the sort of each level's pins, the check of each
//! result (one that leaves a pin as it is, without extras, is dropped) and the search for the pins
//! a changed result leads to are parallel. The serial parts are the flags of the input ports (in
//! proportion to the ports), the placement of the start pins by level, and per level the stores
//! of the changed slews and extras and the append of the leads to the work lists (a sequential
//! write per pin), in proportion to the pins the sweeps change; they hold no search of the graph.

use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};

use craft_db::library::ArcKind as LibArcKind;
use craft_kernel::{compact, for_chunks_mut, map_range, sort_by_key};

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
    /// The pins still to recompute when the sweeps stopped at their limit: their slews may be
    /// below the settled ones. 0 when the sweeps settled.
    pub unsettled: u64,
    /// The vertices the sweeps computed, in the order computed (a vertex once for each time it
    /// was computed): which pins a change of slew leads to. Kept for the tests only.
    #[cfg(test)]
    pub computed: Vec<u32>,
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
}

/// What one level of a sweep reads.
struct Sweep<'a, C: Fn(usize) -> [f64; 2]> {
    env: &'a Env<'a>,
    vals: &'a Values,
    /// The check slews of a vertex: all of them, or those found so far.
    check: &'a C,
}

impl<C: Fn(usize) -> [f64; 2]> Sweep<'_, C> {
    fn differs(&self, u: usize, rf: Rf) -> bool {
        (self.check)(u)[rf.idx()].to_bits() != timed(self.vals, u)[rf.idx()].to_bits()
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
        if env.clk.is_member(vid) {
            return None;
        }
        let t = timed(self.vals, v);
        let mut s = (self.check)(v);
        let mut scratch = VOut::new();
        let mut fallbacks = Vec::new();
        // An input port: its driving cell or its input transition.
        for rf in Rf::ALL {
            if let Some((_, slew)) = port_start(env, v, El::Late, rf) {
                merge_into(El::Late, &mut s[rf.idx()], slew);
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
                        let s_in = (self.check)(u)[rf.idx()];
                        if !s_in.is_finite() {
                            continue;
                        }
                        let (_, slew, fb) = if ideal_arc(env, u, v) {
                            (0.0, 0.0, None)
                        } else {
                            net_eval(env, n.0, sink, u, v, El::Late, rf, s_in, &|_, w, _, rf| {
                                (self.check)(w)[rf.idx()]
                            })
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
                    } else if env
                        .clk
                        .is_member(VertexId(u32::try_from(u).unwrap_or(NONE)))
                    {
                        &[]
                    } else {
                        &Rf::ALL
                    };
                    let ideal = ideal_arc(env, u, v);
                    for &in_rf in ins {
                        let s_in = (self.check)(u)[in_rf.idx()];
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
                                fallbacks.extend(scratch.fallbacks.drain(before..));
                            } else {
                                scratch.fallbacks.truncate(before);
                            }
                        }
                    }
                }
            }
        }
        Some(VRes { slew: s, fallbacks })
    }
}

/// The check slews of some pins only, found when asked: a pin the timer gives a slew at on both
/// edges keeps it; a pin it does not is evaluated from its fan-in, which is asked in turn, so the
/// cost follows the pins with no timer slew in the cone of the pins asked for, never the design.
/// One evaluation per pin, in the order the cone is walked: an arc that closes a loop through a
/// cut arc reads the timer's slew of the pin it comes back to, where [`untimed_slews`] settles
/// by sweeps. A pin with a timer slew keeps it even when a source no launch reaches gives a
/// larger one upstream, so the slews equal those of [`untimed_slews`] where every pin of the
/// cone is timed or fed by sources only through untimed pins.
pub struct LocalSlews<'a> {
    env: &'a Env<'a>,
    vals: &'a Values,
    memo: RefCell<BTreeMap<u32, [f64; 2]>>,
    open: RefCell<BTreeSet<u32>>,
}

impl<'a> LocalSlews<'a> {
    /// The slews of the timer `vals` of `env`, none found yet.
    #[must_use]
    pub fn new(env: &'a Env<'a>, vals: &'a Values) -> Self {
        LocalSlews {
            env,
            vals,
            memo: RefCell::default(),
            open: RefCell::default(),
        }
    }

    /// The pins evaluated so far (the work of the reads).
    #[must_use]
    pub fn evaluated(&self) -> usize {
        self.memo.borrow().len()
    }

    /// The late slew of vertex `v` by edge.
    #[must_use]
    pub fn slew(&self, v: usize) -> [f64; 2] {
        let t = timed(self.vals, v);
        if !t.iter().any(|x| x.is_nan()) {
            return t;
        }
        let key = u32::try_from(v).unwrap_or(NONE);
        if let Some(&s) = self.memo.borrow().get(&key) {
            return s;
        }
        if !self.open.borrow_mut().insert(key) {
            return t;
        }
        let at = |u: usize| self.slew(u);
        let sw = Sweep {
            env: self.env,
            vals: self.vals,
            check: &at,
        };
        let s = sw.vertex(v).map_or(t, |r| r.slew);
        self.open.borrow_mut().remove(&key);
        self.memo.borrow_mut().insert(key, s);
        s
    }

    /// Whether the slew of `v` for edge `rf` is not the timer's.
    #[must_use]
    pub fn differs(&self, v: usize, rf: Rf) -> bool {
        self.slew(v)[rf.idx()].to_bits() != timed(self.vals, v)[rf.idx()].to_bits()
    }
}

/// Whether vertex `v` has a source (a driving cell or an input transition of an input port) or an
/// enabled fan-in arc: a pin with neither keeps its check slew in every sweep.
fn fed(env: &Env<'_>, sourced: &[bool], v: usize) -> bool {
    sourced[v]
        || env
            .graph
            .fanin
            .row(v)
            .iter()
            .any(|a| !env.graph.arcs.disabled[a.0 as usize])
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

/// The pins the first sweep starts at.
///
/// A serial pass over the input ports with a driving cell or an input transition (edit-sized)
/// makes a flag per vertex. The pins are those with no late
/// slew in the timer on an edge, in vertex order, that a source or an enabled fan-in arc can give
/// one (the pg pins of a cell, with neither, never change), and the input ports whose own slew is
/// above the timer's (a seeded port of a block timer, whose timer slew is that of the other
/// side): the larger one is the check's.
fn start_pins(env: &Env<'_>, vals: &Values) -> Vec<u32> {
    let g = env.graph;
    let nv = g.vertices();
    let mut sourced = vec![false; nv];
    for p in env
        .res
        .port_drive
        .iter()
        .map(|p| p.port)
        .chain(env.res.port_slew.iter().map(|p| p.port))
    {
        if let Some(f) = sourced.get_mut(p.0 as usize) {
            *f = true;
        }
    }
    let above = |v: usize, t: [f64; 2]| {
        sourced[v]
            && Rf::ALL
                .iter()
                .any(|&rf| port_start(env, v, El::Late, rf).is_some_and(|(_, s)| s > t[rf.idx()]))
    };
    let seeds: Vec<u32> = compact(nv, |v| {
        let t = timed(vals, v);
        (t.iter().any(|x| x.is_nan()) || above(v, t))
            && g.is_live(u32::try_from(v).unwrap_or(NONE))
            && fed(env, &sourced, v)
    });
    seeds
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
    let mut check: Vec<[f64; 2]> = map_range(nv, |v| timed(vals, v));
    let mut seeds = start_pins(env, vals);
    // The extras of each pin computed: its wire fallbacks, the last
    // computation's, by vertex, and the vertices that had some, in the order they got them.
    let mut slot: Vec<u32> = map_range(nv, |_| NONE);
    let mut store: Vec<(u32, Fallbacks)> = Vec::new();
    // The work list: the pins to recompute by level, with repeats until the level is taken, and
    // the levels that have some. An arc that is not cut goes to a higher level, so a level is
    // done when it is taken.
    let mut work: Vec<Vec<u32>> = vec![Vec::new(); g.levels()];
    let mut active: BTreeSet<u32> = BTreeSet::new();
    let mut sweeps = 0_usize;
    #[cfg(test)]
    let mut computed: Vec<u32> = Vec::new();
    while !seeds.is_empty() {
        if sweeps == most {
            break;
        }
        sweeps += 1;
        // The start pins of the sweep, by level: a serial pass over them (in proportion to
        // the pins of the sweep, which a level of the sweep costs more than).
        seeds.sort_unstable();
        seeds.dedup();
        for v in std::mem::take(&mut seeds) {
            enqueue(g, &mut work, &mut active, v);
        }
        while let Some(level) = active.pop_first() {
            let mut verts = std::mem::take(&mut work[level as usize]);
            sort_by_key(&mut verts, |&v| v);
            verts.dedup();
            #[cfg(test)]
            computed.extend(verts.iter().copied());
            let res: Vec<Option<VRes>> = {
                let check_ref = &check;
                let at = move |u: usize| check_ref[u];
                let sw = Sweep {
                    env,
                    vals,
                    check: &at,
                };
                let slot = &slot;
                map_range(verts.len(), |k| {
                    let v = verts[k];
                    // A pin that stays as it is and has no extras, before or after, is dropped
                    // here, so the serial placement below touches the changed pins only.
                    sw.vertex(v as usize).filter(|r| {
                        !r.fallbacks.is_empty()
                            || r.slew.map(f64::to_bits) != (sw.check)(v as usize).map(f64::to_bits)
                            || slot[v as usize] != NONE
                    })
                })
            };
            let leads = leads_of(g, &verts, &res, &check, grain, env.wave);
            for (k, r) in res.into_iter().enumerate() {
                let v = verts[k];
                let Some(r) = r else { continue };
                let vi = v as usize;
                let had = slot[vi];
                if r.fallbacks.is_empty() {
                    if had != NONE {
                        store[had as usize] = (v, Vec::new());
                        slot[vi] = NONE;
                    }
                } else if had != NONE {
                    store[had as usize] = (v, r.fallbacks);
                } else {
                    slot[vi] = u32::try_from(store.len()).unwrap_or(NONE);
                    store.push((v, r.fallbacks));
                }
                if r.slew.map(f64::to_bits) == check[vi].map(f64::to_bits) {
                    continue;
                }
                check[vi] = r.slew;
            }
            for (next, cut) in leads {
                for (level, to) in next {
                    push(&mut work, &mut active, level, to);
                }
                seeds.extend(cut);
            }
        }
    }
    seeds.sort_unstable();
    seeds.dedup();
    let out = finish(check, seeds.len() as u64, store);
    #[cfg(test)]
    let out = Untimed { computed, ..out };
    out
}

/// The result of the sweeps: the check slews, the pins still to recompute and the extras of the
/// pins in vertex order (an entry left empty by a later computation adds nothing).
fn finish(check: Vec<[f64; 2]>, unsettled: u64, mut store: Vec<(u32, Fallbacks)>) -> Untimed {
    let mut out = Untimed {
        slew: check,
        unsettled,
        ..Untimed::default()
    };
    sort_by_key(&mut store, |e| e.0);
    for (_, fbs) in store {
        out.fallbacks.extend(fbs);
    }
    out
}

/// The pins the changes lead to: the pairs of level and pin of the next levels, and the pins of
/// the next sweep (the outputs of cut arcs).
type Lead = (Vec<(u32, u32)>, Vec<u32>);

/// The pins the changed results `res` (of `verts`, against the check slews `check`) lead to, in
/// parallel by chunk of results, one [`Lead`] per chunk, in chunk order.
fn leads_of(
    g: &crate::graph::Graph,
    verts: &[u32],
    res: &[Option<VRes>],
    check: &[[f64; 2]],
    grain: usize,
    env_wave: bool,
) -> Vec<Lead> {
    let step = grain.max(1);
    let mut leads: Vec<Lead> = vec![(Vec::new(), Vec::new()); res.len().div_ceil(step)];
    for_chunks_mut(&mut leads, 1, |at, chunk| {
        let (next, cut) = &mut chunk[0];
        for k in at * step..((at + 1) * step).min(res.len()) {
            let Some(r) = &res[k] else { continue };
            let vi = verts[k] as usize;
            if r.slew.map(f64::to_bits) == check[vi].map(f64::to_bits) {
                continue;
            }
            for &a in g.fanout.row(vi) {
                let ai = a.0 as usize;
                if g.arcs.disabled[ai] {
                    continue;
                }
                let to = g.arcs.to[ai];
                match g.arcs.kind[ai] {
                    ArcKind::Cell(_) if g.arcs.cut[ai] => {
                        cut.push(to);
                        if env_wave {
                            cut.extend(g.net_sinks_of(to as usize));
                        }
                    }
                    ArcKind::Net(_) => next.push((g.vlevel[to as usize], to)),
                    ArcKind::Cell(_) => {
                        next.push((g.vlevel[to as usize], to));
                        // The sinks of the net behind a cell arc read the slew at its input
                        // (`prop::fwd::drive_shape`).
                        if env_wave {
                            for s in g.net_sinks_of(to as usize) {
                                next.push((g.vlevel[s as usize], s));
                            }
                        }
                    }
                    ArcKind::Check(_) => {}
                }
            }
        }
    });
    leads
}

/// Puts vertex `v` on the work list of its level.
fn enqueue(g: &crate::graph::Graph, work: &mut Vec<Vec<u32>>, active: &mut BTreeSet<u32>, v: u32) {
    push(work, active, g.vlevel[v as usize], v);
}

fn push(work: &mut Vec<Vec<u32>>, active: &mut BTreeSet<u32>, level: u32, v: u32) {
    let l = level as usize;
    if l >= work.len() {
        work.resize(l + 1, Vec::new());
    }
    if work[l].is_empty() {
        active.insert(level);
    }
    work[l].push(v);
}
