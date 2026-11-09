//! `opt.repair_timing`: setup repair on the committed placement, first mode: resize rounds with
//! whole-round undo.
//!
//! A round reads the setup-violating endpoints (slack below `opt.repair_timing.setup_margin`),
//! worst first, takes those within `opt.repair_timing.window` of the worst slack (the worst-slack
//! phase) or all of them (the total phase), walks the worst path of each in parallel on the read
//! view of the timer (`TimingReady`), reads the stages of the paths in parallel (one unit per
//! stage, `timing_stage.rs`), takes the candidates of `sc_opt::setup` (resize only: no buffer
//! list is given to the generator) and keeps the best candidate of a stage and at most
//! `opt.repair_timing.moves_per_path` of a path. A stage on several paths belongs to the worst
//! of them. `sc_kernel::commit_round` keeps the lowest key (endpoint slack, endpoint, position
//! on the path) of each conflict on the driver instance and the nets of its flat net; a resize
//! also reads the nets of its input pins, which `drop_read_conflicts` holds against the nets an
//! earlier winner owns. The winners are one transaction (`sc_opt::apply`, `verify`), the timer
//! syncs once, and the round is kept only when the setup figures are strictly better and the hold
//! figures are not worse; otherwise the transaction is undone with `Db::undo`.
//!
//! Serial parts: reading the endpoint list (follows the violators), the stage dedupe (follows
//! the stages of the round), `commit_round` and the edit (follow the moves of the round), the
//! timer sync (follows the edit). The command builds one hierarchy index and one timer. The index
//! of the SDC limits (`DrcIndex`) is made once per round (twice with the driver inputs) and
//! costs the pins that have an SDC limit, never the nets of the design (metric
//! `opt.repair_timing.limit_pins`). Peak memory beyond those: the paths of the round and, per
//! thread, the stage being read.
//!
//! Output is identical at any thread count: paths, stages and candidates are made into slots in
//! input order and everything after is serial and keyed.

use std::collections::BTreeSet;

use sc_api::command::{Command, CommandKind, CommandMeta, Example, Registry as _, Stability};
use sc_api::diag::Diagnostic;
use sc_api::fact::Fact;
use sc_api::knob::Knobs as _;
use sc_buffer::Sizes;
use sc_core::id::{Epoch, InstId};
use sc_db::{DesignPlacement, InstOrigin, Snapshot};
use sc_kernel::{CommitKey, Ctx, commit_round, try_map};
use sc_opt::codes::{
    PLACEMENT_LOST, ROUND_HOLD_WORSE, ROUND_NO_GAIN, TIMING_NO_MOVE, TIMING_PATIENCE,
    TIMING_ROUND_LIMIT, TIMING_UNDO,
};
use sc_opt::setup::{Candidate, Class, Dir, Dirs, Env, Move, candidates, rank};
use sc_opt::{
    HierDelta, Names, OptBufferKnobs, OptKnobs, OptRepairTimingKnobs, ResizePlan, apply, verify,
};
use sc_synth::DontUse;
use sc_timing::path::TNS_SCALE;
use sc_timing::stage::StageWire;
use sc_timing::types::El;
use sc_timing::{HfnKnobs, TimingKnobs, TimingReady, WireKnobs};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::buffer::undo_commits;
use super::drc_view::{TimerCfg, Timers};
use super::place_changed::{ChangedPlaced, place_changed};
use super::repair::HierState;
use super::timing_stage::{Read, Reader, StageCells, pins};
use crate::builtin::fail;
use crate::registry::Registry;

pub(super) fn add(reg: &mut Registry) {
    reg.add(Box::new(RepairTimingCmd));
}

/// The parameters of `opt.repair_timing`. The knobs `opt`, `opt.buffer`, `opt.repair_timing`
/// and `timing` steer it.
#[derive(Debug, Default, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct RepairTimingParams {
    /// Put the cells the command resized on the nearest free sites at the end and move no other
    /// cell (note `OPT0044`). If the setup figures after this placement are worse than at the
    /// start of the command, the command takes back all its commits (`OPT0051`). Not given or
    /// false: resized cells stay where they are, for a later `place.legalize`.
    #[serde(default)]
    pub legalize_changed: bool,
}

/// The setup and hold figures of the design.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, JsonSchema)]
pub struct Figures {
    /// The worst setup slack in ps, `null` without a timed endpoint.
    pub setup_wns_ps: Option<f64>,
    /// The total setup slack below `opt.repair_timing.setup_margin` in ps.
    pub setup_tns_ps: f64,
    /// The setup endpoints below the margin.
    pub violating: u64,
    /// The worst hold slack in ps.
    pub hold_wns_ps: Option<f64>,
    /// The total negative hold slack in ps.
    pub hold_tns_ps: f64,
}

/// The same in fixed point, the figures two states compare by.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Fp {
    wns: Option<i64>,
    tns: i64,
    violating: u64,
    hold_wns: Option<i64>,
    hold_tns: i64,
}

impl Fp {
    fn out(self) -> Figures {
        let ps = |v: i64| TNS_SCALE.to_f64(v);
        Figures {
            setup_wns_ps: self.wns.map(ps),
            setup_tns_ps: ps(self.tns),
            violating: self.violating,
            hold_wns_ps: self.hold_wns.map(ps),
            hold_tns_ps: ps(self.hold_tns),
        }
    }
}

/// The two phases of the command.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Phase {
    /// The endpoints within the window of the worst slack; better is the worst slack, then the
    /// total.
    Wns,
    /// All violating endpoints; better is the total, then the worst slack.
    Tns,
}

impl Phase {
    fn name(self) -> &'static str {
        match self {
            Phase::Wns => "wns",
            Phase::Tns => "tns",
        }
    }
}

/// Whether `new` is strictly better than `old` in the order of the phase.
fn better(phase: Phase, new: &Fp, old: &Fp) -> bool {
    let w = |f: &Fp| f.wns.unwrap_or(i64::MAX);
    match phase {
        Phase::Wns => (w(new), new.tns) > (w(old), old.tns),
        Phase::Tns => (new.tns, w(new)) > (old.tns, w(old)),
    }
}

/// Whether the figure of the phase alone is strictly better.
fn gained(phase: Phase, new: &Fp, old: &Fp) -> bool {
    match phase {
        Phase::Wns => new.wns.unwrap_or(i64::MAX) > old.wns.unwrap_or(i64::MAX),
        Phase::Tns => new.tns > old.tns,
    }
}

/// Whether the hold figures are not worse. The worst slack counts below zero only (a hold slack
/// that stays positive is not a violation, the rule of the recovery's slack floor), the total
/// negative slack counts as it is.
fn hold_ok(new: &Fp, old: &Fp) -> bool {
    let w = |f: &Fp| f.hold_wns.unwrap_or(i64::MAX).min(0);
    w(new) >= w(old) && new.hold_tns >= old.hold_tns
}

/// What one round did.
#[derive(Debug, Serialize, JsonSchema)]
pub struct RoundOut {
    /// `wns` or `tns`.
    pub phase: String,
    /// The endpoints the round worked on.
    pub endpoints: u64,
    /// The stages read (a stage on several paths once).
    pub stages: u64,
    /// The stages with a candidate.
    pub candidates: u64,
    /// The moves committed.
    pub moves: u64,
    /// Whether the round was kept.
    pub kept: bool,
    /// The figures at the start of the round.
    pub before: Figures,
    /// The figures after the moves (before an undo).
    pub after: Figures,
}

/// Why the command stopped.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Stop {
    /// No endpoint is below the margin.
    Clean,
    /// A round was undone in the total phase, or no move was left there.
    NoGain,
    /// The total phase kept `patience` rounds without gain.
    Patience,
    /// `opt.repair_timing.rounds`.
    RoundLimit,
}

/// The stages left out of the candidates.
#[derive(Debug, Default, Serialize, JsonSchema)]
pub struct LeftOut {
    /// Stages on the clock network or on ideal or constant nets.
    pub clock: u64,
    /// Stages driven by a sequential cell.
    pub sequential: u64,
    /// Stages driven by a fixed cell.
    pub fixed: u64,
    /// Stages the timer could not describe.
    pub shape: u64,
}

/// The output of `opt.repair_timing`.
#[derive(Debug, Serialize, JsonSchema)]
pub struct RepairTimingOut {
    /// The figures at the start.
    pub start: Figures,
    /// The figures at the end (after the placement of the changed cells, if asked for).
    pub end: Figures,
    /// The figures after the placement of the changed cells.
    pub after_placement: Option<Figures>,
    /// The rounds.
    pub rounds: Vec<RoundOut>,
    /// The rounds kept.
    pub kept_rounds: u64,
    /// The rounds undone.
    pub undone_rounds: u64,
    /// The cells resized to a larger cell.
    pub upsized: u64,
    /// The cells resized to a smaller cell.
    pub downsized: u64,
    /// The cell area change of the kept moves in um^2.
    pub area_delta_um2: f64,
    /// Why the command stopped.
    pub stop: Stop,
    /// The stages left out, over the rounds.
    pub left_out: LeftOut,
    /// Whether the commits were taken back after the placement of the changed cells.
    pub undone: bool,
    /// The placement of the changed cells.
    pub legalized: Option<ChangedPlaced>,
}

struct RepairTimingCmd;

impl Command<Ctx> for RepairTimingCmd {
    type Params = RepairTimingParams;
    type Output = RepairTimingOut;

    fn meta(&self) -> CommandMeta {
        CommandMeta::new(
            "opt.repair_timing",
            "Repair setup violations on the placement by resizing cells on the worst paths",
            CommandKind::Mutation,
            Stability::Experimental,
            &[
                "opt",
                "opt.buffer",
                "opt.repair_timing",
                "synth",
                "map",
                "timing",
                "wire",
                "kernel.backend.sta",
            ],
            &[],
        )
        .with_description(
            "Setup repair on the committed placement, first mode: resize rounds. It needs a placed, uniquified design and constraints. The timer reads the knobs `timing.*` and `wire.*` as they are set, so its worst slack is the one `timing.report` gives; `timing.wire = steiner` gives the stages their wire.\n\n\
            A round takes the endpoints with a setup slack below `opt.repair_timing.setup_margin` (0 is no margin), worst first. In the worst-slack phase it works on those within `opt.repair_timing.window` ps of the worst slack, in the total phase on all of them. For each endpoint the worst path is walked in parallel, and for each stage of it (a driver pin and its net) the candidates are the cells of the same family, larger and smaller, that the stage estimate shows to gain on the path, counting the change of the stage in front of it from the new input capacitance, and that keep the stage within `opt.buffer.limit_share` of the design-rule limits. A stage on several paths belongs to the worst of them. The best candidate of each stage by gain per added area is kept, at most `opt.repair_timing.moves_per_path` per path. Moves on the same driver or net are decided by the worst endpoint slack (`sc_kernel::commit_round`), and the winners are one transaction after the independent check of the edit (`OPT0004`). The result is the same at any thread count.\n\n\
            The timer is brought up to date once for the round and the round is kept only when the setup figures are strictly better: in the worst-slack phase the worst slack, then the total negative slack, in the total phase the other way round, both in fixed point; and the hold figures (worst slack and total negative slack) are not worse. Otherwise the transaction is undone and the phase ends (`OPT0047`, `OPT0048`): the same round would be made again. The worst-slack phase goes on to the total phase; the total phase ends the command. A phase also ends after `opt.repair_timing.patience` kept rounds in a row that do not improve its figure (`OPT0050`) or when no stage has a candidate (`OPT0049`), and the command at `opt.repair_timing.rounds` (`OPT0046`). An instance changes its size in one direction only in a command.\n\n\
            It never changes a cell of the clock network or a cell on a net of an ideal or constant network, a sequential cell, a fixed cell or a port. With `legalize_changed` the cells it resized go to the nearest free sites, no other cell moves, the design is timed again, and if its setup worst slack or total negative slack is worse than before this placement, all commits are taken back (`OPT0051`). The output has the figures at the start and the end and the rounds. A failed run leaves the design as it was.",
        )
        .with_examples(const { &[Example::flow(
            "Repair the setup slack of a small placed design",
            r#"[knobs]
"timing.wire" = "steiner"
"timing.hfn.threshold" = 2

[[step]]
path = "load"
command = "lib.load"
params = { corner = "tt", sclib = ["out/help/hd.sclib"] }

[[step]]
path = "netlist"
command = "io.read_verilog"
params = { files = ["crates/sc-io/testdata/verilog/sky130_flat.v"] }

[[step]]
path = "constraints"
command = "io.read_sdc"
params = { files = ["crates/sc-app/help/data/flat.sdc"] }

[[step]]
path = "floorplan"
command = "floorplan.init"
params = { utilisation = 0.5, aspect_ratio = 1.0, core_margin_um = 2.0, site = "unithd", io_layers_horizontal = ["met3"], io_layers_vertical = ["met2"] }

[[step]]
path = "global"
command = "place.global"
params = { init = "center" }

[[step]]
path = "repair"
command = "opt.repair_timing"
params = {}
"#,
        )] })
        .with_see_also(&["opt.repair_design", "place.legalize", "timing.report"])
        .with_diagnostics(&[
            "OPT0003", "OPT0004", "OPT0044", "OPT0046", "OPT0047", "OPT0048", "OPT0049", "OPT0050",
            "OPT0051", "OPT0052", "PLC0601", "PLC0602", "PLC0603", "PLC0604", "KRN0002",
            "KRN0003",
        ])
        .with_phases(&["repair"])
        .with_optional_phases(&[
            "timing", "paths", "stages", "resolve", "edit", "sync", "undo", "legalize",
        ])
        .with_progress(&[("repair", "rounds")])
        .with_cancellable(true)
        .with_undoable(true)
        .with_facts(
            &[Fact::Library, Fact::Netlist, Fact::Constraints, Fact::Placed],
            &[],
            &[Fact::Legal, Fact::Parasitics, Fact::GlobalRouted],
        )
    }

    fn run(&self, ctx: &mut Ctx, p: RepairTimingParams) -> Result<RepairTimingOut, Diagnostic> {
        let mut commits = 0_u32;
        match body(ctx, &p, &mut commits) {
            Ok(o) => Ok(o),
            Err(e) => Err(undo_commits(ctx, commits, e)),
        }
    }
}

/// The figures of the timer and the endpoints below the margin, worst first.
fn read_figures(tr: TimingReady<'_>, margin: f64) -> Result<(Fp, Vec<(usize, f64)>), Diagnostic> {
    let below = tr.endpoints_below(El::Late, margin);
    let (wns, kept_tns) = tr.wns_tns_fixed(El::Late)?;
    let tns = if margin == 0.0 {
        kept_tns
    } else {
        // The total below the margin: the kept total counts only the negative slacks.
        let mut sum = 0_i64;
        for &(_, s) in &below {
            let v = TNS_SCALE.to_fixed(s - margin).ok_or_else(|| {
                Diagnostic::new(
                    sc_timing::codes::INVARIANT,
                    format!("a slack of {s} ps does not fit the fixed-point sum"),
                )
            })?;
            sum = sum.checked_add(v).ok_or_else(|| {
                Diagnostic::new(
                    sc_timing::codes::INVARIANT,
                    "the total slack does not fit the fixed-point sum",
                )
            })?;
        }
        sum
    };
    let (hw, ht) = tr.wns_tns_fixed(El::Early)?;
    Ok((
        Fp {
            wns,
            tns,
            violating: below.len() as u64,
            hold_wns: hw,
            hold_tns: ht,
        },
        below,
    ))
}

/// The knobs and tables a round reads, fixed over the rounds.
struct RoundIn<'a> {
    window: f64,
    moves_per_path: usize,
    margin: f64,
    sizes: &'a Sizes,
    limit_share: f64,
    site_um2: f64,
    fallback: Option<f64>,
}

/// What changes from round to round.
#[derive(Clone, Copy)]
struct RoundState<'a> {
    phase: Phase,
    /// The endpoints below the margin, worst first.
    below: &'a [(usize, f64)],
    /// The directions of the sizes changed so far.
    dirs: &'a Dirs,
}

/// A move chosen for a stage, with its claims.
struct Prop {
    cand: Candidate,
    /// Held exclusively: the nets of the driver's flat net, then the instance.
    excl: Vec<u32>,
    /// The design nets of the flat net.
    own: Vec<u32>,
    /// The nets the move reads (input nets), not held.
    reads: Vec<u32>,
}

/// The result of the proposals of a round.
struct Proposed {
    moves: Vec<(ResizePlan, Dir, f64)>,
    endpoints: u64,
    stages: u64,
    with_candidate: u64,
    left: LeftOut,
    /// The pins with an SDC limit the index of the round visited.
    limit_pins: u64,
}

/// Keeps the winners, in key order, that do not read a net that an earlier one holds as its own
/// and do not hold one that an earlier one reads.
fn drop_read_conflicts(won: Vec<Prop>) -> Vec<Prop> {
    let mut owned: BTreeSet<u32> = BTreeSet::new();
    let mut read: BTreeSet<u32> = BTreeSet::new();
    let mut out = Vec::new();
    for p in won {
        if p.reads.iter().any(|n| owned.contains(n)) || p.own.iter().any(|n| read.contains(n)) {
            continue;
        }
        owned.extend(p.own.iter().copied());
        read.extend(p.reads.iter().copied());
        out.push(p);
    }
    out
}

/// The site area in um^2: the smallest core site of the library set, `None` without one.
fn site_um2(libs: &sc_db::LibSet) -> Option<f64> {
    let dbu = f64::from(libs.dbu_per_micron());
    libs.sites()
        .iter()
        .filter(|s| s.class == sc_db::library::SiteClass::Core)
        .map(|s| f64::from(s.size.x) * f64::from(s.size.y) / (dbu * dbu))
        .filter(|a| a.is_finite() && *a > 0.0)
        .min_by(f64::total_cmp)
}

/// The proposals of a round.
#[allow(clippy::too_many_lines, reason = "the steps of a proposal in order")]
fn propose(
    ctx: &mut Ctx,
    tr: TimingReady<'_>,
    snap: &Snapshot,
    at: &dyn sc_db::PlacementView,
    rd_in: &RoundState<'_>,
    inp: &RoundIn<'_>,
) -> Result<Proposed, Diagnostic> {
    let RoundState { phase, below, dirs } = *rd_in;
    let design = &snap.design;
    let Some(libs) = design.libs.as_deref() else {
        return Err(Diagnostic::new(
            sc_timing::codes::NO_LIBRARY,
            "the design has no library set",
        ));
    };
    let worst = below.first().map_or(0.0, |b| b.1);
    let sel: Vec<usize> = below
        .iter()
        .take_while(|&&(_, s)| phase == Phase::Tns || s <= worst + inp.window)
        .map(|&(e, _)| e)
        .collect();
    let paths_phase = ctx.env.live.phase("paths");
    let paths = tr.worst_paths(&sel, El::Late)?;
    drop(paths_phase);
    let drc = tr.drc()?;
    let ix = drc.drc_index();
    let limit_pins = ix.visited();
    let rd = Reader {
        tr,
        drc,
        ix: &ix,
        design,
        libs,
        at,
        fallback: inp.fallback,
    };
    // The stages, a stage once, on the worst path that has it.
    let pvs: Vec<Vec<sc_timing::types::VertexId>> = paths
        .iter()
        .map(|p| p.as_ref().map(pins).unwrap_or_default())
        .collect();
    let mut seen: BTreeSet<u32> = BTreeSet::new();
    let mut work: Vec<(usize, super::timing_stage::Req)> = Vec::new();
    for (pi, pv) in pvs.iter().enumerate() {
        for rq in rd.requests(pv) {
            if seen.insert(pv[rq.output].0) {
                work.push((pi, rq));
            }
        }
    }
    let inputs = drc.driver_inputs();
    let model = tr
        .timer()
        .stage_calc(StageWire::of(!tr.has_wire_model()))?
        .with_inputs(&inputs);
    let stages_phase = ctx.env.live.phase("stages");
    let n_nets = design.nets.len() as usize;
    let items = try_map(&work, |i, &(pi, rq)| {
        let Some(path) = paths[pi].as_ref() else {
            return Ok((Some(Class::Data), None));
        };
        let id = u32::try_from(i).unwrap_or(u32::MAX);
        match rd.stage(id, path, &pvs[pi], rq) {
            Read::Left(c) => Ok((Some(c), None)),
            Read::Shape => Ok((None, None)),
            Read::Stage(b) => {
                let (stage, extra) = *b;
                let cells = StageCells {
                    rd: &rd,
                    extra: &extra,
                };
                let env = Env {
                    model: &model,
                    sizes: inp.sizes,
                    cells: &cells,
                    buffers: &[],
                    limit_share: inp.limit_share,
                    split_margin_ps: 0.0,
                    site_um2: inp.site_um2,
                };
                let Some(cand) = candidates(&stage, &env, dirs)?.into_iter().next() else {
                    return Ok((Some(Class::Data), None));
                };
                let Move::Resize { inst, .. } = cand.mv else {
                    return Ok((Some(Class::Data), None));
                };
                let mut own: Vec<u32> = rd
                    .tr
                    .design_nets(extra.flat)
                    .iter()
                    .map(|n| n.raw())
                    .collect();
                own.sort_unstable();
                own.dedup();
                let mut reads: Vec<u32> = Vec::new();
                for &f in &extra.in_flats {
                    if f != extra.flat {
                        reads.extend(rd.tr.design_nets(f).iter().map(|n| n.raw()));
                    }
                }
                reads.sort_unstable();
                reads.dedup();
                reads.retain(|n| own.binary_search(n).is_err());
                let mut excl = own.clone();
                excl.push(
                    u32::try_from(n_nets)
                        .unwrap_or(u32::MAX)
                        .saturating_add(inst.raw()),
                );
                Ok((
                    Some(Class::Data),
                    Some((
                        pi,
                        rq.output,
                        Prop {
                            cand,
                            excl,
                            own,
                            reads,
                        },
                    )),
                ))
            }
        }
    })?;
    drop(stages_phase);
    let mut left = LeftOut::default();
    let mut by_path: Vec<Vec<(usize, Prop)>> = (0..paths.len()).map(|_| Vec::new()).collect();
    let mut with_candidate = 0_u64;
    for (class, prop) in items {
        match class {
            Some(Class::Clock) => left.clock += 1,
            Some(Class::Sequential) => left.sequential += 1,
            Some(Class::Fixed) => left.fixed += 1,
            Some(Class::Port) | None => left.shape += 1,
            Some(Class::Data) => {}
        }
        if let Some((pi, pos, p)) = prop {
            with_candidate += 1;
            by_path[pi].push((pos, p));
        }
    }
    let resolve = ctx.env.live.phase("resolve");
    let mut keyed: Vec<(CommitKey, Prop)> = Vec::new();
    for (pi, mut v) in by_path.into_iter().enumerate() {
        v.sort_by(|a, b| rank(&a.1.cand, &b.1.cand).then(a.0.cmp(&b.0)));
        v.truncate(inp.moves_per_path);
        let Some(path) = paths[pi].as_ref() else {
            continue;
        };
        #[allow(clippy::cast_possible_truncation, reason = "a ps slack in fs, finite")]
        let priority = (path.slack * 1000.0).round() as i64;
        for (pos, p) in v {
            keyed.push((
                CommitKey {
                    priority,
                    id: ((sel[pi] as u64) << 32) | pos as u64,
                },
                p,
            ));
        }
    }
    let resources = n_nets + design.insts.len() as usize;
    let won = commit_round(keyed, resources, |p| p.excl.as_slice())?.won;
    drop(resolve);
    let won = drop_read_conflicts(won);
    let mut moves = Vec::with_capacity(won.len());
    for p in won {
        if let Move::Resize {
            inst,
            from,
            to,
            dir,
        } = p.cand.mv
        {
            let area = |c| libs.master(c).area_um2.unwrap_or(0.0);
            moves.push((ResizePlan { inst, from, to }, dir, area(to) - area(from)));
        }
    }
    moves.sort_by_key(|m| m.0.inst);
    Ok(Proposed {
        moves,
        endpoints: sel.len() as u64,
        stages: work.len() as u64,
        with_candidate,
        left,
        limit_pins,
    })
}

/// The edit of a round: the resizes in one transaction after the independent check. Returns the
/// epoch of the commit.
fn edit(
    ctx: &mut Ctx,
    hs: &mut HierState,
    snap: &Snapshot,
    plans: &[ResizePlan],
    round: u32,
) -> Result<Epoch, Diagnostic> {
    let design = &snap.design;
    let Some(libs) = design.libs.as_deref() else {
        return Err(Diagnostic::new(
            sc_timing::codes::NO_LIBRARY,
            "the design has no library set",
        ));
    };
    let hier = hs.get(snap.epoch, design, libs)?;
    let work = hier.index().work();
    hs.record(ctx, "opt.repair_timing", round, work);
    let mut names = Names::none();
    let mut txn = ctx.db.begin();
    if let Err(e) = apply(&mut txn, libs, &mut names, &[], plans, InstOrigin::Repair) {
        drop(txn);
        return Err(e);
    }
    if let Err(e) = verify(&hier, &txn) {
        drop(txn);
        return Err(e);
    }
    let delta = HierDelta::of(design, txn.design(), txn.ops());
    let change = txn.commit("opt.repair_timing");
    hs.commit = Some((snap.epoch, change.epoch, delta));
    hs.keep(hier, snap.epoch);
    Ok(change.epoch)
}

/// Takes the last commit back; `at` is the epoch it made. The resizes change no pin of the
/// hierarchy index, so the index goes on to the epoch of the undo.
fn undo_round(ctx: &mut Ctx, hs: &mut HierState, at: Epoch) -> Result<(), Diagnostic> {
    let change = ctx.db.undo().map_err(|e| {
        Diagnostic::new(
            TIMING_UNDO,
            format!("a round of the timing repair could not be taken back: {e}"),
        )
    })?;
    ctx.db.discard_redo();
    let snap = ctx.db.snapshot();
    if let Some(libs) = snap.design.libs.as_deref() {
        let hier = hs.get(at, &snap.design, libs)?;
        hs.commit = Some((at, change.epoch, HierDelta::default()));
        hs.keep(hier, at);
    }
    Ok(())
}

#[allow(clippy::too_many_lines, reason = "the rounds of the command in order")]
fn body(
    ctx: &mut Ctx,
    p: &RepairTimingParams,
    commits: &mut u32,
) -> Result<RepairTimingOut, Diagnostic> {
    let ok = OptKnobs::from_values(&ctx.env.knobs)?;
    let bk = OptBufferKnobs::from_values(&ctx.env.knobs)?;
    let rk = OptRepairTimingKnobs::from_values(&ctx.env.knobs)?;
    let tk = TimingKnobs::from_values(&ctx.env.knobs)?;
    let wk = WireKnobs::from_values(&ctx.env.knobs)?;
    let hk = HfnKnobs::from_values(&ctx.env.knobs)?;
    let dont_use = match DontUse::from_knobs(&ctx.env.knobs) {
        Ok(d) => d,
        Err(diags) => return Err(fail(ctx, diags, "reading synth.dont_use")),
    };
    let snap0 = ctx.db.snapshot();
    let Some(libs0) = snap0.design.libs.as_deref() else {
        return Err(Diagnostic::new(
            sc_timing::codes::NO_LIBRARY,
            "the design has no library set",
        ));
    };
    let sizes = Sizes::new(libs0, |n| dont_use.matches(n));
    let Some(site) = site_um2(libs0) else {
        return Err(Diagnostic::new(
            sc_timing::codes::NO_LIBRARY,
            "the library set has no core site: the area of a move is counted in sites",
        ));
    };
    let fallback = (ok.max_fanout > 0).then(|| {
        #[allow(clippy::cast_precision_loss, reason = "a limit")]
        let v = ok.max_fanout as f64;
        v
    });
    let cfg = TimerCfg {
        tk: &tk,
        wk: &wk,
        fanout_fallback: fallback,
        margin: sc_timing::drc::LimitMargin::of_percent(bk.slew_margin, bk.cap_margin),
    };
    let inp = RoundIn {
        window: rk.window,
        moves_per_path: usize::try_from(rk.moves_per_path).unwrap_or(1),
        margin: rk.setup_margin,
        sizes: &sizes,
        limit_share: bk.limit_share,
        site_um2: site,
        fallback,
    };
    let rounds = u32::try_from(rk.rounds).unwrap_or(u32::MAX);
    let patience = u32::try_from(rk.patience).unwrap_or(u32::MAX);
    let mut timers = Timers::new(false, u32::try_from(hk.threshold).unwrap_or(u32::MAX));
    let mut hs = HierState::new(false);
    let mut dirs = Dirs::new();
    let mut changed: BTreeSet<InstId> = BTreeSet::new();
    let mut out = RepairTimingOut {
        start: Figures {
            setup_wns_ps: None,
            setup_tns_ps: 0.0,
            violating: 0,
            hold_wns_ps: None,
            hold_tns_ps: 0.0,
        },
        end: Figures {
            setup_wns_ps: None,
            setup_tns_ps: 0.0,
            violating: 0,
            hold_wns_ps: None,
            hold_tns_ps: 0.0,
        },
        after_placement: None,
        rounds: Vec::new(),
        kept_rounds: 0,
        undone_rounds: 0,
        upsized: 0,
        downsized: 0,
        area_delta_um2: 0.0,
        stop: Stop::Clean,
        left_out: LeftOut::default(),
        undone: false,
        legalized: None,
    };
    let mut phase = Phase::Wns;
    let mut stale = 0_u32;
    let mut start: Option<Fp> = None;
    // The figures after the last kept round, the ones the placement is judged against.
    let mut cur: Option<Fp> = None;
    let mut round = 0_u32;
    loop {
        round += 1;
        let live = ctx.env.live.phase("repair");
        ctx.env
            .live
            .progress(u64::from(round), u64::from(rounds) + 1);
        let snap = ctx.db.snapshot();
        let committed = DesignPlacement::of(ctx.db.id(), &snap);
        let timing = ctx.env.live.phase("timing");
        let (tm, notes) = timers.get(&ctx.db, &committed, &cfg, &ctx.env.job)?;
        let tr = tm.timing_ready()?;
        let (f0, below) = read_figures(tr, inp.margin)?;
        drop(timing);
        if round == 1 {
            for n in notes {
                ctx.env.emit(n);
            }
            start = Some(f0);
            cur = Some(f0);
            out.start = f0.out();
        }
        out.end = f0.out();
        if below.is_empty() {
            out.stop = Stop::Clean;
            break;
        }
        if round > rounds {
            out.stop = Stop::RoundLimit;
            ctx.env.emit(Diagnostic::new(
                TIMING_ROUND_LIMIT,
                format!(
                    "the timing repair stopped at `opt.repair_timing.rounds` = {rounds}; left: \
                     worst slack {} ps, total {} ps, {} endpoints below the margin",
                    f0.out().setup_wns_ps.unwrap_or(f64::NAN),
                    f0.out().setup_tns_ps,
                    f0.violating
                ),
            ));
            break;
        }
        let round_state = RoundState {
            phase,
            below: &below,
            dirs: &dirs,
        };
        let prop = propose(ctx, tr, &snap, &committed, &round_state, &inp)?;
        out.left_out.clock += prop.left.clock;
        out.left_out.sequential += prop.left.sequential;
        out.left_out.fixed += prop.left.fixed;
        out.left_out.shape += prop.left.shape;
        count(ctx, round, "endpoints", prop.endpoints);
        count(ctx, round, "stages", prop.stages);
        count(ctx, round, "candidates", prop.with_candidate);
        count(ctx, round, "moves", prop.moves.len() as u64);
        count(ctx, round, "limit_pins", prop.limit_pins);
        timers.record(ctx, "opt.repair_timing.timer", round);
        let mut ro = RoundOut {
            phase: phase.name().to_owned(),
            endpoints: prop.endpoints,
            stages: prop.stages,
            candidates: prop.with_candidate,
            moves: prop.moves.len() as u64,
            kept: false,
            before: f0.out(),
            after: f0.out(),
        };
        if prop.moves.is_empty() {
            ctx.env.emit(Diagnostic::new(
                TIMING_NO_MOVE,
                format!(
                    "the {} phase found no move: {} stages read, {} with a candidate; left \
                     out: {} clock, {} sequential, {} fixed, {} not described",
                    phase.name(),
                    prop.stages,
                    prop.with_candidate,
                    prop.left.clock,
                    prop.left.sequential,
                    prop.left.fixed,
                    prop.left.shape
                ),
            ));
            out.rounds.push(ro);
            if phase == Phase::Wns {
                phase = Phase::Tns;
                stale = 0;
                continue;
            }
            out.stop = Stop::NoGain;
            break;
        }
        // The edit and the judgement.
        let edit_phase = ctx.env.live.phase("edit");
        let plans: Vec<ResizePlan> = prop.moves.iter().map(|m| m.0).collect();
        let at = edit(ctx, &mut hs, &snap, &plans, round)?;
        *commits += 1;
        drop(edit_phase);
        let sync = ctx.env.live.phase("sync");
        let snap1 = ctx.db.snapshot();
        let committed1 = DesignPlacement::of(ctx.db.id(), &snap1);
        let (tm, _) = timers.get(&ctx.db, &committed1, &cfg, &ctx.env.job)?;
        let tr1 = tm.timing_ready()?;
        let (f1, _) = read_figures(tr1, inp.margin)?;
        drop(sync);
        timers.record(ctx, "opt.repair_timing.sync", round);
        ro.after = f1.out();
        let setup_ok = better(phase, &f1, &f0);
        let hold = hold_ok(&f1, &f0);
        if setup_ok && hold {
            ro.kept = true;
            out.kept_rounds += 1;
            for (plan, dir, area) in &prop.moves {
                dirs.record(plan.inst, *dir);
                changed.insert(plan.inst);
                match dir {
                    Dir::Up => out.upsized += 1,
                    Dir::Down => out.downsized += 1,
                }
                out.area_delta_um2 += area;
            }
            out.end = f1.out();
            cur = Some(f1);
            out.rounds.push(ro);
            if gained(phase, &f1, &f0) {
                stale = 0;
            } else {
                stale += 1;
                if stale >= patience {
                    ctx.env.emit(Diagnostic::new(
                        TIMING_PATIENCE,
                        format!(
                            "the {} phase kept {patience} rounds in a row without a gain in \
                             its figure",
                            phase.name()
                        ),
                    ));
                    if phase == Phase::Wns {
                        phase = Phase::Tns;
                        stale = 0;
                    } else {
                        out.stop = Stop::Patience;
                        drop(live);
                        break;
                    }
                }
            }
        } else {
            let undo = ctx.env.live.phase("undo");
            undo_round(ctx, &mut hs, at)?;
            *commits -= 1;
            drop(undo);
            out.undone_rounds += 1;
            let (code, why) = if setup_ok {
                (
                    ROUND_HOLD_WORSE,
                    format!(
                        "hold worst slack {:?} -> {:?} ps, total {} -> {} ps",
                        f0.out().hold_wns_ps,
                        f1.out().hold_wns_ps,
                        f0.out().hold_tns_ps,
                        f1.out().hold_tns_ps
                    ),
                )
            } else {
                (
                    ROUND_NO_GAIN,
                    format!(
                        "setup worst slack {:?} -> {:?} ps, total {} -> {} ps",
                        f0.out().setup_wns_ps,
                        f1.out().setup_wns_ps,
                        f0.out().setup_tns_ps,
                        f1.out().setup_tns_ps
                    ),
                )
            };
            ctx.env.emit(Diagnostic::new(
                code,
                format!(
                    "round {round} of the {} phase with {} moves was undone: {why}",
                    phase.name(),
                    prop.moves.len()
                ),
            ));
            out.rounds.push(ro);
            if phase == Phase::Wns {
                phase = Phase::Tns;
                stale = 0;
            } else {
                out.stop = Stop::NoGain;
                drop(live);
                break;
            }
        }
        drop(live);
    }
    let Some(start) = start else {
        return Ok(out);
    };
    if p.legalize_changed && !changed.is_empty() {
        let _p = ctx.env.live.phase("legalize");
        let (placed, did) = place_changed(ctx, &changed)?;
        *commits += u32::from(did);
        out.legalized = Some(placed);
        let snap = ctx.db.snapshot();
        let committed = DesignPlacement::of(ctx.db.id(), &snap);
        let (tm, _) = timers.get(&ctx.db, &committed, &cfg, &ctx.env.job)?;
        let tr = tm.timing_ready()?;
        let (f, _) = read_figures(tr, inp.margin)?;
        out.after_placement = Some(f.out());
        out.end = f.out();
        let before = cur.unwrap_or(start);
        let worse =
            f.wns.unwrap_or(i64::MAX) < before.wns.unwrap_or(i64::MAX) || f.tns < before.tns;
        if worse {
            ctx.env.emit(Diagnostic::new(
                PLACEMENT_LOST,
                format!(
                    "after the placement of the changed cells the setup worst slack is {:?} ps \
                     and the total {} ps, against {:?} ps and {} ps before it: all commits \
                     are taken back",
                    f.out().setup_wns_ps,
                    f.out().setup_tns_ps,
                    before.out().setup_wns_ps,
                    before.out().setup_tns_ps
                ),
            ));
            let n = *commits;
            for _ in 0..n {
                ctx.db.undo().map_err(|e| {
                    Diagnostic::new(
                        TIMING_UNDO,
                        format!("a commit of the timing repair could not be taken back: {e}"),
                    )
                })?;
                *commits -= 1;
            }
            ctx.db.discard_redo();
            out.undone = true;
            out.end = start.out();
        }
    }
    #[allow(clippy::cast_precision_loss, reason = "counts for metrics")]
    {
        let ev = &mut ctx.env.events;
        ev.metric(
            None,
            "opt.repair_timing.rounds_kept",
            out.kept_rounds as f64,
        );
        ev.metric(
            None,
            "opt.repair_timing.rounds_undone",
            out.undone_rounds as f64,
        );
        ev.metric(None, "opt.repair_timing.upsized", out.upsized as f64);
        ev.metric(None, "opt.repair_timing.downsized", out.downsized as f64);
        ev.metric(None, "opt.repair_timing.area_delta_um2", out.area_delta_um2);
        if let Some(w) = out.start.setup_wns_ps {
            ev.metric(None, "opt.repair_timing.start.wns_ps", w);
        }
        ev.metric(
            None,
            "opt.repair_timing.start.tns_ps",
            out.start.setup_tns_ps,
        );
        if let Some(w) = out.end.setup_wns_ps {
            ev.metric(None, "opt.repair_timing.end.wns_ps", w);
        }
        ev.metric(None, "opt.repair_timing.end.tns_ps", out.end.setup_tns_ps);
    }
    Ok(out)
}

fn count(ctx: &mut Ctx, round: u32, name: &str, v: u64) {
    #[allow(clippy::cast_precision_loss, reason = "counts for metrics")]
    ctx.env
        .events
        .metric(Some(round), &format!("opt.repair_timing.{name}"), v as f64);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fp(wns: i64, tns: i64, hw: i64, ht: i64) -> Fp {
        Fp {
            wns: Some(wns),
            tns,
            violating: 1,
            hold_wns: Some(hw),
            hold_tns: ht,
        }
    }

    #[test]
    fn equal_figures_are_not_a_gain() {
        let a = fp(-5, -10, 3, 0);
        assert!(!better(Phase::Wns, &a, &a));
        assert!(!better(Phase::Tns, &a, &a));
        assert!(!gained(Phase::Wns, &a, &a));
    }

    #[test]
    fn each_phase_orders_the_figures_its_own_way() {
        let old = fp(-5, -10, 3, 0);
        // A better worst slack with a worse total.
        let new = fp(-4, -12, 3, 0);
        assert!(better(Phase::Wns, &new, &old));
        assert!(!better(Phase::Tns, &new, &old));
        // The same worst slack with a better total.
        let new = fp(-5, -9, 3, 0);
        assert!(better(Phase::Wns, &new, &old));
        assert!(better(Phase::Tns, &new, &old));
        assert!(!gained(Phase::Wns, &new, &old));
        assert!(gained(Phase::Tns, &new, &old));
        // A worse worst slack is never a gain in the worst-slack phase.
        let new = fp(-6, -1, 3, 0);
        assert!(!better(Phase::Wns, &new, &old));
        assert!(better(Phase::Tns, &new, &old));
    }

    #[test]
    fn hold_must_not_get_worse() {
        let old = fp(-5, -10, 3, -4);
        assert!(hold_ok(&old, &old));
        assert!(!hold_ok(&fp(-5, -10, -2, -4), &old));
        assert!(!hold_ok(&fp(-5, -10, 3, -5), &old));
        assert!(hold_ok(&fp(-5, -10, 4, -3), &old));
        // A positive hold slack may shrink while it stays positive.
        assert!(hold_ok(&fp(-5, -10, 1, -4), &old));
        let neg = fp(-5, -10, -3, -4);
        assert!(!hold_ok(&fp(-5, -10, -4, -4), &neg));
        assert!(hold_ok(&fp(-5, -10, -3, -4), &neg));
    }

    #[test]
    fn a_stage_owns_its_claims_and_read_conflicts_drop_in_key_order() {
        let p = |own: &[u32], reads: &[u32]| Prop {
            cand: Candidate {
                stage: 0,
                mv: Move::Resize {
                    inst: InstId::new(0),
                    from: sc_core::id::LibCellId::new(0),
                    to: sc_core::id::LibCellId::new(1),
                    dir: Dir::Up,
                },
                gain_fs: 1,
                area_fp: 0,
                score: 1,
                claims: sc_opt::setup::Claims {
                    inst: InstId::new(0),
                    write_nets: Vec::new(),
                    read_nets: Vec::new(),
                },
            },
            excl: own.to_vec(),
            own: own.to_vec(),
            reads: reads.to_vec(),
        };
        // The second reads a net the first owns; the third owns a net the first reads.
        let won = vec![p(&[1], &[7]), p(&[2], &[1]), p(&[7], &[]), p(&[3], &[7])];
        let kept = drop_read_conflicts(won);
        let owns: Vec<Vec<u32>> = kept.iter().map(|x| x.own.clone()).collect();
        assert_eq!(owns, [vec![1], vec![3]]);
    }
}
