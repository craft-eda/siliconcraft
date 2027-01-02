//! Tests of `io.read_waveform` and of the one annotation of a design.
//!
//! The netlist is the one of `saif_tests`. The traces are written by hand; every number is
//! checked against the hand value (the time at each value and the toggles of a net follow from
//! the changes written below).

#![allow(
    clippy::unwrap_used,
    clippy::too_many_lines,
    clippy::similar_names,
    reason = "test code"
)]

use serde_json::{Value, json};

use super::saif_tests::{NETLIST, count, names, note, start, write};
use crate::timing::tests::{events, run};

/// A trace of the netlist, 1000 ns long, with every class of the match once or more; 19 signal
/// bits and 13 nets.
///
/// Under `tb/top`: `n1` has 4 toggles and 400 ns at 1; `n2` goes 0, 1, X, 0 (2 toggles, the
/// second across X, 100 ns at X); `\d[0] ` is 1 all the time; `\d[01] ` is a bus bit with a
/// zero in its index; `x` is a vector with one toggle in each bit; `\esc.name ` goes 0, Z, 0
/// (an excursion, no toggle); `a` and `clk` are one signal (one identifier); `q` is X all the
/// time; `y` never has a value; `rr` is a real; `u1` is a cell of the netlist.
const VCD: &str = "$timescale 1 ns $end
$scope module tb $end
$var wire 1 ! tbclk $end
$scope module top $end
$var wire 1 \" n1 $end
$var wire 1 # n2 $end
$var wire 1 % \\esc.name  $end
$var wire 1 & \\d[0]  $end
$var wire 1 ' \\d[01]  $end
$var wire 2 ( x [1:0] $end
$var wire 1 ) ghost $end
$var wire 1 * q $end
$var wire 1 + y $end
$var wire 1 , a $end
$var wire 1 , clk $end
$var real 64 - rr $end
$var wire 1 . \\blk/n9  $end
$scope module u1 $end
$var wire 1 / A $end
$var wire 1 0 Y $end
$var wire 1 1 zz $end
$upscope $end
$upscope $end
$scope module other $end
$var wire 1 2 n1 $end
$upscope $end
$upscope $end
$enddefinitions $end
#0
$dumpvars
0!
0\"
0#
0%
1&
0'
b01 (
0)
x*
0,
r0 -
1.
0/
00
01
02
$end
#100
1#
#250
1'
#300
1\"
#400
z%
#500
0\"
x#
b10 (
1,
#600
0#
0%
#700
1\"
#900
0\"
#1000
";

pub(super) fn trace() -> String {
    VCD.to_owned()
}

fn read(
    reg: &crate::registry::Registry,
    ctx: &mut craft_kernel::Ctx,
    file: &str,
    extra: &Value,
) -> Result<Value, craft_api::diag::Diagnostic> {
    let mut p = json!({"path": file, "scope": "tb/top"});
    for (k, v) in extra.as_object().unwrap() {
        p[k] = v.clone();
    }
    run(reg, "io.read_waveform", ctx, p)
}

#[test]
fn every_signal_bit_and_net_ends_in_one_class() {
    let _ = NETLIST;
    let dir = tempfile::tempdir().unwrap();
    let (reg, mut ctx) = start(dir.path());
    let file = write(dir.path(), "full.vcd", &trace());
    let list = dir.path().join("list.tsv");
    let out = read(
        &reg,
        &mut ctx,
        &file,
        &json!({"list_out": list.display().to_string()}),
    )
    .unwrap();
    assert_eq!(out["format"], "vcd");
    assert_eq!(
        out["window"],
        json!({"begin": 0, "end": 1000, "tick_fs": 1_000_000, "duration_ns": 1000.0})
    );
    // 16 bits under the scope that the activity counts, 2 outside and 1 real.
    assert_eq!(out["entries"], 19);
    let m = &out["matched"];
    assert_eq!(m["total"], 10);
    assert_eq!(count(&m["name"]), 6);
    assert_eq!(
        names(&m["name"]),
        [
            "tb.top.n1 as `n1`",
            "tb.top.n2 as `n2`",
            "tb.top.x[0] as `x[0]`",
            "tb.top.x[1] as `x[1]`",
            "tb.top.a as `a`",
        ]
    );
    assert_eq!(count(&m["escape"]), 3);
    assert_eq!(
        names(&m["escape"]),
        [
            "tb.top.\\esc.name as `esc.name`",
            "tb.top.\\d[0] as `d[0]`",
            "tb.top.\\blk/n9 as `blk/n9`"
        ]
    );
    assert_eq!(names(&m["bus_bit"]), ["tb.top.\\d[01] as `d[1]`"]);
    assert_eq!(count(&m["flat"]), 0);
    assert_eq!(count(&m["driver_pin"]), 0);
    assert_eq!(names(&out["outside_scope"]), ["tb.tbclk", "tb.other.n1"]);
    assert_eq!(out["outside_scope"]["count"], 2);
    assert_eq!(names(&out["uncounted_kind"]), ["tb.top.rr"]);
    assert_eq!(names(&out["no_net"]), ["tb.top.ghost"]);
    assert_eq!(names(&out["cell_internal"]), ["tb.top.u1.zz"]);
    assert_eq!(names(&out["input_pin"]), ["tb.top.u1.A"]);
    assert_eq!(count(&out["pin_no_net"]), 0);
    let u = &out["unusable"];
    assert_eq!(
        names(&u["duplicate"]),
        ["tb.top.u1.Y (net `n1`, density 0 against 0.004)"]
    );
    assert_eq!(names(&u["all_unknown"]), ["tb.top.q (net `q`)"]);
    assert_eq!(names(&u["unobserved"]), ["tb.top.y (net `y`)"]);
    let n = &out["nets"];
    assert_eq!(n["total"], 13);
    assert_eq!(n["annotated"], 10);
    assert_eq!(count(&n["unusable"]), 2);
    assert_eq!(names(&n["no_entry"]), ["n3"]);
    // Time at X or Z, the excursion and the aliases, by hand.
    assert_eq!(
        names(&out["unknown_time"]),
        ["tb.top.n2", "tb.top.\\esc.name"]
    );
    assert_eq!(names(&out["excursions"]), ["tb.top.\\esc.name"]);
    assert_eq!(out["exc_total"], 1.0);
    assert_eq!(names(&out["aliased"]), ["tb.top.a", "tb.top.clk"]);
    assert_eq!(names(&out["multi_bit"]), ["tb.top.x[0]", "tb.top.x[1]"]);
    assert_eq!(out["txz_total_ns"], 300.0);
    // Every code is raised once with its count.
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
        by("PWR0066").starts_with("10 signal bits are matched to nets, by rule: name 6 ("),
        "{}",
        by("PWR0066")
    );
    assert!(by("PWR0067").starts_with("2 signal bits are not under the scope and are left out"));
    assert!(by("PWR0068").starts_with("1 signal bits have no net of the netlist"));
    assert!(by("PWR0069").starts_with("1 signal bits are inside a cell of the netlist"));
    assert!(by("PWR0070").starts_with("1 signal bits name an input pin"));
    assert!(
        by("PWR0072").starts_with("1 signal bits reach a net that an earlier usable entry owns")
    );
    assert!(by("PWR0074").starts_with("1 signal bits have no time at a known value"));
    assert!(by("PWR0075").starts_with("1 signal bits have no value in the window"));
    assert!(by("PWR0076").starts_with("1 signal bits are signals of a kind"));
    assert!(by("PWR0077").starts_with("1 of 13 nets have no signal in the trace"));
    assert!(
        by("PWR0081").starts_with("2 used signal bits have time at X or Z or with no value"),
        "{}",
        by("PWR0081")
    );
    assert!(by("PWR0081").contains("(300.000000 ns in all)"));
    assert!(by("PWR0082").starts_with("1 used signal bits have excursions"));
    assert!(
        by("PWR0083").starts_with("2 used signal bits are names of a signal that has other names")
    );
    assert!(by("PWR0084").starts_with("2 used signal bits are bits of a vector signal"));
    // The reader's note that counts the real signal is left out: the class `uncounted_kind`
    // counts it with its name, once.
    assert!(
        diags.iter().all(|d| d.code().as_str() != "WAV0108"),
        "the note of the reader is counted twice"
    );
    for code in [
        "PWR0031", "PWR0032", "PWR0033", "PWR0035", "PWR0042", "PWR0043",
    ] {
        assert!(
            diags.iter().all(|d| d.code().as_str() != code),
            "{code} is a SAIF code"
        );
    }
    let metric = |n: &str| metrics.iter().find(|(m, _)| m == n).unwrap().1;
    assert_eq!(metric("waveform.entries"), 19.0);
    assert_eq!(metric("waveform.matched.escape"), 3.0);
    assert_eq!(metric("waveform.uncounted_kind"), 1.0);
    assert_eq!(metric("waveform.unobserved"), 1.0);
    assert_eq!(metric("waveform.nets.annotated"), 10.0);
    // A trace has no ports, no divider and no times that do not add up: no metric for them.
    for gone in [
        "waveform.matched.divider",
        "waveform.matched.port",
        "waveform.tc_without_times",
        "waveform.no_tc",
        "waveform.duration_mismatch",
        "waveform.bad_value",
    ] {
        assert!(metrics.iter().all(|(m, _)| m != gone), "{gone}");
    }
    // One line for each of the 19 signal bits and 13 nets.
    let text = std::fs::read_to_string(&list).unwrap();
    let lines: Vec<&str> = text.lines().collect();
    assert_eq!(lines.len(), 32, "{text}");
    assert!(lines.contains(&"entry\ttb.tbclk\toutside_scope\t"));
    assert!(lines.contains(&"entry\ttb.top.rr\tuncounted_kind\t"));
    assert!(lines.contains(&"entry\ttb.top.\\d[01]\tmatched:bus_bit\td[1]"));
    assert!(lines.contains(&"entry\ttb.top.y\tunobserved\ty"));
    // n1: 4 toggles in 1000 ns, 400 ns at 1.
    assert!(lines.contains(&"net\tn1\tannotated\t0.004\t0.4\t0\t0\t0\t0"));
    // n2: two toggles (the second across X), 400 of 900 known ns at 1, 100 ns at X.
    assert!(lines.contains(&"net\tn2\tannotated\t0.002\t0.4444444444444444\t0\t0\t100\t0"));
    // esc.name: no toggle, 200 ns at Z, one excursion.
    assert!(lines.contains(&"net\tesc.name\tannotated\t0\t0\t0\t0\t200\t1"));
    assert!(lines.contains(&"net\tn3\tno_entry"));
    assert!(lines.contains(&"net\tq\tunusable"));
}

#[test]
fn the_window_bounds_the_counts() {
    let dir = tempfile::tempdir().unwrap();
    let (reg, mut ctx) = start(dir.path());
    let file = write(dir.path(), "full.vcd", &trace());
    let list = dir.path().join("list.tsv");
    let out = read(
        &reg,
        &mut ctx,
        &file,
        &json!({"begin": 200, "end": 800, "list_out": list.display().to_string()}),
    )
    .unwrap();
    assert_eq!(
        out["window"],
        json!({"begin": 200, "end": 800, "tick_fs": 1_000_000, "duration_ns": 600.0})
    );
    // n1 is 0 at 200; it changes at 300, 500 and 700: 3 toggles, 300 of 600 ns at 1.
    let text = std::fs::read_to_string(&list).unwrap();
    assert!(
        text.lines()
            .any(|l| l == "net\tn1\tannotated\t0.005\t0.5\t0\t0\t0\t0"),
        "{text}"
    );
    // A change at the begin is no toggle (the value is the one at the begin), a change at the end
    // is: `\d[01] ` changes at 250.
    let out = read(&reg, &mut ctx, &file, &json!({"begin": 250, "end": 300})).unwrap();
    assert_eq!(out["window"]["duration_ns"], 50.0);
    let (_, _) = events(&mut ctx);
    let list = dir.path().join("list2.tsv");
    read(
        &reg,
        &mut ctx,
        &file,
        &json!({"begin": 250, "end": 300, "list_out": list.display().to_string()}),
    )
    .unwrap();
    let text = std::fs::read_to_string(&list).unwrap();
    // `n1` changes at 300, the end: one toggle, and no time at 1 after it.
    assert!(
        text.lines()
            .any(|l| l == "net\tn1\tannotated\t0.02\t0\t0\t0\t0\t0"),
        "{text}"
    );
    // `\d[01] ` changes at 250, the begin: no toggle.
    assert!(
        text.lines()
            .any(|l| l == "net\td[1]\tannotated\t0\t1\t0\t0\t0\t0"),
        "{text}"
    );
}

#[test]
fn a_window_the_trace_does_not_cover_gives_no_activity() {
    let dir = tempfile::tempdir().unwrap();
    let (reg, mut ctx) = start(dir.path());
    let file = write(dir.path(), "full.vcd", &trace());
    // A window that begins at or after the end of the trace has no length. A window before the
    // first value (`PWR0075` for every bit, then `PWR0085`) is in `wave_code_tests`.
    let e = read(&reg, &mut ctx, &file, &json!({"begin": 1500, "end": 2000})).unwrap_err();
    assert_eq!(e.code().as_str(), "PWR0089");
    let e = read(&reg, &mut ctx, &file, &json!({"begin": 500, "end": 500})).unwrap_err();
    assert_eq!(e.code().as_str(), "PWR0089");
    let e = read(&reg, &mut ctx, &file, &json!({"begin": 600, "end": 500})).unwrap_err();
    assert_eq!(e.code().as_str(), "WAV0113");
    // Nothing was stored.
    let out = run(&reg, "power.report", &mut ctx, json!({})).unwrap();
    assert!(out["annotation"].is_null());
}

#[test]
fn a_scope_that_is_not_there_or_holds_no_vector_is_an_error() {
    let dir = tempfile::tempdir().unwrap();
    let (reg, mut ctx) = start(dir.path());
    let file = write(dir.path(), "full.vcd", &trace());
    let e = run(
        &reg,
        "io.read_waveform",
        &mut ctx,
        json!({"path": file, "scope": "tb/nothing"}),
    )
    .unwrap_err();
    assert_eq!(e.code().as_str(), "WAV0117");
    let real = write(
        dir.path(),
        "real.vcd",
        "$timescale 1 ns $end\n$scope module top $end\n$var real 64 ! r $end\n$upscope $end\n$enddefinitions $end\n#0\nr1 !\n#10\n",
    );
    let e = run(
        &reg,
        "io.read_waveform",
        &mut ctx,
        json!({"path": real, "scope": "top"}),
    )
    .unwrap_err();
    assert_eq!(e.code().as_str(), "PWR0088");
    assert!(
        e.message.contains("1 signals of other kinds"),
        "{}",
        e.message
    );
    let e = run(
        &reg,
        "io.read_waveform",
        &mut ctx,
        json!({"path": file, "scope": "tb/top", "min_annotated_share": 1.5}),
    )
    .unwrap_err();
    assert_eq!(e.code().as_str(), "PWR0093");
    let e = run(
        &reg,
        "io.read_waveform",
        &mut ctx,
        json!({"path": file, "scope": "tb/top", "min_annotated_share": 0.9}),
    )
    .unwrap_err();
    assert_eq!(e.code().as_str(), "PWR0086");
    assert_eq!(
        e.message,
        "10 of 13 nets (76.9 percent) are annotated, below the minimum of 90.0 percent"
    );
    // A file that is no trace.
    let junk = write(dir.path(), "junk.vcd", "not a trace\n");
    assert!(
        run(
            &reg,
            "io.read_waveform",
            &mut ctx,
            json!({"path": junk, "scope": "tb"})
        )
        .is_err()
    );
}

#[test]
fn a_second_read_replaces_the_first_and_says_so() {
    let dir = tempfile::tempdir().unwrap();
    let (reg, mut ctx) = start(dir.path());
    let file = write(dir.path(), "full.vcd", &trace());
    read(&reg, &mut ctx, &file, &json!({})).unwrap();
    assert!(
        note(&mut ctx, "PWR0098").is_none(),
        "the first read replaces nothing"
    );
    let out = run(&reg, "power.report", &mut ctx, json!({})).unwrap();
    assert_eq!(out["annotation"]["kind"], "waveform");
    assert_eq!(out["annotation"]["nets"], 10);
    assert!(
        out["annotation"]["file"]
            .as_str()
            .unwrap()
            .ends_with("full.vcd")
    );
    let _ = events(&mut ctx);
    // A SAIF file replaces the waveform: the note names the replaced file and its kind.
    let saif = write(
        dir.path(),
        "one.saif",
        "(SAIFILE\n(SAIFVERSION \"2.0\")\n(DIRECTION \"backward\")\n(DESIGN \"top\")\n(DIVIDER /)\n(TIMESCALE 1 ns)\n(DURATION 1000)\n(INSTANCE top (NET (n1 (T0 600) (T1 400) (TC 4))))\n)\n",
    );
    run(
        &reg,
        "io.read_saif",
        &mut ctx,
        json!({"path": saif, "scope": "top"}),
    )
    .unwrap();
    let m = note(&mut ctx, "PWR0098").unwrap();
    assert!(
        m.starts_with(&format!(
            "the activity of {file} (a waveform read at the scope `tb/top`)"
        )),
        "{m}"
    );
    assert!(m.ends_with(&format!("is replaced by the activity of {saif} (a SAIF read); a design holds one activity annotation")), "{m}");
    let out = run(&reg, "power.report", &mut ctx, json!({})).unwrap();
    assert_eq!(out["annotation"]["kind"], "saif");
    assert_eq!(out["annotation"]["nets"], 1);
    // And the waveform replaces the SAIF file.
    read(&reg, &mut ctx, &file, &json!({})).unwrap();
    let m = note(&mut ctx, "PWR0098").unwrap();
    assert!(
        m.starts_with(&format!(
            "the activity of {saif} (a SAIF read at the scope `top`)"
        )),
        "{m}"
    );
    // A failed read replaces nothing and says nothing.
    let _ = events(&mut ctx);
    assert!(read(&reg, &mut ctx, &file, &json!({"min_annotated_share": 0.99})).is_err());
    assert!(note(&mut ctx, "PWR0098").is_none());
    let out = run(&reg, "power.report", &mut ctx, json!({})).unwrap();
    assert_eq!(out["annotation"]["kind"], "waveform");
}

/// One simulation as a SAIF file and as a VCD: `n1` has 4 toggles and 400 ns at 1, `n2` has 2
/// and 500 ns at 1, `a` has 1 and 500 ns at 1, `d[1]` has none and is 1 all the time.
fn same_simulation() -> (String, String) {
    let saif = "(SAIFILE\n(SAIFVERSION \"2.0\")\n(DIRECTION \"backward\")\n(DESIGN \"top\")\n\
                (DIVIDER /)\n(TIMESCALE 1 ns)\n(DURATION 1000)\n\
                (INSTANCE top (NET\n\
                (n1 (T0 600) (T1 400) (TC 4))\n\
                (n2 (T0 500) (T1 500) (TC 2))\n\
                (a (T0 500) (T1 500) (TC 1))\n\
                (d[0] (T0 1000) (T1 0) (TC 0))\n\
                (d[1] (T0 0) (T1 1000) (TC 0))))\n)\n"
        .to_owned();
    let vcd = "$timescale 1 ns $end\n$scope module top $end\n\
               $var wire 1 ! n1 $end\n$var wire 1 \" n2 $end\n$var wire 1 # a $end\n\
               $var wire 2 $ d [1:0] $end\n$upscope $end\n$enddefinitions $end\n\
               #0\n$dumpvars\n0!\n0\"\n0#\nb10 $\n$end\n\
               #200\n1\"\n#300\n1!\n#500\n0!\n1#\n#700\n1!\n0\"\n#900\n0!\n#1000\n"
        .to_owned();
    (saif, vcd)
}

#[test]
fn a_saif_file_and_a_vcd_of_the_same_simulation_give_the_same_annotation() {
    let dir = tempfile::tempdir().unwrap();
    let (saif_text, vcd_text) = same_simulation();
    let saif = write(dir.path(), "s.saif", &saif_text);
    let vcd = write(dir.path(), "s.vcd", &vcd_text);
    let mut rows = Vec::new();
    let mut powers = Vec::new();
    let mut nets = Vec::new();
    for (cmd, file, scope) in [
        ("io.read_saif", &saif, "top"),
        ("io.read_waveform", &vcd, "top"),
    ] {
        let (reg, mut ctx) = start(dir.path());
        let list = dir.path().join(format!("{cmd}.tsv"));
        run(
            &reg,
            cmd,
            &mut ctx,
            json!({"path": file, "scope": scope, "list_out": list.display().to_string()}),
        )
        .unwrap();
        let text = std::fs::read_to_string(&list).unwrap();
        rows.push(
            text.lines()
                .filter(|l| l.starts_with("net\t"))
                // A waveform list adds the excursions, which a SAIF file has none of.
                .map(|l| {
                    if cmd == "io.read_waveform" && l.contains("\tannotated\t") {
                        assert!(l.ends_with("\t0"));
                        l.strip_suffix("\t0").unwrap().to_owned()
                    } else {
                        l.to_owned()
                    }
                })
                .collect::<Vec<_>>(),
        );
        let n = dir.path().join(format!("{cmd}.nets"));
        let out = run(
            &reg,
            "power.report",
            &mut ctx,
            json!({"nets_out": n.display().to_string()}),
        )
        .unwrap();
        nets.push(std::fs::read_to_string(&n).unwrap());
        powers.push(out["scenarios"].clone());
        let ann = ctx
            .db
            .snapshot()
            .design
            .ext::<sc_power::Annotation>(&sc_power::ACTIVITY)
            .map(|a| (a.len(), (0..a.len()).map(|i| a.row(i)).collect::<Vec<_>>()))
            .unwrap();
        assert_eq!(ann.0, 5);
        rows.push(vec![format!("{:?}", ann.1)]);
    }
    // The same list of nets (density, probability, glitches, X time), the same stored rows, the
    // same activity of every net and the same power.
    assert_eq!(rows[0], rows[2], "the list");
    assert_eq!(rows[1], rows[3], "the stored rows");
    assert_eq!(nets[0], nets[1], "the activity of the nets");
    assert_eq!(powers[0], powers[1], "the power");
    assert!(rows[0].contains(&"net\tn1\tannotated\t0.004\t0.4\t0\t0\t0".to_owned()));
    assert!(rows[0].contains(&"net\td[1]\tannotated\t0\t1\t0\t0\t0".to_owned()));
    // The activity sources: five annotated nets, the others propagated.
    assert!(nets[1].lines().any(|l| l == "n1\t0.004\t0.4\tannotated"));
}

#[test]
fn an_fst_file_gives_what_its_vcd_twin_gives() {
    // The same simulation of Icarus Verilog as a VCD and as an FST (`crates/craft-wave/tests/data`).
    let manifest = std::env::var_os("CARGO_MANIFEST_DIR").unwrap();
    let data = std::path::Path::new(&manifest).join("../craft-wave/tests/data");
    let dir = tempfile::tempdir().unwrap();
    let netlist = "module top (clk, a, u, cnt, sh, g, z);
  input clk;
  input a;
  input u;
  input [3:0] cnt;
  input [7:0] sh;
  output g;
  output z;
  sky130_fd_sc_hd__xor2_1 ug (.A(a), .B(clk), .X(g));
  sky130_fd_sc_hd__buf_1 uz (.A(cnt[0]), .X(z));
endmodule
";
    let sdc = "set_units -time ns -capacitance pF
create_clock -name clk -period 1 -waveform {0 0.5} [get_ports clk]
";
    let mut outs = Vec::new();
    let mut lists = Vec::new();
    let mut annotations = Vec::new();
    for name in ["sim.vcd", "sim.fst"] {
        let reg = crate::timing::tests::standard();
        let v = write(dir.path(), "top.v", netlist);
        let s = write(dir.path(), "top.sdc", sdc);
        let mut ctx = crate::timing::tests::session_of(&reg, dir.path(), &v, &s);
        let list = dir.path().join(format!("{name}.tsv"));
        let out = run(
            &reg,
            "io.read_waveform",
            &mut ctx,
            json!({
                "path": data.join(name).display().to_string(),
                "scope": "tb",
                "list_out": list.display().to_string(),
            }),
        )
        .unwrap();
        outs.push(out);
        lists.push(std::fs::read_to_string(&list).unwrap());
        let snap = ctx.db.snapshot();
        let a = snap
            .design
            .ext::<sc_power::Annotation>(&sc_power::ACTIVITY)
            .unwrap();
        annotations.push((0..a.len()).map(|i| a.row(i)).collect::<Vec<_>>());
    }
    assert_eq!(outs[0]["format"], "vcd");
    assert_eq!(outs[1]["format"], "fst");
    for o in &mut outs {
        o["path"] = Value::Null;
        o["format"] = Value::Null;
    }
    assert_eq!(outs[0], outs[1]);
    // The lists name the file in `entry` lines only through the scope, so they are equal.
    assert_eq!(lists[0], lists[1]);
    assert_eq!(annotations[0], annotations[1]);
    // 1 + 1 + 1 + 4 + 8 + 1 + 1 signal bits, every one matched or counted in a class; the
    // vector signals are multi-bit.
    assert_eq!(outs[0]["entries"], 17);
    assert_eq!(outs[0]["matched"]["total"], 17);
    assert_eq!(count(&outs[0]["multi_bit"]), 12);
    // `clk` is 0, 1, 0, ... with a period of 10 ns: 20 toggles in 100 ns.
    assert!(
        lists[0]
            .lines()
            .any(|l| l.starts_with("net\tclk\tannotated\t0.2\t0.5")),
        "{}",
        lists[0]
    );
}

#[test]
fn an_event_simulation_with_every_kind_of_signal_gives_the_same_result_as_vcd_and_as_fst() {
    // One simulation of `tests/data/waveform/classes_tb.v` by Icarus Verilog 13.0 as a VCD and as
    // an FST (see `crates/sc-app/AGENTS.md`): a signal outside the scope, a real, an escaped
    // name, two buses, a net that is X all the time, a cell with an input pin, an output pin that
    // shares the identifier of the net it drives and an internal name, and a dump off from 450
    // to 550 ns.
    let manifest = std::env::var_os("CARGO_MANIFEST_DIR").unwrap();
    let data = std::path::Path::new(&manifest).join("tests/data/waveform");
    let dir = tempfile::tempdir().unwrap();
    let mut outs = Vec::new();
    let mut lists = Vec::new();
    let mut annotations = Vec::new();
    let mut diag_codes = Vec::new();
    for name in ["classes.vcd", "classes.fst"] {
        let (reg, mut ctx) = start(dir.path());
        let list = dir.path().join(format!("{name}.tsv"));
        let out = run(
            &reg,
            "io.read_waveform",
            &mut ctx,
            json!({
                "path": data.join(name).display().to_string(),
                "scope": "tb/top",
                "list_out": list.display().to_string(),
            }),
        )
        .unwrap();
        outs.push(out);
        lists.push(std::fs::read_to_string(&list).unwrap());
        let (d, _) = events(&mut ctx);
        diag_codes.push(
            d.iter()
                .map(|d| format!("{} {}", d.code().as_str(), d.message))
                .collect::<Vec<_>>(),
        );
        let snap = ctx.db.snapshot();
        let a = snap
            .design
            .ext::<sc_power::Annotation>(&sc_power::ACTIVITY)
            .unwrap();
        annotations.push((0..a.len()).map(|i| a.row(i)).collect::<Vec<_>>());
    }
    assert_eq!(outs[0]["format"], "vcd");
    assert_eq!(outs[1]["format"], "fst");
    let out = outs[0].clone();
    for o in &mut outs {
        o["path"] = Value::Null;
        o["format"] = Value::Null;
    }
    assert_eq!(outs[0], outs[1]);
    assert_eq!(lists[0], lists[1]);
    assert_eq!(annotations[0], annotations[1]);
    // The notes are the same, except one that only an FST has: its hierarchy has attributes
    // (`WAV0149`) that a VCD has no form for.
    let fst_only: Vec<&String> = diag_codes[1]
        .iter()
        .filter(|d| !diag_codes[0].contains(d))
        .collect();
    assert_eq!(fst_only.len(), 1, "{fst_only:?}");
    assert!(fst_only[0].starts_with("WAV0149 "), "{fst_only:?}");
    assert!(diag_codes[0].iter().all(|d| diag_codes[1].contains(d)));
    // The classes, by hand from the testbench: 14 signal bits.
    assert_eq!(out["entries"], 14);
    assert_eq!(names(&out["outside_scope"]), ["tb.tbclk"]);
    assert_eq!(names(&out["uncounted_kind"]), ["tb.top.rr"]);
    assert_eq!(out["matched"]["total"], 8);
    assert_eq!(count(&out["matched"]["escape"]), 1);
    assert_eq!(names(&out["input_pin"]), ["tb.top.u1.A"]);
    assert_eq!(names(&out["cell_internal"]), ["tb.top.u1.zz"]);
    assert_eq!(
        names(&out["unusable"]["duplicate_same"]),
        ["tb.top.u1.Y (net `n1`)"]
    );
    assert_eq!(
        names(&out["unusable"]["all_unknown"]),
        ["tb.top.q (net `q`)"]
    );
    // The aliases among the used bits: `a` and `n1` share their identifier with a pin.
    assert_eq!(names(&out["aliased"]), ["tb.top.n1", "tb.top.a"]);
    assert_eq!(count(&out["multi_bit"]), 4);
    // The dump off from 450 to 550 ns is 100 ns of no value for each of the 8 used bits.
    assert_eq!(count(&out["unknown_time"]), 8);
    assert_eq!(out["txz_total_ns"], 800.0);
    assert_eq!(out["window"]["duration_ns"], 1000.0);
    // `n1` is 1 for 100, 150 and 300 ns and 0 for 200 and 150 ns; it toggles at 100, 300 and 700
    // ns, and the change at 500 ns is inside the dump off, so it is no toggle. `a` is 1 for 200
    // and 150 ns and 0 for 100, 150 and 300 ns, with the same three toggles.
    let l = &lists[0];
    assert!(
        l.lines()
            .any(|l| l == "net\tn1\tannotated\t0.003\t0.6111111111111112\t0\t0\t100\t0"),
        "{l}"
    );
    assert!(
        l.lines()
            .any(|l| l == "net\ta\tannotated\t0.003\t0.3888888888888889\t0\t0\t100\t0"),
        "{l}"
    );
    assert!(l.lines().any(|l| l == "entry\ttb.top.rr\tuncounted_kind\t"));
}
