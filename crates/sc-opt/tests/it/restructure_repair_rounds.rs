//! The repair rounds after the rounds of `restructure_timing`: the take-back of a round leaves
//! nothing behind, and the output (`RestructureOut`) says how the repair rounds stopped and
//! what each did, consistently with the notes.
#![allow(clippy::unwrap_used, reason = "tests")]

use std::fmt::Write as _;
use std::path::Path;

use craft_api::knob::Knobs as _;
use sc_libbuild::netlist_text::NetlistText;
use sc_opt::restructure::{RestructureFigures, RestructureOut};

use super::restructure_threads::chains_sn;

/// The printed text of a run of `options` of `restructure_timing` on `input`, and the output
/// of the pass. The repair rounds build no tree again (`repair_rebuffer=false`): the subject
/// is the repair of a round.
fn run(input: &str, options: &str) -> (String, RestructureOut) {
    run_with(input, &format!("{options},repair_rebuffer=false"))
}

/// The same with the options as they are.
fn run_with(input: &str, options: &str) -> (String, RestructureOut) {
    let root = std::env::var("CARGO_MANIFEST_DIR").unwrap();
    let dir = Path::new(&root).join("tests/passes/restructure_timing");
    let mut text = NetlistText::read(input, "case.sn", &dir).unwrap();
    let rc = text.wire_rc();
    let pipeline = format!(
        "netlist(restructure_timing{{wire=\"steiner\",delay_calc=\"correlate\",{options}}})"
    );
    let (diags, mut outs) = sc_opt::host::run_netlist_out(text.db_mut(), &pipeline, rc).unwrap();
    let mut printed = text.print().unwrap();
    for d in &diags {
        let _ = writeln!(printed, "// diag {}: {}", d.code().as_str(), d.message);
    }
    assert_eq!(outs.len(), 1);
    (printed, outs.remove(0))
}

/// The text of the case file `name` without its directive lines.
fn case_input(name: &str) -> String {
    let root = std::env::var("CARGO_MANIFEST_DIR").unwrap();
    let path = Path::new(&root)
        .join("tests/passes/restructure_timing")
        .join(name);
    let text = std::fs::read_to_string(path).unwrap();
    let mut s = String::new();
    for l in text.lines().filter(|l| !l.starts_with("# ")) {
        s.push_str(l);
        s.push('\n');
    }
    s
}

/// The netlist of a printed run: the text before its first note.
fn netlist_of(printed: &str) -> &str {
    printed.split("// diag").next().unwrap()
}

fn wns(f: &RestructureFigures) -> String {
    format!("{:.3}", f.wns_ps.unwrap())
}

/// A repair round that edits the design and is not better is taken back whole: with a band of
/// the judge wider than the 29 ps its sizing gains, the first repair round sizes a gate and is
/// refused, and the netlist and the output of the phase are those of the run with no repair
/// round, except for the rows of the repair rounds.
#[test]
fn a_repair_round_that_is_taken_back_leaves_nothing_behind() {
    let input = chains_sn(1);
    let (with, out_with) = run(
        &input,
        "max_passes=1,wns_band_pct=20,judge_total=false,repair_rounds=3",
    );
    let (without, out_without) = run(
        &input,
        "max_passes=1,wns_band_pct=20,judge_total=false,repair_rounds=0",
    );
    assert!(with.contains("// diag OPT0257: repair round 1 "), "{with}");
    assert!(!with.contains("// diag OPT0256"), "{with}");
    assert_eq!(out_with.repair_stop, "no_gain");
    assert_eq!(out_with.kept_repair_rounds, 0);
    assert_eq!(out_with.repair_rounds.len(), 1);
    let row = &out_with.repair_rounds[0];
    assert!(!row.kept);
    // The round did edit: it sized a gate, so the area and the worst slack moved.
    assert!(row.after.area_um2 > row.before.area_um2, "{row:?}");
    assert!(
        row.after.wns_ps.unwrap() > row.before.wns_ps.unwrap(),
        "{row:?}"
    );
    assert_eq!(out_without.repair_stop, "off");
    assert_eq!(out_without.repair_rounds.len(), 0);
    assert_eq!(netlist_of(&with), netlist_of(&without));
    let (a, b) = (out_with, out_without);
    assert_eq!(
        (
            a.start,
            a.end,
            a.band_ps,
            &a.rounds,
            a.kept_rounds,
            a.undone_rounds,
            &a.stop
        ),
        (
            b.start,
            b.end,
            b.band_ps,
            &b.rounds,
            b.kept_rounds,
            b.undone_rounds,
            &b.stop
        )
    );
}

/// The stops `limit` and `no_gain` and the rows of the repair rounds agree with the notes.
#[test]
fn the_rows_of_the_repair_rounds_agree_with_their_notes() {
    let input = chains_sn(1);
    let (printed, out) = run(&input, "max_passes=1,repair_rounds=6");
    assert_eq!(out.repair_stop, "no_gain");
    assert_eq!(out.kept_repair_rounds, 3);
    let rows = &out.repair_rounds;
    assert_eq!(
        rows.iter().map(|r| r.kept).collect::<Vec<_>>(),
        [true, true, true, false]
    );
    // Each round starts where the last kept one ended, and the phase ends there.
    for k in 1..rows.len() {
        assert_eq!(rows[k].before, rows[k - 1].after, "row {k}");
    }
    assert_eq!(out.end, rows[2].after);
    assert!(rows[0].before.wns_ps.unwrap() < rows[2].after.wns_ps.unwrap());
    // The round that is not better did not move the worst slack.
    assert_eq!(rows[3].before.wns_ps, rows[3].after.wns_ps);
    for (k, r) in rows.iter().enumerate() {
        let code = if r.kept { "OPT0256" } else { "OPT0257" };
        let want = format!(
            "// diag {code}: repair round {} after the restructuring ran the design-rule repair and the setup repair again: worst slack {} -> {} ps",
            k + 1,
            wns(&r.before),
            wns(&r.after)
        );
        assert!(printed.contains(&want), "{want}\n{printed}");
    }
    assert!(!printed.contains("// diag OPT0260"), "{printed}");

    // With the limit 2 the second kept round is the last.
    let (printed, out) = run(&input, "max_passes=1,repair_rounds=2");
    assert_eq!(out.repair_stop, "limit");
    assert_eq!(out.kept_repair_rounds, 2);
    assert_eq!(out.repair_rounds.len(), 2);
    assert!(out.repair_rounds.iter().all(|r| r.kept));
    assert_eq!(out.end, out.repair_rounds[1].after);
    assert!(
        printed.contains("// diag OPT0260: the repair rounds stopped at `opt.restructure.repair_rounds` = 2 with the worst slack"),
        "{printed}"
    );
}

/// A design that meets its timing gets no repair round (`none`), and the option 0 says `off`.
#[test]
fn a_met_design_and_the_option_zero_have_their_own_stop() {
    let met = case_input("a_design_that_meets_its_timing_is_left_alone.sn");
    let (_, out) = run(&met, "repair_rounds=2");
    assert_eq!(out.stop, "met");
    assert_eq!(out.repair_stop, "none");
    assert_eq!(out.kept_repair_rounds, 0);
    assert_eq!(out.repair_rounds.len(), 0);
    let (_, out) = run(&met, "repair_rounds=0");
    assert_eq!(out.repair_stop, "off");
}

/// The fault `restructure.keep_without_gain` keeps the repair round that is not better too:
/// the judge of the repair rounds is the one of the rounds of covers.
#[test]
fn the_judge_of_a_repair_round_keeps_only_a_round_that_gains() {
    let root = std::env::var("CARGO_MANIFEST_DIR").unwrap();
    let dir = Path::new(&root).join("tests/passes/restructure_timing");
    let input = chains_sn(1);
    let run = "netlist(restructure_timing{wire=\"steiner\",delay_calc=\"correlate\",max_passes=1,repair_rounds=6,repair_rebuffer=false})";
    let right = crate::netlist_host::print_with(run, &input, "case.sn", &dir, None);
    assert!(
        right.contains("// diag OPT0257: repair round 4 "),
        "{right}"
    );
    let faulty = crate::netlist_host::print_with(
        run,
        &input,
        "case.sn",
        &dir,
        Some("restructure.keep_without_gain"),
    );
    assert!(
        faulty.contains("// diag OPT0256: repair round 4 "),
        "{faulty}"
    );
    assert!(!faulty.contains("// diag OPT0257"), "{faulty}");
}

/// The limits of the rounds and of the repair rounds are eight and six by default (page
/// "Restructuring on the placed netlist").
#[test]
fn the_defaults_of_the_limits_of_the_rounds_are_eight_and_six() {
    let defs = sc_opt::OptRestructureKnobs::defs();
    let default = |name: &str| {
        defs.iter()
            .find(|d| d.name == name)
            .unwrap()
            .default
            .clone()
    };
    assert_eq!(
        default("opt.restructure.rounds"),
        craft_api::knob::KnobValue::Int(8)
    );
    assert_eq!(
        default("opt.restructure.repair_rounds"),
        craft_api::knob::KnobValue::Int(6)
    );
}

/// A repair round builds the buffer trees of the failing roots again by default, and its row
/// says what the rebuffer did, as the note `OPT0262` does; with `repair_rebuffer=false` the row
/// has no trees and the round keeps the buffers of the netlist.
#[test]
fn the_row_of_a_repair_round_has_the_trees_it_built_again() {
    let input = case_input("a_repair_round_builds_the_buffer_trees_of_the_failing_roots_again.sn");
    let (printed, out) = run_with(&input, "repair_rounds=2");
    assert_eq!(out.repair_stop, "no_gain");
    assert_eq!(
        out.repair_rounds.iter().map(|r| r.kept).collect::<Vec<_>>(),
        [true, false]
    );
    let t = out.repair_rounds[0].trees.unwrap();
    assert_eq!(
        (t.rebuffered, t.buffers_out, t.buffers_in, t.drivers_resized),
        (1, 3, 1, 0)
    );
    let want = format!(
        "// diag OPT0262: repair round 1 after the restructuring built the buffer trees of the roots below slack 0 again before its repair: {} roots got a new tree, {} buffers out, {} in, {} drivers resized, buffer area {:+.3} um2",
        t.rebuffered, t.buffers_out, t.buffers_in, t.drivers_resized, t.area_delta_um2
    );
    assert!(printed.contains(&want), "{want}\n{printed}");
    // The second round finds the trees it would build already there, gains nothing and is
    // taken back with its note.
    let again = out.repair_rounds[1].trees.unwrap();
    assert_eq!((again.rebuffered, again.buffers_in), (0, 0));
    assert!(
        !printed.contains("// diag OPT0262: repair round 2 "),
        "{printed}"
    );
    assert!(!netlist_of(&printed).contains(" b0 ("), "{printed}");

    let (printed, out) = run(&input, "repair_rounds=2");
    assert!(out.repair_rounds.iter().all(|r| r.trees.is_none()));
    assert!(!printed.contains("OPT0262"), "{printed}");
    assert!(netlist_of(&printed).contains(" b0 ("), "{printed}");
    // The trees are worth more than the sizes of the repair alone.
    let with_trees = run_with(&input, "repair_rounds=2").1.end.wns_ps.unwrap();
    assert!(with_trees > out.end.wns_ps.unwrap() + 50.0);
}

/// A kept block is one group of the journal, whatever its repairs committed: the journal
/// keeps the design before and after each group, so the commits of a kept block, which is
/// never taken back in part, are joined when it is judged. The repair round of this case
/// commits the strip of the old tree, the new tree and the edits of its repair; it is kept as
/// one group with the label of a block, and the round that is taken back leaves none.
#[test]
fn a_kept_block_is_one_group_of_the_journal() {
    let input = case_input("a_repair_round_builds_the_buffer_trees_of_the_failing_roots_again.sn");
    let root = std::env::var("CARGO_MANIFEST_DIR").unwrap();
    let dir = Path::new(&root).join("tests/passes/restructure_timing");
    let mut text = NetlistText::read(&input, "case.sn", &dir).unwrap();
    let rc = text.wire_rc();
    let pipeline =
        "netlist(restructure_timing{wire=\"steiner\",delay_calc=\"correlate\",repair_rounds=2})";
    let start = text.db_mut().snapshot().epoch;
    let (_, outs) = sc_opt::host::run_netlist_out(text.db_mut(), pipeline, rc).unwrap();
    let out = &outs[0];
    assert_eq!(out.kept_repair_rounds, 1);
    let t = out.repair_rounds[0].trees.unwrap();
    assert_eq!((t.buffers_out, t.buffers_in), (3, 1));
    let groups: Vec<_> = text
        .db_mut()
        .history()
        .iter()
        .filter(|g| g.epoch > start)
        .collect();
    let kept = usize::try_from(out.kept_rounds + out.kept_repair_rounds).unwrap();
    assert_eq!(
        groups.len(),
        kept,
        "{:?}",
        groups
            .iter()
            .map(|g| (&g.label, g.ops.len()))
            .collect::<Vec<_>>()
    );
    // The group of the repair round is a joined one, and it has the operations of the strip
    // and of the new tree.
    let last = groups.last().unwrap();
    assert_eq!(last.label, sc_opt::restructure::BLOCK_LABEL);
    assert!(
        last.ops
            .iter()
            .any(|o| matches!(o, craft_db::Op::DeleteInst { .. }))
            && last
                .ops
                .iter()
                .any(|o| matches!(o, craft_db::Op::AddInst { .. })),
        "{:?}",
        last.ops
    );
}

/// A repair round builds the trees again by default (page "Restructuring on the placed
/// netlist").
#[test]
fn a_repair_round_rebuffers_by_default() {
    let def = sc_opt::OptRestructureKnobs::defs()
        .into_iter()
        .find(|d| d.name == "opt.restructure.repair_rebuffer")
        .unwrap();
    assert_eq!(def.default, craft_api::knob::KnobValue::Bool(true));
}
