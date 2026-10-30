//! Faithfulness of the text form on the corpus of the frontend: the text of every golden and the
//! text written for every Word IR that the lowering makes of a recorded exchange reads back as
//! an IR with the same live structure (`sc_word::text::structurally_equal`) and prints back to
//! the same bytes.
//!
//! The tests of the reader itself (page examples, fuzz, generated IRs of every op kind) are in
//! `sc-word`; these tests cover the IRs that the frontend really produces, which have dead ops
//! and operands that are defined after their use.

#![allow(clippy::unwrap_used, reason = "a test panics on failure")]

use std::path::{Path, PathBuf};

use sc_api::diag::Severity;
use sc_db::Db;
use sc_frontend::exchange::read;
use sc_frontend::lower::{LowerOptions, lower};
use sc_word::text::structurally_equal;
use sc_word::{WordIr, parse, print};

fn dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests")
}

fn files(sub: &str, ext: &str) -> Vec<PathBuf> {
    let mut v: Vec<PathBuf> = std::fs::read_dir(dir().join(sub))
        .unwrap()
        .map(|e| e.unwrap().path())
        .filter(|p| p.extension().is_some_and(|e| e == ext))
        .collect();
    v.sort();
    v
}

/// Reads `text` into a fresh database.
fn read_text(text: &str, what: &str) -> (WordIr, Db) {
    let mut db = Db::new();
    let mut txn = db.begin();
    let (ir, _) = parse(text, what, &mut txn).unwrap_or_else(|d| panic!("{what}: {d:#?}"));
    let _ = txn.commit("parse");
    (ir, db)
}

/// The IR that the lowering makes of the exchange file `path`, or `None` when it does not
/// lower or its lowering has an error.
fn lowered(path: &Path) -> Option<WordIr> {
    let ex = read(&std::fs::read(path).unwrap()).ok()?;
    let l = lower(&ex, &LowerOptions::defaults(), None).ok()?;
    l.diags
        .iter()
        .all(|d| d.severity() != Severity::Error)
        .then_some(l.ir)
}

/// Prints `ir`, reads the text back and requires the same live structure and the same text.
fn check(ir: &WordIr, what: &str) {
    let first = print(ir, &Db::new().snapshot().design);
    let (again, db) = read_text(&first, what);
    assert!(
        structurally_equal(ir, &again),
        "{what}: the IR read from its text differs from the IR that was printed"
    );
    assert_eq!(
        print(&again, &db.snapshot().design),
        first,
        "{what}: the text does not print back to itself"
    );
}

#[test]
fn the_goldens_read_and_print_back_byte_identical() {
    let mut n = 0;
    for path in files("word", "word")
        .into_iter()
        .chain(files("word/built", "word"))
    {
        let what = path.display().to_string();
        let text = std::fs::read_to_string(&path).unwrap();
        let (ir, db) = read_text(&text, &what);
        assert_eq!(
            print(&ir, &db.snapshot().design),
            text,
            "{what}: not canonical"
        );
        // A golden has no dead rows and its ops are grouped by module, so copying only the
        // live rows changes nothing: the copy keeps every column.
        assert!(
            ir.content_eq(&ir.compacted().unwrap()),
            "{what}: the live copy differs from the IR"
        );
        n += 1;
    }
    assert!(n >= 90, "only {n} goldens");
}

#[test]
fn every_lowered_exchange_keeps_its_ir_through_the_text() {
    let mut count = 0;
    for path in files("exchange", "json") {
        let name = path.file_stem().unwrap().to_str().unwrap().to_owned();
        let has_golden = dir().join(format!("word/{name}.word")).exists();
        let ir = lowered(&path);
        // A case with a golden lowers. A case without one may still lower (its exchange holds
        // an error of the worker, which the commands refuse before lowering); its IR is
        // checked too.
        assert!(ir.is_some() || !has_golden, "{name} has a golden but no IR");
        if let Some(ir) = ir {
            check(&ir, &name);
            count += 1;
        }
    }
    assert!(count >= 90, "only {count} lowered exchanges");
}

/// The text of a lowering that has dead ops and registers that read their own output, edited
/// in one place, is a different IR to `structurally_equal`. Each edit is one mutation of the
/// comparison: an operand, a flag, a constant, a callee, a name, a width.
#[test]
fn one_change_in_a_lowered_ir_is_seen() {
    let ir = lowered(&dir().join("exchange/ff_reset_flow.json")).unwrap();
    // The lowering leaves dead ops behind, which the text drops: the IR is not row-equal to its
    // text, and the comparison has to look through them.
    let text = print(&ir, &Db::new().snapshot().design);
    let (again, _) = read_text(&text, "ff_reset_flow");
    assert!(!ir.content_eq(&again), "this case has no dead rows");
    assert!(structurally_equal(&ir, &again));
    assert!(
        text.lines().any(|l| {
            let Some((lhs, rest)) = l.trim().split_once(" = reg ") else {
                return false;
            };
            rest.contains(&format!(", {lhs} "))
        }),
        "this case has no register that reads its own output"
    );
    let edits: [(&str, &str, &str); 4] = [
        // The data operand of the register that reads its own output.
        (
            "%9 = reg \"t[3:0]\" %0, %9 ",
            "%9 = reg \"t[3:0]\" %0, %2 ",
            "forward operand",
        ),
        // The flags: asynchronous reset to synchronous.
        ("rst async %8, %3 : i4", "rst sync %8, %3 : i4", "flag"),
        // A constant.
        ("%6 = const 0x9 : i4", "%6 = const 0x8 : i4", "constant"),
        // A register name.
        ("reg \"q[3:0]\" %0, %2", "reg \"p[3:0]\" %0, %2", "name"),
    ];
    for (from, to, what) in edits {
        assert!(text.contains(from), "{what}: the text has no `{from}`");
        let edited = text.replacen(from, to, 1);
        let (other, _) = read_text(&edited, what);
        assert!(
            !structurally_equal(&ir, &other),
            "{what}: the change was not seen"
        );
    }
}

/// A callee: an instance that calls another module of the same text.
#[test]
fn a_changed_callee_is_seen() {
    let path = files("exchange", "json")
        .into_iter()
        .find(|p| {
            lowered(p).is_some_and(|ir| {
                let text = print(&ir, &Db::new().snapshot().design);
                text.matches("\nmodule ").count() >= 3 && text.contains(" = inst ")
            })
        })
        .expect("a lowered case with an instance of one of two other modules");
    let ir = lowered(&path).unwrap();
    let text = print(&ir, &Db::new().snapshot().design);
    let modules: Vec<&str> = text
        .lines()
        .filter_map(|l| l.strip_prefix("module \""))
        .filter_map(|l| l.split('"').next())
        .collect();
    let line = text.lines().find(|l| l.contains(" = inst ")).unwrap();
    let callee = line.split('"').nth(1).unwrap();
    let other = modules.iter().find(|m| **m != callee).unwrap();
    // A callee with other ports is refused by the verifier, which is a difference too.
    let edited = text.replacen(
        &format!("inst \"{callee}\""),
        &format!("inst \"{other}\""),
        1,
    );
    let mut db = Db::new();
    let mut txn = db.begin();
    if let Ok((changed, _)) = parse(&edited, "callee", &mut txn) {
        assert!(!structurally_equal(&ir, &changed));
    }
}
