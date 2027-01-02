//! The stage `buffer` on one placement, one estimator and one timer for the trees (needs
//! `SC_SKY130_HD`): on a uniquified hierarchical design with a punched port, with and without a
//! case analysis, the result equals the reference that builds a new timer for every use
//! (`sc_cmd_timing::run_timer_per_round`), and the result is the same at 1, 8 and 16 threads.
#![allow(clippy::unwrap_used, reason = "test code")]

use std::fmt::Write as _;
use std::path::Path;

use craft_api::event::Metric;
use craft_api::knob::KnobValue;
use serde_json::{Value, json};

use super::opt_buffer::{BUF, DFF, INV, setup_with};
use super::synth_check::call;

const INV4: &str = "sky130_fd_sc_hd__inv_4";
const AND2: &str = "sky130_fd_sc_hd__and2_1";

/// `child` drives one net onto 30 output ports, each with 40 flops in `top`: the trees punch a
/// port. `rep` (instances `r1` and `r2`) has an `inv_1` over 20 `inv_4` (upsized by the repair)
/// whose input net has a capacitance limit (buffered inside `rep` by the repair). `b` is a case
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
    // Flops, so the sinks are timed: their trees keep the gain bound and punch.
    for i in 0..ports {
        for j in 0..40 {
            writeln!(
                v,
                "  wire o_{i}_{j};\n  {DFF} s_{i}_{j} (.CLK(clk), .D(w{i}), .Q(o_{i}_{j}));"
            )
            .unwrap();
        }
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

/// Runs the stage `buffer` (or the reference with a timer per use) on `design` in `dir` with
/// `threads` threads, with the case analysis when `case`.
fn run(dir: &Path, case: bool, per_round: bool, threads: usize) -> Run {
    let (reg, mut c) = setup_with(dir, &design(), 1000, &sdc(case));
    let set = |c: &mut craft_kernel::Ctx, k: &str, v: KnobValue| {
        c.env.knobs.insert(k.to_owned(), v);
    };
    set(
        &mut c,
        "run.threads",
        KnobValue::Int(i64::try_from(threads).unwrap()),
    );
    let out = craft_kernel::run_at(threads, || {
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
    let facts = craft_api::fact::FactSet::default();
    let hash = craft_db::checkpoint::state_seed(&c.db, facts).unwrap();
    craft_db::checkpoint::write(&c.db, hash, "test", facts, &ck).unwrap();
    Run {
        out,
        diags,
        metrics,
        verilog: std::fs::read_to_string(&v).unwrap(),
        ckpt: std::fs::read(&ck).unwrap(),
    }
}

/// The metrics without the runner counts of the pass (the reference has no runner).
fn results(m: &[Metric]) -> Vec<(Option<u32>, String, u64)> {
    m.iter()
        .filter(|m| !m.name.starts_with("synth.buffer_trial."))
        .map(|m| (m.iter, m.name.clone(), m.value.to_bits()))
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

fn equals_reference(case: bool) {
    // The same folder for every run: the checkpoint holds the paths of the inputs.
    let dir = tempfile::tempdir().unwrap();
    let reference = run(dir.path(), case, true, 1);
    let synced = run(dir.path(), case, false, 1);
    // The case covers what it is for: a punched port, and the repair edits the design.
    assert!(
        synced.diags.iter().any(|d| d.starts_with("OPT0032")),
        "no punch: {:?}",
        synced.diags
    );
    let r = &synced.out["repair"];
    assert!(
        r["upsized"].as_u64().unwrap() + r["buffers"].as_u64().unwrap() >= 1,
        "{}",
        synced.out
    );
    assert_same(&reference, &synced, "synced against a timer per use");
}

#[test]
fn the_synced_timer_gives_the_result_of_a_timer_per_round() {
    equals_reference(false);
}

#[test]
fn the_synced_timer_gives_the_result_of_a_timer_per_round_with_a_case_analysis() {
    equals_reference(true);
}

#[test]
fn the_synced_run_is_the_same_at_1_8_and_16_threads() {
    let dir = tempfile::tempdir().unwrap();
    let one = run(dir.path(), true, false, 1);
    for t in [8, 16] {
        let r = run(dir.path(), true, false, t);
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
