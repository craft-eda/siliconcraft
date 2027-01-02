//! The stage `buffer` on hand-made hierarchical sky130 netlists (needs `SC_SKY130_HD`): the upward
//! case with 3000 sinks in the parent, a driver in the top over two children, the skip notes,
//! the failed run and the result at 1, 8 and 16 threads.
#![allow(
    clippy::unwrap_used,
    clippy::too_many_lines,
    clippy::cast_possible_truncation,
    reason = "test code"
)]

use std::fmt::Write as _;
use std::path::Path;

use craft_api::diag::Diagnostic;
use craft_api::knob::KnobValue;
use craft_core::names::NameLookup;
use craft_db::MasterRef;
use craft_kernel::Ctx;
use serde_json::{Value, json};

use super::synth_check::{call, ctx, emitted, registry};

const SDC: &str = "create_clock -name clk -period 10 [get_ports clk]\n\
                   set_input_delay 1 -clock clk [get_ports a]\n\
                   set_input_transition 0.02 [get_ports a]\n";

/// The cell library name of an inverter of strength 1.
pub(super) const INV: &str = "sky130_fd_sc_hd__inv_1";
pub(super) const BUF: &str = "sky130_fd_sc_hd__buf_1";
/// The cell library name of a flop, for sinks that are timed.
pub(super) const DFF: &str = "sky130_fd_sc_hd__dfxtp_1";

pub(super) fn sinks(w: &str, tag: &str, n: usize) -> String {
    let mut s = String::new();
    for i in 0..n {
        writeln!(s, "  wire o{tag}{i};").unwrap();
        writeln!(s, "  {INV} s{tag}{i} (.A({w}), .Y(o{tag}{i}));").unwrap();
    }
    s
}

/// The driver is in `child`; `n` sinks and the instance of `child` are in `top`.
fn upward(n: usize) -> String {
    format!(
        "module child (input a, output y);\n  {BUF} d (.A(a), .X(y));\nendmodule\n\
         module top (input clk, input a);\n  wire w;\n  child c1 (.a(a), .y(w));\n{}endmodule\n",
        sinks("w", "", n)
    )
}

/// The driver is in `top`; `n` sinks are in each of the children `c1` and `c2`.
fn downward(n: usize) -> String {
    format!(
        "module child (input a);\n{}endmodule\n\
         module top (input clk, input a);\n  wire w;\n  {BUF} d (.A(a), .X(w));\n  \
         child c1 (.a(w));\n  child c2 (.a(w));\nendmodule\n",
        sinks("a", "", n)
    )
}

fn setup(dir: &Path, verilog: &str, threshold: i64) -> (std::sync::Arc<sc_app::Registry>, Ctx) {
    setup_with(dir, verilog, threshold, "")
}

/// `setup` with more SDC lines.
pub(super) fn setup_with(
    dir: &Path,
    verilog: &str,
    threshold: i64,
    sdc: &str,
) -> (std::sync::Arc<sc_app::Registry>, Ctx) {
    let reg = registry();
    let mut c = ctx(&reg, None, true);
    let set = |c: &mut Ctx, k: &str, v: KnobValue| {
        c.env.knobs.insert(k.to_owned(), v);
    };
    // The cases are pinned at the packed trial placement of the density 1.
    set(&mut c, "place.global.target_density", KnobValue::Float(1.0));
    set(
        &mut c,
        "synth.wire.site",
        KnobValue::List(vec!["unithd".into()]),
    );
    set(
        &mut c,
        "synth.wire.io_layers_horizontal",
        KnobValue::List(vec!["met3".into()]),
    );
    set(
        &mut c,
        "synth.wire.io_layers_vertical",
        KnobValue::List(vec!["met2".into()]),
    );
    set(&mut c, "timing.hfn.threshold", KnobValue::Int(threshold));
    let (v, s) = (dir.join("d.v"), dir.join("d.sdc"));
    std::fs::write(&v, verilog).unwrap();
    std::fs::write(&s, format!("{SDC}{sdc}")).unwrap();
    call(&reg, &mut c, "io.read_verilog", json!({"files": [v]})).unwrap();
    call(&reg, &mut c, "io.read_sdc", json!({"files": [s]})).unwrap();
    crate::synth_check::stage(&reg, &mut c, "uniquify", json!({})).unwrap();
    let _ = emitted(&mut c);
    (reg, c)
}

pub(super) fn codes(c: &mut Ctx) -> Vec<String> {
    emitted(c)
        .iter()
        .map(|d| d.code().as_str().to_owned())
        .collect()
}

/// The instances of `module` named `g<k>` that are buffers.
pub(super) fn new_buffers(c: &Ctx, module: &str) -> usize {
    let d = c.db.snapshot().design;
    (0..d.insts.len())
        .filter(|&i| *d.insts.alive.get(i))
        .filter(|&i| {
            d.name(*d.modules.name.get(d.insts.parent.get(i).raw())) == module
                && d.inst_name(i).starts_with('g')
                && matches!(d.insts.master.get(i), MasterRef::LibCell(_))
        })
        .count()
}

#[test]
fn upward_net_with_3000_sinks_in_the_parent_is_clean_after() {
    let dir = tempfile::tempdir().unwrap();
    // The driver may drive 30 fF only, less than the clusters of the parent leave on its port
    // net, so the child needs the buffer in front of its port net.
    let (reg, mut c) = setup_with(
        dir.path(),
        &upward(3000),
        1000,
        "set_max_capacitance 0.03 [get_pins c1/d/X]\n",
    );
    let before = c.db.snapshot();
    let out = call(&reg, &mut c, "buffer", json!({})).unwrap();
    assert_eq!(out["nets_buffered"], 1, "{out}");
    assert_eq!(out["nets_selected"], 1, "{out}");
    assert!(
        out["drc_before"]["capacitance"].as_u64().unwrap() >= 1,
        "{out}"
    );
    assert_eq!(out["drc_after"]["capacitance"], 0, "{out}");
    assert_eq!(out["drc_after"]["transition"], 0, "{out}");
    assert_eq!(out["drc_after"]["fanout"], 0, "{out}");
    let after = c.db.snapshot();
    assert_ne!(before.epoch, after.epoch);
    // The clusters are in `top`; the child has one buffer between the driver and its port net.
    assert!(new_buffers(&c, "top") > 0);
    assert_eq!(new_buffers(&c, "child"), 1);
    // No port is rebound.
    let ports = |s: &craft_db::Snapshot| -> Vec<u32> {
        (0..s.design.ports.len())
            .map(|p| *s.design.ports.net.get(p))
            .collect()
    };
    assert_eq!(ports(&before), ports(&after));
    // The per-net note and no warning.
    let cs = codes(&mut c);
    assert!(cs.contains(&"OPT0005".to_owned()), "{cs:?}");
    assert!(
        !cs.iter().any(|c| c == "OPT0018" || c == "OPT0024"),
        "{cs:?}"
    );
}

#[test]
fn a_driver_in_the_top_over_two_children_makes_subtrees_without_new_ports() {
    let dir = tempfile::tempdir().unwrap();
    let (reg, mut c) = setup(dir.path(), &downward(1500), 1000);
    let before = c.db.snapshot();
    let out = call(&reg, &mut c, "buffer", json!({})).unwrap();
    assert_eq!(out["nets_buffered"], 1, "{out}");
    assert_eq!(out["drc_after"]["capacitance"], 0, "{out}");
    let after = c.db.snapshot();
    assert_eq!(before.design.ports.len(), after.design.ports.len());
    // Both children got clusters of their own.
    assert!(new_buffers(&c, "child") > 0);
    assert!(new_buffers(&c, "child_1") > 0);
}

#[test]
fn a_net_below_the_threshold_is_untouched() {
    let dir = tempfile::tempdir().unwrap();
    let (reg, mut c) = setup(dir.path(), &upward(30), 1000);
    let before = c.db.snapshot();
    let out = call(&reg, &mut c, "buffer", json!({})).unwrap();
    assert_eq!(out["nets_selected"], 0, "{out}");
    let after = c.db.snapshot();
    assert_eq!(before.epoch, after.epoch);
}

#[test]
fn logical_topology_is_noted_and_builds_trees() {
    let dir = tempfile::tempdir().unwrap();
    let (reg, mut c) = setup(dir.path(), &upward(1200), 1000);
    c.env.knobs.insert(
        "opt.buffer.topology".into(),
        KnobValue::Str("logical".into()),
    );
    let out = call(&reg, &mut c, "buffer", json!({})).unwrap();
    assert_eq!(out["nets_buffered"], 1, "{out}");
    let cs = codes(&mut c);
    assert!(cs.contains(&"OPT0015".to_owned()), "{cs:?}");
}

#[test]
fn an_empty_buffer_list_is_opt0001_and_leaves_the_epoch() {
    let dir = tempfile::tempdir().unwrap();
    let (reg, mut c) = setup(dir.path(), &upward(1200), 1000);
    c.env.knobs.insert(
        "synth.dont_use".into(),
        KnobValue::List(vec!["sky130_fd_sc_hd__*".into()]),
    );
    let before = c.db.snapshot().epoch;
    let e: Diagnostic = call(&reg, &mut c, "buffer", json!({})).unwrap_err();
    assert_eq!(e.code().as_str(), "OPT0001", "{}", e.message);
    assert_eq!(c.db.snapshot().epoch, before);
}

#[test]
fn a_failed_trial_leaves_the_epoch() {
    let dir = tempfile::tempdir().unwrap();
    let (reg, mut c) = setup(dir.path(), &upward(1200), 1000);
    c.env.knobs.insert(
        "synth.wire.io_layers_vertical".into(),
        KnobValue::List(Vec::new()),
    );
    let before = c.db.snapshot().epoch;
    let e = call(&reg, &mut c, "buffer", json!({})).unwrap_err();
    assert_eq!(e.code().as_str(), "PIN0005", "{}", e.message);
    assert_eq!(c.db.snapshot().epoch, before);
}

#[test]
fn a_design_that_is_not_uniquified_is_db0225() {
    let dir = tempfile::tempdir().unwrap();
    let reg = registry();
    let mut c = ctx(&reg, None, true);
    let v = dir.path().join("d.v");
    std::fs::write(&v, downward(5)).unwrap();
    call(&reg, &mut c, "io.read_verilog", json!({"files": [v]})).unwrap();
    let s = dir.path().join("d.sdc");
    std::fs::write(&s, SDC).unwrap();
    call(&reg, &mut c, "io.read_sdc", json!({"files": [s]})).unwrap();
    let e = call(&reg, &mut c, "buffer", json!({})).unwrap_err();
    assert_eq!(e.code().as_str(), "DB0225", "{}", e.message);
    assert!(
        e.message.contains("is instantiated more than once")
            && e.message.ends_with(
                "run `design.flatten`, or `synthesize -from uniquify -to uniquify`, first"
            ),
        "{}",
        e.message
    );
}

/// Runs the command in a pool of `threads` and returns the Verilog text and the design.
fn at_threads(dir: &Path, threads: usize) -> (String, Vec<u8>, Value) {
    let (reg, mut c) = setup(dir, &upward(2500), 1000);
    c.env.knobs.insert(
        "run.threads".into(),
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
fn the_result_is_the_same_at_1_8_and_16_threads() {
    // The same folder for every run: the checkpoint holds the paths of the inputs.
    let dir = tempfile::tempdir().unwrap();
    let (v1, k1, o1) = at_threads(dir.path(), 1);
    for t in [8, 16] {
        let (v, k, o) = at_threads(dir.path(), t);
        assert!(v == v1, "the Verilog differs at {t} threads");
        assert!(k == k1, "the checkpoint differs at {t} threads");
        assert_eq!(o, o1, "the output differs at {t} threads");
    }
    assert!(v1.contains("sc_hfn0"));
}

/// A clock net and a constant net at the threshold are left alone, each with its note.
#[test]
fn clock_and_constant_nets_are_skipped_with_their_notes() {
    let mut v = String::from("module top (input clk, input a);\n");
    for i in 0..1200 {
        writeln!(v, "  wire q{i};").unwrap();
        writeln!(v, "  wire o{i};").unwrap();
        writeln!(
            v,
            "  sky130_fd_sc_hd__dfxtp_1 f{i} (.CLK(clk), .D(a), .Q(q{i}));"
        )
        .unwrap();
        writeln!(v, "  {INV} k{i} (.A(1'b0), .Y(o{i}));").unwrap();
    }
    v.push_str("endmodule\n");
    let dir = tempfile::tempdir().unwrap();
    let (reg, mut c) = setup(dir.path(), &v, 100);
    // The tie cells drive the constants, as in a mapped design; `a` is a data net that gets a
    // tree, the one net with 1200 clock pins is not touched.
    c.env
        .knobs
        .insert("tie.max_fanout".into(), KnobValue::Int(300));
    call(
        &reg,
        &mut c,
        "synthesize",
        json!({"from": "ties", "to": "ties"}),
    )
    .unwrap();
    let out = call(&reg, &mut c, "buffer", json!({})).unwrap();
    assert_eq!(out["skipped"]["clock"], 1, "{out}");
    assert!(out["skipped"]["constant"].as_u64().unwrap() >= 4, "{out}");
    assert_eq!(out["skipped"]["shape"], 0, "{out}");
    assert_eq!(out["nets_buffered"], 1, "{out}");
    let cs = codes(&mut c);
    assert!(cs.contains(&"OPT0010".to_owned()), "{cs:?}");
    assert!(cs.contains(&"OPT0022".to_owned()), "{cs:?}");
}

/// A flat net of `n` sinks. With `mixed` the sink cells come from a fixed-seed draw over four
/// cells of different input capacitance; otherwise they are all `inv_1`.
fn generated(n: usize, mixed: bool) -> String {
    let cells = [
        ("sky130_fd_sc_hd__inv_1", "Y"),
        ("sky130_fd_sc_hd__inv_4", "Y"),
        ("sky130_fd_sc_hd__buf_2", "X"),
        ("sky130_fd_sc_hd__inv_2", "Y"),
    ];
    let mut v = format!("module top (input clk, input a);\n  wire w;\n  {BUF} d (.A(a), .X(w));\n");
    let mut seed = 20_261_104_u64 + n as u64;
    for i in 0..n {
        seed = seed
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        let (cell, out) = if mixed {
            cells[usize::try_from((seed >> 33) % 4).unwrap()]
        } else {
            cells[0]
        };
        writeln!(v, "  wire o{i};\n  {cell} s{i} (.A(w), .{out}(o{i}));").unwrap();
    }
    v.push_str("endmodule\n");
    v
}

/// The sinks `s<i>` reachable from the driver `d` through buffers `g<k>`.
fn reached(c: &Ctx) -> usize {
    let snap = c.db.snapshot();
    let d = &snap.design;
    let pins = d.net_pins();
    let named = |p: craft_core::id::PinId| d.inst_name(d.pins.inst.get(p.raw()).raw()).into_owned();
    let drv = (0..d.pins.len())
        .map(craft_core::id::PinId::new)
        .find(|&p| {
            d.pins.is_alive(p) && named(p) == "d" && d.name(*d.pins.port.get(p.raw())) == "X"
        })
        .unwrap();
    let mut stack = vec![(*d.pins.net.get(drv.raw())).unwrap()];
    let mut sinks = 0;
    while let Some(net) = stack.pop() {
        for &p in pins.row(net.index()) {
            let inst = named(p);
            let port = d.name(*d.pins.port.get(p.raw()));
            if inst.starts_with('s') {
                sinks += 1;
            } else if inst.starts_with('g') && port == "A" {
                // The output pin of this buffer.
                let i = *d.pins.inst.get(p.raw());
                for q in d.pins_of(i) {
                    if d.name(*d.pins.port.get(q.raw())) == "X" {
                        stack.push((*d.pins.net.get(q.raw())).unwrap());
                    }
                }
            }
        }
    }
    sinks
}

/// Nets of 1000, 10,000 and 40,000 sinks, all alike and with a fixed-seed mix of cells:
/// every sink is reached through the buffers, and the design rules on the trial placement
/// (capacitance, transition, fanout) are met afterwards.
#[test]
fn generated_nets_of_1000_10000_and_40000_sinks_meet_the_design_rules() {
    for n in [1000_usize, 10_000, 40_000] {
        for mixed in [false, true] {
            let dir = tempfile::tempdir().unwrap();
            let (reg, mut c) = setup(dir.path(), &generated(n, mixed), 1000);
            let out = call(&reg, &mut c, "buffer", json!({})).unwrap();
            assert_eq!(out["nets_buffered"], 1, "{n} {mixed}: {out}");
            assert!(
                out["drc_before"]["capacitance"].as_u64().unwrap() >= 1,
                "{out}"
            );
            for class in ["capacitance", "transition", "fanout"] {
                assert_eq!(out["drc_after"][class], 0, "{n} {mixed} {class}: {out}");
            }
            assert_eq!(reached(&c), n, "{n} {mixed}: sinks reached");
            let cs = codes(&mut c);
            assert!(
                !cs.iter().any(|x| x == "OPT0018" || x == "OPT0024"),
                "{cs:?}"
            );
        }
    }
}

/// `at_threads` on a given netlist and knobs.
fn at_threads_with(
    dir: &Path,
    threads: usize,
    verilog: &str,
    threshold: i64,
    knobs: &[(&str, KnobValue)],
) -> (String, Vec<u8>, Value) {
    let (reg, mut c) = setup(dir, verilog, threshold);
    c.env.knobs.insert(
        "run.threads".into(),
        KnobValue::Int(i64::try_from(threads).unwrap()),
    );
    for (k, v) in knobs {
        c.env.knobs.insert((*k).to_owned(), v.clone());
    }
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

/// The dynamic program (`builder = vg`) in mode `full` on a moderate net and on the upward
/// net (repeaters and clusters across segments): the same bytes at 1, 8 and 16 threads.
#[test]
fn the_vg_builder_and_mode_full_give_the_same_result_at_1_8_and_16_threads() {
    let knobs = [
        ("opt.buffer.builder", KnobValue::Str("vg".into())),
        ("opt.buffer.mode", KnobValue::Str("full".into())),
    ];
    for (name, verilog, threshold) in [
        ("moderate", generated(60, true), 10),
        ("upward", upward(2500), 1000),
    ] {
        let dir = tempfile::tempdir().unwrap();
        let (v1, k1, o1) = at_threads_with(dir.path(), 1, &verilog, threshold, &knobs);
        for t in [8, 16] {
            let (v, k, o) = at_threads_with(dir.path(), t, &verilog, threshold, &knobs);
            assert!(v == v1, "{name}: the Verilog differs at {t} threads");
            assert!(k == k1, "{name}: the checkpoint differs at {t} threads");
            assert_eq!(o, o1, "{name}: the output differs at {t} threads");
        }
        assert!(v1.contains("sc_hfn0"), "{name}");
        if name == "moderate" {
            assert!(o1["vg_work"].as_u64().unwrap() > 0, "{o1}");
        }
    }
}

/// A moderate net under a 30 fF limit: the dynamic program meets the limits (clean on the
/// trial placement afterwards), every sink is reached, and no net above `dp_sinks` is taken
/// (`OPT0017`).
#[test]
fn the_vg_builder_meets_the_limits_on_a_moderate_net() {
    let dir = tempfile::tempdir().unwrap();
    let (reg, mut c) = setup_with(
        dir.path(),
        &generated(60, true),
        10,
        "set_max_capacitance 0.03 [get_pins d/X]\n",
    );
    c.env
        .knobs
        .insert("opt.buffer.builder".into(), KnobValue::Str("vg".into()));
    let out = call(&reg, &mut c, "buffer", json!({})).unwrap();
    assert_eq!(out["nets_buffered"], 1, "{out}");
    assert!(out["vg_work"].as_u64().unwrap() > 0, "{out}");
    assert!(
        out["drc_before"]["capacitance"].as_u64().unwrap() >= 1,
        "{out}"
    );
    for class in ["capacitance", "transition", "fanout"] {
        assert_eq!(out["drc_after"][class], 0, "{class}: {out}");
    }
    assert_eq!(reached(&c), 60);
    let cs = codes(&mut c);
    assert!(
        !cs.iter().any(|x| x == "OPT0017" || x == "OPT0018"),
        "{cs:?}"
    );
    // Above dp_sinks the cluster builder takes the net, with the note.
    let dir = tempfile::tempdir().unwrap();
    let (reg, mut c) = setup_with(
        dir.path(),
        &generated(60, true),
        10,
        "set_max_capacitance 0.03 [get_pins d/X]\n",
    );
    c.env
        .knobs
        .insert("opt.buffer.builder".into(), KnobValue::Str("vg".into()));
    c.env
        .knobs
        .insert("opt.buffer.dp_sinks".into(), KnobValue::Int(50));
    let out = call(&reg, &mut c, "buffer", json!({})).unwrap();
    assert_eq!(out["vg_work"], 0, "{out}");
    let cs = codes(&mut c);
    assert!(cs.contains(&"OPT0017".to_owned()), "{cs:?}");
}

/// The driver is in `child` and one net is bound to `ports` output ports; each port leads to
/// its own net of `top` with `n` sinks.
fn many_ports(ports: usize, n: usize) -> String {
    let mut child = String::from("module child (input a");
    for i in 0..ports {
        write!(child, ", output y{i}").unwrap();
    }
    writeln!(child, ");\n  wire x;\n  {BUF} d (.A(a), .X(x));").unwrap();
    for i in 0..ports {
        writeln!(child, "  assign y{i} = x;").unwrap();
    }
    child.push_str("endmodule\n");
    let mut top = String::from("module top (input clk, input a);\n");
    for i in 0..ports {
        writeln!(top, "  wire w{i};").unwrap();
    }
    write!(top, "  child c1 (.a(a)").unwrap();
    for i in 0..ports {
        write!(top, ", .y{i}(w{i})").unwrap();
    }
    top.push_str(");\n");
    for i in 0..ports {
        top.push_str(&sinks(&format!("w{i}"), &format!("_{i}_"), n));
    }
    top.push_str("endmodule\n");
    format!("{child}{top}")
}

fn written(reg: &std::sync::Arc<sc_app::Registry>, c: &mut Ctx, path: &Path) -> String {
    call(
        reg,
        c,
        "io.write_verilog",
        json!({"out": path.display().to_string(), "hierarchy": "stored"}),
    )
    .unwrap();
    std::fs::read_to_string(path).unwrap()
}

#[test]
fn many_fixed_ports_get_one_punched_port_and_meet_the_limits() {
    let dir = tempfile::tempdir().unwrap();
    // Without the knob the fixed loads stay over their limit (`OPT0024`) and the rest of the
    // net still gets its tree.
    let (reg, mut c) = setup(dir.path(), &many_ports(80, 100), 1000);
    c.env
        .knobs
        .insert("opt.buffer.punch".into(), KnobValue::Bool(false));
    let off = call(&reg, &mut c, "buffer", json!({})).unwrap();
    assert_eq!(off["nets_buffered"], 1, "{off}");
    assert!(codes(&mut c).contains(&"OPT0024".to_owned()));
    // With it the net is buffered, the limits are met and a port was added to `child`.
    let dir = tempfile::tempdir().unwrap();
    let (reg, mut c) = setup(dir.path(), &many_ports(80, 100), 1000);
    let ports_before = c.db.snapshot().design.ports.len();
    let out = call(&reg, &mut c, "buffer", json!({})).unwrap();
    assert_eq!(out["nets_buffered"], 1, "{out}");
    assert_eq!(out["drc_after"]["capacitance"], 0, "{out}");
    assert_eq!(out["drc_after"]["transition"], 0, "{out}");
    assert_eq!(out["drc_after"]["fanout"], 0, "{out}");
    let cs = codes(&mut c);
    assert!(cs.contains(&"OPT0032".to_owned()), "{cs:?}");
    assert!(!cs.contains(&"OPT0024".to_owned()), "{cs:?}");
    assert_eq!(c.db.snapshot().design.ports.len(), ports_before + 1);
    // The stored hierarchy writes the port and reads back to the same connections.
    let text = written(&reg, &mut c, &dir.path().join("out.v"));
    assert!(text.contains("output sc_hfn"), "{text}");
    let dir2 = tempfile::tempdir().unwrap();
    let (reg2, mut c2) = setup(dir2.path(), &text, 1000);
    let again = written(&reg2, &mut c2, &dir2.path().join("again.v"));
    assert!(text == again, "the Verilog differs after reading it back");
}

fn many_at_threads(dir: &Path, threads: usize) -> (String, Vec<u8>) {
    let (reg, mut c) = setup(dir, &many_ports(80, 100), 1000);
    c.env.knobs.insert(
        "run.threads".into(),
        KnobValue::Int(i64::try_from(threads).unwrap()),
    );
    craft_kernel::run_at(threads, || call(&reg, &mut c, "buffer", json!({})))
        .unwrap()
        .unwrap();
    let v = written(&reg, &mut c, &dir.join("out.v"));
    let ck = dir.join("c.sckpt");
    let _ = std::fs::remove_file(&ck);
    let facts = craft_api::fact::FactSet::default();
    let hash = craft_db::checkpoint::state_seed(&c.db, facts).unwrap();
    craft_db::checkpoint::write(&c.db, hash, "test", facts, &ck).unwrap();
    (v, std::fs::read(&ck).unwrap())
}

#[test]
fn a_punched_net_is_the_same_at_1_8_and_16_threads() {
    let dir = tempfile::tempdir().unwrap();
    let (v1, k1) = many_at_threads(dir.path(), 1);
    for t in [8, 16] {
        let (v, k) = many_at_threads(dir.path(), t);
        assert!(v == v1, "the Verilog differs at {t} threads");
        assert!(k == k1, "the checkpoint differs at {t} threads");
    }
}

/// The output `z<i>` of copy `k` of the block (`z<i>` for the first copy).
fn z_name(i: usize, k: usize) -> String {
    if k == 0 {
        format!("z{i}")
    } else {
        format!("z{i}_c{k}")
    }
}

/// `child` buffers `a` onto `ports` output ports that carry one signal; each leads to a net of
/// `top` that one gate reads (an output of `top`) and `n` gates that nothing reads. `child` is
/// instantiated `copies` times (`c1`, `c2`, ...), each
/// copy with its own wires and outputs.
fn same_signal_copies(ports: usize, n: usize, copies: usize) -> String {
    let mut child = String::from("module child (input a");
    for i in 0..ports {
        write!(child, ", output y{i}").unwrap();
    }
    writeln!(child, ");\n  wire x;\n  {BUF} g0 (.A(a), .X(x));").unwrap();
    for i in 0..ports {
        writeln!(child, "  assign y{i} = x;").unwrap();
    }
    child.push_str("endmodule\n");
    let mut top = String::from("module top (input clk, input a");
    for k in 0..copies {
        for i in 0..ports {
            write!(top, ", output {}", z_name(i, k)).unwrap();
        }
    }
    top.push_str(");\n");
    for k in 0..copies {
        for i in 0..ports {
            writeln!(top, "  wire w{i}_{k};").unwrap();
        }
        write!(top, "  child c{} (.a(a)", k + 1).unwrap();
        for i in 0..ports {
            write!(top, ", .y{i}(w{i}_{k})").unwrap();
        }
        top.push_str(");\n");
        for i in 0..ports {
            let base = k * 100_000;
            writeln!(
                top,
                "  {INV} g{} (.A(w{i}_{k}), .Y({}));",
                base + 1 + i,
                z_name(i, k)
            )
            .unwrap();
            for j in 0..n {
                let id = base + 1000 + i * n + j;
                writeln!(
                    top,
                    "  wire u{id};\n  {INV} g{id} (.A(w{i}_{k}), .Y(u{id}));"
                )
                .unwrap();
            }
        }
    }
    top.push_str("endmodule\n");
    format!("{child}{top}")
}

/// The Word IR of `same_signal_copies`: every `y` is `a`, every `z` is `!y`.
fn same_signal_golden_copies(ports: usize, copies: usize) -> craft_word::WordIr {
    use craft_word::{OpKind, OpSpec, ValueId, WordIr};
    let value = |ir: &WordIr, op| ValueId::new(ir.op_results(op).start);
    let mut ir = WordIr::new();
    let leaf = ir.add_module("child").unwrap();
    let op = ir
        .add_op(
            leaf,
            OpSpec::Input {
                name: "a",
                width: 1,
            },
            None,
            None,
        )
        .unwrap();
    let a = value(&ir, op);
    let names: Vec<String> = (0..ports).map(|i| format!("y{i}")).collect();
    for n in &names {
        ir.add_op(leaf, OpSpec::Output { name: n, value: a }, None, None)
            .unwrap();
    }
    let top = ir.add_module("top").unwrap();
    ir.add_op(
        top,
        OpSpec::Input {
            name: "clk",
            width: 1,
        },
        None,
        None,
    )
    .unwrap();
    let op = ir
        .add_op(
            top,
            OpSpec::Input {
                name: "a",
                width: 1,
            },
            None,
            None,
        )
        .unwrap();
    let a = value(&ir, op);
    for k in 0..copies {
        let cname = format!("c{}", k + 1);
        let u = ir
            .add_op(
                top,
                OpSpec::Inst {
                    callee: leaf,
                    name: &cname,
                    args: &[a],
                },
                None,
                None,
            )
            .unwrap();
        let rs: Vec<ValueId> = ir.op_results(u).map(ValueId::new).collect();
        for (i, r) in rs.iter().enumerate() {
            let op = ir
                .add_op(
                    top,
                    OpSpec::Nary {
                        kind: OpKind::Not,
                        args: &[*r],
                    },
                    None,
                    None,
                )
                .unwrap();
            let v = value(&ir, op);
            let name = z_name(i, k);
            ir.add_op(
                top,
                OpSpec::Output {
                    name: &name,
                    value: v,
                },
                None,
                None,
            )
            .unwrap();
        }
    }
    ir.golden()
}

/// Two or more output ports of a block carry one signal and their loads would join on one new
/// port, but a block keeps its ports: the stage `buffer` punches none, every copy of the block
/// has the ports of the Word IR, and `synth.check` passes.
fn a_block_keeps_its_ports(copies: usize) {
    let dir = tempfile::tempdir().unwrap();
    let (reg, mut c) = setup(dir.path(), &same_signal_copies(30, 40, copies), 1000);
    let golden = same_signal_golden_copies(30, copies);
    // The netlist keeps `child` as a block: the check compares the hierarchy.
    call(&reg, &mut c, "design.block", json!({"module": "child"})).unwrap();
    let child = golden
        .modules()
        .into_iter()
        .find(|&m| golden.module_name(m) == "child")
        .unwrap()
        .raw();
    let tops = crate::synth_lower::tops_of(&golden).with_applied(&[child]);
    let mut t = c.db.begin();
    t.set_extension(std::sync::Arc::new(tops)).unwrap();
    t.set_extension(std::sync::Arc::new(golden)).unwrap();
    let _ = t.commit("golden");
    // The sinks reach no endpoint, so they have no required time and their clusters would be
    // sized by the limits alone, which leaves the ports little load and no punch. The fault
    // reads them as timed, so the trees keep the gain bound and ask for a punch.
    let _out = {
        let _armed = sc_opt::hooks::arm(sc_opt::hooks::TreesFault::UntimedByGain);
        call(&reg, &mut c, "buffer", json!({})).unwrap()
    };
    let diags = emitted(&mut c);
    assert!(diags.iter().all(|d| d.code().as_str() != "OPT0032"));
    // One note, with the count of the nets that stopped at the block (one for each copy of it).
    let stops: Vec<&Diagnostic> = diags
        .iter()
        .filter(|d| d.code().as_str() == "OPT0156")
        .collect();
    assert_eq!(stops.len(), 1, "{diags:?}");
    assert!(
        stops[0]
            .message
            .starts_with(&format!("{copies} nets stopped at a block boundary")),
        "{}",
        stops[0].message
    );
    let d = c.db.snapshot().design;
    let mut seen = 0;
    for m in 0..d.modules.len() {
        let m = craft_core::id::ModuleId::new(m);
        if !d.modules.is_alive(m) || !d.name(*d.modules.name.get(m.raw())).starts_with("child") {
            continue;
        }
        let ports = (0..d.ports.len())
            .map(craft_core::id::PortId::new)
            .filter(|&p| d.ports.is_alive(p) && *d.ports.module.get(p.raw()) == m)
            .count();
        assert_eq!(ports, 31, "{}", d.name(*d.modules.name.get(m.raw())));
        seen += 1;
    }
    assert_eq!(seen, copies);
    let checked = super::synth_check::proved(
        call(&reg, &mut c, "synth.check", json!({})).unwrap_or_else(|e| panic!("{e:?}")),
    );
    assert_eq!(checked["modules"], 2, "{checked}");
}

#[test]
fn a_block_keeps_its_ports_through_the_buffer_stage() {
    a_block_keeps_its_ports(1);
}

#[test]
fn a_block_used_twice_keeps_its_ports_and_passes_synth_check() {
    a_block_keeps_its_ports(2);
}

/// Two ports lead to nets with nothing behind them and thirty more reach ports of `top` with a
/// load of 0.02 pF each, which cannot move: together the fixed ports are above one stage, and no
/// new port would take any load, so none is made and the fixed loads stay over their limit with `OPT0024`.
#[test]
fn ports_with_nothing_behind_them_are_not_punched() {
    let mut child = String::from("module child (input a, output y0, output y1");
    let mut top = String::from("module top (input clk, input a");
    let mut inst = String::from("  child c1 (.a(a), .y0(w0), .y1(w1)");
    let mut loads = String::new();
    for i in 0..30 {
        write!(child, ", output p{i}").unwrap();
        write!(top, ", output o{i}").unwrap();
        write!(inst, ", .p{i}(o{i})").unwrap();
        writeln!(loads, "set_load 0.02 [get_ports o{i}]").unwrap();
    }
    child.push_str(");\n  wire x;\n  ");
    write!(
        child,
        "{BUF} d (.A(a), .X(x));\n  assign y0 = x;\n  assign y1 = x;\n"
    )
    .unwrap();
    for i in 0..30 {
        writeln!(child, "  assign p{i} = x;").unwrap();
    }
    child.push_str("endmodule\n");
    top.push_str(");\n  wire w0, w1;\n");
    inst.push_str(");\n");
    let verilog = format!("{child}{top}{inst}endmodule\n");
    let dir = tempfile::tempdir().unwrap();
    let (reg, mut c) = setup_with(dir.path(), &verilog, 1, &loads);
    let out = call(&reg, &mut c, "buffer", json!({})).unwrap();
    assert_eq!(out["nets_buffered"], 0, "{out}");
    let cs = codes(&mut c);
    assert!(cs.contains(&"OPT0024".to_owned()), "{cs:?}");
    assert!(!cs.contains(&"OPT0032".to_owned()), "{cs:?}");
}

/// The stage `buffer` never reads the buffered-net model: the netlist, the checkpoint and the output are
/// equal with `timing.buffered` on and off.
#[test]
fn opt_buffer_is_equal_with_the_buffered_model_on_and_off() {
    let run = |on: bool| {
        let dir = tempfile::tempdir().unwrap();
        let (reg, mut c) = setup(dir.path(), &upward(2500), 1000);
        if on {
            c.env
                .knobs
                .insert("timing.buffered".to_owned(), KnobValue::Str("on".into()));
        }
        let out = call(&reg, &mut c, "buffer", json!({})).unwrap();
        let v = dir.path().join("out.v");
        call(
            &reg,
            &mut c,
            "io.write_verilog",
            json!({"out": v.display().to_string(), "hierarchy": "stored"}),
        )
        .unwrap();
        (out, std::fs::read_to_string(&v).unwrap())
    };
    assert_eq!(run(true), run(false));
}

/// With the model on, `timing.report` gives its note and the hold warning, every hold check counts
/// as not timed, and the step hash covers the knobs the model is characterised under.
#[test]
fn timing_report_with_the_model_gives_its_note_and_counts_hold_as_not_timed() {
    let dir = tempfile::tempdir().unwrap();
    let verilog = format!(
        "module top (input clk, input a, output q);\n  wire w;\n  {BUF} d (.A(a), .X(w));\n  \
         sky130_fd_sc_hd__dfxtp_1 f (.CLK(clk), .D(w), .Q(q));\nendmodule\n"
    );
    let (reg, mut c) = setup(dir.path(), &verilog, 1000);
    let set = |c: &mut Ctx, k: &str, v: KnobValue| {
        c.env.knobs.insert(k.to_owned(), v);
    };
    set(&mut c, "timing.buffered", KnobValue::Str("on".into()));
    set(
        &mut c,
        "opt.buffers",
        KnobValue::List(vec![
            "sky130_fd_sc_hd__buf_1".into(),
            "sky130_fd_sc_hd__buf_4".into(),
        ]),
    );
    set(&mut c, "wire.signal_r_kohm_per_um", KnobValue::Float(0.01));
    set(&mut c, "wire.signal_c_ff_per_um", KnobValue::Float(0.2));
    let _ = emitted(&mut c);
    let out = call(
        &reg,
        &mut c,
        "timing.report",
        json!({
            "out_dir": dir.path().display().to_string(),
            "paths": 0, "paths_per_endpoint": 1, "digits": 3, "fanout": false, "cap": false, "nets": false,
            "summary": true, "paths_txt": false, "paths_json": false, "points": false, "endpoint_slacks": "none",
            "slack_bins": [0.0],
        }),
    )
    .unwrap_or_else(|d| panic!("{d:?}"));
    let (d, metrics) = c.env.events.take_sorted();
    let code = |k: &str| d.iter().any(|x| x.2.code().as_str() == k);
    assert!(
        (code("TIM0421") || code("TIM0443")) && code("TIM0516") && !code("TIM0503"),
        "{d:?}"
    );
    let endpoints = out["endpoints"].as_f64().unwrap();
    assert!(endpoints > 0.0, "{out}");
    let not_timed = metrics
        .iter()
        .find(|m| m.name == "timing.not_timed.hold")
        .map(|m| m.value);
    assert_eq!(not_timed, Some(endpoints));
    let m = reg.command("timing.report").unwrap().meta();
    for ns in ["opt", "map", "synth", "wire", "timing"] {
        assert!(m.knobs.contains(&ns), "{ns}");
    }
}

/// A full adder (`fa_1`, two outputs) with 3000 inverters on each output: the stage `buffer` makes a
/// tree on both outputs, rooted at the pins SUM and COUT, and the timer times the arcs of both
/// outputs, so the design rules are clean afterwards.
#[test]
fn a_full_adder_with_two_loaded_outputs_is_buffered_on_both_outputs_and_timed() {
    let dir = tempfile::tempdir().unwrap();
    let verilog = format!(
        "module top (input clk, input a, input b, input c);\n  wire s, co;\n  \
         sky130_fd_sc_hd__fa_1 f (.A(a), .B(b), .CIN(c), .SUM(s), .COUT(co));\n{}{}endmodule\n",
        sinks("s", "s", 3000),
        sinks("co", "c", 3000)
    );
    let (reg, mut c) = setup_with(
        dir.path(),
        &verilog,
        1000,
        "set_input_delay 1 -clock clk [get_ports b]\nset_input_delay 1 -clock clk [get_ports c]\n",
    );
    let drc_before = call(&reg, &mut c, "timing.drc", json!({"nets": "all"})).unwrap();
    let violations = |v: &Value| -> u64 {
        ["transition", "capacitance", "fanout"]
            .iter()
            .map(|k| v[*k]["violations"].as_u64().unwrap())
            .sum()
    };
    assert!(violations(&drc_before) >= 2, "{drc_before}");
    let out = call(&reg, &mut c, "buffer", json!({})).unwrap();
    assert_eq!(out["nets_selected"], 2, "{out}");
    assert_eq!(out["nets_buffered"], 2, "{out}");
    for k in ["capacitance", "transition", "fanout"] {
        assert_eq!(out["drc_after"][k], 0, "{k}: {out}");
    }
    // The design rules are clean when timed again from the written design.
    let after = call(&reg, &mut c, "timing.drc", json!({"nets": "all"})).unwrap();
    assert_eq!(violations(&after), 0, "{after}");
    // Each output drives a few buffers now, not its 3000 sinks; the adder is untouched.
    let snap = c.db.snapshot();
    let d = &snap.design;
    let fa = (0..d.insts.len())
        .find(|&i| *d.insts.alive.get(i) && d.inst_name(i) == "f")
        .unwrap();
    let mut out_pins = 0;
    for p in 0..d.pins.inst.len() {
        if !*d.pins.alive.get(p) || d.pins.inst.get(p).raw() != fa {
            continue;
        }
        let port = d.name(*d.pins.port.get(p));
        if port != "SUM" && port != "COUT" {
            continue;
        }
        let net = d.pins.net.get(p).unwrap();
        let loads = (0..d.pins.inst.len())
            .filter(|&q| *d.pins.alive.get(q) && *d.pins.net.get(q) == Some(net))
            .count();
        assert!(loads < 100, "{port} still drives {loads} pins");
        out_pins += 1;
    }
    assert_eq!(out_pins, 2);
    assert!(new_buffers(&c, "top") >= 2);
}

/// The options of the entry of `buffer_trial` in the pipeline of the step reach the stage and win
/// over the knobs of the step for that pass: with a threshold above every net no net is selected,
/// and the knobs of the step are untouched afterwards.
#[test]
fn an_option_of_the_pipeline_entry_reaches_the_stage_buffer() {
    let dir = tempfile::tempdir().unwrap();
    let (reg, mut c) = setup_with(dir.path(), &upward(3000), 1000, "");
    c.env.pipeline = Some(std::sync::Arc::new(craft_api::pipeline::PipelinePlan {
        passes: vec![craft_api::pipeline::PassPlan {
            name: "buffer_trial".to_owned(),
            options: vec![("timing.hfn.threshold".to_owned(), KnobValue::Int(100_000))],
            defaults: Vec::new(),
        }],
    }));
    let out = call(&reg, &mut c, "buffer", json!({})).unwrap();
    assert_eq!(out["nets_selected"], 0, "{out}");
    assert_eq!(
        c.env.knobs.get("timing.hfn.threshold"),
        Some(&KnobValue::Int(1000))
    );
    // The same design with no option selects the net.
    let dir = tempfile::tempdir().unwrap();
    let (reg, mut c) = setup_with(dir.path(), &upward(3000), 1000, "");
    let out = call(&reg, &mut c, "buffer", json!({})).unwrap();
    assert_eq!(out["nets_selected"], 1, "{out}");
}
