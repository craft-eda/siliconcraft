//! The hierarchy index of a repair command as an analysis of the manager: built once, patched by
//! every commit of the command, leased by the command for its whole run.
//!
//! The value is patched by its writer (`keep` with the commit that came since), so it never
//! syncs from the log: a value that comes back is built again at the next request, and the
//! index inside it is only used at the epoch it describes (`get`). The marks, the blocked fixes
//! and the counters belong to one command and are never served to another. It does not cross a
//! step: it is history of the command, not a function of the snapshot.

use craft_api::diag::Diagnostic;
use craft_core::id::Epoch;
use craft_db::dont_touch::DontTouch;
use craft_db::{Db, Design, LibSet};
use craft_kernel::{Analysis, Env, Refresh, Rollback};

use crate::guard::Blocked;
use crate::segment::{Hier, HierDelta, HierWork, NetSegments};

/// A commit that patches the index: the epoch it started from, the epoch after it and what it
/// changed.
pub type Commit = (Epoch, Epoch, HierDelta);

/// The hierarchy index of a command: built once, patched by every commit.
pub struct HierState {
    /// Build a new index at every use, the reference of the tests.
    pub fresh: bool,
    /// Build the index with each instance of a block a leaf ([`Hier::new_cut`]): the top of a
    /// design with blocks that several instances use. Set by the command right after the lease.
    pub cut: bool,
    /// The index with the epoch of the design it describes.
    slot: Option<(Epoch, NetSegments)>,
    /// The work of the index at the last record, for the metrics of a round.
    seen: HierWork,
    /// The commit that the index has not been patched by yet.
    pub commit: Option<Commit>,
    /// The objects `set_dont_touch` marks, read from the first timer of the command.
    dont_touch: Option<DontTouch>,
    /// The fixes the marked objects stopped, for the notes at the end of the command.
    pub blocked: Blocked,
    /// The indices built so far, and the count at the last record: an index built since starts
    /// its work at zero, so the metrics of a round count it whole.
    built: u64,
    seen_built: u64,
    epoch: Epoch,
    /// The patches since each open mark, oldest first: going back to a mark undoes them on the
    /// index, so the index survives it.
    frames: Vec<(u64, Frame)>,
}

/// The patches since one mark.
#[derive(Debug, Default)]
struct Frame {
    deltas: Vec<HierDelta>,
    /// A commit since the mark needs a new build, so it cannot be undone on the index.
    lost: bool,
}

impl std::fmt::Debug for HierState {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("HierState")
            .field("fresh", &self.fresh)
            .field("built", &self.built)
            .finish_non_exhaustive()
    }
}

impl HierState {
    /// An empty state at `epoch`; `fresh` builds a new index at every use.
    #[must_use]
    pub fn new(fresh: bool, epoch: Epoch) -> Self {
        Self {
            fresh,
            cut: false,
            slot: None,
            seen: HierWork::default(),
            commit: None,
            dont_touch: None,
            blocked: Blocked::default(),
            built: 0,
            seen_built: 0,
            epoch,
            frames: Vec::new(),
        }
    }

    /// The indices built so far.
    #[must_use]
    pub fn built(&self) -> u64 {
        self.built
    }

    /// The marked objects of the command: `read` makes them from the first timer on the first
    /// call.
    pub fn marks(&mut self, read: impl FnOnce() -> DontTouch) -> DontTouch {
        self.dont_touch.get_or_insert_with(read).clone()
    }

    /// The marked objects read so far: empty before the first timer of the command.
    #[must_use]
    pub fn known_marks(&self) -> DontTouch {
        self.dont_touch.clone().unwrap_or_default()
    }

    /// Emits `OPT0090` for each object that stopped a fix since the last call, in object
    /// order, and forgets them: an object is named once per command.
    pub fn emit_blocked(&mut self, env: &mut Env, step: &str, design: &Design) {
        let blocked = std::mem::take(&mut self.blocked);
        for d in blocked.diagnostics(step, design, design) {
            env.emit(d);
        }
    }

    /// Drops the index and the commit that has not patched it: the next use builds a new one.
    /// For an undo of an edit that changed pins or nets.
    pub fn reset(&mut self) {
        self.slot = None;
        self.commit = None;
    }

    /// The hierarchy of `design`, the design at `epoch`: the index of the command when it
    /// describes this epoch, else a new build.
    ///
    /// # Errors
    /// `DB0225` from a build.
    pub fn get<'a>(
        &mut self,
        epoch: Epoch,
        design: &'a Design,
        libs: &'a LibSet,
    ) -> Result<Hier<'a>, Diagnostic> {
        match self.slot.take() {
            Some((at, idx)) if at == epoch && !self.fresh => {
                Ok(Hier::from_index(design, libs, idx))
            }
            _ => {
                self.built += 1;
                if self.cut {
                    Hier::new_cut(design, libs)
                } else {
                    Hier::new(design, libs)
                }
            }
        }
    }

    /// Keeps the index of `hier` for the next use, patched by the commit that came since
    /// (`commit`; the design was at `epoch` before it). An edit the patch does not cover drops
    /// the index: the next use builds a new one.
    pub fn keep(&mut self, hier: Hier<'_>, epoch: Epoch) {
        let mut idx = hier.into_index();
        if let Some((_, _, delta)) = &self.commit
            && let Some((_, f)) = self.frames.last_mut()
        {
            f.lost |= delta.needs_rebuild();
            f.deltas.push(delta.clone());
        }
        self.slot = match self.commit.take() {
            // A commit patches the index only when it started from the epoch the index
            // describes; any other commit drops the index.
            Some((base, e, delta)) if base == epoch => idx.apply(&delta).then_some((e, idx)),
            Some(_) => None,
            None => Some((epoch, idx)),
        };
    }

    /// Moves the index on over a commit that changes no pin, port or net (a placement): the
    /// index of the design at `from` describes the design at `to`. Any other state is left.
    pub fn advance(&mut self, from: Epoch, to: Epoch) {
        if self.commit.is_none()
            && let Some((at, _)) = self.slot.as_mut()
            && *at == from
        {
            *at = to;
        }
    }

    /// Records the work of the index since the last record as the metrics
    /// `<prefix>.hier.*` of `round`: builds and patches, the pins and ports the
    /// patches looked at and the rows they changed.
    pub fn record(&mut self, env: &mut Env, prefix: &str, round: u32, now: HierWork) {
        // A new index at every use starts its count at zero.
        let was = if self.fresh || self.built != self.seen_built {
            HierWork::default()
        } else {
            self.seen
        };
        let rows = [
            ("builds", was.builds, now.builds),
            ("patches", was.patches, now.patches),
            ("touched", was.touched, now.touched),
            ("rows", was.rows, now.rows),
        ];
        for (name, old, new) in rows {
            #[allow(clippy::cast_precision_loss, reason = "counts for metrics")]
            let v = new.saturating_sub(old) as f64;
            env.events
                .metric(Some(round), &format!("{prefix}.hier.{name}"), v);
        }
        self.seen = now;
        self.seen_built = self.built;
    }
}

/// Going back to a mark undoes the patches made since it on the index, newest first, so the
/// index describes the design at the mark and the next use does not build it again. A commit
/// that needed a new build since the mark drops the index.
impl Rollback for HierState {
    fn on_mark(&mut self, id: u64) {
        self.frames.push((id, Frame::default()));
    }

    fn on_back_to(&mut self, id: u64, db: &Db) {
        let mut lost = false;
        let mut undo: Vec<HierDelta> = Vec::new();
        while let Some((fid, f)) = self.frames.pop() {
            lost |= f.lost;
            undo.extend(f.deltas.iter().rev().map(HierDelta::inverse));
            if fid == id {
                break;
            }
        }
        self.commit = None;
        if lost {
            self.reset();
            return;
        }
        if let Some((at, idx)) = self.slot.as_mut() {
            if undo.iter().all(|d| idx.apply(d)) {
                *at = db.snapshot().epoch;
            } else {
                self.reset();
            }
        }
    }

    fn on_release(&mut self, id: u64) {
        let Some(at) = self.frames.iter().position(|(fid, _)| *fid == id) else {
            return;
        };
        let (_, f) = self.frames.remove(at);
        // The patches since the released mark belong to the mark below it.
        if at > 0 {
            let below = &mut self.frames[at - 1].1;
            below.lost |= f.lost;
            below.deltas.extend(f.deltas);
        }
    }
}

impl Analysis for HierState {
    const NAME: &'static str = "hier_state";
    const CROSSES_STEPS: bool = false;
    /// The value serves any command: the key is whether a new index is built at every use.
    type Scope = ();
    /// Whether a new index is built at every use.
    type Knobs = bool;

    fn build(db: &Db, _: &mut Env, (): &(), fresh: &bool) -> Result<Self, Diagnostic> {
        Ok(HierState::new(*fresh, db.snapshot().epoch))
    }

    fn epoch(&self) -> Epoch {
        self.epoch
    }

    /// The index does not cross a step ([`Analysis::CROSSES_STEPS`] is false), so no figure of
    /// a kept value is ever reported.
    fn bytes(&self) -> u64 {
        0
    }

    /// The value serves one command, never a second one at the same epoch.
    fn current(&self, _: &craft_db::Snapshot) -> bool {
        false
    }

    /// The writer patches the index with its own commits and the marks belong to one command,
    /// so a value that comes back is built again.
    fn sync(&mut self, _: &Db, _: &mut Env) -> Result<Refresh, Diagnostic> {
        Ok(Refresh::Rebuild)
    }
}
