//! Resuming from a checkpoint behaves exactly like carrying on in the same session.

use std::path::Path;

use proptest::prelude::*;

use super::{CheckpointHash, read, write};
use crate::db::Db;
use crate::test_ops::{Op, arb_ops, run};

fn hash() -> CheckpointHash {
    CheckpointHash::root(b"resume")
}

struct Outcome {
    log: Vec<String>,
    bytes: Vec<u8>,
    db: Db,
}

fn checkpoint(db: &Db, path: &Path) -> Vec<u8> {
    write(db, hash(), "t", path).unwrap();
    std::fs::read(path).unwrap()
}

/// Runs `a`, starts a step, then runs `b` on the same `Db`.
fn continuous(dir: &Path, a: &[Op], b: &[Op]) -> Outcome {
    let mut db = Db::new();
    run(&mut db, a);
    db.start_step();
    checkpoint(&db, &dir.join("c1"));
    let log = run(&mut db, b);
    let bytes = checkpoint(&db, &dir.join("c2"));
    Outcome { log, bytes, db }
}

/// Runs `a`, writes a checkpoint, reads it back, then runs `b` on the loaded `Db`.
fn resumed(dir: &Path, a: &[Op], b: &[Op]) -> Outcome {
    let mut db = Db::new();
    run(&mut db, a);
    db.start_step();
    checkpoint(&db, &dir.join("r1"));
    let scratch = dir.join("scratch");
    std::fs::create_dir_all(&scratch).unwrap();
    let (mut db, _) = read(&dir.join("r1"), &scratch).unwrap();
    let log = run(&mut db, b);
    let bytes = checkpoint(&db, &dir.join("r2"));
    Outcome { log, bytes, db }
}

fn both(a: &[Op], b: &[Op]) -> (Outcome, Outcome) {
    let dir = tempfile::tempdir().unwrap();
    (continuous(dir.path(), a, b), resumed(dir.path(), a, b))
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(32))]

    #[test]
    fn resume_equals_continuous(a in arb_ops(40), b in arb_ops(40)) {
        let (c, r) = both(&a, &b);
        prop_assert_eq!(c.log, r.log);
        prop_assert_eq!(c.bytes, r.bytes);
    }
}

#[test]
fn resume_with_leading_undo() {
    let a = [Op::Module(0), Op::Inst(0), Op::Commit, Op::Undo];
    let b = [Op::Undo, Op::Redo, Op::Module(1), Op::Commit];
    let (c, r) = both(&a, &b);
    assert_eq!(c.log, r.log);
    assert!(c.log[0].contains("nothing to undo"), "{:?}", c.log);
    assert!(c.log[1].contains("nothing to redo"), "{:?}", c.log);
    assert_eq!(c.bytes, r.bytes);
}

#[test]
fn resume_after_dropped_txn_same_ids() {
    let a = [
        Op::Module(0),
        Op::Inst(0),
        Op::Commit,
        Op::Inst(1),
        Op::Inst(2),
        Op::Net(3),
        Op::Drop,
    ];
    let b = [Op::Inst(0), Op::Net(0), Op::Commit];
    let (mut c, mut r) = both(&a, &b);
    assert_eq!(c.log, r.log);
    assert_eq!(c.log[0], "inst#3", "{:?}", c.log);
    assert_eq!(c.log[1], "net#1", "{:?}", c.log);
    assert_eq!(c.bytes, r.bytes);
    for n in ["n1", "n2", "n3"] {
        assert_eq!(c.db.intern(n), r.db.intern(n));
    }
}

#[test]
fn resume_after_undo_same_ids() {
    let a = [
        Op::Module(0),
        Op::Commit,
        Op::Inst(0),
        Op::Inst(1),
        Op::Commit,
        Op::Undo,
    ];
    let b = [Op::Inst(0), Op::Commit];
    let (c, r) = both(&a, &b);
    assert_eq!(c.log, r.log);
    assert_eq!(c.log[0], "inst#2", "{:?}", c.log);
    assert_eq!(c.bytes, r.bytes);
}

#[test]
fn resume_after_compact() {
    let a = [
        Op::Module(0),
        Op::Inst(0),
        Op::Inst(1),
        Op::Commit,
        Op::Delete(0),
        Op::Commit,
        Op::Compact,
    ];
    let b = [Op::Inst(2), Op::Net(0), Op::Commit];
    let (c, r) = both(&a, &b);
    // The compaction ran: the continuous run bumped the generation, the resumed one
    // starts from a file that does not store it.
    assert_eq!(c.db.snapshot().design.generation, 1);
    assert_eq!(r.db.snapshot().design.generation, 0);
    assert_eq!(c.log, r.log);
    assert_eq!(c.bytes, r.bytes);
}
