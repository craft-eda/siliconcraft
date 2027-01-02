//! The one rule for which terminal drives its net: every check that asks calls this module.

use std::collections::BTreeMap;

use craft_core::id::{PinId, PortId};
use craft_core::names::NameLookup;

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

/// A terminal of a net for [`pick_driver`]: its ID, its role, and whether it is a port of the
/// module (not a pin of an instance).
#[derive(Clone, Copy, Debug)]
pub struct Terminal<I> {
    pub id: I,
    pub role: PinRole,
    pub port: bool,
}

/// The one terminal that drives a net, given whether a strong driver or a constant is on it:
/// among the terminals that drive it (see [`PinRole::drives`]) a port first, else the lowest
/// ID. With a strong driver on the net that is the driver, so the caller reports more than one
/// of those; without one, several bidirectional terminals give one driver and the others read.
#[must_use]
pub fn pick_driver<I: Ord + Copy>(
    strong: bool,
    terms: impl IntoIterator<Item = Terminal<I>>,
) -> Option<I> {
    terms
        .into_iter()
        .filter(|t| t.role.drives(strong))
        .min_by_key(|t| (!t.port, t.id))
        .map(|t| t.id)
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

/// The library pin of a pin of an instance of a library cell: `None` for a module instance, a
/// pin its master does not have, and a design with no library set.
fn master_pin<'a>(d: &Design, libs: Option<&'a LibSet>, pin: PinId) -> Option<&'a MasterPin> {
    let t = &d.pins;
    let MasterRef::LibCell(c) = *d.insts.master.get(t.inst.get(pin.raw()).raw()) else {
        return None;
    };
    let text = d.name(*t.port.get(pin.raw()));
    let m = libs?.master(c);
    m.pins
        .binary_search_by(|p| p.name.as_str().cmp(text))
        .ok()
        .map(|i| &m.pins[i])
}

/// The role of a pin of an instance (a cell with no library set has no known pins).
#[must_use]
pub fn pin_role(d: &Design, libs: Option<&LibSet>, dirs: &PortDirs, pin: PinId) -> PinRole {
    let t = &d.pins;
    match *d.insts.master.get(t.inst.get(pin.raw()).raw()) {
        MasterRef::LibCell(_) => {
            master_pin(d, libs, pin).map_or(PinRole::Unknown, PinRole::of_master_pin)
        }
        MasterRef::Module(m) => dirs
            .get(&(m.raw(), t.port.get(pin.raw()).raw(), t.bit_of(pin)))
            .map_or(PinRole::Unknown, |&dir| PinRole::of_instance_port(dir)),
    }
}

/// Whether the pin is a supply pin of its library master (power or ground): neither a driver
/// nor a load. Other pins with the role `Unknown` are not.
#[must_use]
pub fn is_supply_pin(d: &Design, libs: Option<&LibSet>, pin: PinId) -> bool {
    master_pin(d, libs, pin).is_some_and(|p| matches!(p.use_, PinUse::Power | PinUse::Ground))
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

#[cfg(test)]
mod tests {
    use super::*;

    fn t(id: u32, role: PinRole, port: bool) -> Terminal<u32> {
        Terminal { id, role, port }
    }

    #[test]
    fn the_pick_is_a_port_first_then_the_lowest_id_and_only_without_a_strong_driver() {
        use PinRole::{Driver, DriverIfAlone, Sink};
        let pads = [t(4, DriverIfAlone, false), t(2, DriverIfAlone, false)];
        assert_eq!(pick_driver(false, pads), Some(2));
        let with_port = [
            pads[0],
            pads[1],
            t(9, DriverIfAlone, true),
            t(1, Sink, false),
        ];
        assert_eq!(pick_driver(false, with_port), Some(9));
        // A strong driver on the net: a bidirectional terminal does not drive.
        assert_eq!(pick_driver(true, with_port), None);
        assert_eq!(pick_driver(false, [t(7, Driver, false), pads[1]]), Some(2));
        assert_eq!(pick_driver(true, [t(7, Driver, false), pads[1]]), Some(7));
    }
}
