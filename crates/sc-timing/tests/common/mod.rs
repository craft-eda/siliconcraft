//! Shared helpers of the integration tests: the sky130 library set (needs `SC_SKY130_HD`).
#![allow(
    dead_code,
    clippy::unwrap_used,
    reason = "test code; each test uses part of it"
)]

use std::sync::{Arc, OnceLock};

use sc_db::{LibSet, LoadedLib};
use sc_libbuild::{LibInputs, SourceFile, build};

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

/// The commands of SDC `text`, as `Txn::add_constraints` takes them.
pub fn sdc(text: &str, name: &str) -> Vec<sc_db::constraints::Constraint> {
    sc_io::sdc::read(text.as_bytes(), name)
        .unwrap_or_else(|d| panic!("{name} does not read: {d:?}"))
        .0
}
