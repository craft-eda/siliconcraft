//! The database: snapshots, epochs and the undo journal.

use std::any::{Any, TypeId};
use std::collections::VecDeque;
use std::hash::BuildHasher as _;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError, RwLock, Weak};

use craft_core::id::{Epoch, NameId};

use crate::checkpoint::CheckpointError;
use crate::checkpoint::reader::Reader;
use crate::checkpoint::sections::to_design;
use crate::column::Column;
use crate::design::Design;
use crate::error::DbError;
use crate::ext::SectionRegistry;
use crate::journal::{Dirty, Group};
use crate::txn::Txn;

/// An immutable, consistent view of the design at one epoch. Holding it keeps its data alive.
#[derive(Clone, Debug)]
pub struct Snapshot {
    /// The design.
    pub design: Design,
    /// The epoch of this view.
    pub epoch: Epoch,
}

/// A cloneable handle that reads the latest snapshot from any thread.
///
/// The writer holds the lock only to swap the pointer at publish.
#[derive(Clone, Debug)]
pub struct SnapshotSource {
    current: Arc<RwLock<Snapshot>>,
}

/// Equality-only witness of a database source allocation. It cannot read or retain its value.
#[derive(Debug)]
pub struct DbSourceIdentity(Weak<RwLock<Snapshot>>);

impl DbSourceIdentity {
    /// True only for witnesses created from the same source root.
    #[must_use]
    pub fn same_db(&self, other: &Self) -> bool {
        self.0.ptr_eq(&other.0)
    }
}

impl SnapshotSource {
    /// The latest published snapshot.
    #[must_use]
    pub fn latest(&self) -> Snapshot {
        self.current
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    /// True if `other` reads the same database, not just an equal one.
    #[must_use]
    pub fn same_db(&self, other: &SnapshotSource) -> bool {
        Arc::ptr_eq(&self.current, &other.current)
    }

    fn publish(&self, snap: Snapshot) {
        let mut guard = self.current.write().unwrap_or_else(PoisonError::into_inner);
        let old = std::mem::replace(&mut *guard, snap);
        drop(guard);
        drop(old);
    }
}

/// Journal groups and the boundary between applied and redo groups.
#[derive(Clone, Copy, Debug)]
pub struct HistoryState<'a> {
    /// Groups in commit order, including the redo tail.
    pub groups: &'a [Group],
    /// Number of applied groups.
    pub applied: usize,
}

/// What a commit, undo or redo changed.
#[derive(Clone, Debug)]
pub struct Change {
    /// The newly published epoch.
    pub epoch: Epoch,
    /// The records changed.
    pub dirty: Dirty,
    /// The notes of the transaction hooks of the extensions ([`Extension::absorb`]), in
    /// extension name order. Empty for undo and redo.
    ///
    /// [`Extension::absorb`]: crate::Extension::absorb
    pub notes: Vec<craft_api::diag::Diagnostic>,
}

/// The next free ID of each table. It only grows, so an ID is never reused.
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub struct HighWater {
    /// The next free module ID.
    pub modules: u32,
    /// The next free instance ID.
    pub insts: u32,
    /// The next free net ID.
    pub nets: u32,
    /// The next free pin ID.
    pub pins: u32,
    /// The next free port ID.
    pub ports: u32,
    /// The next free bus ID.
    pub buses: u32,
    /// The next free placement row ID.
    pub rows: u32,
    /// The next free track pattern ID.
    pub tracks: u32,
    /// The next free I/O pin ID.
    pub iopins: u32,
    /// The next free blockage ID.
    pub blockages: u32,
    /// The next free region ID.
    pub regions: u32,
    /// The next free region rectangle row.
    pub region_rects: u32,
    /// The next free group ID.
    pub groups: u32,
    /// The next free route segment ID.
    pub segs: u32,
    /// The next free via ID.
    pub vias: u32,
    /// The next free via definition ID.
    pub via_defs: u32,
    /// The next free gcell grid pattern ID.
    pub gcell_grid: u32,
    /// The next free datapath region ID.
    pub dp_regions: u32,
}

/// The most epochs the change log of [`Db::changes_since`] keeps. Measured with `cargo xtask
/// bench timing --change-log` on `ibex-small`: a timer 384 epochs behind updates in 0.73 of the
/// time a new timer needs, one 512 epochs behind in 1.05, one 768 epochs behind in 0.94, so a
/// reader further back than about 512 epochs does no better than to build again, and the log
/// need not reach back further. A lower undo limit ([`Db::set_undo_limit`]) bounds the log to
/// as many epochs. See the page `design/timing/timing-speed`.
pub const CHANGE_LOG_LEN: usize = 512;

/// The hash of a name text: a fast hash with seeded keys, so a file cannot choose names that
/// collide; no output depends on it. A large design interns many million names.
type NameHasher = hashbrown::DefaultHashBuilder;

/// The IDs of the name store, hashed by their text: one ID and the high half of the hash of
/// its text per name, and no second copy of the text. The table grows and looks a name up by
/// that half alone, so it reads the text of a name from the column only to confirm a match:
/// the names of a large design may be on disk ([`crate::Txn::spill`]).
#[derive(Debug, Default, Clone)]
struct NameIndex {
    table: hashbrown::HashTable<Tagged>,
    hasher: NameHasher,
}

/// A name ID with the high half of the hash of its text.
#[derive(Debug, Clone, Copy)]
struct Tagged {
    id: NameId,
    tag: u32,
}

/// The hash the table files a name of tag `tag` under: the tag spread over all 64 bits, so
/// that both the bucket (the low bits) and the control byte (the high bits) vary with it.
fn spread(tag: u32) -> u64 {
    u64::from(tag).wrapping_mul(0x9E37_79B9_7F4A_7C15)
}

impl NameIndex {
    /// The high half of the hash of `s`.
    fn tag(&self, s: &str) -> u32 {
        u32::try_from(self.hasher.hash_one(s) >> 32).unwrap_or_default()
    }

    /// The ID of `s` in `names`, if it is there.
    fn find(&self, names: &Column<Arc<str>>, s: &str) -> Option<NameId> {
        self.find_tagged(names, s, self.tag(s))
    }

    /// The ID of `s`, whose tag is `tag`, in `names`, if it is there.
    fn find_tagged(&self, names: &Column<Arc<str>>, s: &str, tag: u32) -> Option<NameId> {
        self.table
            .find(spread(tag), |e| {
                e.tag == tag && name_at(names, e.id.raw()) == s
            })
            .map(|e| e.id)
    }

    /// Adds `id`, whose text has the tag `tag` and which the table does not hold.
    fn insert_tagged(&mut self, id: NameId, tag: u32) {
        self.table
            .insert_unique(spread(tag), Tagged { id, tag }, |e| spread(e.tag));
    }

    /// Adds every name of `names` to an empty index; `Err` with the row of the first name
    /// that appears twice.
    fn fill(&mut self, names: &Column<Arc<str>>) -> Result<(), u32> {
        use rayon::prelude::*;
        /// Names hashed at once: the hashes of a batch are in memory together.
        const BATCH: u32 = 1 << 20;
        /// Names per chunk of the column.
        const ROWS: usize = crate::checkpoint::CHUNK_ROWS as usize;
        let (table, hasher) = (&mut self.table, &self.hasher);
        let rehash = |e: &Tagged| spread(e.tag);
        table.reserve(names.len() as usize, rehash);
        let mut start = 0;
        while start < names.len() {
            let end = start.saturating_add(BATCH).min(names.len());
            let hash = |k: u32| {
                u32::try_from(hasher.hash_one(name_at(names, k)) >> 32).unwrap_or_default()
            };
            // Few names are hashed here: a parallel pass would start the thread pool for nothing.
            let digests: Vec<u32> = if end - start < 1 << 16 {
                (start..end).map(hash).collect()
            } else {
                (start..end).into_par_iter().map(hash).collect()
            };
            for (row, tag) in (start..end).zip(digests) {
                // The name is read only when another one has a hash that looks the same.
                let same =
                    |e: &Tagged| e.tag == tag && name_at(names, e.id.raw()) == name_at(names, row);
                match table.entry(spread(tag), same, rehash) {
                    hashbrown::hash_table::Entry::Occupied(_) => return Err(row),
                    hashbrown::hash_table::Entry::Vacant(v) => {
                        v.insert(Tagged {
                            id: NameId::new(row),
                            tag,
                        });
                    }
                }
            }
            // The text of the names so far is not needed again: the few earlier names read
            // to tell two of one tag apart are read from the file once more. One release
            // for the batch, since each one interrupts every thread of the process.
            let to = if end == names.len() {
                names.chunk_count()
            } else {
                end as usize / ROWS
            };
            names.let_go_run(0..to);
            start = end;
        }
        Ok(())
    }
}

/// Name `k`, read from where it is stored when its chunk was not read, so that indexing the
/// names of an open checkpoint keeps none of them in memory.
pub(crate) fn name_at(names: &Column<Arc<str>>, k: u32) -> &str {
    match names.peek(k).map(std::str::from_utf8) {
        Some(Ok(s)) => s,
        _ => names.get(k),
    }
}

/// One derived value: its type, the epoch it is for and the value.
type Derived = (TypeId, Epoch, Arc<dyn Any + Send + Sync>);

/// Values a reader derives from a snapshot and keeps with the database: one per type, valid for the
/// epoch it was made for. It lives and dies with the database.
#[derive(Debug, Default)]
struct DerivedCache {
    slots: Mutex<Vec<Derived>>,
}

/// The next [`Db::id`].
static NEXT_ID: AtomicU64 = AtomicU64::new(0);

/// The database: the current design, the name store and the journal. One writer.
#[derive(Debug)]
pub struct Db {
    source: SnapshotSource,
    current: Arc<Snapshot>,
    /// Finds the ID of a text in `names`; the text itself is held by `names` alone.
    index: NameIndex,
    names: Column<Arc<str>>,
    pub(crate) hwm: HighWater,
    last_epoch: u64,
    /// The epoch at the last step or command boundary.
    epoch_base: u64,
    history: Vec<Group>,
    /// Number of groups in `history` that are applied; the rest is the redo tail.
    applied: usize,
    undo_limit: usize,
    /// The records of each published epoch, oldest first.
    log: VecDeque<(Epoch, Dirty)>,
    /// The log holds every epoch after this one.
    log_floor: u64,
    /// The most epochs the log keeps.
    log_len: usize,
    id: u64,
    derived: DerivedCache,
    /// The marks that are open, oldest first: they pin the journal groups from `at` on.
    marks: Vec<OpenMark>,
    /// The marks opened so far, for their identity.
    next_mark: u64,
    /// Counts the events that end every open mark (a step boundary, a recovery, a compaction, a
    /// checkpoint load).
    era: u64,
    /// The groups `trim` dropped so far, so a mark names a group by a number that trimming does
    /// not move.
    trimmed: u64,
}

/// An open mark, as the database keeps it.
#[derive(Debug, Clone, Copy)]
struct OpenMark {
    id: u64,
    /// The groups applied at the mark, counted from the first group ever, trimmed or not.
    at: u64,
}

/// A point of the journal a caller can come back to: the groups committed after it are taken
/// back by [`Db::back_to`]. While it is open the journal keeps the groups from it on, so the
/// undo limit may be exceeded for the life of the mark. A mark ends with [`Db::back_to`] or
/// [`Db::release_mark`], or when the history ends (a step boundary, a command recovery, a
/// compaction, a checkpoint load).
#[derive(Debug, PartialEq, Eq)]
#[must_use = "an open mark pins the journal until it is released or used"]
pub struct Mark {
    db: u64,
    era: u64,
    id: u64,
    at: u64,
    epoch: Epoch,
}

impl Mark {
    /// The number that tells this mark from the others of its database.
    #[must_use]
    pub fn id(&self) -> u64 {
        self.id
    }

    /// The epoch the database was at when the mark was opened.
    #[must_use]
    pub fn epoch(&self) -> Epoch {
        self.epoch
    }
}

/// Private recovery owners, transferred only by the opaque command capability.
pub(crate) struct CommandState {
    current: Arc<Snapshot>,
    history: Vec<Group>,
    applied: usize,
    names: Column<Arc<str>>,
    hwm: HighWater,
    last_epoch: u64,
    epoch_base: u64,
    undo_limit: usize,
    log_len: usize,
    source: DbSourceIdentity,
    id: u64,
}

impl Default for Db {
    fn default() -> Self {
        Self::new()
    }
}

impl Db {
    /// Current generation, published epoch and last issued epoch, without a snapshot owner.
    #[must_use]
    pub fn command_revision(&self) -> (u32, Epoch, Epoch) {
        (
            self.current.design.generation,
            self.current.epoch,
            Epoch(self.last_epoch),
        )
    }
    /// Capture accepted state before executing a serialized command, then set its
    /// diagnostic epoch base without clearing journal, redo or change log.
    ///
    /// Clones full journal owners using ordinary engine allocation. The caller keeps
    /// one active checkpoint in its serialized command slot and explicitly accepts or
    /// restores it after command, policy and save completion. See [`crate::CommandCheckpoint`].
    pub fn begin_command_checkpoint(&mut self) -> crate::CommandCheckpoint {
        let saved = CommandState {
            current: Arc::clone(&self.current),
            history: self.history.clone(),
            applied: self.applied,
            names: self.names.clone(),
            hwm: self.hwm,
            last_epoch: self.last_epoch,
            epoch_base: self.epoch_base,
            undo_limit: self.undo_limit,
            log_len: self.log_len,
            source: self.source_identity(),
            id: self.id,
        };
        self.epoch_base = self.last_epoch;
        crate::CommandCheckpoint::new(saved)
    }

    /// Restore owners only after checked epoch preflight. A refusal leaves both
    /// the capability and current database unchanged.
    pub(crate) fn restore_command_state(
        &mut self,
        saved: &mut Option<CommandState>,
    ) -> Result<crate::RollbackIdentity, crate::CommandRollbackError> {
        use crate::{CommandRollbackError, RollbackIdentity};
        let state = saved
            .as_ref()
            .ok_or(CommandRollbackError::AlreadyResolved)?;
        let same = state.source.same_db(&self.source_identity())
            && state.current.design.generation == self.current.design.generation;
        let last = if same {
            self.last_epoch
        } else {
            state.last_epoch
        };
        let recovery = Epoch(
            last.checked_add(1)
                .ok_or(CommandRollbackError::EpochExhausted)?,
        );
        // This is the only fallible precondition. No owners move before it passes.
        let Some(state) = saved.take() else {
            return Err(CommandRollbackError::AlreadyResolved);
        };
        if same {
            debug_assert_eq!(self.id, state.id);
            self.install_command_state(state, recovery);
            Ok(RollbackIdentity::SameSource)
        } else {
            let mut restored = Self::new();
            let unique = restored.index.fill(&state.names);
            debug_assert!(unique.is_ok());
            restored.names = state.names.clone();
            restored.hwm = state.hwm;
            restored.install_command_state(state, recovery);
            *self = restored;
            Ok(RollbackIdentity::NewSource)
        }
    }

    fn install_command_state(&mut self, state: CommandState, recovery: Epoch) {
        self.history = state.history;
        self.applied = state.applied;
        self.epoch_base = state.epoch_base;
        self.undo_limit = state.undo_limit;
        self.log_len = state.log_len;
        self.last_epoch = recovery.0;
        let mut design = state.current.design.clone();
        design.names = self.names.clone();
        self.install_handle(Snapshot {
            design,
            epoch: recovery,
        });
        self.restart_log();
    }

    /// An empty database at epoch 0.
    #[must_use]
    pub fn new() -> Self {
        let snap = Snapshot {
            design: Design::new(),
            epoch: Epoch(0),
        };
        Self {
            source: SnapshotSource {
                current: Arc::new(RwLock::new(snap.clone())),
            },
            current: Arc::new(snap),
            index: NameIndex::default(),
            names: Column::new(),
            hwm: HighWater::default(),
            last_epoch: 0,
            epoch_base: 0,
            history: Vec::new(),
            applied: 0,
            undo_limit: usize::MAX,
            log: VecDeque::new(),
            log_floor: 0,
            log_len: CHANGE_LOG_LEN,
            id: NEXT_ID.fetch_add(1, Ordering::Relaxed),
            derived: DerivedCache::default(),
            marks: Vec::new(),
            next_mark: 0,
            era: 0,
            trimmed: 0,
        }
    }

    /// The value of type `T` derived from the snapshot of `epoch` (an index, say): made by `build`
    /// on the first call for that epoch and kept, one per type, until a call for another epoch
    /// replaces it or the database is dropped. `build` runs outside the lock; two callers that race
    /// both build and the later one's value is kept.
    pub fn derived<T: Any + Send + Sync>(&self, epoch: Epoch, build: impl FnOnce() -> T) -> Arc<T> {
        let id = TypeId::of::<T>();
        let lock = || {
            self.derived
                .slots
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
        };
        let hit = lock()
            .iter()
            .find(|(t, e, _)| *t == id && *e == epoch)
            .map(|(_, _, v)| Arc::clone(v));
        if let Some(Ok(v)) = hit.map(Arc::downcast::<T>) {
            return v;
        }
        let value = Arc::new(build());
        let mut slots = lock();
        slots.retain(|(t, _, _)| *t != id);
        slots.push((id, epoch, Arc::clone(&value) as Arc<dyn Any + Send + Sync>));
        value
    }

    /// A database that holds `snap` and nothing else: no name index and no history. The viewer
    /// server runs query commands on a served view with it. Cost: the tables are shared (a
    /// copy-on-write clone), so no table is copied and no index is built, in proportion to
    /// nothing. It is for reading: a transaction on it would add names without the index of the
    /// names that exist, so only query commands run on it (the server runs servable ones only,
    /// which are queries by the registry check). A read view would need every query command
    /// to take it instead of `Ctx`; this keeps the one command signature.
    #[must_use]
    pub fn from_snapshot(snap: &Snapshot) -> Db {
        let mut db = Db::new();
        db.names = snap.design.names.clone();
        db.install_handle(snap.clone());
        db
    }

    /// The latest snapshot.
    #[must_use]
    pub fn snapshot(&self) -> Snapshot {
        self.source.latest()
    }

    /// Clone the current immutable handle without allocation or source locking.
    #[must_use]
    pub fn capture_view(&self) -> Arc<Snapshot> {
        Arc::clone(&self.current)
    }

    fn install_handle(&mut self, snap: Snapshot) {
        self.source.publish(snap.clone());
        self.current = Arc::new(snap);
    }

    /// A handle that reads the latest snapshot from any thread.
    #[must_use]
    pub fn source(&self) -> SnapshotSource {
        self.source.clone()
    }

    /// An equality-only weak source witness. It retains no Snapshot or nested Design value.
    #[must_use]
    pub fn source_identity(&self) -> DbSourceIdentity {
        DbSourceIdentity(Arc::downgrade(&self.source.current))
    }

    /// Starts a transaction.
    #[must_use]
    pub fn begin(&mut self) -> Txn<'_> {
        let design = self.snapshot().design;
        Txn::new(self, design)
    }

    /// The next free ID of each table.
    #[must_use]
    pub fn high_water(&self) -> HighWater {
        self.hwm
    }

    /// The name store, indexed by [`NameId`]. It includes names added by dropped transactions.
    pub(crate) fn names_column(&self) -> &Column<Arc<str>> {
        &self.names
    }

    /// The name store, for [`Txn::spill`] to move to disk; the IDs stay as they are.
    pub(crate) fn names_column_mut(&mut self) -> &mut Column<Arc<str>> {
        &mut self.names
    }

    /// A new database that holds the latest snapshot of this one, with the same name store and
    /// high-water marks, at epoch 0 with no history: a scratch copy for a change that must not
    /// reach this database (a transaction here, even a dropped one, would leave its names and
    /// IDs in the name store and the checkpoint). It has its own `id`.
    ///
    /// Cost: the tables and the name store are shared copy-on-write; the name index is
    /// copied (one `u32` per name).
    #[must_use]
    pub fn fork(&self) -> Db {
        let mut design = self.current.design.clone();
        design.names = self.names.clone();
        let mut db = Db::new();
        db.index = self.index.clone();
        db.names = self.names.clone();
        db.hwm = self.hwm;
        db.install_handle(Snapshot {
            design,
            epoch: Epoch(0),
        });
        db
    }

    /// A database holding `design`, with the given name store and high-water marks, at
    /// epoch 0 with no history. Tests use it to build designs that no `Txn` call can make.
    #[cfg(test)]
    pub(crate) fn from_parts(mut design: Design, names: Column<Arc<str>>, hwm: HighWater) -> Db {
        let mut db = Db::new();
        db.index
            .fill(&names)
            .unwrap_or_else(|i| panic!("name {i} appears twice"));
        design.names = names.clone();
        db.names = names;
        db.hwm = hwm;
        db.install_handle(Snapshot {
            design,
            epoch: Epoch(0),
        });
        db
    }

    /// Loads the database a checkpoint holds.
    ///
    /// The tables, the full name store and the high-water marks come from the file. The
    /// epoch is 0, the step base is 0 and the history is empty.
    ///
    /// # Errors
    /// `Corrupt` when a chunk does not match its hash, `Malformed` when a value or a
    /// reference is not allowed or a name appears twice, `UnknownSection` (DB0108) when a
    /// section belongs to no extension of `reg`. `Library` (DB0107) when a library
    /// file of the recorded library set cannot be read or has another digest.
    pub fn from_checkpoint(r: &Reader, reg: &SectionRegistry) -> Result<Db, CheckpointError> {
        let design = to_design(r, reg)?;
        let mut db = Db::new();
        let filled = db.index.fill(&design.names);
        // Indexing read every stored name; none of them is needed in memory.
        r.release("names.offsets");
        r.release("names.bytes");
        if let Err(i) = filled {
            return Err(CheckpointError::Malformed {
                what: format!("name {i} appears twice"),
            });
        }
        db.names = design.names.clone();
        db.hwm = r.manifest().hwm;
        db.install_handle(Snapshot {
            design,
            epoch: Epoch(0),
        });
        Ok(db)
    }

    /// Marks the current snapshot as a step input.
    ///
    /// Clears the undo and redo history and sets the epoch base to the current epoch.
    /// Undo and redo do not cross a step boundary, because a step boundary is a flow commit
    /// point and history panels show history within a step. Nothing is released: high-water
    /// marks and names stay as they are.
    pub fn start_step(&mut self) {
        self.history.clear();
        self.applied = 0;
        self.epoch_base = self.last_epoch;
        self.restart_log();
    }

    /// `e` counted from the last step or command boundary, or `None` when older than it.
    #[must_use]
    pub fn step_epoch(&self, e: Epoch) -> Option<Epoch> {
        e.0.checked_sub(self.epoch_base).map(Epoch)
    }

    /// The applied groups, oldest first. Groups that undo took back are not listed.
    #[must_use]
    pub fn history(&self) -> &[Group] {
        &self.history[..self.applied]
    }

    /// The journal including its redo tail.
    #[must_use]
    pub fn history_state(&self) -> HistoryState<'_> {
        HistoryState {
            groups: &self.history,
            applied: self.applied,
        }
    }

    /// Keeps at most `groups` undoable groups. The oldest are dropped first. Snapshots held
    /// elsewhere are unaffected. The change log of [`Db::changes_since`] keeps at most as many
    /// epochs.
    pub fn set_undo_limit(&mut self, groups: usize) {
        self.undo_limit = groups;
        self.trim();
        let len = groups.min(CHANGE_LOG_LEN);
        self.log_len = len;
        self.trim_log();
    }

    /// How many names the database holds, including names added by dropped transactions.
    #[must_use]
    pub fn name_count(&self) -> usize {
        self.names.len() as usize
    }

    /// The text of a name. Names are never removed.
    ///
    /// # Panics
    /// Panics when `id` was not produced by this database.
    #[must_use]
    pub fn name(&self, id: NameId) -> &str {
        self.names.get(id.raw())
    }

    /// Opens a mark at the current point of the journal. The groups committed after it can be
    /// taken back together with [`Db::back_to`]; until the mark ends, `trim` keeps them.
    pub fn mark(&mut self) -> Mark {
        let id = self.next_mark;
        self.next_mark += 1;
        let at = self.trimmed + self.applied as u64;
        self.marks.push(OpenMark { id, at });
        Mark {
            db: self.id,
            era: self.era,
            id,
            at,
            epoch: self.current.epoch,
        }
    }

    /// The index in the journal of the group a mark was opened before, with the mark checked
    /// against the database.
    fn open_mark(&self, m: &Mark) -> Result<usize, DbError> {
        if m.db != self.id || m.era != self.era || !self.marks.iter().any(|o| o.id == m.id) {
            return Err(DbError::StaleMark);
        }
        let first =
            m.at.checked_sub(self.trimmed)
                .ok_or(DbError::MarkMismatch)?;
        usize::try_from(first).map_err(|_| DbError::MarkMismatch)
    }

    /// Takes back every group committed since `mark`, newest first (each is an undo that
    /// publishes an epoch), discards the redo tail and ends the mark. Returns how many groups
    /// were taken back.
    ///
    /// # Errors
    /// [`DbError::StaleMark`] when the mark is not open on this database; [`DbError::MarkMismatch`]
    /// when the journal holds fewer groups than the mark was opened on, or the first group after
    /// it was not committed after it. No group is taken back then. The mark ends in every case.
    #[allow(
        clippy::needless_pass_by_value,
        reason = "a mark is used once: the call ends it"
    )]
    pub fn back_to(&mut self, mark: Mark) -> Result<usize, DbError> {
        let first = self.open_mark(&mark)?;
        // The marks opened after this one are over with it.
        self.marks.retain(|o| o.id < mark.id);
        // The group before the mark is older than it and the group after it is newer: the
        // journal at the mark is the one the mark was opened on.
        let intact = self.applied >= first
            && first
                .checked_sub(1)
                .is_none_or(|i| self.history[i].epoch.0 <= mark.epoch.0)
            && self
                .history
                .get(first)
                .is_none_or(|g| g.epoch.0 > mark.epoch.0);
        if !intact {
            self.trim();
            return Err(DbError::MarkMismatch);
        }
        let n = self.applied - first;
        for _ in 0..n {
            self.undo()?;
        }
        self.discard_redo();
        self.trim();
        Ok(n)
    }

    /// Ends `mark` and keeps the groups committed since: the undo limit applies to them again.
    ///
    /// # Errors
    /// [`DbError::StaleMark`] when the mark is not open on this database.
    #[allow(
        clippy::needless_pass_by_value,
        reason = "a mark is used once: the call ends it"
    )]
    pub fn release_mark(&mut self, mark: Mark) -> Result<(), DbError> {
        self.open_mark(&mark)?;
        self.marks.retain(|o| o.id != mark.id);
        self.trim();
        Ok(())
    }

    /// Ends `mark` and joins the groups committed since into one group with the label `label`:
    /// its operations are theirs in order, its design before is that of the first and its
    /// design after and epoch are those of the last. Returns how many groups were joined, 0
    /// when they stay as they are: fewer than two groups since the mark, a journal that went
    /// back below the mark, or a mark opened after `mark` that is still open and pins a group
    /// in between.
    ///
    /// A caller that will never take back a part of what it committed since the mark calls
    /// this in place of [`Db::release_mark`]. Every group holds the design before and after
    /// it, so a run of `n` groups keeps `n` copies of each chunk they all write; the joined
    /// group keeps two, whatever `n` is, and the operations, which are as long as the edits.
    /// An undo then takes the whole run back at once. The change log of
    /// [`Db::changes_since`] is not touched: it has the records of each epoch. The epochs of
    /// the run but the last have no group of their own afterwards, as the epochs of a
    /// take-back have none, so a reader that wants one group for each epoch (the undo
    /// evidence of the interactive session) reads a joined run as it reads a run with a
    /// take-back in it.
    ///
    /// # Errors
    /// [`DbError::StaleMark`] when the mark is not open on this database;
    /// [`DbError::MarkMismatch`] when the journal was trimmed below it.
    #[allow(
        clippy::needless_pass_by_value,
        reason = "a mark is used once: the call ends it"
    )]
    pub fn release_mark_joined(&mut self, mark: Mark, label: &str) -> Result<usize, DbError> {
        let first = self.open_mark(&mark)?;
        self.marks.retain(|o| o.id != mark.id);
        let pinned = self.marks.iter().any(|o| o.at > mark.at);
        // As in `back_to`: the group before the mark is older than it and the run is newer.
        let intact = self.applied >= first.saturating_add(2)
            && first
                .checked_sub(1)
                .is_none_or(|i| self.history[i].epoch.0 <= mark.epoch.0)
            && self.history[first].epoch.0 > mark.epoch.0;
        let mut joined = 0;
        if intact && !pinned {
            let rest: Vec<Group> = self.history.drain(first + 1..self.applied).collect();
            joined = rest.len() + 1;
            self.applied = first + 1;
            let head = &mut self.history[first];
            label.clone_into(&mut head.label);
            for g in rest {
                head.ops.extend(g.ops);
                head.after = g.after;
                head.epoch = g.epoch;
            }
        }
        self.trim();
        Ok(joined)
    }

    /// Discards unapplied journal groups without publishing a change.
    pub fn discard_redo(&mut self) {
        self.history.truncate(self.applied);
    }

    /// Takes back the newest applied group.
    ///
    /// # Errors
    /// [`DbError::NothingToUndo`] when no group is applied.
    pub fn undo(&mut self) -> Result<Change, DbError> {
        let Some(i) = self.applied.checked_sub(1) else {
            return Err(DbError::NothingToUndo);
        };
        let design = self.history[i].before.clone();
        let dirty = self.history[i].dirty().reversed();
        self.applied = i;
        let epoch = self.publish(design);
        self.log_change(epoch, &dirty);
        Ok(Change {
            epoch,
            dirty,
            notes: Vec::new(),
        })
    }

    /// Applies the group that undo took back last.
    ///
    /// # Errors
    /// [`DbError::NothingToRedo`] when there is no such group.
    pub fn redo(&mut self) -> Result<Change, DbError> {
        let Some(g) = self.history.get(self.applied) else {
            return Err(DbError::NothingToRedo);
        };
        let design = g.after.clone();
        let dirty = g.dirty();
        self.applied += 1;
        let epoch = self.publish(design);
        self.log_change(epoch, &dirty);
        Ok(Change {
            epoch,
            dirty,
            notes: Vec::new(),
        })
    }

    /// What changed after epoch `since`: the union of the [`Dirty`] of every epoch published
    /// after it (commits, undo and redo), sorted and deduplicated. `Some` of an empty set when
    /// `since` is the current epoch.
    ///
    /// `None` when the log does not reach back to `since`: it keeps the last
    /// [`CHANGE_LOG_LEN`] epochs, at most as many as the undo limit; compaction, a step
    /// boundary, command recovery and loading a checkpoint start it again; an epoch this
    /// database has not published yet is not in it.
    #[must_use]
    pub fn changes_since(&self, since: Epoch) -> Option<Dirty> {
        if since.0 < self.log_floor || since.0 > self.last_epoch {
            return None;
        }
        let mut d = Dirty::default();
        // The log is in epoch order.
        let first = self.log.partition_point(|(e, _)| e.0 <= since.0);
        let mut life = crate::journal::Lifetimes::default();
        let mut whole: Vec<&'static str> = Vec::new();
        for (_, x) in self.log.range(first..) {
            for &rect in &x.regions {
                d.add_region(rect);
            }
            d.topology |= x.topology;
            d.library |= x.library;
            d.names |= x.names;
            d.insts.extend_from_slice(&x.insts);
            d.nets.extend_from_slice(&x.nets);
            d.port_nets.extend_from_slice(&x.port_nets);
            d.ports.extend_from_slice(&x.ports);
            d.dp_regions.extend_from_slice(&x.dp_regions);
            d.extensions.extend_from_slice(&x.extensions);
            d.ext_units.extend_from_slice(&x.ext_units);
            d.moved.extend_from_slice(&x.moved);
            d.footprint.extend_from_slice(&x.footprint);
            life.apply(x);
            // An epoch that set an extension and names no unit of it changed all of it.
            whole.extend(
                x.extensions
                    .iter()
                    .filter(|n| !x.ext_units.iter().any(|(m, _)| m == *n)),
            );
            d.all_placement |= x.all_placement;
            d.floorplan |= x.floorplan;
            d.constraints |= x.constraints;
            d.netlist |= x.netlist;
        }
        d.insts.sort_unstable();
        d.insts.dedup();
        d.nets.sort_unstable();
        d.nets.dedup();
        d.port_nets.sort_unstable();
        d.port_nets.dedup();
        d.ports.sort_unstable();
        d.ports.dedup();
        d.dp_regions.sort_unstable();
        d.dp_regions.dedup();
        d.extensions.sort_unstable();
        d.extensions.dedup();
        d.ext_units.retain(|(n, _)| !whole.contains(n));
        d.ext_units.sort_unstable();
        d.ext_units.dedup();
        life.finish(&mut d);
        d.normalise_insts();
        Some(d)
    }

    /// A number that no other database of this process has, so a reader that keeps an epoch
    /// can tell whether a later database is the one the epoch belongs to.
    #[must_use]
    pub fn id(&self) -> u64 {
        self.id
    }

    /// Records what epoch `e` changed and drops the oldest entries beyond the bound.
    fn log_change(&mut self, e: Epoch, dirty: &Dirty) {
        self.log.push_back((e, dirty.clone()));
        self.trim_log();
    }

    /// Drops the oldest entries of the change log beyond its bound.
    fn trim_log(&mut self) {
        while self.log.len() > self.log_len {
            if let Some((old, _)) = self.log.pop_front() {
                self.log_floor = old.0;
            }
        }
    }

    /// Empties the change log: it holds the epochs after the current one. Every open mark ends
    /// with it: each event that starts the log again also replaces or clears the journal.
    fn restart_log(&mut self) {
        self.log.clear();
        self.log_floor = self.last_epoch;
        self.marks.clear();
        self.era += 1;
    }

    /// The ID of `s` when it is in the name store, without adding it.
    pub(crate) fn find_name(&self, s: &str) -> Option<NameId> {
        self.index.find(&self.names, s)
    }

    /// Returns the ID of `s`, adding it to the name store when new.
    ///
    /// # Panics
    /// Panics when more than `u32::MAX` names are interned.
    pub(crate) fn intern(&mut self, s: &str) -> NameId {
        let tag = self.index.tag(s);
        self.intern_tagged(s, tag)
    }

    /// [`Db::intern`] of `s`, whose tag in the index is `tag`.
    fn intern_tagged(&mut self, s: &str, tag: u32) -> NameId {
        if let Some(id) = self.index.find_tagged(&self.names, s, tag) {
            return id;
        }
        let Some(next) = self.names.len().checked_add(1) else {
            panic!("too many names");
        };
        let id = NameId::new(next - 1);
        let text: Arc<str> = Arc::from(s);
        self.names.push(text);
        self.index.insert_tagged(id, tag);
        id
    }

    /// The IDs of `names`, as [`Db::intern`] gives them one by one, pushed to `out`. Many names
    /// are hashed on threads.
    ///
    /// # Panics
    /// Panics when more than `u32::MAX` names are interned.
    pub(crate) fn intern_all(&mut self, texts: &[&str], out: &mut Vec<NameId>) {
        use rayon::prelude::*;
        let index = &self.index;
        // Few names are hashed here: a parallel pass would start the thread pool for nothing.
        let tags: Vec<u32> = if texts.len() < 1 << 12 {
            texts.iter().map(|s| index.tag(s)).collect()
        } else {
            texts.par_iter().map(|s| index.tag(s)).collect()
        };
        out.reserve(texts.len());
        for (s, tag) in texts.iter().zip(tags) {
            out.push(self.intern_tagged(s, tag));
        }
    }

    /// Publishes `design` with the current names at a new epoch.
    fn publish(&mut self, mut design: Design) -> Epoch {
        design.names = self.names.clone();
        let epoch = self.next_epoch();
        self.install_handle(Snapshot { design, epoch });
        epoch
    }

    /// Replaces the design with a compacted one, clears the history and publishes it.
    pub(crate) fn install_compacted(&mut self, design: Design) -> Epoch {
        self.history.clear();
        self.applied = 0;
        let epoch = self.publish(design);
        self.restart_log();
        epoch
    }

    fn next_epoch(&mut self) -> Epoch {
        self.last_epoch += 1;
        Epoch(self.last_epoch)
    }

    /// Records a committed group and publishes its result.
    pub(crate) fn commit_group(
        &mut self,
        label: &str,
        mut ops: Vec<crate::journal::Op>,
        mut design: Design,
    ) -> Change {
        // The group keeps the operations until a step boundary; drop the spare room of the
        // vector, which can be as large as the operations themselves.
        ops.shrink_to_fit();
        let before = self.snapshot().design;
        design.names = self.names.clone();
        let epoch = self.next_epoch();
        let group = Group {
            label: label.to_owned(),
            ops,
            before,
            after: design.clone(),
            epoch,
        };
        let dirty = group.dirty();
        self.history.truncate(self.applied);
        self.history.push(group);
        self.applied += 1;
        self.trim();
        self.log_change(epoch, &dirty);
        self.install_handle(Snapshot { design, epoch });
        Change {
            epoch,
            dirty,
            notes: Vec::new(),
        }
    }

    fn trim(&mut self) {
        let mut extra = self.applied.saturating_sub(self.undo_limit);
        // The groups from the oldest open mark on stay.
        if let Some(at) = self.marks.iter().map(|m| m.at).min() {
            let held = usize::try_from(at.saturating_sub(self.trimmed)).unwrap_or(usize::MAX);
            extra = extra.min(held);
        }
        if extra > 0 {
            self.history.drain(..extra);
            self.applied -= extra;
            self.trimmed += extra as u64;
        }
    }
}

#[cfg(test)]
#[path = "command_checkpoint/tests.rs"]
mod command_checkpoint_tests;

#[cfg(test)]
mod tests {
    #[test]
    fn weak_source_identity_distinguishes_equal_roots_without_retaining_design() {
        let mut first = super::Db::new();
        let old = first.source_identity();
        assert!(old.same_db(&first.source_identity()));
        assert!(!old.same_db(&super::Db::new().source_identity()));
        let mut txn = first.begin();
        txn.add_module("first");
        let _ = txn.commit("first");
        assert!(old.same_db(&first.source_identity()));
        let backing = std::sync::Arc::downgrade(&first.current.design.constraints);
        drop(first);
        assert!(
            backing.upgrade().is_none(),
            "identity must not retain Snapshot value"
        );
        assert!(!old.same_db(&super::Db::new().source_identity()));
    }
    #[test]
    fn a_fork_starts_from_the_design_and_never_changes_the_database_it_came_from() {
        let mut db = super::Db::new();
        let mut t = db.begin();
        let top = t.add_module("top");
        t.set_top(Some(top)).unwrap();
        let _ = t.commit("top");
        let (snap, names, hwm) = (db.snapshot(), db.name_count(), db.high_water());
        let seed = |d: &super::Db| {
            crate::checkpoint::state_seed(d, craft_api::fact::FactSet::new()).unwrap()
        };
        let before = seed(&db);
        let mut f = db.fork();
        assert_ne!(f.id(), db.id());
        assert_eq!(f.snapshot().epoch, craft_core::id::Epoch(0));
        assert!(f.snapshot().design.content_eq(&snap.design));
        assert_eq!(f.high_water(), hwm);
        assert_eq!(f.name_count(), names);
        assert!(f.history().is_empty());
        // New names, IDs and commits stay in the fork, also those of a dropped transaction.
        let mut t = f.begin();
        t.add_module("only_in_the_fork");
        let _ = t.commit("fork");
        let mut t = f.begin();
        t.add_module("dropped_in_the_fork");
        drop(t);
        assert_eq!(f.name_count(), names + 2);
        assert_eq!(db.snapshot().epoch, snap.epoch);
        assert!(db.snapshot().design.content_eq(&snap.design));
        assert_eq!(db.name_count(), names);
        assert_eq!(db.high_water(), hwm);
        assert_eq!(
            seed(&db),
            before,
            "the checkpoint state of the database changed"
        );
    }
    #[test]
    fn capture_does_not_take_source_lock() {
        let db = super::Db::new();
        let _held = db.source.current.write().unwrap();
        assert_eq!(db.capture_view().epoch, craft_core::id::Epoch(0));
    }
    use super::*;
    use crate::tables::{MasterRef, PlaceStatus};
    use craft_api::diag::{Diagnostic, ObjRef};
    use craft_core::geom::{Orient, Point};
    use craft_core::id::{GenId, InstId, ModuleId, NetId, PinId};
    use craft_core::names::NameLookup;
    use proptest::prelude::*;
    use std::collections::HashSet;

    use crate::error::DbError;
    use crate::journal::Op;

    const M: fn(ModuleId) -> MasterRef = MasterRef::Module;

    /// Module `top` and one instance, committed.
    fn with_inst(db: &mut Db) -> (ModuleId, InstId) {
        let mut t = db.begin();
        let top = t.add_module("top");
        let i = t.add_inst(crate::ROOT_SCOPE, "u0", top, M(top)).unwrap();
        let _ = t.commit("setup");
        (top, i)
    }

    fn pt(x: i32, y: i32) -> Point {
        Point { x, y }
    }

    /// Row values of every table, for comparing a snapshot with itself over time.
    fn fingerprint(d: &Design) -> String {
        let v = |it: Vec<String>| it.join(",");
        format!(
            "{} {} {} {} {} {} {} {} {} {} {} {} {} {}",
            v(d.insts.alive.iter().map(|a| format!("{a}")).collect()),
            v(d.insts.x.iter().map(|a| format!("{a}")).collect()),
            v(d.insts.y.iter().map(|a| format!("{a}")).collect()),
            v(d.insts.parent.iter().map(|a| format!("{a:?}")).collect()),
            v(d.insts.status.iter().map(|a| format!("{a:?}")).collect()),
            v(d.nets.alive.iter().map(|a| format!("{a}")).collect()),
            v(d.pins.net.iter().map(|a| format!("{a:?}")).collect()),
            v(d.pins.alive.iter().map(|a| format!("{a}")).collect()),
            v(d.modules.alive.iter().map(|a| format!("{a}")).collect()),
            v(d.insts.name.iter().map(|a| format!("{a:?}")).collect()),
            v(d.insts.master.iter().map(|a| format!("{a:?}")).collect()),
            v(d.pins.inst.iter().map(|a| format!("{a:?}")).collect()),
            v(d.nets.parent.iter().map(|a| format!("{a:?}")).collect()),
            v(d.names.iter().map(ToString::to_string).collect()),
        )
    }

    fn placed_cell(db: &mut Db) -> InstId {
        use crate::libset::{LibSet, LoadedLib, testlib::tiny};
        use craft_core::id::LibCellId;
        use std::sync::Arc;
        let mut lib = tiny("t", &["AND"], &["met1"]);
        lib.masters[0].size = pt(10, 20);
        let set = LibSet::from_libraries(
            "tt",
            vec![LoadedLib {
                path: "t".into(),
                digest: [1; 32],
                library: Arc::new(lib),
            }],
        )
        .unwrap();
        let mut t = db.begin();
        t.set_libs(set).unwrap();
        let top = t.add_module("top");
        let inst = t
            .add_inst(
                crate::ROOT_SCOPE,
                "u",
                top,
                MasterRef::LibCell(LibCellId::new(0)),
            )
            .unwrap();
        t.place(inst, pt(-30, 7), Orient::N, PlaceStatus::Placed)
            .unwrap();
        let _ = t.commit("setup");
        inst
    }

    #[test]
    fn move_region_covers_old_and_new() {
        let mut db = Db::new();
        let inst = placed_cell(&mut db);
        let mut t = db.begin();
        t.place(inst, pt(40, -10), Orient::W, PlaceStatus::Placed)
            .unwrap();
        let change = t.commit("move");
        assert_eq!(
            change.dirty.regions,
            vec![craft_core::geom::Rect::new(pt(-30, -10), pt(60, 27))]
        );
        assert!(!change.dirty.all_placement);
    }

    #[test]
    fn delete_region_covers_old() {
        let mut db = Db::new();
        let inst = placed_cell(&mut db);
        let mut t = db.begin();
        t.delete_inst(inst).unwrap();
        let change = t.commit("delete");
        assert_eq!(
            change.dirty.regions,
            vec![craft_core::geom::Rect::new(pt(-30, 7), pt(-20, 27))]
        );
    }

    #[test]
    fn undo_redo_region_is_symmetric() {
        let mut db = Db::new();
        let inst = placed_cell(&mut db);
        let mut t = db.begin();
        t.place(inst, pt(40, -10), Orient::W, PlaceStatus::Placed)
            .unwrap();
        let dirty = t.commit("move").dirty;
        assert_eq!(db.undo().unwrap().dirty, dirty);
        assert_eq!(db.redo().unwrap().dirty, dirty);
    }

    #[test]
    fn extreme_position_requires_full_invalidation() {
        let mut db = Db::new();
        let inst = placed_cell(&mut db);
        let mut t = db.begin();
        t.place(inst, pt(i32::MAX, i32::MIN), Orient::W, PlaceStatus::Placed)
            .unwrap();
        assert!(t.commit("extreme").dirty.all_placement);
    }

    #[test]
    fn bulk_placement_covers_both_orientations() {
        let mut db = Db::new();
        let inst = placed_cell(&mut db);
        let design = db.snapshot().design;
        let mut x = design.insts.x.clone();
        let mut y = design.insts.y.clone();
        let mut orient = design.insts.orient.clone();
        x.set(inst.raw(), 40);
        y.set(inst.raw(), -10);
        orient.set(inst.raw(), Orient::W);
        let mut t = db.begin();
        t.replace_place_columns(x, y, orient, design.insts.status.clone())
            .unwrap();
        let dirty = t.commit("bulk").dirty;
        assert!(dirty.all_placement);
        assert_eq!(
            dirty.regions,
            vec![craft_core::geom::Rect::new(pt(-30, -10), pt(60, 27))]
        );
        assert_eq!(db.undo().unwrap().dirty, dirty);
        assert_eq!(db.redo().unwrap().dirty, dirty);
    }

    #[test]
    fn history_state_tracks_limit_and_resets() {
        let mut db = Db::new();
        db.set_undo_limit(2);
        for label in ["one", "two", "three"] {
            let mut t = db.begin();
            t.add_module(label);
            let _ = t.commit(label);
        }
        assert_eq!(
            db.history_state()
                .groups
                .iter()
                .map(|g| g.label.as_str())
                .collect::<Vec<_>>(),
            vec!["two", "three"]
        );
        assert_eq!(db.history_state().applied, 2);
        db.undo().unwrap();
        assert_eq!(db.history_state().applied, 1);
        db.start_step();
        assert!(db.history_state().groups.is_empty());
        assert_eq!(db.history_state().applied, 0);
        let mut t = db.begin();
        t.add_module("four");
        let _ = t.commit("four");
        db.compact().unwrap();
        assert!(db.history_state().groups.is_empty());
        assert_eq!(db.history_state().applied, 0);
    }

    #[test]
    fn topology_and_names_are_invalidated_on_commit_undo_redo() {
        let mut db = Db::new();
        let base = db.snapshot().epoch;
        let mut t = db.begin();
        let module = t.add_module("top");
        t.add_port(module, "p", None, crate::tables::PortDir::Input)
            .unwrap();
        t.set_top(Some(module)).unwrap();
        t.add_group("g", None).unwrap();
        let dirty = t.commit("structure").dirty;
        assert_eq!(
            dirty,
            Dirty {
                topology: true,
                names: true,
                ..Dirty::default()
            }
        );
        assert_eq!(db.undo().unwrap().dirty, dirty);
        assert_eq!(db.redo().unwrap().dirty, dirty);
        assert_eq!(db.changes_since(base), Some(dirty));
    }

    #[test]
    fn mixed_commits_undo_redo_union_ids_flags_and_geometry() {
        let mut db = Db::new();
        let inst = placed_cell(&mut db);
        let start = db.snapshot().epoch;
        let mut t = db.begin();
        let module = t.add_module("other");
        let net = t.add_net(crate::ROOT_SCOPE, "wire", module).unwrap();
        let pin = t.add_pin(inst, "p").unwrap();
        t.connect(pin, Some(net)).unwrap();
        t.place(inst, pt(40, -10), Orient::W, PlaceStatus::Placed)
            .unwrap();
        let first = t.commit("move and connect");
        let expected_first = Dirty {
            topology: true,
            names: true,
            insts: vec![inst],
            moved: vec![inst],
            nets: vec![net],
            regions: vec![craft_core::geom::Rect::new(pt(-30, -10), pt(60, 27))],
            ..Dirty::default()
        };
        assert_eq!(first.dirty, expected_first);
        let mut t = db.begin();
        t.set_die(Some(craft_core::geom::Rect::new(
            pt(-100, -200),
            pt(100, 200),
        )))
        .unwrap();
        let second = t.commit("die");
        let expected_second = Dirty {
            floorplan: true,
            regions: vec![craft_core::geom::Rect::new(pt(-100, -200), pt(100, 200))],
            ..Dirty::default()
        };
        assert_eq!(second.dirty, expected_second);
        let expected_union = Dirty {
            topology: true,
            names: true,
            floorplan: true,
            insts: vec![inst],
            nets: vec![net],
            moved: vec![inst],
            regions: vec![craft_core::geom::Rect::new(pt(-100, -200), pt(100, 200))],
            ..Dirty::default()
        };
        assert_eq!(db.changes_since(start), Some(expected_union.clone()));
        let before_undo = db.snapshot().epoch;
        assert_eq!(db.undo().unwrap().dirty, expected_second);
        assert_eq!(db.undo().unwrap().dirty, expected_first);
        assert_eq!(db.redo().unwrap().dirty, expected_first);
        assert_eq!(db.redo().unwrap().dirty, expected_second);
        assert_eq!(db.changes_since(before_undo), Some(expected_union));
    }

    #[test]
    fn an_epoch_that_names_no_unit_makes_the_whole_extension_changed_over_a_span() {
        use crate::journal::invalidation_tests::{DEF, Tracked};
        let mut db = Db::new();
        let start = db.snapshot().epoch;
        let mut t = db.begin();
        t.set_extension(std::sync::Arc::new(Tracked(1))).unwrap();
        let _ = t.commit("new");
        let mid = db.snapshot().epoch;
        let mut t = db.begin();
        t.set_extension(std::sync::Arc::new(Tracked(2))).unwrap();
        let _ = t.commit("units");
        // One epoch names units: they are listed.
        let d = db.changes_since(mid).unwrap();
        assert_eq!(d.ext_units, vec![("test", 1), ("test", 2)]);
        // A later epoch that removes the value names none: the whole extension changed.
        let mut t = db.begin();
        t.remove_extension(&DEF);
        let _ = t.commit("remove");
        let d = db.changes_since(mid).unwrap();
        assert_eq!(d.extensions, vec!["test"]);
        assert!(d.ext_units.is_empty(), "{:?}", d.ext_units);
        assert_eq!(db.changes_since(start).unwrap().ext_units, vec![]);
    }

    #[test]
    fn missing_master_requires_full_invalidation() {
        let mut db = Db::new();
        let (_, inst) = with_inst(&mut db);
        let change = move_to(&mut db, inst, i32::MAX);
        assert!(change.dirty.all_placement);
        assert_eq!(change.dirty.regions, Vec::<craft_core::geom::Rect>::new());
    }

    #[test]
    fn die_region_covers_old_and_new() {
        let mut db = Db::new();
        let mut t = db.begin();
        t.set_die(Some(craft_core::geom::Rect::new(pt(-5, 2), pt(11, 20))))
            .unwrap();
        let _ = t.commit("first");
        let mut t = db.begin();
        t.set_die(Some(craft_core::geom::Rect::new(pt(8, -9), pt(40, 7))))
            .unwrap();
        let change = t.commit("second");
        assert_eq!(
            change.dirty.regions,
            vec![craft_core::geom::Rect::new(pt(-5, -9), pt(40, 20))]
        );
        assert_eq!(db.undo().unwrap().dirty.regions, change.dirty.regions);
        assert_eq!(db.redo().unwrap().dirty.regions, change.dirty.regions);
    }

    #[test]
    fn discard_redo_preserves_applied_state() {
        let mut db = Db::new();
        for name in ["a", "b"] {
            let mut tx = db.begin();
            tx.add_module(name);
            let _ = tx.commit(name);
        }
        db.undo().unwrap();
        let revision = db.command_revision();
        let source = db.source_identity();
        let high_water = db.high_water();
        db.discard_redo();
        assert_eq!(db.history_state().groups.len(), 1);
        assert_eq!(db.history_state().applied, 1);
        assert_eq!(db.command_revision(), revision);
        assert!(source.same_db(&db.source_identity()));
        assert_eq!(db.high_water(), high_water);
        assert_eq!(db.snapshot().design.modules.len(), 1);
        assert_eq!(db.redo().unwrap_err(), DbError::NothingToRedo);
        db.discard_redo();
        assert_eq!(db.command_revision(), revision);
    }
    #[test]
    fn history_state_exposes_redo_tail_and_truncation() {
        let mut db = Db::new();
        let (_, inst) = with_inst(&mut db);
        move_to(&mut db, inst, 5);
        db.undo().unwrap();
        let state = db.history_state();
        assert_eq!(state.applied, 1);
        assert_eq!(
            state
                .groups
                .iter()
                .map(|g| g.label.as_str())
                .collect::<Vec<_>>(),
            vec!["setup", "move"]
        );
        move_to(&mut db, inst, 9);
        let state = db.history_state();
        assert_eq!(state.applied, 2);
        assert_eq!(
            state
                .groups
                .iter()
                .map(|g| g.label.as_str())
                .collect::<Vec<_>>(),
            vec!["setup", "move"]
        );
        assert_eq!(db.redo().unwrap_err(), DbError::NothingToRedo);
    }

    #[test]
    fn high_water_counts_dropped_txns() {
        let mut db = Db::new();
        {
            let mut t = db.begin();
            let top = t.add_module("top");
            t.add_inst(crate::ROOT_SCOPE, "inst#0", top, M(top))
                .unwrap();
        }
        let mut t = db.begin();
        t.add_module("other");
        let _ = t.commit("m");
        assert_eq!(
            db.high_water(),
            HighWater {
                modules: 2,
                insts: 1,
                nets: 0,
                pins: 0,
                ports: 0,
                buses: 0,
                rows: 0,
                tracks: 0,
                iopins: 0,
                blockages: 0,
                regions: 0,
                region_rects: 0,
                groups: 0,
                segs: 0,
                vias: 0,
                via_defs: 0,
                gcell_grid: 0,
                dp_regions: 0,
            }
        );
    }

    #[test]
    fn undo_keeps_high_water() {
        let mut db = Db::new();
        with_inst(&mut db);
        db.undo().unwrap();
        assert_eq!(db.high_water().insts, 1);
    }

    #[test]
    fn start_step_keeps_ids_and_names() {
        let mut db = Db::new();
        let (top, _) = with_inst(&mut db);
        let mut t = db.begin();
        t.add_inst(crate::ROOT_SCOPE, "tmp", top, M(top)).unwrap();
        drop(t);
        let tmp_name = db.intern("tmp");
        db.start_step();
        let mut t = db.begin();
        let b = t.add_inst(crate::ROOT_SCOPE, "b", top, M(top)).unwrap();
        let _ = t.commit("b");
        assert_eq!(b, InstId::new(2));
        assert_eq!(db.intern("tmp"), tmp_name);
    }

    /// Places instance `i` at `x` in a commit of its own and returns the change.
    fn move_to(db: &mut Db, i: InstId, x: i32) -> Change {
        let mut t = db.begin();
        t.place(i, pt(x, 0), Orient::N, PlaceStatus::Placed)
            .unwrap();
        t.commit("move")
    }

    /// Two instances `u0` and `u1` in module `top`, and nets `a` and `b`, committed.
    fn two_insts(db: &mut Db) -> (InstId, InstId, NetId, NetId) {
        let mut t = db.begin();
        let top = t.add_module("top");
        let a = t.add_inst(crate::ROOT_SCOPE, "u0", top, M(top)).unwrap();
        let b = t.add_inst(crate::ROOT_SCOPE, "u1", top, M(top)).unwrap();
        let na = t.add_net(crate::ROOT_SCOPE, "a", top).unwrap();
        let nb = t.add_net(crate::ROOT_SCOPE, "b", top).unwrap();
        let _ = t.commit("setup");
        (a, b, na, nb)
    }

    #[test]
    fn changes_since_unions_commits_undo_and_redo() {
        let mut db = Db::new();
        let (a, b, na, _) = two_insts(&mut db);
        let start = db.snapshot().epoch;
        assert_eq!(db.changes_since(start), Some(Dirty::default()));
        move_to(&mut db, b, 5);
        let mid = db.snapshot().epoch;
        move_to(&mut db, a, 7);
        let mut t = db.begin();
        t.set_net_constant(na, Some(true)).unwrap();
        let _ = t.commit("tie");
        let got = db.changes_since(start).unwrap();
        assert_eq!(got.insts, vec![a, b]);
        assert_eq!(got.nets, vec![na]);
        assert!(!got.constraints && !got.floorplan && got.all_placement);
        assert_eq!(db.changes_since(mid).unwrap().insts, vec![a]);
        // Undo and redo publish epochs of their own, with the records of the group.
        let now = db.snapshot().epoch;
        db.undo().unwrap();
        let after_undo = db.changes_since(now).unwrap();
        assert_eq!(after_undo.nets, vec![na]);
        assert_eq!(after_undo.insts, Vec::<InstId>::new());
        db.undo().unwrap();
        db.redo().unwrap();
        let back = db.changes_since(now).unwrap();
        assert_eq!(back.insts, vec![a]);
        assert_eq!(back.nets, vec![na]);
    }

    #[test]
    fn changes_since_none_after_trim() {
        let mut db = Db::new();
        let (a, _, _, _) = two_insts(&mut db);
        db.set_undo_limit(2);
        let first = db.snapshot().epoch;
        let mut epochs = Vec::new();
        for k in 0..4 {
            epochs.push(move_to(&mut db, a, k).epoch);
        }
        // Four epochs were published; the log keeps the last two.
        assert_eq!(db.changes_since(first), None);
        assert_eq!(db.changes_since(epochs[0]), None);
        assert_eq!(db.changes_since(epochs[1]).unwrap().insts, vec![a]);
        assert_eq!(db.changes_since(epochs[3]), Some(Dirty::default()));
    }

    #[test]
    fn the_change_log_keeps_change_log_len_epochs_by_default() {
        let mut db = Db::new();
        let (a, _, _, _) = two_insts(&mut db);
        let first = db.snapshot().epoch;
        let mut epochs = Vec::new();
        for k in 0..=i32::try_from(CHANGE_LOG_LEN).unwrap() {
            epochs.push(move_to(&mut db, a, k).epoch);
        }
        // The log keeps the last `CHANGE_LOG_LEN` of the `CHANGE_LOG_LEN + 1` epochs.
        assert_eq!(db.changes_since(first), None);
        assert_eq!(db.changes_since(epochs[0]).unwrap().insts, vec![a]);
        assert_eq!(db.changes_since(epochs[1]).unwrap().insts, vec![a]);
        assert_eq!(
            db.changes_since(epochs[CHANGE_LOG_LEN]),
            Some(Dirty::default())
        );
    }

    #[test]
    fn changes_since_none_across_compaction_step_and_future() {
        let mut db = Db::new();
        let (a, _, _, _) = two_insts(&mut db);
        let e = move_to(&mut db, a, 1).epoch;
        assert!(db.changes_since(e).is_some());
        assert_eq!(db.changes_since(Epoch(e.0 + 1)), None);
        db.compact().unwrap();
        assert_eq!(db.changes_since(e), None);
        let after = db.snapshot().epoch;
        assert_eq!(db.changes_since(after), Some(Dirty::default()));
        let e2 = move_to(&mut db, a, 2).epoch;
        db.start_step();
        assert_eq!(db.changes_since(after), None);
        assert_eq!(db.changes_since(e2), Some(Dirty::default()));
    }

    #[test]
    fn changes_since_records_flags() {
        let mut db = Db::new();
        two_insts(&mut db);
        let e = db.snapshot().epoch;
        let mut t = db.begin();
        t.set_die(Some(craft_core::geom::Rect::new(pt(0, 0), pt(10, 10))))
            .unwrap();
        let _ = t.commit("die");
        let d = db.changes_since(e).unwrap();
        assert!(d.floorplan && !d.constraints);
    }

    #[test]
    fn db_ids_differ() {
        let (a, b) = (Db::new(), Db::new());
        assert_ne!(a.id(), b.id());
        assert_eq!(a.id(), a.id());
    }

    #[test]
    fn start_step_clears_history() {
        let mut db = Db::new();
        with_inst(&mut db);
        let mut t = db.begin();
        t.add_module("x");
        let _ = t.commit("x");
        db.undo().unwrap();
        db.start_step();
        assert_eq!(db.redo().unwrap_err(), DbError::NothingToRedo);
        assert_eq!(db.undo().unwrap_err(), DbError::NothingToUndo);
        assert!(db.history().is_empty());
    }

    #[test]
    fn step_epoch_restarts_at_zero() {
        let mut db = Db::new();
        with_inst(&mut db);
        let mut t = db.begin();
        t.add_module("x");
        let _ = t.commit("x");
        db.start_step();
        assert_eq!(db.step_epoch(db.snapshot().epoch), Some(Epoch(0)));
        let mut t = db.begin();
        t.add_module("y");
        let ch = t.commit("y");
        assert_eq!(db.step_epoch(ch.epoch), Some(Epoch(1)));
        assert_eq!(db.step_epoch(Epoch(0)), None);
    }

    #[test]
    fn compact_resets_high_water() {
        let mut db = Db::new();
        with_inst(&mut db);
        let mut t = db.begin();
        let m = t.add_module("gone");
        t.add_inst(crate::ROOT_SCOPE, "g", m, M(m)).unwrap();
        let _ = t.commit("g");
        db.undo().unwrap();
        db.compact().unwrap();
        let d = db.snapshot().design;
        assert_eq!(
            db.high_water(),
            HighWater {
                modules: d.modules.len(),
                insts: d.insts.len(),
                nets: d.nets.len(),
                pins: d.pins.len(),
                ports: d.ports.len(),
                buses: d.buses.len(),
                rows: d.rows.len(),
                tracks: d.tracks.len(),
                iopins: d.io_pins.len(),
                blockages: d.blockages.len(),
                regions: d.regions.len(),
                region_rects: d.region_rects.len(),
                groups: d.groups.len(),
                segs: d.segs.len(),
                vias: d.vias.len(),
                via_defs: d.via_defs.len(),
                gcell_grid: d.gcell_grid.len(),
                dp_regions: d.dp_regions.len(),
            }
        );
        assert_eq!(db.high_water().insts, 1);
    }

    #[test]
    fn snapshots_are_send_and_sync() {
        fn check<T: Send + Sync>() {}
        check::<Snapshot>();
        check::<SnapshotSource>();
    }

    #[test]
    fn snapshot_isolation() {
        let mut db = Db::new();
        let (_, i) = with_inst(&mut db);
        let snap = db.snapshot();
        let mut t = db.begin();
        t.place(i, pt(5, 6), Orient::N, PlaceStatus::Placed)
            .unwrap();
        let ch = t.commit("place");
        assert_eq!(*snap.design.insts.x.get(i.raw()), 0);
        assert_eq!(*db.snapshot().design.insts.x.get(i.raw()), 5);
        assert!(snap.epoch < ch.epoch);
        assert_eq!(db.snapshot().epoch, ch.epoch);
    }

    #[test]
    fn source_reads_while_txn_open() {
        let mut db = Db::new();
        with_inst(&mut db);
        let committed = db.snapshot().epoch;
        let src = db.source();
        let mut t = db.begin();
        t.add_module("other");
        #[allow(
            clippy::disallowed_methods,
            reason = "test reads a source from another thread"
        )]
        let seen = std::thread::spawn(move || src.latest().epoch)
            .join()
            .unwrap();
        assert_eq!(seen, committed);
        let _ = t.commit("other");
        assert!(db.source().latest().epoch > committed);
    }

    #[test]
    fn undo_redo_roundtrip() {
        let mut db = Db::new();
        let empty = db.snapshot().design;
        let mut last = db.snapshot().epoch;
        for k in 0..3 {
            let mut t = db.begin();
            let m = t.add_module(&format!("m{k}"));
            t.add_inst(crate::ROOT_SCOPE, &format!("u{k}"), m, M(m))
                .unwrap();
            let ch = t.commit("c");
            assert!(ch.epoch > last);
            last = ch.epoch;
        }
        let end = db.snapshot().design;
        for _ in 0..3 {
            let ch = db.undo().unwrap();
            assert!(ch.epoch > last);
            last = ch.epoch;
        }
        assert!(db.snapshot().design.content_eq(&empty));
        assert_eq!(db.undo().unwrap_err(), DbError::NothingToUndo);
        for _ in 0..3 {
            let ch = db.redo().unwrap();
            assert!(ch.epoch > last);
            last = ch.epoch;
        }
        assert!(db.snapshot().design.content_eq(&end));
        assert_eq!(db.redo().unwrap_err(), DbError::NothingToRedo);
    }

    #[test]
    fn undo_returns_dirty_set() {
        let mut db = Db::new();
        let (_, i) = with_inst(&mut db);
        let mut t = db.begin();
        t.place(i, pt(1, 1), Orient::N, PlaceStatus::Placed)
            .unwrap();
        let _ = t.commit("p");
        let ch = db.undo().unwrap();
        assert_eq!(ch.dirty.insts, vec![i]);
        assert_eq!(db.redo().unwrap().dirty.insts, vec![i]);
    }

    #[test]
    fn undo_does_not_reuse_ids() {
        let mut db = Db::new();
        let mut t = db.begin();
        let m = t.add_module("top");
        let i0 = t.add_inst(crate::ROOT_SCOPE, "u0", m, M(m)).unwrap();
        assert_eq!(i0, InstId::new(0));
        let _ = t.commit("a");
        db.undo().unwrap();
        let mut t = db.begin();
        let m = t.add_module("top");
        let i1 = t.add_inst(crate::ROOT_SCOPE, "u1", m, M(m)).unwrap();
        assert_eq!(i1, InstId::new(1));
        let _ = t.commit("b");
        let d = db.snapshot().design;
        assert!(!d.insts.is_alive(i0));
        assert!(d.insts.is_alive(i1));
        assert_eq!(d.insts.len(), 2);
    }

    #[test]
    fn names_survive_undo_and_drop() {
        let mut db = Db::new();
        let mut t = db.begin();
        let m = t.add_module("foo");
        let id = *t.design().modules.name.get(m.raw());
        drop(t);
        assert_eq!(db.name(id), "foo");
        let mut t = db.begin();
        let m = t.add_module("foo");
        assert_eq!(*t.design().modules.name.get(m.raw()), id);
        let _ = t.commit("c");
        db.undo().unwrap();
        let mut t = db.begin();
        let m = t.add_module("foo");
        assert_eq!(*t.design().modules.name.get(m.raw()), id);
        let _ = t.commit("c");
        let snap = db.snapshot();
        assert_eq!(snap.design.name(id), "foo");
        db.undo().unwrap();
        assert_eq!(db.snapshot().design.name(id), "foo");
    }

    #[test]
    fn undo_without_history() {
        let mut db = Db::new();
        assert_eq!(db.undo().unwrap_err(), DbError::NothingToUndo);
        assert_eq!(db.redo().unwrap_err(), DbError::NothingToRedo);
    }

    #[test]
    fn dead_instance_errors() {
        let mut db = Db::new();
        let (_, i) = with_inst(&mut db);
        let mut t = db.begin();
        t.delete_inst(i).unwrap();
        let e = DbError::Dead(ObjRef::Inst(i));
        assert_eq!(
            t.place(i, pt(1, 1), Orient::N, PlaceStatus::Placed),
            Err(e.clone())
        );
        assert_eq!(t.add_pin(i, "a"), Err(e));
        t.add_module("later");
        let _ = t.commit("c");
        let ops = &db.history().last().unwrap().ops;
        assert!(matches!(
            ops.as_slice(),
            [Op::DeleteInst { inst, .. }, Op::AddModule { name, .. }] if *inst == i && db.name(*name) == "later"
        ));
    }

    #[test]
    fn commit_keeps_generation() {
        let mut db = Db::new();
        for k in 0..3 {
            let mut t = db.begin();
            t.add_module(&format!("m{k}"));
            let _ = t.commit("c");
            assert_eq!(db.snapshot().design.generation, 0);
        }
        db.undo().unwrap();
        assert_eq!(db.snapshot().design.generation, 0);
        db.redo().unwrap();
        assert_eq!(db.snapshot().design.generation, 0);
    }

    #[test]
    fn double_delete_errors() {
        let mut db = Db::new();
        let (_, i) = with_inst(&mut db);
        let mut t = db.begin();
        t.delete_inst(i).unwrap();
        assert_eq!(t.delete_inst(i), Err(DbError::Dead(ObjRef::Inst(i))));
        assert_eq!(
            t.delete_inst(InstId::new(9)),
            Err(DbError::OutOfRange(ObjRef::Inst(InstId::new(9))))
        );
        let _ = t.commit("c");
        assert_eq!(db.history().last().unwrap().ops.len(), 1);
    }

    #[test]
    fn delete_kills_pins_and_reports_nets() {
        let mut db = Db::new();
        let (top, i) = with_inst(&mut db);
        let mut t = db.begin();
        let n = t.add_net(crate::ROOT_SCOPE, "n", top).unwrap();
        let p = t.add_pin(i, "a").unwrap();
        t.connect(p, Some(n)).unwrap();
        let _ = t.commit("wire");
        let mut t = db.begin();
        t.delete_inst(i).unwrap();
        assert_eq!(t.connect(p, None), Err(DbError::Dead(ObjRef::Pin(p))));
        let ch = t.commit("del");
        assert_eq!(ch.dirty.nets, vec![n]);
        assert!(!db.snapshot().design.pins.is_alive(p));
    }

    #[test]
    fn bulk_replace_dirty() {
        let mut db = Db::new();
        let (_, _) = with_inst(&mut db);
        let d = db.snapshot().design;
        let mut x = d.insts.x.clone();
        x.set(0, 42);
        let mut t = db.begin();
        assert_eq!(
            t.replace_place_columns(
                x.clone(),
                d.insts.y.clone(),
                d.insts.orient.clone(),
                Column::new()
            ),
            Err(DbError::LengthMismatch {
                expected: 1,
                got: 0
            })
        );
        // An unplaced instance would be set to (0, 0), so the new status is Placed.
        let mut status = d.insts.status.clone();
        status.set(0, crate::tables::PlaceStatus::Placed);
        t.replace_place_columns(x, d.insts.y.clone(), d.insts.orient.clone(), status)
            .unwrap();
        let _ = t.commit("bulk");
        assert!(db.history().last().unwrap().dirty().all_placement);
        assert_eq!(*db.snapshot().design.insts.x.get(0), 42);
    }

    #[test]
    fn undo_limit_drops_oldest() {
        let mut db = Db::new();
        db.set_undo_limit(2);
        for k in 0..3 {
            let mut t = db.begin();
            t.add_module(&format!("m{k}"));
            let _ = t.commit("c");
        }
        assert_eq!(db.history().len(), 2);
        db.undo().unwrap();
        db.undo().unwrap();
        assert_eq!(db.undo().unwrap_err(), DbError::NothingToUndo);
    }

    fn add_module(db: &mut Db, name: &str) {
        let mut t = db.begin();
        t.add_module(name);
        let _ = t.commit("c");
    }

    #[test]
    fn back_to_takes_back_the_groups_after_the_mark_only() {
        let mut db = Db::new();
        add_module(&mut db, "a");
        let at = db.snapshot();
        let mark = db.mark();
        add_module(&mut db, "b");
        add_module(&mut db, "c");
        assert_eq!(db.back_to(mark), Ok(2));
        let now = db.snapshot();
        assert!(now.design.content_eq(&at.design));
        // Each undo published an epoch: the epoch moved on, the design is the old one.
        assert!(now.epoch.0 > at.epoch.0);
        assert_eq!(db.history().len(), 1);
        // The redo tail is gone.
        assert_eq!(db.redo().unwrap_err(), DbError::NothingToRedo);
        // The change log names what the take-back changed.
        assert!(db.changes_since(at.epoch).is_some());
    }

    #[test]
    fn a_joined_release_leaves_one_group_that_undoes_and_redoes_the_run() {
        let mut db = Db::new();
        add_module(&mut db, "a");
        let outer = db.mark();
        add_module(&mut db, "b");
        let at = db.snapshot();
        let mark = db.mark();
        for k in 0..4 {
            add_module(&mut db, &format!("m{k}"));
        }
        let end = db.snapshot();
        assert_eq!(db.history().len(), 6);
        assert_eq!(db.release_mark_joined(mark, "run"), Ok(4));
        // One group for the four: its operations in order, the designs of both ends.
        assert_eq!(db.history().len(), 3);
        let g = db.history().last().unwrap();
        assert_eq!(g.label, "run");
        assert_eq!(g.ops.len(), 4);
        assert!(g.before.content_eq(&at.design));
        assert!(g.after.content_eq(&end.design));
        assert_eq!(g.epoch, end.epoch);
        // The current design is not touched and no epoch is published.
        assert_eq!(db.snapshot().epoch, end.epoch);
        // One undo takes the run back, one redo makes it again.
        db.undo().unwrap();
        assert!(db.snapshot().design.content_eq(&at.design));
        db.redo().unwrap();
        assert!(db.snapshot().design.content_eq(&end.design));
        // A mark opened before the run still takes it back, with the group before it.
        assert_eq!(db.back_to(outer), Ok(2));
        assert_eq!(db.history().len(), 1);
        // A mark opened after the join names the groups as they are now.
        let later = db.mark();
        add_module(&mut db, "z");
        assert_eq!(db.back_to(later), Ok(1));
    }

    #[test]
    fn a_joined_release_leaves_the_groups_a_later_mark_pins_and_a_run_of_one() {
        let mut db = Db::new();
        let mark = db.mark();
        add_module(&mut db, "a");
        // One group: nothing to join.
        assert_eq!(db.release_mark_joined(mark, "run"), Ok(0));
        assert_eq!(db.history().last().unwrap().label, "c");
        let mark = db.mark();
        add_module(&mut db, "b");
        let inner = db.mark();
        add_module(&mut db, "c");
        add_module(&mut db, "d");
        // The inner mark is open and names a group of the run: the groups stay apart.
        assert_eq!(db.release_mark_joined(mark, "run"), Ok(0));
        assert_eq!(db.history().len(), 4);
        assert_eq!(db.back_to(inner), Ok(2));
        assert_eq!(db.history().len(), 2);
        // A journal that went back below the mark and on: the groups are not those of the
        // mark, and they stay apart.
        let mark = db.mark();
        db.undo().unwrap();
        for k in 0..3 {
            add_module(&mut db, &format!("n{k}"));
        }
        assert_eq!(db.release_mark_joined(mark, "run"), Ok(0));
        assert_eq!(db.history().len(), 4);
        // A mark that is not open is refused.
        let mut other = Db::new();
        let foreign = other.mark();
        assert_eq!(
            db.release_mark_joined(foreign, "run"),
            Err(DbError::StaleMark)
        );
    }

    #[test]
    fn a_joined_release_gives_the_undo_limit_back() {
        let mut db = Db::new();
        db.set_undo_limit(2);
        let mark = db.mark();
        for k in 0..5 {
            add_module(&mut db, &format!("m{k}"));
        }
        assert_eq!(db.history().len(), 5);
        assert_eq!(db.release_mark_joined(mark, "run"), Ok(5));
        assert_eq!(db.history().len(), 1);
        // The joined run is one group against the limit.
        add_module(&mut db, "x");
        add_module(&mut db, "y");
        assert_eq!(db.history().len(), 2);
        assert_eq!(db.history()[0].ops.len(), 1);
    }

    #[test]
    fn an_open_mark_keeps_its_groups_against_the_undo_limit() {
        let mut db = Db::new();
        db.set_undo_limit(1);
        add_module(&mut db, "a");
        let mark = db.mark();
        for k in 0..3 {
            add_module(&mut db, &format!("m{k}"));
        }
        // The limit is 1; the three groups of the mark stay, and so does the one before it
        // (only the groups before the mark may go, and `a` is the one before it: dropped).
        assert_eq!(db.history().len(), 3);
        assert_eq!(db.back_to(mark), Ok(3));
        assert_eq!(db.history().len(), 0);
        // Released marks give the limit back.
        let mark = db.mark();
        for k in 0..3 {
            add_module(&mut db, &format!("n{k}"));
        }
        assert_eq!(db.history().len(), 3);
        db.release_mark(mark).unwrap();
        assert_eq!(db.history().len(), 1);
    }

    #[test]
    fn a_mark_that_is_closed_foreign_or_from_before_a_step_is_refused() {
        let mut db = Db::new();
        let mut other = Db::new();
        let foreign = other.mark();
        assert_eq!(db.back_to(foreign), Err(DbError::StaleMark));
        let old = db.mark();
        db.start_step();
        assert_eq!(db.back_to(old), Err(DbError::StaleMark));
        let mark = db.mark();
        let id = mark.id();
        db.release_mark(mark).unwrap();
        // A mark of the same number, forged by opening again, is another mark.
        let again = db.mark();
        assert_ne!(again.id(), id);
        db.release_mark(again).unwrap();
    }

    #[test]
    fn a_mark_refuses_a_journal_that_went_back_below_it() {
        let mut db = Db::new();
        add_module(&mut db, "a");
        let mark = db.mark();
        add_module(&mut db, "b");
        // A plain undo takes back the group of the mark and one more.
        db.undo().unwrap();
        db.undo().unwrap();
        let before = db.snapshot();
        assert_eq!(db.back_to(mark), Err(DbError::MarkMismatch));
        assert!(db.snapshot().design.content_eq(&before.design));
    }

    #[test]
    fn a_mark_refuses_a_journal_whose_next_group_is_not_the_one_committed_after_it() {
        let mut db = Db::new();
        add_module(&mut db, "a");
        let mark = db.mark();
        // The group before the mark is taken back and another is committed in its place: the
        // count of the journal is the mark's, but the group before the mark is newer than it.
        db.undo().unwrap();
        add_module(&mut db, "b");
        assert_eq!(db.back_to(mark), Err(DbError::MarkMismatch));
    }

    #[test]
    fn commit_after_undo_drops_redo_tail() {
        let mut db = Db::new();
        for k in 0..2 {
            let mut t = db.begin();
            t.add_module(&format!("m{k}"));
            let _ = t.commit("c");
        }
        db.undo().unwrap();
        let mut t = db.begin();
        t.add_module("x");
        let _ = t.commit("c");
        assert_eq!(db.redo().unwrap_err(), DbError::NothingToRedo);
    }

    #[test]
    fn errors_become_diagnostics() {
        let d: Diagnostic = DbError::Dead(ObjRef::Inst(InstId::new(1))).into();
        assert_eq!(d.code().as_str(), "DB0001");
        assert_eq!(d.locations.len(), 1);
        let codes: Vec<String> = [
            DbError::Dead(ObjRef::Net(NetId::new(0))),
            DbError::OutOfRange(ObjRef::Pin(PinId::new(0))),
            DbError::LengthMismatch {
                expected: 1,
                got: 2,
            },
            DbError::NothingToUndo,
            DbError::NothingToRedo,
            DbError::StaleId {
                expected: 1,
                got: 0,
            },
        ]
        .into_iter()
        .map(|e| Diagnostic::from(e).code().as_str().to_owned())
        .collect();
        assert_eq!(
            codes,
            ["DB0001", "DB0002", "DB0003", "DB0004", "DB0005", "DB0006"]
        );
    }

    #[derive(Clone, Debug)]
    enum R {
        Module,
        Inst(usize),
        Net(usize),
        Pin(usize),
        Connect(usize, Option<usize>),
        Place(usize, i32, i32),
        Delete(usize),
        Commit,
        Drop,
        Undo,
        Redo,
    }

    fn arb_r() -> impl Strategy<Value = R> {
        prop_oneof![
            Just(R::Module),
            any::<usize>().prop_map(R::Inst),
            any::<usize>().prop_map(R::Net),
            any::<usize>().prop_map(R::Pin),
            (any::<usize>(), proptest::option::of(any::<usize>()))
                .prop_map(|(a, b)| R::Connect(a, b)),
            (any::<usize>(), -50..50, -50..50).prop_map(|(a, x, y)| R::Place(a, x, y)),
            any::<usize>().prop_map(R::Delete),
            Just(R::Commit),
            Just(R::Drop),
            Just(R::Undo),
            Just(R::Redo),
        ]
    }

    /// A tag with what the object looked like when it was handed out.
    #[derive(Clone, Debug)]
    enum Tagged {
        Module(GenId<ModuleId>, String),
        Inst(GenId<InstId>, String, ModuleId),
        Net(GenId<NetId>, String, ModuleId),
        Pin(GenId<PinId>, String, InstId),
    }

    /// Each tag either resolves to the same object (same name and links) or errors.
    fn check_tags(snap: &Snapshot, tags: &[Tagged]) -> Result<(), TestCaseError> {
        let d = &snap.design;
        for t in tags {
            match t {
                Tagged::Module(g, name) => {
                    if let Ok(id) = snap.resolve_module(*g) {
                        prop_assert_eq!(d.name(*d.modules.name.get(id.raw())), name);
                    }
                }
                Tagged::Inst(g, name, parent) => {
                    if let Ok(id) = snap.resolve_inst(*g) {
                        prop_assert_eq!(d.name(*d.insts.name.get(id.raw())), name);
                        prop_assert_eq!(*d.insts.parent.get(id.raw()), *parent);
                    }
                }
                Tagged::Net(g, name, parent) => {
                    if let Ok(id) = snap.resolve_net(*g) {
                        prop_assert_eq!(d.name(*d.nets.name.get(id.raw())), name);
                        prop_assert_eq!(*d.nets.parent.get(id.raw()), *parent);
                    }
                }
                Tagged::Pin(g, port, inst) => {
                    if let Ok(id) = snap.resolve_pin(*g) {
                        prop_assert_eq!(d.name(*d.pins.port.get(id.raw())), port);
                        prop_assert_eq!(*d.pins.inst.get(id.raw()), *inst);
                    }
                }
            }
        }
        Ok(())
    }

    proptest! {
        #[test]
        fn random_ops_undo_redo(rs in proptest::collection::vec(arb_r(), 1..80)) {
            let mut db = Db::new();
            let start = db.snapshot().design;
            let mut snaps: Vec<(Snapshot, String)> = Vec::new();
            let mut handed: HashSet<InstId> = HashSet::new();
            let mut tags: Vec<Tagged> = Vec::new();
            let (mut mods, mut insts, mut nets, mut pins) = (vec![], vec![], vec![], vec![]);
            let mut pending: Vec<R> = Vec::new();
            let mut serial = 0usize;
            for r in rs.iter().cloned().chain([R::Commit]) {
                match r {
                    R::Commit | R::Drop => {
                        let commit = matches!(r, R::Commit);
                        let generation = db.snapshot().design.generation;
                        let mut t = db.begin();
                        for p in pending.drain(..) {
                            serial += 1;
                            match p {
                                R::Module => {
                                    let name = format!("m{serial}");
                                    let m = t.add_module(&name);
                                    tags.push(Tagged::Module(GenId { id: m, generation }, name));
                                    mods.push(m);
                                }
                                R::Inst(k) if !mods.is_empty() => {
                                    let m = mods[k % mods.len()];
                                    let name = format!("i{serial}");
                                    if let Ok(i) = t.add_inst(crate::ROOT_SCOPE, &name, m, M(m)) {
                                        prop_assert!(handed.insert(i));
                                        tags.push(Tagged::Inst(GenId { id: i, generation }, name, m));
                                        insts.push(i);
                                    }
                                }
                                R::Net(k) if !mods.is_empty() => {
                                    let m = mods[k % mods.len()];
                                    let name = format!("n{serial}");
                                    if let Ok(n) = t.add_net(crate::ROOT_SCOPE, &name, m) {
                                        tags.push(Tagged::Net(GenId { id: n, generation }, name, m));
                                        nets.push(n);
                                    }
                                }
                                R::Pin(k) if !insts.is_empty() => {
                                    let i = insts[k % insts.len()];
                                    let name = format!("p{serial}");
                                    if let Ok(p) = t.add_pin(i, &name) {
                                        tags.push(Tagged::Pin(GenId { id: p, generation }, name, i));
                                        pins.push(p);
                                    }
                                }
                                R::Connect(a, b) if !pins.is_empty() => {
                                    let n = b.and_then(|b| (!nets.is_empty()).then(|| nets[b % nets.len()]));
                                    let _ = t.connect(pins[a % pins.len()], n);
                                }
                                R::Place(k, x, y) if !insts.is_empty() => {
                                    let _ = t.place(insts[k % insts.len()], pt(x, y), Orient::N, PlaceStatus::Placed);
                                }
                                R::Delete(k) if !insts.is_empty() => {
                                    let _ = t.delete_inst(insts[k % insts.len()]);
                                }
                                _ => {}
                            }
                        }
                        if commit {
                            let _ = t.commit("g");
                            let s = db.snapshot();
                            let f = fingerprint(&s.design);
                            snaps.push((s, f));
                        }
                    }
                    R::Undo => {
                        let _ = db.undo();
                    }
                    R::Redo => {
                        let _ = db.redo();
                    }
                    other => pending.push(other),
                }
                check_tags(&db.snapshot(), &tags)?;
            }
            // Ids from a dropped Txn may name rows that never existed in a commit; the
            // lists above only guide random choices, errors are skipped.
            let end = db.snapshot().design;
            let mut undone = 0;
            while db.undo().is_ok() {
                undone += 1;
                check_tags(&db.snapshot(), &tags)?;
            }
            prop_assert!(db.snapshot().design.content_eq(&start));
            for _ in 0..undone {
                db.redo().unwrap();
                check_tags(&db.snapshot(), &tags)?;
            }
            prop_assert!(db.snapshot().design.content_eq(&end));
            for (s, f) in &snaps {
                prop_assert_eq!(&fingerprint(&s.design), f);
            }
        }
    }

    #[test]
    fn tags_after_compact_add_resolve() {
        let mut db = Db::new();
        let mut t = db.begin();
        let top = t.add_module("top");
        let a = t.add_inst(crate::ROOT_SCOPE, "a", top, M(top)).unwrap();
        let b = t.add_inst(crate::ROOT_SCOPE, "b", top, M(top)).unwrap();
        let _ = t.commit("setup");
        let snap = db.snapshot();
        let (old_top, old_a, old_b) = (snap.tag(top), snap.tag(a), snap.tag(b));
        let mut t = db.begin();
        t.delete_inst(a).unwrap();
        let _ = t.commit("delete");
        let remap = db.compact().unwrap();
        let mut t = db.begin();
        let top2 = remap.modules[top.index()].unwrap();
        let c = t.add_inst(crate::ROOT_SCOPE, "c", top2, M(top2)).unwrap();
        let _ = t.commit("add");
        let snap = db.snapshot();
        let stale = DbError::StaleId {
            expected: 1,
            got: 0,
        };
        assert_eq!(snap.resolve_module(old_top), Err(stale.clone()));
        assert_eq!(snap.resolve_inst(old_a), Err(stale.clone()));
        assert_eq!(snap.resolve_inst(old_b), Err(stale));
        let new_b = remap.insts[b.index()].unwrap();
        assert_eq!(snap.resolve_inst(snap.tag(new_b)), Ok(new_b));
        assert_eq!(snap.resolve_inst(snap.tag(c)), Ok(c));
        assert_eq!(snap.resolve_module(snap.tag(top2)), Ok(top2));
        assert_ne!(c, new_b);
    }

    #[test]
    fn errors_name_the_object() {
        let e = DbError::Dead(ObjRef::Inst(InstId::new(1)));
        assert_eq!(e.to_string(), "inst#1 is deleted");
        let e = DbError::OutOfRange(ObjRef::Net(NetId::new(2)));
        assert_eq!(e.to_string(), "net#2 is out of range");
        assert_eq!(ObjRef::Module(ModuleId::new(0)).to_string(), "module#0");
        assert_eq!(ObjRef::Pin(PinId::new(3)).to_string(), "pin#3");
    }
}
