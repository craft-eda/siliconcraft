//! Each change of the checker in the list has to make the suite fail. A mutant is the source of
//! `src/proved.rs` with one piece of text replaced, built with the suite by `rustc`.

use std::process::{self, Command};
use std::{env, fs};

const SOURCE: &str = include_str!("../../src/proved.rs");

/// One test for each mutant: its name, the piece of text, which occurs once in the source, and what
/// stands in its place.
macro_rules! mutants {
    ($($name:ident: $from:literal => $to:literal;)*) => {
        $(
            #[test]
            fn $name() {
                assert_eq!(SOURCE.matches($from).count(), 1);
                assert!(!passes(stringify!($name), &SOURCE.replace($from, $to)));
            }
        )*
    };
}

mutants! {
    variable_bound: "if v <= vars { 2 * v } else" => "if v <= vars + 1 { 2 * v } else";
    sign: "{ 2 * v + 1 } else" => "{ 2 * v } else";
    negation: "code ^ 1" => "code";
    open_hint: "return Scan::Open;" => "return Scan::Unit(unit);";
    open_hint_taken: "return Err(Error::NotUnit)" => "{}";
    repeated_literal: " && code != unit {" => " {";
    marks_stay: "self.step += 1;" => "";
    first_literal_skipped: "&self.arena[at + 1..end]" => "&self.arena[at + 2..end]";
    no_conflict: "Err(Error::NotImplied)" => "Ok(())";
    no_hints_needed: "self.propagate(hints)?;" => "let _ = self.propagate(hints);";
    any_clause_follows: "self.propagate(hints)\n    }" => "Ok(())\n    }";
    any_identifier: "if id != self.next_id() {" => "if false {";
    deleted_used: "if at == 0 {" => "if false {";
    not_deleted: "self.start[ids[i] as usize] = 0;" => "";
    always_refuted: "if len == 0 {" => "if len <= 1 {";
    never_refuted: "self.refuted = true;" => "";
    compact_short: "at + 1 + self.arena[at] as usize;\n                self" => "at + self.arena[at] as usize;\n                self";
    compact_late: "self.start[id] = arena.len() as u32;" => "self.start[id] = arena.len() as u32 + 1;";
    compact_forgets: "self.start[id] = arena.len() as u32;" => "self.start[id] = 0;";
}

/// Builds the suite around `source` and runs it: whether every test passes.
fn passes(name: &str, source: &str) -> bool {
    let dir = env::temp_dir().join(format!("sc-lrat-{}-{name}", process::id()));
    fs::create_dir_all(&dir).unwrap();
    for (file, text) in [
        ("main.rs", MAIN),
        ("proved.rs", source),
        ("error.rs", include_str!("../../src/error.rs")),
        ("suite.rs", include_str!("suite.rs")),
    ] {
        fs::write(dir.join(file), text).unwrap();
    }
    let out = dir.join("mutant");
    let built = Command::new(env::var_os("RUSTC").unwrap_or_else(|| "rustc".into()))
        .args(["--edition", "2024", "-Copt-level=1"])
        .args(["-Cdebug-assertions=on", "-o"])
        .arg(&out)
        .arg(dir.join("main.rs"))
        .output()
        .unwrap();
    let text = String::from_utf8_lossy(&built.stderr);
    assert!(built.status.success(), "{name}: {text}");
    let code = Command::new(out).status().unwrap().code();
    fs::remove_dir_all(dir).unwrap();
    match code {
        Some(0) => true,
        Some(7) => false,
        other => panic!("{name}: exit {other:?}"),
    }
}

/// A test that fails or panics gives the exit code 7.
const MAIN: &str = "#![allow(warnings)]
mod error;
mod proved;
mod suite;
fn main() {
    std::panic::set_hook(Box::new(|_| {}));
    for (_, test) in suite::ALL {
        if !matches!(std::panic::catch_unwind(test), Ok(Ok(()))) {
            std::process::exit(7);
        }
    }
}
";

#[test]
fn the_source_passes() {
    assert!(passes("source", SOURCE));
}
