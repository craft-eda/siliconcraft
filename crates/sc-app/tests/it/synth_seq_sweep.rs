//! `synth.scorr` at its default (on): the flow the stage `lower`, the stage `dce`,
//! The stage `logic_opt`, the stage `map` and `synth.check` on recorded RTL cases (fake slang, fake `abc`),
//! with the knob left at its default. Each case asserts that the step ran (counts of the step
//! output) and that `synth.check` proves the record.
#![allow(clippy::unwrap_used, reason = "test code")]

use craft_api::diag::Diagnostic;
use craft_api::knob::KnobValue;
use serde_json::{Value, json};

use crate::synth_check::{call, emitted, flow_with, registry, rig};

/// What the flow gave: the output of the stage `dce` and the result of `synth.check`.
struct Run {
    sweep: Value,
    /// The diagnostics of the stage `dce`.
    sweep_diags: Vec<Diagnostic>,
    check: Result<Value, Diagnostic>,
}

fn reset(name: &str, level: &str) -> (&'static str, KnobValue) {
    (
        "equiv.resets",
        KnobValue::Map([(name.to_owned(), level.to_owned())].into()),
    )
}

fn clock() -> (&'static str, KnobValue) {
    (
        "equiv.clock",
        KnobValue::List(vec!["clk".to_owned(), "posedge".to_owned()]),
    )
}

fn run(top: &str, set: &[(&str, KnobValue)]) -> Run {
    run_blocks(top, &[], set)
}

/// `run` with the modules `blocks` marked by `design.block`: each stays a module of its own.
fn run_blocks(top: &str, blocks: &[&str], set: &[(&str, KnobValue)]) -> Run {
    let reg = registry();
    let rig = rig();
    let mut c = flow_with(&reg, &rig, top, &[], set, None);
    for b in blocks {
        crate::synth_check::call(&reg, &mut c, "design.block", json!({"module": b})).unwrap();
    }
    crate::synth_check::stage(&reg, &mut c, "lower", json!({})).unwrap();
    let _ = emitted(&mut c);
    let sweep = crate::synth_check::stage(&reg, &mut c, "dce", json!({})).unwrap();
    let sweep_diags = emitted(&mut c);
    crate::synth_check::stage(&reg, &mut c, "logic_opt", json!({})).unwrap();
    crate::synth_check::stage(&reg, &mut c, "map", json!({})).unwrap();
    let check = crate::synth_check::proved_result(call(&reg, &mut c, "synth.check", json!({})));
    Run {
        sweep,
        sweep_diags,
        check,
    }
}

fn count(v: &Value, key: &str) -> u64 {
    v["seq"][key].as_u64().unwrap_or_else(|| panic!("{v}"))
}

/// The messages of the `SYN0608` notes of the first sweep.
fn unrecorded(r: &Run) -> Vec<String> {
    r.sweep_diags
        .iter()
        .filter(|d| d.code().as_str() == "SYN0608")
        .map(|d| d.message.clone())
        .collect()
}

fn proved(r: &Run) -> Value {
    r.check
        .as_ref()
        .unwrap_or_else(|e| panic!("{}: {}", e.code().as_str(), e.message))
        .clone()
}

#[test]
fn the_default_flow_runs_the_step_and_the_check_proves_it() {
    // No `synth.scorr` is set: the default is on.
    let set = [reset("rst", "high"), clock()];
    let on = run("seq_sweep_sync", &set);
    assert_eq!(count(&on.sweep, "merged"), 4, "{}", on.sweep);
    assert_eq!(count(&on.sweep, "no_async"), 4);
    // Every merge is recorded: the golden side names its registers.
    assert!(unrecorded(&on).is_empty(), "{:?}", unrecorded(&on));
    // The flop carries no synchronous control here (the library has no such flop, so the reset
    // is in the data), and a flop with no asynchronous reset is unpaired in the sign-off either way.
    assert_eq!(count(&on.sweep, "no_reset"), 4, "{}", on.sweep);
    let on_check = proved(&on);
    // The same flow with the knob off keeps the four registers: the step is what removes them.
    let mut off_set = set.to_vec();
    off_set.push(("synth.scorr", KnobValue::Bool(false)));
    let off = run("seq_sweep_sync", &off_set);
    assert_eq!(count(&off.sweep, "merged"), 0);
    // No fact is proved with the step off and no hold constant, so there is nothing to note.
    assert!(unrecorded(&off).is_empty(), "{:?}", unrecorded(&off));
    let off_check = proved(&off);
    assert_eq!(
        off_check["registers"].as_u64().unwrap() - on_check["registers"].as_u64().unwrap(),
        4,
        "{off_check} {on_check}"
    );
}

#[test]
fn an_empty_reset_list_still_runs_the_step_and_the_check_proves_it() {
    // `equiv.resets` has its default (empty): nothing is a reset, the base starts from free
    // inputs, and the two registers are still equal in every step from step 1.
    let on = run("seq_sweep_sync", &[clock()]);
    assert_eq!(count(&on.sweep, "merged"), 4, "{}", on.sweep);
    proved(&on);
}

#[test]
fn a_reset_port_that_is_also_data_gives_no_constant() {
    let set = [reset("rst_n", "low"), clock()];
    let on = run("seq_sweep_reset_data", &set);
    // `p1` and `p2` load the reset port itself: equal, and not constant after the reset phase.
    assert_eq!(count(&on.sweep, "merged"), 1, "{}", on.sweep);
    assert_eq!(count(&on.sweep, "proved_const"), 0, "{}", on.sweep);
    proved(&on);
}

#[test]
fn a_leaf_with_two_different_reset_wirings_is_swept_flat_and_as_a_block() {
    let set = [reset("rst_n", "low"), clock()];
    // Flat: the hold step takes the `h` of the first instance.
    let flat = run("seq_sweep_two_resets", &set);
    let check = proved(&flat);
    assert_eq!(
        check["registers"].as_u64().unwrap(),
        12,
        "{check} {}",
        flat.sweep
    );
    // As a block: the reset is no fact of the leaf, so no `h` is a constant by the reset and all 8
    // stay (the `h` of the instance whose reset is data is a free start).
    let block = run_blocks("seq_sweep_two_resets", &["seq_sweep_leaf"], &set);
    let check = proved(&block);
    assert_eq!(
        check["registers"].as_u64().unwrap(),
        8,
        "{check} {}",
        block.sweep
    );
    assert_eq!(count(&block.sweep, "proved_const"), 0, "{}", block.sweep);
}

/// The messages of the notes `code` of the first sweep.
fn notes<'a>(r: &'a Run, code: &str) -> Vec<&'a str> {
    r.sweep_diags
        .iter()
        .filter(|d| d.code().as_str() == code)
        .map(|d| d.message.as_str())
        .collect()
}

#[test]
fn without_a_reset_phase_no_register_is_replaced_by_its_reset_value() {
    let set = [reset("rst_n", "low"), clock()];
    let phase = run("seq_sweep_two_resets", &set);
    assert!(
        !notes(&phase, "SYN0901").is_empty(),
        "{:?}",
        phase.sweep_diags
    );
    assert!(
        notes(&phase, "SYN0948").is_empty(),
        "{:?}",
        phase.sweep_diags
    );
    proved(&phase);
    let mut set = set.to_vec();
    set.push(("equiv.reset_steps", KnobValue::Int(0)));
    let free = run("seq_sweep_two_resets", &set);
    assert!(notes(&free, "SYN0901").is_empty(), "{:?}", free.sweep_diags);
    let [message] = notes(&free, "SYN0948")[..] else {
        panic!("{:?}", free.sweep_diags);
    };
    assert!(message.contains("`equiv.reset_steps` is 0"), "{message}");
    // `synth.check` leaves the hold step out too: every register it compares is still there.
    let (kept_less, kept_all) = (proved(&phase), proved(&free));
    assert!(
        kept_all["registers"].as_u64() > kept_less["registers"].as_u64(),
        "{kept_all} {kept_less}"
    );
}

#[test]
fn a_two_state_register_without_a_reset_is_a_constant_only_after_the_reset_phase() {
    let on = run("seq_sweep_two_state", &[clock()]);
    assert_eq!(count(&on.sweep, "proved_const"), 1, "{}", on.sweep);
    assert_eq!(count(&on.sweep, "no_reset"), 1);
    proved(&on);
    // With no reset phase nothing is kept: the base case has no step to start from.
    let none = run(
        "seq_sweep_two_state",
        &[clock(), ("equiv.reset_steps", KnobValue::Int(0))],
    );
    assert_eq!(count(&none.sweep, "proved_const"), 0, "{}", none.sweep);
    assert_eq!(count(&none.sweep, "merged"), 0);
    proved(&none);
}

#[test]
fn the_record_file_names_the_merged_registers_as_the_golden_registers_and_the_reader_pairs_them() {
    let reg = registry();
    let rig = rig();
    let knobs = vec![reset("rst", "high"), clock()];
    let mut c = flow_with(&reg, &rig, "seq_sweep_sync", &["lower"], &knobs, None);
    crate::synth_check::stage(&reg, &mut c, "dce", json!({})).unwrap();
    let dir = tempfile::tempdir().unwrap();
    let out = dir.path().join("equiv-record");
    let w = call(
        &reg,
        &mut c,
        "io.write_equiv_record",
        json!({"out": out.to_string_lossy()}),
    )
    .unwrap();
    let text = std::fs::read_to_string(&out).unwrap();
    let mut lines = text.lines();
    assert_eq!(lines.next(), Some("equiv-record 1"));
    let merges: Vec<&str> = lines.filter(|l| l.starts_with("merge ")).collect();
    assert_eq!(merges.len(), 4, "{text}");
    for l in &merges {
        let w: Vec<&str> = l.split(' ').collect();
        // The golden register bits of the source (`a[3:0]`, `b[3:0]`), not flop names.
        assert!(
            w[1].starts_with("a[") && w[2].starts_with("b[")
                || w[1].starts_with("b[") && w[2].starts_with("a["),
            "{l}"
        );
        assert!(w[3] == "same" || w[3] == "inverted", "{l}");
    }
    assert_eq!(w["entries"].as_u64(), Some(merges.len() as u64), "{w}");
    assert_eq!(w["unnamed"].as_u64(), Some(0));
    // The reader of sign-off pairs every entry with the gold register bits of the source, which
    // the equivalence model names `a[0]` .. `b[3]`: a change of the separator or of the naming
    // on either side leaves entries unpaired.
    let rec = fc_equiv::search::record::parse(text.as_bytes());
    assert_eq!(rec.notes.entries, merges.len(), "{text}");
    let mut b = fc_equiv::aig::Aig::builder();
    let mut names = fc_equiv::aig::NameTable::new();
    for reg in ["a", "b"] {
        for bit in 0..4 {
            let id = b.latch(format!("{reg}{bit}"), fc_equiv::aig::Init::Zero);
            let l = b.latch_lit(id);
            b.set_next(id, l);
            names.insert(id, fc_equiv::aig::Side::Gold, format!("{reg}[{bit}]"));
        }
    }
    b.bad("never", fc_equiv::aig::Lit::FALSE);
    let aig = b.finish().unwrap();
    let seeds = fc_equiv::search::record::seeds_of(&rec, &aig, &names);
    assert_eq!(seeds.unpaired, 0, "{text}");
    assert_eq!(seeds.merges.len(), merges.len(), "{text}");
}
