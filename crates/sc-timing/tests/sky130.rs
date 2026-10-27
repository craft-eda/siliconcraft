//! The packed library on the sky130 high-density library (needs `SC_SKY130_HD`).
#![allow(clippy::unwrap_used, reason = "test code")]

use std::sync::{Arc, OnceLock};

use sc_core::id::LibCellId;
use sc_db::library::{ArcKind, TableVar};
use sc_db::{LibSet, LoadedLib};
use sc_libbuild::{LibInputs, SourceFile, build};
use sc_timing::Rf;
use sc_timing::delay::nldm::lookup;
use sc_timing::delay::{DelayMode, PackedLib, calc};

fn file(path: &std::path::Path) -> SourceFile {
    SourceFile {
        bytes: std::fs::read(path).unwrap(),
        path: path.display().to_string(),
    }
}

fn set() -> &'static LibSet {
    static S: OnceLock<LibSet> = OnceLock::new();
    S.get_or_init(|| {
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
    })
}

/// At every grid point of 20 arcs with two-axis delay tables, `lookup` and the correlate
/// calculator return the stored value bit for bit.
#[test]
fn sky130_correlate_equals_table_at_grid_points() {
    let set = set();
    let (packed, _) = PackedLib::build(set).unwrap();
    let correlate = calc(DelayMode::Correlate);
    let mut arcs_checked = 0;
    let mut points = 0;
    'cells: for raw in 0..set.cell_count() {
        let id = LibCellId::new(raw);
        let master = set.master(id);
        for (arc, rec) in master.arcs.iter().zip(packed.arcs_of(id)) {
            if arc.kind != ArcKind::Combinational {
                continue;
            }
            let before = points;
            for (out, table, slew_table) in [
                (Rf::Rise, &arc.tables.cell_rise, &arc.tables.rise_transition),
                (Rf::Fall, &arc.tables.cell_fall, &arc.tables.fall_transition),
            ] {
                let (Some(t), Some(st)) = (table, slew_table) else {
                    continue;
                };
                // The delay table of sky130 has the input slew and the load on its axes in
                // either order; take the axis of each variable.
                let (Some(v1), Some(v2)) = (t.var_1, t.var_2) else {
                    continue;
                };
                assert!(
                    [v1, v2].contains(&TableVar::InputSlewPs)
                        && [v1, v2].contains(&TableVar::LoadFf)
                );
                let tref = rec.delay[out.idx()].as_ref().unwrap();
                for (i, x1) in t.index_1.iter().enumerate() {
                    for (j, x2) in t.index_2.iter().enumerate() {
                        let stored = t.values[i * t.index_2.len() + j];
                        let got = lookup(tref, &packed.data, *x1, *x2);
                        assert_eq!(got.to_bits(), stored.to_bits(), "{} {i} {j}", master.name);
                        let (slew, load) = if v1 == TableVar::InputSlewPs {
                            (*x1, *x2)
                        } else {
                            (*x2, *x1)
                        };
                        let r = correlate.arc(&packed, rec, slew, load, out).unwrap();
                        assert_eq!(r.delay.to_bits(), stored.to_bits(), "{}", master.name);
                        // The slew table has the same axes when its template is the same; check
                        // it where it does.
                        if st.var_1 == t.var_1 && st.index_1 == t.index_1 && st.index_2 == t.index_2
                        {
                            let want = st.values[i * t.index_2.len() + j];
                            assert_eq!(r.slew.to_bits(), want.to_bits(), "{}", master.name);
                        }
                        points += 1;
                    }
                }
            }
            if points == before {
                continue;
            }
            arcs_checked += 1;
            if arcs_checked == 20 {
                break 'cells;
            }
        }
    }
    assert_eq!(arcs_checked, 20);
    assert!(points > 20 * 2 * 20, "{points}");
}

#[test]
fn sky130_packs_with_the_fit_of_each_arc() {
    let set = set();
    let (packed, notes) = PackedLib::build(set).unwrap();
    assert_eq!(packed.cells.len(), set.cell_count() as usize);
    // The packed arcs are the arcs of the masters, in order.
    let total: usize = (0..set.cell_count())
        .map(|i| set.master(LibCellId::new(i)).arcs.len())
        .sum();
    assert_eq!(packed.arcs.len(), total);
    for n in &notes {
        assert_eq!(n.code().as_str(), "TIM0304");
    }
    // Fits are shared between arcs, so there are fewer fits than arcs.
    assert!(!packed.fits.is_empty() && packed.fits.len() <= packed.arcs.len());
}

/// The arcs without a fit on sky130 are the 42 with a delay table for one output edge only (the
/// fit needs both): asynchronous clear and preset to output. Estimate mode reads their tables.
#[test]
fn sky130_arcs_without_a_fit_are_one_edge_arcs() {
    let set = set();
    let (packed, _) = PackedLib::build(set).unwrap();
    let without: Vec<_> = packed
        .arcs
        .iter()
        .filter(|a| a.fit.is_none() && (a.delay[0].is_some() || a.delay[1].is_some()))
        .collect();
    for a in &without {
        assert!(a.delay[0].is_some() != a.delay[1].is_some(), "{:?}", a.kind);
        assert!(
            matches!(a.kind, ArcKind::Clear | ArcKind::Preset),
            "{:?}",
            a.kind
        );
        let out = if a.delay[0].is_some() {
            Rf::Rise
        } else {
            Rf::Fall
        };
        let e = calc(DelayMode::Estimate)
            .arc(&packed, a, 80.0, 6.0, out)
            .unwrap();
        let c = calc(DelayMode::Correlate)
            .arc(&packed, a, 80.0, 6.0, out)
            .unwrap();
        assert_eq!(e.delay.to_bits(), c.delay.to_bits());
        assert!(!e.clamped);
        assert!(
            calc(DelayMode::Estimate)
                .arc(
                    &packed,
                    a,
                    80.0,
                    6.0,
                    if out == Rf::Rise { Rf::Fall } else { Rf::Rise }
                )
                .is_none()
        );
    }
    assert_eq!(without.len(), 42);
    let note = packed.estimate_fallback_note().unwrap();
    assert_eq!(note.code().as_str(), "TIM0302");
    assert!(
        note.message
            .starts_with("42 arcs have a delay table but no delay fit, so estimate mode reads their tables (first: "),
        "{}",
        note.message
    );
}
