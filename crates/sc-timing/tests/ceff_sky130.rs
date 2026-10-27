//! The effective-capacitance model on sky130 cells (needs `SC_SKY130_HD`).
#![allow(clippy::unwrap_used, reason = "test code")]
use std::sync::Arc;

use sc_db::{LibSet, LoadedLib};
use sc_libbuild::{LibInputs, SourceFile, build};
use sc_timing::Rf;
use sc_timing::delay::{DelayMode, PackedLib, calc};
use sc_timing::wire::Fallback;
use sc_timing::wire::ceff::{Case, ceff};
use sc_timing::wire::pi::Pi;

fn file(path: &std::path::Path) -> SourceFile {
    SourceFile {
        bytes: std::fs::read(path).unwrap(),
        path: path.display().to_string(),
    }
}

fn set() -> LibSet {
    let dir = sc_io::testdata::sky130_hd();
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
}

/// A buffer driving a large far capacitance behind a high resistance. The root is just above
/// `C2`; 8, 9 and 100 steps give the same value, and a solve cut to 1 step is flagged as not
/// converged, with its residual.
#[test]
fn a_far_load_behind_a_high_resistance_finds_its_root_and_a_short_solve_says_so() {
    let set = set();
    let (lib, _) = PackedLib::build(&set).unwrap();
    let id = set.cell("sky130_fd_sc_hd__buf_1").unwrap();
    let arc = &lib.arcs_of(id)[0];
    let thr = lib.pins_of(id)[usize::from(arc.to_pin)].thresholds;
    let pi = Pi {
        c1: 301.897_543_445_537_1,
        r: 20.615_289_118_888_786,
        c2: 28.194_573_064_479_926,
    };
    let correlate = calc(DelayMode::Correlate);
    let solve = |steps| ceff(&lib, arc, &thr, Rf::Rise, 128.1, pi, correlate, steps).unwrap();
    let root = solve(100);
    assert_eq!(root.case, Case::Pi);
    assert_eq!(root.fallback, None, "{root:?}");
    assert!(root.c_eff > pi.c2 && root.c_eff < pi.total(), "{root:?}");
    assert!(root.residual.abs() < 1e-6, "{root:?}");
    for steps in [8, 9] {
        let o = solve(steps);
        assert_eq!(o.fallback, None, "{steps}: {o:?}");
        assert!(
            (o.c_eff - root.c_eff).abs() < 1e-6,
            "{steps}: {o:?} {root:?}"
        );
    }
    // One step is not enough: the note says so, with the residual to show how far it is.
    let short = solve(1);
    assert_eq!(short.fallback, Some(Fallback::CeffNoConverge), "{short:?}");
    assert!(short.residual.abs() > 1e-3 * pi.total(), "{short:?}");
}

/// The same buffer with a load that has a root: it converges within the default steps.
#[test]
fn a_load_with_a_root_converges_in_eight_steps() {
    let set = set();
    let (lib, _) = PackedLib::build(&set).unwrap();
    let id = set.cell("sky130_fd_sc_hd__buf_2").unwrap();
    let arc = &lib.arcs_of(id)[0];
    let thr = lib.pins_of(id)[usize::from(arc.to_pin)].thresholds;
    let pi = Pi {
        c1: 24.184_854_885_169_16,
        r: 0.836_798_798_279_815_8,
        c2: 2.948_371_242_972_015_6,
    };
    let correlate = calc(DelayMode::Correlate);
    let reference = ceff(&lib, arc, &thr, Rf::Fall, 140.56, pi, correlate, 100).unwrap();
    let o = ceff(&lib, arc, &thr, Rf::Fall, 140.56, pi, correlate, 8).unwrap();
    assert_eq!((reference.fallback, o.fallback), (None, None));
    assert!(o.c_eff > pi.c2 && o.c_eff < pi.total(), "{o:?}");
    assert!(
        (o.c_eff - reference.c_eff).abs() < 1e-4,
        "{o:?} {reference:?}"
    );
}
