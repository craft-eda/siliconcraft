//! `route.repair_setup` on a small sky130 design that the flow places, routes with
//! `route.detailed` and extracts with the rules of the kit (needs `SC_SKY130_HD`): the result is
//! the same database at 1 and 4 threads, and a round that the hold rule takes back leaves the
//! design as it was at the start (cells, wires and parasitics).

#![allow(clippy::unwrap_used, reason = "test code")]

use std::fmt::Write as _;
use std::path::Path;

use craft_api::knob::KnobValue;
use craft_kernel::Ctx;
use serde_json::{Value, json};

use crate::synth_check::{call, ctx, emitted, registry};

const BUF: &str = "sky130_fd_sc_hd__buf_1";
const DFF: &str = "sky130_fd_sc_hd__dfxtp_1";
const RULES: &str = "../craft-rcx-rules/data/sky130hd-rcx_patterns.rules";

/// `d` (a `buf_1` behind input `a`) drives the data pins of `n` flops; the first one drives `z`.
fn verilog(n: usize) -> String {
    let mut v = String::from("module top (input clk, input a, output z);\n  wire w;\n");
    writeln!(v, "  {BUF} d (.A(a), .X(w));").unwrap();
    writeln!(v, "  {DFF} f0 (.CLK(clk), .D(w), .Q(z));").unwrap();
    for i in 1..n {
        writeln!(
            v,
            "  wire q{i};\n  {DFF} f{i} (.CLK(clk), .D(w), .Q(q{i}));"
        )
        .unwrap();
    }
    v.push_str("endmodule\n");
    v
}

/// The constraints: the period in ns and the hold uncertainty in ns.
fn sdc(period: f64, hold_uncertainty: f64) -> String {
    format!(
        "create_clock -name clk -period {period} [get_ports clk]\n\
         set_input_delay 0.5 -max -clock clk [get_ports a]\n\
         set_input_delay 0 -min -clock clk [get_ports a]\n\
         set_input_transition 0.02 [get_ports a]\n\
         set_output_delay 0.1 -max -clock clk [get_ports z]\n\
         set_output_delay 1 -min -clock clk [get_ports z]\n\
         set_clock_uncertainty -hold {hold_uncertainty} [get_clocks clk]\n"
    )
}

fn knob(c: &mut Ctx, k: &str, v: KnobValue) {
    c.env.knobs.insert(k.to_owned(), v);
}

/// The design placed, routed and extracted, with `run.self_check` on (as the corpus flow).
fn routed(
    dir: &Path,
    period: f64,
    hold_uncertainty: f64,
) -> (std::sync::Arc<sc_app::Registry>, Ctx) {
    let reg = registry();
    let mut c = ctx(&reg, None, true);
    knob(&mut c, "run.effort", KnobValue::Str("normal".into()));
    let (vf, sf) = (dir.join("d.v"), dir.join("d.sdc"));
    std::fs::write(&vf, verilog(24)).unwrap();
    std::fs::write(&sf, sdc(period, hold_uncertainty)).unwrap();
    call(&reg, &mut c, "io.read_verilog", json!({"files": [vf]})).unwrap();
    call(&reg, &mut c, "io.read_sdc", json!({"files": [sf]})).unwrap();
    crate::synth_check::stage(&reg, &mut c, "uniquify", json!({})).unwrap();
    call(
        &reg,
        &mut c,
        "floorplan.init",
        json!({"utilisation": 0.5, "aspect_ratio": 1.0, "core_margin_um": 2.0,
               "site": "unithd", "io_layers_horizontal": ["met3"],
               "io_layers_vertical": ["met2"], "pins": "even"}),
    )
    .unwrap();
    call(&reg, &mut c, "place.global", json!({"init": "center"})).unwrap();
    call(&reg, &mut c, "place.legalize", json!({"scope": "all"})).unwrap();
    call(
        &reg,
        &mut c,
        "route.global",
        json!({"tile_um": 6.9, "min_layer": "met1", "max_layer": "met5"}),
    )
    .unwrap();
    call(&reg, &mut c, "route.detailed", json!({})).unwrap();
    call(&reg, &mut c, "route.extract", json!({"rules": rules()})).unwrap();
    let _ = emitted(&mut c);
    (reg, c)
}

fn rules() -> String {
    Path::new(crate::manifest_dir())
        .join(RULES)
        .display()
        .to_string()
}

fn repair(reg: &sc_app::Registry, c: &mut Ctx, threads: usize) -> Value {
    craft_kernel::run_at(threads, || {
        call(
            reg,
            c,
            "route.repair_setup",
            json!({"rules": rules(), "max_rounds": 3}),
        )
    })
    .unwrap()
    .unwrap_or_else(|e| panic!("{}: {}", e.code().as_str(), e.message))
}

/// The period at which the design misses setup after routing and the repair wins slack back.
const PERIOD: f64 = 0.9;

/// The worst hold slack of the start, in ps, with the hold uncertainty `u` ns.
fn start_hold(u: f64) -> f64 {
    let dir = tempfile::tempdir().unwrap();
    let (reg, mut c) = routed(dir.path(), PERIOD, u);
    repair(&reg, &mut c, 1)["before"]["hold_wns_ps"]
        .as_f64()
        .unwrap()
}

#[test]
fn the_database_is_the_same_at_1_and_4_threads() {
    // One folder for both, so the constraint files of the two designs have the same path.
    let dir = tempfile::tempdir().unwrap();
    let (reg, mut one) = routed(dir.path(), PERIOD, 0.0);
    let (_, mut four) = routed(dir.path(), PERIOD, 0.0);
    let start = one.db.snapshot();
    let (a, b) = (repair(&reg, &mut one, 1), repair(&reg, &mut four, 4));
    // A real round ran and was kept.
    assert!(a["rounds_kept"].as_u64().unwrap() >= 1, "{a}");
    assert!(!one.db.snapshot().design.content_eq(&start.design));
    assert_eq!(a, b);
    assert!(
        one.db
            .snapshot()
            .design
            .content_eq(&four.db.snapshot().design),
        "cells, wires or parasitics differ between 1 and 4 threads"
    );
}

#[test]
fn a_real_round_that_takes_hold_below_zero_is_taken_back_and_the_design_is_the_start() {
    // The hold uncertainty sets the hold slack of the start to +5 ps. The repair speeds up the
    // path that the hold check reads, so the round ends below 0.
    let u = (start_hold(0.0) - 5.0) / 1000.0;
    let dir = tempfile::tempdir().unwrap();
    let (reg, mut c) = routed(dir.path(), PERIOD, u);
    let start = c.db.snapshot();
    let out = repair(&reg, &mut c, 1);
    let hold = out["before"]["hold_wns_ps"].as_f64().unwrap();
    assert!((hold - 5.0).abs() < 0.01, "{out}");
    assert_eq!(out["stop"], "rejected", "{out}");
    assert_eq!(out["rounds_kept"], 0, "{out}");
    assert_eq!(out["rounds"][0]["kept"], false, "{out}");
    assert!(
        out["rounds"][0]["after"]["hold_wns_ps"].as_f64().unwrap() < 0.0,
        "{out}"
    );
    assert_eq!(out["after"], out["before"], "{out}");
    let notes = emitted(&mut c);
    assert!(
        notes
            .iter()
            .any(|d| d.code().as_str() == "RTE0082" && d.message.contains("worst hold slack")),
        "{notes:?}"
    );
    assert!(
        c.db.snapshot().design.content_eq(&start.design),
        "the design is not the one the step started with"
    );
}
