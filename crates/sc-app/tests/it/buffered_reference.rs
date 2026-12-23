//! The reference entry point of the buffered-net model (`sc_cmd_timing::reference::measure`, needs
//! `SC_SKY130_HD`): real trees built, read and discarded in a database of its own, from a
//! checkpoint.
//!
//! - On the committed placement with the repair rounds it equals a timer on the design after a
//!   committed run with the repair rounds of the same checkpoint, bit for bit in every hop, slew,
//!   slack, tree count, buffer count and area.
//! - On the trial placement a net of 200 sinks gets a tree and the small nets do not; the tree
//!   count, the buffers and their area equal what the stage `buffer` commits; the whole measurement is
//!   the same at 1 and 4 threads; the small nets read the same with and without the trees.
#![allow(clippy::unwrap_used, reason = "test code")]

use std::fmt::Write as _;

use sc_api::knob::Knobs as _;
use sc_cmd_timing::reference::{Measurement, Point, VariantSpec, measure, read_by_name};
use sc_db::DesignPlacement;
use sc_timing::{Estimator, Timer, TimingKnobs, WireKnobs};
use serde_json::json;

use super::opt_buffer::{BUF, INV, sinks};
use super::synth_check::{call, ctx, registry};
use super::timing_driven::sclib;

const DFF: &str = "sky130_fd_sc_hd__dfxtp_1";

const SDC: &str = "create_clock -name clk -period 10 [get_ports clk]\n\
                   set_input_delay 1 -clock clk [get_ports {a b}]\n\
                   set_input_transition 0.02 [get_ports {a b}]\n\
                   set_output_delay 1 -clock clk [get_ports {y z}]\n\
                   set_load 0.01 [get_ports z]\n\
                   set_max_capacitance 0.004 [get_pins e/Y]\n";

/// The sinks of the big net of `inverters`: enough for a tree (`timing.hfn.threshold` is 50) and
/// few enough that the wire delay of the net without a tree stays below the delay of the buffer
/// stages of its tree (at 250 sinks it does not).
const BIG: usize = 200;

/// `d` drives `BIG` inverters; two inverters in series are the small nets.
fn inverters() -> String {
    let mut v = String::from("module top (input clk, input a, input b, output y, output z);\n");
    writeln!(v, "  wire w, x;\n  {BUF} d (.A(a), .X(w));").unwrap();
    v.push_str(&sinks("w", "", BIG));
    writeln!(v, "  {INV} e (.A(b), .Y(x));\n  {INV} f (.A(x), .Y(y));").unwrap();
    writeln!(v, "  assign z = x;").unwrap();
    v.push_str("endmodule\n");
    v
}

/// `d` drives the data pins of 400 flops, and `e` a short chain.
fn flops() -> String {
    let mut v = String::from("module top (input clk, input a, input b, output y, output z);\n");
    writeln!(v, "  wire w, x;\n  {BUF} d (.A(a), .X(w));").unwrap();
    for i in 0..400 {
        writeln!(
            v,
            "  wire q{i};\n  {DFF} f{i} (.CLK(clk), .D(w), .Q(q{i}));"
        )
        .unwrap();
    }
    writeln!(v, "  {INV} e (.A(b), .Y(x));\n  {INV} f (.A(x), .Y(y));").unwrap();
    writeln!(v, "  assign z = x;").unwrap();
    v.push_str("endmodule\n");
    v
}

const SETS: [&str; 5] = [
    "synth.wire.site=[\"unithd\"]",
    "synth.wire.io_layers_horizontal=[\"met3\"]",
    "synth.wire.io_layers_vertical=[\"met2\"]",
    "timing.hfn.threshold=50",
    "timing.delay_calc=\"correlate\"",
];

fn sets() -> Vec<String> {
    SETS.iter().map(|s| (*s).to_owned()).collect()
}

/// A uniquified design with a library read from a file, so a checkpoint of it loads again; with
/// `placed`, floorplanned and placed.
fn setup(
    dir: &std::path::Path,
    verilog: &str,
    placed: bool,
) -> (std::sync::Arc<sc_app::Registry>, sc_kernel::Ctx) {
    let reg = registry();
    let mut c = ctx(&reg, None, false);
    call(
        &reg,
        &mut c,
        "lib.load",
        json!({"corner": "tt", "sclib": [sclib(&reg)]}),
    )
    .unwrap();
    for s in SETS {
        let (k, v) = sc_cmd_base::parse_set(s).unwrap();
        c.env.knobs.insert(k, v);
    }
    let (v, s) = (dir.join("d.v"), dir.join("d.sdc"));
    std::fs::write(&v, verilog).unwrap();
    std::fs::write(&s, SDC).unwrap();
    call(&reg, &mut c, "io.read_verilog", json!({"files": [v]})).unwrap();
    call(&reg, &mut c, "io.read_sdc", json!({"files": [s]})).unwrap();
    crate::synth_check::stage(&reg, &mut c, "uniquify", json!({})).unwrap();
    if placed {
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
    }
    let _ = c.env.events.take_sorted();
    (reg, c)
}

fn checkpoint(dir: &std::path::Path, c: &sc_kernel::Ctx) -> std::path::PathBuf {
    let ck = dir.join("c.sckpt");
    let facts = sc_api::fact::FactSet::default();
    let hash = sc_db::checkpoint::state_seed(&c.db, facts).unwrap();
    sc_db::checkpoint::write(&c.db, hash, "test", facts, &ck).unwrap();
    ck
}

fn variants() -> Vec<VariantSpec> {
    vec![VariantSpec {
        name: "base".to_owned(),
        // The chain alone buffers by length; the sinks of the big net are close, so the gain
        // depth is on.
        knobs: vec!["timing.buffered_variant=\"all\"".to_owned()],
    }]
}

fn run(
    ck: &std::path::Path,
    scratch: &std::path::Path,
    point: Point,
    repair: bool,
    threads: usize,
) -> Measurement {
    sc_kernel::run_at(threads, || {
        let host = sc_app::harness_host();
        measure(
            &sc_cmd_timing::reference::Checkpoint {
                host: &host,
                path: ck,
                scratch,
                sets: &sets(),
            },
            point,
            &variants(),
            repair,
            &|| 0.0,
        )
    })
    .unwrap()
    .unwrap_or_else(|e| panic!("{}: {}", e.code().as_str(), e.message))
}

/// Everything a measurement says, as exact text (floats print in full).
fn bits(m: &Measurement) -> String {
    let mut s = format!("{:?}{:?}{:?}", m.nets, m.spacing, m.tree_buffers);
    for r in [Some(&m.unbuffered), Some(&m.trees), m.repaired.as_ref()]
        .into_iter()
        .flatten()
        .chain(m.models.iter().map(|x| &x.1))
    {
        write!(s, "{:?}{:?}{:?}", r.nets, r.sinks, r.endpoints).unwrap();
    }
    s
}

#[test]
fn the_reference_equals_a_committed_repair_of_the_same_checkpoint() {
    let dir = tempfile::tempdir().unwrap();
    let (_reg, mut c) = setup(dir.path(), &flops(), true);
    let ck = checkpoint(dir.path(), &c);
    let scratch = dir.path().join("scratch");
    std::fs::create_dir_all(&scratch).unwrap();

    let m = run(&ck, &scratch, Point::Committed, true, 4);
    let rep = m.repaired.as_ref().unwrap();
    assert!(rep.nets.iter().any(|n| n.flag), "the run built no tree");
    assert!(rep.nets.iter().any(|n| n.buffers > 0));

    // The command on the caller's database, and a timer on the result.
    sc_cmd_timing::run_with(
        &mut c.cx(),
        true,
        &mut sc_cmd_timing::Extra {
            repair: true,
            overlay_out: None,
            overlay_in: None,
            trees_only: false,
            select: sc_cmd_timing::Select::Threshold,
            logical: false,
            unit: None,
        },
    )
    .unwrap();
    let snap = c.db.snapshot();
    let at = DesignPlacement::of(c.db.id(), &snap);
    let mut tk = TimingKnobs::from_values(&c.env.knobs).unwrap();
    "steiner".clone_into(&mut tk.wire);
    let wk = WireKnobs::from_values(&c.env.knobs).unwrap();
    let (mut t, _) = Timer::new_placed(
        &snap,
        &at,
        &mut Estimator::new(),
        &tk,
        &wk,
        None,
        &c.env.job,
    )
    .unwrap();
    t.update_full(&c.env.job).unwrap();
    let want = read_by_name(&mut t, &m.nets, snap.design.libs.as_deref().unwrap()).unwrap();
    assert_eq!(format!("{:?}", rep.nets), format!("{:?}", want.nets));
    assert_eq!(format!("{:?}", rep.sinks), format!("{:?}", want.sinks));
    assert_eq!(
        format!("{:?}", rep.endpoints),
        format!("{:?}", want.endpoints)
    );
}

#[test]
fn the_reference_builds_the_trees_the_command_commits_and_reads_them() {
    let dir = tempfile::tempdir().unwrap();
    let (reg, mut c) = setup(dir.path(), &inverters(), false);
    let ck = checkpoint(dir.path(), &c);
    let scratch = dir.path().join("scratch");
    std::fs::create_dir_all(&scratch).unwrap();

    let m = run(&ck, &scratch, Point::Trial, false, 1);
    let at4 = run(&ck, &scratch, Point::Trial, false, 4);
    assert_eq!(
        bits(&m),
        bits(&at4),
        "the answer depends on the thread count"
    );

    // The command on the same design commits the same trees.
    let out = call(&reg, &mut c, "buffer", json!({})).unwrap();
    let trees: Vec<usize> = (0..m.nets.len())
        .filter(|&i| m.trees.nets[i].flag)
        .collect();
    assert_eq!(
        trees.len() as u64,
        out["nets_buffered"].as_u64().unwrap(),
        "{out}"
    );
    assert_eq!(trees.len(), 1);
    let big = trees[0];
    assert_eq!(m.nets[big].sinks.len(), BIG);
    let bufs: u64 = m.trees.nets.iter().map(|n| u64::from(n.buffers)).sum();
    assert_eq!(bufs, out["buffers"].as_u64().unwrap(), "{out}");
    assert_eq!(m.tree_buffers, bufs);
    let area: f64 = m.trees.nets.iter().map(|n| n.area_um2).sum();
    assert!(
        (area - out["buffer_area_um2"].as_f64().unwrap()).abs() < 1e-6,
        "{out}"
    );

    // The hop leaves out the driver stage: the tree adds its buffer stages to the hop and takes
    // the load, and with it the slew, off the driver.
    let first = |net: usize| -> usize { m.nets[..net].iter().map(|n| n.sinks.len()).sum() };
    let worst = |r: &sc_cmd_timing::reference::Read| {
        (first(big)..first(big) + BIG)
            .map(|s| r.sinks[s].delay[0])
            .fold(f64::MIN, f64::max)
    };
    assert!(
        worst(&m.trees) > worst(&m.unbuffered),
        "{} {}",
        worst(&m.trees),
        worst(&m.unbuffered)
    );
    assert!(m.trees.nets[big].driver_slew[0] < m.unbuffered.nets[big].driver_slew[0]);

    // The nets without a tree read the same with and without the trees, bit for bit.
    for i in (0..m.nets.len()).filter(|&i| i != big) {
        assert!(!m.trees.nets[i].flag, "{}", m.nets[i].driver);
        let (lo, hi) = (first(i), first(i) + m.nets[i].sinks.len());
        for s in lo..hi {
            let (a, b) = (m.trees.sinks[s], m.unbuffered.sinks[s]);
            assert_eq!(a.delay.map(f64::to_bits), b.delay.map(f64::to_bits));
            assert_eq!(a.slew.map(f64::to_bits), b.slew.map(f64::to_bits));
        }
    }

    // The model takes the big net.
    let (_, model) = &m.models[0];
    assert!(model.nets[big].flag, "the model does not take the big net");
    assert!(model.nets[big].buffers > 0);
}
