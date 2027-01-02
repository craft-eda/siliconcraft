//! The sky130 library set and the helpers around it, for tests only.

#![allow(
    dead_code,
    clippy::unwrap_used,
    reason = "a test helper that not every test file uses"
)]

use std::sync::{Arc, OnceLock};

use craft_core::id::LibCellId;
use craft_db::library::{FnVar, Function};
use craft_db::{Db, LibSet, LoadedLib};
use sc_libbuild::{FitKnobs, LibInputs, SourceFile, build, build_multi};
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
        let lib = LoadedLib {
            path: "sky130".to_owned(),
            digest: [0; 32],
            library: Arc::new(build(&inputs, "test").unwrap().library),
        };
        LibSet::from_libraries("tt", vec![lib]).unwrap()
    })
}

/// The ASAP7 RVT TT kit (`SC_ASAP7`): its five Liberty files in one library. Its flops store
/// the complement of their data pin (`next_state : "!D"`).
pub fn asap7_libs() -> &'static LibSet {
    static S: OnceLock<LibSet> = OnceLock::new();
    S.get_or_init(|| {
        let dir = craft_testdata::asap7();
        let groups = [
            "INVBUF_RVT_TT_nldm_220122",
            "SIMPLE_RVT_TT_nldm_211120",
            "AO_RVT_TT_nldm_211120",
            "OA_RVT_TT_nldm_211120",
            "SEQ_RVT_TT_nldm_220123",
        ];
        let libs: Vec<SourceFile> = groups
            .iter()
            .map(|g| file(&dir.join(format!("asap7sc7p5t_{g}.lib"))))
            .collect();
        let inputs = LibInputs {
            liberty: libs[0].clone(),
            tech_lef: file(&dir.join("asap7_tech_1x_201209.lef")),
            cell_lefs: vec![file(&dir.join("asap7sc7p5t_28_R_1x_220121a.lef"))],
        };
        let built = build_multi(&inputs, &libs[1..], &FitKnobs::default(), "test").unwrap();
        let lib = LoadedLib {
            path: "asap7".to_owned(),
            digest: [0; 32],
            library: Arc::new(built.library),
        };
        LibSet::from_libraries("tt", vec![lib]).unwrap()
    })
}

/// The match library of [`asap7_libs`] with the `dont_use` of the corpus kit.
pub fn asap7_match_lib() -> &'static MatchLib {
    static M: OnceLock<MatchLib> = OnceLock::new();
    M.get_or_init(|| {
        let globs = ["*x1p*_ASAP7*", "*xp*_ASAP7*", "SDF*"].map(str::to_owned);
        MatchLib::new(asap7_libs(), &DontUse::new(&globs).unwrap()).unwrap()
    })
}

/// The library with pin `B` of `and2_1` an inout pin, which the Liberty of the library has as an
/// input. Its cells and pins are numbered like those of [`libs`].
pub fn libs_with_an_inout_pin() -> &'static LibSet {
    static S: OnceLock<LibSet> = OnceLock::new();
    S.get_or_init(|| {
        let dir = craft_testdata::sky130_hd();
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

/// The library of [`libs`] in which `dfbbp_1` is a flop with an enable and a synchronous reset
/// and no asynchronous control: the enable on `RESET_B` (active high), the reset on `SET_B`
/// (active low), the next state `RESET_B ? (SET_B ? D : 0) : Q` when `en_first` (the enable
/// wins) and `!SET_B ? 0 : (RESET_B ? D : Q)` otherwise, at an area of 15. Its cells and pins
/// are numbered like those of [`libs`]; only its function tells what its pins do.
pub fn libs_with_a_sync_reset_flop(en_first: bool) -> LibSet {
    let mut library = (*libs().libs[0].library).clone();
    for m in &mut library.masters {
        if m.name != "sky130_fd_sc_hd__dfbbp_1" {
            continue;
        }
        let pin =
            |n: &str| u16::try_from(m.pins.iter().position(|p| p.name == n).unwrap()).unwrap();
        let (d, e, r) = (pin("D"), pin("RESET_B"), pin("SET_B"));
        let vars = vec![FnVar::Pin(d), FnVar::Pin(e), FnVar::Pin(r), FnVar::State(0)];
        let mut bits = 0u64;
        for row in 0..16u64 {
            let (dv, ev, rv, q) = (row & 1 == 1, row & 2 == 2, row & 4 == 4, row & 8 == 8);
            let next = if en_first {
                if ev { rv && dv } else { q }
            } else if !rv {
                false
            } else if ev {
                dv
            } else {
                q
            };
            bits |= u64::from(next) << row;
        }
        m.area_um2 = Some(15.0);
        let s = m.seq.as_mut().unwrap();
        s.next_state = Some(Function::TruthTable { vars, bits });
        s.clear = None;
        s.preset = None;
    }
    let lib = LoadedLib {
        path: "sky130-sync-reset".to_owned(),
        digest: [0; 32],
        library: Arc::new(library),
    };
    LibSet::from_libraries("tt", vec![lib]).unwrap()
}

/// The module `top` of `ir` with every instance copied into it, with no region tags.
pub fn inline_flat(
    ir: &craft_bit::BitIr,
    top: craft_bit::BModuleId,
) -> Result<craft_bit::BitIr, craft_api::diag::Diagnostic> {
    let plan = sc_synth::inline::plan_flat(ir, top, &[], None)?;
    sc_synth::inline::build_flat(&plan, None)
}
