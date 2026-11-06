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
