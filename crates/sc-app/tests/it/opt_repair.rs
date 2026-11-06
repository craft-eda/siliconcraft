//! The repair rounds of `opt.buffer` on hand-made sky130 netlists (needs `SC_SKY130_HD`):
//! upsizes before buffers, the input net that needs a second round, the stop rules and their
//! codes, limits on sink pins, the fanout limit and its fallback, and the result at 1, 8 and
//! 16 threads.
#![allow(
    clippy::unwrap_used,
    clippy::too_many_lines,
    clippy::cast_possible_truncation,
    reason = "test code"
)]

use std::fmt::Write as _;
use std::path::Path;

use sc_api::diag::Diagnostic;
use sc_api::knob::KnobValue;
use sc_core::names::NameLookup;
use sc_db::MasterRef;
use sc_kernel::Ctx;
use serde_json::{Value, json};

use super::opt_buffer::{BUF, INV, codes, new_buffers, setup_with, sinks};
use super::synth_check::{call, emitted};

const INV4: &str = "sky130_fd_sc_hd__inv_4";

/// `n` sinks of `inv_4` on net `w`.
fn heavy(w: &str, tag: &str, n: usize) -> String {
    let mut s = String::new();
    for i in 0..n {
        writeln!(s, "  wire o{tag}{i};").unwrap();
        writeln!(s, "  {INV4} s{tag}{i} (.A({w}), .Y(o{tag}{i}));").unwrap();
    }
    s
}

/// `inv_1` `d` drives 20 sinks of `inv_4`: over its capacitance and transition limits.
fn overloaded() -> String {
    format!(
        "module top (input clk, input a);\n  wire w;\n  {INV} d (.A(a), .Y(w));\n{}endmodule\n",
        heavy("w", "", 20)
    )
}

/// The library cell of the instance `name` of the top module.
fn cell_of(c: &Ctx, name: &str) -> String {
    let snap = c.db.snapshot();
    let d = &snap.design;
    let i = (0..d.insts.len())
        .find(|&i| *d.insts.alive.get(i) && d.name(*d.insts.name.get(i)) == name)
        .unwrap();
    match d.insts.master.get(i) {
        MasterRef::LibCell(l) => d.libs.as_deref().unwrap().master(*l).name.clone(),
        MasterRef::Module(_) => String::new(),
    }
}

fn area_of(c: &Ctx, cell: &str) -> f64 {
    let snap = c.db.snapshot();
    let libs = snap.design.libs.as_deref().unwrap();
    libs.master(libs.cell(cell).unwrap()).area_um2.unwrap()
}

fn knob(c: &mut Ctx, k: &str, v: KnobValue) {
    c.env.knobs.insert(k.to_owned(), v);
}

fn diag(ds: &[Diagnostic], code: &str) -> Vec<String> {
    ds.iter()
        .filter(|d| d.code().as_str() == code)
        .map(|d| d.message.clone())
        .collect()
}

#[test]
fn an_overloaded_inv_1_is_upsized_not_buffered() {
    let dir = tempfile::tempdir().unwrap();
    let (reg, mut c) = setup_with(dir.path(), &overloaded(), 1000, "");
    let out = call(&reg, &mut c, "opt.buffer", json!({})).unwrap();
    assert_eq!(out["nets_selected"], 0, "{out}");
    let r = &out["repair"];
    assert_eq!(r["stop"], "clean", "{out}");
    assert_eq!(r["buffers"], 0, "{out}");
    assert!(r["upsized"].as_u64().unwrap() >= 1, "{out}");
    let now = cell_of(&c, "d");
    assert_ne!(now, INV);
    assert!(area_of(&c, &now) > area_of(&c, INV), "{now}");
    assert_eq!(new_buffers(&c, "top"), 0);
    for class in ["capacitance", "transition", "fanout"] {
        assert_eq!(out["drc_after"][class], 0, "{class}: {out}");
    }
    assert!(
        out["drc_trees"]["capacitance"].as_u64().unwrap() >= 1,
        "{out}"
    );
}

/// The cap fix also fixes the transition: one round.
#[test]
fn a_capacitance_fix_that_fixes_the_transition_takes_one_round() {
    let dir = tempfile::tempdir().unwrap();
    let (reg, mut c) = setup_with(
        dir.path(),
        &overloaded(),
        1000,
        "set_max_transition 0.1 [current_design]\n",
    );
    let out = call(&reg, &mut c, "opt.buffer", json!({})).unwrap();
    let r = &out["repair"];
    assert_eq!(r["rounds"].as_array().unwrap().len(), 1, "{out}");
    let first = &r["rounds"][0]["violations"];
    assert!(first["capacitance"].as_u64().unwrap() >= 1, "{out}");
    assert!(first["transition"].as_u64().unwrap() >= 1, "{out}");
    assert_eq!(r["left"]["transition"], 0, "{out}");
}

/// Upsizing `d` puts more input capacitance on the net of `p`, which has a limit of 5.5 fF
/// on its output pin: the violation moves to the input net, the count stays 1 after round 1
/// and the second round fixes it.
#[test]
fn an_upsize_that_breaks_the_input_net_is_fixed_in_round_two() {
    let v = format!(
        "module top (input clk, input a);\n  wire n1, w, oe;\n  {INV} p (.A(a), .Y(n1));\n  \
         {INV} d (.A(n1), .Y(w));\n  {INV} e (.A(n1), .Y(oe));\n{}endmodule\n",
        heavy("w", "", 20)
    );
    let dir = tempfile::tempdir().unwrap();
    let (reg, mut c) = setup_with(
        dir.path(),
        &v,
        1000,
        "set_max_capacitance 0.0055 [get_pins p/Y]\n",
    );
    let out = call(&reg, &mut c, "opt.buffer", json!({})).unwrap();
    let r = &out["repair"];
    let rounds = r["rounds"].as_array().unwrap();
    assert_eq!(rounds.len(), 2, "{out}");
    // Round 1 starts with the violation of `d`, round 2 with the one it moved to `p`: the count
    // is 1 both times, so a rule "the count must fall" would have stopped.
    assert_eq!(rounds[0]["violations"]["capacitance"], 1, "{out}");
    assert_eq!(rounds[1]["violations"]["capacitance"], 1, "{out}");
    assert_ne!(cell_of(&c, "d"), INV);
    assert_eq!(rounds[0]["upsized"], 1, "{out}");
    assert_eq!(rounds[1]["buffered_nets"], 1, "{out}");
    assert_eq!(r["stop"], "clean", "{out}");
    assert_eq!(out["drc_after"]["capacitance"], 0, "{out}");
}

/// Three nets that no move can fix: a limit of 0.1 fF on a sink pin, 1 ps of transition on a
/// sink pin and a fanout limit of 0.5 on a sink pin.
fn hopeless() -> (String, &'static str) {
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
fn a_case_that_cannot_be_fixed_stops_when_no_move_is_left_not_at_the_limit() {
    let (v, sdc) = hopeless();
    let dir = tempfile::tempdir().unwrap();
    let (reg, mut c) = setup_with(dir.path(), &v, 1000, sdc);
    knob(&mut c, "opt.buffer.rounds", KnobValue::Int(40));
    let out = call(&reg, &mut c, "opt.buffer", json!({})).unwrap();
    let r = &out["repair"];
    assert_eq!(r["stop"], "no_move", "{out}");
    let n = r["rounds"].as_array().unwrap().len();
    assert!(n < 40, "{n} rounds: {out}");
    assert!(r["left"]["capacitance"].as_u64().unwrap() >= 1, "{out}");
    assert!(r["left"]["transition"].as_u64().unwrap() >= 1, "{out}");
    assert!(r["left"]["fanout"].as_u64().unwrap() >= 1, "{out}");
    let ds = emitted(&mut c);
    assert_eq!(diag(&ds, "OPT0019").len(), 1);
    assert_eq!(diag(&ds, "OPT0009").len(), 0);
    // The capacitance net is behind a buffer of this stage at its largest allowed size: no
    // move is left, and `OPT0034` says why. The other two nets have the notes of their trees.
    let why = diag(&ds, "OPT0034");
    assert_eq!(why.len(), 1, "{why:?}");
    for want in [
        "net `sc_hfn0`, driver `g0/X`: no move is left for its capacitance violation: ",
        "none of the 1 larger cells of `sky130_fd_sc_hd__buf_16` meets the capacitance limit by \
         the stage estimate (for the last, `sky130_fd_sc_hd__bufbuf_16`, the pin load alone is \
         above the capacitance limit: ",
        " fF against 0.1 fF); the driver is a buffer of this stage, which gets no tree",
    ] {
        assert!(why[0].contains(want), "{want}: {}", why[0]);
    }
}

#[test]
fn a_round_limit_of_one_gives_opt0009_and_the_violations_that_are_left() {
    let (v, sdc) = hopeless();
    let dir = tempfile::tempdir().unwrap();
    let (reg, mut c) = setup_with(dir.path(), &v, 1000, sdc);
    knob(&mut c, "opt.buffer.rounds", KnobValue::Int(1));
    let out = call(&reg, &mut c, "opt.buffer", json!({})).unwrap();
    assert_eq!(out["repair"]["stop"], "round_limit", "{out}");
    let ds = emitted(&mut c);
    let limit = diag(&ds, "OPT0009");
    assert_eq!(limit.len(), 1, "{limit:?}");
    assert!(limit[0].contains("= 1"), "{}", limit[0]);
    assert_eq!(diag(&ds, "OPT0019").len(), 0);
    let cap = diag(&ds, "OPT0007");
    assert_eq!(cap.len(), 1, "{cap:?}");
    // The tree of round 1 moved the sinks behind a buffer: the violation is on its net.
    for want in [
        "net `sc_hfn0`",
        "driver `g0/X`",
        "pin `g0/X`",
        "above the limit 0.1 fF",
        "(sdc_pin)",
    ] {
        assert!(cap[0].contains(want), "{want}: {}", cap[0]);
    }
    let fo = diag(&ds, "OPT0008");
    assert_eq!(fo.len(), 1, "{fo:?}");
    for want in ["driver `", "above the limit 0.5", "(sdc_pin)"] {
        assert!(fo[0].contains(want), "{want}: {}", fo[0]);
    }
    let tr = diag(&ds, "OPT0006");
    assert!(!tr.is_empty(), "{tr:?}");
    assert!(
        tr.iter().any(|m| m.contains("driver `")
            && m.contains("pin `st0/A`")
            && m.contains("above the limit 1 ps")
            && m.contains("(sdc_pin)")),
        "{tr:?}"
    );
    // At the round limit the dry proposals name the net that has no move left.
    let why = diag(&ds, "OPT0034");
    assert_eq!(why.len(), 1, "{why:?}");
    assert!(
        why[0].contains("net `sc_hfn0`, driver `g0/X`: no move is left")
            && why[0].contains("the driver is a buffer of this stage, which gets no tree"),
        "{}",
        why[0]
    );
}

#[test]
fn set_max_capacitance_on_a_sink_pin_is_honoured() {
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
    let out = call(&reg, &mut c, "opt.buffer", json!({})).unwrap();
    assert_eq!(out["drc_trees"]["capacitance"], 1, "{out}");
    assert_eq!(out["drc_after"]["capacitance"], 0, "{out}");
    assert!(out["repair"]["buffers"].as_u64().unwrap() >= 1, "{out}");
    assert_eq!(out["repair"]["stop"], "clean", "{out}");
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
    let out = call(&reg, &mut c, "opt.buffer", json!({})).unwrap();
    assert_eq!(out["drc_trees"]["fanout"], 1, "{out}");
    assert_eq!(out["drc_after"]["fanout"], 0, "{out}");
    assert!(out["repair"]["buffers"].as_u64().unwrap() >= 1, "{out}");
}

#[test]
fn without_set_max_fanout_the_fanout_limit_is_opt_max_fanout() {
    let dir = tempfile::tempdir().unwrap();
    let (reg, mut c) = setup_with(dir.path(), &ten(), 1000, "");
    knob(&mut c, "opt.max_fanout", KnobValue::Int(4));
    let out = call(&reg, &mut c, "opt.buffer", json!({})).unwrap();
    assert_eq!(out["drc_trees"]["fanout"], 1, "{out}");
    assert_eq!(out["drc_after"]["fanout"], 0, "{out}");
    assert!(out["repair"]["buffers"].as_u64().unwrap() >= 1, "{out}");
}

#[test]
fn with_no_fanout_limit_at_all_nothing_is_a_fanout_violation() {
    let dir = tempfile::tempdir().unwrap();
    let (reg, mut c) = setup_with(dir.path(), &ten(), 1000, "");
    let before = c.db.snapshot().epoch;
    let out = call(&reg, &mut c, "opt.buffer", json!({})).unwrap();
    assert_eq!(out["drc_trees"]["fanout"], 0, "{out}");
    assert_eq!(out["repair"]["stop"], "clean", "{out}");
    assert_eq!(c.db.snapshot().epoch, before);
}

#[test]
fn mode_drc_repairs_without_the_trees_of_the_threshold() {
    let dir = tempfile::tempdir().unwrap();
    let (reg, mut c) = setup_with(dir.path(), &overloaded(), 2, "");
    knob(&mut c, "opt.buffer.mode", KnobValue::Str("drc".into()));
    let out = call(&reg, &mut c, "opt.buffer", json!({})).unwrap();
    assert_eq!(out["nets_buffered"], 0, "{out}");
    assert!(out["repair"]["upsized"].as_u64().unwrap() >= 1, "{out}");
    assert_eq!(out["drc_after"]["capacitance"], 0, "{out}");
    assert!(codes(&mut c).contains(&"OPT0014".to_owned()));
}

/// Sixteen overloaded drivers: the repair at 1, 8 and 16 threads.
fn many() -> String {
    let mut v = String::from("module top (input clk, input a);\n");
    for i in 0..16 {
        writeln!(v, "  wire w{i};\n  {INV} d{i} (.A(a), .Y(w{i}));").unwrap();
        v.push_str(&heavy(&format!("w{i}"), &format!("_{i}_"), 20 + i));
    }
    v.push_str("endmodule\n");
    v
}

/// A limit on a sink pin of four of the nets: no larger cell helps, they get trees.
fn many_sdc() -> String {
    let mut v = String::new();
    for i in 0..4 {
        writeln!(v, "set_max_capacitance 0.04 [get_pins s_{i}_0/A]").unwrap();
    }
    v
}

fn at_threads(dir: &Path, threads: usize) -> (String, Vec<u8>, Value) {
    let (reg, mut c) = setup_with(dir, &many(), 1000, &many_sdc());
    knob(
        &mut c,
        "run.threads",
        KnobValue::Int(i64::try_from(threads).unwrap()),
    );
    let out = sc_kernel::run_at(threads, || call(&reg, &mut c, "opt.buffer", json!({})))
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
    let facts = sc_api::fact::FactSet::default();
    let hash = sc_db::checkpoint::state_seed(&c.db, facts).unwrap();
    sc_db::checkpoint::write(&c.db, hash, "test", facts, &ck).unwrap();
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
    assert!(o1["repair"]["upsized"].as_u64().unwrap() >= 12, "{o1}");
    assert!(o1["repair"]["buffered_nets"].as_u64().unwrap() >= 4, "{o1}");
    for t in [8, 16] {
        let (v, k, o) = at_threads(dir.path(), t);
        assert!(v == v1, "the Verilog differs at {t} threads");
        assert!(k == k1, "the checkpoint differs at {t} threads");
        assert_eq!(o, o1, "the output differs at {t} threads");
    }
}

/// A run that runs out of work in a later round takes its commits back: over a sweep of
/// budgets, one stops after a round has committed, and the design is then the one it was.
#[test]
fn a_failure_after_a_commit_takes_the_commits_back() {
    let v = format!(
        "module top (input clk, input a);\n  wire n1, w, oe;\n  {INV} p (.A(a), .Y(n1));\n  \
         {INV} d (.A(n1), .Y(w));\n  {INV} e (.A(n1), .Y(oe));\n{}endmodule\n",
        heavy("w", "", 20)
    );
    let sdc = "set_max_capacitance 0.0055 [get_pins p/Y]\n";
    let mut budget = 10_i64;
    let mut hit = false;
    while budget < 400_000_000 && !hit {
        let dir = tempfile::tempdir().unwrap();
        let (reg, mut c) = setup_with(dir.path(), &v, 1000, sdc);
        c.env.job = sc_kernel::Job::new(Some(u64::try_from(budget).unwrap()));
        let before = c.db.snapshot().epoch;
        match call(&reg, &mut c, "opt.buffer", json!({})) {
            Ok(_) => break,
            Err(e) => {
                let moved = c.db.snapshot().epoch != before;
                if moved {
                    // Commits were made and taken back: the cells are the ones of the input.
                    assert_eq!(
                        cell_of(&c, "d"),
                        INV,
                        "{}: {}",
                        e.code().as_str(),
                        e.message
                    );
                    assert_eq!(cell_of(&c, "p"), INV);
                    assert_eq!(new_buffers(&c, "top"), 0);
                    hit = true;
                }
            }
        }
        budget += budget / 8 + 1;
    }
    assert!(
        hit,
        "no budget stopped the run after a commit (last {budget})"
    );
}

/// Collects the live events of a step.
#[derive(Default)]
struct Events(std::sync::Mutex<Vec<sc_api::live::LiveEvent>>);

impl sc_api::live::LiveListener for Events {
    fn live(&self, e: &sc_api::live::LiveEvent) {
        self.0.lock().unwrap().push(e.clone());
    }
}

/// Runs `opt.buffer` on `overloaded()` with a live handle that has the phases of the command
/// and returns the opened phase paths (`a/b`) and the progress events `(unit, done, total)`.
fn live_of(threshold: i64) -> (Vec<String>, Vec<(String, u64, u64)>) {
    use sc_api::live::{Live, LiveEvent};
    let dir = tempfile::tempdir().unwrap();
    let (reg, mut c) = setup_with(dir.path(), &overloaded(), threshold, "");
    let meta = reg.command("opt.buffer").unwrap().meta();
    let sink = std::sync::Arc::new(Events::default());
    c.env.live = Live::new(sink.clone(), "s".into(), meta.phases)
        .with_optional(meta.optional_phases)
        .with_units(meta.progress);
    call(&reg, &mut c, "opt.buffer", json!({})).unwrap();
    let events = sink.0.lock().unwrap().clone();
    let phases = events
        .iter()
        .filter_map(|e| match e {
            LiveEvent::Phase {
                path, begin: true, ..
            } => Some(path.join("/")),
            _ => None,
        })
        .collect();
    let progress = events
        .iter()
        .filter_map(|e| match e {
            LiveEvent::Progress {
                unit, done, total, ..
            } => Some((unit.clone(), *done, *total)),
            _ => None,
        })
        .collect();
    (phases, progress)
}

#[test]
fn the_tree_building_shows_its_phases_and_nets_live() {
    let (phases, progress) = live_of(5);
    let trees: Vec<&str> = phases
        .iter()
        .map(String::as_str)
        .take_while(|p| *p != "repair")
        .filter(|p| p.starts_with("build"))
        .collect();
    assert_eq!(
        trees,
        ["build", "build/timing", "build/classify", "build/trees"],
        "{phases:?}"
    );
    assert!(
        progress.contains(&("nets".to_owned(), 1, 1)),
        "{progress:?}"
    );
}

#[test]
fn a_repair_round_shows_its_phases_and_its_number_live() {
    let (phases, progress) = live_of(1000);
    let first: Vec<&str> = phases
        .iter()
        .map(String::as_str)
        .skip_while(|p| *p != "repair")
        .collect();
    assert!(
        first.starts_with(&[
            "repair",
            "repair/timing",
            "repair/rules",
            "repair/propose",
            "repair/resolve",
            "repair/edit",
        ]),
        "{phases:?}"
    );
    let rounds: Vec<_> = progress.iter().filter(|p| p.0 == "rounds").collect();
    assert_eq!(
        rounds,
        [&("rounds".to_owned(), 1, 5), &("rounds".to_owned(), 2, 5)],
        "{progress:?}"
    );
}

/// `inv_1` `d` drives 4 sinks of `inv_4`, within its design rules but far above the gain range
/// of its fit; `inv_4` `e` drives one `inv_1`, within the range. The repair has nothing to do,
/// and `d` alone is counted and named as a driver left out of range (`OPT0033`), with its
/// cell, net, pin, load and range.
#[test]
fn a_driver_left_above_its_gain_range_is_opt0033() {
    let v = format!(
        "module top (input clk, input a, input b);\n  wire w, x, xo;\n  {INV} d (.A(a), .Y(w));\n{}  {INV4} e (.A(b), .Y(x));\n  {INV} f (.A(x), .Y(xo));\nendmodule\n",
        heavy("w", "", 4)
    );
    let dir = tempfile::tempdir().unwrap();
    let (reg, mut c) = setup_with(dir.path(), &v, 1000, "");
    let out = call(&reg, &mut c, "opt.buffer", json!({})).unwrap();
    assert_eq!(out["repair"]["stop"], "clean", "{out}");
    assert_eq!(out["repair"]["gain_overloads"], 1, "{out}");
    assert_eq!(cell_of(&c, "d"), INV, "{out}");
    let ds = emitted(&mut c);
    let gain = diag(&ds, "OPT0033");
    assert_eq!(gain.len(), 1, "{gain:?}");
    for want in [
        "1 drivers are left above the gain range of the fit of one of their arcs; the worst 1: ",
        "`d/Y` (sky130_fd_sc_hd__inv_1, net `w`, pin `A`: total load ",
        " fF is gain ",
        ", top ",
    ] {
        assert!(gain[0].contains(want), "{want}: {}", gain[0]);
    }
}
