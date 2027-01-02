//! Uniquify: give every module at most one instance by copying shared modules.

use std::cmp::Reverse;
use std::collections::{BinaryHeap, HashMap, HashSet};

use craft_core::id::{DpRegionId, InstId, ModuleId, NetId, PortId};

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
    uniquify_avoiding(txn, &|_| false)
}

/// [`uniquify`] with names that a copy must not take, besides the live modules, every library
/// cell and every name of a copy link: `avoid` says so for the names of other IRs (the Word IR
/// and its golden copy), which the database does not know.
///
/// # Errors
/// [`DbError::NoTop`] when the design has no top module.
pub fn uniquify_avoiding(txn: &mut Txn, avoid: &dyn Fn(&str) -> bool) -> Result<u32, DbError> {
    txn.bulk();
    let d0 = txn.design().clone();
    let top = d0.top.ok_or(DbError::NoTop)?;
    let mut names = HashSet::new();
    for m in (0..d0.modules.len()).filter(|&m| *d0.modules.alive.get(m)) {
        names.insert(txn.name(*d0.modules.name.get(m)).to_owned());
    }
    if let Some(rec) = d0.ext::<crate::hierarchy::HierRecord>(&crate::hierarchy::HIER) {
        for (c, o) in rec.origins().into_iter().chain(rec.parameter_sets()) {
            names.insert(c.to_owned());
            names.insert(o.to_owned());
        }
    }
    let mut state = State {
        avoid,
        index: Index::new(&d0),
        claimed: HashSet::from([top]),
        origin: HashMap::new(),
        above: HashMap::new(),
        queue: BinaryHeap::new(),
        names,
        next_k: HashMap::new(),
        copies: 0,
        scope_copies: Vec::new(),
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
        let old = old.with_buffers_copied(&state.scope_copies);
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
    pub(crate) buses: HashMap<ModuleId, Vec<craft_core::id::BusId>>,
    pub(crate) insts: HashMap<ModuleId, Vec<InstId>>,
    /// The scopes of the tree of each module, in the order of the scope table (parents first).
    pub(crate) scopes: HashMap<ModuleId, Vec<craft_core::id::ScopeId>>,
}

impl Index {
    pub(crate) fn new(d: &Design) -> Self {
        Self::counted(d, &craft_core::work::Probe::off())
    }

    /// [`Index::new`], counting the rows of every table it scans into `scan`.
    pub(crate) fn counted(d: &Design, scan: &craft_core::work::Probe) -> Self {
        let mut ix = Self::default();
        for i in crate::flatten::rows(d.nets.len(), scan).filter(|&i| *d.nets.alive.get(i)) {
            ix.nets
                .entry(*d.nets.parent.get(i))
                .or_default()
                .push(NetId::new(i));
        }
        for i in crate::flatten::rows(d.ports.len(), scan).filter(|&i| *d.ports.alive.get(i)) {
            ix.ports
                .entry(*d.ports.module.get(i))
                .or_default()
                .push(PortId::new(i));
        }
        for i in crate::flatten::rows(d.buses.len(), scan).filter(|&i| *d.buses.alive.get(i)) {
            ix.buses
                .entry(*d.buses.module.get(i))
                .or_default()
                .push(craft_core::id::BusId::new(i));
        }
        for i in crate::flatten::rows(d.insts.len(), scan).filter(|&i| *d.insts.alive.get(i)) {
            ix.insts
                .entry(*d.insts.parent.get(i))
                .or_default()
                .push(InstId::new(i));
        }
        for i in crate::flatten::rows(d.scopes.len(), scan) {
            ix.scopes
                .entry(*d.scopes.owner.get(i))
                .or_default()
                .push(craft_core::id::ScopeId::new(i + 1));
        }
        ix
    }
}

/// Copies the scopes of the tree of module `from` (of `d`) into the tree of module `to`, parents
/// first, and returns the copy of each scope; the root is the copy of the root.
pub(crate) fn copy_scopes(
    txn: &mut Txn,
    d: &Design,
    ix: &Index,
    from: ModuleId,
    to: ModuleId,
) -> Result<HashMap<craft_core::id::ScopeId, craft_core::id::ScopeId>, DbError> {
    use craft_core::id::ScopeId;
    let mut map: HashMap<ScopeId, ScopeId> = HashMap::new();
    map.insert(ScopeId::ROOT, ScopeId::ROOT);
    for &s in ix.scopes.get(&from).map_or(&[][..], Vec::as_slice) {
        let parent = map[&d.scopes.parent_of(s).unwrap_or(ScopeId::ROOT)];
        let text = |n: Option<craft_core::id::NameId>| n.map_or("", |n| txn.name(n)).to_owned();
        let (name, module, def) = (
            text(d.scopes.name_of(s)),
            text(d.scopes.module_of(s)),
            text(d.scopes.def_of(s)),
        );
        let copy = txn.add_scope(
            parent,
            to,
            &name,
            &crate::tables::ScopeInfo {
                module: &module,
                def: &def,
                state: d.scopes.state_of(s),
                before_cells: d.scopes.before_cells_of(s),
                seq: d.scopes.seq_of(s),
            },
        )?;
        map.insert(s, copy);
    }
    Ok(map)
}

struct State<'a> {
    /// Names of other IRs that a copy must not take.
    avoid: &'a dyn Fn(&str) -> bool,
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
    /// Each scope of a copied module with the scope of the copy (rows of the scope table), in
    /// the order the copies were made.
    scope_copies: Vec<(u32, u32)>,
}

impl State<'_> {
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

    /// The smallest copy name (`craft_core::copy_name`) that no live module and no library cell uses.
    fn fresh_name(&mut self, base: &str) -> String {
        let k = self.next_k.entry(base.to_owned()).or_insert(1);
        let libs = self.d0.libs.as_ref();
        let names = &self.names;
        let avoid = self.avoid;
        let name = craft_core::copy_name::fresh_copy_name(base, k, |n| {
            libs.is_some_and(|l| l.cell(n).is_some()) || names.contains(n) || avoid(n)
        });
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
        let scope_map = copy_scopes(txn, d, &self.index, c, new)?;
        self.scope_copies.extend(
            scope_map
                .iter()
                .filter(|(o, _)| !o.is_root())
                .map(|(o, n)| (o.raw(), n.raw())),
        );
        let mut net_map: HashMap<NetId, NetId> = HashMap::new();
        for &n in self.index.nets.get(&c).map_or(&[][..], Vec::as_slice) {
            let nm = txn.name(*d.nets.name.get(n.raw())).to_owned();
            let at = scope_map[d.nets.scope.get(n.raw())];
            let copy = txn.add_net_bit(at, &nm, d.nets.bit_of(n), new)?;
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
        // The datapath regions of the copy: one for each region the original's cells carry,
        // with the record and the boundary nets of the original on the nets of the copy.
        let mut regions: RegionCopies = HashMap::new();
        for &i in self.index.insts.get(&c).map_or(&[][..], Vec::as_slice) {
            let nm = txn.name(*d.insts.name.get(i.raw())).to_owned();
            let at = scope_map[d.insts.scope.get(i.raw())];
            let copy = txn.add_inst(at, &nm, new, *d.insts.master.get(i.raw()))?;
            // A region with no record is a Word IR region: it stays shared, as it always did.
            if let Some(r) = d.insts.dp_region_of(i) {
                let r2 = if d.dp_regions.record(r).is_some() {
                    copy_region(txn, d, &|n| net_map.get(&n).copied(), &mut regions, r)?
                } else {
                    r
                };
                txn.set_inst_dp_region(copy, Some(r2))?;
            }
            txn.set_inst_origin(copy, d.insts.origin_of(i))?;
            txn.set_inst_keep(copy, d.insts.keep_of(i))?;
            let status = *d.insts.status.get(i.raw());
            if status != crate::tables::PlaceStatus::Unplaced {
                let at = craft_core::geom::Point {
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

/// The regions of one copy: the copy made for each region of the original so far. `None` marks
/// a region whose copy is being made, so a parent that loops is refused.
pub(crate) type RegionCopies = HashMap<DpRegionId, Option<DpRegionId>>;

/// The region of a copy for the region `r` of the original, made on first use: the same name and
/// record (the parent is copied the same way) and the boundary nets mapped through `map_net`.
///
/// # Errors
/// [`DbError::HierInvariant`] for a boundary net that `map_net` does not know (the region names
/// a net outside the module it was copied with) and for a parent that loops.
pub(crate) fn copy_region(
    txn: &mut Txn,
    d: &Design,
    map_net: &dyn Fn(NetId) -> Option<NetId>,
    made: &mut RegionCopies,
    r: DpRegionId,
) -> Result<DpRegionId, DbError> {
    match made.get(&r) {
        Some(Some(x)) => return Ok(*x),
        Some(None) => {
            return Err(DbError::HierInvariant(
                "the parent of a datapath region loops".to_owned(),
            ));
        }
        None => {}
    }
    made.insert(r, None);
    let name = txn.name(*d.dp_regions.name.get(r.raw())).to_owned();
    let id = match d.dp_regions.record(r) {
        Some(rec) => {
            // A parent that ended (a dissolved or merged region) reads as no parent.
            let parent = rec
                .parent
                .filter(|p| p.raw() < d.dp_regions.len() && d.dp_regions.is_alive(*p))
                .map(|p| copy_region(txn, d, map_net, made, p))
                .transpose()?;
            txn.add_dp_region_with(&name, crate::dp_region::ArithRecord { parent, ..*rec })
        }
        None => txn.add_dp_region(&name),
    };
    made.insert(r, Some(id));
    let ports: Option<Vec<_>> = d
        .dp_regions
        .ports(r)
        .iter()
        .map(|&(role, n, inv)| match n {
            Some(n) => map_net(n).map(|m| (role, Some(m), inv)),
            None => Some((role, None, inv)),
        })
        .collect();
    let Some(ports) = ports else {
        let lost = d
            .dp_regions
            .ports(r)
            .iter()
            .filter_map(|p| p.1)
            .find(|&n| map_net(n).is_none());
        let net = lost.map_or_else(String::new, |n| {
            format!(
                " `{}` (module {}, scope {})",
                d.net_name(n.raw()),
                craft_core::names::NameLookup::name(
                    d,
                    *d.modules.name.get(d.nets.parent.get(n.raw()).raw())
                ),
                d.nets.scope.get(n.raw()).raw()
            )
        });
        return Err(DbError::HierInvariant(format!(
            "the datapath region \"{name}\" names a boundary net{net} that its module does not have"
        )));
    };
    // The addends first: a fused role of the ports names one.
    txn.set_dp_addends(id, d.dp_regions.addends(r).to_vec())?;
    txn.set_dp_ports(id, ports)?;
    Ok(id)
}

#[cfg(test)]
mod tests {
    use craft_core::geom::{Orient, Point};
    use craft_core::id::{InstId, ModuleId, NetId, PortId};
    use craft_core::names::NameLookup;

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
        t.add_net(crate::ROOT_SCOPE, "ghost", leaf).unwrap();
        let _ = t.commit("ghost");
        db.undo().unwrap();
        let mut t = db.begin();
        let a = t
            .add_net_bit(crate::ROOT_SCOPE, "a", Some(1), leaf)
            .unwrap();
        let tie = t.add_const_net(leaf, true).unwrap();
        let p = t.add_port(leaf, "a", Some(1), PortDir::Input).unwrap();
        t.connect_port(p, Some(a)).unwrap();
        t.add_bus(leaf, "a", 1, 0, BusKind::Port).unwrap();
        let cell = MasterRef::LibCell(craft_core::id::LibCellId::new(0));
        let g = t.add_inst(crate::ROOT_SCOPE, "g", leaf, cell).unwrap();
        t.place(g, Point { x: 5, y: 7 }, Orient::N, PlaceStatus::Placed)
            .unwrap();
        let pin = t.add_pin(g, "A").unwrap();
        t.connect(pin, Some(a)).unwrap();
        let pin = t.add_pin_bit(g, "B", Some(3)).unwrap();
        t.connect(pin, Some(tie)).unwrap();
        let dead = t.add_inst(crate::ROOT_SCOPE, "dead", leaf, cell).unwrap();
        t.add_pin(dead, "Z").unwrap();
        t.delete_inst(dead).unwrap();
        let sub = t.add_module("sub");
        t.add_inst(crate::ROOT_SCOPE, "l0", sub, M(leaf)).unwrap();
        t.add_inst(crate::ROOT_SCOPE, "l1", sub, M(leaf)).unwrap();
        let top = t.add_module("top");
        t.add_inst(crate::ROOT_SCOPE, "s0", top, M(sub)).unwrap();
        t.add_inst(crate::ROOT_SCOPE, "s1", top, M(sub)).unwrap();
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

    /// The original keeps the datapath region of its cell and a copy has a region of its own,
    /// with the record and the boundary nets of the original on the nets of the copy.
    /// Mutation: a copy without the `set_inst_dp_region` in `copy_module` makes this test fail.
    #[test]
    fn uniquify_copies_keep_their_datapath_region() {
        use crate::dp_region::{ArithKind, ArithRecord, Role};
        let mut db = Db::new();
        build(&mut db);
        let d = db.snapshot().design;
        let g = (0..d.insts.len())
            .find(|&i| *d.insts.alive.get(i) && d.name(*d.insts.name.get(i)) == "g")
            .map(InstId::new)
            .unwrap();
        let leaf = *d.insts.parent.get(g.raw());
        let net = (0..d.nets.len())
            .map(NetId::new)
            .find(|&n| d.nets.is_alive(n) && *d.nets.parent.get(n.raw()) == leaf)
            .unwrap();
        let mut t = db.begin();
        let rec = ArithRecord {
            kind: ArithKind::Sum,
            width: 1,
            parent: None,
            arch: 0,
        };
        let r = t.add_dp_region_with("mul", rec);
        t.set_dp_addends(r, crate::dp_region::sample_fused().to_vec())
            .unwrap();
        t.set_inst_dp_region(g, Some(r)).unwrap();
        t.set_dp_ports(
            r,
            vec![
                (Role::A(0), Some(net), false),
                (Role::FuseA(0, 3), Some(net), true),
            ],
        )
        .unwrap();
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
            "only the original keeps the region row"
        );
        // Every copy has a region of its own with the record and a port on a net of its module.
        let mut regions = std::collections::BTreeSet::new();
        for &i in &tagged {
            let ri = d.insts.dp_region_of(i).expect("a copy keeps a region");
            assert!(regions.insert(ri), "one region for each module");
            assert_eq!(d.dp_regions.record(ri), Some(&rec));
            let ports = d.dp_regions.ports(ri);
            assert_eq!(ports.len(), 2);
            for p in ports {
                assert_eq!(
                    *d.nets.parent.get(p.1.unwrap().raw()),
                    *d.insts.parent.get(i.raw())
                );
            }
            assert_eq!(ports[1].0, Role::FuseA(0, 3));
            assert_eq!(
                d.dp_regions.addends(ri),
                &crate::dp_region::sample_fused()[..]
            );
            assert!(ports[1].2, "the polarity of a fused role is copied");
        }
    }

    /// The final adder of a multiplier sits in its sum region: each copy of the adder region has
    /// the copy of the sum region as its parent, with the addends and the record of the original,
    /// and a sum region that ended (dissolved) reads as no parent.
    /// Mutation: a parent copied as the original's id (not mapped) fails the distinct-parent check;
    /// removing the `is_alive` filter of `copy_region` fails the ended case.
    #[allow(
        clippy::many_single_char_names,
        reason = "d design, g cell, t transaction, s sum region, r adder region, p parent, i instance"
    )]
    #[test]
    fn uniquify_copies_the_sum_region_of_a_final_adder() {
        use crate::dp_region::{ArithKind, ArithRecord};
        for ended in [false, true] {
            let mut db = Db::new();
            build(&mut db);
            let d = db.snapshot().design;
            let g = (0..d.insts.len())
                .find(|&i| *d.insts.alive.get(i) && d.name(*d.insts.name.get(i)) == "g")
                .map(InstId::new)
                .unwrap();
            let mut t = db.begin();
            let sum = ArithRecord {
                kind: ArithKind::Sum,
                width: 1,
                parent: None,
                arch: 0,
            };
            let s = t.add_dp_region_with("top.sum0", sum);
            t.set_dp_addends(s, crate::dp_region::sample_fused().to_vec())
                .unwrap();
            let add = ArithRecord {
                kind: ArithKind::Add,
                width: 1,
                parent: Some(s),
                arch: 0,
            };
            let r = t.add_dp_region_with("top.add0", add);
            t.set_inst_dp_region(g, Some(r)).unwrap();
            if ended {
                t.dissolve_dp_region(s).unwrap();
            }
            let _ = t.commit("tag");
            let mut t = db.begin();
            assert!(uniquify(&mut t).unwrap() > 0);
            let _ = t.commit("uniquify");
            let d = db.snapshot().design;
            let mut parents = std::collections::BTreeSet::new();
            let mut adders = 0;
            for i in (0..d.insts.len()).map(InstId::new) {
                if !d.insts.is_alive(i) || d.name(*d.insts.name.get(i.raw())) != "g" {
                    continue;
                }
                let ri = d.insts.dp_region_of(i).unwrap();
                let rec = d.dp_regions.record(ri).unwrap();
                assert_eq!(rec.kind, ArithKind::Add);
                adders += 1;
                if ended {
                    // The original keeps its record as it was; a copy reads no parent.
                    if ri != r {
                        assert_eq!(rec.parent, None, "an ended parent reads as no parent");
                    }
                    continue;
                }
                let p = rec.parent.expect("the copy keeps its sum region");
                let prec = d.dp_regions.record(p).unwrap();
                assert_eq!(prec.kind, ArithKind::Sum);
                assert_eq!(d.name(*d.dp_regions.name.get(p.raw())), "top.sum0");
                assert_eq!(
                    d.dp_regions.addends(p),
                    &crate::dp_region::sample_fused()[..]
                );
                assert_eq!(d.dp_regions.addends(ri).len(), 0);
                assert!(parents.insert(p), "one sum region for each copy");
            }
            assert!(adders > 1, "the leaf is copied");
        }
    }

    /// A region with no arithmetic record (a Word IR region, all there is with the marks off)
    /// stays shared by the copies, as it always was: uniquify makes no region row for it.
    #[test]
    fn uniquify_shares_a_region_without_a_record() {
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
        let rows = db.snapshot().design.dp_regions.len();
        let mut t = db.begin();
        assert!(uniquify(&mut t).unwrap() > 0);
        let _ = t.commit("uniquify");
        let d = db.snapshot().design;
        assert_eq!(d.dp_regions.len(), rows, "no new region row");
        let tagged: Vec<InstId> = (0..d.insts.len())
            .map(InstId::new)
            .filter(|&i| d.insts.is_alive(i) && d.name(*d.insts.name.get(i.raw())) == "g")
            .collect();
        assert!(tagged.len() > 1, "the leaf is copied");
        assert!(tagged.iter().all(|&i| d.insts.dp_region_of(i) == Some(r)));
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

    /// `leaf_1` is a link of the record but no live module: no copy takes it.
    #[test]
    fn a_copy_never_takes_the_name_of_a_link() {
        let mut db = Db::new();
        build(&mut db);
        let mut t = db.begin();
        let rec = crate::hierarchy::HierRecord::default()
            .with_parameter_sets(&[("leaf_1".to_owned(), "leaf".to_owned())]);
        t.set_extension(std::sync::Arc::new(rec)).unwrap();
        let _ = t.commit("a link to a module that is not live");
        let mut t = db.begin();
        uniquify(&mut t).unwrap();
        let _ = t.commit("u");
        let d = db.snapshot().design;
        let names = live_modules(&d);
        assert!(!names.contains(&"leaf_1".to_owned()), "{names:?}");
        assert!(names.contains(&"leaf_2".to_owned()), "{names:?}");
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
        t.add_inst(crate::ROOT_SCOPE, "a", top, M(x)).unwrap();
        t.add_inst(crate::ROOT_SCOPE, "b", top, M(leaf)).unwrap();
        t.add_inst(crate::ROOT_SCOPE, "c", x, M(leaf)).unwrap();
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
        t.add_inst(crate::ROOT_SCOPE, "a", top, M(foo)).unwrap();
        t.add_inst(crate::ROOT_SCOPE, "b", top, M(foo)).unwrap();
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
        assert_eq!(craft_api::diag::Diagnostic::from(e).code(), DB0013);
    }

    #[test]
    fn uniquify_skips_cycles() {
        let mut db = Db::new();
        let mut t = db.begin();
        let a = t.add_module("a");
        t.add_inst(crate::ROOT_SCOPE, "self0", a, M(a)).unwrap();
        t.add_inst(crate::ROOT_SCOPE, "self1", a, M(a)).unwrap();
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
        t.add_inst(crate::ROOT_SCOPE, "t0", top, M(m)).unwrap();
        t.add_inst(crate::ROOT_SCOPE, "t1", top, M(m)).unwrap();
        t.add_inst(crate::ROOT_SCOPE, "x", m, M(top)).unwrap();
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
            t.add_inst(crate::ROOT_SCOPE, &format!("u{i}"), top, M(m))
                .unwrap();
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
