//! `netlist_dce`: the removal of unread logic from the netlist, a pass on the netlist subject.
//!
//! A flop or gate can become unread after the map, a remap, a restructure or a repair. The pass
//! removes every instance of a library cell that nothing reads, and what only such instances
//! read, and leaves a marked instance and what it needs. The rule is the one of the Bit IR
//! (`crate::keep_mark`): a marked instance is a root, everything else must be reached from a root.
//!
//! - The marks are one set, [`DontTouch`]: the instances with the keep flag (`insts.keep`, set by
//!   the map from `(* keep *)`) and the cells and nets the constraints mark `set_dont_touch`, in
//!   command order, so a later `set_dont_touch ... false` unmarks a kept instance here as in
//!   every step that edits the netlist. The command gives the set to [`NetlistDce::new`]; it is
//!   `sc_timing::ctx::dont_touch_marks`, the one function that computes it.
//! - An instance is removable when its master is a logic cell of the core (`MasterClass::Core`
//!   or a tie class) that the library describes, with at least one output, no bidirectional
//!   signal pin, no special purpose (isolation, level shifter, always on, retention, switch, backup
//!   supply), no pad data and no macro flag, and its placement status is not fixed. An instance of
//!   a module and any other cell is a root: it stays and so does what it reads.
//! - A root is also an instance that drives a net that a module output or bidirectional port
//!   is on, a net that is a boundary signal of a live arithmetic region (deleting its net would
//!   dissolve the region and destroy the arithmetic mark), a net that the marks name, and a
//!   marked instance.
//! - An instance reads the drivers of the nets on its pins that its master does not drive.
//!   One backward marking pass from the roots finds what is read ([`crate::keep_mark::unread_instances`]);
//!   the rest is removed with the nets that no pin and no port is on any more (a net that is
//!   marked constant stays).
//!
//! The pass reads the design once (one table of the pins of each net, of each instance and of the
//! drivers of each net, linear in the pins) and writes in one transaction, in proportion to what
//! it removes. The marking pass is serial: it is one linear walk over the reads, a small share of
//! the stage, and inherently ordered (a backward reachability); the per-module notes are in
//! module order.
//!
//! The check is [`NetlistDceRefinement`], a structural scan: with the same marks, each removed
//! instance was no root, and none of its output nets has a load, a port, a region or a mark left
//! outside the removed instances, found by a scan of the input that does not use the marking pass.

use std::collections::{BTreeMap, BTreeSet};

use sc_api::diag::Diagnostic;
use sc_api::fact::Fact;
use sc_core::id::{InstId, NetId};
use sc_core::names::NameLookup;
use sc_db::dont_touch::DontTouch;
use sc_db::library::{Master, MasterClass, PinDirection, PinUse};
use sc_db::{Design, LibSet, MasterRef, PortDir};
use sc_kernel::Env;
use sc_pass::{Check, CheckKind, IrKind, Mismatch, OutputBy, Pass, PassMeta};

use crate::codes::SYN1608;
use crate::keep_mark::{ReadGraph, unread_instances};
use crate::netlist::{NetlistSubject, drives, port_dirs};

/// A test-only fault of [`NetlistDce`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NetlistDceFault {
    /// The marks are ignored: a kept or don't-touch instance that nothing reads is removed.
    IgnoreMarks,
    /// One instance that something reads is removed too.
    RemoveRead,
}

/// What the last run of [`NetlistDce`] removed, by module in ID order.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct NetlistDceReport {
    /// The module name, the instances removed from it and the first names.
    pub modules: Vec<(String, u32, Vec<String>)>,
    /// The nets removed with them.
    pub nets: u32,
}

impl NetlistDceReport {
    /// The number of instances removed.
    #[must_use]
    pub fn instances(&self) -> u32 {
        self.modules.iter().map(|m| m.1).sum()
    }

    /// The notes of the run: `SYN1608` for each module that lost instances.
    #[must_use]
    pub fn notes(&self) -> Vec<Diagnostic> {
        self.modules
            .iter()
            .filter(|m| m.1 > 0)
            .map(|(module, n, names)| {
                Diagnostic::new(
                    SYN1608,
                    format!(
                        "module {module}: removed {n} instances that nothing reads, first: {}",
                        names.join(", ")
                    ),
                )
                .with_payload(serde_json::json!({
                    "module": module,
                    "instances": n,
                }))
            })
            .collect()
    }
}

/// The pass that removes the instances that nothing reads.
#[derive(Debug, Default)]
pub struct NetlistDce {
    marks: DontTouch,
    /// A fault for the tests of the pass; `None` in every flow.
    pub fault: Option<NetlistDceFault>,
    /// What the last run removed.
    pub report: NetlistDceReport,
}

impl NetlistDce {
    /// The description of the pass.
    pub const META: PassMeta = PassMeta::new(
        "netlist_dce",
        "Remove the instances that nothing reads, keeping the marked ones and what they need",
        IrKind::Netlist,
    )
    .with_parts(&[Fact::Netlist], &[Fact::Netlist])
    .with_knobs(&["run.self_check"])
    .with_codes(&["SYN1608"])
    .with_phases(&["plan", "apply"])
    .with_facts(
        &[Fact::Netlist],
        &[],
        &[
            Fact::Placed,
            Fact::Legal,
            Fact::Parasitics,
            Fact::GlobalRouted,
        ],
    )
    .with_check(CheckKind::Output { by: OutputBy::Scan });

    /// The pass with the marks: the instances with the keep flag and the instances and nets of
    /// `set_dont_touch`, resolved as one set (`sc_timing::ctx::dont_touch_marks`).
    #[must_use]
    pub fn new(marks: DontTouch) -> Self {
        NetlistDce {
            marks,
            fault: None,
            report: NetlistDceReport::default(),
        }
    }
}

/// Whether `m` is a logic cell that a removal may take away.
#[must_use]
pub fn removable(m: &Master) -> bool {
    matches!(
        m.class,
        MasterClass::Core | MasterClass::CoreTieHigh | MasterClass::CoreTieLow
    ) && m.has_liberty
        && m.special.is_empty()
        && m.io.is_none()
        && m.low_power.is_macro != Some(true)
        && m.pins.iter().any(|p| p.direction == PinDirection::Output)
        && m.pins.iter().all(|p| {
            // A supply pin is bidirectional in the library and carries no signal.
            (p.direction != PinDirection::Inout || matches!(p.use_, PinUse::Power | PinUse::Ground))
                && p.use_ != PinUse::Analog
        })
}

/// The tables of a design that the pass and its check read, each built once in one pass over the
/// pins: the pins of each net and of each instance, whether each pin drives its net, and the
/// instances that drive each net.
struct Tables {
    net_pins: sc_db::Csr,
    inst_pins: sc_db::Csr,
    /// By pin ID: the pin is an output of its master.
    drives: Vec<bool>,
    /// By net: the instances that drive it (a row of instance indices).
    drivers: sc_db::Csr<u32>,
}

impl Tables {
    fn new(d: &Design, libs: &LibSet) -> Tables {
        let dirs = port_dirs(d);
        let output: Vec<bool> = (0..d.pins.len())
            .map(|p| {
                *d.pins.alive.get(p)
                    && d.insts.is_alive(*d.pins.inst.get(p))
                    && drives(d, libs, &dirs, sc_core::id::PinId::new(p))
            })
            .collect();
        let drivers = sc_db::Csr::from_pairs(d.nets.len() as usize, || {
            (0..d.pins.len() as usize).filter_map(|p| {
                let p = u32::try_from(p).unwrap_or(u32::MAX);
                if !output[p as usize] {
                    return None;
                }
                let net = (*d.pins.net.get(p))?;
                Some((net.index(), d.pins.inst.get(p).raw()))
            })
        });
        Tables {
            net_pins: d.net_pins(),
            inst_pins: d.inst_pins(),
            drives: output,
            drivers,
        }
    }

    /// The instances that drive net `n`.
    fn drivers_of(&self, n: NetId) -> &[u32] {
        if n.index() < self.drivers.rows() {
            self.drivers.row(n.index())
        } else {
            &[]
        }
    }
}

/// The reads of the instances of a design.
struct Graph<'a> {
    d: &'a Design,
    t: &'a Tables,
    roots: Vec<bool>,
}

impl ReadGraph for Graph<'_> {
    fn count(&self) -> usize {
        self.roots.len()
    }

    fn is_root(&self, i: usize) -> bool {
        self.roots[i]
    }

    fn reads(&self, i: usize, out: &mut Vec<usize>) {
        for &p in self.t.inst_pins.row(i) {
            if self.t.drives[p.index()] {
                continue;
            }
            let Some(net) = *self.d.pins.net.get(p.raw()) else {
                continue;
            };
            for &j in self.t.drivers_of(net) {
                if j as usize != i {
                    out.push(j as usize);
                }
            }
        }
    }
}

/// The nets that are read whatever reads them, with the reason: the nets of the marks, the nets
/// that a module output or bidirectional port is on, and the boundary nets of the live
/// arithmetic regions (a region dissolves when its net is deleted).
fn read_nets(d: &Design, marks: &DontTouch) -> BTreeMap<NetId, &'static str> {
    let mut nets: BTreeMap<NetId, &'static str> = BTreeMap::new();
    for n in marks.nets() {
        nets.insert(n, "its net is marked don't-touch (keep or set_dont_touch)");
    }
    for i in 0..d.ports.len() {
        let id = sc_core::id::PortId::new(i);
        if !d.ports.is_alive(id) || *d.ports.dir.get(i) == PortDir::Input {
            continue;
        }
        if let Some(n) = d.ports.net_of(id) {
            nets.entry(n).or_insert("an output port reads its net");
        }
    }
    for r in (0..d.dp_regions.len()).map(sc_core::id::DpRegionId::new) {
        if !d.dp_regions.is_alive(r) {
            continue;
        }
        for &(_, net, _) in d.dp_regions.ports(r) {
            if let Some(n) = net {
                nets.entry(n)
                    .or_insert("its net is a boundary signal of an arithmetic region");
            }
        }
    }
    nets
}

/// Why the live instance `i` stays whatever reads it, if it does: a marked instance (keep or
/// `set_dont_touch`, as the one set of marks gives it), an instance of a module, a cell that is
/// not a removable logic cell, a fixed instance.
fn pinned(d: &Design, libs: &LibSet, marks: &DontTouch, i: InstId) -> Option<&'static str> {
    if marks.inst(i) {
        return Some("it is marked don't-touch (keep or set_dont_touch)");
    }
    if *d.insts.status.get(i.raw()) == sc_db::PlaceStatus::Fixed {
        return Some("it is fixed");
    }
    match *d.insts.master.get(i.raw()) {
        MasterRef::LibCell(c) if !removable(libs.master(c)) => {
            Some("its master is not a logic cell")
        }
        MasterRef::LibCell(_) => None,
        MasterRef::Module(_) => Some("it is an instance of a module"),
    }
}

/// What the pass found: the instances to remove, ascending, and the tables it read.
struct Plan {
    dead: Vec<InstId>,
    tables: Tables,
}

/// The instances to remove. With `use_marks` off the marks (a fault of the tests) are ignored.
fn plan(d: &Design, libs: &LibSet, marks: &DontTouch, use_marks: bool) -> Plan {
    let none = DontTouch::none();
    let marks = if use_marks { marks } else { &none };
    let n = d.insts.len() as usize;
    let tables = Tables::new(d, libs);
    let mut roots: Vec<bool> = (0..n)
        .map(|i| {
            let id = InstId::new(u32::try_from(i).unwrap_or(u32::MAX));
            !d.insts.is_alive(id) || pinned(d, libs, marks, id).is_some()
        })
        .collect();
    // The drivers of the nets that are read whatever reads them are roots.
    for net in read_nets(d, marks).into_keys() {
        for &j in tables.drivers_of(net) {
            roots[j as usize] = true;
        }
    }
    let dead = {
        let g = Graph {
            d,
            t: &tables,
            roots,
        };
        unread_instances(&g)
            .into_iter()
            .map(|i| InstId::new(u32::try_from(i).unwrap_or(u32::MAX)))
            .collect()
    };
    Plan { dead, tables }
}

impl Pass<NetlistSubject> for NetlistDce {
    type Evidence = ();

    fn meta(&self) -> PassMeta {
        Self::META
    }

    fn run(&mut self, subject: &mut NetlistSubject, env: &mut Env) -> Result<(), Diagnostic> {
        env.job.check()?;
        self.report = NetlistDceReport::default();
        let design = subject.design();
        let Some(libs) = design.libs.as_deref() else {
            return Ok(());
        };
        let phase = env.live.phase("plan");
        let use_marks = self.fault != Some(NetlistDceFault::IgnoreMarks);
        let Plan { mut dead, tables } = plan(&design, libs, &self.marks, use_marks);
        if self.fault == Some(NetlistDceFault::RemoveRead) {
            let victim = (0..design.insts.len()).map(InstId::new).find(|&i| {
                design.insts.is_alive(i)
                    && !dead.contains(&i)
                    && matches!(*design.insts.master.get(i.raw()), MasterRef::LibCell(c)
                        if removable(libs.master(c)))
            });
            if let Some(v) = victim {
                dead.push(v);
                dead.sort_unstable();
            }
        }
        drop(phase);
        if dead.is_empty() {
            return Ok(());
        }
        let _phase = env.live.phase("apply");
        let (net_pins, inst_pins) = (&tables.net_pins, &tables.inst_pins);
        let dead_set: BTreeSet<InstId> = dead.iter().copied().collect();
        let mut touched: BTreeSet<NetId> = BTreeSet::new();
        let mut by_module: BTreeMap<u32, (u32, Vec<String>)> = BTreeMap::new();
        for &i in &dead {
            for &p in inst_pins.row(i.index()) {
                if let Some(n) = *design.pins.net.get(p.raw()) {
                    touched.insert(n);
                }
            }
            let m = design.insts.parent.get(i.raw()).raw();
            let e = by_module.entry(m).or_default();
            e.0 += 1;
            if e.1.len() < 3 {
                e.1.push(design.name(*design.insts.name.get(i.raw())).to_owned());
            }
        }
        // A net goes when no live pin outside the removed instances and no port is on it.
        let port_nets: BTreeSet<NetId> = (0..design.ports.len())
            .filter_map(|i| {
                let id = sc_core::id::PortId::new(i);
                design
                    .ports
                    .is_alive(id)
                    .then(|| design.ports.net_of(id))
                    .flatten()
            })
            .collect();
        let read = read_nets(&design, &self.marks);
        let gone: Vec<NetId> = touched
            .into_iter()
            .filter(|n| {
                !port_nets.contains(n)
                    && !read.contains_key(n)
                    && design.nets.constant.get(n.raw()).is_none()
                    && net_pins
                        .row(n.index())
                        .iter()
                        .all(|p| dead_set.contains(design.pins.inst.get(p.raw())))
            })
            .collect();
        let mut t = subject.db_mut().begin();
        for &i in &dead {
            if let Err(e) = t.delete_inst(i) {
                drop(t);
                return Err(Diagnostic::from(e));
            }
        }
        if !gone.is_empty()
            && let Err(e) = t.delete_nets(&gone)
        {
            drop(t);
            return Err(Diagnostic::from(e));
        }
        let _ = t.commit("synth.netlist_dce");
        self.report.nets = u32::try_from(gone.len()).unwrap_or(u32::MAX);
        for (m, (n, names)) in by_module {
            let module = design.name(*design.modules.name.get(m)).to_owned();
            self.report.modules.push((module, n, names));
        }
        Ok(())
    }
}

/// The check of [`NetlistDce`], a structural scan, see the module documentation. It is given the
/// marks the pass was given.
#[derive(Debug, Clone)]
pub struct NetlistDceRefinement {
    marks: DontTouch,
}

impl NetlistDceRefinement {
    /// The check for a pass that was given `marks`.
    #[must_use]
    pub fn new(marks: DontTouch) -> Self {
        NetlistDceRefinement { marks }
    }
}

impl Check<NetlistSubject> for NetlistDceRefinement {
    type Evidence = ();

    fn check(
        &self,
        before: &NetlistSubject,
        after: &NetlistSubject,
        (): &(),
        _env: &Env,
        _patterns: u32,
    ) -> Result<Vec<Mismatch>, Diagnostic> {
        let (old, new) = (before.design(), after.design());
        let removed: Vec<InstId> = (0..old.insts.len())
            .map(InstId::new)
            .filter(|&i| {
                old.insts.is_alive(i) && (i.raw() >= new.insts.len() || !new.insts.is_alive(i))
            })
            .collect();
        if removed.is_empty() {
            return Ok(Vec::new());
        }
        let set: BTreeSet<InstId> = removed.iter().copied().collect();
        let Some(libs) = old.libs.as_deref() else {
            return Ok(Vec::new());
        };
        let t = Tables::new(&old, libs);
        let read = read_nets(&old, &self.marks);
        let mut out = Vec::new();
        for &i in &removed {
            let name = old.name(*old.insts.name.get(i.raw())).to_owned();
            let module = old
                .name(*old.modules.name.get(old.insts.parent.get(i.raw()).raw()))
                .to_owned();
            let mut why = pinned(&old, libs, &self.marks, i).map(str::to_owned);
            if why.is_none() {
                'pins: for &p in t.inst_pins.row(i.index()) {
                    if !t.drives[p.index()] {
                        continue;
                    }
                    let Some(net) = *old.pins.net.get(p.raw()) else {
                        continue;
                    };
                    if let Some(reason) = read.get(&net) {
                        why = Some((*reason).to_owned());
                        break;
                    }
                    for &q in t.net_pins.row(net.index()) {
                        let j = *old.pins.inst.get(q.raw());
                        if !t.drives[q.index()] && !set.contains(&j) {
                            let other = old.name(*old.insts.name.get(j.raw()));
                            why = Some(format!("the instance `{other}` still reads its net"));
                            break 'pins;
                        }
                    }
                }
            }
            if let Some(why) = why {
                out.push(Mismatch {
                    unit: module,
                    what: name,
                    pattern: 0,
                    before: "instance".to_owned(),
                    after: format!("removed, but {why}"),
                });
            }
        }
        out.truncate(16);
        Ok(out)
    }
}
