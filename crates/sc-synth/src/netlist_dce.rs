//! `netlist_dce`: the removal of unread logic from the netlist, a pass on the netlist subject.
//!
//! A flop or gate can become unread after the map, a remap, a restructure or a repair. The pass
//! removes every instance of a library cell that nothing reads, and what only such instances
//! read, and leaves a kept or don't-touch instance and what it needs. The rule is the one of
//! the Bit IR (`crate::keep_mark`): a marked instance is a root, everything else must be reached
//! from a root.
//!
//! - An instance is removable when its master is a logic cell of the core (`MasterClass::Core`
//!   or a tie class) that the library describes, with at least one output, no bidirectional
//!   signal pin, no special purpose (isolation, level shifter, always on, retention, switch, backup
//!   supply), no pad data and no macro flag. An instance of a module and any other cell is a
//!   root: it stays and so does what it reads.
//! - A root is also an instance that drives a net that a module output or bidirectional port
//!   is on, an instance that drives a net that the constraints mark don't-touch, an instance
//!   with the keep flag (`insts.keep`, set by the map from `(* keep *)`) and an instance that
//!   the constraints mark don't-touch (`sc_timing::ctx::dont_touch_marks`; the command gives
//!   the marks to [`NetlistDce::new`]).
//! - An instance reads the drivers of the nets on its pins that its master does not drive.
//!   One backward marking pass from the roots finds what is read ([`crate::keep_mark::unread_instances`]);
//!   the rest is removed with the nets that no pin and no port is on any more (a net that is
//!   marked constant stays).
//!
//! The pass reads the design once (one `net_pins` and one `inst_pins` table, linear in the pins)
//! and writes in one transaction, in proportion to what it removes. The marking pass is serial:
//! it is one linear walk over the reads, a small share of the stage, and inherently ordered
//! (a backward reachability); the per-module notes are in module order.
//!
//! The self-check is [`NetlistDceRefinement`]: each removed instance was no root, and none of
//! its output nets has a load or a port left outside the removed instances, found by a scan
//! of the input that does not use the marking pass.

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
    .with_knobs(&["synth.self_check_patterns", "run.self_check"])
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
    .with_check(CheckKind::Output {
        by: OutputBy::Simulate {
            patterns: "synth.self_check_patterns",
        },
    });

    /// The pass with the instances and nets that the constraints mark don't-touch. The keep
    /// flags of the design are read from the design itself.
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

/// The reads of the instances of a design.
struct Graph<'a> {
    d: &'a Design,
    libs: &'a LibSet,
    dirs: crate::netlist::PortDirs,
    net_pins: sc_db::Csr,
    inst_pins: sc_db::Csr,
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
        let d = self.d;
        for &p in self.inst_pins.row(i) {
            if drives(d, self.libs, &self.dirs, p) {
                continue;
            }
            let Some(net) = *d.pins.net.get(p.raw()) else {
                continue;
            };
            for &q in self.net_pins.row(net.index()) {
                if drives(d, self.libs, &self.dirs, q) {
                    let j = d.pins.inst.get(q.raw()).index();
                    if j != i {
                        out.push(j);
                    }
                }
            }
        }
    }
}

/// The nets that a module output or bidirectional port is on, or that are marked.
fn read_nets(d: &Design, marks: &DontTouch) -> BTreeSet<NetId> {
    let mut nets: BTreeSet<NetId> = marks.nets().collect();
    for i in 0..d.ports.len() {
        let id = sc_core::id::PortId::new(i);
        if !d.ports.is_alive(id) || *d.ports.dir.get(i) == PortDir::Input {
            continue;
        }
        if let Some(n) = d.ports.net_of(id) {
            nets.insert(n);
        }
    }
    nets
}

/// Whether the live instance `i` is a root.
fn root(d: &Design, libs: &LibSet, marks: &DontTouch, i: InstId, use_marks: bool) -> bool {
    if use_marks && (d.insts.keep_of(i) || marks.inst(i)) {
        return true;
    }
    match *d.insts.master.get(i.raw()) {
        MasterRef::LibCell(c) => !removable(libs.master(c)),
        MasterRef::Module(_) => true,
    }
}

/// The instances to remove, ascending.
fn plan(d: &Design, libs: &LibSet, marks: &DontTouch, use_marks: bool) -> Vec<InstId> {
    let n = d.insts.len() as usize;
    let dirs = port_dirs(d);
    let net_pins = d.net_pins();
    let inst_pins = d.inst_pins();
    let mut roots: Vec<bool> = (0..n)
        .map(|i| {
            let id = InstId::new(u32::try_from(i).unwrap_or(u32::MAX));
            !d.insts.is_alive(id) || root(d, libs, marks, id, use_marks)
        })
        .collect();
    // The drivers of the nets that a port reads, or that are marked, are roots.
    for net in read_nets(d, marks) {
        if net.index() >= net_pins.rows() {
            continue;
        }
        for &q in net_pins.row(net.index()) {
            if drives(d, libs, &dirs, q) {
                roots[d.pins.inst.get(q.raw()).index()] = true;
            }
        }
    }
    let g = Graph {
        d,
        libs,
        dirs,
        net_pins,
        inst_pins,
        roots,
    };
    unread_instances(&g)
        .into_iter()
        .map(|i| InstId::new(u32::try_from(i).unwrap_or(u32::MAX)))
        .collect()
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
        let mut dead = plan(&design, libs, &self.marks, use_marks);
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
        let net_pins = design.net_pins();
        let dead_set: BTreeSet<InstId> = dead.iter().copied().collect();
        let inst_pins = design.inst_pins();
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
        let gone: Vec<NetId> = touched
            .into_iter()
            .filter(|n| {
                !port_nets.contains(n)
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

/// The self-check of [`NetlistDce`], see the module documentation.
#[derive(Debug, Default, Clone, Copy)]
pub struct NetlistDceRefinement;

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
        let dirs = port_dirs(&old);
        let net_pins = old.net_pins();
        let inst_pins = old.inst_pins();
        let ports = read_nets(&old, &DontTouch::none());
        let mut out = Vec::new();
        for &i in &removed {
            let name = old.name(*old.insts.name.get(i.raw())).to_owned();
            let module = old
                .name(*old.modules.name.get(old.insts.parent.get(i.raw()).raw()))
                .to_owned();
            let mut why = None;
            if old.insts.keep_of(i) {
                why = Some("it is kept (`(* keep *)`)".to_owned());
            }
            if why.is_none()
                && let MasterRef::LibCell(c) = *old.insts.master.get(i.raw())
                && !removable(libs.master(c))
            {
                why = Some("its master is not a logic cell".to_owned());
            }
            if why.is_none()
                && let MasterRef::Module(_) = *old.insts.master.get(i.raw())
            {
                why = Some("it is an instance of a module".to_owned());
            }
            if why.is_none() {
                'pins: for &p in inst_pins.row(i.index()) {
                    if !drives(&old, libs, &dirs, p) {
                        continue;
                    }
                    let Some(net) = *old.pins.net.get(p.raw()) else {
                        continue;
                    };
                    if ports.contains(&net) {
                        why = Some("an output port reads its net".to_owned());
                        break;
                    }
                    for &q in net_pins.row(net.index()) {
                        let j = *old.pins.inst.get(q.raw());
                        if !drives(&old, libs, &dirs, q) && !set.contains(&j) {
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
