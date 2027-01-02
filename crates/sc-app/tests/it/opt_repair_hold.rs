//! The phase `hold` of `optimize` on placed sky130 netlists (needs `SC_SKY130_HD`): a
//! hold violation fixed by delay buffers with setup unchanged, a round that would break a setup
//! endpoint undone, the limits of slew and capacitance, the removal of a surplus hold buffer,
//! the mark that keeps the phase `design_rules` and `remove_buffers` from taking hold buffers out,
//! and 1 and 8 threads equal.
#![allow(
    clippy::unwrap_used,
    clippy::too_many_lines,
    clippy::type_complexity,
    clippy::cast_possible_truncation,
    reason = "test code"
)]

use std::fmt::Write as _;
use std::path::Path;

use craft_api::knob::KnobValue;
use craft_core::id::InstId;
use craft_core::names::NameLookup;
use craft_db::view::{ViewOpts, view};
use craft_db::{Design, InstOrigin};
use craft_kernel::Ctx;
use serde_json::{Value, json};

use super::synth_check::{call, ctx, emitted, registry};

const BUF: &str = "sky130_fd_sc_hd__buf_1";
const DFF: &str = "sky130_fd_sc_hd__dfxtp_1";

/// Input `a` behind a `buf_1` `d` drives the data pins of `n` flops.
fn design(n: usize) -> String {
    let mut v = String::from("module top (input clk, input a, output z);\n  wire w;\n");
    v.push_str("  assign z = 1'b0;\n");
    writeln!(v, "  {BUF} d (.A(a), .X(w));").unwrap();
    for i in 0..n {
        writeln!(
            v,
            "  wire q{i};\n  {DFF} f{i} (.CLK(clk), .D(w), .Q(q{i}));"
        )
        .unwrap();
    }
    v.push_str("endmodule\n");
    v
}

/// `a` arrives early (a hold violation of about `-min` ns less the hold time) and late by
/// `max` ns (the setup slack is the period less that).
fn sdc(period: f64, max: f64, min: f64, extra: &str) -> String {
    format!(
        "create_clock -name clk -period {period} [get_ports clk]\n\
         set_input_transition 0.02 [get_ports a]\n\
         set_input_delay -max {max} -clock clk [get_ports a]\n\
         set_input_delay -min {min} -clock clk [get_ports a]\n\
         set_output_delay 0.1 -clock clk [get_ports z]\n{extra}"
    )
}

fn knob(c: &mut Ctx, k: &str, v: KnobValue) {
    c.env.knobs.insert(k.to_owned(), v);
}

fn start(dir: &Path, v: &str, s: &str) -> (std::sync::Arc<sc_app::Registry>, Ctx) {
    let reg = registry();
    let mut c = ctx(&reg, None, true);
    knob(&mut c, "timing.wire", KnobValue::Str("steiner".into()));
    knob(
        &mut c,
        "timing.delay_calc",
        KnobValue::Str("correlate".into()),
    );
    let (vf, sf) = (dir.join("d.v"), dir.join("d.sdc"));
    std::fs::write(&vf, v).unwrap();
    std::fs::write(&sf, s).unwrap();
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
    let _ = emitted(&mut c);
    (reg, c)
}

fn inst(d: &Design, name: &str) -> Option<InstId> {
    (0..d.insts.len())
        .map(InstId::new)
        .find(|&i| d.insts.is_alive(i) && d.inst_name(i) == name)
}

fn text(d: &Design) -> std::collections::BTreeMap<String, Vec<String>> {
    view(
        d,
        ViewOpts {
            sorted: true,
            connected_only: true,
        },
    )
}

thread_local! {
    static SEEN: std::cell::RefCell<Vec<(String, String)>> = const { std::cell::RefCell::new(Vec::new()) };
}

fn hold(reg: &sc_app::Registry, c: &mut Ctx, threads: usize, params: Value) -> Value {
    // These tests judge the repair, not the placement of its cells: they stay where they are
    // unless a test asks (`legalize_changed` not given follows the legality of the design).
    let mut params = params;
    if params.get("legalize_changed").is_none() {
        params["legalize_changed"] = json!(false);
    }
    let out = craft_kernel::run_at(threads, || call(reg, c, "optimize", params))
        .unwrap()
        .unwrap_or_else(|e| panic!("{}: {}", e.code().as_str(), e.message));
    let out = out["phases"][0]["hold"].clone();
    let ds: Vec<(String, String)> = emitted(c)
        .iter()
        .map(|d| (d.code().as_str().to_owned(), d.message.clone()))
        .collect();
    if std::env::var_os("HOLD_DEBUG").is_some() {
        for (k, m) in &ds {
            eprintln!("{k}: {m}");
        }
    }
    SEEN.with(|s| *s.borrow_mut() = ds);
    out
}

/// The codes of the diagnostics of the last `hold` run.
fn codes() -> Vec<String> {
    SEEN.with(|s| s.borrow().iter().map(|d| d.0.clone()).collect())
}

fn f(v: &Value) -> f64 {
    v.as_f64().unwrap()
}

/// The flat count of live instances whose origin is `o`.
fn origin_count(c: &Ctx, o: InstOrigin) -> usize {
    let snap = c.db.snapshot();
    let d = &snap.design;
    (0..d.insts.len())
        .map(InstId::new)
        .filter(|&i| d.insts.is_alive(i) && d.insts.origin_of(i) == o)
        .count()
}

/// A hold violation is fixed by delay buffers; the setup slack of the endpoints does not move
/// below its start and the buffers are marked `Hold`.
#[test]
fn a_hold_violation_is_fixed_by_buffers_and_setup_stays_met() {
    let dir = tempfile::tempdir().unwrap();
    let (reg, mut c) = start(dir.path(), &design(2), &sdc(10.0, 0.1, -0.3, ""));
    let out = hold(&reg, &mut c, 1, json!({"phases": ["hold"]}));
    assert!(f(&out["start"]["hold_wns_ps"]) < -50.0, "{out}");
    assert!(f(&out["end"]["hold_wns_ps"]) >= 0.0, "{out}");
    assert_eq!(out["end"]["hold_tns_ps"], 0.0, "{out}");
    let h = &out["hold"];
    assert!(h["buffers_inserted"].as_u64().unwrap() >= 1, "{out}");
    assert_eq!(
        h["inserted"].as_array().unwrap().len() as u64,
        h["buffers_inserted"].as_u64().unwrap()
    );
    assert!(f(&h["area_added_um2"]) > 0.0, "{out}");
    let first = &h["inserted"][0];
    assert!(first["sink_pin"].as_str().unwrap().contains("/D"), "{out}");
    assert!(
        first["driver_pin"].as_str().unwrap().contains("/X"),
        "{out}"
    );
    // No setup endpoint violates: the slack the buffers use was there to spend.
    assert!(f(&out["end"]["setup_wns_ps"]) > 0.0, "{out}");
    assert_eq!(out["end"]["violating"], 0, "{out}");
    assert_eq!(out["end"]["setup_tns_ps"], 0.0, "{out}");
    assert_eq!(
        origin_count(&c, InstOrigin::Hold) as u64,
        h["buffers_inserted"].as_u64().unwrap()
    );
    assert_eq!(origin_count(&c, InstOrigin::Repair), 0);
    let rounds = out["rounds"].as_array().unwrap();
    assert!(rounds.iter().all(|r| r["phase"] == "hold"), "{out}");
    assert_eq!(out["stop"], "clean", "{out}");
}

/// The only way to fix hold here is a buffer in front of the data pin, and the setup slack of
/// that endpoint is a few ps: no buffer fits below its setup floor, so the endpoint gets no move
/// (`OPT0063`, counted in `setup_blocked`) and the design is as it was.
#[test]
fn an_endpoint_whose_setup_slack_cannot_pay_for_a_buffer_gets_no_move() {
    let dir = tempfile::tempdir().unwrap();
    // Setup slack of the flops: 1.0 - 0.8 - the path, a few ps; hold violation of 300 ps.
    let (reg, mut c) = start(dir.path(), &design(2), &sdc(1.0, 0.8, -0.3, ""));
    let before = text(&c.db.snapshot().design);
    let out = hold(&reg, &mut c, 1, json!({"phases": ["hold"]}));
    let cs = codes();
    assert_eq!(out["kept_rounds"], 0, "{out}");
    assert_eq!(out["hold"]["buffers_inserted"], 0, "{out}");
    assert_eq!(out["hold"]["setup_blocked"], 2, "{out}");
    assert!(cs.contains(&"OPT0063".to_owned()), "{cs:?}");
    assert_eq!(out["end"], out["start"], "{out}");
    assert_eq!(text(&c.db.snapshot().design), before);
}

/// With the setup slack to pay for it a buffer goes in, and an endpoint that cannot pay for one
/// is left alone in the same run: the one that can is fixed and the round is not undone.
#[test]
fn endpoints_that_can_pay_are_fixed_while_those_that_cannot_are_left() {
    let dir = tempfile::tempdir().unwrap();
    // `a` feeds two flops with setup room; `b` feeds one with none.
    let v = format!(
        "module top (input clk, input a, input b, output z);\n  wire w1, w2, q0, q1, q2;\n  assign z = 1'b0;\n  \
         {BUF} u1 (.A(a), .X(w1));\n  {BUF} u2 (.A(b), .X(w2));\n  \
         {DFF} f0 (.CLK(clk), .D(w1), .Q(q0));\n  {DFF} f1 (.CLK(clk), .D(w1), .Q(q1));\n  \
         {DFF} f2 (.CLK(clk), .D(w2), .Q(q2));\nendmodule\n"
    );
    let s = "create_clock -name clk -period 1.0 [get_ports clk]\n\
             set_input_transition 0.02 [get_ports {a b}]\n\
             set_input_delay -max 0.1 -clock clk [get_ports a]\n\
             set_input_delay -min -0.3 -clock clk [get_ports a]\n\
             set_input_delay -max 0.8 -clock clk [get_ports b]\n\
             set_input_delay -min -0.3 -clock clk [get_ports b]\n\
             set_output_delay 0.1 -clock clk [get_ports z]\n";
    let (reg, mut c) = start(dir.path(), &v, s);
    let out = hold(&reg, &mut c, 1, json!({"phases": ["hold"]}));
    assert_eq!(out["hold"]["buffers_inserted"], 2, "{out}");
    assert!(out["hold"]["setup_blocked"].as_u64().unwrap() >= 1, "{out}");
    assert!(out["rounds"][0]["kept"] == true, "{out}");
    let sinks: Vec<&str> = out["hold"]["inserted"]
        .as_array()
        .unwrap()
        .iter()
        .map(|b| b["sink_pin"].as_str().unwrap())
        .collect();
    assert!(sinks.iter().all(|s| !s.starts_with("f2/")), "{sinks:?}");
    assert!(
        f(&out["end"]["setup_wns_ps"]) >= f(&out["start"]["setup_wns_ps"]) - 1e-6,
        "{out}"
    );
}

/// A buffer of a hold run whose slack is above its delay is taken out, and the setup slack
/// gets better by it.
#[test]
fn a_surplus_hold_buffer_is_taken_out() {
    let dir = tempfile::tempdir().unwrap();
    let v = format!(
        "module top (input clk, input a, output z);\n  wire w1, w2, q0;\n  assign z = 1'b0;\n  \
         {BUF} u (.A(a), .X(w1));\n  {BUF} h (.A(w1), .X(w2));\n  \
         {DFF} f0 (.CLK(clk), .D(w2), .Q(q0));\nendmodule\n"
    );
    let (reg, mut c) = start(dir.path(), &v, &sdc(10.0, 0.1, 0.5, ""));
    {
        let snap = c.db.snapshot();
        let h = inst(&snap.design, "h").unwrap();
        let mut t = c.db.begin();
        t.set_inst_origin(h, InstOrigin::Hold).unwrap();
        let _ = t.commit("mark");
    }
    let out = hold(&reg, &mut c, 1, json!({"phases": ["hold"]}));
    assert_eq!(out["stop"], "clean", "{out}");
    assert_eq!(out["hold"]["buffers_removed"], 1, "{out}");
    assert_eq!(out["hold"]["removed"], json!(["h"]), "{out}");
    assert!(f(&out["hold"]["area_added_um2"]) < 0.0, "{out}");
    let snap = c.db.snapshot();
    assert!(inst(&snap.design, "h").is_none());
    assert!(inst(&snap.design, "u").is_some());
    assert!(
        f(&out["end"]["setup_wns_ps"]) > f(&out["start"]["setup_wns_ps"]),
        "{out}"
    );
    assert!(f(&out["end"]["hold_wns_ps"]) >= 0.0, "{out}");
}

/// A surplus buffer that holds a hold endpoint above zero stays.
#[test]
fn a_hold_buffer_that_is_needed_stays() {
    let dir = tempfile::tempdir().unwrap();
    let v = format!(
        "module top (input clk, input a, output z);\n  wire w1, w2, q0;\n  assign z = 1'b0;\n  \
         {BUF} u (.A(a), .X(w1));\n  {BUF} h (.A(w1), .X(w2));\n  \
         {DFF} f0 (.CLK(clk), .D(w2), .Q(q0));\nendmodule\n"
    );
    // The hold slack of f0 is below the delay of `h`: taking `h` out would break it.
    let (reg, mut c) = start(dir.path(), &v, &sdc(10.0, 0.1, -0.17, ""));
    let snap = c.db.snapshot();
    let h = inst(&snap.design, "h").unwrap();
    let mut t = c.db.begin();
    t.set_inst_origin(h, InstOrigin::Hold).unwrap();
    let _ = t.commit("mark");
    let out = hold(&reg, &mut c, 1, json!({"phases": ["hold"]}));
    assert_eq!(out["hold"]["buffers_removed"], 0, "{out}");
    assert!(f(&out["start"]["hold_wns_ps"]) >= 0.0, "{out}");
    assert!(f(&out["start"]["hold_wns_ps"]) < 100.0, "{out}");
    assert!(inst(&c.db.snapshot().design, "h").is_some());
}

/// The mark `Hold` keeps `remove_buffers` and the phase `design_rules` from taking a hold buffer
/// out; the same buffer marked `Repair` is taken out by `remove_buffers`.
#[test]
fn design_rule_steps_leave_hold_buffers_in_place() {
    let dir = tempfile::tempdir().unwrap();
    let (reg, mut c) = start(dir.path(), &design(2), &sdc(10.0, 0.1, -0.3, ""));
    let out = hold(&reg, &mut c, 1, json!({"phases": ["hold"]}));
    let n = out["hold"]["buffers_inserted"].as_u64().unwrap() as usize;
    assert!(n >= 1, "{out}");
    let names: Vec<String> = out["hold"]["inserted"]
        .as_array()
        .unwrap()
        .iter()
        .map(|b| b["name"].as_str().unwrap().to_owned())
        .collect();
    let _ = emitted(&mut c);
    call(
        &reg,
        &mut c,
        "optimize",
        json!({"phases": ["design_rules"]}),
    )
    .unwrap();
    let snap = c.db.snapshot();
    for nm in &names {
        assert!(inst(&snap.design, nm).is_some(), "{nm} after repair_design");
    }
    let _ = call(&reg, &mut c, "remove_buffers", json!({}));
    let snap = c.db.snapshot();
    for nm in &names {
        assert!(
            inst(&snap.design, nm).is_some(),
            "{nm} after remove_buffers"
        );
    }
    assert_eq!(origin_count(&c, InstOrigin::Hold), n);
    // The contrast: marked `Repair`, the same buffers go.
    {
        let mut t = c.db.begin();
        for nm in &names {
            t.set_inst_origin(inst(&snap.design, nm).unwrap(), InstOrigin::Repair)
                .unwrap();
        }
        let _ = t.commit("mark");
    }
    let _ = emitted(&mut c);
    call(&reg, &mut c, "remove_buffers", json!({})).unwrap();
    let snap = c.db.snapshot();
    for nm in &names {
        assert!(inst(&snap.design, nm).is_none(), "{nm} marked Repair");
    }
}

/// A buffer whose output would break a capacitance or slew limit is not taken: the endpoint
/// gets no move (`OPT0063`) while the same design with the limit away is fixed.
#[test]
fn a_buffer_that_breaks_a_slew_or_capacitance_limit_is_not_taken() {
    for limit in [
        "set_max_capacitance 0.0005 [current_design]\n",
        "set_max_transition 0.001 [current_design]\n",
    ] {
        let dir = tempfile::tempdir().unwrap();
        let (reg, mut c) = start(dir.path(), &design(2), &sdc(10.0, 0.1, -0.3, limit));
        let out = hold(&reg, &mut c, 1, json!({"phases": ["hold"]}));
        let cs = codes();
        assert_eq!(out["hold"]["buffers_inserted"], 0, "{limit}: {out}");
        assert!(cs.contains(&"OPT0063".to_owned()), "{limit}: {cs:?}");
        assert_eq!(origin_count(&c, InstOrigin::Hold), 0);
    }
    let dir = tempfile::tempdir().unwrap();
    let (reg, mut c) = start(dir.path(), &design(2), &sdc(10.0, 0.1, -0.3, ""));
    let out = hold(&reg, &mut c, 1, json!({"phases": ["hold"]}));
    assert!(
        out["hold"]["buffers_inserted"].as_u64().unwrap() >= 1,
        "{out}"
    );
}

/// `legalize_changed` places the buffers on legal sites and the design is legal after.
#[test]
fn the_buffers_are_placed_with_legalize_changed() {
    let dir = tempfile::tempdir().unwrap();
    let (reg, mut c) = start(dir.path(), &design(8), &sdc(10.0, 0.1, -0.3, ""));
    let out = hold(
        &reg,
        &mut c,
        1,
        json!({"phases": ["hold"], "legalize_changed": true}),
    );
    assert!(
        out["hold"]["buffers_inserted"].as_u64().unwrap() >= 1,
        "{out}"
    );
    assert!(out["legalized"]["cells"].as_u64().unwrap() >= 1, "{out}");
    assert!(
        f(&out["end"]["hold_wns_ps"]) >= -1e-9 || out["undone"] == true,
        "{out}"
    );
    call(&reg, &mut c, "place.check", json!({"require": "legal"})).unwrap();
}

/// Inputs `a` and `b`, each behind a `buf_1` in front of the data pin of a flop, and a chain of
/// 60 buffers of no timing, which makes the core large enough for the new cells.
fn two_groups() -> String {
    let mut v = format!(
        "module top (input clk, input a, input b, input c, output z);\n  \
         wire wa, wb, qa, qb, n0;\n  assign n0 = c;\n  assign z = 1'b0;\n  \
         {BUF} da (.A(a), .X(wa));\n  {BUF} db (.A(b), .X(wb));\n  \
         {DFF} fa (.CLK(clk), .D(wa), .Q(qa));\n  {DFF} fb (.CLK(clk), .D(wb), .Q(qb));\n"
    );
    for i in 0..60 {
        let n = i + 1;
        writeln!(v, "  wire n{n};\n  {BUF} x{i} (.A(n{i}), .X(n{n}));").unwrap();
    }
    v.push_str("endmodule\n");
    v
}

/// The run of the hold repair on `two_groups`, with the data of `a` late by `late` ns, so that its
/// endpoint has little setup slack left after its buffers.
fn two_groups_run(late: f64) -> (Value, Vec<(String, String)>) {
    let dir = tempfile::tempdir().unwrap();
    let extra = "set_input_transition 0.02 [get_ports b]\n\
                 set_input_delay -max 0.1 -clock clk [get_ports b]\n\
                 set_input_delay -min -1.5 -clock clk [get_ports b]\n";
    let (reg, mut c) = start(dir.path(), &two_groups(), &sdc(10.0, late, -1.5, extra));
    knob(&mut c, "wire.signal_r_kohm_per_um", KnobValue::Float(0.1));
    knob(&mut c, "wire.signal_c_ff_per_um", KnobValue::Float(1.0));
    let out = hold(
        &reg,
        &mut c,
        1,
        json!({"phases": ["hold"], "legalize_changed": true, "hold_max_rounds": 12}),
    );
    (out, SEEN.with(|s| s.borrow().clone()))
}

/// The placement of the buffers takes the setup slack of the endpoint of `a` below zero. Only
/// moves on that endpoint are taken back: the endpoint of `b` keeps its whole repair, and the
/// one of `a` the part that it can pay for.
#[test]
fn a_placement_that_harms_one_endpoint_takes_back_the_moves_on_it_alone() {
    let (out, notes) = two_groups_run(8.4);
    let of = |code: &str| notes.iter().filter(|n| n.0 == code).count();
    assert_eq!(
        (of("OPT0306"), of("OPT0066"), of("OPT0065")),
        (1, 0, 0),
        "{notes:?}"
    );
    let note = &notes.iter().find(|n| n.0 == "OPT0306").unwrap().1;
    let slack = f(&out["hold"]["placement_setup_worst_ps"]);
    let named = format!("(the worst: setup endpoint `fa/D`, {slack:.1} ps)");
    assert!(slack < 0.0 && note.contains(&named), "{note}");
    assert_eq!(out["hold"]["placement_moves_left_out"], 1, "{out}");
    assert_eq!(out["placement_kept_rounds"], out["kept_rounds"], "{out}");
    assert_eq!(out["undone_rounds"].as_u64(), Some(1), "{out}");
    assert_eq!(out["hold"]["hold_endpoints_left"], 1, "{out}");
    assert!(f(&out["end"]["setup_wns_ps"]) >= 0.0, "{out}");
    // The endpoint left is better than at its start, when both were about 1 300 ps below zero.
    assert!(f(&out["start"]["hold_wns_ps"]) < -1200.0, "{out}");
    assert!(f(&out["end"]["hold_wns_ps"]) > -300.0, "{out}");
    let list = out["hold"]["inserted"].as_array().unwrap();
    let on = |sink: &str| list.iter().filter(|b| b["sink_pin"] == sink).count();
    assert!(on("fa/D") >= 1 && on("fb/D") > on("fa/D"), "{out}");
}

/// `max_rounds` of 0 is `OPT0067`.
#[test]
fn zero_rounds_is_an_error() {
    let dir = tempfile::tempdir().unwrap();
    let (reg, mut c) = start(dir.path(), &design(2), &sdc(10.0, 0.1, -0.3, ""));
    let e = call(
        &reg,
        &mut c,
        "optimize",
        json!({"phases": ["hold"], "hold_max_rounds": 0}),
    )
    .unwrap_err();
    assert_eq!(e.code().as_str(), "OPT0067");
}

fn run_at(
    threads: usize,
) -> (
    Value,
    Vec<String>,
    std::collections::BTreeMap<String, Vec<String>>,
) {
    let dir = tempfile::tempdir().unwrap();
    let (reg, mut c) = start(dir.path(), &design(40), &sdc(10.0, 0.1, -0.2, ""));
    knob(
        &mut c,
        "run.threads",
        KnobValue::Int(i64::try_from(threads).unwrap()),
    );
    let out = hold(
        &reg,
        &mut c,
        threads,
        json!({"phases": ["hold"], "legalize_changed": true}),
    );
    let cs = codes();
    (out, cs, text(&c.db.snapshot().design))
}

/// The result, the notes and the design are the same at 1 and 8 threads.
#[test]
fn the_hold_repair_is_the_same_at_1_and_8_threads() {
    assert_eq!(run_at(1), run_at(8));
}

/// The net of pin `pin` of instance `name`.
fn net_of(d: &Design, name: &str, pin: &str) -> Option<craft_core::id::NetId> {
    let i = inst(d, name)?;
    d.pins_of(i)
        .into_iter()
        .find(|&p| d.name(*d.pins.port.get(p.raw())) == pin)
        .and_then(|p| *d.pins.net.get(p.raw()))
}

/// Each entry of `inserted` names the buffer that stands in front of its sink pin: the cell is
/// the cell of the instance, and the output net of the instance is the net of the sink pin.
#[test]
fn the_inserted_list_pairs_each_buffer_with_its_pins() {
    let dir = tempfile::tempdir().unwrap();
    let (reg, mut c) = start(dir.path(), &design(6), &sdc(10.0, 0.1, -0.3, ""));
    let out = hold(&reg, &mut c, 1, json!({"phases": ["hold"]}));
    let list = out["hold"]["inserted"].as_array().unwrap();
    assert_eq!(list.len(), 6, "{out}");
    let snap = c.db.snapshot();
    let d = &snap.design;
    let libs = d.libs.as_deref().unwrap();
    for b in list {
        let name = b["name"].as_str().unwrap();
        let i = inst(d, name).unwrap();
        let craft_db::MasterRef::LibCell(m) = *d.insts.master.get(i.raw()) else {
            panic!("{name} is not a leaf cell");
        };
        assert_eq!(libs.master(m).name, b["cell"].as_str().unwrap(), "{out}");
        let sink = b["sink_pin"].as_str().unwrap();
        let (flop, pin) = sink.split_once('/').unwrap();
        assert_eq!(net_of(d, flop, pin), net_of(d, name, "X"), "{name}: {out}");
    }
}

/// A deficit that one round of the allowed delay cells cannot cover takes more rounds, and a
/// buffer of an earlier round is sized to a slower cell instead of a second one chained.
#[test]
fn a_deficit_beyond_one_cell_takes_rounds_and_sizes_the_buffer_of_the_command() {
    let dir = tempfile::tempdir().unwrap();
    let (reg, mut c) = start(dir.path(), &design(2), &sdc(10.0, 0.1, -0.9, ""));
    // Only the small buffers: a round adds at most their delay.
    knob(
        &mut c,
        "synth.dont_use",
        KnobValue::List(vec![
            "*dly*".to_owned(),
            "*clkbuf*".to_owned(),
            "*buf_8".to_owned(),
            "*buf_16".to_owned(),
            "*clkdlybuf*".to_owned(),
            "*lpflow*".to_owned(),
        ]),
    );
    let out = hold(
        &reg,
        &mut c,
        1,
        json!({"phases": ["hold"], "hold_max_rounds": 12}),
    );
    let rounds = out["rounds"].as_array().unwrap();
    assert!(rounds.len() >= 2, "{out}");
    assert!(
        f(&out["end"]["hold_wns_ps"]) > f(&out["start"]["hold_wns_ps"]),
        "{out}"
    );
    // Two flops: a sized buffer is no second buffer.
    assert!(out["hold"]["buffers_inserted"].as_u64().unwrap() <= 2 * rounds.len() as u64);
}

/// `w` drives `f0` (hold violation, setup room) and a chain of buffers to `f1` (setup
/// violation at the start): the buffer in front of `f0` changes the load on `w` and with it the
/// setup slack of `f1` by a fraction of a picosecond.
fn ripple_design() -> (String, String) {
    let v = format!(
        "module top (input clk, input a, output z);\n  wire w, c1, c2, c3, q0, q1;\n  assign z = 1'b0;\n  \
         sky130_fd_sc_hd__buf_16 u (.A(a), .X(w));\n  {DFF} f0 (.CLK(clk), .D(w), .Q(q0));\n  \
         {BUF} g1 (.A(w), .X(c1));\n  {BUF} g2 (.A(c1), .X(c2));\n  {BUF} g3 (.A(c2), .X(c3));\n  \
         {DFF} f1 (.CLK(clk), .D(c3), .Q(q1));\nendmodule\n"
    );
    (v, sdc(0.93, 0.5, -0.25, ""))
}

/// The ripple knob at 0 is the strict guard: a round whose buffer moves the setup slack of a
/// sibling endpoint that already violates by a fraction of a picosecond is undone (`OPT0061`);
/// at the default 0.5 ps the round is kept.
#[test]
fn the_ripple_knob_decides_whether_a_tiny_shift_of_a_sibling_undoes_the_round() {
    let (v, s) = ripple_design();
    let run_with = |ripple: Option<f64>| {
        let dir = tempfile::tempdir().unwrap();
        let (reg, mut c) = start(dir.path(), &v, &s);
        if let Some(r) = ripple {
            knob(&mut c, "opt.repair_timing.ripple_ps", KnobValue::Float(r));
        }
        let out = hold(&reg, &mut c, 1, json!({"phases": ["hold"]}));
        (out, codes())
    };
    let (kept, _) = run_with(None);
    assert!(f(&kept["start"]["setup_wns_ps"]) < 0.0, "{kept}");
    assert!(
        kept["hold"]["buffers_inserted"].as_u64().unwrap() >= 1,
        "{kept}"
    );
    let (strict, cs) = run_with(Some(0.0));
    assert_eq!(strict["hold"]["buffers_inserted"], 0, "{strict}");
    assert!(cs.contains(&"OPT0061".to_owned()), "{cs:?}");
}

/// A negative ripple is `OPT0070`.
#[test]
fn a_negative_ripple_is_an_error() {
    let dir = tempfile::tempdir().unwrap();
    let (reg, mut c) = start(dir.path(), &design(2), &sdc(10.0, 0.1, -0.3, ""));
    knob(
        &mut c,
        "opt.repair_timing.ripple_ps",
        KnobValue::Float(-0.1),
    );
    // Only the phase `hold` reads the ripple.
    let e = call(&reg, &mut c, "optimize", json!({"phases": ["hold"]})).unwrap_err();
    assert_eq!(e.code().as_str(), "OPT0070");
}

/// A mark that goes with a removed net is told: `remove_buffers` takes out a buffer whose
/// output net is a boundary net of an arithmetic region, the region is dissolved in the same
/// commit and the note `DB0016` reaches the command's diagnostics.
#[test]
fn removing_a_buffer_on_a_role_net_dissolves_the_region_with_a_note() {
    use craft_db::{ArithKind, ArithRecord, Role};
    let dir = tempfile::tempdir().unwrap();
    let (reg, mut c) = start(dir.path(), &design(2), &sdc(10.0, 0.1, -0.3, ""));
    let out = hold(&reg, &mut c, 1, json!({"phases": ["hold"]}));
    let names: Vec<String> = out["hold"]["inserted"]
        .as_array()
        .unwrap()
        .iter()
        .map(|b| b["name"].as_str().unwrap().to_owned())
        .collect();
    assert!(!names.is_empty(), "{out}");
    let snap = c.db.snapshot();
    let buf = inst(&snap.design, &names[0]).unwrap();
    // Every net of the buffer is a role of one adder region: the one it drives goes with it.
    let nets: Vec<_> = snap
        .design
        .pins_of(buf)
        .into_iter()
        .filter_map(|p| *snap.design.pins.net.get(p.raw()))
        .collect();
    let region = {
        let mut t = c.db.begin();
        for nm in &names {
            t.set_inst_origin(inst(&snap.design, nm).unwrap(), InstOrigin::Repair)
                .unwrap();
        }
        let r = t.add_dp_region_with(
            "add",
            ArithRecord {
                kind: ArithKind::Add,
                width: 1,
                parent: None,
                arch: 0,
            },
        );
        let roles = nets
            .iter()
            .enumerate()
            .map(|(i, n)| (Role::Sum(i as u32), Some(*n), false))
            .collect();
        t.set_dp_ports(r, roles).unwrap();
        let _ = t.commit("mark");
        r
    };
    let _ = emitted(&mut c);
    call(&reg, &mut c, "remove_buffers", json!({})).unwrap();
    let d = c.db.snapshot().design;
    assert!(!d.dp_regions.is_alive(region), "the region is dissolved");
    let notes = emitted(&mut c);
    assert!(
        notes.iter().any(|n| n.code().as_str() == "DB0016"),
        "{notes:?}"
    );
}

/// A plain `optimize` reads its point from the design. On a legal placement with no clock tree
/// it is the stage `legal`: no hold repair (the clocks are ideal) and the changed cells are
/// placed. After the clock tree it is `post_cts`: the phase `hold` runs and repairs the
/// violation, and the note `OPT0303` says what it chose.
#[test]
fn a_plain_optimize_after_the_clock_tree_repairs_hold() {
    let names = |out: &Value| -> Vec<String> {
        out["phases"]
            .as_array()
            .unwrap()
            .iter()
            .map(|p| p["phase"].as_str().unwrap().to_owned())
            .collect()
    };
    let dir = tempfile::tempdir().unwrap();
    let (reg, mut c) = start(dir.path(), &design(40), &sdc(10.0, 0.1, -0.55, ""));
    let out = call(&reg, &mut c, "optimize", json!({})).unwrap();
    assert_eq!(out["stage"], "legal", "{out}");
    assert_eq!(names(&out), ["design_rules", "setup", "recovery"]);
    let notes: Vec<String> = emitted(&mut c)
        .iter()
        .filter(|d| d.code().as_str() == "OPT0303")
        .map(|d| d.message.clone())
        .collect();
    assert_eq!(notes.len(), 1, "{notes:?}");
    assert!(notes[0].contains("chose `legal`"), "{notes:?}");
    assert!(notes[0].contains("placed on free sites"), "{notes:?}");
    // After the tree.
    let dir = tempfile::tempdir().unwrap();
    let (reg, mut c) = start(dir.path(), &design(40), &sdc(10.0, 0.1, -0.55, ""));
    knob(
        &mut c,
        "cts.cells",
        KnobValue::List(vec![
            "sky130_fd_sc_hd__clkbuf_4".to_owned(),
            "sky130_fd_sc_hd__clkbuf_8".to_owned(),
        ]),
    );
    call(&reg, &mut c, "cts.build", json!({})).unwrap();
    let _ = emitted(&mut c);
    // The stage is read from the design; the cells stay where they are (the placed buffers of
    // this small design are judged by the placement and taken back, which the test is not about).
    let out = call(&reg, &mut c, "optimize", json!({"legalize_changed": false})).unwrap();
    assert_eq!(out["stage"], "post_cts", "{out}");
    assert_eq!(names(&out), ["design_rules", "setup", "hold", "recovery"]);
    let h = out["phases"]
        .as_array()
        .unwrap()
        .iter()
        .find(|p| p["phase"] == "hold")
        .unwrap();
    assert!(f(&h["hold"]["start"]["hold_wns_ps"]) < 0.0, "{h}");
    assert!(
        h["hold"]["hold"]["buffers_inserted"].as_u64().unwrap() >= 1,
        "{h}"
    );
    assert!(
        f(&h["hold"]["end"]["hold_wns_ps"]) > f(&h["hold"]["start"]["hold_wns_ps"]),
        "{h}"
    );
    let ds = emitted(&mut c);
    let note = ds.iter().find(|d| d.code().as_str() == "OPT0303").unwrap();
    assert!(
        note.message.contains("chose `post_cts`"),
        "{}",
        note.message
    );
}

/// With no parameter at all a plain `optimize` after the clock tree repairs the hold violation of
/// two endpoints, places the delay buffers on free sites of the legal placement and keeps them;
/// the other endpoints have hold slack to spare.
#[test]
fn a_plain_optimize_after_the_clock_tree_places_and_keeps_its_hold_buffers() {
    let dir = tempfile::tempdir().unwrap();
    // `a` arrives early and feeds two flops; `b` arrives late enough and feeds the rest.
    let mut v = String::from(
        "module top (input clk, input a, input b, output z);\n  wire w1, w2;\n  assign z = 1'b0;\n",
    );
    writeln!(
        v,
        "  {BUF} u1 (.A(a), .X(w1));\n  {BUF} u2 (.A(b), .X(w2));"
    )
    .unwrap();
    for i in 0..40 {
        let d = if i < 2 { "w1" } else { "w2" };
        writeln!(
            v,
            "  wire q{i};\n  {DFF} f{i} (.CLK(clk), .D({d}), .Q(q{i}));"
        )
        .unwrap();
    }
    v.push_str("endmodule\n");
    let s = "create_clock -name clk -period 10.0 [get_ports clk]\n\
             set_input_transition 0.02 [get_ports {a b}]\n\
             set_input_delay -max 0.1 -clock clk [get_ports {a b}]\n\
             set_input_delay -min -0.55 -clock clk [get_ports a]\n\
             set_input_delay -min 1.5 -clock clk [get_ports b]\n\
             set_output_delay 0.1 -clock clk [get_ports z]\n";
    let (reg, mut c) = start(dir.path(), &v, s);
    knob(
        &mut c,
        "cts.cells",
        KnobValue::List(vec![
            "sky130_fd_sc_hd__clkbuf_4".to_owned(),
            "sky130_fd_sc_hd__clkbuf_8".to_owned(),
        ]),
    );
    call(&reg, &mut c, "cts.build", json!({})).unwrap();
    let _ = emitted(&mut c);
    let out = call(&reg, &mut c, "optimize", json!({})).unwrap();
    assert_eq!(out["stage"], "post_cts", "{out}");
    let h = out["phases"]
        .as_array()
        .unwrap()
        .iter()
        .find(|p| p["phase"] == "hold")
        .unwrap();
    assert!(f(&h["hold"]["start"]["hold_wns_ps"]) < 0.0, "{h}");
    assert!(f(&h["hold"]["end"]["hold_wns_ps"]) >= 0.0, "{h}");
    assert!(
        h["hold"]["hold"]["buffers_inserted"].as_u64().unwrap() >= 1,
        "{h}"
    );
    assert!(h["hold"]["kept_rounds"].as_u64().unwrap() > 0, "{h}");
    assert!(h["hold"]["legalized"].is_object(), "{h}");
    // The cells it placed leave the clock tree live: a second plain call is at the same point
    // and has no hold violation left to repair.
    let again = call(&reg, &mut c, "optimize", json!({})).unwrap();
    assert_eq!(again["stage"], "post_cts", "{again}");
    let h = again["phases"]
        .as_array()
        .unwrap()
        .iter()
        .find(|p| p["phase"] == "hold")
        .unwrap();
    assert!(f(&h["hold"]["start"]["hold_wns_ps"]) >= 0.0, "{h}");
}
