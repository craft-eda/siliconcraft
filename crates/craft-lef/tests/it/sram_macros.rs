//! The efabless sky130 SRAM macros read unmodified: their LEF files use `CLASS BLOCK` with many
//! pins. Needs `SC_SKY130_SRAM` (run inside `nix develop`). The Liberty files of the macros are
//! read by the tests of `craft-liberty`.
#![allow(clippy::unwrap_used, reason = "test code")]

use craft_api::diag::Severity;
use craft_testdata::{SKY130_SRAM_MACROS, sky130_sram};

#[test]
fn lef_files_read() {
    for name in SKY130_SRAM_MACROS {
        let src = std::fs::read(sky130_sram().join(format!("{name}.lef"))).unwrap();
        let (lef, diags) = craft_lef::read(&src, name).unwrap_or_else(|d| panic!("{name}: {d:?}"));
        assert!(
            diags.iter().all(|d| d.severity() != Severity::Error),
            "{name}: {diags:?}"
        );
        assert_eq!(lef.macros.len(), 1);
        assert_eq!(lef.macros[0].class.as_deref(), Some("BLOCK"));
    }
}
