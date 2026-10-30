//! The sky130 library set and the helpers around it, for tests only.

#![allow(
    dead_code,
    clippy::unwrap_used,
    reason = "a test helper that not every test file uses"
)]

use std::sync::{Arc, OnceLock};

use sc_core::id::LibCellId;
use sc_db::{Db, LibSet, LoadedLib};
use sc_libbuild::{LibInputs, SourceFile, build};
use sc_synth::{DontUse, MatchLib};

fn file(path: &std::path::Path) -> SourceFile {
    SourceFile {
        bytes: std::fs::read(path).unwrap(),
        path: path.display().to_string(),
    }
}

pub fn libs() -> &'static LibSet {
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
        let lib = LoadedLib {
            path: "sky130".to_owned(),
            digest: [0; 32],
            library: Arc::new(build(&inputs, "test").unwrap().library),
        };
        LibSet::from_libraries("tt", vec![lib]).unwrap()
    })
}

/// The library with pin `B` of `and2_1` an inout pin, which the Liberty of the library has as an
/// input. Its cells and pins are numbered like those of [`libs`].
pub fn libs_with_an_inout_pin() -> &'static LibSet {
    static S: OnceLock<LibSet> = OnceLock::new();
    S.get_or_init(|| {
        let dir = sc_io::testdata::sky130_hd();
        let mut cells: Vec<_> = std::fs::read_dir(dir.join("cells"))
            .unwrap()
            .map(|e| e.unwrap().path())
            .filter(|p| p.extension().is_some_and(|e| e == "lef"))
            .collect();
        cells.sort();
        let mut liberty = file(&dir.join("sky130_fd_sc_hd__tt_025C_1v80.lib"));
        let text = String::from_utf8(liberty.bytes).unwrap();
        let cell_at = text.find("cell (\"sky130_fd_sc_hd__and2_1\")").unwrap();
        let pin_at = cell_at + text[cell_at..].find("pin (\"B\")").unwrap();
        let dir_at = pin_at + text[pin_at..].find("direction : \"input\";").unwrap();
        let mut edited = text.clone();
        edited.replace_range(
            dir_at..dir_at + "direction : \"input\";".len(),
            "direction : \"inout\";",
        );
        liberty.bytes = edited.into_bytes();
        let inputs = LibInputs {
            liberty,
            tech_lef: file(&dir.join("sky130_fd_sc_hd__nom.tlef")),
            cell_lefs: cells.iter().map(|p| file(p)).collect(),
        };
        let lib = LoadedLib {
            path: "sky130-inout".to_owned(),
            digest: [0; 32],
            library: Arc::new(build(&inputs, "test").unwrap().library),
        };
        LibSet::from_libraries("tt", vec![lib]).unwrap()
    })
}

pub fn new_db_with(libs: &LibSet) -> Db {
    let mut db = Db::new();
    let mut t = db.begin();
    t.set_libs(libs.clone()).unwrap();
    let _ = t.commit("libs");
    db
}

pub fn match_lib() -> &'static MatchLib {
    static M: OnceLock<MatchLib> = OnceLock::new();
    M.get_or_init(|| MatchLib::new(libs(), &DontUse::new(&[]).unwrap()).unwrap())
}

pub fn cell(name: &str) -> LibCellId {
    libs()
        .cell(&format!("sky130_fd_sc_hd__{name}"))
        .unwrap_or_else(|| panic!("no cell {name}"))
}

pub fn pin_index(cell: LibCellId, pin: &str) -> u16 {
    let m = libs().master(cell);
    u16::try_from(m.pins.iter().position(|p| p.name == pin).unwrap()).unwrap()
}

pub fn new_db() -> Db {
    let mut db = Db::new();
    let mut t = db.begin();
    t.set_libs(libs().clone()).unwrap();
    let _ = t.commit("libs");
    db
}
