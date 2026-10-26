//! Uniquify: give every module at most one instance by copying shared modules.

use std::collections::{HashMap, HashSet};

use sc_core::id::{InstId, ModuleId, NetId, PortId};

use crate::design::Design;
use crate::error::DbError;
use crate::tables::MasterRef;
use crate::txn::Txn;

/// Copies modules until each module reached from the top has one instance, and returns
/// the number of copies.
///
/// The instance with the lowest ID keeps the original module; every other instance of a
/// shared module gets a copy named `<name>_<k>`, with `k` the smallest integer from 1 that
/// no live module uses. A copy has the ports, buses, nets, instances and pins of the
/// original, with equal names. Copies are made top-down, instances in ID order, so the
/// result does not depend on anything but the design.
///
/// An instance of a module that is already on the path from the top (a cycle) is left
/// alone.
///
/// # Errors
/// [`DbError::NoTop`] when the design has no top module.
pub fn uniquify(txn: &mut Txn) -> Result<u32, DbError> {
    let d0 = txn.design().clone();
    let top = d0.top.ok_or(DbError::NoTop)?;
    let mut names = HashSet::new();
    for m in (0..d0.modules.len()).filter(|&m| *d0.modules.alive.get(m)) {
        names.insert(txn.name(*d0.modules.name.get(m)).to_owned());
    }
    let mut state = State {
        index: Index::new(&d0),
        claimed: HashSet::from([top]),
        origin: HashMap::new(),
        path: Vec::new(),
        names,
        copies: 0,
        d0,
    };
    state.visit(txn, top)?;
    Ok(state.copies)
}

/// The rows of each module in ID order, found with one pass over each table.
#[derive(Default)]
struct Index {
    nets: HashMap<ModuleId, Vec<NetId>>,
    ports: HashMap<ModuleId, Vec<PortId>>,
    buses: HashMap<ModuleId, Vec<sc_core::id::BusId>>,
    insts: HashMap<ModuleId, Vec<InstId>>,
}

impl Index {
    fn new(d: &Design) -> Self {
        let mut ix = Self::default();
        for i in (0..d.nets.len()).filter(|&i| *d.nets.alive.get(i)) {
            ix.nets
                .entry(*d.nets.parent.get(i))
                .or_default()
                .push(NetId::new(i));
        }
        for i in (0..d.ports.len()).filter(|&i| *d.ports.alive.get(i)) {
            ix.ports
                .entry(*d.ports.module.get(i))
                .or_default()
                .push(PortId::new(i));
        }
        for i in (0..d.buses.len()).filter(|&i| *d.buses.alive.get(i)) {
            ix.buses
                .entry(*d.buses.module.get(i))
                .or_default()
                .push(sc_core::id::BusId::new(i));
        }
        for i in (0..d.insts.len()).filter(|&i| *d.insts.alive.get(i)) {
            ix.insts
                .entry(*d.insts.parent.get(i))
                .or_default()
                .push(InstId::new(i));
        }
        ix
    }
}

struct State {
    /// The design before any copy. Copies are made from it, so they start with the masters
    /// the originals had.
    d0: Design,
    index: Index,
    /// Modules that have an instance that keeps them.
    claimed: HashSet<ModuleId>,
    /// The module a copy was made from.
    origin: HashMap<ModuleId, ModuleId>,
    /// The modules above the one being visited, as originals.
    path: Vec<ModuleId>,
    /// The names of live modules.
    names: HashSet<String>,
    copies: u32,
}

impl State {
    fn origin_of(&self, m: ModuleId) -> ModuleId {
        self.origin.get(&m).copied().unwrap_or(m)
    }

    fn visit(&mut self, txn: &mut Txn, m: ModuleId) -> Result<(), DbError> {
        self.path.push(self.origin_of(m));
        let insts = self.index.insts.get(&m).cloned().unwrap_or_default();
        for inst in insts {
            let MasterRef::Module(c) = *txn.design().insts.master.get(inst.raw()) else {
                continue;
            };
            if self.path.contains(&self.origin_of(c)) {
                continue;
            }
            if self.claimed.insert(c) {
                self.visit(txn, c)?;
            } else {
                let copy = self.copy_module(txn, c)?;
                txn.set_master(inst, MasterRef::Module(copy))?;
                self.claimed.insert(copy);
                self.origin.insert(copy, self.origin_of(c));
                self.visit(txn, copy)?;
            }
        }
        self.path.pop();
        Ok(())
    }

    /// The smallest `<name>_<k>`, `k >= 1`, that no live module uses.
    fn fresh_name(&mut self, base: &str) -> String {
        let mut k = 1u32;
        let name = loop {
            let n = format!("{base}_{k}");
            if !self.names.contains(&n) {
                break n;
            }
            k += 1;
        };
        self.names.insert(name.clone());
        name
    }

    /// Copies the ports, buses, nets, instances and pins of `c` into a new module.
    fn copy_module(&mut self, txn: &mut Txn, c: ModuleId) -> Result<ModuleId, DbError> {
        let base = txn.name(*self.d0.modules.name.get(c.raw())).to_owned();
        let name = self.fresh_name(&base);
        self.copies += 1;
        let new = txn.add_module(&name);
        let d = &self.d0;
        let mut net_map: HashMap<NetId, NetId> = HashMap::new();
        for &n in self.index.nets.get(&c).map_or(&[][..], Vec::as_slice) {
            let nm = txn.name(*d.nets.name.get(n.raw())).to_owned();
            let copy = txn.add_net_bit(&nm, d.nets.bit_of(n), new)?;
            if let Some(v) = d.nets.constant_of(n) {
                txn.set_net_constant(copy, Some(v))?;
            }
            net_map.insert(n, copy);
        }
        for &p in self.index.ports.get(&c).map_or(&[][..], Vec::as_slice) {
            let nm = txn.name(*d.ports.name.get(p.raw())).to_owned();
            let copy = txn.add_port(new, &nm, d.ports.bit_of(p), *d.ports.dir.get(p.raw()))?;
            if let Some(n) = d.ports.net_of(p) {
                txn.connect_port(copy, net_map.get(&n).copied())?;
            }
        }
        for &b in self.index.buses.get(&c).map_or(&[][..], Vec::as_slice) {
            let nm = txn.name(*d.buses.name.get(b.raw())).to_owned();
            txn.add_bus(
                new,
                &nm,
                *d.buses.msb.get(b.raw()),
                *d.buses.lsb.get(b.raw()),
                *d.buses.kind.get(b.raw()),
            )?;
        }
        let mut copied = Vec::new();
        for &i in self.index.insts.get(&c).map_or(&[][..], Vec::as_slice) {
            let nm = txn.name(*d.insts.name.get(i.raw())).to_owned();
            let copy = txn.add_inst(&nm, new, *d.insts.master.get(i.raw()))?;
            let status = *d.insts.status.get(i.raw());
            if status != crate::tables::PlaceStatus::Unplaced {
                let at = sc_core::geom::Point {
                    x: *d.insts.x.get(i.raw()),
                    y: *d.insts.y.get(i.raw()),
                };
                txn.place(copy, at, *d.insts.orient.get(i.raw()), status)?;
            }
            for pin in d.pins_of(i) {
                let pn = txn.name(*d.pins.port.get(pin.raw())).to_owned();
                let np = txn.add_pin_bit(copy, &pn, d.pins.bit_of(pin))?;
                if let Some(n) = *d.pins.net.get(pin.raw()) {
                    txn.connect(np, net_map.get(&n).copied())?;
                }
            }
            copied.push(copy);
        }
        self.index.insts.insert(new, copied);
        Ok(new)
    }
}

#[cfg(test)]
mod tests {
    use sc_core::id::ModuleId;
    use sc_core::names::NameLookup;

    use super::uniquify;
    use crate::db::Db;
    use crate::design::Design;
    use crate::error::{DB0013, DbError};
    use crate::tables::{BusKind, MasterRef, PortDir};

    const M: fn(ModuleId) -> MasterRef = MasterRef::Module;

    type PinView = (String, Option<i32>, Option<String>);

    /// `top` has two `sub`; `sub` has two `leaf`; `leaf` has a port, bus, nets, pins.
    fn build(db: &mut Db) -> ModuleId {
        let mut t = db.begin();
        let leaf = t.add_module("leaf");
        let a = t.add_net_bit("a", Some(1), leaf).unwrap();
        let tie = t.add_const_net(leaf, true).unwrap();
        let p = t.add_port(leaf, "a", Some(1), PortDir::Input).unwrap();
        t.connect_port(p, Some(a)).unwrap();
        t.add_bus(leaf, "a", 1, 0, BusKind::Port).unwrap();
        let li = t.add_inst(
            "g",
            leaf,
            MasterRef::LibCell(sc_core::id::LibCellId::new(0)),
        );
        let g = li.unwrap();
        let pin = t.add_pin(g, "A").unwrap();
        t.connect(pin, Some(a)).unwrap();
        let pin = t.add_pin_bit(g, "B", Some(3)).unwrap();
        t.connect(pin, Some(tie)).unwrap();
        let sub = t.add_module("sub");
        t.add_inst("l0", sub, M(leaf)).unwrap();
        t.add_inst("l1", sub, M(leaf)).unwrap();
        let top = t.add_module("top");
        t.add_inst("s0", top, M(sub)).unwrap();
        t.add_inst("s1", top, M(sub)).unwrap();
        t.set_top(Some(top)).unwrap();
        let _ = t.commit("build");
        top
    }

    fn live_modules(d: &Design) -> Vec<String> {
        (0..d.modules.len())
            .filter(|&m| *d.modules.alive.get(m))
            .map(|m| d.name(*d.modules.name.get(m)).to_owned())
            .collect()
    }

    /// How many live instances have module `m` as master.
    fn uses(d: &Design, m: u32) -> usize {
        (0..d.insts.len())
            .filter(|&i| {
                *d.insts.alive.get(i)
                    && *d.insts.master.get(i) == MasterRef::Module(ModuleId::new(m))
            })
            .count()
    }

    #[test]
    fn uniquify_copies_shared_modules() {
        let mut db = Db::new();
        build(&mut db);
        let mut t = db.begin();
        assert_eq!(uniquify(&mut t).unwrap(), 4);
        let _ = t.commit("u");
        let d = db.snapshot().design;
        let mut names = live_modules(&d);
        names.sort();
        assert_eq!(
            names,
            ["leaf", "leaf_1", "leaf_2", "leaf_3", "sub", "sub_1", "top"]
        );
        for m in 0..d.modules.len() {
            if d.name(*d.modules.name.get(m)) != "top" {
                assert_eq!(uses(&d, m), 1, "module {m}");
            }
        }
    }

    #[test]
    fn uniquify_copy_equals_original() {
        let mut db = Db::new();
        build(&mut db);
        let mut t = db.begin();
        uniquify(&mut t).unwrap();
        let _ = t.commit("u");
        let d = db.snapshot().design;
        let find = |n: &str| {
            (0..d.modules.len())
                .find(|&m| d.name(*d.modules.name.get(m)) == n)
                .map(ModuleId::new)
                .unwrap()
        };
        let (a, b) = (find("leaf"), find("leaf_1"));
        let nets = |m: ModuleId| -> Vec<(String, Option<i32>, Option<bool>)> {
            (0..d.nets.len())
                .filter(|&n| *d.nets.alive.get(n) && *d.nets.parent.get(n) == m)
                .map(|n| {
                    let id = sc_core::id::NetId::new(n);
                    (
                        d.name(*d.nets.name.get(n)).to_owned(),
                        d.nets.bit_of(id),
                        d.nets.constant_of(id),
                    )
                })
                .collect()
        };
        let ports = |m: ModuleId| -> Vec<(String, Option<i32>, bool)> {
            (0..d.ports.len())
                .filter(|&p| *d.ports.alive.get(p) && *d.ports.module.get(p) == m)
                .map(|p| {
                    let id = sc_core::id::PortId::new(p);
                    (
                        d.name(*d.ports.name.get(p)).to_owned(),
                        d.ports.bit_of(id),
                        d.ports.net_of(id).is_some(),
                    )
                })
                .collect()
        };
        let buses = |m: ModuleId| -> usize {
            (0..d.buses.len())
                .filter(|&p| *d.buses.alive.get(p) && *d.buses.module.get(p) == m)
                .count()
        };
        // Instances with their pins, by name.
        let insts = |m: ModuleId| -> Vec<(String, Vec<PinView>)> {
            (0..d.insts.len())
                .filter(|&i| *d.insts.alive.get(i) && *d.insts.parent.get(i) == m)
                .map(|i| {
                    let id = sc_core::id::InstId::new(i);
                    let pins = d
                        .pins_of(id)
                        .into_iter()
                        .map(|p| {
                            (
                                d.name(*d.pins.port.get(p.raw())).to_owned(),
                                d.pins.bit_of(p),
                                d.pins
                                    .net
                                    .get(p.raw())
                                    .map(|n| d.name(*d.nets.name.get(n.raw())).to_owned()),
                            )
                        })
                        .collect();
                    (d.name(*d.insts.name.get(i)).to_owned(), pins)
                })
                .collect()
        };
        assert_eq!(nets(a), nets(b));
        assert_eq!(nets(a).len(), 2);
        assert_eq!(ports(a), ports(b));
        assert_eq!(buses(a), 1);
        assert_eq!(buses(a), buses(b));
        assert_eq!(insts(a), insts(b));
        assert_eq!(insts(a)[0].1.len(), 2);
    }

    #[test]
    fn uniquify_is_idempotent() {
        let mut db = Db::new();
        build(&mut db);
        let mut t = db.begin();
        uniquify(&mut t).unwrap();
        let _ = t.commit("u");
        let mut t = db.begin();
        assert_eq!(uniquify(&mut t).unwrap(), 0);
    }

    #[test]
    fn uniquify_skips_taken_names() {
        let mut db = Db::new();
        build(&mut db);
        let mut t = db.begin();
        t.add_module("sub_1");
        uniquify(&mut t).unwrap();
        let _ = t.commit("u");
        let names = live_modules(&db.snapshot().design);
        assert!(names.contains(&"sub_2".to_owned()), "{names:?}");
        assert!(names.contains(&"sub_1".to_owned()));
    }

    #[test]
    fn uniquify_needs_top() {
        let mut db = Db::new();
        let mut t = db.begin();
        t.add_module("m");
        let e = uniquify(&mut t).unwrap_err();
        assert_eq!(e, DbError::NoTop);
        assert_eq!(sc_api::diag::Diagnostic::from(e).code, DB0013);
    }

    #[test]
    fn uniquify_skips_cycles() {
        let mut db = Db::new();
        let mut t = db.begin();
        let a = t.add_module("a");
        t.add_inst("self0", a, M(a)).unwrap();
        t.add_inst("self1", a, M(a)).unwrap();
        t.set_top(Some(a)).unwrap();
        assert_eq!(uniquify(&mut t).unwrap(), 0);
    }

    #[test]
    fn uniquify_undo() {
        let mut db = Db::new();
        build(&mut db);
        let before = db.snapshot().design;
        let mut t = db.begin();
        uniquify(&mut t).unwrap();
        let _ = t.commit("u");
        assert!(!db.snapshot().design.content_eq(&before));
        db.undo().unwrap();
        assert!(db.snapshot().design.content_eq(&before));
        db.redo().unwrap();
        assert_eq!(live_modules(&db.snapshot().design).len(), 7);
    }
}
