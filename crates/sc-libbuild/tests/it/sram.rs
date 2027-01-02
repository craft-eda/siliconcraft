//! The lib build on the efabless sky130 SRAM macros, unmodified: bus pins become bit pins.
//! Needs `SC_SKY130_HD` and `SC_SKY130_SRAM` (run inside `nix develop`).
#![allow(clippy::unwrap_used, reason = "test code")]

use craft_api::diag::Severity;
use craft_db::library::{ArcKind, Master, MasterClass, PinDirection, PinUse};
use craft_testdata::{SKY130_SRAM_MACROS, sky130_hd, sky130_sram};
use sc_libbuild::{LibInputs, SourceFile, build};

fn file(path: &std::path::Path) -> SourceFile {
    SourceFile {
        bytes: std::fs::read(path).unwrap(),
        path: path.display().to_string(),
    }
}

fn build_macro(name: &str) -> (Master, Vec<craft_api::diag::Diagnostic>) {
    let sram = sky130_sram();
    let b = build(
        &LibInputs {
            liberty: file(&sram.join(format!("{name}_TT_1p8V_25C.lib"))),
            tech_lef: file(&sky130_hd().join("sky130_fd_sc_hd__nom.tlef")),
            cell_lefs: vec![file(&sram.join(format!("{name}.lef")))],
        },
        "test",
    )
    .unwrap_or_else(|d| panic!("{name}: {d:?}"));
    assert!(
        b.diags.iter().all(|d| d.severity() != Severity::Error),
        "{:?}",
        b.diags
    );
    let m = b.library.masters.iter().find(|m| m.name == name).unwrap();
    (m.clone(), b.diags)
}

#[test]
fn the_32x256_macro_has_bit_pins_and_its_arcs() {
    let (m, diags) = build_macro("sky130_sram_1kbyte_1rw1r_32x256_8");
    assert_eq!(m.class, MasterClass::Block);
    assert!(m.has_liberty);
    assert!(!m.estimated);
    assert!(
        diags.iter().all(|d| d.code().as_str() != "LB0060"),
        "a characterised macro is not marked"
    );
    assert_eq!(m.area_um2, Some(190_712.55));
    // din0 32, dout0 32, addr0 8, wmask0 4, csb0, web0, clk0; dout1 32, addr1 8, csb1, clk1;
    // vccd1, vssd1.
    assert_eq!(m.pins.len(), 32 + 32 + 8 + 4 + 3 + 32 + 8 + 2 + 2);
    let pin = |n: &str| m.pins.iter().position(|p| p.name == n).unwrap();
    let din = &m.pins[pin("din0[31]")];
    assert_eq!(din.direction, PinDirection::Input);
    assert!((din.cap_ff - 6.89).abs() < 1e-9, "{}", din.cap_ff);
    assert!(!din.shapes.is_empty(), "the LEF pin shape is merged");
    assert_eq!(m.pins[pin("clk0")].use_, PinUse::Clock);
    assert_eq!(m.pins[pin("dout1[0]")].direction, PinDirection::Output);

    let kinds = |pin_name: &str| -> Vec<ArcKind> {
        let to = u16::try_from(pin(pin_name)).unwrap();
        m.arcs
            .iter()
            .filter(|a| a.to == to)
            .map(|a| a.kind)
            .collect()
    };
    let d = kinds("din0[5]");
    assert!(
        d.contains(&ArcKind::SetupRising) && d.contains(&ArcKind::HoldRising),
        "{d:?}"
    );
    let q = kinds("dout0[7]");
    assert_eq!(
        q,
        [ArcKind::FallingEdge],
        "one clock-to-q arc per output bit"
    );
}

#[test]
fn all_three_macros_build() {
    for name in SKY130_SRAM_MACROS {
        let (m, _) = build_macro(name);
        let arcs_to_outputs = m
            .arcs
            .iter()
            .filter(|a| a.kind == ArcKind::FallingEdge)
            .count();
        let out_bits = m
            .pins
            .iter()
            .filter(|p| p.direction == PinDirection::Output && p.use_ == PinUse::Signal)
            .count();
        assert_eq!(arcs_to_outputs, out_bits, "{name}");
    }
}
