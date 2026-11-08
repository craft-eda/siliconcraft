//! What a set of database changes means for a timer: a local update, or a rebuild.
//!
//! [`classify`] compares the design the timer was made from with the current one at the
//! records the change log names (`Db::changes_since`). A local update keeps the ports, the
//! modules and the hierarchy, and changes a master only for one of the same shape
//! ([`same_shape`]). Within that it may change the flat netlist of any module the source
//! reaches from the top (one instance path each, as the design is uniquified): add or remove
//! instances of plain combinational cells ([`plain`]: a buffer insertion or removal), add or
//! delete nets, connect the pins of library cells otherwise, and connect the pins of module
//! instances otherwise, which splits and joins flat nets across the hierarchy ([`Topo`],
//! patched into the graph by `incr::edit`). Anything else changes the graph in a way the timer builds again: a
//! port added, removed or connected otherwise (a port punched through the hierarchy) among it.

use std::sync::Arc;

use sc_core::id::{InstId, LibCellId, ModuleId, NetId, PortId};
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
    /// The flat netlist changed in a way a topology edit does not patch: a port, a module or
    /// the hierarchy changed, a cell that is not [`plain`] was added or removed, a master
    /// changed to one of another shape, or the patch found a loop, a net with two drivers or
    /// other endpoints.
    Topology,
    /// A topology edit touched a constant: a constant net (tied, driven by a tie cell or made
    /// constant by propagation), a pin with a case value or a net with such a pin, or it makes
    /// a net constant.
    Constants,
    /// A topology edit changed the clock network.
    ClockNetwork,
    /// A topology edit changed what the constraints resolve to.
    Resolution,
}

/// A topology edit: what a local update patches into the graph.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Topo {
    /// Instances added or alive again (an undo of a removal), ascending: [`plain`] cells of
    /// modules the source reaches.
    pub added: Vec<InstId>,
    /// Instances removed, ascending: [`plain`] cells of modules the source reaches. An undo of
    /// an insertion takes their rows away; a deletion leaves them dead.
    pub removed: Vec<InstId>,
    /// Instances of library cells, there before and after, whose pins are connected otherwise,
    /// ascending.
    pub reconnected: Vec<InstId>,
    /// Instances of modules, there before and after with the same pins, whose pins are
    /// connected otherwise, ascending: their flat nets split and join.
    pub boundary: Vec<InstId>,
    /// Nets added or alive again (an undo of a deletion), ascending: nets of modules the
    /// source reaches that are no constant.
    pub nets_added: Vec<NetId>,
    /// Nets deleted or whose rows an undo took away, ascending: nets of modules the source
    /// reaches that were no constant.
    pub nets_removed: Vec<NetId>,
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
    /// The topology edit, if the flat netlist changed.
    pub topo: Option<Topo>,
}

/// What a sync does.
#[derive(Clone, Debug, PartialEq, Eq)]
#[allow(
    clippy::large_enum_variant,
    reason = "one plan per sync, consumed at once"
)]
pub enum Plan {
    /// Build the timer again.
    Rebuild(Rebuild),
    /// Update it in place.
    Local(Local),
}

/// Whether library cells `a` and `b` time alike in the graph: the same pins (name, direction
/// and whether an output is a tie output, with its logic function), the same arcs in the same
/// order (pins, kind,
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
        && lib
            .pins_of(a)
            .iter()
            .map(|p| (p.tie, p.func))
            .eq(lib.pins_of(b).iter().map(|p| (p.tie, p.func)))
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

/// Whether library cell `c` is a plain combinational cell that a topology edit may add or
/// remove: no register, latch or clock gate, no tie output, only input and output pins besides
/// power and ground, and only combinational arcs. Such a cell adds no endpoint, no clock pin and no constant net.
#[must_use]
pub fn plain(libs: &LibSet, lib: &PackedLib, c: LibCellId) -> bool {
    let rec = &lib.cells[c.raw() as usize];
    let m = libs.master(c);
    !rec.latch
        && !rec.clock_gate
        && m.seq.is_none()
        && m.pins.iter().all(|p| {
            matches!(
                p.use_,
                sc_db::library::PinUse::Power | sc_db::library::PinUse::Ground
            ) || matches!(
                p.direction,
                sc_db::library::PinDirection::Input | sc_db::library::PinDirection::Output
            )
        })
        && lib.pins_of(c).iter().all(|p| !p.tie)
        && lib.arcs[rec.arcs.start as usize..rec.arcs.end as usize]
            .iter()
            .all(|a| a.kind == sc_db::library::ArcKind::Combinational)
}

/// The ports of a design by the net they are on, so a sync compares only the ports a change
/// can have touched (`sc_db::Dirty` has no port field, but a connection or deletion of a
/// port that has a net marks that net, the old one and the new one).
///
/// Memory: eight bytes per port on a net and four per port on none. Time to make: the ports
/// of the design, once at a build. A kept sync leaves the ports as they are, so the index of
/// the build stays right.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PortIndex {
    /// `(net, port)` of every port row on a net, ascending.
    by_net: Vec<(u32, u32)>,
    /// The port rows on no net.
    loose: Vec<u32>,
}

impl PortIndex {
    /// The index of the ports of `d`, dead rows included.
    #[must_use]
    pub fn new(d: &Design) -> Self {
        let mut idx = PortIndex::default();
        for p in 0..d.ports.len() {
            match d.ports.net_of(PortId::new(p)) {
                Some(n) => idx.by_net.push((n.raw(), p)),
                None => idx.loose.push(p),
            }
        }
        idx.by_net.sort_unstable();
        idx
    }

    /// The ports on net `n` in the design the index was made from.
    fn on(&self, n: u32) -> impl Iterator<Item = u32> + '_ {
        let lo = self.by_net.partition_point(|x| x.0 < n);
        self.by_net[lo..]
            .iter()
            .take_while(move |x| x.0 == n)
            .map(|x| x.1)
    }

    /// The ports a sync with the dirty nets `nets` compares, and how many: the ports on those
    /// nets and the ports on none.
    fn candidates<'a>(&'a self, nets: &'a [sc_core::id::NetId]) -> impl Iterator<Item = u32> + 'a {
        self.loose
            .iter()
            .copied()
            .chain(nets.iter().flat_map(|n| self.on(n.raw())))
    }
}

/// Whether the ports of the two designs are the same: owner, direction, connection and life.
/// Only the ports on a net `d` marks, in the old design, and the ports on no net are
/// compared: a port that gained, lost or changed a net was on a marked net before, or on none.
/// A port row added is the count check of `classify`.
fn same_ports(old: &Design, new: &Design, d: &Dirty, idx: &PortIndex) -> bool {
    let (o, n) = (&old.ports, &new.ports);
    idx.candidates(&d.nets).all(|p| {
        o.module.get(p) == n.module.get(p)
            && o.dir.get(p) == n.dir.get(p)
            && o.net.get(p) == n.net.get(p)
            && o.is_alive(PortId::new(p)) == n.is_alive(PortId::new(p))
    })
}

/// What the changes `d` from design `old` to design `new` mean for a timer on `lib`, whose
/// source reaches the modules for which `reached` is true (`ports` indexes the ports of
/// `old`).
#[must_use]
#[allow(
    clippy::too_many_lines,
    reason = "one check per kind of record the change log names"
)]
pub fn classify(
    old: &Design,
    new: &Design,
    d: &Dirty,
    lib: &PackedLib,
    ports: &PortIndex,
    reached: &dyn Fn(ModuleId) -> bool,
) -> Plan {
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
    if d.netlist
        || old.generation != new.generation
        || old.top != new.top
        || old.modules.len() != new.modules.len()
        || old.ports.len() != new.ports.len()
        || !same_ports(old, new, d, ports)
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
    let mut topo = Topo::default();
    // A plain library cell of a module the source reaches, in `design`.
    let plain_in = |design: &Design, i: InstId| {
        reached(*design.insts.parent.get(i.raw()))
            && match *design.insts.master.get(i.raw()) {
                MasterRef::LibCell(c) => new.libs.as_ref().is_some_and(|l| plain(l, lib, c)),
                MasterRef::Module(_) => false,
            }
    };
    for &i in &d.insts {
        let r = i.raw();
        let was = r < old.insts.len() && old.insts.is_alive(i);
        let is = r < new.insts.len() && new.insts.is_alive(i);
        match (was, is) {
            (false, false) => continue,
            (false, true) if plain_in(new, i) => {
                topo.added.push(i);
                continue;
            }
            (true, false) if plain_in(old, i) => {
                topo.removed.push(i);
                continue;
            }
            (true, true) => {}
            _ => return Plan::Rebuild(Rebuild::Topology),
        }
        if old.insts.parent.get(r) != new.insts.parent.get(r)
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
            || po
                .iter()
                .any(|p| old.pins.port.get(p.raw()) != new.pins.port.get(p.raw()))
        {
            return Plan::Rebuild(Rebuild::Topology);
        }
        if po
            .iter()
            .any(|p| old.pins.net.get(p.raw()) != new.pins.net.get(p.raw()))
        {
            // The pins of a module instance join nets across the hierarchy: their flat nets
            // split and join.
            match *new.insts.master.get(r) {
                MasterRef::LibCell(_) => topo.reconnected.push(i),
                MasterRef::Module(_) if reached(*new.insts.parent.get(r)) => {
                    topo.boundary.push(i);
                }
                MasterRef::Module(_) => return Plan::Rebuild(Rebuild::Topology),
            }
        }
    }
    for &n in &d.nets {
        let r = n.raw();
        if r >= old.nets.len() && r >= new.nets.len() {
            // Added and taken away again.
            continue;
        }
        if r >= new.nets.len() {
            if !old.nets.is_alive(n)
                || !reached(*old.nets.parent.get(r))
                || old.nets.constant_of(n).is_some()
            {
                return Plan::Rebuild(Rebuild::Topology);
            }
            topo.nets_removed.push(n);
            continue;
        }
        if r >= old.nets.len() {
            if !new.nets.is_alive(n)
                || !reached(*new.nets.parent.get(r))
                || new.nets.constant_of(n).is_some()
            {
                return Plan::Rebuild(Rebuild::Topology);
            }
            topo.nets_added.push(n);
            continue;
        }
        if old.nets.parent.get(r) != new.nets.parent.get(r)
            || old.nets.name.get(r) != new.nets.name.get(r)
            || old.nets.constant_of(n) != new.nets.constant_of(n)
        {
            return Plan::Rebuild(Rebuild::Topology);
        }
        match (old.nets.is_alive(n), new.nets.is_alive(n)) {
            // A net deleted (`Txn::delete_nets`, which needs it free of pins, ports and
            // routing) is a net taken away, and the undo of that deletion a net added.
            (true, false) | (false, true) if !reached(*new.nets.parent.get(r)) => {
                return Plan::Rebuild(Rebuild::Topology);
            }
            (true, false) if old.nets.constant_of(n).is_none() => topo.nets_removed.push(n),
            (false, true) if new.nets.constant_of(n).is_none() => topo.nets_added.push(n),
            (a, b) if a == b => {}
            _ => return Plan::Rebuild(Rebuild::Topology),
        }
    }
    if topo != Topo::default() {
        local.topo = Some(topo);
    } else if old.insts.len() != new.insts.len()
        || old.pins.len() != new.pins.len()
        || old.nets.len() != new.nets.len()
    {
        // Rows that no change names: an instance added and deleted again.
        local.topo = Some(topo);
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
