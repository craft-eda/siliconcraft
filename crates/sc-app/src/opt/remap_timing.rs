//! `opt.remap_timing`: step 2 of the synthesis flow, the round loop of the critical remap
//! (Singh et al. 1988: remap the epsilon-critical region and judge the whole round).
//!
//! The timer is the provider of the step model M1 (`StepModel`): gain mode, no wire, no
//! buffered-net model. A round is one `rewrite_round` with the critical `RemapGenerator` (the gates within
//! epsilon of the worst slack, grown by `map.scope_halo`, covered for delay and then for area
//! under the required times, with cells that have two outputs as candidates beside
//! single-output cells), then the gain sizing of the cells the round created and of the cells
//! it left (the drivers of the leaf nets of its regions and the cells of the regions left as
//! they are; they only grow), in one reverse topological order. A round is two commits, the
//! splice and the sizing, each followed by a timer sync, so the round reports the figures after
//! the remap alone and after the sizing. It is kept only when the worst setup slack after the
//! sizing is strictly better in fixed point; otherwise both commits are undone and the rounds
//! end. A kept round is followed by the area recovery (`recover_area`: the cells it made or
//! sized take the next smaller drive while the cone of the move keeps the endpoints met, the
//! net is not in the tree regime of M1 and a cell that only grew stays at or above the master
//! it had). After the rounds, one area remap of the cells the kept rounds made that are outside
//! the critical band (the area `RemapGenerator`, Chen and Chu 2004; with groups and two-output seeds under
//! `map.multi_output`, so it can put back a half or full adder the delay remap split) takes a
//! region only when its cover is smaller than its cells, and is kept only when the figures are
//! no worse by the rule of the recovery (`no_worse`) and the cell area is smaller.
//!
//! Hold is never read before the clock tree. Per round: the slack reads run in parallel
//! (`net_slack_ready`), the covers and region checks run in parallel (waves of regions), the
//! splices, the sizing and the sync are serial and as long as the edit. The number of rounds is
//! `opt.remap_timing.rounds`. Peak memory is the wave size times the largest region
//! (`map.region_cost`), plus the gate list and net view of `EngineState`. The output is the same
//! at any thread count: every parallel step writes one slot per input, in input order.

use std::collections::{BTreeMap, BTreeSet};

use sc_api::command::{Command, CommandKind, CommandMeta, Example, Registry as _, Stability};
use sc_api::diag::{Code, Diagnostic};
use sc_api::fact::Fact;
use sc_api::knob::Knobs as _;
use sc_api::progress::{Kind, remap_timing_iter};
use sc_bit::{BIT, BitIr};
use sc_buffer::Sizes;
use sc_check::CheckKnobs;
use sc_core::id::{InstId, LibCellId};
use sc_db::MasterRef;
use sc_kernel::Ctx;
use sc_opt::OptRemapTimingKnobs;
use sc_opt::codes::{
    REMAP_AREA_UNDONE, REMAP_MET, REMAP_NO_GAIN, REMAP_NO_GATE, REMAP_NO_SLACK,
    REMAP_RECOVER_UNDO_FAILED, REMAP_ROUND_LIMIT, REMAP_UNDO_FAILED,
};
use sc_sat::SatKnobs;
use sc_synth::{
    CutRank, DontUse, MapKnobs, MapOpts, MatchLib, RegionRun, Relax, SynthKnobs, TimerError,
};
use sc_timing::TimingKnobs;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::timing_repair::design_area;
use crate::builtin::fail;
use crate::registry::Registry;
use crate::synth::provider::{NetlistTiming, SlackBudget, StepFigures};
use crate::synth::rewrite::{RoundView, drivers_of, in_tree_regime, size_by_gain, topo_order};
use crate::synth::adder_select::AdderSelect;
use crate::synth::scoped::{ScopedHooks, exclude_marked};
use crate::timing::step_model::StepModel;
use sc_synth::rewrite::{
    EngineState, NoopWhy, Planned, RemapGenerator, ScopeReport, Selector, fixed_names,
    rewrite_round,
};

pub(super) fn add(reg: &mut Registry) {
    reg.add(Box::new(RemapTimingCmd));
}

/// The parameters of `opt.remap_timing`: none. The knobs `opt.remap_timing`, `map`, `synth`,
/// `timing`, `check` and `sat` steer it.
#[derive(Debug, Default, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct RemapTimingParams {}

/// Where a round starts: met worst slacks are done (`OPT0081`), nothing is remapped. A worst
/// slack that is met leaves no critical region: the epsilon-critical set is the gates within
/// epsilon of a negative worst slack.
const START_RULE: StartRule = StartRule::MetIsDone;

/// What a met worst slack at the start means.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum StartRule {
    /// A met worst slack at the start is `OPT0081` and no change.
    MetIsDone,
}

impl StartRule {
    /// Whether a design with the worst slack `wns_fs` (fixed point) needs no round.
    fn done(self, wns_fs: i64) -> bool {
        match self {
            StartRule::MetIsDone => wns_fs >= 0,
        }
    }
}

/// Whether a round is kept: the worst slack is strictly better.
fn round_kept(before_wns_fs: i64, after_wns_fs: i64) -> bool {
    after_wns_fs > before_wns_fs
}

/// Whether the area remap is kept: the figures `now` are no worse than `base` by the rule of
/// the recovery ([`no_worse`]: the worst slack at or above the smaller of its value and zero, the
/// total negative slack and the number of violating endpoints no worse, so a met design may
/// spend its slack but no endpoint goes from met to violating while the worst path is elsewhere)
/// and the area is smaller.
fn area_kept(
    now: &StepFigures,
    base: &StepFigures,
    before_area_fp: i64,
    after_area_fp: i64,
) -> bool {
    no_worse(now, base) && after_area_fp < before_area_fp
}

/// The area in thousandths of um^2, the figure that two areas compare by.
#[allow(
    clippy::cast_possible_truncation,
    reason = "an area in um^2 times 1000 is far below 2^63"
)]
fn area_fp(area_um2: f64) -> i64 {
    (area_um2 * 1000.0).round() as i64
}

/// The figures of the design at a point.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, JsonSchema)]
pub struct RemapFigures {
    /// The worst setup slack in ps under the step model, `null` without a timed endpoint.
    pub wns_ps: Option<f64>,
    /// The total negative setup slack in ps.
    pub tns_ps: f64,
    /// The cell area of the design in um^2.
    pub area_um2: f64,
    /// The cells with two outputs.
    pub two_output_cells: u64,
}

/// One remap round.
#[derive(Clone, Debug, PartialEq, Serialize, JsonSchema)]
pub struct RemapRound {
    /// The regions covered.
    pub regions: u32,
    /// The gates replaced.
    pub replaced: u32,
    /// The gates made.
    pub created: u32,
    /// The cells whose master the sizing changed.
    pub resized: u32,
    /// The cells the area recovery after the sizing made smaller again.
    pub recovered: u32,
    /// The change of the cell area of the recovery in um^2 (zero or negative).
    pub recovered_area_um2: f64,
    /// The regions whose cover is their cells.
    pub unchanged: u32,
    /// The regions left as they are because their cover drives an output from a constant or
    /// reads one.
    pub constant_left: u32,
    /// Of those, the regions whose cover drives an output from a constant or reads one (the
    /// others read a constant net of the timer).
    pub constant_cover: u32,
    /// The regions the round grew from the critical gates.
    pub found: u32,
    /// The regions that could not be read (`SYN0432`, `SYN0433`).
    pub unreadable: u32,
    /// The regions left as they are because their cover needs a buffer and the libraries have
    /// none.
    pub no_buffer: u32,
    /// The regions left as they are because their cover is not smaller than their cells.
    pub skipped_larger: u32,
    /// The cells with two outputs taken out, net of those made.
    pub multi_output_replaced: u32,
    /// Whether the round was kept.
    pub kept: bool,
    /// The figures after the critical remap and before the gain sizing (the worst slack over the
    /// scenarios, the area of the design with the remap alone); those at the start of the round
    /// when nothing was spliced.
    pub after_remap: RemapFigures,
    /// The figures after the round (before it is taken back).
    pub after: RemapFigures,
}

/// The round that made no edit, with what the scope found: the figures are those of the start of
/// the round.
fn no_edit_round(rep: &ScopeReport, cur: RemapFigures) -> RemapRound {
    RemapRound {
        regions: rep.regions,
        replaced: 0,
        created: 0,
        resized: 0,
        recovered: 0,
        recovered_area_um2: 0.0,
        unchanged: rep.unchanged,
        constant_left: rep.constant_left,
        constant_cover: rep.constant_cover,
        found: rep.found,
        unreadable: rep.unreadable,
        no_buffer: rep.no_buffer,
        skipped_larger: rep.skipped_larger,
        multi_output_replaced: 0,
        kept: false,
        after_remap: cur,
        after: cur,
    }
}

/// The adder selection, the first round of the loop.
#[derive(Clone, Debug, Default, PartialEq, Serialize, JsonSchema)]
pub struct AdderSelectOut {
    /// The adders rebuilt, by candidate.
    pub chosen: BTreeMap<String, u32>,
    /// The adders left as they are, by reason.
    pub left: BTreeMap<String, u32>,
    /// Whether the round of the selection was kept.
    pub kept: bool,
    /// The candidates the selection mapped and timed alone, over all the adders (its cost: this
    /// times the size of an adder).
    pub timed: u32,
}

/// The area remap.
#[derive(Clone, Debug, PartialEq, Serialize, JsonSchema)]
pub struct AreaRemapOut {
    /// The regions covered.
    pub regions: u32,
    /// The regions whose smaller cover was spliced.
    pub regions_kept: u32,
    /// The regions left as they are because their cover was not smaller than their cells.
    pub regions_skipped: u32,
    /// The gates replaced.
    pub replaced: u32,
    /// The gates made.
    pub created: u32,
    /// Whether it was kept.
    pub kept: bool,
    /// The area change of the remap in um^2 (negative: smaller), before it is taken back.
    pub area_delta_um2: f64,
}

/// The output of `opt.remap_timing`.
#[derive(Clone, Debug, PartialEq, Serialize, JsonSchema)]
pub struct RemapTimingOut {
    /// Whether the command remapped (`opt.remap_timing.enabled`).
    pub enabled: bool,
    /// The gates left out of every round because they touch a constant net of the timer.
    pub constant_gates: u32,
    /// The step model the timer and the covers read.
    pub model: String,
    /// The figures before the first round.
    pub start: RemapFigures,
    /// The figures at the end.
    pub end: RemapFigures,
    /// The rounds, kept or undone.
    pub rounds: Vec<RemapRound>,
    /// The rounds kept.
    pub kept_rounds: u64,
    /// The rounds undone.
    pub undone_rounds: u64,
    /// The adder selection.
    pub adders: AdderSelectOut,
    /// The area remap, when it ran.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub area_remap: Option<AreaRemapOut>,
    /// The builds of the pin tables after the first.
    pub table_rebuilds: u64,
    /// The rebuilds of the timer by reason.
    pub timer_rebuilds: BTreeMap<String, u64>,
    /// How it stopped: `disabled`, `met`, `no_slack`, `no_gain`, `no_gate` or `limit`.
    pub stop: String,
}

struct RemapTimingCmd;

impl Command<Ctx> for RemapTimingCmd {
    type Params = RemapTimingParams;
    type Output = RemapTimingOut;

    fn meta(&self) -> CommandMeta {
        CommandMeta::new(
            "opt.remap_timing",
            "Remap the critical region under the gain model and size the cells it touched, round by round, before placement",
            CommandKind::Mutation,
            Stability::Experimental,
            &[
                "opt.remap_timing",
                "map",
                "synth",
                "timing",
                "wire",
                "check",
                "sat",
                "kernel.backend.sta",
            ],
            &[],
        )
        .with_description(
            "Step 2 of the synthesis flow. It needs a mapped netlist that has no design-rule buffers yet, a library and constraints. The timer is the step model `m1` of the synthesis step: the fitted delay of each arc at its actual gain, a net above `timing.gain_target` times the input capacitance of the largest cell of its driver's family priced as an ideal buffer tree (a net below that is unbuffered at its real gain), no wire. Without `opt.remap_timing.enabled` the command changes nothing.\n\n\
            A round takes the gates within the epsilon of `map.critical = wns_range` of the worst slack, grows the region by `map.scope_halo` levels of fan-in gates and covers each region (at most `map.region_cost` each, in parallel) for delay and then for area under the required times. The cover chooses per node between a half or full adder and the single-output cells, whichever is faster for the critical output (`map.multi_output`). A region whose cover is its own cells, and a region whose cover drives an output from a constant or reads one, is left as it is. A gate that touches a constant net of the timer (a tie, a case analysis, a value propagated from them) is out of every round (`constant_gates` of the output): the net is never folded, and an edit on it would build the timer again; the regions grow from the other gates. Each region is read again after the splice and compared with the one before it by simulation (`SYN0429` fails the command). Then the cells the round made are sized: each takes the smallest member of its family whose gain on its net is at most `timing.gain_target`, deepest cells first with the loads updated, and the drivers of the nets the regions read may only grow.\n\n\
            A round is two commits: the remap, then the sizing of the cells it touched. The timer syncs after each, so the round reports the figures after the remap alone (`after_remap`) and after the sizing (`after`), and the round is kept only when the worst setup slack after the sizing is strictly better (fixed point). Otherwise the round is taken back and the rounds end (`OPT0080`). A kept round is followed by the area recovery (phase `recover`, `recovered` and `recovered_area_um2` of the round): each cell the round made or sized, in topological order, takes the next smaller drive of its family when the cone of that move keeps every endpoint it reaches met, or no worse than it is, its net is not in the tree regime of the step model (a load above `timing.gain_target` times the input capacitance of the largest cell of its family, priced as an ideal tree with no area), and a cell that only grew does not go below the master it had before the round. The moves of a pass are one transaction and one sync, and the pass is kept only when the worst slack (at or above the smaller of its value and zero), the total negative slack and the number of violating endpoints are all no worse; else it is taken back (`OPT0087` when that fails) and the recovery ends. The figures of the round are those after the recovery. A met worst slack at the start changes nothing (`OPT0081`). The rounds stop at `opt.remap_timing.rounds` (`OPT0082` when they still gained), when a round makes no edit (`OPT0085`: no gate in its scope, no region that could be read and kept (the note counts the regions found, unreadable, without a buffer and with a constant cover), or every region unchanged and nothing to size) or when the design has no worst slack (`OPT0086`). With `opt.remap_timing.area_remap` one area remap of the cells the kept rounds made follows, for the cells outside the epsilon of `map.critical` of the worst slack after the rounds, covered under the required times of the timer after the last kept round, with the cells that have two outputs as candidates beside single-output cells (`map.multi_output`); a region whose cover is not smaller than its cells is left as it is, and the remap is kept only when the figures are no worse by the rule of the recovery and the area is smaller (`OPT0083`; `OPT0084` and `OPT0087` when an undo fails). Hold is not read. The output has the figures at the start and the end, the rounds, the area remap and the work of the timer. A failed run leaves the design as it was. The result is the same at any thread count.",
        )
        .with_examples(const { &[Example::flow(
            "Remap the critical region of a small mapped netlist",
            r#"[knobs]
"opt.remap_timing.enabled" = true

[[step]]
path = "load"
command = "lib.load"
params = { corner = "tt", sclib = ["out/help/hd.sclib"] }

[[step]]
path = "netlist"
command = "io.read_verilog"
params = { files = ["crates/sc-io/testdata/verilog/sky130_flat.v"] }

[[step]]
path = "uniquify"
command = "design.uniquify"

[[step]]
path = "constraints"
command = "io.read_sdc"
params = { files = ["crates/sc-app/help/data/flat.sdc"] }

[[step]]
path = "remap"
command = "opt.remap_timing"
params = {}
"#,
        )] })
        .with_see_also(&["synth.map", "opt.repair_timing", "opt.buffer"])
        .with_diagnostics(&[
            "OPT0090",
            "APP1439", "OPT0080", "OPT0081", "OPT0082", "OPT0083", "OPT0084",
            "OPT0085", "OPT0086", "OPT0087", "SYN0418", "SYN0429", "SYN0432", "SYN0433", "SYN0461", "SYN0465",
            "TIM0101", "KRN0002", "KRN0003",
        ])
        .with_phases(&["remap"])
        .with_optional_phases(&[
            "region_gates", "bounds", "grow", "import", "cover", "splice", "check", "size",
            "sync", "recover",
        ])
        .with_progress(&[("remap", "rounds")])
        .with_cancellable(true)
        .with_undoable(true)
        .with_facts(
            &[Fact::Library, Fact::Netlist, Fact::Constraints],
            &[],
            &[],
        )
    }

    fn run(&self, ctx: &mut Ctx, _: RemapTimingParams) -> Result<RemapTimingOut, Diagnostic> {
        let mut commits = 0_u32;
        let mut rows = Rows::new(0);
        match body(ctx, &mut commits, &mut rows) {
            Ok(o) => Ok(o),
            Err(e) => {
                rows.fail(ctx);
                Err(super::undo_commits(ctx, commits, e))
            }
        }
    }
}

/// The rows of the loop (`remap_timing.iter`): the start as iteration 0, one row per round and
/// one for the area remap, and the stop; one more row of the last iteration carries the
/// figures of the end when they are not those of the last row (an undone round shows its own
/// figures, and the end is those before it).
struct Rows {
    kind: &'static Kind,
    limit: u32,
    shown: Option<Shown>,
}

struct Shown {
    figures: [f64; 3],
    iter: u32,
    kept: f64,
    moves: [f64; 5],
}

impl Rows {
    fn new(limit: u32) -> Rows {
        Rows {
            kind: remap_timing_iter(),
            limit,
            shown: None,
        }
    }

    fn put(&mut self, ctx: &Ctx, iter: u32, kept: f64, f: &RemapFigures, moves: [f64; 5]) {
        let wns = f.wns_ps.unwrap_or(0.0) + 0.0;
        let tns = f.tns_ps + 0.0;
        let mut v = vec![kept, wns, tns, f.area_um2];
        v.extend(moves);
        ctx.env.live.row(self.kind, iter, Some(self.limit), &v);
        self.shown = Some(Shown {
            figures: [wns, tns, f.area_um2],
            iter,
            kept,
            moves,
        });
    }

    /// The run failed after its first row: its edits are taken back, and the loop stops with
    /// `failed`. A loop that sent no row sends no stop.
    fn fail(&mut self, ctx: &Ctx) {
        if self.shown.take().is_some() {
            ctx.env.live.stop(self.kind, "failed");
        }
    }

    /// The stop, after one more row with the figures of the end when they differ from the last
    /// row. A loop that sent no row sends no stop.
    fn finish(&mut self, ctx: &Ctx, code: &'static str, end: &RemapFigures) {
        if let Some(s) = self.shown.take() {
            let now = [
                end.wns_ps.unwrap_or(0.0) + 0.0,
                end.tns_ps + 0.0,
                end.area_um2,
            ];
            let same = now[..2] == s.figures[..2] && (now[2] - s.figures[2]).abs() <= 1e-6;
            if !same {
                let mut v = vec![s.kept, now[0], now[1], now[2]];
                v.extend(s.moves);
                ctx.env.live.row(self.kind, s.iter, Some(self.limit), &v);
            }
            ctx.env.live.stop(self.kind, code);
        }
    }
}

/// A slack in ps for a message: three decimals, `none` without one.
fn show_ps(v: Option<f64>) -> String {
    v.map_or_else(|| "none".to_owned(), |x| format!("{:.3}", x + 0.0))
}

/// The count of cells with two outputs in the design.
fn two_output_cells(d: &sc_db::Design) -> u64 {
    let Some(libs) = d.libs.as_deref() else {
        return 0;
    };
    let mut n = 0u64;
    for i in 0..d.insts.len() {
        if d.insts.is_alive(InstId::new(i))
            && let MasterRef::LibCell(c) = *d.insts.master.get(i)
            && libs
                .master(c)
                .pins
                .iter()
                .filter(|p| p.direction == sc_db::library::PinDirection::Output)
                .count()
                > 1
        {
            n += 1;
        }
    }
    n
}

/// The area change of a spliced round: the cells made less the cells replaced, in um^2. The
/// sizing, which is its own transaction, adds its own change.
fn area_delta(before: &sc_db::Design, after: &sc_db::Design, rep: &ScopeReport) -> f64 {
    let area = |d: &sc_db::Design, i: InstId| -> f64 {
        match (*d.insts.master.get(i.raw()), d.libs.as_deref()) {
            (MasterRef::LibCell(c), Some(l)) => l.master(c).area_um2.unwrap_or(0.0),
            _ => 0.0,
        }
    };
    let made: f64 = rep.created_ids.iter().map(|x| area(after, x.1)).sum();
    let gone: f64 = rep.deleted_ids.iter().map(|x| area(before, x.1)).sum();
    made - gone
}

#[allow(
    clippy::too_many_lines,
    clippy::cast_precision_loss,
    reason = "the rounds and the area remap in order; counts of a row"
)]
fn body(ctx: &mut Ctx, commits: &mut u32, rows: &mut Rows) -> Result<RemapTimingOut, Diagnostic> {
    let rk = OptRemapTimingKnobs::from_values(&ctx.env.knobs)?;
    let map = MapKnobs::from_values(&ctx.env.knobs)?;
    let synth = SynthKnobs::from_values(&ctx.env.knobs)?;
    let tk = TimingKnobs::from_values(&ctx.env.knobs)?;
    let model = StepModel::M1;
    let zero = RemapFigures {
        wns_ps: None,
        tns_ps: 0.0,
        area_um2: 0.0,
        two_output_cells: 0,
    };
    let mut out = RemapTimingOut {
        enabled: rk.enabled,
        model: model.name().to_owned(),
        start: zero,
        end: zero,
        rounds: Vec::new(),
        constant_gates: 0,
        kept_rounds: 0,
        undone_rounds: 0,
        adders: AdderSelectOut::default(),
        area_remap: None,
        table_rebuilds: 0,
        timer_rebuilds: BTreeMap::new(),
        stop: "disabled".to_owned(),
    };
    if !rk.enabled {
        return Ok(out);
    }
    let dont_use = match DontUse::from_knobs(&ctx.env.knobs) {
        Ok(d) => d,
        Err(diags) => return Err(fail(ctx, diags, "reading synth.dont_use")),
    };
    for n in model.notes(&ctx.env.knobs, &tk) {
        ctx.env.emit(n);
    }
    let snap0 = ctx.db.snapshot();
    let Some(libs0) = snap0.design.libs.as_deref() else {
        return Err(Diagnostic::new(
            sc_timing::codes::NO_LIBRARY,
            "the design has no library set",
        ));
    };
    let lib = match MatchLib::new(libs0, &dont_use) {
        Ok(l) => l,
        Err(diags) => return Err(fail(ctx, diags, "reading the usable library")),
    };
    let sizes = Sizes::new(libs0, |n| dont_use.matches(n));
    let fixed = snap0
        .design
        .ext::<BitIr>(&BIT)
        .map(fixed_names)
        .unwrap_or_default();
    let mut prov = NetlistTiming::for_model_in(&ctx.db, model, &ctx.env)?;
    let timing_notes: Vec<Diagnostic> = sc_synth::TimingProvider::notes(&prov).to_vec();
    for n in timing_notes {
        ctx.env.emit(n);
    }
    let f0 = prov.figures()?;
    let area0 = design_area(&snap0)?;
    let two0 = two_output_cells(&snap0.design);
    let mut cur = RemapFigures {
        wns_ps: f0.wns_ps,
        tns_ps: f0.tns_ps,
        area_um2: area0,
        two_output_cells: two0,
    };
    out.start = cur;
    out.end = cur;
    // The figures after the last kept round: what the area remap is judged against.
    let mut base_figs = f0;
    let Some(mut wns_fs) = f0.wns_fixed else {
        ctx.env.emit(Diagnostic::new(
            REMAP_NO_SLACK,
            "the design has no worst setup slack under the step model: nothing is remapped",
        ));
        "no_slack".clone_into(&mut out.stop);
        return Ok(out);
    };
    let rounds = u32::try_from(rk.rounds).unwrap_or(u32::MAX);
    rows.limit = rounds;
    rows.put(ctx, 0, 1.0, &cur, [0.0; 5]);
    if START_RULE.done(wns_fs) {
        ctx.env.emit(Diagnostic::new(
            REMAP_MET,
            format!(
                "the worst setup slack under the step model is {} ps: nothing is remapped",
                show_ps(cur.wns_ps)
            ),
        ));
        "met".clone_into(&mut out.stop);
        rows.finish(ctx, "met", &cur);
        return Ok(out);
    }
    // The epsilon of `wns_range` is the measured error of the timer of the model, or the
    // registered range with `SYN0465`, noted once per command.
    let wire = model.wire();
    let line = model.region_model(libs0, &lib, &tk);
    let run = |groups: bool| RegionRun {
        model: &line,
        wire: &*wire,
        rank: CutRank::Arrival { area_slot: true },
        relax: if map.relax == "worst" {
            Relax::Worst
        } else {
            Relax::PerOutput
        },
        groups,
    };
    let measured: Option<TimerError> = model.measured_error();
    let select = Selector {
        mode: map.critical.clone(),
        slack_ps: map.critical_slack,
        percent: map.critical_percent,
        range: map.critical_range,
        range_given: ctx.env.knobs.is_given("map.critical_range"),
        model: model.name().to_owned(),
        measured,
    };
    #[allow(
        clippy::cast_sign_loss,
        clippy::cast_possible_truncation,
        reason = "the knob registry keeps map.scope_halo in 0..=8 and map.region_cost above 0"
    )]
    let (halo, mut bound) = (map.scope_halo as u32, map.region_cost as u64);
    let opts = MapOpts {
        cut_size: u8::try_from(map.cut_size).unwrap_or(4),
        priority_cuts: u16::try_from(map.priority_cuts).unwrap_or(8),
        node_limit: sc_bit::MAX_NODES,
        multi_output: map.multi_output == "on",
        cost_model: sc_synth::CostKind::parse(&map.cost_model).unwrap_or(sc_synth::CostKind::Area),
        scan: None,
    };
    let check = CheckKnobs::from_values(&ctx.env.knobs)?;
    let sat = SatKnobs::from_values(&ctx.env.knobs)?;
    let checks = synth
        .self_check
        .then(|| crate::synth::check_opts(ctx, &check, &sat));
    let critical = RemapGenerator::critical(run(opts.multi_output), select.clone(), halo);
    let mut st = EngineState::new(&snap0.design, fixed)?;
    // The marked cells and nets are no gates of a region and are not sized.
    let marks = prov.dont_touch();
    let mut blocked = exclude_marked(&mut st, &snap0.design, &marks);
    // The gates that touch a constant net of the timer (a tie, a case analysis, a value
    // propagated from them) stay as they are: the net is never folded and no edit makes the
    // timer build again. The regions grow from the other gates, so the constants of a design do
    // not stop the remap.
    out.constant_gates = st.exclude_constants(&snap0.design, |n| prov.net_is_constant(n));
    let mut noted_epsilon = false;
    let mut made: BTreeSet<InstId> = BTreeSet::new();
    // The first round is the adder selection when an adder has a gate of negative slack; the
    // rounds after it are the critical remap. A candidate is priced by the tables at the real
    // loads and the wire of its span, with the unit RC of the wire estimate of the flow (the
    // mean of its two directions).
    let table = sc_synth::TableLine::new(libs0, &lib);
    let wk = sc_timing::WireKnobs::from_values(&ctx.env.knobs)?;
    let unit = {
        let u = sc_timing::para::wire_ctx(libs0, &tk, &wk)?.unit;
        (0.5 * (u.h.0 + u.v.0), 0.5 * (u.h.1 + u.v.1))
    };
    let adders = AdderSelect {
        pricing: sc_synth::adders::Pricing {
            table: &table,
            unit,
            run: run(opts.multi_output),
        },
        truth: crate::synth::adder_truth::Truth::new(libs0, &lib, &opts, &tk, &wk, None),
        timed: std::sync::atomic::AtomicU32::new(0),
    };
    // Without a live adder region the loop is the critical remap alone.
    let regions = &snap0.design.dp_regions;
    let mut adders_done = !(0..regions.len()).any(|r| {
        let id = sc_core::id::DpRegionId::new(r);
        regions.is_alive(id)
            && regions
                .record(id)
                .is_some_and(|rec| rec.kind == sc_db::ArithKind::Add)
    });
    let mut round = 0u32;
    let stop: &str;
    loop {
        if round >= rounds {
            stop = "limit";
            break;
        }
        round += 1;
        let select_round = !adders_done;
        adders_done = true;
        let rw: &dyn sc_synth::rewrite::RegionGenerator = if select_round {
            &adders
        } else {
            &critical
        };
        let _phase = ctx.env.live.phase("remap");
        ctx.env
            .live
            .progress(u64::from(round), u64::from(rounds) + 1);
        let snap = ctx.db.snapshot();
        let mut t = ctx.db.begin();
        let planned = rewrite_round(
            &ctx.env,
            &mut prov,
            &mut st,
            &snap,
            &mut t,
            &lib,
            rw,
            &opts,
            bound,
            checks.as_ref(),
            &ScopedHooks,
        );
        let planned = match planned {
            Ok(p) => p,
            Err(diags) => {
                drop(t);
                return Err(fail(ctx, diags, "remapping the critical region"));
            }
        };
        // A round whose regions all have the cells their cover gives still sizes them.
        let (rep, spliced) = match planned {
            // An adder selection that rebuilds nothing gives its round to the critical remap.
            Planned::Noop(_, rep) if select_round => {
                drop(t);
                out.adders.left = rep.left.clone();
                out.adders.timed = adders.timed.load(std::sync::atomic::Ordering::Relaxed);
                round -= 1;
                continue;
            }
            Planned::Noop(NoopWhy::Unchanged, rep) => (rep, false),
            Planned::Noop(why, rep) => {
                drop(t);
                emit_notes(&mut ctx.env, &rep, &mut noted_epsilon);
                // A region whose cover reads a constant is left as it is. When that stops the
                // round, the regions are cut four times smaller and the round is planned again
                // (no commit), so only the parts that read a constant are left: at most
                // log4 of `map.region_cost` retries, and the smaller bound stays for the rest.
                if matches!(why, NoopWhy::NoRegion) && rep.constant_left > 0 && bound > 1 {
                    bound = (bound / 4).max(1);
                    round -= 1;
                    continue;
                }
                let what = match why {
                    NoopWhy::NoGate(n) => format!("no gate is in the scope ({n} gates)"),
                    NoopWhy::NoRegion => format!(
                        "none of {} regions was remapped: {} could not be read, {} need a buffer the libraries lack, {} read a constant net of the timer or have a cover that reads a constant ({} of them the cover)",
                        rep.found,
                        rep.unreadable,
                        rep.no_buffer,
                        rep.constant_left,
                        rep.constant_cover
                    ),
                    NoopWhy::Unchanged => String::new(),
                };
                out.rounds.push(no_edit_round(&rep, cur));
                ctx.env.emit(Diagnostic::new(
                    REMAP_NO_GATE,
                    format!("round {round} of the remap made no edit: {what}; the rounds end"),
                ));
                round -= 1;
                stop = "no_gate";
                break;
            }
            Planned::Spliced(rep) => (rep, true),
        };
        emit_notes(&mut ctx.env, &rep, &mut noted_epsilon);
        let created: Vec<InstId> = rep.created_ids.iter().map(|x| x.1).collect();
        let after_two = (cur.two_output_cells + u64::from(rep.multi_after))
            .saturating_sub(u64::from(rep.multi_before));
        // The remap alone is the first commit of the round: its figures are read before the
        // sizing. A round with nothing spliced has the figures of the start of the round.
        let mut round_commits = 0u32;
        // The notes of the commits of a round are emitted when the round is kept.
        let mut round_notes: Vec<Diagnostic> = Vec::new();
        let (remap_f, splice_delta) = if spliced {
            let delta = area_delta(&snap.design, t.design(), &rep);
            let change = t.commit("opt.remap_timing remap");
            *commits += 1;
            round_commits += 1;
            round_notes.extend(change.notes);
            let sync_phase = ctx.env.live.phase("sync");
            prov.sync(&ctx.db, &ctx.env.job)?;
            let f0 = prov.figures()?;
            drop(sync_phase);
            (Some(f0), delta)
        } else {
            drop(t);
            (None, 0.0)
        };
        let after_remap = match remap_f {
            Some(f0) => RemapFigures {
                wns_ps: f0.wns_ps,
                tns_ps: f0.tns_ps,
                area_um2: cur.area_um2 + splice_delta,
                two_output_cells: after_two,
            },
            None => cur,
        };
        // Size what the round touched: the second commit of the round.
        let size_phase = ctx.env.live.phase("size");
        let mut t = ctx.db.begin();
        // The cells of the regions left as they are and the drivers of the leaf nets only grow.
        let mut grow_only: Vec<InstId> = rep.unchanged_ids.clone();
        grow_only.extend(drivers_of(t.design(), st.view(), &rep.leaf_nets, &|i| {
            st.is_gate(i)
        }));
        grow_only.retain(|&i| {
            let free = !marks.inst(i);
            if !free {
                blocked.add(sc_opt::Object::Inst(i), sc_opt::Fix::Resize);
            }
            free
        });
        let resized = {
            let pl = |n| prov.port_load_ff(n);
            let rv = RoundView {
                nets: st.view(),
                port_load: &pl,
            };
            match size_by_gain(&mut t, &rv, &sizes, &created, &grow_only, tk.gain_target) {
                Ok(s) => s,
                Err(e) => {
                    drop(t);
                    if spliced {
                        st.pop_commit();
                    }
                    return Err(e);
                }
            }
        };
        drop(size_phase);
        let f = if resized.resized > 0 {
            let change = t.commit("opt.remap_timing size");
            *commits += 1;
            round_commits += 1;
            round_notes.extend(change.notes);
            let sync_phase = ctx.env.live.phase("sync");
            prov.sync(&ctx.db, &ctx.env.job)?;
            let f1 = prov.figures()?;
            drop(sync_phase);
            f1
        } else if let Some(f0) = remap_f {
            // Nothing to size: the figures after the remap are those of the round.
            drop(t);
            f0
        } else {
            drop(t);
            out.rounds.push(no_edit_round(&rep, cur));
            ctx.env.emit(Diagnostic::new(
                REMAP_NO_GATE,
                format!(
                    "round {round} of the remap made no edit: every one of {} regions has the cells its cover gives and no cell needs another size; the rounds end",
                    rep.unchanged
                ),
            ));
            round -= 1;
            stop = "no_gate";
            break;
        };
        let mut after = RemapFigures {
            wns_ps: f.wns_ps,
            tns_ps: f.tns_ps,
            area_um2: cur.area_um2 + splice_delta + resized.area_delta_um2,
            two_output_cells: after_two,
        };
        let kept = match (Some(wns_fs), f.wns_fixed) {
            (Some(b), Some(a)) => round_kept(b, a),
            _ => false,
        };
        if select_round {
            out.adders = AdderSelectOut {
                chosen: rep.chosen.clone(),
                left: rep.left.clone(),
                kept,
                timed: adders.timed.load(std::sync::atomic::Ordering::Relaxed),
            };
        }
        // The round is judged on its figures after the sizing, once. A kept round then gives
        // back the area that the sizing spent where there is slack.
        let mut f_wns = f.wns_fixed;
        let mut recovery = Recovery::default();
        if kept {
            st.keep();
            for n in round_notes {
                ctx.env.emit(n);
            }
            let mut cands = created.clone();
            cands.extend(resized.changed.iter().copied());
            // A cell that only grew has the master it had before the round as its floor.
            let made_now: BTreeSet<InstId> = created.iter().copied().collect();
            let floors: BTreeMap<InstId, LibCellId> = resized
                .changed
                .iter()
                .filter(|i| !made_now.contains(i))
                .filter_map(|&i| match *snap.design.insts.master.get(i.raw()) {
                    MasterRef::LibCell(c) => Some((i, c)),
                    MasterRef::Module(_) => None,
                })
                .collect();
            let input = RecoverIn {
                sizes: &sizes,
                floors: &floors,
                gain_target: tk.gain_target,
                base: f,
            };
            recovery = recover_area(ctx, &mut prov, &st, &cands, &input, commits, &mut blocked)?;
            if recovery.cells > 0 {
                after.area_um2 += recovery.area_delta_um2;
                after.wns_ps = recovery.figures.wns_ps;
                after.tns_ps = recovery.figures.tns_ps;
                f_wns = recovery.figures.wns_fixed;
            }
        }
        let moves = [
            f64::from(rep.regions),
            f64::from(rep.replaced),
            f64::from(rep.created),
            f64::from(resized.resized),
            f64::from(rep.multi_output_replaced()),
        ];
        out.rounds.push(RemapRound {
            regions: rep.regions,
            replaced: rep.replaced,
            created: rep.created,
            resized: resized.resized,
            recovered: recovery.cells,
            recovered_area_um2: recovery.area_delta_um2,
            unchanged: rep.unchanged,
            constant_left: rep.constant_left,
            constant_cover: rep.constant_cover,
            found: rep.found,
            unreadable: rep.unreadable,
            no_buffer: rep.no_buffer,
            skipped_larger: rep.skipped_larger,
            multi_output_replaced: rep.multi_output_replaced(),
            kept,
            after_remap,
            after,
        });
        rows.put(ctx, round, if kept { 1.0 } else { 0.0 }, &after, moves);
        if kept {
            out.kept_rounds += 1;
            wns_fs = f_wns.unwrap_or(wns_fs);
            base_figs = if recovery.cells > 0 {
                recovery.figures
            } else {
                f
            };
            cur = after;
            for (_, i) in &rep.deleted_ids {
                made.remove(i);
            }
            made.extend(created);
            if START_RULE.done(wns_fs) {
                stop = "met";
                break;
            }
            continue;
        }
        // Not better: take the round back and end the rounds.
        undo_round(ctx, &mut st, &mut prov, commits, spliced, round_commits)?;
        out.undone_rounds += 1;
        ctx.env.emit(Diagnostic::new(
            REMAP_NO_GAIN,
            format!(
                "round {round} of the remap was undone: worst slack {} -> {} ps",
                show_ps(cur.wns_ps),
                show_ps(after.wns_ps)
            ),
        ));
        stop = "no_gain";
        break;
    }
    if stop == "limit" && out.kept_rounds > 0 {
        ctx.env.emit(Diagnostic::new(
            REMAP_ROUND_LIMIT,
            format!(
                "the remap stopped at `opt.remap_timing.rounds` = {rounds} with the worst slack {} ps, still improving",
                show_ps(cur.wns_ps)
            ),
        ));
    }
    // The area remap of the cells the kept rounds made.
    if rk.area_remap && out.kept_rounds > 0 {
        let now = ctx.db.snapshot();
        let alive: BTreeSet<InstId> = made
            .iter()
            .copied()
            .filter(|&i| now.design.insts.is_alive(i))
            .collect();
        let area = RemapGenerator::area(
            run(opts.multi_output),
            select,
            Some(&alive),
            opts.multi_output,
            true,
        );
        let _phase = ctx.env.live.phase("remap");
        let snap = ctx.db.snapshot();
        let mut t = ctx.db.begin();
        let planned = rewrite_round(
            &ctx.env,
            &mut prov,
            &mut st,
            &snap,
            &mut t,
            &lib,
            &area,
            &opts,
            bound,
            checks.as_ref(),
            &ScopedHooks,
        );
        match planned {
            Err(diags) => {
                drop(t);
                return Err(fail(ctx, diags, "the area remap"));
            }
            Ok(Planned::Noop(_, rep)) => {
                drop(t);
                emit_notes(&mut ctx.env, &rep, &mut noted_epsilon);
                if rep.skipped_larger > 0 {
                    out.area_remap = Some(AreaRemapOut {
                        regions: rep.regions,
                        regions_kept: 0,
                        regions_skipped: rep.skipped_larger,
                        replaced: 0,
                        created: 0,
                        kept: false,
                        area_delta_um2: 0.0,
                    });
                }
            }
            Ok(Planned::Spliced(rep)) => {
                emit_notes(&mut ctx.env, &rep, &mut noted_epsilon);
                let delta = area_delta(&snap.design, t.design(), &rep);
                let change = t.commit("opt.remap_timing");
                *commits += 1;
                let commit_notes = change.notes;
                prov.sync(&ctx.db, &ctx.env.job)?;
                let f = prov.figures()?;
                let after_area = cur.area_um2 + delta;
                let kept = area_kept(&f, &base_figs, area_fp(cur.area_um2), area_fp(after_area));
                let after = RemapFigures {
                    wns_ps: f.wns_ps,
                    tns_ps: f.tns_ps,
                    area_um2: after_area,
                    two_output_cells: (cur.two_output_cells + u64::from(rep.multi_after))
                        .saturating_sub(u64::from(rep.multi_before)),
                };
                let moves = [
                    f64::from(rep.regions),
                    f64::from(rep.replaced),
                    f64::from(rep.created),
                    0.0,
                    0.0,
                ];
                rows.put(ctx, round + 1, if kept { 1.0 } else { 0.0 }, &after, moves);
                out.area_remap = Some(AreaRemapOut {
                    regions: rep.regions,
                    regions_kept: rep.spliced,
                    regions_skipped: rep.skipped_larger,
                    replaced: rep.replaced,
                    created: rep.created,
                    kept,
                    area_delta_um2: delta,
                });
                if kept {
                    cur = after;
                    st.keep();
                    for n in commit_notes {
                        ctx.env.emit(n);
                    }
                } else {
                    undo_round(ctx, &mut st, &mut prov, commits, true, 1)?;
                    ctx.env.emit(Diagnostic::new(
                        REMAP_AREA_UNDONE,
                        format!(
                            "the area remap was undone: worst slack {} -> {} ps, area {:.3} -> {:.3} um2",
                            show_ps(cur.wns_ps),
                            show_ps(after.wns_ps),
                            cur.area_um2,
                            after_area
                        ),
                    ));
                }
            }
        }
    }
    out.end = cur;
    {
        let end = ctx.db.snapshot();
        for d in blocked.diagnostics("opt.remap_timing", &end.design, &end.design) {
            ctx.env.emit(d);
        }
    }
    stop.clone_into(&mut out.stop);
    out.table_rebuilds = prov.table_rebuilds();
    out.timer_rebuilds = prov
        .timer_rebuilds()
        .into_iter()
        .map(|(k, v)| (k.to_owned(), v))
        .collect();
    rows.finish(ctx, stop, &cur);
    Ok(out)
}

/// Emits the notes of a round, the note about the epsilon (`SYN0461`, `SYN0465`) once.
fn emit_notes(env: &mut sc_kernel::Env, rep: &ScopeReport, noted_epsilon: &mut bool) {
    for n in &rep.notes {
        let epsilon = matches!(n.code().as_str(), "SYN0461" | "SYN0465");
        if epsilon && *noted_epsilon {
            continue;
        }
        *noted_epsilon |= epsilon;
        env.emit(n.clone());
    }
}

/// What the area recovery after a kept round did.
#[derive(Default)]
struct Recovery {
    /// The cells made smaller.
    cells: u32,
    /// The change of the cell area, in um^2.
    area_delta_um2: f64,
    /// The figures after the last pass that was kept.
    figures: StepFigures,
}

/// What the area recovery reads besides the design and the timer.
struct RecoverIn<'a> {
    sizes: &'a Sizes,
    /// For a cell that only grew (a leaf driver, a cell of a region left as it is), the master it
    /// had before the round: its lower bound.
    floors: &'a BTreeMap<InstId, LibCellId>,
    /// `timing.gain_target`: a driver whose net is in the tree regime of the step model (a load
    /// above it times the input capacitance of the largest cell of its family) does not shrink.
    gain_target: f64,
    /// The figures after the round: a pass is kept only when none of them gets worse.
    base: StepFigures,
}

/// Whether the figures `now` are no worse than `base`: the worst slack at or above the smaller
/// of the base and zero (a met design may spend its slack), the total negative slack not more
/// negative, the number of violating endpoints not larger.
fn no_worse(now: &StepFigures, base: &StepFigures) -> bool {
    let wns_ok = match (now.wns_fixed, base.wns_fixed) {
        (Some(n), Some(b)) => n >= b.min(0),
        (None, _) => false,
        (Some(_), None) => true,
    };
    wns_ok && now.tns_fixed >= base.tns_fixed && now.violators <= base.violators
}

/// Whether the drive `to` is below `floor`, the master a cell that only grows had before the
/// round (none for a cell the round made): smaller by area.
fn below_floor(libs: &sc_db::LibSet, floor: Option<LibCellId>, to: LibCellId) -> bool {
    floor.is_some_and(|f| {
        let area = |c: LibCellId| libs.master(c).area_um2.unwrap_or(0.0);
        area(to) < area(f) - 1e-9
    })
}

/// Area recovery under the required times (Chen and Chu 2004), after the sizing of a kept
/// round: the cells `cands` (the cells the round made and the cells its sizing changed), in
/// topological order, each take the next smaller drive of their family when
/// - the drive is not below the master the cell had before the round, for a cell that only grows
///   (a leaf driver, a cell of a region left as it is);
/// - its output nets are not in the tree regime of the step model ([`in_tree_regime`]: a load
///   above `timing.gain_target` times the input capacitance of the largest cell of its family,
///   which the timer prices as an ideal tree with no area); and
/// - the cone of the move keeps every endpoint it reaches met, or no worse than it is
///   ([`NetlistTiming::downsize_fits`], which counts the losses of the moves of the pass).
///
/// The moves of a pass are one transaction and one sync. The pass is kept only when none of the
/// worst slack, the total negative slack and the number of violating endpoints is worse than
/// after the last kept pass ([`no_worse`]); else it is undone (without its notes) and the
/// recovery ends. The passes end when one takes no cell.
///
/// Serial: `Timer::evaluate` takes `&mut Timer`, so one timer judges one move at a time, and the
/// acceptance of a move depends on the budget of the moves accepted before it. The work of a
/// pass is the candidates times the cone of a move (at most `CONE_LIMIT` vertices each) and one
/// sync of the edit; the passes are at most the number of drives of a family.
///
/// # Errors
/// The errors of the timer and the transaction.
fn recover_area(
    ctx: &mut Ctx,
    prov: &mut NetlistTiming,
    st: &EngineState,
    cands: &[InstId],
    input: &RecoverIn<'_>,
    commits: &mut u32,
    blocked: &mut sc_opt::Blocked,
) -> Result<Recovery, Diagnostic> {
    let _phase = ctx.env.live.phase("recover");
    let mut out = Recovery::default();
    let marks = prov.dont_touch();
    let mut base = input.base;
    loop {
        let snap = ctx.db.snapshot();
        let d = &snap.design;
        let Some(libs) = d.libs.as_deref() else {
            break;
        };
        // One placement view for the pass: the committed design as it is now.
        let place = sc_db::DesignPlacement::of(ctx.db.id(), &snap);
        let area = |c: LibCellId| libs.master(c).area_um2.unwrap_or(0.0);
        let mut budget = SlackBudget::default();
        let mut picks: Vec<(InstId, LibCellId)> = Vec::new();
        let mut saved = 0.0;
        for i in topo_order(d, cands) {
            if !d.insts.is_alive(i) {
                continue;
            }
            let MasterRef::LibCell(cur) = *d.insts.master.get(i.raw()) else {
                continue;
            };
            if marks.inst(i) {
                blocked.add(sc_opt::Object::Inst(i), sc_opt::Fix::Resize);
                continue;
            }
            let Some(to) = input.sizes.smaller(cur).next() else {
                continue;
            };
            if below_floor(libs, input.floors.get(&i).copied(), to) {
                continue;
            }
            let tree = {
                let pl = |n| prov.port_load_ff(n);
                let unit = |c| prov.tree_unit_ff(c);
                let rv = RoundView {
                    nets: st.view(),
                    port_load: &pl,
                };
                in_tree_regime(d, &rv, &unit, i, input.gain_target)?
            };
            if !tree && prov.downsize_fits(&place, i, to, &mut budget, &ctx.env.job)? {
                saved += area(to) - area(cur);
                picks.push((i, to));
            }
        }
        if picks.is_empty() {
            break;
        }
        let mut t = ctx.db.begin();
        for &(i, to) in &picks {
            if let Err(e) = t.set_master(i, MasterRef::LibCell(to)) {
                drop(t);
                return Err(Diagnostic::from(e));
            }
        }
        let change = t.commit("opt.remap_timing recover");
        *commits += 1;
        prov.sync(&ctx.db, &ctx.env.job)?;
        let f = prov.figures()?;
        if !no_worse(&f, &base) {
            undo_commit(
                ctx,
                prov,
                commits,
                1,
                &REMAP_RECOVER_UNDO_FAILED,
                "a pass of the area recovery",
            )?;
            break;
        }
        for n in change.notes {
            ctx.env.emit(n);
        }
        out.cells += u32::try_from(picks.len()).unwrap_or(u32::MAX);
        out.area_delta_um2 += saved;
        out.figures = f;
        base = f;
    }
    Ok(out)
}

/// Takes the newest `n` commits back (the database, then one sync of the provider); `code` is
/// the error when the database cannot undo one and `what` names them.
fn undo_commit(
    ctx: &mut Ctx,
    prov: &mut NetlistTiming,
    commits: &mut u32,
    n: u32,
    code: &Code,
    what: &str,
) -> Result<(), Diagnostic> {
    for _ in 0..n {
        ctx.db.undo().map_err(|e| {
            Diagnostic::new(code.clone(), format!("{what} could not be taken back: {e}"))
        })?;
        *commits -= 1;
    }
    ctx.db.discard_redo();
    prov.sync(&ctx.db, &ctx.env.job)
}

/// Takes the newest commit back: the database, the state of the rounds and the provider.
fn undo_round(
    ctx: &mut Ctx,
    st: &mut EngineState,
    prov: &mut NetlistTiming,
    commits: &mut u32,
    spliced: bool,
    n: u32,
) -> Result<(), Diagnostic> {
    undo_commit(ctx, prov, commits, n, &REMAP_UNDO_FAILED, "a remap round")?;
    if spliced {
        st.pop_commit();
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_round_is_kept_only_when_the_worst_slack_is_strictly_better() {
        assert!(round_kept(-300_000, -250_000));
        assert!(!round_kept(-300_000, -300_000));
        assert!(!round_kept(-300_000, -300_001));
    }

    #[test]
    fn the_area_remap_is_kept_only_with_no_worse_figures_and_less_area() {
        let neg = |w: i64| figures(Some(w), w.min(0), u64::from(w < 0));
        assert!(area_kept(&neg(-100_000), &neg(-100_000), 1000, 990));
        assert!(!area_kept(&neg(-100_001), &neg(-100_000), 1000, 900));
        // A met design keeps the area remap while it stays met, and not when it is not.
        assert!(area_kept(&neg(1_000), &neg(500_000), 1000, 900));
        assert!(area_kept(&neg(0), &neg(500_000), 1000, 900));
        assert!(!area_kept(&neg(-1), &neg(500_000), 1000, 900));
        assert!(!area_kept(&neg(-90_000), &neg(-100_000), 1000, 1000));
        // The worst path is elsewhere and unchanged, but an endpoint that was met goes
        // negative: the total negative slack and the violators grow, so it is undone.
        let before = figures(Some(-50_000), -50_000, 1);
        let pushed = figures(Some(-50_000), -80_000, 2);
        assert!(!area_kept(&pushed, &before, 1000, 900));
        assert!(area_kept(&before, &before, 1000, 900));
    }

    /// The floor of a cell that only grew: no drive below the master it had, by area.
    #[test]
    fn a_cell_that_only_grew_is_not_taken_below_the_master_it_had() {
        let libs = crate::synth::rewrite::tests::sky130();
        let cell = |n: &str| libs.cell(&format!("sky130_fd_sc_hd__{n}")).unwrap();
        let floor = Some(cell("nand2_2"));
        assert!(below_floor(libs, floor, cell("nand2_1")));
        assert!(!below_floor(libs, floor, cell("nand2_2")));
        assert!(!below_floor(libs, floor, cell("nand2_4")));
        // A cell the round made has no floor.
        assert!(!below_floor(libs, None, cell("nand2_1")));
    }

    fn figures(wns: Option<i64>, tns: i64, violators: u64) -> StepFigures {
        StepFigures {
            wns_fixed: wns,
            tns_fixed: tns,
            wns_ps: None,
            tns_ps: 0.0,
            violators,
        }
    }

    #[test]
    fn a_recovery_pass_is_kept_only_when_no_figure_gets_worse() {
        let base = figures(Some(-100), -500, 4);
        assert!(no_worse(&base, &base));
        assert!(no_worse(&figures(Some(-100), -400, 3), &base));
        // Each figure alone refuses it.
        assert!(!no_worse(&figures(Some(-101), -500, 4), &base));
        assert!(!no_worse(&figures(Some(-100), -501, 4), &base));
        assert!(!no_worse(&figures(Some(-100), -500, 5), &base));
        assert!(!no_worse(&figures(None, -500, 4), &base));
        // A met design may spend its slack while it stays met, and no further.
        let met = figures(Some(900), 0, 0);
        assert!(no_worse(&figures(Some(0), 0, 0), &met));
        assert!(!no_worse(&figures(Some(-1), 0, 0), &met));
        // Not worse by the worst slack, worse by the number of violators.
        assert!(!no_worse(&figures(Some(900), 0, 1), &met));
    }

    #[test]
    fn a_cell_that_only_grows_keeps_the_master_it_had_as_its_floor() {
        let libs = crate::synth::rewrite::tests::sky130();
        let cell = |n: &str| libs.cell(&format!("sky130_fd_sc_hd__{n}")).unwrap();
        // It had a `nand2_2`: `nand2_1` is below the floor, `nand2_2` and larger are not; a cell
        // the round made has none.
        let floor = Some(cell("nand2_2"));
        assert!(below_floor(libs, floor, cell("nand2_1")));
        assert!(!below_floor(libs, floor, cell("nand2_2")));
        assert!(!below_floor(libs, floor, cell("nand2_4")));
        assert!(!below_floor(libs, None, cell("nand2_1")));
    }

    #[test]
    fn the_start_rule_decides_a_met_start() {
        assert!(START_RULE.done(5_000));
        assert!(START_RULE.done(0));
        assert!(!START_RULE.done(-1));
    }
}
