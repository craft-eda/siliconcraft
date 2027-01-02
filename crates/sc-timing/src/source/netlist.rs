//! The timing source of a design in the database.
//!
//! The hierarchy is flattened from `design.top`. A leaf instance is an instance of a library
//! cell, anywhere below the top. A module must have one instance (the `uniquify` stage of `synthesize` makes it so;
//! owner ruling of 2026-10-27), so the flat name of an object is the path of instance names
//! joined with `/`, then the object name (see `names-and-buses`). The nets on the two sides of a
//! module boundary are joined by [`craft_db::hier`], the same walk placement uses; the joined net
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

use std::collections::{BTreeMap, BTreeSet};

use crate::cons::fault::fault;
use std::sync::{Arc, OnceLock};

use super::name_index::NameIndex;

use craft_api::diag::Diagnostic;
use craft_core::geom::{Dbu, Point, centre2, oriented2};
use craft_core::id::{InstId, LibCellId, NetId, PinId, PortId};
use craft_db::hier::{HierarchyStorage, UnboundedStorage};
use craft_db::hier_walk::{Edge, Graph, Leaf, Sink};
use craft_db::library::{Master, SeqKind};
use craft_db::pin_role::PinRole;
use craft_db::{Design, MasterRef, PlaceStatus, PortDir, Snapshot};
use craft_kernel::Job;
use craft_text::glob::Pattern;

use super::build::{BuildFailure, FlatNetlist};
use super::rejoin::{self, Boundary, NetEdit};
use super::{
    Far, GraphInput, HierDir, HierPin, Names, ObjKinds, ObjRef, ObjectIndex, PinKind, QueryKind,
    SrcPin, SrcPinRec, TimingSource,
};
use crate::build::checkpoint;
use crate::codes::{INVARIANT, PIN_NOT_IN_CELL};
use crate::delay::PackedLib;
use crate::para::Placed;

const NONE: u32 = u32::MAX;

/// The objects whose names one task of the literal index makes.
const NAME_CHUNK: usize = 1 << 14;

/// The kinds of object a netlist answers.
const KINDS: ObjKinds = ObjKinds::none()
    .with(QueryKind::Port)
    .with(QueryKind::Pin)
    .with(QueryKind::Cell)
    .with(QueryKind::Net)
    .with(QueryKind::Register);

/// A pin of an instance of a block kept as a cell.
pub(crate) struct BlockPinRef {
    /// The pin.
    pub pin: SrcPin,
    /// The instance the pin is on.
    pub inst: u32,
    /// The module of the block.
    pub module: String,
    /// The port bit the pin is on.
    pub port: String,
}

/// A flattened design as a [`TimingSource`].
pub struct NetlistSource {
    d: Design,
    /// The mode whose constraints are resolved against the source. `None` for the mode of the
    /// first scenario (`craft_db::scenarios::timed_mode`).
    mode: Option<String>,
    /// Hierarchy and numbering built by the common borrowed materializer.
    pub(super) flat: FlatNetlist,
    /// Exact names by kind, built on the first literal lookup.
    literal: [OnceLock<NameIndex>; 5],
    /// The live design nets of each flat net, ascending, built on the first use.
    members: OnceLock<Vec<Vec<u32>>>,
    /// The flat nets of the pins of module instances by name, built on the first lookup of
    /// one and dropped by every topology edit.
    hier: OnceLock<BTreeMap<String, Vec<HierRow>>>,
    /// The pins that a flatten removed, from the record of the hierarchy, built on the first
    /// lookup of a name with a `/`.
    hier_rec: OnceLock<BTreeMap<String, Vec<HierRow>>>,
    /// The path index of the record of the hierarchy, built on the first failing pin pattern.
    scope_index: OnceLock<std::collections::HashMap<String, u32>>,
    /// The adjacency of the hierarchy that the far side of a hierarchy pin is read from, built
    /// on the first one and dropped by every topology edit.
    hier_adj: OnceLock<HierAdj>,
    /// The name a constraint gives the output pin of each boundary buffer of the record
    /// (`scope/port[bit]`), by the flat name of the buffer cell.
    aliases: OnceLock<std::collections::HashMap<String, String>>,
    /// The output pins of the boundary buffers with that name, ascending by pin, built on the
    /// first lookup and dropped by every topology edit.
    buffer_outs: OnceLock<Vec<(u32, String)>>,
    /// The cells that a pass removed, by flat name, built on the first sink that is gone and
    /// dropped by every topology edit: the row of a removed cell keeps its pins and their nets.
    removed: OnceLock<std::collections::HashMap<String, u32>>,
    /// The names the record gives the nets of the scopes a flatten joined (`scope/net[bit]`),
    /// each with the design net of the flat net it is part of, ascending by that net, built on the
    /// first lookup of a net name. A design net keeps its ID, so a topology edit patches the
    /// literal names of the classes it changes and leaves these.
    net_aliases: OnceLock<Vec<(u32, String)>>,
    /// The joins across module boundaries, made on the first topology edit that touches them.
    boundary: Option<Boundary>,
}

/// A hierarchy pin of a name: its flat net, its row in the design and its direction.
#[derive(Clone, Copy)]
struct HierRow {
    flat: u32,
    pin: u32,
    /// The row of the pin in the record, `NONE` for a pin of the design.
    record: u32,
    dir: HierDir,
}

/// The adjacency of the hierarchy: the pins on each net, the ports on each net and the ports by
/// module, name and bit. One pass over the pins and the ports.
struct HierAdj {
    pins: craft_db::Csr,
    ports_of_net: std::collections::HashMap<u32, Vec<u32>>,
    port_by: std::collections::HashMap<(u32, u32, i32), u32>,
    /// What each pin of a module instance leads to across its border ([`Graph::behind`]).
    walk: Graph,
}

/// What the climb from the sinks of a recorded pin has learned about the nets it passed: the
/// input of the repeater that drives a net, and whether the cone behind a net is listed.
#[derive(Default)]
struct Climb {
    up: std::collections::HashMap<u32, Option<SrcPin>>,
    cone: std::collections::HashMap<u32, bool>,
}

/// The pin of a port or a cell pin.
fn src_pin(o: ObjRef) -> Option<SrcPin> {
    match o {
        ObjRef::Port(p) | ObjRef::Pin(p) => Some(p),
        ObjRef::Cell(_) | ObjRef::Net(_) => None,
    }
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
    /// `TIM0102` when the design has no top module. `DB0225` when a module has more than one
    /// instance (or an instance inside it): the message names the module and the first such
    /// instance and tells to run `design.flatten` or the stage `uniquify`.
    pub fn new(snap: &Snapshot) -> Result<NetlistSource, Diagnostic> {
        Self::new_checked(snap, None, false)
    }

    /// Flattens a design with cancellation checks within hierarchy and row traversals.
    /// Copies, map growth and allocations are checked at their boundaries.
    ///
    /// # Errors
    /// The errors of [`Self::new`], or `KRN0003` when cancelled.
    pub fn new_with_job(snap: &Snapshot, job: &Job) -> Result<NetlistSource, Diagnostic> {
        Self::new_checked(snap, Some(job), false)
    }

    /// `cut`: keep each instance of a block as one cell ([`Self::new_cut_blocks`]).
    pub(crate) fn new_checked(
        snap: &Snapshot,
        job: Option<&Job>,
        cut: bool,
    ) -> Result<NetlistSource, Diagnostic> {
        checkpoint(job, "source.entry")?;
        let d = snap.design.clone();
        checkpoint(job, "source.clone.after")?;
        let flags = if cut {
            craft_db::hier::block_flags(&d)
        } else {
            None
        };
        let flat = FlatNetlist::parallel_build(&d, job, flags.as_deref()).map_err(|e| match e {
            BuildFailure::Diagnostic(d) => d,
            BuildFailure::Storage(_) => unreachable!("ordinary storage cannot refuse"),
        })?;
        Ok(NetlistSource {
            d,
            mode: None,
            flat,
            literal: Default::default(),
            members: OnceLock::new(),
            hier: OnceLock::new(),
            hier_rec: OnceLock::new(),
            scope_index: OnceLock::new(),
            hier_adj: OnceLock::new(),
            aliases: OnceLock::new(),
            buffer_outs: OnceLock::new(),
            removed: OnceLock::new(),
            net_aliases: OnceLock::new(),
            boundary: None,
        })
    }

    /// Flattens the design of `snap` with every instance of a block (`design.block`) kept as one
    /// cell with no arcs: the contents of the block are not read, the nets outside it stay on
    /// the pins of the instance, and its output pins are untimed start points. A block used
    /// more than once is not `DB0225`. Without blocks the source equals [`Self::new`].
    ///
    /// # Errors
    /// The errors of [`Self::new`].
    pub fn new_cut_blocks(snap: &Snapshot) -> Result<NetlistSource, Diagnostic> {
        Self::new_checked(snap, None, true)
    }

    /// The source for the constraints of the mode `mode`: the file indices of its lookups count
    /// the files of that mode.
    pub(crate) fn in_mode(mut self, mode: &str) -> NetlistSource {
        self.mode = Some(mode.to_owned());
        self
    }

    /// The input pins of the block instances kept as cells: the pins that add no load to their
    /// nets (`TIM0827`).
    pub(crate) fn block_input_pins(&self) -> usize {
        super::input_build::SourceView {
            d: &self.d,
            flat: &self.flat,
        }
        .block_input_pins()
    }

    /// The pins of the block instances kept as cells, in pin order: each with the name of the
    /// module of the block and the name of its port bit (`name`, or `name[bit]` for a bit of a
    /// vector port), the name a timer rooted at that block gives the port.
    pub(crate) fn block_pin_refs(&self) -> Vec<BlockPinRef> {
        let d = &self.d;
        let mut out = Vec::new();
        for &i in &self.flat.cell_inst {
            let MasterRef::Module(m) = *d.insts.master.get(i) else {
                continue;
            };
            let module = d.names.get(d.modules.name.get(m.raw()).raw()).to_string();
            for p in d.pins_of(InstId::new(i)) {
                let mut port = d.names.get(d.pins.port.get(p.raw()).raw()).to_string();
                if let Some(b) = d.pins.bit_of(p) {
                    use std::fmt::Write as _;
                    let _ = write!(port, "[{b}]");
                }
                out.push(BlockPinRef {
                    pin: SrcPin(p.raw()),
                    inst: i,
                    module: module.clone(),
                    port,
                });
            }
        }
        out.sort_by_key(|r| r.pin);
        out
    }

    /// The indices of the cells that are instances of the block module `module` (kept as cells
    /// by [`NetlistSource::new_cut_blocks`]), ascending.
    pub(crate) fn block_cells(&self, module: &str) -> BTreeSet<u32> {
        let d = &self.d;
        self.flat
            .cell_inst
            .iter()
            .enumerate()
            .filter(|&(_, &i)| {
                matches!(*d.insts.master.get(i), MasterRef::Module(m)
                    if &**d.names.get(d.modules.name.get(m.raw()).raw()) == module)
            })
            .filter_map(|(c, _)| u32::try_from(c).ok())
            .collect()
    }

    /// The name of the top module, which a timer rooted at a block reads the contexts of its
    /// ports under.
    pub(crate) fn top_module_name(&self) -> Option<String> {
        let m = self.d.top?;
        Some(
            self.d
                .names
                .get(self.d.modules.name.get(m.raw()).raw())
                .to_string(),
        )
    }

    /// As [`Self::new_cut_blocks`] with the cancellation checks of [`Self::new_with_job`].
    ///
    /// # Errors
    /// The errors of [`Self::new_with_job`].
    pub fn new_cut_blocks_with_job(
        snap: &Snapshot,
        job: &Job,
    ) -> Result<NetlistSource, Diagnostic> {
        Self::new_checked(snap, Some(job), true)
    }

    /// Flatten an owned design through the checked storage builder.
    /// # Errors
    /// The errors of [`Self::new`].
    pub fn from_design(d: Design) -> Result<NetlistSource, Diagnostic> {
        let flat = FlatNetlist::parallel_build(&d, None, None).map_err(|e| match e {
            BuildFailure::Diagnostic(d) => d,
            BuildFailure::Storage(_) => unreachable!("ordinary storage cannot refuse"),
        })?;
        Ok(Self {
            d,
            mode: None,
            flat,
            literal: Default::default(),
            members: OnceLock::new(),
            hier: OnceLock::new(),
            hier_rec: OnceLock::new(),
            scope_index: OnceLock::new(),
            hier_adj: OnceLock::new(),
            aliases: OnceLock::new(),
            buffer_outs: OnceLock::new(),
            removed: OnceLock::new(),
            net_aliases: OnceLock::new(),
            boundary: None,
        })
    }

    /// The design the source reads.
    pub(crate) fn design(&self) -> &Design {
        &self.d
    }

    /// Whether the source reaches module `m` from the top: its cells and nets are in the flat
    /// netlist, on the one instance path of `m`.
    pub(crate) fn reaches(&self, m: craft_core::id::ModuleId) -> bool {
        self.flat.prefix.get(m.index()).is_some_and(Option::is_some)
    }

    /// Where pin `pin` (its position in the master) of a cell of master `master` is when the
    /// cell sits at `at`, the lower-left corner of its bounding box (as `Txn::place` takes
    /// it), with orientation `orient`: the pin location of a placed instance.
    pub(crate) fn point_in(
        master: &Master,
        pin: usize,
        at: Point,
        orient: craft_core::geom::Orient,
    ) -> Option<Point> {
        master.pin_point(pin, at, orient)
    }

    /// The location of `pin` at `at`: the I/O pin of its port, or the master pin of its cell
    /// (the scratch master of `at` where it has one) at the place and orientation of the
    /// instance.
    fn placed_location(&self, at: &Placed<'_>, pin: SrcPin) -> Option<Point> {
        let d = &self.d;
        if pin.0 >= self.flat.pin_base {
            let p = at.view.io_pin(PortId::new(pin.0 - self.flat.pin_base))?;
            let c2 = centre2(std::iter::once(p.shape))?;
            return Self::shifted(p.at, oriented2(c2, [0, 0], p.orient));
        }
        let cell = self.leaf_pin(pin.0)?;
        let inst = self.flat.cell_inst[cell as usize];
        let own = *d.insts.master.get(inst);
        if matches!(own, MasterRef::Module(_)) {
            // A cut block has no place of its own: its pins are where the view puts them.
            return at.view.block_pin(craft_core::id::PinId::new(pin.0));
        }
        let place = at.view.inst_place(InstId::new(inst))?;
        let master = match at.master(InstId::new(inst), own) {
            m if m == own => self.master_of(inst)?.1,
            MasterRef::LibCell(c) => self.libs()?.master(c),
            MasterRef::Module(_) => return None,
        };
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

    /// The live instances that carry the keep flag (`(* keep *)` in the RTL), ascending.
    pub(crate) fn kept_insts(&self) -> Vec<InstId> {
        kept_insts(&self.d)
    }

    /// The design instance of the cell at this index of [`GraphInput::cells`].
    pub(crate) fn inst_of_cell(&self, c: u32) -> Option<InstId> {
        self.flat.cell_inst.get(c as usize).map(|&i| InstId::new(i))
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
    /// (`incr::dirty::Topo`): the instances `added` (leaf cells of modules the source reaches,
    /// new or alive again) and `removed` (dead, or with their rows taken away by an undo), the
    /// pins of the module instances `boundary` moved onto other nets, the nets `nets_added`
    /// (new or alive again) and the nets `nets_removed` (deleted, or with their rows taken away
    /// by an undo). A removed cell keeps its index, which no query finds, until its row goes; a
    /// cell alive again takes its index back; a new cell takes the next index; so the order of
    /// cell indices is the order of a fresh source.
    /// The ports keep their order; their IDs follow the number of pin rows. `None` when the
    /// indices cannot keep that order (a cell alive again that had no index, a joined net with
    /// a dead member), and the caller builds again.
    ///
    /// The flat nets the edit touches across the hierarchy (those of the nets of the moved pins
    /// of module instances, and the nets added and taken away) are joined again
    /// ([`Boundary`]): their old classes are dissolved and the classes they form now take the
    /// places of their lowest nets in the order of the flat nets, as in a fresh source
    /// ([`rejoin::reorder`]). The returned [`NetEdit`] says how the indices moved.
    ///
    /// The caches follow the rows the edit touches, not the design: the exact names by kind
    /// and the design nets of each flat net, where they were made, lose the names of the
    /// objects that go and gain those of the objects that come. When the edit moves the
    /// indices of flat nets that stay, the design nets are numbered again (one pass over them)
    /// and the exact net names are made again on their next lookup. The first placed I/O pin
    /// of each port is read again only when `io_changed`.
    #[allow(
        clippy::too_many_lines,
        reason = "cells, then the flat nets, then the caches, in the order they depend on each other"
    )]
    pub(crate) fn patch(
        &mut self,
        snap: &Snapshot,
        topo: &crate::incr::dirty::Topo,
        io_changed: bool,
    ) -> Option<NetEdit> {
        let (added, removed) = (&topo.added, &topo.removed);
        let new = &snap.design;
        self.hier = OnceLock::new();
        self.hier_rec = OnceLock::new();
        self.scope_index = OnceLock::new();
        self.hier_adj = OnceLock::new();
        self.aliases = OnceLock::new();
        self.buffer_outs = OnceLock::new();
        self.removed = OnceLock::new();
        // The names that go, read before the rows go.
        let mut gone: Vec<(QueryKind, ObjRef, String)> =
            removed.iter().flat_map(|&i| self.edit_objects(i)).collect();
        // The pins of module instances that were added, taken away or moved, and the ports
        // that were added, taken away or connected otherwise: the nets whose flat nets change.
        let mut pin_rows: BTreeSet<u32> = BTreeSet::new();
        for &i in &topo.boundary {
            pin_rows.extend(
                self.d
                    .pins_of(i)
                    .into_iter()
                    .chain(new.pins_of(i))
                    .map(PinId::raw),
            );
        }
        let pin_net = |d: &Design, r: u32| -> Option<NetId> {
            if r < d.pins.len() && *d.pins.alive.get(r) {
                *d.pins.net.get(r)
            } else {
                None
            }
        };
        let port_net = |d: &Design, r: u32| -> Option<NetId> {
            if r < d.ports.len() {
                d.ports.net_of(PortId::new(r))
            } else {
                None
            }
        };
        // The rows that differ: a pin of such an instance that stays as it was joins as before.
        let row = |d: &Design, r: u32| {
            (r < d.pins.len() && *d.pins.alive.get(r)).then(|| {
                (
                    *d.pins.net.get(r),
                    *d.pins.port.get(r),
                    d.pins.bit_of(PinId::new(r)),
                )
            })
        };
        let pin_rows: Vec<u32> = pin_rows
            .into_iter()
            .filter(|&r| row(&self.d, r) != row(new, r))
            .collect();
        let port_rows: Vec<u32> = topo.ports.iter().map(|p| p.raw()).collect();
        let mut seeds: BTreeSet<u32> = pin_rows
            .iter()
            .flat_map(|&r| [pin_net(&self.d, r), pin_net(new, r)])
            .chain(
                port_rows
                    .iter()
                    .flat_map(|&r| [port_net(&self.d, r), port_net(new, r)]),
            )
            .flatten()
            .map(NetId::raw)
            .collect();
        seeds.extend(
            topo.nets_added
                .iter()
                .chain(&topo.nets_removed)
                .map(|n| n.raw()),
        );
        let mut edit = NetEdit::default();
        let mut classes: Vec<Vec<u32>> = Vec::new();
        // The members of the dissolved classes.
        let mut old_members: Vec<u32> = Vec::new();
        if seeds.is_empty() {
            if let Some(b) = self.boundary.as_mut() {
                b.apply(&self.d, new, &self.flat.prefix, &port_rows, &pin_rows);
            }
        } else {
            let mut b = if let Some(b) = self.boundary.take() {
                b
            } else {
                // One pass over the ports and the pins, once per source.
                edit.built = u64::from(self.d.ports.len()) + u64::from(self.d.pins.len());
                Boundary::new(&self.d, &self.flat.prefix)
            };
            // Both ends of every join that changed: a pin that moved from or onto no net
            // joins its inner net with nothing on that side.
            seeds.extend(pin_rows.iter().filter_map(|&r| b.inner_of(&self.d, r)));
            seeds.extend(b.joined_by(&self.d, new, &self.flat.prefix, &port_rows));
            let old = b.classes(&self.d, &seeds);
            b.apply(&self.d, new, &self.flat.prefix, &port_rows, &pin_rows);
            self.boundary = Some(b);
            let mut dissolved = BTreeSet::new();
            for class in &old {
                let f = self
                    .flat
                    .flat_net
                    .get(class[0] as usize)
                    .copied()
                    .unwrap_or(NONE);
                if class
                    .iter()
                    .any(|&m| self.flat.flat_net.get(m as usize).copied().unwrap_or(NONE) != f)
                {
                    return self.forget_joins();
                }
                if f == NONE {
                    continue;
                }
                dissolved.insert(f);
                for &m in class {
                    let names = std::iter::once(Names::net(self, m))
                        .chain(self.alias_names(m).map(|(_, a)| a.clone()));
                    for name in names {
                        edit.names.push(name.clone());
                        gone.push((QueryKind::Net, ObjRef::Net(f), name));
                    }
                }
            }
            edit.dissolved = dissolved.into_iter().collect();
            old_members = old.into_iter().flatten().collect();
            seeds.extend(old_members.iter().copied());
            classes = self.boundary.as_ref()?.classes(new, &seeds);
            // Every member of a class found again was in a dissolved class or had no flat net
            // (a new net): otherwise the seeds missed a join.
            if classes.iter().flatten().any(|&m| {
                self.flat
                    .flat_net
                    .get(m as usize)
                    .is_some_and(|&f| f != NONE && edit.dissolved.binary_search(&f).is_err())
            }) {
                return self.forget_joins();
            }
            // Every member of a class found again is a live net of a module the source
            // reaches, so the class has a flat net and its root is its lowest net.
            if classes.iter().flatten().any(|&m| {
                !new.nets.is_alive(NetId::new(m))
                    || self
                        .flat
                        .prefix
                        .get(new.nets.parent.get(m).index())
                        .is_none_or(Option::is_none)
            }) {
                return self.forget_joins();
            }
        }
        self.d = snap.design.clone();
        let (ni, nn) = (self.d.insts.len(), self.d.nets.len());
        for &i in removed {
            if let Some(c) = self.flat.inst_cell.get_mut(i.index()) {
                *c = NONE;
            }
        }
        // Rows taken away: the last cells.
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
                return self.forget_joins();
            }
        }
        // The flat nets: the classes found again take the places of their roots.
        let roots: Vec<u32> = classes.iter().map(|c| c[0]).collect();
        let old_count = self.flat.net_root.len();
        let (map, idx) = rejoin::reorder(&mut self.flat.net_root, &edit.dissolved, &roots);
        self.flat.flat_net.resize(nn as usize, NONE);
        if let Some(map) = &map {
            for f in &mut self.flat.flat_net {
                if *f != NONE {
                    *f = map.get(*f as usize).copied().unwrap_or(NONE);
                }
            }
        } else {
            for &m in &old_members {
                if let Some(f) = self.flat.flat_net.get_mut(m as usize) {
                    *f = NONE;
                }
            }
        }
        // The names of the flat nets follow their roots: a class takes the net of its shallowest
        // module, then its lowest net, as `craft_db::hier::NetClasses::name_net` does.
        let named = classes.iter().map(|class| {
            class
                .iter()
                .copied()
                .min_by_key(|&m| {
                    craft_db::join::name_key(self.flat.depth[self.d.nets.parent.get(m).index()], m)
                })
                .unwrap_or(class[0])
        });
        let named: Vec<u32> = named.collect();
        let mut net_name = std::mem::take(&mut self.flat.net_name);
        if let Some(map) = &map {
            let mut out = vec![NONE; self.flat.net_root.len()];
            for (i, &n) in net_name.iter().enumerate().take(old_count) {
                if let Some(&j) = map.get(i).filter(|&&j| j != NONE) {
                    out[j as usize] = n;
                }
            }
            net_name = out;
        } else {
            net_name.resize(self.flat.net_root.len(), NONE);
        }
        for (&j, &n) in idx.iter().zip(&named) {
            net_name[j as usize] = n;
        }
        self.flat.net_name = net_name;
        for ((class, &j), &named) in classes.iter().zip(&idx).zip(&named) {
            for &m in class {
                self.flat.flat_net[m as usize] = j;
            }
            edit.created.push((j, named));
            for &m in class {
                edit.names.push(Names::net(self, m));
                edit.names
                    .extend(self.alias_names(m).map(|(_, a)| a.clone()));
            }
        }
        edit.created.sort_unstable();
        let moved_ports = self.flat.pin_base != self.d.pins.len();
        self.flat.pin_base = self.d.pins.len();
        if moved_ports {
            // A port is named by the number of pin rows plus its ID: its objects moved.
            self.literal[QueryKind::Port as usize] = OnceLock::new();
        }
        if io_changed {
            self.flat.port_io = port_io(&self.d);
        }
        // The caches: the design nets of each flat net, then the exact names.
        let flat_nets = self.flat.net_root.len();
        if let Some(m) = self.members.get_mut() {
            if let Some(map) = &map {
                let mut out = vec![Vec::new(); flat_nets];
                for (i, row) in m.drain(..).enumerate().take(old_count) {
                    if let Some(&j) = map.get(i).filter(|&&j| j != NONE) {
                        out[j as usize] = row;
                    }
                }
                *m = out;
            } else {
                for &f in &edit.dissolved {
                    if let Some(row) = m.get_mut(f as usize) {
                        row.clear();
                    }
                }
                m.resize(flat_nets, Vec::new());
            }
            for (class, &j) in classes.iter().zip(&idx) {
                m[j as usize].clone_from(class);
            }
        }
        let mut come: Vec<(QueryKind, ObjRef, String)> =
            added.iter().flat_map(|&i| self.edit_objects(i)).collect();
        for (class, &j) in classes.iter().zip(&idx) {
            for &m in class {
                let found = std::iter::once(Names::net(self, m))
                    .chain(self.alias_names(m).map(|(_, a)| a.clone()));
                come.extend(found.map(|name| (QueryKind::Net, ObjRef::Net(j), name)));
            }
        }
        if map.is_some() || !(topo.nets_added.is_empty() && topo.nets_removed.is_empty()) {
            // Every flat net after the first change has another index, and a new or deleted net
            // changes which names of the record are free: the names are made again on their
            // next lookup.
            self.literal[QueryKind::Net as usize] = OnceLock::new();
            self.net_aliases = OnceLock::new();
        }
        for (kind, o, name) in gone {
            if let Some(names) = self.literal[kind as usize].get_mut() {
                names.remove(&name, o);
            }
        }
        for (kind, o, name) in come {
            if let Some(names) = self.literal[kind as usize].get_mut() {
                names.insert(name, o);
            }
        }
        edit.names.sort_unstable();
        edit.names.dedup();
        edit.map = map;
        Some(edit)
    }

    /// Drops the joins, which a patch that gives up has moved ahead of the design: the caller
    /// builds the source again. Returns `None` for the patch.
    fn forget_joins(&mut self) -> Option<NetEdit> {
        self.boundary = None;
        None
    }

    /// [`NetlistSource::edit_objects`] with the names a lookup finds each object by and the
    /// attributes a filter reads, one entry for each kind of lookup and object.
    pub(crate) fn edit_objects_full(&self, i: InstId) -> Vec<crate::cons::log::EditObject> {
        let mut out: Vec<crate::cons::log::EditObject> = Vec::new();
        for (kind, obj, name) in self.edit_objects(i) {
            if let Some(e) = out
                .iter_mut()
                .find(|e| e.kind == kind && e.obj == Some(obj))
            {
                if !e.names.contains(&name) {
                    e.names.push(name);
                }
                continue;
            }
            let (pin, register) = match obj {
                ObjRef::Cell(c) => (None, self.is_register(c)),
                ObjRef::Pin(p) | ObjRef::Port(p) => {
                    let rec = self.pin_rec(p.0).ok().flatten();
                    (
                        rec.as_ref().map(|r| r.kind),
                        rec.and_then(|r| r.cell)
                            .is_some_and(|c| self.is_register(c)),
                    )
                }
                ObjRef::Net(_) => (None, false),
            };
            out.push(crate::cons::log::EditObject {
                kind,
                hier: false,
                obj: Some(obj),
                names: vec![name],
                pin,
                register: register && !fault!(RegisterAlwaysFalse),
            });
        }
        out
    }

    /// The pins of module instance `i` that a lookup of hierarchy pins finds by name (the
    /// pins that are no pin of a leaf cell), named as `hier_rows` names them, in the design
    /// as it is now.
    pub(crate) fn hier_edit_objects(&self, i: InstId) -> Vec<crate::cons::log::EditObject> {
        let mut out = Vec::new();
        for p in self.d.pins_of(i) {
            let row = p.raw();
            if row >= self.flat.pin_base || self.leaf_pin(row).is_some() {
                continue;
            }
            let mut name = self.pin_name(SrcPin(row));
            if let Some(b) = self.d.pins.bit_of(p) {
                name = craft_core::names::bus_bit_name(&name, b);
            }
            out.push(crate::cons::log::EditObject {
                kind: QueryKind::Pin,
                hier: true,
                obj: None,
                names: vec![name],
                pin: None,
                register: false,
            });
        }
        out
    }

    /// The nets a net edit created, with every name a lookup finds them by, and the other names
    /// of the edit (those of the nets it dissolved) without an object.
    pub(crate) fn edit_net_objects(
        &self,
        edit: &super::rejoin::NetEdit,
    ) -> Vec<crate::cons::log::EditObject> {
        let mut out = Vec::new();
        let mut covered: BTreeSet<String> = BTreeSet::new();
        for &(j, _) in &edit.created {
            let obj = ObjRef::Net(j);
            let names = self.all_names(obj);
            covered.extend(names.iter().cloned());
            out.push(crate::cons::log::EditObject {
                kind: QueryKind::Net,
                hier: false,
                obj: Some(obj),
                names,
                pin: None,
                register: false,
            });
        }
        for n in edit.names.iter().filter(|n| !covered.contains(*n)) {
            out.push(crate::cons::log::EditObject {
                kind: QueryKind::Net,
                hier: false,
                obj: None,
                names: vec![n.clone()],
                pin: None,
                register: false,
            });
        }
        out
    }

    /// The cell of instance `i`, when it has one.
    pub(crate) fn cell_object(&self, i: InstId) -> Option<ObjRef> {
        let cell = self.flat.inst_cell.get(i.index()).copied().unwrap_or(NONE);
        (cell != NONE).then_some(ObjRef::Cell(cell))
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
                if let Some(alias) = self.boundary_alias(pin) {
                    out.push((QueryKind::Pin, ObjRef::Pin(pin), alias));
                }
            }
        }
        out
    }

    /// The names a constraint gives the boundary buffers of the record: the pin
    /// `scope/port[bit]` of a dissolved scope is the output pin of its buffer.
    fn aliases(&self) -> &std::collections::HashMap<String, String> {
        self.aliases.get_or_init(|| {
            let mut m = std::collections::HashMap::new();
            if let Some(rec) = craft_db::hierarchy::scoped(&self.d) {
                for b in rec.buffers() {
                    let Some(path) = craft_db::hierarchy::scope_path(&self.d, b.inst) else {
                        continue;
                    };
                    let owner = self.d.scopes.owner_of(craft_core::id::ScopeId::new(b.inst));
                    if owner.is_none_or(|o| Some(o) == self.d.top) {
                        m.insert(
                            rec.str(b.cell).to_owned(),
                            craft_core::hier_name::port_pin(path, rec.str(b.name), b.bit),
                        );
                        continue;
                    }
                    // A scope of a module below the top (a shared content, a block): the buffer
                    // stands under the instance path of the module (a module that two instances
                    // use is refused before, `DB0225`, so there is one).
                    let Some(prefix) = owner
                        .and_then(|o| self.flat.prefix.get(o.index()))
                        .and_then(Option::as_deref)
                    else {
                        continue;
                    };
                    m.insert(
                        format!("{prefix}{}", rec.str(b.cell)),
                        craft_core::hier_name::port_pin(
                            &format!("{prefix}{path}"),
                            rec.str(b.name),
                            b.bit,
                        ),
                    );
                }
            }
            m
        })
    }

    /// The names the record gives the nets of the scopes a flatten joined, each with the design
    /// net named by the flat name of its class: a net `n` of scope `u1` is found by `u1/n` after
    /// the flatten as before it, and a name a design net has already is not listed again.
    fn net_aliases(&self) -> &[(u32, String)] {
        self.net_aliases.get_or_init(|| {
            let Some(rec) = craft_db::hierarchy::scoped(&self.d) else {
                return Vec::new();
            };
            let text = |name: String, bit: Option<i32>| match bit {
                Some(b) => craft_core::names::bus_bit_name(&name, b),
                None => name,
            };
            let rows = rec.nets();
            let mut pending: Vec<(String, String)> = Vec::new();
            for (i, h) in rows.iter().enumerate() {
                let Some(path) = craft_db::hierarchy::scope_path(&self.d, h.inst) else {
                    continue;
                };
                let own = text(craft_core::hier_name::object(path, rec.str(h.name)), h.bit);
                let (flat, bit) = rec.flat_key(&self.d, i);
                let flat = text(flat, bit);
                if own != flat {
                    pending.push((own, flat));
                }
            }
            if pending.is_empty() {
                return Vec::new();
            }
            let mut by_name: std::collections::HashMap<String, u32> =
                std::collections::HashMap::new();
            for n in 0..self.d.nets.len() {
                if self.flat.flat_net[n as usize] != NONE {
                    by_name.entry(Names::net(self, n)).or_insert(n);
                }
            }
            let mut out: Vec<(u32, String)> = pending
                .into_iter()
                .filter(|(own, _)| !by_name.contains_key(own))
                .filter_map(|(own, flat)| Some((*by_name.get(&flat)?, own)))
                .collect();
            out.sort_unstable();
            out.dedup();
            out
        })
    }

    /// The names of the record that stand for design net `n`, with it.
    fn alias_names(&self, n: u32) -> impl Iterator<Item = &(u32, String)> {
        // Never builds the table: a lookup of a net name does, and no name was looked up before.
        let all = self.net_aliases.get().map_or(&[][..], Vec::as_slice);
        let lo = all.partition_point(|a| a.0 < n);
        all[lo..].iter().take_while(move |a| a.0 == n)
    }

    /// The name `scope/port[bit]` of `pin` when it is the output pin of a boundary buffer.
    fn boundary_alias(&self, pin: SrcPin) -> Option<String> {
        if self.aliases().is_empty() {
            return None;
        }
        let name = self.pin_name(pin);
        let (cell, _) = craft_core::hier_name::split_pin(&name)?;
        let alias = self.aliases().get(cell)?;
        matches!(self.pin_rec(pin.0), Ok(Some(r)) if r.kind.role() == PinRole::Driver)
            .then(|| alias.clone())
    }

    /// The output pins of the boundary buffers of the record with the names they are found by,
    /// ascending by pin. One lookup of each buffer in the exact cell names.
    fn buffer_outs(&self) -> &[(u32, String)] {
        self.buffer_outs.get_or_init(|| {
            let mut out = Vec::new();
            if self.aliases().is_empty() {
                return out;
            }
            let cells = self.literal_names(QueryKind::Cell);
            for cell in self.aliases().keys() {
                for o in cells.get(cell) {
                    let ObjRef::Cell(c) = o else { continue };
                    let inst = InstId::new(self.flat.cell_inst[c as usize]);
                    for p in self.d.pins_of(inst) {
                        if let Some(alias) = self.boundary_alias(SrcPin(p.raw())) {
                            out.push((p.raw(), alias));
                        }
                    }
                }
            }
            out.sort_unstable();
            out
        })
    }

    /// The exact names of the objects of `kind`, built on first use.
    ///
    /// The cost is one name for each object of the kind (6.8 million for the pins of a design of
    /// 870 thousand cells), about 32 bytes and the text of the name each, held once. The names
    /// are made in parallel in tasks of `NAME_CHUNK` rows of the table of the kind, each task
    /// filtering its own rows; the lists of the tasks are joined in order (a copy of the list
    /// and the one serial part, linear and small against the names) and sorted with the stable
    /// parallel sort, so the index is the same at any thread count.
    ///
    /// The index is a `OnceLock` and the tasks run on the pool: a task must never ask for the
    /// index of its own kind (it would wait for the build that waits for it). The tasks only
    /// read rows and make names, and the one nested index, the cells that `buffer_outs` reads,
    /// is asked for outside the tasks, before them.
    fn literal_names(&self, kind: QueryKind) -> &NameIndex {
        self.literal[kind as usize].get_or_init(|| self.build_names(kind, NAME_CHUNK))
    }

    /// [`NetlistSource::literal_names`] with the size of a task, for the tests that compare
    /// many tasks with one.
    pub(crate) fn build_names(&self, kind: QueryKind, chunk: usize) -> NameIndex {
        let items = match kind {
            QueryKind::Pin => {
                // Resolve the cells of the buffer aliases first (see the note above).
                let outs = self.buffer_outs();
                let mut items = Self::names_in_chunks(self.flat.pin_base as usize, chunk, |p| {
                    let p = u32::try_from(p).ok()?;
                    self.leaf_pin(p)?;
                    let o = ObjRef::Pin(SrcPin(p));
                    Some((self.name(o), o))
                });
                // The output pin of a boundary buffer is also found by the pin of the scope.
                items.extend(
                    outs.iter()
                        .map(|(p, a)| (a.clone(), ObjRef::Pin(SrcPin(*p)))),
                );
                items
            }
            QueryKind::Cell | QueryKind::Register => {
                let reg = kind == QueryKind::Register;
                Self::names_in_chunks(self.flat.cell_inst.len(), chunk, |c| {
                    let c = u32::try_from(c).ok()?;
                    (self.cell_alive(c) && (!reg || self.is_register(c))).then(|| {
                        let o = ObjRef::Cell(c);
                        (self.name(o), o)
                    })
                })
            }
            QueryKind::Net => {
                let nets = usize::try_from(self.d.nets.len()).unwrap_or(usize::MAX);
                let mut items = Self::names_in_chunks(nets, chunk, |n| {
                    let f = self.flat.flat_net[n];
                    let n = u32::try_from(n).ok()?;
                    (f != NONE).then(|| (Names::net(self, n), ObjRef::Net(f)))
                });
                // A net a flatten joined is also found by the name its scope gave it.
                items.extend(self.net_aliases().iter().filter_map(|(n, name)| {
                    let f = self.flat.flat_net[*n as usize];
                    (f != NONE).then(|| (name.clone(), ObjRef::Net(f)))
                }));
                items
            }
            QueryKind::Port => self.named_objects(kind).collect(),
        };
        NameIndex::new(items)
    }

    /// `f(row)` for the rows `0..rows`, in tasks of `chunk` rows, joined in row order.
    fn names_in_chunks(
        rows: usize,
        chunk: usize,
        f: impl Fn(usize) -> Option<(String, ObjRef)> + Sync,
    ) -> Vec<(String, ObjRef)> {
        let chunk = chunk.max(1);
        let parts = craft_kernel::map_range(rows.div_ceil(chunk), |t| {
            (t * chunk..rows.min((t + 1) * chunk))
                .filter_map(&f)
                .collect::<Vec<_>>()
        });
        let mut out = Vec::with_capacity(parts.iter().map(Vec::len).sum());
        for p in parts {
            out.extend(p);
        }
        out
    }

    /// The first difference of the numbering of the flat nets from that of `fresh`, a source
    /// made from the same design: the root of each flat net and the flat net of each design
    /// net. (A removed cell keeps its index until its row goes, so cells are not compared.)
    pub(crate) fn numbering_difference(&self, fresh: &NetlistSource) -> Option<String> {
        let (a, b) = (&self.flat, &fresh.flat);
        if a.net_root != b.net_root || a.net_name != b.net_name || a.depth != b.depth {
            let what = if a.net_root != b.net_root {
                "the roots"
            } else if a.net_name != b.net_name {
                "the names"
            } else {
                "the levels of the modules"
            };
            return Some(format!("{what} of the flat nets differ"));
        }
        if let Some(n) = (0..a.flat_net.len().max(b.flat_net.len())).find(|&n| {
            a.flat_net.get(n).copied().unwrap_or(NONE) != b.flat_net.get(n).copied().unwrap_or(NONE)
        }) {
            return Some(format!("the flat net of design net {n} differs"));
        }
        None
    }

    /// The first difference of the caches this source made (the design nets of each flat
    /// net, the exact names by kind) from those of `fresh`, a source made from the same design.
    pub(crate) fn cache_difference(&self, fresh: &NetlistSource) -> Option<String> {
        if let Some(b) = &self.boundary
            && *b != Boundary::new(&fresh.d, &fresh.flat.prefix)
        {
            return Some("the joins across module boundaries differ".to_owned());
        }
        if let Some(m) = self.members.get()
            && m != fresh.members_table()
        {
            return Some("the design nets of the flat nets differ".to_owned());
        }
        // Cells are numbered otherwise after a removal (see `numbering_difference`).
        for kind in [QueryKind::Port, QueryKind::Pin, QueryKind::Net] {
            let Some(mine) = self.literal[kind as usize].get() else {
                continue;
            };
            let mine = mine.to_map();
            let sorted = |m: &BTreeMap<String, Vec<ObjRef>>| -> BTreeMap<String, Vec<ObjRef>> {
                m.iter()
                    .map(|(k, v)| {
                        let mut v = v.clone();
                        v.sort_unstable();
                        (k.clone(), v)
                    })
                    .collect()
            };
            let mut theirs: BTreeMap<String, Vec<ObjRef>> = BTreeMap::new();
            for (name, o) in fresh.named_objects(kind) {
                theirs.entry(name).or_default().push(o);
            }
            if sorted(&mine) != sorted(&theirs) {
                return Some(format!("the exact names of kind {kind:?} differ"));
            }
        }
        None
    }

    /// The number of flat nets.
    pub(crate) fn net_count(&self) -> usize {
        self.flat.net_root.len()
    }

    /// The ID of the first top port: the number of pin rows.
    pub(crate) fn pin_base(&self) -> u32 {
        self.flat.pin_base
    }

    /// The instance rows of the leaf cells the source holds, ascending: the cells of the
    /// netlist in instance order, whatever the order a topology edit gave the flat cells. In
    /// parallel.
    pub(crate) fn leaf_instances(&self) -> Vec<u32> {
        let live = craft_kernel::compact(self.flat.cell_inst.len(), |c| {
            u32::try_from(c).is_ok_and(|c| self.cell_alive(c))
        });
        let mut insts =
            craft_kernel::map_range(live.len(), |i| self.flat.cell_inst[live[i] as usize]);
        craft_kernel::sort_by_key(&mut insts, |&i| i);
        insts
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
                    "pin `{}` {why} of cell `{}`",
                    craft_core::hier_name::object(&self.inst_name(inst), port),
                    master.name
                ),
            )
        };
        let (lib_pin, kind) = master
            .pins
            .iter()
            .enumerate()
            .find(|(_, mp)| mp.name == **port)
            .and_then(|(i, mp)| u16::try_from(i).ok().map(|i| (i, PinKind::of_master(mp))))
            .ok_or_else(|| bad("is not a pin"))?;
        let kind = kind.ok_or_else(|| bad("is an internal pin"))?;
        Ok(Some(SrcPinRec {
            id: SrcPin(p),
            kind,
            cell: Some(cell),
            lib_pin: Some(lib_pin),
        }))
    }

    fn libs(&self) -> Option<&Arc<craft_db::LibSet>> {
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
        format!("{base}{}", self.d.inst_name(i))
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

    fn adj(&self) -> &HierAdj {
        self.hier_adj.get_or_init(|| {
            let d = &self.d;
            let mut ports_of_net: std::collections::HashMap<u32, Vec<u32>> =
                std::collections::HashMap::new();
            let mut port_by = std::collections::HashMap::new();
            for p in 0..d.ports.len() {
                let id = PortId::new(p);
                if !d.ports.is_alive(id) {
                    continue;
                }
                if let Some(n) = d.ports.net_of(id) {
                    ports_of_net.entry(n.raw()).or_default().push(p);
                }
                port_by
                    .entry((
                        d.ports.module.get(p).raw(),
                        d.ports.name.get(p).raw(),
                        d.ports.bit_of(id).unwrap_or(i32::MIN),
                    ))
                    .or_insert(p);
            }
            let mut adj = HierAdj {
                pins: d.net_pins(),
                ports_of_net,
                port_by,
                walk: Graph::default(),
            };
            // A module has one instance: a shared module is refused when the source is built.
            let mut leaves: Vec<(u32, Leaf)> = Vec::new();
            let mut edges: Vec<Edge> = Vec::new();
            for p in 0..self.flat.pin_base {
                if !*d.pins.alive.get(p) {
                    continue;
                }
                let Some(net) = *d.pins.net.get(p) else {
                    continue;
                };
                if self.leaf_pin(p).is_some() {
                    leaves.push((
                        net.raw(),
                        Leaf {
                            scope: 0,
                            inst: d.pins.inst.get(p).raw(),
                            pin: p,
                        },
                    ));
                } else if let Some(port) = self.port_of_pin(&adj, p)
                    && let Some(inner) = d.ports.net_of(PortId::new(port))
                {
                    let dir = *d.ports.dir.get(port);
                    edges.push(Edge {
                        outer: net.raw(),
                        inner: inner.raw(),
                        input: dir != PortDir::Output,
                        output: dir != PortDir::Input,
                        scope: 0,
                        pin: p,
                    });
                }
            }
            let top_ports: Vec<(u32, u32)> = (0..d.ports.len())
                .filter(|&p| {
                    let id = PortId::new(p);
                    d.ports.is_alive(id)
                        && Some(*d.ports.module.get(p)) == d.top
                        && *d.ports.dir.get(p) != PortDir::Input
                })
                .filter_map(|p| d.ports.net_of(PortId::new(p)).map(|n| (n.raw(), p)))
                .collect();
            adj.walk = Graph::new(d.nets.len() as usize, &leaves, &edges, &top_ports);
            adj
        })
    }

    /// The port of the module of an instance that pin `p` is on.
    fn port_of_pin(&self, adj: &HierAdj, p: u32) -> Option<u32> {
        let inst = self.d.pins.inst.get(p).raw();
        let MasterRef::Module(m) = *self.d.insts.master.get(inst) else {
            return None;
        };
        let bit = self
            .d
            .pins
            .bit_of(craft_core::id::PinId::new(p))
            .unwrap_or(i32::MIN);
        adj.port_by
            .get(&(m.raw(), self.d.pins.port.get(p).raw(), bit))
            .copied()
    }

    fn pin_dir(&self, adj: &HierAdj, p: u32) -> HierDir {
        match self.port_of_pin(adj, p).map(|q| *self.d.ports.dir.get(q)) {
            Some(PortDir::Output) => HierDir::Output,
            Some(PortDir::Inout) => HierDir::Inout,
            _ => HierDir::Input,
        }
    }

    /// The boundary pins of the module instances that `design.flatten` removed, from the record
    /// of the hierarchy: one row per pin of an instance below the top, named by the path of
    /// the instance and the port, on the flat net that the net of the pin in the parent
    /// is part of. A row has no pin of the design (`pin` is `NONE`): its far side is read from
    /// the path ([`NetlistSource::recorded_far`]).
    fn recorded_pins(&self, rec: &craft_db::HierRecord, m: &mut BTreeMap<String, Vec<HierRow>>) {
        let mut by_name: std::collections::HashMap<String, u32> = std::collections::HashMap::new();
        for n in 0..self.d.nets.len() {
            let f = self.flat.flat_net[n as usize];
            if f != NONE {
                by_name.entry(Names::net(self, n)).or_insert(f);
            }
        }
        let nets: std::collections::HashMap<(u32, u32, Option<i32>), usize> = rec
            .nets()
            .iter()
            .enumerate()
            .map(|(row, n)| ((n.inst, n.name, n.bit), row))
            .collect();
        let dirs: std::collections::HashMap<(u32, u32, Option<i32>), u8> = rec
            .ports()
            .iter()
            .map(|p| ((p.inst, p.name, p.bit), p.dir))
            .collect();
        // One row for each pin of an instance below the top, as the hierarchical design had: a
        // port that the parent leaves unconnected has none.
        for (row, p) in (0_u32..).zip(rec.pins()) {
            let at = craft_core::id::ScopeId::new(p.inst);
            if !self.d.scopes.contains(at) {
                continue;
            }
            let Some(mut parent) = self.d.scopes.parent_of(at) else {
                continue;
            };
            // The nets of the record are those of the kept scopes and the top: the net of the
            // pin is named in the nearest kept scope above (a dissolved scope has no rows).
            while !parent.is_root()
                && self.d.scopes.state_of(parent) != craft_db::hierarchy::ScopeState::Kept
            {
                parent = self
                    .d
                    .scopes
                    .parent_of(parent)
                    .unwrap_or(craft_core::id::ScopeId::ROOT);
            }
            if p.inst == 0 {
                continue;
            }
            let Some(local) = p.local else { continue };
            let Some(&net_row) = nets.get(&(parent.raw(), local.0, local.1)) else {
                continue;
            };
            let (name, bit) = rec.flat_key(&self.d, net_row);
            let key = bit.map_or_else(
                || name.clone(),
                |b| craft_core::names::bus_bit_name(&name, b),
            );
            let Some(&flat) = by_name.get(&key) else {
                continue;
            };
            let path = craft_db::hierarchy::scope_path(&self.d, p.inst).unwrap_or_default();
            let mut pin = super::join_pin(path, rec.str(p.name));
            if let Some(b) = p.bit {
                pin = craft_core::names::bus_bit_name(&pin, b);
            }
            let dir = match dirs.get(&(p.inst, p.name, p.bit)) {
                Some(0) | None => HierDir::Input,
                Some(1) => HierDir::Output,
                Some(_) => HierDir::Inout,
            };
            m.entry(pin).or_default().push(HierRow {
                flat,
                pin: NONE,
                record: row,
                dir,
            });
        }
    }

    /// The boundary pins of the record by name, built on the first use.
    fn recorded_rows(&self, rec: &craft_db::HierRecord) -> &BTreeMap<String, Vec<HierRow>> {
        self.hier_rec.get_or_init(|| {
            let mut m = BTreeMap::new();
            self.recorded_pins(rec, &mut m);
            m
        })
    }

    /// The pins of module instances by name, built on the first use.
    fn hier_rows(&self) -> &BTreeMap<String, Vec<HierRow>> {
        self.hier.get_or_init(|| {
            let mut m: BTreeMap<String, Vec<HierRow>> = BTreeMap::new();
            let adj = self.adj();
            for p in 0..self.flat.pin_base {
                if !*self.d.pins.alive.get(p) || self.leaf_pin(p).is_some() {
                    continue;
                }
                let Some(net) = *self.d.pins.net.get(p) else {
                    continue;
                };
                let flat = self.flat.flat_net[net.raw() as usize];
                if flat != NONE {
                    // A bit of a vector port is named with its bit, as in the constraints.
                    let mut name = self.pin_name(SrcPin(p));
                    if let Some(b) = self.d.pins.bit_of(craft_core::id::PinId::new(p)) {
                        name = craft_core::names::bus_bit_name(&name, b);
                    }
                    let dir = self.pin_dir(adj, p);
                    m.entry(name).or_default().push(HierRow {
                        flat,
                        pin: p,
                        record: NONE,
                        dir,
                    });
                }
            }
            m
        })
    }

    /// The far side of a recorded boundary pin ([`NetlistSource::recorded_pins`]): the sinks that
    /// the record lists for it, the pins that were behind it when the border was removed. A
    /// sink that a pass put behind a repeater since is the input of the repeater when
    /// everything behind the repeater is listed too ([`NetlistSource::reached`]). A sink that is
    /// a pin of a kept block is what is below that pin.
    ///
    /// # Errors
    /// The reason when a listed sink is no longer in the netlist, or is on a net that does not
    /// lead back to the net of the pin through repeaters that serve only listed sinks.
    fn recorded_far(&self, h: &HierPin) -> Result<Far, String> {
        let Some(rec) = craft_db::hierarchy::scoped(&self.d) else {
            return Err("the netlist has no record of the hierarchy".to_owned());
        };
        let mut found: Vec<SrcPin> = Vec::new();
        let mut out: Vec<SrcPin> = Vec::new();
        let mut gone: Vec<(String, Option<i32>)> = Vec::new();
        // The names looked up, which an edit that adds or removes an object of one of them
        // changes the answer of.
        let mut names: Vec<(QueryKind, bool, String)> = Vec::new();
        let mut inner_nets: Vec<u32> = Vec::new();
        for s in rec.sinks_of(h.record) {
            let name = rec.str(s.name);
            let Some(cell) = rec.sink_cell(&self.d, s) else {
                // A port of the top module, named with its bit as a constraint writes it.
                let text = s.bit.map_or_else(
                    || name.to_owned(),
                    |b| craft_core::names::bus_bit_name(name, b),
                );
                names.push((QueryKind::Port, false, text.clone()));
                let ports = self.literal_names(QueryKind::Port);
                let p = ports
                    .get(&text)
                    .into_iter()
                    .find_map(src_pin)
                    .ok_or_else(|| format!("the sink port `{text}` is gone"))?;
                found.push(p);
                continue;
            };
            let text = super::join_pin(&cell, name);
            names.push((QueryKind::Pin, false, text.clone()));
            if let Some(p) = self.sink_leaf(&text, s.bit) {
                found.push(p);
                continue;
            }
            // A pin of a block that stays a module: what is below it.
            let key = s
                .bit
                .map_or(text.clone(), |b| craft_core::names::bus_bit_name(&text, b));
            names.push((QueryKind::Pin, true, key.clone()));
            let Some(row) = self.hier_rows().get(&key).and_then(|v| v.first()) else {
                // No pin of the netlist: a pass may have removed the cell.
                gone.push((text, s.bit));
                continue;
            };
            let below = HierPin {
                name: key,
                net: row.flat,
                pin: row.pin,
                record: NONE,
                dir: row.dir,
            };
            let inner = self.hier_far(&below)?;
            out.extend(inner.pins);
            inner_nets.extend(inner.nets);
            names.extend(inner.names);
        }
        let listed: std::collections::HashSet<u32> = found.iter().map(|p| p.0).collect();
        if !gone.is_empty() {
            // All against the sinks the record lists, before any of them is added.
            let mut took: Vec<SrcPin> = Vec::new();
            for (text, bit) in &gone {
                took.extend(self.took_place(
                    text,
                    *bit,
                    h,
                    &listed,
                    &mut names,
                    &mut inner_nets,
                )?);
            }
            found.extend(took);
        }
        let listed: std::collections::HashSet<u32> = found.iter().map(|p| p.0).collect();
        let mut nets: Vec<u32> = inner_nets;
        let mut climb = Climb::default();
        for p in found {
            let at = self
                .reached(p, h.net, &listed, &mut climb, &mut nets)
                .ok_or_else(|| {
                    format!(
                        "the sink `{}` is no longer on the net of the pin, or a repeater in \
                     front of it also serves a sink that was not behind the pin",
                        self.pin_name(p)
                    )
                })?;
            out.push(at);
        }
        out.sort_unstable();
        out.dedup();
        nets.sort_unstable();
        nets.dedup();
        names.sort_unstable();
        names.dedup();
        Ok(Far {
            pins: out,
            nets,
            names,
        })
    }

    /// The pin of the netlist that the listed sink `text` (a cell pin, with its bit) is.
    fn sink_leaf(&self, text: &str, bit: Option<i32>) -> Option<SrcPin> {
        self.literal_names(QueryKind::Pin)
            .get(text)
            .into_iter()
            .filter_map(src_pin)
            .find(|p| bit.is_none() || self.d.pins.bit_of(craft_core::id::PinId::new(p.0)) == bit)
    }

    /// The net of a pin of a cell that a pass removed: the row of a removed cell keeps its pins
    /// and their nets (`Txn::delete_inst`).
    fn removed_pin_net(&self, cell: &str, pin: &str, bit: Option<i32>) -> Option<u32> {
        let removed = self.removed.get_or_init(|| {
            (0..self.d.insts.len())
                .filter(|&i| !*self.d.insts.alive.get(i))
                .map(|i| (self.inst_name(i), i))
                .collect()
        });
        let inst = *removed.get(cell)?;
        // The pins of the cell, the live and the removed, from the last.
        let mut p = *self.d.insts.last_pin.get(inst);
        while p != u32::MAX {
            if &**self.d.names.get(self.d.pins.port.get(p).raw()) == pin
                && self.d.pins.bit_of(craft_core::id::PinId::new(p)) == bit
            {
                return self.flat_net_of((*self.d.pins.net.get(p))?);
            }
            p = *self.d.pins.prev_in_inst.get(p);
        }
        None
    }

    /// The pins that took the place of the listed sink `text`, a pin of a cell that a pass
    /// removed (`remove_buffers`: the sinks of the cell move to the net of its input): the sinks
    /// of the net the removed pin was on that nobody lists. A sink that a pin of the record on
    /// the same net lists does not count, it is behind that pin. Further sinks of the net that
    /// the record lists in none of its pins are taken as the sinks of the removed cell: the
    /// record cannot tell them apart.
    ///
    /// # Errors
    /// The reason when the cell is not known as removed, its pin was on no net, or no sink took
    /// its place.
    fn took_place(
        &self,
        text: &str,
        bit: Option<i32>,
        h: &HierPin,
        listed: &std::collections::HashSet<u32>,
        names: &mut Vec<(QueryKind, bool, String)>,
        nets: &mut Vec<u32>,
    ) -> Result<Vec<SrcPin>, String> {
        let gone = || format!("the sink pin `{text}` is gone");
        let (cell, pin) = craft_core::hier_name::split_pin(text).ok_or_else(gone)?;
        let net = self.removed_pin_net(cell, pin, bit).ok_or_else(gone)?;
        // The net of the removed pin, and the pins on it, are read.
        nets.push(net);
        let rec = craft_db::hierarchy::scoped(&self.d).ok_or_else(gone)?;
        // What the other pins on this net list.
        let mut others: std::collections::HashSet<u32> = std::collections::HashSet::new();
        for row in self.recorded_rows(rec).values().flatten() {
            if row.record == NONE || row.record == h.record || row.flat != h.net {
                continue;
            }
            for s in rec.sinks_of(row.record) {
                if let Some(c) = rec.sink_cell(&self.d, s) {
                    let t = super::join_pin(&c, rec.str(s.name));
                    others.extend(self.sink_leaf(&t, s.bit).map(|p| p.0));
                    names.push((QueryKind::Pin, false, t));
                }
            }
        }
        let adj = self.adj();
        let mut out: Vec<SrcPin> = Vec::new();
        for &member in self.members_of(net) {
            for q in adj.pins.row(member as usize) {
                let q = q.raw();
                if self.leaf_pin(q).is_some()
                    && matches!(self.pin_rec(q), Ok(Some(r)) if matches!(r.kind.role(), PinRole::Sink | PinRole::DriverIfAlone))
                    && !listed.contains(&q)
                    && !others.contains(&q)
                {
                    out.push(SrcPin(q));
                }
            }
            for &port in adj.ports_of_net.get(&member).into_iter().flatten() {
                let q = self.flat.pin_base + port;
                if *self.d.ports.dir.get(port) != PortDir::Input
                    && !listed.contains(&q)
                    && !others.contains(&q)
                {
                    out.push(SrcPin(q));
                }
            }
        }
        out.sort_unstable();
        out.dedup();
        if out.is_empty() {
            return Err(gone());
        }
        Ok(out)
    }

    /// The pin to use for sink `sink` of a pin on flat net `net`: the sink if it is on the net,
    /// else the input of the repeater (buffer or inverter, [`craft_db::library::Master::repeater`])
    /// that drives its net, and so on until the net is reached. A repeater is taken only when
    /// every sink in its fanout is in `listed`; else the far side would hold sinks that were
    /// not behind the pin. `None` when a driver is not a repeater, the cone is not listed or the
    /// chain does not reach the net. The nets that were read go to `nets`, once each. What is
    /// learned about a net (its repeater input, whether its cone is listed) is kept in `climb`,
    /// so a tree of repeaters is read once and not once for each sink behind it.
    fn reached(
        &self,
        sink: SrcPin,
        net: u32,
        listed: &std::collections::HashSet<u32>,
        climb: &mut Climb,
        nets: &mut Vec<u32>,
    ) -> Option<SrcPin> {
        let mut at = sink;
        // A chain is at most as long as the number of cells; a longer one is a loop.
        for _ in 0..=self.flat.cell_inst.len() {
            let n = self.net_of(at)?;
            if n == net {
                return Some(at);
            }
            let up = if let Some(&up) = climb.up.get(&n) {
                up
            } else {
                nets.push(n);
                let up = self.repeater_input(n, listed, climb, nets);
                climb.up.insert(n, up);
                up
            };
            at = up?;
        }
        None
    }

    /// The input of the repeater that drives net `n`, when it is the only driver and every sink
    /// behind it is listed.
    fn repeater_input(
        &self,
        n: u32,
        listed: &std::collections::HashSet<u32>,
        climb: &mut Climb,
        nets: &mut Vec<u32>,
    ) -> Option<SrcPin> {
        let adj = self.adj();
        {
            let mut driver: Option<u32> = None;
            for &member in self.members_of(n) {
                for q in adj.pins.row(member as usize) {
                    let q = q.raw();
                    if self.leaf_pin(q).is_some()
                        && matches!(self.pin_rec(q), Ok(Some(r)) if r.kind.role() == PinRole::Driver)
                        && driver.replace(q).is_some()
                    {
                        return None;
                    }
                }
            }
            let inst = *self.d.pins.inst.get(driver?);
            let (_, master) = self.master_of(inst.raw())?;
            let rep = master.repeater()?;
            if !self.cone_listed(n, listed, climb, nets) {
                return None;
            }
            let input = self.d.pins_of(inst).into_iter().find(
                |p| matches!(self.pin_rec(p.raw()), Ok(Some(r)) if r.lib_pin == Some(rep.input)),
            )?;
            Some(SrcPin(input.raw()))
        }
    }

    /// Whether every sink on flat net `n`, and behind the repeaters on it, is in `listed`.
    fn cone_listed(
        &self,
        n: u32,
        listed: &std::collections::HashSet<u32>,
        climb: &mut Climb,
        nets: &mut Vec<u32>,
    ) -> bool {
        if let Some(&done) = climb.cone.get(&n) {
            return done;
        }
        // A net on its own path is taken as listed: a loop adds no sink.
        climb.cone.insert(n, true);
        nets.push(n);
        let all = self.cone_sinks_listed(n, listed, climb, nets);
        climb.cone.insert(n, all);
        all
    }

    fn cone_sinks_listed(
        &self,
        n: u32,
        listed: &std::collections::HashSet<u32>,
        climb: &mut Climb,
        nets: &mut Vec<u32>,
    ) -> bool {
        let adj = self.adj();
        for &member in self.members_of(n) {
            for q in adj.pins.row(member as usize) {
                let q = q.raw();
                if self.leaf_pin(q).is_none() {
                    continue;
                }
                let Ok(Some(r)) = self.pin_rec(q) else {
                    return false;
                };
                if matches!(r.kind.role(), PinRole::Driver | PinRole::Unknown) {
                    continue;
                }
                if listed.contains(&q) {
                    continue;
                }
                let inst = *self.d.pins.inst.get(q);
                let rep = self
                    .master_of(inst.raw())
                    .and_then(|(_, m)| m.repeater())
                    .filter(|rep| r.lib_pin == Some(rep.input));
                if let Some(rep) = rep {
                    let out = self.d.pins_of(inst).into_iter().find(|p| {
                        matches!(self.pin_rec(p.raw()), Ok(Some(o)) if o.lib_pin == Some(rep.output))
                    });
                    match out.and_then(|o| self.net_of(SrcPin(o.raw()))) {
                        Some(next) if self.cone_listed(next, listed, climb, nets) => {}
                        _ => return false,
                    }
                } else {
                    return false;
                }
            }
            for &port in adj.ports_of_net.get(&member).into_iter().flatten() {
                if *self.d.ports.dir.get(port) != PortDir::Input
                    && !listed.contains(&(self.flat.pin_base + port))
                {
                    return false;
                }
            }
        }
        true
    }

    fn pin_name(&self, pin: SrcPin) -> String {
        if pin.0 >= self.flat.pin_base {
            return self.port_name(pin.0 - self.flat.pin_base);
        }
        let inst = self.d.pins.inst.get(pin.0).raw();
        super::join_pin(
            &self.inst_name(inst),
            self.d.names.get(self.d.pins.port.get(pin.0).raw()),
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
    pub(super) fn named_objects(
        &self,
        kind: QueryKind,
    ) -> Box<dyn Iterator<Item = (String, ObjRef)> + '_> {
        if kind == QueryKind::Net {
            // A net a flatten joined is also found by the name its scope gave it.
            let aliases = self.net_aliases().iter().filter_map(|(n, name)| {
                let f = self.flat.flat_net[*n as usize];
                (f != NONE).then(|| (name.clone(), ObjRef::Net(f)))
            });
            return Box::new(
                (0..self.d.nets.len())
                    .filter(|&n| self.flat.flat_net[n as usize] != NONE)
                    .map(|n| {
                        (
                            Names::net(self, n),
                            ObjRef::Net(self.flat.flat_net[n as usize]),
                        )
                    })
                    .chain(aliases),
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
        if kind == QueryKind::Pin {
            // The output pin of a boundary buffer is also found by the pin of the scope.
            return Box::new(
                self.objects_of(kind).map(|o| (self.name(o), o)).chain(
                    self.buffer_outs()
                        .iter()
                        .map(|(p, a)| (a.clone(), ObjRef::Pin(SrcPin(*p)))),
                ),
            );
        }
        Box::new(self.objects_of(kind).map(|o| (self.name(o), o)))
    }

    /// `at` plus half of `off2`, rounded down: the place of an I/O pin, which has no master.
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
        let name = self.d.net_name(name_id);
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
        // The exact names, sorted: a literal is a lookup, and the names a pattern can match start
        // with its literal prefix, which is a range of them.
        let map = self.literal_names(kind);
        let mut hits: Vec<ObjRef> = super::names_matching(map, pattern, budget)?
            .into_iter()
            .map(|(_, o)| *o)
            .collect();
        // A net found by several member names is reported once.
        hits.sort_unstable();
        hits.dedup();
        Ok(hits)
    }

    fn hier_pins(&self, pattern: &Pattern, budget: &mut u64) -> Result<Vec<HierPin>, Diagnostic> {
        let map = self.hier_rows();
        let mut hits: Vec<HierPin> = Vec::new();
        let mut scan = |map: &BTreeMap<String, Vec<HierRow>>| -> Result<(), Diagnostic> {
            hits.extend(
                super::names_matching(map, pattern, budget)?
                    .into_iter()
                    .map(|(name, r)| HierPin {
                        name: name.to_owned(),
                        net: r.flat,
                        pin: r.pin,
                        record: r.record,
                        dir: r.dir,
                    }),
            );
            Ok(())
        };
        scan(map)?;
        // The pins of a flatten that removed them, from the record of the hierarchy. They are
        // as many as the pins of all the instances, so a name without a `/` that starts with a
        // wildcard does not scan them: a pin of an instance has a path.
        if let Some(rec) = craft_db::hierarchy::scoped(&self.d)
            && craft_core::hier_name::has_sep(pattern.as_str())
        {
            scan(self.recorded_rows(rec))?;
        }
        hits.sort_unstable();
        hits.dedup();
        Ok(hits)
    }

    fn boundary_input_net(&self, out: SrcPin) -> Option<Option<u32>> {
        self.buffer_outs()
            .binary_search_by_key(&out.0, |e| e.0)
            .ok()?;
        let inst = *self.d.pins.inst.get(out.0);
        let input =
            self.d.pins_of(inst).into_iter().find(
                |p| matches!(self.pin_rec(p.raw()), Ok(Some(r)) if r.kind == PinKind::CellIn),
            );
        Some(input.and_then(|p| self.net_of(SrcPin(p.raw()))))
    }

    fn boundary_output_net(&self, out: SrcPin) -> Option<u32> {
        self.buffer_outs()
            .binary_search_by_key(&out.0, |e| e.0)
            .ok()?;
        self.net_of(out)
    }

    fn pins_chosen_before(&self, file: u32) -> bool {
        let Some(seen) =
            craft_db::hierarchy::scoped(&self.d).and_then(craft_db::HierRecord::pin_files)
        else {
            return false;
        };
        // The record counts the files of every mode, and the timer reads the files of one.
        let cons = &self.d.constraints;
        let stored = if cons.modes().len() <= 1 {
            Some(file)
        } else {
            self.mode
                .clone()
                .or_else(|| craft_db::scenarios::timed_mode(&self.d))
                .and_then(|m| cons.stored_file(&m, file))
        };
        stored.is_some_and(|f| f >= seen)
    }

    fn dissolved_pin_scope(&self, pattern: &Pattern) -> Option<String> {
        craft_db::hierarchy::scoped(&self.d)?;
        // The scope of the pin is the part of the pattern before its last separator, and it
        // must be written out: `u1/clk_o` and `u1/clk_*` name the scope `u1`, while `u*/clk_o`
        // and `u1/g*/CK` (a wildcard in a cell name) name no scope.
        let (scope, _) = craft_core::hier_name::split_leaf(pattern.as_str());
        let scope = Pattern::parse(scope?).literal()?;
        let index = self.scope_index.get_or_init(|| {
            craft_db::TopScopes::of(&self.d)
                .by_path()
                .into_iter()
                .map(|(path, id)| (path.to_owned(), id.raw()))
                .collect()
        });
        let row = *index.get(scope.as_str())?;
        (self.d.scopes.state_of(craft_core::id::ScopeId::new(row))
            == craft_db::hierarchy::ScopeState::Dissolved)
            .then_some(scope)
    }

    fn hier_far(&self, h: &HierPin) -> Result<Far, String> {
        if h.pin == NONE {
            return self.recorded_far(h);
        }
        let mut out: Vec<SrcPin> = self
            .adj()
            .walk
            .behind(0, h.pin)
            .into_iter()
            .map(|k| match k {
                Sink::Leaf(l) => SrcPin(l.pin),
                Sink::Port(p) => SrcPin(self.flat.pin_base + p),
            })
            .collect();
        out.sort_unstable();
        out.dedup();
        Ok(Far {
            pins: out,
            nets: Vec::new(),
            names: Vec::new(),
        })
    }

    fn name(&self, obj: ObjRef) -> String {
        match obj {
            ObjRef::Port(p) | ObjRef::Pin(p) => self.pin_name(p),
            ObjRef::Cell(c) => self.inst_name(self.flat.cell_inst[c as usize]),
            ObjRef::Net(n) => Names::net(self, self.flat.net_name[n as usize]),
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
            ObjRef::Pin(pin) => {
                let mut names = vec![self.name(obj)];
                names.extend(self.boundary_alias(pin));
                return names;
            }
            ObjRef::Cell(_) => return vec![self.name(obj)],
        };
        let members = self.members_table();
        let mut names: Vec<String> = members
            .get(n as usize)
            .map(|v| v.iter().map(|&d| Names::net(self, d)).collect())
            .unwrap_or_default();
        for &m in members.get(n as usize).into_iter().flatten() {
            names.extend(self.alias_names(m).map(|(_, a)| a.clone()));
        }
        names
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
        super::input_build::parallel_input(
            super::input_build::SourceView {
                d: &self.d,
                flat: &self.flat,
            },
            job,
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

    fn location(&self, pin: SrcPin, at: &Placed<'_>) -> Option<Point> {
        self.placed_location(at, pin)
    }
}

/// The live instances of `d` that carry the keep flag, ascending.
pub(crate) fn kept_insts(d: &Design) -> Vec<InstId> {
    (0..d.insts.len())
        .map(InstId::new)
        .filter(|&i| d.insts.is_alive(i) && d.insts.keep_of(i))
        .collect()
}
