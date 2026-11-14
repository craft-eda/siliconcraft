//! The record of the register correspondence (`seq_relations`): rows by name, appended per run,
//! kept by a checkpoint and refused by the loader when their shape is wrong; and the names of
//! the flat body that the check resolves the rows against.

#![allow(clippy::unwrap_used, reason = "tests")]

use std::sync::Arc;

use sc_api::fact::FactSet;
use sc_db::checkpoint::{CheckpointHash, read_owned, write};
use sc_db::{Db, SectionRegistry};
use sc_synth::inline::{build_flat, plan_flat};
use sc_synth::{RelationKind, RelationRow, SEQ_RELATIONS, SeqRelations};

use super::flat_sweep::{design, flat_top, names};

fn row(
    run: u32,
    flat: bool,
    module: &str,
    reg: &str,
    kind: RelationKind,
    rep: &str,
) -> RelationRow {
    RelationRow {
        run,
        flat,
        module: module.to_owned(),
        register: reg.to_owned(),
        kind,
        rep: rep.to_owned(),
    }
}

fn relations() -> SeqRelations {
    SeqRelations::default()
        .appended(&[
            row(0, false, "m", "q[1]", RelationKind::Complement, "q[0]"),
            row(0, false, "m", "q[0]", RelationKind::Zero, ""),
            row(0, false, "leaf", "c", RelationKind::Equal, "b"),
        ])
        .appended(&[row(1, true, "top", "u/x", RelationKind::One, "")])
}

fn load(r: SeqRelations, file: &str) -> Result<Db, String> {
    let mut db = Db::new();
    let mut txn = db.begin();
    txn.set_extension(Arc::new(r)).unwrap();
    let _ = txn.commit("relations");
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join(file);
    let w = write(&db, CheckpointHash::root(b"t"), "t", FactSet::new(), &path).unwrap();
    let mut reg = SectionRegistry::core();
    reg.register(&SEQ_RELATIONS).unwrap();
    read_owned(&w.file, &reg)
        .map(|(d, _)| d)
        .map_err(|e| format!("{e}"))
}

#[test]
fn the_rows_of_a_run_are_sorted_and_a_checkpoint_keeps_them() {
    let r = relations();
    let rows = r.rows();
    assert_eq!(
        rows.iter().map(|x| x.register.as_str()).collect::<Vec<_>>(),
        ["c", "q[0]", "q[1]", "u/x"]
    );
    assert_eq!(r.next_run(), 2);
    let back = load(r, "r.sckpt").unwrap();
    let snap = back.snapshot();
    let got = snap.design.ext::<SeqRelations>(&SEQ_RELATIONS).unwrap();
    assert_eq!(got.rows(), rows);
}

#[test]
fn a_damaged_record_is_refused_and_never_panics() {
    // Rows of one run that do not ascend (two appends under one run number).
    let unsorted = SeqRelations::default()
        .appended(&[row(0, false, "m", "b", RelationKind::Zero, "")])
        .appended(&[row(0, false, "m", "a", RelationKind::Zero, "")]);
    // A constant with a representative, and an equal row without one.
    let rep_on_const =
        SeqRelations::default().appended(&[row(0, false, "m", "a", RelationKind::Zero, "b")]);
    let no_rep =
        SeqRelations::default().appended(&[row(0, false, "m", "a", RelationKind::Equal, "")]);
    // Runs that decrease, and one run with two scopes.
    let runs_down = SeqRelations::default()
        .appended(&[row(1, false, "m", "a", RelationKind::Zero, "")])
        .appended(&[row(0, false, "m", "a", RelationKind::Zero, "")]);
    let two_scopes = SeqRelations::default()
        .appended(&[row(0, false, "m", "a", RelationKind::Zero, "")])
        .appended(&[row(0, true, "m", "b", RelationKind::Zero, "")]);
    for (what, r, want) in [
        ("unsorted", unsorted, "ascend"),
        ("rep on a constant", rep_on_const, "representative"),
        ("no rep", no_rep, "representative"),
        ("runs decrease", runs_down, "decrease"),
        ("two scopes", two_scopes, "two scopes"),
    ] {
        let e = load(r, "bad.sckpt")
            .err()
            .unwrap_or_else(|| panic!("{what}: loaded"));
        assert!(e.contains(want), "{what}: {e}");
    }
}

#[test]
fn the_names_of_the_flat_body_are_the_path_of_the_occurrence_and_the_name_in_its_module() {
    // The check expands a row of a module over the occurrences of the module with the paths of
    // the plan that built the flat body, so the names must be the ones the body has.
    let (ir, top) = design();
    let plan = plan_flat(&ir, top, &[]).unwrap();
    let flat = build_flat(&plan, None).unwrap();
    let flat_names = names(&flat, flat_top(&flat));
    let mut seen = 0;
    for o in 0..u32::try_from(plan.occurrences()).unwrap() {
        let module = plan.module(o);
        let path = plan.path(o);
        for n in names(&ir, module) {
            let want = if path.is_empty() {
                n.clone()
            } else {
                format!("{path}/{n}")
            };
            assert!(flat_names.contains(&want), "{want} not in {flat_names:?}");
            seen += 1;
        }
    }
    assert!(seen >= 4, "{seen}");
}
