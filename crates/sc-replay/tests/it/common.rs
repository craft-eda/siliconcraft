//! Shared helpers: the sky130 library set, a design from Verilog and a trace from per-cycle
//! values.
#![allow(
    dead_code,
    clippy::unwrap_used,
    reason = "test code; each test uses part of it"
)]

use std::fmt::Write as _;
use std::sync::{Arc, OnceLock};

use craft_db::{Db, LibSet, LoadedLib, Snapshot};
use craft_wave::Wave;
use sc_libbuild::{LibInputs, SourceFile, build};
use sc_replay::{NetCount, Netlist, Params, Replay, replay};

fn file(path: &std::path::Path) -> SourceFile {
    SourceFile {
        bytes: std::fs::read(path).unwrap(),
        path: path.display().to_string(),
    }
}

/// The `sky130_fd_sc_hd` library set at the `tt_025C_1v80` corner, built once.
pub fn sky130() -> &'static LibSet {
    static S: OnceLock<LibSet> = OnceLock::new();
    S.get_or_init(|| {
        let dir = craft_testdata::sky130_hd();
        let mut cells: Vec<_> = std::fs::read_dir(dir.join("cells"))
            .unwrap()
            .map(|e| e.unwrap().path())
            .filter(|p| p.extension().is_some_and(|e| e == "lef"))
            .collect();
        cells.sort();
        let inputs = LibInputs {
            liberty: file(&dir.join("sky130_fd_sc_hd__tt_025C_1v80.lib")),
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
    })
}

/// A snapshot of the Verilog `v` (top module `top`) on the sky130 library.
pub fn design(v: &str) -> Snapshot {
    design_on(v, sky130())
}

/// The sky130 library set with `edit` applied to its library (a cell with its function removed or
/// rewritten).
pub fn edited_lib(edit: impl FnOnce(&mut craft_db::library::Library)) -> LibSet {
    let base = sky130();
    let mut lib = (*base.libs[0].library).clone();
    edit(&mut lib);
    let loaded = LoadedLib {
        path: "edited".to_owned(),
        digest: [1; 32],
        library: Arc::new(lib),
    };
    LibSet::from_libraries("tt", vec![loaded]).unwrap()
}

/// A snapshot of the Verilog `v` (top module `top`) on `libs`.
pub fn design_on(v: &str, libs: &LibSet) -> Snapshot {
    let (netlist, _) = craft_verilog::read::read(v.as_bytes(), "t.v").unwrap();
    let mut db = Db::new();
    let mut t = db.begin();
    t.set_libs(libs.clone()).unwrap();
    sc_io::verilog::load(&[netlist], Some("top"), &mut t).unwrap();
    let _ = t.commit("t");
    db.snapshot()
}

/// A VCD of the scope `tb/dut`: the clock `clk` rises at `10 k + 5` and every signal holds its
/// value of cycle `k` from `10 k + 2`, so the sample of cycle `k` is `values[k]`.
pub fn vcd(signals: &[(&str, &[u8])]) -> String {
    let n = signals.iter().map(|s| s.1.len()).max().unwrap_or(0);
    let mut s =
        String::from("$timescale 1ns $end\n$scope module tb $end\n$scope module dut $end\n");
    s.push_str("$var wire 1 ! clk $end\n");
    for (i, (name, _)) in signals.iter().enumerate() {
        let id = char::from(34 + u8::try_from(i).unwrap());
        writeln!(s, "$var wire 1 {id} {name} $end").unwrap();
    }
    s.push_str("$upscope $end\n$upscope $end\n$enddefinitions $end\n#0\n0!\n");
    for k in 0..n {
        writeln!(s, "#{}", 10 * k + 2).unwrap();
        for (i, (_, v)) in signals.iter().enumerate() {
            let id = char::from(34 + u8::try_from(i).unwrap());
            // 2 is an unknown value.
            let c = match v.get(k).copied().unwrap_or(0) {
                0 => '0',
                2 => 'x',
                _ => '1',
            };
            writeln!(s, "{c}{id}").unwrap();
        }
        writeln!(s, "#{}\n1!\n#{}\n0!", 10 * k + 5, 10 * k + 8).unwrap();
    }
    writeln!(s, "#{}", 10 * n + 9).unwrap();
    s
}

pub fn run(snap: &Snapshot, vcd: &str, words: Option<usize>) -> Replay {
    run_with(snap, vcd, |p| p.words = words).unwrap()
}

/// A replay with the parameters set by `set`, the error when it fails.
pub fn run_with(
    snap: &Snapshot,
    vcd: &str,
    set: impl FnOnce(&mut Params<'_>),
) -> Result<Replay, craft_api::diag::Diagnostic> {
    let wave = Wave::from_vcd_bytes(vcd.as_bytes()).unwrap();
    let mut p = Params::new("tb/dut", "clk");
    set(&mut p);
    let nl = Netlist::new(&snap.design)?;
    replay(&nl, &wave, &p)
}

/// The diagnostics of a replay, as `(code, message)`.
pub fn diags(snap: &Snapshot, r: &Replay) -> Vec<(String, String)> {
    let nl = Netlist::new(&snap.design).unwrap();
    r.diagnostics(&nl)
        .into_iter()
        .map(|d| (d.code().as_str().to_owned(), d.message))
        .collect()
}

/// The message of the diagnostic with `code`.
pub fn message(d: &[(String, String)], code: &str) -> String {
    d.iter()
        .find(|(c, _)| c == code)
        .unwrap_or_else(|| {
            panic!(
                "no {code} in {:?}",
                d.iter().map(|x| &x.0).collect::<Vec<_>>()
            )
        })
        .1
        .clone()
}

/// The counts of the net called `name`, `None` when it is not simulated.
pub fn net(snap: &Snapshot, r: &Replay, name: &str) -> Option<NetCount> {
    let nl = Netlist::new(&snap.design).unwrap();
    let n = (0..nl.nets.len())
        .find(|&n| nl.net_name(n) == name)
        .unwrap_or_else(|| panic!("no net {name}"));
    r.net(n)
}

/// A pool of `n` threads: the work runs in it.
pub fn at<T: Send>(n: usize, f: impl FnOnce() -> T + Send) -> T {
    rayon::ThreadPoolBuilder::new()
        .num_threads(n)
        .build()
        .unwrap()
        .install(f)
}
