//! Uniquify: give every module at most one instance by copying shared modules.

use std::cmp::Reverse;
use std::collections::{BinaryHeap, HashMap, HashSet};

use sc_core::id::{InstId, ModuleId, NetId, PortId};

use crate::design::Design;
use crate::error::DbError;
use crate::tables::MasterRef;
use crate::txn::Txn;

/// Copies modules until each module reached from the top has one instance, and returns
/// the number of copies.
///
/// Instances of the modules reached from the top are taken in ascending ID order; the
/// instances of a copy get higher IDs, so they come after those that exist. The first
/// instance seen for a module keeps the original; every later instance gets a copy named
/// `<name>_<k>`, with `k` the smallest integer from 1 that no live module and no library cell uses. A copy has
/// the ports, buses, nets, instances and pins of the original, with equal names. The
/// result depends on nothing but the design.
///
/// An instance of a module that is already on the path from the top (a cycle) is left
/// alone.
///
/// Each copy is recorded in the hierarchy record (`HierRecord::origins`) with the module it
/// was made from, so that [`flatten`](crate::flatten()) and the markers of kept definitions
/// find the definition of a copy.
///
/// It makes `txn` a bulk transaction ([`Txn::bulk`](crate::Txn::bulk)), whether or not it
/// finds work.
///
/// # Errors
/// [`DbError::NoTop`] when the design has no top module.
pub fn uniquify(txn: &mut Txn) -> Result<u32, DbError> {
    txn.bulk();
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
        above: HashMap::new(),
        queue: BinaryHeap::new(),
        names,
        next_k: HashMap::new(),
        copies: 0,
        d0,
    };
    // The copies are made inside modules that a multiply instantiated block guards, so the
    // guard is off while they are made; the guarded set is computed again at the end.
    let was = txn.set_guard_off(true);
    let run = state.run(txn, top);
    txn.set_guard_off(was);
    run?;
    if !state.origin.is_empty() {
        let mut links: Vec<(String, String)> = state
            .origin
            .iter()
            .map(|(&c, &o)| {
                let name =
                    |m: ModuleId| txn.name(*txn.design().modules.name.get(m.raw())).to_owned();
                (name(c), name(o))
            })
            .collect();
        links.sort();
        let old = txn
            .design()
            .extensions
            .get(crate::hierarchy::HIER.name)
            .and_then(|e| e.downcast_ref::<crate::hierarchy::HierRecord>())
            .cloned()
            .unwrap_or_default();
        let new = crate::flatten::refresh_guard(txn.design(), old.with_origins(&links));
        txn.set_extension(std::sync::Arc::new(new))?;
    }
    Ok(state.copies)
}

/// The rows of each module in ID order, found with one pass over each table.
#[derive(Default)]
pub(crate) struct Index {
    pub(crate) nets: HashMap<ModuleId, Vec<NetId>>,
    pub(crate) ports: HashMap<ModuleId, Vec<PortId>>,
    pub(crate) buses: HashMap<ModuleId, Vec<sc_core::id::BusId>>,
    pub(crate) insts: HashMap<ModuleId, Vec<InstId>>,
}

impl Index {
    pub(crate) fn new(d: &Design) -> Self {
        let mut ix = Self::default();
        for i in crate::flatten::rows(d.nets.len()).filter(|&i| *d.nets.alive.get(i)) {
            ix.nets
                .entry(*d.nets.parent.get(i))
                .or_default()
                .push(NetId::new(i));
        }
        for i in crate::flatten::rows(d.ports.len()).filter(|&i| *d.ports.alive.get(i)) {
            ix.ports
                .entry(*d.ports.module.get(i))
                .or_default()
                .push(PortId::new(i));
        }
        for i in crate::flatten::rows(d.buses.len()).filter(|&i| *d.buses.alive.get(i)) {
            ix.buses
                .entry(*d.buses.module.get(i))
                .or_default()
                .push(sc_core::id::BusId::new(i));
        }
        for i in crate::flatten::rows(d.insts.len()).filter(|&i| *d.insts.alive.get(i)) {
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
    /// For each reached module, the originals of the modules from the top down to it.
    above: HashMap<ModuleId, Vec<ModuleId>>,
    /// Instances to look at, lowest ID first.
    queue: BinaryHeap<Reverse<u32>>,
    /// The names of live modules.
    names: HashSet<String>,
    /// The next suffix to try for each base name.
    next_k: HashMap<String, u32>,
    copies: u32,
}

impl State {
    fn origin_of(&self, m: ModuleId) -> ModuleId {
        self.origin.get(&m).copied().unwrap_or(m)
    }

    /// Marks `m` as reached with the modules above it, and queues its instances.
    fn reach(&mut self, m: ModuleId, above: Vec<ModuleId>) {
        self.above.insert(m, above);
        for i in self.index.insts.get(&m).map_or(&[][..], Vec::as_slice) {
            self.queue.push(Reverse(i.raw()));
        }
    }

    /// Works through the instances of reached modules in ID order. The first instance of a
    /// module keeps it; every later one gets a copy.
    fn run(&mut self, txn: &mut Txn, top: ModuleId) -> Result<(), DbError> {
        self.reach(top, vec![top]);
        while let Some(Reverse(raw)) = self.queue.pop() {
            let inst = InstId::new(raw);
            let MasterRef::Module(c) = *txn.design().insts.master.get(raw) else {
                continue;
            };
            let parent = *txn.design().insts.parent.get(raw);
            let mut above = self.above.get(&parent).cloned().unwrap_or_default();
            let o = self.origin_of(c);
            if above.contains(&o) {
                continue;
            }
            above.push(o);
            if self.claimed.insert(c) {
                self.reach(c, above);
            } else {
                let copy = self.copy_module(txn, c)?;
                txn.set_master(inst, MasterRef::Module(copy))?;
                self.claimed.insert(copy);
                self.origin.insert(copy, o);
                self.reach(copy, above);
            }
        }
        Ok(())
    }

    /// The smallest `<name>_<k>`, `k >= 1`, that no live module and no library cell uses.
    fn fresh_name(&mut self, base: &str) -> String {
        let k = self.next_k.entry(base.to_owned()).or_insert(1);
        let name = loop {
            let n = format!("{base}_{k}");
            *k += 1;
            let cell = self.d0.libs.as_ref().is_some_and(|l| l.cell(&n).is_some());
            if !cell && !self.names.contains(&n) {
                break n;
            }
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
            txn.set_inst_origin(copy, d.insts.origin_of(i))?;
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
    use sc_core::geom::{Orient, Point};
    use sc_core::id::{InstId, ModuleId, NetId, PortId};
    use sc_core::names::NameLookup;

    use super::uniquify;
    use crate::db::Db;
    use crate::design::Design;
    use crate::error::{DB0013, DbError};
    use crate::tables::{BusKind, MasterRef, PlaceStatus, PortDir};

    const M: fn(ModuleId) -> MasterRef = MasterRef::Module;

    type PinView = (String, Option<i32>, Option<String>);
    type InstView = (String, (i32, i32, PlaceStatus), Vec<PinView>);

    /// `top` has two `sub`; `sub` has two `leaf`; `leaf` has a port, a bus, nets, a placed
    /// instance with pins, and a dead instance and a dead net row that must not be copied.
    fn build(db: &mut Db) -> ModuleId {
        let tmp = tempfile::tempdir().unwrap();
        let path = crate::libset::testlib::write_lib(
            tmp.path(),
            "g.sclib",
            &crate::libset::testlib::tiny("g", &["G"], &[]),
        );
        let mut t = db.begin();
        t.set_libs(crate::libset::LibSet::load("tt", &[path]).unwrap())
            .unwrap();
        let _ = t.commit("libs");
        let mut t = db.begin();
        let leaf = t.add_module("leaf");
        let _ = t.commit("leaf");
        let mut t = db.begin();
        t.add_net("ghost", leaf).unwrap();
        let _ = t.commit("ghost");
        db.undo().unwrap();
        let mut t = db.begin();
        let a = t.add_net_bit("a", Some(1), leaf).unwrap();
        let tie = t.add_const_net(leaf, true).unwrap();
        let p = t.add_port(leaf, "a", Some(1), PortDir::Input).unwrap();
        t.connect_port(p, Some(a)).unwrap();
        t.add_bus(leaf, "a", 1, 0, BusKind::Port).unwrap();
        let cell = MasterRef::LibCell(sc_core::id::LibCellId::new(0));
        let g = t.add_inst("g", leaf, cell).unwrap();
        t.place(g, Point { x: 5, y: 7 }, Orient::N, PlaceStatus::Placed)
            .unwrap();
        let pin = t.add_pin(g, "A").unwrap();
        t.connect(pin, Some(a)).unwrap();
        let pin = t.add_pin_bit(g, "B", Some(3)).unwrap();
        t.connect(pin, Some(tie)).unwrap();
        let dead = t.add_inst("dead", leaf, cell).unwrap();
        t.add_pin(dead, "Z").unwrap();
        t.delete_inst(dead).unwrap();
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

    fn module(d: &Design, name: &str) -> ModuleId {
        (0..d.modules.len())
            .find(|&m| *d.modules.alive.get(m) && d.name(*d.modules.name.get(m)) == name)
            .map(ModuleId::new)
            .unwrap()
    }

    /// The name of the master module of instance `inst` of module `parent`.
    fn master_of(d: &Design, parent: &str, inst: &str) -> String {
        let p = module(d, parent);
        let i = (0..d.insts.len())
            .find(|&i| {
                *d.insts.alive.get(i)
                    && *d.insts.parent.get(i) == p
                    && d.name(*d.insts.name.get(i)) == inst
            })
            .unwrap();
        match *d.insts.master.get(i) {
            MasterRef::Module(m) => d.name(*d.modules.name.get(m.raw())).to_owned(),
            MasterRef::LibCell(_) => "<cell>".to_owned(),
        }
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

    /// The original keeps the datapath region of its cell and a copy has none. A later change
    /// should let the copy keep the region. Mutation: a `set_inst_dp_region` in
    /// `copy_module` makes this test fail.
    #[test]
    fn uniquify_copies_have_no_datapath_region() {
        let mut db = Db::new();
        build(&mut db);
        let d = db.snapshot().design;
        let g = (0..d.insts.len())
            .find(|&i| *d.insts.alive.get(i) && d.name(*d.insts.name.get(i)) == "g")
            .map(InstId::new)
            .unwrap();
        let mut t = db.begin();
        let r = t.add_dp_region("mul");
        t.set_inst_dp_region(g, Some(r)).unwrap();
        let _ = t.commit("tag");
        let mut t = db.begin();
        assert!(uniquify(&mut t).unwrap() > 0);
        let _ = t.commit("uniquify");
        let d = db.snapshot().design;
        let tagged: Vec<InstId> = (0..d.insts.len())
            .map(InstId::new)
            .filter(|&i| d.insts.is_alive(i) && d.name(*d.insts.name.get(i.raw())) == "g")
            .collect();
        assert!(tagged.len() > 1, "the leaf is copied");
        assert_eq!(
            tagged
                .iter()
                .filter(|&&i| d.insts.dp_region_of(i) == Some(r))
                .count(),
            1,
            "only the original keeps the region"
        );
    }

    #[test]
    fn uniquify_copies_keep_the_origin() {
        let mut db = Db::new();
        build(&mut db);
        let d = db.snapshot().design;
        let g = (0..d.insts.len())
            .find(|&i| *d.insts.alive.get(i) && d.name(*d.insts.name.get(i)) == "g")
            .map(InstId::new)
            .unwrap();
        let mut t = db.begin();
        t.set_inst_origin(g, crate::InstOrigin::Repair).unwrap();
        let _ = t.commit("mark");
        let mut t = db.begin();
        assert_eq!(uniquify(&mut t).unwrap(), 4);
        let _ = t.commit("u");
        let d = db.snapshot().design;
        let gs: Vec<_> = (0..d.insts.len())
            .map(InstId::new)
            .filter(|&i| d.insts.is_alive(i) && d.name(*d.insts.name.get(i.raw())) == "g")
            .map(|i| d.insts.origin_of(i))
            .collect();
        assert_eq!(gs, [crate::InstOrigin::Repair; 4]);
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
        for (parent, inst, master) in [
            ("top", "s0", "sub"),
            ("top", "s1", "sub_1"),
            ("sub", "l0", "leaf"),
            ("sub", "l1", "leaf_1"),
            ("sub_1", "l0", "leaf_2"),
            ("sub_1", "l1", "leaf_3"),
        ] {
            assert_eq!(master_of(&d, parent, inst), master, "{parent}.{inst}");
        }
    }

    #[test]
    fn uniquify_lowest_instance_id_keeps_the_original() {
        let mut db = Db::new();
        let mut t = db.begin();
        let top = t.add_module("top");
        let x = t.add_module("x");
        let leaf = t.add_module("leaf");
        t.add_inst("a", top, M(x)).unwrap();
        t.add_inst("b", top, M(leaf)).unwrap();
        t.add_inst("c", x, M(leaf)).unwrap();
        t.set_top(Some(top)).unwrap();
        assert_eq!(uniquify(&mut t).unwrap(), 1);
        let _ = t.commit("u");
        let d = db.snapshot().design;
        assert_eq!(master_of(&d, "top", "a"), "x");
        assert_eq!(master_of(&d, "top", "b"), "leaf");
        assert_eq!(master_of(&d, "x", "c"), "leaf_1");
    }

    #[test]
    fn uniquify_copy_equals_original() {
        let mut db = Db::new();
        build(&mut db);
        let mut t = db.begin();
        uniquify(&mut t).unwrap();
        let _ = t.commit("u");
        let d = db.snapshot().design;
        let (a, b) = (module(&d, "leaf"), module(&d, "leaf_1"));
        let nets = |m: ModuleId| -> Vec<(String, Option<i32>, Option<bool>)> {
            (0..d.nets.len())
                .filter(|&n| *d.nets.alive.get(n) && *d.nets.parent.get(n) == m)
                .map(|n| {
                    let id = NetId::new(n);
                    (
                        d.name(*d.nets.name.get(n)).to_owned(),
                        d.nets.bit_of(id),
                        d.nets.constant_of(id),
                    )
                })
                .collect()
        };
        let ports = |m: ModuleId| -> Vec<(String, Option<i32>, Option<String>)> {
            (0..d.ports.len())
                .filter(|&p| *d.ports.alive.get(p) && *d.ports.module.get(p) == m)
                .map(|p| {
                    let id = PortId::new(p);
                    let net = d.ports.net_of(id).map(|n| {
                        assert_eq!(*d.nets.parent.get(n.raw()), m);
                        d.name(*d.nets.name.get(n.raw())).to_owned()
                    });
                    (
                        d.name(*d.ports.name.get(p)).to_owned(),
                        d.ports.bit_of(id),
                        net,
                    )
                })
                .collect()
        };
        let buses = |m: ModuleId| -> Vec<(String, i32, i32, BusKind)> {
            (0..d.buses.len())
                .filter(|&p| *d.buses.alive.get(p) && *d.buses.module.get(p) == m)
                .map(|p| {
                    (
                        d.name(*d.buses.name.get(p)).to_owned(),
                        *d.buses.msb.get(p),
                        *d.buses.lsb.get(p),
                        *d.buses.kind.get(p),
                    )
                })
                .collect()
        };
        // Instances with placement and pins, by name.
        let insts = |m: ModuleId| -> Vec<InstView> {
            (0..d.insts.len())
                .filter(|&i| *d.insts.alive.get(i) && *d.insts.parent.get(i) == m)
                .map(|i| {
                    let pins = d
                        .pins_of(InstId::new(i))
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
                    let at = (*d.insts.x.get(i), *d.insts.y.get(i), *d.insts.status.get(i));
                    (d.name(*d.insts.name.get(i)).to_owned(), at, pins)
                })
                .collect()
        };
        assert_eq!(nets(a), nets(b));
        assert_eq!(nets(a).len(), 2);
        assert_eq!(ports(a), ports(b));
        assert_eq!(ports(a)[0].2.as_deref(), Some("a"));
        assert_eq!(buses(a), buses(b));
        assert_eq!(buses(a), [("a".to_owned(), 1, 0, BusKind::Port)]);
        assert_eq!(insts(a), insts(b));
        assert_eq!(insts(a).len(), 1);
        assert_eq!(insts(a)[0].1, (5, 7, PlaceStatus::Placed));
        assert_eq!(insts(a)[0].2.len(), 2);
    }

    #[test]
    fn uniquify_is_idempotent() {
        let mut db = Db::new();
        build(&mut db);
        let mut t = db.begin();
        assert_eq!(uniquify(&mut t).unwrap(), 4);
        let _ = t.commit("u");
        let before = db.snapshot().design;
        let mut t = db.begin();
        assert_eq!(uniquify(&mut t).unwrap(), 0);
        assert!(t.design().content_eq(&before));
    }

    #[test]
    fn uniquify_skips_taken_names() {
        let mut db = Db::new();
        build(&mut db);
        let mut t = db.begin();
        t.add_module("sub_1");
        uniquify(&mut t).unwrap();
        let _ = t.commit("u");
        let d = db.snapshot().design;
        assert_eq!(master_of(&d, "top", "s1"), "sub_2");
        assert!(live_modules(&d).contains(&"sub_1".to_owned()));
    }

    #[test]
    fn uniquify_skips_library_cell_names() {
        let mut db = Db::new();
        let tmp = tempfile::tempdir().unwrap();
        let path = crate::libset::testlib::write_lib(
            tmp.path(),
            "g.sclib",
            &crate::libset::testlib::tiny("g", &["foo_1"], &[]),
        );
        let mut t = db.begin();
        t.set_libs(crate::libset::LibSet::load("tt", &[path]).unwrap())
            .unwrap();
        let foo = t.add_module("foo");
        let top = t.add_module("top");
        t.add_inst("a", top, M(foo)).unwrap();
        t.add_inst("b", top, M(foo)).unwrap();
        t.set_top(Some(top)).unwrap();
        assert_eq!(uniquify(&mut t).unwrap(), 1);
        let _ = t.commit("u");
        let d = db.snapshot().design;
        assert_eq!(master_of(&d, "top", "a"), "foo");
        assert_eq!(master_of(&d, "top", "b"), "foo_2");
        assert!(!live_modules(&d).contains(&"foo_1".to_owned()));
    }

    #[test]
    fn uniquify_needs_top() {
        let mut db = Db::new();
        let mut t = db.begin();
        t.add_module("m");
        let _ = t.commit("m");
        let before = db.snapshot().design;
        let mut t = db.begin();
        let e = uniquify(&mut t).unwrap_err();
        assert_eq!(e, DbError::NoTop);
        assert!(t.design().content_eq(&before));
        assert_eq!(sc_api::diag::Diagnostic::from(e).code(), DB0013);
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
        let _ = t.commit("self");
        let d = db.snapshot().design;
        assert_eq!(master_of(&d, "a", "self0"), "a");
        assert_eq!(master_of(&d, "a", "self1"), "a");
    }

    #[test]
    fn uniquify_ends_on_an_indirect_cycle() {
        let mut db = Db::new();
        let mut t = db.begin();
        let top = t.add_module("top");
        let m = t.add_module("m");
        t.add_inst("t0", top, M(m)).unwrap();
        t.add_inst("t1", top, M(m)).unwrap();
        t.add_inst("x", m, M(top)).unwrap();
        t.set_top(Some(top)).unwrap();
        assert_eq!(uniquify(&mut t).unwrap(), 1);
        let _ = t.commit("u");
        let d = db.snapshot().design;
        assert_eq!(master_of(&d, "top", "t0"), "m");
        assert_eq!(master_of(&d, "top", "t1"), "m_1");
        assert_eq!(master_of(&d, "m", "x"), "top");
        assert_eq!(master_of(&d, "m_1", "x"), "top");
    }

    #[test]
    fn uniquify_names_many_copies() {
        let mut db = Db::new();
        let mut t = db.begin();
        let top = t.add_module("top");
        let m = t.add_module("m");
        for i in 0..50 {
            t.add_inst(&format!("u{i}"), top, M(m)).unwrap();
        }
        t.set_top(Some(top)).unwrap();
        assert_eq!(uniquify(&mut t).unwrap(), 49);
        let _ = t.commit("u");
        let d = db.snapshot().design;
        assert_eq!(master_of(&d, "top", "u49"), "m_49");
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
