//! The flow on a three-level hierarchical sky130 netlist: `design.flatten`, floorplan, global
//! placement, legalisation, detailed placement and the legality check (needs `SC_SKY130_HD`),
//! and the hierarchical netlist written back from the flat design.
//!
//! The checks are written here from the database tables, not taken from `sc-place`.
#![allow(clippy::unwrap_used, reason = "test code")]

use std::path::Path;
use std::sync::{Arc, Mutex};

use sc_api::diag::Diagnostic;
use sc_api::event::{Event, Metric, StepStatus};
use sc_app::Registry;
use sc_app::flow::Flow;
use sc_app::session::Session;
use sc_app::sink::{MemorySink, Sink};
use sc_cmd_base::BuildId;
use sc_db::{MasterRef, PlaceStatus};

/// A sink that keeps the events and metrics for the assertions.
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
    let hd = sc_testdata::sky130_hd();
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

/// Runs the flow in a fresh session; the session and the sink are returned.
fn run(text: &str) -> (Session, Memory) {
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
    assert!(r.ok, "{:?}\n{:#?}", r.steps, sink.0.lock().unwrap().events);
    assert!(r.steps.iter().all(|(_, st)| *st == StepStatus::Ok));
    (s, sink)
}

fn metric(sink: &Memory, step: &str, name: &str) -> f64 {
    let g = sink.0.lock().unwrap();
    g.metrics
        .iter()
        .rev()
        .find(|m| m.step == step && m.name == name)
        .unwrap_or_else(|| panic!("no metric {name} of step {step}"))
        .value
}

const HIER_V: &str = "
module stage (clk, d, q);
  input clk;
  input d;
  output q;
  wire n0;
  sky130_fd_sc_hd__buf_1 b0 (.A(d), .X(n0));
  sky130_fd_sc_hd__dfxtp_1 f0 (.D(n0), .CLK(clk), .Q(q));
endmodule

module pair (clk, d, q);
  input clk;
  input [1:0] d;
  output [1:0] q;
  stage s0 (.clk(clk), .d(d[0]), .q(q[0]));
  stage s1 (.clk(clk), .d(d[1]), .q(q[1]));
endmodule

module top (clk, d, q, y);
  input clk;
  input [3:0] d;
  output [3:0] q;
  output y;
  wire m0;
  pair p0 (.clk(clk), .d(d[1:0]), .q(q[1:0]));
  pair p1 (.clk(clk), .d(d[3:2]), .q(q[3:2]));
  sky130_fd_sc_hd__nor2_1 u_nor (.A(q[0]), .B(q[3]), .Y(m0));
  sky130_fd_sc_hd__inv_1 u_inv (.A(m0), .Y(y));
endmodule
";

fn read_steps(dir: &Path) -> Vec<String> {
    let p = |n: &str| dir.join(n);
    std::fs::write(p("hier.v"), HIER_V).unwrap();
    let sclib = p("hd.sclib");
    vec![
        step("build", "lib.build", &lib_params(&sclib)),
        step(
            "load",
            "lib.load",
            &serde_json::json!({"corner": "tt", "sclib": [sclib]}),
        ),
        step(
            "netlist",
            "io.read_verilog",
            &serde_json::json!({"files": [p("hier.v")]}),
        ),
    ]
}

fn place_steps() -> Vec<String> {
    vec![
        step("flatten", "design.flatten", &serde_json::json!({})),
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
        step("detailed", "place.detailed", &serde_json::json!({})),
        step(
            "check",
            "place.check",
            &serde_json::json!({"require": "legal"}),
        ),
    ]
}

#[test]
fn hierarchical_netlist_flattens_places_legally_and_writes_back() {
    let dir = tempfile::tempdir().unwrap();
    let mut steps = read_steps(dir.path());
    // The netlist as read, for the comparison at the end.
    let (s0, _) = run(&steps.concat());
    steps.extend(place_steps());
    let (s, sink) = run(&steps.concat());
    let snap = s.db().snapshot();
    let d = &snap.design;

    // One flat top module of 10 cells, all placed, none a module instance.
    let top = d.top.unwrap();
    let live: Vec<u32> = (0..d.insts.len())
        .filter(|&i| d.insts.is_alive(sc_core::id::InstId::new(i)))
        .collect();
    assert_eq!(live.len(), 10);
    let mut names: Vec<String> = Vec::new();
    for &i in &live {
        assert_eq!(*d.insts.parent.get(i), top);
        assert!(matches!(*d.insts.master.get(i), MasterRef::LibCell(_)));
        assert_eq!(*d.insts.status.get(i), PlaceStatus::Placed);
        names.push(d.names.get(d.insts.name.get(i).raw()).to_string());
    }
    names.sort();
    assert_eq!(
        names,
        [
            "p0/s0/b0", "p0/s0/f0", "p0/s1/b0", "p0/s1/f0", "p1/s0/b0", "p1/s0/f0", "p1/s1/b0",
            "p1/s1/f0", "u_inv", "u_nor"
        ]
    );
    // The check ran with `require: legal`; it found nets to measure.
    assert!(metric(&sink, "check", "place.hpwl.dbu") > 0.0);

    // The record: the instance tree and the definition of each instance.
    let rec = d.ext::<sc_db::HierRecord>(&sc_db::HIER).unwrap();
    let paths: Vec<&str> = rec.scopes().iter().map(|h| rec.str(h.path)).collect();
    assert_eq!(paths, ["", "p0", "p0/s0", "p0/s1", "p1", "p1/s0", "p1/s1"]);
    let defs: Vec<&str> = rec.scopes().iter().map(|h| rec.str(h.def)).collect();
    assert_eq!(
        defs,
        ["top", "pair", "stage", "stage", "pair", "stage", "stage"]
    );

    // The hierarchical netlist written back from the flat, placed design is the netlist as it
    // was read.
    let back = sc_db::unflatten(d).unwrap();
    let want = sc_io::verilog::write(&s0.db().snapshot().design).unwrap();
    let got = sc_io::verilog::write(&back).unwrap();
    assert_eq!(got, want);
}
