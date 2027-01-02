//! The clock times of a timer: the comparison with a fresh build (`Timer::check_full`) and the
//! refresh after an edit of a net that the clock pre-pass reads (`ClockNet::timed`).
//!
//! The clock times (`prop::clock::ClockTimes`) are a function of the graph, the clocks, the
//! loads and wire models of the nets of the network and the library, and of no data value. After
//! a sync that edited such a net, [`Timer::settle_clock_times`] runs the pre-pass again, finds
//! the entries that changed, bit for bit, and marks the readers of each (the table below) in
//! every scenario that is not stale, so the next update computes only what the change reaches.
//! A change of the insertion delay of a generated clock or of the clocks that are propagated
//! moves every arrival of those clocks: the scenario is stale then, with its own cause.
//!
//! Every reader of the clock times has a rule here, or reads them on demand (see
//! `CLOCK_READERS` in `clock_prop_tests.rs`, which lists every file that reads them):
//!
//! | Reader | Reads | Mark |
//! |---|---|---|
//! | `fwd::compute_vertex`, member | `member_slew(v)`, `found[v]` | forward pass of `v` |
//! | `fwd::compute_vertex`, start | `start(v)`, `found[v]` | forward pass of `v` |
//! | `fwd::launch` | `arrival(u)`, `clock_slew(u)` | forward pass of the end of each cut cell arc out of `u` |
//! | `fwd::timer_slews`, clock input behind a register | `clock_slew(u)` | with the waveform model, forward pass of the sinks of the net behind that end |
//! | `checks::flop::required_at` | `network(ck)`, `clock_slew(ck)` | check again the endpoint of each check arc out of `ck` |
//! | `checks::latch` opening edges | `arrival(ck)` | settle the latches again |
//! | `io_latency` with a reference pin | the entry at the pin | forward pass of the input port, check again the output port |
//! | `value_notes`, fallback counts | the flags, the insertion, `found` | `Timer::mark_nets` makes the notes again |
//! | `source_latency` | `insertion`, `prop_clock` | stale, `FullCause::ClockInsertion` |
//! | `checks::network_latency` at a pin, ideal | the latency annotation of the pin | the rule of the table, for the pin (`incr/annot_sync.rs`) |
//!
//! The notes of the clock times are made again by `Timer::mark_nets` for every edit of a net that
//! the pre-pass reads: the pins of such a net are not marked there, and a fallback of the wire
//! model or of what the pass found changes the notes through no other mark.
//!
//! Cost: one refresh is one pre-pass over the clock network of the scenario and a comparison of
//! its entries, not a propagation over the cone of the edit. With ideal clocks alone the
//! pre-pass and the comparison take only the members on the way to a pin where a clock starts
//! as data, and those pins; an edit of any other net of an ideal clock runs none.
//!
//! Work and memory: the pre-pass of the scenario and its second copy of the arrays (65 bytes
//! per entry) live together during a refresh; the comparison is a parallel compaction over the
//! entries in index order; the marks are made serially into ordered sets, one for each changed
//! entry and its fan-out of cut arcs and check arcs, so their size is that of the effect.

#![allow(
    clippy::many_single_char_names,
    reason = "a and b are the clock times of two timers, v and w vertices, i and j entries"
)]

use std::collections::{BTreeMap, BTreeSet};

use craft_api::diag::Diagnostic;
use craft_db::constraints::IoDir;
use craft_kernel::{Job, compact};

use super::why::FullCause;
use super::{arr_bits, counterpart_net, net_names};
use crate::checks::EndKind;
use crate::cons::fault::fault;
use crate::graph::{ArcKind, NONE};
use crate::prop::clock::ClockTimes;
use crate::timer::{ClockTimesState, Timer, invariant};
use crate::types::VertexId;

/// The entries of two lists of a clock network and their times in two timers: latency, slew and
/// flag of each.
type List<'a> = (
    &'a [(VertexId, crate::types::ClockId, crate::types::Rf)],
    &'a [(VertexId, crate::types::ClockId, crate::types::Rf)],
    (&'a [crate::prop::Arr], &'a [crate::prop::Arr], &'a [bool]),
    (&'a [crate::prop::Arr], &'a [crate::prop::Arr], &'a [bool]),
);

/// The entries of two clock times that differ, bit for bit.
#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct ClockDelta {
    /// The indices in `ClockNet::reach`, ascending.
    pub reach: Vec<u32>,
    /// The indices in `ClockNet::starts`, ascending.
    pub starts: Vec<u32>,
    /// The vertices whose findings differ, ascending.
    pub found: Vec<u32>,
}

/// What the readers of the changed entries need to compute again, in one scenario.
#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct ClockMarks {
    /// Vertices for the forward pass.
    pub fwd: BTreeSet<u32>,
    /// Endpoints to check again.
    pub ends: BTreeSet<u32>,
    /// A latch whose enable pin has another time: the time borrowing runs again.
    pub latch: bool,
}

/// How the entries of two clock times differ.
pub(crate) enum Diff {
    /// The entries in the lists.
    Entries(ClockDelta),
    /// The insertion delay of a generated clock, or which clocks are propagated, differs.
    Insertion,
}

/// The entries of `new` that differ from those of `old`, or that a change of the insertion
/// moves. One parallel compaction over each list of entries, in index order.
///
/// # Errors
/// An invariant error when the lists have other lengths: the clock network that the entries
/// stand for is the one the timer kept.
pub(crate) fn clock_delta(old: &ClockTimes, new: &ClockTimes) -> Result<Diff, Diagnostic> {
    let ins = |x: &Option<crate::prop::Arr>| x.as_ref().map(arr_bits);
    let moved = old.prop_clock != new.prop_clock
        || old.insertion.len() != new.insertion.len()
        || old
            .insertion
            .iter()
            .zip(&new.insertion)
            .any(|(a, b)| ins(a) != ins(b));
    if moved && !fault!(ClockIgnoresInsertion) {
        return Ok(Diff::Insertion);
    }
    if (old.lat.len(), old.st_lat.len()) != (new.lat.len(), new.st_lat.len()) {
        return Err(invariant(format!(
            "the clock times have {} and {} entries after an edit, {} and {} before: the clock \
             network changed",
            new.lat.len(),
            new.st_lat.len(),
            old.lat.len(),
            old.st_lat.len()
        )));
    }
    let reach = compact(old.lat.len(), |i| {
        old.prop[i] != new.prop[i]
            || arr_bits(&old.lat[i]) != arr_bits(&new.lat[i])
            || arr_bits(&old.slew[i]) != arr_bits(&new.slew[i])
    });
    let starts = compact(old.st_lat.len(), |i| {
        old.st_prop[i] != new.st_prop[i]
            || arr_bits(&old.st_lat[i]) != arr_bits(&new.st_lat[i])
            || arr_bits(&old.st_slew[i]) != arr_bits(&new.st_slew[i])
    });
    // What the pass found: two ordered maps merged in key order. Their size is the members
    // with a fallback, which no edit of the network changes by more than its effect.
    let mut found: BTreeSet<u32> = BTreeSet::new();
    for (&v, f) in &old.found {
        if new.found.get(&v) != Some(f) {
            found.insert(v);
        }
    }
    for (&v, f) in &new.found {
        if old.found.get(&v) != Some(f) {
            found.insert(v);
        }
    }
    Ok(Diff::Entries(ClockDelta {
        reach,
        starts,
        found: found.into_iter().collect(),
    }))
}

/// A difference of two values in a message.
fn both(what: &str, x: &dyn std::fmt::Debug, y: &dyn std::fmt::Debug) -> String {
    format!("{what} is {x:?} incrementally and {y:?} in a fresh build")
}

impl Timer {
    /// The first difference of the clock times of scenario `s` from those of `full`, a timer
    /// built fresh from the same design, or `None`. The entries of `ClockNet::reach` and
    /// `ClockNet::starts` are matched by `(counterpart vertex, clock, polarity)`, then the
    /// latency, slew and flag of each are compared bit for bit, then the insertion and the
    /// propagated flag of each clock, then what the pass found at each member (the nets of its
    /// fallbacks by their counterpart) and what it counted for the data pass. The work is one
    /// pass over the entries; it runs in `check_full` only.
    #[must_use]
    pub(crate) fn clock_difference(&self, full: &Timer, s: usize) -> Option<String> {
        let (a, b) = (&self.sv[s].ct, &full.sv[s].ct);
        let (ca, cb) = (&self.clk, &full.clk);
        if a.prop_clock != b.prop_clock {
            return Some(both(
                "which clocks are propagated",
                &a.prop_clock,
                &b.prop_clock,
            ));
        }
        let ins = |x: &Option<crate::prop::Arr>| x.as_ref().map(arr_bits);
        for (i, (x, y)) in a.insertion.iter().zip(&b.insertion).enumerate() {
            if ins(x) != ins(y) {
                return Some(both(
                    &format!("the insertion delay of clock {i}"),
                    &ins(x),
                    &ins(y),
                ));
            }
        }
        if (ca.reach.len(), ca.starts.len()) != (cb.reach.len(), cb.starts.len()) {
            return Some(both(
                "the number of entries of the clock network",
                &(ca.reach.len(), ca.starts.len()),
                &(cb.reach.len(), cb.starts.len()),
            ));
        }
        // The members the pass times for an ideal clock, by their counterparts.
        let mut data: Vec<_> = (cb.to_data.iter())
            .map(|&(w, c, pol)| {
                let v = self.graph.counterpart(&full.graph, w.0);
                (VertexId(v.unwrap_or(NONE)), c, pol)
            })
            .collect();
        data.sort_unstable();
        if ca.to_data != data {
            return Some(both(
                "the members that lead to a start of a clock as data",
                &ca.to_data,
                &data,
            ));
        }
        if (a.lat.len(), a.st_lat.len()) != (b.lat.len(), b.st_lat.len()) {
            return Some(both(
                "the number of clock times",
                &(a.lat.len(), a.st_lat.len()),
                &(b.lat.len(), b.st_lat.len()),
            ));
        }
        // One list at a time: the entries, then the places where a clock starts as data.
        let lists: [(&str, List<'_>); 2] = [
            (
                "the clock latency",
                (
                    &ca.reach,
                    &cb.reach,
                    (a.lat.as_slice(), a.slew.as_slice(), a.prop.as_slice()),
                    (b.lat.as_slice(), b.slew.as_slice(), b.prop.as_slice()),
                ),
            ),
            (
                "the latency of a clock that starts as data",
                (
                    &ca.starts,
                    &cb.starts,
                    (
                        a.st_lat.as_slice(),
                        a.st_slew.as_slice(),
                        a.st_prop.as_slice(),
                    ),
                    (
                        b.st_lat.as_slice(),
                        b.st_slew.as_slice(),
                        b.st_prop.as_slice(),
                    ),
                ),
            ),
        ];
        for (what, list) in lists {
            if let Some(m) = self.list_difference(full, what, list) {
                return Some(m);
            }
        }
        self.found_difference(full, a, b)
    }

    /// [`Timer::clock_difference`] for one list of entries.
    fn list_difference(&self, full: &Timer, what: &str, list: List<'_>) -> Option<String> {
        let (ea, eb, (la, sa, pa), (lb, sb, pb)) = list;
        for (j, &(w, c, pol)) in eb.iter().enumerate() {
            let name = || format!("{what} of clock {} at `{}`", c.0, full.name(w));
            let Some(v) = self.graph.counterpart(&full.graph, w.0) else {
                return Some(both(
                    &format!("the vertex of {}", name()),
                    &None::<u32>,
                    &w.0,
                ));
            };
            let Ok(i) = ea.binary_search(&(VertexId(v), c, pol)) else {
                return Some(both(
                    &format!("the entry of {}", name()),
                    &None::<u32>,
                    &w.0,
                ));
            };
            if pa.get(i) != pb.get(j) {
                return Some(both(
                    &format!("whether {} is propagated", name()),
                    &pa.get(i),
                    &pb.get(j),
                ));
            }
            for (field, x, y) in [("latency", la, lb), ("slew", sa, sb)] {
                if x.get(i).map(arr_bits) != y.get(j).map(arr_bits) {
                    return Some(both(
                        &format!("the {field} of {} (polarity {pol:?})", name()),
                        &x.get(i).map(arr_bits),
                        &y.get(j).map(arr_bits),
                    ));
                }
            }
        }
        None
    }

    /// [`Timer::clock_difference`] for what the pass found at each member and counted for the
    /// data pass: the fallbacks of the wire model, with the net of each in the numbering of
    /// this timer.
    fn found_difference(&self, full: &Timer, a: &ClockTimes, b: &ClockTimes) -> Option<String> {
        let by_name = net_names(&self.graph);
        let found = |m: &BTreeMap<u32, crate::prop::clock::Found>,
                     t: &Timer,
                     map_nets: bool|
         -> BTreeMap<u32, String> {
            m.iter()
                .filter_map(|(&w, f)| {
                    let v = if map_nets {
                        self.graph.counterpart(&t.graph, w)?
                    } else {
                        w
                    };
                    let list: Vec<_> = f
                        .fallbacks
                        .iter()
                        .map(|&(k, n, r)| {
                            let n = if map_nets {
                                counterpart_net(&self.graph, &t.graph, &by_name, n as usize)
                                    .and_then(|x| u32::try_from(x).ok())
                            } else {
                                Some(n)
                            };
                            (k, n, r.map(f64::to_bits))
                        })
                        .collect();
                    Some((v, format!("{list:?}")))
                })
                .collect()
        };
        let (fx, fy) = (found(&a.found, self, false), found(&b.found, full, true));
        if fx != fy {
            return Some(both("what the clock pass found", &fx, &fy));
        }
        None
    }
}

impl Timer {
    /// What the readers of the changed entries `delta` of the scenario in place must compute
    /// again (the table of the module comment). A read of the timer only; the work is the
    /// changed entries and, for each, its fan-out of cut cell arcs and check arcs.
    pub(crate) fn clock_marks(&self, delta: &ClockDelta) -> ClockMarks {
        let reach: BTreeSet<u32> = delta
            .reach
            .iter()
            .map(|&i| self.clk.reach[i as usize].0.0)
            .collect();
        let starts: BTreeSet<u32> = delta
            .starts
            .iter()
            .map(|&i| self.clk.starts[i as usize].0.0)
            .collect();
        self.marks_of_pins(&reach, &starts, &delta.found)
    }

    /// What the readers of the clock times at the vertices `reach` (members of the clock
    /// network) and `starts` (pins where a clock starts as data), and of the findings at
    /// `found`, must compute again: the rule of the table of the module comment, for the
    /// vertices instead of for the entries. A change of a latency annotation at a pin marks the
    /// same readers as a change of the propagated value there.
    pub(crate) fn marks_of_pins(
        &self,
        reach: &BTreeSet<u32>,
        starts: &BTreeSet<u32>,
        found: &[u32],
    ) -> ClockMarks {
        let g = &self.graph;
        let mut m = ClockMarks::default();
        if !fault!(ClockNoMember) {
            m.fwd.extend(reach.iter().chain(found));
        }
        if !fault!(ClockNoStart) {
            m.fwd.extend(starts.iter());
        }
        for &v in reach {
            for &a in g.fanout.row(v as usize) {
                let ai = a.0 as usize;
                if g.arcs.disabled[ai] {
                    continue;
                }
                let to = g.arcs.to[ai];
                match g.arcs.kind[ai] {
                    ArcKind::Cell(_) if g.arcs.cut[ai] => {
                        if !fault!(ClockNoLaunch) {
                            m.fwd.insert(to);
                        }
                        // With the waveform model the sinks of its net read the clock slew. No
                        // hook of its own: no test fails with only this mark removed, since the
                        // output slew of the flop moves with the clock slew and the ordinary
                        // propagation marks the sinks.
                        if self.wave {
                            m.fwd.extend(g.net_sinks_of(to as usize));
                        }
                    }
                    ArcKind::Check(_) => {
                        let ep = self.ep_of[to as usize];
                        if ep == NONE {
                            continue;
                        }
                        let latch = self.endpoints[ep as usize].kind == EndKind::LatchD;
                        let skipped = fault!(ClockNoEnds) || (latch && fault!(ClockNoLatch));
                        if !skipped {
                            m.ends.insert(ep);
                        }
                        if latch && !fault!(ClockNoLatch) {
                            m.latch = true;
                        }
                    }
                    _ => {}
                }
            }
        }
        // The delays with a reference pin on a changed entry count the clock from there.
        if !fault!(ClockNoIoRef) {
            for d in &self.res.io_delays {
                let Some(pin) = d.ref_pin else { continue };
                if !reach.contains(&pin.0) {
                    continue;
                }
                match d.dir {
                    IoDir::Input => {
                        m.fwd.insert(d.port.0);
                    }
                    IoDir::Output => {
                        let ep = self.ep_of[d.port.0 as usize];
                        if ep != NONE {
                            m.ends.insert(ep);
                        }
                    }
                }
            }
        }
        m
    }

    /// Marks `m` for the forward and the backward pass of scenario `s`, as an edit of the nets
    /// of the vertices does ([`Timer::mark_nets`]): the start set of the latches holds every
    /// vertex that is marked.
    pub(crate) fn apply_clock_marks(&mut self, s: usize, m: &ClockMarks) {
        for &v in &m.fwd {
            self.mark_fwd_at(s, v);
        }
        let ends: Vec<VertexId> = m
            .ends
            .iter()
            .map(|&e| self.endpoints[e as usize].vertex)
            .collect();
        let outs: Vec<u32> = self
            .latches
            .iter()
            .filter(|l| m.ends.contains(&u32::try_from(l.ep).unwrap_or(NONE)))
            .flat_map(|l| l.outs.iter().map(|q| q.0))
            .collect();
        let has_latches = !self.latches.is_empty();
        let st = &mut self.sv[s];
        st.pending.ends.extend(m.ends.iter().copied());
        // As every other marking path: with latches, any mark runs the time borrowing again.
        if has_latches
            && !fault!(ClockNoLatch)
            && (m.latch || !m.fwd.is_empty() || !m.ends.is_empty())
        {
            st.pending.latches = true;
        }
        if has_latches {
            st.latch_start.extend(m.fwd.iter().copied());
            st.latch_start.extend(ends.iter().map(|v| v.0));
            if m.latch {
                st.latch_start.extend(outs);
            }
        }
    }

    /// Brings the clock times of every scenario that is not stale up to date after a sync that
    /// edited a net that the pre-pass reads (`Timer::clock_dirty`): the pre-pass
    /// runs again, the entries are compared with the old ones, and the readers of the entries
    /// that changed are marked ([`ClockMarks`]). A scenario that is stale keeps its clock times
    /// out of date: its next full update, or the next read of the clock alone, runs the pre-pass.
    ///
    /// # Errors
    /// `KRN0002` or `KRN0003` from the job; an invariant error when the clock network of the
    /// entries changed.
    pub(crate) fn settle_clock_times(&mut self, job: &Job) -> Result<(), Diagnostic> {
        if !self.clock_dirty {
            return Ok(());
        }
        self.clock_dirty = false;
        let _phase = job.live().phase("clock_refresh");
        for s in 0..self.sv.len() {
            if self.sv[s].stale || self.sv[s].clock_times == ClockTimesState::Current {
                continue;
            }
            // With ideal clocks alone the pre-pass is as small as the way of the clocks to the
            // pins where they start as data, so each edit takes its own.
            if self.sv[s].clock_unread && !self.sv[s].ct.lat.is_empty() {
                // A second edit of the clock network with no value read since the refresh: a
                // pre-pass for each edit would cost more than the full update at the next read.
                self.sv[s].stale = true;
                self.sv[s].clock_unread = false;
                self.stale_cause = FullCause::NetEdit;
                continue;
            }
            self.sv[s].clock_unread = true;
            self.at(s, |t| t.refresh_clock_times(s, job))?;
        }
        Ok(())
    }

    /// [`Timer::settle_clock_times`] for scenario `s`, which is in place.
    fn refresh_clock_times(&mut self, s: usize, job: &Job) -> Result<(), Diagnostic> {
        let live = job.live();
        let old = std::mem::take(&mut self.sv[s].ct);
        {
            let _phase = live.phase("pre_pass");
            self.clock_pre_pass(job)?;
        }
        self.stats.clock_refreshes += 1;
        let _phase = live.phase("diff");
        let delta = match clock_delta(&old, &self.sv[s].ct)? {
            Diff::Insertion => {
                // Every arrival of the clocks moves: the full update is the cheaper way.
                self.sv[s].stale = true;
                self.stale_cause = FullCause::ClockInsertion;
                self.stats.clock_insertion += 1;
                return Ok(());
            }
            Diff::Entries(d) => d,
        };
        job.charge((delta.reach.len() + delta.starts.len() + delta.found.len()) as u64)?;
        let mut marks = self.clock_marks(&delta);
        if s != 0 && fault!(ClockFirstScenarioOnly) {
            marks = ClockMarks::default();
        }
        self.stats.clock_marks += (marks.fwd.len() + marks.ends.len()) as u64;
        self.apply_clock_marks(s, &marks);
        Ok(())
    }

    /// Makes every scenario whose clock times are out of date stale, for the cause
    /// [`FullCause::NetEdit`]: the rule of a bulk change of positions, whose full update is
    /// cheaper than a refresh.
    pub(crate) fn clock_dirty_to_stale(&mut self) {
        if !self.clock_dirty {
            return;
        }
        self.clock_dirty = false;
        for st in &mut self.sv {
            if !st.stale && st.clock_times == ClockTimesState::OutOfDate {
                st.stale = true;
                self.stale_cause = FullCause::NetEdit;
            }
        }
    }
}
