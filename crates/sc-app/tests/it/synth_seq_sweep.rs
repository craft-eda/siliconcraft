//! `synth.seq_sweep` at its default (on): the flow `synth.lower`, `synth.remove_unread`,
//! `synth.logic_opt`, `synth.map` and `synth.check` on recorded RTL cases (fake slang, fake `abc`),
//! with the knob left at its default. Each case asserts that the step ran (counts of the step
//! output) and that `synth.check` proves the record.
#![allow(clippy::unwrap_used, reason = "test code")]

use sc_api::diag::Diagnostic;
use sc_api::knob::KnobValue;
use serde_json::{Value, json};

use crate::synth_check::{call, emitted, flow_with, registry, rig};

/// What the flow gave: the output of `synth.remove_unread` (and of `sweep_flat` when flat), and
/// the result of `synth.check`.
struct Run {
    sweep: Value,
    sweep_flat: Option<Value>,
    /// The diagnostics of the first `synth.remove_unread`.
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

fn flat() -> [(&'static str, KnobValue); 2] {
    [
        ("hier.mode", KnobValue::Str("flat".into())),
        ("logic_opt.windows", KnobValue::Bool(true)),
    ]
}

fn run(top: &str, is_flat: bool, set: &[(&str, KnobValue)]) -> Run {
    let reg = registry();
    let rig = rig();
    let mut knobs = set.to_vec();
    if is_flat {
        knobs.extend(flat());
    } else {
        knobs.push(("hier.mode", KnobValue::Str("shared".into())));
    }
    let mut c = flow_with(&reg, &rig, top, &["synth.lower"], &knobs, None);
    let _ = emitted(&mut c);
    let sweep = call(&reg, &mut c, "synth.remove_unread", json!({})).unwrap();
    let sweep_diags = emitted(&mut c);
    let mut sweep_flat = None;
    if is_flat {
        call(&reg, &mut c, "synth.inline", json!({})).unwrap();
        sweep_flat = Some(
            call(
                &reg,
                &mut c,
                "synth.remove_unread",
                json!({"flat_only": true}),
            )
            .unwrap(),
        );
    }
    call(&reg, &mut c, "synth.logic_opt", json!({})).unwrap();
    call(&reg, &mut c, "synth.map", json!({})).unwrap();
    let check = crate::synth_check::proved_result(call(&reg, &mut c, "synth.check", json!({})));
    Run {
        sweep,
        sweep_flat,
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
    // No `synth.seq_sweep` is set: the default is on.
    let set = [reset("rst", "high"), clock()];
    let on = run("seq_sweep_sync", false, &set);
    assert_eq!(count(&on.sweep, "merged"), 4, "{}", on.sweep);
    assert_eq!(count(&on.sweep, "no_async"), 4);
    // Outside `hier.mode = flat` the four merges are not recorded for sign-off, and a note says so.
    assert_eq!(
        unrecorded(&on),
        ["4 register facts are not recorded for sign-off: `hier.mode` is not `flat`"]
    );
    // The flop carries no synchronous control here (the library has no such flop, so the reset
    // is in the data), and a flop with no asynchronous reset is unpaired in the sign-off either way.
    assert_eq!(count(&on.sweep, "no_reset"), 4, "{}", on.sweep);
    let on_check = proved(&on);
    // The same flow with the knob off keeps the four registers: the step is what removes them.
    let mut off_set = set.to_vec();
    off_set.push(("synth.seq_sweep", KnobValue::Bool(false)));
    let off = run("seq_sweep_sync", false, &off_set);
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
fn the_default_flat_flow_runs_the_step_and_the_check_proves_it() {
    let set = [reset("rst", "high"), clock()];
    let on = run("seq_sweep_sync", true, &set);
    let merged = count(&on.sweep, "merged") + count(on.sweep_flat.as_ref().unwrap(), "merged");
    assert_eq!(merged, 4, "{} {:?}", on.sweep, on.sweep_flat);
    // Under `hier.mode = flat` the golden side is flat, so every fact is recorded.
    assert!(unrecorded(&on).is_empty(), "{:?}", unrecorded(&on));
    proved(&on);
}

#[test]
fn an_empty_reset_list_still_runs_the_step_and_the_check_proves_it() {
    // `equiv.resets` has its default (empty): nothing is a reset, the base starts from free
    // inputs, and the two registers are still equal in every step from step 1.
    let on = run("seq_sweep_sync", false, &[clock()]);
    assert_eq!(count(&on.sweep, "merged"), 4, "{}", on.sweep);
    proved(&on);
}

#[test]
fn a_reset_port_that_is_also_data_gives_no_constant() {
    let set = [reset("rst_n", "low"), clock()];
    let on = run("seq_sweep_reset_data", false, &set);
    // `p1` and `p2` load the reset port itself: equal, and not constant after the reset phase.
    assert_eq!(count(&on.sweep, "merged"), 1, "{}", on.sweep);
    assert_eq!(count(&on.sweep, "proved_const"), 0, "{}", on.sweep);
    proved(&on);
}

#[test]
fn a_leaf_with_two_different_reset_wirings_is_swept_per_instance() {
    let set = [reset("rst_n", "low"), clock()];
    for is_flat in [false, true] {
        let on = run("seq_sweep_two_resets", is_flat, &set);
        let check = proved(&on);
        // The `h` of the instance whose reset is data stays (a free start); per module the reset is no
        // fact of the leaf and all 8 stay, flat the hold step takes the `h` of the first instance.
        assert_eq!(
            check["registers"].as_u64().unwrap(),
            if is_flat { 12 } else { 8 },
            "{is_flat} {check} {} {:?}",
            on.sweep,
            on.sweep_flat
        );
        let consts = count(&on.sweep, "proved_const")
            + on.sweep_flat
                .as_ref()
                .map_or(0, |s| count(s, "proved_const"));
        // Per module the reset is no fact of the leaf, so no `h` is a constant by the reset.
        if !is_flat {
            assert_eq!(consts, 0, "{}", on.sweep);
        }
    }
}

#[test]
fn a_two_state_register_without_a_reset_is_a_constant_only_after_the_reset_phase() {
    let on = run("seq_sweep_two_state", false, &[clock()]);
    assert_eq!(count(&on.sweep, "proved_const"), 1, "{}", on.sweep);
    assert_eq!(count(&on.sweep, "no_reset"), 1);
    proved(&on);
    // With no reset phase nothing is kept: the base case has no step to start from.
    let none = run(
        "seq_sweep_two_state",
        false,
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
    let mut knobs = vec![reset("rst", "high"), clock()];
    knobs.extend(flat());
    let mut c = flow_with(&reg, &rig, "seq_sweep_sync", &["synth.lower"], &knobs, None);
    call(&reg, &mut c, "synth.remove_unread", json!({})).unwrap();
    call(&reg, &mut c, "synth.inline", json!({})).unwrap();
    call(
        &reg,
        &mut c,
        "synth.remove_unread",
        json!({"flat_only": true}),
    )
    .unwrap();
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
    let rec = sc_equiv::search::record::parse(text.as_bytes());
    assert_eq!(rec.notes.entries, merges.len(), "{text}");
    let mut b = sc_equiv::aig::Aig::builder();
    let mut names = sc_equiv::aig::NameTable::new();
    for reg in ["a", "b"] {
        for bit in 0..4 {
            let id = b.latch(format!("{reg}{bit}"), sc_equiv::aig::Init::Zero);
            let l = b.latch_lit(id);
            b.set_next(id, l);
            names.insert(id, sc_equiv::aig::Side::Gold, format!("{reg}[{bit}]"));
        }
    }
    b.bad("never", sc_equiv::aig::Lit::FALSE);
    let aig = b.finish().unwrap();
    let seeds = sc_equiv::search::record::seeds_of(&rec, &aig, &names);
    assert_eq!(seeds.unpaired, 0, "{text}");
    assert_eq!(seeds.merges.len(), merges.len(), "{text}");
}
