//! Tests of the codes that only the waveform source raises, each with its count and the first
//! names, and of the thread independence of `io.read_waveform` on a trace of several chunks.
//!
//! Every message is checked against the value by hand: the changes of the traces below are
//! written out in the comments.

#![allow(
    clippy::unwrap_used,
    clippy::too_many_lines,
    clippy::similar_names,
    reason = "test code"
)]

use std::fmt::Write as _;

use serde_json::{Value, json};

use super::saif_tests::{
    ESC_SDC, HIER, SIMPLE_SDC, SUPPLY, count, edit, names, start, start_with, write,
};
use crate::timing::tests::{events, run};

type Ctx = super::saif_tests::Ctx;
type Reg = super::saif_tests::Reg;

/// A 1 ns trace of the scope `top`: the variable declarations, then the changes.
fn vcd(vars: &str, changes: &str) -> String {
    format!(
        "$timescale 1 ns $end\n$scope module top $end\n{vars}$upscope $end\n$enddefinitions $end\n{changes}"
    )
}

fn read(
    reg: &Reg,
    ctx: &mut Ctx,
    dir: &std::path::Path,
    text: &str,
    extra: &Value,
) -> Result<Value, sc_api::diag::Diagnostic> {
    let f = write(dir, "r.vcd", text);
    let mut p = json!({"path": f, "scope": "top"});
    for (k, v) in extra.as_object().unwrap() {
        p[k] = v.clone();
    }
    run(reg, "io.read_waveform", ctx, p)
}

/// The messages of the diagnostics, by code.
fn by_code(ctx: &mut Ctx) -> impl Fn(&str) -> Option<String> + use<> {
    let (d, _) = events(ctx);
    move |c: &str| {
        d.iter()
            .find(|d| d.code().as_str() == c)
            .map(|d| d.message.clone())
    }
}

/// The nets `n1`, `n2`, `a`, `q`, `clk` of `HIER`, one signal each (identifiers `!` to `%`); `n1`
/// is 1 from 200 to 600, the others stay 0.
const FIVE: &str = "$var wire 1 ! n1 $end\n$var wire 1 \" n2 $end\n$var wire 1 # a $end\n$var wire 1 $ q $end\n$var wire 1 % clk $end\n";
const FIVE_CHANGES: &str = "#0\n$dumpvars\n0!\n0\"\n0#\n0$\n0%\n$end\n#200\n1!\n#600\n0!\n#1000\n";

#[test]
fn pins_duplicates_joined_nets_and_aliases_have_their_own_waveform_codes() {
    let dir = tempfile::tempdir().unwrap();
    let (reg, mut ctx) = start_with(dir.path(), HIER, SIMPLE_SDC);
    // `u1.Y` is the output pin of the inverter that drives `n1`, and it shares the identifier
    // of `n1`: the same values, so a duplicate that is a note. `u1.A` is an input pin, and
    // `uf.Q_N` is an output pin of the flop that drives no net.
    let text = vcd(
        &format!(
            "{FIVE}$scope module u1 $end\n$var wire 1 ! Y $end\n$var wire 1 & A $end\n$upscope $end\n\
             $scope module uf $end\n$var wire 1 ' Q_N $end\n$upscope $end\n"
        ),
        "#0\n$dumpvars\n0!\n0\"\n0#\n0$\n0%\n0&\n0'\n$end\n#200\n1!\n#600\n0!\n#1000\n",
    );
    let out = read(&reg, &mut ctx, dir.path(), &text, &json!({})).unwrap();
    assert_eq!(out["entries"], 8);
    assert_eq!(out["matched"]["total"], 5);
    assert_eq!(
        names(&out["unusable"]["duplicate_same"]),
        ["top.u1.Y (net `n1`)"]
    );
    assert_eq!(names(&out["input_pin"]), ["top.u1.A"]);
    assert_eq!(names(&out["pin_no_net"]), ["top.uf.Q_N"]);
    assert_eq!(names(&out["nets"]["joined"]), ["ub/i", "ub/o"]);
    assert_eq!(names(&out["nets"]["no_entry"]), ["ub/m"]);
    // The alias flag counts the used bits: `n1` is one, the duplicate is not used.
    assert_eq!(names(&out["aliased"]), ["top.n1"]);
    let by = by_code(&mut ctx);
    assert_eq!(
        by("PWR0071").unwrap(),
        "1 signal bits name an output pin of a cell of the netlist that drives no net and are \
         left out; the first: top.uf.Q_N"
    );
    assert_eq!(
        by("PWR0073").unwrap(),
        "1 signal bits reach a net that an earlier usable entry owns with the same values and are \
         left out; the first: top.u1.Y (net `n1`)"
    );
    assert_eq!(
        by("PWR0077").unwrap(),
        "1 of 8 nets have no signal in the trace and take propagation from the annotated nets; \
         the first: ub/m"
    );
    assert_eq!(
        by("PWR0079").unwrap(),
        "2 of 8 nets have no usable entry of their own and take the activity of the annotated \
         net a module boundary joins them to; the first: ub/i, ub/o"
    );
    assert_eq!(
        by("PWR0083").unwrap(),
        "1 used signal bits are names of a signal that has other names (one trace identifier); \
         each name keeps its own net; the first: top.n1"
    );
    // No SAIF code is raised for the waveform.
    for c in ["PWR0053", "PWR0055", "PWR0060", "PWR0035"] {
        assert!(by(c).is_none(), "{c}");
    }
    // `power.report` names the waveform: the use note (`PWR0096`), not the SAIF one.
    let file = dir.path().join("r.vcd").display().to_string();
    run(&reg, "power.report", &mut ctx, json!({})).unwrap();
    let by = by_code(&mut ctx);
    assert_eq!(
        by("PWR0096").unwrap(),
        format!(
            "the activity of 5 nets is read from the waveform file {file} at the scope `top` \
             (annotated); 0 of them are replaced by `activity`; the other nets take propagation \
             from them"
        )
    );
    assert!(by("PWR0050").is_none());
}

#[test]
fn an_alias_of_a_signal_outside_the_scope_is_counted() {
    let dir = tempfile::tempdir().unwrap();
    let (reg, mut ctx) = start_with(dir.path(), HIER, SIMPLE_SDC);
    // The net `tb.n1` of the testbench and `tb.top.n1` are one signal (the identifier `!`): the
    // testbench wire is not under the scope `tb/top`, and the alias is still there.
    let text = "$timescale 1 ns $end\n$scope module tb $end\n$var wire 1 ! n1 $end\n\
                $scope module top $end\n$var wire 1 ! n1 $end\n$var wire 1 \" a $end\n$upscope $end\n\
                $upscope $end\n$enddefinitions $end\n#0\n$dumpvars\n0!\n0\"\n$end\n#500\n1!\n#1000\n";
    let f = write(dir.path(), "alias.vcd", text);
    let out = run(
        &reg,
        "io.read_waveform",
        &mut ctx,
        json!({"path": f, "scope": "tb/top"}),
    )
    .unwrap();
    assert_eq!(out["entries"], 3);
    assert_eq!(count(&out["outside_scope"]), 1);
    assert_eq!(names(&out["aliased"]), ["tb.top.n1"]);
    let by = by_code(&mut ctx);
    assert!(
        by("PWR0083")
            .unwrap()
            .starts_with("1 used signal bits are names of a signal that has other names")
    );
}

#[test]
fn shared_names_and_supply_nets_have_waveform_codes() {
    let dir = tempfile::tempdir().unwrap();
    // The escaped scalar `\x[1] ` and bit 1 of the bus `x` have the name `x[1]`.
    let v = "module top (clk, a, y);
  input clk;
  input a;
  output y;
  wire [1:0] x;
  wire \\x[1] ;
  sky130_fd_sc_hd__buf_1 u1 (.A(a), .X(x[0]));
  sky130_fd_sc_hd__buf_1 u2 (.A(a), .X(x[1]));
  sky130_fd_sc_hd__buf_1 u3 (.A(a), .X(\\x[1] ));
  sky130_fd_sc_hd__buf_1 u4 (.A(x[0]), .X(y));
endmodule
";
    let (reg, mut ctx) = start_with(dir.path(), v, ESC_SDC);
    let text = vcd(
        "$var wire 1 ! x[1] $end\n$var wire 1 \" x[0] $end\n",
        "#0\n$dumpvars\n0!\n0\"\n$end\n#500\n1!\n#1000\n",
    );
    let out = read(&reg, &mut ctx, dir.path(), &text, &json!({})).unwrap();
    assert_eq!(count(&out["nets"]["shared_name"]), 1);
    assert_eq!(out["nets"]["annotated"], 2);
    assert_eq!(out["nets"]["total"], 6);
    let m = by_code(&mut ctx)("PWR0078").unwrap();
    assert!(
        m.starts_with(
            "1 of 6 nets have the name of an earlier net, so no entry can be given to them; the first: "
        ),
        "{m}"
    );
    // Supply nets need no signal and are left out of the share.
    let dir = tempfile::tempdir().unwrap();
    let (reg, mut ctx) = start_with(dir.path(), SUPPLY, SIMPLE_SDC);
    let text = vcd(
        "$var wire 1 ! n1 $end\n$var wire 1 \" a $end\n$var wire 1 # q $end\n$var wire 1 $ clk $end\n",
        "#0\n$dumpvars\n0!\n0\"\n0#\n0$\n$end\n#500\n1!\n#1000\n",
    );
    let out = read(&reg, &mut ctx, dir.path(), &text, &json!({})).unwrap();
    assert_eq!(out["nets"]["total"], 6);
    assert_eq!(out["nets"]["annotated"], 4);
    assert_eq!(names(&out["nets"]["supply"]), ["VDD", "VSS"]);
    assert_eq!(out["annotated_net_share"], 1.0);
    let m = by_code(&mut ctx)("PWR0080").unwrap();
    assert_eq!(
        m,
        "2 of 6 nets are supply nets (a supply pin of a cell, no signal pin): they need no entry and are left out of the share; the first: VDD, VSS"
    );
}

#[test]
fn a_waveform_that_annotates_few_or_no_nets_has_its_own_codes() {
    let dir = tempfile::tempdir().unwrap();
    let (reg, mut ctx) = start_with(dir.path(), HIER, SIMPLE_SDC);
    let file = dir.path().join("r.vcd").display().to_string();
    // Only `ghost`, no net: an error with the classes of the signals under the scope.
    let ghost = vcd(
        "$var wire 1 ! ghost $end\n",
        "#0\n$dumpvars\n0!\n$end\n#1000\n",
    );
    let e = read(&reg, &mut ctx, dir.path(), &ghost, &json!({})).unwrap_err();
    assert_eq!(e.code().as_str(), "PWR0085");
    assert_eq!(
        e.message,
        format!(
            "no signal bit of {file} gives activity to a net of the design at the scope `top`; \
             the 1 signal bits under the scope by class: no_net 1 (top.ghost)"
        )
    );
    // `n1` alone: 2 of 8 nets (`ub/i` is joined to it), below one half: a warning.
    let one = vcd(
        "$var wire 1 ! n1 $end\n",
        "#0\n$dumpvars\n0!\n$end\n#500\n1!\n#1000\n",
    );
    read(&reg, &mut ctx, dir.path(), &one, &json!({})).unwrap();
    let (d, _) = events(&mut ctx);
    let w = d.iter().find(|d| d.code().as_str() == "PWR0087").unwrap();
    assert_eq!(w.severity(), sc_api::diag::Severity::Warning);
    assert_eq!(
        w.message,
        "2 of 8 nets (25.0 percent) are annotated, and no `min_annotated_share` was given; the \
         other nets take propagation from them"
    );
    assert!(d.iter().all(|d| d.code().as_str() != "PWR0057"));
    // A trace with no time scale has no density: an error, nothing stored.
    let (reg, mut ctx) = start_with(dir.path(), HIER, SIMPLE_SDC);
    let bare = "$scope module top $end\n$var wire 1 ! n1 $end\n$upscope $end\n$enddefinitions $end\n#0\n0!\n#10\n1!\n";
    let f = write(dir.path(), "bare.vcd", bare);
    let e = run(
        &reg,
        "io.read_waveform",
        &mut ctx,
        json!({"path": f, "scope": "top"}),
    )
    .unwrap_err();
    assert_eq!(e.code().as_str(), "PWR0090");
    assert_eq!(
        e.message,
        format!(
            "{f} has no time scale, so its ticks have no length and no toggle count can become a \
             density per ns"
        )
    );
    let pw = run(&reg, "power.report", &mut ctx, json!({})).unwrap();
    assert!(pw["annotation"].is_null());
}

#[test]
fn a_module_of_two_instances_and_an_unwritable_list_are_errors_that_store_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let two = HIER.replace(
        "  blk ub (.i(n1), .o(n2));",
        "  blk ub (.i(n1), .o(n2));\n  blk uc (.i(a), .o());",
    );
    let (reg, mut ctx) = start_with(dir.path(), &two, SIMPLE_SDC);
    let text = vcd(FIVE, FIVE_CHANGES);
    let e = read(&reg, &mut ctx, dir.path(), &text, &json!({})).unwrap_err();
    assert_eq!(e.code().as_str(), "PWR0091");
    assert!(
        e.message.contains(
            "the module `blk` is instantiated more than once (1 instances beyond the first; the \
             first of them is `uc`)"
        ),
        "{}",
        e.message
    );
    assert!(e.message.contains("design.uniquify"), "{}", e.message);
    // The list goes to a directory.
    let (reg, mut ctx) = start_with(dir.path(), HIER, SIMPLE_SDC);
    let bad = dir.path().display().to_string();
    let e = read(
        &reg,
        &mut ctx,
        dir.path(),
        &text,
        &json!({"list_out": bad.clone()}),
    )
    .unwrap_err();
    assert_eq!(e.code().as_str(), "PWR0092");
    assert!(
        e.message.starts_with(&format!("cannot write {bad}: ")),
        "{}",
        e.message
    );
    let pw = run(&reg, "power.report", &mut ctx, json!({})).unwrap();
    assert!(pw["annotation"].is_null(), "nothing is stored");
}

#[test]
fn a_window_before_the_first_value_is_unobserved_and_a_dump_off_is_unset_time() {
    let dir = tempfile::tempdir().unwrap();
    let (reg, mut ctx) = start_with(dir.path(), HIER, SIMPLE_SDC);
    // The first values are at 100: the window [0, 50] gives no bit a value.
    let late = vcd(
        FIVE,
        "#100\n$dumpvars\n0!\n0\"\n0#\n0$\n0%\n$end\n#200\n1!\n#1000\n",
    );
    let file = dir.path().join("r.vcd").display().to_string();
    let e = read(
        &reg,
        &mut ctx,
        dir.path(),
        &late,
        &json!({"begin": 0, "end": 50}),
    )
    .unwrap_err();
    assert_eq!(e.code().as_str(), "PWR0085");
    assert_eq!(
        e.message,
        format!(
            "no signal bit of {file} gives activity to a net of the design at the scope `top`; \
             the 5 signal bits under the scope by class: unobserved 5 (top.n1 (net `n1`), top.n2 \
             (net `n2`), top.a (net `a`), top.q (net `q`), top.clk (net `clk`))"
        )
    );
    let by = by_code(&mut ctx);
    assert_eq!(
        by("PWR0075").unwrap(),
        "5 signal bits have no value in the window (the trace has none, or the dump is off) and \
         are not used; the first: top.n1 (net `n1`), top.n2 (net `n2`), top.a (net `a`), top.q \
         (net `q`), top.clk (net `clk`)"
    );
    // A dump off from 400 to 600: `n1` is 0 for 200 ns, 1 for 200 ns, unset for 200 ns, 1 for
    // 200 ns and 0 for 200 ns, with toggles at 200 and 800. The probability is 400 of the 800
    // observed ns, and the density is over the whole window.
    let off = vcd(
        "$var wire 1 ! n1 $end\n",
        "#0\n$dumpvars\n0!\n$end\n#200\n1!\n#400\n$dumpoff\nx!\n$end\n#600\n$dumpon\n1!\n$end\n#800\n0!\n#1000\n",
    );
    let list = dir.path().join("l.tsv");
    let out = read(
        &reg,
        &mut ctx,
        dir.path(),
        &off,
        &json!({"list_out": list.display().to_string()}),
    )
    .unwrap();
    let text = std::fs::read_to_string(&list).unwrap();
    assert!(
        text.lines()
            .any(|l| l == "net\tn1\tannotated\t0.002\t0.5\t0\t0\t200\t0"),
        "{text}"
    );
    assert_eq!(out["txz_total_ns"], 200.0);
    assert_eq!(names(&out["unknown_time"]), ["top.n1"]);
    let m = by_code(&mut ctx)("PWR0081").unwrap();
    assert_eq!(
        m,
        "1 used signal bits have time at X or Z or with no value (before the first value, or \
         with the dump off), which the probability leaves out (200.000000 ns in all); the first: \
         top.n1"
    );
}

#[test]
fn a_clock_at_another_rate_and_an_edited_netlist_are_reported_for_a_waveform() {
    let dir = tempfile::tempdir().unwrap();
    let (reg, mut ctx) = start_with(dir.path(), HIER, SIMPLE_SDC);
    // `clk` toggles once in 1000 ns (0.001 per ns); the constraints give 2.
    let text = vcd(
        "$var wire 1 ! clk $end\n$var wire 1 \" a $end\n",
        "#0\n$dumpvars\n0!\n0\"\n$end\n#500\n1!\n#1000\n",
    );
    read(&reg, &mut ctx, dir.path(), &text, &json!({})).unwrap();
    let _ = events(&mut ctx);
    run(&reg, "power.report", &mut ctx, json!({})).unwrap();
    let by = by_code(&mut ctx);
    assert_eq!(
        by("PWR0097").unwrap(),
        "clock clk: the waveform density of its source net is 0.001 toggles per ns, the \
         constraints give 2 (2 over the period), a ratio of 0.001; the nets with no entry, the \
         input defaults and the slews use the constraints"
    );
    assert!(by("PWR0062").is_none());

    // A netlist edit: the netlist of the read is not the one of the report.
    let dir = tempfile::tempdir().unwrap();
    let (reg, mut ctx) = start(dir.path());
    let trace = super::wave_tests::trace();
    let file = write(dir.path(), "full.vcd", &trace);
    run(
        &reg,
        "io.read_waveform",
        &mut ctx,
        json!({"path": file, "scope": "tb/top"}),
    )
    .unwrap();
    let pw = run(&reg, "power.report", &mut ctx, json!({})).unwrap();
    assert_eq!(pw["annotation"]["stale"], 0);
    let by = by_code(&mut ctx);
    assert!(by("PWR0094").is_none() && by("PWR0095").is_none());
    edit(&mut ctx, &["ux1"], &["x[1]"]);
    let pw = run(&reg, "power.report", &mut ctx, json!({})).unwrap();
    assert_eq!(pw["annotation"]["stale"], 1);
    assert_eq!(pw["annotation"]["netlist_changed"], true);
    let by = by_code(&mut ctx);
    assert_eq!(
        by("PWR0094").unwrap(),
        "1 nets of the waveform annotation are not nets of the design any more; the first: x[1]"
    );
    let c = by("PWR0095").unwrap();
    assert!(
        c.starts_with("the netlist changed since io.read_waveform read "),
        "{c}"
    );
    assert!(
        c.contains("full.vcd at the scope `tb/top`: it had 13 nets and has 12, and 1 names of the annotation are not nets any more"),
        "{c}"
    );
    assert!(by("PWR0049").is_none() && by("PWR0061").is_none());
}

/// A trace with `outside` signals outside the scope, `real` real signals under it, and the
/// two nets `n1` and `n2`: the signals are in 4 chunks of the classification (4096 each). The
/// first two outside signals are at the start of the file and the others after the reals, so
/// the first names of the class come from two chunks.
fn big_trace(outside: usize, real: usize) -> String {
    let mut s = String::from("$timescale 1 ns $end\n$scope module tb $end\n");
    s.push_str("$var wire 1 o0 o0 $end\n$var wire 1 o1 o1 $end\n$scope module top $end\n");
    s.push_str("$var wire 1 ! n1 $end\n$var wire 1 \" n2 $end\n");
    for r in 0..real {
        writeln!(s, "$var real 64 r{r} r{r} $end").unwrap();
    }
    s.push_str("$upscope $end\n$scope module other $end\n");
    for o in 0..outside {
        writeln!(s, "$var wire 1 e{o} e{o} $end").unwrap();
    }
    s.push_str(
        "$upscope $end\n$upscope $end\n$enddefinitions $end\n#0\n$dumpvars\n0!\n0\"\n$end\n#100\n1!\n#200\n0!\n1\"\n#1000\n",
    );
    s
}

fn big_run(threads: usize) -> (Value, String, Vec<String>) {
    sc_kernel::run_at(threads, || {
        let dir = tempfile::tempdir().unwrap();
        let (reg, mut ctx) = start(dir.path());
        let file = write(dir.path(), "big.vcd", &big_trace(6000, 5000));
        let list = dir.path().join("l.tsv");
        let mut out = run(
            &reg,
            "io.read_waveform",
            &mut ctx,
            json!({"path": file, "scope": "tb/top", "list_out": list.display().to_string()}),
        )
        .unwrap();
        out.as_object_mut().unwrap().remove("path");
        let here = dir.path().display().to_string();
        let (diags, _) = events(&mut ctx);
        let notes = diags
            .iter()
            .map(|d| format!("{} {}", d.code().as_str(), d.message.replace(&here, "DIR")))
            .collect();
        (out, std::fs::read_to_string(list).unwrap(), notes)
    })
    .unwrap()
}

#[test]
fn a_trace_of_several_chunks_gives_the_same_result_at_any_thread_count() {
    let one = big_run(1);
    for t in [2, 8] {
        let n = big_run(t);
        assert_eq!(one.0, n.0, "{t} threads: output");
        assert_eq!(one.1, n.1, "{t} threads: list");
        assert_eq!(one.2, n.2, "{t} threads: notes");
    }
    let (out, list, _) = one;
    // 2 + 6000 bits outside, 5000 real signals, 2 nets.
    assert_eq!(out["entries"], 11004);
    assert_eq!(out["outside_scope"]["count"], 6002);
    assert_eq!(
        names(&out["outside_scope"]),
        [
            "tb.o0",
            "tb.o1",
            "tb.other.e0",
            "tb.other.e1",
            "tb.other.e2"
        ]
    );
    assert_eq!(out["uncounted_kind"]["count"], 5000);
    assert_eq!(
        names(&out["uncounted_kind"]),
        [
            "tb.top.r0",
            "tb.top.r1",
            "tb.top.r2",
            "tb.top.r3",
            "tb.top.r4"
        ]
    );
    assert_eq!(out["matched"]["total"], 2);
    // chunk, then the next.
    let lines: Vec<&str> = list.lines().collect();
    let at = |name: &str| {
        lines
            .iter()
            .position(|l| l.starts_with(&format!("entry\t{name}\t")))
            .unwrap()
    };
    assert!(at("tb.o0") < at("tb.o1") && at("tb.o1") < at("tb.other.e0"));
    assert!(at("tb.other.e0") < at("tb.other.e5999"));
    assert!(at("tb.top.r0") < at("tb.top.r4999"));
}
