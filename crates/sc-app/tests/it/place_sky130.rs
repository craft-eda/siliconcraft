//! The placement flow on a small sky130 netlist: floorplan, global placement, legalisation,
//! detailed placement and the legality check, on rows that alternate `N` and `FS`, with the
//! wirelength measured on the pin shapes of the LEF masters (needs `SC_SKY130_HD`).
//!
//! The checks of the result are written here from the database tables, not taken from
//! `sc-place`: every cell is placed, whole sites inside the core, in the orientation of its
//! row, with no overlap, and the HPWL of `place.check` equals the one computed here from the
//! centres of the LEF pin shapes in the cell's orientation.
#![allow(
    clippy::unwrap_used,
    clippy::many_single_char_names,
    reason = "test code; coordinates"
)]

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::{Arc, Mutex};

use craft_api::diag::Diagnostic;
use craft_api::event::{Event, Metric, StepStatus};
use craft_cmd_base::BuildId;
use craft_core::geom::Orient;
use craft_db::{MasterRef, PlaceStatus};
use sc_app::Registry;
use sc_app::flow::Flow;
use sc_app::session::Session;
use sc_app::sink::{MemorySink, Sink};

/// A sink that keeps the events and metrics for the assertions.
#[derive(Clone, Default)]
pub(super) struct Memory(pub(super) Arc<Mutex<MemorySink>>);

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

pub(super) fn step(path: &str, command: &str, params: &serde_json::Value) -> String {
    let params = toml::Value::try_from(params).unwrap();
    format!("[[step]]\npath = \"{path}\"\ncommand = \"{command}\"\nparams = {params}\n")
}

pub(super) fn lib_params(out: &Path) -> serde_json::Value {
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

/// Runs the flow in a fresh session; the session and the sink are returned.
pub(super) fn run(text: &str) -> (Session, Memory) {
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
    assert!(r.ok, "{:?}\n{:#?}", r.steps, sink.0.lock().unwrap().events);
    assert!(r.steps.iter().all(|(_, st)| *st == StepStatus::Ok));
    (s, sink)
}

pub(super) fn flow_text(dir: &Path) -> String {
    let p = |n: &str| dir.join(n);
    std::fs::write(p("flat.v"), craft_testdata::SKY130_FLAT_V).unwrap();
    let sclib = p("hd.sclib");
    [
        step("build", "lib.build", &lib_params(&sclib)),
        step(
            "load",
            "lib.load",
            &serde_json::json!({"corner": "tt", "sclib": [sclib]}),
        ),
        step(
            "netlist",
            "io.read_verilog",
            &serde_json::json!({"files": [p("flat.v")]}),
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
        step("detailed", "place.detailed", &serde_json::json!({})),
        step(
            "check",
            "place.check",
            &serde_json::json!({"require": "legal"}),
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

/// Twice the HPWL in DBU from the database: instance pins at the centre of the LEF pin shapes
/// in the orientation of the instance (north or flipped south here), I/O pins at the centre
/// of their shape.
fn hpwl2(s: &Session) -> i64 {
    let snap = s.db().snapshot();
    let d = &snap.design;
    let libs = d.libs.as_deref().unwrap();
    let mut nets: BTreeMap<u32, Vec<[i64; 2]>> = BTreeMap::new();
    for p in 0..d.pins.len() {
        if !*d.pins.alive.get(p) {
            continue;
        }
        let inst = *d.pins.inst.get(p);
        let Some(net) = *d.pins.net.get(p) else {
            continue;
        };
        let i = inst.raw();
        let MasterRef::LibCell(cell) = *d.insts.master.get(i) else {
            panic!("instance {i} is not a library cell");
        };
        let m = libs.master(cell);
        let name = d.names.get(d.pins.port.get(p).raw());
        let pin = m.pins.iter().find(|mp| mp.name == **name).unwrap();
        let rects = pin.shapes.iter().map(|s| s.rect);
        let (mut lx, mut ly, mut hx, mut hy) = (i64::MAX, i64::MAX, i64::MIN, i64::MIN);
        for r in rects {
            lx = lx.min(i64::from(r.lo.x));
            ly = ly.min(i64::from(r.lo.y));
            hx = hx.max(i64::from(r.hi.x));
            hy = hy.max(i64::from(r.hi.y));
        }
        let (cx2, cy2) = (lx + hx, ly + hy);
        let h2 = 2 * i64::from(m.size.y);
        let (ox2, oy2) = match *d.insts.orient.get(i) {
            Orient::N => (cx2, cy2),
            Orient::FS => (cx2, h2 - cy2),
            o => panic!("orientation {o:?} cannot come from this flow"),
        };
        nets.entry(net.raw()).or_default().push([
            2 * i64::from(*d.insts.x.get(i)) + ox2,
            2 * i64::from(*d.insts.y.get(i)) + oy2,
        ]);
    }
    for io in 0..d.io_pins.len() {
        if !*d.io_pins.alive.get(io) || *d.io_pins.status.get(io) == PlaceStatus::Unplaced {
            continue;
        }
        let port = *d.io_pins.port.get(io);
        let Some(net) = d.ports.net_of(port) else {
            continue;
        };
        // The shape is measured from the pin's own position.
        let r = *d.io_pins.shape.get(io);
        let at = *d.io_pins.at.get(io);
        nets.entry(net.raw()).or_default().push([
            2 * i64::from(at.x) + i64::from(r.lo.x) + i64::from(r.hi.x),
            2 * i64::from(at.y) + i64::from(r.lo.y) + i64::from(r.hi.y),
        ]);
    }
    nets.values()
        .filter(|pts| pts.len() >= 2)
        .map(|pts| {
            let span = |k: usize| {
                pts.iter().map(|p| p[k]).max().unwrap() - pts.iter().map(|p| p[k]).min().unwrap()
            };
            span(0) + span(1)
        })
        .sum()
}

#[test]
fn sky130_end_to_end_is_legal() {
    let dir = tempfile::tempdir().unwrap();
    let (s, sink) = run(&flow_text(dir.path()));
    let snap = s.db().snapshot();
    let d = &snap.design;
    let libs = d.libs.as_deref().unwrap();

    // Rows: alternate N and FS from the bottom, one site width of 460 DBU, row height 2720.
    let rows: Vec<u32> = (0..d.rows.len())
        .filter(|&i| *d.rows.alive.get(i))
        .collect();
    assert!(rows.len() >= 2, "{} rows", rows.len());
    for (k, &r) in rows.iter().enumerate() {
        let want = if k % 2 == 0 { Orient::N } else { Orient::FS };
        assert_eq!(*d.rows.orient.get(r), want, "row {k}");
    }

    // Cells: the 20 instances of the netlist, all placed, on a row, in its orientation, on
    // whole sites, and no two overlap.
    let insts: Vec<u32> = (0..d.insts.len())
        .filter(|&i| d.insts.is_alive(craft_core::id::InstId::new(i)))
        .collect();
    assert_eq!(insts.len(), 20);
    let mut by_row: BTreeMap<u32, Vec<(i32, i32)>> = BTreeMap::new();
    let mut moved = 0;
    let mut fs_cells = 0;
    for &i in &insts {
        assert_eq!(*d.insts.status.get(i), PlaceStatus::Placed);
        let MasterRef::LibCell(cell) = *d.insts.master.get(i) else {
            panic!("not a library cell");
        };
        let m = libs.master(cell);
        assert_eq!(m.size.y, 2720, "every cell is one row high");
        let (x, y) = (*d.insts.x.get(i), *d.insts.y.get(i));
        let row = rows
            .iter()
            .copied()
            .find(|&r| d.rows.origin.get(r).y == y)
            .unwrap_or_else(|| panic!("instance {i} at y {y} is on no row"));
        assert_eq!(*d.insts.orient.get(i), *d.rows.orient.get(row));
        let origin = d.rows.origin.get(row).x;
        let sites = d.rows.count.get(row);
        assert_eq!(
            (x - origin) % 460,
            0,
            "instance {i} at x {x} is off the site grid"
        );
        assert!(x >= origin && x + m.size.x <= origin + 460 * i32::try_from(*sites).unwrap());
        by_row.entry(row).or_default().push((x, x + m.size.x));
        if *d.insts.orient.get(i) == Orient::FS {
            fs_cells += 1;
        }
        if x != origin {
            moved += 1;
        }
    }
    assert!(
        moved >= insts.len() / 2,
        "only {moved} of {} cells left their row origin",
        insts.len()
    );
    assert!(
        fs_cells >= 1,
        "no cell on an FS row: the mirrored pin branch is not exercised"
    );
    for (row, spans) in &mut by_row {
        spans.sort_unstable();
        for w in spans.windows(2) {
            assert!(w[0].1 <= w[1].0, "overlap on row {row}: {w:?}");
        }
    }

    // The check ran with `require: legal` (a violation would have failed the flow); its HPWL
    // is the one computed here from the LEF pin shapes.
    let ours = metric(&sink, "check", "place.hpwl.dbu");
    // Twice the HPWL: a pin centre can sit on a half DBU, so the total can end in a half.
    let theirs = hpwl2(&s);
    #[allow(clippy::cast_precision_loss, reason = "a small total")]
    let theirs = theirs as f64 / 2.0;
    assert!(ours > 0.0);
    assert!(
        (ours - theirs).abs() < 1e-9,
        "place.check {ours}, here {theirs}"
    );
    // Detailed placement never lengthens the wires of the legalised placement.
    let lg = metric(&sink, "legalize", "place.hpwl.dbu");
    let dp = metric(&sink, "detailed", "place.hpwl.dbu");
    assert!(dp <= lg, "legalised {lg}, detailed {dp}");
    assert!((dp - ours).abs() < 1e-9);
}
