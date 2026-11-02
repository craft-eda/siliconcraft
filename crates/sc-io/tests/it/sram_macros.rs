//! The efabless sky130 SRAM macros read unmodified: their Liberty files use `type`, `bus` and
//! `pin` groups with ranges, and their LEF files use `CLASS BLOCK` with many pins. Needs
//! `SC_SKY130_SRAM` (run inside `nix develop`).
#![allow(clippy::unwrap_used, reason = "test code")]

use sc_api::diag::Severity;
use sc_io::liberty::{self, BusKind};
use sc_io::testdata::{SKY130_SRAM_MACROS, sky130_sram};

#[test]
fn liberty_files_read_with_their_buses() {
    for name in SKY130_SRAM_MACROS {
        let path = sky130_sram().join(format!("{name}_TT_1p8V_25C.lib"));
        let src = std::fs::read(&path).unwrap();
        let (lib, diags) = liberty::read(&src, name).unwrap_or_else(|d| panic!("{name}: {d:?}"));
        assert!(
            diags.iter().all(|d| d.severity() != Severity::Error),
            "{name}: {diags:?}"
        );
        let unknown: Vec<&str> = diags
            .iter()
            .filter(|d| d.code().as_str() == "LIB0006")
            .map(|d| d.message.as_str())
            .collect();
        assert_eq!(unknown, Vec::<&str>::new(), "{name}: unknown constructs");
        assert_eq!(lib.types.len(), 3, "{name}");
        assert_eq!(lib.cells.len(), 1, "{name}");
        let cell = &lib.cells[0];
        let buses: Vec<&str> = cell.buses.iter().map(|b| b.attrs.name.as_str()).collect();
        assert_eq!(
            buses,
            ["din0", "dout0", "addr0", "wmask0", "dout1", "addr1"],
            "{name}"
        );
        assert!(cell.buses.iter().all(|b| b.kind == BusKind::Bus));
        let din = &cell.buses[0];
        assert_eq!(din.bus_type.as_ref().unwrap().value, "data");
        assert_eq!(din.attrs.direction.as_deref(), Some("input"));
        assert_eq!(din.pins.len(), 1);
        assert_eq!(din.pins[0].timing.len(), 2, "setup and hold");
        let scalar: Vec<&str> = cell.pins.iter().map(|p| p.name.as_str()).collect();
        assert_eq!(scalar, ["csb0", "web0", "clk0", "csb1", "clk1"], "{name}");
    }
}

#[test]
fn lef_files_read() {
    for name in SKY130_SRAM_MACROS {
        let src = std::fs::read(sky130_sram().join(format!("{name}.lef"))).unwrap();
        let (lef, diags) = sc_io::lef::read(&src, name).unwrap_or_else(|d| panic!("{name}: {d:?}"));
        assert!(
            diags.iter().all(|d| d.severity() != Severity::Error),
            "{name}: {diags:?}"
        );
        assert_eq!(lef.macros.len(), 1);
        assert_eq!(lef.macros[0].class.as_deref(), Some("BLOCK"));
    }
}
