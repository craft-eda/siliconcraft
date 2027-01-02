//! `io.read_upf` on the two-domain sky130 netlist (needs `SC_SKY130_HD`).
#![allow(clippy::unwrap_used, reason = "test code")]

use std::cell::OnceCell;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use craft_api::diag::Diagnostic;
use craft_api::event::{Event, EventBody, Metric};
use craft_cmd_base::BuildId;
use craft_testdata::{TWO_DOMAIN_TOP_UPF, TWO_DOMAIN_TOP_V};
use sc_app::Registry;
use sc_app::flow::Flow;
use sc_app::session::{RunReport, Session};
use sc_app::sink::{MemorySink, Sink};
use sc_power_intent::PowerIntent;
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
    let mut s = Session::new(
        reg.clone(),
        build.clone(),
        &craft_worker::Workers::default(),
    )
    .unwrap();
    let flow = Flow::parse(text, "flow.toml", &reg).unwrap();
    let opts = sc_app::prepare::RunOptions {
        from: None,
        to: None,
        set: Vec::new(),
        hermetic: false,
        python: false,
        build,
        workers: craft_worker::Workers::default(),
    };
    let sink = Memory::default();
    let r = s
        .run_flow(&flow, &opts, &mut [Box::new(sink.clone())])
        .unwrap();
    (s, r, sink)
}

/// The compiled sky130 library, built once for each test. Its folder is removed when the thread
/// of the test ends.
pub(crate) fn sclib() -> &'static Path {
    thread_local! {
        static LIB: OnceCell<(tempfile::TempDir, &'static Path)> = const { OnceCell::new() };
    }
    LIB.with(|l| {
        l.get_or_init(|| {
            let dir = tempfile::tempdir().unwrap();
            let out = dir.path().join("hd.sclib");
            let hd = craft_testdata::sky130_hd();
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
            (dir, &*out.leak())
        })
        .1
    })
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
            .map(craft_core::hier_name::HierPath::as_flat)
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

/// The grid steps of the help example, with a UPF file read before the grid is built.
fn grid_flow(dir: &Path, upf: Option<&str>) -> String {
    let mut parts = vec![
        netlist(dir),
        step("flatten", "design.flatten", &serde_json::json!({})),
        step(
            "floorplan",
            "floorplan.init",
            &serde_json::json!({"utilisation": 0.5, "aspect_ratio": 1.0, "core_margin_um": 2.0, "site": "unithd", "io_layers_horizontal": ["met3"], "io_layers_vertical": ["met2"]}),
        ),
        step(
            "supply",
            "floorplan.supply_nets",
            &serde_json::json!({"nets": [
                {"name": "VPWR", "use": "power", "pins": ["VPWR", "VPB"]},
                {"name": "VGND", "use": "ground", "pins": ["VGND", "VNB"]},
            ]}),
        ),
        step("plan", "floorplan.pdn_plan", &serde_json::json!({})),
    ];
    if let Some(t) = upf {
        let u = dir.join("grid.upf");
        std::fs::write(&u, t).unwrap();
        parts.push(step(
            "upf",
            "io.read_upf",
            &serde_json::json!({"files": [u]}),
        ));
    }
    parts.push(step("pdn", "floorplan.pdn", &serde_json::json!({})));
    parts.concat()
}

fn flp_codes(sink: &Memory) -> Vec<String> {
    diagnostics(sink)
        .into_iter()
        .map(|d| d.0)
        .filter(|c| matches!(c.as_str(), "FLP0155" | "FLP0156" | "FLP0157"))
        .collect()
}

const ONE_DOMAIN_NOTHING: &str = "create_power_domain PD -elements {.}\n";

const NETS: &str = "create_supply_net VPWR\ncreate_supply_net VGND\n";

const TWO_DOMAINS: &str = "create_power_domain PD_A -elements {.} -exclude_elements {u_sw}\ncreate_power_domain PD_SW -elements {u_sw}\ncreate_supply_net VPWR\ncreate_supply_net VGND\ncreate_supply_net VPWR2\ncreate_supply_set SA -function {power VPWR} -function {ground VGND}\nassociate_supply_set SA -handle PD_A.primary\n";

#[test]
fn a_domain_without_a_top_supply_net_is_noted_and_left_out_of_the_grid_check() {
    let dir = tempfile::tempdir().unwrap();
    // PD_SW has no supply set; PD_A has one with nets of the top scope.
    let (_, r, sink) = run(&grid_flow(dir.path(), Some(TWO_DOMAINS)));
    assert!(r.ok, "{:#?}", diagnostics(&sink));
    let notes: Vec<(String, String)> = diagnostics(&sink)
        .into_iter()
        .filter(|d| d.0 == "FLP0158")
        .collect();
    assert_eq!(
        notes,
        [(
            "FLP0158".to_owned(),
            "the primary supply of the power domain `PD_SW` has no supply net of the top scope, so the supply rules are not compared for it".to_owned()
        )]
    );
}

#[test]
fn the_grid_without_a_record_is_unchanged() {
    let dir = tempfile::tempdir().unwrap();
    let (_, r, sink) = run(&grid_flow(dir.path(), None));
    assert!(r.ok, "{:#?}", diagnostics(&sink));
    assert!(flp_codes(&sink).is_empty(), "{:#?}", diagnostics(&sink));
}

#[test]
fn a_grid_net_the_intent_does_not_declare_is_flp0155() {
    let dir = tempfile::tempdir().unwrap();
    let (_, r, sink) = run(&grid_flow(dir.path(), Some(ONE_DOMAIN_NOTHING)));
    assert!(!r.ok);
    assert_eq!(flp_codes(&sink), ["FLP0155"], "{:#?}", diagnostics(&sink));
}

#[test]
fn a_supply_port_without_a_grid_net_is_flp0156() {
    let dir = tempfile::tempdir().unwrap();
    let upf = format!(
        "{ONE_DOMAIN_NOTHING}{NETS}create_supply_net X\ncreate_supply_port P\nconnect_supply_net X -ports P\n"
    );
    let (_, r, sink) = run(&grid_flow(dir.path(), Some(&upf)));
    assert!(!r.ok);
    assert_eq!(flp_codes(&sink), ["FLP0156"], "{:#?}", diagnostics(&sink));
}

#[test]
fn one_rule_for_domains_with_different_power_is_flp0157() {
    let dir = tempfile::tempdir().unwrap();
    let upf = format!(
        "{TWO_DOMAINS}create_supply_set SB -function {{power VPWR2}} -function {{ground VGND}}\nassociate_supply_set SB -handle PD_SW.primary\n"
    );
    let (_, r, sink) = run(&grid_flow(dir.path(), Some(&upf)));
    assert!(!r.ok);
    assert_eq!(flp_codes(&sink), ["FLP0157"], "{:#?}", diagnostics(&sink));
    let d = diagnostics(&sink);
    let m = &d.iter().find(|d| d.0 == "FLP0157").unwrap().1;
    // The shared ground net is no finding.
    assert!(m.contains("different power nets"), "{m}");
    assert!(!m.contains("more findings"), "{m}");
}

#[test]
fn one_rule_for_domains_that_share_their_nets_passes() {
    let dir = tempfile::tempdir().unwrap();
    let upf = format!("{TWO_DOMAINS}associate_supply_set SA -handle PD_SW.primary\n");
    let (_, _, sink) = run(&grid_flow(dir.path(), Some(&upf)));
    assert!(flp_codes(&sink).is_empty(), "{:#?}", diagnostics(&sink));
}

#[test]
fn write_upf_reads_back_to_the_same_record() {
    let dir = tempfile::tempdir().unwrap();
    let out = dir.path().join("out.upf");
    let text = [
        netlist(dir.path()),
        step(
            "upf",
            "io.read_upf",
            &serde_json::json!({"files": [upf_file(dir.path())]}),
        ),
        step("write", "io.write_upf", &serde_json::json!({"path": out})),
    ]
    .concat();
    let (s, r, sink) = run(&text);
    assert!(r.ok, "{:#?}", sink.0.lock().unwrap().events);
    let first = PowerIntent::of(&s.db().snapshot().design)
        .unwrap()
        .intent
        .clone();
    let again = [
        netlist(dir.path()),
        step("upf", "io.read_upf", &serde_json::json!({"files": [out]})),
    ]
    .concat();
    let (s2, r2, sink2) = run(&again);
    assert!(r2.ok, "{:#?}", sink2.0.lock().unwrap().events);
    let second = PowerIntent::of(&s2.db().snapshot().design)
        .unwrap()
        .intent
        .clone();
    assert_eq!(first.domains.len(), second.domains.len());
    let items = |i: &sc_upf::Intent| {
        format!(
            "{:?}{:?}{:?}{:?}{:?}",
            i.supply_nets.iter().map(|p| &p.item).collect::<Vec<_>>(),
            i.supply_sets.iter().map(|p| &p.item).collect::<Vec<_>>(),
            i.power_states.iter().map(|p| &p.item).collect::<Vec<_>>(),
            i.switches.iter().map(|p| &p.item).collect::<Vec<_>>(),
            i.strategies
                .iter()
                .map(|p| (&p.strategy.name, &p.strategy.instances, &p.strategy.detail))
                .collect::<Vec<_>>()
        )
    };
    assert_eq!(items(&first), items(&second));
}

#[test]
fn write_upf_without_a_record_is_pwi0015() {
    let dir = tempfile::tempdir().unwrap();
    let text = [
        netlist(dir.path()),
        step(
            "write",
            "io.write_upf",
            &serde_json::json!({"path": dir.path().join("o.upf")}),
        ),
    ]
    .concat();
    let (_, r, sink) = run(&text);
    assert!(!r.ok);
    assert!(diagnostics(&sink).iter().any(|d| d.0 == "PWI0015"));
}
