//! The anatomy file of a rule check (`anatomy_out`) and the instance file (`instances_out`):
//! the facts about where each violation lies, which `sc-drc` finds
//! (`sc_drc::anatomy`), written for the routability score (`bench place-eval --route`).
//!
//! `anatomy_out` has per violation, in the order of `violations_out`, the gap in DBU to the
//! nearest signal pin shape on the layer of the violation (none within half a micron: empty),
//! whether a supply is involved (`1` or `0`) and the master under the centre of its rectangle
//! (none: empty). `instances_out` has per placed library instance its master and its box in
//! DBU. The violations are answered in parallel tasks of 4096, joined in order.

use std::fmt::Write as _;

use sc_api::diag::Diagnostic;
use sc_drc::Violation;
use sc_drc::anatomy::{Locator, cell_boxes, involves_supply, signal_pin_shapes};
use sc_kernel::try_map;

/// The farthest a pin shape is looked for, as a share of a micron: beyond it the answer is
/// "none".
const GAP_CAP_DIV: i64 = 2;
/// The violations per task.
const GRAIN: usize = 4096;

/// The anatomy file of `violations`.
///
/// # Errors
/// An error of the supply or shape extraction.
pub(super) fn anatomy_text(
    d: &sc_db::Design,
    libs: &sc_db::LibSet,
    violations: &[Violation],
) -> Result<String, Diagnostic> {
    let dbu = i64::from(libs.dbu_per_micron());
    let cap = i32::try_from(dbu / GAP_CAP_DIV).unwrap_or(i32::MAX);
    let pins = sc_floorplan::pdn::supply::supply_pins(d)?;
    let nets: Vec<u32> = pins.iter().map(|s| s.net.raw()).collect();
    let supply = |_: u32, pin: &str| {
        pins.iter()
            .find(|s| s.pins.iter().any(|p| p == pin))
            .map(|s| s.net.raw())
    };
    let shapes = signal_pin_shapes(d, libs, &supply, &nets)?;
    let boxes = cell_boxes(d, libs);
    let loc = Locator::new(libs, libs.dbu_per_micron(), &shapes, &boxes, cap)?;
    drop(shapes);
    let chunks: Vec<&[Violation]> = violations.chunks(GRAIN).collect();
    let parts = try_map(&chunks, |_, part| {
        let mut out = String::new();
        for v in *part {
            let w = loc.locate(v);
            if let Some(g) = w.gap {
                let _ = write!(out, "{g}");
            }
            let _ = write!(out, "\t{}\t", u8::from(involves_supply(v, &nets)));
            if let Some(i) = w.cell {
                out.push_str(&boxes[i].master);
            }
            out.push('\n');
        }
        Ok(out)
    })?;
    Ok(format!("pin_gap\tsupply\tcell\n{}", parts.concat()))
}

/// The instance file: a header, then per placed library instance its master and the lower-left
/// and upper-right corner of its box in DBU, in instance order.
pub(super) fn instances_text(d: &sc_db::Design, libs: &sc_db::LibSet) -> String {
    let mut t = String::from("master\txlo\tylo\txhi\tyhi\n");
    for b in cell_boxes(d, libs) {
        let _ = writeln!(
            t,
            "{}\t{}\t{}\t{}\t{}",
            b.master, b.rect.lo.x, b.rect.lo.y, b.rect.hi.x, b.rect.hi.y
        );
    }
    t
}
