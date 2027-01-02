//! `lib.io_cells` on the sky130 `sky130_ef_io` and the IHP sg13g2 I/O libraries (needs
//! `SC_SKY130_IO`, `SC_IHP_IO` and `SC_SKY130_HD`).
//!
//! Two golden files per library in `tests/golden/`: `*.txt` has one line for each I/O cell, and
//! `*.json` the whole output for one cell of each role and of each ambiguous kind. **They were
//! recorded from the command**, so they say that nothing changed. To record them again after a
//! meant change, run the test with `SC_BLESS=1`.
#![allow(clippy::unwrap_used, reason = "test code")]

use std::fmt::Write as _;
use std::path::{Path, PathBuf};

use craft_api::diag::Diagnostic;
use craft_api::knob::Knobs;
use craft_db::Db;
use craft_kernel::Ctx;
use sc_libbuild::LibFitKnobs;
use serde_json::{Value, json};

use crate::manifest_dir;

fn standard() -> sc_app::Registry {
    sc_app::Registry::standard(&craft_cmd_base::BuildId::from_parts("0.0.0", None, false)).unwrap()
}

fn ctx() -> Ctx {
    let mut ctx = Ctx::new(Db::new());
    for d in LibFitKnobs::defs() {
        ctx.env.knobs.insert(d.name, d.default);
    }
    ctx
}

fn run(reg: &sc_app::Registry, id: &str, ctx: &mut Ctx, p: Value) -> Result<Value, Diagnostic> {
    reg.command(id).unwrap().run_json(ctx, p)
}

fn files(dir: &Path, prefix: &str, ext: &str) -> Vec<String> {
    let mut v: Vec<String> = std::fs::read_dir(dir)
        .unwrap()
        .map(|e| e.unwrap().path())
        .filter(|p| {
            let n = p.file_name().unwrap().to_string_lossy();
            n.starts_with(prefix) && n.ends_with(ext)
        })
        .map(|p| p.display().to_string())
        .collect();
    v.sort();
    v
}

/// Builds the library, loads it and returns the context.
fn loaded(liberty: &[String], tech: &Path, lefs: &[String]) -> (Ctx, sc_app::Registry) {
    let reg = standard();
    let dir = tempfile::tempdir().unwrap();
    let out = dir.path().join("io.sclib").display().to_string();
    let mut c = ctx();
    let p = json!({
        "liberty": liberty[0],
        "extra_liberty": &liberty[1..],
        "tech_lef": tech,
        "cell_lefs": lefs,
        "out": out,
    });
    run(&reg, "lib.build", &mut c, p).unwrap();
    run(
        &reg,
        "lib.load",
        &mut c,
        json!({"corner": "tt", "sclib": [out]}),
    )
    .unwrap();
    (c, reg)
}

pub(crate) fn sky130() -> (Ctx, sc_app::Registry) {
    let io = craft_testdata::sky130_io();
    let hd = craft_testdata::sky130_hd();
    loaded(
        &files(&io, "sky130_ef_io__", ".lib"),
        &hd.join("sky130_fd_sc_hd__nom.tlef"),
        &files(&io, "sky130_ef_io__", ".lef"),
    )
}

fn ihp() -> (Ctx, sc_app::Registry) {
    let io = craft_testdata::ihp_io();
    loaded(
        &[io.join("sg13g2_io_typ_1p2V_3p3V_25C.lib")
            .display()
            .to_string()],
        &io.join("sg13g2_tech.lef"),
        &[
            io.join("sg13g2_io.lef").display().to_string(),
            io.join("bondpad_70x70.lef").display().to_string(),
        ],
    )
}

fn golden_path(name: &str) -> PathBuf {
    Path::new(manifest_dir()).join("tests/golden").join(name)
}

fn check_golden(name: &str, got: &str) {
    let path = golden_path(name);
    if std::env::var_os("SC_BLESS").is_some() {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, got).unwrap();
    }
    let want = std::fs::read_to_string(&path)
        .unwrap_or_else(|e| panic!("{name} is missing ({e}); run with SC_BLESS=1"));
    assert!(
        got == want,
        "{name} differs; run with SC_BLESS=1 if the change is meant.\n--- got ---\n{got}"
    );
}

fn names(v: &Value, key: &str) -> String {
    v[key]
        .as_array()
        .unwrap()
        .iter()
        .map(|p| p["name"].as_str().unwrap().to_owned())
        .collect::<Vec<_>>()
        .join(",")
}

/// One line for each cell.
fn lines(out: &Value) -> String {
    let mut s = String::new();
    for c in out["cells"].as_array().unwrap() {
        let role = c["role"]
            .as_str()
            .map_or_else(|| format!("one of {}", c["candidates"]), ToOwned::to_owned);
        let supplies: Vec<String> = c["supplies"]
            .as_array()
            .unwrap()
            .iter()
            .map(|x| {
                format!(
                    "{}:{}:{}:{}",
                    x["pin"].as_str().unwrap(),
                    x["polarity"].as_str().unwrap(),
                    x["rail"].as_str().unwrap_or("-"),
                    x["domain"].as_str().unwrap_or("undecided")
                )
            })
            .collect();
        let _ = writeln!(
            s,
            "{} | {} | {} | {}x{} um | site {} | signal [{}] | supplies [{}] | candidates [{}]",
            c["name"].as_str().unwrap(),
            c["class"].as_str().unwrap(),
            role,
            c["size_um"][0],
            c["size_um"][1],
            c["site"].as_str().unwrap_or("-"),
            names(c, "signal_pins"),
            supplies.join(" "),
            c["supply_candidates"]
                .as_array()
                .unwrap()
                .iter()
                .map(|x| x.as_str().unwrap())
                .collect::<Vec<_>>()
                .join(","),
        );
    }
    s
}

/// The whole output for the named cells.
fn detail(out: &Value, cells: &[&str]) -> String {
    let picked: Vec<&Value> = cells
        .iter()
        .map(|n| {
            out["cells"]
                .as_array()
                .unwrap()
                .iter()
                .find(|c| c["name"] == *n)
                .unwrap_or_else(|| panic!("{n} is not listed"))
        })
        .collect();
    let mut s = serde_json::to_string_pretty(&picked).unwrap();
    s.push('\n');
    s
}

#[test]
fn sky130_ef_io_golden() {
    let (mut c, reg) = sky130();
    let out = run(&reg, "lib.io_cells", &mut c, json!({})).unwrap();
    check_golden("io_cells_sky130_ef_io.txt", &lines(&out));
    check_golden(
        "io_cells_sky130_ef_io.json",
        &detail(
            &out,
            &[
                "sky130_ef_io__gpiov2_pad",
                "sky130_ef_io__vddio_hvc_clamped_pad",
                "sky130_ef_io__vssd_lvc_clamped_pad",
                "sky130_ef_io__vccd_lvc_pad",
                "sky130_ef_io__corner_pad",
                "sky130_ef_io__com_bus_slice_1um",
                "sky130_ef_io__analog_pad",
            ],
        ),
    );
}

#[test]
fn ihp_golden() {
    let (mut c, reg) = ihp();
    let out = run(&reg, "lib.io_cells", &mut c, json!({})).unwrap();
    check_golden("io_cells_ihp_sg13g2.txt", &lines(&out));
    check_golden(
        "io_cells_ihp_sg13g2.json",
        &detail(
            &out,
            &[
                "sg13g2_IOPadTriOut16mA",
                "sg13g2_IOPadIOVdd",
                "sg13g2_IOPadVdd",
                "sg13g2_Corner",
                "bondpad_70x70",
            ],
        ),
    );
}

#[test]
fn the_role_filter_lists_decided_cells_and_candidates() {
    let (mut c, reg) = sky130();
    let corner = run(&reg, "lib.io_cells", &mut c, json!({"role": "corner"})).unwrap();
    let got: Vec<&str> = corner["cells"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| c["name"].as_str().unwrap())
        .collect();
    // The decided corner, the eight spacers that may be one and the three analog pads that no
    // marker decides (a `PAD` cell with no pad pin marked may be any cell of the ring).
    assert_eq!(got.len(), 12);
    assert!(got.contains(&"sky130_ef_io__corner_pad"));
    assert!(got.contains(&"sky130_ef_io__com_bus_slice_5um"));
    let bump = run(&reg, "lib.io_cells", &mut c, json!({"role": "bump"})).unwrap();
    assert_eq!(bump["cells"].as_array().unwrap().len(), 0);
    let signal = run(&reg, "lib.io_cells", &mut c, json!({"role": "signal_pad"})).unwrap();
    // Two decided pads and the three `PAD` cells that no marker decides.
    assert_eq!(signal["cells"].as_array().unwrap().len(), 5);
}

#[test]
fn without_a_library_it_is_app0802() {
    let reg = standard();
    let mut c = ctx();
    let e = run(&reg, "lib.io_cells", &mut c, json!({})).unwrap_err();
    assert_eq!(e.code().as_str(), "APP0802");
    assert!(e.message.contains("lib.io_cells"), "{}", e.message);
}

#[test]
fn an_unknown_role_or_param_is_refused() {
    let (mut c, reg) = ihp();
    let e = run(&reg, "lib.io_cells", &mut c, json!({"role": "pad"})).unwrap_err();
    assert_eq!(e.code().as_str(), "API0001");
    let e = run(&reg, "lib.io_cells", &mut c, json!({"x": 1})).unwrap_err();
    assert_eq!(e.code().as_str(), "API0001");
}
