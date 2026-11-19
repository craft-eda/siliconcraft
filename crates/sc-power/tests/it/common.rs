//! Shared helpers of the integration tests: the sky130 library set (needs `SC_SKY130_HD`) and a
//! timer on a Verilog netlist with SDC text.
#![allow(
    dead_code,
    clippy::unwrap_used,
    reason = "test code; each test uses part of it"
)]

use std::collections::BTreeMap;
use std::sync::{Arc, OnceLock};

use sc_core::id::NetId;
use sc_db::{Db, LibSet, LoadedLib, Snapshot};
use sc_kernel::Job;
use sc_libbuild::{LibInputs, SourceFile, build};
use sc_power::{Activities, Activity, ActivitySource, PowerKnobs, propagate};
use sc_timing::{Timer, TimingKnobs, WireKnobs};

fn file(path: &std::path::Path) -> SourceFile {
    SourceFile {
        bytes: std::fs::read(path).unwrap(),
        path: path.display().to_string(),
    }
}

/// The `sky130_fd_sc_hd` library set at the `tt_025C_1v80` corner, with the text of the Liberty
/// file changed by `edit`.
pub fn sky130_edited(edit: &dyn Fn(String) -> String) -> LibSet {
    let dir = sc_testdata::sky130_hd();
    let mut cells: Vec<_> = std::fs::read_dir(dir.join("cells"))
        .unwrap()
        .map(|e| e.unwrap().path())
        .filter(|p| p.extension().is_some_and(|e| e == "lef"))
        .collect();
    cells.sort();
    let mut liberty = file(&dir.join("sky130_fd_sc_hd__tt_025C_1v80.lib"));
    liberty.bytes = edit(String::from_utf8(liberty.bytes).unwrap()).into_bytes();
    let inputs = LibInputs {
        liberty,
        tech_lef: file(&dir.join("sky130_fd_sc_hd__nom.tlef")),
        cell_lefs: cells.iter().map(|p| file(p)).collect(),
    };
    let built = build(&inputs, "test").unwrap();
    let lib = LoadedLib {
        path: "sky130".to_owned(),
        digest: [0; 32],
        library: Arc::new(built.library),
    };
    LibSet::from_libraries("tt", vec![lib]).unwrap()
}

/// The unchanged library set, built once.
pub fn sky130() -> &'static LibSet {
    static S: OnceLock<LibSet> = OnceLock::new();
    S.get_or_init(|| sky130_edited(&|t| t))
}

/// A snapshot of the Verilog `v` (top module `top`) with the constraints `sdc`, on `libs`.
pub fn design_on(libs: &LibSet, v: &str, sdc: &str) -> Snapshot {
    let (netlist, _) = sc_verilog::read::read(v.as_bytes(), "t.v").unwrap();
    let mut db = Db::new();
    let mut t = db.begin();
    t.set_libs(libs.clone()).unwrap();
    sc_io::verilog::load(&[netlist], Some("top"), &mut t).unwrap();
    let cmds = sc_io::sdc::read(sdc.as_bytes(), "t.sdc").unwrap().0;
    t.add_constraints("t.sdc", "default", cmds).unwrap();
    let _ = t.commit("t");
    db.snapshot()
}

/// A snapshot on the unchanged library.
pub fn design(v: &str, sdc: &str) -> Snapshot {
    design_on(sky130(), v, sdc)
}

/// A timer on `snap`.
pub fn timer(snap: &Snapshot) -> Timer {
    let job = Job::new(None);
    Timer::new(snap, &TimingKnobs::default(), &WireKnobs::default(), &job)
        .unwrap()
        .0
}

/// The design net with this name.
pub fn net(snap: &Snapshot, name: &str) -> NetId {
    let d = &snap.design;
    (0..d.nets.len())
        .find(|&i| &**d.names.get(d.nets.name.get(i).raw()) == name)
        .map_or_else(|| panic!("no net {name}"), NetId::new)
}

/// The activities of a design with the default knobs and the user values `user` by net name.
pub fn run(
    snap: &Snapshot,
    user: &[(&str, f64, f64)],
) -> (Activities, Vec<sc_api::diag::Diagnostic>) {
    let t = timer(snap);
    let user: BTreeMap<NetId, Activity> = user
        .iter()
        .map(|&(n, density, prob)| {
            (
                net(snap, n),
                Activity {
                    density,
                    prob,
                    source: ActivitySource::User,
                },
            )
        })
        .collect();
    propagate(&t, snap, &PowerKnobs::default(), &user, &Job::new(None)).unwrap()
}

/// The activity of the net `name`.
pub fn act(snap: &Snapshot, a: &Activities, name: &str) -> Activity {
    *a.get(net(snap, name))
        .unwrap_or_else(|| panic!("{name} is not in the graph"))
}

/// The clock constraint of every design here: a 10 ns clock on port `clk`.
pub const SDC: &str = "create_clock -name clk -period 10 [get_ports clk]\n";
