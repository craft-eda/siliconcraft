//! The one rule for which terminal drives its net: every check that asks calls this module.

use std::collections::BTreeMap;

use sc_core::id::{PinId, PortId};
use sc_core::names::NameLookup;

use crate::library::{MasterPin, PinDirection, PinUse};
use crate::{Design, LibSet, MasterRef, PortDir};

/// What a terminal does on its net.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PinRole {
    /// An output pin, an input port of the module.
    Driver,
    /// It reads the net.
    Sink,
    /// A bidirectional terminal: it drives only when no [`PinRole::Driver`] is on the net.
    DriverIfAlone,
    /// A supply or internal pin, a pin its master does not have.
    Unknown,
}

impl PinRole {
    /// The role of a library master pin (a supply pin is bidirectional there: `Unknown`).
    #[must_use]
    pub fn of_master_pin(p: &MasterPin) -> PinRole {
        match p.direction {
            _ if matches!(p.use_, PinUse::Power | PinUse::Ground) => PinRole::Unknown,
            PinDirection::Input => PinRole::Sink,
            PinDirection::Output => PinRole::Driver,
            PinDirection::Inout => PinRole::DriverIfAlone,
            PinDirection::Internal => PinRole::Unknown,
        }
    }

    /// The role of an instance pin for a port of its module (the net outside).
    #[must_use]
    pub fn of_instance_port(dir: PortDir) -> PinRole {
        match dir {
            PortDir::Input => PinRole::Sink,
            PortDir::Output => PinRole::Driver,
            PortDir::Inout => PinRole::DriverIfAlone,
        }
    }

    /// The role of a port of the module on the net inside.
    #[must_use]
    pub fn of_top_port(dir: PortDir) -> PinRole {
        match dir {
            PortDir::Input => PinRole::Driver,
            PortDir::Output => PinRole::Sink,
            PortDir::Inout => PinRole::DriverIfAlone,
        }
    }

    /// Whether the terminal drives its net, given whether a strong driver or a constant is on
    /// it: a `Driver` always, a `DriverIfAlone` only when nothing else drives the net.
    #[must_use]
    pub fn drives(self, strong_on_net: bool) -> bool {
        match self {
            PinRole::Driver => true,
            PinRole::DriverIfAlone => !strong_on_net,
            PinRole::Sink | PinRole::Unknown => false,
        }
    }

    /// Whether the terminal may drive a net (for a pin with no net: which pins are outputs).
    #[must_use]
    pub fn may_drive(self) -> bool {
        matches!(self, PinRole::Driver | PinRole::DriverIfAlone)
    }
}

/// The ports of the design by `(module, name, bit)`, with their direction.
pub type PortDirs = BTreeMap<(u32, u32, Option<i32>), PortDir>;

/// The directions of the ports of every module, for the pins of module instances.
#[must_use]
pub fn port_dirs(d: &Design) -> PortDirs {
    port_dirs_of(d, (0..d.ports.len()).filter(|&i| *d.ports.alive.get(i)))
}

/// The directions of the live ports with the given rows.
#[must_use]
pub fn port_dirs_of(d: &Design, rows: impl Iterator<Item = u32>) -> PortDirs {
    let t = &d.ports;
    rows.map(|i| {
        let id = PortId::new(i);
        (
            (t.module.get(i).raw(), t.name.get(i).raw(), t.bit_of(id)),
            *t.dir.get(i),
        )
    })
    .collect()
}

/// The role of a pin of an instance (a cell with no library set has no known pins).
#[must_use]
pub fn pin_role(d: &Design, libs: Option<&LibSet>, dirs: &PortDirs, pin: PinId) -> PinRole {
    let t = &d.pins;
    let name = *t.port.get(pin.raw());
    match *d.insts.master.get(t.inst.get(pin.raw()).raw()) {
        MasterRef::LibCell(c) => libs.map_or(PinRole::Unknown, |libs| {
            let text = d.name(name);
            let m = libs.master(c);
            m.pins
                .binary_search_by(|p| p.name.as_str().cmp(text))
                .map_or(PinRole::Unknown, |i| PinRole::of_master_pin(&m.pins[i]))
        }),
        MasterRef::Module(m) => dirs
            .get(&(m.raw(), name.raw(), t.bit_of(pin)))
            .map_or(PinRole::Unknown, |&dir| PinRole::of_instance_port(dir)),
    }
}

/// Whether a terminal of the net is a `Driver`: the net has a strong driver, and a
/// bidirectional terminal does not drive it (see [`PinRole::drives`]). One pass, no allocation.
#[must_use]
pub fn has_driver(
    d: &Design,
    libs: Option<&LibSet>,
    dirs: &PortDirs,
    pins: &[PinId],
    ports: &[PortId],
) -> bool {
    pins.iter()
        .any(|&p| pin_role(d, libs, dirs, p) == PinRole::Driver)
        || ports
            .iter()
            .any(|&q| PinRole::of_top_port(*d.ports.dir.get(q.raw())) == PinRole::Driver)
}
