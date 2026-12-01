//! The die of a variant with memory macros: the macro area plus the standard-cell area at the
//! kit utilisation.
//!
//! `floorplan.init` takes one utilisation for the cells and the blocks together. With 24 SRAM
//! macros that dwarf the cells, 0.5 over both leaves the cells at 0.12 and the die far larger
//! than the macro placer and the router need. The harness therefore sizes the core as
//!
//! `core = sum over macros (macro area grown by the halo and the channel) + cell area / utilisation`
//!
//! and hands `floorplan.init` the utilisation that gives that core:
//! `(cell area + macro area) / core`. A design with no macro keeps the utilisation of the
//! corpus and its die is unchanged.

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::path::PathBuf;

use anyhow::{Context, Result, bail};

use crate::synth_area::{CellKind, LibCell, LibCells, design_totals};

/// One macro master of the design: its size in microns and its instance count.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct MacroUse {
    pub(crate) width_um: f64,
    pub(crate) height_um: f64,
    pub(crate) count: u64,
}

/// The area the instances of a master take on the die, in um2: each outline grown by the larger
/// of the halo on both sides and the channel to its neighbours, in each direction. The channel
/// is the minimum gap between two macros, so each macro owns half of it per side, and the halo
/// lies inside it.
pub(crate) fn footprint_um2(m: &MacroUse, halo_um: f64, channel_um: [f64; 2]) -> f64 {
    let gx = (2.0 * halo_um).max(channel_um[0]);
    let gy = (2.0 * halo_um).max(channel_um[1]);
    #[allow(clippy::cast_precision_loss, reason = "a count of instances")]
    let n = m.count as f64;
    n * (m.width_um + gx) * (m.height_um + gy)
}

/// The `utilisation` of `floorplan.init` that gives a core of the footprint of the macros plus
/// `cell_um2 / utilisation`. `None` when the design has no macro.
pub(crate) fn effective_utilisation(
    cell_um2: f64,
    macros: &[MacroUse],
    halo_um: f64,
    channel_um: [f64; 2],
    utilisation: f64,
) -> Option<f64> {
    if macros.iter().all(|m| m.count == 0) {
        return None;
    }
    let footprint: f64 = macros
        .iter()
        .map(|m| footprint_um2(m, halo_um, channel_um))
        .sum();
    #[allow(clippy::cast_precision_loss, reason = "a count of instances")]
    let raw: f64 = macros
        .iter()
        .map(|m| m.count as f64 * m.width_um * m.height_um)
        .sum();
    let core = footprint + cell_um2 / utilisation;
    Some((cell_um2 + raw) / core)
}

/// The `SIZE w BY h` of each `MACRO` of a LEF file, in microns.
pub(crate) fn lef_sizes(lef: &str) -> BTreeMap<String, (f64, f64)> {
    let mut out = BTreeMap::new();
    let mut current: Option<String> = None;
    for l in lef.lines() {
        let w: Vec<&str> = l.split_whitespace().collect();
        match w.as_slice() {
            ["MACRO", name, ..] => current = Some((*name).to_owned()),
            ["SIZE", x, "BY", y, ..] => {
                if let (Some(n), Ok(x), Ok(y)) = (&current, x.parse::<f64>(), y.parse::<f64>()) {
                    out.insert(n.clone(), (x, y));
                }
            }
            _ => {}
        }
    }
    out
}

/// The area of the standard cells of `netlist` (`kit_cells`) and the macro masters of the LEF
/// files with their instance counts in it.
pub(crate) fn macro_uses(
    netlist: &str,
    kit_cells: &LibCells,
    lefs: &[PathBuf],
) -> Result<(f64, Vec<MacroUse>)> {
    let cells = design_totals(netlist, kit_cells)?.area;
    let mut uses = Vec::new();
    for f in lefs {
        let text =
            std::fs::read_to_string(f).with_context(|| format!("cannot read {}", f.display()))?;
        for (name, (width_um, height_um)) in lef_sizes(&text) {
            let mut one = LibCells::new();
            one.insert(
                name,
                LibCell {
                    area: 0.0,
                    kind: CellKind::Other,
                    class: "",
                },
            );
            let count = design_totals(netlist, &one)?.cells;
            if count > 0 {
                uses.push(MacroUse {
                    width_um,
                    height_um,
                    count,
                });
            }
        }
    }
    Ok((cells, uses))
}

/// Replaces the `utilisation` of the `floorplan.init` step in the text of a flow file.
pub(crate) fn with_utilisation(flow: &str, utilisation: f64) -> Result<String> {
    let mut out = String::with_capacity(flow.len() + 16);
    let mut in_floorplan = false;
    let mut done = false;
    for l in flow.split_inclusive('\n') {
        if l.starts_with("[[step]]") {
            in_floorplan = false;
        }
        if l.trim() == "command = \"floorplan.init\"" {
            in_floorplan = true;
        }
        if in_floorplan && l.starts_with("params = ") && !done {
            let Some(at) = l.find("utilisation = ") else {
                bail!("the floorplan.init step has no utilisation: {l}");
            };
            let rest = &l[at + "utilisation = ".len()..];
            let end = rest.find([',', ' ', '}']).unwrap_or(rest.len());
            out.push_str(&l[..at]);
            write!(out, "utilisation = {utilisation:?}")?;
            out.push_str(&rest[end..]);
            done = true;
            continue;
        }
        out.push_str(l);
    }
    if !done {
        bail!("the flow has no floorplan.init step with parameters");
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn m(w: f64, h: f64, n: u64) -> MacroUse {
        MacroUse {
            width_um: w,
            height_um: h,
            count: n,
        }
    }

    #[test]
    fn the_core_is_the_macro_footprint_plus_the_cells_at_the_utilisation() {
        // Two macros of 700 x 500 with a channel of 80 and a halo of 2: footprint 780 x 580 each.
        // Cells 1.85 mm2 at 0.5: 3.7 mm2. Core = 2 * 452400 + 3.7e6 = 4_604_800 um2.
        let macros = [m(700.0, 500.0, 2)];
        let cell = 1.85e6;
        let u = effective_utilisation(cell, &macros, 2.0, [80.0, 80.0], 0.5).unwrap();
        let raw = 2.0 * 700.0 * 500.0;
        let core = (cell + raw) / u;
        assert!((core - 4_604_800.0).abs() < 1e-3, "{core}");
        // The cells sit at 0.5 of what the macros leave.
        let left = core - 2.0 * 780.0 * 580.0;
        assert!((cell / left - 0.5).abs() < 1e-12, "{}", cell / left);
    }

    #[test]
    fn the_halo_counts_when_it_exceeds_the_channel() {
        let a = footprint_um2(&m(100.0, 100.0, 1), 50.0, [20.0, 20.0]);
        assert!((a - 200.0 * 200.0).abs() < 1e-9, "{a}");
    }

    #[test]
    fn a_design_without_macros_has_no_effective_utilisation() {
        assert_eq!(
            effective_utilisation(1e6, &[], 2.0, [80.0, 80.0], 0.5),
            None
        );
    }

    #[test]
    fn lef_sizes_are_read_per_macro() {
        let lef = "MACRO a\n  CLASS BLOCK ;\n  SIZE 12.5 BY 7 ;\nEND a\nMACRO b\n  SIZE 3 BY 4 ;\nEND b\n";
        let s = lef_sizes(lef);
        assert_eq!(s["a"], (12.5, 7.0));
        assert_eq!(s["b"], (3.0, 4.0));
    }

    #[test]
    fn the_flow_gets_the_utilisation_in_the_floorplan_step_only() {
        let flow = "[[step]]\npath = \"x\"\ncommand = \"place.global\"\nparams = { utilisation = 0.5 }\n\n[[step]]\npath = \"floorplan\"\ncommand = \"floorplan.init\"\nparams = { aspect_ratio = 1.0, utilisation = 0.5 }\n";
        let out = with_utilisation(flow, 0.25).unwrap();
        assert!(
            out.contains("command = \"place.global\"\nparams = { utilisation = 0.5 }"),
            "{out}"
        );
        assert!(
            out.contains("aspect_ratio = 1.0, utilisation = 0.25 }"),
            "{out}"
        );
        assert!(with_utilisation("[[step]]\ncommand = \"a\"\n", 0.3).is_err());
    }

    #[test]
    fn macros_and_cells_are_counted_from_the_netlist() {
        let dir = std::env::temp_dir().join(format!("die-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let lef = dir.join("v.lef");
        std::fs::write(&lef, "MACRO ram\n  SIZE 10 BY 20 ;\nEND ram\n").unwrap();
        let mut kit = LibCells::new();
        kit.insert(
            "inv".into(),
            LibCell {
                area: 4.0,
                kind: CellKind::Other,
                class: "",
            },
        );
        let nl = "module leaf (a);\n  ram r (.a(a));\n  inv g (.A(a));\nendmodule\nmodule top (a);\n  leaf u0 (.a(a));\n  leaf u1 (.a(a));\n  inv g (.A(a));\nendmodule\n";
        let (cells, uses) = macro_uses(nl, &kit, &[lef]).unwrap();
        assert!((cells - 12.0).abs() < 1e-9, "{cells}");
        assert_eq!(uses, vec![m(10.0, 20.0, 2)]);
        std::fs::remove_dir_all(&dir).ok();
    }
}
