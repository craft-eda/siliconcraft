//! The hierarchy index of a repair command as an analysis of the manager: built once, patched by
//! every commit of the command, leased by the command for its whole run.
//!
//! The index is patched by its writer (`keep` with the commit that came since) and is only used
//! at the epoch it describes (`get`). The value crosses a step: its sync ([`Analysis::sync`])
//! moves the index on over the commits since that touch no pin, port or net (a placement) and
//! drops it over any other, and clears what belongs to one command (the marks, the blocked fixes
//! and the work counters), so a command never sees the state of another. A value that comes back
//! with no commit since is served as it is.

use sc_api::diag::Diagnostic;
use sc_core::id::Epoch;
use sc_db::dont_touch::DontTouch;
use sc_db::{Db, Design, LibSet};
use sc_kernel::{Analysis, Env, Refresh, Rollback};

use crate::guard::Blocked;
use crate::segment::{Hier, HierDelta, HierWork, NetSegments};

/// A commit that patches the index: the epoch it started from, the epoch after it and what it
/// changed.
pub type Commit = (Epoch, Epoch, HierDelta);

/// The hierarchy index of a command: built once, patched by every commit.
pub struct HierState {
    /// Build a new index at every use, the reference of the tests.
    pub fresh: bool,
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
            slot: None,
            seen: HierWork::default(),
            commit: None,
            dont_touch: None,
            blocked: Blocked::default(),
            built: 0,
            seen_built: 0,
            epoch,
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
    /// `OPT0003` from a build.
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
                Hier::new(design, libs)
            }
        }
    }

    /// Keeps the index of `hier` for the next use, patched by the commit that came since
    /// (`commit`; the design was at `epoch` before it). An edit the patch does not cover drops
    /// the index: the next use builds a new one.
    pub fn keep(&mut self, hier: Hier<'_>, epoch: Epoch) {
        let mut idx = hier.into_index();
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

impl Rollback for HierState {}

impl Analysis for HierState {
    const NAME: &'static str = "hier_state";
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

    fn bytes(&self) -> u64 {
        self.slot.as_ref().map_or(0, |(_, idx)| idx.bytes() as u64)
    }

    /// Never current: the state of the command that had the value is cleared by [`sync`], so the
    /// next command starts as on a new one.
    ///
    /// [`sync`]: Analysis::sync
    fn current(&self, _: &sc_db::Snapshot) -> bool {
        false
    }

    /// Clears the marks, the blocked fixes and the work counters of the command that had the
    /// value, and brings the index to the epoch of `db` over the commits that change no pin,
    /// port or net; any other commit, or a log that does not reach, drops the index. The work is
    /// charged to the meter: the clearing and the move are constant work, so none is.
    fn sync(&mut self, db: &Db, _: &mut Env) -> Result<Refresh, Diagnostic> {
        let epoch = db.snapshot().epoch;
        self.slot = self.slot.take().and_then(|(at, idx)| {
            if at == epoch {
                return Some((at, idx));
            }
            let d = db.changes_since(at)?;
            placement_only(&d).then_some((epoch, idx))
        });
        self.commit = None;
        self.dont_touch = None;
        self.blocked = Blocked::default();
        self.seen = self
            .slot
            .as_ref()
            .map_or_else(HierWork::default, |(_, i)| i.work());
        self.seen_built = self.built;
        self.epoch = epoch;
        Ok(Refresh::Synced)
    }
}

/// Whether the commits of `d` change no pin, port, net, instance or library: the hierarchy index
/// of the design before them describes the design after them.
fn placement_only(d: &sc_db::Dirty) -> bool {
    !(d.topology
        || d.library
        || d.names
        || d.netlist
        || d.constraints
        || !d.nets.is_empty()
        || !d.port_nets.is_empty()
        || !d.ports.is_empty()
        || !d.added.is_empty()
        || !d.removed.is_empty()
        || !d.footprint.is_empty()
        || !d.dp_regions.is_empty())
}
