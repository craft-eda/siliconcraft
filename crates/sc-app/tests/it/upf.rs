//! `io.read_upf` on the two-domain sky130 netlist (needs `SC_SKY130_HD`).
#![allow(clippy::unwrap_used, reason = "test code")]

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};

use sc_api::diag::Diagnostic;
use sc_api::event::{Event, EventBody, Metric};
use sc_app::flow::Flow;
use sc_app::session::{RunReport, Session};
use sc_app::sink::{MemorySink, Sink};
use sc_app::{BuildId, Registry};
use sc_power_intent::PowerIntent;
use sc_testdata::{TWO_DOMAIN_TOP_UPF, TWO_DOMAIN_TOP_V};
use sc_upf::model::StrategyKind;

#[derive(Clone, Default)]
pub(crate) struct Memory(pub(crate) Arc<Mutex<MemorySink>>);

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

pub(crate) fn step(path: &str, command: &str, params: &serde_json::Value) -> String {
    let params = toml::Value::try_from(params).unwrap();
    format!("[[step]]\npath = \"{path}\"\ncommand = \"{command}\"\nparams = {params}\n")
}

pub(crate) fn run(text: &str) -> (Session, RunReport, Memory) {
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
    (s, r, sink)
}

/// The compiled sky130 library, built once for the tests of this file.
pub(crate) fn sclib() -> &'static Path {
    static LIB: OnceLock<(tempfile::TempDir, PathBuf)> = OnceLock::new();
    &LIB.get_or_init(|| {
        let dir = tempfile::tempdir().unwrap();
        let out = dir.path().join("hd.sclib");
        let hd = sc_testdata::sky130_hd();
        let mut cells: Vec<String> = std::fs::read_dir(hd.join("cells"))
            .unwrap()
            .map(|e| e.unwrap().path())
            .filter(|p| p.extension().is_some_and(|e| e == "lef"))
            .map(|p| p.display().to_string())
            .collect();
        cells.sort();
        let params = serde_json::json!({
            "liberty": hd.join("sky130_fd_sc_hd__tt_025C_1v80.lib"),
            "tech_lef": hd.join("sky130_fd_sc_hd__nom.tlef"),
            "cell_lefs": cells,
            "out": out,
        });
        let (_, r, sink) = run(&step("build", "lib.build", &params));
        assert!(r.ok, "{:#?}", sink.0.lock().unwrap().events);
        (dir, out)
    })
    .1
}

/// The steps that load the library and read the two-domain netlist.
pub(crate) fn netlist(dir: &Path) -> String {
    let v = dir.join("top.v");
    std::fs::write(&v, TWO_DOMAIN_TOP_V).unwrap();
    [
        step(
            "load",
            "lib.load",
            &serde_json::json!({"corner": "tt", "sclib": [sclib()]}),
        ),
        step(
            "netlist",
            "io.read_verilog",
            &serde_json::json!({"files": [v]}),
        ),
    ]
    .concat()
}

pub(crate) fn upf_file(dir: &Path) -> PathBuf {
    let u = dir.join("top.upf");
    std::fs::write(&u, TWO_DOMAIN_TOP_UPF).unwrap();
    u
}

pub(crate) fn output<'a>(r: &'a RunReport, path: &str) -> &'a serde_json::Value {
    &r.outputs.iter().find(|o| o.0 == path).unwrap().1
}

pub(crate) fn diagnostics(sink: &Memory) -> Vec<(String, String)> {
    sink.0
        .lock()
        .unwrap()
        .events
        .iter()
        .filter_map(|e| match &e.body {
            EventBody::Diagnostic { diagnostic, .. } => Some((
                diagnostic.code().as_str().to_owned(),
                diagnostic.message.clone(),
            )),
            _ => None,
        })
        .collect()
}

#[test]
fn read_upf_on_the_two_domain_netlist() {
    let dir = tempfile::tempdir().unwrap();
    let text = [
        netlist(dir.path()),
        step(
            "upf",
            "io.read_upf",
            &serde_json::json!({"files": [upf_file(dir.path())]}),
        ),
    ]
    .concat();
    let (s, r, sink) = run(&text);
    assert!(r.ok, "{:#?}", sink.0.lock().unwrap().events);
    // The counts in the output of the step.
    let out = output(&r, "upf");
    assert_eq!(out["domains"], 2, "{out}");
    assert_eq!(out["supply_ports"], 3, "{out}");
    assert_eq!(out["supply_nets"], 4, "{out}");
    assert_eq!(out["supply_sets"], 2, "{out}");
    assert_eq!(out["strategies"]["isolation"], 1, "{out}");
    assert_eq!(out["strategies"]["level_shifter"], 1, "{out}");
    assert_eq!(out["strategies"]["repeater"], 0, "{out}");
    assert_eq!(out["strategies"]["retention"], 0, "{out}");
    assert_eq!(out["power_states"], 6, "{out}");
    assert_eq!(out["switches"], 1, "{out}");
    assert!(out["notes"].is_object(), "{out}");

    // The record: domains, elements, strategies as candidates, the hand-placed cells.
    let snap = s.db().snapshot();
    let rec = PowerIntent::of(&snap.design).expect("the record is in the design");
    let i = &rec.intent;
    let names: Vec<&str> = i.domains.iter().map(|d| d.domain.name.as_flat()).collect();
    assert_eq!(names, ["PD_SW", "PD_TOP"]);
    let sw = &i.domains[0];
    assert_eq!(
        sw.roots
            .iter()
            .map(|(p, scope)| (p.as_flat(), *scope))
            .collect::<Vec<_>>(),
        [("u_sw", true)]
    );
    let top = &i.domains[1];
    assert_eq!(
        top.roots
            .iter()
            .map(|(p, scope)| (p.as_flat(), *scope))
            .collect::<Vec<_>>(),
        [("", true)]
    );
    assert_eq!(
        top.domain
            .exclude
            .as_ref()
            .unwrap()
            .iter()
            .map(sc_core::hier_name::HierPath::as_flat)
            .collect::<Vec<_>>(),
        ["u_sw"]
    );
    let by = |k: StrategyKind| -> Vec<&sc_upf::intent::IntentStrategy> {
        i.strategies
            .iter()
            .filter(|s| s.strategy.kind == k)
            .collect()
    };
    let iso = by(StrategyKind::Isolation);
    assert_eq!(iso.len(), 1);
    let cells = |s: &sc_upf::intent::IntentStrategy| -> Vec<String> {
        s.strategy
            .instances
            .iter()
            .map(|p| p.instance.as_ref().unwrap().as_flat().to_owned())
            .collect()
    };
    assert_eq!(cells(iso[0]), ["u_iso_y0", "u_iso_y1"]);
    assert_eq!(iso[0].candidates.len(), 1);
    assert_eq!(iso[0].candidates[0].element, None);
    let ls = by(StrategyKind::LevelShifter);
    assert_eq!(ls.len(), 1);
    assert_eq!(cells(ls[0]), ["u_ls_y0"]);
    assert_eq!(ls[0].candidates.len(), 1);
    assert_eq!(ls[0].candidates[0].element, Some(0));
    // The supply pins of the library cells the netlist uses are implicit supply ports.
    let cells: Vec<&str> = i.implicit_supply.iter().map(|c| c.cell.as_ref()).collect();
    assert!(cells.contains(&"sky130_fd_sc_hd__nand2_1"), "{cells:?}");
    assert!(
        cells.contains(&"sky130_fd_sc_hd__lpflow_inputiso0n_1"),
        "{cells:?}"
    );
}

#[test]
fn a_second_read_upf_is_refused() {
    let dir = tempfile::tempdir().unwrap();
    let up = upf_file(dir.path());
    let read = |path: &str| step(path, "io.read_upf", &serde_json::json!({"files": [up]}));
    let text = [netlist(dir.path()), read("first"), read("second")].concat();
    let (s, r, sink) = run(&text);
    assert!(!r.ok);
    let d = diagnostics(&sink);
    let refused: Vec<&(String, String)> = d.iter().filter(|d| d.0 == "PWI0001").collect();
    assert_eq!(refused.len(), 1, "{d:#?}");
    assert!(
        refused[0]
            .1
            .starts_with("the design has a power intent record already (read from "),
        "{}",
        refused[0].1
    );
    // The first read stays; the second changed nothing.
    let snap = s.db().snapshot();
    assert_eq!(
        PowerIntent::of(&snap.design).unwrap().intent.domains.len(),
        2
    );
}

/// `design.flatten` checks the names of the record before it commits (`PWI0013`). The
/// two-domain design is hierarchical (`u_sw` is a module), and every name of its UPF, among
/// them the ones below `u_sw`, is the same name after the flatten, so the step passes and the
/// record stays. A name that the flatten would lose is not constructible from a netlist: a
/// flatten keeps every net, port and cell under its path, and the hook tests of
/// `sc-power-intent` refuse a lost name through `check_change` on a transaction that deletes it.
#[test]
fn flatten_keeps_every_name_of_the_two_domain_record() {
    let dir = tempfile::tempdir().unwrap();
    let text = [
        netlist(dir.path()),
        step(
            "upf",
            "io.read_upf",
            &serde_json::json!({"files": [upf_file(dir.path())]}),
        ),
        step("flat", "design.flatten", &serde_json::json!({})),
    ]
    .concat();
    let (s, r, sink) = run(&text);
    assert!(r.ok, "{:#?}", sink.0.lock().unwrap().events);
    assert_eq!(output(&r, "flat")["scopes"], 1);
    let codes: Vec<String> = diagnostics(&sink).into_iter().map(|d| d.0).collect();
    assert!(
        !codes.iter().any(|c| c == "PWI0013" || c == "PWI0004"),
        "{codes:?}"
    );
    let snap = s.db().snapshot();
    let rec = PowerIntent::of(&snap.design).expect("the record stays");
    assert_eq!(rec.intent.domains.len(), 2);
}
