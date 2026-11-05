//! The timing source of a design in the database.
//!
//! The hierarchy is flattened from `design.top`. A leaf instance is an instance of a library
//! cell, anywhere below the top. A module must have one instance (`design.uniquify` makes it so;
//! owner ruling of 2026-10-27), so the flat name of an object is the path of instance names
//! joined with `/`, then the object name (see `names-and-buses`). The nets on the two sides of a
//! module boundary are joined by [`sc_db::hier`], the same walk placement uses; the joined net
//! has the ID and so the name of its lowest-numbered member, which makes the choice independent
//! of the order the instances are read in.
//!
//! Source pins are numbered as the database numbers them: a leaf pin is its `PinId`, and a port
//! of the top module is the number of pin rows plus its `PortId`. A pin row that is dead, or
//! belongs to an instance that is dead or not below the top, is not a pin of the source.
//! A bidirectional cell pin or top port (`inout`) drives its net only when no cell output and no
//! input port is on it; then the one with the lowest ID drives and the others are sinks. When
//! such a driver is on the net, every `inout` pin is a sink. Two drivers of the first kind are
//! `TIM0104`; a model of tri-state buses is #198.

use std::collections::HashMap;
use std::sync::{Arc, OnceLock};

use sc_api::diag::Diagnostic;
use sc_core::geom::{Dbu, Point, centre2, oriented2};
use sc_core::id::{InstId, LibCellId, NetId, PortId};
use sc_db::hier::{HierarchyStorage, UnboundedStorage};
use sc_db::library::{Master, PinDirection, SeqKind};
use sc_db::{Design, MasterRef, PlaceStatus, PlacementOverlay, PortDir, Snapshot};
use sc_io::glob::Pattern;
use sc_kernel::Job;

use super::build::{Allocation, BuildFailure, FlatNetlist};
use super::{
    GraphInput, Names, ObjKinds, ObjRef, ObjectIndex, PinKind, QueryKind, SrcPin, SrcPinRec,
    TimingSource,
};
use crate::build::checkpoint;
use crate::codes::{INVARIANT, LOOKUP_BUDGET, OVERLAY_STALE, PIN_NOT_IN_CELL};
use crate::delay::PackedLib;

const NONE: u32 = u32::MAX;

/// The kinds of object a netlist answers.
const KINDS: ObjKinds = ObjKinds::none()
    .with(QueryKind::Port)
    .with(QueryKind::Pin)
    .with(QueryKind::Cell)
    .with(QueryKind::Net)
    .with(QueryKind::Register);

/// A flattened design as a [`TimingSource`].
pub struct NetlistSource {
    d: Design,
    /// Hierarchy and numbering built by the common borrowed materializer.
    pub(super) flat: FlatNetlist,
    /// Exact names by kind, built on the first literal lookup.
    literal: [OnceLock<HashMap<String, Vec<ObjRef>>>; 5],
    /// The live design nets of each flat net, ascending, built on the first use.
    members: OnceLock<Vec<Vec<u32>>>,
    /// Pin locations that stand in for the design's own placement and I/O pins (a trial
    /// placement). `None` for a committed design.
    overlay: Option<Arc<PlacementOverlay>>,
}

/// The first placed I/O pin of each port, or `NONE`; indexed by port.
fn port_io(d: &Design) -> Vec<u32> {
    match port_io_checked(
        d,
        |_| Ok::<(), std::convert::Infallible>(()),
        &UnboundedStorage,
    ) {
        Ok(pins) => pins,
        Err(never) => match never {},
    }
}

pub(super) fn port_io_checked<E>(
    d: &Design,
    mut check: impl FnMut(&'static str) -> Result<(), E>,
    storage: &impl HierarchyStorage<E>,
) -> Result<Vec<u32>, E> {
    check("source.io.entry")?;
    let mut port_io = storage.vector(d.ports.len() as usize, "source.port_io")?;
    for _ in 0..d.ports.len() {
        storage.room(
            port_io.len(),
            1,
            (d.ports.len() as usize).min(port_io.capacity()),
            "source.port_io",
        )?;
        port_io.push(NONE);
    }
    for p in 0..d.io_pins.len() {
        check("source.io")?;
        if *d.io_pins.alive.get(p) && *d.io_pins.status.get(p) != PlaceStatus::Unplaced {
            let slot = &mut port_io[d.io_pins.port.get(p).index()];
            if *slot == NONE {
                *slot = p;
            }
        }
    }
    Ok(port_io)
}

fn count(n: usize) -> u32 {
    u32::try_from(n).unwrap_or(NONE)
}

impl NetlistSource {
    /// Flattens the design of `snap`.
    ///
    /// # Errors
    /// `TIM0102` when the design has no top module. `TIM0101` when a module has more than one
    /// instance (or an instance inside it): the message names the first such instance and the
    /// module and tells to run `design.uniquify`.
    pub fn new(snap: &Snapshot) -> Result<NetlistSource, Diagnostic> {
        Self::new_checked(snap, None)
    }

    /// Flattens a design with cancellation checks within hierarchy and row traversals.
    /// Copies, map growth and allocations are checked at their boundaries.
    ///
    /// # Errors
    /// The errors of [`Self::new`], or `KRN0003` when cancelled.
    pub fn new_with_job(snap: &Snapshot, job: &Job) -> Result<NetlistSource, Diagnostic> {
        Self::new_checked(snap, Some(job))
    }

    fn new_checked(snap: &Snapshot, job: Option<&Job>) -> Result<NetlistSource, Diagnostic> {
        checkpoint(job, "source.entry")?;
        let d = snap.design.clone();
        checkpoint(job, "source.clone.after")?;
        let flat =
            FlatNetlist::build(&d, job, &Allocation { bounds: None }).map_err(|e| match e {
                BuildFailure::Diagnostic(d) => d,
                BuildFailure::Storage(_) => unreachable!("ordinary storage cannot refuse"),
            })?;
        Ok(NetlistSource {
            d,
            flat,
            literal: Default::default(),
            members: OnceLock::new(),
            overlay: None,
        })
    }

    /// As [`Self::new_with_job`], with pin locations from `overlay` in place of the placement
    /// and the I/O pins of the design: an instance without an overlay place has no location,
    /// and a port without an overlay pin has none. Nothing of the design changes and it needs
    /// no `placed` fact. The overlay is not part of the incremental update: a timer on this
    /// source is built again after the design changes, never synced.
    ///
    /// # Errors
    /// `TIM0411` when the overlay was made for another generation of the design; the errors of
    /// [`Self::new_with_job`]. Slots beyond the design are allowed: an undo removes instances
    /// and IDs are not reused, so a place for a dead instance stays and no pin reads it.
    pub fn with_overlay(
        snap: &Snapshot,
        overlay: Arc<PlacementOverlay>,
        job: &Job,
    ) -> Result<NetlistSource, Diagnostic> {
        let d = &snap.design;
        if overlay.generation() != d.generation {
            return Err(Diagnostic::new(
                OVERLAY_STALE,
                format!(
                    "the overlay was made for generation {}; the design is at generation {}",
                    overlay.generation(),
                    d.generation
                ),
            ));
        }
        let mut src = Self::new_checked(snap, Some(job))?;
        src.overlay = Some(overlay);
        Ok(src)
    }

    /// Flatten an owned design through the checked storage builder.
    /// # Errors
    /// The errors of [`Self::new`].
    pub fn from_design(d: Design) -> Result<NetlistSource, Diagnostic> {
        let flat =
            FlatNetlist::build(&d, None, &Allocation { bounds: None }).map_err(|e| match e {
                BuildFailure::Diagnostic(d) => d,
                BuildFailure::Storage(_) => unreachable!("ordinary storage cannot refuse"),
            })?;
        Ok(Self {
            d,
            flat,
            literal: Default::default(),
            members: OnceLock::new(),
            overlay: None,
        })
    }

    /// The design the source reads.
    pub(crate) fn design(&self) -> &Design {
        &self.d
    }

    /// Where pin `pin` (its position in the master) of a cell of master `master` is when the
    /// cell sits at `at`, the lower-left corner of its bounding box (as `Txn::place` takes
    /// it), with orientation `orient`: the pin location of a placed instance.
    pub(crate) fn point_in(
        master: &Master,
        pin: usize,
        at: Point,
        orient: sc_core::geom::Orient,
    ) -> Option<Point> {
        let mp = master.pins.get(pin)?;
        let c2 = centre2(mp.shapes.iter().map(|s| s.rect))?;
        let off = oriented2(c2, [master.size.x, master.size.y], orient);
        Self::shifted(at, off)
    }

    /// Gives instance `inst` the master `m` in the design the source reads and returns the
    /// master it had. The pins keep their places in the source (only the locations of the
    /// pins follow the new cell): a scratch change for the cone of a move, which puts the old
    /// master back.
    pub(crate) fn swap_master(&mut self, inst: InstId, m: MasterRef) -> MasterRef {
        let old = *self.d.insts.master.get(inst.raw());
        self.d.insts.master.set(inst.raw(), m);
        old
    }

    /// The location of `pin` from the overlay: the I/O pin of its port, or the master pin of
    /// its cell at the overlay place and orientation.
    fn overlay_location(&self, ov: &PlacementOverlay, pin: SrcPin) -> Option<Point> {
        let d = &self.d;
        if pin.0 >= self.flat.pin_base {
            let p = ov.io_pin(PortId::new(pin.0 - self.flat.pin_base))?;
            let c2 = centre2(std::iter::once(p.shape))?;
            return Self::shifted(p.at, oriented2(c2, [0, 0], p.orient));
        }
        let cell = self.leaf_pin(pin.0)?;
        let inst = self.flat.cell_inst[cell as usize];
        let place = ov.inst_place(InstId::new(inst))?;
        let (_, master) = self.master_of(inst)?;
        let name = d.names.get(d.pins.port.get(pin.0).raw());
        let ix = master.pins.iter().position(|mp| mp.name == **name)?;
        Self::point_in(master, ix, place.at, place.orient)
    }

    /// The live design nets of each flat net, ascending, built on the first use.
    fn members_table(&self) -> &Vec<Vec<u32>> {
        self.members.get_or_init(|| {
            let mut m = vec![Vec::new(); self.flat.net_root.len()];
            for d in 0..self.d.nets.len() {
                let f = self.flat.flat_net[d as usize];
                if f != NONE {
                    m[f as usize].push(d);
                }
            }
            m
        })
    }

    /// The design nets (raw IDs) that join in flat net `n`, ascending.
    pub(crate) fn members_of(&self, n: u32) -> &[u32] {
        self.members_table()
            .get(n as usize)
            .map_or(&[], Vec::as_slice)
    }

    /// The flat net of design net `n`, which is its index in [`GraphInput::nets`].
    pub(crate) fn flat_net_of(&self, n: NetId) -> Option<u32> {
        self.flat
            .flat_net
            .get(n.index())
            .copied()
            .filter(|&f| f != NONE)
    }

    /// The flat net source pin `pin` is on, from the design: a leaf pin's net or a top port's.
    pub(crate) fn net_of(&self, pin: SrcPin) -> Option<u32> {
        let n = if pin.0 >= self.flat.pin_base {
            self.d
                .ports
                .net_of(PortId::new(pin.0 - self.flat.pin_base))?
        } else {
            (*self.d.pins.net.get(pin.0))?
        };
        self.flat_net_of(n)
    }

    /// Reads the design of `snap` in place of the one the source was made from. The caller
    /// has checked that the two have the same flat netlist (`incr::dirty::classify`): only
    /// positions, I/O pins, masters of one shape and route segments differ, so the flat
    /// numbering and the name caches stay.
    ///
    /// The first placed I/O pin of each port is read again only when `io_changed` (the
    /// change set marks the floorplan): the other changes leave the I/O pins as they are.
    pub(crate) fn refresh(&mut self, snap: &Snapshot, io_changed: bool) {
        self.d = snap.design.clone();
        if io_changed {
            self.flat.port_io = port_io(&self.d);
        }
    }

    /// Reads the design of `snap` after a topology edit that the caller has classified
    /// (`incr::dirty::Topo`): the instances `added` (leaf cells of the top module, new or
    /// alive again) and `removed` (dead, or with their rows taken away by an undo), the nets
    /// `nets_added` and the nets `nets_removed` whose rows an undo took away. A removed cell
    /// keeps its index, which no query finds, until its row goes; a cell alive again takes its
    /// index back; a new cell or net takes the next index; so the order of indices is the
    /// order of a fresh source. The ports keep their order; their IDs follow the number of
    /// pin rows. `false` when the indices cannot keep that order (a cell alive again that had
    /// no index, a row taken away that is not the last), and the caller builds again.
    ///
    /// The caches follow the rows the edit touches, not the design: the exact names by kind
    /// and the design nets of each flat net, where they were made, lose the names of the
    /// objects that go and gain those of the objects that come. The first placed I/O pin of
    /// each port is read again only when `io_changed`.
    pub(crate) fn patch(
        &mut self,
        snap: &Snapshot,
        edit: (&[InstId], &[InstId], &[NetId], &[NetId]),
        io_changed: bool,
    ) -> bool {
        let (added, removed, nets_added, nets_removed) = edit;
        // The names that go, read before the rows go.
        let mut gone: Vec<(QueryKind, ObjRef, String)> =
            removed.iter().flat_map(|&i| self.edit_objects(i)).collect();
        for &n in nets_removed {
            if let Some((o, names)) = self.edit_net(n) {
                gone.extend(names.into_iter().map(|x| (QueryKind::Net, o, x)));
            }
        }
        self.d = snap.design.clone();
        let (ni, nn) = (self.d.insts.len(), self.d.nets.len());
        for &i in removed {
            if let Some(c) = self.flat.inst_cell.get_mut(i.index()) {
                *c = NONE;
            }
        }
        // Rows taken away: the last cells and nets.
        while self.flat.cell_inst.last().is_some_and(|&i| i >= ni) {
            self.flat.cell_inst.pop();
        }
        self.flat.inst_cell.resize(ni as usize, NONE);
        for &i in added {
            if self.flat.cell_inst.last().is_none_or(|&l| i.raw() > l) {
                self.flat.inst_cell[i.index()] = count(self.flat.cell_inst.len());
                self.flat.cell_inst.push(i.raw());
            } else if let Ok(c) = self.flat.cell_inst.binary_search(&i.raw()) {
                self.flat.inst_cell[i.index()] = count(c);
            } else {
                return false;
            }
        }
        // The last nets go first.
        for &n in nets_removed.iter().rev() {
            if self.flat.net_root.last() != Some(&n.raw()) {
                return false;
            }
            self.flat.net_root.pop();
        }
        self.flat.flat_net.resize(nn as usize, NONE);
        for &n in nets_added {
            if self.flat.net_root.last().is_some_and(|&l| n.raw() <= l) {
                return false;
            }
            self.flat.flat_net[n.index()] = count(self.flat.net_root.len());
            self.flat.net_root.push(n.raw());
        }
        let moved_ports = self.flat.pin_base != self.d.pins.len();
        self.flat.pin_base = self.d.pins.len();
        if moved_ports {
            // A port is named by the number of pin rows plus its ID: its objects moved.
            self.literal[QueryKind::Port as usize] = OnceLock::new();
        }
        if io_changed {
            self.flat.port_io = port_io(&self.d);
        }
        // The caches: members first (the names of an added net read them).
        let flat_nets = self.flat.net_root.len();
        if let Some(m) = self.members.get_mut() {
            m.truncate(flat_nets);
            for &n in nets_added {
                if self.flat.flat_net.get(n.index()).copied().unwrap_or(NONE) as usize == m.len() {
                    m.push(vec![n.raw()]);
                }
            }
        }
        let mut come: Vec<(QueryKind, ObjRef, String)> =
            added.iter().flat_map(|&i| self.edit_objects(i)).collect();
        for &n in nets_added {
            if let Some((o, names)) = self.edit_net(n) {
                come.extend(names.into_iter().map(|x| (QueryKind::Net, o, x)));
            }
        }
        for (kind, o, name) in gone {
            if let Some(map) = self.literal[kind as usize].get_mut()
                && let Some(v) = map.get_mut(&name)
            {
                v.retain(|x| *x != o);
                if v.is_empty() {
                    map.remove(&name);
                }
            }
        }
        for (kind, o, name) in come {
            if let Some(map) = self.literal[kind as usize].get_mut() {
                map.entry(name).or_default().push(o);
            }
        }
        true
    }

    /// The objects instance `i` stands for in the design the source holds, with the name a
    /// lookup finds each by: its cell and its pins. Empty for an instance the source has no
    /// cell for.
    pub(crate) fn edit_objects(&self, i: InstId) -> Vec<(QueryKind, ObjRef, String)> {
        let cell = self.flat.inst_cell.get(i.index()).copied().unwrap_or(NONE);
        if cell == NONE {
            return Vec::new();
        }
        let mut out = vec![(QueryKind::Cell, ObjRef::Cell(cell), self.inst_name(i.raw()))];
        // `all_registers` finds registers by their cell name.
        if self.is_register(cell) {
            out.push((
                QueryKind::Register,
                ObjRef::Cell(cell),
                self.inst_name(i.raw()),
            ));
        }
        for p in self.d.pins_of(i) {
            let pin = SrcPin(p.raw());
            if self.leaf_pin(p.raw()).is_some() {
                out.push((QueryKind::Pin, ObjRef::Pin(pin), self.pin_name(pin)));
            }
        }
        out
    }

    /// The flat net of design net `n`, with the names a lookup finds it by.
    pub(crate) fn edit_net(&self, n: NetId) -> Option<(ObjRef, Vec<String>)> {
        let f = self.flat_net_of(n)?;
        // Without the table of members (not made yet) a net an edit adds or takes away has
        // its own name only: it is the last flat net, so nothing joins into it.
        let names = if self.members.get().is_some() {
            self.all_names(ObjRef::Net(f))
        } else {
            vec![Names::net(self, n.raw())]
        };
        Some((ObjRef::Net(f), names))
    }

    /// The number of flat nets.
    pub(crate) fn net_count(&self) -> usize {
        self.flat.net_root.len()
    }

    /// The ID of the first top port: the number of pin rows.
    pub(crate) fn pin_base(&self) -> u32 {
        self.flat.pin_base
    }

    /// Whether cell `c` is an instance of the design: a topology edit may have removed it.
    fn cell_alive(&self, c: u32) -> bool {
        self.flat
            .cell_inst
            .get(c as usize)
            .is_some_and(|&i| self.flat.inst_cell[i as usize] == c)
    }

    /// The record of leaf pin row `p` as [`TimingSource::input`] makes it, or `None` when it
    /// is not a pin of the source.
    ///
    /// # Errors
    /// `TIM0106` for a pin that is not a pin of its cell, or an internal one.
    pub(crate) fn pin_rec(&self, p: u32) -> Result<Option<SrcPinRec>, Diagnostic> {
        let Some(cell) = self.leaf_pin(p) else {
            return Ok(None);
        };
        let inst = self.flat.cell_inst[cell as usize];
        let Some((_, master)) = self.master_of(inst) else {
            return Ok(None);
        };
        let d = &self.d;
        let port = d.names.get(d.pins.port.get(p).raw());
        let bad = |why: &str| {
            Diagnostic::new(
                PIN_NOT_IN_CELL,
                format!(
                    "pin `{}/{port}` {why} of cell `{}`",
                    self.inst_name(inst),
                    master.name
                ),
            )
        };
        let (lib_pin, dir) = master
            .pins
            .iter()
            .enumerate()
            .find(|(_, mp)| mp.name == **port)
            .and_then(|(i, mp)| u16::try_from(i).ok().map(|i| (i, mp.direction)))
            .ok_or_else(|| bad("is not a pin"))?;
        let kind = match dir {
            PinDirection::Input => PinKind::CellIn,
            PinDirection::Output => PinKind::CellOut,
            PinDirection::Inout => PinKind::CellInOut,
            PinDirection::Internal => return Err(bad("is an internal pin")),
        };
        Ok(Some(SrcPinRec {
            id: SrcPin(p),
            kind,
            cell: Some(cell),
            lib_pin: Some(lib_pin),
        }))
    }

    fn libs(&self) -> Option<&Arc<sc_db::LibSet>> {
        self.d.libs.as_ref()
    }

    fn master_of(&self, inst: u32) -> Option<(LibCellId, &Master)> {
        let MasterRef::LibCell(c) = *self.d.insts.master.get(inst) else {
            return None;
        };
        Some((c, self.libs()?.master(c)))
    }

    /// The flat name of instance `i`.
    fn inst_name(&self, i: u32) -> String {
        let base = self.flat.prefix[self.d.insts.parent.get(i).index()]
            .as_deref()
            .unwrap_or_default();
        format!("{base}{}", self.d.names.get(self.d.insts.name.get(i).raw()))
    }

    fn port_name(&self, p: u32) -> String {
        self.d.port_names(p).0
    }

    /// Whether leaf pin row `p` is a pin of the source.
    fn leaf_pin(&self, p: u32) -> Option<u32> {
        let inst = *self.d.pins.inst.get(p);
        if !*self.d.pins.alive.get(p) {
            return None;
        }
        let cell = self.flat.inst_cell[inst.index()];
        (cell != NONE).then_some(cell)
    }

    fn pin_name(&self, pin: SrcPin) -> String {
        if pin.0 >= self.flat.pin_base {
            return self.port_name(pin.0 - self.flat.pin_base);
        }
        let inst = self.d.pins.inst.get(pin.0).raw();
        format!(
            "{}/{}",
            self.inst_name(inst),
            self.d.names.get(self.d.pins.port.get(pin.0).raw())
        )
    }

    fn is_register(&self, cell: u32) -> bool {
        self.master_of(self.flat.cell_inst[cell as usize])
            .and_then(|(_, m)| m.seq.as_ref())
            .is_some_and(|s| matches!(s.kind, SeqKind::Flop | SeqKind::Latch))
    }

    fn objects_of(&self, kind: QueryKind) -> Box<dyn Iterator<Item = ObjRef> + '_> {
        match kind {
            QueryKind::Port => Box::new(
                self.flat
                    .ports
                    .iter()
                    .map(|&p| ObjRef::Port(SrcPin(self.flat.pin_base + p))),
            ),
            QueryKind::Pin => Box::new(
                (0..self.flat.pin_base)
                    .filter(|&p| self.leaf_pin(p).is_some())
                    .map(|p| ObjRef::Pin(SrcPin(p))),
            ),
            QueryKind::Cell => Box::new(
                (0..count(self.flat.cell_inst.len()))
                    .filter(|&c| self.cell_alive(c))
                    .map(ObjRef::Cell),
            ),
            QueryKind::Net => Box::new((0..count(self.flat.net_root.len())).map(ObjRef::Net)),
            QueryKind::Register => Box::new(
                (0..count(self.flat.cell_inst.len()))
                    .filter(|&c| self.cell_alive(c) && self.is_register(c))
                    .map(ObjRef::Cell),
            ),
        }
    }

    /// The objects of `kind` with every name they are found by. A net has the flat name of each
    /// design net that joined into it, so it appears once per member; a bit of a vector port
    /// has its own name and the name of the vector.
    fn named_objects(&self, kind: QueryKind) -> Box<dyn Iterator<Item = (String, ObjRef)> + '_> {
        if kind == QueryKind::Net {
            return Box::new(
                (0..self.d.nets.len())
                    .filter(|&n| self.flat.flat_net[n as usize] != NONE)
                    .map(|n| {
                        (
                            Names::net(self, n),
                            ObjRef::Net(self.flat.flat_net[n as usize]),
                        )
                    }),
            );
        }
        if kind == QueryKind::Port {
            // A bit of a vector port is also found by the name of the vector.
            return Box::new(self.flat.ports.iter().flat_map(|&p| {
                let o = ObjRef::Port(SrcPin(self.flat.pin_base + p));
                let (bit, vector) = self.d.port_names(p);
                std::iter::once((bit, o)).chain(vector.map(|v| (v, o)))
            }));
        }
        Box::new(self.objects_of(kind).map(|o| (self.name(o), o)))
    }

    /// `at` plus half of `off2`, rounded down.
    fn shifted(at: Point, off2: [i64; 2]) -> Option<Point> {
        let f = |a: Dbu, o: i64| Dbu::try_from(i64::from(a) + o.div_euclid(2)).ok();
        Some(Point {
            x: f(at.x, off2[0])?,
            y: f(at.y, off2[1])?,
        })
    }
}

impl Names for NetlistSource {
    fn pin(&self, pin: SrcPin) -> String {
        self.pin_name(pin)
    }

    fn net_bit(&self, name_id: u32) -> (String, Option<i32>) {
        let n = NetId::new(name_id);
        let base = self.flat.prefix[self.d.nets.parent.get(name_id).index()]
            .as_deref()
            .unwrap_or_default();
        let name = self.d.names.get(self.d.nets.name.get(name_id).raw());
        (format!("{base}{name}"), self.d.nets.bit_of(n))
    }
}

impl ObjectIndex for NetlistSource {
    fn kinds(&self) -> ObjKinds {
        KINDS
    }

    fn find(
        &self,
        kind: QueryKind,
        pattern: &Pattern,
        budget: &mut u64,
    ) -> Result<Vec<ObjRef>, Diagnostic> {
        let out_of_steps = || {
            Diagnostic::new(
                LOOKUP_BUDGET,
                format!(
                    "matching the pattern `{}` took more steps than the budget of the lookup \
                     allows",
                    pattern.as_str()
                ),
            )
        };
        if let Some(lit) = pattern.literal() {
            // One step for the lookup, however many names there are.
            *budget = budget.checked_sub(1).ok_or_else(out_of_steps)?;
            let slot = &self.literal[kind as usize];
            let map = slot.get_or_init(|| {
                let mut m = HashMap::new();
                for (name, o) in self.named_objects(kind) {
                    m.entry(name).or_insert_with(Vec::new).push(o);
                }
                m
            });
            let mut hits = map.get(&lit).cloned().unwrap_or_default();
            hits.sort_unstable();
            hits.dedup();
            return Ok(hits);
        }
        let mut hits = Vec::new();
        for (name, o) in self.named_objects(kind) {
            match pattern.matches(&name, budget) {
                Some(true) => hits.push(o),
                Some(false) => {}
                None => return Err(out_of_steps()),
            }
        }
        // A net found by several member names is reported once.
        hits.sort_unstable();
        hits.dedup();
        Ok(hits)
    }

    fn name(&self, obj: ObjRef) -> String {
        match obj {
            ObjRef::Port(p) | ObjRef::Pin(p) => self.pin_name(p),
            ObjRef::Cell(c) => self.inst_name(self.flat.cell_inst[c as usize]),
            ObjRef::Net(n) => Names::net(self, self.flat.net_root[n as usize]),
        }
    }

    fn all_names(&self, obj: ObjRef) -> Vec<String> {
        let n = match obj {
            ObjRef::Net(n) => n,
            ObjRef::Port(pin) => {
                // Every name the port is found by: its bit name and the vector name.
                let (bit, vector) = self.d.port_names(pin.0 - self.flat.pin_base);
                return std::iter::once(bit).chain(vector).collect();
            }
            _ => return vec![self.name(obj)],
        };
        let members = self.members_table();
        members
            .get(n as usize)
            .map(|v| v.iter().map(|&d| Names::net(self, d)).collect())
            .unwrap_or_default()
    }

    fn port_kind(&self, pin: SrcPin) -> Option<PinKind> {
        let p = pin.0.checked_sub(self.flat.pin_base)?;
        if self.flat.ports.binary_search(&p).is_err() {
            return None;
        }
        Some(match *self.d.ports.dir.get(p) {
            PortDir::Input => PinKind::InPort,
            PortDir::Inout => PinKind::InOutPort,
            PortDir::Output => PinKind::OutPort,
        })
    }

    fn lib_cell(&self, cell: u32) -> Option<LibCellId> {
        let inst = *self.flat.cell_inst.get(cell as usize)?;
        self.master_of(inst).map(|(id, _)| id)
    }
}

impl TimingSource for NetlistSource {
    fn input(&self, lib: &PackedLib, job: &Job) -> Result<GraphInput, Diagnostic> {
        job.check()?;
        if let Some(libs) = self.libs()
            && libs.cell_count() as usize != lib.cells.len()
        {
            return Err(Diagnostic::new(
                INVARIANT,
                format!(
                    "the packed library has {} cells but the design's library set has {}",
                    lib.cells.len(),
                    libs.cell_count()
                ),
            ));
        }
        super::input_build::input_walk(
            super::input_build::SourceView {
                d: &self.d,
                flat: &self.flat,
            },
            job,
            &super::input_build::Allocation { bounds: None },
        )
        .map_err(|e| match e {
            super::input_build::BuildFailure::Diagnostic(d) => d,
            super::input_build::BuildFailure::Storage(_) => {
                unreachable!("ordinary storage cannot refuse")
            }
        })
    }

    fn objects(&self) -> &dyn ObjectIndex {
        self
    }

    fn names(&self) -> &dyn Names {
        self
    }

    fn as_netlist_mut(&mut self) -> Option<&mut NetlistSource> {
        Some(self)
    }

    fn as_netlist(&self) -> Option<&NetlistSource> {
        Some(self)
    }

    fn location(&self, pin: SrcPin) -> Option<Point> {
        let d = &self.d;
        if let Some(ov) = &self.overlay {
            return self.overlay_location(ov, pin);
        }
        if pin.0 >= self.flat.pin_base {
            let io = *self
                .flat
                .port_io
                .get((pin.0 - self.flat.pin_base) as usize)?;
            if io == NONE {
                return None;
            }
            let c2 = centre2(std::iter::once(*d.io_pins.shape.get(io)))?;
            let off = oriented2(c2, [0, 0], *d.io_pins.orient.get(io));
            return Self::shifted(*d.io_pins.at.get(io), off);
        }
        let cell = self.leaf_pin(pin.0)?;
        let inst = self.flat.cell_inst[cell as usize];
        if *d.insts.status.get(inst) == PlaceStatus::Unplaced {
            return None;
        }
        let (_, master) = self.master_of(inst)?;
        let name = d.names.get(d.pins.port.get(pin.0).raw());
        let ix = master.pins.iter().position(|mp| mp.name == **name)?;
        Self::point_in(
            master,
            ix,
            Point {
                x: *d.insts.x.get(inst),
                y: *d.insts.y.get(inst),
            },
            *d.insts.orient.get(inst),
        )
    }
}
