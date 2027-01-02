//! Transactions: the writer's pending set of changes.

use std::collections::HashMap;
use std::sync::Arc;

use craft_api::diag::{Diagnostic, ObjRef};
use craft_core::geom::{Dbu, Orient, Point, Rect};
use craft_core::id::{
    BlockageId, BusId, DpRegionId, GcellGridId, GroupId, InstId, IoPinId, LayerId, LibCellId,
    ModuleId, NameId, NetId, PinId, PortId, RegionId, RowId, ScopeId, SegId, TrackId, ViaDefId,
    ViaId,
};
use craft_core::names::{NameLookup, port_bit_names};

use crate::column::Column;
use crate::constraints::{Constraint, ConstraintRule, Constraints};
use crate::corners::{Corner, match_cells};
use crate::db::{Change, Db};
use crate::design::Design;
use crate::dp_region::{dissolved_note, merged_note};
use crate::error::{DbError, ShapeRule};
use crate::ext::{Extension, ExtensionDef};
use crate::journal::{Bulk, Op, Routes};
use crate::libset::LibSet;
use crate::parasitics::{Parasitics, RcNet};
use crate::route_tables::{RouteRule, Seg, Via, ViaDef, ViaDefParams, ViaRef};
use crate::scenarios::ScenarioDef;
use crate::tables::{
    BlockageKind, BusKind, InstOrigin, MasterRef, NO_BIT, NO_GROUP, NO_LAYER, PlaceStatus, PortDir,
    RegionKind, TrackDir, canonical_place, canonical_step, is_normalised,
};
use crate::tracks::TrackPattern;

/// A pending set of changes. It works on a copy of the design, so readers never see it.
///
/// A call that fails has no effect and is not logged. Dropping a `Txn` without
/// [`Txn::commit`] discards its table changes. Names it interned and IDs it handed out
/// stay used.
#[derive(Debug)]
pub struct Txn<'a> {
    db: &'a mut Db,
    design: Design,
    ops: Vec<Op>,
    /// The counted netlist calls of a bulk transaction ([`Txn::bulk`]), `None` otherwise.
    bulk: Option<Bulk>,
    /// The constant nets of the design, keyed by module and value. Filled by one pass over
    /// the nets on the first `add_const_net` call, then kept up to date by that method.
    const_nets: HashMap<(ModuleId, bool), NetId>,
    /// True once `const_nets` holds the nets that existed before the first call.
    const_indexed: bool,
    /// The paths that a local name of the root scope reads through: for each instance or net
    /// at the root scope whose name has a `/`, the module and every prefix of the name at a
    /// separator. Filled by one pass over the rows on the first `add_scope`, then kept up to
    /// date by `add_inst` and `add_net_bit`.
    local_paths: Option<std::collections::HashSet<(ModuleId, String)>>,
    /// The paths that the name of a scope of several levels (`a/b`) reads through: for each
    /// such scope, its module and every path of its parent and a prefix of its name at a
    /// separator. Filled by one pass over the scope table on the first `add_scope` that needs
    /// it, then kept up to date by `add_scope`.
    scope_mids: Option<std::collections::HashSet<(ModuleId, String)>>,
    /// True while a call that moves hierarchy may edit guarded modules.
    guard_off: bool,
    /// The notes of the calls that dissolved datapath regions on their own (a deleted boundary
    /// net); they come back in [`Change::notes`].
    notes: Vec<craft_api::diag::Diagnostic>,
    /// How many times the net table was scanned for constant nets.
    #[cfg(test)]
    const_scans: u32,
}

/// The error for a net to delete that `obj` is still on; `on` says what `obj` is, by name.
fn net_in_use(d: &Design, net: NetId, obj: ObjRef, on: String) -> DbError {
    DbError::NetInUse {
        net,
        net_name: port_bit_names(&d.net_name(net), d.nets.bit_of(net)).0,
        obj,
        on,
    }
}

/// Rejects a deletion of the nets `gone` holds for while a live route segment or via is on one,
/// naming the lowest such segment, then via. One pass over both tables.
///
/// # Errors
/// [`DbError::NetRouted`].
pub(crate) fn check_unrouted(d: &Design, gone: impl Fn(NetId) -> bool) -> Result<(), DbError> {
    for s in 0..d.segs.len() {
        let id = SegId::new(s);
        if d.segs.is_alive(id) && gone(*d.segs.net.get(s)) {
            return Err(DbError::NetRouted {
                net: *d.segs.net.get(s),
                obj: ObjRef::Seg(id),
            });
        }
    }
    for v in 0..d.vias.len() {
        let id = ViaId::new(v);
        if d.vias.is_alive(id) && gone(*d.vias.net.get(v)) {
            return Err(DbError::NetRouted {
                net: *d.vias.net.get(v),
                obj: ObjRef::Via(id),
            });
        }
    }
    Ok(())
}

fn check(len: u32, alive: impl FnOnce() -> bool, raw: u32, obj: ObjRef) -> Result<(), DbError> {
    if raw >= len {
        Err(DbError::OutOfRange(obj))
    } else if alive() {
        Ok(())
    } else {
        Err(DbError::Dead(obj))
    }
}

/// Rejects `i32::MIN`, which the columns use for "no bit".
fn check_bit(bit: Option<i32>) -> Result<(), DbError> {
    if bit == Some(NO_BIT) {
        Err(DbError::BitRange)
    } else {
        Ok(())
    }
}

/// Rejects a rectangle whose lower-left corner is above or right of its upper-right corner.
fn check_rect(r: Rect) -> Result<(), DbError> {
    if is_normalised(&r) {
        Ok(())
    } else {
        Err(DbError::BadShape(ShapeRule::InvertedRect(r)))
    }
}

impl<'a> Txn<'a> {
    pub(crate) fn new(db: &'a mut Db, design: Design) -> Self {
        Self {
            db,
            design,
            ops: Vec::new(),
            bulk: None,
            const_nets: HashMap::new(),
            const_indexed: false,
            local_paths: None,
            scope_mids: None,
            guard_off: false,
            notes: Vec::new(),
            #[cfg(test)]
            const_scans: 0,
        }
    }

    /// Dissolves every live arithmetic region that has a boundary net `listed` says is going to
    /// be deleted: a region cannot name a net that is gone, and its mark ends with it. The note
    /// `DB0016` of each comes back in [`Change::notes`] at the commit.
    fn dissolve_boundary_regions(&mut self, listed: impl Fn(&Design, NetId) -> bool) {
        let hit: Vec<DpRegionId> = (0..self.design.dp_regions.len())
            .map(DpRegionId::new)
            .filter(|&id| {
                self.design.dp_regions.is_alive(id)
                    && self
                        .design
                        .dp_regions
                        .ports(id)
                        .iter()
                        .any(|p| p.1.is_some_and(|n| listed(&self.design, n)))
            })
            .collect();
        if let Ok(notes) = self.dissolve_dp_regions(&hit) {
            self.notes.extend(notes);
        }
    }

    /// Dissolves every live arithmetic region that has a boundary net in `nets`, now. A caller
    /// that takes the pins off a net in one commit and deletes the net in a later one calls it
    /// in the first, so no commit leaves a region that names a net with no driver; the note
    /// `DB0016` of each comes back in [`Change::notes`] at the commit.
    pub fn dissolve_regions_on_nets(&mut self, nets: &[NetId]) {
        let mut sorted = nets.to_vec();
        sorted.sort_unstable();
        self.dissolve_boundary_regions(|_, n| sorted.binary_search(&n).is_ok());
    }

    /// The working design. Its `names` column includes every name this transaction has
    /// interned, so [`NameLookup`] and
    /// [`Design::content_eq`] work on it while the transaction is open.
    #[must_use]
    pub fn design(&self) -> &Design {
        &self.design
    }

    /// The operations logged so far, in call order, or `None` in a bulk transaction
    /// ([`Txn::bulk`]), which counts its netlist calls instead of logging them.
    ///
    /// Not every operation goes through the netlist log that `bulk` replaces: `place` and the
    /// calls on rows, tracks, I/O pins, regions and the like push their operation directly, so
    /// they appear here even though a bulk transaction would not count them. A caller that
    /// needs the full list of netlist edits must treat `None` as "not known".
    #[must_use]
    pub fn ops(&self) -> Option<&[Op]> {
        self.bulk.is_none().then_some(self.ops.as_slice())
    }

    /// The text of a name. Looks in the name store of the database, which is up to date
    /// while the transaction is open.
    ///
    /// # Panics
    /// Panics when `id` was not produced by this database.
    #[must_use]
    pub fn name(&self, id: craft_core::id::NameId) -> &str {
        self.db.name(id)
    }

    /// Returns the ID of `s`, adding it to the name store when new. The design of this
    /// transaction shares the name store afterwards, so it can look the name up.
    ///
    /// The design lets go of its share first, so the push into the store of the database
    /// does not copy the last chunk. That keeps interning O(1) amortised.
    fn intern(&mut self, s: &str) -> craft_core::id::NameId {
        self.design.names = Column::default();
        let id = self.db.intern(s);
        self.design.names = self.db.names_column().clone();
        id
    }

    /// `scope` is the root or a scope of the tree of `module`.
    fn check_scope(&self, scope: ScopeId, module: ModuleId) -> Result<(), DbError> {
        if scope.is_root() {
            return Ok(());
        }
        let t = &self.design.scopes;
        if !t.contains(scope) {
            return Err(DbError::BadScope(format!(
                "{scope} is not a row of the scope table"
            )));
        }
        if t.owner_of(scope) != Some(module) {
            return Err(DbError::BadScope(format!(
                "{scope} is not in the tree of {module}"
            )));
        }
        Ok(())
    }

    /// The flat path of `scope`, empty for the root.
    fn scope_text(&self, scope: ScopeId) -> String {
        self.design
            .scopes
            .path_of(scope)
            .map_or(String::new(), |p| self.db.name(p).to_owned())
    }

    /// True when an object of `module` has a local name that reads, from its scope, as a path
    /// through the scope with the flat path `path`: it would have the flat name of an object
    /// of that scope.
    fn reads_through(&mut self, module: ModuleId, path: &str) -> bool {
        if self.local_paths.is_none() {
            let d = &self.design;
            let mut set = std::collections::HashSet::new();
            let mut add = |m: ModuleId, scope: ScopeId, local: &str| {
                if !craft_core::hier_name::has_sep(local) {
                    return;
                }
                let text = d.scopes.path_of(scope).map_or("", |p| self.db.name(p));
                for (prefix, _) in craft_core::hier_name::scopes(local) {
                    set.insert((m, craft_core::hier_name::object(text, prefix)));
                }
            };
            for i in 0..d.insts.len() {
                if *d.insts.alive.get(i) {
                    add(
                        *d.insts.parent.get(i),
                        *d.insts.scope.get(i),
                        d.inst_local(i),
                    );
                }
            }
            for i in 0..d.nets.len() {
                if *d.nets.alive.get(i) {
                    add(*d.nets.parent.get(i), *d.nets.scope.get(i), d.net_local(i));
                }
            }
            self.local_paths = Some(set);
        }
        self.local_paths
            .as_ref()
            .is_some_and(|s| s.contains(&(module, path.to_owned())))
    }

    /// True when the name of a scope of `module` with several levels reads as a path through
    /// the path `path`.
    fn scope_reads_through(&mut self, module: ModuleId, path: &str) -> bool {
        if self.scope_mids.is_none() {
            let t = &self.design.scopes;
            let mut set = std::collections::HashSet::new();
            for i in 0..t.len() {
                let id = ScopeId::new(i + 1);
                let name = self.db.name(*t.name.get(i));
                let Some(owner) = t.owner_of(id) else {
                    continue;
                };
                if !craft_core::hier_name::has_sep(name) {
                    continue;
                }
                let parent = t
                    .parent_of(id)
                    .and_then(|p| t.path_of(p))
                    .map_or("", |p| self.db.name(p));
                for (prefix, _) in craft_core::hier_name::scopes(name) {
                    set.insert((owner, craft_core::hier_name::object(parent, prefix)));
                }
            }
            self.scope_mids = Some(set);
        }
        self.scope_mids
            .as_ref()
            .is_some_and(|s| s.contains(&(module, path.to_owned())))
    }

    /// Notes the prefixes of the name of a new object for [`Txn::reads_through`].
    fn note_local(&mut self, scope: ScopeId, module: ModuleId, local: &str) {
        if self.local_paths.is_some() && craft_core::hier_name::has_sep(local) {
            let text = self.scope_text(scope);
            let add: Vec<String> = craft_core::hier_name::scopes(local)
                .map(|(prefix, _)| craft_core::hier_name::object(&text, prefix))
                .collect();
            if let Some(set) = self.local_paths.as_mut() {
                for p in add {
                    set.insert((module, p));
                }
            }
        }
    }

    /// Refuses a local name that reads, from its scope, as a path through a scope of the module.
    fn check_flat_name(
        &self,
        scope: ScopeId,
        module: ModuleId,
        local: &str,
    ) -> Result<(), DbError> {
        // Without a scope no name reads through one.
        if self.design.scopes.is_empty() || !craft_core::hier_name::has_sep(local) {
            return Ok(());
        }
        let text = self.scope_text(scope);
        for (prefix, _) in craft_core::hier_name::scopes(local) {
            let path = craft_core::hier_name::object(&text, prefix);
            if let Some(id) = self.db.find_name(&path)
                && self.design.scopes.has_path(module, id)
            {
                return Err(DbError::ScopeReadsThrough(format!(
                    "the name `{local}` reads as a path through the scope `{path}` of module {module}"
                )));
            }
        }
        Ok(())
    }

    fn check_module(&self, id: ModuleId) -> Result<(), DbError> {
        let t = &self.design.modules;
        check(t.len(), || t.is_alive(id), id.raw(), ObjRef::Module(id))
    }

    /// Refuses a logical edit inside a module of a multiply instantiated block.
    fn guard_module(&self, module: ModuleId) -> Result<(), DbError> {
        if self.guard_off {
            return Ok(());
        }
        let Some(rec) = self
            .design
            .extensions
            .get(crate::hierarchy::HIER.name)
            .and_then(|e| e.downcast_ref::<crate::hierarchy::HierRecord>())
        else {
            return Ok(());
        };
        let name = self.db.name(*self.design.modules.name.get(module.raw()));
        match rec.guard_of(name) {
            Some(def) => Err(DbError::MibEdit {
                module: name.to_owned(),
                def: def.to_owned(),
            }),
            None => Ok(()),
        }
    }

    /// Lets the calls that copy or move hierarchy (`uniquify`, `flatten`) edit modules a
    /// multiply instantiated block reaches. Returns the previous setting.
    pub(crate) fn set_guard_off(&mut self, off: bool) -> bool {
        std::mem::replace(&mut self.guard_off, off)
    }

    /// [`Txn::guard_module`] for the module that holds `inst`.
    fn guard_inst(&self, inst: InstId) -> Result<(), DbError> {
        self.guard_module(*self.design.insts.parent.get(inst.raw()))
    }

    fn check_inst(&self, id: InstId) -> Result<(), DbError> {
        let t = &self.design.insts;
        check(t.len(), || t.is_alive(id), id.raw(), ObjRef::Inst(id))
    }

    fn check_net(&self, id: NetId) -> Result<(), DbError> {
        let t = &self.design.nets;
        check(t.len(), || t.is_alive(id), id.raw(), ObjRef::Net(id))
    }

    fn check_pin(&self, id: PinId) -> Result<(), DbError> {
        let t = &self.design.pins;
        check(t.len(), || t.is_alive(id), id.raw(), ObjRef::Pin(id))
    }

    fn check_port(&self, id: PortId) -> Result<(), DbError> {
        let t = &self.design.ports;
        check(t.len(), || t.is_alive(id), id.raw(), ObjRef::Port(id))
    }

    fn check_row(&self, id: RowId) -> Result<(), DbError> {
        let t = &self.design.rows;
        check(t.len(), || t.is_alive(id), id.raw(), ObjRef::Row(id))
    }

    fn check_track(&self, id: TrackId) -> Result<(), DbError> {
        let t = &self.design.tracks;
        check(t.len(), || t.is_alive(id), id.raw(), ObjRef::Track(id))
    }

    fn check_io_pin(&self, id: IoPinId) -> Result<(), DbError> {
        let t = &self.design.io_pins;
        check(t.len(), || t.is_alive(id), id.raw(), ObjRef::IoPin(id))
    }

    fn check_blockage(&self, id: BlockageId) -> Result<(), DbError> {
        let t = &self.design.blockages;
        check(t.len(), || t.is_alive(id), id.raw(), ObjRef::Blockage(id))
    }

    fn check_region(&self, id: RegionId) -> Result<(), DbError> {
        let t = &self.design.regions;
        check(t.len(), || t.is_alive(id), id.raw(), ObjRef::Region(id))
    }

    fn check_group(&self, id: GroupId) -> Result<(), DbError> {
        let t = &self.design.groups;
        check(t.len(), || t.is_alive(id), id.raw(), ObjRef::Group(id))
    }

    fn check_dp_region(&self, id: DpRegionId) -> Result<(), DbError> {
        let t = &self.design.dp_regions;
        check(t.len(), || t.is_alive(id), id.raw(), ObjRef::DpRegion(id))
    }

    fn check_seg(&self, id: SegId) -> Result<(), DbError> {
        let t = &self.design.segs;
        check(t.len(), || t.is_alive(id), id.raw(), ObjRef::Seg(id))
    }

    fn check_bus(&self, id: BusId) -> Result<(), DbError> {
        let t = &self.design.buses;
        check(t.len(), || t.is_alive(id), id.raw(), ObjRef::Bus(id))
    }

    /// With a library set loaded, `layer` must be one of its layers. Without one, any layer
    /// is accepted.
    fn check_layer(&self, layer: LayerId) -> Result<(), DbError> {
        match &self.design.libs {
            Some(libs) if layer.index() >= libs.layers().len() => Err(DbError::UnknownLayer(layer)),
            _ => Ok(()),
        }
    }

    /// A library cell must be a cell of the loaded library set. Without one, no cell exists.
    fn check_lib_cell(&self, cell: LibCellId) -> Result<(), DbError> {
        let count = self.design.libs.as_ref().map_or(0, |l| l.cell_count());
        if cell.raw() < count {
            Ok(())
        } else {
            Err(DbError::OutOfRange(ObjRef::LibCell(cell)))
        }
    }

    /// Adds a module.
    pub fn add_module(&mut self, name: &str) -> ModuleId {
        let n = self.intern(name);
        while self.design.modules.len() < self.db.hwm.modules {
            self.design.modules.push_tombstone();
        }
        let id = self.design.modules.push(n);
        self.db.hwm.modules = id.raw() + 1;
        self.log_netlist(|b| b.modules += 1, || Op::AddModule { name: n, id });
        id
    }

    /// Adds a scope: an instance of the logical tree that lies in the tree of module `owner`,
    /// under `parent` (the root, or a scope of `owner`). `name` is the instance name: one path
    /// segment, or several for a name with a `/`; the flat
    /// path of the scope is the path of `parent` and `name` joined.
    ///
    /// # Errors
    /// [`DbError::Dead`] or [`DbError::OutOfRange`] when `owner` is not a live module.
    /// [`DbError::BadScope`] when `parent` is not the root or a scope of `owner`, `name` is empty or
    /// has an empty level, or `owner` already has a scope with that path.
    pub fn add_scope(
        &mut self,
        parent: ScopeId,
        owner: ModuleId,
        name: &str,
        info: &crate::tables::ScopeInfo<'_>,
    ) -> Result<ScopeId, DbError> {
        self.check_module(owner)?;
        self.check_scope(parent, owner)?;
        // A name with a `/` is the name of an instance that holds one (an escaped identifier):
        // a path of several levels below the parent.
        if let Err(why) =
            craft_core::hier_name::HierPath::parse(craft_core::hier_name::Form::Flat, name)
                .and_then(|p| {
                    if p.is_root() {
                        Err(craft_core::hier_name::SegError::Empty)
                    } else {
                        Ok(p)
                    }
                })
        {
            return Err(DbError::BadScope(format!(
                "scope name `{name}` is empty or has an empty level: {why}"
            )));
        }
        let parent_path = self
            .design
            .scopes
            .path_of(parent)
            .map_or(String::new(), |p| self.db.name(p).to_owned());
        let path = craft_core::hier_name::object(&parent_path, name);
        let n = self.intern(name);
        let p = self.intern(&path);
        if self.design.scopes.has_path(owner, p) {
            return Err(DbError::BadScope(format!(
                "module {owner} already has a scope with the path `{path}`"
            )));
        }
        // A name of several levels reads through the scopes of its prefixes, and a scope may be
        // the prefix that the name of another scope reads through: `a/b` beside `a`.
        let mids: Vec<String> = craft_core::hier_name::scopes(name)
            .map(|(prefix, _)| craft_core::hier_name::object(&parent_path, prefix))
            .collect();
        for mid in &mids {
            if let Some(id) = self.db.find_name(mid)
                && self.design.scopes.has_path(owner, id)
            {
                return Err(DbError::ScopeReadsThrough(format!(
                    "the scope `{path}` of module {owner} reads as a path through the scope `{mid}`"
                )));
            }
        }
        if self.scope_reads_through(owner, &path) {
            return Err(DbError::ScopeReadsThrough(format!(
                "the scope `{path}` of module {owner} has the path that the name of another scope reads through"
            )));
        }
        if let Some(set) = self.scope_mids.as_mut() {
            for mid in mids {
                set.insert((owner, mid));
            }
        }
        if self.reads_through(owner, &path) {
            return Err(DbError::ScopeReadsThrough(format!(
                "the scope `{path}` of module {owner} has the path that the name of a cell or net reads through"
            )));
        }
        let module = self.intern(info.module);
        let def = self.intern(info.def);
        let id = self.design.scopes.push(
            parent,
            n,
            p,
            owner,
            (module, def, info.state, info.before_cells, info.seq),
        );
        self.log_netlist(
            |b| b.scopes += 1,
            || Op::AddScope {
                parent,
                name: n,
                owner,
                id,
            },
        );
        Ok(id)
    }

    /// Sets where a scope comes among the cells and the scopes of its parent (`before_cells` and
    /// `seq`, see [`crate::ScopeTable`]): a flatten that expands a cell takes it out of the count
    /// of the scopes after it.
    ///
    /// # Errors
    /// [`DbError::BadScope`] when `scope` is the root or not a row of the table.
    pub fn set_scope_place(
        &mut self,
        scope: ScopeId,
        before_cells: u32,
        seq: u32,
    ) -> Result<(), DbError> {
        if scope.is_root() || !self.design.scopes.contains(scope) {
            return Err(DbError::BadScope(format!(
                "{scope} is not a row of the scope table"
            )));
        }
        let prev = (
            self.design.scopes.before_cells_of(scope),
            self.design.scopes.seq_of(scope),
        );
        if prev == (before_cells, seq) {
            return Ok(());
        }
        self.design
            .scopes
            .before_cells
            .set(scope.raw() - 1, before_cells);
        self.design.scopes.seq.set(scope.raw() - 1, seq);
        self.log_netlist(
            |b| b.edits += 1,
            || Op::SetScopePlace {
                scope,
                before_cells,
                seq,
                prev,
            },
        );
        Ok(())
    }

    /// Adds an instance in `scope` (the root for none). It starts unplaced.
    ///
    /// `name` is the local name, read verbatim: a text with a `/` in a scope that is the root is
    /// a name, not a path. [`DbError::ScopeReadsThrough`] when it would read as a path through a
    /// scope of the module (the flat name of a cell in that scope is the same text).
    ///
    /// # Errors
    /// [`DbError::Dead`] or [`DbError::OutOfRange`] when `parent`, or `master` that is a
    /// module, is not a live module. [`DbError::OutOfRange`] with [`ObjRef::LibCell`] when
    /// `master` is a library cell and the loaded library set has no such cell, which includes
    /// every library cell while no library set is loaded.
    pub fn add_inst(
        &mut self,
        scope: ScopeId,
        name: &str,
        parent: ModuleId,
        master: MasterRef,
    ) -> Result<InstId, DbError> {
        self.check_new_inst(scope, parent, name, master, true)?;
        let n = self.intern(name);
        while self.design.insts.len() < self.db.hwm.insts {
            self.design.insts.push_tombstone();
        }
        let id = self.design.insts.push(scope, n, parent, master);
        self.made_inst(scope, parent, name, n, master, id);
        Ok(id)
    }

    /// Adds the instances `insts`, each a name and a master, to the scope `scope` of the
    /// module `parent`, as [`Txn::add_inst`] adds them one at a time, and pushes their IDs to
    /// `ids`. The names are interned together, their hashes made on threads.
    ///
    /// # Errors
    /// Those of [`Txn::add_inst`], with the index in `insts` of the first instance that has
    /// one; the instances before it are made.
    pub fn add_insts(
        &mut self,
        scope: ScopeId,
        parent: ModuleId,
        insts: &[(&str, MasterRef)],
        ids: &mut Vec<InstId>,
    ) -> Result<(), (usize, DbError)> {
        let mut ok = insts.len();
        let mut failed = None;
        for (i, &(name, master)) in insts.iter().enumerate() {
            if let Err(e) = self.check_new_inst(scope, parent, name, master, i == 0) {
                (ok, failed) = (i, Some(e));
                break;
            }
        }
        let made = &insts[..ok];
        let texts: Vec<&str> = made.iter().map(|n| n.0).collect();
        let mut names = Vec::new();
        self.design.names = Column::default();
        self.db.intern_all(&texts, &mut names);
        self.design.names = self.db.names_column().clone();
        while self.design.insts.len() < self.db.hwm.insts {
            self.design.insts.push_tombstone();
        }
        let rows: Vec<(NameId, MasterRef)> =
            names.iter().zip(made).map(|(&n, r)| (n, r.1)).collect();
        let first = self.design.insts.extend(scope, parent, &rows);
        ids.reserve(made.len());
        for ((&(name, master), n), raw) in made.iter().zip(names).zip(first.raw()..) {
            let id = InstId::new(raw);
            self.made_inst(scope, parent, name, n, master, id);
            ids.push(id);
        }
        failed.map_or(Ok(()), |e| Err((ok, e)))
    }

    /// The checks of [`Txn::add_inst`] for the instance `name` of `master`. Those of the module
    /// and the scope alone run when `first`: they hold for every instance of a call when they
    /// hold for one.
    fn check_new_inst(
        &self,
        scope: ScopeId,
        parent: ModuleId,
        name: &str,
        master: MasterRef,
        first: bool,
    ) -> Result<(), DbError> {
        if first {
            self.check_module(parent)?;
        }
        match master {
            MasterRef::Module(m) => self.check_module(m)?,
            MasterRef::LibCell(c) => self.check_lib_cell(c)?,
        }
        if first {
            self.check_scope(scope, parent)?;
        }
        self.check_flat_name(scope, parent, name)?;
        if first {
            self.guard_module(parent)?;
        }
        Ok(())
    }

    /// What [`Txn::add_inst`] records of the instance `id` it pushed, named `name` (`n`).
    fn made_inst(
        &mut self,
        scope: ScopeId,
        parent: ModuleId,
        name: &str,
        n: NameId,
        master: MasterRef,
        id: InstId,
    ) {
        self.note_local(scope, parent, name);
        self.db.hwm.insts = id.raw() + 1;
        self.log_netlist(
            |b| b.insts += 1,
            || Op::AddInst {
                scope,
                name: n,
                parent,
                master,
                id,
            },
        );
    }

    /// Changes the master of an instance.
    ///
    /// Like [`Txn::add_inst`], it checks that the new master exists, but not that it avoids a
    /// cycle of instances. The pins of the instance are not reconciled with the new master.
    ///
    /// # Errors
    /// [`DbError::Dead`] or [`DbError::OutOfRange`] when `inst`, or `master` that is a
    /// module, is not live. [`DbError::OutOfRange`] with [`ObjRef::LibCell`] when `master` is a
    /// library cell and the loaded library set has no such cell, which includes every library
    /// cell while no library set is loaded.
    pub fn set_master(&mut self, inst: InstId, master: MasterRef) -> Result<(), DbError> {
        self.check_inst(inst)?;
        match master {
            MasterRef::Module(m) => self.check_module(m)?,
            MasterRef::LibCell(c) => self.check_lib_cell(c)?,
        }
        self.guard_inst(inst)?;
        let prev = *self.design.insts.master.get(inst.raw());
        self.design.insts.master.set(inst.raw(), master);
        self.log_netlist(|b| b.edits += 1, || Op::SetMaster { inst, master, prev });
        // The pins of the new master may sit elsewhere, so the networks of the nets on the
        // pins no longer match.
        self.drop_parasitics_of_inst(inst);
        Ok(())
    }

    /// Adds a scalar net.
    ///
    /// # Errors
    /// [`DbError::Dead`] or [`DbError::OutOfRange`] when `parent` is not a live module.
    pub fn add_net(
        &mut self,
        scope: ScopeId,
        name: &str,
        parent: ModuleId,
    ) -> Result<NetId, DbError> {
        self.add_net_bit(scope, name, None, parent)
    }

    /// Adds a net that is bit `bit` of a bus, or a scalar net when `bit` is `None`.
    ///
    /// # Errors
    /// [`DbError::Dead`] or [`DbError::OutOfRange`] when `parent` is not a live module.
    /// [`DbError::BitRange`] when `bit` is `i32::MIN`.
    pub fn add_net_bit(
        &mut self,
        scope: ScopeId,
        name: &str,
        bit: Option<i32>,
        parent: ModuleId,
    ) -> Result<NetId, DbError> {
        self.check_net_bit(scope, parent, name, bit, true)?;
        let n = self.intern(name);
        while self.design.nets.len() < self.db.hwm.nets {
            self.design.nets.push_tombstone();
        }
        let id = self.design.nets.push_bit(scope, n, bit, parent);
        self.made_net(scope, parent, name, n, bit, id);
        Ok(id)
    }

    /// Adds the nets `nets`, each a name and a bit, to the scope `scope` of the module
    /// `parent`, as [`Txn::add_net_bit`] adds them one at a time, and pushes their IDs to
    /// `ids`. The names are interned together, their hashes made on threads.
    ///
    /// # Errors
    /// Those of [`Txn::add_net_bit`], with the index in `nets` of the first net that has one;
    /// the nets before it are made.
    pub fn add_net_bits(
        &mut self,
        scope: ScopeId,
        parent: ModuleId,
        nets: &[(&str, Option<i32>)],
        ids: &mut Vec<NetId>,
    ) -> Result<(), (usize, DbError)> {
        let mut ok = nets.len();
        let mut failed = None;
        for (i, &(name, bit)) in nets.iter().enumerate() {
            if let Err(e) = self.check_net_bit(scope, parent, name, bit, i == 0) {
                (ok, failed) = (i, Some(e));
                break;
            }
        }
        let made = &nets[..ok];
        let texts: Vec<&str> = made.iter().map(|n| n.0).collect();
        let mut names = Vec::new();
        self.design.names = Column::default();
        self.db.intern_all(&texts, &mut names);
        self.design.names = self.db.names_column().clone();
        while self.design.nets.len() < self.db.hwm.nets {
            self.design.nets.push_tombstone();
        }
        let rows: Vec<(NameId, Option<i32>)> =
            names.iter().zip(made).map(|(&n, r)| (n, r.1)).collect();
        let first = self.design.nets.extend(scope, parent, &rows);
        ids.reserve(made.len());
        for ((&(name, bit), n), raw) in made.iter().zip(names).zip(first.raw()..) {
            let id = NetId::new(raw);
            self.made_net(scope, parent, name, n, bit, id);
            ids.push(id);
        }
        failed.map_or(Ok(()), |e| Err((ok, e)))
    }

    /// The checks of [`Txn::add_net_bit`] for the net `name` and `bit`. Those of the module and
    /// the scope alone run when `first`: they hold for every net of a call when they hold for
    /// one.
    fn check_net_bit(
        &self,
        scope: ScopeId,
        parent: ModuleId,
        name: &str,
        bit: Option<i32>,
        first: bool,
    ) -> Result<(), DbError> {
        if first {
            self.check_module(parent)?;
        }
        check_bit(bit)?;
        if first {
            self.check_scope(scope, parent)?;
        }
        if !scope.is_root() && (name == "<const0>" || name == "<const1>") {
            return Err(DbError::ConstNotRoot {
                name: name.to_owned(),
            });
        }
        self.check_flat_name(scope, parent, name)?;
        if first {
            self.guard_module(parent)?;
        }
        Ok(())
    }

    /// What [`Txn::add_net_bit`] records of the net `id` it pushed, named `name` (`n`).
    fn made_net(
        &mut self,
        scope: ScopeId,
        parent: ModuleId,
        name: &str,
        n: NameId,
        bit: Option<i32>,
        id: NetId,
    ) {
        self.note_local(scope, parent, name);
        self.db.hwm.nets = id.raw() + 1;
        if self.const_indexed && (name == "<const0>" || name == "<const1>") {
            self.const_nets
                .entry((parent, name == "<const1>"))
                .or_insert(id);
        }
        self.log_netlist(
            |b| b.nets += 1,
            || Op::AddNet {
                scope,
                name: n,
                bit,
                parent,
                id,
            },
        );
    }

    /// Returns the net of `parent` named `<const0>` or `<const1>` for `value`, making it
    /// when the module has none.
    ///
    /// A second call for the same module and value returns the same net. A net found with
    /// another constant mark, such as one cleared by [`Txn::set_net_constant`], is tied to
    /// `value` again and not replaced. The first call scans the net table once.
    ///
    /// # Errors
    /// [`DbError::Dead`] or [`DbError::OutOfRange`] when `parent` is not a live module.
    pub fn add_const_net(&mut self, parent: ModuleId, value: bool) -> Result<NetId, DbError> {
        self.check_module(parent)?;
        if !self.const_indexed {
            self.index_const_nets();
        }
        if let Some(&net) = self.const_nets.get(&(parent, value))
            && self.design.nets.is_alive(net)
        {
            if self.design.nets.constant_of(net) != Some(value) {
                self.set_net_constant(net, Some(value))?;
            }
            return Ok(net);
        }
        let net = self.add_net(
            ScopeId::ROOT,
            if value { "<const1>" } else { "<const0>" },
            parent,
        )?;
        self.set_net_constant(net, Some(value))?;
        self.const_nets.insert((parent, value), net);
        Ok(net)
    }

    /// Fills `const_nets` from every live net named `<const0>` or `<const1>`. The lowest
    /// net wins when a module has several.
    fn index_const_nets(&mut self) {
        let zero = self.intern("<const0>");
        let one = self.intern("<const1>");
        let nets = &self.design.nets;
        for i in (0..nets.len()).filter(|&i| *nets.alive.get(i)) {
            let name = *nets.name.get(i);
            if name == zero || name == one {
                self.const_nets
                    .entry((*nets.parent.get(i), name == one))
                    .or_insert(NetId::new(i));
            }
        }
        self.const_indexed = true;
        #[cfg(test)]
        {
            self.const_scans += 1;
        }
    }

    /// Marks a net as tied to a logic value, or clears the mark with `None`.
    ///
    /// This is what a Verilog `assign n = 1'b0;` does to the named net.
    ///
    /// # Errors
    /// [`DbError::Dead`] or [`DbError::OutOfRange`] when `net` is not live.
    pub fn set_net_constant(&mut self, net: NetId, value: Option<bool>) -> Result<(), DbError> {
        self.check_net(net)?;
        self.guard_module(*self.design.nets.parent.get(net.raw()))?;
        let prev = self.design.nets.constant_of(net);
        self.design.nets.constant.set(net.raw(), value);
        self.log_netlist(|b| b.edits += 1, || Op::SetNetConstant { net, value, prev });
        Ok(())
    }

    /// Adds a pin without a net to an instance.
    ///
    /// # Errors
    /// [`DbError::Dead`] or [`DbError::OutOfRange`] when `inst` is not a live instance.
    pub fn add_pin(&mut self, inst: InstId, port: &str) -> Result<PinId, DbError> {
        self.add_pin_bit(inst, port, None)
    }

    /// Adds a pin without a net to an instance. `bit` is the bit of a vector port of a
    /// module master, `None` for a scalar port. Pins of a library cell are never bit pins:
    /// a library bus pin keeps its flattened name, such as `A[0]`, with `bit` `None`.
    ///
    /// # Errors
    /// [`DbError::Dead`] or [`DbError::OutOfRange`] when `inst` is not a live instance.
    /// [`DbError::BitRange`] when `bit` is `i32::MIN`.
    pub fn add_pin_bit(
        &mut self,
        inst: InstId,
        port: &str,
        bit: Option<i32>,
    ) -> Result<PinId, DbError> {
        self.check_inst(inst)?;
        check_bit(bit)?;
        self.guard_inst(inst)?;
        let n = self.intern(port);
        while self.design.pins.len() < self.db.hwm.pins {
            self.design.pins.push_tombstone();
        }
        let id = self.design.pins.push_bit(inst, n, bit, None);
        let head = *self.design.insts.last_pin.get(inst.raw());
        self.design.pins.prev_in_inst.set(id.raw(), head);
        self.design.insts.last_pin.set(inst.raw(), id.raw());
        self.db.hwm.pins = id.raw() + 1;
        self.log_netlist(
            |b| b.pins += 1,
            || Op::AddPin {
                inst,
                port: n,
                bit,
                id,
            },
        );
        Ok(id)
    }

    /// The number of the name `s`, for [`Txn::add_pins`]. A name is numbered when it is first
    /// used, as by [`Txn::add_pin`].
    pub fn name_id(&mut self, s: &str) -> NameId {
        self.intern(s)
    }

    /// Adds pins to `inst` on the ports named `ports` ([`Txn::name_id`]), in order, each
    /// connected to its net of `nets`: what [`Txn::add_pin`] for each port, then
    /// [`Txn::connect`] for one with a net, does. The first pin it adds is returned.
    ///
    /// # Errors
    /// [`DbError::LengthMismatch`] when `nets` has not one net per port; [`DbError::Dead`] or
    /// [`DbError::OutOfRange`] when `inst`, or a net, is not live. Nothing is added then.
    pub fn add_pins(
        &mut self,
        inst: InstId,
        ports: &[NameId],
        nets: &[Option<NetId>],
    ) -> Result<PinId, DbError> {
        self.check_inst(inst)?;
        self.guard_inst(inst)?;
        if ports.len() != nets.len() {
            let len = |n: usize| u32::try_from(n).unwrap_or(u32::MAX);
            return Err(DbError::LengthMismatch {
                expected: len(ports.len()),
                got: len(nets.len()),
            });
        }
        for &n in nets.iter().flatten() {
            self.check_net(n)?;
        }
        while self.design.pins.len() < self.db.hwm.pins {
            self.design.pins.push_tombstone();
        }
        let first = self.design.pins.len();
        let head = *self.design.insts.last_pin.get(inst.raw());
        self.design.pins.extend_inst(inst, ports, nets, head);
        let len = self.design.pins.len();
        if len > first {
            self.design.insts.last_pin.set(inst.raw(), len - 1);
        }
        self.db.hwm.pins = len;
        for (raw, (&port, &net)) in (first..).zip(ports.iter().zip(nets)) {
            let id = PinId::new(raw);
            self.log_netlist(
                |b| b.pins += 1,
                || Op::AddPin {
                    inst,
                    port,
                    bit: None,
                    id,
                },
            );
            if net.is_some() {
                self.log_netlist(
                    |b| b.connects += 1,
                    || Op::Connect {
                        pin: id,
                        inst,
                        net,
                        prev: None,
                    },
                );
                self.drop_parasitics(net);
            }
        }
        Ok(PinId::new(first))
    }

    /// Connects a pin to a net, or disconnects it with `None`.
    ///
    /// # Errors
    /// [`DbError::Dead`] or [`DbError::OutOfRange`] when `pin`, or `net` if given, is not live.
    pub fn connect(&mut self, pin: PinId, net: Option<NetId>) -> Result<(), DbError> {
        self.check_pin(pin)?;
        if let Some(n) = net {
            self.check_net(n)?;
        }
        let prev = *self.design.pins.net.get(pin.raw());
        let inst = *self.design.pins.inst.get(pin.raw());
        self.guard_inst(inst)?;
        self.design.pins.net.set(pin.raw(), net);
        self.log_netlist(
            |b| b.connects += 1,
            || Op::Connect {
                pin,
                inst,
                net,
                prev,
            },
        );
        self.drop_parasitics(prev);
        self.drop_parasitics(net);
        Ok(())
    }

    /// Places an instance.
    ///
    /// # Errors
    /// [`DbError::Dead`] or [`DbError::OutOfRange`] when `inst` is not a live instance.
    pub fn place(
        &mut self,
        inst: InstId,
        at: Point,
        orient: Orient,
        status: PlaceStatus,
    ) -> Result<(), DbError> {
        self.check_inst(inst)?;
        let (at, orient) = canonical_place(at, orient, status);
        self.design.insts.place(inst, at, orient, status);
        self.drop_parasitics_of_inst(inst);
        self.ops.push(Op::Place {
            inst,
            at,
            orient,
            status,
        });
        Ok(())
    }

    /// Deletes an instance and its pins.
    ///
    /// # Errors
    /// [`DbError::Dead`] or [`DbError::OutOfRange`] when `inst` is not a live instance.
    pub fn delete_inst(&mut self, inst: InstId) -> Result<(), DbError> {
        self.check_inst(inst)?;
        self.guard_inst(inst)?;
        let mut nets = Vec::new();
        for pin in self.design.pins_of(inst) {
            if let Some(n) = *self.design.pins.net.get(pin.raw()) {
                nets.push(n);
            }
            self.design.pins.kill(pin);
        }
        nets.sort_unstable();
        nets.dedup();
        self.design.insts.kill(inst);
        for &n in &nets {
            self.drop_parasitics(Some(n));
        }
        self.log_netlist(|b| b.edits += 1, || Op::DeleteInst { inst, nets });
        Ok(())
    }

    /// Deletes nets that no live pin of a live instance, no live port and no live route
    /// segment or via is on. The check is one pass over the pin, port, segment and via tables
    /// for the whole list, so delete the nets of a change in one call. The database keeps no
    /// index from a net to its pins, so the cost is that of the tables, not of the nets; an
    /// index needs a linked list of the pins of each net kept by `connect`, as the pins of an
    /// instance are (`PinTable::prev_in_inst`).
    ///
    /// # Errors
    /// [`DbError::Dead`] or [`DbError::OutOfRange`] when a net is not live;
    /// [`DbError::NetInUse`] when a pin or port is still on one, naming the lowest such pin,
    /// then port; [`DbError::NetRouted`] when a route segment or via is still on one, naming
    /// the lowest such segment, then via. The call has no effect.
    pub fn delete_nets(&mut self, nets: &[NetId]) -> Result<(), DbError> {
        let mut nets = nets.to_vec();
        nets.sort_unstable();
        nets.dedup();
        for &n in &nets {
            self.check_net(n)?;
            self.guard_module(*self.design.nets.parent.get(n.raw()))?;
        }
        if nets.is_empty() {
            return Ok(());
        }
        let d = &self.design;
        let listed = |n: Option<NetId>| n.is_some_and(|n| nets.binary_search(&n).is_ok());
        for p in 0..d.pins.len() {
            if *d.pins.alive.get(p)
                && d.insts.is_alive(*d.pins.inst.get(p))
                && listed(*d.pins.net.get(p))
            {
                let id = PinId::new(p);
                let inst = d.inst_name(*d.pins.inst.get(p));
                let port = d.name(*d.pins.port.get(p));
                let pin = craft_core::hier_name::port_pin(&inst, port, d.pins.bit_of(id));
                return Err(net_in_use(
                    d,
                    d.pins.net.get(p).unwrap_or(nets[0]),
                    ObjRef::Pin(id),
                    format!("pin `{pin}`"),
                ));
            }
        }
        for p in 0..d.ports.len() {
            let id = PortId::new(p);
            if d.ports.is_alive(id) && listed(d.ports.net_of(id)) {
                let port = d.name(*d.ports.name.get(p));
                return Err(net_in_use(
                    d,
                    d.ports.net_of(id).unwrap_or(nets[0]),
                    ObjRef::Port(id),
                    format!("port `{}`", port_bit_names(port, d.ports.bit_of(id)).0),
                ));
            }
        }
        check_unrouted(d, |n| listed(Some(n)))?;
        // A region that names a deleted net as a boundary signal is dissolved, with a note.
        self.dissolve_boundary_regions(|_, n| nets.binary_search(&n).is_ok());
        for &n in &nets {
            self.design.nets.kill(n);
        }
        for &n in &nets {
            self.drop_parasitics(Some(n));
        }
        self.log_netlist(|b| b.edits += 1, || Op::DeleteNets { nets });
        Ok(())
    }

    /// Adds a port to a module. Ports of a module keep the order they are added in.
    ///
    /// # Errors
    /// [`DbError::Dead`] or [`DbError::OutOfRange`] when `module` is not a live module.
    /// [`DbError::BitRange`] when `bit` is `i32::MIN`.
    pub fn add_port(
        &mut self,
        module: ModuleId,
        name: &str,
        bit: Option<i32>,
        dir: PortDir,
    ) -> Result<PortId, DbError> {
        self.check_module(module)?;
        check_bit(bit)?;
        self.guard_module(module)?;
        let n = self.intern(name);
        while self.design.ports.len() < self.db.hwm.ports {
            self.design.ports.push_tombstone();
        }
        let id = self.design.ports.push(module, n, bit, dir, None);
        self.db.hwm.ports = id.raw() + 1;
        self.log_netlist(
            |b| b.ports += 1,
            || Op::AddPort {
                module,
                name: n,
                bit,
                dir,
                id,
            },
        );
        Ok(id)
    }

    /// Connects a port to a net inside its module, or disconnects it with `None`.
    ///
    /// # Errors
    /// [`DbError::Dead`] or [`DbError::OutOfRange`] when `port`, or `net` if given, is not
    /// live. [`DbError::WrongModule`] when `net` is in another module than the port.
    pub fn connect_port(&mut self, port: PortId, net: Option<NetId>) -> Result<(), DbError> {
        self.check_port(port)?;
        self.guard_module(*self.design.ports.module.get(port.raw()))?;
        if let Some(n) = net {
            self.check_net(n)?;
            let module = *self.design.ports.module.get(port.raw());
            if *self.design.nets.parent.get(n.raw()) != module {
                return Err(DbError::WrongModule {
                    obj: ObjRef::Net(n),
                    module,
                });
            }
        }
        let prev = self.design.ports.net_of(port);
        self.design
            .ports
            .net
            .set(port.raw(), net.map_or(u32::MAX, NetId::raw));
        self.log_netlist(|b| b.connects += 1, || Op::ConnectPort { port, net, prev });
        self.drop_parasitics(prev);
        self.drop_parasitics(net);
        Ok(())
    }

    /// Deletes a port and its I/O pins.
    ///
    /// # Errors
    /// [`DbError::Dead`] or [`DbError::OutOfRange`] when `port` is not live.
    pub fn delete_port(&mut self, port: PortId) -> Result<(), DbError> {
        self.check_port(port)?;
        self.guard_module(*self.design.ports.module.get(port.raw()))?;
        let net = self.design.ports.net_of(port);
        let io_pins = self.design.io_pins_of(port);
        for &pin in &io_pins {
            self.design.io_pins.kill(pin);
        }
        self.design.ports.kill(port);
        self.ops.push(Op::DeletePort { port, net, io_pins });
        self.drop_parasitics(net);
        Ok(())
    }

    /// Declares the range of a vector port or net of a module.
    ///
    /// # Errors
    /// [`DbError::Dead`] or [`DbError::OutOfRange`] when `module` is not a live module.
    /// [`DbError::BitRange`] when `msb` or `lsb` is `i32::MIN`.
    pub fn add_bus(
        &mut self,
        module: ModuleId,
        name: &str,
        msb: i32,
        lsb: i32,
        kind: BusKind,
    ) -> Result<BusId, DbError> {
        self.check_module(module)?;
        check_bit(Some(msb))?;
        check_bit(Some(lsb))?;
        self.guard_module(module)?;
        let n = self.intern(name);
        while self.design.buses.len() < self.db.hwm.buses {
            self.design.buses.push_tombstone();
        }
        let id = self.design.buses.push(module, n, msb, lsb, kind);
        self.db.hwm.buses = id.raw() + 1;
        self.log_netlist(
            |b| b.ports += 1,
            || Op::AddBus {
                module,
                name: n,
                msb,
                lsb,
                kind,
                id,
            },
        );
        Ok(id)
    }

    /// Deletes a bus declaration.
    ///
    /// # Errors
    /// [`DbError::Dead`] or [`DbError::OutOfRange`] when `bus` is not live.
    pub fn delete_bus(&mut self, bus: BusId) -> Result<(), DbError> {
        self.check_bus(bus)?;
        self.guard_module(*self.design.buses.module.get(bus.raw()))?;
        self.design.buses.kill(bus);
        self.ops.push(Op::DeleteBus { bus });
        Ok(())
    }

    /// Deletes modules with their ports, buses, nets, instances and pins, and the I/O pins
    /// of their ports. The rows are dead afterwards; IDs are not reused until compaction.
    ///
    /// The work is one pass over each table, whatever the number of modules.
    ///
    /// # Errors
    /// [`DbError::Dead`] or [`DbError::OutOfRange`] when a module is not live.
    /// [`DbError::ModuleInUse`] when a module is the top module, or a live instance outside
    /// the deleted modules has one as master. [`DbError::NetRouted`] when a live route segment
    /// or via is on a net of a deleted module, naming the lowest such segment, then via. The
    /// call has no effect then.
    pub fn delete_modules(&mut self, modules: &[ModuleId]) -> Result<(), DbError> {
        let mut gone: Vec<ModuleId> = modules.to_vec();
        gone.sort_unstable();
        gone.dedup();
        for &m in &gone {
            self.check_module(m)?;
            if self.design.top == Some(m) {
                return Err(DbError::ModuleInUse {
                    module: m,
                    why: "it is the top module".to_owned(),
                });
            }
        }
        let is_gone = |m: ModuleId| gone.binary_search(&m).is_ok();
        let d = &self.design;
        for i in 0..d.insts.len() {
            if *d.insts.alive.get(i)
                && !is_gone(*d.insts.parent.get(i))
                && let MasterRef::Module(m) = *d.insts.master.get(i)
                && is_gone(m)
            {
                return Err(DbError::ModuleInUse {
                    module: m,
                    why: format!(
                        "instance `{}` outside the deleted modules is an instance of it",
                        d.inst_name(i)
                    ),
                });
            }
        }
        check_unrouted(d, |n| is_gone(*d.nets.parent.get(n.raw())))?;
        // A region with a boundary net in a deleted module is dissolved, with a note.
        self.dissolve_boundary_regions(|d, n| is_gone(*d.nets.parent.get(n.raw())));
        let mut insts = Vec::new();
        for i in 0..self.design.insts.len() {
            if *self.design.insts.alive.get(i) && is_gone(*self.design.insts.parent.get(i)) {
                let id = InstId::new(i);
                for pin in self.design.pins_of(id) {
                    let net = *self.design.pins.net.get(pin.raw());
                    self.drop_parasitics(net);
                    self.design.pins.kill(pin);
                }
                self.design.insts.kill(id);
                insts.push(id);
            }
        }
        let mut nets = Vec::new();
        for i in 0..self.design.nets.len() {
            if *self.design.nets.alive.get(i) && is_gone(*self.design.nets.parent.get(i)) {
                self.design.nets.kill(NetId::new(i));
                nets.push(NetId::new(i));
            }
        }
        let mut ports = Vec::new();
        for i in 0..self.design.ports.len() {
            if *self.design.ports.alive.get(i) && is_gone(*self.design.ports.module.get(i)) {
                let id = PortId::new(i);
                for pin in self.design.io_pins_of(id) {
                    self.design.io_pins.kill(pin);
                }
                self.design.ports.kill(id);
                ports.push(id);
            }
        }
        for i in 0..self.design.buses.len() {
            if *self.design.buses.alive.get(i) && is_gone(*self.design.buses.module.get(i)) {
                self.design.buses.kill(BusId::new(i));
            }
        }
        for &m in &gone {
            self.design.modules.kill(m);
        }
        for &n in &nets {
            self.drop_parasitics(Some(n));
        }
        self.ops.push(Op::DeleteModules {
            modules: Box::new(gone),
            insts: Box::new(insts),
            nets: Box::new(nets),
            ports: Box::new(ports),
        });
        Ok(())
    }

    /// Sets the top module of the netlist, or clears it with `None`.
    ///
    /// # Errors
    /// [`DbError::Dead`] or [`DbError::OutOfRange`] when `top` is not a live module.
    /// [`DbError::TopHasIoPins`] when a live I/O pin sits on a port of another module.
    pub fn set_top(&mut self, top: Option<ModuleId>) -> Result<(), DbError> {
        if let Some(m) = top {
            self.check_module(m)?;
        }
        let pins = &self.design.io_pins;
        let ports = &self.design.ports;
        if let Some(pin) = (0..pins.len())
            .find(|&i| *pins.alive.get(i) && Some(*ports.module.get(pins.port.get(i).raw())) != top)
        {
            return Err(DbError::TopHasIoPins(IoPinId::new(pin)));
        }
        let prev = self.design.top;
        self.design.top = top;
        self.ops.push(Op::SetTop { top, prev });
        Ok(())
    }

    /// Sets the die area, or clears it with `None`.
    ///
    /// # Errors
    /// [`DbError::BadShape`] when the corners of `die` are not in order.
    pub fn set_die(&mut self, die: Option<Rect>) -> Result<(), DbError> {
        if let Some(r) = die {
            check_rect(r)?;
        }
        let prev = self.design.die;
        self.design.die = die;
        self.ops.push(Op::SetDie { die, prev });
        Ok(())
    }

    /// Adds a placement row named `name` with `count` sites of `site`, the first at `origin`
    /// and each `step` after the one before. A vertical row has `step.x == 0`.
    pub fn add_row(
        &mut self,
        name: &str,
        site: &str,
        origin: Point,
        orient: Orient,
        count: u32,
        step: Point,
    ) -> RowId {
        let (n, s) = (self.intern(name), self.intern(site));
        let step = canonical_step(count, step);
        while self.design.rows.len() < self.db.hwm.rows {
            self.design.rows.push_tombstone();
        }
        let id = self.design.rows.push(n, s, origin, orient, count, step);
        self.db.hwm.rows = id.raw() + 1;
        self.ops.push(Op::AddRow {
            name: n,
            site: s,
            origin,
            orient,
            count,
            step,
            id,
        });
        id
    }

    /// Deletes a placement row.
    ///
    /// # Errors
    /// [`DbError::Dead`] or [`DbError::OutOfRange`] when `row` is not live.
    pub fn delete_row(&mut self, row: RowId) -> Result<(), DbError> {
        self.check_row(row)?;
        self.design.rows.kill(row);
        self.ops.push(Op::DeleteRow { row });
        Ok(())
    }

    /// Adds `count` tracks on `layer`, the first at `start` and each `step` after the one
    /// before.
    ///
    /// # Errors
    /// [`DbError::UnknownLayer`] when a library set is loaded and `layer` is not one of its
    /// layers. With no library set loaded, any layer is accepted.
    pub fn add_track(
        &mut self,
        layer: LayerId,
        dir: TrackDir,
        start: Dbu,
        count: u32,
        step: Dbu,
    ) -> Result<TrackId, DbError> {
        let pattern = TrackPattern {
            start,
            count,
            step,
            mask: None,
        };
        self.add_track_pattern(layer, dir, &pattern)
    }

    /// Adds the tracks of `pattern` on `layer`, with its mask data.
    ///
    /// # Errors
    /// As [`Txn::add_track`].
    pub fn add_track_pattern(
        &mut self,
        layer: LayerId,
        dir: TrackDir,
        pattern: &TrackPattern,
    ) -> Result<TrackId, DbError> {
        let TrackPattern {
            start,
            count,
            step,
            mask,
        } = *pattern;
        self.check_layer(layer)?;
        while self.design.tracks.len() < self.db.hwm.tracks {
            self.design.tracks.push_tombstone();
        }
        let id = self
            .design
            .tracks
            .push(layer, dir, start, count, step, mask);
        self.db.hwm.tracks = id.raw() + 1;
        self.ops.push(Op::AddTrack {
            layer,
            dir,
            start,
            count,
            step,
            mask,
            id,
        });
        Ok(id)
    }

    /// Deletes a track pattern.
    ///
    /// # Errors
    /// [`DbError::Dead`] or [`DbError::OutOfRange`] when `track` is not live.
    pub fn delete_track(&mut self, track: TrackId) -> Result<(), DbError> {
        self.check_track(track)?;
        self.design.tracks.kill(track);
        self.ops.push(Op::DeleteTrack { track });
        Ok(())
    }

    /// Adds an I/O pin to a port of the top module. It starts unplaced, with no layer and
    /// an empty shape.
    ///
    /// # Errors
    /// [`DbError::Dead`] or [`DbError::OutOfRange`] when `port` is not live.
    /// [`DbError::IoPinNotOnTop`] when `port` is not a port of the top module.
    pub fn add_io_pin(&mut self, port: PortId) -> Result<IoPinId, DbError> {
        self.check_port(port)?;
        if Some(*self.design.ports.module.get(port.raw())) != self.design.top {
            return Err(DbError::IoPinNotOnTop(port));
        }
        while self.design.io_pins.len() < self.db.hwm.iopins {
            self.design.io_pins.push_tombstone();
        }
        let id = self.design.io_pins.push(port);
        self.db.hwm.iopins = id.raw() + 1;
        self.ops.push(Op::AddIoPin { port, id });
        self.drop_parasitics_of_io_pin(id);
        Ok(id)
    }

    /// Sets the layer and the shape of an I/O pin. The shape is relative to the pin location.
    ///
    /// # Errors
    /// [`DbError::Dead`] or [`DbError::OutOfRange`] when `pin` is not live.
    /// [`DbError::BadShape`] when the corners of `shape` are not in order.
    /// [`DbError::UnknownLayer`] when a library set is loaded and `layer` is not one of its
    /// layers.
    pub fn set_io_pin_shape(
        &mut self,
        pin: IoPinId,
        layer: Option<LayerId>,
        shape: Rect,
    ) -> Result<(), DbError> {
        self.check_io_pin(pin)?;
        check_rect(shape)?;
        if let Some(l) = layer {
            self.check_layer(l)?;
        }
        let t = &mut self.design.io_pins;
        t.layer.set(pin.raw(), layer.map_or(NO_LAYER, LayerId::raw));
        t.shape.set(pin.raw(), shape);
        self.ops.push(Op::SetIoPinShape { pin, layer, shape });
        self.drop_parasitics_of_io_pin(pin);
        Ok(())
    }

    /// Sets the location, orientation and status of an I/O pin.
    ///
    /// # Errors
    /// [`DbError::Dead`] or [`DbError::OutOfRange`] when `pin` is not live.
    pub fn place_io_pin(
        &mut self,
        pin: IoPinId,
        at: Point,
        orient: Orient,
        status: PlaceStatus,
    ) -> Result<(), DbError> {
        self.check_io_pin(pin)?;
        let (at, orient) = canonical_place(at, orient, status);
        let t = &mut self.design.io_pins;
        t.at.set(pin.raw(), at);
        t.orient.set(pin.raw(), orient);
        t.status.set(pin.raw(), status);
        self.ops.push(Op::PlaceIoPin {
            pin,
            at,
            orient,
            status,
        });
        self.drop_parasitics_of_io_pin(pin);
        Ok(())
    }

    /// Deletes an I/O pin.
    ///
    /// # Errors
    /// [`DbError::Dead`] or [`DbError::OutOfRange`] when `pin` is not live.
    pub fn delete_io_pin(&mut self, pin: IoPinId) -> Result<(), DbError> {
        self.check_io_pin(pin)?;
        self.drop_parasitics_of_io_pin(pin);
        self.design.io_pins.kill(pin);
        self.ops.push(Op::DeleteIoPin { pin });
        Ok(())
    }

    /// Adds a blockage over `rect`. `max_density` is the most that instances may cover, in
    /// percent. It is for [`BlockageKind::PlacementPartial`] only: the other kinds take 0.0. A routing blockage names its `layer`; a placement
    /// blockage has none.
    ///
    /// # Errors
    /// [`DbError::BadShape`] when `rect` is not normalised, `max_density` of a partial
    /// blockage is not a number from 0 to 100, another kind has a nonzero density, a routing
    /// blockage has no layer, a placement blockage has one or the layer is the reserved
    /// no-layer value. [`DbError::UnknownLayer`] when a library set is loaded and the layer
    /// is not one of its layers.
    pub fn add_blockage(
        &mut self,
        kind: BlockageKind,
        rect: Rect,
        max_density: f64,
        layer: Option<LayerId>,
    ) -> Result<BlockageId, DbError> {
        check_rect(rect)?;
        let shape = |r| Err(DbError::BadShape(r));
        if kind == BlockageKind::PlacementPartial {
            if !max_density.is_finite() {
                return shape(ShapeRule::DensityNotFinite);
            }
            if !(0.0..=100.0).contains(&max_density) {
                return shape(ShapeRule::DensityRange);
            }
        } else if max_density.to_bits() != 0 {
            return shape(ShapeRule::DensityNotPartial);
        }
        if layer.is_some_and(|l| l.raw() == NO_LAYER) {
            return shape(ShapeRule::ReservedLayer);
        }
        match (kind, layer) {
            (BlockageKind::Routing, None) => return shape(ShapeRule::RoutingNeedsLayer),
            (BlockageKind::Routing, Some(_)) | (_, None) => {}
            (_, Some(_)) => return shape(ShapeRule::PlacementHasLayer),
        }
        if let Some(l) = layer {
            self.check_layer(l)?;
        }
        // Adding 0.0 turns a negative zero into a positive zero, so equal designs have
        // equal checkpoint bytes.
        let max_density = max_density + 0.0;
        while self.design.blockages.len() < self.db.hwm.blockages {
            self.design.blockages.push_tombstone();
        }
        let id = self.design.blockages.push(kind, rect, max_density, layer);
        self.db.hwm.blockages = id.raw() + 1;
        self.ops.push(Op::AddBlockage {
            kind,
            rect,
            max_density,
            layer,
            id,
        });
        Ok(id)
    }

    /// Deletes a blockage.
    ///
    /// # Errors
    /// [`DbError::Dead`] or [`DbError::OutOfRange`] when `blockage` is not live.
    pub fn delete_blockage(&mut self, blockage: BlockageId) -> Result<(), DbError> {
        self.check_blockage(blockage)?;
        self.design.blockages.kill(blockage);
        self.ops.push(Op::DeleteBlockage { blockage });
        Ok(())
    }

    /// Adds a region with no rectangles. See [`Txn::add_region_rect`].
    pub fn add_region(&mut self, name: &str, kind: RegionKind) -> RegionId {
        let n = self.intern(name);
        while self.design.regions.len() < self.db.hwm.regions {
            self.design.regions.push_tombstone();
        }
        let id = self.design.regions.push(n, kind);
        self.db.hwm.regions = id.raw() + 1;
        self.ops.push(Op::AddRegion { name: n, kind, id });
        id
    }

    /// Adds a rectangle to a region.
    ///
    /// # Errors
    /// [`DbError::Dead`] or [`DbError::OutOfRange`] when `region` is not live.
    /// [`DbError::BadShape`] when `rect` is not normalised.
    pub fn add_region_rect(&mut self, region: RegionId, rect: Rect) -> Result<(), DbError> {
        self.check_region(region)?;
        check_rect(rect)?;
        while self.design.region_rects.len() < self.db.hwm.region_rects {
            self.design.region_rects.push_tombstone();
        }
        let row = self.design.region_rects.push(region, rect);
        self.db.hwm.region_rects = row + 1;
        self.ops.push(Op::AddRegionRect { region, rect });
        Ok(())
    }

    /// Deletes a region and its rectangles.
    ///
    /// # Errors
    /// [`DbError::Dead`] or [`DbError::OutOfRange`] when `region` is not live.
    /// [`DbError::RegionInUse`] when a live group is bound to the region.
    pub fn delete_region(&mut self, region: RegionId) -> Result<(), DbError> {
        self.check_region(region)?;
        let g = &self.design.groups;
        if let Some(group) = (0..g.len())
            .find(|&i| *g.alive.get(i) && *g.region.get(i) == region.raw())
            .map(GroupId::new)
        {
            return Err(DbError::RegionInUse { region, group });
        }
        let t = &mut self.design.region_rects;
        let rects: Vec<u32> = (0..t.len())
            .filter(|&i| *t.alive.get(i) && *t.region.get(i) == region)
            .collect();
        for &i in &rects {
            t.alive.set(i, false);
        }
        self.design.regions.kill(region);
        self.ops.push(Op::DeleteRegion { region, rects });
        Ok(())
    }

    /// Adds a group with no members, bound to `region` if given.
    ///
    /// # Errors
    /// [`DbError::Dead`] or [`DbError::OutOfRange`] when `region` is given and not live.
    pub fn add_group(&mut self, name: &str, region: Option<RegionId>) -> Result<GroupId, DbError> {
        if let Some(r) = region {
            self.check_region(r)?;
        }
        let n = self.intern(name);
        while self.design.groups.len() < self.db.hwm.groups {
            self.design.groups.push_tombstone();
        }
        let id = self.design.groups.push(n, region);
        self.db.hwm.groups = id.raw() + 1;
        self.ops.push(Op::AddGroup {
            name: n,
            region,
            id,
        });
        Ok(id)
    }

    /// Puts an instance in a group, or takes it out of its group with `None`.
    ///
    /// # Errors
    /// [`DbError::Dead`] or [`DbError::OutOfRange`] when `inst`, or `group` if given, is
    /// not live.
    pub fn set_inst_group(&mut self, inst: InstId, group: Option<GroupId>) -> Result<(), DbError> {
        self.check_inst(inst)?;
        if let Some(g) = group {
            self.check_group(g)?;
        }
        let prev = self.design.insts.group_of(inst);
        self.design
            .insts
            .group
            .set(inst.raw(), group.map_or(NO_GROUP, GroupId::raw));
        self.ops.push(Op::SetInstGroup { inst, group, prev });
        Ok(())
    }

    /// Deletes a group and takes its members out of it.
    ///
    /// # Errors
    /// [`DbError::Dead`] or [`DbError::OutOfRange`] when `group` is not live.
    pub fn delete_group(&mut self, group: GroupId) -> Result<(), DbError> {
        self.check_group(group)?;
        let t = &mut self.design.insts;
        let members: Vec<InstId> = (0..t.len())
            .filter(|&i| *t.alive.get(i) && *t.group.get(i) == group.raw())
            .map(InstId::new)
            .collect();
        for m in &members {
            t.group.set(m.raw(), NO_GROUP);
        }
        self.design.groups.kill(group);
        self.ops.push(Op::DeleteGroup { group, members });
        Ok(())
    }

    /// Sets where an instance comes from. Setting the value it has logs nothing.
    ///
    /// # Errors
    /// [`DbError::Dead`] or [`DbError::OutOfRange`] when `inst` is not live.
    pub fn set_inst_origin(&mut self, inst: InstId, origin: InstOrigin) -> Result<(), DbError> {
        self.check_inst(inst)?;
        let prev = self.design.insts.origin_of(inst);
        if prev == origin {
            return Ok(());
        }
        self.design.insts.origin.set(inst.raw(), origin);
        self.ops.push(Op::SetInstOrigin { inst, origin, prev });
        Ok(())
    }

    /// Sets whether an instance is kept (`(* keep *)` in the RTL). Setting the value it has
    /// logs nothing.
    ///
    /// # Errors
    /// [`DbError::Dead`] or [`DbError::OutOfRange`] when `inst` is not live.
    pub fn set_inst_keep(&mut self, inst: InstId, keep: bool) -> Result<(), DbError> {
        self.check_inst(inst)?;
        let prev = self.design.insts.keep_of(inst);
        if prev == keep {
            return Ok(());
        }
        self.design.insts.keep.set(inst.raw(), keep);
        self.ops.push(Op::SetInstKeep { inst, keep, prev });
        Ok(())
    }

    /// Adds a datapath region with no instances.
    pub fn add_dp_region(&mut self, name: &str) -> DpRegionId {
        let n = self.intern(name);
        while self.design.dp_regions.len() < self.db.hwm.dp_regions {
            self.design.dp_regions.push_tombstone();
        }
        let id = self.design.dp_regions.push(n);
        self.db.hwm.dp_regions = id.raw() + 1;
        self.ops.push(Op::AddDpRegion { name: n, id });
        id
    }

    /// Adds an arithmetic datapath region with no instances and its record.
    pub fn add_dp_region_with(
        &mut self,
        name: &str,
        record: crate::dp_region::ArithRecord,
    ) -> DpRegionId {
        let id = self.add_dp_region(name);
        self.design.dp_regions.record.set(id.raw(), Some(record));
        self.ops.push(Op::SetDpRecord {
            id,
            record: Some(record),
        });
        id
    }

    /// Sets the architecture code of the record of an arithmetic region.
    ///
    /// # Errors
    /// [`DbError::Dead`] or [`DbError::OutOfRange`] when the region is not live, and
    /// [`DbError::HierInvariant`] when it has no record.
    pub fn set_dp_arch(&mut self, id: DpRegionId, arch: u32) -> Result<(), DbError> {
        self.check_dp_region(id)?;
        let Some(rec) = self.design.dp_regions.record(id).copied() else {
            return Err(DbError::HierInvariant(
                "an architecture is set on a region with no arithmetic record".to_owned(),
            ));
        };
        if rec.arch == arch {
            return Ok(());
        }
        let record = crate::dp_region::ArithRecord { arch, ..rec };
        self.design.dp_regions.record.set(id.raw(), Some(record));
        self.ops.push(Op::SetDpRecord {
            id,
            record: Some(record),
        });
        Ok(())
    }

    /// Sets the boundary nets of an arithmetic region by role (sorted here). An empty list
    /// clears the ports. Changes no instance.
    ///
    /// # Errors
    /// [`DbError::Dead`] or [`DbError::OutOfRange`] when the region or a net is not live, and
    /// [`DbError::HierInvariant`] when a role is listed twice, the region has no record, or a
    /// fused role names an addend or a bit the record does not have.
    pub fn set_dp_ports(
        &mut self,
        id: DpRegionId,
        mut ports: Vec<crate::dp_region::PortNet>,
    ) -> Result<(), DbError> {
        self.check_dp_region(id)?;
        ports.sort_unstable();
        if ports.windows(2).any(|w| w[0].0 == w[1].0) {
            return Err(DbError::HierInvariant(
                "a role is listed twice in the boundary nets of a region".to_owned(),
            ));
        }
        if !ports.is_empty() && self.design.dp_regions.record(id).is_none() {
            return Err(DbError::HierInvariant(
                "boundary nets are set on a region with no arithmetic record".to_owned(),
            ));
        }
        if ports.iter().any(|p| p.0.is_fuse()) {
            let addends = self.design.dp_regions.addends(id);
            if !ports
                .iter()
                .all(|p| crate::dp_region::fuse_role_fits(p.0, addends))
            {
                return Err(DbError::HierInvariant(
                    "a fused role names an addend or a bit that the region does not have"
                        .to_owned(),
                ));
            }
        }
        for n in ports.iter().filter_map(|p| p.1.as_ref()) {
            let t = &self.design.nets;
            check(t.len(), || t.is_alive(*n), n.raw(), ObjRef::Net(*n))?;
        }
        let new: Option<Arc<[crate::dp_region::PortNet]>> =
            (!ports.is_empty()).then(|| Arc::from(ports));
        if self.design.dp_regions.ports.get(id.raw()) == &new {
            return Ok(());
        }
        self.design.dp_regions.ports.set(id.raw(), new);
        self.ops.push(Op::SetDpPorts { id });
        Ok(())
    }

    /// Sets the addends of the counter tree of a `Sum` region. An empty list clears them.
    /// Changes no instance.
    ///
    /// # Errors
    /// [`DbError::Dead`] or [`DbError::OutOfRange`] when the region is not live, and
    /// [`DbError::HierInvariant`] when the region is no `Sum` region, or a fused role of its ports
    /// names an addend or a bit that the new list does not have.
    pub fn set_dp_addends(
        &mut self,
        id: DpRegionId,
        addends: Vec<crate::dp_region::Addend>,
    ) -> Result<(), DbError> {
        self.check_dp_region(id)?;
        if !addends.is_empty()
            && self.design.dp_regions.record(id).map(|r| r.kind)
                != Some(crate::dp_region::ArithKind::Sum)
        {
            return Err(DbError::HierInvariant(
                "addends are set on a region that is no sum region".to_owned(),
            ));
        }
        if !self
            .design
            .dp_regions
            .ports(id)
            .iter()
            .all(|p| crate::dp_region::fuse_role_fits(p.0, &addends))
        {
            return Err(DbError::HierInvariant(
                "a fused role of the region names an addend or a bit that the list does not have"
                    .to_owned(),
            ));
        }
        let new: Option<crate::dp_region::Addends> =
            (!addends.is_empty()).then(|| Arc::from(addends));
        if self.design.dp_regions.addends.get(id.raw()) == &new {
            return Ok(());
        }
        self.design.dp_regions.addends.set(id.raw(), new);
        self.ops.push(Op::SetDpPorts { id });
        Ok(())
    }

    /// Gives an instance its datapath region. A tag is set once: it stays until the
    /// region is dissolved or merged. Setting the same value again is allowed and logs nothing.
    ///
    /// # Errors
    /// [`DbError::Dead`] or [`DbError::OutOfRange`] when `inst`, or `dp_region` if given,
    /// is not live. [`DbError::DpRegionTagged`] when the instance has a region and
    /// `dp_region` is another value, `None` included.
    pub fn set_inst_dp_region(
        &mut self,
        inst: InstId,
        dp_region: Option<DpRegionId>,
    ) -> Result<(), DbError> {
        self.check_inst(inst)?;
        if let Some(r) = dp_region {
            self.check_dp_region(r)?;
        }
        let have = self.design.insts.dp_region_of(inst);
        if have == dp_region {
            return Ok(());
        }
        if let Some(have) = have {
            return Err(DbError::DpRegionTagged {
                inst,
                dp_region: have,
            });
        }
        self.design.insts.dp_region.set(inst.raw(), dp_region);
        self.ops.push(Op::SetInstDpRegion { inst, dp_region });
        Ok(())
    }

    /// The live instances tagged `dp_region`, in ID order.
    fn dp_region_insts(&self, dp_region: DpRegionId) -> Vec<InstId> {
        let t = &self.design.insts;
        (0..t.len())
            .filter(|&i| *t.alive.get(i) && *t.dp_region.get(i) == Some(dp_region))
            .map(InstId::new)
            .collect()
    }

    fn dp_region_name(&self, id: DpRegionId) -> &str {
        let name = *self.design.dp_regions.name.get(id.raw());
        self.design.name(name)
    }

    /// Sets the value of an extension, replacing the one the design has.
    ///
    /// The key is `value.def().name`. The journal keeps the replaced value.
    ///
    /// # Errors
    /// [`DbError::ExtensionTagOutOfRange`] when a row of the value has a datapath region tag
    /// at or past the length of the region table. A checkpoint of such a value could not be
    /// read back. The call has no effect.
    pub fn set_extension(&mut self, value: Arc<dyn Extension>) -> Result<(), DbError> {
        let end = value.dp_region_tag_end();
        let len = self.design.dp_regions.len();
        if end > len {
            return Err(DbError::ExtensionTagOutOfRange {
                name: value.def().name,
                end,
                len,
            });
        }
        self.put_extension(value);
        Ok(())
    }

    fn put_extension(&mut self, value: Arc<dyn Extension>) {
        let name = value.def().name;
        let prev = self.design.extensions.insert(name, Arc::clone(&value));
        self.ops.push(Op::SetExtension {
            name,
            value,
            prev: prev.map(Box::new),
        });
    }

    /// Removes the value of an extension. Does nothing when the design has none.
    pub fn remove_extension(&mut self, def: &'static ExtensionDef) {
        if let Some(prev) = self.design.extensions.remove(def.name) {
            self.ops.push(Op::RemoveExtension {
                name: def.name,
                prev,
            });
        }
    }

    /// Sets every datapath region tag `from` to `to` in each extension, with
    /// [`Extension::retag`]. Returns the names of the extensions that changed.
    fn retag_extensions(&mut self, from: DpRegionId, to: Option<DpRegionId>) -> Vec<&'static str> {
        let changed: Vec<Arc<dyn Extension>> = self
            .design
            .extensions
            .values()
            .filter_map(|e| e.retag(from, to))
            .collect();
        let names = changed.iter().map(|e| e.def().name).collect();
        for e in changed {
            self.put_extension(e);
        }
        names
    }

    /// Dissolves every live datapath region in `regions` in one pass over the instance and
    /// extension tables, returning each `DB0016` note in the order given. Checks every region
    /// before mutating anything.
    ///
    /// # Errors
    /// [`DbError::Dead`] or [`DbError::OutOfRange`] when any region is not live (including a
    /// duplicate region in `regions`).
    pub fn dissolve_dp_regions(
        &mut self,
        regions: &[DpRegionId],
    ) -> Result<Vec<Diagnostic>, DbError> {
        if regions.is_empty() {
            return Ok(Vec::new());
        }
        if regions.len() == 1 {
            return self.dissolve_dp_region(regions[0]).map(|n| vec![n]);
        }
        let mut by_raw: HashMap<u32, usize> = HashMap::with_capacity(regions.len());
        for (idx, &r) in regions.iter().enumerate() {
            self.check_dp_region(r)?;
            if by_raw.insert(r.raw(), idx).is_some() {
                return Err(DbError::Dead(ObjRef::DpRegion(r)));
            }
        }
        let mut insts_by_region: Vec<Vec<InstId>> = vec![Vec::new(); regions.len()];
        let mut inst_edits: Vec<(u32, Option<DpRegionId>)> = Vec::new();
        {
            let t = &self.design.insts;
            for i in 0..t.len() {
                if *t.alive.get(i)
                    && let Some(r) = *t.dp_region.get(i)
                    && let Some(&idx) = by_raw.get(&r.raw())
                {
                    insts_by_region[idx].push(InstId::new(i));
                    inst_edits.push((i, None));
                }
            }
        }
        self.design.insts.dp_region.set_sorted(&inst_edits);
        for (&r, insts) in regions.iter().zip(insts_by_region) {
            self.design.dp_regions.kill(r);
            self.ops.push(Op::DissolveDpRegion {
                dp_region: r,
                insts,
            });
        }
        let mut levels_by_region: Vec<Vec<&'static str>> = vec![Vec::new(); regions.len()];
        let cleared: Vec<(Arc<dyn Extension>, Vec<bool>)> = self
            .design
            .extensions
            .values()
            .filter_map(|e| {
                let (next, hits) = e.clear_dp_regions(regions);
                next.map(|ext| (ext, hits))
            })
            .collect();
        for (ext, hits) in cleared {
            let name = ext.def().name;
            self.put_extension(ext);
            for (idx, hit) in hits.into_iter().enumerate() {
                if hit {
                    levels_by_region[idx].push(name);
                }
            }
        }
        Ok(regions
            .iter()
            .zip(&levels_by_region)
            .map(|(&r, levels)| dissolved_note(levels, r, self.dp_region_name(r)))
            .collect())
    }

    /// Dissolves a datapath region: its instances lose their tag and the region is dead.
    /// Every extension with the region drops its tags too, in the same transaction.
    /// Returns the note `DB0016`, which names the netlist and each extension that changed.
    ///
    /// # Errors
    /// [`DbError::Dead`] or [`DbError::OutOfRange`] when `dp_region` is not live.
    pub fn dissolve_dp_region(&mut self, dp_region: DpRegionId) -> Result<Diagnostic, DbError> {
        self.check_dp_region(dp_region)?;
        let insts = self.dp_region_insts(dp_region);
        for i in &insts {
            self.design.insts.dp_region.set(i.raw(), None);
        }
        self.design.dp_regions.kill(dp_region);
        self.ops.push(Op::DissolveDpRegion { dp_region, insts });
        let levels = self.retag_extensions(dp_region, None);
        Ok(dissolved_note(
            &levels,
            dp_region,
            self.dp_region_name(dp_region),
        ))
    }

    /// Merges `from` into `into`: the instances of `from` carry `into` and `from` is dead.
    /// Every extension with `from` retags it to `into` in the same transaction. Returns the
    /// note `DB0017`, which names the netlist and each extension that changed.
    ///
    /// # Errors
    /// [`DbError::Dead`] or [`DbError::OutOfRange`] when either region is not live.
    /// [`DbError::SameDpRegion`] when `into == from`.
    /// [`DbError::DpRegionsInDifferentModules`] when the tagged instances of the two regions
    /// do not all lie in one module, in the netlist or in any extension.
    pub fn merge_dp_regions(
        &mut self,
        into: DpRegionId,
        from: DpRegionId,
    ) -> Result<Diagnostic, DbError> {
        self.check_dp_region(into)?;
        self.check_dp_region(from)?;
        if into == from {
            return Err(DbError::SameDpRegion(into));
        }
        let insts = self.dp_region_insts(from);
        let parent = &self.design.insts.parent;
        let mut modules = self
            .dp_region_insts(into)
            .into_iter()
            .chain(insts.iter().copied())
            .map(|i| *parent.get(i.raw()));
        let mut split = modules
            .next()
            .is_some_and(|first| modules.any(|m| m != first))
            .then_some("netlist");
        // Each extension has its own module IDs, so each is checked on its own.
        for e in self.design.extensions.values() {
            let mut ms = e.dp_region_modules(into);
            ms.extend(e.dp_region_modules(from));
            ms.sort_unstable();
            ms.dedup();
            if ms.len() > 1 {
                split = split.or(Some(e.def().name));
            }
        }
        if let Some(level) = split {
            return Err(DbError::DpRegionsInDifferentModules { level, into, from });
        }
        for i in &insts {
            self.design.insts.dp_region.set(i.raw(), Some(into));
        }
        self.design.dp_regions.kill(from);
        self.ops.push(Op::MergeDpRegions { into, from, insts });
        let levels = self.retag_extensions(from, Some(into));
        Ok(merged_note(
            &levels,
            into,
            self.dp_region_name(into),
            from,
            self.dp_region_name(from),
        ))
    }

    /// Adds a route segment of `net` on `layer` from `a` to `b`, `width` wide. With no
    /// library set loaded, any layer is accepted.
    ///
    /// # Errors
    /// [`DbError::Dead`] or [`DbError::OutOfRange`] when the net is not live.
    /// [`DbError::BadShape`] when a path is neither horizontal nor vertical (`a` and `b` share
    /// neither an X nor a Y), its width is below 1 or the layer is the reserved no-layer
    /// value. [`DbError::BadRoute`] when an extension is negative or set on a rectangle or
    /// virtual connection, a rectangle or virtual connection has a width other than 0, or a
    /// rectangle is not normalised. [`DbError::UnknownLayer`] when a library set is loaded and
    /// the layer is not one of its layers.
    pub fn add_seg(&mut self, seg: Seg) -> Result<SegId, DbError> {
        self.check_net(seg.net)?;
        crate::route_tables::check_seg(&seg)?;
        self.check_layer(seg.layer)?;
        while self.design.segs.len() < self.db.hwm.segs {
            self.design.segs.push_tombstone();
        }
        let id = self.design.segs.push(&seg);
        let net = seg.net;
        self.db.hwm.segs = id.raw() + 1;
        self.log_route(net, true);
        self.drop_parasitics(Some(net));
        Ok(id)
    }

    /// Adds the route segments `segs` in order, as [`Txn::add_seg`] does one at a time.
    ///
    /// # Errors
    /// The error of [`Txn::add_seg`] for the first segment it refuses, with its index; the
    /// segments before it are added.
    pub fn add_segs(&mut self, segs: &[Seg]) -> Result<(), (usize, DbError)> {
        let mut net = None;
        let mut bad = None;
        for (i, s) in segs.iter().enumerate() {
            let checked = if net == Some(s.net) {
                Ok(())
            } else {
                self.check_net(s.net)
            };
            let checked = checked
                .and_then(|()| crate::route_tables::check_seg(s))
                .and_then(|()| self.check_layer(s.layer));
            if let Err(e) = checked {
                bad = Some((i, e));
                break;
            }
            net = Some(s.net);
        }
        let good = &segs[..bad.as_ref().map_or(segs.len(), |b| b.0)];
        if !good.is_empty() {
            while self.design.segs.len() < self.db.hwm.segs {
                self.design.segs.push_tombstone();
            }
            self.design.segs.extend(good);
            self.db.hwm.segs = self.design.segs.len();
            for run in good.chunk_by(|a, b| a.net == b.net) {
                self.log_routes(run[0].net, true, run.len());
                self.drop_parasitics(Some(run[0].net));
            }
        }
        bad.map_or(Ok(()), Err)
    }

    /// Deletes a route segment.
    ///
    /// # Errors
    /// [`DbError::Dead`] or [`DbError::OutOfRange`] when `seg` is not live.
    pub fn delete_seg(&mut self, seg: SegId) -> Result<(), DbError> {
        self.check_seg(seg)?;
        let net = *self.design.segs.net.get(seg.raw());
        self.design.segs.kill(seg);
        self.ops.push(Op::DeleteSeg { seg, net });
        self.drop_parasitics(Some(net));
        Ok(())
    }

    fn check_via_ref(&self, via: ViaRef) -> Result<(), DbError> {
        match via {
            ViaRef::Design(def) => {
                let t = &self.design.via_defs;
                check(t.len(), || t.is_alive(def), def.raw(), ObjRef::ViaDef(def))
            }
            ViaRef::Lib(i) => {
                let count = self.design.libs.as_ref().map_or(0, |l| l.vias().len());
                if usize::try_from(i).is_ok_and(|i| i < count) {
                    Ok(())
                } else {
                    Err(DbError::UnknownLibVia(i))
                }
            }
        }
    }

    /// Adds a via instance.
    ///
    /// # Errors
    /// [`DbError::Dead`] or [`DbError::OutOfRange`] when the net or the design via definition
    /// is not live. [`DbError::BadRoute`] when regular wiring has a special wiring shape.
    /// [`DbError::UnknownLibVia`] when a library via is not a via of the loaded library set.
    pub fn add_via(&mut self, via: Via) -> Result<ViaId, DbError> {
        self.check_net(via.net)?;
        crate::route_tables::check_via(&via)?;
        self.check_via_ref(via.via)?;
        while self.design.vias.len() < self.db.hwm.vias {
            self.design.vias.push_tombstone();
        }
        let id = self.design.vias.push(&via);
        self.db.hwm.vias = id.raw() + 1;
        let net = via.net;
        self.log_route(net, false);
        self.drop_parasitics(Some(net));
        Ok(id)
    }

    /// Adds the vias `vias` in order, as [`Txn::add_via`] does one at a time.
    ///
    /// # Errors
    /// The error of [`Txn::add_via`] for the first via it refuses, with its index; the vias
    /// before it are added.
    pub fn add_vias(&mut self, vias: &[Via]) -> Result<(), (usize, DbError)> {
        let mut last: Option<(NetId, ViaRef)> = None;
        let mut bad = None;
        for (i, v) in vias.iter().enumerate() {
            let checked = match last {
                Some((n, r)) if n == v.net && r == v.via => Ok(()),
                Some((n, _)) if n == v.net => self.check_via_ref(v.via),
                _ => self
                    .check_net(v.net)
                    .and_then(|()| self.check_via_ref(v.via)),
            };
            if let Err(e) = checked.and_then(|()| crate::route_tables::check_via(v)) {
                bad = Some((i, e));
                break;
            }
            last = Some((v.net, v.via));
        }
        let good = &vias[..bad.as_ref().map_or(vias.len(), |b| b.0)];
        if !good.is_empty() {
            while self.design.vias.len() < self.db.hwm.vias {
                self.design.vias.push_tombstone();
            }
            self.design.vias.extend(good);
            self.db.hwm.vias = self.design.vias.len();
            for run in good.chunk_by(|a, b| a.net == b.net) {
                self.log_routes(run[0].net, false, run.len());
                self.drop_parasitics(Some(run[0].net));
            }
        }
        bad.map_or(Ok(()), Err)
    }

    /// Deletes a via instance.
    ///
    /// # Errors
    /// [`DbError::Dead`] or [`DbError::OutOfRange`] when `via` is not live.
    pub fn delete_via(&mut self, via: ViaId) -> Result<(), DbError> {
        let t = &self.design.vias;
        check(t.len(), || t.is_alive(via), via.raw(), ObjRef::Via(via))?;
        let net = *t.net.get(via.raw());
        self.design.vias.kill(via);
        self.ops.push(Op::DeleteVia { via, net });
        self.drop_parasitics(Some(net));
        Ok(())
    }

    /// Adds a design via definition named `name`: a fixed via of `rects`, or a generated via
    /// of `params` with no rectangles.
    ///
    /// # Errors
    /// [`DbError::BadShape`] when a layer is the reserved no-layer value.
    /// [`DbError::BadRoute`] when a fixed via has no rectangle, a generated via has no rows or
    /// columns or has rectangles, a rectangle is not normalised, some cuts have a mask and others
    /// none, or a live definition has the name. [`DbError::UnknownLayer`] when a library set is loaded and a layer is not one of
    /// its layers.
    pub fn add_via_def(
        &mut self,
        name: &str,
        bottom: LayerId,
        cut: LayerId,
        top: LayerId,
        rects: Vec<crate::library::Shape>,
        params: Option<&crate::library::ViaParams>,
    ) -> Result<ViaDefId, DbError> {
        // One pass over the definitions; a design holds few of them.
        let t = &self.design.via_defs;
        let taken =
            (0..t.len()).any(|i| *t.alive.get(i) && self.design.name(*t.name.get(i)) == name);
        if taken {
            return Err(DbError::BadRoute(RouteRule::DuplicateViaDef));
        }
        let p = params.map(|p| ViaDefParams {
            rule: NameId::new(0),
            cut_size: p.cut_size,
            cut_spacing: p.cut_spacing,
            enc_bottom: p.enc_bottom,
            enc_top: p.enc_top,
            rows: p.rows,
            cols: p.cols,
            origin: p.origin,
            offset_bottom: p.offset_bottom,
            offset_top: p.offset_top,
            pattern: None,
        });
        let mut def = ViaDef {
            name: NameId::new(0),
            bottom,
            cut,
            top,
            rects: Arc::from(rects),
            params: p,
        };
        crate::route_tables::check_via_def(&def)?;
        for l in [bottom, cut, top]
            .into_iter()
            .chain(def.rects.iter().map(|s| s.layer))
        {
            self.check_layer(l)?;
        }
        def.name = self.intern(name);
        if let (Some(d), Some(p)) = (def.params.as_mut(), params) {
            d.rule = self.intern(&p.rule);
            d.pattern = p.pattern.as_deref().map(|t| self.intern(t));
        }
        while self.design.via_defs.len() < self.db.hwm.via_defs {
            self.design.via_defs.push_tombstone();
        }
        let id = self.design.via_defs.push(&def);
        self.db.hwm.via_defs = id.raw() + 1;
        self.ops.push(Op::AddViaDef { id });
        Ok(id)
    }

    /// Deletes a design via definition.
    ///
    /// # Errors
    /// [`DbError::Dead`] or [`DbError::OutOfRange`] when `def` is not live.
    /// [`DbError::ViaDefInUse`] when a live via uses it.
    pub fn delete_via_def(&mut self, def: ViaDefId) -> Result<(), DbError> {
        let t = &self.design.via_defs;
        check(t.len(), || t.is_alive(def), def.raw(), ObjRef::ViaDef(def))?;
        let v = &self.design.vias;
        if let Some(i) =
            (0..v.len()).find(|&i| *v.alive.get(i) && *v.via.get(i) == ViaRef::Design(def))
        {
            return Err(DbError::ViaDefInUse {
                def,
                via: ViaId::new(i),
            });
        }
        self.design.via_defs.kill(def);
        self.ops.push(Op::DeleteViaDef { def });
        Ok(())
    }

    /// Adds a gcell grid pattern: `count` lines along `axis`, the first at `start` and each
    /// `step` after the one before.
    ///
    /// # Errors
    /// [`DbError::BadRoute`] when `count` or `step` is below 1.
    pub fn add_gcell_grid(
        &mut self,
        axis: TrackDir,
        start: Dbu,
        count: u32,
        step: Dbu,
    ) -> Result<GcellGridId, DbError> {
        crate::route_tables::check_gcell(count, step)?;
        while self.design.gcell_grid.len() < self.db.hwm.gcell_grid {
            self.design.gcell_grid.push_tombstone();
        }
        let id = self.design.gcell_grid.push(axis, start, count, step);
        self.db.hwm.gcell_grid = id.raw() + 1;
        self.ops.push(Op::AddGcellGrid { id });
        Ok(id)
    }

    /// Deletes a gcell grid pattern.
    ///
    /// # Errors
    /// [`DbError::Dead`] or [`DbError::OutOfRange`] when `grid` is not live.
    pub fn delete_gcell_grid(&mut self, grid: GcellGridId) -> Result<(), DbError> {
        let t = &self.design.gcell_grid;
        check(
            t.len(),
            || t.is_alive(grid),
            grid.raw(),
            ObjRef::GcellGrid(grid),
        )?;
        self.design.gcell_grid.kill(grid);
        self.ops.push(Op::DeleteGcellGrid { grid });
        Ok(())
    }

    /// Loads the library set. The design takes one; undo unloads it.
    ///
    /// The corner and the paths enter the name store, so a checkpoint can record them.
    ///
    /// # Errors
    /// [`DbError::LibsLoaded`] when a library set is loaded already.
    /// [`DbError::UnknownLayer`] when a live track pattern, I/O pin, routing blockage or route
    /// segment is on a layer the set does not have.
    pub fn set_libs(&mut self, libs: LibSet) -> Result<(), DbError> {
        if self.design.libs.is_some() {
            return Err(DbError::LibsLoaded);
        }
        let d = &self.design;
        let layers = libs.layers().len();
        let unknown = |raw: u32| {
            usize::try_from(raw)
                .map_or(true, |r| r >= layers)
                .then_some(DbError::UnknownLayer(LayerId::new(raw)))
        };
        // The pin and blockage columns use `NO_LAYER` for "no layer".
        let optional = |raw: u32| if raw == NO_LAYER { None } else { unknown(raw) };
        let live = |len: u32, alive: &Column<bool>| {
            (0..len).filter(|&i| *alive.get(i)).collect::<Vec<_>>()
        };
        for i in live(d.tracks.len(), &d.tracks.alive) {
            if let Some(e) = unknown(d.tracks.layer.get(i).raw()) {
                return Err(e);
            }
        }
        for i in live(d.io_pins.len(), &d.io_pins.alive) {
            if let Some(e) = optional(*d.io_pins.layer.get(i)) {
                return Err(e);
            }
        }
        for i in live(d.blockages.len(), &d.blockages.alive) {
            if let Some(e) = optional(*d.blockages.layer.get(i)) {
                return Err(e);
            }
        }
        for i in live(d.segs.len(), &d.segs.alive) {
            if let Some(e) = unknown(d.segs.layer.get(i).raw()) {
                return Err(e);
            }
        }
        let t = &d.via_defs;
        for i in live(t.len(), &t.alive) {
            let rects = t.rects.get(i).iter().map(|s| s.layer);
            for l in [*t.bottom.get(i), *t.cut.get(i), *t.top.get(i)]
                .into_iter()
                .chain(rects)
            {
                if let Some(e) = unknown(l.raw()) {
                    return Err(e);
                }
            }
        }
        let vias = libs.vias().len();
        for i in live(d.vias.len(), &d.vias.alive) {
            if let ViaRef::Lib(v) = *d.vias.via.get(i)
                && usize::try_from(v).map_or(true, |v| v >= vias)
            {
                return Err(DbError::UnknownLibVia(v));
            }
        }
        self.intern(&libs.corner);
        for l in &libs.libs {
            self.intern(&l.path);
        }
        let libs = Arc::new(libs);
        self.design.corners = vec![Corner::base(&libs)];
        self.design.libs = Some(Arc::clone(&libs));
        self.ops.push(Op::SetLibs { libs });
        Ok(())
    }

    /// Adds a corner after the ones already there: the library set `libs` at one PVT point and
    /// the name `rc` of its RC corner. The set takes the corner name `name`. Its cells are
    /// matched to those of corner 0 by name (see [`match_cells`]); a cell that it lacks is
    /// `None` in the map and not usable. The notes of the match are for the caller to report
    /// (`lib.load` does).
    ///
    /// Undo removes the corner.
    ///
    /// # Errors
    /// [`DbError::NoFirstCorner`] without a library set. [`DbError::DuplicateCorner`] when
    /// another corner has the name. [`DbError::CornerDiff`] for the first error of
    /// [`match_cells`]: a cell with other pins or arcs, or other database unit, layers or
    /// sites.
    pub fn add_corner(&mut self, name: &str, rc: &str, mut libs: LibSet) -> Result<(), DbError> {
        let Some(base) = self.design.libs.as_deref() else {
            return Err(DbError::NoFirstCorner(name.to_owned()));
        };
        if self.design.corners.iter().any(|c| c.name == name) {
            return Err(DbError::DuplicateCorner(name.to_owned()));
        }
        name.clone_into(&mut libs.corner);
        let (map, diags) = match_cells(base, &libs, name);
        if let Some(d) = diags
            .iter()
            .find(|d| d.severity() == craft_api::diag::Severity::Error)
        {
            return Err(DbError::CornerDiff {
                code: d.code().clone(),
                message: d.message.clone(),
            });
        }
        self.intern(name);
        self.intern(rc);
        for l in &libs.libs {
            self.intern(&l.path);
        }
        let corner = Corner {
            name: name.to_owned(),
            rc: rc.to_owned(),
            libs: Arc::new(libs),
            map,
        };
        self.design.corners.push(corner.clone());
        self.ops.push(Op::AddCorner {
            corner: Arc::new(corner),
        });
        Ok(())
    }

    /// Stores RC networks for the RC corner `rc_corner`: each net in `nets` gets its network in
    /// that corner, replacing the one it had; the other nets of the corner keep theirs. An
    /// empty list changes nothing. Negative zero becomes positive zero.
    ///
    /// Undo restores the networks stored before.
    ///
    /// # Errors
    /// [`DbError::UnknownRcCorner`] when no corner of the design has the RC corner.
    /// [`DbError::Dead`] or [`DbError::OutOfRange`] when a net is not live.
    /// [`DbError::RcNetTwice`] when a net is listed twice. [`DbError::CouplingNotStored`] when
    /// a network has coupling capacitors. [`DbError::BadRcNet`] when a network breaks a rule of
    /// [`crate::parasitics`]: a pin that is not a live pin of the net, an index out of range,
    /// a value that is not a finite number of at least 0. A failing call changes nothing.
    pub fn set_parasitics(
        &mut self,
        rc_corner: &str,
        mut nets: Vec<(NetId, RcNet)>,
    ) -> Result<(), DbError> {
        if let Some(e) = crate::parasitics::unknown_rc(&self.design, rc_corner) {
            return Err(e);
        }
        for (net, rc) in &mut nets {
            self.check_net(*net)?;
            if !rc.couple.is_empty() {
                return Err(DbError::CouplingNotStored { net: *net });
            }
            crate::parasitics::normalise(rc);
            crate::parasitics::check_net(&self.design, *net, rc)
                .map_err(|rule| DbError::BadRcNet { net: *net, rule })?;
        }
        nets.sort_by_key(|(n, _)| *n);
        if let Some(w) = nets.windows(2).find(|w| w[0].0 == w[1].0) {
            return Err(DbError::RcNetTwice { net: w[0].0 });
        }
        if nets.is_empty() {
            return Ok(());
        }
        let at = match self
            .design
            .parasitics
            .binary_search_by(|p| p.rc_corner.as_str().cmp(rc_corner))
        {
            Ok(i) => i,
            Err(i) => {
                self.design
                    .parasitics
                    .insert(i, Arc::new(Parasitics::from_nets(rc_corner, [])));
                i
            }
        };
        let p = Arc::make_mut(&mut self.design.parasitics[at]);
        let ids: Vec<NetId> = nets.iter().map(|(n, _)| *n).collect();
        for (n, rc) in nets {
            p.insert(n, Arc::new(rc));
        }
        self.ops.push(Op::SetParasitics {
            rc_corner: rc_corner.into(),
            nets: ids.into(),
        });
        Ok(())
    }

    /// Drops the networks of the nets on the pins of `inst`, whose pins moved. One check when
    /// no network is stored, so the placers pay nothing.
    fn drop_parasitics_of_inst(&mut self, inst: InstId) {
        if self.design.parasitics.is_empty() {
            return;
        }
        for pin in self.design.pins_of(inst) {
            let net = *self.design.pins.net.get(pin.raw());
            self.drop_parasitics(net);
        }
    }

    /// Drops the network of the net of the port of an I/O pin that moved or changed shape.
    fn drop_parasitics_of_io_pin(&mut self, pin: IoPinId) {
        if self.design.parasitics.is_empty() {
            return;
        }
        let port = *self.design.io_pins.port.get(pin.raw());
        let net = self.design.ports.net_of(port);
        self.drop_parasitics(net);
    }

    /// Drops the networks of the nets of every live instance whose place differs from `old`.
    fn drop_parasitics_of_moved(
        &mut self,
        old: &(
            Column<Dbu>,
            Column<Dbu>,
            Column<Orient>,
            Column<PlaceStatus>,
        ),
    ) {
        for i in 0..self.design.insts.len() {
            let t = &self.design.insts;
            if !*t.alive.get(i)
                || (old.0.get(i) == t.x.get(i)
                    && old.1.get(i) == t.y.get(i)
                    && old.2.get(i) == t.orient.get(i)
                    && old.3.get(i) == t.status.get(i))
            {
                continue;
            }
            self.drop_parasitics_of_inst(InstId::new(i));
        }
    }

    /// Drops the stored networks of `net` in every RC corner and logs it, when it had any.
    /// Only the RC corners (few) are looked at and one row cleared; the networks are a
    /// chunked copy-on-write column, so a shared one copies one chunk, whatever the number of
    /// stored nets.
    fn drop_parasitics(&mut self, net: Option<NetId>) {
        let Some(net) = net else { return };
        let mut hit = false;
        let mut i = 0;
        while i < self.design.parasitics.len() {
            if self.design.parasitics[i].get(net).is_some() {
                hit = true;
                let p = Arc::make_mut(&mut self.design.parasitics[i]);
                p.remove(net);
                if p.is_empty() {
                    self.design.parasitics.remove(i);
                    continue;
                }
            }
            i += 1;
        }
        if hit {
            self.ops.push(Op::DropParasitics { net });
        }
    }

    /// Declares the scenarios, replacing the ones declared before; an empty list returns the
    /// design to its one implicit scenario. Every name is interned, so a checkpoint can store
    /// the scenarios.
    ///
    /// Undo restores the scenarios declared before.
    ///
    /// # Errors
    /// The first problem of [`crate::scenarios::check`]: an empty or repeated name, a corner
    /// or mode the design lacks, or no check. A failing call changes nothing.
    pub fn set_scenarios(&mut self, scenarios: Vec<ScenarioDef>) -> Result<(), DbError> {
        crate::scenarios::check(&scenarios, &self.design.corners, &self.design.constraints)?;
        for s in &scenarios {
            self.intern(&s.name);
            self.intern(&s.corner);
            self.intern(&s.mode);
        }
        self.design.scenarios.clone_from(&scenarios);
        self.ops.push(Op::SetScenarios {
            scenarios: Arc::new(scenarios),
        });
        Ok(())
    }

    /// Adds the commands of one constraint file, which belongs to the mode `mode`, after the
    /// ones already there.
    ///
    /// Sets the `file` of each command to the index of the new file and returns it.
    /// Negative zero becomes positive zero. Undo removes the file and its commands.
    ///
    /// # Errors
    /// [`DbError::BadConstraint`] when a command holds a number that is NaN or infinite
    /// or a span that ends before it starts, or when the files or commands outnumber what
    /// a 32-bit index can count, or when `mode` is empty.
    pub fn add_constraints(
        &mut self,
        file: &str,
        mode: &str,
        mut cmds: Vec<Constraint>,
    ) -> Result<u32, DbError> {
        for c in &cmds {
            if let Some(b) = c.cmd.broken_rule(c.at) {
                return Err(DbError::BadConstraint(b.rule(file.to_owned(), c.at)));
            }
        }
        if mode.is_empty() {
            return Err(DbError::BadConstraint(ConstraintRule::EmptyMode {
                file: file.to_owned(),
            }));
        }
        // A scenario in a mode that the file would remove (the implicit `default` of a design
        // without files) makes the stored design invalid. Corners are only ever added, so
        // this is the one change that can lose something a scenario names.
        if self.design.constraints.files.is_empty()
            && let Some(s) = self.design.scenarios.iter().find(|s| s.mode != mode)
        {
            return Err(DbError::ScenarioLosesMode {
                scenario: s.name.clone(),
                mode: s.mode.clone(),
                file: file.to_owned(),
                new_mode: mode.to_owned(),
            });
        }
        let too_many = |_| DbError::BadConstraint(ConstraintRule::TooMany);
        let old = &self.design.constraints;
        let index = u32::try_from(old.files.len()).map_err(too_many)?;
        let before = u32::try_from(old.cmds.len()).map_err(too_many)?;
        let after = u32::try_from(old.cmds.len().saturating_add(cmds.len())).map_err(too_many)?;
        for c in &mut cmds {
            c.file = index;
            c.cmd.normalise_zero();
        }
        let set = Arc::make_mut(&mut self.design.constraints);
        set.files.push(file.to_owned());
        set.file_modes.push(mode.to_owned());
        set.cmds.extend(cmds);
        self.ops.push(Op::AddConstraints {
            file: index,
            count: after - before,
        });
        Ok(index)
    }

    /// Replaces the whole constraint set by one file `file` of the mode `mode` with `cmds`.
    /// Sets the `file` of each command to 0. Negative zero becomes positive zero. Undo
    /// restores the set before.
    ///
    /// # Errors
    /// [`DbError::BadConstraint`] as [`Txn::add_constraints`]; [`DbError::ReplaceLosesMode`]
    /// (`DB0233`) when a scenario of the design is in another mode than `mode` (take the scenarios away
    /// first). A failing call changes nothing.
    pub fn set_constraints(
        &mut self,
        file: &str,
        mode: &str,
        mut cmds: Vec<Constraint>,
    ) -> Result<(), DbError> {
        for c in &cmds {
            if let Some(b) = c.cmd.broken_rule(c.at) {
                return Err(DbError::BadConstraint(b.rule(file.to_owned(), c.at)));
            }
        }
        if mode.is_empty() {
            return Err(DbError::BadConstraint(ConstraintRule::EmptyMode {
                file: file.to_owned(),
            }));
        }
        if let Some(s) = self.design.scenarios.iter().find(|s| s.mode != mode) {
            return Err(DbError::ReplaceLosesMode {
                scenario: s.name.clone(),
                mode: s.mode.clone(),
                file: file.to_owned(),
                new_mode: mode.to_owned(),
            });
        }
        let count = u32::try_from(cmds.len())
            .map_err(|_| DbError::BadConstraint(ConstraintRule::TooMany))?;
        for c in &mut cmds {
            c.file = 0;
            c.cmd.normalise_zero();
        }
        self.design.constraints = Arc::new(Constraints {
            files: vec![file.to_owned()],
            file_modes: vec![mode.to_owned()],
            cmds,
        });
        self.ops.push(Op::SetConstraints { count });
        Ok(())
    }

    /// Replaces the placement columns of all instances at once. An unplaced instance keeps no
    /// location: its row is set to (0, 0) with `N`, in the design and in the journal.
    ///
    /// Values in rows of dead instances are ignored: they are neither checked nor
    /// compared, and readers must not use them.
    ///
    /// # Errors
    /// [`DbError::LengthMismatch`] when a column does not have one row per instance.
    pub fn replace_place_columns(
        &mut self,
        x: Column<Dbu>,
        y: Column<Dbu>,
        orient: Column<Orient>,
        status: Column<PlaceStatus>,
    ) -> Result<(), DbError> {
        let expected = self.design.insts.len();
        for got in [x.len(), y.len(), orient.len(), status.len()] {
            if got != expected {
                return Err(DbError::LengthMismatch { expected, got });
            }
        }
        let old = (!self.design.parasitics.is_empty()).then(|| {
            let t = &self.design.insts;
            (t.x.clone(), t.y.clone(), t.orient.clone(), t.status.clone())
        });
        self.design.insts.x = x;
        self.design.insts.y = y;
        self.design.insts.orient = orient;
        self.design.insts.status = status;
        self.design.insts.canonicalize_unplaced();
        let t = &self.design.insts;
        let (x, y, orient, status) = (t.x.clone(), t.y.clone(), t.orient.clone(), t.status.clone());
        self.ops.push(Op::ReplacePlaceColumns {
            x: Box::new(x),
            y: Box::new(y),
            orient: Box::new(orient),
            status: Box::new(status),
        });
        if let Some(old) = old {
            self.drop_parasitics_of_moved(&old);
        }
        Ok(())
    }

    /// Makes this a bulk transaction: from now on the netlist calls listed at [`Bulk`] are
    /// counted into one [`Op::Bulk`], logged at the commit, instead of one operation each.
    /// The dirty set of the group then marks the whole netlist (`netlist`, `topology`,
    /// `names` and `all_placement` of [`Dirty`](crate::journal::Dirty)). Undo and redo are
    /// unchanged: they install the design before or after the group. For steps that
    /// rebuild most of a design: a netlist read, `flatten`, `uniquify`, the stage `map` (the
    /// pass `techmap`) and the trial map of the stage `datapath`.
    /// Moves the large tables of the design and the names to a file in `scratch`; their rows
    /// are read back when they are used. A long read calls it between its stages so that the tables it made
    /// need not stay in memory. Nothing changes otherwise.
    ///
    /// # Errors
    /// `Io` when the file cannot be written or mapped.
    pub fn spill(
        &mut self,
        scratch: &std::path::Path,
    ) -> Result<(), crate::checkpoint::CheckpointError> {
        let hwm = self.db.high_water();
        crate::checkpoint::sections::spill(
            &mut self.design,
            self.db.names_column_mut(),
            hwm,
            scratch,
        )
    }

    pub fn bulk(&mut self) {
        self.bulk.get_or_insert_with(Bulk::default);
    }

    /// Counts an added segment (`seg`) or via of `net` into the run of route rows at the end of
    /// the log, or starts one.
    fn log_routes(&mut self, net: NetId, seg: bool, n: usize) {
        if let Some(Op::AddRoutes(r)) = self.ops.last_mut() {
            r.add_n(net, seg, n);
        } else {
            let mut r = Routes::default();
            r.add_n(net, seg, n);
            self.ops.push(Op::AddRoutes(Box::new(r)));
        }
    }

    /// Counts an added segment (`seg`) or via of `net` into the run of route rows at the end of
    /// the log, or starts one.
    fn log_route(&mut self, net: NetId, seg: bool) {
        if let Some(Op::AddRoutes(r)) = self.ops.last_mut() {
            r.add(net, seg);
        } else {
            let mut r = Routes::default();
            r.add(net, seg);
            self.ops.push(Op::AddRoutes(Box::new(r)));
        }
    }

    /// Logs `op`, or counts it with `count` in a bulk transaction.
    fn log_netlist(&mut self, count: fn(&mut Bulk), op: impl FnOnce() -> Op) {
        match &mut self.bulk {
            Some(b) => count(b),
            None => self.ops.push(op()),
        }
    }

    /// Publishes the changes as one journal group at a new epoch.
    ///
    /// Before it publishes, it runs the transaction hook ([`crate::Extension::absorb`]) of every
    /// extension value that this transaction did not set or remove itself, in name order, and
    /// sets the values they return; their notes come back in [`Change::notes`].
    #[must_use]
    pub fn commit(mut self, label: &str) -> Change {
        let mut notes = std::mem::take(&mut self.notes);
        notes.extend(self.run_hooks());
        if let Some(b) = self.bulk.take() {
            self.ops.push(Op::Bulk(Box::new(b)));
        }
        let mut change = self.db.commit_group(label, self.ops, self.design);
        change.notes = notes;
        change
    }

    /// Runs the transaction hooks of the extensions; see [`Txn::commit`].
    fn run_hooks(&mut self) -> Vec<craft_api::diag::Diagnostic> {
        if self.ops.is_empty() && self.bulk.is_none()
            || !self.design.extensions.values().any(|e| e.wants_absorb())
        {
            return Vec::new();
        }
        let own: std::collections::BTreeSet<&'static str> = self
            .ops
            .iter()
            .filter_map(|op| match op {
                Op::SetExtension { name, .. } | Op::RemoveExtension { name, .. } => Some(*name),
                _ => None,
            })
            .collect();
        let before = self.db.snapshot().design;
        let mut notes = Vec::new();
        let mut put = Vec::new();
        {
            let cx = crate::ext::CommitCx {
                before: &before,
                after: &self.design,
                ops: self.bulk.is_none().then_some(self.ops.as_slice()),
            };
            for (name, value) in &self.design.extensions {
                if own.contains(name) || !value.wants_absorb() {
                    continue;
                }
                if let crate::ext::Absorbed::Replace(v, n) = value.absorb(&cx) {
                    put.push(v);
                    notes.extend(n);
                }
            }
        }
        // `put_extension`, not `set_extension`: the tag check of `set_extension` cannot fail
        // here. The region table never shrinks (a dissolve keeps the row, IDs are not reused),
        // so a value that keeps the tags of the value it replaces stays within it, and
        // `Extension::absorb` may only give tags of regions of the design after the commit.
        for v in put {
            debug_assert!(
                v.dp_region_tag_end() <= self.design.dp_regions.len(),
                "the hook of extension {} gave a datapath region tag past the region table",
                v.def().name
            );
            self.put_extension(v);
        }
        notes
    }
}

#[cfg(test)]
mod tests {
    use craft_api::diag::{Code, Diagnostic, ObjRef};
    use craft_core::id::{InstId, ModuleId, NetId, PinId, PortId, ScopeId};
    use craft_core::names::NameLookup;
    use proptest::prelude::*;

    use crate::db::Db;
    use crate::design::Design;
    use crate::error::{DB0001, DB0002, DB0007, DB0008, DbError};
    use crate::journal::Op;
    use crate::tables::{BusKind, MasterRef, PortDir};
    use crate::test_ops::{Op as TestOp, arb_ops_cheap, run};

    const M: fn(ModuleId) -> MasterRef = MasterRef::Module;

    /// The bulk calls make the rows and the journal that one call per row makes.
    #[test]
    #[allow(clippy::many_single_char_names, reason = "short names of a test")]
    fn bulk_pins_segments_and_vias_are_those_of_one_call_each() {
        use crate::route_tables::{RouteKind, RouteShape, RouteStatus, Via, ViaRef};
        use craft_core::geom::{Orient, Point, Rect};
        use craft_core::id::LayerId;
        let pt = |x, y| Point { x, y };
        let l = LayerId::new;
        let build = |bulk: bool| {
            let mut db = Db::new();
            let mut t = db.begin();
            let top = t.add_module("top");
            let cell = t.add_module("cell");
            let a = t.add_net(crate::ROOT_SCOPE, "a", top).unwrap();
            let b = t.add_net(crate::ROOT_SCOPE, "b", top).unwrap();
            let def = t
                .add_via_def(
                    "v",
                    l(0),
                    l(1),
                    l(2),
                    vec![crate::library::Shape::unmasked(
                        l(1),
                        Rect::new(pt(-1, -1), pt(1, 1)),
                    )],
                    None,
                )
                .unwrap();
            let ports = ["A", "B", "Y", "A"];
            let nets = [Some(a), None, Some(b), Some(a)];
            for name in ["u0", "u1"] {
                let u = t.add_inst(crate::ROOT_SCOPE, name, top, M(cell)).unwrap();
                if bulk {
                    let ids: Vec<_> = ports.iter().map(|p| t.name_id(p)).collect();
                    t.add_pins(u, &ids, &nets).unwrap();
                } else {
                    for (p, n) in ports.iter().zip(nets) {
                        let pin = t.add_pin(u, p).unwrap();
                        if n.is_some() {
                            t.connect(pin, n).unwrap();
                        }
                    }
                }
            }
            let segs: Vec<_> = [(a, 0), (a, 1), (b, 2), (a, 3)]
                .into_iter()
                .map(|(n, x)| crate::Seg::wire(n, l(1), pt(x, 0), pt(x, 8), 2))
                .collect();
            let via = |net, x| Via {
                mask: craft_core::mask::ViaMask::NONE,
                net,
                via: ViaRef::Design(def),
                at: pt(x, 0),
                orient: Orient::N,
                kind: RouteKind::Regular,
                status: RouteStatus::Routed,
                shape: RouteShape::None,
            };
            let vias = [via(a, 0), via(b, 1), via(b, 2)];
            if bulk {
                t.add_segs(&segs).unwrap();
                t.add_vias(&vias).unwrap();
            } else {
                for s in segs {
                    t.add_seg(s).unwrap();
                }
                for v in vias {
                    t.add_via(v).unwrap();
                }
            }
            let ops = format!("{:?}", t.ops);
            (t.design().clone(), ops)
        };
        let (one, one_ops) = build(false);
        let (bulk, bulk_ops) = build(true);
        assert!(one.content_eq(&bulk));
        assert_eq!(one_ops, bulk_ops);
        assert_eq!(bulk.pins.len(), 8);
        assert_eq!(bulk.pins_of(InstId::new(1)).len(), 4);
    }

    #[test]
    #[allow(clippy::many_single_char_names, reason = "short names of a test")]
    fn a_bulk_call_adds_the_rows_before_the_first_it_refuses() {
        use craft_core::geom::Point;
        use craft_core::id::LayerId;
        let pt = |x, y| Point { x, y };
        let mut db = Db::new();
        let mut t = db.begin();
        let top = t.add_module("top");
        let a = t.add_net(crate::ROOT_SCOPE, "a", top).unwrap();
        let wire = |n, x| crate::Seg::wire(n, LayerId::new(1), pt(x, 0), pt(x, 8), 2);
        let segs = [wire(a, 0), wire(a, 1), wire(NetId::new(9), 2), wire(a, 3)];
        let (i, e) = t.add_segs(&segs).unwrap_err();
        assert_eq!(i, 2);
        assert_eq!(e, t.add_seg(segs[2]).unwrap_err());
        assert_eq!(t.design().segs.len(), 2);
        // Pins: one net per port, and live nets only; nothing is added on an error.
        let u = t.add_inst(crate::ROOT_SCOPE, "u", top, M(top)).unwrap();
        let p = t.name_id("A");
        assert!(matches!(
            t.add_pins(u, &[p], &[]),
            Err(DbError::LengthMismatch { .. })
        ));
        assert!(t.add_pins(u, &[p], &[Some(NetId::new(9))]).is_err());
        assert_eq!(t.design().pins.len(), 0);
    }

    /// #147: an unplaced instance or I/O pin has one stored position, (0, 0) with `N`, and a
    /// one-site row has the step (0, 0), so `content_eq` and the checkpoint bytes do not see
    /// values that have no meaning.
    #[test]
    fn unplaced_objects_and_one_site_rows_have_one_stored_value() {
        use crate::tables::PlaceStatus;
        use craft_core::geom::{Orient, Point};
        let pt = |x, y| Point { x, y };
        let mut db = Db::new();
        let mut t = db.begin();
        let top = t.add_module("top");
        let inst = t.add_inst(crate::ROOT_SCOPE, "inst", top, M(top)).unwrap();
        let port = t.add_port(top, "a", None, PortDir::Input).unwrap();
        t.set_top(Some(top)).unwrap();
        let io = t.add_io_pin(port).unwrap();
        t.place(inst, pt(5, 6), Orient::S, PlaceStatus::Unplaced)
            .unwrap();
        t.place_io_pin(io, pt(7, 8), Orient::E, PlaceStatus::Unplaced)
            .unwrap();
        let one = t.add_row("one", "core", pt(0, 0), Orient::N, 1, pt(9, 0));
        let two = t.add_row("two", "core", pt(0, 0), Orient::N, 2, pt(9, 0));
        let d = t.design();
        let at = |d: &Design| (*d.insts.x.get(0), *d.insts.y.get(0), *d.insts.orient.get(0));
        assert_eq!(at(d), (0, 0, Orient::N));
        assert_eq!(*d.io_pins.at.get(io.raw()), pt(0, 0));
        assert_eq!(*d.io_pins.orient.get(io.raw()), Orient::N);
        assert_eq!(*d.rows.step.get(one.raw()), pt(0, 0));
        assert_eq!(*d.rows.step.get(two.raw()), pt(9, 0));
        // A placed object keeps its values.
        t.place(inst, pt(5, 6), Orient::S, PlaceStatus::Placed)
            .unwrap();
        t.place_io_pin(io, pt(7, 8), Orient::E, PlaceStatus::Fixed)
            .unwrap();
        assert_eq!(at(t.design()), (5, 6, Orient::S));
        assert_eq!(*t.design().io_pins.at.get(io.raw()), pt(7, 8));
        // Going back to unplaced resets them.
        t.place(inst, pt(5, 6), Orient::S, PlaceStatus::Unplaced)
            .unwrap();
        assert_eq!(at(t.design()), (0, 0, Orient::N));
        // The bulk call does the same.
        let d = t.design().clone();
        let mut xs = d.insts.x.clone();
        xs.set(0, 3);
        let mut ys = d.insts.y.clone();
        ys.set(0, 4);
        let mut os = d.insts.orient.clone();
        os.set(0, Orient::W);
        t.replace_place_columns(xs, ys, os, d.insts.status.clone())
            .unwrap();
        assert_eq!(at(t.design()), (0, 0, Orient::N));
        // The journal holds what was stored, for every call that was made.
        let (mut places, mut pins, mut rows, mut bulks) = (0, 0, 0, 0);
        for op in &t.ops {
            match op {
                Op::Place {
                    at,
                    orient,
                    status: PlaceStatus::Unplaced,
                    ..
                } => {
                    assert_eq!((*at, *orient), (pt(0, 0), Orient::N));
                    places += 1;
                }
                Op::PlaceIoPin {
                    at,
                    orient,
                    status: PlaceStatus::Unplaced,
                    ..
                } => {
                    assert_eq!((*at, *orient), (pt(0, 0), Orient::N));
                    pins += 1;
                }
                Op::AddRow { count: 1, step, .. } => {
                    assert_eq!(*step, pt(0, 0));
                    rows += 1;
                }
                Op::ReplacePlaceColumns {
                    x,
                    y,
                    orient,
                    status,
                } => {
                    assert_eq!(
                        (*x.get(0), *y.get(0), *orient.get(0), *status.get(0)),
                        (0, 0, Orient::N, PlaceStatus::Unplaced)
                    );
                    bulks += 1;
                }
                _ => {}
            }
        }
        assert_eq!((places, pins, rows, bulks), (2, 1, 1, 1));
    }

    /// #147: two designs that were given different values for unplaced objects are equal.
    #[test]
    fn unplaced_values_do_not_make_designs_differ() {
        use crate::tables::PlaceStatus;
        use craft_core::geom::{Orient, Point};
        let build = |at: Point, orient: Orient| {
            let mut db = Db::new();
            let mut t = db.begin();
            let top = t.add_module("top");
            let i = t.add_inst(crate::ROOT_SCOPE, "i", top, M(top)).unwrap();
            t.place(i, at, orient, PlaceStatus::Unplaced).unwrap();
            let _ = t.commit("c");
            db.snapshot().design
        };
        let a = build(Point { x: 0, y: 0 }, Orient::N);
        let b = build(Point { x: 9, y: -4 }, Orient::FW);
        assert!(a.content_eq(&b));
    }

    /// #140: names interned in the open transaction are visible through `Txn::design()`,
    /// for the calls that intern a name, and `content_eq` compares them.
    #[test]
    fn txn_design_sees_names_interned_in_the_transaction() {
        let mut db = Db::new();
        let mut t = db.begin();
        let module = t.add_module("mod_a");
        let inst = t
            .add_inst(crate::ROOT_SCOPE, "inst_a", module, M(module))
            .unwrap();
        let net = t.add_net(crate::ROOT_SCOPE, "net_a", module).unwrap();
        let pin = t.add_pin(inst, "pin_a").unwrap();
        let port = t.add_port(module, "port_a", None, PortDir::Input).unwrap();
        let group = t.add_group("group_a", None).unwrap();
        let d = t.design();
        assert_eq!(d.name(*d.modules.name.get(module.raw())), "mod_a");
        assert_eq!(d.name(*d.insts.name.get(inst.raw())), "inst_a");
        assert_eq!(d.name(*d.nets.name.get(net.raw())), "net_a");
        assert_eq!(d.name(*d.pins.port.get(pin.raw())), "pin_a");
        assert_eq!(d.name(*d.ports.name.get(port.raw())), "port_a");
        assert_eq!(d.name(*d.groups.name.get(group.raw())), "group_a");
        // The committed design agrees with the view of the open transaction.
        let open = t.design().clone();
        let _ = t.commit("c");
        assert!(db.snapshot().design.content_eq(&open));
    }

    /// The name column of the open view equals the one of the database: same length and same
    /// last entry. A later `Txn::intern` would hide a call that skipped the refresh, so this
    /// runs after each call.
    fn synced(t: &super::Txn<'_>) {
        let (mine, db) = (&t.design().names, t.db.names_column());
        assert_eq!(mine.len(), db.len());
        assert_eq!(mine.get(mine.len() - 1), db.get(db.len() - 1));
    }

    /// #140: bus, row, region, `dp_region`, const-net and libs names are visible too, each
    /// right after its own call.
    #[test]
    fn txn_design_sees_names_of_the_other_intern_sites() {
        let mut db = Db::new();
        let mut t = db.begin();
        let module = t.add_module("mod_a");
        t.add_bus(module, "bus_a", 3, 0, BusKind::Port).unwrap();
        synced(&t);
        let pt = |x| craft_core::geom::Point { x, y: 0 };
        let row = t.add_row(
            "row_a",
            "site_a",
            pt(0),
            craft_core::geom::Orient::N,
            2,
            pt(10),
        );
        synced(&t);
        let d = t.design();
        assert_eq!(d.name(*d.rows.name.get(row.raw())), "row_a");
        assert_eq!(d.name(*d.rows.site.get(row.raw())), "site_a");
        let region = t.add_region("region_a", crate::tables::RegionKind::Plain);
        synced(&t);
        let d = t.design();
        assert_eq!(d.name(*d.regions.name.get(region.raw())), "region_a");
        let dp = t.add_dp_region("dp_a");
        synced(&t);
        assert_eq!(t.dp_region_name(dp), "dp_a");
        // index_const_nets interns the two marker names.
        // Called directly: add_const_net would intern the net name after it and hide a miss.
        t.index_const_nets();
        synced(&t);
        assert!(t.design().names.iter().any(|n| &**n == "<const1>"));
        // set_libs interns the corner and the library paths.
        let tmp = tempfile::tempdir().unwrap();
        let lib = crate::libset::testlib::write_lib(
            tmp.path(),
            "a.sclib",
            &crate::libset::testlib::tiny("a", &["AND"], &["met1"]),
        );
        t.set_libs(crate::libset::LibSet::load("corner_a", &[lib]).unwrap())
            .unwrap();
        synced(&t);
    }

    /// #140: a snapshot published before the transaction does not resolve a name interned in
    /// it, while the open transaction does.
    #[test]
    fn txn_names_do_not_leak_into_earlier_snapshots() {
        let mut db = Db::new();
        let mut t = db.begin();
        t.add_module("old");
        let _ = t.commit("first");
        let mut t = db.begin();
        let m = t.add_module("new");
        let id = *t.design().modules.name.get(m.raw());
        assert_eq!(t.design().name(id), "new");
        drop(t);
        // Guards against the open view sharing and growing the published name column: the
        // snapshot of the database must not hold the name of a dropped transaction.
        assert_eq!(db.snapshot().design.names.len(), 1);
    }

    /// The full-scan definition of the live pins of `inst`.
    fn scan(d: &Design, inst: InstId) -> Vec<PinId> {
        (0..d.pins.len())
            .filter(|&p| *d.pins.alive.get(p) && *d.pins.inst.get(p) == inst)
            .map(PinId::new)
            .collect()
    }

    /// Pins 0 and 1 are added in one transaction, pins 2 and 3 in a later one. Pins 0, 2
    /// and 3 belong to `u0`, pin 1 to `u1`.
    fn build(db: &mut Db) -> (InstId, InstId, [PinId; 4]) {
        let mut t = db.begin();
        let top = t.add_module("top");
        let u0 = t.add_inst(crate::ROOT_SCOPE, "u0", top, M(top)).unwrap();
        let u1 = t.add_inst(crate::ROOT_SCOPE, "u1", top, M(top)).unwrap();
        let p0 = t.add_pin(u0, "a").unwrap();
        let p1 = t.add_pin(u1, "a").unwrap();
        let _ = t.commit("one");
        let mut t = db.begin();
        let p2 = t.add_pin(u0, "b").unwrap();
        let p3 = t.add_pin(u0, "c").unwrap();
        let _ = t.commit("two");
        (u0, u1, [p0, p1, p2, p3])
    }

    #[test]
    fn pins_of_lists_live_pins_in_id_order() {
        let mut db = Db::new();
        let (u0, u1, [p0, p1, p2, p3]) = build(&mut db);
        let mut d = db.snapshot().design;
        assert_eq!(d.pins_of(u0), [p0, p2, p3]);
        assert_eq!(d.pins_of(u1), [p1]);
        d.pins.kill(p2);
        assert_eq!(d.pins_of(u0), [p0, p3]);
    }

    #[test]
    fn delete_inst_kills_only_its_pins() {
        let mut db = Db::new();
        let (u0, u1, [p0, p1, p2, p3]) = build(&mut db);
        let mut t = db.begin();
        let net = t.add_net(crate::ROOT_SCOPE, "n", ModuleId::new(0)).unwrap();
        t.connect(p2, Some(net)).unwrap();
        t.connect(p3, Some(net)).unwrap();
        t.connect(p0, None).unwrap();
        t.delete_inst(u0).unwrap();
        assert!(matches!(
            t.ops.last(),
            Some(Op::DeleteInst { nets, .. }) if nets == &[net]
        ));
        let _ = t.commit("del");
        let d = db.snapshot().design;
        assert_eq!(d.pins_of(u0), Vec::<PinId>::new());
        assert_eq!(d.pins_of(u1), [p1]);
        assert!(!d.pins.is_alive(p0) && !d.pins.is_alive(p2) && !d.pins.is_alive(p3));
        assert!(d.pins.is_alive(p1));
    }

    #[test]
    fn pin_links_survive_compact() {
        let mut db = Db::new();
        let (u0, u1, _) = build(&mut db);
        let mut t = db.begin();
        let u2 = t
            .add_inst(
                crate::ROOT_SCOPE,
                "u2",
                ModuleId::new(0),
                M(ModuleId::new(0)),
            )
            .unwrap();
        t.add_pin(u2, "z").unwrap();
        t.delete_inst(u0).unwrap();
        let _ = t.commit("x");
        let remap = db.compact().unwrap();
        let d = db.snapshot().design;
        for old in [u1, u2] {
            let new = remap.insts[old.index()].unwrap();
            assert_eq!(d.pins_of(new), scan(&d, new));
            assert_eq!(d.pins_of(new).len(), 1);
        }
        // A pin added after compaction joins the list.
        let new = remap.insts[u1.index()].unwrap();
        let mut t = db.begin();
        let p = t.add_pin(new, "q").unwrap();
        let _ = t.commit("y");
        let d = db.snapshot().design;
        assert_eq!(d.pins_of(new).last(), Some(&p));
        assert_eq!(d.pins_of(new), scan(&d, new));
    }

    /// A module `top` with two nets, in one committed transaction.
    fn logic(db: &mut Db) -> (ModuleId, NetId, NetId) {
        let mut t = db.begin();
        let top = t.add_module("top");
        let n0 = t.add_net(crate::ROOT_SCOPE, "n0", top).unwrap();
        let n1 = t.add_net_bit(crate::ROOT_SCOPE, "n", Some(1), top).unwrap();
        let _ = t.commit("logic");
        (top, n0, n1)
    }

    /// `ops` lists the logged operations in call order, and is `None` in a bulk transaction,
    /// even before the first netlist call.
    #[test]
    fn ops_lists_the_log_and_is_unknown_in_a_bulk_transaction() {
        let mut db = Db::new();
        let (top, n0, _) = logic(&mut db);
        let mut t = db.begin();
        assert_eq!(t.ops().unwrap().len(), 0);
        let u0 = t
            .add_inst(crate::ROOT_SCOPE, "u0", top, MasterRef::Module(top))
            .unwrap();
        let pin = t.add_pin(u0, "a").unwrap();
        t.connect(pin, Some(n0)).unwrap();
        t.place(
            u0,
            craft_core::geom::Point { x: 1, y: 2 },
            craft_core::geom::Orient::N,
            crate::PlaceStatus::Placed,
        )
        .unwrap();
        let ops = t.ops().unwrap();
        assert!(matches!(
            ops,
            [
                Op::AddInst { .. },
                Op::AddPin { .. },
                Op::Connect { prev: None, .. },
                Op::Place { .. }
            ]
        ));
        t.bulk();
        assert!(t.ops().is_none());
    }

    /// Route rows added in a row are one counted operation with their nets, so a routed design
    /// does not log one operation per row; another call between them starts a new count.
    #[test]
    fn route_rows_in_a_row_are_one_counted_operation_with_their_nets() {
        use crate::journal::Routes;
        use craft_core::geom::{Orient, Point, Rect};
        let mut db = Db::new();
        let (_, n0, n1) = logic(&mut db);
        let mut t = db.begin();
        let (l0, l1) = (
            craft_core::id::LayerId::new(0),
            craft_core::id::LayerId::new(1),
        );
        let pt = |x, y| Point { x, y };
        let def = t
            .add_via_def(
                "v",
                l0,
                l0,
                l1,
                vec![crate::library::Shape::unmasked(
                    l0,
                    Rect::new(pt(-1, -1), pt(1, 1)),
                )],
                None,
            )
            .unwrap();
        let via = |net| crate::Via {
            mask: craft_core::mask::ViaMask::NONE,
            net,
            via: crate::ViaRef::Design(def),
            at: pt(0, 8),
            orient: Orient::N,
            kind: crate::RouteKind::Regular,
            status: crate::RouteStatus::Routed,
            shape: crate::RouteShape::None,
        };
        let s0 = t
            .add_seg(crate::Seg::wire(n0, l0, pt(0, 0), pt(0, 8), 2))
            .unwrap();
        t.add_seg(crate::Seg::wire(n0, l0, pt(1, 0), pt(1, 8), 2))
            .unwrap();
        t.add_via(via(n1)).unwrap();
        t.add_seg(crate::Seg::wire(n0, l0, pt(2, 0), pt(2, 8), 2))
            .unwrap();
        t.delete_seg(s0).unwrap();
        t.add_via(via(n1)).unwrap();
        let change = t.commit("routes");
        let ops = &db.history().last().unwrap().ops;
        let [
            Op::AddViaDef { .. },
            Op::AddRoutes(first),
            Op::DeleteSeg { .. },
            Op::AddRoutes(second),
        ] = ops.as_slice()
        else {
            panic!("{ops:?}");
        };
        let want = Routes {
            segs: 3,
            vias: 1,
            nets: vec![n0, n1, n0],
        };
        assert_eq!(**first, want);
        assert_eq!(
            **second,
            Routes {
                segs: 0,
                vias: 1,
                nets: vec![n1]
            }
        );
        let mut nets = change.dirty.nets.clone();
        nets.sort_unstable();
        assert_eq!(nets, vec![n0, n1]);
        let design = db.snapshot().design;
        assert_eq!((design.segs.len(), design.vias.len()), (3, 2));
    }

    /// A bulk transaction counts its netlist calls into one operation at the end and keeps
    /// the other calls; its dirty set is the whole netlist with no instance or net listed;
    /// undo and redo install the designs before and after.
    #[test]
    fn a_bulk_transaction_logs_one_counted_operation() {
        use crate::journal::Bulk;
        let mut db = Db::new();
        let (top, n0, _) = logic(&mut db);
        let before = db.snapshot();
        let mut t = db.begin();
        t.bulk();
        let sub = t.add_module("sub");
        let u0 = t
            .add_inst(crate::ROOT_SCOPE, "u0", top, MasterRef::Module(sub))
            .unwrap();
        let pin = t.add_pin(u0, "a").unwrap();
        t.connect(pin, Some(n0)).unwrap();
        t.add_net(crate::ROOT_SCOPE, "n2", top).unwrap();
        t.set_top(Some(top)).unwrap();
        let change = t.commit("bulk");
        let want = Bulk {
            modules: 1,
            insts: 1,
            nets: 1,
            pins: 1,
            connects: 1,
            ..Bulk::default()
        };
        let g = db.history().last().unwrap();
        let [Op::SetTop { .. }, Op::Bulk(bulk)] = g.ops.as_slice() else {
            panic!("{:?}", g.ops);
        };
        assert_eq!(**bulk, want);
        assert_eq!(
            bulk.summary(),
            "1 modules, 1 instances, 1 nets, 1 pins, 1 connections"
        );
        let dirty = &change.dirty;
        assert!(
            dirty.netlist && dirty.topology && dirty.names && dirty.all_placement,
            "{dirty:?}"
        );
        assert!(dirty.insts.is_empty() && dirty.nets.is_empty(), "{dirty:?}");
        assert!(db.changes_since(before.epoch).unwrap().netlist);
        let after = db.snapshot();
        db.undo().unwrap();
        assert!(db.snapshot().design.content_eq(&before.design));
        db.redo().unwrap();
        assert!(db.snapshot().design.content_eq(&after.design));
        // The same calls outside a bulk transaction are one operation each.
        let mut t = db.begin();
        t.add_net(crate::ROOT_SCOPE, "n3", top).unwrap();
        let change = t.commit("one");
        assert!(!change.dirty.netlist);
        assert!(matches!(
            db.history().last().unwrap().ops.as_slice(),
            [Op::AddNet { .. }]
        ));
    }

    fn code<E: Into<Diagnostic>>(e: E) -> Code {
        e.into().code().clone()
    }

    /// The place of a scope among its siblings is a change of its own: it commits, is seen by the
    /// next snapshot and goes back with `undo`.
    #[test]
    fn the_place_of_a_scope_commits_and_undoes() {
        let mut db = Db::new();
        let mut t = db.begin();
        let m = t.add_module("m");
        let s = t
            .add_scope(ScopeId::ROOT, m, "a", &crate::ScopeInfo::default())
            .unwrap();
        let _ = t.commit("scope");
        let epoch = db.snapshot().epoch;
        let mut t = db.begin();
        t.set_scope_place(s, 3, 2).unwrap();
        // The same place again is no change, and the root has no place.
        t.set_scope_place(s, 3, 2).unwrap();
        assert_eq!(
            code(t.set_scope_place(ScopeId::ROOT, 1, 1).unwrap_err()).as_str(),
            "DB0227"
        );
        let _ = t.commit("place");
        let d = db.snapshot();
        assert!(d.epoch > epoch, "the change was not committed");
        assert_eq!(
            (
                d.design.scopes.before_cells_of(s),
                d.design.scopes.seq_of(s)
            ),
            (3, 2)
        );
        db.undo().unwrap();
        let d = db.snapshot().design;
        assert_eq!((d.scopes.before_cells_of(s), d.scopes.seq_of(s)), (0, 0));
    }

    /// A local name that reads, from its scope, as a path through a scope of its module is the
    /// flat name of an object of that scope, whatever scope the name is in and whichever of the
    /// two is made first.
    /// A scope whose name has several levels (an instance `a/b`) reads through the scope of
    /// each prefix: `a/b` beside `a` is refused in both orders, also below another scope, and a
    /// name of several levels that meets no scope is a scope.
    #[test]
    #[allow(clippy::many_single_char_names, reason = "short names of a small test")]
    fn a_scope_of_several_levels_that_reads_through_a_scope_is_refused_in_both_orders() {
        let mut db = Db::new();
        let mut t = db.begin();
        let m = t.add_module("m");
        let info = crate::ScopeInfo::default();
        let a = t.add_scope(ScopeId::ROOT, m, "a", &info).unwrap();
        let e = t.add_scope(ScopeId::ROOT, m, "a/b", &info).unwrap_err();
        assert_eq!(code(e.clone()).as_str(), "DB0228");
        assert_eq!(
            e.to_string(),
            format!("the scope `a/b` of module {m} reads as a path through the scope `a`")
        );
        let xy = t.add_scope(ScopeId::ROOT, m, "x/y/z", &info).unwrap();
        for bad in ["x", "x/y"] {
            let e = t.add_scope(ScopeId::ROOT, m, bad, &info).unwrap_err();
            assert_eq!(code(e).as_str(), "DB0228", "{bad}");
        }
        // Below a scope the paths are those of the parent and the name.
        let e = t.add_scope(a, m, "x/q", &info).map(|_| ());
        assert!(e.is_ok(), "{e:?}");
        let e = t.add_scope(a, m, "x", &info).unwrap_err();
        assert_eq!(code(e).as_str(), "DB0228");
        // A scope of another module and a child of the scope of several levels are no clash.
        let other = t.add_module("o");
        t.add_scope(ScopeId::ROOT, other, "x", &info).unwrap();
        t.add_scope(xy, m, "w", &info).unwrap();
        let d = t.design();
        assert_eq!(
            d.scopes.path_of(xy).map(|p| t.name(p).to_owned()),
            Some("x/y/z".to_owned())
        );
    }

    #[test]
    fn a_name_in_a_scope_that_reads_through_a_scope_is_refused_in_both_orders() {
        let mut db = Db::new();
        let mut t = db.begin();
        let m = t.add_module("m");
        let info = crate::ScopeInfo::default();
        let m0 = t.add_scope(ScopeId::ROOT, m, "m0", &info).unwrap();
        // The cell `l0/q` in `m0` has the flat name `m0/l0/q`.
        t.add_inst(m0, "l0/q", m, MasterRef::Module(m)).unwrap();
        // So the scope `m0/l0` is refused ...
        let e = t.add_scope(m0, m, "l0", &info).unwrap_err();
        assert_eq!(code(e).as_str(), "DB0228");
        // ... and a scope that is there first refuses the name.
        let b = t.add_scope(m0, m, "b", &info).unwrap();
        let e = t.add_inst(m0, "b/z", m, MasterRef::Module(m)).unwrap_err();
        assert_eq!(code(e).as_str(), "DB0228");
        let e = t.add_net(m0, "b/n", m).unwrap_err();
        assert_eq!(code(e).as_str(), "DB0228");
        // A name in the scope `b` is not read through it.
        t.add_inst(b, "z", m, MasterRef::Module(m)).unwrap();
        // The root scope gets the same checks.
        let e = t
            .add_inst(ScopeId::ROOT, "m0/b/y", m, MasterRef::Module(m))
            .unwrap_err();
        assert_eq!(code(e).as_str(), "DB0228");
    }

    #[test]
    #[allow(clippy::many_single_char_names, reason = "short names of a small test")]
    fn a_scope_has_a_path_and_an_object_lies_in_the_scope_of_its_module() {
        let mut db = Db::new();
        let mut t = db.begin();
        let m = t.add_module("m");
        let other = t.add_module("other");
        let a = t
            .add_scope(ScopeId::ROOT, m, "a", &crate::ScopeInfo::default())
            .unwrap();
        let ab = t
            .add_scope(a, m, "b", &crate::ScopeInfo::default())
            .unwrap();
        let ta = t
            .add_scope(ScopeId::ROOT, other, "a", &crate::ScopeInfo::default())
            .unwrap();
        // The same path in another module is another scope.
        assert_ne!(a, ta);
        let cell = t.add_inst(ab, "g1", m, MasterRef::Module(m)).unwrap();
        // A name with a `/` in a scope is read verbatim: it is a local name.
        let odd = t.add_inst(a, "x/y", m, MasterRef::Module(m)).unwrap();
        let _ = t.commit("scopes");
        let d = db.snapshot().design;
        assert_eq!(d.scopes.owner_of(ab), Some(m));
        assert_eq!(d.name(d.scopes.path_of(ab).unwrap()), "a/b");
        assert_eq!(*d.insts.scope.get(cell.raw()), ab);
        assert_eq!(d.inst_local(odd), "x/y");
        assert_eq!(*d.insts.scope.get(odd.raw()), a);
        // Another module's scope, an unknown scope, a repeated path and a bad name.
        let mut t = db.begin();
        let e = t.add_inst(ta, "g2", m, MasterRef::Module(m)).unwrap_err();
        assert_eq!(code(e).as_str(), "DB0227");
        let e = t.add_net(ScopeId::new(99), "n", m).unwrap_err();
        assert_eq!(code(e).as_str(), "DB0227");
        let e = t
            .add_scope(a, m, "b", &crate::ScopeInfo::default())
            .unwrap_err();
        assert_eq!(code(e).as_str(), "DB0227");
        for bad in ["", "p//q", "p/"] {
            let e = t
                .add_scope(ScopeId::ROOT, m, bad, &crate::ScopeInfo::default())
                .unwrap_err();
            assert_eq!(code(e).as_str(), "DB0227", "{bad:?}");
        }
        let e = t
            .add_scope(ta, m, "z", &crate::ScopeInfo::default())
            .unwrap_err();
        assert_eq!(code(e).as_str(), "DB0227");
        // A failed call leaves the scope table as it was.
        assert_eq!(t.design().scopes.len(), 3);
    }

    #[test]
    fn a_constant_net_lies_at_the_level_of_its_module() {
        let mut db = Db::new();
        let mut t = db.begin();
        let m = t.add_module("m");
        let a = t
            .add_scope(ScopeId::ROOT, m, "a", &crate::ScopeInfo::default())
            .unwrap();
        for name in ["<const0>", "<const1>"] {
            let e = t.add_net(a, name, m).unwrap_err();
            assert_eq!(code(e).as_str(), "DB0226");
        }
        assert!(t.add_net(ScopeId::ROOT, "<const0>", m).is_ok());
        assert!(t.add_net(a, "n", m).is_ok());
    }

    #[test]
    fn a_flat_name_is_not_read_through_a_scope_in_either_order() {
        // The scope first, then the cell whose name reads through it.
        let mut db = Db::new();
        let mut t = db.begin();
        let m = t.add_module("m");
        t.add_scope(ScopeId::ROOT, m, "u1", &crate::ScopeInfo::default())
            .unwrap();
        let e = t
            .add_inst(ScopeId::ROOT, "u1/g5", m, MasterRef::Module(m))
            .unwrap_err();
        assert_eq!(code(e).as_str(), "DB0228");
        let e = t.add_net(ScopeId::ROOT, "u1/n", m).unwrap_err();
        assert_eq!(code(e).as_str(), "DB0228");
        // A name that reads through no scope of the module is a name, and so is the same text
        // in another module.
        let other = t.add_module("other");
        assert!(
            t.add_inst(ScopeId::ROOT, "u2/g5", m, MasterRef::Module(m))
                .is_ok()
        );
        assert!(
            t.add_inst(ScopeId::ROOT, "u1/g5", other, MasterRef::Module(m))
                .is_ok()
        );
        // The cell first, then the scope it reads through (also after other calls of the
        // same transaction).
        let e = t
            .add_scope(ScopeId::ROOT, m, "u2", &crate::ScopeInfo::default())
            .unwrap_err();
        assert_eq!(code(e).as_str(), "DB0228");
        let _ = t.commit("names");
        let mut t = db.begin();
        let e = t
            .add_scope(ScopeId::ROOT, m, "u2", &crate::ScopeInfo::default())
            .unwrap_err();
        assert_eq!(code(e).as_str(), "DB0228");
        // A scope deeper than the text is no clash: only prefixes of the name are.
        t.add_scope(ScopeId::ROOT, m, "u3", &crate::ScopeInfo::default())
            .unwrap();
        t.add_inst(ScopeId::ROOT, "u3x/g", m, MasterRef::Module(m))
            .unwrap();
        assert!(
            t.add_scope(ScopeId::ROOT, m, "u3x", &crate::ScopeInfo::default())
                .is_err()
        );
    }

    #[test]
    fn add_const_net_is_shared() {
        let mut db = Db::new();
        let mut t = db.begin();
        let m = t.add_module("m");
        let other = t.add_module("other");
        let zero = t.add_const_net(m, false).unwrap();
        let one = t.add_const_net(m, true).unwrap();
        assert_eq!(t.add_const_net(m, false).unwrap(), zero);
        assert_ne!(zero, one);
        assert_ne!(t.add_const_net(other, false).unwrap(), zero);
        let _ = t.commit("c");
        let mut t = db.begin();
        assert_eq!(t.add_const_net(m, true).unwrap(), one);
        let _ = t.commit("again");
        let d = db.snapshot().design;
        assert_eq!(d.nets.constant_of(zero), Some(false));
        assert_eq!(d.nets.constant_of(one), Some(true));
        assert_eq!(d.name(*d.nets.name.get(zero.raw())), "<const0>");
        assert_eq!(d.name(*d.nets.name.get(one.raw())), "<const1>");
    }

    #[test]
    fn add_const_net_indexes_all_modules_in_one_scan() {
        let mut db = Db::new();
        let mut t = db.begin();
        let (a, b) = (t.add_module("a"), t.add_module("b"));
        let b_one = t.add_const_net(b, true).unwrap();
        let a_zero = t.add_const_net(a, false).unwrap();
        let _ = t.commit("consts");
        let mut t = db.begin();
        assert_eq!(t.add_const_net(a, false).unwrap(), a_zero);
        assert_eq!(t.add_const_net(b, true).unwrap(), b_one);
        let a_one = t.add_const_net(a, true).unwrap();
        assert_eq!(t.add_const_net(a, true).unwrap(), a_one);
        assert_ne!(a_one, b_one);
        assert_eq!(t.const_scans, 1);
    }

    #[test]
    fn add_net_named_const_joins_the_index() {
        let mut db = Db::new();
        let mut t = db.begin();
        let m = t.add_module("m");
        let other = t.add_const_net(m, true).unwrap();
        // The index exists now. A plain net with a constant name is found, not duplicated.
        let named = t.add_net(crate::ROOT_SCOPE, "<const0>", m).unwrap();
        assert_eq!(t.add_const_net(m, false).unwrap(), named);
        assert_eq!(t.design().nets.constant_of(named), Some(false));
        assert_eq!(t.add_const_net(m, true).unwrap(), other);
        assert_eq!(t.const_scans, 1);
        assert_eq!(t.design().nets.len(), 2);
    }

    #[test]
    fn add_const_net_restores_a_cleared_mark() {
        let mut db = Db::new();
        let (top, _, _) = logic(&mut db);
        let mut t = db.begin();
        let zero = t.add_const_net(top, false).unwrap();
        let _ = t.commit("c");
        let nets = db.snapshot().design.nets.len();
        let mut t = db.begin();
        t.set_net_constant(zero, None).unwrap();
        assert_eq!(t.add_const_net(top, false).unwrap(), zero);
        // Tied to the other value, the same net is also reused and re-marked.
        t.set_net_constant(zero, Some(true)).unwrap();
        assert_eq!(t.add_const_net(top, false).unwrap(), zero);
        let _ = t.commit("again");
        let d = db.snapshot().design;
        assert_eq!(d.nets.len(), nets);
        assert_eq!(d.nets.constant_of(zero), Some(false));
    }

    #[test]
    fn set_net_constant_marks_and_clears() {
        let mut db = Db::new();
        let (_, n0, _) = logic(&mut db);
        let mut t = db.begin();
        t.set_net_constant(n0, Some(true)).unwrap();
        let _ = t.commit("tie");
        assert_eq!(db.snapshot().design.nets.constant_of(n0), Some(true));
        let mut t = db.begin();
        t.set_net_constant(n0, None).unwrap();
        assert!(matches!(
            t.ops.last(),
            Some(Op::SetNetConstant {
                prev: Some(true),
                value: None,
                ..
            })
        ));
        let _ = t.commit("untie");
        assert_eq!(db.snapshot().design.nets.constant_of(n0), None);
    }

    #[test]
    fn bit_min_rejected() {
        let mut db = Db::new();
        let (top, _, _) = logic(&mut db);
        let mut t = db.begin();
        let u = t.add_inst(crate::ROOT_SCOPE, "u", top, M(top)).unwrap();
        let e = t
            .add_net_bit(crate::ROOT_SCOPE, "n", Some(i32::MIN), top)
            .unwrap_err();
        assert_eq!(e, DbError::BitRange);
        assert_eq!(code(e), DB0008);
        assert_eq!(
            t.add_pin_bit(u, "a", Some(i32::MIN)),
            Err(DbError::BitRange)
        );
        let e = t
            .add_port(top, "p", Some(i32::MIN), PortDir::Input)
            .unwrap_err();
        assert_eq!(e, DbError::BitRange);
        assert_eq!(code(e), DB0008);
        assert_eq!(
            code(t.add_pin_bit(u, "a", Some(i32::MIN)).unwrap_err()),
            DB0008
        );
        for (msb, lsb) in [(i32::MIN, 0), (0, i32::MIN)] {
            let e = t.add_bus(top, "b", msb, lsb, BusKind::Net).unwrap_err();
            assert_eq!(code(e), DB0008);
        }
        assert!(t.ops.iter().all(|o| !matches!(o, Op::AddBus { .. })));
        assert!(t.ops.iter().all(|o| !matches!(o, Op::AddPort { .. })));
        assert!(
            t.add_net_bit(crate::ROOT_SCOPE, "n", Some(i32::MAX), top)
                .is_ok()
        );
        assert!(t.add_net_bit(crate::ROOT_SCOPE, "n", Some(-3), top).is_ok());
    }

    #[test]
    fn bits_are_stored() {
        let mut db = Db::new();
        let (top, n0, n1) = logic(&mut db);
        let mut txn = db.begin();
        let unit = txn.add_inst(crate::ROOT_SCOPE, "u", top, M(top)).unwrap();
        let pin_a = txn.add_pin_bit(unit, "a", Some(2)).unwrap();
        let pin_b = txn.add_pin(unit, "b").unwrap();
        let _ = txn.commit("pins");
        let d = db.snapshot().design;
        assert_eq!(d.nets.bit_of(n0), None);
        assert_eq!(d.nets.bit_of(n1), Some(1));
        assert_eq!(d.pins.bit_of(pin_a), Some(2));
        assert_eq!(d.pins.bit_of(pin_b), None);
    }

    #[test]
    fn port_to_dead_net_rejected() {
        let mut db = Db::new();
        let (top, n0, _) = logic(&mut db);
        let mut t = db.begin();
        let other = t.add_module("other");
        let foreign = t.add_net(crate::ROOT_SCOPE, "f", other).unwrap();
        let p = t.add_port(top, "a", None, PortDir::Input).unwrap();
        t.design.nets.kill(n0);
        let e = t.connect_port(p, Some(n0)).unwrap_err();
        assert_eq!(e, DbError::Dead(ObjRef::Net(n0)));
        assert_eq!(code(e), DB0001);
        let e = t.connect_port(p, Some(foreign)).unwrap_err();
        assert!(matches!(e, DbError::WrongModule { .. }));
        assert_eq!(code(e), DB0007);
        let e = t.connect_port(p, Some(NetId::new(99))).unwrap_err();
        assert_eq!(code(e), DB0002);
        // Nothing was logged for the failed calls.
        assert!(t.ops.iter().all(|o| !matches!(o, Op::ConnectPort { .. })));
        assert_eq!(*t.design.ports.net.get(p.raw()), u32::MAX);
    }

    #[test]
    fn port_calls_check_their_arguments() {
        let mut db = Db::new();
        let (top, n0, _) = logic(&mut db);
        let mut t = db.begin();
        let p = t.add_port(top, "a", Some(0), PortDir::Inout).unwrap();
        t.connect_port(p, Some(n0)).unwrap();
        t.delete_port(p).unwrap();
        assert_eq!(t.delete_port(p), Err(DbError::Dead(ObjRef::Port(p))));
        assert_eq!(t.connect_port(p, None), Err(DbError::Dead(ObjRef::Port(p))));
        assert!(matches!(
            t.delete_port(PortId::new(9)),
            Err(DbError::OutOfRange(ObjRef::Port(_)))
        ));
        assert!(
            t.add_port(ModuleId::new(9), "x", None, PortDir::Input)
                .is_err()
        );
        let b = t.add_bus(top, "a", 3, 0, BusKind::Port).unwrap();
        t.delete_bus(b).unwrap();
        assert_eq!(t.delete_bus(b), Err(DbError::Dead(ObjRef::Bus(b))));
        assert!(
            t.add_bus(ModuleId::new(9), "a", 1, 0, BusKind::Net)
                .is_err()
        );
        assert!(t.set_top(Some(ModuleId::new(9))).is_err());
        t.set_top(Some(top)).unwrap();
        t.set_top(None).unwrap();
    }

    #[test]
    fn undo_restores_ports() {
        let mut db = Db::new();
        let (top, n0, _) = logic(&mut db);
        let before = db.snapshot().design;
        let mut t = db.begin();
        let p = t.add_port(top, "a", Some(1), PortDir::Output).unwrap();
        t.connect_port(p, Some(n0)).unwrap();
        t.add_bus(top, "a", 1, 0, BusKind::Port).unwrap();
        t.add_const_net(top, true).unwrap();
        t.set_top(Some(top)).unwrap();
        let _ = t.commit("ports");
        let after = db.snapshot().design;
        assert!(!before.content_eq(&after));
        assert_eq!(after.top, Some(top));
        db.undo().unwrap();
        let undone = db.snapshot().design;
        assert!(before.content_eq(&undone));
        assert_eq!(undone.top, None);
        assert!(undone.ports.is_empty() && undone.buses.is_empty());
        db.redo().unwrap();
        assert!(after.content_eq(&db.snapshot().design));
    }

    #[test]
    fn set_master_changes_master_and_logs_prev() {
        let mut db = Db::new();
        let mut t = db.begin();
        let a = t.add_module("a");
        let b = t.add_module("b");
        let u = t.add_inst(crate::ROOT_SCOPE, "u", a, M(a)).unwrap();
        let _ = t.commit("setup");
        let mut t = db.begin();
        t.set_master(u, M(b)).unwrap();
        assert!(matches!(
            t.ops.last(),
            Some(Op::SetMaster { inst, master, prev })
                if *inst == u && *master == M(b) && *prev == M(a)
        ));
        let ch = t.commit("set");
        assert_eq!(ch.dirty.insts, vec![u]);
        assert_eq!(*db.snapshot().design.insts.master.get(u.raw()), M(b));
        db.undo().unwrap();
        assert_eq!(*db.snapshot().design.insts.master.get(u.raw()), M(a));
    }

    /// A resize is the same instance: it keeps the datapath region. Mutation: clearing the
    /// region in `set_master` fails it.
    #[test]
    fn set_master_keeps_the_datapath_region() {
        let mut db = Db::new();
        let mut t = db.begin();
        let first = t.add_module("first");
        let second = t.add_module("second");
        let inst = t
            .add_inst(crate::ROOT_SCOPE, "inst", first, M(first))
            .unwrap();
        let region = t.add_dp_region("mul");
        t.set_inst_dp_region(inst, Some(region)).unwrap();
        let _ = t.commit("setup");
        let mut t = db.begin();
        t.set_master(inst, M(second)).unwrap();
        let _ = t.commit("set");
        assert_eq!(db.snapshot().design.insts.dp_region_of(inst), Some(region));
    }

    #[test]
    fn set_master_rejects_a_library_cell_that_does_not_exist() {
        let mut db = Db::new();
        let mut t = db.begin();
        let a = t.add_module("a");
        let u = t.add_inst(crate::ROOT_SCOPE, "u", a, M(a)).unwrap();
        let cell = craft_core::id::LibCellId::new(0);
        // No library set is loaded, so every library cell is out of range.
        assert_eq!(
            t.set_master(u, MasterRef::LibCell(cell)),
            Err(DbError::OutOfRange(ObjRef::LibCell(cell)))
        );
        assert!(!matches!(t.ops.last(), Some(Op::SetMaster { .. })));
        assert_eq!(*t.design().insts.master.get(u.raw()), M(a));
    }

    #[test]
    fn set_master_rejects_bad_targets() {
        let mut db = Db::new();
        let mut t = db.begin();
        let a = t.add_module("a");
        let u = t.add_inst(crate::ROOT_SCOPE, "u", a, M(a)).unwrap();
        let v = t.add_inst(crate::ROOT_SCOPE, "v", a, M(a)).unwrap();
        t.delete_inst(v).unwrap();
        let _ = t.commit("setup");
        // A module added and undone leaves a dead row once another module is added.
        let mut t = db.begin();
        let gone = t.add_module("gone");
        let _ = t.commit("gone");
        db.undo().unwrap();
        let mut t = db.begin();
        t.add_module("later");
        assert_eq!(
            t.set_master(u, M(gone)),
            Err(DbError::Dead(ObjRef::Module(gone)))
        );
        assert_eq!(t.set_master(v, M(a)), Err(DbError::Dead(ObjRef::Inst(v))));
        let far = InstId::new(99);
        assert_eq!(
            t.set_master(far, M(a)),
            Err(DbError::OutOfRange(ObjRef::Inst(far)))
        );
        let far = ModuleId::new(99);
        assert_eq!(
            t.set_master(u, M(far)),
            Err(DbError::OutOfRange(ObjRef::Module(far)))
        );
        assert!(!matches!(t.ops.last(), Some(Op::SetMaster { .. })));
    }

    #[test]
    fn dirty_has_port_nets() {
        let mut db = Db::new();
        let (top, n0, n1) = logic(&mut db);
        let mut t = db.begin();
        let p = t.add_port(top, "a", None, PortDir::Input).unwrap();
        let _ = t.commit("add");
        let mut t = db.begin();
        t.connect_port(p, Some(n0)).unwrap();
        let ch = t.commit("connect");
        assert_eq!(ch.dirty.nets, vec![n0]);
        let mut t = db.begin();
        t.connect_port(p, Some(n1)).unwrap();
        let ch = t.commit("move");
        assert_eq!(ch.dirty.nets, vec![n0, n1]);
        let mut t = db.begin();
        t.delete_port(p).unwrap();
        let ch = t.commit("delete");
        assert_eq!(ch.dirty.nets, vec![n1]);
    }

    mod floorplan {
        use super::*;
        use crate::tables::{PlaceStatus, TrackDir};
        use craft_core::geom::{Orient, Point, Rect};
        use craft_core::id::{IoPinId, LayerId, RowId, TrackId};

        const DB0009: Code = Code::error("DB0009");

        fn pt(x: i32, y: i32) -> Point {
            Point { x, y }
        }

        /// Module `top` (the top module) with ports `a` and `y`, and module `sub` with port `s`.
        fn with_ports(db: &mut Db) -> (ModuleId, [PortId; 3]) {
            let mut t = db.begin();
            let top = t.add_module("top");
            let sub = t.add_module("sub");
            let a = t.add_port(top, "a", None, PortDir::Input).unwrap();
            let y = t.add_port(top, "y", None, PortDir::Output).unwrap();
            let s = t.add_port(sub, "s", None, PortDir::Input).unwrap();
            t.set_top(Some(top)).unwrap();
            let _ = t.commit("ports");
            (top, [a, y, s])
        }

        #[test]
        fn io_pin_needs_top_port() {
            let mut no_top = Db::new();
            let mut t = no_top.begin();
            let top = t.add_module("top");
            let p = t.add_port(top, "a", None, PortDir::Input).unwrap();
            // No top module yet.
            let e = t.add_io_pin(p).unwrap_err();
            assert_eq!(e.to_string(), "port#0 is not a port of the top module");
            assert_eq!(code(e), DB0009);
            drop(t);
            let mut db = Db::new();
            let (_, ports) = with_ports(&mut db);
            let mut t = db.begin();
            let e = t.add_io_pin(ports[2]).unwrap_err();
            assert_eq!(e.to_string(), "port#2 is not a port of the top module");
            assert_eq!(code(e), DB0009);
            assert_eq!(t.design().io_pins_of(ports[2]), Vec::<IoPinId>::new());
            let id = t.add_io_pin(ports[0]).unwrap();
            assert_eq!(t.design().io_pins_of(ports[0]), vec![id]);
            assert_eq!(
                t.add_io_pin(PortId::new(9)),
                Err(DbError::OutOfRange(ObjRef::Port(PortId::new(9))))
            );
            t.delete_port(ports[1]).unwrap();
            assert_eq!(
                t.add_io_pin(ports[1]),
                Err(DbError::Dead(ObjRef::Port(ports[1])))
            );
        }

        #[test]
        fn io_pin_calls_check_their_arguments() {
            let mut db = Db::new();
            let (_, [port, ..]) = with_ports(&mut db);
            let mut t = db.begin();
            let pin = t.add_io_pin(port).unwrap();
            let rect = Rect::new(pt(0, 0), pt(2, 2));
            t.set_io_pin_shape(pin, Some(LayerId::new(4)), rect)
                .unwrap();
            t.place_io_pin(pin, pt(7, 8), Orient::E, PlaceStatus::Placed)
                .unwrap();
            let d = t.design();
            assert_eq!(d.io_pins.layer_of(pin), Some(LayerId::new(4)));
            assert_eq!(*d.io_pins.shape.get(pin.raw()), rect);
            assert_eq!(*d.io_pins.at.get(pin.raw()), pt(7, 8));
            t.set_io_pin_shape(pin, None, rect).unwrap();
            assert_eq!(t.design().io_pins.layer_of(pin), None);
            t.delete_io_pin(pin).unwrap();
            let dead = DbError::Dead(ObjRef::IoPin(pin));
            assert_eq!(t.delete_io_pin(pin), Err(dead.clone()));
            assert_eq!(t.set_io_pin_shape(pin, None, rect), Err(dead.clone()));
            assert_eq!(
                t.place_io_pin(pin, pt(0, 0), Orient::N, PlaceStatus::Fixed),
                Err(dead)
            );
            assert_eq!(t.design().io_pins_of(port), Vec::<IoPinId>::new());
            let far = IoPinId::new(9);
            assert_eq!(
                t.delete_io_pin(far),
                Err(DbError::OutOfRange(ObjRef::IoPin(far)))
            );
        }

        #[test]
        fn inverted_rect_rejected() {
            let mut db = Db::new();
            let (_, [a, ..]) = with_ports(&mut db);
            let mut t = db.begin();
            let bad = Rect {
                lo: pt(5, 0),
                hi: pt(0, 5),
            };
            let e = t.set_die(Some(bad)).unwrap_err();
            assert_eq!(
                e.to_string(),
                "rectangle (5, 0) to (0, 5) is not normalised"
            );
            assert_eq!(code(e), Code::error("DB0011"));
            assert_eq!(t.design().die, None);
            let pin = t.add_io_pin(a).unwrap();
            let e = t.set_io_pin_shape(pin, None, bad).unwrap_err();
            assert_eq!(code(e), Code::error("DB0011"));
            // A flat rectangle is normalised.
            let flat = Rect {
                lo: pt(1, 1),
                hi: pt(1, 1),
            };
            t.set_die(Some(flat)).unwrap();
            t.set_io_pin_shape(pin, None, flat).unwrap();
        }

        #[test]
        fn delete_row_tombstones() {
            let mut db = Db::new();
            let mut t = db.begin();
            let r0 = t.add_row("r0", "core", pt(0, 0), Orient::N, 10, pt(100, 0));
            let r1 = t.add_row("r1", "core", pt(0, 100), Orient::FS, 10, pt(100, 0));
            let col = t.add_row("c0", "core", pt(5, 0), Orient::N, 4, pt(0, 100));
            let k = t
                .add_track(LayerId::new(1), TrackDir::X, 50, 20, 100)
                .unwrap();
            let _ = t.commit("rows");
            let mut t = db.begin();
            t.delete_row(r0).unwrap();
            t.delete_track(k).unwrap();
            assert_eq!(t.delete_row(r0), Err(DbError::Dead(ObjRef::Row(r0))));
            assert_eq!(t.delete_track(k), Err(DbError::Dead(ObjRef::Track(k))));
            let far = RowId::new(9);
            assert_eq!(
                t.delete_row(far),
                Err(DbError::OutOfRange(ObjRef::Row(far)))
            );
            let _ = t.commit("delete");
            let d = db.snapshot().design;
            assert_eq!((r0.raw(), r1.raw(), col.raw()), (0, 1, 2));
            assert_eq!(d.rows.len(), 3);
            assert!(!d.rows.is_alive(r0) && d.rows.is_alive(r1) && d.rows.is_alive(col));
            assert_eq!(d.rows.step.get(col.raw()).x, 0);
            assert_eq!(d.tracks.len(), 1);
            assert!(!d.tracks.is_alive(k));
            // The next row gets a new ID.
            let mut t = db.begin();
            assert_eq!(
                t.add_row("r2", "core", pt(0, 0), Orient::N, 1, pt(1, 0)),
                RowId::new(3)
            );
            assert_eq!(
                t.add_track(LayerId::new(1), TrackDir::Y, 0, 1, 1).unwrap(),
                TrackId::new(1)
            );
        }

        #[test]
        fn dirty_floorplan_flag() {
            let mut db = Db::new();
            let (_, [a, ..]) = with_ports(&mut db);
            let r = Rect::new(pt(0, 0), pt(1, 1));
            let flag = |db: &mut Db, f: &dyn Fn(&mut crate::txn::Txn<'_>)| {
                let mut t = db.begin();
                f(&mut t);
                t.commit("g").dirty.floorplan
            };
            assert!(!flag(&mut db, &|t| {
                t.add_module("m");
            }));
            assert!(flag(&mut db, &|t| t.set_die(Some(r)).unwrap()));
            assert!(flag(&mut db, &|t| {
                t.add_row("r", "core", pt(0, 0), Orient::N, 1, pt(1, 0));
            }));
            assert!(flag(&mut db, &|t| t.delete_row(RowId::new(0)).unwrap()));
            assert!(flag(&mut db, &|t| {
                t.add_track(LayerId::new(0), TrackDir::X, 0, 1, 1).unwrap();
            }));
            assert!(flag(&mut db, &|t| t.delete_track(TrackId::new(0)).unwrap()));
            assert!(flag(&mut db, &|t| {
                t.add_io_pin(a).unwrap();
            }));
            assert!(flag(&mut db, &|t| t
                .set_io_pin_shape(IoPinId::new(0), None, r)
                .unwrap()));
            assert!(flag(&mut db, &|t| t
                .place_io_pin(IoPinId::new(0), pt(1, 1), Orient::N, PlaceStatus::Placed)
                .unwrap()));
            assert!(flag(&mut db, &|t| t
                .delete_io_pin(IoPinId::new(0))
                .unwrap()));
            // A port without I/O pins is not a floorplan change.
            assert!(!flag(&mut db, &|t| t.delete_port(a).unwrap()));
            // A port with one is.
            let (mut db2, a2) = {
                let mut d = Db::new();
                let (_, [a2, ..]) = with_ports(&mut d);
                (d, a2)
            };
            assert!(flag(&mut db2, &|t| {
                t.add_io_pin(a2).unwrap();
            }));
            assert!(flag(&mut db2, &|t| t.delete_port(a2).unwrap()));
        }

        #[test]
        fn undo_restores_floorplan() {
            let mut db = Db::new();
            let (_, [a, ..]) = with_ports(&mut db);
            let before = db.snapshot().design;
            let mut t = db.begin();
            t.set_die(Some(Rect::new(pt(0, 0), pt(100, 100)))).unwrap();
            t.add_row("r", "core", pt(0, 0), Orient::N, 5, pt(10, 0));
            t.add_track(LayerId::new(2), TrackDir::Y, 3, 4, 5).unwrap();
            let p = t.add_io_pin(a).unwrap();
            t.place_io_pin(p, pt(0, 50), Orient::W, PlaceStatus::Fixed)
                .unwrap();
            let _ = t.commit("floorplan");
            let after = db.snapshot().design;
            assert!(!before.content_eq(&after));
            db.undo().unwrap();
            let undone = db.snapshot().design;
            assert!(before.content_eq(&undone));
            assert_eq!(undone.die, None);
            assert!(
                undone.rows.is_empty() && undone.tracks.is_empty() && undone.io_pins.is_empty()
            );
            db.redo().unwrap();
            assert!(after.content_eq(&db.snapshot().design));
        }

        #[test]
        fn delete_port_kills_io_pins() {
            let mut db = Db::new();
            let (_, [a, y, _]) = with_ports(&mut db);
            let mut t = db.begin();
            let pa = t.add_io_pin(a).unwrap();
            let pa2 = t.add_io_pin(a).unwrap();
            let py = t.add_io_pin(y).unwrap();
            let _ = t.commit("pins");
            let before = db.snapshot().design;
            let mut t = db.begin();
            t.delete_port(a).unwrap();
            assert!(matches!(
                t.ops.last(),
                Some(Op::DeletePort { io_pins, .. }) if *io_pins == vec![pa, pa2]
            ));
            let _ = t.commit("delete");
            let d = db.snapshot().design;
            assert!(!d.io_pins.is_alive(pa) && !d.io_pins.is_alive(pa2));
            assert!(d.io_pins.is_alive(py));
            assert_eq!(d.io_pins_of(a), Vec::<IoPinId>::new());
            assert_eq!(d.io_pins_of(y), vec![py]);
            db.undo().unwrap();
            let undone = db.snapshot().design;
            assert!(before.content_eq(&undone));
            assert_eq!(undone.io_pins_of(a), vec![pa, pa2]);
        }

        #[test]
        fn set_top_blocked_by_io_pins() {
            let mut db = Db::new();
            let (top, [a, ..]) = with_ports(&mut db);
            let sub = ModuleId::new(1);
            let mut t = db.begin();
            let p = t.add_io_pin(a).unwrap();
            let e = t.set_top(Some(sub)).unwrap_err();
            assert_eq!(e.to_string(), "iopin#0 sits on a port of another module");
            assert_eq!(code(e), DB0009);
            let e = t.set_top(None).unwrap_err();
            assert_eq!(code(e), DB0009);
            // The failed calls changed nothing.
            assert_eq!(t.design().top, Some(top));
            t.set_top(Some(top)).unwrap();
            t.delete_io_pin(p).unwrap();
            t.set_top(Some(sub)).unwrap();
            assert_eq!(t.design().top, Some(sub));
        }
    }

    mod physical {
        use super::*;
        use crate::tables::{BlockageKind, PlaceStatus, RegionKind, TrackDir};
        use craft_core::geom::{Orient, Point, Rect};
        use craft_core::id::{BlockageId, GroupId, LayerId, RegionId, SegId};

        const DB0011: Code = Code::error("DB0011");
        const DB0012: Code = Code::error("DB0012");

        fn pt(x: i32, y: i32) -> Point {
            Point { x, y }
        }

        fn rect(x0: i32, y0: i32, x1: i32, y1: i32) -> Rect {
            Rect::new(pt(x0, y0), pt(x1, y1))
        }

        /// Module `top` (the top module) with nets `n0` and `n1`, instances `u0` and `u1`
        /// and a port `a`.
        fn with_nets(db: &mut Db) -> ([NetId; 2], [InstId; 2]) {
            let mut t = db.begin();
            let top = t.add_module("top");
            let n0 = t.add_net(crate::ROOT_SCOPE, "n0", top).unwrap();
            let n1 = t.add_net(crate::ROOT_SCOPE, "n1", top).unwrap();
            let u0 = t.add_inst(crate::ROOT_SCOPE, "u0", top, M(top)).unwrap();
            let u1 = t.add_inst(crate::ROOT_SCOPE, "u1", top, M(top)).unwrap();
            t.add_port(top, "a", None, PortDir::Input).unwrap();
            t.set_top(Some(top)).unwrap();
            let _ = t.commit("setup");
            ([n0, n1], [u0, u1])
        }

        #[test]
        #[allow(clippy::many_single_char_names, reason = "short names in a test")]
        fn bad_shapes_rejected() {
            let mut db = Db::new();
            let ([n0, _], _) = with_nets(&mut db);
            let mut t = db.begin();
            let l = Some(LayerId::new(1));
            let r = rect(0, 0, 10, 10);
            let place = BlockageKind::Placement;
            let partial = BlockageKind::PlacementPartial;
            let cases: Vec<(&str, Result<(), DbError>)> = vec![
                (
                    "route segment is not horizontal or vertical",
                    t.add_seg(crate::Seg::wire(n0, LayerId::new(1), pt(0, 0), pt(5, 3), 2))
                        .map(|_| ()),
                ),
                (
                    "route segment width is below 1",
                    t.add_seg(crate::Seg::wire(n0, LayerId::new(1), pt(0, 0), pt(5, 0), 0))
                        .map(|_| ()),
                ),
                (
                    "route segment width is below 1",
                    t.add_seg(crate::Seg::wire(
                        n0,
                        LayerId::new(1),
                        pt(0, 0),
                        pt(5, 0),
                        -4,
                    ))
                    .map(|_| ()),
                ),
                (
                    "blockage density is outside 0 to 100 percent",
                    t.add_blockage(partial, r, 150.0, None).map(|_| ()),
                ),
                (
                    "blockage density is outside 0 to 100 percent",
                    t.add_blockage(partial, r, -0.5, None).map(|_| ()),
                ),
                (
                    "blockage density is not a finite number",
                    t.add_blockage(partial, r, f64::NAN, None).map(|_| ()),
                ),
                (
                    "blockage density is not a finite number",
                    t.add_blockage(partial, r, f64::INFINITY, None).map(|_| ()),
                ),
                (
                    "routing blockage has no layer",
                    t.add_blockage(BlockageKind::Routing, r, 0.0, None)
                        .map(|_| ()),
                ),
                (
                    "placement blockage has a layer",
                    t.add_blockage(place, r, 0.0, l).map(|_| ()),
                ),
                (
                    "placement blockage has a layer",
                    t.add_blockage(partial, r, 50.0, l).map(|_| ()),
                ),
                (
                    "rectangle (10, 0) to (0, 10) is not normalised",
                    t.add_blockage(
                        place,
                        Rect {
                            lo: pt(10, 0),
                            hi: pt(0, 10),
                        },
                        0.0,
                        None,
                    )
                    .map(|_| ()),
                ),
            ];
            for (k, (msg, got)) in cases.into_iter().enumerate() {
                let e = got.unwrap_err();
                assert_eq!(e.to_string(), msg, "{k}");
                assert_eq!(code(e), DB0011, "{k}");
            }
            let region = t.add_region("fence", RegionKind::Fence);
            let e = t
                .add_region_rect(
                    region,
                    Rect {
                        lo: pt(0, 5),
                        hi: pt(5, 0),
                    },
                )
                .unwrap_err();
            assert_eq!(code(e), DB0011);
            // None of the failed calls changed a table.
            let d = t.design();
            assert_eq!((d.segs.len(), d.blockages.len()), (0, 0));
            assert_eq!(d.region_rects.len(), 0);
            // The edges of each rule are allowed: density 0 and 100, a point segment, width 1.
            t.add_blockage(partial, r, 0.0, None).unwrap();
            t.add_blockage(partial, r, 100.0, None).unwrap();
            t.add_blockage(BlockageKind::Routing, r, 0.0, l).unwrap();
            t.add_blockage(place, rect(3, 3, 3, 3), 0.0, None).unwrap();
            t.add_seg(crate::Seg::wire(n0, LayerId::new(1), pt(2, 2), pt(2, 2), 1))
                .unwrap();
            t.add_seg(crate::Seg::wire(n0, LayerId::new(1), pt(2, 7), pt(2, 2), 1))
                .unwrap();
            t.add_region_rect(region, rect(1, 1, 1, 1)).unwrap();
        }

        #[test]
        fn blockage_density_only_for_partial() {
            let mut db = Db::new();
            let mut t = db.begin();
            let area = rect(0, 0, 4, 4);
            for kind in [BlockageKind::Placement, BlockageKind::PlacementSoft] {
                let e = t.add_blockage(kind, area, 40.0, None).unwrap_err();
                assert_eq!(
                    e.to_string(),
                    "blockage density is set for a kind that has no density"
                );
                assert_eq!(code(e), DB0011);
            }
            let layer = Some(LayerId::new(2));
            let e = t
                .add_blockage(BlockageKind::Routing, area, 1.0, layer)
                .unwrap_err();
            assert_eq!(code(e), DB0011);
            assert_eq!(t.design().blockages.len(), 0);
            let part = t
                .add_blockage(BlockageKind::PlacementPartial, area, 40.0, None)
                .unwrap();
            let routing = t
                .add_blockage(BlockageKind::Routing, area, 0.0, layer)
                .unwrap();
            let d = t.design();
            assert_eq!(*d.blockages.max_density.get(part.raw()), 40.0);
            assert_eq!(d.blockages.layer_of(routing), layer);
            assert_eq!(*d.blockages.kind.get(routing.raw()), BlockageKind::Routing);
            // A negative zero is stored as a positive zero.
            let z = t
                .add_blockage(BlockageKind::PlacementPartial, area, -0.0, None)
                .unwrap();
            let bits = t.design().blockages.max_density.get(z.raw()).to_bits();
            assert_eq!(bits, 0);
        }

        #[test]
        fn reserved_layer_rejected() {
            let mut db = Db::new();
            let ([n0, _], _) = with_nets(&mut db);
            let mut t = db.begin();
            let reserved = LayerId::new(u32::MAX);
            let e = t
                .add_seg(crate::Seg::wire(n0, reserved, pt(0, 0), pt(1, 0), 1))
                .unwrap_err();
            assert_eq!(code(e), DB0011);
            let e = t
                .add_blockage(BlockageKind::Routing, rect(0, 0, 1, 1), 0.0, Some(reserved))
                .unwrap_err();
            assert_eq!(code(e), DB0011);
            assert_eq!(t.design().segs.len() + t.design().blockages.len(), 0);
        }

        #[test]
        fn region_in_use() {
            let mut db = Db::new();
            let mut t = db.begin();
            let region = t.add_region("fence", RegionKind::Fence);
            t.add_region_rect(region, rect(0, 0, 5, 5)).unwrap();
            t.add_region_rect(region, rect(5, 0, 9, 5)).unwrap();
            let group = t.add_group("g", Some(region)).unwrap();
            let e = t.delete_region(region).unwrap_err();
            assert_eq!(e.to_string(), "region#0 is still used by group#0");
            assert_eq!(code(e), DB0012);
            // The failed call killed nothing.
            let d = t.design();
            assert!(d.regions.is_alive(region));
            assert!(d.region_rects.alive.iter().all(|a| *a));
            assert_eq!(t.ops.len(), 4);
            // A group that is gone no longer holds the region.
            t.delete_group(group).unwrap();
            t.delete_region(region).unwrap();
            assert!(matches!(
                t.ops.last(),
                Some(Op::DeleteRegion { rects, .. }) if *rects == vec![0, 1]
            ));
            let d = t.design();
            assert!(!d.regions.is_alive(region));
            assert!(d.region_rects.alive.iter().all(|a| !*a));
            assert_eq!(d.region_rects.len(), 2);
            let dead = DbError::Dead(ObjRef::Region(region));
            assert_eq!(t.delete_region(region), Err(dead.clone()));
            assert_eq!(
                t.add_region_rect(region, rect(0, 0, 1, 1)),
                Err(dead.clone())
            );
            assert_eq!(t.add_group("h", Some(region)), Err(dead));
        }

        #[test]
        fn calls_check_their_arguments() {
            let mut db = Db::new();
            let ([n0, _], [u0, _]) = with_nets(&mut db);
            let mut t = db.begin();
            let r = rect(0, 0, 1, 1);
            let b = t
                .add_blockage(BlockageKind::Placement, r, 0.0, None)
                .unwrap();
            let group = t.add_group("g", None).unwrap();
            let seg = t
                .add_seg(crate::Seg::wire(n0, LayerId::new(0), pt(0, 0), pt(0, 9), 3))
                .unwrap();
            t.delete_blockage(b).unwrap();
            t.delete_group(group).unwrap();
            t.delete_seg(seg).unwrap();
            assert_eq!(
                t.delete_blockage(b),
                Err(DbError::Dead(ObjRef::Blockage(b)))
            );
            assert_eq!(
                t.delete_group(group),
                Err(DbError::Dead(ObjRef::Group(group)))
            );
            assert_eq!(t.delete_seg(seg), Err(DbError::Dead(ObjRef::Seg(seg))));
            assert_eq!(
                t.set_inst_group(u0, Some(group)),
                Err(DbError::Dead(ObjRef::Group(group)))
            );
            let (far_g, far_r, far_n, far_i) = (
                GroupId::new(9),
                RegionId::new(9),
                NetId::new(9),
                InstId::new(9),
            );
            assert_eq!(
                t.delete_group(far_g),
                Err(DbError::OutOfRange(ObjRef::Group(far_g)))
            );
            assert_eq!(
                t.delete_region(far_r),
                Err(DbError::OutOfRange(ObjRef::Region(far_r)))
            );
            assert_eq!(
                t.add_group("x", Some(far_r)),
                Err(DbError::OutOfRange(ObjRef::Region(far_r)))
            );
            assert_eq!(
                t.add_seg(crate::Seg::wire(
                    far_n,
                    LayerId::new(0),
                    pt(0, 0),
                    pt(1, 0),
                    1
                )),
                Err(DbError::OutOfRange(ObjRef::Net(far_n)))
            );
            assert_eq!(
                t.set_inst_group(far_i, None),
                Err(DbError::OutOfRange(ObjRef::Inst(far_i)))
            );
            assert_eq!(
                t.delete_blockage(BlockageId::new(9)),
                Err(DbError::OutOfRange(ObjRef::Blockage(BlockageId::new(9))))
            );
            assert_eq!(
                t.delete_seg(SegId::new(9)),
                Err(DbError::OutOfRange(ObjRef::Seg(SegId::new(9))))
            );
        }

        #[test]
        fn delete_group_clears_members() {
            let mut db = Db::new();
            let (_, [u0, u1]) = with_nets(&mut db);
            let mut t = db.begin();
            let g = t.add_group("g", None).unwrap();
            let h = t.add_group("h", None).unwrap();
            t.set_inst_group(u0, Some(g)).unwrap();
            t.set_inst_group(u1, Some(h)).unwrap();
            assert_eq!(t.design().insts.group_of(u0), Some(g));
            let _ = t.commit("groups");
            let before = db.snapshot().design;
            let mut t = db.begin();
            t.delete_group(g).unwrap();
            assert!(matches!(
                t.ops.last(),
                Some(Op::DeleteGroup { members, .. }) if *members == vec![u0]
            ));
            assert_eq!(t.design().insts.group_of(u0), None);
            assert_eq!(t.design().insts.group_of(u1), Some(h));
            t.set_inst_group(u1, None).unwrap();
            assert_eq!(t.design().insts.group_of(u1), None);
            let ch = t.commit("delete");
            assert_eq!(ch.dirty.insts, vec![u0, u1]);
            db.undo().unwrap();
            assert!(before.content_eq(&db.snapshot().design));
            assert_eq!(db.snapshot().design.insts.group_of(u0), Some(g));
        }

        #[test]
        fn segs_by_layer_groups_and_orders() {
            let mut db = Db::new();
            let ([n0, n1], _) = with_nets(&mut db);
            let mut t = db.begin();
            let (l1, l3) = (LayerId::new(1), LayerId::new(3));
            let s0 = t
                .add_seg(crate::Seg::wire(n0, l3, pt(0, 0), pt(0, 9), 2))
                .unwrap();
            let s1 = t
                .add_seg(crate::Seg::wire(n1, l1, pt(0, 0), pt(9, 0), 2))
                .unwrap();
            let s2 = t
                .add_seg(crate::Seg::wire(n0, l3, pt(1, 0), pt(1, 9), 2))
                .unwrap();
            let s3 = t
                .add_seg(crate::Seg::wire(n1, l1, pt(0, 1), pt(9, 1), 2))
                .unwrap();
            let s4 = t
                .add_seg(crate::Seg::wire(n1, l1, pt(0, 2), pt(9, 2), 2))
                .unwrap();
            t.delete_seg(s3).unwrap();
            let _ = t.commit("segs");
            let d = db.snapshot().design;
            let by = d.segs_by_layer();
            // Only layers with a live segment are listed, in ascending order.
            assert_eq!(by.layers, vec![l1, l3]);
            assert_eq!(by.of(l1), [s1, s4]);
            assert_eq!(by.of(l3), [s0, s2]);
            assert_eq!(by.of(LayerId::new(2)), []);
            assert_eq!(by.of(LayerId::new(99)), []);
            assert_eq!(*d.segs.layer.get(s4.raw()), l1);
            assert_eq!(Design::new().segs_by_layer().layers, vec![]);
        }

        #[test]
        fn tombstone_ids_and_dirty_flags() {
            let mut db = Db::new();
            let ([n0, n1], [u0, _]) = with_nets(&mut db);
            let r = rect(0, 0, 1, 1);
            let flag = |db: &mut Db, f: &dyn Fn(&mut crate::txn::Txn<'_>)| {
                let mut t = db.begin();
                f(&mut t);
                t.commit("g").dirty
            };
            let l = LayerId::new(0);
            let d = flag(&mut db, &|t| {
                t.add_blockage(BlockageKind::Placement, r, 0.0, None)
                    .unwrap();
            });
            assert!(d.floorplan);
            let d = flag(&mut db, &|t| t.delete_blockage(BlockageId::new(0)).unwrap());
            assert!(d.floorplan);
            let d = flag(&mut db, &|t| {
                t.add_region("f", RegionKind::Fence);
            });
            assert!(d.floorplan);
            let d = flag(&mut db, &|t| {
                t.add_region_rect(RegionId::new(0), r).unwrap();
            });
            assert!(d.floorplan);
            // Groups are not floorplan; membership changes mark the instance.
            let d = flag(&mut db, &|t| {
                t.add_group("g", Some(RegionId::new(0))).unwrap();
            });
            assert!(!d.floorplan && d.insts.is_empty() && d.nets.is_empty());
            let d = flag(&mut db, &|t| {
                t.set_inst_group(u0, Some(GroupId::new(0))).unwrap();
            });
            assert_eq!((d.insts.clone(), d.floorplan), (vec![u0], false));
            let d = flag(&mut db, &|t| t.delete_group(GroupId::new(0)).unwrap());
            assert_eq!(d.insts, vec![u0]);
            let d = flag(&mut db, &|t| t.delete_region(RegionId::new(0)).unwrap());
            assert!(d.floorplan);
            // Segments mark their net.
            let d = flag(&mut db, &|t| {
                t.add_seg(crate::Seg::wire(n1, l, pt(0, 0), pt(1, 0), 1))
                    .unwrap();
            });
            assert_eq!((d.nets, d.floorplan), (vec![n1], false));
            let d = flag(&mut db, &|t| t.delete_seg(SegId::new(0)).unwrap());
            assert_eq!(d.nets, vec![n1]);
            assert!(!d.insts.contains(&u0));
            // IDs of deleted rows are not reused.
            let mut t = db.begin();
            assert_eq!(
                t.add_seg(crate::Seg::wire(n0, l, pt(0, 0), pt(1, 0), 1))
                    .unwrap(),
                SegId::new(1)
            );
            assert_eq!(t.add_region("g", RegionKind::Plain), RegionId::new(1));
            assert_eq!(t.add_group("h", None).unwrap(), GroupId::new(1));
            assert_eq!(
                t.add_blockage(BlockageKind::Placement, r, 0.0, None)
                    .unwrap(),
                BlockageId::new(1)
            );
            assert_eq!(t.design().blockages.len(), 2);
        }

        #[test]
        #[allow(
            clippy::too_many_lines,
            reason = "Exercise all journal operations in one transaction"
        )]
        fn undo_restores_every_table() {
            let mut db = Db::new();
            let ([n0, _], [u0, u1]) = with_nets(&mut db);
            let before = db.snapshot().design;
            let start_epoch = db.snapshot().epoch;
            let mut t = db.begin();
            let sub = t.add_module("sub");
            let top = ModuleId::new(0);
            let u2 = t.add_inst(crate::ROOT_SCOPE, "u2", top, M(sub)).unwrap();
            t.set_master(u0, M(sub)).unwrap();
            t.place(u0, pt(12, 20), Orient::W, PlaceStatus::Placed)
                .unwrap();
            t.set_top(Some(top)).unwrap();
            let n2 = t
                .add_net_bit(crate::ROOT_SCOPE, "bus", Some(0), top)
                .unwrap();
            let pin = t.add_pin(u0, "a").unwrap();
            t.connect(pin, Some(n2)).unwrap();
            let port = t.add_port(top, "y", Some(0), PortDir::Output).unwrap();
            t.connect_port(port, Some(n2)).unwrap();
            let bus = t.add_bus(top, "bus", 0, 0, BusKind::Net).unwrap();
            t.add_const_net(sub, true).unwrap();
            t.set_net_constant(n0, Some(false)).unwrap();
            t.set_die(Some(rect(0, 0, 100, 100))).unwrap();
            t.add_row("r", "core", pt(0, 0), Orient::N, 5, pt(10, 0));
            t.add_track(LayerId::new(2), TrackDir::Y, 3, 4, 5).unwrap();
            let io = t.add_io_pin(port).unwrap();
            t.set_io_pin_shape(io, None, rect(0, 0, 1, 2)).unwrap();
            t.place_io_pin(io, pt(0, 50), Orient::W, PlaceStatus::Fixed)
                .unwrap();
            t.add_blockage(BlockageKind::PlacementPartial, rect(0, 0, 9, 9), 60.0, None)
                .unwrap();
            let region = t.add_region("fence", RegionKind::Fence);
            t.add_region_rect(region, rect(0, 0, 50, 50)).unwrap();
            let group = t.add_group("g", Some(region)).unwrap();
            t.set_inst_group(u0, Some(group)).unwrap();
            t.add_seg(crate::Seg::wire(
                n0,
                LayerId::new(1),
                pt(0, 0),
                pt(0, 30),
                4,
            ))
            .unwrap();
            // Library set. Layers 0 to 2 cover the track on layer 2.
            let tmp = tempfile::tempdir().unwrap();
            let lib = crate::libset::testlib::write_lib(
                tmp.path(),
                "a.sclib",
                &crate::libset::testlib::tiny("a", &["AND"], &["met1", "met2", "met3"]),
            );
            t.set_libs(crate::libset::LibSet::load("tt", &[lib]).unwrap())
                .unwrap();
            t.add_constraints("constraints", "default", vec![]).unwrap();
            let dp = t.add_dp_region("dp");
            let dp2 = t.add_dp_region("dp2");
            t.set_inst_dp_region(u0, Some(dp2)).unwrap();
            let _ = t.merge_dp_regions(dp, dp2).unwrap();
            let _ = t.dissolve_dp_region(dp).unwrap();
            t.set_extension(std::sync::Arc::new(
                crate::journal::invalidation_tests::TestExtension,
            ))
            .unwrap();
            t.remove_extension(&crate::journal::invalidation_tests::DEF);
            let design = t.design();
            let (x, y, orient, status) = (
                design.insts.x.clone(),
                design.insts.y.clone(),
                design.insts.orient.clone(),
                design.insts.status.clone(),
            );
            t.replace_place_columns(x, y, orient, status).unwrap();
            // Delete ops.
            let extra_row = t.add_row("gone", "core", pt(0, 9), Orient::N, 1, pt(10, 0));
            t.delete_row(extra_row).unwrap();
            let extra_track = t.add_track(LayerId::new(1), TrackDir::X, 0, 1, 1).unwrap();
            t.delete_track(extra_track).unwrap();
            let extra_block = t
                .add_blockage(BlockageKind::Placement, rect(1, 1, 2, 2), 0.0, None)
                .unwrap();
            t.delete_blockage(extra_block).unwrap();
            let extra_seg = t
                .add_seg(crate::Seg::wire(n0, LayerId::new(1), pt(5, 0), pt(5, 9), 1))
                .unwrap();
            t.delete_seg(extra_seg).unwrap();
            let extra_region = t.add_region("gone", RegionKind::Plain);
            t.delete_region(extra_region).unwrap();
            let extra_group = t.add_group("gone", None).unwrap();
            t.delete_group(extra_group).unwrap();
            t.delete_io_pin(io).unwrap();
            t.delete_bus(bus).unwrap();
            t.delete_port(port).unwrap();
            t.delete_inst(u1).unwrap();
            let expected = crate::Dirty {
                regions: vec![rect(0, 0, 100, 100)],
                topology: true,
                library: true,
                names: true,
                insts: vec![u0, u1, u2],
                nets: vec![n0, n2, NetId::new(3)],
                port_nets: vec![n2],
                ports: vec![port],
                dp_regions: vec![dp, dp2],
                extensions: vec!["test"],
                ext_units: vec![],
                moved: vec![u0],
                footprint: vec![u0],
                added: vec![u2],
                removed: vec![u1],
                all_placement: true,
                floorplan: true,
                constraints: true,
                netlist: false,
            };
            let change = t.commit("everything");
            assert_eq!(change.dirty, expected);
            assert_eq!(db.changes_since(start_epoch), Some(expected.clone()));
            let after = db.snapshot().design;
            assert!(!before.content_eq(&after));
            // An undo reports what the group created as removed and what it deleted as added.
            let reversed = crate::Dirty {
                added: expected.removed.clone(),
                removed: expected.added.clone(),
                ..expected.clone()
            };
            assert_eq!(db.undo().unwrap().dirty, reversed);
            let undone = db.snapshot().design;
            assert!(before.content_eq(&undone));
            assert!(undone.libs.is_none());
            assert!(undone.blockages.is_empty() && undone.segs.is_empty());
            assert!(undone.regions.is_empty() && undone.groups.is_empty());
            assert!(undone.region_rects.is_empty());
            assert_eq!(undone.insts.group_of(u0), None);
            assert_eq!(db.redo().unwrap().dirty, expected);
            // The span of the undo and the redo: u2 is deleted and restored (read again as
            // added), u1 was deleted at both ends and is in neither list.
            let span = crate::Dirty {
                removed: vec![],
                ..expected
            };
            assert_eq!(db.changes_since(change.epoch), Some(span));
            let redone = db.snapshot().design;
            assert!(after.content_eq(&redone));
            assert!(redone.libs.is_some());
        }
    }

    mod origins {
        use super::*;
        use crate::InstOrigin;

        #[test]
        fn set_inst_origin_logs_a_change_only_and_undo_restores_it() {
            let mut db = Db::new();
            let mut t = db.begin();
            let top = t.add_module("top");
            let u0 = t.add_inst(crate::ROOT_SCOPE, "u0", top, M(top)).unwrap();
            let _ = t.commit("insts");
            let mut t = db.begin();
            t.set_inst_origin(u0, InstOrigin::Netlist).unwrap();
            assert!(t.ops().is_some_and(<[Op]>::is_empty));
            t.set_inst_origin(u0, InstOrigin::Repair).unwrap();
            assert!(matches!(
                t.ops(),
                Some([Op::SetInstOrigin {
                    inst,
                    origin: InstOrigin::Repair,
                    prev: InstOrigin::Netlist
                }]) if *inst == u0
            ));
            let e = t.set_inst_origin(InstId::new(9), InstOrigin::Repair);
            assert!(e.is_err());
            let ch = t.commit("mark");
            assert_eq!(ch.dirty.insts, vec![u0]);
            assert!(!ch.dirty.topology);
            assert_eq!(db.snapshot().design.insts.origin_of(u0), InstOrigin::Repair);
            db.undo().unwrap();
            assert_eq!(
                db.snapshot().design.insts.origin_of(u0),
                InstOrigin::Netlist
            );
        }
    }

    mod dp_regions {
        use super::*;
        use craft_api::diag::Severity;
        use craft_core::id::DpRegionId;

        /// Module `top` with instances `u0`, `u1`, `u2`.
        fn three(db: &mut Db) -> [InstId; 3] {
            let mut t = db.begin();
            let top = t.add_module("top");
            let ids =
                ["u0", "u1", "u2"].map(|n| t.add_inst(crate::ROOT_SCOPE, n, top, M(top)).unwrap());
            let _ = t.commit("insts");
            ids
        }

        #[test]
        fn add_dp_region_allocates_ids() {
            let mut db = Db::new();
            let mut t = db.begin();
            assert_eq!(t.add_dp_region("a"), DpRegionId::new(0));
            let _ = t.commit("a");
            {
                let mut t = db.begin();
                assert_eq!(t.add_dp_region("dropped"), DpRegionId::new(1));
            }
            let mut t = db.begin();
            assert_eq!(t.add_dp_region("b"), DpRegionId::new(2));
            let _ = t.commit("b");
            let d = db.snapshot().design;
            assert_eq!(db.high_water().dp_regions, 3);
            assert_eq!(d.dp_regions.len(), 3);
            assert!(d.dp_regions.is_alive(DpRegionId::new(0)));
            assert!(!d.dp_regions.is_alive(DpRegionId::new(1)));
            assert!(d.dp_regions.is_alive(DpRegionId::new(2)));
            assert_eq!(d.name(*d.dp_regions.name.get(2)), "b");
        }

        #[test]
        fn a_record_and_its_ports_follow_the_region_and_undo() {
            use crate::dp_region::{ArithKind, ArithRecord, Role};
            let mut db = Db::new();
            let mut t = db.begin();
            let top = t.add_module("top");
            let n = t.add_net(crate::ROOT_SCOPE, "n", top).unwrap();
            let _ = t.commit("net");
            let before = db.snapshot().design;
            let rec = ArithRecord {
                kind: ArithKind::CarryOut,
                width: 3,
                parent: None,
                arch: 0,
            };
            let mut t = db.begin();
            let r = t.add_dp_region_with("cmp", rec);
            t.set_dp_ports(
                r,
                vec![(Role::Cout, Some(n), false), (Role::A(0), Some(n), false)],
            )
            .unwrap();
            let _ = t.commit("mark");
            let d = db.snapshot().design;
            assert_eq!(d.dp_regions.record(r), Some(&rec));
            assert_eq!(
                d.dp_regions.ports(r),
                &[(Role::A(0), Some(n), false), (Role::Cout, Some(n), false)][..]
            );
            let mut t = db.begin();
            let note = t.dissolve_dp_region(r).unwrap();
            assert_eq!(note.code().as_str(), "DB0016");
            let _ = t.commit("dissolve");
            let d = db.snapshot().design;
            assert!(d.dp_regions.record(r).is_none() && d.dp_regions.ports(r).is_empty());
            db.undo().unwrap();
            db.undo().unwrap();
            assert!(db.snapshot().design.content_eq(&before));
        }

        #[test]
        fn set_inst_dp_region_tags_once() {
            let mut db = Db::new();
            let [u0, ..] = three(&mut db);
            let mut t = db.begin();
            let r = t.add_dp_region("r");
            let s = t.add_dp_region("s");
            let dead = t.add_dp_region("dead");
            t.dissolve_dp_region(dead).unwrap();
            assert_eq!(t.design().insts.dp_region_of(u0), None);
            t.set_inst_dp_region(u0, Some(r)).unwrap();
            assert_eq!(t.design().insts.dp_region_of(u0), Some(r));
            t.set_inst_dp_region(u0, Some(r)).unwrap();
            let e = t.set_inst_dp_region(u0, Some(s)).unwrap_err();
            assert_eq!(
                e,
                DbError::DpRegionTagged {
                    inst: u0,
                    dp_region: r
                }
            );
            assert_eq!(code(e), Code::error("DB0015"));
            let e = t.set_inst_dp_region(u0, None).unwrap_err();
            assert_eq!(code(e), Code::error("DB0015"));
            assert_eq!(t.design().insts.dp_region_of(u0), Some(r));
            let e = t
                .set_inst_dp_region(InstId::new(1), Some(dead))
                .unwrap_err();
            assert_eq!(code(e), DB0001);
            let e = t
                .set_inst_dp_region(InstId::new(1), Some(DpRegionId::new(99)))
                .unwrap_err();
            assert_eq!(code(e), DB0002);
            let e = t.set_inst_dp_region(InstId::new(99), Some(r)).unwrap_err();
            assert_eq!(code(e), DB0002);
            t.set_inst_dp_region(InstId::new(1), None).unwrap();
        }

        #[test]
        fn same_value_tag_logs_nothing() {
            let mut db = Db::new();
            let [u0, ..] = three(&mut db);
            let mut t = db.begin();
            let r = t.add_dp_region("r");
            t.set_inst_dp_region(u0, Some(r)).unwrap();
            let n = t.ops.len();
            t.set_inst_dp_region(u0, Some(r)).unwrap();
            t.set_inst_dp_region(InstId::new(1), None).unwrap();
            assert_eq!(t.ops.len(), n);
            let _ = t.commit("tag");
            let mut t = db.begin();
            t.set_inst_dp_region(u0, Some(r)).unwrap();
            assert!(t.ops.is_empty());
            assert_eq!(db.history().len(), 2);
        }

        #[test]
        fn deleting_a_boundary_net_dissolves_the_region_with_a_note() {
            use crate::dp_region::{ArithKind, ArithRecord, Role};
            let mut db = Db::new();
            let mut t = db.begin();
            let top = t.add_module("top");
            let gone = t.add_net(crate::ROOT_SCOPE, "gone", top).unwrap();
            let kept = t.add_net(crate::ROOT_SCOPE, "kept", top).unwrap();
            let rec = ArithRecord {
                kind: ArithKind::Add,
                width: 1,
                parent: None,
                arch: 0,
            };
            let hit = t.add_dp_region_with("hit", rec);
            let safe = t.add_dp_region_with("safe", rec);
            t.set_dp_ports(
                hit,
                vec![(Role::A(0), Some(gone), false), (Role::B(0), None, true)],
            )
            .unwrap();
            t.set_dp_ports(safe, vec![(Role::A(0), Some(kept), false)])
                .unwrap();
            let _ = t.commit("regions");
            let mut t = db.begin();
            t.delete_nets(&[gone]).unwrap();
            assert!(!t.design().dp_regions.is_alive(hit));
            assert!(t.design().dp_regions.is_alive(safe));
            let ch = t.commit("delete");
            assert_eq!(ch.notes.len(), 1);
            assert_eq!(ch.notes[0].code(), Code::note("DB0016"));
            assert!(
                ch.notes[0].message.contains("hit"),
                "{}",
                ch.notes[0].message
            );
        }

        #[test]
        fn deleting_a_module_dissolves_the_regions_on_its_nets_with_a_note() {
            use crate::dp_region::{ArithKind, ArithRecord, Role};
            let mut db = Db::new();
            let mut t = db.begin();
            let top = t.add_module("top");
            let leaf = t.add_module("leaf");
            let n = t.add_net(crate::ROOT_SCOPE, "n", leaf).unwrap();
            t.set_top(Some(top)).unwrap();
            let r = t.add_dp_region_with(
                "r",
                ArithRecord {
                    kind: ArithKind::CarryOut,
                    width: 1,
                    parent: None,
                    arch: 0,
                },
            );
            t.set_dp_ports(r, vec![(Role::Cout, Some(n), false)])
                .unwrap();
            let _ = t.commit("regions");
            let mut t = db.begin();
            t.delete_modules(&[leaf]).unwrap();
            assert!(!t.design().dp_regions.is_alive(r));
            let ch = t.commit("delete");
            assert_eq!(ch.notes.len(), 1);
            assert_eq!(ch.notes[0].code(), Code::note("DB0016"));
        }

        #[test]
        fn fused_roles_need_an_addend_to_name() {
            use crate::dp_region::{ArithKind, ArithRecord, Role, sample_fused};
            let mut db = Db::new();
            let mut t = db.begin();
            let top = t.add_module("top");
            let n = t.add_net(crate::ROOT_SCOPE, "n", top).unwrap();
            let plain = ArithRecord {
                kind: ArithKind::Sum,
                width: 4,
                parent: None,
                arch: 0,
            };
            let a = t.add_dp_region_with("a", plain);
            let msg = |e: DbError| match e {
                DbError::HierInvariant(m) => m,
                e => panic!("{e:?}"),
            };
            // No addends: no fused role.
            let err = t
                .set_dp_ports(a, vec![(Role::FuseA(0, 0), Some(n), false)])
                .unwrap_err();
            assert!(msg(err).contains("addend or a bit"));
            t.set_dp_addends(a, sample_fused().to_vec()).unwrap();
            // The product has 6 bits of b, the second addend no b and 4 bits of a.
            t.set_dp_ports(a, vec![(Role::FuseB(0, 5), Some(n), false)])
                .unwrap();
            for role in [
                Role::FuseB(0, 6),
                Role::FuseB(1, 0),
                Role::FuseA(1, 4),
                Role::FuseA(2, 0),
            ] {
                let err = t.set_dp_ports(a, vec![(role, Some(n), false)]).unwrap_err();
                assert!(msg(err).contains("addend or a bit"), "{role:?}");
            }
            // The list cannot shrink under a role that names it.
            let err = t.set_dp_addends(a, Vec::new()).unwrap_err();
            assert!(msg(err).contains("list does not have"));
            // Only a sum region has addends: not an adder (the final adder of the tree), a
            // carry chain or an array read.
            for kind in [ArithKind::Add, ArithKind::CarryOut, ArithKind::ArrayRead] {
                let c = t.add_dp_region_with("c", ArithRecord { kind, ..plain });
                let err = t.set_dp_addends(c, sample_fused().to_vec()).unwrap_err();
                assert!(msg(err).contains("no sum region"), "{kind:?}");
            }
        }

        #[test]
        fn dissolve_dp_region_clears_tags_and_notes() {
            let mut db = Db::new();
            let [u0, u1, u2] = three(&mut db);
            let mut t = db.begin();
            let r = t.add_dp_region("mac_0");
            let s = t.add_dp_region("mac_1");
            t.set_inst_dp_region(u0, Some(r)).unwrap();
            t.set_inst_dp_region(u1, Some(r)).unwrap();
            t.set_inst_dp_region(u2, Some(s)).unwrap();
            let _ = t.commit("tag");
            let mut t = db.begin();
            let note = t.dissolve_dp_region(r).unwrap();
            assert_eq!(note.code(), Code::note("DB0016"));
            assert_eq!(note.severity(), Severity::Note);
            assert!(note.message.contains("mac_0") && note.message.contains("dp_region#0"));
            assert_eq!(t.design().insts.dp_region_of(u0), None);
            assert_eq!(t.design().insts.dp_region_of(u1), None);
            assert_eq!(t.design().insts.dp_region_of(u2), Some(s));
            assert!(!t.design().dp_regions.is_alive(r));
            assert_eq!(
                t.dissolve_dp_region(r).map_err(code),
                Err(DB0001),
                "dissolving twice"
            );
            let ch = t.commit("dissolve");
            assert_eq!(ch.dirty.insts, vec![u0, u1]);
            assert_eq!(ch.dirty.dp_regions, vec![r]);
        }

        /// A sum region ends like any region: the note `DB0016` names it, its addends go with
        /// it, and the final adder in it stays with a parent that is dead. A merge of two sum
        /// regions gives `DB0017` with both names.
        #[test]
        fn a_sum_region_dissolves_and_merges_with_a_note() {
            use crate::dp_region::{ArithKind, ArithRecord, sample_fused};
            let mut db = Db::new();
            let [u0, u1, u2] = three(&mut db);
            let mut t = db.begin();
            let sum = ArithRecord {
                kind: ArithKind::Sum,
                width: 4,
                parent: None,
                arch: 0,
            };
            let s0 = t.add_dp_region_with("top.sum0", sum);
            let s1 = t.add_dp_region_with("top.sum1", sum);
            t.set_dp_addends(s0, sample_fused().to_vec()).unwrap();
            let add = ArithRecord {
                kind: ArithKind::Add,
                parent: Some(s0),
                ..sum
            };
            let a = t.add_dp_region_with("top.add0", add);
            t.set_inst_dp_region(u0, Some(s0)).unwrap();
            t.set_inst_dp_region(u1, Some(s1)).unwrap();
            t.set_inst_dp_region(u2, Some(a)).unwrap();
            let _ = t.commit("tag");
            let mut t = db.begin();
            let note = t.merge_dp_regions(s0, s1).unwrap();
            assert_eq!(note.code(), Code::note("DB0017"));
            assert!(
                note.message.contains("top.sum1") && note.message.contains("top.sum0"),
                "{}",
                note.message
            );
            assert_eq!(t.design().insts.dp_region_of(u1), Some(s0));
            assert_eq!(
                t.design().dp_regions.addends(s0).len(),
                sample_fused().len()
            );
            let note = t.dissolve_dp_region(s0).unwrap();
            assert_eq!(note.code(), Code::note("DB0016"));
            assert!(note.message.contains("top.sum0"), "{}", note.message);
            assert!(t.design().dp_regions.record(s0).is_none());
            assert_eq!(t.design().dp_regions.addends(s0).len(), 0);
            // The final adder keeps its record; its parent is a dead region.
            assert_eq!(t.design().dp_regions.record(a).unwrap().parent, Some(s0));
            assert!(!t.design().dp_regions.is_alive(s0));
        }

        #[test]
        fn merge_dp_regions_retags() {
            let mut db = Db::new();
            let [u0, u1, u2] = three(&mut db);
            let mut t = db.begin();
            let r = t.add_dp_region("mac_0");
            let s = t.add_dp_region("mac_1");
            t.set_inst_dp_region(u0, Some(r)).unwrap();
            t.set_inst_dp_region(u1, Some(s)).unwrap();
            t.set_inst_dp_region(u2, Some(s)).unwrap();
            let _ = t.commit("tag");
            let mut t = db.begin();
            assert_eq!(
                code(t.merge_dp_regions(r, r).unwrap_err()),
                Code::error("DB0018")
            );
            let note = t.merge_dp_regions(r, s).unwrap();
            assert_eq!(note.code(), Code::note("DB0017"));
            assert_eq!(note.severity(), Severity::Note);
            for want in ["mac_0", "mac_1", "dp_region#0", "dp_region#1"] {
                assert!(note.message.contains(want), "{}", note.message);
            }
            let d = t.design();
            assert_eq!(d.insts.dp_region_of(u0), Some(r));
            assert_eq!(d.insts.dp_region_of(u1), Some(r));
            assert_eq!(d.insts.dp_region_of(u2), Some(r));
            assert!(d.dp_regions.is_alive(r) && !d.dp_regions.is_alive(s));
            assert_eq!(t.merge_dp_regions(r, s).map_err(code), Err(DB0001));
            let ch = t.commit("merge");
            assert_eq!(ch.dirty.insts, vec![u1, u2]);
            assert_eq!(ch.dirty.dp_regions, vec![r, s]);
        }

        #[test]
        fn merge_dp_regions_refuses_different_modules() {
            let mut db = Db::new();
            let mut txn = db.begin();
            let top = txn.add_module("top");
            let sub = txn.add_module("sub");
            let u0 = txn.add_inst(crate::ROOT_SCOPE, "u0", top, M(top)).unwrap();
            let u1 = txn.add_inst(crate::ROOT_SCOPE, "u1", sub, M(sub)).unwrap();
            let mac0 = txn.add_dp_region("mac_0");
            let mac1 = txn.add_dp_region("mac_1");
            let empty = txn.add_dp_region("none");
            txn.set_inst_dp_region(u0, Some(mac0)).unwrap();
            txn.set_inst_dp_region(u1, Some(mac1)).unwrap();
            let _ = txn.commit("tag");
            let before = db.snapshot().design;
            let mut txn = db.begin();
            for (into, from) in [(mac0, mac1), (mac1, mac0)] {
                let err = txn.merge_dp_regions(into, from).unwrap_err();
                let diag = Diagnostic::from(err);
                assert_eq!(diag.code(), Code::error("DB0019"));
                assert_eq!(diag.severity(), Severity::Error);
                let want = format!(
                    "{from} cannot be merged into {into}: their rows in the netlist lie in different modules"
                );
                assert_eq!(diag.message, want);
            }
            assert!(
                before.content_eq(txn.design()),
                "a refused merge changes nothing"
            );
            assert!(txn.design().dp_regions.is_alive(mac1));
            // A region without instances has no module and merges anywhere.
            txn.merge_dp_regions(mac0, empty).unwrap();
            let ch = txn.commit("merge");
            assert_eq!(ch.dirty.insts, Vec::<InstId>::new());
            assert_eq!(ch.dirty.dp_regions, vec![mac0, empty]);
        }

        #[test]
        fn undo_restores_dp_region_tags() {
            let mut db = Db::new();
            let [u0, u1, _] = three(&mut db);
            let mut t = db.begin();
            let r = t.add_dp_region("r");
            t.set_inst_dp_region(u0, Some(r)).unwrap();
            t.set_inst_dp_region(u1, Some(r)).unwrap();
            let _ = t.commit("tag");
            let before = db.snapshot().design;
            let mut t = db.begin();
            t.dissolve_dp_region(r).unwrap();
            let _ = t.commit("dissolve");
            assert_eq!(db.snapshot().design.insts.dp_region_of(u0), None);
            db.undo().unwrap();
            let d = db.snapshot().design;
            assert!(before.content_eq(&d));
            assert_eq!(d.insts.dp_region_of(u0), Some(r));
            assert_eq!(d.insts.dp_region_of(u1), Some(r));
            assert!(d.dp_regions.is_alive(r));
            assert_eq!(db.high_water().dp_regions, 1);
        }

        #[test]
        fn tags_survive_other_edits() {
            let mut db = Db::new();
            let [u0, ..] = three(&mut db);
            let mut t = db.begin();
            let r = t.add_dp_region("r");
            t.set_inst_dp_region(u0, Some(r)).unwrap();
            t.place(
                u0,
                craft_core::geom::Point { x: 3, y: 4 },
                craft_core::geom::Orient::N,
                crate::tables::PlaceStatus::Placed,
            )
            .unwrap();
            let p = t.add_pin(u0, "a").unwrap();
            t.connect(p, None).unwrap();
            let _ = t.commit("edits");
            assert_eq!(db.snapshot().design.insts.dp_region_of(u0), Some(r));
        }

        #[derive(Clone, Debug)]
        struct DpTags {
            tags: crate::Column<Option<DpRegionId>>,
        }
        impl DpTags {
            fn retag_all(&self, from: DpRegionId, to: Option<DpRegionId>) -> Option<Self> {
                let mut out = self.clone();
                let mut changed = false;
                for i in 0..self.tags.len() {
                    if *self.tags.get(i) == Some(from) {
                        out.tags.set(i, to);
                        changed = true;
                    }
                }
                changed.then_some(out)
            }
            fn tag_end(&self) -> u32 {
                self.tags
                    .iter()
                    .flatten()
                    .map(|r| r.raw() + 1)
                    .max()
                    .unwrap_or(0)
            }
            fn diff_units(&self, prev: &Self) -> Vec<u32> {
                self.tags
                    .changed_chunks(&prev.tags)
                    .into_iter()
                    .map(|c| crate::unit(0, c))
                    .collect()
            }
        }
        #[derive(Clone, Debug)]
        struct AlphaExt(DpTags);
        #[derive(Clone, Debug)]
        struct ZetaExt(DpTags);
        static ALPHA_DEF: crate::ext::ExtensionDef = crate::ext::ExtensionDef {
            name: "alpha",
            about: "alpha",
            sections: &[],
            load: |_| unreachable!(),
        };
        static ZETA_DEF: crate::ext::ExtensionDef = crate::ext::ExtensionDef {
            name: "zeta",
            about: "zeta",
            sections: &[],
            load: |_| unreachable!(),
        };
        impl crate::Extension for AlphaExt {
            fn def(&self) -> &'static crate::ext::ExtensionDef {
                &ALPHA_DEF
            }
            fn sections(
                &self,
            ) -> Result<Vec<crate::checkpoint::RawSection<'_>>, crate::checkpoint::CheckpointError>
            {
                Ok(Vec::new())
            }
            fn content_eq(&self, other: &dyn crate::Extension) -> bool {
                other
                    .downcast_ref::<AlphaExt>()
                    .is_some_and(|o| self.0.tags.iter().eq(o.0.tags.iter()))
            }
            fn retag(
                &self,
                from: DpRegionId,
                to: Option<DpRegionId>,
            ) -> Option<std::sync::Arc<dyn crate::Extension>> {
                self.0.retag_all(from, to).map(|t| {
                    std::sync::Arc::new(AlphaExt(t)) as std::sync::Arc<dyn crate::Extension>
                })
            }
            fn dp_region_modules(&self, _: DpRegionId) -> Vec<u32> {
                Vec::new()
            }
            fn dp_region_tag_end(&self) -> u32 {
                self.0.tag_end()
            }
            fn changed_units(&self, since: &dyn crate::Extension) -> Option<Vec<u32>> {
                Some(self.0.diff_units(&since.downcast_ref::<AlphaExt>()?.0))
            }
        }
        impl crate::Extension for ZetaExt {
            fn def(&self) -> &'static crate::ext::ExtensionDef {
                &ZETA_DEF
            }
            fn sections(
                &self,
            ) -> Result<Vec<crate::checkpoint::RawSection<'_>>, crate::checkpoint::CheckpointError>
            {
                Ok(Vec::new())
            }
            fn content_eq(&self, other: &dyn crate::Extension) -> bool {
                other
                    .downcast_ref::<ZetaExt>()
                    .is_some_and(|o| self.0.tags.iter().eq(o.0.tags.iter()))
            }
            fn retag(
                &self,
                from: DpRegionId,
                to: Option<DpRegionId>,
            ) -> Option<std::sync::Arc<dyn crate::Extension>> {
                self.0.retag_all(from, to).map(|t| {
                    std::sync::Arc::new(ZetaExt(t)) as std::sync::Arc<dyn crate::Extension>
                })
            }
            fn clear_dp_regions(
                &self,
                regions: &[DpRegionId],
            ) -> (Option<std::sync::Arc<dyn crate::Extension>>, Vec<bool>) {
                let lookup = crate::DpRegionLookup::new(regions);
                let mut hits = vec![false; regions.len()];
                let edits = lookup.scan_column(&self.0.tags, None, &mut hits);
                if edits.is_empty() {
                    return (None, hits);
                }
                let mut out = self.clone();
                out.0.tags.set_sorted(&edits);
                (
                    Some(std::sync::Arc::new(out) as std::sync::Arc<dyn crate::Extension>),
                    hits,
                )
            }
            fn dp_region_modules(&self, _: DpRegionId) -> Vec<u32> {
                Vec::new()
            }
            fn dp_region_tag_end(&self) -> u32 {
                self.0.tag_end()
            }
            fn changed_units(&self, since: &dyn crate::Extension) -> Option<Vec<u32>> {
                Some(self.0.diff_units(&since.downcast_ref::<ZetaExt>()?.0))
            }
        }

        #[test]
        fn dissolve_dp_regions_matches_single_dissolve_and_checks_before_mutating() {
            let mut db_single = Db::new();
            let [u0, u1, u2] = three(&mut db_single);
            let mut t = db_single.begin();
            let m = *t.design().insts.parent.get(u0.raw());
            let i3 = t.add_inst(crate::ROOT_SCOPE, "i3", m, M(m)).unwrap();
            let i4 = t.add_inst(crate::ROOT_SCOPE, "i4", m, M(m)).unwrap();
            let mut regs = Vec::new();
            for k in 0..12 {
                regs.push(t.add_dp_region(&format!("r{k}")));
            }
            t.set_inst_dp_region(u0, Some(regs[0])).unwrap();
            t.set_inst_dp_region(u1, Some(regs[2])).unwrap();
            t.set_inst_dp_region(u2, Some(regs[11])).unwrap();
            t.set_inst_dp_region(i3, Some(regs[5])).unwrap();
            t.set_inst_dp_region(i4, Some(regs[2])).unwrap();
            let mut alpha_tags = crate::Column::new();
            alpha_tags.push(Some(regs[2]));
            alpha_tags.push(Some(regs[10]));
            let mut zeta_tags = crate::Column::new();
            zeta_tags.push(Some(regs[0]));
            zeta_tags.push(Some(regs[6]));
            t.set_extension(std::sync::Arc::new(AlphaExt(DpTags { tags: alpha_tags })))
                .unwrap();
            t.set_extension(std::sync::Arc::new(ZetaExt(DpTags { tags: zeta_tags })))
                .unwrap();
            let _ = t.commit("setup");

            let mut db_batch = db_single.fork();
            let victim = vec![
                regs[11], regs[2], regs[0], regs[4], regs[7], regs[9], regs[1], regs[3], regs[6],
                regs[8],
            ];

            let mut ts = db_single.begin();
            let mut want_notes = Vec::new();
            for &r in &victim {
                want_notes.push(ts.dissolve_dp_region(r).unwrap());
            }
            let ch_single = ts.commit("dissolve");

            // Duplicate or dead region must error before touching any instance or region.
            let mut tb_bad = db_batch.begin();
            assert_eq!(
                tb_bad.dissolve_dp_regions(&[regs[0], regs[0]]).unwrap_err(),
                DbError::Dead(ObjRef::DpRegion(regs[0]))
            );
            assert!(tb_bad.design().dp_regions.is_alive(regs[0]));
            assert_eq!(tb_bad.design().insts.dp_region_of(u0), Some(regs[0]));
            drop(tb_bad);

            let mut tb = db_batch.begin();
            let got_notes = tb.dissolve_dp_regions(&victim).unwrap();
            let ch_batch = tb.commit("dissolve");

            let msgs = |ns: &[Diagnostic]| -> Vec<(String, String)> {
                ns.iter()
                    .map(|d| (d.code().as_str().to_owned(), d.message.clone()))
                    .collect()
            };
            assert_eq!(msgs(&got_notes), msgs(&want_notes));
            assert_eq!(ch_batch.dirty.insts, ch_single.dirty.insts);
            assert_eq!(ch_batch.dirty.dp_regions, ch_single.dirty.dp_regions);
            assert_eq!(ch_batch.dirty.extensions, ch_single.dirty.extensions);
            assert_eq!(ch_batch.dirty.ext_units, ch_single.dirty.ext_units);
            assert!(
                db_batch
                    .snapshot()
                    .design
                    .content_eq(&db_single.snapshot().design)
            );

            db_batch.undo().unwrap();
            assert!(db_batch.snapshot().design.dp_regions.is_alive(regs[2]));
            assert_eq!(
                db_batch.snapshot().design.insts.dp_region_of(u1),
                Some(regs[2])
            );
            assert_eq!(
                db_batch
                    .snapshot()
                    .design
                    .ext::<AlphaExt>(&ALPHA_DEF)
                    .unwrap()
                    .0
                    .tags
                    .get(0),
                &Some(regs[2])
            );

            db_batch.redo().unwrap();
            assert!(!db_batch.snapshot().design.dp_regions.is_alive(regs[2]));
            assert!(
                db_batch
                    .snapshot()
                    .design
                    .content_eq(&db_single.snapshot().design)
            );
        }
    }

    proptest! {
        #[test]
        fn dp_region_tags_name_live_regions(tail in arb_ops_cheap(60)) {
            let mut ops = vec![
                TestOp::Module(0),
                TestOp::Inst(0),
                TestOp::Inst(1),
                TestOp::Inst(2),
                TestOp::DpRegion(0),
                TestOp::DpRegion(1),
                TestOp::Commit,
            ];
            ops.extend(tail);
            for k in 1..=ops.len() {
                let mut db = Db::new();
                run(&mut db, &ops[..k]);
                let d = db.snapshot().design;
                for i in 0..d.insts.len() {
                    let id = InstId::new(i);
                    if let Some(r) = d.insts.dp_region_of(id).filter(|_| d.insts.is_alive(id)) {
                        prop_assert!(d.dp_regions.is_alive(r));
                    }
                }
                prop_assert!(db.high_water().dp_regions >= d.dp_regions.len());
            }
        }

        #[test]
        fn pins_of_matches_scan(tail in arb_ops_cheap(40)) {
            // A fixed start gives instances several pins in several commits.
            let mut ops = vec![
                TestOp::Module(0),
                TestOp::Inst(0),
                TestOp::Inst(1),
                TestOp::Commit,
                TestOp::Pin(0),
                TestOp::Pin(1),
                TestOp::Commit,
                TestOp::Pin(0),
                TestOp::Pin(0),
                TestOp::Pin(1),
                TestOp::Commit,
            ];
            ops.extend(tail);
            for k in 1..=ops.len() {
                let mut db = Db::new();
                run(&mut db, &ops[..k]);
                let d = db.snapshot().design;
                for i in 0..d.insts.len() {
                    let id = InstId::new(i);
                    if d.insts.is_alive(id) {
                        prop_assert_eq!(d.pins_of(id), scan(&d, id));
                    }
                }
            }
        }
    }

    #[test]
    #[allow(clippy::many_single_char_names, reason = "test code")]
    fn delete_nets_refuses_nets_in_use_and_deletes_the_rest_in_one_operation() {
        let mut db = Db::new();
        let mut t = db.begin();
        let top = t.add_module("top");
        let a = t.add_net(crate::ROOT_SCOPE, "a", top).unwrap();
        let b = t.add_net_bit(crate::ROOT_SCOPE, "b", Some(2), top).unwrap();
        let c = t.add_net(crate::ROOT_SCOPE, "c", top).unwrap();
        let u = t.add_inst(crate::ROOT_SCOPE, "u", top, M(top)).unwrap();
        let p = t.add_pin(u, "A").unwrap();
        t.connect(p, Some(a)).unwrap();
        let port = t.add_port(top, "x", Some(3), PortDir::Input).unwrap();
        t.connect_port(port, Some(b)).unwrap();
        let _ = t.commit("nets");
        let mut t = db.begin();
        let e = t.delete_nets(&[c, a]).unwrap_err();
        assert_eq!(
            e,
            DbError::NetInUse {
                net: a,
                net_name: "a".to_owned(),
                obj: ObjRef::Pin(p),
                on: "pin `u/A`".to_owned(),
            }
        );
        let e = t.delete_nets(&[b]).unwrap_err();
        assert_eq!(
            e,
            DbError::NetInUse {
                net: b,
                net_name: "b[2]".to_owned(),
                obj: ObjRef::Port(port),
                on: "port `x[3]`".to_owned(),
            }
        );
        assert_eq!(
            e.to_string(),
            "net `b[2]` is still connected to port `x[3]`"
        );
        assert!(t.design().nets.is_alive(c));
        // A pin of a dead instance does not hold a net.
        t.delete_inst(u).unwrap();
        t.delete_nets(&[c, a, c]).unwrap();
        assert!(!t.design().nets.is_alive(a) && !t.design().nets.is_alive(c));
        assert_eq!(
            t.delete_nets(&[a]).unwrap_err(),
            DbError::Dead(ObjRef::Net(a))
        );
        let ch = t.commit("del");
        assert!(ch.dirty.nets.contains(&a) && ch.dirty.nets.contains(&c));
        assert!(ch.dirty.topology && ch.dirty.names);
        assert!(matches!(
            db.history().last().unwrap().ops.last(),
            Some(Op::DeleteNets { nets }) if *nets == vec![a, c]
        ));
        db.undo().unwrap();
        assert!(db.snapshot().design.nets.is_alive(a));
    }

    #[test]
    fn delete_nets_refuses_a_net_with_routing() {
        use craft_core::geom::{Orient, Point, Rect};
        use craft_core::id::LayerId;
        let pt = |x, y| Point { x, y };
        let mut db = Db::new();
        let mut t = db.begin();
        let top = t.add_module("top");
        let a = t.add_net(crate::ROOT_SCOPE, "a", top).unwrap();
        let b = t.add_net(crate::ROOT_SCOPE, "b", top).unwrap();
        let (l0, l1, l2) = (LayerId::new(0), LayerId::new(1), LayerId::new(2));
        let seg = t
            .add_seg(crate::Seg::wire(a, l1, pt(0, 0), pt(0, 8), 2))
            .unwrap();
        let def = t
            .add_via_def(
                "v",
                l0,
                l1,
                l2,
                vec![crate::library::Shape::unmasked(
                    l1,
                    Rect::new(pt(-1, -1), pt(1, 1)),
                )],
                None,
            )
            .unwrap();
        let via = t
            .add_via(crate::Via {
                mask: craft_core::mask::ViaMask::NONE,
                net: b,
                via: crate::ViaRef::Design(def),
                at: pt(0, 8),
                orient: Orient::N,
                kind: crate::RouteKind::Regular,
                status: crate::RouteStatus::Routed,
                shape: crate::RouteShape::None,
            })
            .unwrap();
        let _ = t.commit("routed");
        let mut t = db.begin();
        assert_eq!(
            t.delete_nets(&[a, b]).unwrap_err(),
            DbError::NetRouted {
                net: a,
                obj: ObjRef::Seg(seg)
            }
        );
        assert_eq!(
            t.delete_nets(&[b]).unwrap_err(),
            DbError::NetRouted {
                net: b,
                obj: ObjRef::Via(via)
            }
        );
        assert!(t.design().nets.is_alive(a) && t.design().nets.is_alive(b));
        // Without the routing the nets go, and the design compacts.
        t.delete_seg(seg).unwrap();
        t.delete_via(via).unwrap();
        t.delete_nets(&[a, b]).unwrap();
        let _ = t.commit("del");
        db.compact().unwrap();
        assert_eq!(db.snapshot().design.nets.len(), 0);
    }

    /// Routing on a net of a deleted module would stay on a dead net, which a checkpoint and
    /// compaction refuse.
    #[test]
    fn delete_modules_refuses_a_module_with_a_routed_net() {
        use craft_core::geom::Point;
        use craft_core::id::LayerId;
        let pt = |x, y| Point { x, y };
        let mut db = Db::new();
        let mut t = db.begin();
        let top = t.add_module("top");
        let sub = t.add_module("sub");
        t.set_top(Some(top)).unwrap();
        let kept = t.add_net(crate::ROOT_SCOPE, "a", top).unwrap();
        let gone = t.add_net(crate::ROOT_SCOPE, "b", sub).unwrap();
        let wire = |n| crate::Seg::wire(n, LayerId::new(1), pt(0, 0), pt(0, 8), 2);
        let on_kept = t.add_seg(wire(kept)).unwrap();
        let on_gone = t.add_seg(wire(gone)).unwrap();
        let _ = t.commit("routed");
        let mut t = db.begin();
        assert_eq!(
            t.delete_modules(&[sub]).unwrap_err(),
            DbError::NetRouted {
                net: gone,
                obj: ObjRef::Seg(on_gone)
            }
        );
        assert!(t.design().modules.is_alive(sub) && t.design().nets.is_alive(gone));
        // Routing on a net that stays does not hold the module, and the design compacts.
        t.delete_seg(on_gone).unwrap();
        t.delete_modules(&[sub]).unwrap();
        assert!(t.design().segs.is_alive(on_kept));
        let _ = t.commit("del");
        db.compact().unwrap();
        assert_eq!(db.snapshot().design.nets.len(), 1);
    }
}
