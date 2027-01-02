//! The constraints of a block, made from those of its top.
//!
//! A timer rooted at a block ([`Seeding::Ports`](super::Seeding)) needs the clock table of the
//! top timer with the cut blocks ([`Timer::new_cut_blocks`]), so the tags of the exchanged
//! times mean the same clocks: [`block_constraints`] declares each clock of the top again, in
//! table order, with its name, period and waveform, on the clock ports of the block that its
//! network reaches through the cut pins of the instances, or as a virtual clock when it
//! reaches none. A generated clock of the top is declared by its resolved period and waveform,
//! because the block has not its source. What belongs to clocks alone is copied in full: the
//! latency and the uncertainty of a clock, the uncertainty between two clocks, the clock
//! transition, the clock groups, and the false paths, multicycle paths and maximum delays
//! between clocks. Input and output delays, loads, driving cells and limits of the top stay
//! with the top: the times at the ports of the block come from the exchange.
//!
//! What cannot be moved to the ports of a block is refused, each reason with a code of its
//! own: a clock at a port inverted (`TIM0836`; a shifted waveform would change the clock table,
//! which `TIM0830` refuses, and the edges of its tags), a clock defined on a pin of the block
//! (`TIM0837`), a command or an exception that names a pin or a cell of the block (`TIM0838`),
//! a port reached by two clocks (`TIM0839`), a latency or an uncertainty on a pin of the block
//! (`TIM0840`). `set_disable_timing` never reaches the timer (the reader refuses it).

use std::collections::{BTreeMap, BTreeSet};

use craft_api::diag::Diagnostic;
use craft_core::hier_name::{Form, HierPath, SEP};
use craft_core::id::ModuleId;
use craft_core::names::NameLookup;
use craft_db::Design;
use craft_db::constraints::{
    ClockSel, Cmd, Constraint, EarlyLate, GroupKind, LoadKind, MinMax, ObjSpec, PathSpec, Query,
    QueryKind, RiseFall, SrcSpan, Unit,
};
use craft_text::glob::Pattern;

use super::{Boundary, PortTimes};
use crate::codes::{
    BLOCK_CLOCK_AS_DATA, BLOCK_CLOCK_INEXACT, BLOCK_CLOCK_INSIDE, BLOCK_CLOCK_INVERTED,
    BLOCK_NAME_SCAN, BLOCK_NAMES_INSIDE, BLOCK_PIN_CLOCK_CMD, BLOCK_PORT_CLOCKS, INVARIANT,
};
use crate::cons::{ExcKind, PointSet, Resolved, Target};
use crate::graph::ArcKind;
use crate::source::PinKind;
use crate::timer::Timer;
use crate::types::{ClockId, El, Rf, VertexId};

/// The constraints of a block: one file of one mode, to give to
/// `craft_db::BlockCopy::new_with_constraints`.
#[derive(Clone, Debug, PartialEq)]
pub struct BlockConstraints {
    /// The name of the file.
    pub file: String,
    /// The mode of the file: that of the constraints the top is timed with.
    pub mode: String,
    /// The commands, in the order that gives the block the clock table of the top.
    pub cmds: Vec<Constraint>,
    /// The port bits of the block that are constant in some instance but get no case value:
    /// the instances differ, or the constant is no case value and no tie. Each is an ordinary
    /// input of the block, which is timed with more paths than any instance has, so its
    /// timing is equal to the flat one or pessimistic.
    pub free_constants: usize,
}

/// A pin of an instance of the block in the top.
struct CutPin {
    vertex: VertexId,
    kind: PinKind,
    /// The port bit, as a timer rooted at the block names it.
    port: String,
    /// The hierarchical name of the pin.
    full: String,
    /// The hierarchical name of the instance.
    inst: String,
}

const AT: SrcSpan = SrcSpan { start: 0, end: 0 };

/// The constraints of the block `module` made from `top`, a timer of the top with its blocks
/// cut ([`Timer::new_cut_blocks`]) built on `design`.
///
/// # Errors
/// `TIM0836` .. `TIM0840` for what the module docs list; `TIM0001`-class invariants as
/// `INVARIANT` when the timer has no netlist source.
pub fn block_constraints(
    top: &Timer,
    design: &Design,
    module: ModuleId,
) -> Result<BlockConstraints, Diagnostic> {
    block_constraints_within(top, design, module, SCAN_STEPS)
}

/// [`block_constraints`] with the glob steps that the search for commands that name the block
/// may spend given (`TIM0844` when they run out).
///
/// # Errors
/// As [`block_constraints`].
pub fn block_constraints_within(
    top: &Timer,
    design: &Design,
    module: ModuleId,
    scan_steps: u64,
) -> Result<BlockConstraints, Diagnostic> {
    let name = design
        .name(*design.modules.name.get(module.raw()))
        .to_owned();
    let Some(nl) = top.src.as_netlist() else {
        return Err(Diagnostic::new(
            INVARIANT,
            "the constraints of a block need the netlist source",
        ));
    };
    let names = top.src.names();
    let pins: Vec<CutPin> = nl
        .block_pin_refs()
        .into_iter()
        .filter(|r| r.module == name)
        .filter_map(|r| {
            let vertex = VertexId(top.graph.vertex(r.pin)?);
            let full = names.pin(r.pin);
            let inst = HierPath::split_pin(&full)
                .filter(|(_, pin)| *pin == r.port)
                .map_or_else(|| full.clone(), |(path, _)| path.as_flat().to_owned());
            Some(CutPin {
                vertex,
                kind: top.info[vertex.0 as usize].kind,
                port: r.port,
                full,
                inst,
            })
        })
        .collect();
    let cut: BTreeSet<VertexId> = pins.iter().map(|p| p.vertex).collect();
    let pin_name = |v: VertexId| names.pin(top.graph.vertex_src[v.0 as usize]);
    let res = &top.res;

    // A clock defined on a pin of the block.
    for c in &res.clocks {
        let sources = c
            .sources
            .iter()
            .chain(c.generated.iter().flat_map(|g| g.source.iter()));
        if let Some(&v) = sources.into_iter().find(|v| cut.contains(v)) {
            return Err(Diagnostic::new(
                BLOCK_CLOCK_INSIDE,
                format!(
                    "the clock `{}` is defined on the pin `{}` of the block `{name}`",
                    c.name,
                    pin_name(v)
                ),
            ));
        }
    }

    exact_clocks(res)?;
    names_inside(design, &pins, &name, scan_steps)?;
    let ports = clock_ports(top, &pins, &name)?;
    clock_as_data(top, &pins, &name)?;

    // The commands of the clocks.
    let spec = |c: ClockId| {
        let n = &res.clocks[c.0 as usize].name;
        ObjSpec::Query(Query::plain(QueryKind::Clocks, vec![escape(n)], AT))
    };
    let unit = |u: &str| Unit {
        multiplier: 1.0,
        unit: u.to_owned(),
    };
    let mut cmds = vec![Cmd::SetUnits {
        time: Some(unit("ps")),
        capacitance: Some(unit("fF")),
        resistance: None,
        voltage: None,
        current: None,
        power: None,
    }];
    cmds.extend(create_clocks(res, &ports));
    let (case_cmds, free_constants) = constants(top, &pins);
    cmds.extend(case_cmds);
    cmds.extend(latencies(res, &cut, &pin_name, &spec)?);
    cmds.extend(transitions_and_groups(res, &spec));
    cmds.extend(drc_limits(res, &spec));
    let cells = nl.block_cells(&name);
    cmds.extend(exceptions(res, (&cut, &cells), &name, &spec)?);
    let mode = craft_db::scenarios::timed_constraints(design)
        .file_modes
        .first()
        .cloned()
        .unwrap_or_else(|| craft_db::constraints::DEFAULT_MODE.to_owned());
    Ok(BlockConstraints {
        free_constants,
        file: format!("block_{name}.sdc"),
        mode,
        cmds: cmds
            .into_iter()
            .map(|cmd| Constraint {
                file: 0,
                at: AT,
                cmd,
            })
            .collect(),
    })
}

/// [`block_constraints`] with the slew and the load of the top at the cut pins of the block.
/// The design limits (`set_max_transition`, `set_max_capacitance`, `set_max_fanout`) come from
/// [`block_constraints`] itself.
///
/// - `set_input_transition` (`-max`) gives each input port bit the slew of the design rules at
///   its cut pins in `ctx` (the larger of the late slew and `rule_slew`), per edge, the worst
///   over the instances, and `set_load` (`-max`, total) each output port bit the load that the
///   top puts on the net of its cut pins, the worst over the instances. `ctx` is what
///   [`Timer::cut_boundary`] reads on the timer of the top; a port `ctx` has no value for gets
///   no command, and the block keeps the constraints it has.
///
/// # Errors
/// As [`block_constraints`].
pub fn block_rule_constraints(
    top: &Timer,
    design: &Design,
    module: ModuleId,
    ctx: &Boundary,
) -> Result<BlockConstraints, Diagnostic> {
    with_rule_commands(top, design, module, ctx, true)
}

/// [`block_constraints`] with the `set_input_transition` of [`block_rule_constraints`] and no
/// `set_load`: a block timed with the loads that the exchange seeds gets the slews of the
/// design rules at its inputs and no load twice.
///
/// # Errors
/// As [`block_constraints`].
pub fn block_slew_constraints(
    top: &Timer,
    design: &Design,
    module: ModuleId,
    ctx: &Boundary,
) -> Result<BlockConstraints, Diagnostic> {
    with_rule_commands(top, design, module, ctx, false)
}

fn with_rule_commands(
    top: &Timer,
    design: &Design,
    module: ModuleId,
    ctx: &Boundary,
    loads: bool,
) -> Result<BlockConstraints, Diagnostic> {
    let mut out = block_constraints(top, design, module)?;
    let name = design
        .name(*design.modules.name.get(module.raw()))
        .to_owned();
    let mut cmds = Vec::new();
    let port = |p: &str| {
        vec![ObjSpec::Query(Query::plain(
            QueryKind::Ports,
            vec![escape(p)],
            AT,
        ))]
    };
    for (p, t) in ctx.blocks.get(&name).into_iter().flatten() {
        match t {
            PortTimes::Start {
                slew, rule_slew, ..
            } => {
                for rf in Rf::ALL {
                    let (a, b) = (
                        slew[El::Late.idx()][rf.idx()],
                        rule_slew[El::Late.idx()][rf.idx()],
                    );
                    let value = match (a.is_finite(), b.is_finite()) {
                        (true, true) => a.max(b),
                        (true, false) => a,
                        (false, true) => b,
                        (false, false) => continue,
                    };
                    cmds.push(Cmd::SetInputTransition {
                        value,
                        rf: rise_fall(rf),
                        mm: MinMax::Max,
                        ports: port(p),
                    });
                }
            }
            PortTimes::End { load, .. } if loads => {
                let late = load.port[El::Late.idx()];
                let value = Rf::ALL
                    .iter()
                    .map(|rf| load.pin[rf.idx()] + late)
                    .fold(0.0_f64, f64::max);
                if value.is_finite() && value > 0.0 {
                    cmds.push(Cmd::SetLoad {
                        value,
                        mm: MinMax::Max,
                        kind: LoadKind::Total,
                        objects: port(p),
                    });
                }
            }
            PortTimes::End { .. } => {}
        }
    }
    out.cmds.extend(cmds.into_iter().map(|cmd| Constraint {
        file: 0,
        at: AT,
        cmd,
    }));
    Ok(out)
}

/// The `create_clock` of every clock of the top, in table order, on the ports it reaches.
fn create_clocks(res: &Resolved, ports: &BTreeMap<String, ClockId>) -> Vec<Cmd> {
    let mut cmds = Vec::new();
    for (i, c) in res.clocks.iter().enumerate() {
        let id = ClockId(u32::try_from(i).unwrap_or(u32::MAX));
        let at: Vec<String> = ports
            .iter()
            .filter(|&(_, &k)| k == id)
            .map(|(p, _)| escape(p))
            .collect();
        cmds.push(Cmd::CreateClock {
            name: Some(c.name.clone()),
            period: c.period,
            waveform: (!c.edges.is_empty()).then(|| c.edges.clone()),
            sources: if at.is_empty() {
                Vec::new()
            } else {
                vec![ObjSpec::Query(Query::plain(QueryKind::Ports, at, AT))]
            },
            add: false,
        });
    }
    cmds
}

/// The latencies and the uncertainties of the clocks; one on a pin of the block is `TIM0840`.
fn latencies(
    res: &Resolved,
    cut: &BTreeSet<VertexId>,
    pin_name: &dyn Fn(VertexId) -> String,
    spec: &dyn Fn(ClockId) -> ObjSpec,
) -> Result<Vec<Cmd>, Diagnostic> {
    let mut cmds = Vec::new();
    // The source latency of each clock as the timer reads it (`checks::source_latency`): its
    // own, on the clock or on a source pin of it, and that of its master (BC09 p. 200), which
    // the block, with no master, has to be given.
    for i in 0..res.clocks.len() {
        let id = ClockId(u32::try_from(i).unwrap_or(u32::MAX));
        for rf in Rf::ALL {
            for el in El::ALL {
                let value = crate::checks::source_latency(res, id, rf, el);
                if value != 0.0 {
                    cmds.push(Cmd::SetClockLatency {
                        value,
                        source: true,
                        rf: rise_fall(rf),
                        mm: MinMax::Both,
                        el: early_late(el),
                        clocks: Vec::new(),
                        objects: vec![spec(id)],
                    });
                }
            }
        }
    }
    for l in &res.latency {
        let objects = match l.target {
            Target::Pin(v) if cut.contains(&v) => return Err(pin_command("latency", &pin_name(v))),
            _ if l.source => continue,
            Target::Clock(c) => vec![spec(c)],
            Target::Pin(_) => continue,
        };
        cmds.push(Cmd::SetClockLatency {
            value: l.value,
            source: l.source,
            rf: rise_fall(l.rf),
            mm: MinMax::Both,
            el: early_late(l.el),
            clocks: l.clock.map(spec).into_iter().collect(),
            objects,
        });
    }
    for u in &res.uncertainty.simple {
        let objects = match u.target {
            Target::Clock(c) => vec![spec(c)],
            Target::Pin(v) if cut.contains(&v) => {
                return Err(pin_command("uncertainty", &pin_name(v)));
            }
            Target::Pin(_) => continue,
        };
        cmds.push(Cmd::SetClockUncertainty {
            value: u.value,
            sh: u.sh,
            from: None,
            to: None,
            objects,
        });
    }
    for u in &res.uncertainty.pairs {
        cmds.push(Cmd::SetClockUncertainty {
            value: u.value,
            sh: u.sh,
            from: Some(ClockSel {
                edge: u.from_edge,
                clocks: vec![spec(u.from)],
            }),
            to: Some(ClockSel {
                edge: u.to_edge,
                clocks: vec![spec(u.to)],
            }),
            objects: Vec::new(),
        });
    }
    Ok(cmds)
}

/// The design-rule limits of the whole design and of the clocks (`set_max_transition`,
/// `set_max_capacitance` and `set_max_fanout` on `[current_design]` or a clock), which hold
/// inside the block as they do in the top. A limit on a port or a pin of the top names the top.
fn drc_limits(res: &Resolved, spec: &dyn Fn(ClockId) -> ObjSpec) -> Vec<Cmd> {
    use crate::cons::{DrcClass, DrcScope};
    res.drc
        .iter()
        .filter_map(|l| {
            let objects = vec![match l.scope {
                DrcScope::Design => ObjSpec::Query(Query::plain(QueryKind::Design, Vec::new(), AT)),
                DrcScope::Clock(c) => spec(c),
                DrcScope::Pin(_) => return None,
            }];
            let rf = match l.rf {
                [true, false] => RiseFall::Rise,
                [false, true] => RiseFall::Fall,
                _ => RiseFall::Both,
            };
            Some(match l.class {
                DrcClass::Transition => Cmd::SetMaxTransition {
                    value: l.value,
                    rf,
                    path: l.path,
                    objects,
                },
                DrcClass::Capacitance => Cmd::SetMaxCapacitance {
                    value: l.value,
                    path: l.path,
                    objects,
                },
                DrcClass::Fanout => Cmd::SetMaxFanout {
                    value: l.value,
                    objects,
                },
            })
        })
        .collect()
}

/// The clock transitions and the clock groups.
fn transitions_and_groups(res: &Resolved, spec: &dyn Fn(ClockId) -> ObjSpec) -> Vec<Cmd> {
    let mut cmds = Vec::new();
    for (c, t) in &res.clock_transition {
        for el in El::ALL {
            for rf in Rf::ALL {
                cmds.push(Cmd::SetClockTransition {
                    value: t[el.idx()][rf.idx()],
                    rf: rise_fall(rf),
                    mm: if el == El::Early {
                        MinMax::Min
                    } else {
                        MinMax::Max
                    },
                    clocks: vec![spec(*c)],
                });
            }
        }
    }
    for g in &res.groups {
        cmds.push(Cmd::SetClockGroups {
            name: None,
            kind: GroupKind::Asynchronous,
            groups: g
                .groups
                .iter()
                .map(|g| g.iter().map(|&c| spec(c)).collect())
                .collect(),
            allow_paths: false,
        });
    }
    cmds
}

/// The exceptions between clocks; one that goes from, through or to a pin or a cell of the
/// block (`cut` pins, `cells`) is `TIM0838`; the others concern the top alone.
fn exceptions(
    res: &Resolved,
    (cut, cells): (&BTreeSet<VertexId>, &BTreeSet<u32>),
    name: &str,
    spec: &dyn Fn(ClockId) -> ObjSpec,
) -> Result<Vec<Cmd>, Diagnostic> {
    let hits = |p: &PointSet| {
        p.pins.iter().chain(&p.cell_pins).any(|v| cut.contains(v))
            || p.cells.iter().any(|c| cells.contains(c))
    };
    let clocks_only = |p: &PointSet| p.pins.is_empty() && p.cells.is_empty();
    let mut cmds = Vec::new();
    for e in &res.exceptions {
        let ends = [("from", &e.from), ("to", &e.to)];
        let end = ends.iter().find(|(_, p)| hits(p));
        let through = e.through.iter().any(&hits);
        if end.is_some() || through {
            let place = end.map_or("through", |(w, _)| *w);
            return Err(Diagnostic::new(
                BLOCK_NAMES_INSIDE,
                format!(
                    "{} of the top goes {place} a pin or a cell of the block `{name}`",
                    kind_name(e.kind)
                ),
            ));
        }
        let between = e.through.is_empty()
            && clocks_only(&e.from)
            && clocks_only(&e.to)
            && !(e.from.clocks.is_empty() && e.to.clocks.is_empty());
        if !between {
            continue;
        }
        let path = PathSpec {
            from: e.from.clocks.iter().map(|&c| spec(c)).collect(),
            to: e.to.clocks.iter().map(|&c| spec(c)).collect(),
            through: Vec::new(),
            through_rf: Vec::new(),
        };
        cmds.push(match e.kind {
            ExcKind::False => Cmd::SetFalsePath {
                sh: e.check,
                rf: e.rf,
                path,
            },
            ExcKind::MaxDelay(value) => Cmd::SetMaxDelay {
                value,
                rf: e.rf,
                path,
            },
            ExcKind::Multicycle { mult, reference } => Cmd::SetMulticyclePath {
                multiplier: mult,
                sh: Some(e.check),
                rf: e.rf,
                reference: Some(reference),
                path,
            },
        });
    }
    Ok(cmds)
}

/// Refuses a generated clock whose period or edge is no whole number of femtoseconds: the
/// block gets it as a `create_clock`, which counts in whole femtoseconds (`TIM0841`).
fn exact_clocks(res: &Resolved) -> Result<(), Diagnostic> {
    for c in res.clocks.iter().filter(|c| c.generated.is_some()) {
        let bad = std::iter::once(c.period)
            .chain(c.edges.iter().copied())
            .find(|x| {
                let fs = x * 1000.0;
                (fs - fs.round()).abs() > 1e-6
            });
        if let Some(x) = bad {
            return Err(Diagnostic::new(
                BLOCK_CLOCK_INEXACT,
                format!(
                    "the generated clock `{}` has the time {x} ps, which is no whole number of femtoseconds",
                    c.name
                ),
            ));
        }
    }
    Ok(())
}

/// The constant that holds at the cut pin `v` of an instance: from a case value on the pin or
/// on the driver of its net, or a tie. `Err` when the pin is constant for another reason (logic
/// of constants), whose value this does not read.
fn constant_at(top: &Timer, v: VertexId) -> Result<Option<bool>, ()> {
    let g = &top.graph;
    let case = |x: VertexId| top.case_pins.iter().rev().find(|c| c.0 == x).map(|c| c.1);
    if let Some(b) = case(v) {
        return Ok(Some(b));
    }
    let net = g
        .fanin
        .row(v.0 as usize)
        .iter()
        .find_map(|a| match g.arcs.kind[a.0 as usize] {
            ArcKind::Net(n) => Some(n.0 as usize),
            _ => None,
        });
    if let Some(n) = net {
        if g.nets.tie[n] {
            return Ok(Some(g.nets.val[n]));
        }
        let d = g.nets.driver[n];
        if d != crate::graph::NONE
            && let Some(b) = case(VertexId(d))
        {
            return Ok(Some(b));
        }
    }
    if top.tied.contains(v) {
        Err(())
    } else {
        Ok(None)
    }
}

/// `set_case_analysis` on the ports of the block whose cut pins hold the same constant in
/// every instance, and the number of port bits that are constant in some instance but get no
/// case value (the instances differ, or the constant is no case value and no tie). A block is
/// made once for all its instances, so such a bit stays an ordinary input: the paths a
/// constant would cut stay in the block, which makes its timing pessimistic or equal, never
/// optimistic, against the flat design.
fn constants(top: &Timer, pins: &[CutPin]) -> (Vec<Cmd>, usize) {
    let mut at: BTreeMap<&str, Vec<Result<Option<bool>, ()>>> = BTreeMap::new();
    for p in pins.iter().filter(|p| p.kind == PinKind::CellIn) {
        at.entry(&p.port)
            .or_default()
            .push(constant_at(top, p.vertex));
    }
    let mut cmds = Vec::new();
    let mut free = 0;
    for (port, vals) in at {
        let first = vals[0];
        if vals.iter().any(|v| *v != first) || first == Err(()) {
            if vals.iter().any(|v| *v != Ok(None)) {
                free += 1;
            }
            continue;
        }
        if let Ok(Some(value)) = first {
            cmds.push(Cmd::SetCaseAnalysis {
                value,
                objects: vec![ObjSpec::Query(Query::plain(
                    QueryKind::Ports,
                    vec![escape(port)],
                    AT,
                ))],
            });
        }
    }
    (cmds, free)
}

/// Refuses a cut pin that has no clock but whose combinational fan-in cone holds a pin where
/// a clock turns into data (`ClockNet::starts`): the top reads a gate whose only fan-out is the
/// block as the end of the clock (`TIM0843`).
fn clock_as_data(top: &Timer, pins: &[CutPin], name: &str) -> Result<(), Diagnostic> {
    let g = &top.graph;
    let clk = &top.clk;
    for p in pins.iter().filter(|p| p.kind == PinKind::CellIn) {
        let v = p.vertex;
        if !clk.reach_at(v).is_empty() || !clk.starts_at(v).is_empty() || !clk.pins_at(v).is_empty()
        {
            continue;
        }
        let mut seen: BTreeSet<u32> = BTreeSet::from([v.0]);
        let mut work = vec![v.0];
        while let Some(x) = work.pop() {
            for &a in g.fanin.row(x as usize) {
                let ai = a.0 as usize;
                if !crate::prop::bwd::carries_required(g, ai) {
                    continue;
                }
                let from = g.arcs.from[ai];
                if !seen.insert(from) {
                    continue;
                }
                if !clk.starts_at(VertexId(from)).is_empty() {
                    let at = top.src.names().pin(g.vertex_src[from as usize]);
                    return Err(Diagnostic::new(
                        BLOCK_CLOCK_AS_DATA,
                        format!(
                            "a clock turns into data at `{at}` and reaches the port `{}` of the block `{name}`",
                            p.port
                        ),
                    ));
                }
                work.push(from);
            }
        }
    }
    Ok(())
}

/// The clock of each clock port bit of the block, by port.
fn clock_ports(
    top: &Timer,
    pins: &[CutPin],
    name: &str,
) -> Result<BTreeMap<String, ClockId>, Diagnostic> {
    // Per port and clock: whether it arrives in phase and whether it arrives inverted.
    let mut at: BTreeMap<&str, BTreeMap<ClockId, (bool, bool)>> = BTreeMap::new();
    for p in pins.iter().filter(|p| p.kind == PinKind::CellIn) {
        let v = p.vertex;
        for &(_, c, rf) in top
            .clk
            .reach_at(v)
            .iter()
            .chain(top.clk.starts_at(v))
            .chain(top.clk.pins_at(v))
        {
            let e = at.entry(&p.port).or_default().entry(c).or_default();
            if rf == Rf::Rise {
                e.0 = true;
            } else {
                e.1 = true;
            }
        }
    }
    let clock = |c: ClockId| top.res.clocks[c.0 as usize].name.as_str();
    let mut out = BTreeMap::new();
    for (port, cs) in at {
        let mut it = cs.iter();
        let Some((&c, &(pos, neg))) = it.next() else {
            continue;
        };
        if let Some((&d, _)) = it.next() {
            return Err(Diagnostic::new(
                BLOCK_PORT_CLOCKS,
                format!(
                    "the port `{port}` of the block `{name}` is reached by the clocks `{}` and `{}`",
                    clock(c),
                    clock(d)
                ),
            ));
        }
        if neg {
            let how = if pos { "in both senses" } else { "inverted" };
            return Err(Diagnostic::new(
                BLOCK_CLOCK_INVERTED,
                format!(
                    "the clock `{}` reaches the port `{port}` of the block `{name}` {how}",
                    clock(c)
                ),
            ));
        }
        out.insert(port.to_owned(), c);
    }
    Ok(out)
}

/// The glob steps that finding the commands that name the block may spend, in all.
const SCAN_STEPS: u64 = 1 << 24;

/// The pins of the instances of the block by their names, for the search by a literal prefix.
struct PinIndex<'a> {
    insts: BTreeSet<&'a str>,
    pins: BTreeSet<&'a str>,
}

impl PinIndex<'_> {
    /// Whether the pattern `text` names a pin of an instance of the block or an object below
    /// one: it starts with the name of an instance and a `/`, or it matches the name of one of
    /// the pins (wildcards do not cross a `/`). `None` when the steps run out.
    fn names(&self, text: &str, steps: &mut u64) -> Option<bool> {
        if !text.contains(SEP) {
            return Some(false);
        }
        let prefix = Pattern::parse(text).literal_prefix();
        if self.insts.iter().any(|i| {
            HierPath::parse(Form::Flat, i)
                .is_ok_and(|path| prefix.starts_with(&path.pattern_below("")))
        }) {
            return Some(true);
        }
        let path = Pattern::parse_path(text);
        // Only the names that start with the literal prefix can match.
        for n in self.pins.range(prefix.as_str()..) {
            if !n.starts_with(prefix.as_str()) {
                break;
            }
            if path.matches(n, steps)? {
                return Some(true);
            }
        }
        Some(false)
    }
}

/// Whether a query reads more of the design than its patterns say: `-hierarchical`, `-regexp`,
/// `-filter`, or `all_registers`, which can return a register of the block.
fn open_query(q: &Query) -> bool {
    matches!(
        q.kind,
        QueryKind::Pins | QueryKind::Cells | QueryKind::Nets | QueryKind::AllRegisters
    ) && (q.hierarchical || q.regexp || q.filter.is_some() || q.kind == QueryKind::AllRegisters)
}

/// Refuses a command of the top that names a pin of an instance of the block or an object
/// below it, by the names in the command, or that has a query that can reach the block by more
/// than its names (the exceptions and the latencies are checked on the resolved pins as well,
/// which finds what `-of_objects` names). A name is looked up once.
fn names_inside(
    design: &Design,
    pins: &[CutPin],
    name: &str,
    scan_steps: u64,
) -> Result<(), Diagnostic> {
    if pins.is_empty() {
        return Ok(());
    }
    let index = PinIndex {
        insts: pins.iter().map(|p| p.inst.as_str()).collect(),
        pins: pins.iter().map(|p| p.full.as_str()).collect(),
    };
    let timed = craft_db::scenarios::timed_constraints(design);
    let mut steps = scan_steps;
    let mut seen: BTreeMap<String, Option<bool>> = BTreeMap::new();
    for c in &timed.cmds {
        let mut hit: Option<(String, bool)> = None;
        let mut look = |text: &str| {
            if hit.is_none() {
                let r = *seen
                    .entry(text.to_owned())
                    .or_insert_with(|| index.names(text, &mut steps));
                match r {
                    Some(true) => hit = Some((text.to_owned(), false)),
                    Some(false) => {}
                    None => hit = Some((text.to_owned(), true)),
                }
            }
        };
        let mut open: Option<String> = None;
        c.cmd.for_each_query(&mut |q| {
            if open_query(q) {
                open.get_or_insert_with(|| format!("{:?}", q.kind));
            }
            if matches!(q.kind, QueryKind::Pins | QueryKind::Cells | QueryKind::Nets) {
                q.patterns.iter().for_each(|t| look(t));
            }
        });
        c.cmd.for_each_name(&mut |t| look(t));
        let dbg = format!("{:?}", c.cmd);
        let cmd = dbg.split([' ', '{']).next().unwrap_or_default();
        if let Some((text, spent)) = hit {
            if spent {
                return Err(Diagnostic::new(
                    BLOCK_NAME_SCAN,
                    format!("the command {cmd}: the pattern `{text}` ran out of match steps"),
                ));
            }
            if matches!(
                c.cmd,
                Cmd::SetClockLatency { .. } | Cmd::SetClockUncertainty { .. }
            ) {
                return Err(pin_command(cmd, &text));
            }
            return Err(Diagnostic::new(
                BLOCK_NAMES_INSIDE,
                format!(
                    "the command {cmd} names `{text}`, a pin or an object below an instance of the block `{name}`"
                ),
            ));
        }
        if let Some(kind) = open {
            return Err(Diagnostic::new(
                BLOCK_NAMES_INSIDE,
                format!(
                    "the command {cmd} has a {kind} query with `-hierarchical`, `-regexp`, `-filter` or `all_registers`, which can reach the block `{name}`"
                ),
            ));
        }
    }
    Ok(())
}

fn pin_command(cmd: &str, pin: &str) -> Diagnostic {
    Diagnostic::new(
        BLOCK_PIN_CLOCK_CMD,
        format!("{cmd} is set on `{pin}`, a pin of an instance of a block"),
    )
}

fn kind_name(k: ExcKind) -> &'static str {
    match k {
        ExcKind::False => "a false path",
        ExcKind::MaxDelay(_) => "a maximum delay",
        ExcKind::Multicycle { .. } => "a multicycle path",
    }
}

fn rise_fall(rf: Rf) -> RiseFall {
    if rf == Rf::Rise {
        RiseFall::Rise
    } else {
        RiseFall::Fall
    }
}

fn early_late(el: El) -> EarlyLate {
    if el == El::Early {
        EarlyLate::Early
    } else {
        EarlyLate::Late
    }
}

/// `text` as a pattern that matches exactly it.
fn escape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        if matches!(c, '\\' | '*' | '?') {
            out.push('\\');
        }
        out.push(c);
    }
    out
}
