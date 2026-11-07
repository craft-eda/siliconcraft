//! The floorplan on the two kits with the kit data of `bench/reference/synth.toml`, checked by
//! `route.check` (needs `SC_SKY130_HD` and `SC_ASAP7`).
//!
//! The pin shapes meet the area of their layers: `route.check` with `scope = "all"` finds no
//! `DRC0008` on an I/O pin, and the pins have the sizes worked out by hand from the `AREA` of
//! each layer.
#![allow(clippy::unwrap_used, reason = "test code")]

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use sc_api::diag::Diagnostic;
use sc_api::event::{Event, Metric};
use sc_app::flow::Flow;
use sc_app::session::Session;
use sc_app::sink::{MemorySink, Sink};
use sc_app::{BuildId, Registry};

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

pub(crate) fn step(path: &str, command: &str, params: &serde_json::Value) -> String {
    let params = toml::Value::try_from(params).unwrap();
    format!("[[step]]\npath = \"{path}\"\ncommand = \"{command}\"\nparams = {params}\n")
}

pub(crate) fn run(text: &str) -> Session {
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
    let events = format!("{:#?}", sink.0.lock().unwrap().events);
    assert!(r.ok, "{:?}\n{events}", r.steps);
    s
}

/// The kit data of `bench/reference/synth.toml`: `library.sky130_hd` or `kit.asap7`.
pub(crate) fn kit_data(sky130: bool) -> toml::Value {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../bench/reference/synth.toml");
    let v: toml::Value = toml::from_str(&std::fs::read_to_string(path).unwrap()).unwrap();
    if sky130 {
        v["library"]["sky130_hd"].clone()
    } else {
        v["kit"]["asap7"].clone()
    }
}

fn sky130_lib(out: &Path) -> serde_json::Value {
    let hd = sc_io::testdata::sky130_hd();
    let mut cells: Vec<PathBuf> = std::fs::read_dir(hd.join("cells"))
        .unwrap()
        .map(|e| e.unwrap().path())
        .filter(|p| p.extension().is_some_and(|e| e == "lef"))
        .collect();
    cells.sort();
    serde_json::json!({
        "liberty": hd.join("sky130_fd_sc_hd__tt_025C_1v80.lib"),
        "tech_lef": hd.join("sky130_fd_sc_hd__nom.tlef"),
        "cell_lefs": cells,
        "out": out,
    })
}

fn asap7_lib(out: &Path) -> serde_json::Value {
    let a = sc_io::testdata::asap7();
    serde_json::json!({
        "liberty": a.join("asap7sc7p5t_INVBUF_RVT_TT_nldm_220122.lib"),
        "tech_lef": a.join("asap7_tech_1x_201209.lef"),
        "cell_lefs": [a.join("asap7sc7p5t_28_R_1x_220121a.lef")],
        "out": out,
    })
}

/// A chain of `n` inverters between `ports` input and output ports each.
pub(crate) fn inverters(cell: &str, input: &str, output: &str, n: usize, ports: usize) -> String {
    let mut t = String::from("module top (");
    for i in 0..ports {
        let _ = write!(t, "a{i}, y{i}, ");
    }
    t.truncate(t.len() - 2);
    t.push_str(");\n");
    for i in 0..ports {
        let _ = writeln!(t, "  input a{i};\n  output y{i};");
    }
    for k in 0..n {
        let from = if k < ports {
            format!("a{k}")
        } else {
            format!("n{}", k - ports)
        };
        let to = if k + ports >= n {
            format!("y{}", k + ports - n)
        } else {
            format!("n{k}")
        };
        let _ = writeln!(t, "  {cell} u{k} (.{input}({from}), .{output}({to}));");
    }
    t.push_str("endmodule\n");
    t
}

/// The steps up to the floorplan of a design of `n` inverters on the kit, with the pins of the
/// kit layers spread over the die edge.
pub(crate) fn floorplan_flow(dir: &Path, sky130: bool, n: usize, ports: usize) -> String {
    let kit = kit_data(sky130);
    let sclib = dir.join("kit.sclib");
    let netlist = dir.join("top.v");
    let (lib, cell, input, output) = if sky130 {
        (sky130_lib(&sclib), "sky130_fd_sc_hd__inv_1", "A", "Y")
    } else {
        (asap7_lib(&sclib), "INVx1_ASAP7_75t_R", "A", "Y")
    };
    std::fs::write(&netlist, inverters(cell, input, output, n, ports)).unwrap();
    let mut floorplan = serde_json::json!({
        "utilisation": 0.5,
        "aspect_ratio": 1.0,
        "core_margin_um": 2.0,
        "site": kit["site"].as_str().unwrap(),
        "io_layers_horizontal": kit["io_layers_horizontal"].clone(),
        "io_layers_vertical": kit["io_layers_vertical"].clone(),
        "pins": "even",
    });
    if let Some(t) = kit.get("tracks") {
        floorplan["tracks"] = serde_json::to_value(t).unwrap();
    }
    [
        step("build", "lib.build", &lib),
        step(
            "load",
            "lib.load",
            &serde_json::json!({"corner": "tt", "sclib": [sclib]}),
        ),
        step(
            "netlist",
            "io.read_verilog",
            &serde_json::json!({"files": [netlist]}),
        ),
        step("floorplan", "floorplan.init", &floorplan),
    ]
    .concat()
}

/// The violations of a `route.check` report file: code, layer and rectangle.
pub(crate) fn violations(path: &Path) -> Vec<(String, String, [i32; 4])> {
    std::fs::read_to_string(path)
        .unwrap()
        .lines()
        .skip(1)
        .map(|l| {
            let f: Vec<&str> = l.split('\t').collect();
            let c = |i: usize| f[i].parse::<i32>().unwrap();
            (f[0].to_owned(), f[2].to_owned(), [c(3), c(4), c(5), c(6)])
        })
        .collect()
}

/// The pin shapes of the design as (layer, width along the edge, depth into the die) counts: a
/// pin on the bottom or top edge is as wide as its shape along x.
fn pin_sizes(s: &Session) -> BTreeMap<(String, i32, i32), usize> {
    let snap = s.db().snapshot();
    let d = &snap.design;
    let libs = d.libs.as_deref().unwrap();
    let die = d.die.unwrap();
    let t = &d.io_pins;
    let mut out = BTreeMap::new();
    for i in 0..t.len() {
        if !*t.alive.get(i) {
            continue;
        }
        let at = *t.at.get(i);
        let shape = *t.shape.get(i);
        let layer = t
            .layer_of(sc_core::id::IoPinId::new(i))
            .map(|l| libs.layers()[l.index()].name.clone())
            .unwrap();
        let along_x = at.y == die.lo.y || at.y == die.hi.y;
        let (w, h) = (
            i32::try_from(shape.width()).unwrap(),
            i32::try_from(shape.height()).unwrap(),
        );
        let size = if along_x { (w, h) } else { (h, w) };
        *out.entry((layer, size.0, size.1)).or_insert(0) += 1;
    }
    out
}

fn check_pins(sky130: bool, want: &[(&str, i32, i32)]) {
    let dir = tempfile::tempdir().unwrap();
    let out = dir.path().join("all.tsv");
    let text = floorplan_flow(dir.path(), sky130, 2000, 100)
        + &step(
            "check",
            "route.check",
            &serde_json::json!({"require": "report", "scope": "all", "violations_out": out}),
        );
    let s = run(&text);
    let sizes = pin_sizes(&s);
    let mut got: Vec<(&str, i32, i32)> =
        sizes.keys().map(|(l, w, d)| (l.as_str(), *w, *d)).collect();
    got.sort_unstable();
    let mut want = want.to_vec();
    want.sort_unstable();
    assert_eq!(got, want, "{sizes:?}");
    let v = violations(&out);
    let area: Vec<_> = v.iter().filter(|x| x.0 == "DRC0008").collect();
    assert!(area.is_empty(), "{area:?}");
}

#[test]
fn sky130_pins_meet_the_area_of_their_layers() {
    // `met2` 0.0676 um2 by 140: 482.9, up to 483, up to the grid of 5, 485; `met3` and `met4`
    // 0.24 um2 by 300: 800.
    check_pins(
        true,
        &[("met2", 140, 485), ("met3", 300, 800), ("met4", 300, 800)],
    );
}

#[test]
fn asap7_pins_meet_the_area_of_their_layers() {
    // `M4` and `M5` 0.002 um2 by 24: 83.3, up to 84; `M7` 0.0021875 um2 is checked by the
    // rule of `route.check`: 32 by 69.
    check_pins(false, &[("M4", 24, 84), ("M5", 24, 84), ("M7", 32, 69)]);
}
