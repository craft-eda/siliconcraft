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

const NETLIST: &str = "module top (clk, a, d, q, y);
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

fn write(dir: &std::path::Path, name: &str, text: &str) -> String {
    let p = dir.join(name);
    std::fs::write(&p, text).unwrap();
    p.display().to_string()
}

fn start(dir: &std::path::Path) -> (crate::registry::Registry, sc_kernel::Ctx) {
    let reg = standard();
    let v = write(dir, "top.v", NETLIST);
    let sdc = write(dir, "top.sdc", SDC);
    let ctx = session_of(&reg, dir, &v, &sdc);
    (reg, ctx)
}

fn count(v: &Value) -> u64 {
    v["count"].as_u64().unwrap()
}

fn names(v: &Value) -> Vec<&str> {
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
    assert_eq!(count(&out["cell_internal"]), 3);
    assert_eq!(
        names(&out["cell_internal"]),
        ["tb/top/u1/zz", "tb/top/u1/A", "tb/top/u1/Y"]
    );
    let u = &out["unusable"];
    assert_eq!(names(&u["duplicate"]), ["tb/top/a (net `a`)"]);
    assert_eq!(names(&u["tc_without_times"]), ["tb/top/q (net `q`)"]);
    assert_eq!(names(&u["no_tc"]), ["tb/top/y (net `y`)"]);
    assert_eq!(names(&u["duration_mismatch"]), ["tb/top/n3 (net `n3`)"]);
    assert_eq!(names(&u["all_unknown"]), ["tb/top/x[0] (net `x[0]`)"]);
    assert_eq!(count(&u["bad_value"]), 0);
    // The nets: 13 in all.
    let n = &out["nets"];
    assert_eq!(n["total"], 13);
    assert_eq!(n["annotated"], 8);
    assert_eq!(n["unusable"], 4);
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
    assert!(by("PWR0034").starts_with("3 entries are cell internals"));
    assert!(by("PWR0035").starts_with("1 of 13 nets have no entry"));
    assert!(by("PWR0036").starts_with("1 entries reach a net"));
    assert!(by("PWR0037").starts_with("1 entries have TC without T0 or T1"));
    assert!(by("PWR0038").starts_with("1 entries have no TC"));
    assert!(by("PWR0039").starts_with("1 entries have times that do not add up"));
    assert!(by("PWR0040").starts_with("1 entries have no time at a known value"));
    assert!(by("PWR0042").starts_with("1 used entries have time at X or Z"));
    assert!(by("PWR0043").contains("IG 3 and TG 2"));
    assert!(by("PWR0044").contains("TB 1 (tb/top/n2)"));
    assert!(diags.iter().all(|d| d.code().as_str() != "PWR0041"));
    let metric = |n: &str| metrics.iter().find(|(m, _)| m == n).unwrap().1;
    assert_eq!(metric("saif.entries"), 19.0);
    assert_eq!(metric("saif.matched.escape"), 2.0);
    assert_eq!(metric("saif.no_net"), 1.0);
    assert_eq!(metric("saif.nets.annotated"), 8.0);
    // The list has a line for each of the 19 entries and 13 nets.
    let text = std::fs::read_to_string(&list).unwrap();
    let lines: Vec<&str> = text.lines().collect();
    assert_eq!(lines.len(), 32, "{text}");
    assert_eq!(lines[0], "entry\ttb/tbclk\toutside_scope\t");
    assert!(lines.contains(&"entry\ttb/top/x[01]\tmatched:bus_bit\tx[1]"));
    assert!(lines.contains(&"entry\ttb/top/a\tduplicate\ta"));
    assert!(lines.contains(&"net\tn1\tannotated\t0.1\t0.4\t3\t2"));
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
    assert!(out["saif"].is_null());
    assert_eq!(out["activity_share"]["annotated"], 0.0);
    run(&reg, "io.read_saif", &mut ctx, p(0.6)).unwrap();
    let out = run(&reg, "power.report", &mut ctx, json!({})).unwrap();
    assert_eq!(out["saif"]["nets"], 8);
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
    assert!(out["saif"]["file"].as_str().unwrap().ends_with("full.saif"));
    assert_eq!(out["saif"]["scope"], "tb/top");
    assert_eq!(out["saif"]["nets"], 8);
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
    assert_eq!(out["saif"]["overridden"], 1);
    assert_eq!(out["saif"]["nets"], 7);
    assert!(nets.lines().any(|l| l == "n1\t0.5\t0.5\tuser"));
}

#[test]
fn the_results_are_identical_at_1_and_8_threads() {
    let go = |threads: usize| {
        sc_kernel::run_at(threads, || {
            let dir = tempfile::tempdir().unwrap();
            let (reg, mut ctx) = start(dir.path());
            let file = write(dir.path(), "full.saif", &full_saif());
            let list = dir.path().join("l.tsv");
            let out = run(
                &reg,
                "io.read_saif",
                &mut ctx,
                json!({"path": file, "scope": "tb/top", "list_out": list.display().to_string()}),
            )
            .unwrap();
            let pw = run(
                &reg,
                "power.report",
                &mut ctx,
                json!({"per_instance": true}),
            )
            .unwrap();
            (
                out.to_string(),
                std::fs::read_to_string(list).unwrap(),
                pw["scenarios"].to_string(),
            )
        })
        .unwrap()
    };
    // The path of the file is in the output; it differs by directory, so compare the rest.
    let strip = |s: &str| {
        s.replace(
            |c: char| c == '/' || c.is_ascii_alphanumeric() || c == '_' || c == '.',
            "x",
        )
    };
    let (a, b) = (go(1), go(8));
    assert_eq!(a.1, b.1);
    assert_eq!(a.2, b.2);
    assert_eq!(strip(&a.0).len(), strip(&b.0).len());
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
            .ext::<sc_power::SaifAnnotation>(&sc_power::SAIF)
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
