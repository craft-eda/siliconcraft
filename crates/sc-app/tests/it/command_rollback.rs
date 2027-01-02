//! Database prerequisite through the existing kernel guard. Session dispatch owns policy/save.
#![allow(clippy::unwrap_used, clippy::expect_used, reason = "test code")]

use craft_api::diag::{Code, Diagnostic};
use craft_db::{Db, RollbackIdentity};

fn commit(db: &mut Db, name: &str) {
    let mut txn = db.begin();
    txn.add_module(name);
    let _ = txn.commit(name);
}

#[test]
fn panic_policy_and_save_rejections_restore_the_same_accepted_state() {
    const POLICY: Code = Code::error("TST9001");
    const SAVE: Code = Code::error("TST9002");
    for cause in ["panic", "policy", "save"] {
        let mut db = Db::new();
        commit(&mut db, "accepted");
        commit(&mut db, "prior-redo");
        db.undo().unwrap();
        let accepted = db.capture_view();
        let source = db.source_identity();
        let mut checkpoint = db.begin_command_checkpoint();
        let result: Result<(), Diagnostic> = craft_kernel::guard(|| {
            commit(&mut db, "pre-hook");
            commit(&mut db, "command");
            commit(&mut db, "post-hook");
            match cause {
                "panic" => panic!("rollback fixture panic"),
                "policy" => Err(Diagnostic::new(
                    POLICY,
                    "warning promoted by fixture policy",
                )),
                "save" => Err(Diagnostic::new(SAVE, "fixture save failed")),
                _ => unreachable!(),
            }
        });
        let error = result.unwrap_err();
        let (code, text) = match cause {
            "panic" => ("KRN0004", "command panicked: rollback fixture panic"),
            "policy" => ("TST9001", "warning promoted by fixture policy"),
            "save" => ("TST9002", "fixture save failed"),
            _ => unreachable!(),
        };
        assert_eq!(error.code().as_str(), code);
        assert_eq!(error.message, text);
        assert_eq!(db.step_epoch(db.snapshot().epoch), Some(craft_db::Epoch(3)));
        assert_eq!(
            checkpoint.restore(&mut db).unwrap(),
            RollbackIdentity::SameSource
        );
        assert!(source.same_db(&db.source_identity()));
        assert_eq!(db.snapshot().design.modules.len(), 1);
        assert_eq!(accepted.design.modules.len(), 1);
        assert_eq!(db.history_state().applied, 1);
        assert_eq!(db.history_state().groups.len(), 2);
        assert_eq!(db.history_state().groups[0].label, "accepted");
        assert_eq!(db.history_state().groups[1].label, "prior-redo");
        db.redo().unwrap();
        assert_eq!(db.snapshot().design.modules.len(), 2);
        db.undo().unwrap();
        db.undo().unwrap();
        assert_eq!(db.snapshot().design.modules.len(), 0);
    }
}
