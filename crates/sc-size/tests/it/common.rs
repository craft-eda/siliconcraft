//! The sky130 library and its size groups.
#![allow(clippy::unwrap_used, dead_code, reason = "test code")]

use std::sync::{Arc, OnceLock};

use craft_db::library::{Master, MasterClass, PinDirection};
use craft_db::{LibSet, LoadedLib};
use sc_libbuild::{LibInputs, SourceFile, build};
use sc_size::Member;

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

fn compatible(a: &Master, b: &Master) -> bool {
    a.pins.len() == b.pins.len()
        && a.pins.iter().zip(&b.pins).all(|(x, y)| {
            x.name == y.name
                && x.direction == y.direction
                && x.function == y.function
                && x.three_state == y.three_state
        })
        && a.seq == b.seq
}

/// The cells of the library that can replace each other (the rule of `sc_buffer::Sizes`
/// without a name filter), as lists of cell IDs in library order.
pub fn groups() -> Vec<Vec<u32>> {
    let libs = sky130();
    let mut reps: Vec<u32> = Vec::new();
    let mut out: Vec<Vec<u32>> = Vec::new();
    for i in 0..libs.cell_count() {
        let id = craft_core::id::LibCellId::new(i);
        let m = libs.master(id);
        let ok = m.class == MasterClass::Core
            && !m.estimated
            && m.has_liberty
            && m.area_um2.is_some_and(f64::is_finite)
            && m.pins
                .iter()
                .filter(|p| p.direction == PinDirection::Output)
                .all(|p| p.function.is_some());
        if !ok {
            continue;
        }
        let hit = reps
            .iter()
            .position(|&r| compatible(libs.master(craft_core::id::LibCellId::new(r)), m));
        if let Some(g) = hit {
            out[g].push(i);
        } else {
            reps.push(i);
            out.push(vec![i]);
        }
    }
    out
}

/// The masters of a list of cell IDs.
pub fn masters(ids: &[u32]) -> Vec<(u32, &'static Master)> {
    ids.iter()
        .map(|&i| (i, sky130().master(craft_core::id::LibCellId::new(i))))
        .collect()
}

pub fn members<'a>(m: &'a [(u32, &'a Master)]) -> Vec<Member<'a>> {
    m.iter()
        .map(|&(id, master)| Member { id, master })
        .collect()
}

/// The group of the cells with these names.
pub fn by_names(names: &[&str]) -> Vec<(u32, &'static Master)> {
    names
        .iter()
        .map(|n| {
            let id = sky130().cell(&format!("sky130_fd_sc_hd__{n}")).unwrap();
            (id.raw(), sky130().master(id))
        })
        .collect()
}
