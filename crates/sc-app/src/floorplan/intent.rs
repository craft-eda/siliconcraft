//! The supply nets of the power grid and the pad ring against the power intent record.
//!
//! The checks are in `sc_floorplan::supply_intent` and work on plain data; this module makes
//! that data from the record. Without a record nothing is checked.

use std::collections::BTreeSet;

use craft_api::diag::Diagnostic;
use craft_db::Design;
use sc_floorplan::codes::DOMAIN_NO_TOP_SUPPLY;
use sc_floorplan::supply_intent::{DomainSupplies, SupplyIntent, check_grid, check_pads};
use sc_pins::IoRules;
use sc_power_intent::PowerIntent;
use sc_upf::Intent;
use sc_upf::model::{Function, Ref};

/// The supply nets and ports of the top scope and the primary supplies of the domains.
///
/// A name below the top scope is not a net of the grid, which names nets of the top module.
pub(crate) fn supply_intent(i: &Intent) -> SupplyIntent {
    let top = |r: &Ref| r.handle.is_empty() && r.path.segments().count() == 1;
    let name = |r: &Ref| r.path.as_flat().to_owned();
    let nets: BTreeSet<String> = i
        .supply_nets
        .iter()
        .filter(|n| n.model.is_none() && n.scope.is_root())
        .map(|n| n.item.name.clone())
        .collect();
    let mut ports = Vec::new();
    for p in i
        .supply_ports
        .iter()
        .filter(|p| p.model.is_none() && p.scope.is_root())
    {
        let net = i
            .net_connections
            .iter()
            .filter(|c| top(&c.item.connection.net))
            .find(|c| {
                c.item
                    .connection
                    .ports
                    .iter()
                    .any(|q| q.as_flat() == p.item.name)
            })
            .map(|c| name(&c.item.connection.net));
        ports.push((p.item.name.clone(), net));
    }
    let mut domains = Vec::new();
    for d in &i.domains {
        let mut s = DomainSupplies {
            name: d.domain.name.as_flat().to_owned(),
            ..DomainSupplies::default()
        };
        let primary = d.handles.iter().find(|h| h.handle == "primary");
        // The functions may be set on the handle itself (`create_supply_set PD.primary`).
        let own = Ref {
            path: d.domain.name.clone(),
            handle: vec!["primary".to_owned()],
        };
        for set in primary
            .iter()
            .flat_map(|h| &h.sets)
            .chain(std::iter::once(&own))
        {
            for f in i.supply_sets.iter().filter(|x| x.item.name == *set) {
                for (func, net) in &f.item.functions {
                    if !top(net) {
                        continue;
                    }
                    match func {
                        Function::Power => s.power.insert(name(net)),
                        Function::Ground => s.ground.insert(name(net)),
                        _ => false,
                    };
                }
            }
        }
        domains.push(s);
    }
    SupplyIntent {
        nets,
        ports,
        domains,
    }
}

/// The first of `found` as the error, with the number of the others.
fn first(found: Vec<Diagnostic>) -> Result<(), Diagnostic> {
    let mut it = found.into_iter();
    let Some(mut e) = it.next() else {
        return Ok(());
    };
    let more = it.count();
    if more > 0 {
        e.message = format!(
            "{} (and {more} more findings against the power intent)",
            e.message
        );
    }
    Err(e)
}

/// The notes of the grid check: a domain with no supply net of the top scope is left out of
/// the comparison of the supply rules, and the note (`FLP0158`) names it.
pub(crate) fn grid_notes(design: &Design) -> Vec<Diagnostic> {
    let (Some(rec), Some(_)) = (PowerIntent::of(design), sc_floorplan::pdn::data_of(design)) else {
        return Vec::new();
    };
    supply_intent(&rec.intent)
        .domains
        .iter()
        .filter(|d| d.power.is_empty() && d.ground.is_empty())
        .map(|d| {
            Diagnostic::new(
                DOMAIN_NO_TOP_SUPPLY,
                format!(
                    "the primary supply of the power domain `{}` has no supply net of the top scope, so the supply rules are not compared for it",
                    d.name
                ),
            )
        })
        .collect()
}

/// Checks the supply rules of the power grid of `design` against its power intent record.
///
/// # Errors
/// `FLP0155` to `FLP0157`.
pub(crate) fn grid(design: &Design) -> Result<(), Diagnostic> {
    let (Some(rec), Some(data)) = (PowerIntent::of(design), sc_floorplan::pdn::data_of(design))
    else {
        return Ok(());
    };
    first(check_grid(data, &supply_intent(&rec.intent)))
}

/// Checks the supply nets of the pad rules `io` against the power intent record of `design`.
///
/// # Errors
/// `FLP0155`.
pub(crate) fn pads(design: &Design, io: &IoRules) -> Result<(), Diagnostic> {
    let Some(rec) = PowerIntent::of(design) else {
        return Ok(());
    };
    first(check_pads(io, &supply_intent(&rec.intent)))
}

/// [`pads`] for the rules stored in the design.
///
/// # Errors
/// `FLP0155`.
pub(crate) fn stored_pads(design: &Design) -> Result<(), Diagnostic> {
    match sc_pins::record_of(design).and_then(|r| r.io.as_ref()) {
        Some(io) => pads(design, io),
        None => Ok(()),
    }
}
