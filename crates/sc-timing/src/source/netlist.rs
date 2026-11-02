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
use sc_db::hier::{join_nets, module_prefixes};
use sc_db::library::{Master, PinDirection, SeqKind};
use sc_db::{Design, MasterRef, PlaceStatus, PortDir, Snapshot};
use sc_io::glob::Pattern;
use sc_kernel::Job;

use super::{
    CellModel, GraphInput, Names, ObjKinds, ObjRef, ObjectIndex, PinKind, QueryKind, SrcCell,
    SrcNet, SrcPin, SrcPinRec, TimingSource,
};
use crate::codes::{
    INVARIANT, LOOKUP_BUDGET, MULTI_DRIVER, NO_LIBRARY, NO_TOP, PIN_NOT_IN_CELL, SHARED_MODULE,
};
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
    /// The path prefix of each module reached from the top.
    prefix: Vec<Option<String>>,
    /// The instance of each cell, in ascending instance order.
    cell_inst: Vec<u32>,
    /// The cell of each instance, or `NONE`.
    inst_cell: Vec<u32>,
    /// The lowest design net of each flat net, ascending.
    net_root: Vec<u32>,
    /// The flat net of each design net, or `NONE`.
    flat_net: Vec<u32>,
    /// The ports of the top module in ascending order.
    ports: Vec<u32>,
    /// The first I/O pin of each port that has a placed one, or `NONE`; indexed by port.
    port_io: Vec<u32>,
    /// The ID of the first top port: the number of pin rows.
    pin_base: u32,
    /// Exact names by kind, built on the first literal lookup.
    literal: [OnceLock<HashMap<String, Vec<ObjRef>>>; 5],
    /// The live design nets of each flat net, ascending, built on the first use.
    members: OnceLock<Vec<Vec<u32>>>,
}

/// The first placed I/O pin of each port, or `NONE`; indexed by port.
fn port_io(d: &Design) -> Vec<u32> {
    let mut port_io = vec![NONE; d.ports.len() as usize];
    for p in 0..d.io_pins.len() {
        if *d.io_pins.alive.get(p) && *d.io_pins.status.get(p) != PlaceStatus::Unplaced {
            let slot = &mut port_io[d.io_pins.port.get(p).index()];
            if *slot == NONE {
                *slot = p;
            }
        }
    }
    port_io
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
        NetlistSource::from_design(snap.design.clone())
    }

    /// Flattens design `d`.
    ///
    /// # Errors
    /// As [`NetlistSource::new`].
    pub fn from_design(d: Design) -> Result<NetlistSource, Diagnostic> {
        let top = d
            .top
            .ok_or_else(|| Diagnostic::new(NO_TOP, "the design has no top module"))?;
        let prefix = module_prefixes(&d).map_err(|s| {
            Diagnostic::new(
                SHARED_MODULE,
                format!(
                    "instance `{}` is a second instance of module `{}`, or an instance inside \
                     it ({} in all); run design.uniquify",
                    s.inst, s.module, s.count
                ),
            )
        })?;
        let mut classes = join_nets(&d, &prefix);

        let mut inst_cell = vec![NONE; d.insts.len() as usize];
        let mut cell_inst = Vec::new();
        for i in 0..d.insts.len() {
            if d.insts.is_alive(InstId::new(i))
                && prefix[d.insts.parent.get(i).index()].is_some()
                && matches!(*d.insts.master.get(i), MasterRef::LibCell(_))
            {
                inst_cell[i as usize] = count(cell_inst.len());
                cell_inst.push(i);
            }
        }

        if !cell_inst.is_empty() && d.libs.is_none() {
            return Err(Diagnostic::new(
                NO_LIBRARY,
                format!(
                    "the design has {} instances of library cells and no library set",
                    cell_inst.len()
                ),
            ));
        }

        let mut class_index = vec![NONE; d.nets.len() as usize];
        let mut flat_net = vec![NONE; d.nets.len() as usize];
        let mut net_root = Vec::new();
        for n in 0..d.nets.len() {
            if !d.nets.is_alive(NetId::new(n)) || prefix[d.nets.parent.get(n).index()].is_none() {
                continue;
            }
            let root = classes.find(n);
            if class_index[root as usize] == NONE {
                class_index[root as usize] = count(net_root.len());
                net_root.push(root);
            }
            flat_net[n as usize] = class_index[root as usize];
        }

        let ports = d.module_ports(top);
        let port_io = port_io(&d);
        let pin_base = d.pins.len();
        Ok(NetlistSource {
            d,
            prefix,
            cell_inst,
            inst_cell,
            net_root,
            flat_net,
            ports,
            port_io,
            pin_base,
            literal: Default::default(),
            members: OnceLock::new(),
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

    /// The flat net of design net `n`, which is its index in [`GraphInput::nets`].
    pub(crate) fn flat_net_of(&self, n: NetId) -> Option<u32> {
        self.flat_net.get(n.index()).copied().filter(|&f| f != NONE)
    }

    /// The flat net source pin `pin` is on, from the design: a leaf pin's net or a top port's.
    pub(crate) fn net_of(&self, pin: SrcPin) -> Option<u32> {
        let n = if pin.0 >= self.pin_base {
            self.d.ports.net_of(PortId::new(pin.0 - self.pin_base))?
        } else {
            (*self.d.pins.net.get(pin.0))?
        };
        self.flat_net_of(n)
    }

    /// Reads the design of `snap` in place of the one the source was made from. The caller
    /// has checked that the two have the same flat netlist (`incr::dirty::classify`): only
    /// positions, I/O pins, masters of one shape and route segments differ, so the flat
    /// numbering and the name caches stay.
    pub(crate) fn refresh(&mut self, snap: &Snapshot) {
        self.d = snap.design.clone();
        self.port_io = port_io(&self.d);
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
    pub(crate) fn patch(
        &mut self,
        snap: &Snapshot,
        added: &[InstId],
        removed: &[InstId],
        nets_added: &[NetId],
        nets_removed: &[NetId],
    ) -> bool {
        self.d = snap.design.clone();
        let (ni, nn) = (self.d.insts.len(), self.d.nets.len());
        for &i in removed {
            if let Some(c) = self.inst_cell.get_mut(i.index()) {
                *c = NONE;
            }
        }
        // Rows taken away: the last cells and nets.
        while self.cell_inst.last().is_some_and(|&i| i >= ni) {
            self.cell_inst.pop();
        }
        self.inst_cell.resize(ni as usize, NONE);
        for &i in added {
            if self.cell_inst.last().is_none_or(|&l| i.raw() > l) {
                self.inst_cell[i.index()] = count(self.cell_inst.len());
                self.cell_inst.push(i.raw());
            } else if let Ok(c) = self.cell_inst.binary_search(&i.raw()) {
                self.inst_cell[i.index()] = count(c);
            } else {
                return false;
            }
        }
        // The last nets go first.
        for &n in nets_removed.iter().rev() {
            if self.net_root.last() != Some(&n.raw()) {
                return false;
            }
            self.net_root.pop();
        }
        self.flat_net.resize(nn as usize, NONE);
        for &n in nets_added {
            if self.net_root.last().is_some_and(|&l| n.raw() <= l) {
                return false;
            }
            self.flat_net[n.index()] = count(self.net_root.len());
            self.net_root.push(n.raw());
        }
        self.pin_base = self.d.pins.len();
        self.port_io = port_io(&self.d);
        self.literal = Default::default();
        self.members = OnceLock::new();
        true
    }

    /// The number of flat nets.
    pub(crate) fn net_count(&self) -> usize {
        self.net_root.len()
    }

    /// The ID of the first top port: the number of pin rows.
    pub(crate) fn pin_base(&self) -> u32 {
        self.pin_base
    }

    /// Whether cell `c` is an instance of the design: a topology edit may have removed it.
    fn cell_alive(&self, c: u32) -> bool {
        self.cell_inst
            .get(c as usize)
            .is_some_and(|&i| self.inst_cell[i as usize] == c)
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
        let inst = self.cell_inst[cell as usize];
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
        let base = self.prefix[self.d.insts.parent.get(i).index()]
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
        let cell = self.inst_cell[inst.index()];
        (cell != NONE).then_some(cell)
    }

    fn pin_name(&self, pin: SrcPin) -> String {
        if pin.0 >= self.pin_base {
            return self.port_name(pin.0 - self.pin_base);
        }
        let inst = self.d.pins.inst.get(pin.0).raw();
        format!(
            "{}/{}",
            self.inst_name(inst),
            self.d.names.get(self.d.pins.port.get(pin.0).raw())
        )
    }

    fn is_register(&self, cell: u32) -> bool {
        self.master_of(self.cell_inst[cell as usize])
            .and_then(|(_, m)| m.seq.as_ref())
            .is_some_and(|s| matches!(s.kind, SeqKind::Flop | SeqKind::Latch))
    }

    fn objects_of(&self, kind: QueryKind) -> Box<dyn Iterator<Item = ObjRef> + '_> {
        match kind {
            QueryKind::Port => Box::new(
                self.ports
                    .iter()
                    .map(|&p| ObjRef::Port(SrcPin(self.pin_base + p))),
            ),
            QueryKind::Pin => Box::new(
                (0..self.pin_base)
                    .filter(|&p| self.leaf_pin(p).is_some())
                    .map(|p| ObjRef::Pin(SrcPin(p))),
            ),
            QueryKind::Cell => Box::new(
                (0..count(self.cell_inst.len()))
                    .filter(|&c| self.cell_alive(c))
                    .map(ObjRef::Cell),
            ),
            QueryKind::Net => Box::new((0..count(self.net_root.len())).map(ObjRef::Net)),
            QueryKind::Register => Box::new(
                (0..count(self.cell_inst.len()))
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
                    .filter(|&n| self.flat_net[n as usize] != NONE)
                    .map(|n| (Names::net(self, n), ObjRef::Net(self.flat_net[n as usize]))),
            );
        }
        if kind == QueryKind::Port {
            // A bit of a vector port is also found by the name of the vector.
            return Box::new(self.ports.iter().flat_map(|&p| {
                let o = ObjRef::Port(SrcPin(self.pin_base + p));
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
        let base = self.prefix[self.d.nets.parent.get(name_id).index()]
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
            ObjRef::Cell(c) => self.inst_name(self.cell_inst[c as usize]),
            ObjRef::Net(n) => Names::net(self, self.net_root[n as usize]),
        }
    }

    fn all_names(&self, obj: ObjRef) -> Vec<String> {
        let n = match obj {
            ObjRef::Net(n) => n,
            ObjRef::Port(pin) => {
                // Every name the port is found by: its bit name and the vector name.
                let (bit, vector) = self.d.port_names(pin.0 - self.pin_base);
                return std::iter::once(bit).chain(vector).collect();
            }
            _ => return vec![self.name(obj)],
        };
        let members = self.members.get_or_init(|| {
            let mut m = vec![Vec::new(); self.net_root.len()];
            for d in 0..self.d.nets.len() {
                let f = self.flat_net[d as usize];
                if f != NONE {
                    m[f as usize].push(d);
                }
            }
            m
        });
        members
            .get(n as usize)
            .map(|v| v.iter().map(|&d| Names::net(self, d)).collect())
            .unwrap_or_default()
    }

    fn port_kind(&self, pin: SrcPin) -> Option<PinKind> {
        let p = pin.0.checked_sub(self.pin_base)?;
        if self.ports.binary_search(&p).is_err() {
            return None;
        }
        Some(match *self.d.ports.dir.get(p) {
            PortDir::Input => PinKind::InPort,
            PortDir::Inout => PinKind::InOutPort,
            PortDir::Output => PinKind::OutPort,
        })
    }

    fn lib_cell(&self, cell: u32) -> Option<LibCellId> {
        let inst = *self.cell_inst.get(cell as usize)?;
        self.master_of(inst).map(|(id, _)| id)
    }
}

impl TimingSource for NetlistSource {
    #[allow(
        clippy::too_many_lines,
        reason = "one pass over pins, then one over ports"
    )]
    fn input(&self, lib: &PackedLib, job: &Job) -> Result<GraphInput, Diagnostic> {
        job.check()?;
        let d = &self.d;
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
        let mut nets: Vec<SrcNet> = self
            .net_root
            .iter()
            .map(|&r| SrcNet {
                name_id: r,
                driver: None,
                sinks: Vec::new(),
                constant: None,
            })
            .collect();
        for n in 0..d.nets.len() {
            let f = self.flat_net[n as usize];
            if f != NONE
                && nets[f as usize].constant.is_none()
                && let Some(v) = d.nets.constant_of(NetId::new(n))
            {
                nets[f as usize].constant = Some(v);
            }
        }
        // The second driver and the number of drivers of each net, for `TIM0104`, and the pins
        // that drive only when alone, with their nets.
        let mut weak: Vec<(usize, SrcPin)> = Vec::new();
        let mut second: Vec<Option<SrcPin>> = vec![None; nets.len()];
        let mut drivers = vec![0_u32; nets.len()];
        let mut attach = |net: Option<NetId>, pin: SrcPin, kind: PinKind| {
            let Some(n) = net else { return };
            let f = self.flat_net[n.index()];
            if f == NONE {
                return;
            }
            let f = f as usize;
            if kind.drives_if_alone() {
                weak.push((f, pin));
            } else if kind.drives() {
                drivers[f] += 1;
                match nets[f].driver {
                    None => nets[f].driver = Some(pin),
                    Some(_) if second[f].is_none() => second[f] = Some(pin),
                    Some(_) => {}
                }
            } else {
                nets[f].sinks.push(pin);
            }
        };

        let mut pins = Vec::new();
        let mut by_name: HashMap<LibCellId, HashMap<&str, (u16, PinDirection)>> = HashMap::new();
        for p in 0..self.pin_base {
            let Some(cell) = self.leaf_pin(p) else {
                continue;
            };
            let inst = self.cell_inst[cell as usize];
            let Some((cid, master)) = self.master_of(inst) else {
                continue;
            };
            let table = by_name.entry(cid).or_insert_with(|| {
                let mut t = HashMap::new();
                for (i, mp) in master.pins.iter().enumerate() {
                    if let Ok(i) = u16::try_from(i) {
                        t.entry(mp.name.as_str()).or_insert((i, mp.direction));
                    }
                }
                t
            });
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
            let &(lib_pin, dir) = table.get(&**port).ok_or_else(|| bad("is not a pin"))?;
            let kind = match dir {
                PinDirection::Input => PinKind::CellIn,
                PinDirection::Output => PinKind::CellOut,
                PinDirection::Inout => PinKind::CellInOut,
                PinDirection::Internal => return Err(bad("is an internal pin")),
            };
            let id = SrcPin(p);
            pins.push(SrcPinRec {
                id,
                kind,
                cell: Some(cell),
                lib_pin: Some(lib_pin),
            });
            attach(*d.pins.net.get(p), id, kind);
        }
        job.charge(u64::from(self.pin_base))?;
        for &p in &self.ports {
            let kind = match *d.ports.dir.get(p) {
                PortDir::Input => PinKind::InPort,
                PortDir::Inout => PinKind::InOutPort,
                PortDir::Output => PinKind::OutPort,
            };
            let id = SrcPin(self.pin_base + p);
            pins.push(SrcPinRec {
                id,
                kind,
                cell: None,
                lib_pin: None,
            });
            attach(d.ports.net_of(PortId::new(p)), id, kind);
        }
        // A pin that drives only when alone drives a net that has no other driver, if it is
        // the lowest of them; otherwise it is a sink.
        let mut touched = Vec::new();
        for (f, pin) in weak {
            if nets[f].driver.is_none() {
                nets[f].driver = Some(pin);
            } else {
                nets[f].sinks.push(pin);
                touched.push(f);
            }
        }
        for f in touched {
            nets[f].sinks.sort_unstable();
        }
        if let Some(n) = (0..nets.len()).find(|&n| drivers[n] > 1) {
            let (a, b) = (nets[n].driver, second[n]);
            let (Some(a), Some(b)) = (a, b) else {
                return Err(Diagnostic::new(
                    INVARIANT,
                    "a net counts two drivers but has fewer",
                ));
            };
            let more = if drivers[n] > 2 {
                format!(" ({} drivers in all)", drivers[n])
            } else {
                String::new()
            };
            return Err(Diagnostic::new(
                MULTI_DRIVER,
                format!(
                    "net `{}` has more than one driver: `{}` and `{}`{more}",
                    Names::net(self, nets[n].name_id),
                    self.pin_name(a),
                    self.pin_name(b)
                ),
            ));
        }
        let cells = self
            .cell_inst
            .iter()
            .map(|&i| {
                let MasterRef::LibCell(c) = *d.insts.master.get(i) else {
                    unreachable!("a cell is an instance of a library cell")
                };
                SrcCell {
                    model: CellModel::Lib(c),
                }
            })
            .collect();
        job.charge(nets.len() as u64)?;
        Ok(GraphInput { pins, nets, cells })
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
        if pin.0 >= self.pin_base {
            let io = *self.port_io.get((pin.0 - self.pin_base) as usize)?;
            if io == NONE {
                return None;
            }
            let c2 = centre2(std::iter::once(*d.io_pins.shape.get(io)))?;
            let off = oriented2(c2, [0, 0], *d.io_pins.orient.get(io));
            return Self::shifted(*d.io_pins.at.get(io), off);
        }
        let cell = self.leaf_pin(pin.0)?;
        let inst = self.cell_inst[cell as usize];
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
