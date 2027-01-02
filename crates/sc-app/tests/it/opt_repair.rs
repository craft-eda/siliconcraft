//! The repair of the design rules in the stage `buffer` on hand-made sky130 netlists (needs
//! `SC_SKY130_HD`): the pass `repair_design` on the trial placement. A violation that can be
//! repaired is repaired, one that cannot is left and the stop says so, limits on sink pins, the
//! fanout limit and its fallback, the mode `drc`, a failure that takes the commits back, the
//! phases shown live and the result at 1, 8 and 16 threads.
#![allow(
    clippy::unwrap_used,
    clippy::too_many_lines,
    clippy::cast_possible_truncation,
    reason = "test code"
)]

use std::fmt::Write as _;
use std::path::Path;

use craft_api::knob::KnobValue;
use craft_db::MasterRef;
use craft_kernel::Ctx;
use serde_json::{Value, json};

use super::opt_buffer::{BUF, INV, codes, new_buffers, setup_with, sinks};
use super::synth_check::call;

const INV4: &str = "sky130_fd_sc_hd__inv_4";

/// `n` sinks of `inv_4` on net `w`.
pub(super) fn heavy(w: &str, tag: &str, n: usize) -> String {
    let mut s = String::new();
    for i in 0..n {
        writeln!(s, "  wire o{tag}{i};").unwrap();
        writeln!(s, "  {INV4} s{tag}{i} (.A({w}), .Y(o{tag}{i}));").unwrap();
    }
    s
}

/// `inv_1` `d` drives 20 sinks of `inv_4`: over its capacitance and transition limits.
pub(super) fn overloaded() -> String {
    format!(
        "module top (input clk, input a);\n  wire w;\n  {INV} d (.A(a), .Y(w));\n{}endmodule\n",
        heavy("w", "", 20)
    )
}

/// The library cell of the instance `name` of the top module.
pub(super) fn cell_of(c: &Ctx, name: &str) -> String {
    let snap = c.db.snapshot();
    let d = &snap.design;
    let i = (0..d.insts.len())
        .find(|&i| *d.insts.alive.get(i) && d.inst_name(i) == name)
        .unwrap();
    match d.insts.master.get(i) {
        MasterRef::LibCell(l) => d.libs.as_deref().unwrap().master(*l).name.clone(),
        MasterRef::Module(_) => String::new(),
    }
}

pub(super) fn area_of(c: &Ctx, cell: &str) -> f64 {
    let snap = c.db.snapshot();
    let libs = snap.design.libs.as_deref().unwrap();
    libs.master(libs.cell(cell).unwrap()).area_um2.unwrap()
}

pub(super) fn knob(c: &mut Ctx, k: &str, v: KnobValue) {
    c.env.knobs.insert(k.to_owned(), v);
}

/// The violations of the three classes added.
pub(super) fn total(v: &Value) -> u64 {
    ["transition", "capacitance", "fanout"]
        .iter()
        .map(|c| v[c].as_u64().unwrap())
        .sum()
}

#[test]
fn an_overloaded_inv_1_is_repaired() {
    let dir = tempfile::tempdir().unwrap();
    let (reg, mut c) = setup_with(dir.path(), &overloaded(), 1000, "");
    let out = call(&reg, &mut c, "buffer", json!({})).unwrap();
    assert_eq!(out["nets_selected"], 0, "{out}");
    let r = &out["repair"];
    assert_eq!(r["stop"], "clean", "{out}");
    assert!(
        r["upsized"].as_u64().unwrap() + r["buffers"].as_u64().unwrap() >= 1,
        "{out}"
    );
    // With the capacitance of the kit's table (0.2 fF per um on a net of this length) a stronger
    // driver is enough: the repair upsizes it and adds no buffer.
    assert_eq!(r["upsized"], 1, "{out}");
    assert_eq!(r["buffers"], 0, "{out}");
    assert_ne!(cell_of(&c, "d"), INV, "the driver is upsized");
    for class in ["capacitance", "transition", "fanout"] {
        assert_eq!(out["drc_after"][class], 0, "{class}: {out}");
    }
    assert!(total(&out["drc_trees"]) >= 1, "{out}");
    assert_eq!(r["start"], out["drc_trees"], "{out}");
    assert_eq!(r["left"], out["drc_after"], "{out}");
}

/// Three nets that no move can fix: a limit of 0.1 fF on a sink pin, 1 ps of transition on a
/// sink pin and a fanout limit of 0.5 on a sink pin.
pub(super) fn hopeless() -> (String, &'static str) {
    let mut v = String::from(
        "module top (input clk, input a);\n  wire wa, wt, wf;\n  wire oa0, oa1, ot0, ot1, of0, of1, of2;\n",
    );
    writeln!(v, "  {INV} da (.A(a), .Y(wa));").unwrap();
    writeln!(
        v,
        "  {INV} sa0 (.A(wa), .Y(oa0));\n  {INV} sa1 (.A(wa), .Y(oa1));"
    )
    .unwrap();
    writeln!(v, "  {INV} dt (.A(a), .Y(wt));").unwrap();
    writeln!(
        v,
        "  {INV} st0 (.A(wt), .Y(ot0));\n  {INV} st1 (.A(wt), .Y(ot1));"
    )
    .unwrap();
    writeln!(v, "  {INV} df (.A(a), .Y(wf));").unwrap();
    for i in 0..3 {
        writeln!(v, "  {INV} sf{i} (.A(wf), .Y(of{i}));").unwrap();
    }
    v.push_str("endmodule\n");
    (
        v,
        "set_max_capacitance 0.0001 [get_pins sa0/A]\n\
         set_max_transition 0.001 [get_pins st0/A]\n\
         set_max_fanout 0.5 [get_pins sf0/A]\n",
    )
}

#[test]
fn a_case_that_cannot_be_fixed_is_left_and_the_stop_says_so() {
    let (v, sdc) = hopeless();
    let dir = tempfile::tempdir().unwrap();
    let (reg, mut c) = setup_with(dir.path(), &v, 1000, sdc);
    let out = call(&reg, &mut c, "buffer", json!({})).unwrap();
    let r = &out["repair"];
    assert_eq!(r["stop"], "no_move", "{out}");
    assert!(total(&r["left"]) >= 1, "{out}");
    assert_eq!(r["left"], out["drc_after"], "{out}");
}

#[test]
fn set_max_capacitance_on_a_sink_pin_is_counted_and_the_published_repair_leaves_it() {
    let v = format!(
        "module top (input clk, input a);\n  wire w;\n  {INV} d (.A(a), .Y(w));\n{}endmodule\n",
        sinks("w", "", 6)
    );
    let dir = tempfile::tempdir().unwrap();
    let (reg, mut c) = setup_with(
        dir.path(),
        &v,
        1000,
        "set_max_capacitance 0.01 [get_pins s0/A]\n",
    );
    let out = call(&reg, &mut c, "buffer", json!({})).unwrap();
    // The check counts the limit of the sink pin; the repair of the published resizer reads the
    // limits of the driver pins and the nets they drive, and leaves it.
    assert_eq!(out["drc_trees"]["capacitance"], 1, "{out}");
    assert_eq!(out["drc_after"]["capacitance"], 1, "{out}");
    assert_eq!(out["repair"]["stop"], "no_move", "{out}");
}

/// Ten sinks and a fanout limit of 4.
fn ten() -> String {
    format!(
        "module top (input clk, input a);\n  wire w;\n  {BUF} d (.A(a), .X(w));\n{}endmodule\n",
        sinks("w", "", 10)
    )
}

#[test]
fn the_fanout_limit_is_set_max_fanout() {
    let dir = tempfile::tempdir().unwrap();
    let (reg, mut c) = setup_with(
        dir.path(),
        &ten(),
        1000,
        "set_max_fanout 4 [current_design]\n",
    );
    let out = call(&reg, &mut c, "buffer", json!({})).unwrap();
    assert_eq!(out["drc_trees"]["fanout"], 1, "{out}");
    assert_eq!(out["drc_after"]["fanout"], 0, "{out}");
    assert!(out["repair"]["buffers"].as_u64().unwrap() >= 1, "{out}");
}

#[test]
fn without_set_max_fanout_the_fanout_limit_is_opt_max_fanout() {
    let dir = tempfile::tempdir().unwrap();
    let (reg, mut c) = setup_with(dir.path(), &ten(), 1000, "");
    knob(&mut c, "opt.max_fanout", KnobValue::Int(4));
    let out = call(&reg, &mut c, "buffer", json!({})).unwrap();
    assert_eq!(out["drc_trees"]["fanout"], 1, "{out}");
    assert_eq!(out["drc_after"]["fanout"], 0, "{out}");
    assert!(out["repair"]["buffers"].as_u64().unwrap() >= 1, "{out}");
}

#[test]
fn with_no_fanout_limit_nothing_is_a_fanout_violation() {
    let dir = tempfile::tempdir().unwrap();
    let (reg, mut c) = setup_with(dir.path(), &ten(), 1000, "");
    let before = c.db.snapshot().epoch;
    let out = call(&reg, &mut c, "buffer", json!({})).unwrap();
    assert_eq!(out["drc_trees"]["fanout"], 0, "{out}");
    assert_eq!(out["repair"]["stop"], "clean", "{out}");
    assert_eq!(c.db.snapshot().epoch, before);
}

/// A logical topology makes no trial placement, so there is nothing to repair on: the stage says so
/// (`OPT0134`) and leaves the violations and the design as they are.
#[test]
fn a_logical_topology_has_no_placement_to_repair_on() {
    let dir = tempfile::tempdir().unwrap();
    let (reg, mut c) = setup_with(dir.path(), &overloaded(), 1000, "");
    knob(
        &mut c,
        "opt.buffer.topology",
        KnobValue::Str("logical".into()),
    );
    let before = c.db.snapshot().epoch;
    let out = call(&reg, &mut c, "buffer", json!({})).unwrap();
    assert!(out["repair"].is_null(), "{out}");
    assert!(out["drc_after"].is_null(), "{out}");
    assert_eq!(cell_of(&c, "d"), INV);
    assert_eq!(new_buffers(&c, "top"), 0);
    assert_eq!(c.db.snapshot().epoch, before);
    let cs = codes(&mut c);
    assert_eq!(cs.iter().filter(|x| *x == "OPT0134").count(), 1, "{cs:?}");
}

#[test]
fn mode_drc_repairs_without_the_trees_of_the_threshold() {
    let dir = tempfile::tempdir().unwrap();
    let (reg, mut c) = setup_with(dir.path(), &overloaded(), 2, "");
    knob(&mut c, "opt.buffer.mode", KnobValue::Str("drc".into()));
    let out = call(&reg, &mut c, "buffer", json!({})).unwrap();
    assert_eq!(out["nets_buffered"], 0, "{out}");
    let r = &out["repair"];
    assert!(
        r["upsized"].as_u64().unwrap() + r["buffers"].as_u64().unwrap() >= 1,
        "{out}"
    );
    assert_eq!(out["drc_after"]["capacitance"], 0, "{out}");
    assert!(codes(&mut c).contains(&"OPT0014".to_owned()));
}

/// Sixteen overloaded drivers and four overloaded input ports: the repair at 1, 8 and 16
/// threads.
fn many() -> String {
    let mut v =
        String::from("module top (input clk, input a, input p0, input p1, input p2, input p3);\n");
    for i in 0..16 {
        writeln!(v, "  wire w{i};\n  {INV} d{i} (.A(a), .Y(w{i}));").unwrap();
        v.push_str(&heavy(&format!("w{i}"), &format!("_{i}_"), 20 + i));
    }
    for i in 0..4 {
        v.push_str(&heavy(&format!("p{i}"), &format!("_p{i}_"), 5 + i % 2));
    }
    v.push_str("endmodule\n");
    v
}

/// A limit on a sink pin of four of the nets. The ports have a weak driving cell.
fn many_sdc() -> String {
    let mut v = format!(
        "set_driving_cell -lib_cell {NOR4} -from_pin A -pin Y [get_ports {{p0 p1 p2 p3}}]\n"
    );
    for i in 0..4 {
        writeln!(v, "set_max_capacitance 0.04 [get_pins s_{i}_0/A]").unwrap();
    }
    v
}

pub(super) const NOR4: &str = "sky130_fd_sc_hd__nor4_1";

fn at_threads(dir: &Path, threads: usize) -> (String, Vec<u8>, Value) {
    let (reg, mut c) = setup_with(dir, &many(), 1000, &many_sdc());
    knob(
        &mut c,
        "run.threads",
        KnobValue::Int(i64::try_from(threads).unwrap()),
    );
    let out = craft_kernel::run_at(threads, || call(&reg, &mut c, "buffer", json!({})))
        .unwrap()
        .unwrap();
    let v = dir.join("out.v");
    call(
        &reg,
        &mut c,
        "io.write_verilog",
        json!({"out": v.display().to_string(), "hierarchy": "stored"}),
    )
    .unwrap();
    let ck = dir.join("c.sckpt");
    let _ = std::fs::remove_file(&ck);
    let facts = craft_api::fact::FactSet::default();
    let hash = craft_db::checkpoint::state_seed(&c.db, facts).unwrap();
    craft_db::checkpoint::write(&c.db, hash, "test", facts, &ck).unwrap();
    (
        std::fs::read_to_string(&v).unwrap(),
        std::fs::read(&ck).unwrap(),
        out,
    )
}

#[test]
fn the_repair_is_the_same_at_1_8_and_16_threads() {
    let dir = tempfile::tempdir().unwrap();
    let (v1, k1, o1) = at_threads(dir.path(), 1);
    let r = &o1["repair"];
    assert!(
        r["upsized"].as_u64().unwrap() + r["buffers"].as_u64().unwrap() >= 8,
        "{o1}"
    );
    assert_eq!(o1["drc_after"]["capacitance"], 0, "{o1}");
    for t in [8, 16] {
        let (v, k, o) = at_threads(dir.path(), t);
        assert!(v == v1, "the Verilog differs at {t} threads");
        assert!(k == k1, "the checkpoint differs at {t} threads");
        assert_eq!(o, o1, "the output differs at {t} threads");
    }
}

/// A run that stops after its first row takes its commits back: the run is cancelled when its
/// first row arrives and the design is then the one it was.
#[test]
fn a_failure_after_the_first_row_takes_the_commits_back() {
    let dir = tempfile::tempdir().unwrap();
    let (reg, mut c) = setup_with(dir.path(), &overloaded(), 1000, "");
    let log = std::sync::Arc::new(crate::common::StreamLog::default());
    log.cancel_on_first_row(c.env.job.clone());
    c.env.live = crate::common::live_to(&reg, "s", "synthesize", &log);
    let _s = c.env.live.step_span().entered();
    let e = call(&reg, &mut c, "buffer", json!({})).unwrap_err();
    assert_eq!(e.code().as_str(), "KRN0003", "{}", e.message);
    assert_eq!(cell_of(&c, "d"), INV);
    assert_eq!(new_buffers(&c, "top"), 0);
}

/// Runs the stage `buffer` on `overloaded()` with a live handle that has the phases of the command
/// and returns the opened phase paths (`a/b`) and the counts `(unit, done, total)`.
fn live_of(threshold: i64) -> (Vec<String>, Vec<(String, u64, u64)>) {
    let dir = tempfile::tempdir().unwrap();
    let (reg, mut c) = setup_with(dir.path(), &overloaded(), threshold, "");
    let log = std::sync::Arc::new(crate::common::StreamLog::default());
    c.env.live = crate::common::live_to(&reg, "s", "synthesize", &log);
    call(&reg, &mut c, "buffer", json!({})).unwrap();
    (log.phases("s"), log.counts())
}

#[test]
fn the_tree_building_shows_its_phases_and_nets_live() {
    let (phases, progress) = live_of(5);
    let trees: Vec<&str> = phases
        .iter()
        .map(String::as_str)
        .take_while(|p| *p != "stage_buffer/repair")
        .filter(|p| p.starts_with("stage_buffer/build"))
        .collect();
    assert_eq!(
        trees,
        [
            "stage_buffer/build",
            "stage_buffer/build/timing",
            "stage_buffer/build/classify",
            "stage_buffer/build/trees"
        ],
        "{phases:?}"
    );
    assert!(
        progress.contains(&("nets".to_owned(), 1, 1)),
        "{progress:?}"
    );
}

#[test]
fn the_repair_shows_its_phase_live() {
    let (phases, _) = live_of(1000);
    assert!(
        phases.iter().any(|p| p == "stage_buffer/repair"),
        "{phases:?}"
    );
}

/// Input port `rst` (no input delay, so no launch reaches it) drives 5 sinks of `inv_4`,
/// about 45 fF: above the capacitance limit of the output pin of its driving cell `nor4_1`
/// (36.6 fF), within one stage of the largest buffer.
pub(super) fn port_overloaded() -> String {
    format!(
        "module top (input clk, input a, input rst);\n{}endmodule\n",
        heavy("rst", "", 5)
    )
}

#[test]
fn a_port_with_a_driving_cell_and_a_load_above_its_limit_is_repaired() {
    let dir = tempfile::tempdir().unwrap();
    let (reg, mut c) = setup_with(
        dir.path(),
        &port_overloaded(),
        1000,
        &format!("set_driving_cell -lib_cell {NOR4} -from_pin A -pin Y [get_ports rst]\n"),
    );
    let out = call(&reg, &mut c, "buffer", json!({})).unwrap();
    assert!(
        out["drc_trees"]["capacitance"].as_u64().unwrap() >= 1,
        "{out}"
    );
    for class in ["capacitance", "transition", "fanout"] {
        assert_eq!(out["drc_after"][class], 0, "{class}: {out}");
    }
    assert_eq!(out["repair"]["stop"], "clean", "{out}");
    assert!(new_buffers(&c, "top") >= 1);
}

/// The slew at `d/Y` by `timing.drc` (no wires) in delay mode `mode`, under the SDC lines `sdc`.
fn slew_at_d(v: &str, sdc: &str, mode: &str) -> f64 {
    let dir = tempfile::tempdir().unwrap();
    let (reg, mut c) = setup_with(dir.path(), v, 1000, sdc);
    knob(&mut c, "timing.delay_calc", KnobValue::Str(mode.into()));
    let out = call(&reg, &mut c, "timing.drc", json!({})).unwrap();
    out["violations"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|r| r["pin"] == "d/Y" && r["class"] == "transition")
        .map(|r| r["value"].as_f64().unwrap())
        .fold(0.0, f64::max)
}

/// The slew of `d` above the fit range: the Liberty tables give about 470 ps. The check of the
/// stage `buffer` reads the tables, as sign-off does, whatever `timing.delay_calc` says, and the
/// repair removes the violation.
#[test]
fn a_slew_above_the_fit_range_is_seen_and_repaired() {
    let v = format!(
        "module top (input clk, input a);\n  wire w;\n  {INV} d (.A(a), .Y(w));\n{}endmodule\n",
        heavy("w", "", 6)
    );
    // The premise, with a limit of 1 ps so every slew is listed.
    let all = "set_max_transition 0.001 [current_design]\n";
    let tab = slew_at_d(&v, all, "correlate");
    assert!(tab > 400.0, "tables {tab} ps");
    let dir = tempfile::tempdir().unwrap();
    let (reg, mut c) = setup_with(
        dir.path(),
        &v,
        1000,
        "set_max_transition 0.3 [get_pins d/Y]\n",
    );
    knob(&mut c, "timing.delay_calc", KnobValue::Str("gain".into()));
    let out = call(&reg, &mut c, "buffer", json!({})).unwrap();
    assert!(
        out["drc_trees"]["transition"].as_u64().unwrap() >= 1,
        "{out}"
    );
    assert_eq!(out["drc_after"]["transition"], 0, "{out}");
    knob(
        &mut c,
        "timing.delay_calc",
        KnobValue::Str("correlate".into()),
    );
    let drc = call(&reg, &mut c, "timing.drc", json!({})).unwrap();
    assert_eq!(drc["transition"]["violations"], 0, "{drc}");
}
