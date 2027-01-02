//! `synth.report_clock_gating`: the clock gating of the netlist, as counts.
//!
//! A query. The netlist side follows the clock of every flop back to a top input with the clock
//! tracer of `sc-netlist-logic`, through buffers, inverters and clock gates, across module
//! boundaries, and counts the gates on the way. The reasons a register bit has no gate come from
//! the record of the last run of the stage `clock_gating` (`sc_synth::ClockGateRecord`), which
//! the netlist no longer shows.
//!
//! Parallel by chunk of instances (`try_map_costed`): the instances of each module are cut into
//! chunks of `CHUNK_INSTS` (a fixed size, so the cut does not depend on the thread count), the
//! cost of a chunk is its instance count, and each task has one tracer. A task returns counts
//! only (flops, levels, the gates it met, the flops each gate clocks), never one entry for each
//! flop. The results are joined in input order, so the output is the same at any thread count.
//! Memory is threads times one chunk: its tracer (the nets it proved or could not decide) and its
//! gate counts. The serial part is the join of the counts, one entry for each gate.

use std::collections::{BTreeMap, BTreeSet};

use craft_api::command::{Command, CommandKind, CommandMeta, Example, Stability};
use craft_api::diag::Diagnostic;
use craft_api::fact::Fact;
use craft_api::knob::Knobs as _;
use craft_core::id::InstId;
use craft_db::library::{MasterClass, SeqKind};
use craft_kernel::Ctx;
use craft_sat::SatKnobs;
use sc_netlist_logic::model::Model;
use sc_netlist_logic::propagate::propagate;
use sc_netlist_logic::trace::{Kind, Roots, Traced, Tracer, clock_edge};
use sc_synth::{CLOCK_GATING, ClockGateRecord, GateClass};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::clock_roots::ClockRoots;
use crate::codes::{
    CLOCK_REPORT_NO_LIBS, CLOCK_REPORT_NO_TOP, CLOCK_REPORT_SHARED, CLOCK_REPORT_SOURCES_UNKNOWN,
    CLOCK_REPORT_UNDECIDED,
};

/// The instances of one module that a task reads. Fixed, so the cut of the work and every count
/// that depends on it are the same at any thread count.
const CHUNK_INSTS: usize = 2048;

pub(super) fn add(reg: &mut dyn craft_api::command::Registry<Ctx>) {
    reg.add(Box::new(ReportClockGatingCmd));
}

/// The parameters of `synth.report_clock_gating`: none.
#[derive(Debug, Default, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct ReportParams {}

/// The flops that each clock gate clocks directly.
#[derive(Debug, Serialize, JsonSchema)]
pub(crate) struct Spread {
    /// The fewest.
    pub min: u64,
    /// The median; the mean of the two middle values for an even count of gates.
    pub median: f64,
    /// The most.
    pub max: u64,
}

/// The register bits that the stage `clock_gating` left without a gate, for one reason.
#[derive(Debug, Serialize, JsonSchema)]
pub(crate) struct Reason {
    /// The class of the stage, as in `synth.clock_gating.bits_<class>`.
    pub name: String,
    /// The register bits.
    pub bits: u64,
}

/// The output of `synth.report_clock_gating`.
#[derive(Debug, Serialize, JsonSchema)]
pub(crate) struct Reported {
    /// The flop bits of the netlist (every flop cell counts one bit).
    pub flop_bits: u64,
    /// The flop bits whose clock passes at least one clock gate.
    pub gated_bits: u64,
    /// `gated_bits` over the flop bits that were traced (`flop_bits` less `unanalysed_bits`); 0
    /// without one.
    pub gated_share: f64,
    /// The clock gate cells that a flop clock passes.
    pub gates: u64,
    /// The most gates on the clock of one flop; 0 without a gated flop.
    pub max_level: u32,
    /// The flop bits by number of gates on the clock (1 or more), for the levels that have any.
    pub levels: BTreeMap<u32, u64>,
    /// The flops each gate clocks directly, over the gates that clock at least one flop; left
    /// out without such a gate.
    pub flops_per_gate: Option<Spread>,
    /// The flop bits whose clock does not trace to a top input through buffers, inverters and
    /// clock gates (other logic, a flop output, an open pin).
    pub not_traced_bits: u64,
    /// The flop bits in a module that several instances share, or that lies below one: not
    /// traced (`APP1476`), and not in the denominator of `gated_share`.
    pub unanalysed_bits: u64,
    /// The nets the solver did not decide within `sat.inproc_conflicts` while following a clock
    /// (`APP1478`); the flops behind them may be counted as not traced.
    pub undecided_nets: u64,
    /// The root pins that the constraints define, over every mode: output pins of cells and pins
    /// of module instances that a clock source names. 0 when every clock source is a top port,
    /// and then no source is built.
    pub clock_roots: u64,
    /// Whether the design holds the record of the stage `clock_gating`.
    pub reasons_recorded: bool,
    /// The register bits the stage left without a gate, by class, in class order; classes with
    /// no bits are left out. Empty without the record.
    pub ungated_reasons: Vec<Reason>,
}

struct ReportClockGatingCmd;

/// What one chunk of instances found.
#[derive(Default)]
struct Part {
    flops: u64,
    unanalysed: u64,
    not_traced: u64,
    /// The traced flops by number of gates on the clock.
    levels: BTreeMap<u32, u64>,
    /// The traced flops each gate clocks directly (the gate nearest to the flop).
    direct: BTreeMap<(usize, InstId), u64>,
    /// Every gate on a traced clock.
    gates: BTreeSet<(usize, InstId)>,
    /// The nets the solver did not decide.
    undecided: BTreeSet<String>,
}

impl Command<Ctx> for ReportClockGatingCmd {
    type Params = ReportParams;
    type Output = Reported;

    fn meta(&self) -> CommandMeta {
        CommandMeta::new(
            "synth.report_clock_gating",
            "Report the clock gating of the netlist: gated flops, gating levels and the reasons for the others",
            CommandKind::Query,
            Stability::Experimental,
            &["sat"],
            &[],
        )
        .with_description(
            "Counts the clock gating of the netlist, after `map`, clock tree synthesis or routing. For every flop cell it follows the clock back to a top input through buffers, inverters and clock gate cells, across module boundaries, and counts the gates on the way. The output has the flop bits, the flop bits behind at least one gate and their share, the gates, the flop bits by gating level (the number of gates between the top input and the flop), the most gates on one clock, and the flops that each gate clocks directly (fewest, median, most). A flop whose clock does not trace to a top input through those cells (a clock from logic or from a flop) is counted in `not_traced_bits`. A module that several instances share, or that lies below one, is not traced: its flops are counted in `unanalysed_bits`, left out of the denominator of `gated_share`, with the warning `APP1476`. Nets on a clock that the solver does not decide within `sat.inproc_conflicts` are counted in `undecided_nets`, with the warning `APP1478`.\n\n\
            The register bits that the stage `clock_gating` left without a gate come from its last run, which the design stores: the output lists them by class (`no_enable`, `below_width`, `falling_edge`, ...), the same classes as the metrics `synth.clock_gating.bits_<class>`. The classes count the register bits of the Bit IR before `map`; the netlist counts are of the netlist as it is now, so the two agree only on an unchanged design. Without a run of the stage the design holds no record and `reasons_recorded` is false.\n\n\
            The command changes nothing. It records the metrics `synth.report_clock_gating.flop_bits`, `gated_share`, `max_level`, `levels.<n>` and `flops_per_gate_median`; a flow step that runs it has the output fields as its metrics. The result is the same at any thread count.",
        )
        .with_examples(const { &[
            Example::script(
                "Gate a register with an enable, map it and report its clock gating",
                r"lib.load -corner tt -sclib out/help/hd.sclib -label load
read -sources crates/sc-app/help/data/sel_reg.sv -compilation_unit single -label rtl
elaborate -top sel_reg -label elaborate
synthesize -from lower -to lower -label lower
synthesize -from logic_opt -to logic_opt -label opt
synthesize -from clock_gating -to clock_gating -label clock_gating
io.read_sdc -files crates/sc-app/help/data/sel_reg.sdc -label constraints
synthesize -from map -to map -label map
synth.report_clock_gating -label gating
",
            ).with_worker(),
        ]})
        .with_see_also(&["synthesize", "synth.check"])
        .with_diagnostics(&[
            "APP1475", "APP1476", "APP1477", "APP1478", "APP1479", "APP1480",
        ])
        .with_facts(&[Fact::Library, Fact::Netlist], &[], &[])
        .with_phases(&["clock_sources", "packed_lib", "source", "input", "lookup", "trace"])
        .with_summary(&[
            "synth.report_clock_gating.gated_share",
            "synth.report_clock_gating.max_level",
        ])
    }

    fn run(&self, ctx: &mut Ctx, _: ReportParams) -> Result<Reported, Diagnostic> {
        let sat = SatKnobs::from_values(&ctx.env.knobs)?;
        ctx.env.job.check()?;
        let _phase = ctx.env.live.phase("trace");
        let snap = ctx.db.snapshot();
        let design = &snap.design;
        let Some(libs) = design.libs.as_deref() else {
            return Err(Diagnostic::new(
                CLOCK_REPORT_NO_LIBS,
                "the design holds no library set: run `lib.load` first",
            ));
        };
        let Some(top) = design.top else {
            return Err(Diagnostic::new(
                CLOCK_REPORT_NO_TOP,
                "the design has no top module",
            ));
        };
        let conflicts = u64::try_from(sat.inproc_conflicts).unwrap_or(1);
        let roots = match crate::clock_roots::constraint_roots(ctx, &snap, libs)? {
            ClockRoots::Known(r) => Some(r),
            ClockRoots::SharedModules => None,
        };
        let m = Model::new(design, libs, top)?;
        let vals = propagate(&m, &[])?;
        // A module is shared when it, or any module above it, has several instances: the clock
        // of its flops differs by occurrence. The rows run parents first.
        let mut shared = vec![false; m.mods.len()];
        for (k, md) in m.mods.iter().enumerate() {
            shared[k] = md.instances > 1 || md.parent.is_some_and(|(p, _)| shared[p]);
        }
        let mut tasks: Vec<(usize, usize, usize)> = Vec::new();
        for (mi, md) in m.mods.iter().enumerate() {
            let n = md.insts.len();
            for lo in (0..n).step_by(CHUNK_INSTS) {
                tasks.push((mi, lo, (lo + CHUNK_INSTS).min(n)));
            }
        }
        let parts = craft_kernel::try_map_costed(
            &tasks,
            |&(_, lo, hi)| (hi - lo) as u64 + 1,
            |_, &(mi, lo, hi)| {
                trace_chunk(
                    &m,
                    &vals,
                    &shared,
                    (mi, lo, hi),
                    (conflicts, roots.as_ref()),
                )
            },
        )?;
        // The join, in task order.
        let mut flop_bits = 0u64;
        let mut unanalysed = 0u64;
        let mut not_traced = 0u64;
        let mut levels: BTreeMap<u32, u64> = BTreeMap::new();
        let mut gates: BTreeSet<(usize, InstId)> = BTreeSet::new();
        let mut direct: BTreeMap<(usize, InstId), u64> = BTreeMap::new();
        let mut undecided: BTreeSet<String> = BTreeSet::new();
        for p in parts {
            flop_bits += p.flops;
            unanalysed += p.unanalysed;
            not_traced += p.not_traced;
            for (l, n) in p.levels {
                *levels.entry(l).or_insert(0) += n;
            }
            for (g, n) in p.direct {
                *direct.entry(g).or_insert(0) += n;
            }
            gates.extend(p.gates);
            undecided.extend(p.undecided);
        }
        emit_counts(ctx, unanalysed, roots.is_none(), undecided.len(), conflicts);
        let gated_bits: u64 = levels.values().sum();
        let mut counts: Vec<u64> = direct.values().copied().collect();
        counts.sort_unstable();
        let flops_per_gate = (!counts.is_empty()).then(|| Spread {
            min: counts[0],
            median: median(&counts),
            max: counts[counts.len() - 1],
        });
        let record = design.ext::<ClockGateRecord>(&CLOCK_GATING);
        let ungated_reasons = record.map(reasons).unwrap_or_default();
        let out = Reported {
            flop_bits,
            gated_bits,
            gated_share: ratio(gated_bits, flop_bits - unanalysed),
            gates: gates.len() as u64,
            max_level: levels.keys().next_back().copied().unwrap_or(0),
            levels,
            flops_per_gate,
            not_traced_bits: not_traced,
            unanalysed_bits: unanalysed,
            undecided_nets: undecided.len() as u64,
            clock_roots: roots.as_ref().map_or(0, Roots::len) as u64,
            reasons_recorded: record.is_some(),
            ungated_reasons,
        };
        metrics(ctx, &out);
        Ok(out)
    }
}

/// The notes for the flops of shared modules and for the nets the solver left open.
fn emit_counts(ctx: &mut Ctx, unanalysed: u64, unknown: bool, undecided: usize, conflicts: u64) {
    if unknown {
        ctx.env.emit(Diagnostic::new(
            CLOCK_REPORT_SOURCES_UNKNOWN,
            format!(
                "{unanalysed} flop bits are not traced: the clock sources of the constraints are not top ports, and the netlist has modules that several instances share, so the pins they name are unknown"
            ),
        ));
    } else if unanalysed > 0 {
        ctx.env.emit(Diagnostic::new(
            CLOCK_REPORT_SHARED,
            format!(
                "{unanalysed} flop bits are in modules that several instances share, or below one, and are not traced"
            ),
        ));
    }
    if undecided > 0 {
        ctx.env.emit(Diagnostic::new(
            CLOCK_REPORT_UNDECIDED,
            format!(
                "{undecided} nets on flop clocks were not decided within {conflicts} conflicts; their flops may be counted as not traced"
            ),
        ));
    }
}

/// The register bits the stage left without a gate, by class in class order; classes with no
/// bits are left out.
fn reasons(record: &ClockGateRecord) -> Vec<Reason> {
    GateClass::ALL
        .into_iter()
        .filter(|c| !c.is_gated())
        .map(|c| (c, record.total(c)))
        .filter(|&(_, bits)| bits > 0)
        .map(|(c, bits)| Reason {
            name: c.name().to_owned(),
            bits,
        })
        .collect()
}

/// The flops among the instances `lo..hi` of module row `mi` and the gates on each clock.
fn trace_chunk(
    m: &Model<'_>,
    vals: &sc_netlist_logic::propagate::Values,
    shared: &[bool],
    (mi, lo, hi): (usize, usize, usize),
    (conflicts, roots): (u64, Option<&Roots>),
) -> Result<Part, Diagnostic> {
    let md = &m.mods[mi];
    let mut out = Part::default();
    let mut t = Tracer::new(m, vals, conflicts).with_roots(roots.cloned().unwrap_or_default());
    for &inst in &md.insts[lo..hi] {
        let Some(master) = m.master(inst) else {
            continue;
        };
        let Some(seq) = master.seq.as_ref() else {
            continue;
        };
        if seq.kind != SeqKind::Flop || master.class == MasterClass::Block {
            continue;
        }
        out.flops += 1;
        if shared[mi] || roots.is_none() {
            out.unanalysed += 1;
            continue;
        }
        let clock_net = seq
            .clocked_on
            .as_ref()
            .and_then(clock_edge)
            .and_then(|(pin, _)| m.pin_map(inst, master).get(usize::from(pin)).copied())
            .flatten()
            .and_then(|p| m.pin_net(p));
        let Some(net) = clock_net else {
            out.not_traced += 1;
            continue;
        };
        match t.trace(Kind::ClockThroughGates, mi, net)? {
            // A root of the constraints counts like a top input: the flop is traced to it.
            Traced::Port { .. } | Traced::Root { .. } => {
                if let Some(first) = t.gates.first() {
                    let n = u32::try_from(t.gates.len()).unwrap_or(u32::MAX);
                    *out.levels.entry(n).or_insert(0) += 1;
                    *out.direct.entry(*first).or_insert(0) += 1;
                    out.gates.extend(t.gates.iter().copied());
                }
            }
            Traced::Stop(_) => out.not_traced += 1,
        }
    }
    out.undecided.extend(t.undecided.drain(..));
    Ok(out)
}

#[allow(clippy::cast_precision_loss, reason = "counts far below 2^53")]
fn ratio(a: u64, b: u64) -> f64 {
    if b == 0 { 0.0 } else { a as f64 / b as f64 }
}

/// The median of `sorted` (not empty): the mean of the two middle values for an even length.
#[allow(clippy::cast_precision_loss, reason = "counts far below 2^53")]
fn median(sorted: &[u64]) -> f64 {
    let n = sorted.len();
    if n % 2 == 1 {
        sorted[n / 2] as f64
    } else {
        f64::midpoint(sorted[n / 2 - 1] as f64, sorted[n / 2] as f64)
    }
}

/// Records the counts as metrics `clock_gating.report.*`.
#[allow(clippy::cast_precision_loss, reason = "counts far below 2^53")]
fn metrics(ctx: &mut Ctx, out: &Reported) {
    let mut rows: Vec<(String, f64)> = vec![
        ("flop_bits".to_owned(), out.flop_bits as f64),
        ("gated_share".to_owned(), out.gated_share),
        ("max_level".to_owned(), f64::from(out.max_level)),
        (
            "flops_per_gate_median".to_owned(),
            out.flops_per_gate.as_ref().map_or(0.0, |s| s.median),
        ),
    ];
    for (level, bits) in &out.levels {
        rows.push((format!("levels.{level}"), *bits as f64));
    }
    for (name, v) in rows {
        ctx.env
            .events
            .metric(None, &format!("synth.report_clock_gating.{name}"), v);
    }
}
