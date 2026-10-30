//! Requested allocation cost of accepted-command owners, outside the view budget.
use sc_alloc_probe::{Counting, current_live_bytes, measure_peak};
use sc_db::Db;

#[global_allocator]
static ALLOC: Counting = Counting::new();

#[test]
fn measure_checkpoint_owned_cost() {
    println!(
        "COMMAND_CHECKPOINT inline_token_bytes={}",
        std::mem::size_of::<sc_db::CommandCheckpoint>()
    );
    for groups in [0, 1, 32] {
        let ((baseline, captured, released, capture_requested, restore_requested), measured) =
            measure_peak(|| {
                let mut db = Db::new();
                db.configure_view_accounting(100_000);
                for i in 0..groups {
                    let mut txn = db.begin();
                    txn.add_module(&format!("module-{i}"));
                    let _ = txn.commit("accepted-module");
                }
                let baseline = current_live_bytes().unwrap();
                ALLOC.reset();
                let checkpoint = db.begin_command_checkpoint();
                let capture_requested = ALLOC.total();
                let captured = current_live_bytes().unwrap();
                checkpoint.accept();
                let released = current_live_bytes().unwrap();
                let mut checkpoint = db.begin_command_checkpoint();
                db = Db::new();
                ALLOC.reset();
                checkpoint.restore(&mut db).unwrap();
                let restore_requested = ALLOC.total();
                drop(checkpoint);
                drop(db);
                (
                    baseline,
                    captured,
                    released,
                    capture_requested,
                    restore_requested,
                )
            });
        assert!(measured.valid, "{measured:?}");
        assert_eq!(measured.live_bytes, 0);
        assert_eq!(released, baseline, "accept must release all saved owners");
        assert!(captured >= baseline);
        if groups > 0 {
            assert!(captured > baseline);
        }
        println!(
            "COMMAND_CHECKPOINT groups={groups} ops={groups} names={groups} owned={} capture_requested={capture_requested} fresh_restore_requested={restore_requested} peak={}",
            captured - baseline,
            measured.peak_bytes
        );
    }
}
