//! The Lean theorems of the rewrite rules (`lean/`) are checked by the `lean` of the dev shell.
//!
//! The files are compiled in the order of their imports into a temporary folder, so the source
//! tree stays clean. The last one, `Table`, fails for a rule without a row, a row without a
//! theorem and a theorem that depends on an axiom other than `propext`, `Classical.choice` and
//! `Quot.sound`. One run takes about 50 s of Lean, so these tests are left out of the default
//! profile and run in the nightly one (`.config/nextest.toml`).

use std::path::Path;
use std::process::Command;

/// The files in the order of their imports.
const FILES: [&str; 12] = [
    "Ops", "Bits", "Arith", "Order", "Inverse", "Equal", "Ite", "Concat", "Poly", "Wide",
    "Formula", "Table",
];

fn source() -> std::path::PathBuf {
    let dir = std::env::var("CARGO_MANIFEST_DIR")
        .unwrap_or_else(|e| panic!("CARGO_MANIFEST_DIR is not set: {e}"));
    Path::new(&dir).join("lean")
}

/// Copies the files into a new folder, changing `Bits.lean` with `mutate`, and compiles them
/// with `lean -o`. The messages of the first file that fails.
fn check(mutate: impl Fn(&str) -> String) -> Result<(), String> {
    let dir = tempfile::tempdir().unwrap_or_else(|e| panic!("tempdir: {e}"));
    for f in FILES {
        let name = format!("{f}.lean");
        let text = std::fs::read_to_string(source().join(&name))
            .unwrap_or_else(|e| panic!("read {name}: {e}"));
        let text = if f == "Bits" { mutate(&text) } else { text };
        std::fs::write(dir.path().join(&name), text)
            .unwrap_or_else(|e| panic!("write {name}: {e}"));
    }
    for f in FILES {
        let out = Command::new("lean")
            .arg("-o")
            .arg(format!("{f}.olean"))
            .arg(format!("{f}.lean"))
            .env("LEAN_PATH", dir.path())
            .current_dir(dir.path())
            .output()
            .unwrap_or_else(|e| panic!("cannot run lean (use the dev shell): {e}"));
        if !out.status.success() {
            return Err(format!(
                "{f}.lean:\n{}{}",
                String::from_utf8_lossy(&out.stdout),
                String::from_utf8_lossy(&out.stderr)
            ));
        }
    }
    Ok(())
}

#[test]
fn the_theorems_of_the_rules_are_accepted() {
    if let Err(e) = check(str::to_owned) {
        panic!("{e}");
    }
}

/// One proof replaced by `sorry` is refused by the check of the axioms of `Table.lean`.
#[test]
fn a_proof_replaced_by_sorry_is_refused() {
    let proof =
        "theorem BV_SUB_ELIM (x y : BitVec w) : x - y = x + -y := BitVec.sub_eq_add_neg x y";
    let e = check(|text| {
        assert!(text.contains(proof), "the theorem moved: change this test");
        text.replace(proof, &proof.replace("BitVec.sub_eq_add_neg x y", "sorry"))
    })
    .expect_err("a proof with sorry is accepted");
    assert!(e.starts_with("Table.lean"), "{e}");
    assert!(e.contains("BV_SUB_ELIM") && e.contains("sorryAx"), "{e}");
}
