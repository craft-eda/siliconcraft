//! `io.write_word` and `io.write_lean`, through the registry: the error paths and the file that
//! is written.
#![allow(clippy::unwrap_used, reason = "test code")]

use craft_api::diag::Diagnostic;
use craft_cmd_base::BuildId;
use craft_db::Db;
use craft_kernel::Ctx;
use sc_app::Registry;
use serde_json::json;

fn standard() -> Registry {
    Registry::standard(&BuildId::from_parts("0.0.0", None, false)).unwrap()
}

fn run(reg: &Registry, name: &str, p: serde_json::Value) -> Result<serde_json::Value, Diagnostic> {
    let mut ctx = Ctx::new(Db::new());
    reg.command(name).unwrap().run_json(&mut ctx, p)
}

const TWO_LATCHES: &str = "sc.word 1\nmodule \"lt\" {\n  %0 = input \"en\" : i1\n  %1 = input \"d\" : i8\n  \
    %2 = latch \"a[7:0]\" %0, %1 : i8\n  %3 = latch \"b[7:0]\" %0, %2 : i8\n  output \"y\" %3\n}\n";

const ADDER: &str = "sc.word 1\nmodule \"ad\" {\n  %0 = input \"a\" : i8\n  %1 = input \"b\" : i8\n  \
    %2 = add %0, %1 : i8\n  output \"y\" %2\n}\n";

#[test]
fn without_a_frozen_word_ir_both_commands_say_so_and_write_nothing() {
    let reg = standard();
    let dir = tempfile::tempdir().unwrap();
    let out = dir.path().join("x.sw").display().to_string();
    let e = run(&reg, "io.write_word", json!({ "out": out })).unwrap_err();
    assert_eq!(e.code().as_str(), "APP1470", "{e:?}");
    assert!(
        e.message.contains("frozen Word IR") && e.message.contains("elaborate"),
        "{}",
        e.message
    );
    let out = dir.path().join("x.lean").display().to_string();
    let e = run(&reg, "io.write_lean", json!({ "top": "t", "out": out })).unwrap_err();
    assert_eq!(e.code().as_str(), "APP1470", "{e:?}");
    assert!(
        e.message.contains("elaborate") && e.message.contains("`word`"),
        "{}",
        e.message
    );
    assert_eq!(
        std::fs::read_dir(dir.path()).unwrap().count(),
        0,
        "no file, no .partial"
    );
}

#[test]
fn a_word_file_is_exported_and_no_partial_file_stays() {
    let reg = standard();
    let dir = tempfile::tempdir().unwrap();
    let word = dir.path().join("ad.sw");
    std::fs::write(&word, ADDER).unwrap();
    let out = dir.path().join("ad.lean");
    let r = run(
        &reg,
        "io.write_lean",
        json!({ "top": "ad", "out": out.display().to_string(), "word": word.display().to_string() }),
    )
    .unwrap();
    let text = std::fs::read_to_string(&out).unwrap();
    assert_eq!(r["bytes"].as_u64().unwrap(), text.len() as u64);
    assert!(text.contains("namespace «ad»"), "{text}");
    assert!(!dir.path().join("ad.lean.partial").exists());
}

#[test]
fn the_errors_of_the_export_come_back_as_one_diagnostic_with_the_others_related() {
    let reg = standard();
    let dir = tempfile::tempdir().unwrap();
    let word = dir.path().join("lt.sw");
    std::fs::write(&word, TWO_LATCHES).unwrap();
    let out = dir.path().join("lt.lean");
    let mut e = run(
        &reg,
        "io.write_lean",
        json!({ "top": "lt", "out": out.display().to_string(), "word": word.display().to_string() }),
    )
    .unwrap_err();
    assert_eq!(e.code().as_str(), "WLN0007", "{e:?}");
    assert!(e.message.contains("latch \"a[7:0]\""), "{}", e.message);
    let related = e.take_related();
    assert_eq!(related.len(), 1, "{related:?}");
    assert_eq!(related[0].code().as_str(), "WLN0007");
    assert!(
        related[0].message.contains("latch \"b[7:0]\""),
        "{}",
        related[0].message
    );
    assert!(!out.exists() && !dir.path().join("lt.lean.partial").exists());
    // An unknown top and a file that is not there.
    let e = run(
        &reg,
        "io.write_lean",
        json!({ "top": "nope", "out": out.display().to_string(), "word": word.display().to_string() }),
    )
    .unwrap_err();
    assert_eq!(e.code().as_str(), "WLN0001", "{e:?}");
    assert!(e.message.contains("\"nope\""), "{}", e.message);
    let missing = dir.path().join("none.sw").display().to_string();
    let e = run(
        &reg,
        "io.write_lean",
        json!({ "top": "ad", "out": out.display().to_string(), "word": missing }),
    )
    .unwrap_err();
    assert_eq!(e.code().as_str(), "IO0002", "{e:?}");
    assert!(
        e.message.contains("cannot read") && e.message.contains("none.sw"),
        "{}",
        e.message
    );
}

#[test]
fn a_file_that_cannot_be_written_is_io0002_and_leaves_no_partial_file() {
    let reg = standard();
    let dir = tempfile::tempdir().unwrap();
    let word = dir.path().join("ad.sw");
    std::fs::write(&word, ADDER).unwrap();
    let out = dir.path().join("no_such_folder").join("ad.lean");
    let e = run(
        &reg,
        "io.write_lean",
        json!({ "top": "ad", "out": out.display().to_string(), "word": word.display().to_string() }),
    )
    .unwrap_err();
    assert_eq!(e.code().as_str(), "IO0002", "{e:?}");
    assert!(
        e.message.contains("cannot write") && e.message.contains("ad.lean"),
        "{}",
        e.message
    );
    assert!(!dir.path().join("no_such_folder").exists());
}
