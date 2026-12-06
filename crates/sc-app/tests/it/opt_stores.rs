//! the stage `buffer` on one placement, one estimator and one timer for the command (needs
//! `SC_SKY130_HD`): on a uniquified hierarchical design with a punched port, with and without a
//! case analysis, the result equals the reference that builds a new timer for every round
//! (`sc_cmd_timing::run_timer_per_round`), with `timing.check_full` too; the timer rebuilds only
//! in the round after the punch and patches the rounds after it; and the result is the same at 1,
//! 8 and 16 threads.
#![allow(clippy::unwrap_used, reason = "test code")]

use std::fmt::Write as _;
use std::path::Path;

use sc_api::event::Metric;
use sc_api::knob::KnobValue;
use serde_json::{Value, json};

use super::opt_buffer::{BUF, INV, setup_with, sinks};
use super::synth_check::call;

const INV4: &str = "sky130_fd_sc_hd__inv_4";
const AND2: &str = "sky130_fd_sc_hd__and2_1";

/// `child` drives one net onto 30 output ports, each with 40 sinks in `top`: the trees punch a
/// port. `rep` (instances `r1` and `r2`) has an `inv_1` over 20 `inv_4` (upsized in round 1)
/// whose input net has a capacitance limit (buffered inside `rep` in round 2). `b` is a case
/// analysis input of an `and2` in `top`. Input port `p` drives 5 `inv_4` in `top`, above the
/// capacitance limit of its driving cell `nor4_1`: it gets a buffer at the port.
fn design() -> String {
    let ports = 30;
    let mut v = String::from("module child (input a");
    for i in 0..ports {
        write!(v, ", output y{i}").unwrap();
    }
    writeln!(v, ");\n  wire x;\n  {BUF} d (.A(a), .X(x));").unwrap();
    for i in 0..ports {
        writeln!(v, "  assign y{i} = x;").unwrap();
    }
    v.push_str("endmodule\n");
    writeln!(
        v,
        "module rep (input a, output z);\n  wire n1, w;\n  {INV} p (.A(a), .Y(n1));\n  \
         {INV} d (.A(n1), .Y(w));\n  {INV} e (.A(n1), .Y(z));"
    )
    .unwrap();
    for i in 0..20 {
        writeln!(v, "  wire o{i};\n  {INV4} s{i} (.A(w), .Y(o{i}));").unwrap();
    }
    v.push_str("endmodule\n");
    v.push_str(
        "module top (input clk, input a, input b, input p, output q, output z1, output z2);\n",
    );
    for i in 0..5 {
        writeln!(v, "  wire op{i};\n  {INV4} sp{i} (.A(p), .Y(op{i}));").unwrap();
    }
    for i in 0..ports {
        writeln!(v, "  wire w{i};").unwrap();
    }
    write!(v, "  child c1 (.a(a)").unwrap();
    for i in 0..ports {
        write!(v, ", .y{i}(w{i})").unwrap();
    }
    v.push_str(");\n");
    for i in 0..ports {
        v.push_str(&sinks(&format!("w{i}"), &format!("_{i}_"), 40));
    }
    writeln!(
        v,
        "  rep r1 (.a(a), .z(z1));\n  rep r2 (.a(a), .z(z2));\n  {AND2} g (.A(a), .B(b), .X(q));"
    )
    .unwrap();
    v.push_str("endmodule\n");
    v
}

const LIMITS: &str = "set_max_capacitance 0.0055 [get_pins {r1/p/Y r2/p/Y}]\n\
                      set_driving_cell -lib_cell sky130_fd_sc_hd__nor4_1 -from_pin A -pin Y \
                      [get_ports p]\n";
const CASE: &str = "set_case_analysis 1 [get_ports b]\n";

/// The constraints: the limits, and the case analysis when `case`.
fn sdc(case: bool) -> String {
    format!("{LIMITS}{}", if case { CASE } else { "" })
}

/// What a run leaves.
struct Run {
    out: Value,
    diags: Vec<String>,
    metrics: Vec<Metric>,
    verilog: String,
    ckpt: Vec<u8>,
}

/// Runs the stage `buffer` (or the reference with a timer per round) on `design` in `dir` with
/// `threads` threads, with the case analysis when `case`.
fn run(dir: &Path, case: bool, per_round: bool, threads: usize, check_full: bool) -> Run {
    let (reg, mut c) = setup_with(dir, &design(), 1000, &sdc(case));
    let set = |c: &mut sc_kernel::Ctx, k: &str, v: KnobValue| {
        c.env.knobs.insert(k.to_owned(), v);
    };
    set(
        &mut c,
        "run.threads",
        KnobValue::Int(i64::try_from(threads).unwrap()),
    );
    set(&mut c, "timing.check_full", KnobValue::Bool(check_full));
    let out = sc_kernel::run_at(threads, || {
        if per_round {
            sc_cmd_timing::run_timer_per_round(&mut c.cx())
                .map(|o| serde_json::to_value(o).unwrap())
        } else {
            call(&reg, &mut c, "buffer", json!({}))
        }
    })
    .unwrap()
    .unwrap_or_else(|e| panic!("{}: {}", e.code().as_str(), e.message));
    let (diags, metrics) = c.env.events.take_sorted();
    let diags = diags
        .into_iter()
        .map(|(_, _, d)| format!("{} {}", d.code().as_str(), d.message))
        .collect();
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
    Run {
        out,
        diags,
        metrics,
        verilog: std::fs::read_to_string(&v).unwrap(),
        ckpt: std::fs::read(&ck).unwrap(),
    }
}

/// The metrics without the counts of the timer and of the hierarchy index, which differ by
/// design, and the counts of the runner of the pass (the reference has no runner).
fn results(m: &[Metric]) -> Vec<(Option<u32>, String, u64)> {
    m.iter()
        .filter(|m| {
            !m.name.starts_with("synth.buffer_trial.")
                && !m.name.starts_with("opt.buffer.repair.timer.")
                && !m.name.starts_with("opt.buffer.repair.hier.")
        })
        .map(|m| (m.iter, m.name.clone(), m.value.to_bits()))
        .collect()
}

/// The value of the timer count `name` per round, in round order.
fn per_round(m: &[Metric], name: &str) -> Vec<u64> {
    counts(m, "timer", name)
}

/// The value of the count `opt.buffer.repair.<group>.<name>` per round, in round order.
fn counts(m: &[Metric], group: &str, name: &str) -> Vec<u64> {
    let full = format!("opt.buffer.repair.{group}.{name}");
    m.iter()
        .filter(|m| m.name == full)
        .map(|m| {
            #[allow(
                clippy::cast_possible_truncation,
                clippy::cast_sign_loss,
                reason = "counts"
            )]
            let v = m.value as u64;
            v
        })
        .collect()
}

fn assert_same(a: &Run, b: &Run, what: &str) {
    assert_eq!(a.out, b.out, "the output differs ({what})");
    assert_eq!(a.diags, b.diags, "the diagnostics differ ({what})");
    let (ra, rb) = (results(&a.metrics), results(&b.metrics));
    let only = |x: &[(Option<u32>, String, u64)], y: &[(Option<u32>, String, u64)]| {
        x.iter()
            .filter(|m| !y.contains(m))
            .take(8)
            .map(|m| m.1.clone())
            .collect::<Vec<_>>()
    };
    assert!(
        ra == rb,
        "the metrics differ ({what}): only left {:?}, only right {:?}",
        only(&ra, &rb),
        only(&rb, &ra)
    );
    assert!(a.verilog == b.verilog, "the Verilog differs ({what})");
    assert!(a.ckpt == b.ckpt, "the checkpoint differs ({what})");
}

/// The rounds after the first are patched, not built again: the case covers the patched sync.
fn assert_patched(r: &Run) {
    let all = per_round(&r.metrics, "rebuilds");
    let patched = per_round(&r.metrics, "topology_patched");
    assert!(all.len() >= 3, "{all:?}");
    assert_eq!(&all[1..], vec![0; all.len() - 1], "rebuilds per round");
    assert!(patched[1..].iter().sum::<u64>() >= 1, "{patched:?}");
}

fn equals_reference(case: bool) {
    // The same folder for every run: the checkpoint holds the paths of the inputs.
    let dir = tempfile::tempdir().unwrap();
    let reference = run(dir.path(), case, true, 1, false);
    let synced = run(dir.path(), case, false, 1, false);
    // The case covers what it is for: a punched port, repair rounds with upsizes, a buffer and
    // a buffer at an input port.
    for (code, what) in [("OPT0032", "punch"), ("OPT0035", "buffer at a port")] {
        assert!(
            synced.diags.iter().any(|d| d.starts_with(code)),
            "no {what}: {:?}",
            synced.diags
        );
    }
    let rounds = synced.out["repair"]["rounds"].as_array().unwrap();
    assert!(rounds.len() >= 2, "{}", synced.out);
    assert!(
        synced.out["repair"]["upsized"].as_u64().unwrap() >= 2,
        "{}",
        synced.out
    );
    assert!(
        synced.out["repair"]["buffered_nets"].as_u64().unwrap() >= 1,
        "{}",
        synced.out
    );
    assert_eq!(synced.out["repair"]["stop"], "clean", "{}", synced.out);
    assert_same(&reference, &synced, "synced against a timer per round");
}

#[test]
fn the_synced_timer_gives_the_result_of_a_timer_per_round() {
    equals_reference(false);
}

#[test]
fn the_synced_timer_gives_the_result_of_a_timer_per_round_with_a_case_analysis() {
    equals_reference(true);
}

/// The hierarchy index is built once for the command and patched by each commit; the reference
/// builds one at every use. Same results, and the counts show which is which.
fn hier_is_patched_not_built(case: bool) {
    let dir = tempfile::tempdir().unwrap();
    let fresh = run(dir.path(), case, true, 1, false);
    let patched = run(dir.path(), case, false, 1, false);
    assert_same(
        &fresh,
        &patched,
        "a patched index against one built per round",
    );
    // Recorded at each round that makes moves (not at the last, clean round).
    let n = patched.out["repair"]["rounds"].as_array().unwrap().len();
    let builds = counts(&patched.metrics, "hier", "builds");
    let mut want = vec![0; n];
    want[0] = 1;
    assert_eq!(builds, want, "builds per round");
    // The reference builds in every round.
    assert_eq!(counts(&fresh.metrics, "hier", "builds"), vec![1; n]);
    assert_eq!(counts(&fresh.metrics, "hier", "touched"), vec![0; n]);
    // The commits of the trees and the rounds are patched: the work follows their edits.
    let touched = counts(&patched.metrics, "hier", "touched");
    let rows = counts(&patched.metrics, "hier", "rows");
    let npatch = counts(&patched.metrics, "hier", "patches");
    assert_eq!(npatch.iter().sum::<u64>(), n as u64, "{npatch:?}");
    // The trees add buffers and punch a port; a round of upsizes changes no net.
    assert!(
        touched[0] >= 1 && touched.iter().sum::<u64>() >= 3,
        "{touched:?}"
    );
    assert!(
        rows.iter().zip(&touched).all(|(r, t)| *r <= 2 * t),
        "rows {rows:?} touched {touched:?}"
    );
}

#[test]
fn the_hier_is_built_once_and_patched() {
    hier_is_patched_not_built(false);
}

#[test]
fn the_hier_is_built_once_and_patched_with_a_case_analysis() {
    hier_is_patched_not_built(true);
}

fn passes_check_full(case: bool) {
    let dir = tempfile::tempdir().unwrap();
    let plain = run(dir.path(), case, false, 1, false);
    let full = run(dir.path(), case, false, 1, true);
    // `timing.check_full` compares only a patched sync with a fresh timer.
    assert_patched(&full);
    assert_eq!(plain.out, full.out);
    assert!(
        plain.ckpt == full.ckpt,
        "the checkpoint differs under check_full"
    );
}

#[test]
fn the_synced_timer_passes_check_full() {
    passes_check_full(false);
}

#[test]
fn the_synced_timer_passes_check_full_with_a_case_analysis() {
    passes_check_full(true);
}

/// The trees punch a port and the timer patches it as an edit of its flat nets: no round
/// builds the timer again. Round 1 patches the punch, round 2 the upsizes, round 3 the buffer
/// inside `rep` (a submodule of the uniquified design, away from the case analysis).
fn patches_the_punch(case: bool) {
    let dir = tempfile::tempdir().unwrap();
    let r = run(dir.path(), case, false, 1, false);
    let n = r.out["repair"]["rounds"].as_array().unwrap().len() + 1;
    let topo = per_round(&r.metrics, "rebuilds_topology");
    let all = per_round(&r.metrics, "rebuilds");
    assert_eq!(topo.len(), n, "{:?}", r.metrics);
    assert_eq!(topo, vec![0; n], "rebuilds for the topology per round");
    assert_eq!(all, vec![0; n], "rebuilds per round");
    let ports = per_round(&r.metrics, "ports_patched");
    assert!(ports[0] >= 1, "the punch is patched in round 1: {ports:?}");
    assert_patched(&r);
}

#[test]
fn the_timer_patches_the_punch() {
    patches_the_punch(false);
}

#[test]
fn the_timer_patches_the_punch_with_a_case_analysis() {
    patches_the_punch(true);
}

#[test]
fn the_synced_run_is_the_same_at_1_8_and_16_threads() {
    let dir = tempfile::tempdir().unwrap();
    let one = run(dir.path(), true, false, 1, false);
    for t in [8, 16] {
        let r = run(dir.path(), true, false, t, false);
        assert_same(&one, &r, &format!("{t} threads"));
        assert_eq!(one.metrics.len(), r.metrics.len());
        for (a, b) in one.metrics.iter().zip(&r.metrics) {
            assert_eq!(
                (a.iter, &a.name, a.value.to_bits()),
                (b.iter, &b.name, b.value.to_bits()),
                "{t} threads"
            );
        }
    }
}
