//! Time borrowing at latches.
//!
//! A latch passes its data on while it is open. Data that arrives at the data pin after the
//! opening edge leaves the output at its arrival plus the data-to-output delay instead of at
//! the opening edge: the latch borrows time from the next stage. The model is the clock
//! schedule verification of SS92 (T. G. Szymanski, N. Shenoy, "Verifying clock schedules",
//! ICCAD 1992, pp. 124 to 131, doi 10.1109/ICCAD.1992.279387), Figure 2 (p. 125): the
//! departures of latch `i` are `D_i = max(A_i, B_i)` (late) and `d_i = max(a_i, B_i)` (early),
//! with `A_i` and `a_i` the late and early arrival at its data pin and `B_i` its opening edge,
//! and the arrivals are the departures of the latches before it plus the path delays. A latch
//! captures in the pulse that starts next after the launch (`E_ij`, the time from the start of
//! phase `i` to the next start of phase `j`, a full period for the same phase), which
//! `checks::flop` applies. Section 2 solves the equations by iteration from below
//! (Construction 2.1 and Lemma 2.2, p. 125), which rises monotonically and stays below every
//! solution (Lemma 2.3, p. 126), so where it settles it has the minimum solution (Lemma 2.8,
//! p. 126); with a solution it settles within as many rounds as there are latches (Theorem 2.9,
//! p. 126). Section 5 (p. 131, after Figure 6) clips each arrival at the end of its window,
//! `pi - S_i`, so that one late path is reported at the first late latch and does not spread
//! through the next ones.
//!
//! The timer runs that iteration over its forward pass:
//!
//! - a round is a full forward pass with the departures of the round before ([`Seeds`]; the
//!   first round has those of [`initial`]), then the departures of every latch from the arrivals of the pass
//!   ([`seeds`]), in the order of the source ID of the data pin;
//! - the late departure of a latch, for each tag at its data pin and each setup check that
//!   captures it: the late arrival moved into the frame of the output tag (the latch clock and
//!   its opening edge, the tag of the enable-to-output launch), capped at the end of the borrow
//!   window (the required time of the setup check, the closing edge less setup and
//!   uncertainty) and kept when it is after the opening edge; the latest over the checks;
//! - the early departure, for each tag and each setup or hold check: the early arrival moved
//!   into the frame of the output tag, and the opening edge if that is later
//!   (`d_i = max(a_i, B_i)`); the earliest over the checks. The data-to-output arc carries it
//!   with its smallest delay over the slews from 0 to the largest early slew of the data pin,
//!   since with separate arcs the data path can be faster than the enable path;
//! - the first round starts from below on both sides ([`initial`]): early at the opening
//!   edge (`d^0 = B_i`), no borrow; from round to round the departures and slews are held
//!   monotone ([`monotone`]), so the rounds move one way and, bounded, stop changing;
//! - past one round per latch, a latch whose late departure still rises has no solution
//!   (Lemma 2.7, p. 126) and is clipped at the end of its window ([`clip`], `TIM0508`);
//! - the iteration stops when a round gives the departures it started from, bit for bit, or
//!   after as many rounds as there are latches plus `timing.latch_iterations` (the extra rounds
//!   let the slews, which the data-to-output delay reads, settle). Then the values of the last
//!   round stand, the endpoints in the fan-out of the latches whose departure still changed
//!   are not timed ([`behind`]) and `TIM0507` names the latches.

use std::collections::BTreeMap;

use super::flop::{CheckEnv, CheckLabel, captures};
use super::{Endpoint, first_edge};
use craft_db::library::ArcKind as LibArcKind;

use crate::graph::{ArcKind, Graph, NONE, Values};
use crate::prop::tags::{ExcState, Origin, Tag};
use crate::types::{El, Rf, VertexId};

/// A latch: the data pin and the outputs its data-to-output arcs reach.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Latch {
    /// The data pin.
    pub d: VertexId,
    /// The index of the data pin in the endpoints.
    pub ep: usize,
    /// The ends of the data-to-output arcs, in arc order.
    pub outs: Vec<VertexId>,
}

/// When the data of a latch leaves for one output tag.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Leave {
    /// The output tag: the latch clock and its opening edge at the source.
    pub tag: Tag,
    /// The time the data leaves the data pin by `[el][rf]` (edge at the pin), in the frame of
    /// the tag; NaN where it does not leave by the data path (late: the latch does not borrow).
    pub at: [[f64; 2]; 2],
    /// The arrival of the opening edge at the enable pin by analysis kind: edge time plus
    /// latency.
    pub opens: [f64; 2],
    /// The end of the borrow window by edge at the data pin, in the frame of the tag: the
    /// closing edge less setup and uncertainty. NaN where no setup check was found.
    pub end: [f64; 2],
}

/// What the data pin of a latch passes to its outputs in a round.
#[derive(Clone, Debug, PartialEq)]
pub struct Seed {
    /// For each output tag, in tag order: when the data leaves.
    pub tags: Vec<Leave>,
    /// The slew at the data pin by `[el][rf]`: late, the input slew of the data-to-output
    /// arcs; early, the top of the slew range their smallest delay is taken over.
    pub slew: [[f64; 2]; 2],
}

/// The seeds of the latches whose data leaves by the data path, by the vertex of the data pin.
pub type Seeds = BTreeMap<u32, Seed>;

/// The latches among `endpoints`, in the order of the source ID of the data pin.
#[must_use]
pub fn latches(graph: &Graph, endpoints: &[Endpoint]) -> Vec<Latch> {
    let mut out: Vec<Latch> = endpoints
        .iter()
        .enumerate()
        .filter(|(_, e)| e.kind == super::EndKind::LatchD)
        .map(|(i, e)| {
            let outs = graph
                .fanout
                .row(e.vertex.0 as usize)
                .iter()
                .filter(|a| {
                    let ai = a.0 as usize;
                    graph.arcs.cut[ai] && matches!(graph.arcs.kind[ai], ArcKind::Cell(_))
                })
                .map(|a| VertexId(graph.arcs.to[a.0 as usize]))
                .collect();
            Latch {
                d: e.vertex,
                ep: i,
                outs,
            }
        })
        .collect();
    out.sort_by_key(|l| graph.vertex_src[l.d.0 as usize]);
    out
}

/// The seeds of `latches` from the arrivals of a forward pass.
#[must_use]
pub fn seeds(env: &CheckEnv<'_>, latches: &[Latch], endpoints: &[Endpoint]) -> Seeds {
    let mut out = Seeds::new();
    for l in latches {
        if let Some(s) = seed(env, &endpoints[l.ep]) {
            out.insert(l.d.0, s);
        }
    }
    out
}

/// `x` merged into `cur`: the larger for late, the smaller for early. NaN stands for no value.
fn merge(el: El, cur: &mut f64, x: f64) {
    if x.is_nan() {
        return;
    }
    *cur = if cur.is_nan() {
        x
    } else {
        match el {
            El::Late => cur.max(x),
            El::Early => cur.min(x),
        }
    };
}

/// `x` merged into `cur` by the larger, NaN standing for no value.
fn rise(cur: &mut f64, x: f64) {
    if !x.is_nan() && (cur.is_nan() || x > *cur) {
        *cur = x;
    }
}

/// The output tag of a latch clock and the opening edge at its source.
fn out_tag(clock: crate::types::ClockId, open_edge: Rf) -> Tag {
    Tag {
        clock,
        edge: open_edge,
        from: Origin::Internal,
        exc: ExcState::NONE,
        seeded: false,
    }
}

/// The index of the leave of tag `q` in `tags`, made with the opening times `opens` when it
/// is not there.
fn leave_of(tags: &mut Vec<Leave>, q: Tag, opens: [f64; 2]) -> usize {
    if let Some(i) = tags.iter().position(|t| t.tag == q) {
        i
    } else {
        tags.push(Leave {
            tag: q,
            at: [[f64::NAN; 2]; 2],
            opens,
            end: [f64::NAN; 2],
        });
        tags.len() - 1
    }
}

/// The seeds of the first round: SS92 Construction 2.1 (p. 125) starts from `d^0 = B_i`, so
/// the data of every latch leaves early at its opening edge. The early slew of the seed is the
/// top of the slew range the early data-to-output delay is minimised over (`prop::fwd`); it
/// starts at 0 and rises with the slews the data pin has. No latch borrows yet.
#[must_use]
pub fn initial(env: &CheckEnv<'_>, latches: &[Latch], endpoints: &[Endpoint]) -> Seeds {
    let mut out = Seeds::new();
    for l in latches {
        let mut tags: Vec<Leave> = Vec::new();
        for &arc in &endpoints[l.ep].check {
            let ArcKind::Check(m) = env.graph.arcs.kind[arc.0 as usize] else {
                continue;
            };
            let crate::delay::ArcModel::Lib(la) = env.graph.models[m as usize] else {
                continue;
            };
            let close_pin = match env.lib.arcs[la as usize].kind {
                LibArcKind::SetupRising => Rf::Rise,
                LibArcKind::SetupFalling => Rf::Fall,
                _ => continue,
            };
            let ck = VertexId(env.graph.arcs.from[arc.0 as usize]);
            for &(_, clock, pol) in env.clk.pins_at(ck) {
                let open_pin = close_pin.flip();
                let opens = El::ALL.map(|el| env.clocks().arrival(ck, clock, pol, open_pin, el).1);
                let open_edge = env.clocks().arrival(ck, clock, pol, open_pin, El::Early).0;
                let i = leave_of(&mut tags, out_tag(clock, open_edge), opens);
                for rf in Rf::ALL {
                    merge(
                        El::Early,
                        &mut tags[i].at[El::Early.idx()][rf.idx()],
                        opens[El::Early.idx()],
                    );
                }
            }
        }
        if !tags.is_empty() {
            tags.sort_by_key(|t| t.tag);
            out.insert(
                l.d.0,
                Seed {
                    tags,
                    slew: {
                        let mut s = [[f64::NAN; 2]; 2];
                        s[El::Early.idx()] = [0.0; 2];
                        s
                    },
                },
            );
        }
    }
    out
}

/// The seed of the latch whose data pin is endpoint `ep` from the arrivals of a pass; `None`
/// when no data leaves by the data path.
fn seed(env: &CheckEnv<'_>, ep: &Endpoint) -> Option<Seed> {
    let v = ep.vertex.0 as usize;
    let mut tags: Vec<Leave> = Vec::new();
    let mut slew = [[f64::NAN; 2]; 2];
    for slot in env.vals.slots(v) {
        let Some(tag) = env.tags.get(env.vals.tag_slots[slot]) else {
            continue;
        };
        for (_, rf, c) in captures(env, ep, &tag, slot) {
            let Some(ck) = c.ck else { continue };
            let clock = &env.res.clocks[c.clock.0 as usize];
            // The setup check of a latch is taken at its opening edge, the hold check at its
            // closing edge; the other edge of the clock is the other end of the pulse.
            let (setup, open_edge, open_pin) = match c.label {
                CheckLabel::TimeBorrowed => (true, c.edge, c.pin_edge),
                CheckLabel::LibHold => (false, c.edge.flip(), c.pin_edge.flip()),
                CheckLabel::LibSetup
                | CheckLabel::LibRecovery
                | CheckLabel::LibRemoval
                | CheckLabel::OutputDelay
                | CheckLabel::MaxDelay
                | CheckLabel::Boundary => continue,
            };
            let open = first_edge(clock, open_edge);
            let width = (first_edge(clock, open_edge.flip()) - open).rem_euclid(clock.period);
            // The closing edge of the pulse the data is for, in the launch frame and in the
            // frame of the output tag.
            let pulse_close = if setup {
                c.edge_time + width
            } else {
                c.edge_time + clock.period
            };
            let shift = pulse_close - (open + width);
            let pol = if c.pin_edge == c.edge {
                Rf::Rise
            } else {
                Rf::Fall
            };
            let opens = El::ALL.map(|el| env.clocks().arrival(ck, c.clock, pol, open_pin, el).1);
            let i = leave_of(&mut tags, out_tag(c.clock, open_edge), opens);
            if setup {
                let end = c.window_end.map_or(f64::NAN, |w| w - shift);
                merge(El::Late, &mut tags[i].end[rf.idx()], end);
                let a = env.vals.arrival[Values::time_ix(slot, El::Late, rf)];
                let leave = (a - shift).min(end);
                if a.is_finite() && leave > opens[El::Late.idx()] {
                    merge(El::Late, &mut tags[i].at[El::Late.idx()][rf.idx()], leave);
                    slew[El::Late.idx()][rf.idx()] =
                        env.vals.slew[Values::slew_ix(v, El::Late, rf)];
                }
            }
            let a = env.vals.arrival[Values::time_ix(slot, El::Early, rf)];
            if a.is_finite() {
                let leave = (a - shift).max(opens[El::Early.idx()]);
                merge(El::Early, &mut tags[i].at[El::Early.idx()][rf.idx()], leave);
                slew[El::Early.idx()][rf.idx()] = env.vals.slew[Values::slew_ix(v, El::Early, rf)];
            }
        }
    }
    tags.retain(|t| t.at.iter().flatten().any(|x| !x.is_nan()));
    tags.sort_by_key(|t| t.tag);
    (!tags.is_empty()).then_some(Seed { tags, slew })
}

/// The seeds of the next round from those of the round before, `prev`, and those of the pass,
/// `raw`, made monotone (a latch whose data pin has no arrival, and so no seed in `raw`,
/// has none): late times and slews, early times and the top of the early slew range only
/// rise, the ends of the windows only fall. The iteration of SS92 rises from below on both
/// sides (Lemma 2.2, p. 125) and stays
/// below every solution (Lemma 2.3, p. 126); the slews the delays read do not follow that
/// order by themselves, so holding every value monotone keeps the rounds monotone, and a
/// monotone sequence of floats that is bounded (by the ends of the windows, late, and by the
/// late side, early) stops changing after finitely many rounds.
#[must_use]
pub fn monotone(prev: &Seeds, raw: &Seeds) -> Seeds {
    let mut out = Seeds::new();
    for (&d, r) in raw {
        let s = out.entry(d).or_insert_with(|| {
            prev.get(&d).cloned().unwrap_or(Seed {
                tags: Vec::new(),
                slew: [[f64::NAN; 2]; 2],
            })
        });
        for l in &r.tags {
            let i = leave_of(&mut s.tags, l.tag, l.opens);
            let t = &mut s.tags[i];
            t.opens = l.opens;
            for rf in 0..2 {
                rise(&mut t.at[El::Late.idx()][rf], l.at[El::Late.idx()][rf]);
                rise(&mut t.at[El::Early.idx()][rf], l.at[El::Early.idx()][rf]);
                merge(El::Early, &mut t.end[rf], l.end[rf]);
            }
        }
        s.tags.sort_by_key(|t| t.tag);
        for rf in 0..2 {
            rise(&mut s.slew[El::Late.idx()][rf], r.slew[El::Late.idx()][rf]);
            rise(
                &mut s.slew[El::Early.idx()][rf],
                r.slew[El::Early.idx()][rf],
            );
        }
    }
    out
}

/// The data pins (ascending) whose late departure in `next` is later than in `prev`.
#[must_use]
pub fn rising(prev: &Seeds, next: &Seeds) -> Vec<u32> {
    next.iter()
        .filter(|(d, n)| {
            n.tags.iter().any(|l| {
                let p = prev
                    .get(d)
                    .and_then(|p| p.tags.iter().find(|t| t.tag == l.tag));
                (0..2).any(|rf| {
                    let (x, old) = (
                        l.at[El::Late.idx()][rf],
                        p.map_or(f64::NAN, |p| p.at[El::Late.idx()][rf]),
                    );
                    !x.is_nan() && (old.is_nan() || x > old)
                })
            })
        })
        .map(|(d, _)| *d)
        .collect()
}

/// Sets the late departures of the latches `ds` (ascending) in `seeds` at the ends of their
/// windows (SS92 Section 5, p. 131), where the end is after the opening edge.
pub fn clip(seeds: &mut Seeds, ds: &[u32]) {
    for (d, s) in seeds.iter_mut() {
        if ds.binary_search(d).is_err() {
            continue;
        }
        for l in &mut s.tags {
            for rf in 0..2 {
                let end = l.end[rf];
                l.at[El::Late.idx()][rf] = if end > l.opens[El::Late.idx()] {
                    end
                } else {
                    f64::NAN
                };
            }
        }
    }
}

/// The bits of a seed: per output tag the tag, the leave times and the opening times, and the
/// slews.
type SeedBits = (Vec<(Tag, [[u64; 2]; 2], [u64; 2], [u64; 2])>, [[u64; 2]; 2]);

/// The bits of a seed, for a comparison that tells NaN from NaN and `0.0` from `-0.0`.
fn seed_bits(s: &Seed) -> SeedBits {
    (
        s.tags
            .iter()
            .map(|l| {
                (
                    l.tag,
                    l.at.map(|r| r.map(f64::to_bits)),
                    l.opens.map(f64::to_bits),
                    l.end.map(f64::to_bits),
                )
            })
            .collect(),
        s.slew.map(|r| r.map(f64::to_bits)),
    )
}

/// Whether two seeds, either of which may be absent, are the same bit for bit.
#[must_use]
pub fn same_seed(a: Option<&Seed>, b: Option<&Seed>) -> bool {
    a.map(seed_bits) == b.map(seed_bits)
}

/// The data pins whose seed differs between `a` and `b`, bit for bit, in ascending order.
#[must_use]
pub fn changed(a: &Seeds, b: &Seeds) -> Vec<u32> {
    let keys: std::collections::BTreeSet<u32> = a.keys().chain(b.keys()).copied().collect();
    keys.into_iter()
        .filter(|k| a.get(k).map(seed_bits) != b.get(k).map(seed_bits))
        .collect()
}

/// The endpoints (indices into the endpoints, ascending) in the fan-out of the outputs of the
/// latches whose data pins are `unsettled` (ascending): every vertex a fan-out arc that is not
/// a check reaches, the data-to-output arcs of further latches included. `ep_of` gives the
/// endpoint of each vertex, or `NONE`.
#[must_use]
pub fn behind(graph: &Graph, latches: &[Latch], unsettled: &[u32], ep_of: &[u32]) -> Vec<u32> {
    let mut seen = vec![false; graph.vertices()];
    let mut stack: Vec<u32> = latches
        .iter()
        .filter(|l| unsettled.binary_search(&l.d.0).is_ok())
        .flat_map(|l| l.outs.iter().map(|q| q.0))
        .collect();
    let mut out = Vec::new();
    while let Some(v) = stack.pop() {
        let vi = v as usize;
        if seen[vi] {
            continue;
        }
        seen[vi] = true;
        if ep_of[vi] != NONE {
            out.push(ep_of[vi]);
        }
        for a in graph.fanout.row(vi) {
            let ai = a.0 as usize;
            if !graph.arcs.disabled[ai] && !matches!(graph.arcs.kind[ai], ArcKind::Check(_)) {
                stack.push(graph.arcs.to[ai]);
            }
        }
    }
    out.sort_unstable();
    out
}

#[cfg(test)]
#[path = "latch_tests.rs"]
pub(crate) mod tests;
