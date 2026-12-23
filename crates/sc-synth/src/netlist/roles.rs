//! What the pins of a netlist do: which ones drive their net and which constant a driver gives.

use std::collections::BTreeMap;

use sc_core::id::{PinId, PortId};
use sc_core::names::NameLookup;
use sc_db::library::{Master, PinDirection};
use sc_db::{Design, LibSet, MasterRef, PortDir};

/// The ports of the design by `(module, name, bit)`.
pub type PortDirs = BTreeMap<(u32, u32, Option<i32>), PortDir>;

/// The directions of the ports of every module, for the pins of module instances.
#[must_use]
pub fn port_dirs(d: &Design) -> PortDirs {
    port_dirs_of(d, (0..d.ports.len()).filter(|&i| *d.ports.alive.get(i)))
}

/// The directions of the live ports with the given rows, so a caller that knows the ports of
/// the modules it reads does not scan the port table of the design.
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

/// Whether the pin drives its net (it is an output of its master).
#[must_use]
pub fn drives(d: &Design, libs: &LibSet, dirs: &PortDirs, pin: PinId) -> bool {
    let t = &d.pins;
    let name = *t.port.get(pin.raw());
    match *d.insts.master.get(t.inst.get(pin.raw()).raw()) {
        MasterRef::LibCell(c) => {
            let text = d.name(name);
            libs.master(c)
                .pins
                .iter()
                .any(|p| p.name == text && p.direction == PinDirection::Output)
        }
        MasterRef::Module(m) => {
            dirs.get(&(m.raw(), name.raw(), t.bit_of(pin))) == Some(&PortDir::Output)
        }
    }
}

/// The constant that the output pin `pin` of `master` gives, when the cell is a tie cell
/// ([`Master::tie_output`]).
#[must_use]
pub fn constant_output(master: &Master, pin: &str) -> Option<bool> {
    let i = master.pins.iter().position(|p| p.name == pin)?;
    [false, true]
        .into_iter()
        .find(|&v| master.tie_output(v) == Some(i))
}
