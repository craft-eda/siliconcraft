//! `cts.check` and `cts.build` on a generated sky130 design, placed and legalised (needs
//! `SC_SKY130_HD`): every register clock pin is a sink of a built tree, the placement stays
//! legal, the record holds the trees, the result is the same at 1, 2 and 8 threads, and a
//! failing check changes nothing.
#![allow(clippy::unwrap_used, reason = "test code")]

use std::path::Path;
use std::sync::{Arc, Mutex};

use sc_api::diag::Diagnostic;
use sc_api::event::{Event, EventBody, Metric};
use sc_app::flow::Flow;
use sc_app::session::Session;
use sc_app::sink::{MemorySink, Sink};
use sc_app::{BuildId, Registry};
use sc_ctree::{ClockTreeRecord, Obj, Role};
use sc_db::Design;
use sc_timing::stage::StageWire;

use crate::timing_driven::generated;

/// A sink that keeps the events and metrics.
#[derive(Clone, Default)]
struct Memory(Arc<Mutex<MemorySink>>);

impl Sink for Memory {
    fn events(&mut self, e: &[Event]) -> Result<(), Diagnostic> {
        self.0.lock().unwrap().events(e)
    }

    fn metrics(&mut self, m: &[Metric]) -> Result<(), Diagnostic> {
        self.0.lock().unwrap().metrics(m)
    }

    fn finish(&mut self) -> Result<(), Diagnostic> {
        Ok(())
    }
}

fn step(path: &str, command: &str, params: &serde_json::Value) -> String {
    let params = toml::Value::try_from(params).unwrap();
    format!("[[step]]\npath = \"{path}\"\ncommand = \"{command}\"\nparams = {params}\n")
}

fn lib_params(out: &Path) -> serde_json::Value {
    let hd = sc_io::testdata::sky130_hd();
    let mut cells: Vec<String> = std::fs::read_dir(hd.join("cells"))
        .unwrap()
        .map(|e| e.unwrap().path())
        .filter(|p| p.extension().is_some_and(|e| e == "lef"))
        .map(|p| p.display().to_string())
        .collect();
    cells.sort();
    serde_json::json!({
        "liberty": hd.join("sky130_fd_sc_hd__tt_025C_1v80.lib"),
        "tech_lef": hd.join("sky130_fd_sc_hd__nom.tlef"),
        "cell_lefs": cells,
        "out": out,
    })
}

/// The flow: the generated design placed and legalised, then `tail`.
fn flow_text(dir: &Path, knobs: &str, tail: &str) -> String {
    let p = |n: &str| dir.join(n);
    std::fs::write(p("d.v"), generated::verilog(1500, 742)).unwrap();
    std::fs::write(p("d.sdc"), generated::sdc(2000)).unwrap();
    let sclib = p("hd.sclib");
    [
        format!(
            "[knobs]\n{knobs}\n[knobs.diag.policy]\nTIM0304 = \"allow\"\nTIM0509 = \"allow\"\n\n"
        ),
        step("build", "lib.build", &lib_params(&sclib)),
        step(
            "load",
            "lib.load",
            &serde_json::json!({"corner": "tt", "sclib": [sclib]}),
        ),
        step(
            "netlist",
            "io.read_verilog",
            &serde_json::json!({"files": [p("d.v")]}),
        ),
        step(
            "constraints",
            "io.read_sdc",
            &serde_json::json!({"files": [p("d.sdc")]}),
        ),
        step(
            "floorplan",
            "floorplan.init",
            &serde_json::json!({
                "utilisation": 0.5, "aspect_ratio": 1.0, "core_margin_um": 2.0,
                "site": "unithd", "io_layers_horizontal": ["met3"], "io_layers_vertical": ["met2"],
            }),
        ),
        step(
            "global",
            "place.global",
            &serde_json::json!({"init": "center"}),
        ),
        step(
            "legalize",
            "place.legalize",
            &serde_json::json!({"scope": "all"}),
        ),
        tail.to_owned(),
    ]
    .concat()
}

const CELLS: &str = "\"cts.cells\" = [\"sky130_fd_sc_hd__clkbuf_4\", \"sky130_fd_sc_hd__clkbuf_8\", \"sky130_fd_sc_hd__clkbuf_16\"]\n\"cts.max_slew_ps\" = 400.0\n";

/// Runs the flow; the session, whether it passed and the sink.
fn run(text: &str) -> (Session, bool, Memory) {
    let build = BuildId::from_parts("0.0.0", None, false);
    let reg = Arc::new(Registry::standard(&build).unwrap());
    let mut s = Session::new(reg.clone(), build.clone(), &sc_worker::Workers::default()).unwrap();
    let flow = Flow::parse(text, "flow.toml", &reg).unwrap();
    let opts = sc_app::prepare::RunOptions {
        from: None,
        to: None,
        set: Vec::new(),
        hermetic: false,
        python: false,
        build,
        workers: sc_worker::Workers::default(),
    };
    let sink = Memory::default();
    let r = s
        .run_flow(&flow, &opts, &mut [Box::new(sink.clone())])
        .unwrap();
    (s, r.ok, sink)
}

fn codes(sink: &Memory) -> Vec<String> {
    let g = sink.0.lock().unwrap();
    g.events
        .iter()
        .filter_map(|e| match &e.body {
            EventBody::Diagnostic { diagnostic, .. } => Some(diagnostic.code().as_str().to_owned()),
            _ => None,
        })
        .collect()
}

fn metric(sink: &Memory, name: &str) -> f64 {
    let g = sink.0.lock().unwrap();
    g.metrics
        .iter()
        .rev()
        .find(|m| m.name == name)
        .map(|m| m.value)
        .unwrap()
}

/// The clock pins of the registers of `d`, by name.
fn register_clock_pins(d: &Design) -> Vec<sc_core::id::PinId> {
    use sc_core::names::NameLookup;
    let libs = d.libs.as_deref().unwrap();
    let mut out = Vec::new();
    for p in 0..d.pins.len() {
        let pin = sc_core::id::PinId::new(p);
        if !d.pins.is_alive(pin) {
            continue;
        }
        let inst = *d.pins.inst.get(p);
        let sc_db::MasterRef::LibCell(c) = d.insts.master.get(inst.raw()).to_owned() else {
            continue;
        };
        let m = libs.master(c);
        if m.seq.is_some() && d.name(*d.pins.port.get(p)) == "CLK" {
            out.push(pin);
        }
    }
    out
}

#[test]
fn build_reaches_every_register_once_and_keeps_the_placement_legal() {
    let dir = tempfile::tempdir().unwrap();
    let tail = [
        step("check", "cts.check", &serde_json::json!({})),
        step("cts", "cts.build", &serde_json::json!({})),
        step(
            "legal",
            "place.check",
            &serde_json::json!({"require": "legal"}),
        ),
        step("report", "cts.report", &serde_json::json!({})),
    ]
    .concat();
    let (s, ok, sink) = run(&flow_text(dir.path(), CELLS, &tail));
    assert!(ok, "{:#?}", sink.0.lock().unwrap().events);
    let snap = s.db().snapshot();
    let rec = ClockTreeRecord::of(&snap.design).unwrap();
    assert!(rec.is_live());
    let regs = register_clock_pins(&snap.design);
    assert!(regs.len() > 100, "{}", regs.len());
    for p in &regs {
        let r = rec.find(Obj::Pin(*p)).unwrap();
        assert_eq!(rec.trees()[r.tree as usize].role(r.node), Role::Sink);
    }
    let mut buffers = 0u64;
    for t in rec.trees() {
        assert_eq!(t.meta().builder, "level_cluster 1");
        for i in 0..t.len() {
            if t.role(i) == Role::Buffer {
                assert!(t.owned(i));
                buffers += 1;
            }
        }
    }
    #[allow(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "a count"
    )]
    let made = metric(&sink, "cts.build.buffers") as u64;
    assert_eq!(buffers, made);
    assert!(made > 5, "{made}");
    // The checks found nothing to warn about, and the build kept its limits.
    let c = codes(&sink);
    assert!(c.contains(&"CTS0010".to_owned()), "{c:?}");
    assert!(!c.iter().any(|x| x == "CTS0008" || x == "CTS0011"), "{c:?}");
}

/// The netlist view, the places of the instances and the record.
type Built = (
    std::collections::BTreeMap<String, Vec<String>>,
    Vec<(i32, i32)>,
    ClockTreeRecord,
);

/// The design and the record after the build, at `threads`.
fn at_threads(threads: u32) -> Built {
    let dir = tempfile::tempdir().unwrap();
    let knobs = format!("{CELLS}\"run.threads\" = {threads}\n");
    let (s, ok, sink) = run(&flow_text(
        dir.path(),
        &knobs,
        &step("cts", "cts.build", &serde_json::json!({})),
    ));
    assert!(ok, "{:#?}", sink.0.lock().unwrap().events);
    let snap = s.db().snapshot();
    let d = &snap.design;
    let view = sc_db::view::view(d, sc_db::view::ViewOpts::default());
    let places = (0..d.insts.len())
        .map(|i| (*d.insts.x.get(i), *d.insts.y.get(i)))
        .collect();
    (view, places, ClockTreeRecord::of(d).unwrap().clone())
}

#[test]
fn build_is_the_same_at_1_2_and_8_threads() {
    let one = at_threads(1);
    for t in [2, 8] {
        let other = at_threads(t);
        assert!(one.0 == other.0, "netlist differs at {t} threads");
        assert!(one.1 == other.1, "placement differs at {t} threads");
        assert!(one.2 == other.2, "record differs at {t} threads");
    }
}

#[test]
fn a_failing_check_changes_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let (s0, ok0, _) = run(&flow_text(dir.path(), "", ""));
    assert!(ok0);
    let before = sc_db::view::view(&s0.db().snapshot().design, sc_db::view::ViewOpts::default());
    let dir = tempfile::tempdir().unwrap();
    let (s, ok, sink) = run(&flow_text(
        dir.path(),
        "",
        &step("cts", "cts.build", &serde_json::json!({})),
    ));
    assert!(!ok);
    let c = codes(&sink);
    assert!(c.contains(&"CTS0001".to_owned()), "{c:?}");
    let snap = s.db().snapshot();
    assert!(ClockTreeRecord::of(&snap.design).is_none());
    let after = sc_db::view::view(&snap.design, sc_db::view::ViewOpts::default());
    assert!(before == after, "the failed build changed the netlist");
}

/// `cts.refine` after the build: the latency the timer gives does not grow, the skew stays
/// within its bound, every register stays a sink of the record and the placement stays legal.
#[test]
fn refine_keeps_the_bounds_and_the_trees() {
    let dir = tempfile::tempdir().unwrap();
    let tail = [
        step("cts", "cts.build", &serde_json::json!({})),
        step("refine", "cts.refine", &serde_json::json!({})),
        step(
            "legal",
            "place.check",
            &serde_json::json!({"require": "legal"}),
        ),
    ]
    .concat();
    let (s, ok, sink) = run(&flow_text(dir.path(), CELLS, &tail));
    assert!(ok, "{:#?}", sink.0.lock().unwrap().events);
    let start = metric(&sink, "cts.refine.latency_start_ps");
    let end = metric(&sink, "cts.refine.latency_max_ps");
    assert!(start > 0.0 && end < start, "{start} {end}");
    assert!(metric(&sink, "cts.refine.passes_kept") >= 1.0);
    let bound = metric(&sink, "cts.refine.skew_bound_ps");
    assert!(metric(&sink, "cts.refine.skew_ps") <= bound);
    assert!((bound - metric(&sink, "cts.refine.skew_start_ps")).abs() < 1e-9);
    let c = codes(&sink);
    assert!(c.contains(&"CTS0016".to_owned()), "{c:?}");
    assert!(!c.iter().any(|x| x == "CTR0101"), "{c:?}");
    let snap = s.db().snapshot();
    let rec = ClockTreeRecord::of(&snap.design).unwrap();
    assert!(rec.is_live());
    for p in register_clock_pins(&snap.design) {
        let r = rec.find(Obj::Pin(p)).unwrap();
        assert_eq!(rec.trees()[r.tree as usize].role(r.node), Role::Sink);
    }
}

/// The design and the record after the build and the refinement, at `threads`.
fn refined_at(threads: u32) -> Built {
    let dir = tempfile::tempdir().unwrap();
    let knobs = format!("{CELLS}\"run.threads\" = {threads}\n");
    let tail = [
        step("cts", "cts.build", &serde_json::json!({})),
        step("refine", "cts.refine", &serde_json::json!({})),
    ]
    .concat();
    let (s, ok, sink) = run(&flow_text(dir.path(), &knobs, &tail));
    assert!(ok, "{:#?}", sink.0.lock().unwrap().events);
    let snap = s.db().snapshot();
    let d = &snap.design;
    let view = sc_db::view::view(d, sc_db::view::ViewOpts::default());
    let places = (0..d.insts.len())
        .map(|i| (*d.insts.x.get(i), *d.insts.y.get(i)))
        .collect();
    (view, places, ClockTreeRecord::of(d).unwrap().clone())
}

#[test]
fn refine_is_the_same_at_1_and_8_threads() {
    let one = refined_at(1);
    let other = refined_at(8);
    assert!(one.0 == other.0, "netlist differs at 8 threads");
    assert!(one.1 == other.1, "placement differs at 8 threads");
    assert!(one.2 == other.2, "record differs at 8 threads");
}

/// A clock tree record dropped by a placement that moves the sinks: the refinement is
/// `CTR0201` and changes nothing.
#[test]
fn refine_of_a_dropped_record_changes_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let head = [
        step("cts", "cts.build", &serde_json::json!({})),
        step(
            "again",
            "place.legalize",
            &serde_json::json!({"scope": "all"}),
        ),
    ]
    .concat();
    let (s0, ok0, _) = run(&flow_text(dir.path(), CELLS, &head));
    assert!(ok0);
    let before = sc_db::view::view(&s0.db().snapshot().design, sc_db::view::ViewOpts::default());
    let dir = tempfile::tempdir().unwrap();
    let tail = [head, step("refine", "cts.refine", &serde_json::json!({}))].concat();
    let (s, ok, sink) = run(&flow_text(dir.path(), CELLS, &tail));
    assert!(!ok);
    let c = codes(&sink);
    assert!(c.contains(&"CTR0201".to_owned()), "{c:?}");
    let after = sc_db::view::view(&s.db().snapshot().design, sc_db::view::ViewOpts::default());
    assert!(before == after, "the failed refinement changed the netlist");
}

/// The stage of a built clock buffer per sink, on the Steiner wire model of the placed design:
/// the same load, delay and worst slew as the stage estimate; each sink has a wire delay, the
/// farthest sink the largest, and the worst slew at the farthest; with a lumped stage every
/// sink has no wire delay and the output slew; the clock wire is the unit RC of the clock nets.
#[test]
#[allow(
    clippy::many_single_char_names,
    clippy::float_cmp,
    clippy::too_many_lines,
    reason = "short names of the design, timer and nodes; exact slews and lumped wires; one flow"
)]
fn the_stage_detail_has_the_wire_of_each_sink() {
    let dir = tempfile::tempdir().unwrap();
    let (s, ok, sink) = run(&flow_text(
        dir.path(),
        CELLS,
        &step("cts", "cts.build", &serde_json::json!({})),
    ));
    assert!(ok, "{:#?}", sink.0.lock().unwrap().events);
    let snap = s.db().snapshot();
    let d = &snap.design;
    let rec = ClockTreeRecord::of(d).unwrap();
    let mut tk = sc_timing::TimingKnobs::default();
    "steiner".clone_into(&mut tk.wire);
    // The clock nets on a wire of ten times the resistance and twice the capacitance of the
    // signal wire, per um.
    let wk = sc_timing::WireKnobs {
        signal_r_kohm_per_um: 0.001,
        signal_c_ff_per_um: 0.2,
        clock_r_kohm_per_um: 0.01,
        clock_c_ff_per_um: 0.4,
        ..sc_timing::WireKnobs::default()
    };
    let place = sc_db::DesignPlacement::of(s.db().id(), &snap);
    let mut para = sc_timing::Estimator::new();
    let job = sc_kernel::Job::new(None);
    let (t, _) = sc_timing::Timer::from_db(s.db(), &place, &mut para, &tk, &wk, &job).unwrap();
    // A buffer that drives registers: its sinks at their pins.
    let tree = &rec.trees()[0];
    // The loads of node `i`, through Steiner points.
    let loads = |i: u32| {
        let mut out = Vec::new();
        let mut stack: Vec<u32> = tree.children(i).collect();
        while let Some(c) = stack.pop() {
            if tree.role(c) == Role::Steiner {
                stack.extend(tree.children(c));
            } else {
                out.push(c);
            }
        }
        out.sort_unstable();
        out
    };
    let b = (0..tree.len())
        .find(|&i| {
            let l = loads(i);
            tree.role(i) == Role::Buffer
                && l.len() > 3
                && l.iter().all(|&c| tree.role(c) == Role::Sink)
        })
        .unwrap();
    let Obj::Pin(inp) = tree.obj(b) else {
        panic!("a buffer node is a pin")
    };
    let inst = *d.pins.inst.get(inp.raw());
    let sc_db::MasterRef::LibCell(cell) = *d.insts.master.get(inst.raw()) else {
        panic!("a buffer is a cell")
    };
    let out = d
        .pins_of(inst)
        .into_iter()
        .find(|&p| p != inp)
        .and_then(|p| t.leaf_pin(p, &place))
        .and_then(|l| l.at)
        .unwrap();
    let sinks: Vec<sc_timing::stage::StageSink> = loads(b)
        .into_iter()
        .map(|c| {
            let Obj::Pin(p) = tree.obj(c) else {
                panic!("a sink is a pin")
            };
            let l = t.leaf_pin(p, &place).unwrap();
            sc_timing::stage::StageSink {
                at: l.at.unwrap(),
                cap_ff: l.cap_ff,
            }
        })
        .collect();
    // The estimate and the worst wire delay and slew of each sink over the edges.
    let stage = |wire: StageWire| {
        let d = t
            .stage_calc(wire)
            .unwrap()
            .stage_detail(cell, out, &sinks, 80.0)
            .unwrap();
        let mut w = Vec::new();
        d.worst_sinks(&mut w);
        (
            d.est(),
            w.iter()
                .map(|x| (x.delay_ps, x.slew_ps))
                .collect::<Vec<_>>(),
        )
    };
    let (e, per) = stage(StageWire::Signal);
    assert_eq!(e, t.stage_estimate(cell, out, &sinks, 80.0, false).unwrap());
    assert_eq!(per.len(), sinks.len());
    let dist = |k: usize| {
        let a = sinks[k].at;
        (i64::from(a.x) - i64::from(out.x)).abs() + (i64::from(a.y) - i64::from(out.y)).abs()
    };
    let far = (0..sinks.len()).max_by_key(|&k| (dist(k), k)).unwrap();
    let near = (0..sinks.len()).min_by_key(|&k| (dist(k), k)).unwrap();
    assert!(per.iter().all(|x| x.0 > 0.0), "{per:?}");
    assert!(per[far].0 > per[near].0, "{per:?}");
    assert!(per[far].1 > per[near].1, "{per:?}");
    // The worst slew of the stage is that of a sink: the slews only grow along the wire.
    let max = per.iter().map(|x| x.1).fold(0.0, f64::max);
    assert_eq!(max, e.worst_slew_ps, "{per:?}");
    // The lumped stage: no wire delay, and every sink has the output slew, the worst.
    let (l, lumped) = stage(StageWire::Lumped);
    assert!(
        lumped.iter().all(|x| x.0 == 0.0 && x.1 == l.worst_slew_ps),
        "{lumped:?}"
    );
    // The clock wire is the one of the clock nets: more delay at every sink and more load,
    // and the unit RC per database unit of the knobs.
    let (c, clock) = stage(StageWire::Clock);
    assert!(c.load_ff > e.load_ff, "{c:?} {e:?}");
    assert!(clock.iter().zip(&per).all(|(a, b)| a.0 > b.0), "{clock:?}");
    let dbu = t.dbu_per_um().unwrap();
    let rc = |w: StageWire| t.stage_calc(w).unwrap().wire_rc_per_dbu();
    let (r, cap) = rc(StageWire::Clock).unwrap();
    assert!((r * dbu - 0.01).abs() < 1e-12 && (cap * dbu - 0.4).abs() < 1e-12);
    let (r, cap) = rc(StageWire::Signal).unwrap();
    assert!((r * dbu - 0.001).abs() < 1e-12 && (cap * dbu - 0.2).abs() < 1e-12);
    assert_eq!(rc(StageWire::Lumped), None);
    // The stage of the cell as a driver has the same wire.
    let out_pin = t.buffer_timing(cell).unwrap().out_pin;
    let dd = t
        .stage_calc(StageWire::Clock)
        .unwrap()
        .driver_stage_detail(cell, out_pin, out, &sinks)
        .unwrap();
    let mut drv = Vec::new();
    dd.worst_sinks(&mut drv);
    assert_eq!(dd.est().load_ff, c.load_ff);
    assert_eq!(drv.len(), sinks.len());
    assert!(
        drv.iter().zip(&clock).all(|(a, b)| a.delay_ps == b.0),
        "{drv:?}"
    );
}
