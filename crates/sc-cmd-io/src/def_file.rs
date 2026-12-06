//! The one DEF file write of the commands: the flat design with the supply nets of its power grid.

use sc_api::diag::Diagnostic;
use sc_def::{ScanChains, Version};
use sc_floorplan::pdn::data::SupplyUse;
use sc_format::IO0002;
use sc_io::def;

/// Writes the flat `design` as DEF to the file `out` with the supply nets of the power grid,
/// and returns the notes of the writer. The one DEF file write of the commands: `io.write_def`
/// and the trial placement file of the stage `buffer`.
///
/// # Errors
/// The errors of `sc_floorplan::pdn::supply::def_supply_pins`, `sc_floorplan::ring::ring_net_conns`
/// (`FLP0129`, `FLP0130`) and `def::write_ring`, and `IO0002` when the file cannot be written.
pub fn write_def_file(
    design: &sc_db::Design,
    version: Version,
    special_via_form: def::SpecialViaForm,
    out: &str,
    scan: Option<&ScanChains>,
) -> Result<Vec<Diagnostic>, Diagnostic> {
    let supplies: Vec<def::SupplyNet> = sc_floorplan::pdn::supply::def_supply_pins(design)?
        .into_iter()
        .map(|s| def::SupplyNet {
            net: s.net,
            use_: match s.use_ {
                SupplyUse::Power => def::SupplyUse::Power,
                SupplyUse::Ground => def::SupplyUse::Ground,
            },
            pins: s.pins,
        })
        .collect();
    let rings: Vec<def::RingNet> = sc_floorplan::ring::ring_net_conns(design)?
        .into_iter()
        .map(|r| def::RingNet {
            name: r.name,
            use_: match r.use_ {
                sc_db::library::PinUse::Power => def::SupplyUse::Power,
                sc_db::library::PinUse::Ground => def::SupplyUse::Ground,
                _ => def::SupplyUse::Signal,
            },
            conns: r.conns,
        })
        .collect();
    let clock_nets = sc_ctree::ClockTreeRecord::of(design)
        .map(sc_ctree::ClockTreeRecord::clock_nets)
        .unwrap_or_default();
    let opts = def::WriteOptions {
        special_via_form,
        clock_nets: &clock_nets,
    };
    let written = def::write_ring(design, version, &supplies, &rings, opts, scan)?;
    std::fs::write(out, &written.text)
        .map_err(|e| Diagnostic::new(IO0002, format!("cannot write {out}: {e}")))?;
    Ok(written.notes)
}
