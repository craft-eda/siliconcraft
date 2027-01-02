//! The stage `scan`: stitches the scannable flops into scan chains.
//!
//! The flops that the rule check found scannable are grouped by domain (clock port and edge, or
//! clock port with `Mix::Edges`), dealt to chains of balanced length in the order of the rule
//! check (domain, hierarchy path, instance name), and wired: the scan in of each cell takes the
//! scan out of the one before, across module boundaries through ports punched for the link. The
//! scan enable (and, when something reads it, the test mode) reaches every module that needs
//! it. The test pins of clock gates that are tied off are wired to the chosen test signal,
//! asynchronous controls driven from inside the design get a gate on the test mode, and the
//! `SCAN` record is written. See the design page `scan-insertion`.
//!
//! # Method and scale
//!
//! Analysis is read only and parallel: the plans of the segments (the flops of one chain in one
//! module) and of the reset fixes are made with `try_map_costed`, costed by the flops of the
//! segment, in the order of the input, so the result is the same at any thread count. Memory of
//! that part is the plans of the segments in flight: threads times the largest segment. The
//! edits are serial and edit-sized (`apply.rs`): one per link, one per clock gate, one per reset
//! fix, plus the ports of the module boundaries a link crosses. Their number grows with the
//! flops, not with the design, and each edit is a few table writes.

mod apply;
mod cells;
mod domain;
mod scan;
mod segment;

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use craft_api::diag::Diagnostic;
use craft_core::id::{InstId, NetId, PinId, PortId};
use craft_db::library::{FnVar, Function, Master};
use craft_db::{Design, LibSet, MasterRef, PortDir, Txn};
use serde_json::json;

use crate::codes::{
    ALREADY_SCANNED, ASYNC_INTERNAL, BAD_PORT, BLOCKED, CANNOT_HOLD, GATES_DONE, HELD_CONFLICT,
    IN_CREATED, INTERNAL, NO_CELL, NO_FLOPS, OUT_CREATED, PORT_COUNT, PORT_RENAMED, PORT_REUSED,
    PORTS_BOTH, RESETS_FIXED, RESETS_HELD, SE_CREATED, SHARED_SE_NO_MODE, TM_CREATED, first_names,
};
use crate::record::{
    Chain, ChainCell, DomainKey, Edge, ModeValues, ScanEnd, ScanRecord, TestPorts,
};
use crate::rules::{Control, RuleReport};
use apply::{Applier, ModRef, Sig};
use cells::Kit;
use sc_netlist_logic::model::Model;
use sc_netlist_logic::value::{V3, eval};
use scan::{CHUNK, Namer, names_with, top_ports, unread};
use segment::{CellPlan, Segment, plan_segment};

pub(crate) use cells::mux_roles;
pub use domain::Mix;

/// The default name of the scan enable port.
pub const DEFAULT_SCAN_ENABLE: &str = "scan_en";
/// The default name of the test mode port.
pub const DEFAULT_TEST_MODE: &str = "test_mode";
/// The default name of the scan in port of chain `n` is `scan_in_<n>`, of the scan out port
/// `scan_out_<n>`.
pub const DEFAULT_SCAN_IN: &str = "scan_in";
/// See [`DEFAULT_SCAN_IN`].
pub const DEFAULT_SCAN_OUT: &str = "scan_out";

/// The test signal a gate test enable or the select of a shared scan out takes.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum TestSignal {
    /// The scan enable.
    #[default]
    ScanEnable,
    /// The test mode.
    TestMode,
}

impl TestSignal {
    fn word(self) -> &'static str {
        match self {
            TestSignal::ScanEnable => "scan enable",
            TestSignal::TestMode => "test mode",
        }
    }
}

/// What the insertion is told.
#[derive(Clone, Debug)]
pub struct InsertOpts {
    /// The name of the scan enable port; `None` takes the default.
    pub scan_enable: Option<String>,
    /// The name of the test mode port; `None` takes the default.
    pub test_mode: Option<String>,
    /// The number of chains per domain (at least 1).
    pub chains: usize,
    /// The most flops in a chain, 0 for no limit.
    pub max_length: usize,
    /// How the domains are formed.
    pub mix: Mix,
    /// The names of the dedicated scan in ports, one per chain; empty takes the defaults.
    pub scan_in: Vec<String>,
    /// The names of the dedicated scan out ports, one per chain; empty takes the defaults.
    pub scan_out: Vec<String>,
    /// Functional input ports that carry the scan in, one per chain.
    pub shared_scan_in: Vec<String>,
    /// Functional output ports that carry the scan out, one per chain.
    pub shared_scan_out: Vec<String>,
    /// An existing top input that carries the scan enable, shared with its function. The scan
    /// enable inside the design is then the test mode AND this input, so with the test mode at 0 it
    /// is 0 whatever the input does. Needs `test_mode`.
    pub shared_scan_enable: Option<String>,
    /// The select of the output multiplexer of a shared scan out.
    pub shared_out_select: TestSignal,
    /// The signal the test pin of a clock gate takes.
    pub gate_test_enable: TestSignal,
    /// Force asynchronous controls driven from inside the design inactive in test mode.
    pub reset_fix: bool,
}

impl Default for InsertOpts {
    fn default() -> Self {
        InsertOpts {
            scan_enable: None,
            test_mode: None,
            chains: 1,
            max_length: 0,
            mix: Mix::None,
            scan_in: Vec::new(),
            scan_out: Vec::new(),
            shared_scan_in: Vec::new(),
            shared_scan_out: Vec::new(),
            shared_scan_enable: None,
            shared_out_select: TestSignal::ScanEnable,
            gate_test_enable: TestSignal::ScanEnable,
            reset_fix: true,
        }
    }
}

/// One chain of the result.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ChainSummary {
    /// The chain name.
    pub name: String,
    /// The domain.
    pub domain: DomainKey,
    /// The number of cells.
    pub length: usize,
    /// The number of segments (runs of cells in one module).
    pub segments: usize,
    /// The number of cells whose scan out shows the complement.
    pub inverting: usize,
    /// The scan in port.
    pub scan_in: String,
    /// The scan out port.
    pub scan_out: String,
}

/// What the insertion did.
#[derive(Clone, Debug, Default)]
pub struct InsertReport {
    /// The chains, in the order of the record.
    pub chains: Vec<ChainSummary>,
    /// The ports added to the top module.
    pub ports_created: Vec<String>,
    /// Clock gates whose tied test pin was wired to the test signal.
    pub gates_rewired: usize,
    /// Clock gates whose test enable was left as it is.
    pub gates_kept: usize,
    /// Asynchronous controls forced inactive in test mode.
    pub reset_fixes: usize,
    /// The gates that did it (a gate serves the controls on one net).
    pub reset_gates: usize,
    /// Top ports held inactive for the asynchronous controls they drive.
    pub held_ports: usize,
    /// Cells in chains that go through a multiplexer of the test-ready mapping.
    pub mux_cells: usize,
    /// Cells the insertion added, with the multiplexers of the mapping.
    pub inserted: usize,
    /// The notes: ports created, defaults, gates, resets.
    pub notes: Vec<Diagnostic>,
}

/// A port of the top module the insertion uses or adds.
#[derive(Clone, Debug, PartialEq, Eq)]
enum PortPlan {
    Existing(PortId),
    Create(String),
}

struct Ends {
    scan_in: PortPlan,
    shared_in: bool,
    scan_out: PortPlan,
    shared_out: bool,
}

struct ChainPlan {
    name: String,
    key: DomainKey,
    partition: String,
    segments: Vec<Vec<CellPlan>>,
}

struct ResetPlan {
    mi: usize,
    pin: segment::Slot,
    net: NetId,
    value: bool,
}

struct GatePlan {
    mi: usize,
    test: segment::Slot,
}

struct Plan {
    mods: Vec<ModRef>,
    namer: Namer,
    chains: Vec<ChainPlan>,
    ends: Vec<Ends>,
    se: PortPlan,
    tm: Option<PortPlan>,
    resets: Vec<ResetPlan>,
    gates: Vec<GatePlan>,
    kept_gates: usize,
    held: Vec<(PortId, bool)>,
    /// With `Mix::Edges`: the flops that capture on the falling edge. In a chain of the rising
    /// domain they come first and are recorded as fixed, so a reorder keeps them there.
    falling: HashSet<InstId>,
    notes: Vec<Diagnostic>,
}

/// The input port of the top module that the stage `scan` takes as a test port called `name`: a
/// port that is named in a parameter (`explicit`) or, for a default name, an input that nothing
/// reads. The rule check before the insertion holds only these ports at their test values.
#[must_use]
pub fn existing_test_port(d: &Design, name: &str, explicit: bool) -> Option<PortId> {
    let top = d.top?;
    let (_, p, dir) = top_ports(d, top, CHUNK).into_iter().find(|p| p.0 == name)?;
    if dir != PortDir::Input {
        return None;
    }
    (explicit || unread(d, &[p], CHUNK)[0]).then_some(p)
}

/// The names the plan hands out, and the notes it raises.
struct Namespace<'d> {
    d: &'d Design,
    ports: Vec<(String, PortId, PortDir)>,
    taken: HashSet<String>,
    unread: HashMap<PortId, bool>,
    notes: Vec<Diagnostic>,
}

impl Namespace<'_> {
    fn find(&self, name: &str) -> Option<&(String, PortId, PortDir)> {
        self.ports.iter().find(|p| p.0 == name)
    }

    /// An input port for `role`: the port named (`explicit`) or the default `base`.
    fn input(
        &mut self,
        role: &str,
        name: Option<&str>,
        base: &str,
    ) -> Result<PortPlan, Diagnostic> {
        let want = name.unwrap_or(base);
        match self.find(want).cloned() {
            Some((n, p, dir)) => {
                if name.is_some() {
                    if dir != PortDir::Input {
                        return Err(bad(format!(
                            "the port `{n}` named for the {role} is not an input"
                        )));
                    }
                    return Ok(PortPlan::Existing(p));
                }
                if dir == PortDir::Input && self.unread.get(&p).copied().unwrap_or(false) {
                    self.notes.push(Diagnostic::new(
                        PORT_REUSED,
                        format!("the {role} is the existing input port `{n}`, which nothing reads"),
                    ));
                    return Ok(PortPlan::Existing(p));
                }
                Ok(self.renamed(role, base))
            }
            None if self.taken.contains(want) => {
                if name.is_some() {
                    Err(bad(format!(
                        "the name `{want}` given for the {role} is the name of a net or cell of the top module"
                    )))
                } else {
                    Ok(self.renamed(role, base))
                }
            }
            None => {
                self.taken.insert(want.to_owned());
                Ok(PortPlan::Create(want.to_owned()))
            }
        }
    }

    fn renamed(&mut self, role: &str, base: &str) -> PortPlan {
        let mut k = 1u32;
        let new = loop {
            let c = format!("{base}_{k}");
            if !self.taken.contains(&c) && self.find(&c).is_none() {
                break c;
            }
            k += 1;
        };
        self.notes.push(Diagnostic::new(
            PORT_RENAMED,
            format!("the name `{base}` of the {role} is taken: the port is `{new}`"),
        ));
        self.taken.insert(new.clone());
        PortPlan::Create(new)
    }

    /// A new output port named `name` (explicit) or `base`.
    fn output(
        &mut self,
        role: &str,
        name: Option<&str>,
        base: &str,
    ) -> Result<PortPlan, Diagnostic> {
        let want = name.unwrap_or(base);
        if self.find(want).is_some() || self.taken.contains(want) {
            if name.is_some() {
                return Err(bad(format!(
                    "the name `{want}` given for the {role} is taken in the top module; name an existing output port as shared scan out to share it"
                )));
            }
            return Ok(self.renamed(role, base));
        }
        self.taken.insert(want.to_owned());
        Ok(PortPlan::Create(want.to_owned()))
    }

    /// An existing port (a scalar port, or a bit of a vector port as `name[bit]`) of the direction
    /// `dir`, for a shared scan end.
    fn shared(&self, role: &str, name: &str, dir: PortDir) -> Result<PortId, Diagnostic> {
        match self.find(name) {
            Some((_, p, d)) if *d == dir => {
                if dir == PortDir::Output && self.d.ports.net_of(*p).is_none() {
                    return Err(bad(format!(
                        "the port `{name}` named for the {role} has no net, so there is no functional output to share"
                    )));
                }
                Ok(*p)
            }
            Some(_) => Err(bad(format!(
                "the port `{name}` named for the {role} is not an {}",
                if dir == PortDir::Input {
                    "input"
                } else {
                    "output"
                }
            ))),
            None => Err(bad(format!(
                "the port `{name}` named for the {role} is not a port of the top module (a bit of a vector port is `name[bit]`)"
            ))),
        }
    }
}

fn bad(msg: String) -> Diagnostic {
    Diagnostic::new(BAD_PORT, msg)
}

/// The plan of the forced inactive value of an asynchronous control: the pin of the control
/// function and its value that make the function 0 whatever the other pins are.
fn forcing(master: &Master, control: Control) -> Option<(u16, bool)> {
    let seq = master.seq.as_ref()?;
    let f = match control {
        Control::Clear => seq.clear.as_ref()?,
        Control::Preset => seq.preset.as_ref()?,
    };
    let pins: Vec<u16> = match f {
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
    for &q in &pins {
        for v in [false, true] {
            let at = |p: u16| if p == q { V3::from_bool(v) } else { V3::X };
            if eval(f, &at) == V3::Zero {
                return Some((q, v));
            }
        }
    }
    None
}

/// The analysis: everything the edits need, from a read only view of the design.
#[allow(clippy::too_many_lines, reason = "the steps of the analysis in order")]
fn analyse(
    d: &Design,
    libs: &LibSet,
    rules: &RuleReport,
    opts: &InsertOpts,
    threads: usize,
) -> Result<Plan, Diagnostic> {
    let Some(top) = d.top else {
        return Err(Diagnostic::new(
            crate::codes::NO_TOP,
            "the design has no top module",
        ));
    };
    let model = Model::new(d, libs, top)?;
    let mods: Vec<ModRef> = model
        .mods
        .iter()
        .map(|m| ModRef {
            id: m.id,
            parent: m.parent,
        })
        .collect();
    let namer = Namer::scan(d, &mods.iter().map(|m| m.id).collect::<Vec<_>>(), CHUNK);
    // The domains and chains.
    let flops: &[InstId] = &rules.scannable;
    let row = |inst: InstId| {
        model
            .row_of(*d.insts.parent.get(inst.raw()))
            .ok_or_else(|| {
                internal(format!(
                    "the instance `{}` is in a module the top does not reach",
                    d.inst_name(inst)
                ))
            })
    };
    let mis: Vec<usize> = flops.iter().map(|&f| row(f)).collect::<Result<_, _>>()?;
    let mi_of = |f: usize| mis[f];
    let groups = domain::groups(&rules.domains, opts.mix);
    let nchains = domain::chain_count(&groups, opts.chains, opts.max_length);
    // The ports.
    let ports = top_ports(d, top, CHUNK);
    let mut bases: Vec<String> = vec![
        opts.scan_enable
            .clone()
            .unwrap_or_else(|| DEFAULT_SCAN_ENABLE.to_owned()),
        opts.test_mode
            .clone()
            .unwrap_or_else(|| DEFAULT_TEST_MODE.to_owned()),
        DEFAULT_SCAN_IN.to_owned(),
        DEFAULT_SCAN_OUT.to_owned(),
    ];
    bases.extend(opts.scan_in.iter().chain(&opts.scan_out).cloned());
    let inputs: Vec<PortId> = ports
        .iter()
        .filter(|p| p.2 == PortDir::Input)
        .map(|p| p.1)
        .collect();
    let un = unread(d, &inputs, CHUNK);
    let mut ns = Namespace {
        d,
        taken: names_with(d, top, &bases, CHUNK),
        unread: inputs.iter().copied().zip(un).collect(),
        ports,
        notes: Vec::new(),
    };
    for (list, what) in [
        (&opts.scan_in, "scan in"),
        (&opts.scan_out, "scan out"),
        (&opts.shared_scan_in, "shared scan in"),
        (&opts.shared_scan_out, "shared scan out"),
    ] {
        if !list.is_empty() && list.len() != nchains {
            return Err(Diagnostic::new(
                PORT_COUNT,
                format!(
                    "{} ports are named for {what}, and the chains are {nchains}",
                    list.len()
                ),
            )
            .with_payload(json!({ "named": list.len(), "chains": nchains })));
        }
    }
    for (a, b, what) in [
        (&opts.scan_in, &opts.shared_scan_in, "in"),
        (&opts.scan_out, &opts.shared_scan_out, "out"),
    ] {
        if !a.is_empty() && !b.is_empty() {
            return Err(Diagnostic::new(
                PORTS_BOTH,
                format!("scan {what} ports are named both as dedicated and as shared ports"),
            ));
        }
    }
    let shared_se = opts.shared_scan_enable.is_some();
    if shared_se && opts.test_mode.is_none() {
        return Err(Diagnostic::new(
            SHARED_SE_NO_MODE,
            "`shared_scan_enable` is named without `test_mode`: the shared input is gated with the test mode port",
        ));
    }
    let se = match opts.shared_scan_enable.as_deref() {
        Some(name) => PortPlan::Existing(ns.shared("shared scan enable", name, PortDir::Input)?),
        None => ns.input(
            "scan enable",
            opts.scan_enable.as_deref(),
            DEFAULT_SCAN_ENABLE,
        )?,
    };
    let shared_out = !opts.shared_scan_out.is_empty();
    let tm_needed = shared_se
        || !rules.internal_async.is_empty() && opts.reset_fix
        || (opts.gate_test_enable == TestSignal::TestMode && !rules.tied_gates.is_empty())
        || (opts.shared_out_select == TestSignal::TestMode && shared_out);
    let tm = if tm_needed {
        Some(ns.input("test mode", opts.test_mode.as_deref(), DEFAULT_TEST_MODE)?)
    } else {
        None
    };
    let mut ends = Vec::with_capacity(nchains);
    for n in 0..nchains {
        let (scan_in, shared_in) = match opts.shared_scan_in.get(n) {
            Some(name) => (
                PortPlan::Existing(ns.shared("shared scan in", name, PortDir::Input)?),
                true,
            ),
            None => (
                ns.input(
                    "scan in",
                    opts.scan_in.get(n).map(String::as_str),
                    &format!("{DEFAULT_SCAN_IN}_{n}"),
                )?,
                false,
            ),
        };
        let (scan_out, shared_out) = match opts.shared_scan_out.get(n) {
            Some(name) => (
                PortPlan::Existing(ns.shared("shared scan out", name, PortDir::Output)?),
                true,
            ),
            None => (
                ns.output(
                    "scan out",
                    opts.scan_out.get(n).map(String::as_str),
                    &format!("{DEFAULT_SCAN_OUT}_{n}"),
                )?,
                false,
            ),
        };
        ends.push(Ends {
            scan_in,
            shared_in,
            scan_out,
            shared_out,
        });
    }
    // Every port has one role: not two test ports, not a clock, not a held control.
    {
        let mut seen: HashSet<String> = HashSet::new();
        let mut give = |role: &str, name: String| -> Result<(), Diagnostic> {
            if seen.insert(name.clone()) {
                Ok(())
            } else {
                Err(bad(format!(
                    "the port `{name}` is given a second role ({role}); each test port has one role"
                )))
            }
        };
        let text = |p: &PortPlan| match p {
            PortPlan::Existing(p) => d.port_names(p.raw()).0,
            PortPlan::Create(n) => n.clone(),
        };
        give("scan enable", text(&se))?;
        if let Some(t) = &tm {
            give("test mode", text(t))?;
        }
        for e in &ends {
            give("scan in", text(&e.scan_in))?;
            give("scan out", text(&e.scan_out))?;
        }
        let special: HashSet<String> = rules
            .domains
            .iter()
            .map(|k| k.clock)
            .chain(rules.held.iter().map(|h| h.0))
            .map(|p| d.port_names(p.raw()).0)
            .collect();
        for name in &seen {
            if special.contains(name) {
                return Err(bad(format!(
                    "the port `{name}` is a clock or holds an asynchronous control, so it cannot be a scan port or test signal"
                )));
            }
        }
    }
    // The segments of every chain, planned in parallel.
    let mut segs: Vec<Segment> = Vec::new();
    let mut chain_meta: Vec<(DomainKey, usize)> = Vec::new();
    for g in &groups {
        let mut at = 0;
        for len in domain::lengths(g.flops.len(), opts.chains, opts.max_length) {
            let c = chain_meta.len();
            segs.extend(segment::split(c, &g.flops[at..at + len], &mi_of));
            let mut key = g.key;
            if opts.mix == Mix::Edges {
                // The edge of a chain is its own: rising when any of its cells is.
                let rising = g.flops[at..at + len]
                    .iter()
                    .any(|&f| rules.domains[f].edge == Edge::Rising);
                key.edge = if rising { Edge::Rising } else { Edge::Falling };
            }
            chain_meta.push((key, len));
            at += len;
        }
    }
    let planned = run(threads, || {
        craft_kernel::try_map_costed(
            &segs,
            |s| s.flops.len() as u64 + 1,
            |_, s| plan_segment(&model, s, flops),
        )
    })??;
    let mut chains: Vec<ChainPlan> = chain_meta
        .iter()
        .enumerate()
        .map(|(n, &(key, _))| {
            let clock = d.port_names(key.clock.raw()).0;
            let partition = match opts.mix {
                Mix::Edges => clock,
                Mix::None => format!(
                    "{clock}_{}",
                    if key.edge == Edge::Rising {
                        "rise"
                    } else {
                        "fall"
                    }
                ),
            };
            ChainPlan {
                name: format!("chain{n}"),
                key,
                partition,
                segments: Vec::new(),
            }
        })
        .collect();
    for (s, p) in segs.iter().zip(planned) {
        chains[s.chain].segments.push(p);
    }
    // The reset fixes.
    let mut resets = Vec::new();
    if opts.reset_fix {
        let items: Vec<(InstId, Control)> = rules.internal_async.clone();
        let made = run(threads, || {
            craft_kernel::try_map(&items, |_, &(inst, control)| {
                let mi = row(inst)?;
                let name = model.full_name(mi, inst);
                let hold = || {
                    Diagnostic::new(
                        CANNOT_HOLD,
                        format!(
                            "the {} of flop `{name}` cannot be forced inactive: no pin value makes it so",
                            control.name()
                        ),
                    )
                };
                let master = model.master(inst).ok_or_else(hold)?;
                let (pin_ix, value) = forcing(master, control).ok_or_else(hold)?;
                let map = model.pin_map(inst, master);
                let pin = map[usize::from(pin_ix)];
                let net = pin.and_then(|p| model.pin_net(p)).ok_or_else(hold)?;
                Ok(ResetPlan {
                    mi,
                    pin: segment::Slot {
                        inst,
                        name: master.pins[usize::from(pin_ix)].name.clone(),
                        pin,
                    },
                    net,
                    value,
                })
            })
        })??;
        resets = made;
    }
    // The clock gates.
    let mut gates = Vec::new();
    for &g in &rules.tied_gates {
        let mi = row(g)?;
        let Some(test) = model.master(g).and_then(|m| {
            let ix = m.seq.as_ref()?.clock_gate?.test_pin?;
            let map = model.pin_map(g, m);
            Some(segment::Slot {
                inst: g,
                name: m.pins[usize::from(ix)].name.clone(),
                pin: map[usize::from(ix)],
            })
        }) else {
            return Err(internal(format!(
                "the test pin of the clock gate `{}` does not resolve",
                model.full_name(mi, g)
            )));
        };
        // Only a test pin on a constant 0 is rewired. A pin that logic drives, even logic that
        // is 0 in shift, is functional and stays: the gate is kept and counted.
        let tied = test
            .pin
            .and_then(|p| model.pin_net(p))
            .is_some_and(|n| d.nets.constant_of(n) == Some(false));
        if tied {
            gates.push(GatePlan { mi, test });
        }
    }
    let kept_gates = rules.gates.gates - gates.len();
    Ok(Plan {
        mods,
        namer,
        chains,
        ends,
        se,
        tm,
        resets,
        gates,
        kept_gates,
        held: rules.held.clone(),
        falling: if opts.mix == Mix::Edges {
            rules
                .scannable
                .iter()
                .zip(&rules.domains)
                .filter(|(_, k)| k.edge == Edge::Falling)
                .map(|(&i, _)| i)
                .collect()
        } else {
            HashSet::new()
        },
        notes: ns.notes,
    })
}

fn run<R: Send>(threads: usize, f: impl FnOnce() -> R + Send) -> Result<R, Diagnostic> {
    if threads == 0 {
        Ok(f())
    } else {
        craft_kernel::run_at(threads, f)
    }
}

/// Stitches the scannable flops of `rules` into chains and writes the `SCAN` record.
///
/// `rules` is the result of the rule check of the design as it is in `txn`. `usable` says which
/// library cells the insertion may add (an inverter, AND, OR and multiplexer cells). `threads` is
/// the size of the pool of the analysis; 0 runs it in the pool of the caller. The result is the
/// same at any thread count. The caller drops the transaction on `Err`.
///
/// # Errors
/// `DFT0031` for a design with a record, `DFT0033` for a violation of the rules that the
/// insertion does not fix, `DFT0032` for no scannable flop, `DFT0034` to `DFT0039` for the ports
/// and the controls, `DFT0043` for a flop with no scan cell and no multiplexer, `DFT0037` for a
/// missing library cell, and the database errors.
#[allow(clippy::too_many_lines, reason = "the edits in order")]
pub fn insert(
    txn: &mut Txn<'_>,
    libs: &LibSet,
    rules: &RuleReport,
    opts: &InsertOpts,
    usable: &dyn Fn(&Master) -> bool,
    threads: usize,
) -> Result<InsertReport, Diagnostic> {
    if ScanRecord::of(txn.design()).is_some() {
        return Err(Diagnostic::new(
            ALREADY_SCANNED,
            "the design has a scan record already: the stage `scan` runs once",
        ));
    }
    if let Some(v) = rules
        .violations
        .iter()
        .find(|v| v.code() != ASYNC_INTERNAL || !opts.reset_fix)
    {
        return Err(Diagnostic::new(
            BLOCKED,
            format!("the rule check found {}: {}", v.code().as_str(), v.message),
        ));
    }
    if rules.scannable.is_empty() {
        return Err(Diagnostic::new(
            NO_FLOPS,
            "no flop can be scanned: `dft.check` lists the classes of the flops left out",
        ));
    }
    let mut conflict: Vec<String> = Vec::new();
    for w in rules.held.windows(2) {
        if w[0].0 == w[1].0 && w[0].1 != w[1].1 {
            conflict.push(txn.design().port_names(w[0].0.raw()).0);
        }
    }
    if !conflict.is_empty() {
        return Err(Diagnostic::new(
            HELD_CONFLICT,
            format!(
                "the port{} {} must be 0 for some asynchronous controls and 1 for others to be inactive",
                if conflict.len() == 1 { "" } else { "s" },
                first_names(&conflict, 5)
            ),
        ));
    }
    let kit = Kit::find(libs, usable);
    let mut plan = analyse(txn.design(), libs, rules, opts, threads)?;
    let mut report = InsertReport {
        notes: std::mem::take(&mut plan.notes),
        ..InsertReport::default()
    };
    let need = |what: &str, have: bool| {
        if have {
            Ok(())
        } else {
            Err(Diagnostic::new(
                NO_CELL,
                format!("the libraries have no usable {what}"),
            ))
        }
    };
    if plan.resets.iter().any(|r| r.value) {
        need("2-input OR cell for the reset fixes", kit.or2.is_some())?;
    }
    if plan.resets.iter().any(|r| !r.value) {
        need("2-input AND cell for the reset fixes", kit.and2.is_some())?;
    }
    if opts.shared_scan_enable.is_some() {
        need(
            "2-input AND cell for the gated scan enable",
            kit.and2.is_some(),
        )?;
    }
    if plan.ends.iter().any(|e| e.shared_out) {
        need("multiplexer for a shared scan out", kit.mux.is_some())?;
    }
    let shared_se = opts.shared_scan_enable.is_some();
    let top = plan.mods[0].id;
    let mut ap = Applier::new(txn, kit, std::mem::take(&mut plan.namer), plan.mods.clone());
    // A shared scan out takes the net of its port: no other input, inout or shared scan out
    // port may sit on that net (the multiplexer would drive it a second time).
    if plan.ends.iter().any(|e| e.shared_out) {
        let shared: Vec<PortId> = plan
            .ends
            .iter()
            .filter(|e| e.shared_out)
            .filter_map(|e| match e.scan_out {
                PortPlan::Existing(p) => Some(p),
                PortPlan::Create(_) => None,
            })
            .collect();
        let d = ap.design();
        let all = top_ports(d, top, CHUNK);
        for &p in &shared {
            let Some(n) = d.ports.net_of(p) else { continue };
            for (name, q, dir) in &all {
                if *q != p
                    && d.ports.net_of(*q) == Some(n)
                    && (*dir != PortDir::Output || shared.contains(q))
                {
                    return Err(Diagnostic::new(
                        BAD_PORT,
                        format!(
                            "the shared scan out port `{}` is on one net with the port `{name}`, which is an input, an inout or another shared scan out",
                            d.port_names(p.raw()).0
                        ),
                    ));
                }
            }
        }
    }
    // The test ports.
    let mut created: Vec<String> = Vec::new();
    let port_net = |ap: &mut Applier<'_, '_>,
                    p: &PortPlan,
                    dir: PortDir,
                    created: &mut Vec<String>|
     -> Result<(PortId, NetId), Diagnostic> {
        match p {
            PortPlan::Existing(id) => {
                let net = if let Some(n) = ap.design().ports.net_of(*id) {
                    n
                } else {
                    let (_, n) = ap.new_net(0)?;
                    ap.txn.connect_port(*id, Some(n))?;
                    n
                };
                Ok((*id, net))
            }
            PortPlan::Create(name) => {
                let net = ap.txn.add_net(craft_db::ROOT_SCOPE, name, top)?;
                let port = ap.txn.add_port(top, name, None, dir)?;
                ap.txn.connect_port(port, Some(net))?;
                created.push(name.clone());
                Ok((port, net))
            }
        }
    };
    let (se_port, se_net) = port_net(&mut ap, &plan.se, PortDir::Input, &mut created)?;
    if !shared_se {
        ap.set_top(Sig::ScanEnable, se_net);
    }
    if let PortPlan::Create(n) = &plan.se {
        report.notes.push(Diagnostic::new(
            SE_CREATED,
            format!("the scan enable port `{n}` was created"),
        ));
    }
    let mut tm_port = None;
    if let Some(p) = &plan.tm {
        let (port, net) = port_net(&mut ap, p, PortDir::Input, &mut created)?;
        ap.set_top(Sig::TestMode, net);
        tm_port = Some(port);
        if let PortPlan::Create(n) = p {
            report.notes.push(Diagnostic::new(
                TM_CREATED,
                format!(
                    "the test mode port `{n}` was created: {}",
                    reads_of(opts, &plan)
                ),
            ));
        }
    }
    // A shared scan enable: the scan enable inside is the test mode AND the shared input.
    if shared_se {
        let Some(g) = ap.kit.and2 else {
            return Err(internal(
                "a gated scan enable without an AND cell".to_owned(),
            ));
        };
        let tm_net = ap.sig(0, Sig::TestMode)?;
        let (_, out) = ap.new_net(0)?;
        // A gate of the test mode: no cell of the design to take a scope from, so it stays in
        // the top scope of the hierarchy record (bare `g<k>`).
        let name = ap.namer.inst(top)?;
        let inst = ap
            .txn
            .add_inst(craft_db::ROOT_SCOPE, &name, top, MasterRef::LibCell(g.cell))?;
        let master = libs.master(g.cell);
        for (ix, net) in [(g.a, se_net), (g.b, tm_net), (g.out, out)] {
            let pin = ap.txn.add_pin(inst, &master.pins[usize::from(ix)].name)?;
            ap.txn.connect(pin, Some(net))?;
        }
        ap.inserted.push(inst);
        ap.set_top(Sig::ScanEnable, out);
    }
    // The chains.
    let mut chains: Vec<Chain> = Vec::new();
    let mut in_created: Vec<String> = Vec::new();
    let mut out_created: Vec<String> = Vec::new();
    let mut inserted: Vec<InstId> = Vec::new();
    // The multiplexers of the shared scan outs: (net of the port, function pin, output pin).
    let mut out_muxes: Vec<(NetId, PinId, PinId)> = Vec::new();
    for (n, cp) in plan.chains.iter().enumerate() {
        let ends = &plan.ends[n];
        let (in_port, in_net) = port_net(&mut ap, &ends.scan_in, PortDir::Input, &mut created)?;
        if let PortPlan::Create(name) = &ends.scan_in {
            in_created.push(name.clone());
        }
        let mut carry = (0usize, in_net);
        let mut cells: Vec<ChainCell> = Vec::new();
        for seg in &cp.segments {
            for c in seg {
                let net = ap.move_net(carry.0, carry.1, c.mi)?;
                let si = ap.wire_cell(c, net)?;
                let (out_pin, out_net) = ap.out_net(c)?;
                if let Some(m) = c.mux {
                    inserted.push(m);
                }
                cells.push(ChainCell {
                    inst: c.inst,
                    si,
                    so: out_pin,
                    inverted: c.inverted,
                    fixed: cp.key.edge == Edge::Rising && plan.falling.contains(&c.inst),
                });
                carry = (c.mi, out_net);
            }
        }
        let last = ap.move_net(carry.0, carry.1, 0)?;
        if ends.shared_out
            && let Some(last) = cells.last_mut()
        {
            // The multiplexer in front of the shared port belongs to this cell: it stays last.
            last.fixed = true;
        }
        let scan_out = if ends.shared_out {
            let PortPlan::Existing(port) = ends.scan_out else {
                return Err(internal("a shared scan out without a port".to_owned()));
            };
            let Some(mux) = ap.kit.mux else {
                return Err(Diagnostic::new(
                    NO_CELL,
                    "the libraries have no usable multiplexer",
                ));
            };
            let functional =
                ap.design().ports.net_of(port).ok_or_else(|| {
                    Diagnostic::new(BAD_PORT, "a shared scan out port has no net")
                })?;
            let mut out_pin = None;
            let (sel, sel_n) = match opts.shared_out_select {
                TestSignal::ScanEnable => (Sig::ScanEnable, Sig::ScanEnableN),
                TestSignal::TestMode => (Sig::TestMode, Sig::TestModeN),
            };
            let select = ap.sig(0, sel)?;
            let sel_n_net = if mux.pins.sel_n.is_some() {
                Some(ap.sig(0, sel_n)?)
            } else {
                None
            };
            if ap.design().nets.constant_of(functional).is_some() {
                return Err(Diagnostic::new(
                    BAD_PORT,
                    "a shared scan out port is tied to a constant",
                ));
            }
            // The port keeps its net, and with it its name in every written file: the
            // multiplexer drives that net. The function moves to a new net after the last
            // chain (see below), when every pin that reads or drives the net is known.
            // The multiplexer of the shared scan out port: no cell to take a scope from, so it
            // stays in the top scope of the hierarchy record (bare `g<k>`).
            let name = ap.namer.inst(top)?;
            let inst = ap.txn.add_inst(
                craft_db::ROOT_SCOPE,
                &name,
                top,
                MasterRef::LibCell(mux.cell),
            )?;
            let pins: Vec<(u16, NetId)> = [
                (mux.pins.hi, last),
                (mux.pins.sel, select),
                (mux.pins.out, functional),
            ]
            .into_iter()
            .chain(mux.pins.sel_n.zip(sel_n_net))
            .collect();
            for (ix, net) in pins {
                let pname = libs.master(mux.cell).pins[usize::from(ix)].name.clone();
                let pin = ap.txn.add_pin(inst, &pname)?;
                ap.txn.connect(pin, Some(net))?;
                if ix == mux.pins.out {
                    out_pin = Some(pin);
                }
            }
            let lo_name = libs.master(mux.cell).pins[usize::from(mux.pins.lo)]
                .name
                .clone();
            let lo_pin = ap.txn.add_pin(inst, &lo_name)?;
            let Some(out_pin) = out_pin else {
                return Err(internal("a multiplexer without an output pin".to_owned()));
            };
            out_muxes.push((functional, lo_pin, out_pin));
            ap.inserted.push(inst);
            ScanEnd::SharedPort {
                port,
                mux: Some(inst),
            }
        } else {
            let PortPlan::Create(name) = &ends.scan_out else {
                return Err(internal("a dedicated scan out without a name".to_owned()));
            };
            let port = ap.txn.add_port(top, name, None, PortDir::Output)?;
            ap.txn.connect_port(port, Some(last))?;
            created.push(name.clone());
            out_created.push(name.clone());
            ScanEnd::Port(port)
        };
        let scan_in = if ends.shared_in {
            ScanEnd::SharedPort {
                port: in_port,
                mux: None,
            }
        } else {
            ScanEnd::Port(in_port)
        };
        chains.push(Chain {
            name: cp.name.clone(),
            domain: cp.key,
            partition: cp.partition.clone(),
            scan_in,
            scan_out,
            cells,
        });
    }
    // The clock gates.
    let (gsig, gword) = match opts.gate_test_enable {
        TestSignal::ScanEnable => (Sig::ScanEnable, "scan enable"),
        TestSignal::TestMode => (Sig::TestMode, "test mode"),
    };
    for g in &plan.gates {
        let net = ap.sig(g.mi, gsig)?;
        let pin = ap.pin(&g.test)?;
        ap.txn.connect(pin, Some(net))?;
    }
    report.gates_rewired = plan.gates.len();
    report.gates_kept = plan.kept_gates;
    if plan.gates.len() + plan.kept_gates > 0 {
        report.notes.push(Diagnostic::new(
            GATES_DONE,
            format!(
                "{} clock gate test enables wired to the {gword}, {} kept as they are",
                plan.gates.len(),
                plan.kept_gates
            ),
        ));
    }
    // The reset fixes.
    let mut done: HashMap<(usize, NetId, bool), NetId> = HashMap::new();
    for r in &plan.resets {
        let out = if let Some(&o) = done.get(&(r.mi, r.net, r.value)) {
            o
        } else {
            let (g, sig) = if r.value {
                (ap.kit.or2, Sig::TestMode)
            } else {
                (ap.kit.and2, Sig::TestModeN)
            };
            let Some(g) = g else {
                return Err(Diagnostic::new(
                    NO_CELL,
                    "the libraries have no usable AND or OR cell",
                ));
            };
            let t = ap.sig(r.mi, sig)?;
            let (_, out) = ap.new_net(r.mi)?;
            let m = ap.mods[r.mi].id;
            // The gate of a reset net: the net has no one cell to take a scope from, so the gate
            // stays in the top scope of the hierarchy record (bare `g<k>`).
            let name = ap.namer.inst(m)?;
            let inst =
                ap.txn
                    .add_inst(craft_db::ROOT_SCOPE, &name, m, MasterRef::LibCell(g.cell))?;
            let master = libs.master(g.cell);
            for (ix, net) in [(g.a, r.net), (g.b, t), (g.out, out)] {
                let pin = ap.txn.add_pin(inst, &master.pins[usize::from(ix)].name)?;
                ap.txn.connect(pin, Some(net))?;
            }
            ap.inserted.push(inst);
            report.reset_gates += 1;
            done.insert((r.mi, r.net, r.value), out);
            out
        };
        let pin = ap.pin(&r.pin)?;
        ap.txn.connect(pin, Some(out))?;
    }
    report.reset_fixes = plan.resets.len();
    if !plan.resets.is_empty() {
        report.notes.push(Diagnostic::new(
            RESETS_FIXED,
            format!(
                "{} asynchronous controls driven from inside the design are forced inactive by {} gates on the test mode",
                plan.resets.len(),
                report.reset_gates
            ),
        ));
    }
    // The function of each shared scan out moves in front of its multiplexer: every pin on
    // the net of the port, except the output of the multiplexer, goes to a new net and the
    // function pin of the multiplexer joins it. The pins are read once, after the
    // chains, the clock gates and the reset fixes, so that every reader of the net moves.
    if !out_muxes.is_empty() {
        let pins = ap.design().net_pins();
        for (functional, lo_pin, out_pin) in out_muxes {
            let (_, func_net) = ap.new_net(0)?;
            for &pin in pins.row(functional.index()) {
                if pin != out_pin {
                    ap.txn.connect(pin, Some(func_net))?;
                }
            }
            ap.txn.connect(lo_pin, Some(func_net))?;
        }
    }
    // The record.
    let mut held: Vec<(PortId, ModeValues)> = Vec::new();
    for &(p, v) in &plan.held {
        if held.last().is_none_or(|l| l.0 != p) {
            held.push((
                p,
                ModeValues {
                    // A held reset is free in functional mode.
                    functional: None,
                    shift: v,
                    capture: Some(v),
                },
            ));
        }
    }
    report.held_ports = held.len();
    if !held.is_empty() {
        let names: Vec<String> = held
            .iter()
            .map(|(p, m)| {
                format!(
                    "{}={}",
                    ap.design().port_names(p.raw()).0,
                    u8::from(m.shift)
                )
            })
            .collect();
        report.notes.push(Diagnostic::new(
            RESETS_HELD,
            format!(
                "{} top ports hold asynchronous controls inactive in test: {}",
                held.len(),
                first_names(&names, 5)
            ),
        ));
    }
    inserted.extend(ap.inserted.iter().copied());
    inserted.sort_unstable();
    inserted.dedup();
    report.mux_cells = plan
        .chains
        .iter()
        .flat_map(|p| p.segments.iter().flatten())
        .filter(|p| p.mux.is_some())
        .count();
    report.inserted = inserted.len();
    let rec = ScanRecord {
        ports: TestPorts {
            scan_enable: se_port,
            gated: shared_se,
            test_mode: tm_port,
            held,
        },
        chains,
        inserted,
    };
    for (cp, ch) in plan.chains.iter().zip(&rec.chains) {
        let end = |e: ScanEnd| match e {
            ScanEnd::Port(p) | ScanEnd::SharedPort { port: p, .. } => {
                ap.design().port_names(p.raw()).0
            }
        };
        report.chains.push(ChainSummary {
            name: ch.name.clone(),
            domain: cp.key,
            length: ch.cells.len(),
            segments: cp.segments.len(),
            inverting: ch.cells.iter().filter(|c| c.inverted).count(),
            scan_in: end(ch.scan_in),
            scan_out: end(ch.scan_out),
        });
    }
    ap.txn.set_extension(Arc::new(rec))?;
    if !in_created.is_empty() {
        report.notes.push(Diagnostic::new(
            IN_CREATED,
            format!("scan in ports created: {}", first_names(&in_created, 8)),
        ));
    }
    if !out_created.is_empty() {
        report.notes.push(Diagnostic::new(
            OUT_CREATED,
            format!("scan out ports created: {}", first_names(&out_created, 8)),
        ));
    }
    report.ports_created = created;
    Ok(report)
}

fn internal(msg: String) -> Diagnostic {
    Diagnostic::new(INTERNAL, msg)
}

/// What reads the test mode, for the note.
fn reads_of(opts: &InsertOpts, plan: &Plan) -> String {
    let mut v = Vec::new();
    if opts.shared_scan_enable.is_some() {
        v.push("the gate of the shared scan enable".to_owned());
    }
    if !plan.resets.is_empty() {
        v.push("the reset fixes".to_owned());
    }
    if opts.gate_test_enable == TestSignal::TestMode && !plan.gates.is_empty() {
        v.push("the clock gate test enables".to_owned());
    }
    if opts.shared_out_select == TestSignal::TestMode && !opts.shared_scan_out.is_empty() {
        v.push(format!(
            "the select of a shared scan out ({})",
            TestSignal::TestMode.word()
        ));
    }
    format!("it is read by {}", v.join(" and "))
}
