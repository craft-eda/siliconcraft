//! A congestion estimator as an analysis of the pass contract: [`CongestionAnalysis`] puts a
//! provider of `sc-grid` on the typed store of `craft_kernel::Analyses`.
//!
//! The key. The scope is what the host names (the provider id, the grid and layers of the step), the knobs are the knob
//! values the host reads, the input files are the ones the host declares ([`Host::inputs`]);
//! the manager digests them once per step. A key that differs builds the value again.
//!
//! The sync. The value is at an epoch. A later epoch maps what the database says changed
//! ([`Dirty`]) onto what the provider does ([`change_of`]): a rebuild when the floorplan, the
//! library or the netlist as a whole changed or the log does not reach the epoch; every net
//! when the placement changed in bulk, an instance was added or removed, the connectivity
//! changed, or the net count of the view is not the one of the last update; otherwise the nets named as changed and the nets of
//! the instances that moved or changed their footprint. A provider that is exactly incremental
//! then equals a fresh estimate (`UpdateKind`), and one that rebuilds does so.
//!
//! The rollback. A holder of the lease that updates the provider with a view of its own
//! ([`CongestionAnalysis::update_with`]) takes the value off the database. The value notes it,
//! and the next request estimates every net of the database again. A value that went back with
//! a mark ([`Rollback`]) is so the one a fresh estimate gives, bit for bit
//! ([`CongestionAnalysis::state_digest`]), and no copy of the provider is kept per mark. The
//! hooks of a mark do nothing: the value is never given a request while it is leased, so the
//! state of a holder update is still off the database when the mark is taken back.
//!
//! Parallelism, determinism and memory are those of the provider. The adapter adds a sorted
//! list of net numbers (4 bytes per dirty net) per sync and nothing per mark.
//! The mapping of the dirty records is serial and proportional to the change.

use std::fmt::Debug;
use std::path::PathBuf;

use craft_api::diag::Diagnostic;
use craft_api::knob::KnobValues;
use craft_core::id::{Epoch, InstId, NetId};
use craft_db::Db;
use craft_db::journal::Dirty;
use craft_kernel::{Analysis, Env, Job, Refresh, Rollback};

use crate::congestion::{Changed, CongestionEstimator, DemandView, DirtySet, PlacedView};
use crate::resource::ResourceModel;

/// How the database is read as a placement: the pins of every net, and the nets an edit of the
/// database touches.
pub trait PlacementSource: Send + Sync {
    /// The placement of the database as a view. The pins of a net are the same, in the same
    /// order, for the same database.
    ///
    /// `job` is the budget and cancel of the step.
    ///
    /// # Errors
    /// What the source reports (a pin that has no place), a spent budget or a cancel.
    fn view<'a>(&'a self, db: &'a Db, job: &Job) -> Result<Box<dyn PlacedView + 'a>, Diagnostic>;

    /// The number of the net in the view, `None` for a net the view does not hold.
    fn net_index(&self, net: NetId) -> Option<u32>;

    /// Appends the numbers of the nets that have a pin on `inst`. Returns false when the source
    /// cannot say, which makes the change every net.
    fn inst_nets(&self, db: &Db, inst: InstId, out: &mut Vec<u32>) -> bool;
}

/// What a host builds: the provider, the model it plans on and the source of the placement.
pub struct Hosting<E, X> {
    /// The provider, before its first update.
    pub estimator: E,
    /// The resource model of its updates.
    pub res: ResourceModel,
    /// The placement it estimates.
    pub source: Box<dyn PlacementSource>,
    /// What the host keeps beside the provider for its readers (the model of the placement, the
    /// layers).
    pub extra: X,
    /// The notes the build emitted, in order, which a reader emits again when it is served the
    /// value without a build, so the output does not depend on reuse.
    pub notes: Vec<Diagnostic>,
}

/// What a source factory opens: the source and what the host keeps of the placement.
pub struct Opened<X> {
    /// The placement as a source.
    pub source: Box<dyn PlacementSource>,
    /// What the host keeps of the model of the placement.
    pub extra: X,
    /// The notes of reading the placement, in order.
    pub notes: Vec<Diagnostic>,
    /// Database units per micron.
    pub dbu_per_um: u32,
}

/// Builds the source of the placement of a snapshot, for a host that is generic over how the
/// placement is read.
pub trait SourceFactory: Send + Sync + 'static {
    /// What the host keeps of the model of the placement.
    type Extra: Send + Sync + 'static;

    /// Reads the placement of `snap`.
    ///
    /// # Errors
    /// What the reading reports, a spent budget or a cancel.
    fn open(snap: &craft_db::Snapshot, job: &Job) -> Result<Opened<Self::Extra>, Diagnostic>;
}

/// The registrar of one provider: the crate that knows the database and the kit gives a marker
/// type that builds the provider. (The estimator type cannot carry this: the crate that
/// registers it owns neither the trait nor the estimator.)
pub trait Host: Send + Sync + 'static {
    /// The provider.
    type Estimator: CongestionEstimator + Sync + 'static;

    /// The part of the design or the model the value covers: the provider and its settings.
    type Scope: Clone + PartialEq + Debug + Send + Sync + 'static;

    /// What the host keeps beside the provider.
    type Extra: Send + Sync + 'static;

    /// The name of the analysis, for messages and the report.
    const NAME: &'static str;

    /// The files the provider reads that are no part of the database. The default is none.
    #[must_use]
    fn inputs(_scope: &Self::Scope, _knobs: &KnobValues) -> Vec<PathBuf> {
        Vec::new()
    }

    /// True when a change of the database makes the value built again (what the provider
    /// builds from the design besides the pins, such as the capacity, depends on it). The default
    /// is false.
    #[must_use]
    fn rebuild_on(_d: &Dirty) -> bool {
        false
    }

    /// Builds the provider of `scope` on the snapshot of `db`.
    ///
    /// # Errors
    /// What the host reports.
    fn open(
        scope: &Self::Scope,
        db: &Db,
        env: &mut Env,
        knobs: &KnobValues,
    ) -> Result<Hosting<Self::Estimator, Self::Extra>, Diagnostic>;
}

/// What a change of the database means for the provider.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Change {
    /// The model or the whole design changed: build again.
    Rebuild,
    /// Every net is dirty.
    All,
    /// These nets, ascending, no duplicates.
    Nets(Vec<u32>),
}

/// Maps the dirty records of the database onto what the provider must do.
#[must_use]
pub fn change_of(d: &Dirty, db: &Db, source: &dyn PlacementSource) -> Change {
    if d.floorplan || d.library || d.netlist {
        return Change::Rebuild;
    }
    if d.all_placement || d.topology || !d.added.is_empty() || !d.removed.is_empty() {
        return Change::All;
    }
    let mut nets: Vec<u32> = Vec::with_capacity(d.nets.len());
    for &n in &d.nets {
        match source.net_index(n) {
            Some(i) => nets.push(i),
            // A net the view does not know: the view changed in a way the records do not name.
            None => return Change::All,
        }
    }
    for &i in d.moved.iter().chain(&d.footprint) {
        if !source.inst_nets(db, i, &mut nets) {
            return Change::All;
        }
    }
    nets.sort_unstable();
    nets.dedup();
    Change::Nets(nets)
}

/// A provider on the typed store of analyses.
pub struct CongestionAnalysis<H: Host> {
    est: H::Estimator,
    res: ResourceModel,
    source: Box<dyn PlacementSource>,
    scope: H::Scope,
    extra: H::Extra,
    notes: Vec<Diagnostic>,
    /// No reader has had the value since the build.
    fresh: std::sync::atomic::AtomicBool,
    at: Epoch,
    /// The net count of the last update.
    nets: usize,
    /// The state is not the one of the database: the next request estimates every net.
    off: bool,
}

impl<H: Host> Debug for CongestionAnalysis<H> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CongestionAnalysis")
            .field("scope", &self.scope)
            .field("at", &self.at)
            .field("nets", &self.nets)
            .field("off", &self.off)
            .finish_non_exhaustive()
    }
}

impl<H: Host> CongestionAnalysis<H> {
    /// The provider.
    #[must_use]
    pub fn estimator(&self) -> &H::Estimator {
        &self.est
    }

    /// The demand after the last update.
    #[must_use]
    pub fn demand(&self) -> &dyn DemandView {
        self.est.demand()
    }

    /// The resource model the provider plans on.
    #[must_use]
    pub fn resource(&self) -> &ResourceModel {
        &self.res
    }

    /// The scope of the value.
    #[must_use]
    pub fn scope(&self) -> &H::Scope {
        &self.scope
    }

    /// What the host keeps beside the provider.
    #[must_use]
    pub fn extra(&self) -> &H::Extra {
        &self.extra
    }

    /// The notes of the build, for a reader to emit again when it is served the value: empty
    /// for the first reader after the build (the build emitted them), all of them after.
    #[must_use]
    pub fn replayed_notes(&self) -> &[Diagnostic] {
        if self.fresh.swap(false, std::sync::atomic::Ordering::Relaxed) {
            &[]
        } else {
            &self.notes
        }
    }

    /// The digest of the incremental state of the provider.
    #[must_use]
    pub fn state_digest(&self) -> [u8; 32] {
        self.est.state_digest()
    }

    /// True when the state is not the one of the database, so the next request estimates it
    /// again.
    #[must_use]
    pub fn is_off(&self) -> bool {
        self.off
    }

    /// An update with a view of the holder (a trial placement): the value is off the database
    /// until the next request, which estimates it from the database again.
    ///
    /// # Errors
    /// The errors of the provider.
    pub fn update_with(
        &mut self,
        view: &dyn PlacedView,
        dirty: DirtySet<'_>,
        job: &Job,
    ) -> Result<Changed, Diagnostic> {
        self.off = true;
        let c = self.est.update(view, dirty, &self.res, job)?;
        self.nets = view.net_count();
        Ok(c)
    }

    fn estimate(&mut self, db: &Db, dirty: Option<&[u32]>, env: &Env) -> Result<(), Diagnostic> {
        let view = self.source.view(db, &env.job)?;
        let dirty = match dirty {
            Some(n) if view.net_count() == self.nets => DirtySet::Nets(n),
            _ => DirtySet::All,
        };
        // The phase of the provider is open around its update, as a consumer opens it.
        let _phase = env.live.phase(self.est.meta().phase);
        self.est.update(&*view, dirty, &self.res, &env.job)?;
        self.nets = view.net_count();
        Ok(())
    }
}

/// The value has no history of its own: a holder update takes it off the database until the
/// next request estimates it again, so what a mark takes back is taken back with it.
impl<H: Host> Rollback for CongestionAnalysis<H> {}

impl<H: Host> Analysis for CongestionAnalysis<H> {
    const NAME: &'static str = H::NAME;
    const CROSSES_STEPS: bool = false;
    type Scope = H::Scope;
    type Knobs = KnobValues;

    fn inputs(scope: &H::Scope, knobs: &KnobValues) -> Vec<PathBuf> {
        H::inputs(scope, knobs)
    }

    /// Not counted: a value of this type never crosses a step, so no figure is reported.
    fn bytes(&self) -> u64 {
        0
    }

    fn build(
        db: &Db,
        env: &mut Env,
        scope: &H::Scope,
        knobs: &KnobValues,
    ) -> Result<Self, Diagnostic> {
        let h = H::open(scope, db, env, knobs)?;
        let mut v = CongestionAnalysis {
            est: h.estimator,
            res: h.res,
            source: h.source,
            scope: scope.clone(),
            extra: h.extra,
            notes: h.notes,
            fresh: std::sync::atomic::AtomicBool::new(true),
            at: db.snapshot().epoch,
            nets: 0,
            off: false,
        };
        v.estimate(db, None, env)?;
        Ok(v)
    }

    fn epoch(&self) -> Epoch {
        self.at
    }

    fn current(&self, snap: &craft_db::Snapshot) -> bool {
        !self.off && self.at == snap.epoch
    }

    fn sync(&mut self, db: &Db, env: &mut Env) -> Result<Refresh, Diagnostic> {
        let change = if self.off {
            Change::All
        } else if let Some(d) = db.changes_since(self.at) {
            if H::rebuild_on(&d) {
                Change::Rebuild
            } else {
                change_of(&d, db, &*self.source)
            }
        } else {
            Change::Rebuild
        };
        match change {
            Change::Rebuild => return Ok(Refresh::Rebuild),
            Change::All => self.estimate(db, None, env)?,
            Change::Nets(n) => {
                if !n.is_empty() {
                    self.estimate(db, Some(&n), env)?;
                }
            }
        }
        self.at = db.snapshot().epoch;
        self.off = false;
        Ok(Refresh::Synced)
    }
}
