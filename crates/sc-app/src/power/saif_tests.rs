//! Tests of `io.read_saif` and of `power.report` with a stored annotation.
//!
//! The netlist has an inverter chain, a flop, a 2-bit input bus, a 2-bit wire bus, an escaped
//! name and a name with a `/`. The SAIF files are written by hand; every number is checked
//! against the hand value.

#![allow(
    clippy::unwrap_used,
    clippy::too_many_lines,
    clippy::similar_names,
    reason = "test code"
)]

use serde_json::{Value, json};

use crate::timing::tests::{events, run, session_of, standard};

pub(super) const NETLIST: &str = "module top (clk, a, d, q, y);
  input clk;
  input a;
  input [1:0] d;
  output q;
  output y;
  wire n1, n2, n3;
  wire [1:0] x;
  wire \\esc.name ;
  wire \\blk/n9 ;
  sky130_fd_sc_hd__inv_1 u1 (.A(a), .Y(n1));
  sky130_fd_sc_hd__inv_1 u2 (.A(n1), .Y(n2));
  sky130_fd_sc_hd__inv_1 u3 (.A(n2), .Y(n3));
  sky130_fd_sc_hd__dfxtp_1 uf (.CLK(clk), .D(n3), .Q(q));
  sky130_fd_sc_hd__and2_1 ub (.A(d[0]), .B(d[1]), .X(\\esc.name ));
  sky130_fd_sc_hd__buf_1 uy (.A(\\esc.name ), .X(y));
  sky130_fd_sc_hd__buf_1 ux0 (.A(n3), .X(x[0]));
  sky130_fd_sc_hd__buf_1 ux1 (.A(n3), .X(x[1]));
  sky130_fd_sc_hd__inv_1 u9 (.A(n3), .Y(\\blk/n9 ));
endmodule
";

const SDC: &str = "set_units -time ns -capacitance pF
create_clock -name clk -period 1 -waveform {0 0.5} [get_ports clk]
set_input_delay 0.2 -clock clk [get_ports {a d[*]}]
set_output_delay 0.2 -clock clk [get_ports {q y}]
set_load 0.01 [get_ports {q y}]
";

fn header(divider: char, duration: &str) -> String {
    format!(
        "(SAIFILE\n(SAIFVERSION \"2.0\")\n(DIRECTION \"backward\")\n(DESIGN \"top\")\n\
         (DIVIDER {divider})\n(TIMESCALE 1 ns)\n{duration}\n"
    )
}

/// Every class of the match once or more; 19 entries, 13 nets.
fn full_saif() -> String {
    let mut s = header('/', "(DURATION 1000)");
    s.push_str(
        "(INSTANCE tb
 (NET (tbclk (T0 500) (T1 500) (TC 2000)))
 (INSTANCE top
  (NET
   (n1 (T0 600) (T1 400) (TC 100) (IG 3) (TG 2))
   (n2 (T0 400) (T1 500) (TX 100) (TC 50) (TB 1))
   (n3 (T0 100) (T1 100) (TC 5))
   (esc\\.name (T0 800) (T1 200) (TC 20))
   (d\\[0\\] (T0 900) (T1 100) (TC 10))
   (d[1] (T0 700) (T1 300) (TC 30))
   (x[01] (T0 250) (T1 750) (TC 40))
   (x[0] (T0 0) (T1 0) (TX 1000) (TC 4))
   (q (TC 7))
   (y (T0 500) (T1 500))
   (ghost (T0 500) (T1 500) (TC 1))
   (a (T0 500) (T1 500) (TC 60)))
  (PORT
   (clk (T0 500) (T1 500) (TC 2000))
   (a (T0 1) (T1 999) (TC 1)))
  (INSTANCE u1
   (NET (zz (T0 500) (T1 500) (TC 1)))
   (PORT (A (T0 500) (T1 500) (TC 1)) (Y (T0 500) (T1 500) (TC 1)))))
 (INSTANCE other (NET (n1 (T0 500) (T1 500) (TC 9)))))
)
",
    );
    s
}

pub(super) fn write(dir: &std::path::Path, name: &str, text: &str) -> String {
    let p = dir.join(name);
    std::fs::write(&p, text).unwrap();
    p.display().to_string()
}

pub(super) fn start(dir: &std::path::Path) -> (crate::registry::Registry, sc_kernel::Ctx) {
    let reg = standard();
    let v = write(dir, "top.v", NETLIST);
    let sdc = write(dir, "top.sdc", SDC);
    let ctx = session_of(&reg, dir, &v, &sdc);
    (reg, ctx)
}

pub(super) fn count(v: &Value) -> u64 {
    v["count"].as_u64().unwrap()
}

pub(super) fn names(v: &Value) -> Vec<&str> {
    v["first"]
        .as_array()
        .unwrap()
        .iter()
        .map(|s| s.as_str().unwrap())
        .collect()
}

#[test]
fn every_entry_and_every_net_ends_in_one_class() {
    let dir = tempfile::tempdir().unwrap();
    let (reg, mut ctx) = start(dir.path());
    let file = write(dir.path(), "full.saif", &full_saif());
    let list = dir.path().join("list.tsv");
    let out = run(
        &reg,
        "io.read_saif",
        &mut ctx,
        json!({"path": file, "scope": "tb/top", "list_out": list.display().to_string()}),
    )
    .unwrap();
    assert_eq!(out["entries"], 19);
    let m = &out["matched"];
    assert_eq!(m["total"], 8);
    assert_eq!(count(&m["name"]), 4);
    assert_eq!(
        names(&m["name"]),
        [
            "tb/top/n1 as `n1`",
            "tb/top/n2 as `n2`",
            "tb/top/d[1] as `d[1]`",
            "tb/top/a as `a`"
        ]
    );
    assert_eq!(count(&m["divider"]), 0);
    assert_eq!(count(&m["flat"]), 0);
    assert_eq!(count(&m["driver_pin"]), 0);
    assert_eq!(count(&m["escape"]), 2);
    assert_eq!(
        names(&m["escape"]),
        [
            "tb/top/esc\\.name as `esc.name`",
            "tb/top/d\\[0\\] as `d[0]`"
        ]
    );
    assert_eq!(names(&m["bus_bit"]), ["tb/top/x[01] as `x[1]`"]);
    assert_eq!(names(&m["port"]), ["tb/top/clk as `clk`"]);
    assert_eq!(names(&out["outside_scope"]), ["tb/tbclk", "tb/other/n1"]);
    assert_eq!(names(&out["no_net"]), ["tb/top/ghost"]);
    // `u1` is a cell of the netlist: `zz` is no pin of it, `A` is an input pin, and the output
    // pin `Y` drives `n1`, which the entry `n1` owns.
    assert_eq!(names(&out["cell_internal"]), ["tb/top/u1/zz"]);
    assert_eq!(names(&out["input_pin"]), ["tb/top/u1/A"]);
    assert_eq!(count(&out["pin_no_net"]), 0);
    let u = &out["unusable"];
    assert_eq!(
        names(&u["duplicate"]),
        [
            "tb/top/a (net `a`, density 0.001 against 0.06)",
            "tb/top/u1/Y (net `n1`, density 0.001 against 0.1)"
        ]
    );
    assert_eq!(count(&u["duplicate_same"]), 0);
    assert_eq!(names(&u["tc_without_times"]), ["tb/top/q (net `q`)"]);
    assert_eq!(names(&u["no_tc"]), ["tb/top/y (net `y`)"]);
    assert_eq!(names(&u["duration_mismatch"]), ["tb/top/n3 (net `n3`)"]);
    assert_eq!(names(&u["all_unknown"]), ["tb/top/x[0] (net `x[0]`)"]);
    assert_eq!(count(&u["bad_value"]), 0);
    // The nets: 13 in all.
    let n = &out["nets"];
    assert_eq!(n["total"], 13);
    assert_eq!(n["annotated"], 8);
    assert_eq!(count(&n["unusable"]), 4);
    assert_eq!(count(&n["joined"]), 0);
    assert_eq!(count(&n["shared_name"]), 0);
    assert_eq!(names(&n["no_entry"]), ["blk/n9"]);
    assert!((out["annotated_net_share"].as_f64().unwrap() - 8.0 / 13.0).abs() < 1e-15);
    // Time at X, and the glitch totals, by hand.
    assert_eq!(names(&out["unknown_time"]), ["tb/top/n2"]);
    assert_eq!(out["ig_total"], 3.0);
    assert_eq!(out["tg_total"], 2.0);
    assert_eq!(out["duration_ns"], 1000.0);
    // Every code of the classes is raised once, with its counts.
    let (diags, metrics) = events(&mut ctx);
    let by = |c: &str| {
        diags
            .iter()
            .find(|d| d.code().as_str() == c)
            .unwrap_or_else(|| panic!("no {c}"))
            .message
            .clone()
    };
    assert!(
        by("PWR0031").starts_with("8 entries are matched to nets, by rule: name 4 ("),
        "{}",
        by("PWR0031")
    );
    assert!(by("PWR0032").starts_with("2 entries are not under the scope"));
    assert!(by("PWR0033").starts_with("1 entries have no net"));
    assert!(
        by("PWR0034")
            .starts_with("1 entries are inside a cell of the netlist, at any depth, give no net"),
        "{}",
        by("PWR0034")
    );
    assert!(by("PWR0054").starts_with("1 entries name an input pin"));
    assert!(by("PWR0035").starts_with("1 of 13 nets have no entry"));
    assert!(by("PWR0036").starts_with("2 entries reach a net"));
    assert!(by("PWR0037").starts_with("1 entries have TC without T0 or T1"));
    assert!(by("PWR0038").starts_with("1 entries have no TC"));
    assert!(by("PWR0039").starts_with("1 entries have times that do not add up"));
    assert!(by("PWR0040").starts_with("1 entries have no time at a known value"));
    assert!(by("PWR0042").starts_with("1 used entries have time at X or Z"));
    assert!(
        by("PWR0042").contains("(100.000000 ns in all)"),
        "{}",
        by("PWR0042")
    );
    assert!(by("PWR0043").contains("IG 3 and TG 2"));
    assert!(by("PWR0044").contains("TB 1 (tb/top/n2)"));
    assert!(diags.iter().all(|d| d.code().as_str() != "PWR0041"));
    let metric = |n: &str| metrics.iter().find(|(m, _)| m == n).unwrap().1;
    assert_eq!(metric("saif.entries"), 19.0);
    assert_eq!(metric("saif.matched.escape"), 2.0);
    assert_eq!(metric("saif.no_net"), 1.0);
    assert_eq!(metric("saif.nets.annotated"), 8.0);
    // A SAIF file has no signal of an uncounted kind and no time with no value: no metric for
    // them.
    assert!(
        metrics
            .iter()
            .all(|(m, _)| m != "saif.uncounted_kind" && m != "saif.unobserved")
    );
    // The list has a line for each of the 19 entries and 13 nets.
    let text = std::fs::read_to_string(&list).unwrap();
    let lines: Vec<&str> = text.lines().collect();
    assert_eq!(lines.len(), 32, "{text}");
    assert_eq!(lines[0], "entry\ttb/tbclk\toutside_scope\t");
    assert!(lines.contains(&"entry\ttb/top/x[01]\tmatched:bus_bit\tx[1]"));
    assert!(lines.contains(&"entry\ttb/top/a\tduplicate\ta"));
    assert!(lines.contains(&"net\tn1\tannotated\t0.1\t0.4\t3\t2\t0"));
    assert!(lines.contains(&"net\tn2\tannotated\t0.05\t0.5555555555555556\t0\t0\t100"));
    assert_eq!(out["txz_total_ns"], 100.0);
    assert!(lines.contains(&"net\tblk/n9\tno_entry"));
    assert!(lines.contains(&"net\tq\tunusable"));
}

#[test]
fn the_divider_of_the_file_is_a_rule() {
    let dir = tempfile::tempdir().unwrap();
    let (reg, mut ctx) = start(dir.path());
    let mut s = header('.', "(DURATION 1000)");
    s.push_str(
        "(INSTANCE tb (INSTANCE top
  (NET (n1 (T0 600) (T1 400) (TC 100)))
  (INSTANCE blk (NET (n9 (T0 750) (T1 250) (TC 40))))))\n)\n",
    );
    let file = write(dir.path(), "dot.saif", &s);
    let out = run(
        &reg,
        "io.read_saif",
        &mut ctx,
        json!({"path": file, "scope": "tb.top"}),
    )
    .unwrap();
    assert_eq!(
        names(&out["matched"]["divider"]),
        ["tb.top.blk.n9 as `blk/n9`"]
    );
    assert_eq!(names(&out["matched"]["name"]), ["tb.top.n1 as `n1`"]);
    assert_eq!(out["entries"], 2);
    // `blk` is no instance of the netlist, and the entry is matched, not a cell internal.
    assert_eq!(count(&out["cell_internal"]), 0);
}

#[test]
fn the_minimum_share_passes_or_fails_the_step() {
    let dir = tempfile::tempdir().unwrap();
    let (reg, mut ctx) = start(dir.path());
    let file = write(dir.path(), "full.saif", &full_saif());
    let p = |m: f64| json!({"path": file, "scope": "tb/top", "min_annotated_share": m});
    // 8 of 13 nets is 0.615.
    let e = run(&reg, "io.read_saif", &mut ctx, p(0.7)).unwrap_err();
    assert_eq!(e.code().as_str(), "PWR0045");
    assert_eq!(
        e.message,
        "8 of 13 nets (61.5 percent) are annotated, below the minimum of 70.0 percent"
    );
    // The failed step stores nothing: power.report has no annotation.
    let out = run(&reg, "power.report", &mut ctx, json!({})).unwrap();
    assert!(out["annotation"].is_null());
    assert_eq!(out["activity_share"]["annotated"], 0.0);
    run(&reg, "io.read_saif", &mut ctx, p(0.6)).unwrap();
    let out = run(&reg, "power.report", &mut ctx, json!({})).unwrap();
    assert_eq!(out["annotation"]["nets"], 8);
    let e = run(&reg, "io.read_saif", &mut ctx, p(1.5)).unwrap_err();
    assert_eq!(e.code().as_str(), "PWR0052");
}

#[test]
fn files_that_cannot_give_activity_are_errors() {
    let dir = tempfile::tempdir().unwrap();
    let (reg, mut ctx) = start(dir.path());
    let d = dir.path();
    let go = |ctx: &mut sc_kernel::Ctx, text: &str, scope: &str| {
        let f = write(d, "x.saif", text);
        run(
            &reg,
            "io.read_saif",
            ctx,
            json!({"path": f, "scope": scope}),
        )
        .unwrap_err()
    };
    let body = "(INSTANCE top (NET (n1 (T0 1) (T1 1) (TC 1))))\n)\n";
    // A header without DURATION is the reader's error; a duration of 0 is ours.
    let e = go(&mut ctx, &format!("{}{body}", header('/', "")), "top");
    assert_eq!(e.code().as_str(), "SAF0105");
    let e = go(
        &mut ctx,
        &format!("{}{body}", header('/', "(DURATION 0)")),
        "top",
    );
    assert_eq!(e.code().as_str(), "PWR0046");
    let e = go(
        &mut ctx,
        &format!("{}{body}", header('/', "(DURATION 10)")),
        "nope/top",
    );
    assert_eq!(e.code().as_str(), "PWR0048");
    assert!(
        e.message.contains("the instances of the file include: top"),
        "{}",
        e.message
    );
    let fwd = "(SAIFILE\n(SAIFVERSION \"2.0\" \"lib\")\n(DIRECTION \"forward\")\n(DESIGN)\n(DIVIDER /)\n)\n";
    let e = go(&mut ctx, fwd, "alu");
    assert_eq!(e.code().as_str(), "PWR0047");
    assert!(
        e.message.contains("is not a backward SAIF file"),
        "{}",
        e.message
    );
    let e = run(
        &reg,
        "io.read_saif",
        &mut ctx,
        json!({"path": "/no/such.saif", "scope": "t"}),
    )
    .unwrap_err();
    assert_eq!(e.code().as_str(), "IO0002");
    let f = write(d, "ok.saif", &full_saif());
    let e = run(
        &reg,
        "io.read_saif",
        &mut ctx,
        json!({"path": f, "scope": "tb/top", "list_out": d.join("no/such/dir/l.tsv").display().to_string()}),
    )
    .unwrap_err();
    assert_eq!(e.code().as_str(), "PWR0051");
}

fn annotated_power(dir: &std::path::Path, extra: &Value) -> (Value, String) {
    let (reg, mut ctx) = start(dir);
    let file = write(dir, "full.saif", &full_saif());
    run(
        &reg,
        "io.read_saif",
        &mut ctx,
        json!({"path": file, "scope": "tb/top"}),
    )
    .unwrap();
    let nets = dir.join("nets.tsv");
    let mut p = json!({"per_instance": true, "nets_out": nets.display().to_string()});
    for (k, v) in extra.as_object().unwrap() {
        p[k] = v.clone();
    }
    let out = run(&reg, "power.report", &mut ctx, p).unwrap();
    (out, std::fs::read_to_string(nets).unwrap())
}

#[test]
fn annotated_nets_have_their_hand_values_and_the_others_propagate() {
    let dir = tempfile::tempdir().unwrap();
    let (out, nets) = annotated_power(dir.path(), &json!({}));
    let row = |n: &str| -> Vec<String> {
        nets.lines()
            .map(|l| l.split('\t').map(str::to_owned).collect::<Vec<_>>())
            .find(|r| r[0] == n)
            .unwrap()
    };
    // density = TC / duration in ns, probability = T1 / (T0 + T1), by hand.
    assert_eq!(row("n1"), ["n1", "0.1", "0.4", "annotated"]);
    assert_eq!(row("n2")[1], "0.05");
    assert_eq!(
        row("n2")[2],
        (500.0_f64 / 900.0).to_string(),
        "TX time is left out"
    );
    assert_eq!(row("d[1]"), ["d[1]", "0.03", "0.3", "annotated"]);
    // An annotated clock port keeps the measured values.
    assert_eq!(row("clk"), ["clk", "2", "0.5", "annotated"]);
    // Unusable and absent entries propagate, input ports keep the default.
    assert_eq!(row("q")[3], "propagated");
    assert_eq!(row("blk/n9")[3], "propagated");
    assert_eq!(row("n3")[3], "propagated");
    assert_eq!(row("d[0]")[3], "annotated");
    assert!((out["activity_share"]["annotated"].as_f64().unwrap() - 8.0 / 13.0).abs() < 1e-15);
    assert!(
        out["annotation"]["file"]
            .as_str()
            .unwrap()
            .ends_with("full.saif")
    );
    assert_eq!(out["annotation"]["scope"], "tb/top");
    assert_eq!(out["annotation"]["nets"], 8);
}

fn switching(out: &Value, inst: &str) -> f64 {
    out["scenarios"][0]["instances"]
        .as_array()
        .unwrap()
        .iter()
        .find(|i| i["instance"] == inst)
        .unwrap()["switching_nw"]
        .as_f64()
        .unwrap()
}

/// The same activity through `activity` (the user path) gives the same power, bit for bit; and
/// the switching power of an inverter is proportional to the density of its output.
#[test]
fn an_annotated_design_has_the_power_of_the_same_activity_given_by_the_user() {
    let dir = tempfile::tempdir().unwrap();
    let (ann, _) = annotated_power(dir.path(), &json!({}));
    let dir2 = tempfile::tempdir().unwrap();
    let (reg, mut ctx) = start(dir2.path());
    let user = json!([
        {"net": "n1", "density": 0.1, "prob": 0.4},
        {"net": "n2", "density": 0.05, "prob": 500.0_f64 / 900.0},
        {"net": "esc.name", "density": 0.02, "prob": 0.2},
        {"net": "d[0]", "density": 0.01, "prob": 0.1},
        {"net": "d[1]", "density": 0.03, "prob": 0.3},
        {"net": "x[1]", "density": 0.04, "prob": 0.75},
        {"net": "a", "density": 0.06, "prob": 0.5},
        {"net": "clk", "density": 2.0, "prob": 0.5},
    ]);
    let u = run(
        &reg,
        "power.report",
        &mut ctx,
        json!({"per_instance": true, "activity": user}),
    )
    .unwrap();
    assert_eq!(ann["scenarios"], u["scenarios"]);
    assert!(switching(&ann, "u1") > 0.0);
    // A file with TC 200 on n1 gives twice the switching power of u1 (it drives n1 only).
    let dir3 = tempfile::tempdir().unwrap();
    let (reg, mut ctx) = start(dir3.path());
    let text = full_saif().replace("(TC 100) (IG 3)", "(TC 200) (IG 3)");
    let f = write(dir3.path(), "twice.saif", &text);
    run(
        &reg,
        "io.read_saif",
        &mut ctx,
        json!({"path": f, "scope": "tb/top"}),
    )
    .unwrap();
    let twice = run(
        &reg,
        "power.report",
        &mut ctx,
        json!({"per_instance": true}),
    )
    .unwrap();
    let (a, b) = (switching(&ann, "u1"), switching(&twice, "u1"));
    assert!((b - 2.0 * a).abs() <= 1e-9 * b, "{a} {b}");
}

#[test]
fn a_user_value_replaces_an_annotated_one_and_a_netlist_edit_is_counted() {
    let dir = tempfile::tempdir().unwrap();
    let (out, nets) = annotated_power(
        dir.path(),
        &json!({"activity": [{"net": "n1", "density": 0.5, "prob": 0.5}]}),
    );
    assert_eq!(out["annotation"]["overridden"], 1);
    assert_eq!(out["annotation"]["nets"], 7);
    assert!(nets.lines().any(|l| l == "n1\t0.5\t0.5\tuser"));
}

/// Everything a read and a report give, with the directory of the run taken out.
fn whole_run(threads: usize) -> (Value, String, Value, String, Vec<String>) {
    sc_kernel::run_at(threads, || {
        let dir = tempfile::tempdir().unwrap();
        let (reg, mut ctx) = start(dir.path());
        let file = write(dir.path(), "full.saif", &full_saif());
        let list = dir.path().join("l.tsv");
        let nets = dir.path().join("nets.tsv");
        let mut out = run(
            &reg,
            "io.read_saif",
            &mut ctx,
            json!({"path": file, "scope": "tb/top", "list_out": list.display().to_string()}),
        )
        .unwrap();
        out.as_object_mut().unwrap().remove("path");
        let mut pw = run(
            &reg,
            "power.report",
            &mut ctx,
            json!({"per_instance": true, "nets_out": nets.display().to_string()}),
        )
        .unwrap();
        pw["annotation"].as_object_mut().unwrap().remove("file");
        let here = dir.path().display().to_string();
        let (diags, _) = events(&mut ctx);
        let notes = diags
            .iter()
            .map(|d| format!("{} {}", d.code().as_str(), d.message.replace(&here, "DIR")))
            .collect();
        (
            out,
            std::fs::read_to_string(list).unwrap(),
            pw,
            std::fs::read_to_string(nets).unwrap(),
            notes,
        )
    })
    .unwrap()
}

#[test]
fn the_results_are_identical_at_1_and_8_threads() {
    let (a, b) = (whole_run(1), whole_run(8));
    // The output of the read, the list, the power report, the activity of every net and every
    // note, compared as they are: a digit or a name that differs fails.
    assert_eq!(a.0, b.0);
    assert_eq!(a.1, b.1);
    assert_eq!(a.2, b.2);
    assert_eq!(a.3, b.3);
    assert_eq!(a.4, b.4);
    assert!(a.0["entries"] == 19 && a.4.len() > 10, "{:?}", a.4);
}

#[test]
fn the_annotation_survives_a_checkpoint() {
    let dir = tempfile::tempdir().unwrap();
    let (reg, mut ctx) = start(dir.path());
    let file = write(dir.path(), "full.saif", &full_saif());
    run(
        &reg,
        "io.read_saif",
        &mut ctx,
        json!({"path": file, "scope": "tb/top"}),
    )
    .unwrap();
    let cp = dir.path().join("a.sccp");
    sc_db::checkpoint::write(
        &ctx.db,
        sc_db::checkpoint::CheckpointHash::root(b"t"),
        "test",
        sc_api::fact::FactSet::new(),
        &cp,
    )
    .unwrap();
    let (db, _) =
        sc_db::checkpoint::read(&cp, dir.path(), &crate::sections::section_registry()).unwrap();
    let get = |db: &sc_db::Db| {
        let snap = db.snapshot();
        let a = snap
            .design
            .ext::<sc_power::Annotation>(&sc_power::ACTIVITY)
            .unwrap();
        (
            a.file().to_owned(),
            a.scope().to_owned(),
            (a.design().to_owned(), a.duration_ns()),
            (0..a.len()).map(|i| a.row(i)).collect::<Vec<_>>(),
        )
    };
    let (f, s, meta, rows) = get(&db);
    assert!(f.ends_with("full.saif"));
    assert_eq!(s, "tb/top");
    assert_eq!(meta, ("top".to_owned(), 1000.0));
    assert_eq!(rows.len(), 8);
    assert_eq!(rows, get(&ctx.db).3);
    assert_eq!(rows[0].net, "clk");
}

// ---- more netlists and helpers ----

pub(super) type Ctx = sc_kernel::Ctx;
pub(super) type Reg = crate::registry::Registry;

pub(super) fn start_with(dir: &std::path::Path, verilog: &str, sdc: &str) -> (Reg, Ctx) {
    let reg = standard();
    let v = write(dir, "n.v", verilog);
    let c = write(dir, "n.sdc", sdc);
    let ctx = session_of(&reg, dir, &v, &c);
    (reg, ctx)
}

fn read_saif(
    reg: &Reg,
    ctx: &mut Ctx,
    dir: &std::path::Path,
    text: &str,
    scope: &str,
    extra: &Value,
) -> Result<Value, sc_api::diag::Diagnostic> {
    let f = write(dir, "r.saif", text);
    let mut p = json!({"path": f, "scope": scope});
    for (k, v) in extra.as_object().unwrap() {
        p[k] = v.clone();
    }
    run(reg, "io.read_saif", ctx, p)
}

/// The match of a file without the command, to look at its counts.
fn match_of(
    ctx: &Ctx,
    dir: &std::path::Path,
    text: &str,
    scope: &str,
) -> sc_power::annotation::Matched {
    let f = write(dir, "d.saif", text);
    let (saif, _) = sc_saif::read(text.as_bytes(), &f).unwrap();
    sc_power::annotation::annotate_saif(&saif, scope, &f, &ctx.db.snapshot().design, true).unwrap()
}

/// The first diagnostic with `code`, as text.
pub(super) fn note(ctx: &mut Ctx, code: &str) -> Option<String> {
    let (d, _) = events(ctx);
    d.into_iter()
        .find(|d| d.code().as_str() == code)
        .map(|d| d.message)
}

/// A netlist with a module `blk` inside the top, a flop with an output pin that drives no net.
pub(super) const HIER: &str = "module blk (i, o);
  input i;
  output o;
  wire m;
  sky130_fd_sc_hd__inv_1 b1 (.A(i), .Y(m));
  sky130_fd_sc_hd__inv_1 b2 (.A(m), .Y(o));
endmodule
module top (clk, a, q);
  input clk;
  input a;
  output q;
  wire n1, n2;
  sky130_fd_sc_hd__inv_1 u1 (.A(a), .Y(n1));
  blk ub (.i(n1), .o(n2));
  sky130_fd_sc_hd__dfxbp_1 uf (.CLK(clk), .D(n2), .Q(q));
endmodule
";

pub(super) const SIMPLE_SDC: &str = "set_units -time ns -capacitance pF
create_clock -name clk -period 1 -waveform {0 0.5} [get_ports clk]
set_input_delay 0.2 -clock clk [get_ports a]
set_output_delay 0.2 -clock clk [get_ports q]
set_load 0.01 [get_ports q]
";

/// An entry of the usual form: half the time at 1, `tc` toggles over 1000 ns.
fn e(name: &str, tc: u32) -> String {
    format!("({name} (T0 500) (T1 500) (TC {tc}))")
}

fn file(body: &str) -> String {
    format!(
        "{}(INSTANCE top\n{body})\n)\n",
        header('/', "(DURATION 1000)")
    )
}

#[test]
fn the_nets_of_a_submodule_are_nets_of_the_design_and_the_share_counts_them() {
    let dir = tempfile::tempdir().unwrap();
    let (reg, mut ctx) = start_with(dir.path(), HIER, SIMPLE_SDC);
    // Only the nets of the top module have entries: 5 of the 8 nets of the design, and 2 more
    // that the boundary of `ub` joins to them. `ub/m` has none.
    let top_only = file(&format!(
        "(NET {} {} {} {} {})",
        e("n1", 100),
        e("n2", 50),
        e("a", 60),
        e("q", 40),
        e("clk", 2000)
    ));
    let out = read_saif(&reg, &mut ctx, dir.path(), &top_only, "top", &json!({})).unwrap();
    let n = &out["nets"];
    assert_eq!(n["total"], 8);
    assert_eq!(n["annotated"], 5);
    assert_eq!(names(&n["joined"]), ["ub/i", "ub/o"]);
    assert_eq!(names(&n["no_entry"]), ["ub/m"]);
    assert_eq!(out["annotated_net_share"], 7.0 / 8.0);
    assert_eq!(count(&out["no_net"]), 0);
    assert!(
        note(&mut ctx, "PWR0060")
            .unwrap()
            .starts_with("2 of 8 nets have no usable entry of their own")
    );
    // The gate sees all 8 nets: 87.5 percent fails a minimum of 90.
    let e = read_saif(
        &reg,
        &mut ctx,
        dir.path(),
        &top_only,
        "top",
        &json!({"min_annotated_share": 0.9}),
    )
    .unwrap_err();
    assert_eq!(e.code().as_str(), "PWR0045");
    assert_eq!(
        e.message,
        "7 of 8 nets (87.5 percent) are annotated, below the minimum of 90.0 percent"
    );
    // The match of the file adds up: every entry and every net is in one class.
    let m = match_of(&ctx, dir.path(), &top_only, "top");
    assert!(m.report.adds_up());
    assert_eq!(m.report.nets, 8);
    // The report of the power says the same: the flat nets that no entry reaches propagate.
    read_saif(
        &reg,
        &mut ctx,
        dir.path(),
        &top_only,
        "top",
        &json!({"min_annotated_share": 0.8}),
    )
    .unwrap();
    let pw = run(&reg, "power.report", &mut ctx, json!({})).unwrap();
    // 5 of the 6 flat nets: `n1`, `n2`, `a`, `q`, `clk` and the net `m` inside `ub`.
    let share = pw["activity_share"]["annotated"].as_f64().unwrap();
    assert!((share - 5.0 / 6.0).abs() < 1e-12, "{share}");
}

#[test]
fn entries_of_a_submodule_match_by_their_hierarchical_names_and_ports() {
    let dir = tempfile::tempdir().unwrap();
    let (reg, mut ctx) = start_with(dir.path(), HIER, SIMPLE_SDC);
    let text = file(&format!(
        "(NET {} {} {} {} {})
 (INSTANCE ub
  (NET {} {})
  (PORT {})
  (INSTANCE b1 (PORT {})))",
        e("n1", 100),
        e("n2", 50),
        e("a", 60),
        e("q", 40),
        e("clk", 2000),
        e("m", 30),
        e("zz", 30),
        e("o", 50),
        e("Y", 30)
    ));
    let out = read_saif(&reg, &mut ctx, dir.path(), &text, "top", &json!({})).unwrap();
    // `ub/m` is a net of the module `ub`, and the PORT entry of `ub` is the net of its port
    // `o`: the entry owns that net (class `port`) and `n2`, which a module boundary joins to it,
    // is annotated by its own entry.
    // The class keeps five names; `ub/m` is the sixth.
    assert_eq!(count(&out["matched"]["name"]), 6);
    assert_eq!(
        names(&out["matched"]["name"]),
        [
            "top/n1 as `n1`",
            "top/n2 as `n2`",
            "top/a as `a`",
            "top/q as `q`",
            "top/clk as `clk`"
        ]
    );
    assert_eq!(out["nets"]["annotated"], 7);
    assert_eq!(names(&out["no_net"]), ["top/ub/zz"]);
    assert_eq!(names(&out["matched"]["port"]), ["top/ub/o as `ub/o`"]);
    // `b1` is a cell of the netlist and its output pin `Y` drives `ub/m`.
    assert_eq!(
        names(&out["unusable"]["duplicate_same"]),
        ["top/ub/b1/Y (net `ub/m`)"]
    );
    assert_eq!(count(&out["cell_internal"]), 0);
    // 8 nets: 5 + `ub/m` + `ub/o` annotated, and `ub/i` joined to `n1`.
    assert_eq!(out["nets"]["annotated"], 7);
    assert_eq!(names(&out["nets"]["joined"]), ["ub/i"]);
    assert_eq!(out["annotated_net_share"], 1.0);
    let m = match_of(&ctx, dir.path(), &text, "top");
    assert!(m.report.adds_up());
    let pw = run(&reg, "power.report", &mut ctx, json!({})).unwrap();
    assert_eq!(pw["activity_share"]["annotated"], 1.0);
}

#[test]
fn two_annotated_nets_of_one_flat_net_with_different_values_are_a_warning() {
    let dir = tempfile::tempdir().unwrap();
    let (reg, mut ctx) = start_with(dir.path(), HIER, SIMPLE_SDC);
    let body = |tc: u32| {
        file(&format!(
            "(NET {} {} {} {} {})
 (INSTANCE ub (NET {} {}))",
            e("n1", 100),
            e("n2", 50),
            e("a", 60),
            e("q", 40),
            e("clk", 2000),
            e("i", tc),
            e("m", 30)
        ))
    };
    read_saif(&reg, &mut ctx, dir.path(), &body(100), "top", &json!({})).unwrap();
    run(&reg, "power.report", &mut ctx, json!({})).unwrap();
    assert_eq!(note(&mut ctx, "PWR0063"), None);
    // `ub/i` and `n1` are one flat net: 0.1 and 0.5 toggles per ns.
    read_saif(&reg, &mut ctx, dir.path(), &body(500), "top", &json!({})).unwrap();
    run(&reg, "power.report", &mut ctx, json!({})).unwrap();
    let m = note(&mut ctx, "PWR0063").unwrap();
    assert!(
        m.starts_with("1 flat nets are joined from annotated nets of different values"),
        "{m}"
    );
    // The flat net is named by the net of the shallowest module, `n1` of the top.
    assert!(m.ends_with("the first: n1"), "{m}");
    // The net with the higher ID gives the value: `n1` of the top is made after `ub/i` of the
    // module below it (children first), so the flat net has the 0.1 of `n1`.
    assert!(higher_id(&ctx, "n1", "ub/i"), "n1 has the higher net ID");
    let nets = dir.path().join("nets.tsv");
    run(
        &reg,
        "power.report",
        &mut ctx,
        json!({"nets_out": nets.display().to_string()}),
    )
    .unwrap();
    let t = std::fs::read_to_string(nets).unwrap();
    assert!(t.lines().any(|l| l == "n1\t0.1\t0.5\tannotated"), "{t}");
}

/// Whether the net `a` has a higher net ID than `b` (names as `power.report` writes them, `b`
/// possibly in a module: `ub/i`).
fn higher_id(ctx: &Ctx, a: &str, b: &str) -> bool {
    let snap = ctx.db.snapshot();
    let d = &snap.design;
    let nets = sc_power::annotation::DesignNets::of(d).unwrap();
    let id = |name: &str| {
        let k = nets.names.iter().position(|n| n == name).unwrap();
        nets.nets[k].raw()
    };
    id(a) > id(b)
}

#[test]
fn a_user_value_wins_over_an_annotated_net_that_is_joined_to_it() {
    let dir = tempfile::tempdir().unwrap();
    let (reg, mut ctx) = start_with(dir.path(), HIER, SIMPLE_SDC);
    let text = file(&format!(
        "(NET {} {} {} {} {})
 (INSTANCE ub (NET {}))",
        e("n1", 100),
        e("n2", 50),
        e("a", 60),
        e("q", 40),
        e("clk", 2000),
        e("i", 100)
    ));
    read_saif(&reg, &mut ctx, dir.path(), &text, "top", &json!({})).unwrap();
    let nets = dir.path().join("nets.tsv");
    // `n1` is the user's; `ub/i` (annotated, a higher net ID) is one flat net with it.
    run(
        &reg,
        "power.report",
        &mut ctx,
        json!({"nets_out": nets.display().to_string(),
               "activity": [{"net": "n1", "density": 0.7, "prob": 0.5}]}),
    )
    .unwrap();
    let t = std::fs::read_to_string(nets).unwrap();
    assert!(t.lines().any(|l| l == "n1\t0.7\t0.5\tuser"), "{t}");
}

#[test]
fn a_module_with_two_instances_is_refused() {
    let dir = tempfile::tempdir().unwrap();
    let two = HIER.replace(
        "  blk ub (.i(n1), .o(n2));",
        "  blk ub (.i(n1), .o(n2));\n  blk uc (.i(a), .o());",
    );
    let (reg, mut ctx) = start_with(dir.path(), &two, SIMPLE_SDC);
    let text = file(&format!("(NET {})", e("n1", 100)));
    let e = read_saif(&reg, &mut ctx, dir.path(), &text, "top", &json!({})).unwrap_err();
    assert_eq!(e.code().as_str(), "DB0225");
    assert!(
        e.message.contains("module `blk` is instantiated more than once (1 more, such as `uc`); run `design.flatten`, or `synthesize -from uniquify -to uniquify`, first"),
        "{}",
        e.message
    );
}

/// A stored annotation names nets by their hierarchical names: when a module gets a second
/// instance after the read, `power.report` refuses with the one code of a module used twice.
#[test]
fn power_report_refuses_a_module_that_got_a_second_instance_after_the_read() {
    use sc_core::names::NameLookup as _;
    let dir = tempfile::tempdir().unwrap();
    let (reg, mut ctx) = start_with(dir.path(), HIER, SIMPLE_SDC);
    let text = file(&format!("(NET {})", e("n1", 100)));
    read_saif(&reg, &mut ctx, dir.path(), &text, "top", &json!({})).unwrap();
    let snap = ctx.db.snapshot();
    let d = &snap.design;
    let find = |name: &str| {
        (0..d.modules.len())
            .find(|&m| d.name(*d.modules.name.get(m)) == name)
            .map(sc_core::id::ModuleId::new)
            .unwrap()
    };
    let (top, blk) = (find("top"), find("blk"));
    drop(snap);
    let mut t = ctx.db.begin();
    t.add_inst("uc", top, sc_db::MasterRef::Module(blk))
        .unwrap();
    let _ = t.commit("second instance");
    let e = run(&reg, "power.report", &mut ctx, json!({})).unwrap_err();
    assert_eq!(e.code().as_str(), "DB0225");
    assert_eq!(
        e.message,
        "module `blk` is instantiated more than once (1 more, such as `uc`); run `design.flatten`, or `synthesize -from uniquify -to uniquify`, first"
    );
}

#[test]
fn pins_of_cells_give_the_activity_of_the_net_they_drive() {
    let dir = tempfile::tempdir().unwrap();
    let (reg, mut ctx) = start_with(dir.path(), HIER, SIMPLE_SDC);
    // The form that writes the activity on cell pins: the output pin `Y` of `u1` (as a PORT)
    // drives `n1`, the net entry `Q` of the flop (a NET inside the cell) drives `q`, `Q_N` drives
    // no net, `A` and `D` are input pins, `X` is no pin of the cell.
    let text = file(&format!(
        "(INSTANCE u1 (PORT {} {}))
 (INSTANCE uf (NET {} {} {} {}))",
        e("A", 60),
        e("Y", 100),
        e("Q", 40),
        e("Q_N", 40),
        e("D", 50),
        e("X", 50)
    ));
    let out = read_saif(&reg, &mut ctx, dir.path(), &text, "top", &json!({})).unwrap();
    assert_eq!(
        names(&out["matched"]["driver_pin"]),
        ["top/u1/Y as `n1`", "top/uf/Q as `q`"]
    );
    assert_eq!(names(&out["input_pin"]), ["top/u1/A", "top/uf/D"]);
    assert_eq!(names(&out["pin_no_net"]), ["top/uf/Q_N"]);
    assert_eq!(names(&out["cell_internal"]), ["top/uf/X"]);
    assert_eq!(out["entries"], 6);
    assert_eq!(out["nets"]["annotated"], 2);
    let (diags, _) = events(&mut ctx);
    let by = |c: &str| {
        diags
            .iter()
            .find(|d| d.code().as_str() == c)
            .unwrap()
            .message
            .clone()
    };
    assert!(by("PWR0054").starts_with("2 entries name an input pin of a cell of the netlist"));
    assert!(
        by("PWR0055").starts_with(
            "1 entries name an output pin of a cell of the netlist that drives no net"
        )
    );
    assert!(by("PWR0031").contains("driver_pin 2 (top/u1/Y as `n1`, top/uf/Q as `q`)"));
    // 2 of the 8 nets (a quarter, and 2 of 8 nets with the boundaries joined to them: `ub/i`
    // is joined to `n1`): the low share without a minimum is a warning.
    let w = by("PWR0057");
    assert!(
        w.starts_with("3 of 8 nets (37.5 percent) are annotated, and no `min_annotated_share`"),
        "{w}"
    );
    // The power of the annotated nets is the same as the same values on the nets.
    let pw = run(&reg, "power.report", &mut ctx, json!({})).unwrap();
    assert_eq!(pw["annotation"]["nets"], 2);
}

#[test]
fn a_read_that_annotates_no_net_is_an_error_and_stores_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let (reg, mut ctx) = start_with(dir.path(), HIER, SIMPLE_SDC);
    // Only entries for a pin that is an input, and one with no net of that name.
    let text = file(&format!(
        "(NET {})
 (INSTANCE u1 (PORT {}))",
        e("ghost", 10),
        e("A", 10)
    ));
    for extra in [json!({}), json!({"min_annotated_share": 0.0})] {
        let e = read_saif(&reg, &mut ctx, dir.path(), &text, "top", &extra).unwrap_err();
        assert_eq!(e.code().as_str(), "PWR0056");
        assert_eq!(
            e.message,
            format!(
                "no entry of {} gives activity to a net of the design at the scope `top`; the 2 \
                 entries under the scope by class: no_net 1 (top/ghost); input_pin 1 (top/u1/A)",
                dir.path().join("r.saif").display()
            )
        );
    }
    let out = run(&reg, "power.report", &mut ctx, json!({})).unwrap();
    assert!(out["annotation"].is_null(), "nothing is stored");
}

#[test]
fn the_first_usable_entry_wins_and_duplicates_with_equal_values_are_notes() {
    let dir = tempfile::tempdir().unwrap();
    let (reg, mut ctx) = start_with(dir.path(), HIER, SIMPLE_SDC);
    // `a`: the NET has no TC, so it is not used and does not own the net; the PORT after it
    // does. `clk`: a NET and a PORT with the same values, a note. `q`: values that differ.
    let text = file(&format!(
        "(NET (a (T0 500) (T1 500)) {} {})
 (PORT {} {} {})",
        e("clk", 2000),
        e("q", 40),
        e("a", 60),
        e("clk", 2000),
        e("q", 90)
    ));
    let out = read_saif(&reg, &mut ctx, dir.path(), &text, "top", &json!({})).unwrap();
    assert_eq!(names(&out["unusable"]["no_tc"]), ["top/a (net `a`)"]);
    assert_eq!(names(&out["matched"]["port"]), ["top/a as `a`"]);
    assert_eq!(
        names(&out["matched"]["name"]),
        ["top/clk as `clk`", "top/q as `q`"]
    );
    assert_eq!(
        names(&out["unusable"]["duplicate_same"]),
        ["top/clk (net `clk`)"]
    );
    assert_eq!(
        names(&out["unusable"]["duplicate"]),
        ["top/q (net `q`, density 0.09 against 0.04)"]
    );
    let (diags, _) = events(&mut ctx);
    let sev = |c: &str| {
        diags
            .iter()
            .find(|d| d.code().as_str() == c)
            .map(sc_api::diag::Diagnostic::severity)
    };
    assert_eq!(sev("PWR0053"), Some(sc_api::diag::Severity::Note));
    assert_eq!(sev("PWR0036"), Some(sc_api::diag::Severity::Warning));
    let pw = run(
        &reg,
        "power.report",
        &mut ctx,
        json!({"nets_out": dir.path().join("n.tsv").display().to_string()}),
    )
    .unwrap();
    assert_eq!(pw["annotation"]["nets"], 3);
    let t = std::fs::read_to_string(dir.path().join("n.tsv")).unwrap();
    assert!(t.lines().any(|l| l == "a\t0.06\t0.5\tannotated"), "{t}");
}

const ESC_NETLIST: &str = "module esc (clk, a, y);
  input clk;
  input a;
  output y;
  wire \\a/b ;
  wire \\c\\d ;
  wire [1:0] x;
  sky130_fd_sc_hd__buf_1 u1 (.A(a), .X(\\a/b ));
  sky130_fd_sc_hd__buf_1 u2 (.A(\\a/b ), .X(\\c\\d ));
  sky130_fd_sc_hd__buf_1 u3 (.A(\\c\\d ), .X(x[0]));
  sky130_fd_sc_hd__buf_1 u4 (.A(\\c\\d ), .X(x[1]));
  sky130_fd_sc_hd__buf_1 u6 (.A(x[0]), .X(y));
endmodule
";

pub(super) const ESC_SDC: &str = "set_units -time ns -capacitance pF
create_clock -name clk -period 1 -waveform {0 0.5} [get_ports clk]
set_input_delay 0.2 -clock clk [get_ports a]
set_output_delay 0.2 -clock clk [get_ports y]
set_load 0.01 [get_ports y]
";

fn esc_file(divider: char, body: &str) -> String {
    format!(
        "{}(INSTANCE esc\n{body})\n)\n",
        header(divider, "(DURATION 1000)")
    )
}

#[test]
fn names_with_a_slash_or_a_backslash_match_the_names_a_flat_netlist_writes() {
    let dir = tempfile::tempdir().unwrap();
    let (reg, mut ctx) = start_with(dir.path(), ESC_NETLIST, ESC_SDC);
    // A writer spells the `/` of a flat name `\/` and its `\` `\\`; the net `\a/b ` is the
    // name `a/b` and `\c\d ` is `c\d`.
    let text = esc_file(
        '/',
        &format!(
            "(NET {} {} {})",
            e("a\\/b", 10),
            e("c\\\\d", 20),
            e("x\\[1\\]", 30)
        ),
    );
    let out = read_saif(&reg, &mut ctx, dir.path(), &text, "esc", &json!({})).unwrap();
    assert_eq!(
        names(&out["matched"]["escape"]),
        [
            "esc/a\\/b as `a/b`",
            "esc/c\\\\d as `c\\d`",
            "esc/x\\[1\\] as `x[1]`"
        ]
    );
    assert_eq!(count(&out["no_net"]), 0);
    // The instance `a` with the net `b` is the same net, written with the hierarchy.
    let text = esc_file('/', &format!("(INSTANCE a (NET {}))", e("b", 10)));
    let out = read_saif(&reg, &mut ctx, dir.path(), &text, "esc", &json!({})).unwrap();
    assert_eq!(names(&out["matched"]["flat"]), ["esc/a/b as `a/b`"]);
    // The values are those of the entry: `a/b` takes 0.01 toggles per ns.
    let nets = dir.path().join("n.tsv");
    run(
        &reg,
        "power.report",
        &mut ctx,
        json!({"nets_out": nets.display().to_string()}),
    )
    .unwrap();
    let t = std::fs::read_to_string(nets).unwrap();
    assert!(t.lines().any(|l| l == "a/b\t0.01\t0.5\tannotated"), "{t}");
}

#[test]
fn the_label_of_a_match_follows_what_the_spelling_needs() {
    let dir = tempfile::tempdir().unwrap();
    let (reg, mut ctx) = start_with(dir.path(), ESC_NETLIST, ESC_SDC);
    let go = |ctx: &mut Ctx, divider: char, body: &str, scope: &str| {
        let f = write(dir.path(), "l.saif", &esc_file(divider, body));
        run(
            &reg,
            "io.read_saif",
            ctx,
            json!({"path": f, "scope": scope}),
        )
        .unwrap()
    };
    // The divider `.`: the instance path and the net use it; no escape, so `divider`.
    let o = go(
        &mut ctx,
        '.',
        &format!("(INSTANCE a (NET {}))", e("b", 1)),
        "esc",
    );
    assert_eq!(names(&o["matched"]["divider"]), ["esc.a.b as `a/b`"]);
    // A name that is one segment with an unescaped `.` in a `.` file is two segments, so the
    // file did not write it as the netlist does: `divider`, though the instance part is empty.
    let o = go(&mut ctx, '.', &format!("(NET {})", e("a.b", 1)), "esc");
    assert_eq!(names(&o["matched"]["divider"]), ["esc.a.b as `a/b`"]);
    // An escape in a `.` file: `escape`, the first rule that the spelling needs in the order
    // name, divider, escape.
    let o = go(&mut ctx, '.', &format!("(NET {})", e("c\\\\d", 1)), "esc");
    assert_eq!(names(&o["matched"]["escape"]), ["esc.c\\\\d as `c\\d`"]);
    // A plain name, and a bus bit written with leading zeros.
    let o = go(
        &mut ctx,
        '/',
        &format!("(NET {} {})", e("a", 1), e("x[01]", 1)),
        "esc",
    );
    assert_eq!(names(&o["matched"]["name"]), ["esc/a as `a`"]);
    assert_eq!(names(&o["matched"]["bus_bit"]), ["esc/x[01] as `x[1]`"]);
    // A PORT entry with a bus bit: `d[1]` of the scope is the net of that port bit.
    let (reg2, mut ctx2) = start(dir.path());
    let f = write(
        dir.path(),
        "p.saif",
        &file_of("tb/top", "(PORT (d[01] (T0 500) (T1 500) (TC 7)))"),
    );
    let o = run(
        &reg2,
        "io.read_saif",
        &mut ctx2,
        json!({"path": f, "scope": "tb/top"}),
    )
    .unwrap();
    assert_eq!(names(&o["matched"]["port"]), ["tb/top/d[01] as `d[1]`"]);
}

/// A file with the instance path `path` (instances joined by `/`) holding `body`.
fn file_of(path: &str, body: &str) -> String {
    let mut s = header('/', "(DURATION 1000)");
    for p in path.split('/') {
        s.push_str("(INSTANCE ");
        s.push_str(p);
        s.push('\n');
    }
    s.push_str(body);
    s.push_str(&")".repeat(path.split('/').count()));
    s.push_str("\n)\n");
    s
}

#[test]
fn an_annotated_clock_that_runs_at_another_rate_than_the_constraints_is_a_warning() {
    let dir = tempfile::tempdir().unwrap();
    let (reg, mut ctx) = start_with(dir.path(), HIER, SIMPLE_SDC);
    let go = |ctx: &mut Ctx, tc: u32| {
        let text = file(&format!("(NET {} {})", e("clk", tc), e("a", 60)));
        read_saif(&reg, ctx, dir.path(), &text, "top", &json!({})).unwrap();
        run(&reg, "power.report", ctx, json!({})).unwrap();
        note(ctx, "PWR0062")
    };
    // The clock of the constraints has 1 ns period: 2 toggles per ns. 2000 toggles in 1000 ns
    // is that, and 2100 is within the tolerance of 10 percent.
    assert_eq!(go(&mut ctx, 2000), None);
    assert_eq!(go(&mut ctx, 2150), None);
    // A simulation at a 4 ns clock (0.5 toggles per ns) is a quarter of it.
    let m = go(&mut ctx, 500).unwrap();
    assert_eq!(
        m,
        "clock clk: the SAIF density of its source net is 0.5 toggles per ns, the constraints \
         give 2 (2 over the period), a ratio of 0.250; the nets with no entry, the input \
         defaults and the slews use the constraints"
    );
    assert!(
        go(&mut ctx, 2300).is_some(),
        "above the tolerance on the fast side too"
    );
}

#[test]
fn a_netlist_edit_is_reported_and_the_vanished_nets_are_counted() {
    let dir = tempfile::tempdir().unwrap();
    let (reg, mut ctx) = start(dir.path());
    let file = write(dir.path(), "full.saif", &full_saif());
    run(
        &reg,
        "io.read_saif",
        &mut ctx,
        json!({"path": file, "scope": "tb/top"}),
    )
    .unwrap();
    // Before an edit: the netlist is the one of the read.
    let pw = run(&reg, "power.report", &mut ctx, json!({})).unwrap();
    assert_eq!(pw["annotation"]["stale"], 0);
    assert_eq!(pw["annotation"]["netlist_changed"], false);
    let (d, _) = events(&mut ctx);
    assert!(
        d.iter()
            .all(|d| !["PWR0049", "PWR0061"].contains(&d.code().as_str()))
    );
    // An edit that keeps every name: the instance `u3` goes, the nets `n2` and `n3` stay.
    edit(&mut ctx, &["u3"], &[]);
    let pw = run(&reg, "power.report", &mut ctx, json!({})).unwrap();
    assert_eq!(pw["annotation"]["stale"], 0);
    assert_eq!(pw["annotation"]["netlist_changed"], true);
    let m = note(&mut ctx, "PWR0061").unwrap();
    assert!(
        m.contains(
            "it had 13 nets and has 13, and 0 names of the annotation are not nets any more"
        ),
        "{m}"
    );
    // An edit that removes a net with an annotation: `x[1]` (matched by the bus bit rule).
    edit(&mut ctx, &["ux1"], &["x[1]"]);
    let pw = run(&reg, "power.report", &mut ctx, json!({})).unwrap();
    assert_eq!(pw["annotation"]["stale"], 1);
    assert_eq!(pw["annotation"]["netlist_changed"], true);
    assert_eq!(pw["annotation"]["nets"], 7);
    let (d, _) = events(&mut ctx);
    let by = |c: &str| {
        d.iter()
            .find(|d| d.code().as_str() == c)
            .map(|d| d.message.clone())
    };
    assert_eq!(
        by("PWR0049").unwrap(),
        "1 nets of the SAIF annotation are not nets of the design any more; the first: x[1]"
    );
    let c = by("PWR0061").unwrap();
    assert!(
        c.contains(
            "it had 13 nets and has 12, and 1 names of the annotation are not nets any more"
        ),
        "{c}"
    );
    assert!(c.contains("full.saif at the scope `tb/top`"), "{c}");
}

/// Deletes the instances and then the nets of these names from the top module.
pub(super) fn edit(ctx: &mut Ctx, insts: &[&str], nets: &[&str]) {
    let snap = ctx.db.snapshot();
    let d = &snap.design;
    let inst_ids: Vec<sc_core::id::InstId> = (0..d.insts.len())
        .filter(|&i| {
            d.insts.is_alive(sc_core::id::InstId::new(i))
                && insts.contains(&&**d.names.get(d.insts.name.get(i).raw()))
        })
        .map(sc_core::id::InstId::new)
        .collect();
    let net_ids: Vec<sc_core::id::NetId> = (0..d.nets.len())
        .filter(|&i| {
            sc_power::annotation::net_name(d, i).is_some_and(|n| nets.contains(&n.as_str()))
        })
        .map(sc_core::id::NetId::new)
        .collect();
    assert_eq!((inst_ids.len(), net_ids.len()), (insts.len(), nets.len()));
    drop(snap);
    let mut t = ctx.db.begin();
    for i in inst_ids {
        t.delete_inst(i).unwrap();
    }
    t.delete_nets(&net_ids).unwrap();
    let _ = t.commit("edit");
}

#[test]
fn the_message_of_the_use_note_names_the_file_the_scope_and_the_overrides() {
    let dir = tempfile::tempdir().unwrap();
    let (reg, mut ctx) = start(dir.path());
    let file = write(dir.path(), "full.saif", &full_saif());
    run(
        &reg,
        "io.read_saif",
        &mut ctx,
        json!({"path": file, "scope": "tb/top"}),
    )
    .unwrap();
    run(
        &reg,
        "power.report",
        &mut ctx,
        json!({"activity": [{"net": "n1", "density": 0.5, "prob": 0.5}, {"net": "n2", "density": 0.5, "prob": 0.5}]}),
    )
    .unwrap();
    let (d, _) = events(&mut ctx);
    let m = d.iter().find(|d| d.code().as_str() == "PWR0050").unwrap();
    assert_eq!(
        m.message,
        format!(
            "the activity of 6 nets is read from the SAIF file {file} at the scope `tb/top` \
             (annotated); 2 of them are replaced by `activity`; the other nets take propagation \
             from them"
        )
    );
}

#[test]
fn nets_with_one_name_are_a_class_of_their_own() {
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
    let text = file(&format!("(NET {} {})", e("x[1]", 10), e("x[0]", 10)));
    let out = read_saif(&reg, &mut ctx, dir.path(), &text, "top", &json!({})).unwrap();
    // The first net in design order takes the entry; the other has the same name and cannot.
    assert_eq!(count(&out["nets"]["shared_name"]), 1);
    assert_eq!(names(&out["nets"]["shared_name"]).len(), 1);
    assert_eq!(out["nets"]["annotated"], 2);
    assert_eq!(out["nets"]["total"], 6);
    assert!(
        note(&mut ctx, "PWR0059")
            .unwrap()
            .starts_with("1 of 6 nets have the name of an earlier net")
    );
    let m = match_of(&ctx, dir.path(), &text, "top");
    assert!(m.report.adds_up());
}

#[test]
fn entries_below_a_cell_are_cell_internals_at_any_depth() {
    let dir = tempfile::tempdir().unwrap();
    let (reg, mut ctx) = start_with(dir.path(), HIER, SIMPLE_SDC);
    // The simulation model of a library cell is a wrapper (`u1`) that holds an instance `base`
    // with the primitives and the wires of the cell, and more instances below.
    let text = file(&format!(
        "(NET {} {} {} {} {} {})
 (INSTANCE u1
  (NET {})
  (INSTANCE base
   (NET {} {} {})
   (INSTANCE not0 (NET {}))))",
        e("n1", 100),
        e("n2", 50),
        e("a", 60),
        e("q", 40),
        e("clk", 2000),
        e("ghost", 5),
        e("zz", 1),
        e("A", 1),
        e("Y", 2),
        e("not0_out_Y", 3),
        e("w", 4),
    ));
    let out = read_saif(&reg, &mut ctx, dir.path(), &text, "top", &json!({})).unwrap();
    // `zz` is no pin of `u1`; the four entries below it are inside the cell, `A` and `Y` too,
    // though they have the names of its pins.
    assert_eq!(count(&out["cell_internal"]), 5);
    assert_eq!(
        names(&out["cell_internal"]),
        [
            "top/u1/zz",
            "top/u1/base/A",
            "top/u1/base/Y",
            "top/u1/base/not0_out_Y",
            "top/u1/base/not0/w"
        ]
    );
    // The one entry that is no net and no cell internal is `ghost`.
    assert_eq!(names(&out["no_net"]), ["top/ghost"]);
    assert_eq!(count(&out["input_pin"]) + count(&out["pin_no_net"]), 0);
    assert_eq!(out["entries"], 11);
    let m = match_of(&ctx, dir.path(), &text, "top");
    assert!(m.report.adds_up());
    let (diags, _) = events(&mut ctx);
    let by = |c: &str| {
        diags
            .iter()
            .find(|d| d.code().as_str() == c)
            .unwrap_or_else(|| panic!("no {c}"))
            .message
            .clone()
    };
    assert_eq!(
        by("PWR0034"),
        "5 entries are inside a cell of the netlist, at any depth, give no net and are left out; \
         the first: top/u1/zz, top/u1/base/A, top/u1/base/Y, top/u1/base/not0_out_Y, \
         top/u1/base/not0/w"
    );
    assert_eq!(
        by("PWR0033"),
        "1 entries have no net of the netlist and are left out; the first: top/ghost"
    );
}

/// A netlist where an `assign` joins a net to a port.
const ASSIGN: &str = "module top (clk, a, q);
  input clk;
  input a;
  output q;
  wire n1, n2, r;
  sky130_fd_sc_hd__inv_1 u1 (.A(a), .Y(n1));
  sky130_fd_sc_hd__inv_1 u2 (.A(n1), .Y(n2));
  sky130_fd_sc_hd__dfxtp_1 uf (.CLK(clk), .D(n1), .Q(r));
  assign q = n2;
endmodule
";

#[test]
fn a_name_that_an_assign_dropped_is_a_counted_entry_with_no_net() {
    let dir = tempfile::tempdir().unwrap();
    let (reg, mut ctx) = start_with(dir.path(), ASSIGN, SIMPLE_SDC);
    // The netlist reader keeps one name for the net that `assign q = n2` joins: the port `q`.
    // A simulator writes both names.
    let text = file(&format!(
        "(NET {} {} {} {} {})",
        e("q", 40),
        e("n2", 40),
        e("n1", 100),
        e("a", 60),
        e("clk", 2000)
    ));
    let out = read_saif(&reg, &mut ctx, dir.path(), &text, "top", &json!({})).unwrap();
    assert_eq!(names(&out["matched"]["name"]).len(), 4);
    assert_eq!(count(&out["no_net"]), 1);
    assert_eq!(names(&out["no_net"]), ["top/n2"]);
    // The net is annotated through `q`; `n2` is no net of the design.
    assert_eq!(out["nets"]["total"], 5);
    let (diags, _) = events(&mut ctx);
    let w = diags
        .iter()
        .find(|d| d.code().as_str() == "PWR0033")
        .unwrap();
    assert_eq!(w.severity(), sc_api::diag::Severity::Warning);
    assert!(w.message.ends_with("the first: top/n2"), "{}", w.message);
}

/// A flat netlist with a supply net `VDD` and a ground net `VSS` that only supply pins are on.
pub(super) const SUPPLY: &str = "module top (clk, a, q);
  input clk;
  input a;
  output q;
  wire n1, VDD, VSS;
  sky130_fd_sc_hd__inv_1 u1 (.A(a), .Y(n1), .VPWR(VDD), .VGND(VSS));
  sky130_fd_sc_hd__dfxtp_1 uf (.CLK(clk), .D(n1), .Q(q), .VPWR(VDD), .VGND(VSS));
endmodule
";

/// The netlist of `SUPPLY` with no supply connection.
const SUPPLY_OFF: &str = "module top (clk, a, q);
  input clk;
  input a;
  output q;
  wire n1;
  sky130_fd_sc_hd__inv_1 u1 (.A(a), .Y(n1));
  sky130_fd_sc_hd__dfxtp_1 uf (.CLK(clk), .D(n1), .Q(q));
endmodule
";

#[test]
fn supply_nets_are_constants_with_no_switching_and_a_class_of_their_own() {
    let dir = tempfile::tempdir().unwrap();
    let (reg, mut ctx) = start_with(dir.path(), SUPPLY, SIMPLE_SDC);
    let nets = dir.path().join("nets.tsv");
    let pw = run(
        &reg,
        "power.report",
        &mut ctx,
        json!({"nets_out": nets.display().to_string()}),
    )
    .unwrap();
    let t = std::fs::read_to_string(&nets).unwrap();
    assert!(t.lines().any(|l| l == "VDD\t0\t1\tconstant"), "{t}");
    assert!(t.lines().any(|l| l == "VSS\t0\t0\tconstant"), "{t}");
    assert!(
        t.lines()
            .any(|l| l.starts_with("n1\t") && l.ends_with("\tpropagated")),
        "{t}"
    );
    let (d, _) = events(&mut ctx);
    let get = |c: &str| {
        d.iter()
            .find(|d| d.code().as_str() == c)
            .map(|d| d.message.clone())
    };
    assert_eq!(
        get("PWR0065").unwrap(),
        "2 supply nets (a supply pin of a cell, no signal pin) are constants with density 0 \
         and no switching power; the first: VDD, VSS"
    );
    // They are not nets that took the default activity.
    assert!(
        get("PWR0001").is_none_or(|m| !m.contains("VDD")),
        "{:?}",
        get("PWR0001")
    );
    let constant = pw["activity_share"]["constant"].as_f64().unwrap();
    assert!((constant - 2.0 / 6.0).abs() < 1e-12, "{constant}");
    // The same netlist with no supply connection has the same power.
    let dir2 = tempfile::tempdir().unwrap();
    let (reg2, mut ctx2) = start_with(dir2.path(), SUPPLY_OFF, SIMPLE_SDC);
    let pw2 = run(&reg2, "power.report", &mut ctx2, json!({})).unwrap();
    assert_eq!(pw["scenarios"], pw2["scenarios"]);
    assert!(
        pw["scenarios"][0]["total"]["switching_nw"]
            .as_f64()
            .unwrap()
            > 0.0
    );
    // The match: they need no entry and are not in the share.
    let text = file(&format!(
        "(NET {} {} {} {})",
        e("n1", 100),
        e("a", 60),
        e("q", 40),
        e("clk", 2000)
    ));
    let out = read_saif(&reg, &mut ctx, dir.path(), &text, "top", &json!({})).unwrap();
    assert_eq!(out["nets"]["total"], 6);
    assert_eq!(out["nets"]["annotated"], 4);
    assert_eq!(count(&out["nets"]["supply"]), 2);
    assert_eq!(names(&out["nets"]["supply"]), ["VDD", "VSS"]);
    assert_eq!(count(&out["nets"]["no_entry"]), 0);
    assert_eq!(out["annotated_net_share"], 1.0);
    assert_eq!(out["annotated_pin_share"], 1.0);
    let m = note(&mut ctx, "PWR0064").unwrap();
    assert!(m.starts_with("2 of 6 nets are supply nets"), "{m}");
    assert!(m.ends_with("the first: VDD, VSS"), "{m}");
    let mm = match_of(&ctx, dir.path(), &text, "top");
    assert!(mm.report.adds_up());
    // A measured value on a supply net wins: the net is annotated, not a supply net.
    let text = file(&format!("(NET {} {})", e("n1", 100), e("VDD", 7)));
    let out = read_saif(&reg, &mut ctx, dir.path(), &text, "top", &json!({})).unwrap();
    assert_eq!(names(&out["nets"]["supply"]), ["VSS"]);
    assert_eq!(out["nets"]["annotated"], 2);
}

/// The pin `port` of the instance `inst`.
fn pin_of(d: &sc_db::Design, inst: &str, port: &str) -> sc_core::id::PinId {
    let p = (0..d.pins.len())
        .find(|&p| {
            d.insts.is_alive(*d.pins.inst.get(p))
                && **d
                    .names
                    .get(d.insts.name.get(d.pins.inst.get(p).raw()).raw())
                    == *inst
                && **d.names.get(d.pins.port.get(p).raw()) == *port
        })
        .unwrap();
    sc_core::id::PinId::new(p)
}

fn net_of(d: &sc_db::Design, name: &str) -> sc_core::id::NetId {
    let i = (0..d.nets.len())
        .find(|&i| sc_power::annotation::net_name(d, i).as_deref() == Some(name))
        .unwrap();
    sc_core::id::NetId::new(i)
}

fn fingerprint_of(d: &sc_db::Design) -> String {
    sc_power::annotation::fingerprint(d, &sc_power::annotation::DesignNets::of(d).unwrap())
}

#[test]
fn the_fingerprint_does_not_depend_on_threads_and_survives_a_checkpoint() {
    let dir = tempfile::tempdir().unwrap();
    let (reg, mut ctx) = start(dir.path());
    let file = write(dir.path(), "full.saif", &full_saif());
    // Read at 1 thread, report at 8: the netlist is the one of the read.
    sc_kernel::run_at(1, || {
        run(
            &reg,
            "io.read_saif",
            &mut ctx,
            json!({"path": file, "scope": "tb/top"}),
        )
    })
    .unwrap()
    .unwrap();
    let pw = sc_kernel::run_at(8, || run(&reg, "power.report", &mut ctx, json!({})))
        .unwrap()
        .unwrap();
    assert_eq!(pw["annotation"]["netlist_changed"], false);
    let d = ctx.db.snapshot().design;
    let one = sc_kernel::run_at(1, || fingerprint_of(&d)).unwrap();
    let eight = sc_kernel::run_at(8, || fingerprint_of(&d)).unwrap();
    assert_eq!(one, eight);
    assert_eq!(one.len(), 32);
    // After a checkpoint: the loaded design has the stored fingerprint, and the annotation
    // applied to it says the netlist did not change.
    let cp = dir.path().join("fp.sccp");
    sc_db::checkpoint::write(
        &ctx.db,
        sc_db::checkpoint::CheckpointHash::root(b"t"),
        "test",
        sc_api::fact::FactSet::new(),
        &cp,
    )
    .unwrap();
    let (db, _) =
        sc_db::checkpoint::read(&cp, dir.path(), &crate::sections::section_registry()).unwrap();
    let loaded = db.snapshot().design;
    assert_eq!(fingerprint_of(&loaded), one);
    let ann = loaded
        .ext::<sc_power::Annotation>(&sc_power::ACTIVITY)
        .unwrap();
    assert_eq!(ann.fingerprint(), one);
    let nets = sc_power::annotation::DesignNets::of(&loaded).unwrap();
    assert!(ann.apply(&loaded, &nets).changed.is_none());
}

#[test]
fn a_moved_pin_and_a_swapped_master_change_the_fingerprint_with_every_count_the_same() {
    let dir = tempfile::tempdir().unwrap();
    let (reg, mut ctx) = start(dir.path());
    let file = write(dir.path(), "full.saif", &full_saif());
    run(
        &reg,
        "io.read_saif",
        &mut ctx,
        json!({"path": file, "scope": "tb/top"}),
    )
    .unwrap();
    let before = fingerprint_of(&ctx.db.snapshot().design);
    // The input of `ux0` moves from `n3` to `n2`: the same nets, the same pins, the same names.
    let snap = ctx.db.snapshot();
    let pin = pin_of(&snap.design, "ux0", "A");
    let n2 = net_of(&snap.design, "n2");
    let (nets_then, pins_then) = (snap.design.nets.len(), snap.design.pins.len());
    drop(snap);
    let mut t = ctx.db.begin();
    t.connect(pin, Some(n2)).unwrap();
    let _ = t.commit("move");
    let snap = ctx.db.snapshot();
    assert_eq!(
        (snap.design.nets.len(), snap.design.pins.len()),
        (nets_then, pins_then)
    );
    let moved = fingerprint_of(&snap.design);
    assert_ne!(moved, before);
    drop(snap);
    let pw = run(&reg, "power.report", &mut ctx, json!({})).unwrap();
    assert_eq!(pw["annotation"]["netlist_changed"], true);
    assert_eq!(pw["annotation"]["stale"], 0);
    let m = note(&mut ctx, "PWR0061").unwrap();
    assert!(
        m.contains(
            "it had 13 nets and has 13, and 0 names of the annotation are not nets any more"
        ),
        "{m}"
    );
    // Move it back: the fingerprint is the one of the read again.
    let n3 = net_of(&ctx.db.snapshot().design, "n3");
    let mut t = ctx.db.begin();
    t.connect(pin, Some(n3)).unwrap();
    let _ = t.commit("back");
    assert_eq!(fingerprint_of(&ctx.db.snapshot().design), before);
    // A swap of the master of `u3` (`inv_1` to `inv_2`, the same pins and nets) changes it.
    let snap = ctx.db.snapshot();
    let libs = snap.design.libs.as_deref().unwrap();
    let inv2 = (0..libs.cell_count())
        .map(sc_core::id::LibCellId::new)
        .find(|&c| libs.master(c).name == "sky130_fd_sc_hd__inv_2")
        .unwrap();
    let u3 = (0..snap.design.insts.len())
        .map(sc_core::id::InstId::new)
        .find(|&i| {
            **snap
                .design
                .names
                .get(snap.design.insts.name.get(i.raw()).raw())
                == *"u3"
        })
        .unwrap();
    drop(snap);
    let mut t = ctx.db.begin();
    t.set_master(u3, sc_db::MasterRef::LibCell(inv2)).unwrap();
    let _ = t.commit("swap");
    assert_ne!(fingerprint_of(&ctx.db.snapshot().design), before);
    let pw = run(&reg, "power.report", &mut ctx, json!({})).unwrap();
    assert_eq!(pw["annotation"]["netlist_changed"], true);
}

#[test]
fn three_annotated_nets_of_one_flat_net_are_counted_once_and_the_higher_id_gives_the_value() {
    let dir = tempfile::tempdir().unwrap();
    let nest = "module inner (i);
  input i;
  wire w;
  sky130_fd_sc_hd__inv_1 g (.A(i), .Y(w));
endmodule
module mid (i);
  input i;
  inner ui (.i(i));
endmodule
module top (clk, a, q);
  input clk;
  input a;
  output q;
  wire n1;
  sky130_fd_sc_hd__inv_1 u1 (.A(a), .Y(n1));
  mid um (.i(n1));
  sky130_fd_sc_hd__dfxtp_1 uf (.CLK(clk), .D(n1), .Q(q));
endmodule
";
    let (reg, mut ctx) = start_with(dir.path(), nest, SIMPLE_SDC);
    // `n1`, `um/i` and `um/ui/i` are one flat net; the values go 0.1, 0.5, 0.1 in the order of
    // the net IDs (the deepest module first): two pairs differ, the flat net is one.
    let text = file(&format!(
        "(NET {} {} {} {})
 (INSTANCE um (NET {}) (INSTANCE ui (NET {})))",
        e("n1", 100),
        e("a", 60),
        e("q", 40),
        e("clk", 2000),
        e("i", 500),
        e("i", 100),
    ));
    read_saif(&reg, &mut ctx, dir.path(), &text, "top", &json!({})).unwrap();
    assert!(higher_id(&ctx, "um/i", "um/ui/i"));
    assert!(higher_id(&ctx, "n1", "um/i"));
    let nets = dir.path().join("nets.tsv");
    run(
        &reg,
        "power.report",
        &mut ctx,
        json!({"nets_out": nets.display().to_string()}),
    )
    .unwrap();
    let m = note(&mut ctx, "PWR0063").unwrap();
    assert!(
        m.starts_with("1 flat nets are joined from annotated nets of different values"),
        "{m}"
    );
    // The flat net takes the value of `n1`, the highest ID: 0.1, not the 0.5 in the middle.
    let t = std::fs::read_to_string(nets).unwrap();
    assert!(t.lines().any(|l| l == "n1\t0.1\t0.5\tannotated"), "{t}");
}
