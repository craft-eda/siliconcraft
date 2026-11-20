//! Tests of `power.replay`: the classes, the stored annotation, the power that follows from it and
//! the one annotation of a design.
//!
//! The netlist is the one of `saif_tests`: `a` through three inverters (`n1`, `n2`, `n3`), a flop
//! that the trace has no register for, buffers and an AND of the vector `d`.

#![allow(
    clippy::unwrap_used,
    clippy::too_many_lines,
    clippy::similar_names,
    clippy::format_push_string,
    reason = "test code"
)]

use serde_json::{Value, json};

use super::saif_tests::{count, names, note, start, write};
use crate::timing::tests::{events, run};

/// A trace with a 10 ns clock rising at `10 k + 5`: `a` is 0 1 0 1 1 0 and `d` is 0 1 3 3 2 3 in
/// the six cycles, each value set at `10 k + 2`.
fn trace(a: &[u8], d: &[u8]) -> String {
    let mut s = String::from(
        "$timescale 1 ns $end\n$scope module tb $end\n$scope module top $end\n\
         $var wire 1 ! clk $end\n$var wire 1 \" a $end\n$var wire 2 # d [1:0] $end\n\
         $upscope $end\n$upscope $end\n$enddefinitions $end\n#0\n0!\n",
    );
    for k in 0..a.len() {
        s.push_str(&format!(
            "#{}\n{}\"\nb{:02b} #\n#{}\n1!\n#{}\n0!\n",
            10 * k + 2,
            a[k],
            d[k],
            10 * k + 5,
            10 * k + 8
        ));
    }
    s.push_str(&format!("#{}\n", 10 * a.len() + 9));
    s
}

const A: [u8; 6] = [0, 1, 0, 1, 1, 0];
const D: [u8; 6] = [0, 1, 3, 3, 2, 3];

fn replay(
    reg: &crate::registry::Registry,
    ctx: &mut sc_kernel::Ctx,
    file: &str,
) -> Result<Value, sc_api::diag::Diagnostic> {
    run(
        reg,
        "power.replay",
        ctx,
        json!({"waveform": file, "scope": "tb/top", "clock": "clk"}),
    )
}

fn class<'a>(out: &'a Value, name: &str) -> &'a Value {
    out["nets"]["classes"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["class"] == name)
        .unwrap_or_else(|| panic!("no class {name}"))
}

#[test]
fn every_net_ends_in_one_class_and_the_window_is_the_cycles() {
    let dir = tempfile::tempdir().unwrap();
    let (reg, mut ctx) = start(dir.path());
    let file = write(dir.path(), "r.vcd", &trace(&A, &D));
    let out = replay(&reg, &mut ctx, &file).unwrap();
    assert_eq!(out["format"], "vcd");
    let w = &out["window"];
    assert_eq!(
        (
            w["cycles"].as_u64(),
            w["first_edge"].as_u64(),
            w["last_edge"].as_u64()
        ),
        (Some(6), Some(5), Some(55))
    );
    assert_eq!(w["period_ns"], 10.0);
    assert_eq!(w["duration_ns"], 60.0);
    // 13 nets: 11 simulated, the clock, and the flop output (no register `uf` in the trace).
    assert_eq!(out["nets"]["total"], 13);
    assert_eq!(count(&class(&out, "simulated")["nets"]), 11);
    assert_eq!(names(&class(&out, "clock")["nets"]), ["clk"]);
    assert_eq!(names(&class(&out, "unmatched_register")["nets"]), ["q"]);
    let total: u64 = out["nets"]["classes"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| count(&c["nets"]))
        .sum();
    assert_eq!(total, 13);
    // The flop `uf` is no register name: a class of its own.
    assert_eq!(count(&out["flops"]["unreadable"]), 1);
    assert_eq!(out["ports"]["matched"], 4);
    let (d, _) = events(&mut ctx);
    assert!(d.iter().all(|d| d.code().as_str() != "RPL0010"));
}

#[test]
fn the_inverter_chain_has_the_toggles_of_its_input_and_power_follows() {
    let dir = tempfile::tempdir().unwrap();
    let (reg, mut ctx) = start(dir.path());
    let file = write(dir.path(), "r.vcd", &trace(&A, &D));
    replay(&reg, &mut ctx, &file).unwrap();
    let nets = dir.path().join("nets.tsv");
    let out = run(
        &reg,
        "power.report",
        &mut ctx,
        json!({"per_instance": true, "nets_out": nets.display().to_string()}),
    )
    .unwrap();
    assert_eq!(out["annotation"]["kind"], "replay");
    // The 11 simulated nets and the clock port net, which takes the period of the trace.
    assert_eq!(out["annotation"]["nets"], 12);
    assert!(out["activity_share"]["simulated"].as_f64().unwrap() > 0.5);
    // `a` toggles 4 times in 60 ns and is 1 in 3 of 6 cycles; `n1` is its complement.
    let text = std::fs::read_to_string(&nets).unwrap();
    let line = |n: &str| {
        text.lines()
            .find(|l| l.split('\t').next() == Some(n))
            .unwrap_or_else(|| panic!("no net {n}"))
            .split('\t')
            .map(str::to_owned)
            .collect::<Vec<_>>()
    };
    // The clock has a period of 10 ns in the trace: 2 toggles per period.
    let clk = line("clk");
    assert!(
        (clk[1].parse::<f64>().unwrap() - 0.2).abs() < 1e-12,
        "{clk:?}"
    );
    for (n, ones) in [("a", 3.0), ("n1", 3.0), ("n2", 3.0)] {
        let l = line(n);
        assert!(
            (l[1].parse::<f64>().unwrap() - 4.0 / 60.0).abs() < 1e-12,
            "{n} {l:?}"
        );
        assert!(
            (l[2].parse::<f64>().unwrap() - ones / 6.0).abs() < 1e-12,
            "{n} {l:?}"
        );
        assert_eq!(l[3], "simulated");
    }
    // Its density is the replay's, so the source says so.
    assert_eq!(clk[3], "simulated");
    // The power of the inverter `u1` from the replay equals the power from the same densities
    // and probabilities given by hand: switching is 0.5 C V^2 D, so it is in proportion to D.
    let inst = |out: &Value, name: &str| -> Value {
        out["scenarios"][0]["instances"]
            .as_array()
            .unwrap()
            .iter()
            .find(|i| i["instance"] == name)
            .unwrap()
            .clone()
    };
    let replayed = inst(&out, "u1");
    let by_hand = run(
        &reg,
        "power.report",
        &mut ctx,
        json!({"per_instance": true, "activity": [
            {"net": "a", "density": 4.0 / 60.0, "prob": 0.5},
            {"net": "n1", "density": 4.0 / 60.0, "prob": 0.5}]}),
    )
    .unwrap();
    let hand = inst(&by_hand, "u1");
    for k in ["leakage_nw", "internal_nw", "switching_nw"] {
        let (x, y) = (replayed[k].as_f64().unwrap(), hand[k].as_f64().unwrap());
        assert!((x - y).abs() <= 1e-9 * x.abs().max(1e-30), "{k}: {x} {y}");
    }
    assert!(replayed["switching_nw"].as_f64().unwrap() > 0.0);
    assert!(replayed["internal_nw"].as_f64().unwrap() > 0.0);
    // Hand-computed from the library: `u1` drives `n1`, which only the input pin of `u2` loads
    // (no wire, no placement), and toggles 4 times in 60 ns. Switching is 0.5 C V^2 D: C in fF,
    // V = 1.8 V (the corner `tt_025C_1v80`), D per ns; one fF V^2 per ns is one microwatt.
    let snap = ctx.db.snapshot();
    let libs = snap.design.libs.as_ref().unwrap();
    let inv = (0..libs.cell_count())
        .map(|i| libs.master(sc_core::id::LibCellId::new(i)))
        .find(|m| m.name == "sky130_fd_sc_hd__inv_1")
        .unwrap();
    // The energy of a toggle is that of charging the load, so the rising capacitance counts.
    let pin = inv.pins.iter().find(|p| p.name == "A").unwrap();
    let cap_ff = pin.rise_cap_ff.unwrap_or(pin.cap_ff);
    let expect_nw = 0.5 * cap_ff * 1.8 * 1.8 * (4.0 / 60.0) * 1000.0;
    let got = replayed["switching_nw"].as_f64().unwrap();
    assert!(
        (got - expect_nw).abs() <= 1e-6 * expect_nw,
        "switching of u1: {got} nW, by hand {expect_nw} nW (C = {cap_ff} fF)"
    );
    // A second trace with 5 toggles of `a` in the same 60 ns: the switching power follows the
    // toggles, 5/4 of the first.
    let fast = write(dir.path(), "fast.vcd", &trace(&[0, 1, 0, 1, 0, 1], &D));
    replay(&reg, &mut ctx, &fast).unwrap();
    let out2 = run(
        &reg,
        "power.report",
        &mut ctx,
        json!({"per_instance": true}),
    )
    .unwrap();
    let s2 = inst(&out2, "u1")["switching_nw"].as_f64().unwrap();
    let expect2 = 0.5 * cap_ff * 1.8 * 1.8 * (5.0 / 60.0) * 1000.0;
    assert!((s2 - expect2).abs() <= 1e-6 * expect2, "{s2} {expect2}");
}

/// A replay annotates the clock source net only with a clock the trace does not hold, so a
/// density that differs from the constraints is the warning of the replay source (`PWR0103`).
#[test]
fn an_annotated_clock_net_with_another_rate_is_the_warning_of_the_replay_source() {
    use sc_power::annotation::{
        Annotation, AnnotationSource, DesignNets, Row, SourceKind, fingerprint,
    };
    let dir = tempfile::tempdir().unwrap();
    let (reg, mut ctx) = start(dir.path());
    let snap = ctx.db.snapshot();
    let nets = DesignNets::of_source(&snap.design, SourceKind::Replay).unwrap();
    let fp = fingerprint(&snap.design, &nets);
    // The constraints give the clock a period of 1 ns: density 2 per ns. The row says 0.5.
    let row = Row {
        net: "clk".to_owned(),
        density: 0.5,
        prob: 0.5,
        ig: 0.0,
        tg: 0.0,
        txz: 0.0,
        exc: 0.0,
    };
    let ann = Annotation::new(
        &AnnotationSource {
            kind: SourceKind::Replay,
            file: "r.vcd",
            scope: "tb/top",
            design: "",
            fingerprint: &fp,
            duration: 60.0,
            unit_fs: 1_000_000,
            design_nets: nets.len() as u64,
        },
        &[row],
    );
    let mut t = ctx.db.begin();
    t.set_extension(std::sync::Arc::new(ann)).unwrap();
    let _ = t.commit("t");
    let _ = events(&mut ctx);
    run(&reg, "power.report", &mut ctx, json!({})).unwrap();
    let m = note(&mut ctx, "PWR0103").expect("the clock mismatch of the replay source");
    assert!(
        m.starts_with("clock clk: the replay density of its source net is 0.5"),
        "{m}"
    );
}

/// A trace whose clock has another period than the constraints is a warning that names both
/// periods, and the clock net of the replay takes the period of the trace, not the constraints'.
#[test]
fn a_trace_at_another_period_than_the_constraints_warns_with_both_periods_and_the_clock_follows() {
    let dir = tempfile::tempdir().unwrap();
    let (reg, mut ctx) = start(dir.path());
    // The trace clock has a period of 10 ns (see `trace`), the constraints give 1 ns.
    let file = write(dir.path(), "r.vcd", &trace(&A, &D));
    replay(&reg, &mut ctx, &file).unwrap();
    let _ = events(&mut ctx);
    let nets = dir.path().join("nets.tsv");
    run(
        &reg,
        "power.report",
        &mut ctx,
        json!({"nets_out": nets.display().to_string()}),
    )
    .unwrap();
    let m = note(&mut ctx, "PWR0103").expect("the clock mismatch of the replay source");
    assert_eq!(
        m,
        "clock clk: the replay density of its source net is 0.2 toggles per ns (a period of 10 \
         ns in the trace), the constraints give 2 (a period of 1 ns), a ratio of 0.100; the nets \
         of the clock network take the period of the trace, the slews and the nets with no entry \
         use the constraints"
    );
    // The clock net has the density of the trace, so it shares the time base of the data.
    let text = std::fs::read_to_string(&nets).unwrap();
    let clk: Vec<&str> = text
        .lines()
        .find(|l| l.split('\t').next() == Some("clk"))
        .unwrap()
        .split('\t')
        .collect();
    assert!(
        (clk[1].parse::<f64>().unwrap() - 0.2).abs() < 1e-12,
        "{clk:?}"
    );
}

/// The counts of an instance the design does not have are a warning with the name, and the
/// counts of the instances it has are used and said so (`PWR0106`, `PWR0107`).
#[test]
fn counts_of_a_replay_for_a_vanished_instance_are_a_warning_and_the_used_counts_are_a_note() {
    use sc_power::annotation::{
        Annotation, AnnotationSource, CellRows, DesignNets, SourceKind, fingerprint,
    };
    let dir = tempfile::tempdir().unwrap();
    let (reg, mut ctx) = start(dir.path());
    let file = write(dir.path(), "r.vcd", &trace(&A, &D));
    replay(&reg, &mut ctx, &file).unwrap();
    let _ = events(&mut ctx);
    run(&reg, "power.report", &mut ctx, json!({})).unwrap();
    let used = note(&mut ctx, "PWR0107").expect("the counts took part");
    assert!(
        used.starts_with("the leakage states and the internal power groups of ")
            && used.contains(" instances took their counts from the replay: ")
            && used.ends_with("the other parts take the probability model"),
        "{used}"
    );
    assert!(
        note(&mut ctx, "PWR0106").is_none(),
        "no instance is missing"
    );
    // The same annotation with counts for an instance the design does not have.
    let snap = ctx.db.snapshot();
    let nets = DesignNets::of_source(&snap.design, SourceKind::Replay).unwrap();
    let fp = fingerprint(&snap.design, &nets);
    let ann = Annotation::new(
        &AnnotationSource {
            kind: SourceKind::Replay,
            file: "r.vcd",
            scope: "tb/top",
            design: "",
            fingerprint: &fp,
            duration: 60.0,
            unit_fs: 1_000_000,
            design_nets: nets.len() as u64,
        },
        &[],
    )
    .with_cells(&CellRows {
        cycles: 6,
        names: vec!["ghost".to_owned()],
        ends: vec![3],
        words: vec![1, 1, 7],
    });
    let mut t = ctx.db.begin();
    t.set_extension(std::sync::Arc::new(ann)).unwrap();
    let _ = t.commit("t");
    let _ = events(&mut ctx);
    run(&reg, "power.report", &mut ctx, json!({})).unwrap();
    assert_eq!(
        note(&mut ctx, "PWR0106").unwrap(),
        "1 instances of the replay annotation are not instances of the design any more, so \
         their counts are not used; the first: ghost"
    );
}

/// The counts of the cells are on by default (the default replay of a design of a million cells
/// fits the default `memory_mb`, see the design page) and `cell_counts = false` leaves them out.
#[test]
fn the_counts_of_the_cells_are_on_by_default_and_a_parameter_turns_them_off() {
    let dir = tempfile::tempdir().unwrap();
    let (reg, mut ctx) = start(dir.path());
    let file = write(dir.path(), "r.vcd", &trace(&A, &D));
    let on = run(
        &reg,
        "power.replay",
        &mut ctx,
        json!({"waveform": file, "scope": "tb/top", "clock": "clk"}),
    )
    .unwrap();
    assert!(on["counted"]["instances"].as_u64().unwrap() > 0, "{on}");
    let off = run(
        &reg,
        "power.replay",
        &mut ctx,
        json!({"waveform": file, "scope": "tb/top", "clock": "clk", "cell_counts": false}),
    )
    .unwrap();
    assert_eq!(off["counted"]["instances"], 0);
    assert_eq!(off["counted"]["parts"], 0);
    assert!(on["memory"]["bound_bytes"].as_u64() > off["memory"]["bound_bytes"].as_u64());
}

#[test]
fn a_replay_and_a_read_replace_each_other_and_say_so() {
    let dir = tempfile::tempdir().unwrap();
    let (reg, mut ctx) = start(dir.path());
    let file = write(dir.path(), "r.vcd", &trace(&A, &D));
    replay(&reg, &mut ctx, &file).unwrap();
    assert!(
        note(&mut ctx, "PWR0098").is_none(),
        "the first replaces nothing"
    );
    // A waveform read replaces the replay.
    let _ = events(&mut ctx);
    run(
        &reg,
        "io.read_waveform",
        &mut ctx,
        json!({"path": file, "scope": "tb/top"}),
    )
    .unwrap();
    let m = note(&mut ctx, "PWR0098").unwrap();
    assert!(
        m.starts_with(&format!(
            "the activity of {file} (a replay read at the scope `tb/top`)"
        )),
        "{m}"
    );
    let out = run(&reg, "power.report", &mut ctx, json!({})).unwrap();
    assert_eq!(out["annotation"]["kind"], "waveform");
    // And the replay replaces the read.
    replay(&reg, &mut ctx, &file).unwrap();
    let m = note(&mut ctx, "PWR0098").unwrap();
    assert!(
        m.starts_with(&format!(
            "the activity of {file} (a waveform read at the scope `tb/top`)"
        )),
        "{m}"
    );
    assert!(
        m.ends_with("(a replay read); a design holds one activity annotation"),
        "{m}"
    );
    let out = run(&reg, "power.report", &mut ctx, json!({})).unwrap();
    assert_eq!(out["annotation"]["kind"], "replay");
}

#[test]
fn a_failed_replay_stores_nothing_and_the_clock_errors_have_their_codes() {
    let dir = tempfile::tempdir().unwrap();
    let (reg, mut ctx) = start(dir.path());
    let file = write(dir.path(), "r.vcd", &trace(&A, &D));
    // `nope` is no input port of the top module.
    let e = run(
        &reg,
        "power.replay",
        &mut ctx,
        json!({"waveform": file, "scope": "tb/top", "clock": "nope"}),
    )
    .unwrap_err();
    assert_eq!(e.code().as_str(), "RPL0014");
    assert!(
        e.message.starts_with("`nope` is no input port"),
        "{}",
        e.message
    );
    // `clk` is the clock port, but the trace calls its clock `ck`.
    let renamed = write(
        dir.path(),
        "ck.vcd",
        &trace(&A, &D).replace(" clk $end", " ck $end"),
    );
    let e = replay(&reg, &mut ctx, &renamed).unwrap_err();
    assert_eq!(e.code().as_str(), "RPL0006");
    assert!(e.message.contains("tb.top.clk"), "{}", e.message);
    let out = run(&reg, "power.report", &mut ctx, json!({})).unwrap();
    assert!(out["annotation"].is_null());
    // A window with no edge.
    let e = run(
        &reg,
        "power.replay",
        &mut ctx,
        json!({"waveform": file, "scope": "tb/top", "clock": "clk", "begin": 1000}),
    )
    .unwrap_err();
    assert_eq!(e.code().as_str(), "RPL0007", "{}", e.message);
    assert!(
        e.message.contains("no rising edge of `tb.top.clk`"),
        "{}",
        e.message
    );
    // One edge: the period is unknown.
    let e = run(
        &reg,
        "power.replay",
        &mut ctx,
        json!({"waveform": file, "scope": "tb/top", "clock": "clk", "begin": 5, "end": 5}),
    )
    .unwrap_err();
    assert_eq!(e.code().as_str(), "RPL0018", "{}", e.message);
    // A share outside 0 to 1, and a share the replay does not reach.
    let e = run(
        &reg,
        "power.replay",
        &mut ctx,
        json!({"waveform": file, "scope": "tb/top", "clock": "clk", "min_simulated_share": 1.5}),
    )
    .unwrap_err();
    assert_eq!(e.code().as_str(), "RPL0021");
    let e = run(
        &reg,
        "power.replay",
        &mut ctx,
        json!({"waveform": file, "scope": "tb/top", "clock": "clk", "min_simulated_share": 0.99}),
    )
    .unwrap_err();
    assert_eq!(e.code().as_str(), "RPL0019");
    assert!(
        e.message.contains("below the minimum of 99.0 percent"),
        "{}",
        e.message
    );
    assert!(e.message.contains("1 unmatched_register"), "{}", e.message);
    let out = run(&reg, "power.report", &mut ctx, json!({})).unwrap();
    assert!(
        out["annotation"].is_null(),
        "a failed replay stores nothing"
    );
    // The memory knob: too little for the tables of even one word per net.
    let e = run(
        &reg,
        "power.replay",
        &mut ctx,
        json!({"waveform": file, "scope": "tb/top", "clock": "clk", "memory_mb": 1}),
    )
    .unwrap_err();
    assert_eq!(e.code().as_str(), "RPL0009");
    assert!(
        e.message.contains("limit of 1048576 bytes"),
        "{}",
        e.message
    );
}
