//! Resuming from a checkpoint behaves exactly like carrying on in the same session.

use std::path::Path;

use proptest::prelude::*;

use craft_api::fact::FactSet;
use craft_core::geom::{Orient, Point};
use craft_core::id::{InstId, ModuleId, NetId, PinId};

use super::{CHUNK_ROWS, CheckpointHash, Reader, read, write};
use crate::db::Db;
use crate::ext::SectionRegistry;
use crate::tables::{MasterRef, PlaceStatus};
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
    write(db, hash(), "t", FactSet::new(), path).unwrap();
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
    let (mut db, _) = read(&dir.join("r1"), &scratch, &SectionRegistry::core()).unwrap();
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

/// More rows than one chunk in every table, so a chunk boundary bug in write or read
/// shows up.
const MANY: u32 = CHUNK_ROWS + 1_000;

fn build_many(db: &mut Db) {
    let mut txn = db.begin();
    let top = txn.add_module("top");
    let mut nets = Vec::new();
    for i in 0..MANY {
        nets.push(
            txn.add_net(crate::ROOT_SCOPE, &format!("net{i}"), top)
                .unwrap(),
        );
    }
    for i in 0..MANY {
        let inst = txn
            .add_inst(
                crate::ROOT_SCOPE,
                &format!("inst{i}"),
                top,
                MasterRef::Module(top),
            )
            .unwrap();
        let pin = txn.add_pin(inst, "a").unwrap();
        txn.connect(pin, Some(nets[(i as usize * 7) % nets.len()]))
            .unwrap();
        // Distinct positions, so a swapped or repeated chunk changes the bytes.
        let at = Point {
            x: i32::try_from(i).unwrap(),
            y: -i32::try_from(i % 977).unwrap(),
        };
        txn.place(inst, at, Orient::FN, PlaceStatus::Placed)
            .unwrap();
    }
    let _ = txn.commit("fill");
    // Rows deleted on both sides of the chunk boundary.
    let mut txn = db.begin();
    for i in [3, CHUNK_ROWS - 1, CHUNK_ROWS, CHUNK_ROWS + 1, MANY - 1] {
        txn.delete_inst(InstId::new(i)).unwrap();
    }
    let _ = txn.commit("delete");
}

/// Work that touches rows in the first and the last chunk.
fn continue_many(db: &mut Db) -> Vec<String> {
    let mut log = Vec::new();
    let mut txn = db.begin();
    let top = ModuleId::new(0);
    for i in [0, CHUNK_ROWS - 2, CHUNK_ROWS + 2, MANY - 2] {
        let at = Point {
            x: -1,
            y: i32::try_from(i).unwrap(),
        };
        txn.place(InstId::new(i), at, Orient::S, PlaceStatus::Fixed)
            .unwrap();
        txn.connect(PinId::new(i), Some(NetId::new(MANY - 1 - i)))
            .unwrap();
    }
    log.push(
        txn.add_net(crate::ROOT_SCOPE, "late", top)
            .unwrap()
            .to_string(),
    );
    log.push(
        txn.add_inst(crate::ROOT_SCOPE, "late", top, MasterRef::Module(top))
            .unwrap()
            .to_string(),
    );
    let change = txn.commit("late");
    log.push(format!("{:?}", db.step_epoch(change.epoch)));
    log
}

#[test]
fn resume_equals_continuous_across_chunks() {
    let dir = tempfile::tempdir().unwrap();
    let scratch = dir.path().join("scratch");
    std::fs::create_dir_all(&scratch).unwrap();

    let mut cont = Db::new();
    build_many(&mut cont);
    cont.start_step();
    let first = checkpoint(&cont, &dir.path().join("c1"));

    // The sections are longer than one chunk and end in a partial chunk.
    let path = dir.path().join("c1");
    let reader = Reader::open_copy(&path, &scratch).unwrap();
    let sections = &reader.manifest().sections;
    for name in ["insts.x", "nets.name", "pins.net", "names.offsets"] {
        let s = sections.iter().find(|s| s.name == name).unwrap();
        assert!(s.chunks.len() >= 2, "{name} has one chunk");
        assert_ne!(
            s.rows % u64::from(CHUNK_ROWS),
            0,
            "{name} ends on a boundary"
        );
    }
    drop(reader);

    let (mut res, _) = read(&path, &scratch, &SectionRegistry::core()).unwrap();
    // The loaded database equals the original and writes the same bytes.
    assert!(res.snapshot().design.content_eq(&cont.snapshot().design));
    assert_eq!(checkpoint(&res, &dir.path().join("r1")), first);

    let c_log = continue_many(&mut cont);
    let r_log = continue_many(&mut res);
    assert_eq!(c_log, r_log);
    assert!(res.snapshot().design.content_eq(&cont.snapshot().design));
    assert_eq!(
        checkpoint(&cont, &dir.path().join("c2")),
        checkpoint(&res, &dir.path().join("r2"))
    );
}

/// Two instances with pins added in separate commits, one deleted instance and a burned
/// pin ID, so dead pins exist on a live and on a deleted instance.
fn pin_db() -> Db {
    let mut db = Db::new();
    let mut t = db.begin();
    let top = t.add_module("top");
    let u0 = t
        .add_inst(crate::ROOT_SCOPE, "u0", top, MasterRef::Module(top))
        .unwrap();
    let u1 = t
        .add_inst(crate::ROOT_SCOPE, "u1", top, MasterRef::Module(top))
        .unwrap();
    t.add_pin(u0, "a").unwrap();
    t.add_pin(u1, "a").unwrap();
    let _ = t.commit("one");
    // A dropped transaction burns pin IDs, so live u0 has dead padding rows between its
    // live pins.
    let mut t = db.begin();
    t.add_pin(u0, "burned").unwrap();
    drop(t);
    let mut t = db.begin();
    t.add_pin(u0, "b").unwrap();
    t.add_pin(u1, "b").unwrap();
    t.delete_inst(u1).unwrap();
    let _ = t.commit("two");
    db
}

fn all_pins_of(d: &crate::design::Design) -> Vec<Vec<PinId>> {
    (0..d.insts.len())
        .map(|i| d.pins_of(InstId::new(i)))
        .collect()
}

#[test]
fn pin_links_survive_checkpoint() {
    let dir = tempfile::tempdir().unwrap();
    let db = pin_db();
    checkpoint(&db, &dir.path().join("c"));
    let scratch = dir.path().join("scratch");
    std::fs::create_dir_all(&scratch).unwrap();
    let (loaded, _) = read(&dir.path().join("c"), &scratch, &SectionRegistry::core()).unwrap();
    let (a, b) = (db.snapshot().design, loaded.snapshot().design);
    assert_eq!(all_pins_of(&a), all_pins_of(&b));
    assert_eq!(b.pins_of(InstId::new(0)).len(), 2);
}

#[test]
fn tombstone_pins_not_linked() {
    let dir = tempfile::tempdir().unwrap();
    let mut db = Db::new();
    let mut t = db.begin();
    let top = t.add_module("top");
    let u0 = t
        .add_inst(crate::ROOT_SCOPE, "u0", top, MasterRef::Module(top))
        .unwrap();
    let _ = t.commit("setup");
    // A dropped transaction burns pin ID 0, so the next pin is ID 1 and row 0 is a
    // padding tombstone that carries instance 0.
    let mut t = db.begin();
    t.add_pin(u0, "x").unwrap();
    drop(t);
    let mut t = db.begin();
    t.add_pin(u0, "b").unwrap();
    let _ = t.commit("two");
    checkpoint(&db, &dir.path().join("c"));
    let scratch = dir.path().join("scratch");
    std::fs::create_dir_all(&scratch).unwrap();
    let (loaded, _) = read(&dir.path().join("c"), &scratch, &SectionRegistry::core()).unwrap();
    let d = loaded.snapshot().design;
    assert!(!d.pins.is_alive(PinId::new(0)));
    assert_eq!(d.pins_of(u0), [PinId::new(1)]);
    assert_eq!(*d.pins.prev_in_inst.get(1), u32::MAX);
}
