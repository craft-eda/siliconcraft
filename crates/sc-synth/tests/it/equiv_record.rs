//! The record of register facts for sign-off (`equiv_record`): kept by a checkpoint and refused
//! by the loader when its shape is wrong.

#![allow(clippy::unwrap_used, reason = "tests")]

use std::sync::Arc;

use craft_api::fact::FactSet;
use craft_db::checkpoint::{CheckpointHash, read_owned, write};
use craft_db::{Db, SectionRegistry};
use sc_synth::{EQUIV_RECORD, EquivRecord, RecordKind, RecordRow};

fn row(kind: RecordKind, a: &str, b: &str) -> RecordRow {
    RecordRow {
        kind,
        a: a.to_owned(),
        b: b.to_owned(),
    }
}

fn load(r: EquivRecord) -> Result<Db, String> {
    let mut db = Db::new();
    let mut txn = db.begin();
    txn.set_extension(Arc::new(r)).unwrap();
    let _ = txn.commit("record");
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("r.sckpt");
    let w = write(&db, CheckpointHash::root(b"t"), "t", FactSet::new(), &path).unwrap();
    let mut reg = SectionRegistry::core();
    reg.register(&EQUIV_RECORD).unwrap();
    read_owned(&w.file, &reg)
        .map(|(d, _)| d)
        .map_err(|e| format!("{e}"))
}

#[test]
fn a_checkpoint_keeps_the_rows_of_every_append_in_order() {
    let rows = vec![
        row(RecordKind::Zero, "u/q[0]", ""),
        row(RecordKind::One, "q[3]", ""),
        row(RecordKind::Same, "a[0]", "b[0]"),
        row(RecordKind::Inverted, "a[1]", "b[1]"),
    ];
    let r = EquivRecord::default()
        .appended(&rows[..2])
        .appended(&rows[2..]);
    assert_eq!(r.len(), 4);
    assert_eq!(r.rows(), rows);
    let back = load(r).unwrap();
    let snap = back.snapshot();
    let got = snap.design.ext::<EquivRecord>(&EQUIV_RECORD).unwrap();
    assert_eq!(got.rows(), rows);
}

#[test]
fn a_damaged_record_is_refused_and_never_panics() {
    // A constant with a second register, and an equal or complement row without one.
    let b_on_const = EquivRecord::default().appended(&[row(RecordKind::Zero, "a", "b")]);
    let no_b_same = EquivRecord::default().appended(&[row(RecordKind::Same, "a", "")]);
    let no_b_inv = EquivRecord::default().appended(&[row(RecordKind::Inverted, "a", "")]);
    for (what, r) in [
        ("second register on a constant", b_on_const),
        ("no second register on an equal row", no_b_same),
        ("no second register on a complement row", no_b_inv),
    ] {
        let e = load(r).err().unwrap_or_else(|| panic!("{what}: loaded"));
        assert!(e.contains("second register"), "{what}: {e}");
    }
}
