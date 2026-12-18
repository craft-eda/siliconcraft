//! The scan rule check (`dft.check`): which flops can be scanned, which cannot and why, and
//! whether the scan chain record still holds.
//!
//! The rules come from the scan design rules of Wang, Wu and Wen (chapter 2): the clock of a
//! scan flop reaches a top clock port in test mode, its asynchronous controls are inactive in
//! test mode, clock gates are open in shift, no latch sits in a chain. Each rule has its own
//! code and a count. Every flop is scannable or is in exactly one [`UnscannedClass`].
//!
//! # Method
//!
//! The test constants (the scan enable and test mode ports at their values in shift, and in
//! capture) are propagated through the modules in three-valued logic (`propagate.rs`), top down
//! by module depth, one level in parallel. Then each flop is checked in parallel with
//! `try_map_costed`, costliest module first: its clock is traced back to a top input through
//! buffers, inverters, clock gates open in shift and logic that is transparent under the
//! constants (`trace.rs`), and its asynchronous controls are evaluated in shift and capture.
//! Where the propagation leaves a net unknown on a clock or control path, the solver is asked
//! whether the net is constant (`cone.rs`, budget `sat.inproc_conflicts`); an undecided query
//! is the warning `DFT0010` and a count.
//!
//! # Scale
//!
//! Work: one linear pass to index the design, the propagation (cells of each module once, twice
//! with capture constants) and, per flop, the trace of its clock and controls, which visits the
//! cells on the path. The only serial parts are the sort of the results and the notes, which
//! are of the size of the report. Memory: one byte per net for each set of constants, and per
//! task the arrays of the largest module and the clauses of at most 2048 cells.
//! The result is the same at any thread count: tasks are placed by item order.

mod cone;
pub(crate) mod model;
pub(crate) mod propagate;
mod trace;
pub(crate) mod value;

use std::collections::BTreeSet;

use sc_api::diag::Diagnostic;
use sc_core::id::{InstId, PortId};
use sc_core::names::NameLookup;
use sc_db::library::{FnVar, Function, MasterClass, SeqKind};
use sc_db::{Design, LibSet};
use sc_text::glob::Pattern;
use serde_json::json;

use crate::codes::{
    ASYNC_ACTIVE, ASYNC_INTERNAL, CELL_TWICE, CHAIN_CELL_GONE, CHAIN_CLOCK, CHAIN_PIN_GONE,
    CHAIN_PIN_OPEN, CLASS_CLOCK, CLASS_LATCH, CLASS_MACRO, CLASS_NO_TWIN, CLASS_USER, COMB_LOOP,
    GATE_CLOSED, GATE_TALLY, INSERTED_GONE, NO_LIBRARY, NO_TOP, NOT_IN_CHAIN, PORT_GONE, UNDECIDED,
    first_names,
};
use crate::record::{DomainKey, Edge, GONE, ScanEnd, ScanRecord};
use model::Model;
use propagate::{Values, propagate};
use trace::{GateState, Kind, Traced, Tracer};
use value::{V3, eval};

/// A flop of a class: hierarchy path, name, instance and the reason.
type ClassRow = (String, String, InstId, String);

/// The names a message lists.
const SHOWN: usize = 5;

/// The ports of the top module held at a value in each mode.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TestConstants {
    /// Functional mode (scan enable 0, test mode 0).
    pub functional: Vec<(PortId, bool)>,
    /// While a chain shifts (scan enable 1, test mode 1, resets inactive).
    pub shift: Vec<(PortId, bool)>,
    /// While the capture clock pulses (scan enable 0, test mode 1, resets inactive). Empty:
    /// the asynchronous controls are checked in shift only.
    pub capture: Vec<(PortId, bool)>,
}

impl TestConstants {
    /// The constants of a record: the scan enable is 0, 1, 0 in functional, shift and capture
    /// mode; a gated scan enable port is free in functional mode (the test mode gates it); the test mode port 0, 1, 1; a held port its recorded values (none in functional
    /// mode: the port is left out), in capture the shift value when none is recorded.
    #[must_use]
    pub fn of_record(rec: &ScanRecord) -> TestConstants {
        let mut c = TestConstants::default();
        let mut add = |p: PortId, f: Option<bool>, s: bool, cap: bool| {
            if let Some(f) = f {
                c.functional.push((p, f));
            }
            c.shift.push((p, s));
            c.capture.push((p, cap));
        };
        if rec.ports.gated {
            // A functional pin, free in functional mode: the test mode gates it.
            add(rec.ports.scan_enable, None, true, false);
        } else {
            add(rec.ports.scan_enable, Some(false), true, false);
        }
        if let Some(t) = rec.ports.test_mode {
            add(t, Some(false), true, true);
        }
        for (p, v) in &rec.ports.held {
            add(*p, v.functional, v.shift, v.capture.unwrap_or(v.shift));
        }
        c
    }

    pub(crate) fn sorted(list: &[(PortId, bool)]) -> Vec<(PortId, bool)> {
        let mut v = list.to_vec();
        v.sort_by_key(|e| e.0);
        v.dedup_by_key(|e| e.0);
        v
    }
}

/// What the rule check is told besides the design and the constants.
#[derive(Clone, Debug)]
pub struct RuleOpts {
    /// The patterns of `dft.exclude`, matched against the instance name of a flop within its
    /// module.
    pub exclude: Vec<Pattern>,
    /// A flop with no scan cell stays in the chains through a multiplexer
    /// (`dft.no_scan_twin = mux`); otherwise it is left out.
    pub no_scan_twin_mux: bool,
    /// The conflicts of one solver call (`sat.inproc_conflicts`).
    pub conflicts: u64,
}

impl Default for RuleOpts {
    fn default() -> Self {
        RuleOpts {
            exclude: Vec::new(),
            no_scan_twin_mux: true,
            conflicts: 1000,
        }
    }
}

impl RuleOpts {
    fn excludes(&self, name: &str) -> bool {
        let mut steps = u64::MAX;
        self.exclude
            .iter()
            .any(|p| p.matches(name, &mut steps) == Some(true))
    }
}

/// Why a flop is not scanned. Each has its own code.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum UnscannedClass {
    /// A pattern of `dft.exclude` names it (`DFT0011`).
    ExcludedByUser,
    /// Its clock does not reach a top clock port in test mode (`DFT0012`).
    UncontrollableClock,
    /// No scan cell has its function and `dft.no_scan_twin` is `exclude` (`DFT0013`).
    NoScanTwinExcluded,
    /// A macro, whose state is not scanned (`DFT0014`).
    InMacro,
    /// Not a flop: a latch (`DFT0015`).
    NotAFlop,
}

impl UnscannedClass {
    /// The name in reports.
    #[must_use]
    pub fn name(self) -> &'static str {
        match self {
            UnscannedClass::ExcludedByUser => "excluded_by_user",
            UnscannedClass::UncontrollableClock => "uncontrollable_clock",
            UnscannedClass::NoScanTwinExcluded => "no_scan_twin_excluded",
            UnscannedClass::InMacro => "in_macro",
            UnscannedClass::NotAFlop => "not_a_flop",
        }
    }

    fn code(self) -> sc_api::diag::Code {
        match self {
            UnscannedClass::ExcludedByUser => CLASS_USER,
            UnscannedClass::UncontrollableClock => CLASS_CLOCK,
            UnscannedClass::NoScanTwinExcluded => CLASS_NO_TWIN,
            UnscannedClass::InMacro => CLASS_MACRO,
            UnscannedClass::NotAFlop => CLASS_LATCH,
        }
    }

    fn what(self) -> &'static str {
        match self {
            UnscannedClass::ExcludedByUser => "flops are left out of the chains by `dft.exclude`",
            UnscannedClass::UncontrollableClock => {
                "flops have a clock that does not reach a top clock port in test mode"
            }
            UnscannedClass::NoScanTwinExcluded => {
                "flops have no scan cell and `dft.no_scan_twin` is `exclude`"
            }
            UnscannedClass::InMacro => "macros hold state that is not scanned",
            UnscannedClass::NotAFlop => "latches are not put in a chain",
        }
    }
}

/// An asynchronous control of a flop.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Control {
    /// The asynchronous clear.
    Clear,
    /// The asynchronous preset.
    Preset,
}

impl Control {
    /// The word in messages.
    #[must_use]
    pub fn name(self) -> &'static str {
        match self {
            Control::Clear => "clear",
            Control::Preset => "preset",
        }
    }
}

/// The clock gates of the design by what they do in shift.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct GateTally {
    /// All clock gate cells.
    pub gates: usize,
    /// The enable or the test pin is 1.
    pub open: usize,
    /// The test pin is tied to 0.
    pub tied_off: usize,
    /// The test pin is driven by logic the constants do not fix.
    pub logic: usize,
    /// The cell has no test pin and is not open.
    pub no_test_pin: usize,
}

/// The result of the rule check.
#[derive(Clone, Debug, Default)]
pub struct RuleReport {
    /// The flops that can be scanned, in the order domain key, hierarchy path, instance name.
    pub scannable: Vec<InstId>,
    /// The domain of each flop of `scannable`, in the same order.
    pub domains: Vec<DomainKey>,
    /// The flops (and latches and macros) that are not scanned, by class in the order of
    /// [`UnscannedClass`], each sorted by hierarchy path and name; empty classes are left out.
    pub classes: Vec<(UnscannedClass, Vec<InstId>)>,
    /// The first names of each class of `classes`, `path/name`.
    pub first_names: Vec<Vec<String>>,
    /// The rules that are broken: errors.
    pub violations: Vec<Diagnostic>,
    /// The counts of the classes and the gates, and the questions the solver left open.
    pub notes: Vec<Diagnostic>,
    /// The clock gates.
    pub gates: GateTally,
    /// The questions the solver left open.
    pub undecided: usize,
    /// The asynchronous controls that a flop gets from inside the design and that nothing
    /// holds inactive: the flop and the control, sorted by flop. The stage `scan` forces them
    /// inactive in test mode.
    pub internal_async: Vec<(InstId, Control)>,
    /// The top input ports that drive asynchronous controls, each with the value that holds
    /// the controls it drives inactive; sorted by port. A port twice, with both values, is a
    /// port that cannot be held.
    pub held: Vec<(PortId, bool)>,
    /// The clock gates whose test pin is tied to 0, sorted.
    pub tied_gates: Vec<InstId>,
    /// The chains of the record that were checked.
    pub chains_checked: usize,
    /// The chain cells of the record that were checked.
    pub cells_checked: usize,
}

impl RuleReport {
    /// The number of flops in a class.
    #[must_use]
    pub fn count(&self, class: UnscannedClass) -> usize {
        self.classes
            .iter()
            .find(|c| c.0 == class)
            .map_or(0, |c| c.1.len())
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ItemKind {
    Flop,
    Latch,
    Macro,
    Gate,
}

struct Item {
    mi: usize,
    inst: InstId,
    kind: ItemKind,
}

/// A violation of one flop: who, and the driver or the mode.
struct Flaw {
    flop: String,
    text: String,
    inst: Option<InstId>,
    control: Option<Control>,
}

struct FlopOut {
    inst: InstId,
    mi: usize,
    class: Option<(UnscannedClass, String)>,
    domain: Option<DomainKey>,
    internal: Vec<Flaw>,
    active: Vec<Flaw>,
    /// The top ports that hold the controls inactive, with the value.
    held: Vec<(PortId, bool)>,
    undecided: Vec<String>,
}

/// The names a pin's net of `inst` has a function over: the value of master pin `p`.
fn pin_nets(
    t: &Tracer<'_, '_>,
    mi: usize,
    inst: InstId,
    master: &sc_db::library::Master,
) -> Vec<Option<usize>> {
    let md = &t.m.mods[mi];
    t.m.pin_map(inst, master)
        .iter()
        .map(|p| p.and_then(|p| t.m.pin_net(p)).and_then(|n| md.net_ix(n)))
        .collect()
}

/// The rising edge of a clock condition `CLK` or the falling edge of `!CLK`, with the pin.
fn clock_edge(f: &Function) -> Option<(u16, bool)> {
    if let Function::TruthTable { vars, bits } = f
        && let [FnVar::Pin(p)] = vars.as_slice()
    {
        return match bits & 0b11 {
            0b10 => Some((*p, true)),
            0b01 => Some((*p, false)),
            _ => None,
        };
    }
    None
}

/// The checks of one flop.
fn check_flop(
    m: &Model<'_>,
    shift: &Values,
    capture: Option<&Values>,
    opts: &RuleOpts,
    item: &Item,
) -> Result<FlopOut, Diagnostic> {
    let master = m.master(item.inst);
    let mut out = FlopOut {
        inst: item.inst,
        mi: item.mi,
        class: None,
        domain: None,
        internal: Vec::new(),
        active: Vec::new(),
        held: Vec::new(),
        undecided: Vec::new(),
    };
    let Some(master) = master else {
        return Ok(out);
    };
    let name = m.inst_name(item.inst);
    let full = m.full_name(item.mi, item.inst);
    if opts.excludes(name) {
        out.class = Some((UnscannedClass::ExcludedByUser, String::new()));
        return Ok(out);
    }
    let Some(seq) = master.seq.as_ref() else {
        return Ok(out);
    };
    if seq.scan.is_none() && !opts.no_scan_twin_mux {
        out.class = Some((UnscannedClass::NoScanTwinExcluded, String::new()));
        return Ok(out);
    }
    // The clock.
    let mut t = Tracer::new(m, shift, opts.conflicts);
    let nets = pin_nets(&t, item.mi, item.inst, master);
    let mi = item.mi;
    let clk = seq.clocked_on.as_ref().and_then(clock_edge);
    let traced = match clk {
        None => {
            Traced::Stop("a clock condition that is not a plain clock or its complement".to_owned())
        }
        Some((cp, _)) => match nets.get(usize::from(cp)).copied().flatten() {
            None => Traced::Stop("a clock pin that is not connected".to_owned()),
            Some(ix) => t.trace(Kind::Clock, mi, m.mods[mi].nets[ix])?,
        },
    };
    match (traced, clk) {
        (Traced::Port { port, inverted }, Some((_, rising))) => {
            let edge = if rising ^ inverted {
                Edge::Rising
            } else {
                Edge::Falling
            };
            out.domain = Some(DomainKey { clock: port, edge });
        }
        (Traced::Stop(why), _) => {
            out.class = Some((UnscannedClass::UncontrollableClock, why));
        }
        (Traced::Port { .. }, None) => {}
    }
    out.undecided.append(&mut t.undecided);
    if out.class.is_some() {
        return Ok(out);
    }
    // The asynchronous controls, in shift and in capture.
    let controls: Vec<(Control, &Function)> =
        [(Control::Clear, &seq.clear), (Control::Preset, &seq.preset)]
            .into_iter()
            .filter_map(|(n, f)| f.as_ref().map(|f| (n, f)))
            .collect();
    let mut flagged: Vec<Control> = Vec::new();
    for (mode, vals) in [("shift", Some(shift)), ("capture", capture)] {
        let Some(vals) = vals else {
            continue;
        };
        let mut t = Tracer::new(m, vals, opts.conflicts);
        for &(which, f) in &controls {
            if flagged.contains(&which) {
                continue;
            }
            let before = out.internal.len() + out.active.len();
            check_control(
                &mut t,
                &mut out,
                (mode, which),
                (&full, mi, item.inst, master),
                &nets,
                f,
            )?;
            if out.internal.len() + out.active.len() > before {
                flagged.push(which);
            }
        }
        out.undecided.append(&mut t.undecided);
    }
    Ok(out)
}

fn check_control(
    t: &mut Tracer<'_, '_>,
    out: &mut FlopOut,
    (mode, control): (&str, Control),
    (full, mi, inst, master): (&str, usize, InstId, &sc_db::library::Master),
    nets: &[Option<usize>],
    f: &Function,
) -> Result<(), Diagnostic> {
    let which = control.name();
    let flaw = |text: String| Flaw {
        flop: full.to_owned(),
        text,
        inst: Some(inst),
        control: Some(control),
    };
    let read = |t: &Tracer<'_, '_>, p: u16| -> V3 {
        nets.get(usize::from(p))
            .copied()
            .flatten()
            .map_or(V3::X, |ix| t.val(mi, ix))
    };
    let mut v = eval(f, &|p| read(t, p));
    let vars: Vec<u16> = match f {
        Function::TruthTable { vars, .. } => vars
            .iter()
            .filter_map(|v| {
                if let FnVar::Pin(p) = v {
                    Some(*p)
                } else {
                    None
                }
            })
            .collect(),
        Function::Aig(a) => a
            .vars
            .iter()
            .filter_map(|v| {
                if let FnVar::Pin(p) = v {
                    Some(*p)
                } else {
                    None
                }
            })
            .collect(),
    };
    if v == V3::X {
        for &p in &vars {
            if let Some(ix) = nets.get(usize::from(p)).copied().flatten() {
                t.refine(mi, ix)?;
            }
        }
        v = eval(f, &|p| read(t, p));
    }
    match v {
        V3::Zero => Ok(()),
        V3::One => {
            out.active
                .push(flaw(format!("the {which} is active in {mode}")));
            Ok(())
        }
        V3::X => {
            // Held from outside when every pin of the control reaches a top input.
            let mut ports: Vec<(u16, PortId, bool)> = Vec::new();
            for &p in &vars {
                let Some(ix) = nets.get(usize::from(p)).copied().flatten() else {
                    out.internal.push(flaw(format!(
                        "an unconnected pin `{}` of its {which}",
                        master.pins[usize::from(p)].name
                    )));
                    return Ok(());
                };
                if t.val(mi, ix) != V3::X {
                    continue;
                }
                let net = t.m.mods[mi].nets[ix];
                match t.trace(Kind::Control, mi, net)? {
                    Traced::Port { port, inverted } => ports.push((p, port, inverted)),
                    Traced::Stop(why) => {
                        out.internal
                            .push(flaw(format!("its {which} is driven by {why}")));
                        return Ok(());
                    }
                }
            }
            // The values of the ports that make the control inactive: the first assignment
            // (ports as bits, in pin order) under which the control function is 0.
            let mut found = false;
            if ports.len() <= 6 {
                for bits in 0..(1u32 << ports.len()) {
                    let at = |p: u16| match ports.iter().position(|e| e.0 == p) {
                        Some(k) => V3::from_bool(bits >> k & 1 == 1),
                        None => read(t, p),
                    };
                    if eval(f, &at) == V3::Zero {
                        for (k, &(_, port, inv)) in ports.iter().enumerate() {
                            out.held.push((port, (bits >> k & 1 == 1) ^ inv));
                        }
                        found = true;
                        break;
                    }
                }
            }
            if !found {
                // No test value of the ports holds it: the insertion forces it inactive.
                out.internal.push(flaw(format!(
                    "its {which} is not held inactive by any value of the top inputs that drive it"
                )));
            }
            Ok(())
        }
    }
}

fn items_of(m: &Model<'_>, mi: usize) -> Vec<Item> {
    let mut v = Vec::new();
    for &inst in &m.mods[mi].insts {
        let Some(master) = m.master(inst) else {
            continue;
        };
        let kind = match (master.class, master.seq.as_ref().map(|s| s.kind)) {
            (MasterClass::Block, _) => ItemKind::Macro,
            (_, Some(SeqKind::Flop)) => ItemKind::Flop,
            (_, Some(SeqKind::Latch)) => ItemKind::Latch,
            (_, Some(SeqKind::ClockGate)) => ItemKind::Gate,
            _ => continue,
        };
        v.push(Item { mi, inst, kind });
    }
    v
}

fn aggregate(code: sc_api::diag::Code, what: &str, flaws: &[Flaw]) -> Option<Diagnostic> {
    if flaws.is_empty() {
        return None;
    }
    let list = flaws
        .iter()
        .take(SHOWN)
        .map(|f| format!("`{}`: {}", f.flop, f.text))
        .collect::<Vec<_>>()
        .join("; ");
    let more = if flaws.len() > SHOWN {
        format!(" and {} more", flaws.len() - SHOWN)
    } else {
        String::new()
    };
    Some(
        Diagnostic::new(code, format!("{} {what}: {list}{more}", flaws.len())).with_payload(json!({
            "count": flaws.len(),
            "first": flaws.iter().take(SHOWN).map(|f| json!({"flop": f.flop, "why": f.text})).collect::<Vec<_>>(),
        })),
    )
}

/// Checks the scan rules of `design`.
///
/// `consts` hold the test ports at their values; with the design's [`ScanRecord`] they come from
/// [`TestConstants::of_record`], before the insertion from the planned ports. The check also
/// reads the record, when there is one: a chain cell that is gone, a scan pin that is gone, a
/// port that is gone and a chain cell whose clock does not reach the chain's domain are errors.
///
/// `threads` is the size of the pool the check runs in; 0 runs it in the pool of the caller. The
/// result is the same at any thread count.
///
/// # Errors
/// `DFT0017` for a design without a top module, `DFT0018` for one without a library set, and
/// the kernel and solver errors.
pub fn check(
    design: &Design,
    libs: &LibSet,
    consts: &TestConstants,
    opts: &RuleOpts,
    threads: usize,
) -> Result<RuleReport, Diagnostic> {
    if threads == 0 {
        run(design, libs, consts, opts)
    } else {
        sc_kernel::run_at(threads, || run(design, libs, consts, opts))?
    }
}

/// The path of an instance of the module of row `k` that is not the first one the model met,
/// in the context of its parent's first instance.
fn second_instance(design: &Design, m: &Model, k: usize) -> String {
    let first = m.mods[k].parent.map(|(_, i)| i);
    let id = m.mods[k].id;
    for i in 0..design.insts.len() {
        let inst = sc_core::id::InstId::new(i);
        if !design.insts.is_alive(inst)
            || Some(inst) == first
            || *design.insts.master.get(i) != sc_db::MasterRef::Module(id)
        {
            continue;
        }
        let parent = *design.insts.parent.get(i);
        let name = sc_core::names::NameLookup::name(design, *design.insts.name.get(i));
        let path = m
            .mods
            .iter()
            .position(|x| x.id == parent)
            .map_or("", |row| m.paths[row].as_str());
        return sc_core::hier_name::object(path, name);
    }
    m.paths[k].clone()
}

#[allow(clippy::too_many_lines, reason = "the steps of the check in order")]
fn run(
    design: &Design,
    libs: &LibSet,
    consts: &TestConstants,
    opts: &RuleOpts,
) -> Result<RuleReport, Diagnostic> {
    let Some(top) = design.top else {
        return Err(Diagnostic::new(NO_TOP, "the design has no top module"));
    };
    if design.libs.is_none() {
        return Err(Diagnostic::new(
            NO_LIBRARY,
            "the design holds no library set: run `lib.load` first",
        ));
    }
    let m = Model::new(design, libs, top)?;
    let shift = propagate(&m, &TestConstants::sorted(&consts.shift))?;
    let capture = if consts.capture.is_empty() {
        None
    } else {
        Some(propagate(&m, &TestConstants::sorted(&consts.capture))?)
    };
    let mut report = RuleReport::default();
    for (k, md) in m.mods.iter().enumerate() {
        if md.instances > 1 {
            let module = design.name(*design.modules.name.get(md.id.raw()));
            report.violations.push(
                sc_db::hier::SharedModule {
                    inst: second_instance(design, &m, k),
                    module: module.to_owned(),
                    count: md.instances - 1,
                }
                .diagnostic()
                .with_payload(json!({ "module": design.name(*design.modules.name.get(md.id.raw())), "instances": md.instances })),
            );
        }
    }
    for (mi, cells) in &shift.loops {
        report.violations.push(
            Diagnostic::new(
                COMB_LOOP,
                format!(
                    "module row `{}` has {} combinational cells on a loop, the first is `{}`",
                    if m.paths[*mi].is_empty() {
                        "(top)"
                    } else {
                        m.paths[*mi].as_str()
                    },
                    cells.len(),
                    m.full_name(*mi, cells[0]),
                ),
            )
            .with_payload(json!({ "cells": cells.len() })),
        );
    }
    // The cells that matter, per module in parallel.
    let rows: Vec<usize> = (0..m.mods.len()).collect();
    let per_mod = sc_kernel::try_map_costed(
        &rows,
        |&mi| m.mods[mi].insts.len() as u64 + 1,
        |_, &mi| Ok(items_of(&m, mi)),
    )?;
    let items: Vec<Item> = per_mod.into_iter().flatten().collect();
    let flops: Vec<&Item> = items.iter().filter(|i| i.kind == ItemKind::Flop).collect();
    let flop_out = sc_kernel::try_map_costed(
        &flops,
        |i| m.mods[i.mi].insts.len() as u64 + 1,
        |_, i| check_flop(&m, &shift, capture.as_ref(), opts, i),
    )?;
    let gates: Vec<&Item> = items.iter().filter(|i| i.kind == ItemKind::Gate).collect();
    let gate_out = sc_kernel::try_map_costed(
        &gates,
        |i| m.mods[i.mi].insts.len() as u64 + 1,
        |_, i| {
            let mut t = Tracer::new(&m, &shift, opts.conflicts);
            let state = match m
                .master(i.inst)
                .and_then(|ms| ms.seq.as_ref().and_then(|s| s.clock_gate).map(|g| (ms, g)))
            {
                Some((ms, g)) => t.gate_state(i.mi, i.inst, ms, &g)?,
                None => GateState::NoTestPin,
            };
            Ok((i.mi, i.inst, state, t.undecided))
        },
    )?;
    // Classes, in a total order.
    let mut undecided: BTreeSet<String> = BTreeSet::new();
    let mut classes: Vec<(UnscannedClass, Vec<ClassRow>)> = Vec::new();
    let mut add = |class: UnscannedClass, mi: usize, inst: InstId, why: String| {
        let name = m.inst_name(inst).to_owned();
        let path = m.paths[mi].clone();
        match classes.iter_mut().find(|c| c.0 == class) {
            Some(c) => c.1.push((path, name, inst, why)),
            None => classes.push((class, vec![(path, name, inst, why)])),
        }
    };
    let mut scan: Vec<(DomainKey, String, String, InstId)> = Vec::new();
    let mut internal: Vec<Flaw> = Vec::new();
    let mut active: Vec<Flaw> = Vec::new();
    let mut held: Vec<(PortId, bool)> = Vec::new();
    for o in flop_out {
        undecided.extend(o.undecided);
        held.extend(o.held);
        internal.extend(o.internal);
        active.extend(o.active);
        match (o.class, o.domain) {
            (Some((c, why)), _) => add(c, o.mi, o.inst, why),
            (None, Some(d)) => scan.push((
                d,
                m.paths[o.mi].clone(),
                m.inst_name(o.inst).to_owned(),
                o.inst,
            )),
            (None, None) => add(
                UnscannedClass::UncontrollableClock,
                o.mi,
                o.inst,
                "no clock".to_owned(),
            ),
        }
    }
    for i in items
        .iter()
        .filter(|i| matches!(i.kind, ItemKind::Latch | ItemKind::Macro))
    {
        let class = if i.kind == ItemKind::Latch {
            UnscannedClass::NotAFlop
        } else {
            UnscannedClass::InMacro
        };
        add(class, i.mi, i.inst, String::new());
    }
    scan.sort();
    report.scannable = scan.iter().map(|s| s.3).collect();
    report.domains = scan.iter().map(|s| s.0).collect();
    classes.sort_by_key(|c| c.0);
    for (class, mut list) in classes {
        list.sort();
        let n = list.len();
        let names: Vec<String> = list
            .iter()
            .take(SHOWN)
            .map(|e| sc_core::hier_name::object(&e.0, &e.1))
            .collect();
        let shown = names
            .iter()
            .map(|s| format!("`{s}`"))
            .collect::<Vec<_>>()
            .join(", ");
        let more = if n > SHOWN {
            format!(" and {} more", n - SHOWN)
        } else {
            String::new()
        };
        let reason = match list.first() {
            Some(e) if class == UnscannedClass::UncontrollableClock => {
                format!("; the first, because its clock comes from {}", e.3)
            }
            _ => String::new(),
        };
        let msg = format!("{n} {}: {shown}{more}{reason}", class.what());
        report
            .notes
            .push(Diagnostic::new(class.code(), msg).with_payload(json!({
                "class": class.name(), "count": n, "first": names,
            })));
        report.first_names.push(names);
        report
            .classes
            .push((class, list.into_iter().map(|e| e.2).collect()));
    }
    // Gates.
    let mut tally = GateTally::default();
    let mut closed: Vec<Flaw> = Vec::new();
    for (mi, inst, state, und) in gate_out {
        undecided.extend(und);
        tally.gates += 1;
        let why = match state {
            GateState::Open => {
                tally.open += 1;
                continue;
            }
            GateState::TiedOff => {
                tally.tied_off += 1;
                "its test pin is tied off"
            }
            GateState::Logic => {
                tally.logic += 1;
                "its test pin is driven by logic that the test constants do not fix"
            }
            GateState::NoTestPin => {
                tally.no_test_pin += 1;
                "the cell has no test pin and its enable is not 1"
            }
        };
        if state == GateState::TiedOff {
            report.tied_gates.push(inst);
        }
        closed.push(Flaw {
            flop: m.full_name(mi, inst),
            text: why.to_owned(),
            inst: Some(inst),
            control: None,
        });
    }
    report.gates = tally;
    if tally.gates > 0 {
        report.notes.push(
            Diagnostic::new(
                GATE_TALLY,
                format!(
                    "{} clock gates: {} open in shift, {} with the test pin tied off, {} with the test pin on logic, {} without a test pin",
                    tally.gates, tally.open, tally.tied_off, tally.logic, tally.no_test_pin
                ),
            )
            .with_payload(json!({
                "gates": tally.gates, "open": tally.open, "tied_off": tally.tied_off,
                "logic": tally.logic, "no_test_pin": tally.no_test_pin,
            })),
        );
    }
    let rec = ScanRecord::of(design);
    if rec.is_some() {
        closed.sort_by(|a, b| a.flop.cmp(&b.flop));
        report.violations.extend(aggregate(
            GATE_CLOSED,
            "clock gates are not open in shift",
            &closed,
        ));
    }
    report.tied_gates.sort_unstable();
    held.sort_unstable();
    held.dedup();
    report.held = held;
    let mut ia: Vec<(InstId, Control)> = internal
        .iter()
        .filter_map(|f| f.inst.zip(f.control))
        .collect();
    ia.sort_unstable();
    ia.dedup();
    report.internal_async = ia;
    report.violations.extend(aggregate(
        ASYNC_INTERNAL,
        "asynchronous controls are driven from inside the design and not held",
        &sorted(internal),
    ));
    report.violations.extend(aggregate(
        ASYNC_ACTIVE,
        "asynchronous controls are active under the test constants",
        &sorted(active),
    ));
    if let Some(rec) = rec {
        check_record(design, rec, &mut report);
    }
    report.undecided = undecided.len();
    if !undecided.is_empty() {
        let names: Vec<String> = undecided.into_iter().collect();
        report.notes.push(
            Diagnostic::new(
                UNDECIDED,
                format!(
                    "{} nets on clock or control paths are not decided within the budget of `sat.inproc_conflicts`: {}",
                    names.len(),
                    first_names(&names, SHOWN)
                ),
            )
            .with_payload(json!({ "count": names.len(), "first": names.iter().take(SHOWN).collect::<Vec<_>>() })),
        );
    }
    Ok(report)
}

fn sorted(mut v: Vec<Flaw>) -> Vec<Flaw> {
    v.sort_by(|a, b| a.flop.cmp(&b.flop));
    v
}

/// One diagnostic for the positions of one chain that broke one rule.
fn positions(
    code: sc_api::diag::Code,
    chain: &str,
    what: &str,
    at: &[(usize, String)],
) -> Option<Diagnostic> {
    if at.is_empty() {
        return None;
    }
    let list = at
        .iter()
        .take(SHOWN)
        .map(|(p, n)| {
            if n.is_empty() {
                format!("{p}")
            } else {
                format!("{p} (`{n}`)")
            }
        })
        .collect::<Vec<_>>()
        .join(", ");
    let more = if at.len() > SHOWN {
        format!(" and {} more", at.len() - SHOWN)
    } else {
        String::new()
    };
    Some(
        Diagnostic::new(
            code,
            format!(
                "chain `{chain}`: {what} at {} position{} (counted from 0): {list}{more}",
                at.len(),
                if at.len() == 1 { "" } else { "s" },
            ),
        )
        .with_payload(json!({
            "chain": chain,
            "count": at.len(),
            "positions": at.iter().take(SHOWN).map(|a| a.0).collect::<Vec<_>>(),
        })),
    )
}

#[allow(
    clippy::too_many_lines,
    reason = "one check after the other over the record"
)]
/// The record against the design and the rule results: every cell, pin and port it names is
/// still there, and the clock of every cell reaches the domain of its chain.
fn check_record(d: &Design, rec: &ScanRecord, report: &mut RuleReport) {
    let port_live = |p: PortId| p.raw() != GONE && p.raw() < d.ports.len() && d.ports.is_alive(p);
    let inst_live = |i: InstId| i.raw() != GONE && i.raw() < d.insts.len() && d.insts.is_alive(i);
    let pin_live = |p: sc_core::id::PinId| {
        p.raw() != GONE
            && p.raw() < d.pins.len()
            && *d.pins.alive.get(p.raw())
            && inst_live(*d.pins.inst.get(p.raw()))
    };
    let mut ports: Vec<(String, PortId)> = vec![("scan enable".to_owned(), rec.ports.scan_enable)];
    if let Some(t) = rec.ports.test_mode {
        ports.push(("test mode".to_owned(), t));
    }
    ports.extend(rec.ports.held.iter().map(|h| ("held".to_owned(), h.0)));
    for c in &rec.chains {
        ports.push((format!("clock of chain `{}`", c.name), c.domain.clock));
        for (role, e) in [("scan in", c.scan_in), ("scan out", c.scan_out)] {
            match e {
                ScanEnd::Port(p) | ScanEnd::SharedPort { port: p, .. } => {
                    ports.push((format!("{role} of chain `{}`", c.name), p));
                }
            }
        }
    }
    for (role, p) in ports {
        if !port_live(p) {
            report.violations.push(
                Diagnostic::new(
                    PORT_GONE,
                    format!(
                        "the {role} port of the scan record (row {}) was deleted",
                        p.raw()
                    ),
                )
                .with_payload(json!({ "role": role, "port": p.raw() })),
            );
        }
    }
    let mut dom: Vec<(InstId, DomainKey)> = report
        .scannable
        .iter()
        .copied()
        .zip(report.domains.iter().copied())
        .collect();
    dom.sort_unstable_by_key(|e| e.0);
    for c in &rec.chains {
        let (mut gone, mut pin_gone, mut clock) = (Vec::new(), Vec::new(), Vec::new());
        let mut pin_open = Vec::new();
        let mut seen_rising = false;
        let connected = |p: sc_core::id::PinId| {
            (*d.pins.net.get(p.raw())).is_some_and(|n| n.raw() < d.nets.len() && d.nets.is_alive(n))
        };
        for (pos, cell) in c.cells.iter().enumerate() {
            report.cells_checked += 1;
            if !inst_live(cell.inst) {
                let name = if cell.inst.raw() != GONE && cell.inst.raw() < d.insts.len() {
                    d.name(*d.insts.name.get(cell.inst.raw())).to_owned()
                } else {
                    String::new()
                };
                gone.push((pos, name));
                continue;
            }
            let name = d.name(*d.insts.name.get(cell.inst.raw())).to_owned();
            if !pin_live(cell.si) || !pin_live(cell.so) {
                pin_gone.push((pos, name.clone()));
            } else if !connected(cell.si) || !connected(cell.so) {
                pin_open.push((pos, name.clone()));
            }
            // A chain of a rising domain may start with falling-edge cells of the same clock
            // (`dft.mix = edges`): falling-edge cells come first, so the data a falling-edge
            // cell hands on is stable at the rising edge that the next cell captures on.
            let ok = dom
                .binary_search_by_key(&cell.inst, |e| e.0)
                .is_ok_and(|i| {
                    let d = dom[i].1;
                    if d.clock != c.domain.clock {
                        return false;
                    }
                    match (d.edge, c.domain.edge) {
                        (Edge::Rising, Edge::Rising) => {
                            seen_rising = true;
                            true
                        }
                        (Edge::Falling, Edge::Rising) => !seen_rising,
                        (a, b) => a == b,
                    }
                });
            if !ok {
                clock.push((pos, name));
            }
        }
        report.chains_checked += 1;
        let v = &mut report.violations;
        v.extend(positions(
            CHAIN_CELL_GONE,
            &c.name,
            "the cell was deleted",
            &gone,
        ));
        v.extend(positions(
            CHAIN_PIN_GONE,
            &c.name,
            "a scan in or scan out pin of the cell is gone",
            &pin_gone,
        ));
        v.extend(positions(
            CHAIN_PIN_OPEN,
            &c.name,
            "a scan in or scan out pin of the cell is not connected",
            &pin_open,
        ));
        v.extend(positions(
            CHAIN_CLOCK,
            &c.name,
            "the clock of the cell does not reach the domain of the chain",
            &clock,
        ));
    }
    // Cells the insertion added.
    let mut added: Vec<InstId> = rec.inserted.clone();
    for c in &rec.chains {
        for e in [c.scan_in, c.scan_out] {
            if let ScanEnd::SharedPort { mux: Some(m), .. } = e {
                added.push(m);
            }
        }
    }
    added.sort_unstable();
    added.dedup();
    let lost: Vec<String> = added
        .iter()
        .filter(|&&i| !inst_live(i))
        .map(|i| format!("{}", i.raw()))
        .collect();
    if !lost.is_empty() {
        report.violations.push(
            Diagnostic::new(
                INSERTED_GONE,
                format!(
                    "{} cells that the insertion added were deleted, rows {}",
                    lost.len(),
                    first_names(&lost, SHOWN)
                ),
            )
            .with_payload(json!({ "count": lost.len() })),
        );
    }
    // Every scannable flop is in a chain, and no cell is in the chains twice.
    let mut in_chain: Vec<InstId> = rec
        .chains
        .iter()
        .flat_map(|c| c.cells.iter().map(|x| x.inst))
        .filter(|i| i.raw() != GONE)
        .collect();
    in_chain.sort_unstable();
    let twice: Vec<String> = in_chain
        .windows(2)
        .filter(|w| w[0] == w[1])
        .map(|w| d.name(*d.insts.name.get(w[0].raw())).to_owned())
        .collect();
    if !twice.is_empty() {
        report.violations.push(
            Diagnostic::new(
                CELL_TWICE,
                format!(
                    "{} cells are in the chains more than once: {}",
                    twice.len(),
                    first_names(&twice, SHOWN)
                ),
            )
            .with_payload(json!({ "count": twice.len() })),
        );
    }
    let loose: Vec<String> = report
        .scannable
        .iter()
        .filter(|i| in_chain.binary_search(i).is_err())
        .map(|i| d.name(*d.insts.name.get(i.raw())).to_owned())
        .collect();
    if !loose.is_empty() {
        report.violations.push(
            Diagnostic::new(
                NOT_IN_CHAIN,
                format!(
                    "{} scannable flops are in no chain: {}",
                    loose.len(),
                    first_names(&loose, SHOWN)
                ),
            )
            .with_payload(json!({ "count": loose.len() })),
        );
    }
}
