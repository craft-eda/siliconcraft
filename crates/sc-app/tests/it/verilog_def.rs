//! A netlist from Verilog and its placement from DEF in one flow (needs `SC_SKY130_HD`).
#![allow(clippy::unwrap_used, reason = "test code")]

use craft_api::diag::Diagnostic;
use craft_api::event::{Event, Metric, StepStatus};
use craft_cmd_base::BuildId;
use sc_app::Registry;
use sc_app::flow::Flow;
use sc_app::session::Session;
use sc_app::sink::{MemorySink, Sink};
use std::path::Path;
use std::sync::{Arc, Mutex};

/// A sink that keeps the events for the failure message.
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

fn sclib_params(out: &Path) -> String {
    let hd = craft_testdata::sky130_hd();
    let mut cells: Vec<String> = std::fs::read_dir(hd.join("cells"))
        .unwrap()
        .map(|e| e.unwrap().path())
        .filter(|p| p.extension().is_some_and(|e| e == "lef"))
        .map(|p| p.display().to_string())
        .collect();
    cells.sort();
    let json = serde_json::json!({
        "liberty": hd.join("sky130_fd_sc_hd__tt_025C_1v80.lib"),
        "tech_lef": hd.join("sky130_fd_sc_hd__nom.tlef"),
        "cell_lefs": cells,
        "out": out,
    });
    json.to_string()
}

fn step(path: &str, command: &str, params: &serde_json::Value) -> String {
    let params = toml::Value::try_from(params).unwrap();
    format!("[[step]]\npath = \"{path}\"\ncommand = \"{command}\"\nparams = {params}\n")
}

fn run(reg: &Arc<Registry>, build: &BuildId, text: &str) -> Session {
    let mut s = Session::new(
        reg.clone(),
        build.clone(),
        &craft_worker::Workers::default(),
    )
    .unwrap();
    let flow = Flow::parse(text, "flow.toml", reg).unwrap();
    let opts = sc_app::prepare::RunOptions {
        from: None,
        to: None,
        set: Vec::new(),
        hermetic: false,
        python: false,
        build: build.clone(),
        workers: craft_worker::Workers::default(),
    };
    let sink = Memory::default();
    let r = s
        .run_flow(&flow, &opts, &mut [Box::new(sink.clone())])
        .unwrap();
    assert!(r.ok, "{:?}\n{:#?}", r.steps, sink.0.lock().unwrap().events);
    assert!(r.steps.iter().all(|(_, st)| *st == StepStatus::Ok));
    s
}

#[test]
fn verilog_then_def_sky130() {
    let build = BuildId::from_parts("0.0.0", None, false);
    let reg = Arc::new(Registry::standard(&build).unwrap());
    let dir = tempfile::tempdir().unwrap();
    let p = |n: &str| dir.path().join(n);
    std::fs::write(p("flat.v"), craft_testdata::SKY130_FLAT_V).unwrap();
    std::fs::write(p("flat.def"), craft_testdata::SKY130_FLAT_DEF).unwrap();
    let sclib = p("hd.sclib");
    let params: serde_json::Value = serde_json::from_str(&sclib_params(&sclib)).unwrap();
    let load = serde_json::json!({"corner": "tt", "sclib": [sclib]});
    let flow = [
        step("build", "lib.build", &params),
        step("load", "lib.load", &load),
        step(
            "v",
            "io.read_verilog",
            &serde_json::json!({"files": [p("flat.v")]}),
        ),
        step(
            "def",
            "io.read_placed_def",
            &serde_json::json!({"def": p("flat.def")}),
        ),
        step(
            "wdef",
            "io.write_def",
            &serde_json::json!({"out": p("out.def"), "def_version": "5.8"}),
        ),
        step(
            "wv",
            "io.write_verilog",
            &serde_json::json!({"out": p("out.v"), "hierarchy": "stored"}),
        ),
    ]
    .concat();
    let first = run(&reg, &build, &flow);
    let design = &first.db().snapshot().design;
    assert_eq!(design.insts.len(), 20);
    assert_eq!(design.io_pins.len(), 10);

    // A fresh session reads the written files. The Verilog writer is `content_eq` for designs
    // without partial buses and without unconnected library bus bits (this one has neither) and DEF 5.8 carries all of the placement, so
    // the design equals the one of the run.
    let second_flow = [
        step("load", "lib.load", &load),
        step(
            "v",
            "io.read_verilog",
            &serde_json::json!({"files": [p("out.v")]}),
        ),
        step(
            "def",
            "io.read_placed_def",
            &serde_json::json!({"def": p("out.def")}),
        ),
    ]
    .concat();
    let second = run(&reg, &build, &second_flow);
    assert!(design.content_eq(&second.db().snapshot().design));
}
