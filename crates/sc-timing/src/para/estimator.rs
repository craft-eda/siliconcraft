//! The parasitics estimator as a store with cursors: the wire model of each net entry, keyed by
//! the database net that names the flat net, and what changed since a version.
//!
//! The estimator cannot build an entry alone: what a net's model needs is partly timing state
//! (its pins in the timer's sink order, the sink capacitances, the unit RC class), which the
//! timer gives as a [`NetSpec`]. So [`Estimator::sync`] only invalidates: it reads the change log
//! of the database and the moves of the placement since its cursors and records the database
//! nets on changed or moved pins in its log ([`Estimator::dirty_since`]); a timer maps them to
//! its flat nets and asks for them again ([`Estimator::request`]). An entry is built again when
//! the spec it was built with differs from the one asked for (a resize, a sink order a re-level
//! changed, a moved pin, new members), so a reader never gets a model of another spec. A log
//! that no longer reaches back and a change of the whole placement mark every net; a failed
//! sync leaves the estimator in "rebuild all": every entry dropped, every net marked, no cursor.

use std::collections::{BTreeMap, VecDeque};
use std::hash::{Hash, Hasher};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use craft_api::diag::Diagnostic;
use craft_core::geom::Point;
use craft_core::id::{InstId, NetId};
use craft_db::{Db, Design, Epoch, MasterRef, PlacementView};
use craft_kernel::{Job, try_map};
use sc_steiner::Lut;

use sc_buffer::buffered::{BufNetIn, BufSink, BufWire, BufferedModel};

use super::buftable::{BufPiece, BufTable, BufWireKind};
use super::{
    NetSpec, NetWire, ParaEnv, RcState, TableWire, WireCtx, bounded_wire, net_tree, table_or,
    wire_of_spec, wire_of_spec_on,
};
use crate::wire::Fallback;

/// The most marks the log of [`Estimator::dirty_since`] keeps. One mark is a 4-byte net ID, so
/// the log is at most 256 KiB (the bound is by length, never by run time). A reader further
/// back rebuilds what it derived, which is what `None` tells it.
pub const DIRTY_LOG_LEN: usize = 1 << 16;

/// How many nets are timed with their stored network and how many with the estimate.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct RcSummary {
    /// Nets timed with their stored RC network.
    pub extracted: u64,
    /// Nets timed with the estimate: they have no stored network.
    pub not_extracted: u64,
    /// Nets timed with the estimate because their stored network is not usable.
    pub unusable: u64,
}

impl RcSummary {
    /// Counts one net of origin `s`.
    pub fn add(&mut self, s: RcState) {
        match s {
            RcState::Stored => self.extracted += 1,
            RcState::Estimated => self.not_extracted += 1,
            RcState::Unusable => self.unusable += 1,
        }
    }
}

/// The numbers of the estimators of this process.
static NEXT_ID: AtomicU64 = AtomicU64::new(0);

/// Where the pins of a source are: a placement view and the scratch masters of the estimator
/// (the cell of a resize under evaluation, whose pins sit elsewhere in the cell).
#[derive(Clone, Copy)]
pub struct Placed<'a> {
    /// The positions of instances and I/O pins.
    pub view: &'a dyn PlacementView,
    /// Instances whose master is read from here and not from the design.
    pub masters: &'a BTreeMap<InstId, MasterRef>,
}

/// No scratch master.
static NO_MASTERS: BTreeMap<InstId, MasterRef> = BTreeMap::new();

impl<'a> Placed<'a> {
    /// The positions of `view` with no scratch master.
    #[must_use]
    pub fn of(view: &'a dyn PlacementView) -> Placed<'a> {
        Placed {
            view,
            masters: &NO_MASTERS,
        }
    }

    /// The master of instance `i`: the scratch one, else `own` (the design's).
    #[must_use]
    pub fn master(&self, i: InstId, own: MasterRef) -> MasterRef {
        self.masters.get(&i).copied().unwrap_or(own)
    }
}

/// The answer to a request: per asked net, in order, its shared model and fallbacks, `None` for
/// a net with no wire model.
pub type Models = Vec<Option<(Arc<NetWire>, Vec<Fallback>)>>;

/// The 128-bit fingerprint of a spec, as two words so an entry needs no 16-byte alignment.
pub type Fingerprint = [u64; 2];

/// One entry: the model and the fingerprint of the spec it was built with. 24 bytes. A net a
/// buffered-net model selected has none: its row, with that fingerprint, is the timer's.
#[derive(Clone, Debug)]
struct Entry {
    wire: Arc<NetWire>,
    spec: Fingerprint,
}

/// What a request with a buffered-net model reads besides the specs.
#[derive(Clone, Copy, Debug)]
pub struct BufReq<'a> {
    /// The model.
    pub model: &'a dyn BufferedModel,
    /// How the wire of a selected net reaches it.
    pub wire: BufWireKind,
    /// The table of the timer that asks: a row of the same spec stays as it is.
    pub old: &'a BufTable,
}

/// The cost of a net in a split by cost of the requests with a model: a tree and an evaluation
/// per net, then the work per sink. The units are a data constant; only the split reads them.
const COST_PER_PIN: u32 = 8;

/// One answer of a request with a model.
enum Answer {
    /// No wire model.
    Nothing,
    /// The wire model of an unselected net.
    Wire {
        key: NetId,
        spec: Fingerprint,
        wire: Arc<NetWire>,
        fallbacks: Vec<Fallback>,
        new: bool,
    },
    /// The net is selected: its row is in the piece of its task. `kept`: the row of the timer
    /// that asks, of the same spec.
    Selected { key: NetId, kept: bool },
}

/// What one task of a request with a model made.
struct TaskOut {
    answers: Vec<Answer>,
    piece: BufPiece,
}

/// What the estimator did. Counts of work, never time.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ParaStats {
    /// Entries built (not taken from the cache).
    pub nets_rebuilt: u64,
    /// Requests answered from the cache.
    pub nets_reused: u64,
    /// Instances read from the moves of a placement.
    pub moves_read: u64,
    /// Times the estimator marked every net.
    pub all_marked: u64,
    /// Times the estimator dropped every entry ("rebuild all").
    pub rebuilds: u64,
}

/// The parasitics estimator: the wire models of the nets of one design with cursors on the
/// database and the placement.
///
/// Memory: one 24-byte slot per net ID (the ID space of the design's nets) and each built
/// model (64 bytes and 16 bytes per sink, shared with the timers that hold it), the fallbacks of
/// the nets that have one, the log (at most [`DIRTY_LOG_LEN`] marks of 4 bytes) and the scratch
/// masters of one evaluation.
#[derive(Debug)]
pub struct Estimator {
    id: u64,
    version: u64,
    /// The marks of the last versions, oldest first; mark `k` made version `floor + k + 1`.
    log: VecDeque<NetId>,
    /// The version before the oldest mark of `log`: a reader at an older version rebuilds.
    floor: u64,
    /// The database (`Db::id`) and the epoch the entries are of.
    db: Option<(u64, Epoch)>,
    /// The placement (`PlacementView::id`) and the version the entries are of.
    place: Option<(u64, u64)>,
    /// What the entries were built with besides their spec.
    ctx: Option<WireCtx>,
    /// The fingerprint of the buffered-net model and its wire path the entries were decided
    /// with; a new model gives every net a new decision.
    model: Option<(u64, BufWireKind)>,
    /// By the ID of the net that names the flat net.
    entries: Vec<Option<Entry>>,
    /// The fallbacks of the entries that have any, by the ID of the net that names the flat net.
    fallbacks: BTreeMap<u32, Vec<Fallback>>,
    /// The scratch masters of an evaluation.
    masters: BTreeMap<InstId, MasterRef>,
    /// The load terminals from which a net gets the strip bound of its wire instead of a
    /// Steiner tree ([`bounded_wire`]); `None` builds a tree for every net.
    bound: Option<u32>,
    /// The estimate from the extraction tables the timers built on this store use.
    table: Option<Arc<TableWire>>,
    stats: ParaStats,
}

impl Default for Estimator {
    fn default() -> Self {
        Self::new()
    }
}

impl Estimator {
    /// The bytes the entries of the cache hold, each counted at the size of its row (the
    /// models behind a shared pointer are counted once per entry that holds one).
    #[must_use]
    pub fn bytes(&self) -> u64 {
        use std::mem::size_of;
        let rows = self.entries.len() * size_of::<Option<Entry>>()
            + self.log.len() * size_of::<NetId>()
            + self.fallbacks.len() * size_of::<(u32, Vec<Fallback>)>();
        rows as u64
    }

    /// An empty estimator with no cursor, at version 0.
    #[must_use]
    pub fn new() -> Estimator {
        Estimator {
            id: NEXT_ID.fetch_add(1, Ordering::Relaxed),
            version: 0,
            log: VecDeque::new(),
            floor: 0,
            db: None,
            place: None,
            ctx: None,
            model: None,
            entries: Vec::new(),
            fallbacks: BTreeMap::new(),
            masters: BTreeMap::new(),
            bound: None,
            table: None,
            stats: ParaStats::default(),
        }
    }

    /// An empty estimator whose nets with at least `terminals` load terminals (sinks and
    /// output ports) get the strip bound of their wire ([`bounded_wire`], `TIM0419`) instead
    /// of a Steiner tree: the cost of such a net is linear in its pins.
    #[must_use]
    pub fn bounded(terminals: u32) -> Estimator {
        Estimator {
            bound: Some(terminals),
            ..Estimator::new()
        }
    }

    /// An empty estimator that builds models as this one does (the same terminal bound).
    #[must_use]
    pub fn fresh(&self) -> Estimator {
        Estimator {
            bound: self.bound,
            table: self.table.clone(),
            ..Estimator::new()
        }
    }

    /// Gives the timers built on this store the estimate from the extraction tables: the rates
    /// of the field priced on the trees of the nets, and the networks the table holds for the
    /// nets of the global route. A table that is not the one the entries were built with makes
    /// the next request build every net again.
    pub fn set_table(&mut self, table: Option<Arc<TableWire>>) {
        self.table = table;
    }

    /// The estimate from the extraction tables, if any.
    #[must_use]
    pub fn table(&self) -> Option<Arc<TableWire>> {
        self.table.clone()
    }

    /// The terminal bound of [`Estimator::bounded`], `None` for an estimator that builds a
    /// tree for every net.
    #[must_use]
    pub fn bound(&self) -> Option<u32> {
        self.bound
    }

    /// A number that no other estimator of this process has. A cursor on the estimator
    /// matches only when this and the version both match.
    #[must_use]
    pub fn id(&self) -> u64 {
        self.id
    }

    /// The version: one more for every net marked, and one more for every "rebuild all".
    #[must_use]
    pub fn version(&self) -> u64 {
        self.version
    }

    /// What the estimator did so far.
    #[must_use]
    pub fn stats(&self) -> ParaStats {
        self.stats
    }

    /// The database nets marked after version `since`, sorted and without repeats. `None` when
    /// the log no longer reaches back to `since` (at most [`DIRTY_LOG_LEN`] marks, or a
    /// "rebuild all" since) or `since` is a version this estimator has not reached: the reader
    /// asks for every net again.
    #[must_use]
    pub fn dirty_since(&self, since: u64) -> Option<Vec<NetId>> {
        if since > self.version || since < self.floor {
            return None;
        }
        let skip = usize::try_from(since - self.floor).ok()?;
        let mut v: Vec<NetId> = self.log.iter().skip(skip).copied().collect();
        v.sort_unstable();
        v.dedup();
        Some(v)
    }

    /// The positions of `view` with the scratch masters of this estimator.
    #[must_use]
    pub fn placed<'a>(&'a self, view: &'a dyn PlacementView) -> Placed<'a> {
        Placed {
            view,
            masters: &self.masters,
        }
    }

    /// Gives instance `inst` the scratch master `m` for the positions of its pins (`None`: the
    /// design's again) and returns the scratch master it had. The cone of a move puts the old
    /// one back from its journal.
    pub fn swap_master(&mut self, inst: InstId, m: Option<MasterRef>) -> Option<MasterRef> {
        match m {
            Some(m) => self.masters.insert(inst, m),
            None => self.masters.remove(&inst),
        }
    }

    /// Brings the cursors to the latest snapshot of `db` and to `placement`, and marks the
    /// database nets on the pins that changed or moved since. Builds nothing.
    ///
    /// Every net is marked (the log starts again, so a reader at an earlier version asks for
    /// every net) when the estimator had no cursor, the change log of `db` does not reach back
    /// to its epoch, a bulk change of the netlist, the placement or the floorplan happened, or
    /// `placement` is another view (another ID) or no longer reaches back to its version. A
    /// cursor matches only when ID and version both match. The entries stay: an entry is
    /// shared only for a request of its own spec, which holds every position it read.
    ///
    /// Charges `job` one unit per change set read and per instance moved.
    ///
    /// # Errors
    /// `KRN0002` or `KRN0003` from the job. The estimator is then in "rebuild all": every entry
    /// dropped, every net marked and no cursor.
    pub fn sync(
        &mut self,
        db: &Db,
        placement: &dyn PlacementView,
        job: &Job,
    ) -> Result<(), Diagnostic> {
        let r = self.sync_inner(db, placement, job);
        if r.is_err() {
            self.rebuild_all();
            self.db = None;
            self.place = None;
        }
        r
    }

    fn sync_inner(
        &mut self,
        db: &Db,
        placement: &dyn PlacementView,
        job: &Job,
    ) -> Result<(), Diagnostic> {
        let snap = db.snapshot();
        let here = (placement.id(), placement.version());
        // The committed placement of this database must be of its latest snapshot: its moves
        // are the change log, which is read to the latest epoch.
        if here.0 == craft_db::DesignPlacement::id_of(db.id()) && here.1 != snap.epoch.0 {
            return Err(Diagnostic::new(
                crate::codes::INVARIANT,
                format!(
                    "the committed placement given is of epoch {}; the database is at epoch {}",
                    here.1, snap.epoch.0
                ),
            ));
        }
        if self.db == Some((db.id(), snap.epoch)) && self.place == Some(here) {
            return Ok(());
        }
        let mut all = false;
        let mut nets: Vec<NetId> = Vec::new();
        // The database.
        match self.db {
            Some((id, e)) if id == db.id() => {
                if e != snap.epoch {
                    job.charge(1)?;
                    match db.changes_since(e) {
                        Some(d) if !(d.netlist || d.all_placement || d.floorplan) => {
                            for &n in &d.nets {
                                nets.push(n);
                                self.drop_dead(&snap.design, n);
                            }
                            for &i in &d.insts {
                                pin_nets(&snap.design, i, &mut nets);
                            }
                        }
                        _ => all = true,
                    }
                }
            }
            _ => all = true,
        }
        // The placement.
        match self.place {
            Some((id, v)) if id == here.0 => {
                if v != here.1 {
                    match placement.moved_since(v) {
                        Some(moved) => {
                            job.charge(moved.len() as u64)?;
                            self.stats.moves_read += moved.len() as u64;
                            for i in moved {
                                pin_nets(&snap.design, i, &mut nets);
                            }
                        }
                        None => all = true,
                    }
                }
            }
            _ => all = true,
        }
        if all {
            self.mark_all();
        } else {
            for n in nets {
                self.mark(n);
            }
        }
        self.db = Some((db.id(), snap.epoch));
        self.place = Some(here);
        Ok(())
    }

    /// Records a mark of net `n`, dropping the oldest when the log is full.
    fn mark(&mut self, n: NetId) {
        self.version += 1;
        if self.log.len() == DIRTY_LOG_LEN {
            self.log.pop_front();
            self.floor += 1;
        }
        self.log.push_back(n);
    }

    /// Drops the entry of net `n` when the net is gone.
    fn drop_dead(&mut self, d: &Design, n: NetId) {
        let gone = n.raw() >= d.nets.len() || !*d.nets.alive.get(n.raw());
        if gone && let Some(e) = self.entries.get_mut(n.index()) {
            *e = None;
            self.fallbacks.remove(&n.raw());
        }
    }

    /// Marks every net: the log starts again, so a reader at any earlier version asks for
    /// every net.
    fn mark_all(&mut self) {
        self.version += 1;
        self.log.clear();
        self.floor = self.version;
        self.stats.all_marked += 1;
    }

    /// "Rebuild all": every entry dropped and every net marked.
    fn rebuild_all(&mut self) {
        self.entries.clear();
        self.fallbacks.clear();
        self.mark_all();
        self.stats.rebuilds += 1;
    }

    /// The models of `nets`, in their order: `spec_of` gives the key (the database net that names
    /// the flat net) and the spec of a net, `None` for a net with no wire model. An entry whose
    /// spec and context equal the request is shared; every other one is built, one net per item
    /// of a fallible parallel map, and stored.
    ///
    /// # Errors
    /// The error of the lowest net that fails (`TIM0401` for a pin without a location, the unit
    /// RC errors).
    pub fn request(
        &mut self,
        ctx: &WireCtx,
        lut: &Lut,
        nets: &[u32],
        spec_of: impl Fn(u32) -> Option<(NetId, NetSpec)> + Sync,
    ) -> Result<Models, Diagnostic> {
        self.enter(ctx, None);
        let built = self.answer(ctx, lut, nets, spec_of)?;
        let mut out = Vec::with_capacity(built.len());
        for b in built {
            let Some((key, fp, wire, fb, new)) = b else {
                out.push(None);
                continue;
            };
            if new {
                self.stats.nets_rebuilt += 1;
                if key.index() >= self.entries.len() {
                    self.entries.resize(key.index() + 1, None);
                }
                self.entries[key.index()] = Some(Entry {
                    wire: Arc::clone(&wire),
                    spec: fp,
                });
                if fb.is_empty() {
                    self.fallbacks.remove(&key.raw());
                } else {
                    self.fallbacks.insert(key.raw(), fb.clone());
                }
            } else {
                self.stats.nets_reused += 1;
            }
            out.push(Some((wire, fb)));
        }
        Ok(out)
    }

    /// Drops the entries when they were made in another context or with another model.
    fn enter(&mut self, ctx: &WireCtx, model: Option<(u64, BufWireKind)>) {
        if self.ctx.as_ref() != Some(ctx) || self.model != model {
            self.entries.clear();
            self.fallbacks.clear();
            self.ctx = Some(ctx.clone());
            self.model = model;
        }
    }

    /// As [`Estimator::request`] with the buffered-net model of `req`: per net the tree (or the
    /// strip bound) first, once, then the model on it. A selected net gets its row in the pieces
    /// (in net order, one piece per task of a split by cost) and no wire model; any other net
    /// its wire model from the same tree. A selected net has no entry: its row is the timer's. `pins_of` is the pins of a net, for the split.
    ///
    /// # Errors
    /// As [`Estimator::request`].
    pub fn request_buffered(
        &mut self,
        ctx: &WireCtx,
        lut: &Lut,
        nets: &[u32],
        spec_of: impl Fn(u32) -> Option<(NetId, NetSpec)> + Sync,
        req: &BufReq<'_>,
        pins_of: impl Fn(u32) -> u32 + Sync,
    ) -> Result<(Models, Vec<BufPiece>), Diagnostic> {
        self.enter(ctx, Some((req.model.fingerprint(), req.wire)));
        let tasks = self.answer_buffered(ctx, lut, nets, spec_of, req, pins_of)?;
        let mut out = Vec::with_capacity(nets.len());
        let mut pieces = Vec::with_capacity(tasks.len());
        for t in tasks {
            for a in t.answers {
                match a {
                    Answer::Nothing => out.push(None),
                    Answer::Selected { key, kept } => {
                        if kept {
                            self.stats.nets_reused += 1;
                        } else {
                            self.stats.nets_rebuilt += 1;
                        }
                        self.drop_entry(key);
                        out.push(None);
                    }
                    Answer::Wire {
                        key,
                        spec,
                        wire,
                        fallbacks,
                        new,
                    } => {
                        if new {
                            self.stats.nets_rebuilt += 1;
                            self.store(key, Arc::clone(&wire), spec, &fallbacks);
                        } else {
                            self.stats.nets_reused += 1;
                        }
                        out.push(Some((wire, fallbacks)));
                    }
                }
            }
            pieces.push(t.piece);
        }
        Ok((out, pieces))
    }

    /// As [`Estimator::request_buffered`], for scratch models (the cone of a move): nothing of
    /// the estimator changes.
    ///
    /// # Errors
    /// As [`Estimator::request`].
    pub fn scratch_buffered(
        &self,
        ctx: &WireCtx,
        lut: &Lut,
        nets: &[u32],
        spec_of: impl Fn(u32) -> Option<(NetId, NetSpec)> + Sync,
        req: &BufReq<'_>,
        pins_of: impl Fn(u32) -> u32 + Sync,
    ) -> Result<(Models, Vec<BufPiece>), Diagnostic> {
        let tasks = self.answer_buffered(ctx, lut, nets, spec_of, req, pins_of)?;
        let mut out = Vec::with_capacity(nets.len());
        let mut pieces = Vec::with_capacity(tasks.len());
        for t in tasks {
            out.extend(t.answers.into_iter().map(|a| match a {
                Answer::Wire {
                    wire, fallbacks, ..
                } => Some((wire, fallbacks)),
                Answer::Nothing | Answer::Selected { .. } => None,
            }));
            pieces.push(t.piece);
        }
        Ok((out, pieces))
    }

    /// Stores the model of net `key`.
    fn store(&mut self, key: NetId, wire: Arc<NetWire>, spec: Fingerprint, fallbacks: &[Fallback]) {
        if key.index() >= self.entries.len() {
            self.entries.resize(key.index() + 1, None);
        }
        self.entries[key.index()] = Some(Entry { wire, spec });
        if fallbacks.is_empty() {
            self.fallbacks.remove(&key.raw());
        } else {
            self.fallbacks.insert(key.raw(), fallbacks.to_vec());
        }
    }

    /// Net `key` has no model any more.
    fn drop_entry(&mut self, key: NetId) {
        if let Some(e) = self.entries.get_mut(key.index()) {
            *e = None;
        }
        self.fallbacks.remove(&key.raw());
    }

    /// The tasks of a request with a model: nets cut by [`COST_PER_PIN`] per pin (`cost_ranges`),
    /// so a net of ten thousand sinks is a task of its own and short nets share one; errors from
    /// the lowest net; each task writes its own piece, so the rows are the same at any thread
    /// count. Peak memory: the tree of one net per thread, plus the sinks of the selected nets
    /// in the pieces until the table has copied them.
    fn answer_buffered(
        &self,
        ctx: &WireCtx,
        lut: &Lut,
        nets: &[u32],
        spec_of: impl Fn(u32) -> Option<(NetId, NetSpec)> + Sync,
        req: &BufReq<'_>,
        pins_of: impl Fn(u32) -> u32 + Sync,
    ) -> Result<Vec<TaskOut>, Diagnostic> {
        let same_ctx = self.ctx.as_ref() == Some(ctx)
            && self.model == Some((req.model.fingerprint(), req.wire));
        let env = ctx.env(lut);
        let prefix = craft_kernel::row_offsets(nets.len(), |i| {
            pins_of(nets[i]).saturating_mul(COST_PER_PIN)
        })
        .ok_or_else(|| {
            Diagnostic::new(
                crate::codes::INVARIANT,
                "the pins of the nets of one request do not fit 32 bits",
            )
        })?;
        let tasks = craft_kernel::cost_ranges(&prefix);
        try_map(&tasks, |_, r| {
            let mut t = TaskOut {
                answers: Vec::with_capacity(r.len()),
                piece: BufPiece::default(),
            };
            let mut sinks = Vec::new();
            for &n in &nets[r.clone()] {
                let Some((key, spec)) = spec_of(n) else {
                    t.answers.push(Answer::Nothing);
                    continue;
                };
                let a = self.answer_one(
                    &env,
                    same_ctx,
                    (n, key, &spec),
                    req,
                    &mut t.piece,
                    &mut sinks,
                )?;
                t.answers.push(a);
            }
            Ok(t)
        })
    }

    /// The answer for net `n` with the key `key` and the spec `spec`.
    fn answer_one(
        &self,
        env: &ParaEnv<'_>,
        same_ctx: bool,
        (n, key, spec): (u32, NetId, &NetSpec),
        req: &BufReq<'_>,
        piece: &mut BufPiece,
        sinks: &mut Vec<BufSink>,
    ) -> Result<Answer, Diagnostic> {
        let fp = fingerprint(spec);
        if same_ctx
            && let Some(Some(e)) = self.entries.get(key.index())
            && e.spec == fp
        {
            let fallbacks = self.fallbacks.get(&key.raw()).cloned().unwrap_or_default();
            return Ok(Answer::Wire {
                key,
                spec: fp,
                wire: Arc::clone(&e.wire),
                fallbacks,
                new: false,
            });
        }
        let bounded = self
            .bound
            .is_some_and(|b| spec.pins.len().saturating_sub(1) >= b as usize);
        let mut tree = None;
        if spec.buffered_ok {
            if piece.keep(n, fp, req.old) {
                return Ok(Answer::Selected { key, kept: true });
            }
            sinks.clear();
            sinks.extend(spec.pins[1..].iter().enumerate().map(|(i, p)| BufSink {
                at: p.at,
                cap_ff: [spec.sink_caps[0][i], spec.sink_caps[1][i]],
            }));
            let wire = match req.wire {
                BufWireKind::Tree => BufWire::Tree(tree.insert(net_tree(env, spec)?)),
                BufWireKind::Bound => {
                    let strips = super::strips_of(env, spec)?;
                    BufWire::Bound {
                        total_um: strips.length(),
                        path_um: strips.path_along + strips.path_across,
                    }
                }
            };
            let q = BufNetIn {
                group: 0,
                drive: spec.drive,
                driver_at: spec.pins[0].at,
                sinks,
                wire,
            };
            if piece.eval(n, fp, req.model, &q) {
                return Ok(Answer::Selected { key, kept: false });
            }
        }
        let (w, fb) = table_or(env, key, spec, || {
            if bounded {
                bounded_wire(env, spec)
            } else if let Some(t) = &tree {
                wire_of_spec_on(env, spec, t)
            } else {
                wire_of_spec(env, spec)
            }
        })?;
        Ok(Answer::Wire {
            key,
            spec: fp,
            wire: Arc::new(w),
            fallbacks: fb,
            new: true,
        })
    }

    /// As [`Estimator::request`], for scratch models (the cone of a move): an entry of the same
    /// spec is shared, nothing is stored and nothing of the estimator changes.
    ///
    /// # Errors
    /// As [`Estimator::request`].
    pub fn scratch(
        &self,
        ctx: &WireCtx,
        lut: &Lut,
        nets: &[u32],
        spec_of: impl Fn(u32) -> Option<(NetId, NetSpec)> + Sync,
    ) -> Result<Models, Diagnostic> {
        Ok(self
            .answer(ctx, lut, nets, spec_of)?
            .into_iter()
            .map(|b| b.map(|(_, _, w, fb, _)| (w, fb)))
            .collect())
    }

    /// The answer to a request: per net the key, the fingerprint, the model, its fallbacks and
    /// whether it was built.
    #[allow(clippy::type_complexity, reason = "one tuple per answered net")]
    fn answer(
        &self,
        ctx: &WireCtx,
        lut: &Lut,
        nets: &[u32],
        spec_of: impl Fn(u32) -> Option<(NetId, NetSpec)> + Sync,
    ) -> Result<Vec<Option<(NetId, Fingerprint, Arc<NetWire>, Vec<Fallback>, bool)>>, Diagnostic>
    {
        let same_ctx = self.ctx.as_ref() == Some(ctx) && self.model.is_none();
        let env = ctx.env(lut);
        try_map(nets, |_, &n| {
            let Some((key, spec)) = spec_of(n) else {
                return Ok(None);
            };
            let fp = fingerprint(&spec);
            if same_ctx
                && let Some(Some(e)) = self.entries.get(key.index())
                && e.spec == fp
            {
                let fb = self.fallbacks.get(&key.raw()).cloned().unwrap_or_default();
                return Ok(Some((key, fp, Arc::clone(&e.wire), fb, false)));
            }
            let bounded = self
                .bound
                .is_some_and(|b| spec.pins.len().saturating_sub(1) >= b as usize);
            let (w, fb) = table_or(&env, key, &spec, || {
                if bounded {
                    bounded_wire(&env, &spec)
                } else {
                    wire_of_spec(&env, &spec)
                }
            })?;
            Ok(Some((key, fp, Arc::new(w), fb, true)))
        })
    }

    /// The model of the entry of `key` and the fingerprint of the spec it was built with.
    #[must_use]
    pub fn entry(&self, key: NetId) -> Option<(&NetWire, Fingerprint)> {
        self.entries
            .get(key.index())
            .and_then(Option::as_ref)
            .map(|e| (&*e.wire, e.spec))
    }

    /// The keys of the entries, ascending.
    pub fn keys(&self) -> impl Iterator<Item = NetId> + '_ {
        self.entries
            .iter()
            .enumerate()
            .filter(|(_, e)| e.is_some())
            .map(|(k, _)| NetId::new(u32::try_from(k).unwrap_or(u32::MAX)))
    }

    /// The cursors of the estimator, for tests: database and placement.
    #[cfg(test)]
    #[allow(clippy::type_complexity, reason = "the two cursors as they are stored")]
    pub(crate) fn cursors(&self) -> (Option<(u64, Epoch)>, Option<(u64, u64)>) {
        (self.db, self.place)
    }

    /// Tests: gives the entry of the highest key another model and keeps its spec, so the
    /// entry is no longer the model of its spec.
    #[cfg(test)]
    pub(crate) fn corrupt_last_entry(&mut self) {
        self.corrupt_last_entry_with(|w| w.pi[0].c1 += 1.0);
    }

    /// Tests: changes the model of the entry of the highest key with `f` and keeps its spec.
    #[cfg(test)]
    pub(crate) fn corrupt_last_entry_with(&mut self, f: impl FnOnce(&mut NetWire)) {
        let e = self
            .entries
            .iter_mut()
            .rev()
            .flatten()
            .next()
            .expect("an entry");
        let mut w = (*e.wire).clone();
        f(&mut w);
        e.wire = Arc::new(w);
    }
}

/// The database nets of the pins of instance `i` in `d`; none for an instance that is gone.
fn pin_nets(d: &Design, i: InstId, out: &mut Vec<NetId>) {
    if i.raw() >= d.insts.len() || !*d.insts.alive.get(i.raw()) {
        return;
    }
    for p in d.pins_of(i) {
        if let Some(n) = *d.pins.net.get(p.raw()) {
            out.push(n);
        }
    }
}

/// A 128-bit fingerprint of everything of `spec` the model reads: the pins (location and ID,
/// in order), the sink capacitances (bits), the unit class and what a buffered-net model reads of
/// the driver. The name is for messages only.
/// Two runs of `std::hash::DefaultHasher::new()` with different prefixes. That hasher has fixed
/// keys, so it gives the same value for the same input within one build; a fingerprint is
/// compared within one process only and never stored, so the fast hasher is used on this
/// per-net path rather than one that is stable across builds.
#[must_use]
pub fn fingerprint(spec: &NetSpec) -> Fingerprint {
    let run = |salt: u8| {
        let mut h = std::hash::DefaultHasher::new();
        salt.hash(&mut h);
        spec.pins.len().hash(&mut h);
        for p in &spec.pins {
            p.at.map(|Point { x, y }| (x, y)).hash(&mut h);
            p.id.hash(&mut h);
        }
        for caps in &spec.sink_caps {
            caps.len().hash(&mut h);
            for c in caps {
                c.to_bits().hash(&mut h);
            }
        }
        spec.clock_unit.hash(&mut h);
        spec.buffered_ok.hash(&mut h);
        spec.drive.hash(&mut h);
        // The stored network by content: a pointer could be reused by another network.
        match &spec.stored {
            None => 0_u8.hash(&mut h),
            Some(rc) => {
                1_u8.hash(&mut h);
                rc.nodes.len().hash(&mut h);
                for nd in &rc.nodes {
                    nd.pin.map(craft_core::id::PinId::raw).hash(&mut h);
                    (nd.at.x, nd.at.y).hash(&mut h);
                    nd.layer.map(craft_core::id::LayerId::raw).hash(&mut h);
                }
                rc.res.len().hash(&mut h);
                for &(a, b, r) in &rc.res {
                    (a, b, r.to_bits()).hash(&mut h);
                }
                for g in &rc.gnd {
                    g.to_bits().hash(&mut h);
                }
            }
        }
        h.finish()
    };
    [run(0), run(1)]
}

#[cfg(test)]
#[path = "estimator_tests.rs"]
mod tests;
