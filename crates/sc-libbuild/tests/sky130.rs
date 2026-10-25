//! The lib build on the sky130 high-density library (needs `SC_SKY130_HD`).
#![allow(clippy::unwrap_used, reason = "test code")]

use std::sync::OnceLock;

use sc_api::diag::{Diagnostic, Severity};
use sc_core::geom::Point;
use sc_db::library::format::decode;
use sc_libbuild::{Built, LibInputs, SourceFile, build};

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

/// The codes with their counts, sorted by code.
fn summary(diags: &[Diagnostic]) -> Vec<(String, usize)> {
    let mut out: Vec<(String, usize)> = Vec::new();
    for d in diags {
        let c = d.code.as_str();
        if let Some(e) = out.iter_mut().find(|e| e.0 == c) {
            e.1 += 1;
        } else {
            out.push((c.to_owned(), 1));
        }
    }
    out.sort();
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
    let expected: Vec<(String, usize)> = [
        ("LB0008", 1),
        ("LB0012", 1),
        ("LB0019", 1),
        ("LB0020", 1),
        ("LB0027", 1),
        ("LB0028", 1),
        ("LEF0003", 2160),
        ("LIB0005", 80),
    ]
    .map(|(c, n)| (c.to_owned(), n))
    .to_vec();
    assert_eq!(summary(&built().diags), expected);
}

#[test]
fn build_is_deterministic() {
    let again = build(&inputs(), "test").unwrap();
    assert_eq!(again.bytes, built().bytes);
}

/// The bytes after the metadata block: the body.
fn body(bytes: &[u8]) -> &[u8] {
    let meta_len = u32::from_le_bytes(bytes[84..88].try_into().unwrap()) as usize;
    &bytes[88 + meta_len..]
}

#[test]
fn hash_ignores_paths_and_tool_version() {
    let mut other = inputs();
    other.liberty.path = "/elsewhere/a.lib".into();
    other.tech_lef.path = "b.tlef".into();
    for (i, f) in other.cell_lefs.iter_mut().enumerate() {
        f.path = format!("c{i}.lef");
    }
    let b = build(&other, "x").unwrap();
    assert_eq!(b.input_hash, built().input_hash);
    assert_eq!(body(&b.bytes), body(&built().bytes));
    assert_ne!(b.bytes, built().bytes);
}

#[test]
fn hash_tracks_inputs() {
    let base = built().input_hash;
    let mut spaced = inputs();
    spaced.tech_lef.bytes.push(b' ');
    assert_ne!(build(&spaced, "test").unwrap().input_hash, base);
    let mut swapped = inputs();
    swapped.cell_lefs.swap(0, 1);
    assert_ne!(build(&swapped, "test").unwrap().input_hash, base);
}
