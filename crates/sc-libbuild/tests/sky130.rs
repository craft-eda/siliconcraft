//! The lib build on the sky130 high-density library (needs `SC_SKY130_HD`).
#![allow(clippy::unwrap_used, reason = "test code")]

use std::sync::OnceLock;

use sc_api::diag::{Diagnostic, Severity};
use sc_core::geom::Point;
use sc_db::library::format::decode;
use sc_libbuild::{Built, FitKnobs, IO0002, LibInputs, SourceFile, build, build_files, build_with};

fn file(path: &std::path::Path) -> SourceFile {
    SourceFile {
        bytes: std::fs::read(path).unwrap(),
        path: path.display().to_string(),
    }
}

fn inputs() -> LibInputs {
    let dir = sc_io::testdata::sky130_hd();
    let mut cells: Vec<_> = std::fs::read_dir(dir.join("cells"))
        .unwrap()
        .map(|e| e.unwrap().path())
        .filter(|p| p.extension().is_some_and(|e| e == "lef"))
        .collect();
    cells.sort();
    LibInputs {
        liberty: file(&dir.join("sky130_fd_sc_hd__tt_025C_1v80.lib")),
        tech_lef: file(&dir.join("sky130_fd_sc_hd__nom.tlef")),
        cell_lefs: cells.iter().map(|p| file(p)).collect(),
    }
}

fn built() -> &'static Built {
    static B: OnceLock<Built> = OnceLock::new();
    B.get_or_init(|| build(&inputs(), "test").unwrap())
}

/// The codes with their severity and count, sorted by code.
fn summary(diags: &[Diagnostic]) -> Vec<(String, Severity, usize)> {
    let mut out: Vec<(String, Severity, usize)> = Vec::new();
    for d in diags {
        let c = d.code.as_str();
        if let Some(e) = out.iter_mut().find(|e| e.0 == c && e.1 == d.severity) {
            e.2 += 1;
        } else {
            out.push((c.to_owned(), d.severity, 1));
        }
    }
    out.sort_by(|a, b| a.0.cmp(&b.0));
    out
}

#[test]
fn sky130_builds() {
    let b = built();
    assert!(b.diags.iter().all(|d| d.severity != Severity::Error));
    let lib = &b.library;
    assert_eq!(lib.masters.len(), 437);
    assert_eq!(lib.masters.iter().filter(|m| !m.has_liberty).count(), 9);
    assert_eq!(lib.dbu_per_micron, 1000);
    assert_eq!(lib.manufacturing_grid, 5);
    let site = lib.sites.iter().find(|s| s.name == "unithd").unwrap();
    assert_eq!(site.size, Point { x: 460, y: 2720 });
    let inv = lib
        .masters
        .iter()
        .find(|m| m.name == "sky130_fd_sc_hd__inv_1")
        .unwrap();
    assert_eq!(inv.size, Point { x: 1380, y: 2720 });
    let (decoded, hash, _) = decode(&b.bytes).unwrap();
    assert_eq!(&decoded, lib);
    assert_eq!(hash, b.input_hash);
    println!("diagnostics: {:?}", summary(&b.diags));
    println!("sclib bytes: {}", b.bytes.len());
}

#[test]
fn sky130_diagnostics() {
    use Severity::{Note, Warning};
    let expected: Vec<(String, Severity, usize)> = [
        ("LB0008", Warning, 1),
        ("LB0012", Note, 1),
        ("LB0019", Warning, 1),
        ("LB0020", Note, 1),
        ("LB0027", Note, 1),
        ("LB0028", Note, 1),
        ("LB0033", Note, 1),
        ("LB0034", Warning, 1),
        ("LB0035", Note, 2),
        ("LEF0003", Note, 26),
        ("LIB0005", Note, 80),
    ]
    .map(|(c, s, n)| (c.to_owned(), s, n))
    .to_vec();
    assert_eq!(summary(&built().diags), expected);
    // Folding across files keeps the total: 3669 occurrences (2160 per-file notes) in 26 notes.
    let total: u64 = built()
        .diags
        .iter()
        .filter(|d| d.code.as_str() == "LEF0003")
        .map(|d| d.payload["count"].as_u64().unwrap())
        .sum();
    assert_eq!(total, 3669);
}

#[test]
fn sky130_reference_slew_and_knobs() {
    let r = built().library.ref_slew.as_ref().unwrap();
    assert!((r.ps - 68.04).abs() < 0.05, "{r:?}");
    let knobs = FitKnobs {
        slew_hi: 6.0,
        ..FitKnobs::default()
    };
    let other = build_with(&inputs(), &knobs, "test").unwrap();
    assert_ne!(other.input_hash, built().input_hash);
    assert_ne!(other.bytes, built().bytes);
    let bad = FitKnobs {
        slew_lo: 0.0,
        ..FitKnobs::default()
    };
    assert_eq!(
        build_with(&inputs(), &bad, "test").unwrap_err()[0]
            .code
            .as_str(),
        "LB0030"
    );
}

#[test]
fn build_is_deterministic() {
    let again = build(&inputs(), "test").unwrap();
    assert_eq!(again.bytes, built().bytes);
}

#[test]
fn hash_ignores_paths_and_tracks_tool_version() {
    let mut other = inputs();
    other.liberty.path = "/elsewhere/a.lib".into();
    other.tech_lef.path = "b.tlef".into();
    for (i, f) in other.cell_lefs.iter_mut().enumerate() {
        f.path = format!("c{i}.lef");
    }
    let same = build(&other, "test").unwrap();
    assert_eq!(same.input_hash, built().input_hash);
    let b = build(&other, "x").unwrap();
    assert_ne!(b.input_hash, built().input_hash);
    // Identical output under another tool version: new cache key, same identity.
    assert_eq!(b.digest, built().digest);
    assert_eq!(b.digest, b.library.digest().unwrap());
    let (lib, _, meta) = decode(&b.bytes).unwrap();
    let (base_lib, _, base_meta) = decode(&built().bytes).unwrap();
    assert_eq!(lib, base_lib);
    assert_ne!(meta, base_meta);
    assert_eq!(meta.tool_version, "x");
}

#[test]
fn hash_tracks_inputs() {
    let base = built().input_hash;
    let mut spaced = inputs();
    spaced.tech_lef.bytes.push(b' ');
    assert_ne!(build(&spaced, "test").unwrap().input_hash, base);
    // The order of the cell LEF files does not matter.
    let mut swapped = inputs();
    swapped.cell_lefs.swap(0, 1);
    let s = build(&swapped, "test").unwrap();
    assert_eq!(s.input_hash, base);
    assert_eq!(s.digest, built().digest);
    assert_eq!(s.library, built().library);
    // A changed cell LEF does.
    let mut changed = inputs();
    changed.cell_lefs[0].bytes.push(b'\n');
    assert_ne!(build(&changed, "test").unwrap().input_hash, base);
}

fn cell_paths() -> Vec<std::path::PathBuf> {
    inputs()
        .cell_lefs
        .into_iter()
        .map(|f| f.path.into())
        .collect()
}

#[test]
fn build_files_round_trip() {
    let dir = sc_io::testdata::sky130_hd();
    let i = inputs();
    let cells: Vec<std::path::PathBuf> =
        i.cell_lefs.iter().map(|f| f.path.clone().into()).collect();
    let out_dir = std::env::temp_dir().join(format!("sc-libbuild-{}", std::process::id()));
    std::fs::create_dir_all(&out_dir).unwrap();
    let out = out_dir.join("sky130.sclib");
    let b = build_files(
        &dir.join("sky130_fd_sc_hd__tt_025C_1v80.lib"),
        &dir.join("sky130_fd_sc_hd__nom.tlef"),
        &cells,
        &out,
        "test",
    )
    .unwrap();
    let on_disk = std::fs::read(&out).unwrap();
    assert_eq!(on_disk, b.bytes);
    assert_eq!(decode(&on_disk).unwrap().0, b.library);
    assert!(!out_dir.join("sky130.sclib.tmp").exists());
    std::fs::remove_dir_all(&out_dir).ok();
}

#[test]
fn build_files_missing_input() {
    let dir = sc_io::testdata::sky130_hd();
    let missing = dir.join("no-such.lef");
    let err = build_files(
        &dir.join("sky130_fd_sc_hd__tt_025C_1v80.lib"),
        &dir.join("sky130_fd_sc_hd__nom.tlef"),
        std::slice::from_ref(&missing),
        &std::env::temp_dir().join("sc-libbuild-unused.sclib"),
        "test",
    )
    .unwrap_err();
    assert_eq!(err.len(), 1);
    assert_eq!(err[0].code, IO0002);
    assert!(err[0].message.contains(&missing.display().to_string()));
}

#[test]
fn build_files_unwritable_output() {
    let dir = sc_io::testdata::sky130_hd();
    let out = std::env::temp_dir()
        .join("sc-libbuild-no-such-dir")
        .join("x.sclib");
    let err = build_files(
        &dir.join("sky130_fd_sc_hd__tt_025C_1v80.lib"),
        &dir.join("sky130_fd_sc_hd__nom.tlef"),
        &cell_paths(),
        &out,
        "test",
    )
    .unwrap_err();
    assert_eq!(err.len(), 1, "{err:?}");
    assert_eq!(err[0].code, IO0002);
    assert!(err[0].message.contains("write"));
    assert!(!out.exists());
}
