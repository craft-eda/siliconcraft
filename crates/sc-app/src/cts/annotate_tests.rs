//! `cts.annotate` on small placed sky130 designs with clock gates: a gate behind a gate, two
//! clocks, a clock with latency of its own, tables of other writers.

#![allow(clippy::unwrap_used, reason = "test code")]
#![allow(clippy::format_push_string, reason = "the text of a test netlist")]

use std::sync::Arc;

use craft_api::knob::KnobValue;
use craft_kernel::Ctx;
use sc_timing::{ClockSinkKey, El, Entry, LATENCY_ANNOTATIONS, LatencyAnnotations, Rf, Writer};
use serde_json::{Value, json};

use super::tests::{codes, err_of, run, session_with, standard};
use crate::Registry;

/// The netlist: gates `g0` and `g2` on `clk`, `g1` behind `g0`, 40 registers on `clk`; with
/// `second` also the port `clk2` with the gate `g3`, 20 registers and 12 behind the gate.
fn netlist(second: bool, gates: bool) -> String {
    let mut cells = String::new();
    let mut wires = String::new();
    let mut gate = |name: &str, from: &str, nets: &mut Vec<(String, usize)>, n: usize| {
        wires.push_str(&format!("wire gc_{name};\n"));
        cells.push_str(&format!(
            "sky130_fd_sc_hd__dlclkp_1 {name} (.CLK({from}), .GATE(en), .GCLK(gc_{name}));\n"
        ));
        nets.push((format!("gc_{name}"), n));
    };
    let mut nets: Vec<(String, usize)> = vec![("clk".to_owned(), 40)];
    if gates {
        gate("g0", "clk", &mut nets, 24);
        gate("g1", "gc_g0", &mut nets, 12);
        gate("g2", "clk", &mut nets, 12);
    }
    if second {
        nets.push(("clk2".to_owned(), 20));
        if gates {
            gate("g3", "clk2", &mut nets, 12);
        }
    }
    let total: usize = nets.iter().map(|n| n.1).sum();
    let mut i = 0;
    for (net, n) in &nets {
        for _ in 0..*n {
            cells.push_str(&format!(
                "sky130_fd_sc_hd__dfxtp_1 f{i} (.D(d[{i}]), .CLK({net}), .Q(q[{i}]));\n"
            ));
            i += 1;
        }
    }
    format!(
        "module top (clk, clk2, en, d, q);\ninput clk, clk2, en;\ninput [{m}:0] d;\noutput [{m}:0] q;\n{wires}{cells}endmodule\n",
        m = total - 1
    )
}

fn sdc(extra: &str, second: bool) -> String {
    let mut s = String::from(
        "set_units -time ns -capacitance pF\ncreate_clock -name clk -period 4 -waveform {0 2} [get_ports clk]\n",
    );
    if second {
        s.push_str("create_clock -name clk2 -period 5 -waveform {0 2.5} [get_ports clk2]\n");
    }
    s.push_str(
        "set_input_transition 0.1 [all_inputs]\nset_input_delay 0.2 -clock clk [get_ports {d[*] en}]\nset_output_delay 0.2 -clock clk [get_ports {q[*]}]\nset_load 0.01 [all_outputs]\n",
    );
    s.push_str(extra);
    s
}

/// The session on `v` and `s`, placed and legalised, with the clock cells set.
fn placed(reg: &Registry, dir: &std::path::Path, v: &str, s: &str) -> Ctx {
    placed_as(reg, dir, v, s, true)
}

/// As `placed`; with `legal` false the placement is the output of `place.global`, not legal.
fn placed_as(reg: &Registry, dir: &std::path::Path, v: &str, s: &str, legal: bool) -> Ctx {
    std::fs::write(dir.join("t.v"), v).unwrap();
    std::fs::write(dir.join("t.sdc"), s).unwrap();
    let mut ctx = session_with(
        reg,
        dir,
        &dir.join("t.v").display().to_string(),
        &dir.join("t.sdc").display().to_string(),
    );
    for k in reg.knobs() {
        if ctx.env.knobs.get(&k.name).is_none() {
            ctx.env.knobs.insert(k.name.clone(), k.default.clone());
        }
    }
    ctx.env.knobs.insert(
        "cts.cells".to_owned(),
        KnobValue::List(
            ["clkbuf_4", "clkbuf_8", "clkbuf_16"]
                .iter()
                .map(|c| format!("sky130_fd_sc_hd__{c}"))
                .collect(),
        ),
    );
    ctx.env
        .knobs
        .insert("cts.max_slew_ps".to_owned(), KnobValue::Float(400.0));
    ctx.env.knobs.insert(
        "place.global.target_density".to_owned(),
        KnobValue::Float(1.0),
    );
    ctx.env
        .knobs
        .insert("place.timing.enabled".to_owned(), KnobValue::Bool(false));
    for (c, p) in [
        (
            "floorplan.init",
            json!({"utilisation": 0.4, "aspect_ratio": 1.0, "core_margin_um": 2.0,
                   "site": "unithd", "io_layers_horizontal": ["met3"], "io_layers_vertical": ["met2"]}),
        ),
        ("place.global", json!({"init": "center"})),
        ("place.legalize", json!({"scope": "all"})),
    ] {
        if c == "place.legalize" && !legal {
            continue;
        }
        run(reg, c, &mut ctx, p).unwrap();
    }
    let _ = codes(&mut ctx);
    ctx
}

fn table(ctx: &Ctx) -> Vec<Entry> {
    ctx.db
        .snapshot()
        .design
        .ext::<LatencyAnnotations>(&LATENCY_ANNOTATIONS)
        .map(LatencyAnnotations::entries)
        .unwrap_or_default()
}

fn value_of(entries: &[Entry], inst: &str, clock: &str) -> f64 {
    entries
        .iter()
        .find(|e| {
            &*e.key.inst == inst
                && &*e.key.pin == "CLK"
                && &*e.clock == clock
                && e.rf == Rf::Rise
                && e.el == El::Late
        })
        .unwrap()
        .value
}

fn setup_slack(reg: &Registry, ctx: &mut Ctx, pin: &str) -> f64 {
    let v = run(reg, "timing.slack", ctx, json!({"pin": pin})).unwrap();
    v["setup"]["rise"].as_f64().unwrap()
}

fn annotate(reg: &Registry, ctx: &mut Ctx) -> Value {
    run(reg, "cts.annotate", ctx, json!({})).unwrap()
}

#[test]
fn every_gate_gets_its_arrival_less_the_register_median() {
    let reg = standard();
    let dir = tempfile::tempdir().unwrap();
    let mut ctx = placed(&reg, dir.path(), &netlist(false, true), &sdc("", false));
    let mut only_table = ctx.db.fork();
    let slacks: Vec<f64> = ["g0/GATE", "g1/GATE", "g2/GATE"]
        .iter()
        .map(|p| setup_slack(&reg, &mut ctx, p))
        .collect();
    let out = annotate(&reg, &mut ctx);
    assert_eq!(
        (out["entries"].as_u64(), out["removed"].as_u64()),
        (Some(12), Some(0))
    );
    let c = &out["clocks"][0];
    assert_eq!(c["clock"], "clk");
    assert_eq!(
        (c["gates"].as_u64(), c["registers"].as_u64()),
        (Some(3), Some(88))
    );
    let t = table(&ctx);
    // Four entries a gate (both edges, early and late), the same value, and no other pin.
    assert_eq!(t.len(), 12);
    for e in &t {
        assert_eq!(e.writer, Writer::Estimate);
        assert_eq!(&*e.key.pin, "CLK");
        assert!(["g0", "g1", "g2"].contains(&&*e.key.inst), "{}", e.key.inst);
        assert_eq!(
            e.value,
            value_of(&t, &e.key.inst, "clk"),
            "{} {:?} {:?}",
            e.key.inst,
            e.rf,
            e.el
        );
    }
    let (g0, g1, g2) = (
        value_of(&t, "g0", "clk"),
        value_of(&t, "g1", "clk"),
        value_of(&t, "g2", "clk"),
    );
    // The gate behind a gate is later than the gate above it.
    assert!(g1 > g0 + 20.0, "{g0} {g1}");
    let mut sorted = [g0, g1, g2];
    sorted.sort_by(f64::total_cmp);
    assert_eq!(c["min_ps"].as_f64(), Some(sorted[0]));
    assert_eq!(c["median_ps"].as_f64(), Some(sorted[1]));
    assert_eq!(c["max_ps"].as_f64(), Some(sorted[2]));
    // Registers sit later than the clock source, so the median arrival is positive.
    assert!(c["register_median_ps"].as_f64().unwrap() > 0.0);
    // The design is as it was; only the table is new.
    let mut t = only_table.begin();
    t.set_extension(Arc::new(
        LatencyAnnotations::from_entries(table(&ctx)).unwrap(),
    ))
    .unwrap();
    let _ = t.commit("table");
    assert!(
        only_table
            .snapshot()
            .design
            .content_eq(&ctx.db.snapshot().design)
    );
    // The slack at each gate enable moves by the stored value.
    for (p, (pin, g)) in ["g0/GATE", "g1/GATE", "g2/GATE"]
        .iter()
        .zip(["g0", "g1", "g2"].iter().zip([g0, g1, g2]))
    {
        let now = setup_slack(&reg, &mut ctx, p);
        let was = slacks[["g0", "g1", "g2"].iter().position(|x| x == pin).unwrap()];
        assert!(
            (now - was - g).abs() < 1e-6,
            "{p}: {was} -> {now}, stored {g}"
        );
    }
}

#[test]
fn a_second_run_gives_the_same_table_and_other_writers_stay() {
    let reg = standard();
    let dir = tempfile::tempdir().unwrap();
    let mut ctx = placed(&reg, dir.path(), &netlist(false, true), &sdc("", false));
    // An entry of the user at a register pin and one at a gate key the estimate would write.
    let user = |inst: &str, rf, v| {
        Entry::absolute(
            ClockSinkKey::new(inst, "CLK"),
            "clk",
            rf,
            El::Late,
            Writer::User,
            v,
        )
    };
    let mut t = ctx.db.begin();
    t.set_extension(Arc::new(
        LatencyAnnotations::from_entries(vec![
            user("f0", Rf::Rise, 5.0),
            user("g2", Rf::Rise, 77.0),
        ])
        .unwrap(),
    ))
    .unwrap();
    let _ = t.commit("seed");
    let first = annotate(&reg, &mut ctx);
    assert!(codes(&mut ctx).contains(&"CTS0036".to_owned()));
    let a = table(&ctx);
    let epoch = ctx.db.snapshot().design.generation;
    let second = annotate(&reg, &mut ctx);
    assert_eq!(
        epoch,
        ctx.db.snapshot().design.generation,
        "a second run commits nothing"
    );
    let b = table(&ctx);
    assert_eq!(a, b);
    assert_eq!(first["entries"], 11);
    assert_eq!(second["removed"], 11);
    assert_eq!(second["kept"], 1);
    let find = |inst: &str, rf| {
        a.iter()
            .find(|e| &*e.key.inst == inst && e.rf == rf && e.el == El::Late)
            .unwrap()
    };
    assert_eq!(find("f0", Rf::Rise).value, 5.0);
    assert_eq!(find("f0", Rf::Rise).writer, Writer::User);
    assert_eq!(
        (find("g2", Rf::Rise).value, find("g2", Rf::Rise).writer),
        (77.0, Writer::User)
    );
    assert_eq!(find("g2", Rf::Fall).writer, Writer::Estimate);
    // 11 of ours, 2 of the user.
    assert_eq!(a.len(), 13);
}

#[test]
fn the_table_is_the_same_at_1_and_4_threads() {
    let reg = standard();
    let result = |n: usize| {
        let dir = tempfile::tempdir().unwrap();
        let mut ctx = placed(&reg, dir.path(), &netlist(true, true), &sdc("", true));
        let out = craft_kernel::pool::run_at(n, || annotate(&reg, &mut ctx)).unwrap();
        (out, table(&ctx))
    };
    let one = result(1);
    let four = result(4);
    assert_eq!(one.0, four.0);
    assert_eq!(one.1, four.1);
    assert_eq!(one.1.len(), 16);
}

#[test]
fn two_clocks_have_their_own_registers_and_a_gate_reached_by_two_clocks_has_both() {
    let reg = standard();
    let dir = tempfile::tempdir().unwrap();
    let mut ctx = placed(&reg, dir.path(), &netlist(true, true), &sdc("", true));
    let out = annotate(&reg, &mut ctx);
    let clocks = out["clocks"].as_array().unwrap();
    let by: Vec<(&str, u64, u64)> = clocks
        .iter()
        .map(|c| {
            (
                c["clock"].as_str().unwrap(),
                c["gates"].as_u64().unwrap(),
                c["registers"].as_u64().unwrap(),
            )
        })
        .collect();
    assert_eq!(by, [("clk", 3, 88), ("clk2", 1, 32)]);
    // Two clocks on one port: the same gates, an entry for each clock.
    let dir = tempfile::tempdir().unwrap();
    let both = sdc(
        "create_clock -name clkb -period 6 -waveform {0 3} -add [get_ports clk]\n",
        false,
    );
    let mut ctx = placed(&reg, dir.path(), &netlist(false, true), &both);
    let out = annotate(&reg, &mut ctx);
    assert_eq!(out["entries"], 24);
    let t = table(&ctx);
    for g in ["g0", "g1", "g2"] {
        assert_eq!(value_of(&t, g, "clk"), value_of(&t, g, "clkb"), "{g}");
    }
}

#[test]
fn the_latency_of_the_constraints_is_added_once_however_often_it_runs() {
    let reg = standard();
    let plain = {
        let dir = tempfile::tempdir().unwrap();
        let mut ctx = placed(&reg, dir.path(), &netlist(false, true), &sdc("", false));
        annotate(&reg, &mut ctx);
        table(&ctx)
    };
    let dir = tempfile::tempdir().unwrap();
    let extra = "set_clock_latency 0.3 [get_clocks clk]\nset_clock_latency 0.1 [get_pins g2/CLK]\n";
    let mut ctx = placed(&reg, dir.path(), &netlist(false, true), &sdc(extra, false));
    annotate(&reg, &mut ctx);
    let first = table(&ctx);
    annotate(&reg, &mut ctx);
    annotate(&reg, &mut ctx);
    assert_eq!(first, table(&ctx));
    // The clock's 300 ps on every gate, and the 100 ps of the pin in place of it at `g2`.
    for (g, add) in [("g0", 300.0), ("g1", 300.0), ("g2", 100.0)] {
        let d = value_of(&first, g, "clk") - value_of(&plain, g, "clk");
        assert!((d - add).abs() < 1e-6, "{g}: {d}");
    }
}

#[test]
fn no_clock_no_gate_and_a_tree_are_a_note_a_note_and_an_error() {
    let reg = standard();
    // No gate: a note, an empty result, nothing stored.
    let dir = tempfile::tempdir().unwrap();
    let mut ctx = placed(&reg, dir.path(), &netlist(false, false), &sdc("", false));
    let out = annotate(&reg, &mut ctx);
    assert_eq!(out["clocks"].as_array().unwrap().len(), 0);
    assert!(codes(&mut ctx).contains(&"CTS0035".to_owned()));
    assert_eq!(table(&ctx), Vec::<Entry>::new());
    // No clock: the same.
    let dir = tempfile::tempdir().unwrap();
    let none = "set_units -time ns -capacitance pF\nset_load 0.01 [all_outputs]\n";
    let mut ctx = placed(&reg, dir.path(), &netlist(false, true), none);
    let out = annotate(&reg, &mut ctx);
    assert_eq!(out["entries"], 0);
    assert!(codes(&mut ctx).contains(&"CTS0035".to_owned()));
    // A design with a tree record is refused and unchanged.
    let dir = tempfile::tempdir().unwrap();
    let mut ctx = placed(&reg, dir.path(), &netlist(false, true), &sdc("", false));
    run(&reg, "cts.adopt", &mut ctx, json!({})).unwrap();
    let before = ctx.db.snapshot();
    let e = err_of(&reg, "cts.annotate", &mut ctx, json!({}));
    assert_eq!(e.code().as_str(), "CTS0034");
    assert_eq!(table(&ctx), Vec::<Entry>::new());
    assert!(before.design.content_eq(&ctx.db.snapshot().design));
}

#[test]
fn a_run_takes_out_the_estimate_of_an_earlier_run_that_no_longer_has_a_gate() {
    let reg = standard();
    let dir = tempfile::tempdir().unwrap();
    let mut ctx = placed(&reg, dir.path(), &netlist(false, true), &sdc("", false));
    annotate(&reg, &mut ctx);
    assert_eq!(table(&ctx).len(), 12);
    // The gates go: the constraints keep the clock, the registers have no gate.
    let mut ctx2 = placed(&reg, dir.path(), &netlist(false, false), &sdc("", false));
    let mut t = ctx2.db.begin();
    t.set_extension(Arc::new(
        LatencyAnnotations::from_entries(table(&ctx)).unwrap(),
    ))
    .unwrap();
    let _ = t.commit("seed");
    let out = annotate(&reg, &mut ctx2);
    assert_eq!(out["removed"], 12);
    assert_eq!(table(&ctx2), Vec::<Entry>::new());
}

/// The arrivals of the trial tree are those that `cts.build` works out before it places the
/// buffers, on the same placement: the spread of the arrivals at the registers.
#[test]
fn the_arrivals_are_those_of_the_build_before_it_places_the_buffers() {
    use super::build::{Setup, setup};
    let reg = standard();
    let mk = || {
        let dir = tempfile::tempdir().unwrap();
        let ctx = placed(&reg, dir.path(), &netlist(false, true), &sdc("", false));
        (dir, ctx)
    };
    let (_d1, mut a) = mk();
    let built = run(&reg, "cts.build", &mut a, json!({})).unwrap();
    let want = built["model_global_skew_balanced_ps"].as_f64().unwrap();
    assert!(want > 0.0);
    let (_d2, mut b) = mk();
    let snap = b.db.snapshot();
    let s = setup(&mut b).unwrap();
    let Setup {
        cells,
        lim,
        adopted,
        timer,
        ..
    } = s;
    let (cells, a2) = (cells.unwrap(), adopted.unwrap());
    let got = super::trial::trial(&mut b, &snap, &a2, &cells, timer, &lim, |_, t| {
        let all: Vec<f64> = super::annotate::register_arrivals(&t);
        Ok(super::close::spread(&all))
    })
    .unwrap();
    assert_eq!(got, want);
}

/// The stored arrival of a gate, less the register median, is near what the finished tree gives
/// under propagated clocks (the error table of the design page has the figures on larger
/// designs).
#[test]
fn the_values_are_near_the_gate_arrivals_of_the_finished_tree() {
    let reg = standard();
    let dir = tempfile::tempdir().unwrap();
    let mut ctx = placed(&reg, dir.path(), &netlist(false, true), &sdc("", false));
    annotate(&reg, &mut ctx);
    let t = table(&ctx);
    let dir2 = tempfile::tempdir().unwrap();
    let mut built = placed(&reg, dir2.path(), &netlist(false, true), &sdc("", false));
    run(&reg, "cts.build", &mut built, json!({})).unwrap();
    built.env.knobs.insert(
        "timing.clocks".to_owned(),
        KnobValue::Str("propagated".to_owned()),
    );
    let lat = run(&reg, "timing.clock_latency", &mut built, json!({})).unwrap();
    let sinks = lat["sinks"].as_array().unwrap();
    let late = |s: &Value| s["latency"]["rise"]["late"].as_f64().unwrap();
    let mut regs: Vec<f64> = sinks
        .iter()
        .filter(|s| s["kind"] != "gate")
        .map(late)
        .collect();
    regs.sort_by(f64::total_cmp);
    let median = regs[(regs.len() - 1) / 2];
    let mut worst = 0.0f64;
    let mut n = 0;
    for s in sinks.iter().filter(|s| s["kind"] == "gate") {
        let pin = s["pin"].as_str().unwrap();
        let inst = pin.split('/').next().unwrap();
        let want = late(s) - median;
        let got = value_of(&t, inst, "clk");
        worst = worst.max((got - want).abs());
        n += 1;
    }
    assert_eq!(n, 3);
    assert!(worst < 25.0, "{worst}");
}

/// On a placement that is not legal the trial is built on the placement `place.legalize` gives:
/// the stored table equals that of `place.legalize` followed by `cts.annotate`, the design is
/// as it was (positions included), and the table is the same at 1 and 4 threads.
#[test]
fn the_trial_is_built_on_a_legalised_copy_and_the_design_stays() {
    let reg = standard();
    let (v, c) = (netlist(true, true), sdc("", true));
    let dir = tempfile::tempdir().unwrap();
    let mut illegal = placed_as(&reg, dir.path(), &v, &c, false);
    let check = run(
        &reg,
        "place.check",
        &mut illegal,
        json!({"require": "report"}),
    );
    assert!(check.is_ok());
    // The design before the command, to which only the table is added below.
    let mut only_table = illegal.db.fork();
    let out = annotate(&reg, &mut illegal);
    let got = table(&illegal);
    let mut t = only_table.begin();
    t.set_extension(Arc::new(
        LatencyAnnotations::from_entries(got.clone()).unwrap(),
    ))
    .unwrap();
    let _ = t.commit("table");
    assert!(
        only_table
            .snapshot()
            .design
            .content_eq(&illegal.db.snapshot().design)
    );
    // The reference: legalise, then annotate.
    let dir2 = tempfile::tempdir().unwrap();
    let mut reference = placed_as(&reg, dir2.path(), &v, &c, false);
    run(
        &reg,
        "place.legalize",
        &mut reference,
        json!({"scope": "all"}),
    )
    .unwrap();
    let want_out = annotate(&reg, &mut reference);
    assert_eq!(out, want_out);
    assert_eq!(got, table(&reference));
    assert!(got.len() > 4);
    // At 4 threads.
    let dir3 = tempfile::tempdir().unwrap();
    let mut four = placed_as(&reg, dir3.path(), &v, &c, false);
    let out4 = craft_kernel::pool::run_at(4, || annotate(&reg, &mut four)).unwrap();
    assert_eq!(out4, out);
    assert_eq!(table(&four), got);
    // A legal placement gives what it gave before the copy: the same as legalising again.
    let again = annotate(&reg, &mut reference);
    assert_eq!(again["clocks"], want_out["clocks"]);
}

/// A placement the legaliser refuses is `CTS0037` with the code and text of the legaliser, and
/// nothing changes.
#[test]
fn a_placement_that_cannot_be_legalised_is_cts0037() {
    let reg = standard();
    let dir = tempfile::tempdir().unwrap();
    let mut ctx = placed_as(
        &reg,
        dir.path(),
        &netlist(false, true),
        &sdc("", false),
        false,
    );
    // The rows go: the legaliser has no row to put a cell on.
    let n = ctx.db.snapshot().design.rows.len();
    let mut t = ctx.db.begin();
    for r in 0..n {
        t.delete_row(craft_core::id::RowId::new(r)).unwrap();
    }
    let _ = t.commit("no rows");
    let before = ctx.db.snapshot();
    let e = err_of(&reg, "cts.annotate", &mut ctx, json!({}));
    assert_eq!(e.code().as_str(), "CTS0037", "{}", e.message);
    assert!(e.message.contains("PLC0001"), "{}", e.message);
    assert_eq!(before.epoch, ctx.db.snapshot().epoch);
    assert_eq!(table(&ctx), Vec::<Entry>::new());
}

/// A gate whose output drives no clock pin has no tree below it that reaches a sink: the build
/// takes it as an input with no latency below, the other gates keep their values, and the gate
/// itself gets no entry.
#[test]
fn a_gate_that_drives_nothing_gets_no_entry_and_leaves_the_others() {
    let reg = standard();
    let dir = tempfile::tempdir().unwrap();
    let base = netlist(false, true);
    let v = base.replace(
        "endmodule",
        "wire gc_g4;\nsky130_fd_sc_hd__dlclkp_1 g4 (.CLK(clk), .GATE(en), .GCLK(gc_g4));\nendmodule",
    );
    let mut ctx = placed(&reg, dir.path(), &v, &sdc("", false));
    let out = annotate(&reg, &mut ctx);
    let t = table(&ctx);
    assert!(t.iter().all(|e| &*e.key.inst != "g4"), "{out}");
    assert_eq!(out["clocks"][0]["gates"].as_u64(), Some(3), "{out}");
    for g in ["g0", "g1", "g2"] {
        assert!(value_of(&t, g, "clk").is_finite(), "{g}");
    }
}
