//! Arcs whose `related_pin` is an output (ASAP7 SIMPLE `FAx1` and `HAxp5`, `CON` to `SN`;
//! Liberty RM R-2020.09 p330) have a delay fit and are timed like any other arc (needs
//! `SC_ASAP7`).
#![allow(clippy::unwrap_used, reason = "test code")]

use std::sync::Arc;

use sc_core::id::LibCellId;
use sc_db::{LibSet, LoadedLib};
use sc_libbuild::{FitKnobs, LibInputs, SourceFile, TechRc, build_multi_rc};
use sc_timing::Rf;
use sc_timing::delay::{DelayMode, PackedLib, calc};

fn file(name: &str) -> SourceFile {
    let path = sc_io::testdata::asap7().join(name);
    SourceFile {
        bytes: std::fs::read(&path).unwrap(),
        path: path.display().to_string(),
    }
}

fn set() -> LibSet {
    let inputs = LibInputs {
        liberty: file("asap7sc7p5t_INVBUF_RVT_TT_nldm_220122.lib"),
        tech_lef: file("asap7_tech_1x_201209.lef"),
        cell_lefs: vec![file("asap7sc7p5t_28_R_1x_220121a.lef")],
    };
    let more = [file("asap7sc7p5t_SIMPLE_RVT_TT_nldm_211120.lib")];
    let built = build_multi_rc(
        &inputs,
        &more,
        &FitKnobs::default(),
        &TechRc::default(),
        "test",
    )
    .unwrap();
    let lib = LoadedLib {
        path: "asap7".to_owned(),
        digest: [0; 32],
        library: Arc::new(built.library),
    };
    LibSet::from_libraries("tt", vec![lib]).unwrap()
}

#[test]
fn con_to_sn_arcs_are_fitted_and_not_an_estimate_fallback() {
    let set = set();
    let (packed, _) = PackedLib::build(&set).unwrap();
    assert!(
        packed.estimate_fallback_note().is_none(),
        "{:?}",
        packed.estimate_fallback_note()
    );
    let mut seen = 0;
    for raw in 0..set.cell_count() {
        let id = LibCellId::new(raw);
        let master = set.master(id);
        if !master.name.starts_with("FAx1") && !master.name.starts_with("HAxp5") {
            continue;
        }
        let pin = |n: &str| master.pins.iter().position(|p| p.name == n).unwrap();
        let (con, sn) = (pin("CON"), pin("SN"));
        for (arc, rec) in master.arcs.iter().zip(packed.arcs_of(id)) {
            if usize::from(arc.from) != con || usize::from(arc.to) != sn {
                continue;
            }
            seen += 1;
            assert!(rec.fit.is_some(), "{}: CON -> SN has no fit", master.name);
            assert!(rec.from_cap_ff > 0.0);
            let load = 2.0 * rec.from_cap_ff;
            for out in [Rf::Rise, Rf::Fall] {
                if rec.delay[out.idx()].is_none() {
                    continue;
                }
                let e = calc(DelayMode::Estimate)
                    .arc(&packed, rec, 40.0, load, out)
                    .unwrap();
                let c = calc(DelayMode::Correlate)
                    .arc(&packed, rec, 40.0, load, out)
                    .unwrap();
                assert!(
                    (e.delay - c.delay).abs() < 0.25 * c.delay.abs() + 10.0,
                    "{}: {e:?} {c:?}",
                    master.name
                );
            }
        }
    }
    assert!(seen >= 10, "{seen}");
}
