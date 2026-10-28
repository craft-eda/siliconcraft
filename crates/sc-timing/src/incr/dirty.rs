//! What a set of database changes means for a timer: a local update, or a rebuild.
//!
//! [`classify`] compares the design the timer was made from with the current one at the
//! records the change log names (`Db::changes_since`). The flat netlist must be the same for a
//! local update: the same instances, pins, nets and ports with the same connections, and a
//! changed master only for one of the same shape ([`same_shape`]). Anything else changes the
//! graph, which the timer then builds again.

use std::sync::Arc;

use sc_core::id::{InstId, LibCellId, NetId, PortId};
use sc_db::{Design, Dirty, LibSet, MasterRef};

use crate::delay::PackedLib;

/// Why a sync builds the timer again.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Rebuild {
    /// The change log does not reach back to the epoch of the timer, or the database is
    /// another one.
    NoLog,
    /// The library set changed.
    Library,
    /// The constraints changed.
    Constraints,
    /// The flat netlist changed: an instance, pin, net or port was added, removed or
    /// connected otherwise, or a master changed to one of another shape.
    Topology,
}

/// The changes of a local update.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Local {
    /// Instances whose library cell changed to one of the same shape: the instance, the old
    /// cell and the new one.
    pub resized: Vec<(InstId, LibCellId, LibCellId)>,
    /// Changed instances, ascending: their pins and the nets on them are marked.
    pub insts: Vec<InstId>,
    /// Changed nets, ascending.
    pub nets: Vec<NetId>,
    /// Placement changed in bulk: every net is marked.
    pub all_placement: bool,
    /// The floorplan changed: the nets of the top ports are marked, since an I/O pin may
    /// have moved.
    pub floorplan: bool,
}

/// What a sync does.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Plan {
    /// Build the timer again.
    Rebuild(Rebuild),
    /// Update it in place.
    Local(Local),
}

/// Whether library cells `a` and `b` time alike in the graph: the same pins (name, direction
/// and whether an output is a tie output), the same arcs in the same order (pins, kind,
/// unateness, condition) and the same sequential kind. Then the graph (with the disabled arcs
/// of constant nets), the clock network, the generated clocks, the endpoints and the resolved
/// constraints are the same with either, and only the tables and capacitances differ.
#[must_use]
pub fn same_shape(libs: &LibSet, lib: &PackedLib, a: LibCellId, b: LibCellId) -> bool {
    let (ca, cb) = (&lib.cells[a.raw() as usize], &lib.cells[b.raw() as usize]);
    let (ma, mb) = (libs.master(a), libs.master(b));
    // The kind, the clock and the next state: `all_registers -clock_pins` and `-data_pins`
    // read the last two.
    let seq = |m: &sc_db::library::Master| {
        m.seq
            .as_ref()
            .map(|s| (s.kind, s.clocked_on.clone(), s.next_state.clone()))
    };
    ca.latch == cb.latch
        && ca.clock_gate == cb.clock_gate
        && seq(ma) == seq(mb)
        && ma.pins.len() == mb.pins.len()
        && ma
            .pins
            .iter()
            .zip(&mb.pins)
            .all(|(x, y)| x.name == y.name && x.direction == y.direction)
        // Whether an output is a tie output: it disables the arcs of its net.
        && lib.pins_of(a).iter().map(|p| p.tie).eq(lib.pins_of(b).iter().map(|p| p.tie))
        && ca.arcs.len() == cb.arcs.len()
        && lib.arcs[ca.arcs.start as usize..ca.arcs.end as usize]
            .iter()
            .zip(&lib.arcs[cb.arcs.start as usize..cb.arcs.end as usize])
            .all(|(x, y)| {
                x.from_pin == y.from_pin
                    && x.to_pin == y.to_pin
                    && x.kind == y.kind
                    && x.sense == y.sense
                    && x.when == y.when
            })
}

/// Whether the ports of the two designs are the same: owner, direction, connection and life.
fn same_ports(old: &Design, new: &Design) -> bool {
    let (o, n) = (&old.ports, &new.ports);
    (0..o.len()).all(|p| {
        o.module.get(p) == n.module.get(p)
            && o.dir.get(p) == n.dir.get(p)
            && o.net.get(p) == n.net.get(p)
            && o.is_alive(PortId::new(p)) == n.is_alive(PortId::new(p))
    })
}

/// What the changes `d` from design `old` to design `new` mean for a timer on `lib`.
#[must_use]
pub fn classify(old: &Design, new: &Design, d: &Dirty, lib: &PackedLib) -> Plan {
    let same_libs = match (&old.libs, &new.libs) {
        (Some(a), Some(b)) => Arc::ptr_eq(a, b),
        (None, None) => true,
        _ => false,
    };
    if !same_libs {
        return Plan::Rebuild(Rebuild::Library);
    }
    if d.constraints || !Arc::ptr_eq(&old.constraints, &new.constraints) {
        return Plan::Rebuild(Rebuild::Constraints);
    }
    if old.generation != new.generation
        || old.top != new.top
        || old.modules.len() != new.modules.len()
        || old.insts.len() != new.insts.len()
        || old.pins.len() != new.pins.len()
        || old.nets.len() != new.nets.len()
        || old.ports.len() != new.ports.len()
        || !same_ports(old, new)
    {
        return Plan::Rebuild(Rebuild::Topology);
    }
    let mut local = Local {
        insts: d.insts.clone(),
        nets: d.nets.clone(),
        all_placement: d.all_placement,
        floorplan: d.floorplan,
        ..Local::default()
    };
    for &i in &d.insts {
        let r = i.raw();
        if r >= old.insts.len() {
            return Plan::Rebuild(Rebuild::Topology);
        }
        if old.insts.is_alive(i) != new.insts.is_alive(i)
            || old.insts.parent.get(r) != new.insts.parent.get(r)
            || old.insts.name.get(r) != new.insts.name.get(r)
        {
            return Plan::Rebuild(Rebuild::Topology);
        }
        match (*old.insts.master.get(r), *new.insts.master.get(r)) {
            (a, b) if a == b => {}
            (MasterRef::LibCell(a), MasterRef::LibCell(b))
                if new.libs.as_ref().is_some_and(|l| same_shape(l, lib, a, b)) =>
            {
                local.resized.push((i, a, b));
            }
            _ => return Plan::Rebuild(Rebuild::Topology),
        }
        let (po, pn) = (old.pins_of(i), new.pins_of(i));
        if po != pn
            || po.iter().any(|p| {
                old.pins.net.get(p.raw()) != new.pins.net.get(p.raw())
                    || old.pins.port.get(p.raw()) != new.pins.port.get(p.raw())
            })
        {
            return Plan::Rebuild(Rebuild::Topology);
        }
    }
    for &n in &d.nets {
        let r = n.raw();
        if r >= old.nets.len()
            || old.nets.is_alive(n) != new.nets.is_alive(n)
            || old.nets.parent.get(r) != new.nets.parent.get(r)
            || old.nets.name.get(r) != new.nets.name.get(r)
            || old.nets.constant_of(n) != new.nets.constant_of(n)
        {
            return Plan::Rebuild(Rebuild::Topology);
        }
    }
    Plan::Local(local)
}

#[cfg(test)]
mod tests {
    use crate::incr::tests::common;

    use std::sync::Arc;

    use sc_db::{LibSet, LoadedLib};

    use super::same_shape;
    use crate::delay::PackedLib;

    /// The sky130 set with `edit` applied to the master of `dfxtp_2`.
    fn edited(edit: impl Fn(&mut sc_db::library::Master)) -> LibSet {
        let base = common::sky130();
        let mut library = (*base.libs[0].library).clone();
        let m = library
            .masters
            .iter_mut()
            .find(|m| m.name == "sky130_fd_sc_hd__dfxtp_2")
            .unwrap();
        edit(m);
        LibSet::from_libraries(
            "tt",
            vec![LoadedLib {
                path: "sky130".to_owned(),
                digest: [0; 32],
                library: Arc::new(library),
            }],
        )
        .unwrap()
    }

    /// Two flops of one shape stay of one shape only while their clock and their next state
    /// agree: `all_registers -clock_pins` and `-data_pins` read them.
    #[test]
    fn the_clock_and_the_next_state_of_a_register_are_part_of_its_shape() {
        let check = |libs: &LibSet| {
            let (lib, _) = PackedLib::build(libs).unwrap();
            let (a, b) = (
                libs.cell("sky130_fd_sc_hd__dfxtp_1").unwrap(),
                libs.cell("sky130_fd_sc_hd__dfxtp_2").unwrap(),
            );
            same_shape(libs, &lib, a, b)
        };
        assert!(check(common::sky130()));
        assert!(!check(&edited(|m| {
            let s = m.seq.as_mut().unwrap();
            s.next_state.clone_from(&s.clocked_on);
        })));
        assert!(!check(&edited(|m| {
            let s = m.seq.as_mut().unwrap();
            s.clocked_on.clone_from(&s.next_state);
        })));
    }
}
