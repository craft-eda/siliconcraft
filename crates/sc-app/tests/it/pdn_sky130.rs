//! The power grid on sky130: floorplan, supply nets, tap cells, the default grid plan and its
//! execution, placement and legalisation, then the grid check and the DEF round trip of the
//! special wiring (needs `SC_SKY130_HD`).
//!
//! The design is the generated mapped netlist of `common/generated.rs` (2000 cells). The checks
//! read the tables: rails on `met1` at every row boundary, straps on `met4` and `met5` at the
//! pitches and offsets of the default plan, vias stacked from `met1` to `met4` and `met4` to
//! `met5`, tap cells on every row, a clean `floorplan.pdn_check` after legalisation, and the
//! special nets of the written DEF read back equal.
#![allow(
    clippy::unwrap_used,
    clippy::too_many_lines,
    clippy::assert_is_empty,
    reason = "test code"
)]

use super::timing_driven::generated;

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::{Arc, Mutex};

use craft_api::diag::Diagnostic;
use craft_api::event::{Event, Metric, StepStatus};
use craft_cmd_base::BuildId;
use craft_core::id::{SegId, ViaId};
use craft_core::names::NameLookup;
use craft_db::{Db, Design, MasterRef, RouteKind, RouteShape, ViaRef};
use sc_app::Registry;
use sc_app::flow::Flow;
use sc_app::session::Session;
use sc_app::sink::{MemorySink, Sink};
use sc_def::Version;
use sc_io::def::{self, LoadOptions};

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
    let hd = craft_testdata::sky130_hd();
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

fn run(text: &str) -> (Session, Memory) {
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
    let events = format!("{:#?}", sink.0.lock().unwrap().events);
    assert!(r.ok, "{:?}\n{events}", r.steps);
    assert!(r.steps.iter().all(|(_, st)| *st == StepStatus::Ok));
    (s, sink)
}

fn flow_text(dir: &Path) -> String {
    let p = |n: &str| dir.join(n);
    std::fs::write(p("gen.v"), generated::verilog(2000, 7)).unwrap();
    let sclib = p("hd.sclib");
    [
        step("build", "lib.build", &lib_params(&sclib)),
        step("load", "lib.load", &serde_json::json!({"corner": "tt", "sclib": [sclib]})),
        step("netlist", "io.read_verilog", &serde_json::json!({"files": [p("gen.v")]})),
        step(
            "floorplan",
            "floorplan.init",
            &serde_json::json!({
                "utilisation": 0.5, "aspect_ratio": 1.0, "core_margin_um": 2.0,
                "site": "unithd", "io_layers_horizontal": ["met3"], "io_layers_vertical": ["met2"],
            }),
        ),
        step(
            "supply",
            "floorplan.supply_nets",
            &serde_json::json!({"nets": [
                {"name": "VPWR", "use": "power", "pins": ["VPWR", "VPB"]},
                {"name": "VGND", "use": "ground", "pins": ["VGND", "VNB"]},
            ]}),
        ),
        step(
            "taps",
            "floorplan.tapcells",
            &serde_json::json!({"tap_master": "sky130_fd_sc_hd__tapvpwrvgnd_1", "distance_um": 14.0}),
        ),
        step("plan", "floorplan.pdn_plan", &serde_json::json!({})),
        step("pdn", "floorplan.pdn", &serde_json::json!({})),
        step("global", "place.global", &serde_json::json!({"init": "center"})),
        step("legalize", "place.legalize", &serde_json::json!({"scope": "all"})),
        step("pdn_check", "floorplan.pdn_check", &serde_json::json!({"require": "clean"})),
        step("check", "place.check", &serde_json::json!({"require": "legal"})),
        step(
            "def",
            "io.write_def",
            &serde_json::json!({"out": p("pdn.def"), "def_version": "5.8"}),
        ),
    ]
    .concat()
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

/// The special segments: (net, layer, a, b, width, ext, status, shape, form) as text, sorted.
fn special_segs(d: &Design) -> Vec<String> {
    let mut out: Vec<String> = (0..d.segs.len())
        .filter(|&i| *d.segs.alive.get(i) && *d.segs.kind.get(i) == RouteKind::Special)
        .map(|i| {
            let s = d.segs.row(SegId::new(i));
            format!(
                "{} {} {:?} {:?} {} {:?} {:?} {:?} {:?} {:?}",
                d.net_name(s.net),
                s.layer.raw(),
                s.a,
                s.b,
                s.width,
                s.ext_a,
                s.ext_b,
                s.status,
                s.shape,
                s.form
            )
        })
        .collect();
    out.sort();
    out
}

/// The special vias with their definition: (net, definition, at, orient, status, shape).
fn special_vias(d: &Design) -> Vec<String> {
    let mut out: Vec<String> = (0..d.vias.len())
        .filter(|&i| *d.vias.alive.get(i) && *d.vias.kind.get(i) == RouteKind::Special)
        .map(|i| {
            let v = d.vias.row(ViaId::new(i));
            let ViaRef::Design(def) = v.via else {
                panic!("a library via in the grid")
            };
            let row = d.via_defs.row(def);
            let p = row.params.unwrap();
            format!(
                "{} {} {:?} {:?} {:?} {:?} rule {} cut {:?} sp {:?} enc {:?} {:?} rc {}x{} layers {} {} {}",
                d.net_name(v.net),
                d.name(row.name),
                v.at,
                v.orient,
                v.status,
                v.shape,
                d.name(p.rule),
                p.cut_size,
                p.cut_spacing,
                p.enc_bottom,
                p.enc_top,
                p.rows,
                p.cols,
                row.bottom.raw(),
                row.cut.raw(),
                row.top.raw()
            )
        })
        .collect();
    out.sort();
    out
}

fn reload(d: &Design, text: &str) -> Db {
    let (mut parsed, _) = sc_def::read(text.as_bytes(), "pdn.def").unwrap();
    let mut db = Db::new();
    let mut txn = db.begin();
    txn.set_libs((*d.libs.clone().unwrap()).clone()).unwrap();
    def::load(
        &mut parsed,
        LoadOptions {
            require_placed: true,
            file_nets_win: false,
            skip_unknown_site_rows: false,
            scratch: None,
        },
        &mut txn,
    )
    .unwrap();
    let _ = txn.commit("def");
    db
}

#[test]
fn sky130_grid_is_connected_and_round_trips_through_def() {
    let dir = tempfile::tempdir().unwrap();
    let (s, sink) = run(&flow_text(dir.path()));
    let snap = s.db().snapshot();
    let d = &snap.design;
    let libs = d.libs.as_deref().unwrap();
    let layer = |n: &str| libs.layer(n).unwrap().raw();
    let (met1, met4, met5) = (layer("met1"), layer("met4"), layer("met5"));

    // Rails: one per row boundary, 0.48 um wide, at multiples of the row height from the core.
    let rows: Vec<i32> = (0..d.rows.len())
        .filter(|&i| *d.rows.alive.get(i))
        .map(|i| d.rows.origin.get(i).y)
        .collect();
    let (y0, n_rows) = (*rows.iter().min().unwrap(), rows.len());
    let mut rail_y: BTreeMap<i32, String> = BTreeMap::new();
    let mut straps: BTreeMap<(u32, String), Vec<i32>> = BTreeMap::new();
    for i in 0..d.segs.len() {
        let seg = d.segs.row(SegId::new(i));
        let net = d.net_name(seg.net).into_owned();
        if seg.layer.raw() == met1 {
            assert_eq!((seg.width, seg.shape), (480, RouteShape::FollowPin));
            rail_y.insert(seg.a.y, net);
        } else {
            assert_eq!((seg.width, seg.shape), (1600, RouteShape::Stripe));
            let c = if seg.layer.raw() == met4 {
                seg.a.x
            } else {
                seg.a.y
            };
            straps.entry((seg.layer.raw(), net)).or_default().push(c);
        }
    }
    assert_eq!(rail_y.len(), n_rows + 1);
    for (k, (y, net)) in rail_y.iter().enumerate() {
        assert_eq!(*y, y0 + i32::try_from(k).unwrap() * 2720);
        assert_eq!(net, if k % 2 == 0 { "VGND" } else { "VPWR" });
    }
    // Straps: VPWR at the offset plus whole pitches from the core edge, VGND half a pitch on.
    let core_x0 = (0..d.rows.len())
        .map(|i| d.rows.origin.get(i).x)
        .min()
        .unwrap();
    for ((l, net), cs) in &straps {
        let (pitch, offset, base) = if *l == met4 {
            (27_140, 13_570, core_x0)
        } else {
            (27_200, 13_600, y0)
        };
        let shift = if net == "VPWR" { 0 } else { pitch / 2 };
        assert!(!cs.is_empty());
        for (k, c) in cs.iter().enumerate() {
            assert_eq!(
                *c,
                base + offset + shift + i32::try_from(k).unwrap() * pitch,
                "{net} on {l}"
            );
        }
    }
    assert!(straps.contains_key(&(met5, "VGND".to_owned())));

    // Vias: stacks met1-met2-met3-met4 at rail crossings and met4-met5 at strap crossings.
    let mut pairs: BTreeMap<(u32, u32), u64> = BTreeMap::new();
    for i in 0..d.vias.len() {
        let ViaRef::Design(def) = *d.vias.via.get(i) else {
            panic!()
        };
        *pairs
            .entry((
                d.via_defs.bottom.get(def.raw()).raw(),
                d.via_defs.top.get(def.raw()).raw(),
            ))
            .or_default() += 1;
    }
    let (met2, met3) = (layer("met2"), layer("met3"));
    assert_eq!(
        pairs.keys().copied().collect::<Vec<_>>(),
        [(met1, met2), (met2, met3), (met3, met4), (met4, met5)]
    );
    assert_eq!(pairs[&(met1, met2)], pairs[&(met3, met4)]);

    // Tap cells on every row.
    let tap = libs.cell("sky130_fd_sc_hd__tapvpwrvgnd_1").unwrap();
    let taps = (0..d.insts.len())
        .filter(|&i| *d.insts.master.get(i) == MasterRef::LibCell(tap))
        .count();
    assert!(taps >= n_rows, "{taps} taps on {n_rows} rows");
    assert_eq!(
        metric(&sink, "pdn_check", "floorplan.pdn_check.unreached_pins"),
        0.0
    );
    assert_eq!(
        metric(&sink, "pdn_check", "floorplan.pdn_check.missing_vias"),
        0.0
    );
    assert_eq!(
        metric(&sink, "pdn_check", "floorplan.pdn_check.floating_shapes"),
        0.0
    );
    println!(
        "rows {n_rows}, rails {}, straps {}, vias {:?}, taps {taps}",
        rail_y.len(),
        straps.values().map(Vec::len).sum::<usize>(),
        pairs
    );

    // The DEF of `io.write_def`: the supply nets with the PG pins of the cells and their use,
    // then their wiring.
    let text = std::fs::read_to_string(dir.path().join("pdn.def")).unwrap();
    assert!(
        text.contains(
            "\n - VPWR ( * VPB ) ( * VPWR ) + USE POWER\n   + FIXED met1 480 + SHAPE FOLLOWPIN "
        ),
        "{}",
        &text[text.find("SPECIALNETS").unwrap()..][..300]
    );
    assert!(
        text.contains(
            "\n - VGND ( * VGND ) ( * VNB ) + USE GROUND\n   + FIXED met1 480 + SHAPE FOLLOWPIN "
        ),
        "{}",
        &text[text.find("SPECIALNETS").unwrap()..][..300]
    );
    assert_eq!(
        text,
        def::write_with(d, Version::V5_8, &supplies(d), None)
            .unwrap()
            .text
    );

    // The DEF round trip: the special nets read back equal, and the second text is the first
    // (the supply nets are not read back, so the second write is given them again).
    let back = reload(d, &text);
    let bsnap = back.snapshot();
    assert_eq!(special_segs(&bsnap.design), special_segs(d));
    assert_eq!(special_vias(&bsnap.design), special_vias(d));
    let again = def::write_with(&bsnap.design, Version::V5_8, &supplies(&bsnap.design), None)
        .unwrap()
        .text;
    assert_eq!(again, text);
}

/// The sky130 supply nets of `d` by name, with their pins, as the flow declares them.
fn supplies(d: &Design) -> Vec<def::SupplyNet> {
    let net = |name: &str| {
        (0..d.nets.len())
            .find(|&i| *d.nets.alive.get(i) && d.net_name(i) == name)
            .map(craft_core::id::NetId::new)
            .unwrap()
    };
    vec![
        def::SupplyNet {
            net: net("VPWR"),
            use_: def::SupplyUse::Power,
            pins: vec!["VPB".into(), "VPWR".into()],
        },
        def::SupplyNet {
            net: net("VGND"),
            use_: def::SupplyUse::Ground,
            pins: vec!["VGND".into(), "VNB".into()],
        },
    ]
}
