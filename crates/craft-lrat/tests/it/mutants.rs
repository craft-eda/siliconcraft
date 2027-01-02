//! Each change of the checker in the list has to make the suite fail. A mutant is the source of
//! `src/proved.rs` with one piece of text replaced, built with the suite by `rustc`.

use crate::harness;

const SOURCE: &str = include_str!("../../src/proved.rs");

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

fn passes(name: &str, source: &str) -> bool {
    let error = include_str!("../../src/error.rs");
    let suite = include_str!("suite.rs");
    harness::passes(
        name,
        &[("error", error), ("proved", source), ("suite", suite)],
    )
}

#[test]
fn the_source_passes() {
    assert!(passes("source", SOURCE));
}
