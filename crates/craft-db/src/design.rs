//! The design: all tables and the name store.

use std::borrow::Cow;
use std::collections::BTreeMap;
use std::sync::Arc;

use craft_core::geom::Rect;
use craft_core::id::{
    InstId, IoPinId, LayerId, ModuleId, NameId, NetId, PinId, PortId, ScopeId, SegId,
};
use craft_core::names::NameLookup;

use crate::column::Column;
use crate::constraints::Constraints;
use crate::corners::Corner;
use crate::csr::Csr;
use crate::ext::{Extension, ExtensionDef};
use crate::libset::LibSet;
use crate::scenarios::ScenarioDef;
use crate::tables::{
    BlockageTable, BusTable, DpRegionTable, GroupTable, InstTable, IoPinTable, ModuleTable, NO_PIN,
    NetTable, PinTable, PortTable, RegionRectTable, RegionTable, RowTable, ScopeTable, SegTable,
    TrackTable,
};

/// Live route segments grouped by layer. See [`Design::segs_by_layer`].
///
/// With a library set loaded, every layer listed is a layer of the set. Without one, a layer
/// can be any number, which is why the layers are listed and not indexed.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SegsByLayer {
    /// The layers that have a live segment, ascending.
    pub layers: Vec<LayerId>,
    /// Row `i` holds the segments of `layers[i]`, in ID order.
    pub segs: Csr<SegId>,
}

impl SegsByLayer {
    /// The live segments on `layer`, in ID order. Empty when the layer has none.
    #[must_use]
    pub fn of(&self, layer: LayerId) -> &[SegId] {
        match self.layers.binary_search(&layer) {
            Ok(i) => self.segs.row(i),
            Err(_) => &[],
        }
    }
}

/// All design data. Cloning costs one `Arc` clone per column.
///
/// `Design` has no `PartialEq`: equal pointers and equal values are different
/// questions. Use [`Design::content_eq`] to compare values.
#[derive(Clone, Debug, Default)]
pub struct Design {
    /// Counts compactions; changes only in `Db::compact`.
    pub generation: u32,
    /// Name text, indexed by [`NameId`].
    pub names: Column<Arc<str>>,
    /// Modules.
    pub modules: ModuleTable,
    /// Instances.
    pub insts: InstTable,
    /// Nets.
    pub nets: NetTable,
    /// The scopes that instances and nets lie in: a forest, one tree for each module that has
    /// scopes inside it. See [`ScopeTable`].
    pub scopes: ScopeTable,
    /// Instance pins.
    pub pins: PinTable,
    /// Placement rows.
    pub rows: RowTable,
    /// Module ports.
    pub ports: PortTable,
    /// Declared bus ranges.
    pub buses: BusTable,
    /// The top module of the netlist, if one is set.
    pub top: Option<ModuleId>,
    /// The die area, if one is set.
    pub die: Option<Rect>,
    /// Track patterns.
    pub tracks: TrackTable,
    /// I/O pins.
    pub io_pins: IoPinTable,
    /// Placement and routing blockages.
    pub blockages: BlockageTable,
    /// Regions.
    pub regions: RegionTable,
    /// The rectangles of regions.
    pub region_rects: RegionRectTable,
    /// Groups of instances.
    pub groups: GroupTable,
    /// Datapath regions.
    pub dp_regions: DpRegionTable,
    /// Route segments.
    pub segs: SegTable,
    /// Via instances of the routing.
    pub vias: crate::route_tables::ViaTable,
    /// Design via definitions (DEF `VIAS`).
    pub via_defs: crate::route_tables::ViaDefTable,
    /// The gcell grid patterns (DEF `GCELLGRID`).
    pub gcell_grid: crate::route_tables::GcellGridTable,
    /// The library set the design uses, if one is loaded. See [`LibSet`].
    pub libs: Option<Arc<LibSet>>,
    /// The corners, in declaration order. Corner 0 is the library set `libs` (`set_libs` makes
    /// it); `Txn::add_corner` adds the others. Empty while no library set is loaded.
    pub corners: Vec<Corner>,
    /// The timing constraints, as typed commands. See [`Constraints`].
    pub constraints: Arc<Constraints>,
    /// The scenarios (a corner, a mode and the checks they cover) in declaration order. Empty
    /// means one implicit scenario: see [`crate::scenarios::effective`].
    pub scenarios: Vec<ScenarioDef>,
    /// The RC networks per RC corner, sorted by RC corner name. Empty when none are stored; a
    /// value has at least one net. See [`crate::parasitics`].
    pub parasitics: Vec<Arc<crate::parasitics::Parasitics>>,
    /// The values of extension sections, keyed by [`ExtensionDef::name`]. See
    /// [`Extension`].
    pub extensions: BTreeMap<&'static str, Arc<dyn Extension>>,
}

impl NameLookup for Design {
    fn name(&self, id: NameId) -> &str {
        crate::db::name_at(&self.names, id.raw())
    }
}

/// A table row given as a typed ID or as the raw `u32` of a loop over a table.
pub trait Row: Copy {
    /// The row.
    fn row(self) -> u32;
}

impl Row for u32 {
    fn row(self) -> u32 {
        self
    }
}

impl Row for &u32 {
    fn row(self) -> u32 {
        *self
    }
}

impl Row for &InstId {
    fn row(self) -> u32 {
        self.raw()
    }
}

impl Row for &NetId {
    fn row(self) -> u32 {
        self.raw()
    }
}

impl Row for InstId {
    fn row(self) -> u32 {
        self.raw()
    }
}

impl Row for NetId {
    fn row(self) -> u32 {
        self.raw()
    }
}

/// The names of instances and nets: the one way to read them. `inst_name` and `net_name` are the
/// flat name (the text a writer or a constraint query uses); `inst_local` and `net_local` are the
/// name the row stores, without the scope that holds it.
impl Design {
    /// The local name of instance `i`: the name inside its scope.
    ///
    /// # Panics
    /// Panics when `i` is not a row of the instance table.
    #[must_use]
    pub fn inst_local(&self, i: impl Row) -> &str {
        self.names.get(self.insts.name.get(i.row()).raw())
    }

    /// The flat name of instance `i`, borrowed when it is stored as one text.
    ///
    /// # Panics
    /// Panics when `i` is not a row of the instance table.
    #[must_use]
    pub fn inst_name(&self, i: impl Row) -> Cow<'_, str> {
        let i = i.row();
        self.flat(*self.insts.scope.get(i), self.inst_local(i))
    }

    /// The stored name of instance `i`, for a key or a comparison of two rows of one database.
    ///
    /// # Panics
    /// Panics when `i` is not a row of the instance table.
    #[must_use]
    pub fn inst_local_id(&self, i: impl Row) -> NameId {
        *self.insts.name.get(i.row())
    }

    /// The stored names of the instances through a reader that holds at most `keep` chunks
    /// ([`Column::cold`](crate::Column::cold)), for a pass over the table that keeps none of
    /// them.
    #[must_use]
    pub fn inst_local_ids(&self, keep: usize) -> crate::Cold<'_, NameId> {
        self.insts.name.cold(keep)
    }

    /// The stored name of net `n`, for a key or a comparison of two rows of one database.
    ///
    /// # Panics
    /// Panics when `n` is not a row of the net table.
    #[must_use]
    pub fn net_local_id(&self, n: impl Row) -> NameId {
        *self.nets.name.get(n.row())
    }

    /// The local name of net `n`: the name inside its scope.
    ///
    /// # Panics
    /// Panics when `n` is not a row of the net table.
    #[must_use]
    pub fn net_local(&self, n: impl Row) -> &str {
        self.names.get(self.nets.name.get(n.row()).raw())
    }

    /// The flat name of net `n`, borrowed when it is stored as one text.
    ///
    /// # Panics
    /// Panics when `n` is not a row of the net table.
    #[must_use]
    pub fn net_name(&self, n: impl Row) -> Cow<'_, str> {
        let n = n.row();
        self.flat(*self.nets.scope.get(n), self.net_local(n))
    }

    /// The flat name of an object that lies in `scope` and has the local name `local`: borrowed
    /// at the root, else the path of the scope and the name joined.
    fn flat<'a>(&'a self, scope: ScopeId, local: &'a str) -> Cow<'a, str> {
        match self.scopes.path_of(scope) {
            None => Cow::Borrowed(local),
            Some(p) => Cow::Owned(craft_core::hier_name::object(self.name(p), local)),
        }
    }
}

impl Design {
    /// An empty design.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// The value of the extension `def`, if the design has one and it is a `T`.
    #[must_use]
    pub fn ext<T: Extension>(&self, def: &ExtensionDef) -> Option<&T> {
        self.extensions.get(def.name)?.downcast_ref::<T>()
    }

    /// The live port rows of module `m`, in row order.
    #[must_use]
    pub fn module_ports(&self, m: ModuleId) -> Vec<u32> {
        (0..self.ports.len())
            .filter(|&p| *self.ports.module.get(p) == m && self.ports.is_alive(PortId::new(p)))
            .collect()
    }

    /// The names that a constraint file finds port row `p` by, see
    /// [`craft_core::names::port_bit_names`]. The timer and the SDC reader both use this.
    #[must_use]
    pub fn port_names(&self, p: u32) -> (String, Option<String>) {
        let name = self.names.get(self.ports.name.get(p).raw());
        craft_core::names::port_bit_names(name, self.ports.bit_of(PortId::new(p)))
    }

    /// Pins per net: pin IDs of live pins on live instances, in pin-ID order.
    ///
    /// Row `i` belongs to net `i`. Pins without a net are left out.
    #[must_use]
    pub fn net_pins(&self) -> Csr {
        Csr::from_pairs(self.nets.len() as usize, || {
            self.live_pins()
                .filter_map(|(p, _)| self.pins.net.get(p).map(|n| (n.index(), PinId::new(p))))
        })
    }

    /// Pins per instance: pin IDs of live pins on live instances, in pin-ID order.
    ///
    /// Row `i` belongs to instance `i`.
    #[must_use]
    pub fn inst_pins(&self) -> Csr {
        Csr::from_pairs(self.insts.len() as usize, || {
            self.live_pins()
                .map(|(p, inst)| (inst.index(), PinId::new(p)))
        })
    }

    /// The live pins of `inst` in ascending ID order.
    ///
    /// Walks the instance's pin list, so it costs time in the number of pins ever added
    /// to `inst`, not in the size of the pin table.
    ///
    /// The pin lists are derived. Only `Txn::add_pin` and `rebuild_pin_links` maintain
    /// them, so a design built by pushing to the tables directly must call
    /// `rebuild_pin_links` first.
    ///
    /// # Panics
    /// Panics when `inst` is out of range.
    #[must_use]
    pub fn pins_of(&self, inst: InstId) -> Vec<PinId> {
        let mut out = Vec::new();
        let mut p = *self.insts.last_pin.get(inst.raw());
        while p != NO_PIN {
            if *self.pins.alive.get(p) {
                out.push(PinId::new(p));
            }
            p = *self.pins.prev_in_inst.get(p);
        }
        out.reverse();
        out
    }

    /// The live I/O pins of `port` in ascending ID order.
    #[must_use]
    pub fn io_pins_of(&self, port: PortId) -> Vec<IoPinId> {
        let t = &self.io_pins;
        (0..t.len())
            .filter(|&i| *t.alive.get(i) && *t.port.get(i) == port)
            .map(IoPinId::new)
            .collect()
    }

    /// Live route segments per layer.
    ///
    /// Lists the distinct layers that have a live segment, ascending, and the segment IDs
    /// of each in ID order. The memory is bounded by the number of segments, not by the
    /// layer values. Derived on every call.
    #[must_use]
    pub fn segs_by_layer(&self) -> SegsByLayer {
        let t = &self.segs;
        let live = || (0..t.len()).filter(|&i| *t.alive.get(i));
        let mut layers: Vec<LayerId> = live().map(|i| *t.layer.get(i)).collect();
        layers.sort_unstable();
        layers.dedup();
        let segs = Csr::from_pairs(layers.len(), || {
            live().filter_map(|i| {
                let row = layers.binary_search(t.layer.get(i)).ok()?;
                Some((row, SegId::new(i)))
            })
        });
        SegsByLayer { layers, segs }
    }

    /// Recomputes `last_pin` and `prev_in_inst` from `pins.inst`, in pin-ID order.
    ///
    /// Only live pins are linked: a dead pin carries instance 0 as padding and must not
    /// enter the list of instance 0.
    pub(crate) fn rebuild_pin_links(&mut self) {
        let mut last = vec![NO_PIN; self.insts.len() as usize];
        let mut prev = Column::new();
        for k in 0..self.pins.alive.chunk_count() {
            let (alive, inst) = (self.pins.alive.cold_chunk(k), self.pins.inst.cold_chunk(k));
            for j in 0..alive.len() {
                if alive[j] {
                    let slot = &mut last[inst[j].index()];
                    prev.push(*slot);
                    *slot = Column::<bool>::row_of(k, j);
                } else {
                    prev.push(NO_PIN);
                }
            }
        }
        self.insts.last_pin = Column::new();
        for l in last {
            self.insts.last_pin.push(l);
        }
        self.pins.prev_in_inst = prev;
    }

    /// Live pins whose instance is live, as `(pin row, instance)` in pin-ID order.
    fn live_pins(&self) -> impl Iterator<Item = (u32, InstId)> + '_ {
        (0..self.pins.len()).filter_map(|p| {
            let inst = *self.pins.inst.get(p);
            (*self.pins.alive.get(p) && self.insts.is_alive(inst)).then_some((p, inst))
        })
    }

    /// Compares two designs by value.
    ///
    /// Tables are compared column by column. Library sets are equal when they have the
    /// same corner and the same digests; the paths do not count. Extensions are equal when
    /// both designs have the same ones and each pair is equal by [`Extension::content_eq`].
    /// Placement is compared for live instances
    /// only. Names are compared as text, and only for
    /// rows that are live, so the name stores may differ in length and order.
    /// `generation` is not compared.
    #[must_use]
    #[allow(clippy::too_many_lines, reason = "one line per column")]
    pub fn content_eq(&self, other: &Design) -> bool {
        let (a, b) = (self, other);
        let (am, bm) = (&a.modules, &b.modules);
        let (ai, bi) = (&a.insts, &b.insts);
        let (an, bn) = (&a.nets, &b.nets);
        let (ap, bp) = (&a.pins, &b.pins);
        let (ar, br) = (&a.rows, &b.rows);
        let (ao, bo) = (&a.ports, &b.ports);
        let (au, bu) = (&a.buses, &b.buses);
        let (asc, bsc) = (&a.scopes, &b.scopes);
        let (at, bt) = (&a.tracks, &b.tracks);
        let (ac, bc) = (&a.io_pins, &b.io_pins);
        let (ak, bk) = (&a.blockages, &b.blockages);
        let (ag, bg) = (&a.regions, &b.regions);
        let (ax, bx) = (&a.region_rects, &b.region_rects);
        let (aq, bq) = (&a.groups, &b.groups);
        let (ad, bd) = (&a.dp_regions, &b.dp_regions);
        let (asg, bsg) = (&a.segs, &b.segs);
        let (av, bv) = (&a.vias, &b.vias);
        let (avd, bvd) = (&a.via_defs, &b.via_defs);
        let (agc, bgc) = (&a.gcell_grid, &b.gcell_grid);
        self.extensions_eq(other)
            && col_eq(&am.alive, &bm.alive)
            && self.names_eq(other, &am.name, &bm.name, |i| *am.alive.get(i))
            && col_eq(&ai.alive, &bi.alive)
            && self.names_eq(other, &ai.name, &bi.name, |i| *ai.alive.get(i))
            && col_eq(&ai.parent, &bi.parent)
            && col_eq(&ai.master, &bi.master)
            && col_eq_live(&ai.x, &bi.x, &ai.alive)
            && col_eq_live(&ai.y, &bi.y, &ai.alive)
            && col_eq_live(&ai.orient, &bi.orient, &ai.alive)
            && col_eq_live(&ai.status, &bi.status, &ai.alive)
            && col_eq_live(&ai.group, &bi.group, &ai.alive)
            && col_eq_live(&ai.dp_region, &bi.dp_region, &ai.alive)
            && col_eq_live(&ai.origin, &bi.origin, &ai.alive)
            && col_eq_live(&ai.keep, &bi.keep, &ai.alive)
            && col_eq_live(&ai.scope, &bi.scope, &ai.alive)
            && col_eq(&an.alive, &bn.alive)
            && self.names_eq(other, &an.name, &bn.name, |i| *an.alive.get(i))
            && col_eq(&an.parent, &bn.parent)
            && col_eq_live(&an.bit, &bn.bit, &an.alive)
            && col_eq_live(&an.constant, &bn.constant, &an.alive)
            && col_eq_live(&an.scope, &bn.scope, &an.alive)
            && col_eq(&asc.parent, &bsc.parent)
            && col_eq(&asc.owner, &bsc.owner)
            && self.names_eq(other, &asc.name, &bsc.name, |_| true)
            && self.names_eq(other, &asc.path, &bsc.path, |_| true)
            && self.names_eq(other, &asc.module, &bsc.module, |_| true)
            && self.names_eq(other, &asc.def, &bsc.def, |_| true)
            && col_eq(&asc.state, &bsc.state)
            && col_eq(&asc.before_cells, &bsc.before_cells)
            && col_eq(&asc.seq, &bsc.seq)
            && col_eq(&ap.alive, &bp.alive)
            && col_eq_live(&ap.bit, &bp.bit, &ap.alive)
            && col_eq(&ap.inst, &bp.inst)
            && col_eq(&ap.net, &bp.net)
            && self.names_eq(other, &ap.port, &bp.port, |i| *ap.alive.get(i))
            && col_eq(&ar.alive, &br.alive)
            && self.names_eq(other, &ar.name, &br.name, |i| *ar.alive.get(i))
            && self.names_eq(other, &ar.site, &br.site, |i| *ar.alive.get(i))
            && col_eq_live(&ar.origin, &br.origin, &ar.alive)
            && col_eq_live(&ar.orient, &br.orient, &ar.alive)
            && col_eq_live(&ar.count, &br.count, &ar.alive)
            && col_eq_live(&ar.step, &br.step, &ar.alive)
            && col_eq(&at.alive, &bt.alive)
            && col_eq_live(&at.layer, &bt.layer, &at.alive)
            && col_eq_live(&at.dir, &bt.dir, &at.alive)
            && col_eq_live(&at.start, &bt.start, &at.alive)
            && col_eq_live(&at.count, &bt.count, &at.alive)
            && col_eq_live(&at.step, &bt.step, &at.alive)
            && col_eq_live(&at.mask, &bt.mask, &at.alive)
            && col_eq(&ac.alive, &bc.alive)
            && col_eq_live(&ac.port, &bc.port, &ac.alive)
            && col_eq_live(&ac.layer, &bc.layer, &ac.alive)
            && col_eq_live(&ac.shape, &bc.shape, &ac.alive)
            && col_eq_live(&ac.at, &bc.at, &ac.alive)
            && col_eq_live(&ac.orient, &bc.orient, &ac.alive)
            && col_eq_live(&ac.status, &bc.status, &ac.alive)
            && col_eq(&ak.alive, &bk.alive)
            && col_eq_live(&ak.kind, &bk.kind, &ak.alive)
            && col_eq_live(&ak.rect, &bk.rect, &ak.alive)
            && col_eq_live(&ak.max_density, &bk.max_density, &ak.alive)
            && col_eq_live(&ak.layer, &bk.layer, &ak.alive)
            && col_eq(&ag.alive, &bg.alive)
            && self.names_eq(other, &ag.name, &bg.name, |i| *ag.alive.get(i))
            && col_eq_live(&ag.kind, &bg.kind, &ag.alive)
            && col_eq(&ax.alive, &bx.alive)
            && col_eq_live(&ax.region, &bx.region, &ax.alive)
            && col_eq_live(&ax.rect, &bx.rect, &ax.alive)
            && col_eq(&aq.alive, &bq.alive)
            && self.names_eq(other, &aq.name, &bq.name, |i| *aq.alive.get(i))
            && col_eq_live(&aq.region, &bq.region, &aq.alive)
            && col_eq(&ad.alive, &bd.alive)
            && self.names_eq(other, &ad.name, &bd.name, |i| *ad.alive.get(i))
            && col_eq_live(&ad.record, &bd.record, &ad.alive)
            && col_eq_live(&ad.ports, &bd.ports, &ad.alive)
            && col_eq_live(&ad.addends, &bd.addends, &ad.alive)
            && col_eq(&asg.alive, &bsg.alive)
            && col_eq_live(&asg.net, &bsg.net, &asg.alive)
            && col_eq_live(&asg.layer, &bsg.layer, &asg.alive)
            && col_eq_live(&asg.a, &bsg.a, &asg.alive)
            && col_eq_live(&asg.b, &bsg.b, &asg.alive)
            && col_eq_live(&asg.width, &bsg.width, &asg.alive)
            && col_eq_live(&asg.ext_a, &bsg.ext_a, &asg.alive)
            && col_eq_live(&asg.ext_b, &bsg.ext_b, &asg.alive)
            && col_eq_live(&asg.kind, &bsg.kind, &asg.alive)
            && col_eq_live(&asg.status, &bsg.status, &asg.alive)
            && col_eq_live(&asg.shape, &bsg.shape, &asg.alive)
            && col_eq_live(&asg.form, &bsg.form, &asg.alive)
            && col_eq_live(&asg.mask, &bsg.mask, &asg.alive)
            && col_eq(&av.alive, &bv.alive)
            && col_eq_live(&av.net, &bv.net, &av.alive)
            && col_eq_live(&av.via, &bv.via, &av.alive)
            && col_eq_live(&av.at, &bv.at, &av.alive)
            && col_eq_live(&av.orient, &bv.orient, &av.alive)
            && col_eq_live(&av.kind, &bv.kind, &av.alive)
            && col_eq_live(&av.status, &bv.status, &av.alive)
            && col_eq_live(&av.shape, &bv.shape, &av.alive)
            && col_eq_live(&av.mask, &bv.mask, &av.alive)
            && col_eq(&avd.alive, &bvd.alive)
            && self.names_eq(other, &avd.name, &bvd.name, |i| *avd.alive.get(i))
            && col_eq_live(&avd.bottom, &bvd.bottom, &avd.alive)
            && col_eq_live(&avd.cut, &bvd.cut, &avd.alive)
            && col_eq_live(&avd.top, &bvd.top, &avd.alive)
            && col_eq_live(&avd.rects, &bvd.rects, &avd.alive)
            && col_eq_live(&avd.generated, &bvd.generated, &avd.alive)
            && self.via_params_eq(other)
            && col_eq(&agc.alive, &bgc.alive)
            && col_eq_live(&agc.axis, &bgc.axis, &agc.alive)
            && col_eq_live(&agc.start, &bgc.start, &agc.alive)
            && col_eq_live(&agc.count, &bgc.count, &agc.alive)
            && col_eq_live(&agc.step, &bgc.step, &agc.alive)
            && a.die == b.die
            && col_eq(&ao.alive, &bo.alive)
            && col_eq_live(&ao.module, &bo.module, &ao.alive)
            && self.names_eq(other, &ao.name, &bo.name, |i| *ao.alive.get(i))
            && col_eq_live(&ao.bit, &bo.bit, &ao.alive)
            && col_eq_live(&ao.dir, &bo.dir, &ao.alive)
            && col_eq_live(&ao.net, &bo.net, &ao.alive)
            && col_eq(&au.alive, &bu.alive)
            && col_eq_live(&au.module, &bu.module, &au.alive)
            && self.names_eq(other, &au.name, &bu.name, |i| *au.alive.get(i))
            && col_eq_live(&au.msb, &bu.msb, &au.alive)
            && col_eq_live(&au.lsb, &bu.lsb, &au.alive)
            && col_eq_live(&au.kind, &bu.kind, &au.alive)
            && a.top == b.top
            && a.libs == b.libs
            && a.corners == b.corners
            && a.constraints == b.constraints
            && a.scenarios == b.scenarios
            && a.parasitics == b.parasitics
    }

    fn extensions_eq(&self, other: &Design) -> bool {
        self.extensions.len() == other.extensions.len()
            && self
                .extensions
                .iter()
                .zip(&other.extensions)
                .all(|((ka, va), (kb, vb))| ka == kb && va.content_eq(&**vb))
    }

    /// Compares the parameters of live via definitions, with the rule and pattern names as
    /// text. The caller has already checked that the live flags of both sides are equal.
    fn via_params_eq(&self, other: &Design) -> bool {
        let (a, b) = (&self.via_defs.params, &other.via_defs.params);
        let alive = &self.via_defs.alive;
        let text = |d: &Design, n: Option<NameId>| n.map(|n| d.name(n).to_owned());
        a.len() == b.len()
            && (0..a.len()).all(|i| {
                if !*alive.get(i) {
                    return true;
                }
                let (x, y) = (a.get(i), b.get(i));
                let strip =
                    |p: &crate::route_tables::ViaDefParams| crate::route_tables::ViaDefParams {
                        rule: NameId::new(0),
                        pattern: None,
                        ..*p
                    };
                strip(x) == strip(y)
                    && text(self, Some(x.rule)) == text(other, Some(y.rule))
                    && text(self, x.pattern) == text(other, y.pattern)
            })
    }

    /// Compares two name columns as text for rows where `live` is true.
    ///
    /// The caller has already checked that the live flags of both sides are equal.
    fn names_eq(
        &self,
        other: &Design,
        a: &Column<NameId>,
        b: &Column<NameId>,
        live: impl Fn(u32) -> bool,
    ) -> bool {
        a.len() == b.len()
            && (0..a.len()).all(|i| !live(i) || self.name(*a.get(i)) == other.name(*b.get(i)))
    }
}

/// True when both columns have the same length and equal values.
fn col_eq<T: Clone + PartialEq>(a: &Column<T>, b: &Column<T>) -> bool {
    a.len() == b.len() && a.iter().zip(b.iter()).all(|(x, y)| x == y)
}

/// Like [`col_eq`], but only rows where `alive` is true. The caller has already checked
/// that the live flags of both sides are equal.
fn col_eq_live<T: Clone + PartialEq>(a: &Column<T>, b: &Column<T>, alive: &Column<bool>) -> bool {
    a.len() == b.len() && (0..a.len()).all(|i| !*alive.get(i) || a.get(i) == b.get(i))
}

#[cfg(test)]
mod tests {
    use super::*;
    use craft_core::mask::ViaMask;

    use crate::route_tables::{
        RouteKind, RouteShape, RouteStatus, Seg, SegForm, Via, ViaDef, ViaDefParams, ViaRef,
    };
    use crate::tables::TrackDir;
    use crate::tables::{BlockageKind, BusKind, MasterRef, PlaceStatus, PortDir, RegionKind};
    use craft_core::geom::{Orient, Point, Rect};
    use craft_core::id::{
        BlockageId, BusId, DpRegionId, GcellGridId, GroupId, InstId, IoPinId, LayerId, LibCellId,
        ModuleId, NetId, PinId, PortId, RegionId, RowId, ScopeId, SegId, TrackId, ViaDefId, ViaId,
    };

    fn intern(d: &mut Design, s: &str) -> NameId {
        NameId::new(d.names.push(Arc::from(s)))
    }

    /// Two instances, two nets, pins: i0.a->n0, i0.b->n1, i1.a->n0, i1.b->n0, i0.c unconnected.
    fn sample() -> Design {
        let mut d = Design::new();
        let top = intern(&mut d, "top");
        let top_mod = d.modules.push(top);
        let master = MasterRef::LibCell(LibCellId::new(0));
        let u0 = intern(&mut d, "u0");
        let u1 = intern(&mut d, "u1");
        let i0 = d.insts.push(ScopeId::ROOT, u0, top_mod, master);
        let i1 = d.insts.push(ScopeId::ROOT, u1, top_mod, master);
        let (n0n, n1n) = (intern(&mut d, "n0"), intern(&mut d, "n1"));
        let n0 = d.nets.push(ScopeId::ROOT, n0n, top_mod);
        let n1 = d.nets.push(ScopeId::ROOT, n1n, top_mod);
        let (pa, pb, pc) = (
            intern(&mut d, "a"),
            intern(&mut d, "b"),
            intern(&mut d, "c"),
        );
        d.pins.push(i0, pa, Some(n0));
        d.pins.push(i0, pb, Some(n1));
        d.pins.push(i1, pa, Some(n0));
        d.pins.push(i1, pb, Some(n0));
        d.pins.push(i0, pc, None);
        d.rebuild_pin_links();
        d
    }

    fn ids(v: &[u32]) -> Vec<craft_core::id::PinId> {
        v.iter().map(|&r| craft_core::id::PinId::new(r)).collect()
    }

    #[test]
    fn net_pins_csr() {
        let mut d = sample();
        let csr = d.net_pins();
        assert_eq!(csr.rows(), 2);
        assert_eq!(csr.row(0), ids(&[0, 2, 3]));
        assert_eq!(csr.row(1), ids(&[1]));
        d.insts.kill(craft_core::id::InstId::new(1));
        let csr = d.net_pins();
        assert_eq!(csr.row(0), ids(&[0]));
        assert_eq!(csr.row(1), ids(&[1]));
        d.pins.kill(craft_core::id::PinId::new(0));
        assert_eq!(d.net_pins().row(0), ids(&[]));
    }

    #[test]
    fn inst_pins_csr() {
        let mut d = sample();
        let csr = d.inst_pins();
        assert_eq!(csr.rows(), 2);
        assert_eq!(csr.row(0), ids(&[0, 1, 4]));
        assert_eq!(csr.row(1), ids(&[2, 3]));
        d.insts.kill(craft_core::id::InstId::new(0));
        let csr = d.inst_pins();
        assert_eq!(csr.row(0), ids(&[]));
        assert_eq!(csr.row(1), ids(&[2, 3]));
    }

    #[test]
    fn content_eq_ignores_sharing() {
        let d = sample();
        let mut c = d.clone();
        assert!(d.content_eq(&c));
        c.insts.x.set(0, 7);
        assert!(!d.content_eq(&c));
        c.insts.x.set(0, 0);
        assert!(d.content_eq(&c));
    }

    #[test]
    fn content_eq_ignores_placement_of_dead_rows() {
        let mut a = sample();
        a.insts.kill(craft_core::id::InstId::new(1));
        let mut b = a.clone();
        b.insts.x.set(1, 99);
        assert!(a.content_eq(&b));
        b.insts.x.set(0, 99);
        assert!(!a.content_eq(&b));
    }

    #[test]
    fn content_eq_compares_names_as_text() {
        let d = sample();
        let mut c = d.clone();
        c.names.push(Arc::from("unused"));
        assert!(d.content_eq(&c));
        let mut renamed = d.clone();
        renamed.names.set(1, Arc::from("renamed"));
        assert!(!d.content_eq(&renamed));
        // A dead row's name does not matter.
        let mut dead_a = d.clone();
        let mut dead_b = d.clone();
        dead_a.insts.kill(craft_core::id::InstId::new(1));
        dead_b.insts.kill(craft_core::id::InstId::new(1));
        dead_b.names.set(2, Arc::from("other"));
        assert!(dead_a.content_eq(&dead_b));
    }
    type Edit = Box<dyn Fn(&mut Design)>;

    /// The sample plus a placement row and a second module.
    fn full_sample() -> Design {
        let mut d = sample();
        let m = intern(&mut d, "sub");
        d.modules.push(m);
        let site = intern(&mut d, "core");
        let (port_name, bus_name) = (intern(&mut d, "pa"), intern(&mut d, "bw"));
        let row_name = intern(&mut d, "r0");
        d.rows.push(
            row_name,
            site,
            Point { x: 1, y: 2 },
            Orient::N,
            10,
            Point { x: 3, y: 0 },
        );
        let top = ModuleId::new(0);
        d.ports
            .push(top, port_name, Some(0), PortDir::Input, Some(NetId::new(0)));
        d.ports.push(top, port_name, None, PortDir::Output, None);
        d.buses.push(top, bus_name, 3, 0, BusKind::Port);
        d.top = Some(top);
        d.die = Some(Rect::new(Point { x: 0, y: 0 }, Point { x: 50, y: 60 }));
        d.tracks.push(LayerId::new(1), TrackDir::X, 5, 6, 7, None);
        let pin = d.io_pins.push(PortId::new(0));
        d.io_pins.layer.set(pin.raw(), 2);
        d.io_pins.shape.set(
            pin.raw(),
            Rect::new(Point { x: -1, y: -1 }, Point { x: 1, y: 1 }),
        );
        d.io_pins.at.set(pin.raw(), Point { x: 3, y: 4 });
        d.io_pins.orient.set(pin.raw(), Orient::E);
        d.io_pins.status.set(pin.raw(), PlaceStatus::Placed);
        let (region_name, group_name) = (intern(&mut d, "fence"), intern(&mut d, "grp"));
        let box0 = Rect::new(Point { x: 0, y: 0 }, Point { x: 8, y: 9 });
        d.blockages
            .push(BlockageKind::Routing, box0, 0.0, Some(LayerId::new(2)));
        let region = d.regions.push(region_name, RegionKind::Fence);
        d.region_rects.push(region, box0);
        let group = d.groups.push(group_name, Some(region));
        d.insts.group.set(0, group.raw());
        let dp_name = intern(&mut d, "mac_0");
        let dp = d.dp_regions.push(dp_name);
        d.insts.dp_region.set(0, Some(dp));
        d.segs.push(&Seg::wire(
            NetId::new(0),
            LayerId::new(1),
            Point { x: 1, y: 2 },
            Point { x: 1, y: 9 },
            3,
        ));
        let via_name = intern(&mut d, "v12");
        let rule = intern(&mut d, "rule12");
        let fixed = d.via_defs.push(&ViaDef {
            name: via_name,
            bottom: LayerId::new(1),
            cut: LayerId::new(2),
            top: LayerId::new(3),
            rects: Arc::from([crate::library::Shape {
                layer: LayerId::new(2),
                rect: box0,
                mask: None,
            }]),
            params: None,
        });
        d.via_defs.push(&ViaDef {
            name: via_name,
            bottom: LayerId::new(1),
            cut: LayerId::new(2),
            top: LayerId::new(3),
            rects: Arc::from([]),
            params: Some(ViaDefParams {
                rule,
                rows: 1,
                cols: 2,
                pattern: Some(rule),
                ..crate::route_tables::NO_PARAMS
            }),
        });
        d.vias.push(&Via {
            mask: craft_core::mask::ViaMask::NONE,
            net: NetId::new(0),
            via: ViaRef::Design(fixed),
            at: Point { x: 1, y: 9 },
            orient: Orient::N,
            kind: RouteKind::Regular,
            status: RouteStatus::Routed,
            shape: RouteShape::None,
        });
        d.gcell_grid.push(TrackDir::X, 0, 3, 10);
        let (seg_a, seg_b) = (intern(&mut d, "s0"), intern(&mut d, "s1"));
        let path_b = intern(&mut d, "s0/s1");
        let s1 = d.scopes.push(
            ScopeId::ROOT,
            seg_a,
            seg_a,
            ModuleId::new(0),
            crate::tables::NO_INFO,
        );
        d.scopes
            .push(s1, seg_b, path_b, ModuleId::new(0), crate::tables::NO_INFO);
        d
    }

    /// A library set of one library `path` with a digest made of `digest`.
    fn lib_set(corner: &str, path: &str, digest: u8) -> crate::libset::LibSet {
        use crate::libset::LoadedLib;
        use crate::libset::testlib::tiny;
        crate::libset::LibSet::from_libraries(
            corner,
            vec![LoadedLib {
                path: path.to_owned(),
                digest: [digest; 32],
                library: Arc::new(tiny("t", &["AND"], &["met1"])),
            }],
        )
        .unwrap()
    }

    #[test]
    fn content_eq_compares_library_corner_and_digests_not_paths() {
        let mut a = full_sample();
        a.libs = Some(Arc::new(lib_set("tt", "a.sclib", 1)));
        let with = |set| {
            let mut d = a.clone();
            d.libs = Some(Arc::new(set));
            d
        };
        assert!(a.content_eq(&with(lib_set("tt", "elsewhere/b.sclib", 1))));
        assert!(!a.content_eq(&with(lib_set("ss", "a.sclib", 1))));
        assert!(!a.content_eq(&with(lib_set("tt", "a.sclib", 2))));
    }

    /// Every edit changes one column of one table, so `content_eq` must see it.
    #[test]
    #[allow(clippy::too_many_lines, reason = "a table of cases")]
    fn content_eq_sees_every_column() {
        let edits: Vec<(&str, Edit)> = vec![
            (
                "modules.alive",
                Box::new(|d| d.modules.kill(ModuleId::new(1))),
            ),
            ("modules.name", Box::new(|d| d.names.set(0, Arc::from("x")))),
            ("insts.alive", Box::new(|d| d.insts.kill(InstId::new(1)))),
            ("insts.name", Box::new(|d| d.names.set(1, Arc::from("x")))),
            (
                "insts.parent",
                Box::new(|d| d.insts.parent.set(0, ModuleId::new(1))),
            ),
            (
                "insts.master",
                Box::new(|d| d.insts.master.set(0, MasterRef::Module(ModuleId::new(1)))),
            ),
            ("insts.x", Box::new(|d| d.insts.x.set(0, 5))),
            ("insts.y", Box::new(|d| d.insts.y.set(0, 5))),
            (
                "insts.orient",
                Box::new(|d| d.insts.orient.set(0, Orient::S)),
            ),
            (
                "insts.status",
                Box::new(|d| d.insts.status.set(0, PlaceStatus::Fixed)),
            ),
            ("nets.alive", Box::new(|d| d.nets.kill(NetId::new(1)))),
            ("nets.name", Box::new(|d| d.names.set(3, Arc::from("x")))),
            (
                "nets.parent",
                Box::new(|d| d.nets.parent.set(0, ModuleId::new(1))),
            ),
            ("pins.alive", Box::new(|d| d.pins.kill(PinId::new(1)))),
            (
                "pins.inst",
                Box::new(|d| d.pins.inst.set(0, InstId::new(1))),
            ),
            (
                "pins.net",
                Box::new(|d| d.pins.net.set(0, Some(NetId::new(1)))),
            ),
            ("pins.net none", Box::new(|d| d.pins.net.set(0, None))),
            ("pins.port", Box::new(|d| d.names.set(5, Arc::from("x")))),
            ("pins.bit", Box::new(|d| d.pins.bit.set(0, 2))),
            ("nets.bit", Box::new(|d| d.nets.bit.set(0, 3))),
            (
                "nets.constant",
                Box::new(|d| d.nets.constant.set(0, Some(true))),
            ),
            (
                "nets.constant false",
                Box::new(|d| d.nets.constant.set(0, Some(false))),
            ),
            ("ports.alive", Box::new(|d| d.ports.kill(PortId::new(1)))),
            (
                "ports.module",
                Box::new(|d| d.ports.module.set(0, ModuleId::new(1))),
            ),
            ("ports.name", Box::new(|d| d.names.set(10, Arc::from("x")))),
            ("ports.bit", Box::new(|d| d.ports.bit.set(0, 4))),
            ("ports.bit none", Box::new(|d| d.ports.bit.set(0, i32::MIN))),
            (
                "ports.dir",
                Box::new(|d| d.ports.dir.set(0, PortDir::Inout)),
            ),
            ("ports.net", Box::new(|d| d.ports.net.set(0, 1))),
            ("ports.net none", Box::new(|d| d.ports.net.set(0, u32::MAX))),
            (
                "ports.len",
                Box::new(|d| {
                    d.ports
                        .push(ModuleId::new(0), NameId::new(0), None, PortDir::Input, None);
                }),
            ),
            (
                "insts.scope",
                Box::new(|d| d.insts.scope.set(0, ScopeId::new(1))),
            ),
            (
                "nets.scope",
                Box::new(|d| d.nets.scope.set(0, ScopeId::new(2))),
            ),
            (
                "scopes.parent",
                Box::new(|d| d.scopes.parent.set(1, ScopeId::ROOT)),
            ),
            (
                "scopes.owner",
                Box::new(|d| d.scopes.owner.set(0, ModuleId::new(1))),
            ),
            (
                "scopes.name",
                Box::new(|d| {
                    let i = d.scopes.name.get(1).raw();
                    d.names.set(i, Arc::from("x"));
                }),
            ),
            (
                "scopes.path",
                Box::new(|d| {
                    let i = d.scopes.path.get(1).raw();
                    d.names.set(i, Arc::from("x"));
                }),
            ),
            (
                "scopes.module",
                Box::new(|d| {
                    let i = d.scopes.name.get(1).raw();
                    d.scopes.module.set(0, NameId::new(i));
                }),
            ),
            (
                "scopes.def",
                Box::new(|d| {
                    let i = d.scopes.name.get(1).raw();
                    d.scopes.def.set(0, NameId::new(i));
                }),
            ),
            (
                "scopes.state",
                Box::new(|d| {
                    d.scopes
                        .state
                        .set(0, craft_core::scope::ScopeState::Dissolved);
                }),
            ),
            (
                "scopes.before_cells",
                Box::new(|d| d.scopes.before_cells.set(1, 3)),
            ),
            ("scopes.seq", Box::new(|d| d.scopes.seq.set(1, 2))),
            (
                "scopes.len",
                Box::new(|d| {
                    d.scopes.push(
                        ScopeId::ROOT,
                        NameId::new(0),
                        NameId::new(0),
                        ModuleId::new(0),
                        crate::tables::NO_INFO,
                    );
                }),
            ),
            ("buses.alive", Box::new(|d| d.buses.kill(BusId::new(0)))),
            (
                "buses.module",
                Box::new(|d| d.buses.module.set(0, ModuleId::new(1))),
            ),
            ("buses.name", Box::new(|d| d.names.set(11, Arc::from("x")))),
            ("buses.msb", Box::new(|d| d.buses.msb.set(0, 7))),
            ("buses.lsb", Box::new(|d| d.buses.lsb.set(0, 1))),
            (
                "buses.kind",
                Box::new(|d| d.buses.kind.set(0, BusKind::Net)),
            ),
            ("design.top", Box::new(|d| d.top = Some(ModuleId::new(1)))),
            ("design.top none", Box::new(|d| d.top = None)),
            ("rows.site", Box::new(|d| d.names.set(9, Arc::from("x")))),
            ("rows.name", Box::new(|d| d.names.set(12, Arc::from("x")))),
            ("rows.alive", Box::new(|d| d.rows.kill(RowId::new(0)))),
            (
                "rows.origin",
                Box::new(|d| d.rows.origin.set(0, Point { x: 9, y: 2 })),
            ),
            (
                "rows.orient",
                Box::new(|d| d.rows.orient.set(0, Orient::FS)),
            ),
            ("rows.count", Box::new(|d| d.rows.count.set(0, 11))),
            (
                "rows.step",
                Box::new(|d| d.rows.step.set(0, Point { x: 4, y: 0 })),
            ),
            (
                "rows.len",
                Box::new(|d| {
                    d.rows.push(
                        NameId::new(0),
                        NameId::new(0),
                        Point { x: 0, y: 0 },
                        Orient::N,
                        1,
                        Point { x: 1, y: 0 },
                    );
                }),
            ),
            (
                "design.die",
                Box::new(|d| d.die = Some(Rect::new(Point { x: 0, y: 0 }, Point { x: 50, y: 61 }))),
            ),
            ("design.die none", Box::new(|d| d.die = None)),
            ("tracks.alive", Box::new(|d| d.tracks.kill(TrackId::new(0)))),
            (
                "tracks.layer",
                Box::new(|d| d.tracks.layer.set(0, LayerId::new(2))),
            ),
            ("tracks.dir", Box::new(|d| d.tracks.dir.set(0, TrackDir::Y))),
            ("tracks.start", Box::new(|d| d.tracks.start.set(0, 6))),
            ("tracks.count", Box::new(|d| d.tracks.count.set(0, 7))),
            ("tracks.step", Box::new(|d| d.tracks.step.set(0, 8))),
            (
                "tracks.mask",
                Box::new(|d| {
                    let mask = crate::tracks::TrackMask {
                        first: std::num::NonZeroU8::MIN,
                        same: false,
                    };
                    d.tracks.mask.set(0, Some(mask));
                }),
            ),
            (
                "tracks.len",
                Box::new(|d| {
                    d.tracks.push(LayerId::new(0), TrackDir::X, 0, 1, 1, None);
                }),
            ),
            (
                "iopins.alive",
                Box::new(|d| d.io_pins.kill(IoPinId::new(0))),
            ),
            (
                "iopins.port",
                Box::new(|d| d.io_pins.port.set(0, PortId::new(1))),
            ),
            ("iopins.layer", Box::new(|d| d.io_pins.layer.set(0, 3))),
            (
                "iopins.layer none",
                Box::new(|d| d.io_pins.layer.set(0, u32::MAX)),
            ),
            (
                "iopins.shape",
                Box::new(|d| {
                    d.io_pins
                        .shape
                        .set(0, Rect::new(Point { x: -1, y: -1 }, Point { x: 2, y: 1 }));
                }),
            ),
            (
                "iopins.at",
                Box::new(|d| d.io_pins.at.set(0, Point { x: 3, y: 5 })),
            ),
            (
                "iopins.orient",
                Box::new(|d| d.io_pins.orient.set(0, Orient::W)),
            ),
            (
                "iopins.status",
                Box::new(|d| d.io_pins.status.set(0, PlaceStatus::Fixed)),
            ),
            (
                "iopins.len",
                Box::new(|d| {
                    d.io_pins.push(PortId::new(0));
                }),
            ),
            ("insts.group", Box::new(|d| d.insts.group.set(0, 1))),
            (
                "insts.group none",
                Box::new(|d| d.insts.group.set(0, u32::MAX)),
            ),
            ("insts.group set", Box::new(|d| d.insts.group.set(1, 0))),
            (
                "insts.dp_region",
                Box::new(|d| d.insts.dp_region.set(0, Some(DpRegionId::new(1)))),
            ),
            (
                "insts.dp_region none",
                Box::new(|d| d.insts.dp_region.set(0, None)),
            ),
            (
                "insts.dp_region set",
                Box::new(|d| d.insts.dp_region.set(1, Some(DpRegionId::new(0)))),
            ),
            (
                "insts.origin",
                Box::new(|d| d.insts.origin.set(0, crate::InstOrigin::Repair)),
            ),
            ("insts.keep", Box::new(|d| d.insts.keep.set(0, true))),
            (
                "dp_regions.alive",
                Box::new(|d| d.dp_regions.kill(DpRegionId::new(0))),
            ),
            (
                "dp_regions.name",
                Box::new(|d| {
                    let n = d.dp_regions.name.get(0).raw();
                    d.names.set(n, Arc::from("x"));
                }),
            ),
            (
                "dp_regions.record",
                Box::new(|d| {
                    d.dp_regions.record.set(
                        0,
                        Some(crate::dp_region::ArithRecord {
                            kind: crate::dp_region::ArithKind::Add,
                            width: 4,
                            parent: None,
                            arch: 0,
                        }),
                    );
                }),
            ),
            (
                "dp_regions.addends",
                Box::new(|d| {
                    d.dp_regions
                        .addends
                        .set(0, Some(crate::dp_region::sample_fused()));
                }),
            ),
            (
                "dp_regions.ports",
                Box::new(|d| {
                    d.dp_regions.ports.set(
                        0,
                        Some(std::sync::Arc::from(vec![(
                            crate::dp_region::Role::Cin,
                            Some(NetId::new(0)),
                            false,
                        )])),
                    );
                }),
            ),
            (
                "dp_regions.len",
                Box::new(|d| {
                    d.dp_regions.push(NameId::new(0));
                }),
            ),
            (
                "blockages.alive",
                Box::new(|d| d.blockages.kill(BlockageId::new(0))),
            ),
            (
                "blockages.kind",
                Box::new(|d| d.blockages.kind.set(0, BlockageKind::Placement)),
            ),
            (
                "blockages.rect",
                Box::new(|d| {
                    d.blockages
                        .rect
                        .set(0, Rect::new(Point { x: 0, y: 0 }, Point { x: 8, y: 10 }));
                }),
            ),
            (
                "blockages.max_density",
                Box::new(|d| d.blockages.max_density.set(0, 12.5)),
            ),
            ("blockages.layer", Box::new(|d| d.blockages.layer.set(0, 3))),
            (
                "blockages.layer none",
                Box::new(|d| d.blockages.layer.set(0, u32::MAX)),
            ),
            (
                "blockages.len",
                Box::new(|d| {
                    d.blockages.push(
                        BlockageKind::Placement,
                        Rect::new(Point { x: 0, y: 0 }, Point { x: 1, y: 1 }),
                        0.0,
                        None,
                    );
                }),
            ),
            (
                "regions.alive",
                Box::new(|d| d.regions.kill(RegionId::new(0))),
            ),
            (
                "regions.name",
                Box::new(|d| d.names.set(13, Arc::from("x"))),
            ),
            (
                "regions.kind",
                Box::new(|d| d.regions.kind.set(0, RegionKind::Guide)),
            ),
            (
                "regions.len",
                Box::new(|d| {
                    d.regions.push(NameId::new(0), RegionKind::Plain);
                }),
            ),
            (
                "region_rects.alive",
                Box::new(|d| d.region_rects.alive.set(0, false)),
            ),
            (
                "region_rects.region",
                Box::new(|d| d.region_rects.region.set(0, RegionId::new(1))),
            ),
            (
                "region_rects.rect",
                Box::new(|d| {
                    d.region_rects
                        .rect
                        .set(0, Rect::new(Point { x: 1, y: 0 }, Point { x: 8, y: 9 }));
                }),
            ),
            (
                "region_rects.len",
                Box::new(|d| {
                    d.region_rects.push(
                        RegionId::new(0),
                        Rect::new(Point { x: 0, y: 0 }, Point { x: 1, y: 1 }),
                    );
                }),
            ),
            ("groups.alive", Box::new(|d| d.groups.kill(GroupId::new(0)))),
            ("groups.name", Box::new(|d| d.names.set(14, Arc::from("x")))),
            ("groups.region", Box::new(|d| d.groups.region.set(0, 1))),
            (
                "groups.region none",
                Box::new(|d| d.groups.region.set(0, u32::MAX)),
            ),
            (
                "groups.len",
                Box::new(|d| {
                    d.groups.push(NameId::new(0), None);
                }),
            ),
            ("segs.alive", Box::new(|d| d.segs.kill(SegId::new(0)))),
            ("segs.net", Box::new(|d| d.segs.net.set(0, NetId::new(1)))),
            (
                "segs.layer",
                Box::new(|d| d.segs.layer.set(0, LayerId::new(2))),
            ),
            (
                "constraints",
                Box::new(|d| {
                    d.constraints = Arc::new(Constraints {
                        files: vec!["a.sdc".to_owned()],
                        file_modes: vec!["default".to_owned()],
                        cmds: Vec::new(),
                    });
                }),
            ),
            (
                "libs",
                Box::new(|d| d.libs = Some(Arc::new(lib_set("tt", "a.sclib", 1)))),
            ),
            (
                "corners",
                Box::new(|d| {
                    let set = Arc::new(lib_set("tt", "a.sclib", 1));
                    d.libs = Some(Arc::clone(&set));
                    d.corners = vec![crate::corners::Corner::base(&set)];
                }),
            ),
            (
                "segs.a",
                Box::new(|d| d.segs.a.set(0, Point { x: 2, y: 2 })),
            ),
            (
                "segs.b",
                Box::new(|d| d.segs.b.set(0, Point { x: 1, y: 8 })),
            ),
            ("segs.width", Box::new(|d| d.segs.width.set(0, 4))),
            ("segs.ext_a", Box::new(|d| d.segs.ext_a.set(0, Some(0)))),
            ("segs.ext_b", Box::new(|d| d.segs.ext_b.set(0, Some(5)))),
            (
                "segs.kind",
                Box::new(|d| d.segs.kind.set(0, RouteKind::Special)),
            ),
            (
                "segs.status",
                Box::new(|d| d.segs.status.set(0, RouteStatus::Cover)),
            ),
            (
                "segs.shape",
                Box::new(|d| d.segs.shape.set(0, RouteShape::Stripe)),
            ),
            ("segs.form", Box::new(|d| d.segs.form.set(0, SegForm::Rect))),
            (
                "segs.mask",
                Box::new(|d| d.segs.mask.set(0, std::num::NonZeroU8::new(1))),
            ),
            (
                "segs.len",
                Box::new(|d| {
                    d.segs.push(&Seg::wire(
                        NetId::new(0),
                        LayerId::new(0),
                        Point { x: 0, y: 0 },
                        Point { x: 1, y: 0 },
                        1,
                    ));
                }),
            ),
            ("vias.alive", Box::new(|d| d.vias.kill(ViaId::new(0)))),
            ("vias.net", Box::new(|d| d.vias.net.set(0, NetId::new(1)))),
            ("vias.via", Box::new(|d| d.vias.via.set(0, ViaRef::Lib(0)))),
            (
                "vias.at",
                Box::new(|d| d.vias.at.set(0, Point { x: 0, y: 0 })),
            ),
            (
                "vias.orient",
                Box::new(|d| d.vias.orient.set(0, Orient::FS)),
            ),
            (
                "vias.kind",
                Box::new(|d| d.vias.kind.set(0, RouteKind::Special)),
            ),
            (
                "vias.status",
                Box::new(|d| d.vias.status.set(0, RouteStatus::Fixed)),
            ),
            (
                "vias.shape",
                Box::new(|d| d.vias.shape.set(0, RouteShape::DrcFill)),
            ),
            (
                "vias.mask",
                Box::new(|d| d.vias.mask.set(0, ViaMask::from_bits(0x100).unwrap())),
            ),
            (
                "via_defs.alive",
                Box::new(|d| d.via_defs.kill(ViaDefId::new(1))),
            ),
            (
                "via_defs.name",
                Box::new(|d| {
                    let n = intern(d, "other");
                    d.via_defs.name.set(0, n);
                }),
            ),
            (
                "via_defs.bottom",
                Box::new(|d| d.via_defs.bottom.set(0, LayerId::new(0))),
            ),
            (
                "via_defs.cut",
                Box::new(|d| d.via_defs.cut.set(0, LayerId::new(0))),
            ),
            (
                "via_defs.top",
                Box::new(|d| d.via_defs.top.set(0, LayerId::new(0))),
            ),
            (
                "via_defs.rects",
                Box::new(|d| d.via_defs.rects.set(0, Arc::from([]))),
            ),
            (
                "via_defs.rects.mask",
                Box::new(|d| {
                    let mut r = d.via_defs.rects.get(0).to_vec();
                    r[0].mask = Some(1);
                    d.via_defs.rects.set(0, Arc::from(r));
                }),
            ),
            (
                "via_defs.generated",
                Box::new(|d| d.via_defs.generated.set(0, true)),
            ),
            (
                "via_defs.params",
                Box::new(|d| {
                    let mut p = *d.via_defs.params.get(1);
                    p.cols = 3;
                    d.via_defs.params.set(1, p);
                }),
            ),
            (
                "via_defs.params.rule",
                Box::new(|d| {
                    let n = intern(d, "other_rule");
                    let mut p = *d.via_defs.params.get(1);
                    p.rule = n;
                    d.via_defs.params.set(1, p);
                }),
            ),
            (
                "via_defs.params.pattern",
                Box::new(|d| {
                    let mut p = *d.via_defs.params.get(1);
                    p.pattern = None;
                    d.via_defs.params.set(1, p);
                }),
            ),
            (
                "gcell_grid.alive",
                Box::new(|d| d.gcell_grid.kill(GcellGridId::new(0))),
            ),
            (
                "gcell_grid.axis",
                Box::new(|d| d.gcell_grid.axis.set(0, TrackDir::Y)),
            ),
            (
                "gcell_grid.start",
                Box::new(|d| d.gcell_grid.start.set(0, 1)),
            ),
            (
                "gcell_grid.count",
                Box::new(|d| d.gcell_grid.count.set(0, 4)),
            ),
            (
                "gcell_grid.step",
                Box::new(|d| d.gcell_grid.step.set(0, 11)),
            ),
        ];
        let base = full_sample();
        assert!(base.content_eq(&base.clone()));
        for (what, edit) in &edits {
            let mut d = base.clone();
            edit(&mut d);
            assert!(!base.content_eq(&d), "{what} change not seen");
            assert!(!d.content_eq(&base), "{what} change not seen (reversed)");
        }
    }

    #[test]
    fn content_eq_ignores_names_of_dead_rows_in_every_table() {
        let mut base = full_sample();
        base.modules.kill(ModuleId::new(1));
        base.nets.kill(NetId::new(1));
        base.pins.kill(PinId::new(4));
        let mut other = base.clone();
        // Point each dead row at a fresh name.
        let module_name = intern(&mut other, "m");
        let net_name = intern(&mut other, "n");
        let port_name = intern(&mut other, "p");
        other.modules.name.set(1, module_name);
        other.nets.name.set(1, net_name);
        other.pins.port.set(4, port_name);
        assert!(base.content_eq(&other));
        // The same edit on a live row is seen.
        let mut live_edit = base.clone();
        let live = intern(&mut live_edit, "live");
        live_edit.nets.name.set(0, live);
        assert!(!base.content_eq(&live_edit));
    }

    #[test]
    fn content_eq_equal_text_in_different_name_rows() {
        let base = full_sample();
        let mut dup_inst = base.clone();
        let dup = intern(&mut dup_inst, "u0");
        dup_inst.insts.name.set(0, dup);
        assert_ne!(base.insts.name.get(0), dup_inst.insts.name.get(0));
        assert!(base.content_eq(&dup_inst));
        let mut dup_net = base.clone();
        let dup = intern(&mut dup_net, "n0");
        dup_net.nets.name.set(0, dup);
        assert!(base.content_eq(&dup_net));
    }

    #[test]
    fn module_ports_and_their_bit_names() {
        let mut d = Design::new();
        let (top_name, other_name) = (intern(&mut d, "top"), intern(&mut d, "other"));
        let top = d.modules.push(top_name);
        let other = d.modules.push(other_name);
        let add = |d: &mut Design, m: ModuleId, name: &str, bit: Option<i32>, alive: bool| {
            let n = intern(d, name);
            let id = d.ports.push(m, n, bit, PortDir::Input, None);
            if !alive {
                d.ports.kill(id);
            }
            id.raw()
        };
        let clk = add(&mut d, top, "clk", None, true);
        let v0 = add(&mut d, top, "v", Some(0), true);
        let v1 = add(&mut d, top, "v", Some(1), true);
        let gone = add(&mut d, top, "gone", None, false);
        let foreign = add(&mut d, other, "o", None, true);
        assert_eq!(d.module_ports(top), [clk, v0, v1]);
        assert_eq!(d.module_ports(other), [foreign]);
        assert_eq!(d.port_names(clk), ("clk".to_owned(), None));
        assert_eq!(d.port_names(v1), ("v[1]".to_owned(), Some("v".to_owned())));
        assert!(!d.module_ports(top).contains(&gone));
    }
}
