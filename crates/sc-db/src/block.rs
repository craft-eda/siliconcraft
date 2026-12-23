//! A copy of a design rooted at a block definition, and the write-back of its edit.
//!
//! A block used several times is one module with several instances, and the database refuses
//! logical edits inside it (`DB0021`). [`BlockCopy`] is a scratch database ([`Db::fork`]) whose
//! top is the definition, so a step edits the block like a whole design: the definition has
//! one occurrence there, and the guard does not apply. [`BlockCopy::write_back`] then applies
//! the edit to the modules of the original design, once, whatever the number of instances.
//!
//! The members of a block are the definition and every module below it. A member below the
//! definition must not be instantiated outside the block (`DB0232` at the copy).
//!
//! The block keeps its interface (`DB0229`): the ports of every member (names, bits,
//! directions, order) are the same, each port stays on its own live net, an output port net has
//! as many drivers inside the block as before and an input port net has none. One port change is
//! allowed, a tie (`check_tie_moves`): an output port on a constant net `v` moves to a new
//! unmarked net of its module that only a new tie cell of `v` drives. Cells on a port
//! net may change (a buffer, a removed buffer, a replaced driver). The instances of the block
//! connect to the ports by name, so they stay valid.
//!
//! The write-back applies new nets, instances (with pins), datapath regions and groups, and
//! changed net constants, masters, placement, origin, keep marks, pin connections, datapath
//! regions of instances and groups of instances; it deletes deleted instances, nets and
//! regions. It refuses what it cannot apply (`DB0231`): a change outside the members, a new
//! module or scope, a rename, a changed pin list or region kind, and a value of an extension
//! other than the hierarchy record. It refuses with `DB0230` when a row of the members is not
//! what it was at the copy (the design was edited in the block meanwhile). Two copies of
//! different blocks of one design can both be written back.
//!
//! Cost. The copy shares the tables with the design (copy on write), so it holds the rows a
//! step changes, not the design. `new` and each `write_back` read the instance, net and port
//! columns of the whole design once (and the pin and datapath region tables when they changed),
//! so a write-back costs time in the design, not in the block; the row lists and maps it keeps
//! are sized by the block. The result does not depend on the thread count: rows are taken in
//! ascending id order and nothing here is parallel.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use sc_api::diag::ObjRef;
use sc_core::id::{DpRegionId, GroupId, InstId, ModuleId, NetId};
use sc_core::names::NameLookup;

use crate::constraints::Constraint;
use crate::db::Db;
use crate::design::Design;
use crate::error::DbError;
use crate::tables::{MasterRef, PortDir};
use crate::txn::Txn;

/// A design copy whose top is a block definition. See the [module](self) documentation.
pub struct BlockCopy {
    db: Db,
    module: ModuleId,
    /// The copy as `new` made it: the state the edit is compared with.
    base: Design,
    /// The design as `new` found it, and the rows of the members in it: what the design must
    /// still hold in those rows at the write-back.
    src: Design,
    src_rows: Rows,
    /// The modules of the block, ascending.
    members: Vec<ModuleId>,
}

/// The live rows of the modules of the block, ascending.
#[derive(Clone, PartialEq, Eq)]
struct Rows {
    insts: Vec<InstId>,
    nets: Vec<NetId>,
    ports: Vec<u32>,
}

fn flags(d: &Design, members: &[ModuleId]) -> Vec<bool> {
    let mut is = vec![false; d.modules.len() as usize];
    for m in members {
        if let Some(f) = is.get_mut(m.raw() as usize) {
            *f = true;
        }
    }
    is
}

fn inside(is: &[bool], m: ModuleId) -> bool {
    is.get(m.raw() as usize).copied().unwrap_or(false)
}

impl Rows {
    fn of(d: &Design, members: &[ModuleId]) -> Self {
        let is = flags(d, members);
        Self {
            insts: (0..d.insts.len())
                .filter(|&i| *d.insts.alive.get(i) && inside(&is, *d.insts.parent.get(i)))
                .map(InstId::new)
                .collect(),
            nets: (0..d.nets.len())
                .filter(|&n| *d.nets.alive.get(n) && inside(&is, *d.nets.parent.get(n)))
                .map(NetId::new)
                .collect(),
            ports: (0..d.ports.len())
                .filter(|&p| *d.ports.alive.get(p) && inside(&is, *d.ports.module.get(p)))
                .collect(),
        }
    }

    /// The datapath regions and groups the instances use, ascending.
    fn refs(&self, d: &Design) -> (Vec<DpRegionId>, Vec<GroupId>) {
        let mut regions: Vec<DpRegionId> = self
            .insts
            .iter()
            .filter_map(|&i| d.insts.dp_region_of(i))
            .collect();
        let mut groups: Vec<GroupId> = self
            .insts
            .iter()
            .filter_map(|&i| d.insts.group_of(i))
            .collect();
        regions.sort_unstable();
        regions.dedup();
        groups.sort_unstable();
        groups.dedup();
        (regions, groups)
    }
}

impl BlockCopy {
    /// Copies `db` and makes `module` the top of the copy. The live I/O pins of the design are
    /// dropped from the copy (they belong to the top module). The copy has its own history; it
    /// changes nothing in `db`.
    ///
    /// # Errors
    /// [`DbError::Dead`] or [`DbError::OutOfRange`] when `module` is not a live module.
    /// [`DbError::BlockShared`] (`DB0232`) when a module below `module` is instantiated by a
    /// module that is not in the block.
    pub fn new(db: &Db, module: ModuleId) -> Result<Self, DbError> {
        Self::make(db, module, None)
    }

    /// As [`BlockCopy::new`], with the constraints of the copy replaced in the same commit by
    /// one file `file` of the mode `mode` with `cmds` ([`Txn::set_constraints`]): the
    /// constraints of the top name its ports, which the copy does not have. The scenarios in
    /// another mode than `mode` are dropped from the copy. The write-back never writes
    /// constraints, so the design keeps its own.
    ///
    /// # Errors
    /// As [`BlockCopy::new`]; [`DbError::BadConstraint`] (`DB0213`) for a broken command or an
    /// empty mode.
    pub fn new_with_constraints(
        db: &Db,
        module: ModuleId,
        file: &str,
        mode: &str,
        cmds: Vec<Constraint>,
    ) -> Result<Self, DbError> {
        Self::make(db, module, Some((file, mode, cmds)))
    }

    fn make(
        db: &Db,
        module: ModuleId,
        cons: Option<(&str, &str, Vec<Constraint>)>,
    ) -> Result<Self, DbError> {
        let src = db.snapshot().design;
        if module.raw() >= src.modules.len() {
            return Err(DbError::OutOfRange(ObjRef::Module(module)));
        }
        if !src.modules.is_alive(module) {
            return Err(DbError::Dead(ObjRef::Module(module)));
        }
        let members = members_of(&src, module);
        check_not_shared(&src, module, &members)?;
        let mut copy = db.fork();
        let mut txn = copy.begin();
        for i in 0..txn.design().io_pins.len() {
            if *txn.design().io_pins.alive.get(i) {
                txn.delete_io_pin(sc_core::id::IoPinId::new(i))?;
            }
        }
        txn.set_top(Some(module))?;
        if let Some((file, mode, cmds)) = cons {
            let all = txn.design().scenarios.clone();
            let keep: Vec<_> = all.iter().filter(|s| s.mode == mode).cloned().collect();
            if keep.len() != all.len() {
                txn.set_scenarios(keep)?;
            }
            txn.set_constraints(file, mode, cmds)?;
        }
        // The definition has one occurrence under the new top: the guarded set is computed again.
        let rec = txn
            .design()
            .extensions
            .get(crate::hierarchy::HIER.name)
            .and_then(|e| e.downcast_ref::<crate::hierarchy::HierRecord>())
            .cloned();
        if let Some(rec) = rec {
            let new = crate::flatten::refresh_guard(txn.design(), rec);
            txn.set_extension(Arc::new(new))?;
        }
        let _ = txn.commit("block copy");
        let base = copy.snapshot().design;
        let src_rows = Rows::of(&src, &members);
        Ok(Self {
            db: copy,
            module,
            base,
            src,
            src_rows,
            members,
        })
    }

    /// The definition, the same module id in the copy and in the design.
    #[must_use]
    pub fn module(&self) -> ModuleId {
        self.module
    }

    /// The modules of the block, ascending: the definition and every module below it.
    #[must_use]
    pub fn members(&self) -> &[ModuleId] {
        &self.members
    }

    /// The copy, to read.
    #[must_use]
    pub fn db(&self) -> &Db {
        &self.db
    }

    /// The copy, to edit with a transaction like a whole design.
    pub fn db_mut(&mut self) -> &mut Db {
        &mut self.db
    }

    /// Writes the edit of the copy into the modules of the design `txn` belongs to. See the
    /// [module](self) documentation for what it applies and refuses. Rows are taken in
    /// ascending id order. The guard of `txn` is off only inside the call.
    ///
    /// The checks run before the first change. On `Err` drop `txn`.
    ///
    /// # Errors
    /// [`DbError::BlockStale`] (`DB0230`), [`DbError::BlockPort`] (`DB0229`) and
    /// [`DbError::BlockEdit`] (`DB0231`).
    pub fn write_back(&self, txn: &mut Txn) -> Result<(), DbError> {
        let edited = self.db.snapshot().design;
        let cur = Rows::of(txn.design(), &self.members);
        check_fresh(&self.src, txn.design(), &self.src_rows, &cur)?;
        let new = Rows::of(&edited, &self.members);
        let is = flags(&self.base, &self.members);
        check_outside(&self.base, &edited, &is)?;
        check_ports(&self.base, &edited, &self.src_rows, &new)?;
        check_members(&self.base, &edited, &self.src_rows, &new, &is)?;
        let was = txn.set_guard_off(true);
        let done = apply(txn, &self.base, &edited, &self.src_rows, &new);
        txn.set_guard_off(was);
        done
    }
}

/// The definition and every module below it, ascending.
fn members_of(d: &Design, top: ModuleId) -> Vec<ModuleId> {
    let mut below: BTreeMap<ModuleId, Vec<ModuleId>> = BTreeMap::new();
    for i in 0..d.insts.len() {
        if let (true, MasterRef::Module(c)) = (*d.insts.alive.get(i), *d.insts.master.get(i)) {
            below.entry(*d.insts.parent.get(i)).or_default().push(c);
        }
    }
    let mut seen = BTreeSet::from([top]);
    let mut work = vec![top];
    while let Some(m) = work.pop() {
        for &c in below.get(&m).map_or(&[][..], Vec::as_slice) {
            if seen.insert(c) {
                work.push(c);
            }
        }
    }
    let mut out: Vec<ModuleId> = seen.into_iter().collect();
    out.sort_unstable();
    out
}

fn module_name(d: &Design, m: ModuleId) -> &str {
    d.name(*d.modules.name.get(m.raw()))
}

fn check_not_shared(d: &Design, top: ModuleId, members: &[ModuleId]) -> Result<(), DbError> {
    let is = flags(d, members);
    for i in 0..d.insts.len() {
        let (alive, parent) = (*d.insts.alive.get(i), *d.insts.parent.get(i));
        if let (true, MasterRef::Module(c)) = (alive, *d.insts.master.get(i))
            && c != top
            && inside(&is, c)
            && !inside(&is, parent)
        {
            return Err(DbError::BlockShared(format!(
                "module `{}` below the block `{}` is also instantiated as `{}` in module `{}`",
                module_name(d, c),
                module_name(d, top),
                d.inst_local(InstId::new(i)),
                module_name(d, parent)
            )));
        }
    }
    Ok(())
}

type PinView = Vec<(sc_core::id::NameId, Option<i32>, Option<NetId>)>;

fn pins_view(d: &Design, i: InstId) -> PinView {
    d.pins_of(i)
        .into_iter()
        .map(|p| {
            (
                *d.pins.port.get(p.raw()),
                d.pins.bit_of(p),
                *d.pins.net.get(p.raw()),
            )
        })
        .collect()
}

/// The columns of an instance that the write-back applies or that must not change.
fn inst_core_same(a: &Design, b: &Design, i: InstId) -> bool {
    let r = i.raw();
    a.insts.alive.get(r) == b.insts.alive.get(r)
        && a.insts.parent.get(r) == b.insts.parent.get(r)
        && a.insts.scope.get(r) == b.insts.scope.get(r)
        && a.insts.name.get(r) == b.insts.name.get(r)
        && a.insts.master.get(r) == b.insts.master.get(r)
        && a.insts.x.get(r) == b.insts.x.get(r)
        && a.insts.y.get(r) == b.insts.y.get(r)
        && a.insts.orient.get(r) == b.insts.orient.get(r)
        && a.insts.status.get(r) == b.insts.status.get(r)
        && a.insts.origin_of(i) == b.insts.origin_of(i)
        && a.insts.keep_of(i) == b.insts.keep_of(i)
        && a.insts.dp_region_of(i) == b.insts.dp_region_of(i)
        && a.insts.group_of(i) == b.insts.group_of(i)
}

fn net_same(a: &Design, b: &Design, n: NetId) -> bool {
    let r = n.raw();
    a.nets.alive.get(r) == b.nets.alive.get(r)
        && a.nets.parent.get(r) == b.nets.parent.get(r)
        && a.nets.scope.get(r) == b.nets.scope.get(r)
        && a.nets.name.get(r) == b.nets.name.get(r)
        && a.nets.bit_of(n) == b.nets.bit_of(n)
        && a.nets.constant_of(n) == b.nets.constant_of(n)
}

fn port_same(a: &Design, b: &Design, p: u32) -> bool {
    a.ports.alive.get(p) == b.ports.alive.get(p)
        && a.ports.module.get(p) == b.ports.module.get(p)
        && a.ports.name.get(p) == b.ports.name.get(p)
        && a.ports.bit.get(p) == b.ports.bit.get(p)
        && a.ports.dir.get(p) == b.ports.dir.get(p)
        && a.ports.net.get(p) == b.ports.net.get(p)
}

fn region_same(a: &Design, b: &Design, r: DpRegionId) -> bool {
    let n = r.raw();
    n < a.dp_regions.len()
        && n < b.dp_regions.len()
        && a.dp_regions.is_alive(r) == b.dp_regions.is_alive(r)
        && a.dp_regions.name.get(n) == b.dp_regions.name.get(n)
        && a.dp_regions.record(r) == b.dp_regions.record(r)
        && a.dp_regions.ports(r) == b.dp_regions.ports(r)
        && a.dp_regions.addends(r) == b.dp_regions.addends(r)
}

/// `DB0230`: the rows of the members in `now` are the rows the copy was taken from.
fn check_fresh(src: &Design, now: &Design, was: &Rows, cur: &Rows) -> Result<(), DbError> {
    let stale = |what: &str, row: u32| {
        Err(DbError::BlockStale(format!(
            "the {what} {row} of the block changed in the design after the copy was taken"
        )))
    };
    if cur.insts != was.insts {
        return stale("instance list", 0);
    }
    if cur.nets != was.nets {
        return stale("net list", 0);
    }
    if cur.ports != was.ports {
        return stale("port list", 0);
    }
    if let Some(i) = was
        .insts
        .iter()
        .find(|&&i| !inst_core_same(src, now, i) || pins_view(src, i) != pins_view(now, i))
    {
        return stale("instance", i.raw());
    }
    if let Some(n) = was.nets.iter().find(|&&n| !net_same(src, now, n)) {
        return stale("net", n.raw());
    }
    if let Some(&p) = was.ports.iter().find(|&&p| !port_same(src, now, p)) {
        return stale("port", p);
    }
    let (regions, _) = was.refs(src);
    if let Some(r) = regions.iter().find(|&&r| !region_same(src, now, r)) {
        return stale("datapath region", r.raw());
    }
    Ok(())
}

fn refuse<T>(why: String) -> Result<T, DbError> {
    Err(DbError::BlockEdit(why))
}

/// `DB0231`: nothing outside the members changed.
fn check_outside(base: &Design, edited: &Design, is: &[bool]) -> Result<(), DbError> {
    for k in base.extensions.keys().chain(edited.extensions.keys()) {
        let same = match (base.extensions.get(k), edited.extensions.get(k)) {
            (Some(a), Some(b)) => Arc::ptr_eq(a, b),
            (None, None) => true,
            _ => false,
        };
        if !same && *k != crate::hierarchy::HIER.name {
            return refuse(format!("the extension `{k}` changed"));
        }
    }
    if edited.modules.len() != base.modules.len() {
        return refuse("the edit made a module".to_owned());
    }
    if let Some(m) =
        (0..base.modules.len()).find(|&m| base.modules.alive.get(m) != edited.modules.alive.get(m))
    {
        return refuse(format!(
            "the edit deleted module `{}`",
            module_name(base, ModuleId::new(m))
        ));
    }
    if edited.scopes.len() != base.scopes.len() {
        return refuse("the edit made a scope".to_owned());
    }
    outside_insts(base, edited, is)?;
    outside_nets_ports(base, edited, is)
}

fn outside_insts(base: &Design, edited: &Design, is: &[bool]) -> Result<(), DbError> {
    let (b, e) = (&base.insts, &edited.insts);
    let changed = !e.master.changed_chunks(&b.master).is_empty()
        || !e.alive.changed_chunks(&b.alive).is_empty()
        || !e.x.changed_chunks(&b.x).is_empty()
        || !e.y.changed_chunks(&b.y).is_empty()
        || !e.status.changed_chunks(&b.status).is_empty()
        || !e.origin.changed_chunks(&b.origin).is_empty()
        || !e.keep.changed_chunks(&b.keep).is_empty()
        || !e.dp_region.changed_chunks(&b.dp_region).is_empty()
        || !edited.pins.net.changed_chunks(&base.pins.net).is_empty()
        || !edited
            .pins
            .alive
            .changed_chunks(&base.pins.alive)
            .is_empty();
    if !changed {
        return Ok(());
    }
    let from_base = |i: u32| i < b.len();
    for i in 0..e.len() {
        let parent = *e.parent.get(i);
        let was = if from_base(i) {
            *b.parent.get(i)
        } else {
            parent
        };
        if inside(is, parent) || inside(is, was) {
            continue;
        }
        let id = InstId::new(i);
        let same = from_base(i)
            && inst_core_same(base, edited, id)
            && pins_view(base, id) == pins_view(edited, id);
        if !same {
            return refuse(format!(
                "the edit changed instance `{}` of module `{}`, outside the block",
                edited.inst_local(id),
                module_name(edited, parent)
            ));
        }
    }
    Ok(())
}

fn outside_nets_ports(base: &Design, edited: &Design, is: &[bool]) -> Result<(), DbError> {
    for n in (0..edited.nets.len()).filter(|&n| !inside(is, *edited.nets.parent.get(n))) {
        let id = NetId::new(n);
        if n >= base.nets.len() || !net_same(base, edited, id) {
            return refuse(format!(
                "the edit changed net `{}` outside the block",
                edited.net_local(n)
            ));
        }
    }
    for p in (0..edited.ports.len()).filter(|&p| !inside(is, *edited.ports.module.get(p))) {
        if p >= base.ports.len() || !port_same(base, edited, p) {
            return refuse(format!(
                "the edit changed port `{}` outside the block",
                edited.name(*edited.ports.name.get(p))
            ));
        }
    }
    Ok(())
}

/// The direction of the module ports that the instances of the block use as masters.
type PortDirs = BTreeMap<(ModuleId, String, Option<i32>), PortDir>;

fn port_dirs(d: &Design, modules: &BTreeSet<ModuleId>) -> PortDirs {
    let mut out = PortDirs::new();
    for p in 0..d.ports.len() {
        let m = *d.ports.module.get(p);
        if *d.ports.alive.get(p) && modules.contains(&m) {
            out.insert(
                (
                    m,
                    d.name(*d.ports.name.get(p)).to_owned(),
                    d.ports.bit_of(sc_core::id::PortId::new(p)),
                ),
                *d.ports.dir.get(p),
            );
        }
    }
    out
}

/// Whether the pin drives its net (an output or an inout of its master).
fn drives(d: &Design, dirs: &PortDirs, pin: sc_core::id::PinId) -> bool {
    let r = pin.raw();
    let name = d.name(*d.pins.port.get(r));
    match *d.insts.master.get(d.pins.inst.get(r).raw()) {
        MasterRef::Module(m) => dirs
            .get(&(m, name.to_owned(), d.pins.bit_of(pin)))
            .is_some_and(|&dir| dir != PortDir::Input),
        MasterRef::LibCell(c) => d.libs.as_ref().is_some_and(|l| {
            l.master(c).pins.iter().any(|p| {
                p.name == name
                    && matches!(
                        p.direction,
                        crate::library::PinDirection::Output | crate::library::PinDirection::Inout
                    )
            })
        }),
    }
}

/// The number of drivers inside the members on each net of `nets`.
fn driver_counts(
    d: &Design,
    insts: &[InstId],
    nets: &BTreeSet<NetId>,
    dirs: &PortDirs,
) -> BTreeMap<NetId, u32> {
    let mut out = BTreeMap::new();
    for &i in insts {
        for pin in d.pins_of(i) {
            if let Some(n) = *d.pins.net.get(pin.raw())
                && nets.contains(&n)
                && drives(d, dirs, pin)
            {
                *out.entry(n).or_insert(0) += 1;
            }
        }
    }
    out
}

/// The drivers inside the members on each net of `nets`, as (instance, pin), in row order.
fn drivers_of(
    d: &Design,
    insts: &[InstId],
    nets: &BTreeSet<NetId>,
    dirs: &PortDirs,
) -> BTreeMap<NetId, Vec<(InstId, sc_core::id::PinId)>> {
    let mut out: BTreeMap<NetId, Vec<_>> = BTreeMap::new();
    for &i in insts {
        for pin in d.pins_of(i) {
            if let Some(n) = *d.pins.net.get(pin.raw())
                && nets.contains(&n)
                && drives(d, dirs, pin)
            {
                out.entry(n).or_default().push((i, pin));
            }
        }
    }
    out
}

/// A port of the block that the edit moved from the constant net `from` to the net `to`.
type Moved = (NetId, NetId);

/// The one change of a port net that `DB0229` allows: a tie. The port was on the net `from`,
/// constant `v` (marked); the edit moved it to a net `to` made by the edit in the same module,
/// unmarked and alive, whose only driver is an instance the edit made, a library cell whose
/// driving pin is `Master::tie_output(v)`. The net `from` stays constant `v`, dies, or is
/// unmarked with nothing left on it (no pin and no port).
fn check_tie_moves(
    base: &Design,
    edited: &Design,
    new: &Rows,
    moved: &[Moved],
    dirs: &PortDirs,
) -> Result<(), DbError> {
    if moved.is_empty() {
        return Ok(());
    }
    let to_set: BTreeSet<NetId> = moved.iter().map(|m| m.1).collect();
    let drivers = drivers_of(edited, &new.insts, &to_set, dirs);
    let mut unmarked: BTreeSet<NetId> = BTreeSet::new();
    for &(from, to) in moved {
        let (old_name, new_name) = (edited.net_local(from.raw()), edited.net_local(to.raw()));
        let refused = |why: String| -> Result<(), DbError> {
            Err(DbError::BlockPort(format!(
                "the edit moves a port from the net `{old_name}` to the net `{new_name}`: {why}"
            )))
        };
        let Some(v) = base.nets.constant_of(from) else {
            return refused("the old net was not constant".into());
        };
        if to.raw() < base.nets.len() || !*edited.nets.alive.get(to.raw()) {
            return refused("the new net is not a net the edit made".into());
        }
        if edited.nets.parent.get(to.raw()) != base.nets.parent.get(from.raw()) {
            return refused("the new net is in another module".into());
        }
        if edited.nets.constant_of(to).is_some() {
            return refused("the new net is marked constant".into());
        }
        let found = drivers.get(&to).map_or(&[][..], Vec::as_slice);
        let [(inst, pin)] = found else {
            return refused(format!("the new net has {} drivers, not 1", found.len()));
        };
        let MasterRef::LibCell(c) = *edited.insts.master.get(inst.raw()) else {
            return refused("its driver is not a library cell".into());
        };
        if inst.raw() < base.insts.len() {
            return refused("its driver is not an instance the edit made".into());
        }
        let Some(libs) = edited.libs.as_ref() else {
            return refused("the design has no library".into());
        };
        let m = libs.master(c);
        let pin_name = edited.name(*edited.pins.port.get(pin.raw()));
        if m.tie_output(v).is_none_or(|k| m.pins[k].name != pin_name) {
            return refused(format!(
                "its driver `{}` pin `{pin_name}` is no tie of the constant {}",
                m.name,
                u8::from(v)
            ));
        }
        if *edited.nets.alive.get(from.raw()) {
            match edited.nets.constant_of(from) {
                Some(x) if x == v => {}
                Some(_) => return refused("the old net changed its constant".into()),
                None => {
                    unmarked.insert(from);
                }
            }
        }
    }
    if unmarked.is_empty() {
        return Ok(());
    }
    // An old net that lost its mark must be empty: a pin or a port left on it would float.
    for &i in &new.insts {
        for pin in edited.pins_of(i) {
            if let Some(n) = *edited.pins.net.get(pin.raw())
                && unmarked.contains(&n)
            {
                return Err(DbError::BlockPort(format!(
                    "the edit clears the constant mark of the net `{}`, which a pin is still on",
                    edited.net_local(n.raw())
                )));
            }
        }
    }
    for &p in &new.ports {
        if let Some(n) = edited.ports.net_of(sc_core::id::PortId::new(p))
            && unmarked.contains(&n)
        {
            return Err(DbError::BlockPort(format!(
                "the edit clears the constant mark of the net `{}`, which a port is still on",
                edited.net_local(n.raw())
            )));
        }
    }
    Ok(())
}

/// `DB0229`: the interface of the block is the same.
fn check_ports(base: &Design, edited: &Design, old: &Rows, new: &Rows) -> Result<(), DbError> {
    let at = |d: &Design, p: u32| {
        format!(
            "port `{}` of module `{}`",
            d.name(*d.ports.name.get(p)),
            module_name(d, *d.ports.module.get(p))
        )
    };
    if old.ports.len() != new.ports.len() {
        return Err(DbError::BlockPort(format!(
            "the edit changes the ports of the block: {} ports became {}",
            old.ports.len(),
            new.ports.len()
        )));
    }
    let mut out_nets = BTreeSet::new();
    let mut in_nets = BTreeSet::new();
    let mut moved: Vec<Moved> = Vec::new();
    for (&po, &pn) in old.ports.iter().zip(&new.ports) {
        let same = base.ports.module.get(po) == edited.ports.module.get(pn)
            && base.name(*base.ports.name.get(po)) == edited.name(*edited.ports.name.get(pn))
            && base.ports.bit.get(po) == edited.ports.bit.get(pn)
            && base.ports.dir.get(po) == edited.ports.dir.get(pn);
        if !same {
            return Err(DbError::BlockPort(format!(
                "the edit changes the ports of the block: {}",
                at(base, po)
            )));
        }
        let (nb, ne) = (
            base.ports.net_of(sc_core::id::PortId::new(po)),
            edited.ports.net_of(sc_core::id::PortId::new(pn)),
        );
        if nb != ne || ne.is_some_and(|n| !*edited.nets.alive.get(n.raw())) {
            // A tie is the one move allowed: an output port off a constant net (checked below).
            let tie = matches!(base.ports.dir.get(po), PortDir::Output)
                .then_some((nb, ne))
                .and_then(|m| Some((m.0?, m.1?)))
                .filter(|&(_, b)| *edited.nets.alive.get(b.raw()));
            let Some(m) = tie else {
                return Err(DbError::BlockPort(format!(
                    "the edit puts {} on another net",
                    at(base, po)
                )));
            };
            moved.push(m);
        }
        match (base.ports.dir.get(po), nb) {
            (PortDir::Output, Some(n)) => out_nets.insert(n),
            (PortDir::Input, Some(n)) => in_nets.insert(n),
            _ => false,
        };
    }
    let mut masters: BTreeSet<ModuleId> = BTreeSet::new();
    for (d, r) in [(base, old), (edited, new)] {
        for &i in &r.insts {
            if let MasterRef::Module(m) = *d.insts.master.get(i.raw()) {
                masters.insert(m);
            }
        }
    }
    let dirs = port_dirs(edited, &masters);
    let all: BTreeSet<NetId> = out_nets.union(&in_nets).copied().collect();
    let (before, after) = (
        driver_counts(base, &old.insts, &all, &dirs),
        driver_counts(edited, &new.insts, &all, &dirs),
    );
    let count = |m: &BTreeMap<NetId, u32>, n: &NetId| m.get(n).copied().unwrap_or(0);
    for n in &out_nets {
        if count(&before, n) != count(&after, n) {
            return Err(DbError::BlockPort(format!(
                "the edit changes the drivers of the output port net `{}` inside the block from {} to {}",
                edited.net_local(n.raw()),
                count(&before, n),
                count(&after, n)
            )));
        }
    }
    for n in &in_nets {
        if count(&after, n) != 0 {
            return Err(DbError::BlockPort(format!(
                "the edit puts a driver inside the block on the input port net `{}`",
                edited.net_local(n.raw())
            )));
        }
    }
    check_tie_moves(base, edited, new, &moved, &dirs)
}

/// `DB0231`: what the edit did inside the members can be applied.
fn check_members(
    base: &Design,
    edited: &Design,
    old: &Rows,
    new: &Rows,
    is: &[bool],
) -> Result<(), DbError> {
    let old_len = base.insts.len();
    for &i in &old.insts {
        let r = i.raw();
        if !*edited.insts.alive.get(r) {
            continue;
        }
        let name = edited.inst_local(i);
        if base.insts.name.get(r) != edited.insts.name.get(r) {
            return refuse(format!("the edit renamed instance `{name}`"));
        }
        if base.insts.scope.get(r) != edited.insts.scope.get(r) {
            return refuse(format!("the edit moved instance `{name}` to another scope"));
        }
        let names = |d: &Design| -> Vec<_> {
            pins_view(d, i)
                .into_iter()
                .map(|(n, b, _)| (d.name(n).to_owned(), b))
                .collect()
        };
        if names(base) != names(edited) {
            return refuse(format!("the edit changes the pins of instance `{name}`"));
        }
    }
    for &i in new.insts.iter().filter(|i| i.raw() >= old_len) {
        if let MasterRef::Module(m) = *edited.insts.master.get(i.raw())
            && m.raw() >= base.modules.len()
        {
            return refuse(format!(
                "instance `{}` has a module the design does not have",
                edited.inst_local(i)
            ));
        }
    }
    for &n in &old.nets {
        if *edited.nets.alive.get(n.raw())
            && base.nets.name.get(n.raw()) != edited.nets.name.get(n.raw())
        {
            return refuse(format!(
                "the edit renamed net `{}`",
                edited.net_local(n.raw())
            ));
        }
    }
    check_regions(base, edited, old, new, is)?;
    check_groups(base, edited, new)
}

fn check_regions(
    base: &Design,
    edited: &Design,
    old: &Rows,
    new: &Rows,
    is: &[bool],
) -> Result<(), DbError> {
    let (mut regions, _) = new.refs(edited);
    regions.extend(old.refs(base).0);
    regions.sort_unstable();
    regions.dedup();
    for r in regions {
        let name = edited.name(*edited.dp_regions.name.get(r.raw()));
        let ports_ok = edited
            .dp_regions
            .ports(r)
            .iter()
            .filter_map(|p| p.1)
            .all(|n| inside(is, *edited.nets.parent.get(n.raw())));
        if !ports_ok {
            return refuse(format!(
                "the datapath region `{name}` names a net outside the block"
            ));
        }
        if r.raw() >= base.dp_regions.len() || !base.dp_regions.is_alive(r) {
            continue;
        }
        if !edited.dp_regions.is_alive(r) {
            continue;
        }
        match (base.dp_regions.record(r), edited.dp_regions.record(r)) {
            (None, None) => {}
            (Some(a), Some(b)) if (a.kind, a.width, a.parent) == (b.kind, b.width, b.parent) => {}
            _ => {
                return refuse(format!(
                    "the edit changes the kind, width or parent of the datapath region `{name}`"
                ));
            }
        }
    }
    Ok(())
}

fn check_groups(base: &Design, edited: &Design, new: &Rows) -> Result<(), DbError> {
    for g in new.refs(edited).1 {
        if g.raw() >= base.groups.len()
            && edited
                .groups
                .region_of(g)
                .is_some_and(|r| r.raw() >= base.regions.len())
        {
            return refuse(format!(
                "the new group `{}` names a region the design does not have",
                edited.name(*edited.groups.name.get(g.raw()))
            ));
        }
    }
    Ok(())
}

/// What the write-back keeps while it works: the rows made in the design for rows of the copy.
struct Made {
    nets: BTreeMap<NetId, NetId>,
    regions: BTreeMap<DpRegionId, DpRegionId>,
    groups: BTreeMap<GroupId, GroupId>,
}

impl Made {
    fn net(&self, n: NetId) -> NetId {
        self.nets.get(&n).copied().unwrap_or(n)
    }

    fn region(&self, r: DpRegionId) -> DpRegionId {
        self.regions.get(&r).copied().unwrap_or(r)
    }

    fn group(&self, g: GroupId) -> GroupId {
        self.groups.get(&g).copied().unwrap_or(g)
    }
}

fn apply(
    txn: &mut Txn,
    base: &Design,
    edited: &Design,
    old: &Rows,
    new: &Rows,
) -> Result<(), DbError> {
    let mut made = Made {
        nets: BTreeMap::new(),
        regions: BTreeMap::new(),
        groups: BTreeMap::new(),
    };
    apply_nets(txn, base, edited, new, &mut made)?;
    for (&po, &pn) in old.ports.iter().zip(&new.ports) {
        let (from, to) = (
            base.ports.net_of(sc_core::id::PortId::new(po)),
            edited.ports.net_of(sc_core::id::PortId::new(pn)),
        );
        if from != to {
            txn.connect_port(sc_core::id::PortId::new(po), to.map(|n| made.net(n)))?;
        }
    }
    apply_groups(txn, base, edited, new, &mut made)?;
    let (regions, _) = new.refs(edited);
    for &r in &regions {
        make_region(txn, base, edited, &mut made, r)?;
    }
    for &i in new.insts.iter().filter(|i| i.raw() >= base.insts.len()) {
        add_inst(txn, edited, i, &made)?;
    }
    for &i in old
        .insts
        .iter()
        .filter(|i| *edited.insts.alive.get(i.raw()))
    {
        patch_inst(txn, base, edited, i, &made)?;
    }
    for &r in &old.refs(base).0 {
        if base.dp_regions.is_alive(r) && !edited.dp_regions.is_alive(r) {
            txn.dissolve_dp_region(r)?;
        }
    }
    for &i in old
        .insts
        .iter()
        .filter(|i| !*edited.insts.alive.get(i.raw()))
    {
        txn.delete_inst(i)?;
    }
    let gone: Vec<NetId> = old
        .nets
        .iter()
        .copied()
        .filter(|n| !*edited.nets.alive.get(n.raw()))
        .collect();
    txn.delete_nets(&gone)
}

fn apply_nets(
    txn: &mut Txn,
    base: &Design,
    edited: &Design,
    new: &Rows,
    made: &mut Made,
) -> Result<(), DbError> {
    for &n in &new.nets {
        let r = n.raw();
        if r >= base.nets.len() {
            let name = edited.net_local(r).to_owned();
            let at = *edited.nets.scope.get(r);
            let c =
                txn.add_net_bit(at, &name, edited.nets.bit_of(n), *edited.nets.parent.get(r))?;
            if let Some(v) = edited.nets.constant_of(n) {
                txn.set_net_constant(c, Some(v))?;
            }
            made.nets.insert(n, c);
        } else if base.nets.constant_of(n) != edited.nets.constant_of(n) {
            txn.set_net_constant(n, edited.nets.constant_of(n))?;
        }
    }
    Ok(())
}

fn apply_groups(
    txn: &mut Txn,
    base: &Design,
    edited: &Design,
    new: &Rows,
    made: &mut Made,
) -> Result<(), DbError> {
    for g in new.refs(edited).1 {
        if g.raw() >= base.groups.len() {
            let name = edited.name(*edited.groups.name.get(g.raw())).to_owned();
            made.groups
                .insert(g, txn.add_group(&name, edited.groups.region_of(g))?);
        }
    }
    Ok(())
}

/// Makes the region `r` of the copy in the design when it is new, or applies the change the
/// copy made to an existing one. The parent comes first.
fn make_region(
    txn: &mut Txn,
    base: &Design,
    edited: &Design,
    made: &mut Made,
    r: DpRegionId,
) -> Result<(), DbError> {
    if made.regions.contains_key(&r) || !edited.dp_regions.is_alive(r) {
        return Ok(());
    }
    let ports: Vec<_> = edited
        .dp_regions
        .ports(r)
        .iter()
        .map(|&(role, n, inv)| (role, n.map(|n| made.net(n)), inv))
        .collect();
    if r.raw() < base.dp_regions.len() {
        return update_region(txn, base, edited, r, &ports);
    }
    let name = edited.name(*edited.dp_regions.name.get(r.raw())).to_owned();
    let id = if let Some(rec) = edited.dp_regions.record(r) {
        if let Some(p) = rec.parent {
            make_region(txn, base, edited, made, p)?;
        }
        let parent = rec.parent.map(|p| made.region(p));
        txn.add_dp_region_with(&name, crate::dp_region::ArithRecord { parent, ..*rec })
    } else {
        txn.add_dp_region(&name)
    };
    made.regions.insert(r, id);
    txn.set_dp_addends(id, edited.dp_regions.addends(r).to_vec())?;
    txn.set_dp_ports(id, ports)
}

fn update_region(
    txn: &mut Txn,
    base: &Design,
    edited: &Design,
    r: DpRegionId,
    ports: &[crate::dp_region::PortNet],
) -> Result<(), DbError> {
    let arch = |d: &Design| d.dp_regions.record(r).map(|x| x.arch);
    if arch(base) != arch(edited)
        && let Some(a) = arch(edited)
    {
        txn.set_dp_arch(r, a)?;
    }
    if base.dp_regions.addends(r) != edited.dp_regions.addends(r) {
        txn.set_dp_addends(r, edited.dp_regions.addends(r).to_vec())?;
    }
    let net_changed = base.dp_regions.ports(r) != edited.dp_regions.ports(r);
    let mapped_changed = ports != edited.dp_regions.ports(r);
    if net_changed || mapped_changed {
        txn.set_dp_ports(r, ports.to_vec())?;
    }
    Ok(())
}

fn add_inst(txn: &mut Txn, d: &Design, i: InstId, made: &Made) -> Result<(), DbError> {
    let r = i.raw();
    let name = d.inst_local(r).to_owned();
    let c = txn.add_inst(
        *d.insts.scope.get(r),
        &name,
        *d.insts.parent.get(r),
        *d.insts.master.get(r),
    )?;
    txn.set_inst_origin(c, d.insts.origin_of(i))?;
    txn.set_inst_keep(c, d.insts.keep_of(i))?;
    set_place(txn, d, i, c)?;
    if let Some(region) = d.insts.dp_region_of(i) {
        txn.set_inst_dp_region(c, Some(made.region(region)))?;
    }
    if let Some(g) = d.insts.group_of(i) {
        txn.set_inst_group(c, Some(made.group(g)))?;
    }
    for pin in d.pins_of(i) {
        let np = txn.add_pin_bit(c, d.name(*d.pins.port.get(pin.raw())), d.pins.bit_of(pin))?;
        if let Some(n) = *d.pins.net.get(pin.raw()) {
            txn.connect(np, Some(made.net(n)))?;
        }
    }
    Ok(())
}

fn set_place(txn: &mut Txn, d: &Design, from: InstId, to: InstId) -> Result<(), DbError> {
    let r = from.raw();
    let status = *d.insts.status.get(r);
    if status == crate::tables::PlaceStatus::Unplaced {
        return Ok(());
    }
    let at = sc_core::geom::Point {
        x: *d.insts.x.get(r),
        y: *d.insts.y.get(r),
    };
    txn.place(to, at, *d.insts.orient.get(r), status)
}

fn same_place(a: &Design, b: &Design, i: InstId) -> bool {
    let r = i.raw();
    a.insts.x.get(r) == b.insts.x.get(r)
        && a.insts.y.get(r) == b.insts.y.get(r)
        && a.insts.orient.get(r) == b.insts.orient.get(r)
        && a.insts.status.get(r) == b.insts.status.get(r)
}

fn patch_inst(
    txn: &mut Txn,
    base: &Design,
    edited: &Design,
    i: InstId,
    made: &Made,
) -> Result<(), DbError> {
    let r = i.raw();
    if base.insts.master.get(r) != edited.insts.master.get(r) {
        txn.set_master(i, *edited.insts.master.get(r))?;
    }
    if base.insts.origin_of(i) != edited.insts.origin_of(i) {
        txn.set_inst_origin(i, edited.insts.origin_of(i))?;
    }
    if base.insts.keep_of(i) != edited.insts.keep_of(i) {
        txn.set_inst_keep(i, edited.insts.keep_of(i))?;
    }
    if !same_place(base, edited, i) {
        let at = sc_core::geom::Point {
            x: *edited.insts.x.get(r),
            y: *edited.insts.y.get(r),
        };
        txn.place(
            i,
            at,
            *edited.insts.orient.get(r),
            *edited.insts.status.get(r),
        )?;
    }
    if base.insts.dp_region_of(i) != edited.insts.dp_region_of(i) {
        txn.set_inst_dp_region(i, edited.insts.dp_region_of(i).map(|x| made.region(x)))?;
    }
    if base.insts.group_of(i) != edited.insts.group_of(i) {
        txn.set_inst_group(i, edited.insts.group_of(i).map(|x| made.group(x)))?;
    }
    for (b, e) in base.pins_of(i).into_iter().zip(edited.pins_of(i)) {
        let want = *edited.pins.net.get(e.raw());
        if *base.pins.net.get(b.raw()) != want {
            txn.connect(b, want.map(|n| made.net(n)))?;
        }
    }
    Ok(())
}
