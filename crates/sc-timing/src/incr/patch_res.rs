//! The resolution of the constraints on a hit of the log of its queries: the timer keeps its
//! graph, values and tag slots, resolves the constraints again on the patched graph and
//! patches in what changed when that is only the pins of the lists of exceptions.
//!
//! A hit is a name, a removed object or a touched net of a topology edit that a query looked
//! at (`cons::log`). Whether the resolution changed is then found by resolving again
//! ([`Timer::plan_resolution`], the phases `patch_res/{input,case,resolve,trace,diff}`) and
//! comparing with the old one on the one graph (`incr::why::list_diffs` on the vertices). The
//! resolution is patched when
//! - the exceptions have the same shape (`why::same_shape`) and the clock lists of every list
//!   are equal,
//! - every other table of the clocks and ports is equal, as the tables are (the readers
//!   index them by position),
//! - the case analysis (seeds and diagnostics) and the trace of the clock network (its
//!   diagnostics, no error) are equal.
//!
//! Anything else builds the timer again, as before. What differs is then, per list of an
//! exception, the vertices that joined or left it. [`Timer::apply_resolution`] puts the new
//! resolution, its log and its notes in place and marks the vertices by the role of the list
//! (`patch_res/mark`); the incremental update does the rest. The marking rules and why they
//! suffice are on the design page `incremental-timing`.
//!
//! Work and memory: one resolution of the whole constraints (the work of a build's
//! resolution, in parallel inside it), the old and the new resolution and log at once until
//! the patch is applied, then one pass over the differences of the lists (parallel per
//! exception). The counting of a hit and the marking are serial and the size of the edit.

use std::collections::BTreeSet;

use craft_api::diag::{Diagnostic, Severity};
use craft_db::Snapshot;
use craft_kernel::Job;

use super::Again;
use super::why::{HitDiff, List, ListDiff, count_hit, list_diffs, same_shape};
use crate::cons::fault::fault;
use crate::cons::{ExcKind, PORT_TABLES};
use crate::graph::{ArcKind, NONE};
use crate::timer::{
    Timer, constrained_at, listed_endpoints, loose_note, notes_of, resolution_notes,
};
use crate::types::VertexId;

/// What a hit of the log is answered with.
pub(crate) enum Resolve {
    /// The resolution differs in more than the pins of the lists: build the timer again.
    Rebuild,
    /// The resolution that replaces the old one, with the lists that differ.
    Patch(Box<Patch>),
}

/// A resolution to patch in.
pub(crate) struct Patch {
    again: Again,
    diffs: Vec<ListDiff>,
}

/// The marks of a patch of the resolution, see `Timer::marks_of`.
struct Marks {
    fwd: BTreeSet<u32>,
    ends: BTreeSet<u32>,
    latch_d: BTreeSet<u32>,
    flags: Vec<(u32, bool)>,
}

impl Timer {
    /// Resolves the constraints again on the graph of this timer after an edit that hit the
    /// log of their queries, counts the hit (`IncrStats::resolution_hits` and the counters of
    /// what differs) and says whether the difference can be patched in. `fresh` are the
    /// vertices the topology edit made, sorted.
    ///
    /// # Errors
    /// The errors of [`Timer::resolve_again`].
    pub(crate) fn plan_resolution(
        &mut self,
        snap: &Snapshot,
        fresh: &[u32],
        job: &Job,
    ) -> Result<Resolve, Diagnostic> {
        let live = job.live();
        let _phase = live.phase("patch_res");
        let Ok(again) = self.resolve_again(snap, job)? else {
            // The constraints do not resolve: the build reports why.
            HitDiff::default().add_to(&mut self.stats);
            return Ok(Resolve::Rebuild);
        };
        let c = again.specs;
        self.stats.specs_keyed_evaluated += c.keyed_evaluated;
        self.stats.specs_replayed += c.replayed;
        self.stats.specs_unkeyed += c.unkeyed;
        self.stats.specs_hier += c.hier;
        live.note(
            "resolution specs",
            &format!(
                "keyed evaluated {}, replayed {}, unkeyed {}, hierarchy {} (nested specifications \
                 count in their parent too; the time is in the phases of the resolution)",
                c.keyed_evaluated, c.replayed, c.unkeyed, c.hier
            ),
        );
        let _phase = live.phase("diff");
        let (old, new) = (&self.res, &again.res);
        let shape_equal = old.exceptions.len() == new.exceptions.len()
            && old
                .exceptions
                .iter()
                .zip(&new.exceptions)
                .all(|(x, y)| same_shape(x, y));
        let case_equal = again.case_pins == self.case_pins && again.case_notes == self.case_notes;
        // The tables are read by position: one that differs is not patched, and the counters
        // tell the port tables from the clock ones.
        let tables = old.table_differences(new);
        let ports_eq = !tables.iter().any(|t| PORT_TABLES.contains(t));
        let clocks_eq = tables.iter().all(|t| PORT_TABLES.contains(t));
        let trace_equal = !again
            .trace_diags
            .iter()
            .any(|d| d.severity() == Severity::Error)
            && notes_of(&again.trace_diags) == self.trace_notes;
        let diffs = if shape_equal {
            list_diffs(&old.exceptions, &new.exceptions)
        } else {
            Vec::new()
        };
        let mut d = HitDiff {
            shape_equal,
            clocks_equal: clocks_eq,
            ports_equal: ports_eq,
            case_equal,
            ..HitDiff::default()
        };
        let g = &self.graph;
        count_hit(
            &diffs,
            |v| !g.is_live(v) || fresh.binary_search(&v).is_ok(),
            |v| self.holds_slots(v),
            &mut d,
        );
        d.add_to(&mut self.stats);
        let patchable = (shape_equal || fault!(PatchShapeIgnored))
            && (case_equal || fault!(PatchCaseIgnored))
            && (tables.is_empty()
                || (fault!(PatchPortsIgnored) && tables.iter().all(|t| PORT_TABLES.contains(t))))
            && trace_equal
            && !diffs.iter().any(|l| l.clocks_differ);
        Ok(if patchable {
            Resolve::Patch(Box::new(Patch { again, diffs }))
        } else {
            Resolve::Rebuild
        })
    }

    /// Puts the resolution of `patch` in the place of the old one and marks what its lists
    /// changed (see the module comment): the resolution with its index, the log of its
    /// queries, its notes (the notes of the build, the flags of the endpoints that are timed
    /// and the note of those that are not) and the marks of the update of every scenario that
    /// is not stale.
    ///
    /// # Errors
    /// `KRN0002` or `KRN0003` from the job, charged before anything changes.
    pub(crate) fn apply_resolution(&mut self, patch: Patch, job: &Job) -> Result<(), Diagnostic> {
        let live = job.live();
        let _phase = live.phase("patch_res");
        let _mark = live.phase("mark");
        let Patch { mut again, diffs } = patch;
        let Marks {
            mut fwd,
            mut ends,
            latch_d,
            mut flags,
        } = self.marks_of(&again, &diffs);
        if fault!(PatchMarksLostAtManyThreads) && craft_kernel::threads() > 1 {
            fwd.clear();
        }
        flags.sort_unstable();
        flags.dedup();
        let marks = (fwd.len() + ends.len() + latch_d.len() + flags.len()) as u64;
        job.charge(marks)?;

        // The resolution, its log and its notes.
        let kept_touch =
            fault!(PatchDontTouchKept).then(|| std::mem::take(&mut self.res.dont_touch));
        self.res_notes = notes_of(&again.res_diags);
        self.trace_notes = notes_of(&again.trace_diags);
        let notes = resolution_notes(
            std::mem::take(&mut again.res_diags),
            std::mem::take(&mut again.trace_diags),
            &again.res,
            &self.clk,
        );
        // The annotations are the design's, not the constraints': the new resolution keeps them.
        let annot = self.res.lat_index.annotations().to_vec();
        self.res = again.res;
        self.res.lat_index.set_annotations(annot);
        if let Some(t) = kept_touch {
            self.res.dont_touch = t;
        }
        if !fault!(PatchLogKept) {
            self.qlog = again.qlog;
        }
        if !fault!(PatchNotesKept) {
            // The notes of the resolution take the place of the old ones; the notes after them
            // (among them the note of the endpoints with no capture clock) move by the change
            // of their number.
            let old = self.notes_res.clone();
            let (start, new_len) = (old.start, notes.len());
            self.build_notes.splice(old.clone(), notes);
            self.notes_res = start..start + new_len;
            self.notes_loose = self.notes_loose + new_len - old.len();
        }
        for &(ep, now) in &flags {
            self.constrained[ep as usize] = now;
        }
        if !flags.is_empty() && !fault!(PatchNotesKept) {
            self.refresh_loose_note();
        }
        self.stats.resolution_patched += 1;
        self.stats.patch_marks += marks;
        ends.extend(flags.iter().map(|f| f.0));

        // The marks, in every scenario whose values are not stale (a stale one runs in full).
        let starts: BTreeSet<u32> = fwd.union(&latch_d).copied().collect();
        for s in 0..self.sv.len() {
            if self.sv[s].stale || (s != 0 && fault!(PatchFirstScenarioOnly)) {
                continue;
            }
            for &v in &fwd {
                self.mark_fwd_at(s, v);
            }
            let st = &mut self.sv[s];
            st.pending.ends.extend(ends.iter().copied());
            // A backstop: the backward pass marks the same endpoint whenever its required
            // times change, which a flag that flips with the `-to` list of a maximum delay
            // always does.
            for &(ep, _) in &flags {
                st.figures.mark(ep);
            }
            st.pending.tag_check = true;
            st.notes_stale = true;
            st.pending.latches = true;
            if !self.latches.is_empty() {
                st.latch_start.extend(starts.iter().copied());
            }
        }
        Ok(())
    }

    /// The marks of the lists that `diffs` changed, in the order of the exceptions (see the
    /// module comment): the vertices whose values are computed again, the endpoints whose
    /// check is, the data pins of latches and the endpoints whose flag of being timed flips.
    fn marks_of(&self, again: &Again, diffs: &[ListDiff]) -> Marks {
        let g = &self.graph;
        // The marks, in the order of the exceptions: `fwd` are vertices whose values are
        // computed again, `ends` endpoints whose check is, `latch_d` data pins of latches.
        let mut fwd: BTreeSet<u32> = BTreeSet::new();
        let mut ends: BTreeSet<u32> = BTreeSet::new();
        let mut latch_d: BTreeSet<u32> = BTreeSet::new();
        // The endpoints a maximum delay starts or stops being a way to time, with the flag.
        let mut flags: Vec<(u32, bool)> = Vec::new();
        for d in diffs {
            let exc = &again.res.exceptions[d.exc];
            let live = d.vertices.iter().copied().filter(|&v| g.is_live(v));
            match d.list {
                List::Through(_) => {
                    if !fault!(PatchThroughUnmarked) {
                        fwd.extend(live);
                    }
                }
                List::From => {
                    for p in live {
                        fwd.insert(p);
                        if fault!(PatchFromPinOnly) {
                            continue;
                        }
                        // A launch at a clock pin, or at the data pin of a latch, starts at
                        // the end of the cut arcs of the pin.
                        for a in g.fanout.row(p as usize) {
                            let ai = a.0 as usize;
                            if g.arcs.cut[ai] && matches!(g.arcs.kind[ai], ArcKind::Cell(_)) {
                                fwd.insert(g.arcs.to[ai]);
                            }
                        }
                    }
                }
                List::To => {
                    let skipped = fault!(PatchToTrackedDropped) && exc.is_tracked();
                    for v in live {
                        let ep = self.ep_of[v as usize];
                        if ep == NONE {
                            continue;
                        }
                        if !skipped && !fault!(PatchToUnmarked) {
                            ends.insert(ep);
                        }
                        if !skipped
                            && !fault!(PatchLatchUnsettled)
                            && self.latch_ix[ep as usize] != NONE
                        {
                            latch_d.insert(v);
                        }
                        if matches!(exc.kind, ExcKind::MaxDelay(_)) && !fault!(PatchConstrainedKept)
                        {
                            let now = constrained_at(
                                g,
                                &self.clk,
                                &self.out_delays,
                                &again.res,
                                &self.endpoints[ep as usize],
                                self.tied.contains(VertexId(v)),
                            );
                            if now != self.constrained[ep as usize] {
                                flags.push((ep, now));
                            }
                        }
                    }
                }
            }
        }
        Marks {
            fwd,
            ends,
            latch_d,
            flags,
        }
    }

    /// Makes the note of the endpoints with no capture clock again from the flags of the
    /// endpoints: the one function of the build gives its text, and the note goes where the
    /// build puts it (`notes_loose`).
    pub(crate) fn refresh_loose_note(&mut self) {
        let loose = craft_kernel::compact(self.endpoints.len(), |i| {
            !self.constrained[i] && !self.tied.contains(self.endpoints[i].vertex)
        });
        if self.loose_noted {
            self.build_notes.remove(self.notes_loose);
        }
        self.loose_noted = !loose.is_empty();
        if self.loose_noted {
            let names = listed_endpoints(self.src.names(), &self.graph, &self.endpoints, &loose);
            let note: Diagnostic = loose_note(loose.len(), &names.join(", "));
            self.build_notes.insert(self.notes_loose, note);
        }
    }
}
