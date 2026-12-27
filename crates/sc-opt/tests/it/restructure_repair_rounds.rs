//! The repair rounds after the rounds of `restructure_timing`: the take-back of a round leaves
//! nothing behind, and the output (`RestructureOut`) says how the repair rounds stopped and
//! what each did, consistently with the notes.
#![allow(clippy::unwrap_used, reason = "tests")]

use std::fmt::Write as _;
use std::path::Path;

use sc_libbuild::netlist_text::NetlistText;
use sc_opt::restructure::{RestructureFigures, RestructureOut};

/// The printed text of a run of `options` of `restructure_timing` on `input`, and the output
/// of the pass.
fn run(input: &str, options: &str) -> (String, RestructureOut) {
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

/// A chain of `n` NAND gates of the smallest size, `step` database units apart, with the load
/// `load` pF on its output: one call of the setup repair with one pass sizes one gate.
fn nand_chain(n: usize, step: i32, load: &str) -> String {
    let mut s = String::from(
        "sc.netlist 1\nliberty ../../libs/sky130.lib\ntech_lef ../../libs/sky130.tlef\n",
    );
    for cell in [
        "buf_1", "buf_2", "buf_4", "buf_8", "inv_1", "inv_2", "inv_4", "inv_8", "ebufn_2",
        "ebufn_4", "nand2_1", "nand2_2", "nand2_4", "dfxtp_1", "ha_1", "ha_2", "ha_4",
    ] {
        let _ = writeln!(s, "cell_lef ../../libs/sky130_fd_sc_hd__{cell}.lef");
    }
    let ins: Vec<String> = std::iter::once("a".to_owned())
        .chain((0..n).map(|i| format!("b{i}")))
        .collect();
    let ins = ins.join(" ");
    s.push_str("wire_rc 0.02 0.05\nsdc create_clock -name clk -period 0.2\n");
    let _ = writeln!(s, "sdc set_input_delay 0 -clock clk [get_ports {{{ins}}}]");
    let _ = writeln!(s, "sdc set_input_transition 0.02 [get_ports {{{ins}}}]");
    let _ = writeln!(s, "sdc set_output_delay 0 -clock clk [get_ports y]");
    let _ = writeln!(s, "sdc set_load {load} [get_ports y]");
    let width = step * i32::try_from(n + 1).unwrap();
    let _ = writeln!(s, "die 0 0 {width} 100000\npin a 0 50000");
    for i in 0..n {
        let x = step * i32::try_from(i + 1).unwrap();
        let _ = writeln!(s, "pin b{i} {x} 70000");
    }
    let _ = writeln!(s, "pin y {width} 50000");
    for i in 0..n {
        let x = step * i32::try_from(i + 1).unwrap();
        let _ = writeln!(s, "place g{i} {x} 50000");
    }
    let ports: Vec<String> = (0..n).map(|i| format!("b{i}")).collect();
    let _ = writeln!(s, "module top (a, {}, y);\n  input a;", ports.join(", "));
    for i in 0..n {
        let _ = writeln!(s, "  input b{i};");
    }
    s.push_str("  output y;\n");
    for i in 0..n - 1 {
        let _ = writeln!(s, "  wire n{i};");
    }
    for i in 0..n {
        let a = if i == 0 {
            "a".to_owned()
        } else {
            format!("n{}", i - 1)
        };
        let o = if i == n - 1 {
            "y".to_owned()
        } else {
            format!("n{i}")
        };
        let _ = writeln!(
            s,
            "  sky130_fd_sc_hd__nand2_1 g{i} (.A({a}), .B(b{i}), .Y({o}));"
        );
    }
    s.push_str("endmodule\n");
    s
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

/// A repair round that is not better is taken back whole: the netlist and the output of the
/// phase are those of the run with no repair round, except for the rows of the repair rounds.
#[test]
fn a_repair_round_that_is_taken_back_leaves_nothing_behind() {
    let input = nand_chain(3, 100_000, "0.02");
    let (with, out_with) = run(&input, "max_passes=1,repair_rounds=3");
    let (without, out_without) = run(&input, "max_passes=1,repair_rounds=0");
    // The rounds of covers keep their round and the first repair round finds nothing.
    assert!(with.contains("// diag OPT0168: round 1 "), "{with}");
    assert!(with.contains("// diag OPT0257: repair round 1 "), "{with}");
    assert!(!with.contains("// diag OPT0256"), "{with}");
    assert_eq!(out_with.repair_stop, "no_gain");
    assert_eq!(out_with.kept_repair_rounds, 0);
    assert_eq!(out_with.repair_rounds.len(), 1);
    assert!(!out_with.repair_rounds[0].kept);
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
    let input = nand_chain(5, 150_000, "0.005");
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
    let input = nand_chain(5, 150_000, "0.005");
    let run = "netlist(restructure_timing{wire=\"steiner\",delay_calc=\"correlate\",max_passes=1,repair_rounds=6})";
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
