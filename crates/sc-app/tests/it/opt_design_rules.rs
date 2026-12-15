//! The phase `design_rules` of `optimize` (the pass `repair_design`) on a placed sky130 netlist
//! (needs `SC_SKY130_HD`): the margins make it repair a net that meets its limit, the cells it
//! changes go on free sites with `legalize_changed`, and the result is the same at 1 and 8
//! threads. The helpers `place` and `inst` serve the other `opt_*` tests.
#![allow(
    clippy::unwrap_used,
    clippy::assert_is_empty,
    clippy::many_single_char_names,
    reason = "test code"
)]

use std::fmt::Write as _;
use std::path::Path;

use sc_api::knob::KnobValue;
use sc_core::id::InstId;
use sc_db::Design;
use sc_kernel::Ctx;
use serde_json::{Value, json};

use super::opt_buffer::{BUF, INV, setup_with};
use super::synth_check::{call, emitted};

const DFF: &str = "sky130_fd_sc_hd__dfxtp_1";

/// `d` (a `buf_1` behind input `a`) drives the data pins of `n` flops; `k` (a `buf_1` that the
/// tests mark as inserted) sits between `b` and two flops that `b`'s driver drives well alone.
fn design(n: usize) -> String {
    let mut v =
        String::from("module top (input clk, input a, input b, output z);\n  wire w, wb, wk;\n");
    writeln!(v, "  {BUF} d (.A(a), .X(w));").unwrap();
    for i in 0..n {
        writeln!(
            v,
            "  wire q{i};\n  {DFF} f{i} (.CLK(clk), .D(w), .Q(q{i}));"
        )
        .unwrap();
    }
    writeln!(v, "  {BUF} e (.A(b), .X(wb));\n  {BUF} k (.A(wb), .X(wk));").unwrap();
    writeln!(
        v,
        "  {DFF} h0 (.CLK(clk), .D(wk), .Q(z));\n  wire h;\n  {DFF} h1 (.CLK(clk), .D(wk), .Q(h));"
    )
    .unwrap();
    v.push_str("endmodule\n");
    v
}

const SDC: &str = "set_input_delay 1 -clock clk [get_ports b]\n\
                   set_input_transition 0.02 [get_ports b]\n\
                   set_output_delay 1 -clock clk [get_ports z]\n";

fn knob(c: &mut Ctx, k: &str, v: KnobValue) {
    c.env.knobs.insert(k.to_owned(), v);
}

pub(super) fn place(reg: &sc_app::Registry, c: &mut Ctx) {
    call(
        reg,
        c,
        "floorplan.init",
        json!({"utilisation": 0.5, "aspect_ratio": 1.0, "core_margin_um": 2.0,
               "site": "unithd", "io_layers_horizontal": ["met3"],
               "io_layers_vertical": ["met2"], "pins": "even"}),
    )
    .unwrap();
    // The cases are pinned at the packed placement of the density 1.
    c.env.knobs.insert(
        "place.global.target_density".to_owned(),
        sc_api::knob::KnobValue::Float(1.0),
    );
    call(reg, c, "place.global", json!({"init": "center"})).unwrap();
}

pub(super) fn inst(d: &Design, name: &str) -> InstId {
    use sc_core::names::NameLookup;
    (0..d.insts.len())
        .map(InstId::new)
        .find(|&i| d.insts.is_alive(i) && d.name(*d.insts.name.get(i.raw())) == name)
        .unwrap()
}

/// The report of the phase `design_rules` of `optimize` with `extra` params.
fn rules(reg: &sc_app::Registry, c: &mut Ctx, threads: usize, extra: &Value) -> Value {
    let mut p = json!({"phases": ["design_rules"]});
    for (k, v) in extra.as_object().unwrap() {
        p[k] = v.clone();
    }
    let out = sc_kernel::run_at(threads, || call(reg, c, "optimize", p))
        .unwrap()
        .unwrap_or_else(|e| panic!("optimize: {}: {}", e.code().as_str(), e.message));
    out["phases"][0]["design_rules"].clone()
}

/// The violations of the transition class as `timing.drc` counts them, the limits as they are.
fn exact_transition(reg: &sc_app::Registry, c: &mut Ctx) -> u64 {
    knob(c, "timing.wire", KnobValue::Str("steiner".into()));
    knob(c, "timing.delay_calc", KnobValue::Str("correlate".into()));
    call(reg, c, "timing.drc", json!({"nets": "all"})).unwrap()["transition"]["violations"]
        .as_u64()
        .unwrap()
}

/// `d` (a `buf_4` behind input `a`) drives 30 inverters well inside its limits.
fn fan_design() -> String {
    let mut v = String::from(
        "module top (input clk, input a);\n  wire w;\n  \
         sky130_fd_sc_hd__buf_4 d (.A(a), .X(w));\n",
    );
    for i in 0..30 {
        writeln!(v, "  wire q{i};\n  {INV} f{i} (.A(w), .Y(q{i}));").unwrap();
    }
    v.push_str("endmodule\n");
    v
}

/// The margin makes the phase repair a net that meets its limit; `timing.drc` reads the limits
/// as they are, so it finds nothing before or after. Without the margin the phase has no work.
#[test]
fn a_slew_margin_overfixes_and_the_check_reads_the_limit_as_it_is() {
    let build = |margin: f64| {
        let dir = tempfile::tempdir().unwrap();
        let sdc = "set_input_transition 0.02 [get_ports a]\n\
                   set_max_transition 0.5 [current_design]\n";
        let (reg, mut c) = setup_with(dir.path(), &fan_design(), 50, sdc);
        knob(&mut c, "opt.buffer.slew_margin", KnobValue::Float(margin));
        place(&reg, &mut c);
        assert_eq!(exact_transition(&reg, &mut c), 0);
        let out = rules(&reg, &mut c, 1, &json!({}));
        assert_eq!(exact_transition(&reg, &mut c), 0);
        out
    };
    let plain = build(0.0);
    assert_eq!(plain["start"]["slew"], 0, "{plain}");
    assert_eq!(plain["nets"], 0, "{plain}");
    let tight = build(90.0);
    assert_ne!(tight["start"]["slew"], 0, "{tight}");
    assert_ne!(tight["nets"], 0, "{tight}");
    assert!(
        tight["end"]["slew"].as_u64() < tight["start"]["slew"].as_u64(),
        "{tight}"
    );
}

/// The counts of `OPT0130` are those of `timing.drc`: the fanout limit is not margined, so with
/// the limit from the constraints both read 30 loads against 8 before and the same after, and the
/// note names the limit it counted with.
#[test]
fn the_fanout_counts_of_the_note_are_those_of_timing_drc() {
    let dir = tempfile::tempdir().unwrap();
    let sdc = "set_input_transition 0.02 [get_ports a]\nset_max_fanout 8 [current_design]\n";
    let (reg, mut c) = setup_with(dir.path(), &fan_design(), 50, sdc);
    place(&reg, &mut c);
    let fanout = |reg: &sc_app::Registry, c: &mut Ctx| {
        knob(c, "timing.wire", KnobValue::Str("steiner".into()));
        knob(c, "timing.delay_calc", KnobValue::Str("correlate".into()));
        call(reg, c, "timing.drc", json!({"nets": "all"})).unwrap()["fanout"]["violations"]
            .as_u64()
            .unwrap()
    };
    let before = fanout(&reg, &mut c);
    assert_eq!(before, 1);
    let _ = emitted(&mut c);
    let out = rules(&reg, &mut c, 1, &json!({}));
    let after = fanout(&reg, &mut c);
    assert_eq!(out["start"]["fanout"], before, "{out}");
    assert_eq!(out["end"]["fanout"], after, "{out}");
    let note = emitted(&mut c)
        .into_iter()
        .find(|d| d.code().as_str() == "OPT0130")
        .expect("OPT0130");
    assert!(
        note.message.contains(&format!(
            "fanout {before} -> {after} (counted as `timing.drc` counts, with "
        )),
        "{}",
        note.message
    );
    assert!(
        note.message
            .contains("transition limits scaled by 1 and the capacitance limits by 1)"),
        "{}",
        note.message
    );
}

/// The capacitance margin works as the slew margin does.
#[test]
fn a_cap_margin_overfixes_and_the_check_reads_the_limit_as_it_is() {
    let dir = tempfile::tempdir().unwrap();
    let sdc = "set_input_transition 0.02 [get_ports a]\n";
    let (reg, mut c) = setup_with(dir.path(), &fan_design(), 50, sdc);
    knob(&mut c, "opt.buffer.cap_margin", KnobValue::Float(99.0));
    place(&reg, &mut c);
    let out = rules(&reg, &mut c, 1, &json!({}));
    assert_ne!(out["start"]["cap"], 0, "{out}");
    assert_ne!(out["nets"], 0, "{out}");
    knob(&mut c, "timing.wire", KnobValue::Str("steiner".into()));
    knob(
        &mut c,
        "timing.delay_calc",
        KnobValue::Str("correlate".into()),
    );
    let drc = call(&reg, &mut c, "timing.drc", json!({"nets": "all"})).unwrap();
    assert_eq!(drc["capacitance"]["violations"], 0, "{drc}");
}

/// The liveness, the place and the master of every instance.
fn cells(d: &Design) -> Vec<(bool, i32, i32, String)> {
    (0..d.insts.len())
        .map(|i| {
            (
                d.insts.is_alive(InstId::new(i)),
                *d.insts.x.get(i),
                *d.insts.y.get(i),
                format!("{:?}", d.insts.master.get(i)),
            )
        })
        .collect()
}

/// The design of [`design`] with 400 flops, plus `w1`, a `buf_1` behind input `c` that drives
/// the large inputs of 40 `buf_16`: the phase upsizes it. Placed and legalised when `legalise`.
fn placed_start(
    dir: &Path,
    threads: i64,
    legalise: bool,
) -> (std::sync::Arc<sc_app::Registry>, Ctx) {
    let mut v = design(400).replace(
        "module top (input clk, input a, input b, output z);",
        "module top (input clk, input a, input b, input c, output z);",
    );
    let mut extra = format!("  wire wc;\n  {BUF} w1 (.A(c), .X(wc));\n");
    for i in 0..40 {
        writeln!(
            extra,
            "  wire r{i};\n  sky130_fd_sc_hd__buf_16 v{i} (.A(wc), .X(r{i}));"
        )
        .unwrap();
    }
    v = v.replace("endmodule\n", &format!("{extra}endmodule\n"));
    let sdc = format!("{SDC}set_input_transition 0.02 [get_ports c]\n");
    let (reg, mut c) = setup_with(dir, &v, 50, &sdc);
    knob(&mut c, "run.threads", KnobValue::Int(threads));
    place(&reg, &mut c);
    if legalise {
        call(&reg, &mut c, "place.legalize", json!({"scope": "all"})).unwrap();
    }
    (reg, c)
}

/// On a legal placement, `legalize_changed` puts the buffers the phase inserted and the cells it
/// resized on free sites, the placement is legal after it and the output has the wirelength; the
/// note `OPT0044` gives the moves. Without it the new buffers stay where the trees put them and
/// the placement is not legal.
#[test]
fn legalize_changed_places_the_changed_cells() {
    let go = |changed: bool| {
        let dir = tempfile::tempdir().unwrap();
        let (reg, mut c) = placed_start(dir.path(), 1, true);
        let _ = emitted(&mut c);
        let out = rules(&reg, &mut c, 1, &json!({"legalize_changed": changed}));
        let notes = emitted(&mut c);
        let check = call(&reg, &mut c, "place.check", json!({"require": "report"})).unwrap();
        (out, notes, check["violations"].clone())
    };
    let (out, notes, violations) = go(true);
    assert_ne!(out["buffers"], 0, "{out}");
    assert_eq!(violations, json!([]), "{out}");
    assert!(
        out["legalized"]["hpwl_dbu"].as_f64().unwrap() > 0.0,
        "{out}"
    );
    assert!(
        notes.iter().any(|d| d.code().as_str() == "OPT0044"),
        "{notes:?}"
    );
    let (out, notes, violations) = go(false);
    assert_ne!(out["buffers"], 0, "{out}");
    assert_ne!(violations, json!([]), "{out}");
    assert!(out.get("legalized").is_none(), "{out}");
    assert!(!notes.iter().any(|d| d.code().as_str() == "OPT0044"));
}

/// The phase gives the same design and output at 1 and 8 threads.
#[test]
fn the_phase_is_the_same_at_1_and_8_threads() {
    let go = |threads: usize| {
        let dir = tempfile::tempdir().unwrap();
        let (reg, mut c) = placed_start(dir.path(), i64::try_from(threads).unwrap(), true);
        let out = rules(&reg, &mut c, threads, &json!({"legalize_changed": true}));
        (out, cells(&c.db.snapshot().design))
    };
    assert_eq!(go(1), go(8));
}
