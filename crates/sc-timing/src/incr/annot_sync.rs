//! The latency annotations of a timer after an edit: the entries are resolved to vertices
//! again, the pins whose rows changed are marked, and the notes of the entries left out are
//! made again.
//!
//! The table is the design's, not the constraints', so a change is no rebuild. The readers of
//! the latency at a pin are those of a changed propagated value there, and
//! `Timer::marks_of_pins` marks them: the pin itself, the ends of its cut cell arcs (the
//! launch paths of the pin), the endpoints of its check arcs, the latches it opens and the
//! I/O delays with it as reference pin.
//!
//! The entries are resolved again when the table changed, when the numbering of the vertices
//! changed (`incr::renumber` keeps the rows itself) and when a topology edit can change what
//! a name finds: it removed or joined something, or added a cell while some entry has no pin.
//! The work is one name lookup per entry, serial, which is small against the edit: the entries
//! are the clock gates, and a plain buffer insertion with every entry resolved does none.

use std::collections::BTreeSet;

use craft_api::diag::Diagnostic;
use craft_db::Design;
use craft_kernel::Job;

use super::dirty::Local;
use crate::annot::{LATENCY_ANNOTATIONS, LatencyAnnotations, resolve};
use crate::cons::fault::fault;
use crate::cons::{AnnotRow, LatencyIndex};
use crate::timer::Timer;

/// The value of the extension in `d`, if it has one. The timer holds it, so the allocation
/// cannot be reused for another table while the timer compares against it.
pub(crate) fn table_arc(d: &Design) -> Option<std::sync::Arc<dyn craft_db::Extension>> {
    d.extensions.get(LATENCY_ANNOTATIONS.name).cloned()
}

fn same_table(
    a: Option<&std::sync::Arc<dyn craft_db::Extension>>,
    b: Option<&std::sync::Arc<dyn craft_db::Extension>>,
) -> bool {
    match (a, b) {
        (None, None) => true,
        (Some(x), Some(y)) => {
            std::ptr::addr_eq(std::sync::Arc::as_ptr(x), std::sync::Arc::as_ptr(y))
        }
        _ => false,
    }
}

/// The vertices whose rows differ between `old` and `new`, ascending.
fn changed_pins(old: &[AnnotRow], new: &[AnnotRow]) -> BTreeSet<u32> {
    let key = |r: &AnnotRow| (r.vertex.0, r.clock.0, r.rf as u8, r.el as u8);
    let bits = |r: &AnnotRow| (key(r), r.value.to_bits());
    let a: BTreeSet<_> = old.iter().map(bits).collect();
    let b: BTreeSet<_> = new.iter().map(bits).collect();
    a.symmetric_difference(&b).map(|(k, _)| k.0).collect()
}

impl Timer {
    /// Whether a local update `local` can change what the names of the entries find.
    pub(crate) fn annot_names_may_move(&self, local: &Local) -> bool {
        let missing = self.annot_gone != (0, 0);
        local.topo.as_ref().is_some_and(|t| {
            !t.removed.is_empty()
                || !t.boundary.is_empty()
                || !t.ports.is_empty()
                || (missing && !(t.added.is_empty() && t.reconnected.is_empty()))
        })
    }

    /// [`Timer::sync_annotations`] when the table of `design` is another value than the one the
    /// timer resolved, or `local` can change what the names of the entries find.
    ///
    /// # Errors
    /// `KRN0002` or `KRN0003` from the job.
    pub(crate) fn sync_annotations_for(
        &mut self,
        design: &Design,
        local: &Local,
        job: &Job,
    ) -> Result<(), Diagnostic> {
        if !same_table(table_arc(design).as_ref(), self.annot_table.as_ref())
            || self.annot_names_may_move(local)
        {
            self.sync_annotations(design, job)?;
        }
        Ok(())
    }

    /// Resolves the annotations of `design` again and marks what the rows that changed reach,
    /// in every scenario whose values are not stale.
    ///
    /// # Errors
    /// `KRN0002` or `KRN0003` from the job.
    pub(crate) fn sync_annotations(
        &mut self,
        design: &Design,
        job: &Job,
    ) -> Result<(), Diagnostic> {
        let table = design
            .ext::<LatencyAnnotations>(&LATENCY_ANNOTATIONS)
            .cloned()
            .unwrap_or_default();
        self.annot_table = table_arc(design);
        let found = resolve(&table, &*self.src, &self.graph, &self.res);
        let changed = changed_pins(self.res.lat_index.annotations(), &found.rows);
        let notes = found.notes();
        self.annot_gone = (found.pin_gone.len(), found.clock_gone.len());
        // The notes of the entries left out are the last of the build notes.
        let at = self.build_notes.len() - self.annot_notes;
        self.annot_notes = notes.len();
        self.build_notes.splice(at.., notes);
        let li: &mut LatencyIndex = &mut self.res.lat_index;
        li.set_annotations(found.rows);
        if changed.is_empty() {
            return Ok(());
        }
        self.stats.annot_updates += 1;
        job.charge(changed.len() as u64)?;
        if fault!(AnnotNotMarked) {
            return Ok(());
        }
        let none = BTreeSet::new();
        let marks = self.marks_of_pins(&changed, &none, &[]);
        self.stats.annot_marks += (marks.fwd.len() + marks.ends.len()) as u64;
        for s in 0..self.sv.len() {
            if self.sv[s].stale {
                continue;
            }
            self.apply_clock_marks(s, &marks);
        }
        Ok(())
    }
}
