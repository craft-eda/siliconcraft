//! A two-step repair flow on a generated sky130 design (needs `SC_SKY130_HD`), run straight and
//! stopped after its first step and resumed: the second step reads a timer kept across the step
//! in the first run and builds its own in the second, and everything the flow records agrees
//! except the metrics of `sc_app::registry::CROSS_STEP_METRIC_PREFIXES` (what the analysis
//! manager reports about itself and the counts of the kept timer).
//!
//! The same design with a query step between two repair steps: the step after the query gives
//! what it gives without the query, for every query command of the registry.
#![allow(
    clippy::unwrap_used,
    clippy::manual_assert_eq,
    clippy::many_single_char_names,
    reason = "test code; `assert_eq!` on checkpoint bytes would print megabytes"
)]

use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use craft_api::command::CommandKind;
use craft_api::diag::Diagnostic;
use craft_api::event::{Event, EventBody, Metric};
use craft_cmd_base::BuildId;
use craft_db::Db;
use craft_db::checkpoint::Reader;
use sc_app::Registry;
use sc_app::flow::{Flow, StepPath};
use sc_app::prepare::RunOptions;
use sc_app::run::{Invocation, execute_with};
use sc_app::session::RunReport;
use sc_app::sink::{MemorySink, Sink};
use sc_app::store::resolve_step;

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
    let mut text = placed(dir, true);
    for s in [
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

/// The steps up to the global placement of the generated design, with the two inverters of each
/// chain marked `dont_touch` or not.
fn placed(dir: &Path, dont_touch: bool) -> String {
    let hd = craft_testdata::sky130_hd();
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
         set_input_transition 0.02 [get_ports a]\n",
    )
    .unwrap();
    if dont_touch {
        let mut text = std::fs::read_to_string(&sdc).unwrap();
        text.push_str("set_dont_touch [get_cells d*]\n");
        std::fs::write(&sdc, text).unwrap();
    }
    let mut text = String::from(
        "[knobs]\n\"timing.wire\" = \"steiner\"\n\"timing.delay_calc\" = \"correlate\"\n\
         \"place.timing.enabled\" = false\n",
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
        workers: craft_worker::Workers::default(),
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

/// The query commands that run on the placed design of this file, with their parameters. The
/// files they write go to `out`.
fn probes(out: &Path) -> Vec<(&'static str, serde_json::Value)> {
    use serde_json::json;
    let f = |name: &str| out.join(name).display().to_string();
    let grid = json!({"tile_um": 6.9, "min_layer": "met1", "max_layer": "met5"});
    vec![
        ("db.stats", json!({})),
        (
            "design.find",
            json!({"kind": "instance", "name": "f0_*", "limit": 5}),
        ),
        ("design.object", json!({"ref": "inst:f0_0"})),
        ("dft.check", json!({})),
        ("synth.report_clock_gating", json!({})),
        ("floorplan.pin_check", json!({"require": "report"})),
        ("floorplan.write_pin_rules", json!({"out": f("pins.toml")})),
        (
            "io.write_def",
            json!({"out": f("d.def"), "def_version": "5.8"}),
        ),
        ("io.write_sdc", json!({"path": f("d.sdc")})),
        ("io.write_sdf", json!({"path": f("d.sdf")})),
        (
            "io.write_verilog",
            json!({"out": f("d.v"), "hierarchy": "stored"}),
        ),
        ("lib.io_cells", json!({})),
        ("place.check", json!({"require": "report"})),
        ("place.congestion", grid.clone()),
        ("place.rudy", json!({"tile_um": 15.0})),
        ("power.report", json!({})),
        ("route.antenna_check", json!({"require": "report"})),
        ("route.check", json!({"require": "report", "scope": "all"})),
        ("route.estimate", grid),
        (
            "route.pin_access",
            json!({"min_layer": "met1", "max_layer": "met5"}),
        ),
        ("timing.clock_latency", json!({})),
        ("timing.clock_skew", json!({})),
        ("timing.drc", json!({"nets": "all"})),
        ("timing.paths", json!({"check": "setup", "count": 3})),
        (
            "timing.report",
            json!({
                "out_dir": f("report"), "paths": 5, "digits": 4, "fanout": true, "cap": true,
                "nets": true, "summary": true, "paths_txt": true, "paths_json": true,
                "points": true, "paths_per_endpoint": 1, "endpoint_slacks": "setup_hold",
                "slack_bins": [],
            }),
        ),
        ("timing.slack", json!({"pin": "f0_0/D"})),
        ("timing.summary", json!({})),
    ]
}

/// The query commands of the registry that the test does not run between the repair steps, each
/// with what it needs that the design of this file does not have.
const NOT_PROBED: &[(&str, &str)] = &[
    (
        "blocks.check",
        "a floorplan constraint file and the parts of a placement bundle",
    ),
    (
        "blocks.resolve",
        "a floorplan constraint file and the parts of a placement bundle",
    ),
    ("cts.check", "the clock cells of a kit (`cts.cells`)"),
    ("cts.report", "a clock tree"),
    ("db.migrate", "a checkpoint file of an older format"),
    ("dft.report", "a scan record"),
    ("equiv.frontend", "the RTL and the equivalence tools"),
    ("equiv.netlist", "the RTL and the equivalence tools"),
    ("floorplan.pdn_check", "supply nets and a power grid"),
    ("io.write_bookshelf", "a design read from Bookshelf files"),
    (
        "io.write_cell_models",
        "the equivalence record of a synthesis",
    ),
    (
        "io.write_equiv_record",
        "the equivalence record of a synthesis",
    ),
    ("io.write_gds", "the GDS of the cells"),
    ("io.write_guides", "a global route"),
    ("io.write_lean", "a Word IR"),
    ("io.write_stil", "a scan record"),
    ("io.write_upf", "a power intent record"),
    ("io.write_word", "a Word IR"),
    (
        "lib.build",
        "nothing of the design: it runs before the design is read",
    ),
    ("offload.attach", "a host configuration and a job on a host"),
    ("offload.cancel", "a host configuration and a job on a host"),
    ("offload.clean", "a host configuration and a job on a host"),
    ("offload.fetch", "a host configuration and a job on a host"),
    ("offload.hosts", "a host configuration"),
    ("offload.status", "a host configuration and a job on a host"),
    (
        "offload.submit",
        "a host configuration with a host and an engine",
    ),
    ("pass.run", "an IR text file"),
    (
        "place.trial",
        "the floorplan knobs of the trial placement (`synth.wire`)",
    ),
    ("synth.check", "the RTL"),
    ("view.colour", "a served view"),
    ("view.select", "a served view"),
];

/// The design of `step` in a finished run, through an alias if the step has one.
fn design(run: &Path, step: &str) -> Db {
    let scratch = tempfile::tempdir().unwrap();
    let file = resolve_step(run, &StepPath::parse(step).unwrap()).unwrap();
    let r = Reader::open_copy(&file, scratch.path()).unwrap();
    Db::from_checkpoint(&r, &sc_app::sections::section_registry()).unwrap()
}

/// The two repair steps of the query test, with the query `probe` between them or none. The
/// first one stops after a few passes and runs no round of the joint sizing (which ends with a
/// search of its own), so both have work.
fn probed(dir: &Path, probe: Option<&(&'static str, serde_json::Value)>) -> String {
    let mut text = placed(dir, false);
    text.push_str(&step(
        "repair",
        "optimize",
        &serde_json::json!({"phases": ["setup"]}),
    ));
    text.push_str(
        "knobs = { \"opt.repair_timing.max_passes\" = 3, \"opt.sizing.joint\" = false }\n",
    );
    if let Some((command, params)) = probe {
        text.push_str(&step("probe", command, params));
    }
    text.push_str(&step(
        "setup",
        "optimize",
        &serde_json::json!({"phases": ["setup"]}),
    ));
    text
}

/// A query step between two repair steps changes nothing after it. Without the query the second
/// repair step reads the timer the first one left, as its edits left it; with it the timer is
/// dropped at the query and built again. The design, the output, the diagnostics and the metrics
/// of the second step are the same for every query command of the registry: a new query command
/// is added to `probes` or, when this design cannot run it, to `NOT_PROBED`.
#[test]
fn a_query_step_between_two_repair_steps_changes_nothing_after_it() {
    let reg = Arc::new(Registry::standard(&build()).unwrap());
    let dir = tempfile::tempdir().unwrap();
    let out = dir.path().join("out");
    std::fs::create_dir_all(&out).unwrap();
    let probes = probes(&out);
    // Every query command of the registry is classified.
    let listed: Vec<&str> = probes
        .iter()
        .map(|p| p.0)
        .chain(NOT_PROBED.iter().map(|p| p.0))
        .collect();
    let queries: Vec<&str> = reg
        .commands()
        .filter_map(|c| {
            let m = c.meta();
            (m.kind == CommandKind::Query).then_some(m.id)
        })
        .collect();
    let unlisted: Vec<&&str> = queries.iter().filter(|q| !listed.contains(q)).collect();
    assert!(
        unlisted.is_empty(),
        "query commands in no list: {unlisted:?}"
    );
    let gone: Vec<&&str> = listed.iter().filter(|l| !queries.contains(l)).collect();
    assert!(gone.is_empty(), "listed and no query command: {gone:?}");

    // The placed design once; every run below starts from it.
    let base = dir.path().join("base");
    go(&reg, &probed(dir.path(), None), base.clone(), None, |o| {
        o.to = Some("global".into());
    });
    let from_repair = |o: &mut RunOptions| o.from = Some("repair".into());
    let plain = dir.path().join("plain");
    let (pr, ps) = go(
        &reg,
        &probed(dir.path(), None),
        plain.clone(),
        Some(base.clone()),
        from_repair,
    );
    // Both steps have work, and the second one reads the timer of the first. The work of a step
    // is a kept pass of its search, a kept resize of the band sizing before it or a cell that
    // the joint sizing after it gave another member.
    let works = |v: &serde_json::Value| {
        let phase = &v["phases"][0];
        phase["setup"]["kept_rounds"].as_u64().unwrap() > 0
            || phase["band_sizing"]["kept"].as_u64().is_some_and(|k| k > 0)
            || phase["joint_sizing"]["kept"]
                .as_u64()
                .is_some_and(|k| k > 0)
    };
    let first = serde_json::from_str::<serde_json::Value>(&output(&pr, "repair")).unwrap();
    assert!(works(&first), "{first}");
    let second = serde_json::from_str::<serde_json::Value>(&output(&pr, "setup")).unwrap();
    assert!(works(&second), "{second}");
    assert_eq!(ps.metric("setup", "analysis.timing.builds"), Some(0.0));
    // The step never builds the timer and takes the one that was handed over three times: the
    // band sizing before the search (`opt.sizing.band`, on by default), the search and the
    // joint sizing after it (`opt.sizing.joint`, on by default), which changes no cell here.
    assert_eq!(ps.metric("setup", "analysis.timing.reused"), Some(3.0));
    let want = design(&plain, "setup");
    let want_metrics = ps.metrics(&["setup"]);
    assert_ne!(want_metrics.len(), 0);

    for (i, probe) in probes.iter().enumerate() {
        let run = dir.path().join(format!("probe-{i}"));
        let (r, s) = go(
            &reg,
            &probed(dir.path(), Some(probe)),
            run.clone(),
            Some(base.clone()),
            from_repair,
        );
        let name = probe.0;
        // The query broke the hand-over of the timer: the step built its own.
        assert_eq!(
            s.metric("setup", "analysis.timing.builds"),
            Some(1.0),
            "{name}"
        );
        let got = design(&run, "setup");
        assert!(
            got.snapshot().design.content_eq(&want.snapshot().design)
                && got.high_water() == want.high_water(),
            "{name}: the design after the next step differs"
        );
        assert_eq!(output(&r, "setup"), output(&pr, "setup"), "{name}");
        assert_eq!(
            s.diagnostics(&["setup"]),
            ps.diagnostics(&["setup"]),
            "{name}"
        );
        assert_eq!(s.metrics(&["setup"]), want_metrics, "{name}");
    }
}
