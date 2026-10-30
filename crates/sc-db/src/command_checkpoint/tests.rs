use super::*;
use crate::{CommandRollbackError, RollbackIdentity};

fn add_module(db: &mut Db, name: &str) -> sc_core::id::ModuleId {
    let mut txn = db.begin();
    let id = txn.add_module(name);
    let _ = txn.commit(name);
    id
}

fn assert_groups(db: &Db, saved: &[Group], applied: usize) {
    let state = db.history_state();
    assert_eq!(state.applied, applied);
    assert_eq!(state.groups.len(), saved.len());
    for (got, want) in state.groups.iter().zip(saved) {
        assert_eq!(got.label, want.label);
        assert_eq!(got.epoch, want.epoch);
        assert_eq!(format!("{:?}", got.ops), format!("{:?}", want.ops));
        assert!(got.before.content_eq(&want.before));
        assert!(got.after.content_eq(&want.after));
    }
}

// Losing either the redo tail or a pruned oldest group must fail this witness.
#[test]
fn reject_restores_prior_redo_and_trimmed_groups() {
    let mut db = Db::new();
    add_module(&mut db, "one");
    add_module(&mut db, "two");
    add_module(&mut db, "three");
    db.undo().unwrap();
    db.set_undo_limit(2);
    let saved = db.history_state().groups.to_vec();
    let mut checkpoint = db.begin_command_checkpoint();
    for name in ["rejected-a", "rejected-b", "rejected-c"] {
        add_module(&mut db, name);
    }
    assert_eq!(db.history()[0].label, "rejected-b");
    db.set_undo_limit(1);
    assert_eq!(
        checkpoint.restore(&mut db).unwrap(),
        RollbackIdentity::SameSource
    );
    assert_groups(&db, &saved, 2);
    assert_eq!(db.undo_limit, 2);
    assert_eq!(db.log_len, 2);
    db.redo().unwrap();
    assert!(db.snapshot().design.modules.alive.get(2));
    db.undo().unwrap();
    db.undo().unwrap();
    db.undo().unwrap();
    assert!(db.snapshot().design.modules.alive.iter().all(|live| !live));
    assert!(matches!(db.undo(), Err(DbError::NothingToUndo)));
}

// Rewinding names, reservations or issued epochs breaks allocator continuity.
#[test]
fn same_source_rejection_preserves_names_ids_and_issued_epochs() {
    let mut db = Db::new();
    add_module(&mut db, "accepted");
    let accepted = db.capture_view();
    let source = db.source();
    let identity = db.source_identity();
    let saved = db.history_state().groups.to_vec();
    let mut checkpoint = db.begin_command_checkpoint();
    let dropped = db.begin().add_module("dropped");
    let committed = add_module(&mut db, "rejected-one");
    add_module(&mut db, "rejected-two");
    let late_dropped = db.begin().add_module("late-dropped");
    let highest = db.snapshot().epoch;
    let hwm = db.high_water();
    let names = db.name_count();
    checkpoint.restore(&mut db).unwrap();
    assert!(identity.same_db(&db.source_identity()));
    assert_eq!(db.high_water(), hwm);
    assert_eq!(db.name_count(), names);
    assert_eq!(db.snapshot().design.names.len() as usize, names);
    assert_eq!(db.name(NameId::new(1)), "dropped");
    assert_eq!(db.name(NameId::new(2)), "rejected-one");
    assert_eq!(db.name(NameId::new(4)), "late-dropped");
    assert_eq!(late_dropped.raw(), 4);
    assert_eq!(dropped.raw(), 1);
    assert_eq!(committed.raw(), 2);
    assert_groups(&db, &saved, 1);
    assert_eq!(db.snapshot().design.modules.len(), 1);
    assert_eq!(accepted.design.modules.len(), 1);
    assert_eq!(accepted.design.names.len(), 1);
    let recovery = db.snapshot().epoch;
    assert_eq!(recovery, Epoch(highest.0 + 1));
    assert_eq!(source.latest().epoch, recovery);
    assert!(db.changes_since(highest).is_none());
    assert!(db.changes_since(accepted.epoch).is_none());
    assert_eq!(db.changes_since(recovery), Some(Dirty::default()));
    let next = add_module(&mut db, "next");
    assert_eq!(next.raw(), hwm.modules);
    assert_eq!(db.snapshot().epoch, Epoch(recovery.0 + 1));
    assert!(db.changes_since(recovery).unwrap().topology);
    assert_eq!(db.undo().unwrap().epoch, Epoch(recovery.0 + 2));
    assert_eq!(db.redo().unwrap().epoch, Epoch(recovery.0 + 3));
}

// A foreign source with equal generation/epoch must not inherit old allocator identity.
#[test]
fn replacement_recovery_creates_a_new_source() {
    let mut db = Db::new();
    add_module(&mut db, "accepted");
    add_module(&mut db, "redo");
    db.undo().unwrap();
    let accepted = db.capture_view();
    let saved = db.history_state().groups.to_vec();
    let hwm = db.high_water();
    let names = db.name_count();
    let original = db.source();
    let original_id = db.id();
    let mut checkpoint = db.begin_command_checkpoint();
    add_module(&mut db, "abandoned-reservation");
    db = Db::new();
    for name in ["foreign-one", "foreign-two", "foreign-three"] {
        add_module(&mut db, name);
    }
    assert_eq!(db.snapshot().epoch, accepted.epoch);
    assert_eq!(db.snapshot().design.generation, accepted.design.generation);
    let replaced = db.source();
    let replaced_id = db.id();
    assert_eq!(
        checkpoint.restore(&mut db).unwrap(),
        RollbackIdentity::NewSource
    );
    assert!(!original.same_db(&db.source()));
    assert!(!replaced.same_db(&db.source()));
    assert_ne!(db.id(), original_id);
    assert_ne!(db.id(), replaced_id);
    assert!(db.snapshot().design.content_eq(&accepted.design));
    assert_eq!(db.high_water(), hwm);
    assert_eq!(db.name_count(), names);
    assert_groups(&db, &saved, 1);
    let recovery = db.snapshot().epoch;
    assert_eq!(recovery, Epoch(accepted.epoch.0 + 1));
    assert_eq!(original.latest().epoch, Epoch(4));
    assert_eq!(replaced.latest().epoch, Epoch(3));
    assert_eq!(db.changes_since(recovery), Some(Dirty::default()));
    assert!(db.changes_since(accepted.epoch).is_none());
    db.redo().unwrap();
    assert_eq!(db.snapshot().design.modules.len(), 2);
    assert_eq!(add_module(&mut db, "next").raw(), hwm.modules);
    assert_eq!(db.name(NameId::new(2)), "next");
}

// Compaction shares the old source, but reset counters cannot survive rejection there.
#[test]
fn rejected_compaction_recovers_in_a_fresh_identity() {
    use crate::MasterRef;
    let mut db = Db::new();
    let top = add_module(&mut db, "top");
    let mut txn = db.begin();
    let gone = txn.add_inst("gone", top, MasterRef::Module(top)).unwrap();
    txn.add_inst("live", top, MasterRef::Module(top)).unwrap();
    let _ = txn.commit("instances");
    let mut txn = db.begin();
    txn.delete_inst(gone).unwrap();
    let _ = txn.commit("delete");
    add_module(&mut db, "redo");
    db.undo().unwrap();
    let accepted = db.capture_view();
    let saved = db.history_state().groups.to_vec();
    let hwm = db.high_water();
    let source = db.source();
    let mut checkpoint = db.begin_command_checkpoint();
    db.compact().unwrap();
    assert_eq!(db.high_water().insts, 1);
    assert_eq!(
        db.snapshot().design.generation,
        accepted.design.generation + 1
    );
    assert_eq!(
        checkpoint.restore(&mut db).unwrap(),
        RollbackIdentity::NewSource
    );
    assert!(!source.same_db(&db.source()));
    assert!(db.snapshot().design.content_eq(&accepted.design));
    assert_eq!(db.high_water(), hwm);
    assert_groups(&db, &saved, 3);
    db.redo().unwrap();
    db.undo().unwrap();
    let mut txn = db.begin();
    let next = txn.add_inst("next", top, MasterRef::Module(top)).unwrap();
    assert_eq!(next.raw(), 2);
    let _ = txn.commit("next");
}

// Command entry must not accidentally apply ordinary start_step's history/log clearing.
#[test]
fn command_base_preserves_history() {
    let mut db = Db::new();
    add_module(&mut db, "one");
    db.start_step();
    add_module(&mut db, "two");
    add_module(&mut db, "three");
    db.undo().unwrap();
    let entry = db.snapshot().epoch;
    let saved = db.history_state().groups.to_vec();
    let dirty = db.changes_since(Epoch(1));
    let checkpoint = db.begin_command_checkpoint();
    assert_eq!(db.step_epoch(entry), Some(Epoch(0)));
    assert_eq!(db.step_epoch(Epoch(entry.0 - 1)), None);
    assert_groups(&db, &saved, 1);
    assert_eq!(db.changes_since(Epoch(1)), dirty);
    checkpoint.accept(); // An empty query consumes no group or epoch.
    assert_eq!(db.snapshot().epoch, entry);
    assert_groups(&db, &saved, 1);
    let checkpoint = db.begin_command_checkpoint();
    add_module(&mut db, "first-command-commit");
    add_module(&mut db, "second-command-commit");
    assert_eq!(db.step_epoch(db.snapshot().epoch), Some(Epoch(2)));
    checkpoint.accept();
    assert_eq!(db.history().len(), 3);
    let saved_base = db.epoch_base;
    let mut checkpoint = db.begin_command_checkpoint();
    add_module(&mut db, "failure");
    assert_eq!(db.step_epoch(db.snapshot().epoch), Some(Epoch(1)));
    checkpoint.restore(&mut db).unwrap();
    assert_eq!(db.epoch_base, saved_base);
    db.start_step();
    assert!(db.history_state().groups.is_empty());
    assert!(db.changes_since(entry).is_none());
}

#[test]
fn acceptance_and_drop_leave_resulting_replacement_untouched() {
    for accept in [true, false] {
        let mut db = Db::new();
        add_module(&mut db, "old");
        let checkpoint = db.begin_command_checkpoint();
        db = Db::new();
        add_module(&mut db, "replacement");
        let id = db.source_identity();
        if accept {
            checkpoint.accept();
        } else {
            drop(checkpoint);
        }
        assert!(id.same_db(&db.source_identity()));
        assert_eq!(db.history()[0].label, "replacement");
        assert_eq!(db.name_count(), 1);
    }
}

// Refusal must neither consume the token nor partially overwrite the current database.
#[test]
fn checked_epoch_refusal_keeps_saved_state_and_current_unchanged() {
    for replacement in [false, true] {
        let mut db = Db::new();
        add_module(&mut db, "accepted");
        if replacement {
            db.last_epoch = u64::MAX;
        }
        let mut checkpoint = db.begin_command_checkpoint();
        if replacement {
            db = Db::new();
            add_module(&mut db, "replacement");
        } else {
            add_module(&mut db, "rejected");
            db.last_epoch = u64::MAX;
        }
        let before = db.capture_view();
        let id = db.source_identity();
        let hwm = db.high_water();
        let history = db.history_state().groups.to_vec();
        let base = db.epoch_base;
        let last_epoch = db.last_epoch;
        for _ in 0..2 {
            assert_eq!(
                checkpoint.restore(&mut db),
                Err(CommandRollbackError::EpochExhausted)
            );
            assert!(Arc::ptr_eq(&db.capture_view(), &before));
            assert!(id.same_db(&db.source_identity()));
            assert_eq!(db.high_water(), hwm);
            assert_eq!(db.epoch_base, base);
            assert_eq!(db.last_epoch, last_epoch);
            assert_groups(&db, &history, history.len());
        }
        if !replacement {
            db.last_epoch = u64::MAX - 1;
            checkpoint.restore(&mut db).unwrap();
            assert_eq!(db.snapshot().epoch, Epoch(u64::MAX));
            assert_eq!(db.history()[0].label, "accepted");
            assert_eq!(
                checkpoint.restore(&mut db),
                Err(CommandRollbackError::AlreadyResolved)
            );
        }
    }
}

#[derive(Debug)]
struct TestExtension {
    text: String,
    accountable: bool,
}

static TEST_EXTENSION: crate::ExtensionDef = crate::ExtensionDef {
    name: "command_test",
    about: "Immutable command rollback test data.",
    sections: &[],
    load: |_| unreachable!("this fixture is never serialized"),
};

impl crate::Extension for TestExtension {
    fn def(&self) -> &'static crate::ExtensionDef {
        &TEST_EXTENSION
    }
    fn sections(
        &self,
    ) -> Result<Vec<crate::checkpoint::sections::RawSection<'_>>, CheckpointError> {
        unreachable!("this fixture is never serialized")
    }
    fn content_eq(&self, other: &dyn crate::Extension) -> bool {
        other
            .downcast_ref::<Self>()
            .is_some_and(|other| self.text == other.text && self.accountable == other.accountable)
    }
    fn retag(
        &self,
        _: sc_core::id::DpRegionId,
        _: Option<sc_core::id::DpRegionId>,
    ) -> Option<Arc<dyn crate::Extension>> {
        None
    }
    fn dp_region_modules(&self, _: sc_core::id::DpRegionId) -> Vec<u32> {
        Vec::new()
    }
    fn dp_region_tag_end(&self) -> u32 {
        0
    }
    fn retained_is_immutable(&self) -> bool {
        true
    }
    fn account_retained(&self, a: &mut Accounting) -> Result<(), AccountingError> {
        if self.accountable {
            a.string(&self.text)
        } else {
            Err(AccountingError::UnavailableExtension(TEST_EXTENSION.name))
        }
    }
}

fn nested_group(db: &mut Db, size: usize) {
    use crate::libset::{LibSet, LoadedLib};
    let needs_library = db.current.design.libs.is_none();
    let mut txn = db.begin();
    if needs_library {
        let mut lib = crate::libset::testlib::tiny("lib", &["cell"], &[]);
        lib.masters[0].name.reserve(10_000);
        txn.set_libs(LibSet {
            corner: "tt".into(),
            libs: vec![LoadedLib {
                path: "lib".into(),
                digest: [0; 32],
                library: Arc::new(lib),
            }],
        })
        .unwrap();
    }
    txn.add_constraints(&"x".repeat(size), vec![]).unwrap();
    txn.set_extension(Arc::new(TestExtension {
        text: "e".repeat(size),
        accountable: true,
    }))
    .unwrap();
    let _ = txn.commit("nested");
}

fn assert_bound(db: &Db) {
    let cached = db.view_bound().unwrap();
    let actual = db.capture_view().retained_size(100_000).unwrap();
    assert!(cached.core >= actual.core, "{cached:?} < {actual:?}");
    assert!(cached.library >= actual.library, "{cached:?} < {actual:?}");
}

// A stale or missing history certificate must underestimate the restored large redo value.
#[test]
fn rejection_restores_nested_certificates_policy_and_redo() {
    for replacement in [false, true] {
        for reconfigure in [false, true] {
            let mut db = Db::new();
            db.configure_view_accounting(100_000);
            nested_group(&mut db, 10);
            nested_group(&mut db, 1_000);
            nested_group(&mut db, 100_000);
            db.undo().unwrap();
            let accepted = db.capture_view();
            let saved = db.history_state().groups.to_vec();
            let mut checkpoint = db.begin_command_checkpoint();
            nested_group(&mut db, 1);
            add_module(&mut db, &"rejected-name".repeat(1_000));
            if reconfigure {
                db.configure_view_accounting(1);
            }
            if replacement {
                db = Db::new();
            }
            checkpoint.restore(&mut db).unwrap();
            assert_eq!(db.nested.limit, Some(100_000));
            assert!(Arc::ptr_eq(
                &accepted.design.constraints,
                &db.current.design.constraints
            ));
            assert!(Arc::ptr_eq(
                accepted.design.libs.as_ref().unwrap(),
                db.current.design.libs.as_ref().unwrap()
            ));
            assert_groups(&db, &saved, 2);
            assert_bound(&db);
            db.redo().unwrap();
            assert_eq!(db.snapshot().design.constraints.files.len(), 3);
            assert_bound(&db);
            for _ in 0..3 {
                db.undo().unwrap();
                assert_bound(&db);
            }
            for _ in 0..3 {
                db.redo().unwrap();
                assert_bound(&db);
            }
        }
    }
}

// Refused extension accounting must survive recovery, rather than become zero bytes.
#[test]
fn rejection_keeps_unavailable_extension_accounting() {
    for replacement in [false, true] {
        let mut db = Db::new();
        db.configure_view_accounting(100_000);
        let mut txn = db.begin();
        txn.set_extension(Arc::new(TestExtension {
            text: "held".into(),
            accountable: false,
        }))
        .unwrap();
        let _ = txn.commit("unaccountable");
        let mut checkpoint = db.begin_command_checkpoint();
        let mut txn = db.begin();
        txn.remove_extension(&TEST_EXTENSION);
        let _ = txn.commit("remove");
        assert_bound(&db);
        if replacement {
            db = Db::new();
        }
        checkpoint.restore(&mut db).unwrap();
        let unavailable = Err(AccountingError::UnavailableExtension(TEST_EXTENSION.name));
        assert_eq!(db.view_bound(), unavailable);
        db.undo().unwrap();
        assert_bound(&db);
        db.redo().unwrap();
        assert_eq!(db.view_bound(), unavailable);
    }
}
