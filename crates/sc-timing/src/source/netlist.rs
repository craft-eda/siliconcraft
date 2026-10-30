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
use sc_db::hier::{PrefixError, join_nets_checked, module_prefixes_checked};
use sc_db::library::{Master, PinDirection, SeqKind};
use sc_db::{Design, MasterRef, PlaceStatus, PortDir, Snapshot};
use sc_io::glob::Pattern;
use sc_kernel::Job;

use super::{
    CellModel, GraphInput, Names, ObjKinds, ObjRef, ObjectIndex, PinKind, QueryKind, SrcCell,
    SrcNet, SrcPin, SrcPinRec, TimingSource,
};
use crate::build::checkpoint;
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
    match port_io_checked(d, |_| Ok::<(), std::convert::Infallible>(())) {
        Ok(pins) => pins,
        Err(never) => match never {},
    }
}

fn port_io_checked<E>(
    d: &Design,
    mut check: impl FnMut(&'static str) -> Result<(), E>,
) -> Result<Vec<u32>, E> {
    check("source.io.entry")?;
    let mut port_io = vec![NONE; d.ports.len() as usize];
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
        let top = d
            .top
            .ok_or_else(|| Diagnostic::new(NO_TOP, "the design has no top module"))?;
        let prefix =
            module_prefixes_checked(&d, || checkpoint(job, "source.hierarchy")).map_err(|e| {
                let s = match e {
                    PrefixError::Check(e) => return e,
                    PrefixError::Shared(s) => s,
                };
                Diagnostic::new(
                    SHARED_MODULE,
                    format!(
                        "instance `{}` is a second instance of module `{}`, or an instance inside \
                     it ({} in all); run design.uniquify",
                        s.inst, s.module, s.count
                    ),
                )
            })?;
        let mut classes = join_nets_checked(&d, &prefix, || checkpoint(job, "source.join"))?;

        let mut inst_cell = vec![NONE; d.insts.len() as usize];
        let mut cell_inst = Vec::new();
        for i in 0..d.insts.len() {
            checkpoint(job, "source.instance")?;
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
            checkpoint(job, "source.net")?;
            if !d.nets.is_alive(NetId::new(n)) || prefix[d.nets.parent.get(n).index()].is_none() {
                continue;
            }
            let root = classes.find_checked(n, &mut || checkpoint(job, "source.parent"))?;
            if class_index[root as usize] == NONE {
                class_index[root as usize] = count(net_root.len());
                net_root.push(root);
            }
            flat_net[n as usize] = class_index[root as usize];
        }

        let mut ports = Vec::new();
        for p in 0..d.ports.len() {
            checkpoint(job, "source.port")?;
            if *d.ports.module.get(p) == top && d.ports.is_alive(PortId::new(p)) {
                ports.push(p);
            }
        }
        let port_io = port_io_checked(&d, |stage| checkpoint(job, stage))?;
        let pin_base = d.pins.len();
        checkpoint(job, "source.done")?;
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
        let name = self.d.names.get(self.d.ports.name.get(p).raw());
        match self.d.ports.bit_of(PortId::new(p)) {
            Some(b) => format!("{name}[{b}]"),
            None => name.to_string(),
        }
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
            QueryKind::Cell => Box::new((0..count(self.cell_inst.len())).map(ObjRef::Cell)),
            QueryKind::Net => Box::new((0..count(self.net_root.len())).map(ObjRef::Net)),
            QueryKind::Register => Box::new(
                (0..count(self.cell_inst.len()))
                    .filter(|&c| self.is_register(c))
                    .map(ObjRef::Cell),
            ),
        }
    }

    /// The objects of `kind` with every name they are found by. A net has the flat name of each
    /// design net that joined into it, so it appears once per member.
    fn named_objects(&self, kind: QueryKind) -> Box<dyn Iterator<Item = (String, ObjRef)> + '_> {
        if kind == QueryKind::Net {
            return Box::new(
                (0..self.d.nets.len())
                    .filter(|&n| self.flat_net[n as usize] != NONE)
                    .map(|n| (Names::net(self, n), ObjRef::Net(self.flat_net[n as usize]))),
            );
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
        let ObjRef::Net(n) = obj else {
            return vec![self.name(obj)];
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
        checkpoint(Some(job), "source.input.nets.before")?;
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
        checkpoint(Some(job), "source.input.nets.after")?;
        for n in 0..d.nets.len() {
            checkpoint(Some(job), "source.input.net")?;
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
            checkpoint(Some(job), "source.input.pin")?;
            let Some(cell) = self.leaf_pin(p) else {
                continue;
            };
            let inst = self.cell_inst[cell as usize];
            let Some((cid, master)) = self.master_of(inst) else {
                continue;
            };
            if let std::collections::hash_map::Entry::Vacant(entry) = by_name.entry(cid) {
                let mut t = HashMap::new();
                for (i, mp) in master.pins.iter().enumerate() {
                    checkpoint(Some(job), "source.input.library_pin")?;
                    if let Ok(i) = u16::try_from(i) {
                        t.entry(mp.name.as_str()).or_insert((i, mp.direction));
                    }
                }
                entry.insert(t);
            }
            let table = &by_name[&cid];
            checkpoint(Some(job), "source.input.lookup")?;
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
            checkpoint(Some(job), "source.input.port")?;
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
            checkpoint(Some(job), "source.input.weak")?;
            if nets[f].driver.is_none() {
                nets[f].driver = Some(pin);
            } else {
                nets[f].sinks.push(pin);
                touched.push(f);
            }
        }
        for f in touched {
            checkpoint(Some(job), "source.input.sort.before")?;
            nets[f].sinks.sort_unstable();
            checkpoint(Some(job), "source.input.sort.after")?;
        }
        let mut multiple = None;
        for (n, &count) in drivers.iter().enumerate() {
            checkpoint(Some(job), "source.input.driver")?;
            if count > 1 {
                multiple = Some(n);
                break;
            }
        }
        if let Some(n) = multiple {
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
        let mut cells = Vec::with_capacity(self.cell_inst.len());
        for &i in &self.cell_inst {
            checkpoint(Some(job), "source.input.cell")?;
            let MasterRef::LibCell(c) = *d.insts.master.get(i) else {
                unreachable!("a cell is an instance of a library cell")
            };
            cells.push(SrcCell {
                model: CellModel::Lib(c),
            });
        }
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
        let mp = master.pins.iter().find(|mp| mp.name == **name)?;
        let c2 = centre2(mp.shapes.iter().map(|s| s.rect))?;
        let off = oriented2(
            c2,
            [master.size.x, master.size.y],
            *d.insts.orient.get(inst),
        );
        Self::shifted(
            Point {
                x: *d.insts.x.get(inst),
                y: *d.insts.y.get(inst),
            },
            off,
        )
    }
}
