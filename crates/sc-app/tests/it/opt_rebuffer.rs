//! The phase `rebuffer` of `optimize` on small placed sky130 designs (needs `SC_SKY130_HD`): a weak driver with a far
//! critical sink, the keep rule, the skips and their codes, the checks of the two transactions
//! against wrong edits, the restore of the epoch after an error, and the same result at 1 and 8
//! threads.
#![allow(
    clippy::unwrap_used,
    clippy::too_many_lines,
    clippy::many_single_char_names,
    clippy::cast_possible_truncation,
    clippy::cast_possible_wrap,
    reason = "test code"
)]

use std::fmt::Write as _;
use std::path::Path;

use sc_api::knob::KnobValue;
use sc_core::geom::{Orient, Point};
use sc_core::id::{InstId, NetId, PinId};
use sc_core::names::NameLookup;
use sc_db::{Design, MasterRef, PlaceStatus};
use sc_kernel::Ctx;
use sc_opt::Hier;
use sc_opt::codes::{REBUFFER_DISAGREE, REMOVAL_CHECK_ALL, SELF_CHECK};
use sc_opt::remove::{Guard, Scope};
use serde_json::{Value, json};

use super::opt_buffer::{BUF, INV};
use super::synth_check::{call, ctx, emitted, registry};

const DFF: &str = "sky130_fd_sc_hd__dfxtp_1";

/// The clock and the arrival of the input `a`.
fn sdc(period: f64, extra: &str) -> String {
    format!(
        "create_clock -name clk -period {period} [get_ports clk]\n\
         set_input_delay 0.1 -clock clk [get_ports a]\n\
         set_input_transition 0.02 [get_ports a]\n{extra}"
    )
}

/// [`sdc`] with the drivers `cells` marked: a test about the trees keeps the cell of its driver
/// (the choice of the driver cell has its own pass cases).
fn sdc_marked(period: f64, cells: &str, extra: &str) -> String {
    sdc(
        period,
        &format!("set_dont_touch [get_cells {cells}]\n{extra}"),
    )
}

fn knob(c: &mut Ctx, k: &str, v: KnobValue) {
    c.env.knobs.insert(k.to_owned(), v);
}

/// A placed design: the netlist `v`, the constraints `s`, a floorplan of utilisation `util` and
/// the global placement.
fn start(dir: &Path, v: &str, s: &str, util: f64) -> (std::sync::Arc<sc_app::Registry>, Ctx) {
    start_pins(dir, v, s, util, "even")
}

/// [`start`] with the I/O pins `pins` (`even` or `none`: no pin has a place).
fn start_pins(
    dir: &Path,
    v: &str,
    s: &str,
    util: f64,
    pins: &str,
) -> (std::sync::Arc<sc_app::Registry>, Ctx) {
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
        json!({"utilisation": util, "aspect_ratio": 1.0, "core_margin_um": 2.0,
               "site": "unithd", "io_layers_horizontal": ["met3"],
               "io_layers_vertical": ["met2"], "pins": pins}),
    )
    .unwrap();
    call(&reg, &mut c, "place.global", json!({"init": "center"})).unwrap();
    let _ = emitted(&mut c);
    (reg, c)
}

fn inst(d: &Design, name: &str) -> InstId {
    (0..d.insts.len())
        .map(InstId::new)
        .find(|&i| d.insts.is_alive(i) && d.inst_name(i) == name)
        .unwrap_or_else(|| panic!("no instance {name}"))
}

fn pin_of(d: &Design, i: InstId, pin: &str) -> PinId {
    d.pins_of(i)
        .into_iter()
        .find(|&p| d.name(*d.pins.port.get(p.raw())) == pin)
        .unwrap()
}

fn net_of(d: &Design, name: &str, pin: &str) -> Option<NetId> {
    *d.pins.net.get(pin_of(d, inst(d, name), pin).raw())
}

fn cell_of(d: &Design, i: InstId) -> String {
    let MasterRef::LibCell(m) = *d.insts.master.get(i.raw()) else {
        panic!("not a leaf cell");
    };
    d.libs.as_deref().unwrap().master(m).name.clone()
}

/// Places the instances in `at` (name, x um, y um) where they are, `Placed`.
fn put(c: &mut Ctx, at: &[(&str, i32, i32)]) {
    let snap = c.db.snapshot();
    let mut t = c.db.begin();
    for &(name, x, y) in at {
        t.place(
            inst(&snap.design, name),
            Point {
                x: x * 1000,
                y: y * 1000,
            },
            Orient::N,
            PlaceStatus::Placed,
        )
        .unwrap();
    }
    let _ = t.commit("hand placement");
}

/// The netlist as text: connected pins per instance, sorted.
fn text(d: &Design) -> std::collections::BTreeMap<String, Vec<String>> {
    sc_db::view::view(
        d,
        sc_db::view::ViewOpts {
            sorted: true,
            connected_only: true,
        },
    )
}

/// Runs the phase `rebuffer` of `optimize` alone and returns what the pass reports.
fn call_rebuffer(reg: &sc_app::Registry, c: &mut Ctx) -> Result<Value, sc_api::diag::Diagnostic> {
    let mut out = reg
        .command("optimize")
        .unwrap()
        .run_json(c, json!({"phases": ["rebuffer"]}))?;
    Ok(out["phases"][0]["rebuffer"].take())
}

fn rebuffer(reg: &sc_app::Registry, c: &mut Ctx, threads: usize) -> Value {
    sc_kernel::run_at(threads, || call_rebuffer(reg, c))
        .unwrap()
        .unwrap_or_else(|e| panic!("{}: {}", e.code().as_str(), e.message))
}

fn codes(c: &mut Ctx) -> Vec<(String, String)> {
    emitted(c)
        .iter()
        .map(|d| (d.code().as_str().to_owned(), d.message.clone()))
        .collect()
}

/// The setup slack in ps of the pin, the worse edge.
fn slack(reg: &sc_app::Registry, c: &mut Ctx, pin: &str) -> f64 {
    let o = call(reg, c, "timing.slack", json!({"pin": pin})).unwrap();
    let _ = emitted(c);
    ["rise", "fall"]
        .iter()
        .filter_map(|e| o["setup"][e].as_f64())
        .fold(f64::INFINITY, f64::min)
}

/// `a` drives the weak inverter `d`, which drives `n` flops: `f0` far away, the others near.
fn weak(n: usize) -> String {
    let mut v = String::from("module top (input clk, input a);\n  wire w;\n");
    writeln!(v, "  {INV} d (.A(a), .Y(w));").unwrap();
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

fn weak_placed(dir: &Path, n: usize) -> (std::sync::Arc<sc_app::Registry>, Ctx) {
    weak_placed_with(dir, n, &sdc_marked(0.2, "d", ""))
}

/// [`weak_placed`] with the constraints `sdc` (the driver is not marked in `sdc` when the test
/// is about the choice of its cell).
fn weak_placed_with(dir: &Path, n: usize, sdc: &str) -> (std::sync::Arc<sc_app::Registry>, Ctx) {
    let (reg, mut c) = start(dir, &weak(n), sdc, 0.02);
    let mut at: Vec<(String, i32, i32)> = vec![("d".to_owned(), 5, 5), ("f0".to_owned(), 90, 90)];
    for i in 1..n {
        at.push((format!("f{i}"), 6 + (i as i32 % 8), 6 + (i as i32 / 8)));
    }
    let at: Vec<(&str, i32, i32)> = at.iter().map(|(n, x, y)| (n.as_str(), *x, *y)).collect();
    put(&mut c, &at);
    (reg, c)
}

/// The driver is not marked: it gets another cell together with its tree, the step counts it
/// and the slack of the far sink gains.
#[test]
fn a_weak_driver_gets_a_larger_cell_with_its_tree() {
    let dir = tempfile::tempdir().unwrap();
    let (reg, mut c) = weak_placed_with(dir.path(), 40, &sdc(0.2, ""));
    let before = slack(&reg, &mut c, "f0/D");
    let was = {
        let d = c.db.snapshot().design;
        cell_of(&d, inst(&d, "d"))
    };
    let out = rebuffer(&reg, &mut c, 1);
    let m = codes(&mut c);
    let after = slack(&reg, &mut c, "f0/D");
    assert_eq!(out["drivers_resized"], 1, "{out} {m:?}");
    assert_eq!(out["first_resized"], "d", "{out}");
    assert!(m.iter().any(|(code, _)| code == "OPT0140"), "{m:?}");
    let d = c.db.snapshot().design;
    assert_ne!(cell_of(&d, inst(&d, "d")), was, "{out}");
    assert!(after > before, "before {before} after {after}: {out}");
}

#[test]
fn a_weak_driver_with_a_far_critical_sink_gets_a_strong_buffer_near_the_driver() {
    let dir = tempfile::tempdir().unwrap();
    let (reg, mut c) = weak_placed(dir.path(), 40);
    let before = slack(&reg, &mut c, "f0/D");
    let out = rebuffer(&reg, &mut c, 1);
    let m = codes(&mut c);
    let after = slack(&reg, &mut c, "f0/D");
    assert_eq!(out["rebuffered"], 1, "{out} {m:?}");
    assert!(out["buffers_in"].as_u64().unwrap() >= 1, "{out}");
    // The inverter alone drives 40 flops and 130 um of wire at about 520 ps; one strong buffer
    // next to it takes that load, so the far flop gains at least 100 ps (the model gives 250).
    assert!(
        after > before + 100.0,
        "before {before} after {after}: {out}"
    );
    let d = c.db.snapshot().design;
    let new: Vec<String> = (0..d.insts.len())
        .map(InstId::new)
        .filter(|&i| d.insts.is_alive(i))
        .map(|i| d.inst_name(i).into_owned())
        .filter(|n| n.starts_with('g'))
        .collect();
    assert_eq!(
        new.len() as u64,
        out["buffers_in"].as_u64().unwrap(),
        "{new:?}"
    );
    for n in &new {
        let i = inst(&d, n);
        assert_ne!(
            cell_of(&d, i),
            BUF,
            "a stronger cell than the weak driver's"
        );
        assert_eq!(*d.insts.status.get(i.raw()), PlaceStatus::Placed);
        assert_eq!(d.insts.origin_of(i), sc_db::InstOrigin::Repair);
    }
    let done = m.iter().find(|(code, _)| code == "OPT0097").unwrap();
    assert!(done.1.contains("nets left out for other reasons"), "{m:?}");
}

/// `n` copies of the design of `two_levels` side by side: per chain the weak inverter `d1` drives
/// ten flops and `d2`, which drives thirty. The roots lie on two levels and are many on each, so
/// the join of the parallel plans and the order of the commits across roots are exercised.
fn chains(n: usize) -> String {
    let mut v = String::from("module top (input clk, input a);\n");
    for k in 0..n {
        writeln!(
            v,
            "  wire w1_{k}, w2_{k};\n  {INV} d1_{k} (.A(a), .Y(w1_{k}));\n  \
             {INV} d2_{k} (.A(w1_{k}), .Y(w2_{k}));"
        )
        .unwrap();
        for i in 0..40 {
            let net = if i < 30 { "w2" } else { "w1" };
            writeln!(
                v,
                "  wire q{k}_{i};\n  {DFF} f{k}_{i} (.CLK(clk), .D({net}_{k}), .Q(q{k}_{i}));"
            )
            .unwrap();
        }
    }
    v.push_str("endmodule\n");
    v
}

fn chains_placed(dir: &Path, n: usize) -> (std::sync::Arc<sc_app::Registry>, Ctx) {
    let (reg, mut c) = start(dir, &chains(n), &sdc_marked(0.2, "d*", ""), 0.02);
    let mut at: Vec<(String, i32, i32)> = Vec::new();
    for k in 0..n {
        let x = 5 + 12 * k as i32;
        at.push((format!("d1_{k}"), x, 5));
        at.push((format!("d2_{k}"), x + 3, 8));
        at.push((format!("f{k}_0"), x + 80, 90));
        at.push((format!("f{k}_30"), x + 80, 5));
        for i in (1..30).chain(31..40) {
            at.push((format!("f{k}_{i}"), x + 4 + (i % 8), 9 + (i / 8)));
        }
    }
    let at: Vec<(&str, i32, i32)> = at.iter().map(|(n, x, y)| (n.as_str(), *x, *y)).collect();
    put(&mut c, &at);
    (reg, c)
}

/// Every live instance with its cell, the nets of its pins, its status and its origin.
fn instance_dump(d: &Design) -> Vec<String> {
    let mut text = Vec::new();
    for i in 0..d.insts.len() {
        let i = InstId::new(i);
        if d.insts.is_alive(i) {
            let nets: Vec<String> = d
                .pins_of(i)
                .into_iter()
                .map(|p| format!("{:?}", d.pins.net.get(p.raw())))
                .collect();
            text.push(format!(
                "{} {} {nets:?} {:?} {:?}",
                d.inst_name(i),
                cell_of(d, i),
                d.insts.status.get(i.raw()),
                d.insts.origin_of(i)
            ));
        }
    }
    text
}

#[test]
fn rebuffer_is_the_same_at_1_and_8_threads() {
    let mut runs = Vec::new();
    for threads in [1, 8] {
        let dir = tempfile::tempdir().unwrap();
        let (reg, mut c) = chains_placed(dir.path(), 4);
        let out = rebuffer(&reg, &mut c, threads);
        let m = codes(&mut c);
        // Many roots on several levels, several of them rebuffered in one level.
        let levels = out["levels"].as_array().unwrap();
        assert!(levels.len() >= 2, "{out} {m:?}");
        assert!(
            levels.iter().all(
                |l| l["roots"].as_u64().unwrap() >= 4 && l["rebuffered"].as_u64().unwrap() >= 4
            ),
            "{out} {m:?}"
        );
        let text = instance_dump(&c.db.snapshot().design);
        let m: Vec<_> = m
            .into_iter()
            .filter(|(c, _)| c.starts_with("OPT"))
            .collect();
        runs.push((out.to_string(), m, text));
    }
    assert_eq!(runs[0], runs[1]);
}

/// One run of the phase `rebuffer`: its output, its `OPT` notes and the design. `stripped` runs on a
/// design with netlist buffers (the strip and the build transaction), else on two chains of
/// drivers with far sinks (the build transaction alone).
fn rebuffer_run(self_check: bool, stripped: bool) -> (Value, Vec<(String, String)>, Vec<String>) {
    let dir = tempfile::tempdir().unwrap();
    let (reg, mut c) = if stripped {
        buffer_chain_placed(dir.path(), "")
    } else {
        chains_placed(dir.path(), 2)
    };
    knob(&mut c, "run.self_check", KnobValue::Bool(self_check));
    let out = rebuffer(&reg, &mut c, 1);
    let m: Vec<_> = codes(&mut c)
        .into_iter()
        .filter(|(c, _)| c.starts_with("OPT"))
        .collect();
    (out, m, instance_dump(&c.db.snapshot().design))
}

#[test]
fn rebuffer_is_the_same_with_the_self_check_on_and_off() {
    for stripped in [false, true] {
        let (on, off) = (rebuffer_run(true, stripped), rebuffer_run(false, stripped));
        let rebuffered: u64 = on.0["levels"]
            .as_array()
            .unwrap()
            .iter()
            .map(|l| l["rebuffered"].as_u64().unwrap())
            .sum();
        // The build transaction ran (second case: the strip transaction).
        assert!(rebuffered >= 1, "{stripped}: {}", on.0);
        if stripped {
            assert!(on.0["buffers_out"].as_u64().unwrap() >= 1, "{}", on.0);
        } else {
            assert!(on.0["buffers_in"].as_u64().unwrap() >= 1, "{}", on.0);
        }
        assert_eq!(on, off, "stripped = {stripped}");
    }
}

#[test]
fn a_driver_with_no_place_is_an_error_not_a_silent_skip() {
    let dir = tempfile::tempdir().unwrap();
    let (reg, mut c) = weak_placed(dir.path(), 4);
    let d = c.db.snapshot().design;
    let mut t = c.db.begin();
    t.place(
        inst(&d, "d"),
        Point { x: 0, y: 0 },
        Orient::N,
        PlaceStatus::Unplaced,
    )
    .unwrap();
    let _ = t.commit("unplace the driver");
    let epoch = c.db.snapshot().epoch;
    let e = sc_kernel::run_at(1, || call_rebuffer(&reg, &mut c))
        .unwrap()
        .unwrap_err();
    assert_eq!(e.code().as_str(), "TIM0401", "{}", e.message);
    assert_eq!(c.db.snapshot().epoch, epoch);
}

/// The chain `u -> b1 -> b2 -> f0, f1` of two netlist buffers, with `extra` in the constraints.
fn buffer_chain_placed(dir: &Path, extra: &str) -> (std::sync::Arc<sc_app::Registry>, Ctx) {
    let v = format!(
        "module top (input clk, input a);\n  wire w0, w1, w2, q0, q1;\n  {INV} u (.A(a), .Y(w0));\n  {BUF} b1 (.A(w0), .X(w1));\n  \
         {BUF} b2 (.A(w1), .X(w2));\n  {DFF} f0 (.CLK(clk), .D(w2), .Q(q0));\n  \
         {DFF} f1 (.CLK(clk), .D(w2), .Q(q1));\nendmodule\n"
    );
    let (reg, mut c) = start(dir, &v, &sdc_marked(0.2, "u", extra), 0.02);
    put(
        &mut c,
        &[
            ("u", 4, 4),
            ("b1", 5, 5),
            ("b2", 20, 20),
            ("f0", 90, 90),
            ("f1", 8, 8),
        ],
    );
    (reg, c)
}

/// The rebuffer family: a buffer with the keep flag keeps its tree, as under `set_dont_touch`.
#[test]
fn a_kept_buffer_keeps_its_tree_under_rebuffer() {
    let dir = tempfile::tempdir().unwrap();
    let (reg, mut c) = buffer_chain_placed(dir.path(), "");
    super::synth_check::keep(&mut c, &["b1"]);
    let epoch = c.db.snapshot().epoch;
    let out = rebuffer(&reg, &mut c, 1);
    let m = codes(&mut c);
    assert_eq!(out["buffers_out"], 0, "{out} {m:?}");
    assert_eq!(out["rebuffered"], 0, "{out} {m:?}");
    assert!(out["skipped"]["dont_touch"].as_u64().unwrap() >= 1, "{out}");
    assert!(m.iter().any(|(code, _)| code == "OPT0090"), "{m:?}");
    assert_eq!(c.db.snapshot().epoch, epoch);
}

#[test]
fn a_marked_buffer_keeps_its_tree_and_an_unmarked_one_is_rebuffered() {
    // Without the mark the command takes the netlist buffers out and builds.
    let dir = tempfile::tempdir().unwrap();
    let (reg, mut c) = buffer_chain_placed(dir.path(), "");
    let out = rebuffer(&reg, &mut c, 1);
    let _ = emitted(&mut c);
    assert!(out["buffers_out"].as_u64().unwrap() >= 1, "{out}");
    // With `set_dont_touch` on a buffer, or on a net of the tree, the tree stays as it is.
    for extra in [
        "set_dont_touch [get_cells b1]\n",
        "set_dont_touch [get_nets w1]\n",
    ] {
        let dir = tempfile::tempdir().unwrap();
        let (reg, mut c) = buffer_chain_placed(dir.path(), extra);
        let epoch = c.db.snapshot().epoch;
        let out = rebuffer(&reg, &mut c, 1);
        let m = codes(&mut c);
        assert_eq!(out["buffers_out"], 0, "{extra}: {out} {m:?}");
        assert_eq!(out["rebuffered"], 0, "{extra}: {out} {m:?}");
        assert!(out["skipped"]["dont_touch"].as_u64().unwrap() >= 1, "{out}");
        assert!(
            m.iter().any(|(code, _)| code == "OPT0090"),
            "{extra}: {m:?}"
        );
        assert_eq!(c.db.snapshot().epoch, epoch, "{extra}");
        assert_eq!(alive(&c.db.snapshot().design, &["b1", "b2"]), [true, true]);
    }
}

#[test]
fn a_marked_root_net_is_not_rebuffered() {
    // `a` drives the weak inverter `d`; its output net `w` is marked, so no tree is built on it.
    let dir = tempfile::tempdir().unwrap();
    let (reg, mut c) = start(
        dir.path(),
        &weak(40),
        &sdc(0.2, "set_dont_touch [get_nets w]\n"),
        0.02,
    );
    let mut at: Vec<(String, i32, i32)> = vec![("d".to_owned(), 5, 5), ("f0".to_owned(), 90, 90)];
    for i in 1..40 {
        at.push((format!("f{i}"), 6 + (i % 8), 6 + (i / 8)));
    }
    let at: Vec<(&str, i32, i32)> = at.iter().map(|(n, x, y)| (n.as_str(), *x, *y)).collect();
    put(&mut c, &at);
    let epoch = c.db.snapshot().epoch;
    let out = rebuffer(&reg, &mut c, 1);
    let m = codes(&mut c);
    assert_eq!(out["rebuffered"], 0, "{out} {m:?}");
    assert_eq!(out["skipped"]["dont_touch"], 1, "{out}");
    let hit = m.iter().find(|(code, _)| code == "OPT0090").unwrap();
    assert!(hit.1.contains('w'), "{hit:?}");
    assert_eq!(c.db.snapshot().epoch, epoch);
}

/// `d` drives a flop and the output port `z`.
fn with_output_port() -> String {
    format!(
        "module top (input clk, input a, output z);\n  wire q;\n  {BUF} d (.A(a), .X(z));\n  \
         {DFF} f0 (.CLK(clk), .D(z), .Q(q));\nendmodule\n"
    )
}

#[test]
fn a_root_net_with_an_output_port_of_the_top_is_a_root_with_the_port_as_a_leaf() {
    let dir = tempfile::tempdir().unwrap();
    let (reg, mut c) = start(dir.path(), &with_output_port(), &sdc(0.2, ""), 0.02);
    let out = rebuffer(&reg, &mut c, 1);
    let m = codes(&mut c);
    assert_eq!(out["skipped"]["output_port"], 0, "{out}");
    assert!(out["roots"].as_u64().unwrap() >= 1, "{out}");
    assert!(m.iter().all(|(code, _)| code != "OPT0099"), "{m:?}");
}

/// The input port `p` drives three flops and has no driving cell.
fn port_root() -> String {
    let mut v = String::from("module top (input clk, input a, input p);\n  wire qa;\n");
    writeln!(v, "  {BUF} d (.A(a), .X(qa));").unwrap();
    for i in 0..3 {
        writeln!(
            v,
            "  wire q{i};\n  {DFF} f{i} (.CLK(clk), .D(p), .Q(q{i}));"
        )
        .unwrap();
    }
    v.push_str("endmodule\n");
    v
}

#[test]
fn a_port_root_without_a_driving_cell_is_skipped_with_its_code() {
    let dir = tempfile::tempdir().unwrap();
    let (reg, mut c) = start(
        dir.path(),
        &port_root(),
        &sdc(1.0, "set_input_delay 0.1 -clock clk [get_ports p]\n"),
        0.02,
    );
    let out = rebuffer(&reg, &mut c, 1);
    let m = codes(&mut c);
    assert_eq!(out["skipped"]["port_no_drive"], 2, "{out}");
    // The two nets of `p` and `a` have no driving cell; the first in net order is named.
    let note = m.iter().find(|(code, _)| code == "OPT0098").unwrap();
    assert!(
        note.1
            .starts_with("2 input ports have no driving cell, such as `"),
        "{m:?}"
    );
    assert!(note.1.contains("`a`") || note.1.contains("`p`"), "{m:?}");
}

#[test]
fn a_port_root_with_a_driving_cell_is_rebuffered_with_the_stage_of_the_port() {
    let dir = tempfile::tempdir().unwrap();
    let (reg, mut c) = start(
        dir.path(),
        &port_root(),
        &sdc(
            1.0,
            "set_input_delay 0.1 -clock clk [get_ports p]\n\
             set_driving_cell -lib_cell sky130_fd_sc_hd__buf_1 [get_ports p]\n",
        ),
        0.02,
    );
    put(&mut c, &[("f0", 90, 90), ("f1", 6, 6), ("f2", 7, 6)]);
    let out = rebuffer(&reg, &mut c, 1);
    let _ = emitted(&mut c);
    // `p` is a root with its own driving cell; `a` has none.
    assert_eq!(out["skipped"]["port_no_drive"], 1, "{out}");
    assert!(out["roots"].as_u64().unwrap() >= 1, "{out}");
}

#[test]
fn the_index_is_patched_after_the_strip_and_the_build_passes_its_check() {
    // A chain of two netlist buffers in front of two flops, one far: the command takes both out
    // and builds; the build is checked against the index patched by the strip (OPT0004 (c) would
    // fail on a stale one).
    let dir = tempfile::tempdir().unwrap();
    let v = format!(
        "module top (input clk, input a);\n  wire w0, w1, w2, q0, q1;\n  {INV} u (.A(a), .Y(w0));\n  {BUF} b1 (.A(w0), .X(w1));\n  \
         {BUF} b2 (.A(w1), .X(w2));\n  {DFF} f0 (.CLK(clk), .D(w2), .Q(q0));\n  \
         {DFF} f1 (.CLK(clk), .D(w2), .Q(q1));\nendmodule\n"
    );
    let (reg, mut c) = start(dir.path(), &v, &sdc(0.2, ""), 0.02);
    put(
        &mut c,
        &[
            ("u", 4, 4),
            ("b1", 5, 5),
            ("b2", 20, 20),
            ("f0", 90, 90),
            ("f1", 8, 8),
        ],
    );
    let out = rebuffer(&reg, &mut c, 1);
    let _ = emitted(&mut c);
    assert!(out["buffers_out"].as_u64().unwrap() >= 1, "{out}");
    let d = c.db.snapshot().design;
    // The netlist buffers are gone or replaced; both flops are still driven from `a`.
    let reach = |flop: &str| -> bool {
        let mut n = net_of(&d, flop, "D");
        for _ in 0..8 {
            let Some(net) = n else { return false };
            let drv = (0..d.pins.len()).map(PinId::new).find(|&p| {
                *d.pins.net.get(p.raw()) == Some(net) && {
                    let name = d.name(*d.pins.port.get(p.raw()));
                    name == "X" || name == "Y"
                }
            });
            match drv {
                None => return true,
                Some(p) => {
                    n = *d
                        .pins
                        .net
                        .get(pin_of(&d, *d.pins.inst.get(p.raw()), "A").raw());
                }
            }
        }
        false
    };
    assert!(reach("f0") && reach("f1"));
}

#[test]
fn empty_nets_are_deleted_once_at_the_end() {
    let dir = tempfile::tempdir().unwrap();
    let v = format!(
        "module top (input clk, input a);\n  wire w0, w1, q0, q1;\n  {INV} u (.A(a), .Y(w0));\n  {BUF} b1 (.A(w0), .X(w1));\n  \
         {DFF} f0 (.CLK(clk), .D(w1), .Q(q0));\n  {DFF} f1 (.CLK(clk), .D(w1), .Q(q1));\nendmodule\n"
    );
    let (reg, mut c) = start(dir.path(), &v, &sdc_marked(0.2, "u", ""), 0.02);
    put(
        &mut c,
        &[("u", 4, 4), ("b1", 5, 5), ("f0", 90, 90), ("f1", 8, 8)],
    );
    let w1 = net_of(&c.db.snapshot().design, "b1", "X").unwrap();
    let e0 = c.db.snapshot().epoch;
    let out = rebuffer(&reg, &mut c, 1);
    let _ = emitted(&mut c);
    let s = c.db.snapshot();
    let levels_edited = out["levels"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|l| l["buffers_out"].as_u64().unwrap() + l["buffers_in"].as_u64().unwrap() > 0)
        .count();
    if out["buffers_out"].as_u64().unwrap() > 0 {
        assert!(!s.design.nets.is_alive(w1), "the empty net is deleted");
        // The strip and the build of each edited level, and one commit for the nets.
        let strips = out["levels"]
            .as_array()
            .unwrap()
            .iter()
            .map(|l| {
                u64::from(l["buffers_out"].as_u64().unwrap() > 0)
                    + u64::from(l["buffers_in"].as_u64().unwrap() > 0)
            })
            .sum::<u64>();
        assert!(levels_edited >= 1);
        assert_eq!(s.epoch.0 - e0.0, strips + 1);
    }
}

#[test]
fn an_error_in_a_later_level_restores_the_epoch() {
    // Two levels with edits: `d1` drives 10 flops, one far, and `d2`; `d2` drives 30 flops, one
    // far. The level of `d2` is the later in the netlist and the first of the command.
    let dir = tempfile::tempdir().unwrap();
    let mut v = String::from("module top (input clk, input a);\n  wire w1, w2;\n");
    writeln!(
        v,
        "  {INV} d1 (.A(a), .Y(w1));\n  {INV} d2 (.A(w1), .Y(w2));"
    )
    .unwrap();
    for i in 0..30 {
        writeln!(
            v,
            "  wire q{i};\n  {DFF} f{i} (.CLK(clk), .D(w2), .Q(q{i}));"
        )
        .unwrap();
    }
    for i in 30..40 {
        writeln!(
            v,
            "  wire q{i};\n  {DFF} f{i} (.CLK(clk), .D(w1), .Q(q{i}));"
        )
        .unwrap();
    }
    v.push_str("endmodule\n");
    let (reg, mut c) = start(dir.path(), &v, &sdc_marked(0.2, "d*", ""), 0.02);
    let mut at: Vec<(String, i32, i32)> = vec![
        ("d1".to_owned(), 5, 5),
        ("d2".to_owned(), 8, 8),
        ("f0".to_owned(), 250, 250),
        ("f30".to_owned(), 250, 5),
    ];
    for i in (1..30).chain(31..40) {
        at.push((format!("f{i}"), 9 + (i % 8), 9 + (i / 8)));
    }
    let at: Vec<(&str, i32, i32)> = at.iter().map(|(n, x, y)| (n.as_str(), *x, *y)).collect();
    put(&mut c, &at);
    let _ = &reg;
    let before = text(&c.db.snapshot().design);
    let e0 = c.db.snapshot().epoch;
    let e = sc_kernel::run_at(1, || {
        let _armed = sc_opt::hooks::arm(sc_opt::hooks::RebufferFault::FailAfterSecondLevel);
        call_rebuffer(&reg, &mut c)
    })
    .unwrap()
    .unwrap_err();
    assert_eq!(
        e.code().as_str(),
        REBUFFER_DISAGREE.as_str(),
        "{}",
        e.message
    );
    // The undo of a commit is a new epoch of the old design: the design is the one before, and
    // the commits were made and taken back (the epoch moved).
    assert_eq!(text(&c.db.snapshot().design), before);
    assert_ne!(c.db.snapshot().epoch, e0);
    let _ = emitted(&mut c);
    // The timer and the index of the failed run were leased from the manager and are gone.
    let built = |n: &str| {
        c.env
            .analyses
            .stats()
            .into_iter()
            .find(|(m, _)| *m == n)
            .map_or(0, |(_, s)| s.builds)
    };
    assert_eq!((built("timing"), built("hier_state")), (1, 1));
    assert!(
        c.env.analyses.held().is_empty(),
        "{:?}",
        c.env.analyses.held()
    );
}

/// The chain `a -> b1 -> b2 -> f0, f1`, planned by hand for the wrong-edit tests.
fn chain() -> (std::sync::Arc<sc_app::Registry>, Ctx, tempfile::TempDir) {
    let dir = tempfile::tempdir().unwrap();
    let v = format!(
        "module top (input clk, input a);\n  wire w0, w1, w2, q0, q1;\n  {INV} u (.A(a), .Y(w0));\n  {BUF} b1 (.A(w0), .X(w1));\n  \
         {BUF} b2 (.A(w1), .X(w2));\n  {DFF} f0 (.CLK(clk), .D(w2), .Q(q0));\n  \
         {DFF} f1 (.CLK(clk), .D(w2), .Q(q1));\n  {INV} n (.A(q0), .Y());\nendmodule\n"
    );
    let (reg, c) = start(dir.path(), &v, &sdc(0.2, ""), 0.02);
    (reg, c, dir)
}

/// The edit checks of the stage run with `run.self_check` on and read nothing with it off: a
/// wrong build, a wrong strip and a wrong removal of hold buffers (each helper stands for the
/// sites that commit that kind of edit).
#[test]
fn the_edit_checks_follow_the_self_check_knob() {
    let (_reg, mut c, _dir) = chain();
    let snap = c.db.snapshot();
    let d = &snap.design;
    let libs = d.libs.as_deref().unwrap();
    let hier = Hier::new(d, libs).unwrap();
    let guard = Guard::default();
    let wrong = net_of(d, "f0", "CLK").unwrap();
    for on in [true, false] {
        knob(&mut c, "run.self_check", KnobValue::Bool(on));
        let env = &c.env;
        // A leaf connected to the wrong net.
        let mut t = c.db.begin();
        t.connect(pin_of(d, inst(d, "f1"), "D"), Some(wrong))
            .unwrap();
        let r = sc_cmd_timing::verify_edit(env, &hier, &t);
        drop(t);
        // A deleted instance that is no buffer, checked as a strip and as a hold removal.
        let mut t = c.db.begin();
        t.delete_inst(inst(d, "f1")).unwrap();
        let strip = sc_cmd_timing::verify_cells_edit(env, &hier, &t, Scope::All(&guard));
        let hold =
            sc_cmd_timing::verify_of_edit(env, &hier, &t, Scope::Marked, sc_db::InstOrigin::Hold);
        drop(t);
        if on {
            assert_eq!(r.unwrap_err().code().as_str(), SELF_CHECK.as_str());
            assert_eq!(
                strip.unwrap_err().code().as_str(),
                REMOVAL_CHECK_ALL.as_str()
            );
            assert_eq!(hold.unwrap_err().code().as_str(), "OPT0040");
        } else {
            r.unwrap();
            strip.unwrap();
            hold.unwrap();
        }
    }
}

#[test]
fn the_strip_and_build_checks_catch_a_wrong_edit() {
    let (_reg, mut c, _dir) = chain();
    let snap = c.db.snapshot();
    let d = &snap.design;
    let libs = d.libs.as_deref().unwrap();
    let hier = Hier::new(d, libs).unwrap();
    let guard = Guard::default();
    let w2 = net_of(d, "b2", "X").unwrap();
    // The strip with a deleted non-buffer: `OPT0094` (b).
    let mut t = c.db.begin();
    t.delete_inst(inst(d, "f1")).unwrap();
    let e = sc_opt::remove::verify_cells(&hier, &t, Scope::All(&guard)).unwrap_err();
    assert_eq!(
        e.code().as_str(),
        REMOVAL_CHECK_ALL.as_str(),
        "{}",
        e.message
    );
    assert!(e.message.contains("(b)"), "{}", e.message);
    drop(t);
    // The build with a leaf connected to the wrong net: `OPT0004`.
    let mut t = c.db.begin();
    let wrong = net_of(d, "f0", "CLK").unwrap();
    t.connect(pin_of(d, inst(d, "f1"), "D"), Some(wrong))
        .unwrap();
    let e = sc_opt::verify(&hier, &t).unwrap_err();
    assert_eq!(e.code().as_str(), SELF_CHECK.as_str(), "{}", e.message);
    drop(t);
    // The build with an inverter in place of a buffer: refused by the edit (`OPT0027`) or the check.
    let mut names = sc_opt::Names::scan(d, &[d.top.unwrap()]);
    let inv = libs.cell(INV).unwrap();
    let plan = sc_opt::BufferPlan {
        net: Some(w2),
        nets: vec![d.top.unwrap()],
        buffers: vec![sc_opt::NewBuffer {
            module: d.top.unwrap(),
            cell: inv,
            at: Point { x: 0, y: 0 },
            input: sc_opt::NetRef::Existing(w2),
            output: sc_opt::NetRef::New(0),
        }],
        moves: Vec::new(),
        punches: Vec::new(),
        port_moves: Vec::new(),
    };
    let mut t = c.db.begin();
    let e = sc_opt::apply(
        &mut t,
        libs,
        &mut names,
        &[plan],
        &[],
        sc_db::InstOrigin::Repair,
        &sc_db::dont_touch::DontTouch::none(),
    )
    .unwrap_err();
    assert_eq!(e.code().as_str(), "OPT0027", "{}", e.message);
    drop(t);
}

/// Every name in `names` that is alive.
fn alive(d: &Design, names: &[&str]) -> Vec<bool> {
    names
        .iter()
        .map(|n| {
            (0..d.insts.len())
                .map(InstId::new)
                .any(|i| d.insts.is_alive(i) && d.inst_name(i) == *n)
        })
        .collect()
}

#[test]
fn a_buffer_on_a_port_net_is_a_leaf_above_and_a_root_below() {
    // `b1` drives the output port `y` (and a far flop): it is not removable, so the tree of `u`
    // ends at its input pin (a leaf) and its own net is a root with the port as a leaf.
    let dir = tempfile::tempdir().unwrap();
    let v = format!(
        "module top (input clk, input a, output y);\n  wire w0, q0, q1;\n  {INV} u (.A(a), .Y(w0));\n  \
         {BUF} b1 (.A(w0), .X(y));\n  {DFF} f0 (.CLK(clk), .D(y), .Q(q0));\n  \
         {DFF} f1 (.CLK(clk), .D(y), .Q(q1));\nendmodule\n"
    );
    let (reg, mut c) = start(dir.path(), &v, &sdc(0.2, ""), 0.02);
    put(
        &mut c,
        &[("u", 4, 4), ("b1", 5, 5), ("f0", 90, 90), ("f1", 8, 8)],
    );
    let out = rebuffer(&reg, &mut c, 1);
    let _ = emitted(&mut c);
    let d = c.db.snapshot().design;
    assert_eq!(alive(&d, &["b1"]), [true], "{out}");
    // `b1` still drives the port net and its input is on the net of `u`.
    assert_eq!(net_of(&d, "u", "Y"), net_of(&d, "b1", "A"), "{out}");
    // The port is a leaf of the root `b1`, not a reason to leave it.
    assert_eq!(out["skipped"]["output_port"], 0, "{out}");
}

#[test]
fn a_tree_above_dp_sinks_is_rebuffered_at_its_largest_small_subtrees() {
    // `u` drives two netlist buffers with six flops each: twelve leaves, above `dp_sinks` 8. The
    // root net of `u` is left as it is, the buffers stay, and the two subtrees are roots.
    let dir = tempfile::tempdir().unwrap();
    let mut v = format!(
        "module top (input clk, input a);\n  wire w0, x1, x2;\n  {INV} u (.A(a), .Y(w0));\n  \
         {BUF} b1 (.A(w0), .X(x1));\n  {BUF} b2 (.A(w0), .X(x2));\n"
    );
    for i in 0..12 {
        let net = if i < 6 { "x1" } else { "x2" };
        writeln!(
            v,
            "  wire q{i};\n  {DFF} f{i} (.CLK(clk), .D({net}), .Q(q{i}));"
        )
        .unwrap();
    }
    v.push_str("endmodule\n");
    let (reg, mut c) = start(dir.path(), &v, &sdc(0.2, ""), 0.02);
    knob(&mut c, "opt.buffer.dp_sinks", KnobValue::Int(8));
    let mut at: Vec<(String, i32, i32)> = vec![
        ("u".to_owned(), 4, 4),
        ("b1".to_owned(), 6, 6),
        ("b2".to_owned(), 7, 7),
    ];
    for i in 0..12 {
        at.push((format!("f{i}"), 10 + 4 * (i % 6), 10 + 30 * (i / 6)));
    }
    let at: Vec<(&str, i32, i32)> = at.iter().map(|(n, x, y)| (n.as_str(), *x, *y)).collect();
    put(&mut c, &at);
    let w0 = net_of(&c.db.snapshot().design, "u", "Y");
    let out = rebuffer(&reg, &mut c, 1);
    let _ = emitted(&mut c);
    let d = c.db.snapshot().design;
    assert_eq!(out["above_dp_sinks"], 1, "{out}");
    assert_eq!(out["above"][0]["leaves"], 12, "{out}");
    assert_eq!(out["above"].as_array().unwrap().len(), 1, "{out}");
    // The buffers of the first level stay on the net of `u`.
    assert_eq!(alive(&d, &["b1", "b2"]), [true, true], "{out}");
    assert_eq!(net_of(&d, "b1", "A"), w0);
    assert_eq!(net_of(&d, "b2", "A"), w0);
    assert!(out["roots"].as_u64().unwrap() >= 2, "{out}");
}

/// The two-level design of the restore test.
fn two_levels(dir: &Path) -> (std::sync::Arc<sc_app::Registry>, Ctx) {
    let mut v = String::from("module top (input clk, input a);\n  wire w1, w2;\n");
    writeln!(
        v,
        "  {INV} d1 (.A(a), .Y(w1));\n  {INV} d2 (.A(w1), .Y(w2));"
    )
    .unwrap();
    for i in 0..30 {
        writeln!(
            v,
            "  wire q{i};\n  {DFF} f{i} (.CLK(clk), .D(w2), .Q(q{i}));"
        )
        .unwrap();
    }
    for i in 30..40 {
        writeln!(
            v,
            "  wire q{i};\n  {DFF} f{i} (.CLK(clk), .D(w1), .Q(q{i}));"
        )
        .unwrap();
    }
    v.push_str("endmodule\n");
    let (reg, mut c) = start(dir, &v, &sdc(0.2, ""), 0.02);
    let mut at: Vec<(String, i32, i32)> = vec![
        ("d1".to_owned(), 5, 5),
        ("d2".to_owned(), 8, 8),
        ("f0".to_owned(), 90, 90),
        ("f30".to_owned(), 90, 5),
    ];
    for i in (1..30).chain(31..40) {
        at.push((format!("f{i}"), 9 + (i % 8), 9 + (i / 8)));
    }
    let at: Vec<(&str, i32, i32)> = at.iter().map(|(n, x, y)| (n.as_str(), *x, *y)).collect();
    put(&mut c, &at);
    (reg, c)
}

#[test]
fn nets_are_done_from_the_last_level_down() {
    // `d2` is downstream of `d1`: its level is higher. The levels are visited from the highest
    // down, so a tree is edited after the trees below it have their required times.
    let dir = tempfile::tempdir().unwrap();
    let (reg, mut c) = two_levels(dir.path());
    let out = rebuffer(&reg, &mut c, 1);
    let _ = emitted(&mut c);
    let levels: Vec<u64> = out["levels"]
        .as_array()
        .unwrap()
        .iter()
        .map(|l| l["level"].as_u64().unwrap())
        .collect();
    assert!(levels.len() >= 2, "{out}");
    assert!(levels.windows(2).all(|w| w[0] > w[1]), "{levels:?}");
}

#[test]
fn the_old_buffers_of_any_origin_are_stripped() {
    // A chain of a netlist buffer and one that a repair step inserted, in front of a far flop.
    let dir = tempfile::tempdir().unwrap();
    let v = format!(
        "module top (input clk, input a);\n  wire w0, w1, w2, q0, q1;\n  {INV} u (.A(a), .Y(w0));\n  \
         {BUF} b1 (.A(w0), .X(w1));\n  {BUF} b2 (.A(w1), .X(w2));\n  \
         {DFF} f0 (.CLK(clk), .D(w2), .Q(q0));\n  {DFF} f1 (.CLK(clk), .D(w2), .Q(q1));\nendmodule\n"
    );
    let (reg, mut c) = start(dir.path(), &v, &sdc(0.2, ""), 0.02);
    put(
        &mut c,
        &[
            ("u", 4, 4),
            ("b1", 5, 5),
            ("b2", 20, 20),
            ("f0", 90, 90),
            ("f1", 8, 8),
        ],
    );
    let snap = c.db.snapshot();
    let mut t = c.db.begin();
    t.set_inst_origin(inst(&snap.design, "b2"), sc_db::InstOrigin::Repair)
        .unwrap();
    let _ = t.commit("mark");
    let out = rebuffer(&reg, &mut c, 1);
    let _ = emitted(&mut c);
    let d = c.db.snapshot().design;
    assert_eq!(out["buffers_out"], 2, "{out}");
    assert_eq!(alive(&d, &["b1", "b2"]), [false, false], "{out}");
}

#[test]
fn a_large_net_isolates_its_critical_sink_and_clusters_the_others() {
    // The weak inverter drives 120 flops directly, one far away: above `dp_sinks` 16, so the
    // dynamic program cannot take the net whole. The far flop stays a terminal of its own, the
    // others go behind cluster buffers, and the far flop gains.
    let dir = tempfile::tempdir().unwrap();
    let (reg, mut c) = weak_placed(dir.path(), 120);
    knob(&mut c, "opt.buffer.dp_sinks", KnobValue::Int(16));
    let before = slack(&reg, &mut c, "f0/D");
    let out = rebuffer(&reg, &mut c, 1);
    let m = codes(&mut c);
    let after = slack(&reg, &mut c, "f0/D");
    assert_eq!(out["above_dp_sinks"], 1, "{out} {m:?}");
    assert_eq!(out["above_rebuffered"], 1, "{out} {m:?}");
    assert!(out["buffers_in"].as_u64().unwrap() >= 2, "{out}");
    assert!(
        after > before + 100.0,
        "before {before} after {after}: {out}"
    );
    // The flops that are not critical hang on new nets behind buffers: the inverter drives fewer
    // pins than before.
    let d = c.db.snapshot().design;
    let drv = net_of(&d, "d", "Y").unwrap();
    let on_root = (0..120)
        .filter(|i| net_of(&d, &format!("f{i}"), "D") == Some(drv))
        .count();
    assert!(
        on_root < 60,
        "{on_root} flops left on the net of the driver"
    );
}

#[test]
fn without_the_isolation_a_large_net_keeps_its_tree() {
    // The net of the test above with `opt.rebuffer.isolate` off: the root above `dp_sinks` is
    // not planned, nothing is rebuffered and the critical flop keeps its slack.
    let dir = tempfile::tempdir().unwrap();
    let (reg, mut c) = weak_placed(dir.path(), 120);
    knob(&mut c, "opt.buffer.dp_sinks", KnobValue::Int(16));
    knob(&mut c, "opt.rebuffer.isolate", KnobValue::Bool(false));
    let before = slack(&reg, &mut c, "f0/D");
    let out = rebuffer(&reg, &mut c, 1);
    let m = codes(&mut c);
    let after = slack(&reg, &mut c, "f0/D");
    assert_eq!(out["above_dp_sinks"], 1, "{out} {m:?}");
    assert_eq!(out["above_rebuffered"], 0, "{out} {m:?}");
    assert_eq!(out["buffers_in"], 0, "{out}");
    assert!(
        (after - before).abs() < 1e-9,
        "before {before} after {after}"
    );
}

/// The flow step `rebuffer` of `optimize` with the phase `rebuffer`, with the line `step_knobs`
/// of its table and `set` as `--set` values, resolved: the knobs of the step as the runner gives them (`Resolution::for_step`) and
/// the hashes of the flow.
fn rebuffer_step(
    reg: &sc_app::Registry,
    step_knobs: &str,
    set: &[(String, KnobValue)],
) -> (sc_api::knob::KnobValues, sc_app::config::StepHashes) {
    let text = format!(
        "[[step]]\npath = \"rebuffer\"\ncommand = \"optimize\"\nparams = {{ phases = [\"rebuffer\"] }}\n{step_knobs}"
    );
    let flow = sc_app::flow::Flow::parse(&text, "f.toml", reg).unwrap();
    let res = sc_app::resolve::resolve(reg, &flow, set).unwrap();
    let hashes = sc_app::config::step_hashes(reg, &flow, &res, &[0]).unwrap();
    (res.for_step(reg, &flow, 0), hashes)
}

#[test]
fn a_knob_of_the_rebuffer_phase_reaches_the_step_and_its_hash() {
    // `--set opt.rebuffer.isolate=false` on the flow step: the step reads the knob, its hash
    // changes, and with the knobs the step gets the run gives the result of the test above.
    let dir = tempfile::tempdir().unwrap();
    let (reg, mut c) = weak_placed(dir.path(), 120);
    knob(&mut c, "opt.buffer.dp_sinks", KnobValue::Int(16));
    let isolate_off = [("opt.rebuffer.isolate".to_owned(), KnobValue::Bool(false))];
    let (default_knobs, default_hash) = rebuffer_step(&reg, "", &[]);
    let (set_knobs, set_hash) = rebuffer_step(&reg, "", &isolate_off);
    // The same knob in the table of the step: accepted, read and in the hash.
    let (table_knobs, table_hash) =
        rebuffer_step(&reg, "knobs = { \"opt.rebuffer.isolate\" = false }\n", &[]);
    assert_eq!(
        table_knobs.get("opt.rebuffer.isolate"),
        set_knobs.get("opt.rebuffer.isolate")
    );
    assert_ne!(default_hash.hashes, table_hash.hashes);
    assert_eq!(
        default_knobs.get("opt.rebuffer.isolate"),
        Some(&KnobValue::Bool(true))
    );
    assert_eq!(
        set_knobs.get("opt.rebuffer.isolate"),
        Some(&KnobValue::Bool(false)),
        "the step does not read the knob of its own phase"
    );
    assert_ne!(
        default_hash.hashes, set_hash.hashes,
        "the knob is not in the hash of the step"
    );
    for (name, v) in set_knobs.iter() {
        c.env.knobs.insert(name.clone(), v.clone());
    }
    let out = rebuffer(&reg, &mut c, 1);
    assert_eq!(out["above_dp_sinks"], 1, "{out}");
    assert_eq!(out["above_rebuffered"], 0, "{out}");
    assert_eq!(out["buffers_in"], 0, "{out}");
}

/// What a run leaves of the design, as text.
fn design_text(c: &Ctx) -> Vec<String> {
    let d = c.db.snapshot().design;
    let mut text = Vec::new();
    for i in 0..d.insts.len() {
        let i = InstId::new(i);
        if d.insts.is_alive(i) {
            let nets: Vec<String> = d
                .pins_of(i)
                .into_iter()
                .map(|p| format!("{:?}", d.pins.net.get(p.raw())))
                .collect();
            text.push(format!(
                "{} {} {nets:?} {:?}",
                d.inst_name(i),
                cell_of(&d, i),
                d.insts.status.get(i.raw()),
            ));
        }
    }
    text
}

/// The phase `rebuffer` leaves its timer in the partial mode (`bring_partial`, no end in production):
/// the command after it, on the kept timer, gives what it gives on a timer built for it.
#[test]
fn a_repair_after_a_rebuffer_on_the_kept_timer_equals_one_on_a_new_timer() {
    let mut runs = Vec::new();
    for keep in [true, false] {
        let dir = tempfile::tempdir().unwrap();
        let (reg, mut c) = chains_placed(dir.path(), 4);
        rebuffer(&reg, &mut c, 1);
        if keep {
            let mut held = c.env.analyses.held();
            held.sort_unstable();
            assert_eq!(held, ["hier_state", "timing"]);
        } else {
            c.env.analyses = sc_kernel::Analyses::new();
        }
        let out = call(
            &reg,
            &mut c,
            "optimize",
            json!({"phases": ["design_rules"]}),
        )
        .unwrap();
        let stats = c
            .env
            .analyses
            .stats()
            .into_iter()
            .find(|(n, _)| *n == "timing")
            .map(|(_, s)| s)
            .unwrap_or_default();
        runs.push((out.to_string(), design_text(&c), stats.builds));
    }
    assert_eq!(runs[0].0, runs[1].0);
    assert_eq!(runs[0].1, runs[1].1);
    // The phase reads the timer with its own key (no strip bound), so it builds one in both
    // runs; the kept run also counts the timer of the rebuffer.
    assert_eq!(
        runs[0].2,
        runs[1].2 + 1,
        "the kept run built {} timers",
        runs[0].2
    );
}

/// With two scenarios a plain `optimize` says once which one it uses, before any phase: the
/// phases that rebuffer do not repeat it.
#[test]
fn a_plain_optimize_notes_its_scenario_once() {
    let dir = tempfile::tempdir().unwrap();
    let mut v = String::from("module top (input clk, input a, output z);\n  wire n;\n");
    writeln!(v, "  {INV} drv (.A(a), .Y(n));\n  assign z = 1'b0;").unwrap();
    for i in 0..12 {
        writeln!(
            v,
            "  wire q{i};\n  {DFF} f{i} (.CLK(clk), .D(n), .Q(q{i}));"
        )
        .unwrap();
    }
    v.push_str("endmodule\n");
    let (reg, mut c) = start(dir.path(), &v, &sdc(1.0, ""), 0.4);
    call(
        &reg,
        &mut c,
        "timing.scenarios",
        json!({"scenarios": [
            {"name": "first", "corner": "tt", "mode": "default", "checks": ["setup"]},
            {"name": "second", "corner": "tt", "mode": "default", "checks": ["hold"]}]}),
    )
    .unwrap();
    let _ = emitted(&mut c);
    let out = call(&reg, &mut c, "optimize", json!({})).unwrap();
    let names: Vec<&str> = out["phases"]
        .as_array()
        .unwrap()
        .iter()
        .map(|p| p["phase"].as_str().unwrap())
        .collect();
    assert!(names.contains(&"rebuffer"), "{names:?}");
    let ds = emitted(&mut c);
    let at: Vec<usize> = (0..ds.len())
        .filter(|&i| ds[i].code().as_str() == "APP1426")
        .collect();
    assert_eq!(at, [0], "{ds:?}");
    assert!(ds[0].message.contains("`first`"), "{}", ds[0].message);
}

/// The instance that drives the net of the port `name`, followed back through the buffers
/// of a repair (`g<k>`).
fn port_driver(d: &Design, name: &str) -> String {
    let port = (0..d.ports.len())
        .map(sc_core::id::PortId::new)
        .find(|&p| d.ports.is_alive(p) && d.name(*d.ports.name.get(p.raw())) == name)
        .unwrap_or_else(|| panic!("no port {name}"));
    assert_eq!(*d.ports.dir.get(port.raw()), sc_db::PortDir::Output);
    let mut net = d.ports.net_of(port).unwrap();
    loop {
        let drv = (0..d.pins.len())
            .map(PinId::new)
            .find(|&p| {
                d.pins.is_alive(p)
                    && *d.pins.net.get(p.raw()) == Some(net)
                    && matches!(d.name(*d.pins.port.get(p.raw())), "X" | "Y" | "Q")
            })
            .unwrap();
        let i = *d.pins.inst.get(drv.raw());
        let n = d.inst_name(i).to_string();
        if n.starts_with('g') && cell_of(d, i).contains("__buf_") {
            net = (*d.pins.net.get(pin_of(d, i, "A").raw())).unwrap();
        } else {
            return n;
        }
    }
}

fn far_port_sdc() -> String {
    sdc(
        0.2,
        "set_output_delay 0.0 -clock clk [get_ports z]\nset_load 0.5 [get_ports z]\n",
    )
}

#[test]
fn a_far_output_port_gets_a_buffer_and_keeps_its_load_and_required_time() {
    let dir = tempfile::tempdir().unwrap();
    let (reg, mut c) = start(dir.path(), &with_output_port(), &far_port_sdc(), 0.02);
    let before = slack(&reg, &mut c, "z");
    let out = rebuffer(&reg, &mut c, 1);
    assert!(out["buffers_in"].as_u64().unwrap() >= 1, "{out}");
    let d = c.db.snapshot().design;
    // The port keeps its name and direction and is behind a buffer of `d`.
    assert_eq!(port_driver(&d, "z"), "d");
    let z = (0..d.ports.len())
        .map(sc_core::id::PortId::new)
        .find(|&p| d.name(*d.ports.name.get(p.raw())) == "z")
        .unwrap();
    assert_ne!(
        d.ports.net_of(z),
        net_of(&d, "d", "X"),
        "the port is on the net of a buffer"
    );
    // The timer still has the load and the output delay of the port: a finite, better slack.
    let after = slack(&reg, &mut c, "z");
    assert!(after.is_finite() && after > before, "{before} {after}");
    // The port keeps the net of its name, so the driver pin moves, not the port: no rebuild.
    assert_eq!(out["timer_rebuilds"], 0, "{out}");
    // A second run puts no further buffer in front of the same port.
    let again = rebuffer(&reg, &mut c, 1);
    assert_eq!(again["buffers_in"], 0, "{again}");
}

#[test]
fn a_port_behind_a_buffer_survives_the_hold_repair_and_a_verilog_round_trip() {
    let dir = tempfile::tempdir().unwrap();
    let s = format!(
        "{}set_output_delay -min 0.05 -clock clk [get_ports z]\n",
        far_port_sdc()
    );
    let (reg, mut c) = start(dir.path(), &with_output_port(), &s, 0.02);
    rebuffer(&reg, &mut c, 1);
    reg.command("optimize")
        .unwrap()
        .run_json(&mut c, json!({"phases": ["hold"]}))
        .unwrap();
    let _ = emitted(&mut c);
    let d = c.db.snapshot().design;
    assert_eq!(port_driver(&d, "z"), "d");
    // Written and read again, the port is bound to the net of its last buffer.
    let v = dir.path().join("out.v");
    call(
        &reg,
        &mut c,
        "io.write_verilog",
        json!({"out": v, "hierarchy": "stored"}),
    )
    .unwrap();
    let text = std::fs::read_to_string(&v).unwrap();
    // The port keeps the net of its name: no alias for it, and the text has one driver per net.
    assert!(!text.contains("assign z"), "{text}");
    let mut c2 = ctx(&reg, None, true);
    call(&reg, &mut c2, "io.read_verilog", json!({"files": [v]})).unwrap();
    let d2 = c2.db.snapshot().design;
    assert_eq!(port_driver(&d2, "z"), "d");
    for (i, dd) in [&d, &d2].into_iter().enumerate() {
        assert_eq!(max_drivers(dd), 1, "design {i}");
        // The function is that of `d` alone, a buffer: no inversion on the way.
        assert!(!chain_inverts(dd, "z"), "design {i}");
    }
}

/// The most drivers (output pins of cells) on any net.
fn max_drivers(d: &Design) -> usize {
    let mut n: std::collections::BTreeMap<u32, usize> = std::collections::BTreeMap::new();
    for p in (0..d.pins.len()).map(PinId::new) {
        if d.pins.is_alive(p) && matches!(d.name(*d.pins.port.get(p.raw())), "X" | "Y" | "Q") {
            if let Some(net) = *d.pins.net.get(p.raw()) {
                *n.entry(net.raw()).or_default() += 1;
            }
        }
    }
    n.values().copied().max().unwrap_or(0)
}

/// Whether the cells between the port `name` and its source invert an odd number of times
/// (`inv` cells invert, `buf` cells do not).
fn chain_inverts(d: &Design, name: &str) -> bool {
    let port = (0..d.ports.len())
        .map(sc_core::id::PortId::new)
        .find(|&p| d.ports.is_alive(p) && d.name(*d.ports.name.get(p.raw())) == name)
        .unwrap();
    let mut net = d.ports.net_of(port).unwrap();
    let mut odd = false;
    loop {
        let drv = (0..d.pins.len())
            .map(PinId::new)
            .find(|&p| {
                d.pins.is_alive(p)
                    && *d.pins.net.get(p.raw()) == Some(net)
                    && matches!(d.name(*d.pins.port.get(p.raw())), "X" | "Y" | "Q")
            })
            .unwrap();
        let i = *d.pins.inst.get(drv.raw());
        odd ^= cell_of(d, i).contains("__inv_");
        match *d.pins.net.get(pin_of(d, i, "A").raw()) {
            Some(n) if d.inst_name(i) != "d" => net = n,
            _ => return odd,
        }
    }
}

#[test]
fn a_constraint_that_names_the_net_of_a_port_keeps_the_port_on_it() {
    // A `-through` list and `set_dont_touch` are the constructs that name a net; a limit, a load
    // or a `-from`/`-to` list on a net is refused by the timer (`TIM0216`, `TIM0211`).
    for extra in [
        "set_multicycle_path 2 -through [get_nets z]\n",
        "set_dont_touch [get_nets z]\n",
    ] {
        let dir = tempfile::tempdir().unwrap();
        let s = format!("{}{extra}", far_port_sdc());
        let (reg, mut c) = start(dir.path(), &with_output_port(), &s, 0.02);
        let out = rebuffer(&reg, &mut c, 1);
        let d = c.db.snapshot().design;
        let skipped = &out["skipped"];
        assert_eq!(
            skipped["output_port"].as_u64().unwrap() + skipped["dont_touch"].as_u64().unwrap(),
            1,
            "{extra}: {out}"
        );
        assert_eq!(out["buffers_in"], 0, "{extra}: {out}");
        assert_eq!(port_driver(&d, "z"), "d");
    }
}

/// The required time in ps at the port `z` of the worst setup path.
fn port_required(reg: &sc_app::Registry, c: &mut Ctx) -> f64 {
    let o = call(
        reg,
        c,
        "timing.paths",
        json!({"check": "setup", "count": 1, "endpoint": "z"}),
    )
    .unwrap();
    let _ = emitted(c);
    o["paths"][0]["required"].as_f64().unwrap()
}

#[test]
fn a_moved_port_keeps_its_required_time_of_the_period_less_delay_and_uncertainty() {
    let dir = tempfile::tempdir().unwrap();
    let s = sdc(
        0.2,
        "set_clock_uncertainty 0.01 [get_clocks clk]\n\
         set_output_delay 0.05 -clock clk [get_ports z]\n\
         set_load 0.5 [get_ports z]\n",
    );
    let (reg, mut c) = start(dir.path(), &with_output_port(), &s, 0.02);
    // Period 200 ps less the output delay 50 ps less the uncertainty 10 ps.
    let before = port_required(&reg, &mut c);
    assert!((before - 140.0).abs() < 1e-6, "{before}");
    let out = rebuffer(&reg, &mut c, 1);
    assert!(out["buffers_in"].as_u64().unwrap() >= 1, "{out}");
    let d = c.db.snapshot().design;
    assert_eq!(port_driver(&d, "z"), "d");
    let after = port_required(&reg, &mut c);
    assert!((after - 140.0).abs() < 1e-6, "{after}");
}

#[test]
fn a_second_port_on_a_net_moves_with_at_most_one_rebuild_of_the_timer_per_level() {
    let dir = tempfile::tempdir().unwrap();
    let v = format!(
        "module top (input clk, input a, output z, output w);\n  wire q;\n  {BUF} d (.A(a), .X(z));\n  \
         assign w = z;\n  {DFF} f0 (.CLK(clk), .D(z), .Q(q));\nendmodule\n"
    );
    let s = sdc(
        0.2,
        "set_output_delay 0.0 -clock clk [get_ports {z w}]\nset_load 0.5 [get_ports {z w}]\n",
    );
    let (reg, mut c) = start(dir.path(), &v, &s, 0.02);
    let out = rebuffer(&reg, &mut c, 1);
    assert!(out["buffers_in"].as_u64().unwrap() >= 1, "{out}");
    let levels = out["levels"].as_array().unwrap().len() as u64;
    assert!(out["timer_rebuilds"].as_u64().unwrap() <= levels, "{out}");
    let d = c.db.snapshot().design;
    assert_eq!(max_drivers(&d), 1);
    assert_eq!(port_driver(&d, "z"), "d");
    assert_eq!(port_driver(&d, "w"), "d");
}

/// `d` drives the port `z` alone.
fn port_only() -> String {
    format!("module top (input clk, input a, output z);\n  {BUF} d (.A(a), .X(z));\nendmodule\n")
}

#[test]
fn a_net_a_through_list_names_keeps_its_port_also_when_it_has_no_other_load() {
    // The net has one load: `is_shared_through` is false, only the name of the net holds.
    let dir = tempfile::tempdir().unwrap();
    let s = format!(
        "{}set_multicycle_path 2 -through [get_nets z]\n",
        far_port_sdc()
    );
    let (reg, mut c) = start(dir.path(), &port_only(), &s, 0.02);
    let out = rebuffer(&reg, &mut c, 1);
    assert_eq!(out["skipped"]["output_port"], 1, "{out}");
    assert_eq!(out["buffers_in"], 0, "{out}");
}

#[test]
fn pins_of_a_through_list_that_cover_the_net_keep_its_port_without_naming_the_net() {
    // `is_shared_through` holds (the driver and every load are in a list), `named_nets` does not.
    let dir = tempfile::tempdir().unwrap();
    let s = format!(
        "{}set_multicycle_path 2 -through [get_pins {{d/X f0/D}}] -through [get_ports z]\n",
        far_port_sdc()
    );
    let (reg, mut c) = start(dir.path(), &with_output_port(), &s, 0.02);
    let out = rebuffer(&reg, &mut c, 1);
    assert_eq!(out["skipped"]["output_port"], 1, "{out}");
    assert_eq!(out["buffers_in"], 0, "{out}");
}

#[test]
fn the_bits_of_a_bus_port_keep_the_nets_of_their_names_and_the_text_has_one_driver_per_net() {
    let dir = tempfile::tempdir().unwrap();
    let v = format!(
        "module top (input clk, input a, output [1:0] z);\n  {BUF} d0 (.A(a), .X(z[0]));\n  \
         {BUF} d1 (.A(a), .X(z[1]));\nendmodule\n"
    );
    let s = sdc(
        0.2,
        "set_output_delay 0.0 -clock clk [get_ports {z[0] z[1]}]\nset_load 0.5 [get_ports {z[0] z[1]}]\n",
    );
    let (reg, mut c) = start(dir.path(), &v, &s, 0.02);
    let out = rebuffer(&reg, &mut c, 1);
    assert!(out["buffers_in"].as_u64().unwrap() >= 1, "{out}");
    assert_eq!(max_drivers(&c.db.snapshot().design), 1);
    // The writer refuses a net that has the name of a port it is not on (`VLG0227`).
    let f = dir.path().join("bus.v");
    call(
        &reg,
        &mut c,
        "io.write_verilog",
        json!({"out": f, "hierarchy": "stored"}),
    )
    .unwrap();
    let text = std::fs::read_to_string(&f).unwrap();
    assert!(!text.contains("assign z"), "{text}");
}

#[test]
fn the_trees_keep_the_port_on_the_net_of_its_name_too() {
    let dir = tempfile::tempdir().unwrap();
    let v = format!(
        "module top (input clk, input a, output z);\n  wire q;\n  {BUF} d (.A(a), .X(z));\n  \
         {DFF} f0 (.CLK(clk), .D(z), .Q(q));\nendmodule\n"
    );
    let s = sdc(
        0.2,
        "set_output_delay 0.0 -clock clk [get_ports z]\nset_load 0.5 [get_ports z]\n",
    );
    let (reg, mut c) = start(dir.path(), &v, &s, 0.02);
    let out = reg
        .command("optimize")
        .unwrap()
        .run_json(
            &mut c,
            json!({"phases": ["trees"], "trees_select": "stage"}),
        )
        .unwrap();
    let _ = emitted(&mut c);
    let d = c.db.snapshot().design;
    assert!(
        out["phases"][0]["trees"]["buffers"].as_u64().unwrap_or(0) >= 1,
        "{out}"
    );
    assert_eq!(max_drivers(&d), 1);
    let f = dir.path().join("trees.v");
    call(
        &reg,
        &mut c,
        "io.write_verilog",
        json!({"out": f, "hierarchy": "stored"}),
    )
    .unwrap();
    assert!(!std::fs::read_to_string(&f).unwrap().contains("assign z"));
}
