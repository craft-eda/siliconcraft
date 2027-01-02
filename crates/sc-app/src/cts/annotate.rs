//! `cts.annotate`: the clock arrival at the clock gates before the tree exists, stored in the
//! table of latency annotations of the timer.
//!
//! The trial tree is built on a legalised copy of the placement (`legalised`): the design stays
//! as it is. It is the one `cts.build` makes up to its commit (`trial.rs`): the trees of the
//! sinks and gates in memory, with the figures of the build's model. The arrival at a gate
//! input is the start of the tree it sits on (the sum over the trees above, `close::starts`)
//! plus its latency in that tree less its offset; a register's arrival is the same through its
//! gate. The value stored for a gate is the latency the constraints give its pin plus the gate's
//! arrival less the median arrival of the registers of the clock: the ideal clock puts every
//! register at the same time, so only the difference to the registers matters to a check.
//!
//! Parallel: the arrivals are read per tree in parallel. The merge over trees and the table are
//! serial and grow with the gates and registers of the design (one float per register, a few
//! entries per gate); that is small next to the build of the trees, which runs in parallel.
//! A gate whose output drives nothing has no tree below it and gets no entry.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use craft_api::command::{Command, CommandKind, CommandMeta, Example, Stability};
use craft_api::diag::Diagnostic;
use craft_api::fact::Fact;
use craft_core::id::PinId;
use craft_core::names::NameLookup;
use craft_db::{PlaceStatus, Snapshot};
use craft_kernel::Ctx;
use sc_ctree::{ClockTreeRecord, Obj, Role};
use sc_cts::codes::{
    ANNOTATE_AFTER_TREE, ANNOTATION_KEPT, INTERNAL, NO_GATES_TO_ANNOTATE, TRIAL_NOT_LEGAL,
};
use sc_place::{ObjSrc, PlaceModel, Scope};
use sc_timing::{
    ClockId, ClockSinkKey, El, Entry, LATENCY_ANNOTATIONS, LatencyAnnotations, Rf, Writer,
};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::build::{Setup, setup};
use super::cmd::{cts_flow, emit_but_first};
use super::trial::{Trial, trial};

/// The parameters of `cts.annotate`.
#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct AnnotateParams {}

/// The figures of one clock.
#[derive(Debug, Default, Serialize, JsonSchema)]
pub struct ClockAnnotated {
    /// The clock.
    pub clock: String,
    /// Clock gates with a latency stored.
    pub gates: u64,
    /// Register clock pins the median is taken over.
    pub registers: u64,
    /// The smallest latency stored at a gate (rising edge, late) in ps.
    pub min_ps: f64,
    /// The median latency stored at a gate in ps.
    pub median_ps: f64,
    /// The largest latency stored at a gate in ps.
    pub max_ps: f64,
    /// The median arrival at the registers in the trial tree in ps, from the clock source.
    pub register_median_ps: f64,
}

/// The output of `cts.annotate`.
#[derive(Debug, Default, Serialize, JsonSchema)]
pub struct AnnotateOut {
    /// The figures of each clock that has a gate, in clock order.
    pub clocks: Vec<ClockAnnotated>,
    /// Entries of the writer estimate the table has now.
    pub entries: u64,
    /// Entries of the writer estimate that the run took out of the table.
    pub removed: u64,
    /// Clock gates with a key that an entry of another writer holds; nothing is stored there.
    pub kept: u64,
}

/// The key of an entry of the table: instance path, pin, clock, edge and kind.
type EntryKey = (Arc<str>, Arc<str>, Arc<str>, u8, u8);

/// The arrivals of one tree: its gate inputs and its registers, from the clock source.
#[derive(Default)]
struct TreeArrivals {
    gates: Vec<(PinId, f64)>,
    registers: Vec<f64>,
}

/// The lower median of `v` (the rule of `sc_timing::io_latency::median`); NaN for none.
fn median(v: &mut [f64]) -> f64 {
    sc_timing::io_latency::median(v).unwrap_or(f64::NAN)
}

/// The arrival at each gate input and register clock pin of each tree of `t` in ps from the
/// clock source, at the planned places.
fn arrivals(t: &Trial<'_>) -> Vec<TreeArrivals> {
    let none = vec![0.0; t.made.len()];
    // The gate inputs whose tree below reaches no sink: the gate drives nothing, no value.
    let empty: BTreeSet<(usize, usize)> = t
        .parent
        .iter()
        .enumerate()
        .filter(|&(k, _)| !t.made[k].ev.max_ps.is_finite())
        .filter_map(|(_, p)| *p)
        .collect();
    let start = super::close::starts(&t.made, &t.parent, &t.planned, &none);
    craft_kernel::map_range(t.made.len(), |k| {
        let m = &t.made[k];
        let mut out = TreeArrivals::default();
        for (s, (obj, role)) in m.objs.iter().enumerate() {
            let at = start[k] + t.planned[k][s];
            let gate_at = if empty.contains(&(k, s)) {
                f64::NAN
            } else {
                at - m.sinks[s].offset_ps
            };
            match (role, obj) {
                (Role::Gate, Obj::Pin(p)) if gate_at.is_finite() => out.gates.push((*p, gate_at)),
                (Role::Sink, Obj::Pin(_)) if at.is_finite() => out.registers.push(at),
                _ => {}
            }
        }
        out
    })
}

/// The arrival at every register clock pin of `t`, in tree order.
#[cfg(test)]
pub(super) fn register_arrivals(t: &Trial<'_>) -> Vec<f64> {
    arrivals(t).into_iter().flat_map(|a| a.registers).collect()
}

#[allow(
    clippy::many_single_char_names,
    reason = "the snapshot, the trees, the design and the resolution of one pass"
)]
/// The entries of the gates of `t` and the figures of each clock, from the arrivals; and the
/// number of gates that have a key an entry of another writer holds (`others`).
fn estimate(
    snap: &craft_db::Snapshot,
    a: &sc_ctree::Adopted,
    t: &Trial<'_>,
    others: &BTreeSet<EntryKey>,
) -> (Vec<Entry>, Vec<ClockAnnotated>, u64) {
    let d = &snap.design;
    let res = t.timer.resolved();
    let per_tree = arrivals(t);
    let trees = a.record.trees();
    // Per clock: the register arrivals and the gates (pin, arrival), in tree order.
    let mut by_regs: BTreeMap<&str, Vec<f64>> = BTreeMap::new();
    let mut gates: BTreeMap<&str, Vec<(PinId, f64)>> = BTreeMap::new();
    for (m, arr) in t.made.iter().zip(&per_tree) {
        for c in &trees[m.tree].meta().clocks {
            by_regs.entry(c).or_default().extend(&arr.registers);
            gates.entry(c).or_default().extend(&arr.gates);
        }
    }
    let mut entries = Vec::new();
    let mut figures = Vec::new();
    let mut kept = 0u64;
    for (clock, list) in gates {
        let Some(cid) = res.clocks.iter().position(|c| c.name == clock) else {
            continue;
        };
        let cid = ClockId(u32::try_from(cid).unwrap_or(u32::MAX));
        let mut r = by_regs.remove(clock).unwrap_or_default();
        let registers = r.len() as u64;
        let reference = median(&mut r);
        let mut values = Vec::new();
        // A clock with no register has no median to measure the gates against: no entry.
        let list = if reference.is_finite() {
            list
        } else {
            Vec::new()
        };
        for (pin, at) in list {
            let (Some(inst), Some(v)) = (
                sc_ctree::netlist::instance_name(d, Obj::Pin(pin)),
                t.timer.pin_vertex(pin),
            ) else {
                continue;
            };
            let name: Arc<str> = Arc::from(d.name(*d.pins.port.get(pin.raw())));
            let key = ClockSinkKey::new(&inst, &name);
            let mut held = false;
            for rf in Rf::ALL {
                for el in El::ALL {
                    let id = (
                        key.inst.clone(),
                        key.pin.clone(),
                        Arc::from(clock),
                        rf as u8,
                        el as u8,
                    );
                    if others.contains(&id) {
                        held = true;
                        continue;
                    }
                    let base = res.constraint_latency(Some(v), cid, rf, el);
                    let value = base + (at - reference);
                    if !value.is_finite() {
                        continue;
                    }
                    if rf == Rf::Rise && el == El::Late {
                        values.push(value);
                    }
                    entries.push(Entry::absolute(
                        key.clone(),
                        clock,
                        rf,
                        el,
                        Writer::Estimate,
                        value,
                    ));
                }
            }
            kept += u64::from(held);
        }
        if values.is_empty() {
            continue;
        }
        values.sort_by(f64::total_cmp);
        let median_ps = median(&mut values);
        figures.push(ClockAnnotated {
            clock: clock.to_owned(),
            gates: values.len() as u64,
            registers,
            min_ps: values.first().copied().unwrap_or(0.0),
            median_ps,
            max_ps: values.last().copied().unwrap_or(0.0),
            register_median_ps: reference,
        });
    }
    (entries, figures, kept)
}

/// A copy of the design of `snap` with every movable cell on a legal site, as `place.legalize`
/// with scope `all` puts it (`sc_place::legalize` on the `PlaceModel` of the snapshot, no timing
/// weights), and `snap` itself when it has no movable cell.
///
/// The copy is a fork of the database (`Db::fork`, the tables shared copy-on-write) with the
/// legal places committed in it, so it is a scratch view that no other reader sees and the
/// design stays as it was. The cost is the legaliser's: scope `all` is one serial Abacus pass,
/// small next to the build of the trees, plus one row written for each movable cell.
///
/// # Errors
/// `CTS0037` with the code and text of the legaliser for a placement it refuses; `KRN0002` and
/// `KRN0003` of the job as they are.
fn legalised(ctx: &Ctx, snap: &Snapshot) -> Result<Snapshot, Diagnostic> {
    // The refusals of the model and the legaliser (`PLC`) become `CTS0037`; a spent budget or a
    // cancel stays as it is.
    let refused = |e: Diagnostic| {
        if e.code().as_str().starts_with("PLC") {
            Diagnostic::new(
                TRIAL_NOT_LEGAL,
                format!(
                    "the placement cannot be legalised for the trial tree: {} {}",
                    e.code().as_str(),
                    e.message
                ),
            )
        } else {
            e
        }
    };
    let (model, _notes) = PlaceModel::build(snap, &ctx.env.job).map_err(refused)?;
    if !model.objs.movable.iter().any(|&m| m) {
        return Ok(snap.clone());
    }
    let (pos, orient, _) = {
        let _p = ctx.env.live.phase("legalize");
        sc_place::legalize(&model, &model.objs.at, Scope::All, &ctx.env.job).map_err(refused)?
    };
    let mut scratch = ctx.db.fork();
    let mut t = scratch.begin();
    for (i, src) in model.objs.src.iter().enumerate() {
        if let (ObjSrc::Inst(inst), true) = (src, model.objs.movable[i]) {
            t.place(*inst, pos[i], orient[i], PlaceStatus::Placed)?;
        }
    }
    let _ = t.commit("cts.annotate");
    Ok(scratch.snapshot())
}

/// The latency annotations of the design, or none.
fn table_of(snap: &craft_db::Snapshot) -> LatencyAnnotations {
    snap.design
        .ext::<LatencyAnnotations>(&LATENCY_ANNOTATIONS)
        .cloned()
        .unwrap_or_default()
}

/// The keys of the entries of writers other than the estimate.
fn other_writers(snap: &craft_db::Snapshot) -> BTreeSet<EntryKey> {
    table_of(snap)
        .entries()
        .iter()
        .filter(|e| e.writer != Writer::Estimate)
        .map(|e| {
            (
                e.key.inst.clone(),
                e.key.pin.clone(),
                e.clock.clone(),
                e.rf as u8,
                e.el as u8,
            )
        })
        .collect()
}

/// Stores `fresh` as the entries of the writer estimate, in place of those of an earlier run;
/// the entries of other writers stay. Returns the number of entries taken out. Nothing is
/// committed when the table does not change.
fn store(ctx: &mut Ctx, fresh: Vec<Entry>) -> Result<u64, Diagnostic> {
    let old = table_of(&ctx.db.snapshot());
    let before = old.entries();
    let removed = before
        .iter()
        .filter(|e| e.writer == Writer::Estimate)
        .count() as u64;
    let table = old
        .without_writer(Writer::Estimate)
        .with(fresh)
        .map_err(|why| Diagnostic::new(INTERNAL, why))?;
    if table.entries() != before {
        let mut t = ctx.db.begin();
        t.set_extension(Arc::new(table))?;
        let _ = t.commit("cts.annotate");
    }
    Ok(removed)
}

/// The result for a design with no clock gate: the note, and the entries of an earlier run
/// taken out.
fn no_gates(ctx: &mut Ctx, why: &str) -> Result<AnnotateOut, Diagnostic> {
    ctx.env
        .emit(Diagnostic::new(NO_GATES_TO_ANNOTATE, why.to_owned()));
    let removed = store(ctx, Vec::new())?;
    let out = AnnotateOut {
        removed,
        ..AnnotateOut::default()
    };
    metrics(ctx, &out);
    Ok(out)
}

#[allow(clippy::cast_precision_loss, reason = "counts for metrics")]
fn metrics(ctx: &mut Ctx, out: &AnnotateOut) {
    let ev = &mut ctx.env.events;
    ev.metric(
        None,
        "cts.annotate.gates",
        out.clocks.iter().map(|c| c.gates).sum::<u64>() as f64,
    );
    ev.metric(None, "cts.annotate.entries", out.entries as f64);
}

pub(super) struct AnnotateCmd;

impl Command<Ctx> for AnnotateCmd {
    type Params = AnnotateParams;
    type Output = AnnotateOut;

    fn meta(&self) -> CommandMeta {
        CommandMeta::new(
            "cts.annotate",
            "Estimate the clock arrival at the clock gates before the tree exists",
            CommandKind::Mutation,
            Stability::Experimental,
            &["cts", "timing", "wire", "route.estimate", "kernel.backend.sta"],
            &[],
        )
        .with_description(
            "Builds the clock trees of `cts.build` in memory, as far as its commit, and stores for each clock gate the clock arrival of the trial tree at it, in the table of latency annotations that the timer reads. The design is not edited and the placement need not be legal: the trees are built on a legalised copy of the placement, the one `place.legalize` with scope `all` makes (without the weights of `place.lg.timing`), so the cells stand where legalisation puts them; the buffer a gate drives alone is planned on the free sites of that copy, as in `cts.build`, on the sites of the rows with only fixed objects, blockages and the clock gates as obstacles. A placement that is legal already gives the figures it gave before. A placement the legaliser refuses is `CTS0037`, with the code and the text of the legaliser, and nothing changes. It runs the checks of `cts.build` first, with the same errors for the clock cells and settings; the note `CTS0009` of a rebuild is not raised, since nothing is taken out.\n\n\
            The arrival at a gate input is the time from the clock source through the trees above it, from the figures of the build's delay model; the arrival at a register is the same through its gate. The value stored at the clock pin of each gate, for each clock that reaches it, both edges and early and late, is the latency the constraints give that pin (`set_clock_latency`, else 0) plus the arrival at the gate less the median arrival at the registers of that clock. A gate that drives nothing, and every gate of a clock with no register, get no entry. Registers, ports and virtual clocks get no entry: the ideal clock puts every register at the same time, so the difference is what a check at a gate needs, and a latency the user set stays in force. The entries are absolute and have the writer estimate. A run takes out every entry of that writer first and keeps those of other writers; it stores nothing at a key such an entry holds (note `CTS0036`), so a second run gives the same table.\n\n\
            The timer reads the table for ideal clocks only: once the design has a clock tree record the propagated latency wins, so a design with a record is refused (`CTS0034`) and nothing changes. A design with no clock, or none that reaches a clock gate, gets a note (`CTS0035`) and an empty estimate. The output has, for each clock with a gate, the number of gates, the smallest, median and largest value stored (rising edge, late) and the median arrival at the registers in the trial tree. The metrics are `cts.annotate.gates` and `cts.annotate.entries`. The result is the same at any thread count.",
        )
        .with_examples(const { &[Example::script("Estimate the clock arrival at the gates of a placed netlist", cts_flow!("annotate", "cts.annotate"))] })
        .with_see_also(&["cts.build", "cts.check", "timing.clock_latency"])
        .with_diagnostics(&[
            "APP1426",
            "CTS0001", "CTS0002", "CTS0003", "CTS0004", "CTS0005", "CTS0006", "CTS0007",
            "CTS0008", "CTS0010", "CTS0012", "CTS0014", "CTS0015", "CTS0018", "CTS0019",
            "CTS0032", "CTS0034", "CTS0035", "CTS0036", "CTS0037", "CTS0101", "CTR0001", "CTR0002",
            "CTR0003", "CTR0005", "CTR0006", "CTR0007", "CTR0008", "CTR0009", "TIM0463",
        ])
        .with_undoable(true)
        .with_cancellable(true)
        .with_phases(&["check"])
        .with_optional_phases(&["legalize", "build", "level"])
        .with_summary(&["cts.annotate.gates", "cts.annotate.entries"])
        .with_facts(
            &[Fact::Library, Fact::Netlist, Fact::Constraints, Fact::Placed],
            &[],
            &[],
        )
    }

    fn run(&self, ctx: &mut Ctx, _: AnnotateParams) -> Result<AnnotateOut, Diagnostic> {
        sc_timing::ctx::note_first_scenario(ctx, "cts.annotate");
        let snap = ctx.db.snapshot();
        if ClockTreeRecord::of(&snap.design).is_some() {
            return Err(Diagnostic::new(
                ANNOTATE_AFTER_TREE,
                "the design has a clock tree record: the timer reads the propagated latency of the tree, so an estimate would have no effect; remove the tree (`cts.remove`) first",
            ));
        }
        let s = {
            let _p = ctx.env.live.phase("check");
            setup(ctx)?
        };
        let first = s.first_error().cloned();
        let Setup {
            findings,
            cells,
            lim,
            adopted,
            sources,
            timer,
            nothing,
            ..
        } = s;
        // The note of a rebuild is for `cts.build`: nothing is taken out here.
        let findings: Vec<Diagnostic> = findings
            .into_iter()
            .filter(|f| f.code() != sc_cts::codes::REBUILT)
            .collect();
        let no_clock = first.as_ref().is_some_and(|e| {
            e.code() == sc_ctree::codes::NO_CLOCK || e.code() == sc_ctree::codes::ONLY_OUTPUT_PORTS
        });
        emit_but_first(ctx, findings, first.as_ref());
        if no_clock {
            return no_gates(
                ctx,
                "no clock of the constraints has a source in the design",
            );
        }
        if let Some(e) = first {
            return Err(e);
        }
        if nothing {
            return no_gates(ctx, "the design has no clock tree, so no clock gate");
        }
        let (Some(cells), Some(_)) = (cells, adopted) else {
            return Err(Diagnostic::new(
                INTERNAL,
                "the checks passed without cells or trees",
            ));
        };
        let others = other_writers(&snap);
        // The trees of the record hold the places of the sinks, so they are traced again on the
        // legal copy; the checks above ran on the placement as it is.
        let legal = legalised(ctx, &snap)?;
        let user = super::record_of(ctx).user_arc();
        let a = sc_ctree::adopt_to_rebuild(&legal.design, &sources, user)
            .map(|(a, _)| a)
            .map_err(|e| {
                Diagnostic::new(
                    INTERNAL,
                    format!("the trees on the legal copy: {}", e.message),
                )
            })?;
        let (entries, figures, kept) = trial(ctx, &legal, &a, &cells, timer, &lim, |_, t| {
            Ok(estimate(&snap, &a, &t, &others))
        })?;
        if figures.is_empty() && kept == 0 {
            return no_gates(ctx, "no clock gate in the clock networks");
        }
        if kept > 0 {
            ctx.env.emit(Diagnostic::new(
                ANNOTATION_KEPT,
                format!("{kept} clock gates have an entry of another writer at one of their keys; it stays and nothing is stored at that key"),
            ));
        }
        let stored = entries.len() as u64;
        let removed = store(ctx, entries)?;
        let out = AnnotateOut {
            clocks: figures,
            entries: stored,
            removed,
            kept,
        };
        metrics(ctx, &out);
        Ok(out)
    }
}
