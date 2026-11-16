//! The I/O tables of the pin rule file on the sky130 `sky130_ef_io` library (needs
//! `SC_SKY130_IO` and `SC_SKY130_HD`): a ring for a small top module is read and stored, and a role the library cannot give is refused with both sides in the message.
#![allow(clippy::unwrap_used, reason = "test code")]

use serde_json::json;

use crate::io_cells::sky130;
use crate::timing_driven::run;

/// The example of the pin rule file reference page.
const RING: &str = r#"
[io]
offset_um = 0.0

[io_cells]
corner = "sky130_ef_io__corner_pad"
fillers = ["sky130_ef_io__com_bus_slice_20um", "sky130_ef_io__com_bus_slice_10um",
           "sky130_ef_io__com_bus_slice_5um", "sky130_ef_io__com_bus_slice_1um"]
core_power = "sky130_ef_io__vccd_lvc_clamped_pad"
core_ground = "sky130_ef_io__vssd_lvc_clamped_pad"
io_power = "sky130_ef_io__vddio_hvc_clamped_pad"
io_ground = "sky130_ef_io__vssio_hvc_clamped_pad"

[io_supply_nets]
core_power = "VDD"
core_ground = "VSS"
io_power = "VDDIO"
io_ground = "VSSIO"

[io_ring_nets]
VCCD = "VDD"
VSSD = "VSS"
VDDIO = "VDDIO"
VSSIO = "VSSIO"

[[io_group]]
name = "left_bus"
guide = "left"
ports = ["d[*]"]
ordered = true
spacing = "even"

[[io_pad]]
port = "clk"
guide = "top"
at_um = 400.0

[[io_supply]]
name = "vdd_l0"
role = "core_power"
guide = "left"
after = "d[7]"

[[io_supply]]
name = "vss_l0"
role = "core_ground"
guide = "left"
after = "vdd_l0"
"#;

fn netlist(reg: &sc_app::Registry, ctx: &mut sc_kernel::Ctx, dir: &std::path::Path) {
    let v = dir.join("top.v");
    std::fs::write(
        &v,
        "module top (clk, d, q);\n  input clk;\n  input [7:0] d;\n  output q;\n  assign q = d[0];\nendmodule\n",
    )
    .unwrap();
    run(reg, "io.read_verilog", ctx, json!({"files": [v]})).unwrap();
    let _ = ctx.env.events.take_sorted();
}

fn rules(dir: &std::path::Path, name: &str, text: &str) -> serde_json::Value {
    let p = dir.join(name);
    std::fs::write(&p, text).unwrap();
    json!({"file": p})
}

#[test]
fn a_ring_on_sky130_ef_io_is_read_and_stored() {
    let (mut ctx, reg) = sky130();
    let dir = tempfile::tempdir().unwrap();
    netlist(&reg, &mut ctx, dir.path());
    let p = rules(dir.path(), "ring.toml", RING);
    let out = run(&reg, "floorplan.pin_rules", &mut ctx, p).unwrap();
    assert_eq!(
        (&out["io_groups"], &out["io_pads"], &out["io_supplies"]),
        (&json!(1), &json!(1), &json!(2))
    );
    // The pads name no site: the grid is the narrowest filler, with its note.
    let (d, _) = ctx.env.events.take_sorted();
    let notes: Vec<(String, String)> = d
        .into_iter()
        .map(|(_, _, d)| (d.code().as_str().to_owned(), d.message))
        .collect();
    assert_eq!(notes.len(), 1, "{notes:?}");
    assert_eq!(notes[0].0, "PIN0058");
    assert!(
        notes[0].1.contains("1000 DBU (1 um)")
            && notes[0].1.contains("sky130_ef_io__com_bus_slice_1um"),
        "{}",
        notes[0].1
    );
    let snap = ctx.db.snapshot();
    let io = sc_pins::record_of(&snap.design)
        .unwrap()
        .io
        .clone()
        .unwrap();
    assert_eq!(io.groups[0].ports.len(), 8);
    assert_eq!(
        io.supply_cell(sc_pins::SupplyRole::IoGround),
        Some("sky130_ef_io__vssio_hvc_clamped_pad")
    );
    assert_eq!(io.net(sc_pins::SupplyRole::IoPower), Some("VDDIO"));
}

#[test]
fn a_role_the_library_cannot_give_is_refused_with_both_sides() {
    let (mut ctx, reg) = sky130();
    let dir = tempfile::tempdir().unwrap();
    netlist(&reg, &mut ctx, dir.path());
    let epoch = ctx.db.snapshot().epoch;
    let cases = [
        // A signal pad is no corner.
        (
            "[io]\noffset_um = 0.0\n[io_cells]\ncorner = \"sky130_ef_io__gpiov2_pad\"\n",
            "PIN0052",
            "signal pad (decided by a library marker)",
        ),
        // The slices are spacers: corner, filler or break, no bond pad.
        (
            "[io]\noffset_um = 0.0\n[io_cells]\nbond_pad = \"sky130_ef_io__com_bus_slice_1um\"\n",
            "PIN0052",
            "one of corner, filler, break (no marker decides)",
        ),
        // A ground clamp is no power pad.
        (
            "[io]\noffset_um = 0.0\n[io_cells]\nio_power = \"sky130_ef_io__vssio_hvc_clamped_pad\"\n",
            "PIN0052",
            "has no power pin",
        ),
        (
            "[io]\noffset_um = 0.0\n[io_cells]\ncorner = \"sky130_ef_io__nothing\"\n",
            "PIN0051",
            "which no library of the design has",
        ),
    ];
    for (i, (text, code, want)) in cases.into_iter().enumerate() {
        let p = rules(dir.path(), &format!("e{i}.toml"), text);
        let e = run(&reg, "floorplan.pin_rules", &mut ctx, p).unwrap_err();
        assert_eq!(e.code().as_str(), code, "{}", e.message);
        assert!(e.message.contains(want), "{}", e.message);
        assert_eq!(ctx.db.snapshot().epoch, epoch);
    }
}
