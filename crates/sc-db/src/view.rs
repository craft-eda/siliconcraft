//! A text view of the live modules of a design, to compare two designs in tests and reports.
//!
//! Each module gives lines: its ports, bus ranges, nets (with bit and constant), and
//! instances with their master (a library cell or a module, by name) and the net of each pin.
//! A name and a bit are written apart (`a#1` is bit 1 of `a`, `a[1]` is a scalar of that
//! name), so two designs that differ in that are told apart. Kept modules are modules like the
//! others.

use std::collections::BTreeMap;

use sc_core::id::{InstId, NetId, PortId};
use sc_core::names::NameLookup;

use crate::design::Design;
use crate::tables::{BusKind, MasterRef};

/// What [`view`] leaves out or sorts.
#[derive(Copy, Clone, Debug, Default)]
pub struct ViewOpts {
    /// Sort the lines of each module, so that the order of the rows does not matter.
    pub sorted: bool,
    /// Leave out the pins that are not on a net.
    pub connected_only: bool,
}

fn bit(b: Option<i32>) -> String {
    b.map_or(String::new(), |b| format!("#{b}"))
}

/// The lines of every live module, by module name.
#[must_use]
pub fn view(d: &Design, opts: ViewOpts) -> BTreeMap<String, Vec<String>> {
    let net_text = |n: NetId| {
        format!(
            "{}{}",
            d.name(*d.nets.name.get(n.raw())),
            bit(d.nets.bit_of(n))
        )
    };
    let mut out: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for m in 0..d.modules.len() {
        if !*d.modules.alive.get(m) {
            continue;
        }
        let m = sc_core::id::ModuleId::new(m);
        let mut lines = Vec::new();
        for p in 0..d.ports.len() {
            if *d.ports.alive.get(p) && *d.ports.module.get(p) == m {
                let id = PortId::new(p);
                lines.push(format!(
                    "port {}{} {:?} -> {}",
                    d.name(*d.ports.name.get(p)),
                    bit(d.ports.bit_of(id)),
                    d.ports.dir.get(p),
                    d.ports.net_of(id).map_or("-".to_owned(), net_text)
                ));
            }
        }
        for b in 0..d.buses.len() {
            if *d.buses.alive.get(b) && *d.buses.module.get(b) == m {
                lines.push(format!(
                    "bus {} {} {} {}",
                    d.name(*d.buses.name.get(b)),
                    d.buses.msb.get(b),
                    d.buses.lsb.get(b),
                    if *d.buses.kind.get(b) == BusKind::Port {
                        "port"
                    } else {
                        "net"
                    }
                ));
            }
        }
        for n in 0..d.nets.len() {
            if *d.nets.alive.get(n) && *d.nets.parent.get(n) == m {
                let id = NetId::new(n);
                let tie = d
                    .nets
                    .constant_of(id)
                    .map_or(String::new(), |v| format!(" ={}", u8::from(v)));
                lines.push(format!("net {}{tie}", net_text(id)));
            }
        }
        for i in 0..d.insts.len() {
            if *d.insts.alive.get(i) && *d.insts.parent.get(i) == m {
                let master = match *d.insts.master.get(i) {
                    MasterRef::LibCell(c) => d
                        .libs
                        .as_deref()
                        .map_or_else(|| format!("cell{}", c.raw()), |l| l.master(c).name.clone()),
                    MasterRef::Module(c) => d.name(*d.modules.name.get(c.raw())).to_owned(),
                };
                let pins: Vec<String> = d
                    .pins_of(InstId::new(i))
                    .into_iter()
                    .filter_map(|p| {
                        let net = *d.pins.net.get(p.raw());
                        if opts.connected_only && net.is_none() {
                            return None;
                        }
                        Some(format!(
                            "{}{}={}",
                            d.name(*d.pins.port.get(p.raw())),
                            bit(d.pins.bit_of(p)),
                            net.map_or("-".to_owned(), net_text)
                        ))
                    })
                    .collect();
                lines.push(format!(
                    "inst {} {master} {}",
                    d.name(*d.insts.name.get(i)),
                    pins.join(",")
                ));
            }
        }
        if opts.sorted {
            lines.sort();
        }
        out.insert(d.name(*d.modules.name.get(m.raw())).to_owned(), lines);
    }
    out
}
