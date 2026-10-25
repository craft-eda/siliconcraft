//! The database: snapshots, epochs and the undo journal.

use std::sync::{Arc, PoisonError, RwLock};

use sc_core::id::NameId;
use sc_core::names::NameInterner;

use crate::column::Column;
use crate::design::Design;
use crate::error::DbError;
use crate::journal::{Dirty, Group};
use crate::txn::Txn;

/// The version number of a published design. Every commit, undo and redo publishes a new,
/// strictly higher epoch, so an epoch never names two different contents.
#[derive(Copy, Clone, Eq, PartialEq, Ord, PartialOrd, Hash, Debug)]
pub struct Epoch(pub u64);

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

impl SnapshotSource {
    /// The latest published snapshot.
    #[must_use]
    pub fn latest(&self) -> Snapshot {
        self.current
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    fn publish(&self, snap: Snapshot) {
        let mut guard = self.current.write().unwrap_or_else(PoisonError::into_inner);
        let old = std::mem::replace(&mut *guard, snap);
        drop(guard);
        drop(old);
    }
}

/// What a commit, undo or redo changed.
#[derive(Clone, Debug)]
pub struct Change {
    /// The newly published epoch.
    pub epoch: Epoch,
    /// The records changed.
    pub dirty: Dirty,
}

/// The next free ID of each table. It only grows, so an ID is never reused.
#[derive(Copy, Clone, Debug, Default)]
pub(crate) struct HighWater {
    pub modules: u32,
    pub insts: u32,
    pub nets: u32,
    pub pins: u32,
}

/// The database: the current design, the name store and the journal. One writer.
#[derive(Debug)]
pub struct Db {
    source: SnapshotSource,
    interner: NameInterner,
    names: Column<Arc<str>>,
    pub(crate) hwm: HighWater,
    last_epoch: u64,
    history: Vec<Group>,
    /// Number of groups in `history` that are applied; the rest is the redo tail.
    applied: usize,
    undo_limit: usize,
}

impl Default for Db {
    fn default() -> Self {
        Self::new()
    }
}

impl Db {
    /// An empty database at epoch 0.
    #[must_use]
    pub fn new() -> Self {
        let snap = Snapshot {
            design: Design::new(),
            epoch: Epoch(0),
        };
        Self {
            source: SnapshotSource {
                current: Arc::new(RwLock::new(snap)),
            },
            interner: NameInterner::new(),
            names: Column::new(),
            hwm: HighWater::default(),
            last_epoch: 0,
            history: Vec::new(),
            applied: 0,
            undo_limit: usize::MAX,
        }
    }

    /// The latest snapshot.
    #[must_use]
    pub fn snapshot(&self) -> Snapshot {
        self.source.latest()
    }

    /// A handle that reads the latest snapshot from any thread.
    #[must_use]
    pub fn source(&self) -> SnapshotSource {
        self.source.clone()
    }

    /// Starts a transaction.
    #[must_use]
    pub fn begin(&mut self) -> Txn<'_> {
        let design = self.snapshot().design;
        Txn::new(self, design)
    }

    /// The applied groups, oldest first. Groups that undo took back are not listed.
    #[must_use]
    pub fn history(&self) -> &[Group] {
        &self.history[..self.applied]
    }

    /// Keeps at most `groups` undoable groups. The oldest are dropped first. Snapshots held
    /// elsewhere are unaffected.
    pub fn set_undo_limit(&mut self, groups: usize) {
        self.undo_limit = groups;
        self.trim();
    }

    /// The text of a name. Names are never removed.
    ///
    /// # Panics
    /// Panics when `id` was not produced by this database.
    #[must_use]
    pub fn name(&self, id: NameId) -> &str {
        self.interner.get(id)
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
        let dirty = self.history[i].dirty();
        self.applied = i;
        Ok(Change {
            epoch: self.publish(design),
            dirty,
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
        Ok(Change {
            epoch: self.publish(design),
            dirty,
        })
    }

    /// Returns the ID of `s`, adding it to the name store when new.
    pub(crate) fn intern(&mut self, s: &str) -> NameId {
        let id = self.interner.intern(s);
        while (self.names.len() as usize) < self.interner.len() {
            let next = NameId::new(self.names.len());
            self.names.push(Arc::from(self.interner.get(next)));
        }
        id
    }

    /// Publishes `design` with the current names at a new epoch.
    fn publish(&mut self, mut design: Design) -> Epoch {
        design.names = self.names.clone();
        let epoch = self.next_epoch();
        self.source.publish(Snapshot { design, epoch });
        epoch
    }

    /// Replaces the design with a compacted one, clears the history and publishes it.
    pub(crate) fn install_compacted(&mut self, design: Design) -> Epoch {
        self.history.clear();
        self.applied = 0;
        self.publish(design)
    }

    fn next_epoch(&mut self) -> Epoch {
        self.last_epoch += 1;
        Epoch(self.last_epoch)
    }

    /// Records a committed group and publishes its result.
    pub(crate) fn commit_group(
        &mut self,
        label: &str,
        ops: Vec<crate::journal::Op>,
        mut design: Design,
    ) -> Change {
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
        self.source.publish(Snapshot { design, epoch });
        Change { epoch, dirty }
    }

    fn trim(&mut self) {
        let extra = self.applied.saturating_sub(self.undo_limit);
        if extra > 0 {
            self.history.drain(..extra);
            self.applied -= extra;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tables::{MasterRef, PlaceStatus};
    use proptest::prelude::*;
    use sc_api::diag::{Diagnostic, ObjRef};
    use sc_core::geom::{Orient, Point};
    use sc_core::id::{InstId, ModuleId, NetId, PinId};
    use sc_core::names::NameLookup;
    use std::collections::HashSet;

    use crate::error::DbError;
    use crate::journal::Op;

    const M: fn(ModuleId) -> MasterRef = MasterRef::Module;

    /// Module `top` and one instance, committed.
    fn with_inst(db: &mut Db) -> (ModuleId, InstId) {
        let mut t = db.begin();
        let top = t.add_module("top");
        let i = t.add_inst("u0", top, M(top)).unwrap();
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
            "{} {} {} {} {} {} {} {} {} {}",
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
        )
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
            t.add_inst(&format!("u{k}"), m, M(m)).unwrap();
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
        let i0 = t.add_inst("u0", m, M(m)).unwrap();
        assert_eq!(i0, InstId::new(0));
        let _ = t.commit("a");
        db.undo().unwrap();
        let mut t = db.begin();
        let m = t.add_module("top");
        let i1 = t.add_inst("u1", m, M(m)).unwrap();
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
            [Op::DeleteInst { inst, .. }, Op::AddModule { name, .. }] if *inst == i && name == "later"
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
        let n = t.add_net("n", top).unwrap();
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
        t.replace_place_columns(
            x,
            d.insts.y.clone(),
            d.insts.orient.clone(),
            d.insts.status.clone(),
        )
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
        assert_eq!(d.code.as_str(), "DB0001");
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
        .map(|e| Diagnostic::from(e).code.as_str().to_owned())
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
        ]
    }

    proptest! {
        #[test]
        fn random_ops_undo_redo(rs in proptest::collection::vec(arb_r(), 1..80)) {
            let mut db = Db::new();
            let start = db.snapshot().design;
            let mut snaps: Vec<(Snapshot, String)> = Vec::new();
            let mut handed: HashSet<InstId> = HashSet::new();
            let (mut mods, mut insts, mut nets, mut pins) = (vec![], vec![], vec![], vec![]);
            let mut pending: Vec<R> = Vec::new();
            let mut groups = 0usize;
            for r in rs.iter().cloned().chain([R::Commit]) {
                match r {
                    R::Commit | R::Drop => {
                        let commit = matches!(r, R::Commit);
                        let mut t = db.begin();
                        for p in pending.drain(..) {
                            match p {
                                R::Module => mods.push(t.add_module("m")),
                                R::Inst(k) if !mods.is_empty() => {
                                    let m = mods[k % mods.len()];
                                    if let Ok(i) = t.add_inst(&format!("i{k}"), m, M(m)) {
                                        prop_assert!(handed.insert(i));
                                        insts.push(i);
                                    }
                                }
                                R::Net(k) if !mods.is_empty() => {
                                    if let Ok(n) = t.add_net("n", mods[k % mods.len()]) { nets.push(n); }
                                }
                                R::Pin(k) if !insts.is_empty() => {
                                    if let Ok(p) = t.add_pin(insts[k % insts.len()], "p") { pins.push(p); }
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
                            groups += 1;
                            let s = db.snapshot();
                            let f = fingerprint(&s.design);
                            snaps.push((s, f));
                        }
                    }
                    other => pending.push(other),
                }
            }
            // Ids from a dropped Txn may name rows that never existed in a commit; the
            // lists above only guide random choices, errors are skipped.
            let end = db.snapshot().design;
            for _ in 0..groups {
                db.undo().unwrap();
            }
            prop_assert!(db.snapshot().design.content_eq(&start));
            for _ in 0..groups {
                db.redo().unwrap();
            }
            prop_assert!(db.snapshot().design.content_eq(&end));
            for (s, f) in &snaps {
                prop_assert_eq!(&fingerprint(&s.design), f);
            }
        }
    }
}
