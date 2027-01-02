//! Library sets and black-box entries for the tests of the cells.

#![allow(clippy::unwrap_used, reason = "test code")]

use std::sync::Arc;

use craft_core::geom::Point;
use craft_core::id::{FootprintId, LibCellId, SiteId};
use craft_db::library::{
    DelayKind, Footprint, Master, MasterClass, MasterFrame, MasterLowPower, MasterPin, PinAntenna,
    PinDirection, PinLowPower, PinPulse, PinThresholds, PinUse, RelatedPins, Site, SiteClass,
    Symmetry,
};
use craft_db::{LibSet, LoadedLib};
use craft_frontend::cells::BlackBox;

/// A pin written as `name:i`, `:c` (a clock), `:o`, `:p` (a pad) or `:v` (a supply).
fn pin(text: &str) -> MasterPin {
    let (name, kind) = text.split_once(':').unwrap();
    let (direction, use_) = match kind {
        "i" => (PinDirection::Input, PinUse::Signal),
        "c" => (PinDirection::Input, PinUse::Clock),
        "o" => (PinDirection::Output, PinUse::Signal),
        "p" => (PinDirection::Inout, PinUse::Signal),
        "v" => (PinDirection::Inout, PinUse::Power),
        other => panic!("{other}"),
    };
    MasterPin {
        must_join_ports: Vec::new(),
        via_in_pin_only: false,
        name: name.to_owned(),
        direction,
        use_,
        cap_ff: 0.0,
        rise_cap_ff: None,
        fall_cap_ff: None,
        max_transition_ps: None,
        max_cap_ff: None,
        max_fanout: None,
        fanout_load: None,
        function: None,
        three_state: None,
        thresholds: PinThresholds::default(),
        shapes: Vec::new(),
        pad: None,
        antenna: PinAntenna::default(),
        internal: Vec::new(),
        supply: None,
        related: RelatedPins::default(),
        power_down: None,
        low_power: PinLowPower::default(),
        pulse: PinPulse::default(),
    }
}

/// A cell with the pins `pins`, each as [`pin`] reads it.
pub(crate) fn cell(name: &str, pins: &str) -> Master {
    Master {
        fixed_mask: false,
        mask_shift: Vec::new(),
        name: name.to_owned(),
        class: MasterClass::Core,
        size: Point { x: 460, y: 2720 },
        site: Some(SiteId::new(0)),
        symmetry: Symmetry::default(),
        area_um2: None,
        dont_use: false,
        special: Vec::new(),
        has_liberty: false,
        liberty_footprint: None,
        vt_class: None,
        estimated: false,
        buses: Vec::new(),
        pins: pins.split_whitespace().map(pin).collect(),
        obstructions: Vec::new(),
        seq: None,
        arcs: Vec::new(),
        family: None,
        footprint: FootprintId::new(0),
        io: None,
        frame: MasterFrame::default(),
        leakage_nw: None,
        leakage_states: Vec::new(),
        low_power: MasterLowPower::default(),
    }
}

/// A library set of the cells `masters`, which are sorted by name, each with its pins sorted by name.
pub(crate) fn library(masters: Vec<Master>) -> LibSet {
    let members = (0..).take(masters.len()).map(LibCellId::new).collect();
    let library = craft_db::library::Library {
        fixed_mask: false,
        mask_shift: Vec::new(),
        rcx_rules: None,
        rc_model: None,
        extra: craft_db::library::LibraryExtra::default(),
        route: craft_db::library::RouteRules::default(),
        name: "cells".to_owned(),
        dbu_per_micron: 1000,
        manufacturing_grid: 5,
        delay: DelayKind::Unit { delay_ps: 1.0 },
        ref_slew: None,
        thresholds: craft_db::library::Thresholds::default(),
        design_rules: craft_db::library::DesignRules::default(),
        wire_loads: craft_db::library::WireLoads::default(),
        nom_voltage_v: None,
        operating_conditions: Vec::new(),
        default_operating_conditions: None,
        source_units: None,
        inputs: Vec::new(),
        layers: Vec::new(),
        sites: vec![Site {
            name: "unit".to_owned(),
            class: SiteClass::Core,
            size: Point { x: 460, y: 2720 },
            symmetry: Symmetry::default(),
        }],
        masters,
        families: Vec::new(),
        footprints: vec![Footprint { members }],
    };
    let loaded = LoadedLib {
        path: "cells.sclib".to_owned(),
        digest: [7; 32],
        library: Arc::new(library),
    };
    LibSet::from_libraries("tt", vec![loaded]).unwrap()
}

/// An entry `module(NAME=VALUE ...; ignored ...) = cell`.
pub(crate) fn entry(
    module: &str,
    parameters: &[(&str, &str)],
    ignore: &[&str],
    cell: &str,
) -> BlackBox {
    let owned = |(n, v): &(&str, &str)| ((*n).to_owned(), (*v).to_owned());
    BlackBox {
        module: module.to_owned(),
        parameters: parameters.iter().map(owned).collect(),
        ignore: ignore.iter().map(|n| (*n).to_owned()).collect(),
        cell: cell.to_owned(),
    }
}
