//! A two-step repair flow on a generated sky130 design (needs `SC_SKY130_HD`), run straight and
//! stopped after its first step and resumed: the second step reads a timer kept across the step
//! in the first run and builds its own in the second, and everything the flow records agrees
//! except the metrics of `sc_app::registry::CROSS_STEP_METRIC_PREFIXES` (what the analysis
//! manager reports about itself and the counts of the kept timer).
#![allow(
    clippy::unwrap_used,
    clippy::manual_assert_eq,
    clippy::many_single_char_names,
    reason = "test code; `assert_eq!` on checkpoint bytes would print megabytes"
)]

use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use sc_api::diag::Diagnostic;
use sc_api::event::{Event, EventBody, Metric};
use sc_app::Registry;
use sc_app::flow::Flow;
use sc_app::prepare::RunOptions;
use sc_app::run::{Invocation, execute_with};
use sc_app::session::RunReport;
use sc_app::sink::{MemorySink, Sink};
use sc_cmd_base::BuildId;

const INV: &str = "sky130_fd_sc_hd__inv_1";
const DFF: &str = "sky130_fd_sc_hd__dfxtp_1";

#[derive(Clone, Default)]
struct Memory(Arc<Mutex<MemorySink>>);

impl Sink for Memory {
    fn events(&mut self, e: &[Event]) -> Result<(), Diagnostic> {
        self.0.lock().unwrap().events(e)
    }

    fn metrics(&mut self, m: &[Metric]) -> Result<(), Diagnostic> {
        self.0.lock().unwrap().metrics(m)
    }
}

impl Memory {
    /// The diagnostics of the steps in `steps`, as code and message.
    fn diagnostics(&self, steps: &[&str]) -> Vec<(String, String, String)> {
        let m = self.0.lock().unwrap();
        m.events
            .iter()
            .filter(|e| steps.contains(&e.step.as_str()))
            .filter_map(|e| match &e.body {
                EventBody::Diagnostic { diagnostic, .. } => Some((
                    e.step.clone(),
                    diagnostic.code().as_str().to_owned(),
                    diagnostic.message.clone(),
                )),
                _ => None,
            })
            .collect()
    }

    /// The metrics of the steps in `steps` that the run records of the design, with the bits of
    /// the value: not what the analysis manager says of itself.
    fn metrics(&self, steps: &[&str]) -> Vec<(String, Option<u32>, String, u64)> {
        let m = self.0.lock().unwrap();
        m.metrics
            .iter()
            .filter(|x| {
                steps.contains(&x.step.as_str()) && !sc_app::registry::cross_step_metric(&x.name)
            })
            .map(|x| (x.step.clone(), x.iter, x.name.clone(), x.value.to_bits()))
            .collect()
    }

    fn metric(&self, step: &str, name: &str) -> Option<f64> {
        let m = self.0.lock().unwrap();
        m.metrics
            .iter()
            .find(|m| m.step == step && m.name == name)
            .map(|m| m.value)
    }
}

fn build() -> BuildId {
    BuildId::from_parts("0.0.0", Some("0123456789abcdef"), false)
}

fn step(path: &str, command: &str, params: &serde_json::Value) -> String {
    let params = toml::Value::try_from(params).unwrap();
    format!("[[step]]\npath = \"{path}\"\ncommand = \"{command}\"\nparams = {params}\n")
}

/// Four chains of an inverter pair that drive 40 flops each: nets with many sinks that the
/// repair has work on.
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

fn flow(dir: &Path) -> String {
    let hd = sc_testdata::sky130_hd();
    let mut cells: Vec<String> = std::fs::read_dir(hd.join("cells"))
        .unwrap()
        .map(|e| e.unwrap().path())
        .filter(|p| p.extension().is_some_and(|e| e == "lef"))
        .map(|p| p.display().to_string())
        .collect();
    cells.sort();
    let (v, sdc, sclib) = (dir.join("d.v"), dir.join("d.sdc"), dir.join("hd.sclib"));
    std::fs::write(&v, chains(4)).unwrap();
    std::fs::write(
        &sdc,
        "create_clock -name clk -period 0.2 [get_ports clk]\n\
         set_input_delay 0.1 -clock clk [get_ports a]\n\
         set_input_transition 0.02 [get_ports a]\n\
         set_dont_touch [get_cells d*]\n",
    )
    .unwrap();
    let mut text = String::from(
        "[knobs]\n\"timing.wire\" = \"steiner\"\n\"timing.delay_calc\" = \"correlate\"\n\
         \"hier.mode\" = \"shared\"\n\"place.timing.enabled\" = false\n",
    );
    for s in [
        step(
            "build",
            "lib.build",
            &serde_json::json!({
                "liberty": hd.join("sky130_fd_sc_hd__tt_025C_1v80.lib"),
                "tech_lef": hd.join("sky130_fd_sc_hd__nom.tlef"),
                "cell_lefs": cells,
                "out": sclib,
            }),
        ),
        step(
            "load",
            "lib.load",
            &serde_json::json!({"corner": "tt", "sclib": [sclib]}),
        ),
        step(
            "netlist",
            "io.read_verilog",
            &serde_json::json!({"files": [v]}),
        ),
        step("sdc", "io.read_sdc", &serde_json::json!({"files": [sdc]})),
        step(
            "uniquify",
            "synthesize",
            &serde_json::json!({"from": "uniquify", "to": "uniquify"}),
        ),
        step(
            "floorplan",
            "floorplan.init",
            &serde_json::json!({
                "utilisation": 0.02, "aspect_ratio": 1.0, "core_margin_um": 2.0,
                "site": "unithd", "io_layers_horizontal": ["met3"],
                "io_layers_vertical": ["met2"], "pins": "even",
            }),
        ),
        step(
            "global",
            "place.global",
            &serde_json::json!({"init": "center"}),
        ),
        step(
            "rebuffer",
            "optimize",
            &serde_json::json!({"phases": ["rebuffer"]}),
        ),
        step(
            "repair",
            "optimize",
            &serde_json::json!({"phases": ["design_rules"]}),
        ),
    ] {
        text.push_str(&s);
    }
    text
}

fn go(
    reg: &Arc<Registry>,
    text: &str,
    run_dir: PathBuf,
    input: Option<PathBuf>,
    change: impl FnOnce(&mut RunOptions),
) -> (RunReport, Memory) {
    let mut o = RunOptions {
        from: None,
        to: None,
        set: Vec::new(),
        hermetic: false,
        python: false,
        build: build(),
        workers: sc_worker::Workers::default(),
    };
    change(&mut o);
    let sink = Memory::default();
    let r = execute_with(
        reg.clone(),
        Invocation {
            flow: Flow::parse(text, "flow.toml", reg).unwrap(),
            opts: o,
            run_dir: Some(run_dir),
            input_run: input,
            sarif: None,
            notes: Vec::new(),
        },
        vec![Box::new(sink.clone())],
    )
    .unwrap();
    assert!(r.ok, "{r:?}");
    (r, sink)
}

fn checkpoint(run: &Path, step: &str) -> Vec<u8> {
    std::fs::read(run.join("checkpoints").join(format!("{step}.sckpt"))).unwrap()
}

fn output(r: &RunReport, step: &str) -> String {
    r.outputs
        .iter()
        .find(|o| o.0 == step)
        .unwrap_or_else(|| panic!("no output of {step}"))
        .1
        .to_string()
}

/// The repair step after the rebuffer step builds its own timer, straight or resumed: the checkpoints, the outputs, the diagnostics and the metrics are the
/// same, the reports of the analysis manager aside.
#[test]
fn a_resumed_two_step_repair_flow_equals_the_straight_one() {
    let reg = Arc::new(Registry::standard(&build()).unwrap());
    let dir = tempfile::tempdir().unwrap();
    let text = flow(dir.path());
    let (a, b, c) = (
        dir.path().join("a"),
        dir.path().join("b"),
        dir.path().join("c"),
    );
    let (straight, ss) = go(&reg, &text, a.clone(), None, |_| {});
    let (_, _) = go(&reg, &text, b.clone(), None, |o| {
        o.to = Some("rebuffer".into());
    });
    let (resumed, rs) = go(&reg, &text, c.clone(), Some(b.clone()), |o| {
        o.from = Some("repair".into());
    });
    // The rebuffer step made edits, so the timer the second step reads was synced over them.
    let edits = serde_json::from_str::<serde_json::Value>(&output(&straight, "rebuffer")).unwrap();
    let report = &edits["phases"][0]["rebuffer"];
    assert!(report["buffers_in"].as_u64().unwrap() > 0, "{edits}");
    // The phase reads the timer with a key of its own, so both runs build one for it.
    assert_eq!(ss.metric("repair", "analysis.timing.reused"), Some(0.0));
    assert_eq!(rs.metric("repair", "analysis.timing.reused"), Some(0.0));
    assert_eq!(rs.metric("repair", "analysis.timing.builds"), Some(1.0));
    // The same checkpoint, output, diagnostics and metrics.
    assert!(checkpoint(&a, "rebuffer") == checkpoint(&b, "rebuffer"));
    assert!(checkpoint(&a, "repair") == checkpoint(&c, "repair"));
    assert_eq!(output(&straight, "repair"), output(&resumed, "repair"));
    assert_eq!(ss.diagnostics(&["repair"]), rs.diagnostics(&["repair"]));
    let (m, n) = (ss.metrics(&["repair"]), rs.metrics(&["repair"]));
    assert_ne!(m.len(), 0);
    assert_eq!(m, n);
}
