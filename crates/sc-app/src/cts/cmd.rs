//! The commands `cts.check` and `cts.build`.
#![allow(
    clippy::many_single_char_names,
    reason = "short names of tree nodes in loops"
)]

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use sc_api::command::{Command, CommandKind, CommandMeta, Example, Stability};
use sc_api::diag::{Diagnostic, Severity};
use sc_api::fact::Fact;
use sc_api::knob::Knobs;
use sc_core::geom::{Orient, Point};
use sc_core::id::{InstId, NetId, PinId};
use sc_ctree::{Adopted, ClockSource, ClockTreeRecord, Obj, Role, Tree, TreeMeta, UserData};
use sc_cts::codes::{
    BUFFER_MOVES, BUFFER_TOO_FAR, CLOCK_CELL_TOO_FAR, CLOCK_CELLS_HELD, INTERNAL, OVER_LIMIT,
    SELF_CHECK, USER_DATA_UNUSED, WINDOW_FELL_BACK,
};
use sc_cts::{CtsClusterKnobs, CtsKnobs, NodeKind};
use sc_db::{PlaceStatus, Snapshot, Txn};
use sc_kernel::Ctx;
use sc_opt::NetRef;
use sc_place::{ObjSrc, PlaceModel, Scope};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::build::{Cells, Setup, setup};
use super::commit::{Made, build_all, jobs, plan_of, record_nodes};

/// The script of the examples: the clock cells and the slew limit, the notes of the timer that
/// the small design raises allowed, a placed netlist and its constraints.
macro_rules! cts_flow {
    ($path:literal, $cmd:literal) => {
        concat!(
            r"knob set cts.cells {sky130_fd_sc_hd__clkbuf_4 sky130_fd_sc_hd__clkbuf_8 sky130_fd_sc_hd__clkbuf_16}
knob set cts.max_slew_ps 400.0
knob set diag.policy {TIM0304 allow TIM0509 allow}
lib.load -corner tt -sclib out/help/hd.sclib -label load
io.read_verilog -files crates/sc-app/help/data/clock_tree.v -label netlist
io.read_sdc -files crates/sc-app/help/data/clock_tree.sdc -label constraints
floorplan.init -utilisation 0.3 \
    -aspect_ratio 1.0 \
    -core_margin_um 2.0 \
    -site unithd \
    -io_layers_horizontal met3 \
    -io_layers_vertical met2 \
    -label floorplan
place.global -init center -label global
place.legalize -scope all -label legalize
",
            $cmd,
            " -label ",
            $path,
            "\n"
        )
    };
}

pub(super) use cts_flow;

/// The knobs a tree records with it, by name.
fn tree_knobs(k: &CtsKnobs, ck: &CtsClusterKnobs) -> Vec<(String, String)> {
    let mut v = vec![
        ("cts.builder".to_owned(), k.builder.clone()),
        ("cts.cells".to_owned(), k.cells.join(",")),
        (
            "cts.cluster.diameter_um".to_owned(),
            ck.diameter_um.to_string(),
        ),
        ("cts.cluster.size".to_owned(), ck.size.to_string()),
        ("cts.limit_share".to_owned(), k.limit_share.to_string()),
        ("cts.max_detour_um".to_owned(), k.max_detour_um.to_string()),
        ("cts.max_slew_ps".to_owned(), k.max_slew_ps.to_string()),
        (
            "cts.skew_target_ps".to_owned(),
            k.skew_target_ps.to_string(),
        ),
    ];
    v.sort();
    v
}

/// The parameters of `cts.check`.
#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct CheckParams {}

/// The output of `cts.check`.
#[derive(Debug, Serialize, JsonSchema)]
pub struct CheckOut {
    /// The clock cells, weakest first, as the build would use them.
    pub cells: Vec<String>,
    /// The slew limit in ps, 0 when there is none.
    pub max_slew_ps: f64,
    /// The trees: one per clock source and one per gate output.
    pub trees: u64,
    /// The sinks of all trees (register pins, gate inputs, ports).
    pub sinks: u64,
    /// Buffers and inverters already on the trees.
    pub repeaters: u64,
    /// Register clock pins on no tree.
    pub unclocked: u64,
    /// Findings that are errors.
    pub errors: u64,
}

fn check_out(s: &Setup) -> CheckOut {
    let (trees, sinks) = s.adopted.as_ref().map_or((0, 0), |a| {
        let t = a.record.trees();
        let sinks = t
            .iter()
            .map(|t| {
                (0..t.len())
                    .filter(|&i| matches!(t.role(i), Role::Sink | Role::Gate))
                    .count() as u64
            })
            .sum();
        (t.len() as u64, sinks)
    });
    CheckOut {
        cells: s
            .cells
            .as_ref()
            .map(|c| c.model.cells.iter().map(|m| m.name.clone()).collect())
            .unwrap_or_default(),
        max_slew_ps: s.lim.max_slew_ps,
        trees,
        sinks,
        repeaters: s.existing,
        unclocked: s.unclocked,
        errors: s
            .findings
            .iter()
            .filter(|d| d.severity() == Severity::Error)
            .count() as u64,
    }
}

pub(super) struct CheckCmd;

impl Command<Ctx> for CheckCmd {
    type Params = CheckParams;
    type Output = CheckOut;

    fn meta(&self) -> CommandMeta {
        CommandMeta::new(
            "cts.check",
            "Check that the clock trees can be built",
            CommandKind::Query,
            Stability::Experimental,
            &["cts", "timing", "wire", "kernel.backend.sta"],
            &[],
        )
        .with_description(
            "Runs the checks of `cts.build` and changes nothing. Each finding is a coded diagnostic: an empty `cts.cells` (`CTS0001`), a name that is no cell (`CTS0002`), a cell that is no buffer (`CTS0003`) or is `dont_use` (`CTS0004`), no slew limit (`CTS0005`), a cell without a capacitance limit (`CTS0006`) or area (`CTS0007`), register clock pins on no clock tree (warning `CTS0008`), repeaters already on the trees that the build takes out (note `CTS0009`), a generated clock that gets its own tree (note `CTS0015`), a clock without a source (note `CTR0005`) or on an output port (note `CTR0009`), which has no tree, inverters that stay for the clock sense of their sinks (note `CTS0019`), buffers marked keep, which stay as gates (note `CTS0032`), no sink (`CTS0012`), a design with no register and no clock with a sink, which has no tree to build (note `CTS0018`), and the errors of the trace of the trees (`CTR` codes, as `cts.adopt` gives them). The note `CTS0010` gives the slew limit and its source, the clock wire and the straight-line delay and slew of each cell in its load, fitted to the timer's tables at the slew limit.\n\n\
            The slew limit is the tighter of `cts.max_slew_ps` and the Liberty `max_transition` of the output pins of the cells (else the library `default_max_transition`). The clock wire is the unit RC of the timer's knobs: `wire.clock_*`, else the signal estimate. The cells are characterised on the Liberty tables whatever `timing.delay_calc` says. The metrics are `cts.check.errors`, `cts.check.sinks` and `cts.check.unclocked`.",
        )
        .with_examples(const { &[Example::script("Check a placed netlist before clock tree synthesis", cts_flow!("check", "cts.check"))] })
        .with_see_also(&["cts.build", "cts.adopt"])
        .with_diagnostics(&[
            "APP1426", "OPT0091", "OPT0092",
            "CTS0001", "CTS0002", "CTS0003", "CTS0004", "CTS0005", "CTS0006", "CTS0007",
            "CTS0008", "CTS0009", "CTS0010", "CTS0012", "CTS0014", "CTS0015", "CTS0018",
            "CTS0019", "CTS0032", "CTR0005", "CTR0009",
        ])
        .with_summary(&["cts.check.errors", "cts.check.sinks"])
        .with_facts(
            &[Fact::Library, Fact::Netlist, Fact::Constraints, Fact::Placed],
            &[],
            &[],
        )
    }

    fn run(&self, ctx: &mut Ctx, _: CheckParams) -> Result<CheckOut, Diagnostic> {
        sc_timing::ctx::note_first_scenario(ctx, "cts.check");
        let s = setup(ctx)?;
        let out = check_out(&s);
        for f in s.findings {
            ctx.env.emit(f);
        }
        #[allow(clippy::cast_precision_loss, reason = "counts for metrics")]
        {
            let ev = &mut ctx.env.events;
            ev.metric(None, "cts.check.errors", out.errors as f64);
            ev.metric(None, "cts.check.sinks", out.sinks as f64);
            ev.metric(None, "cts.check.unclocked", out.unclocked as f64);
        }
        Ok(out)
    }
}

/// How far one buffer landed from its planned point.
struct BufferMove {
    /// The rectilinear move in database units.
    dist: i64,
    /// The object in the placement model.
    obj: usize,
    /// The planned and the free place of its origin.
    from: Point,
    to: Point,
}

/// The moves of the flagged objects, by distance and then by object.
fn buffer_moves(model: &PlaceModel, only: &[bool], pos: &[Point]) -> Vec<(BufferMove, Arc<str>)> {
    let mut v: Vec<(BufferMove, Arc<str>)> = (0..model.objs.len())
        .filter(|&i| only[i])
        .map(|i| {
            let (from, to) = (model.objs.at[i], pos[i]);
            (
                BufferMove {
                    dist: sc_core::geom::manhattan(from, to),
                    obj: i,
                    from,
                    to,
                },
                model.objs.name[i].clone(),
            )
        })
        .collect();
    v.sort_by_key(|(m, _)| (m.dist, m.obj));
    v
}

/// The places of all objects after the clock cells of `only` were placed, and the moves of the
/// other cells that gave way.
pub(super) struct Placed {
    pub pos: Vec<Point>,
    pub orient: Vec<Orient>,
    /// The rectilinear moves of the other cells that moved, in object order; `None` when the
    /// clock cells went to the nearest free sites and no other cell moved (`CTS0025`).
    pub logic: Option<Vec<i64>>,
}

impl Placed {
    /// Whether object `i` is at another place or in another orientation than in `model`.
    pub fn moved(&self, model: &PlaceModel, i: usize) -> bool {
        self.pos[i] != model.objs.at[i] || self.orient[i] != model.objs.orient[i]
    }
}

/// Places the new or changed clock cells of `only` at their planned points, and the other
/// cells around them give way. First the clock cells go to the nearest site and row of their
/// points with only fixed objects, blockages and the other clock cells (`keep`, one flag per
/// object) as obstacles (`Scope::Over`): a clock cell moves only where its point has no site of
/// its own (a blockage, a macro, no row, another clock cell). Then the cells it lands on are
/// placed again by the window scope of legalisation with every clock cell held (Chow et al.,
/// DAC 2016, section 3, with Abacus inside the window \[@chow16\]): the cells near a displaced
/// cell shift to make room, so a clock stage keeps the wire the build planned and the logic
/// moves by about a cell width. When that fails or is not legal, the note `CTS0025` and the
/// clock cells go to the nearest free sites with no other cell moving (`Scope::Only`), the cells
/// of `on_site` (already on their sites and kept) with them. A job error is not caught.
pub(super) fn place_clock_cells(
    env: &mut sc_kernel::Env,
    model: &PlaceModel,
    only: &[bool],
    keep: &[bool],
    on_site: &[bool],
) -> Result<Placed, Diagnostic> {
    let n = only.len();
    let (pos, orient, _) = sc_place::legalize(
        model,
        &model.objs.at,
        Scope::Over {
            cells: only,
            kept: keep,
        },
        &env.job,
    )?;
    // The cells the clock cells landed on, and every clock cell held.
    let held: Vec<bool> = (0..n).map(|i| only[i] || keep[i]).collect();
    let row_h = i64::from(model.rows.height);
    let over = sc_place::violating_objects(model, &pos, &orient);
    let changed: Vec<bool> = (0..n)
        .map(|i| {
            over[i] && !held[i] && model.objs.movable[i] && i64::from(model.objs.h[i]) <= row_h
        })
        .collect();
    let why = if changed.iter().any(|&c| c) {
        let scope = Scope::Window {
            changed: &changed,
            held: &held,
            window: sc_place::Window::proposed(model.dbu_per_um.max(1)),
        };
        match sc_place::legalize(model, &pos, scope, &env.job) {
            Ok((p2, mut o2, stats)) => {
                for d in stats.notes() {
                    env.emit(d);
                }
                // The window takes its orientations from the model; the clock cells keep the
                // ones of their rows.
                for i in 0..n {
                    if only[i] {
                        o2[i] = orient[i];
                    }
                }
                legal_or_why(model, only, p2, o2)
            }
            Err(e) if is_job_error(&e) => return Err(e),
            Err(e) => Err(format!("{}: {}", e.code().as_str(), e.message)),
        }
    } else {
        legal_or_why(model, only, pos, orient)
    };
    let why = match why {
        Ok(p) => return Ok(p),
        Err(why) => why,
    };
    env.emit(Diagnostic::new(
        WINDOW_FELL_BACK,
        format!(
            "the cells around the clock cells could not be placed legally, the clock cells go to free sites: {why}"
        ),
    ));
    let both: Vec<bool> = (0..n).map(|i| only[i] || on_site[i]).collect();
    let (pos, orient, _) = sc_place::legalize(model, &model.objs.at, Scope::Only(&both), &env.job)?;
    Ok(Placed {
        pos,
        orient,
        logic: None,
    })
}

/// The placement `pos`, `orient` when it is legal, with the moves of the cells that are not in
/// `only`; else the summary of the check.
fn legal_or_why(
    model: &PlaceModel,
    only: &[bool],
    pos: Vec<Point>,
    orient: Vec<Orient>,
) -> Result<Placed, String> {
    let report = sc_place::check(model, &pos, &orient);
    if !report.is_legal() {
        return Err(report.summary());
    }
    let mut p = Placed {
        pos,
        orient,
        logic: None,
    };
    p.logic = Some(
        (0..only.len())
            .filter(|&i| !only[i] && model.objs.movable[i] && p.moved(model, i))
            .map(|i| sc_core::geom::manhattan(model.objs.at[i], p.pos[i]))
            .collect(),
    );
    Ok(p)
}

/// Whether `d` is the cancel or the budget of the job.
fn is_job_error(d: &Diagnostic) -> bool {
    let c = d.code().as_str();
    c == sc_kernel::codes::CANCELLED.as_str() || c == sc_kernel::codes::BUDGET.as_str()
}

/// The value at rank `q` (0 to 1) of the sorted `v`, nearest rank; 0 for none.
fn rank(v: &[i64], q: f64) -> i64 {
    #[allow(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        clippy::cast_precision_loss,
        reason = "an index from a share of a length"
    )]
    let k = ((v.len() as f64 * q).ceil() as usize).clamp(1, v.len().max(1)) - 1;
    v.get(k).copied().unwrap_or(0)
}

/// The note of the moves of the clock cells (`moves`, by distance) and of the cells that gave
/// way, and with a bound the error of the farthest clock cell. `logic` is `None` when the clock
/// cells went to the nearest free sites (`CTS0020`, `CTS0021`). A move of at most `snap` (a row
/// height) is the snap of a point to its site.
fn check_clock_moves(
    env: &mut sc_kernel::Env,
    moves: &[(BufferMove, Arc<str>)],
    logic: Option<&[i64]>,
    snap: i64,
    max_um: f64,
    dbu_per_um: f64,
) -> Result<(), Diagnostic> {
    let Some((far, name)) = moves.last() else {
        return Ok(());
    };
    #[allow(clippy::cast_precision_loss, reason = "a distance for a message")]
    let um = |d: i64| d as f64 / dbu_per_um;
    let away = moves.iter().filter(|(m, _)| m.dist > 0).count();
    let median = moves[moves.len() / 2].0.dist;
    env.emit(match logic {
        None => Diagnostic::new(
            BUFFER_MOVES,
            format!(
                "{away} of {} clock cells landed away from their planned points on the nearest free sites: median {:.1} um, largest {:.1} um (`{name}`)",
                moves.len(),
                um(median),
                um(far.dist)
            ),
        ),
        Some(l) => {
            let mut l = l.to_vec();
            l.sort_unstable();
            let off = moves.iter().filter(|(m, _)| m.dist > snap).count();
            Diagnostic::new(
                CLOCK_CELLS_HELD,
                format!(
                    "{} of {} clock cells took the site at their planned points (median move {:.1} um), {off} moved farther than a row where their point has no site: largest {:.1} um (`{name}`); {} other cells moved to make room: median {:.1} um, p95 {:.1} um, largest {:.1} um",
                    moves.len() - off,
                    moves.len(),
                    um(median),
                    um(far.dist),
                    l.len(),
                    um(rank(&l, 0.5)),
                    um(rank(&l, 0.95)),
                    um(l.last().copied().unwrap_or(0))
                ),
            )
        }
    });
    if max_um >= 0.0 && um(far.dist) > max_um {
        let (code, what, hint) = match logic {
            None => (
                BUFFER_TOO_FAR,
                "has its nearest free site at",
                "leave more room near the sinks (`place.global.target_density`, the utilisation of the floorplan)",
            ),
            Some(_) => (
                CLOCK_CELL_TOO_FAR,
                "lands on the nearest site clear of fixed objects and clock cells at",
                "keep blockages and macros away from the sinks",
            ),
        };
        return Err(Diagnostic::new(
            code,
            format!(
                "clock cell `{name}` planned at ({}, {}) {what} ({}, {}), {:.1} um away, above `cts.max_buffer_move_um` = {max_um}; raise the bound, or {hint}",
                far.from.x,
                far.from.y,
                far.to.x,
                far.to.y,
                um(far.dist)
            ),
        ));
    }
    Ok(())
}

/// The parameters of `cts.build`.
#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct BuildParams {}

/// The output of `cts.build`.
#[derive(Debug, Default, Serialize, JsonSchema)]
pub struct BuildOut {
    /// Trees built.
    pub trees: u64,
    /// Sinks of all trees.
    pub sinks: u64,
    /// Buffers inserted.
    pub buffers: u64,
    /// Repeaters taken out before the build.
    pub removed: u64,
    /// Leaf clusters.
    pub clusters: u64,
    /// The area of the buffers in um^2.
    pub area_um2: f64,
    /// The planned clock wire in database units, detours included.
    pub wire_dbu: i64,
    /// The detour part of the planned wire.
    pub detour_dbu: i64,
    /// The largest sink latency under the build's delay model in ps (from the clock source,
    /// before legalisation).
    pub model_latency_max_ps: f64,
    /// The smallest sink latency under the model in ps.
    pub model_latency_min_ps: f64,
    /// The largest skew of a tree under the model in ps: its latest sink against its earliest
    /// sink that is not a gate input (an early gate input is made up in the tree below it).
    pub model_skew_ps: f64,
    /// The largest Euclidean move of a buffer from its planned point in database units.
    pub legal_max_disp_dbu: f64,
    /// The most repeaters and gates from a root to a leaf over all trees of the record (a gate counts as a level, as a buffer does).
    pub buffer_levels: u32,
    /// Per tree, in record order.
    pub per_tree: Vec<TreeBuilt>,
    /// The skew under the model over the sinks that are not gate inputs, each timed from the
    /// clock source of its tree through the gates above it, in ps: after the balance across
    /// gates, before the buffers take their legal places.
    pub model_global_skew_balanced_ps: f64,
    /// The same at the legal places.
    pub model_global_skew_ps: f64,
    /// The same at the legal places with each tree below a gate moved, with the trees below
    /// it, by the part of its floor it missed (`achieved_ps` less `need_ps`): the
    /// skew if every need were met exactly.
    pub model_global_skew_needs_met_ps: f64,
}

/// The figures of one built tree.
#[derive(Debug, Default, Serialize, JsonSchema)]
pub struct TreeBuilt {
    /// The root: the clock source, or the output of the gate of the tree above.
    pub root: String,
    /// Sinks.
    pub sinks: u64,
    /// Buffers.
    pub buffers: u64,
    /// Leaf clusters.
    pub clusters: u64,
    /// The smallest sink latency under the model in ps, offsets included.
    pub model_latency_min_ps: f64,
    /// The largest sink latency under the model in ps, offsets included.
    pub model_latency_max_ps: f64,
    /// Whether the root is the output of a gate of the tree above.
    pub gated: bool,
    /// How much later than its latest the gate input above asks the tree to be in the balance
    /// across gates (the delay the tree above leaves to its gate input: its `need`), in ps; 0
    /// for a tree with none.
    pub need_ps: f64,
    /// How much later the balance made it, in ps.
    pub achieved_ps: f64,
    /// The slack left at the sink furthest below the target of the tree after the balance, in
    /// ps (the sinks that are gate inputs left out).
    pub residual_ps: f64,
    /// The finest resolution of a knob of the tree in ps: the delay that one site pitch of wire
    /// adds on the net of a point's driver.
    pub resolution_ps: f64,
    /// Whether the residual is above the resolution: a gap that no knob below the points of
    /// the tree reaches (false: the residual is below the resolution).
    pub in_gap: bool,
    /// The mean change of the model latency of its sinks that are not gate inputs (all sinks
    /// when it has only gate inputs) from the planned places to the legal places, in ps, from
    /// the clock source (the trees above it included).
    pub snap_shift_ps: f64,
    /// The same from the input of the root's driver: the change the tree's own places make.
    pub snap_shift_own_ps: f64,
    /// The planned wire of the stage of the root pin (for a gated tree, the net from the gate
    /// output to its first buffers or sinks) at the legal places, in um.
    pub stem_um: f64,
    /// The latest arrival at a leaf of that stage under the model at the legal places, in ps
    /// from the input of the root's driver (for a gated tree, the gate input).
    pub stem_ps: f64,
}

/// The note `CTS0033` on the user data of the record, which the build does not read; `None`
/// when there is none.
fn unused_user_data(user: &sc_ctree::UserData) -> Option<Diagnostic> {
    let kind = |what: &str, names: Vec<&str>| {
        let (n, first) = (names.len(), names.iter().take(4).copied());
        let first = first.collect::<Vec<_>>().join(", ");
        let more = if n > 4 { ", ..." } else { "" };
        (n > 0).then(|| format!("{what} ({n}: {first}{more})"))
    };
    let kinds: Vec<String> = [
        kind(
            "skew groups",
            user.groups.iter().map(|g| g.name.as_str()).collect(),
        ),
        kind(
            "balance points",
            user.balance_points.iter().map(|b| b.pin.as_str()).collect(),
        ),
        kind(
            "exceptions",
            user.exclude.iter().map(String::as_str).collect(),
        ),
    ]
    .into_iter()
    .flatten()
    .collect();
    (!kinds.is_empty()).then(|| {
        Diagnostic::new(
            USER_DATA_UNUSED,
            format!(
                "the build does not use the user data of the clock tree record: {}",
                kinds.join(", ")
            ),
        )
    })
}

pub(super) struct BuildCmd;

impl Command<Ctx> for BuildCmd {
    type Params = BuildParams;
    type Output = BuildOut;

    fn meta(&self) -> CommandMeta {
        CommandMeta::new(
            "cts.build",
            "Build buffered clock trees",
            CommandKind::Mutation,
            Stability::Experimental,
            &["cts", "timing", "wire", "kernel.backend.sta"],
            &[],
        )
        .with_description(
            "Builds a buffered clock tree from each clock source and each gate output to its sinks, places and legalises the buffers, and records the trees (the extension `ctree`). It runs the checks of `cts.check` first and fails on the first error, changing nothing.\n\n\
            The trees are traced as `cts.adopt` does; buffers and inverters already on them are taken out (note `CTS0009`), except the topmost inverter with a sink below it at an odd number of inverters, which stays so that the sink keeps its clock sense (note `CTS0019`): it works as a gate, whose output starts a tree of its own. A buffer marked keep (the boundary buffer of a pin that a constraint names in a dissolved scope) stays in the same way (note `CTS0032`). A design with no register and no clock with a sink has no tree to build (note `CTS0018`): the build records an empty list of trees and adds no buffer. The skew groups, balance points and exceptions of the record are kept and not used (note `CTS0033`). The sinks of a tree are split by recursive bisection into leaf clusters of at most `cts.cluster.size` sinks within `cts.cluster.diameter_um`, each a zero-skew subtree (deferred-merge embedding under the Elmore delay: each merge at the tapping point that balances its two sides, the rest balanced by a detour of at most `cts.max_detour_um`) driven by one buffer. With `cts.builder = level_cluster` (the default) the buffers of each level are clustered again the same way up to the root, every cluster driven by the cell that brings its delay closest to the others of its level; with `greedy_dme` the clusters are merged pair by pair, the pair of least wire first, with buffers put on both sides of a merge whose stage would break a limit and delay buffers on the faster side. The way from the top of a tree to its root pin is a repeated line: equal segments of the cell and spacing of least delay per length; the buffer at a clock source is the fastest cell for its segment. A clock gate drives the tree below it with no buffer at its output where it, or a stronger cell that can stand for it, drives the top of that tree within the limits and the sinks below get less latency (`CTS0030` names the gates that take a stronger cell for it); else a buffer at its output drives the wire to the tree. `cts.skew_target_ps` lets a merge leave that much skew instead of a detour. Each stage uses at most `cts.limit_share` of the slew and capacitance limits. The tree under a gate, a kept inverter or a kept buffer is built first; its latency plus the delay of the cell is the offset of its input in the tree above. The slowest branch of a tree sets its latency and takes no delay; the faster ones get delay buffers, and a gate input the tree above leaves early by less than a delay buffer is made up in the tree below it. The trees of one level are built in parallel; the result is the same at any thread count.\n\n\
            The buffers are the cells of `cts.cells` (a cell is taken for its drive where it is faster than every smaller cell; delay comes from stages of small cells), named `g<k>` on nets `sc_hfn<k>`, placed with their input pin at the planned point. A clock gate whose output stage (the gate driving its loads, the buffers at their planned points) breaks `cts.limit_share` of the slew limit takes the smallest cell that can stand for it and keeps it (`CTS0022`); one that breaks it with the strongest such cell, or that `set_dont_touch` marks, keeps its cell (`CTS0023`). The buffer a clock gate drives alone is planned on the free site nearest its point, timed there (its distance from the gate is the gate's wire, and the balance across gates moves it away from the gate on free sites for delay short of a stage) and placed there. The other buffers and the gates that took a wider cell then take the site and row nearest their points, with only fixed objects, blockages, macros and the other clock gates as obstacles; the cells they land on move, placed again with the cells around them inside a window while every clock cell stays (`CTS0028` gives the moves of both). A clock cell moves farther than the snap to its site only where its point has no site, and `cts.max_buffer_move_um` bounds that move (`CTS0029`). When the placement of the other cells fails or is not legal (`CTS0025`), the clock cells go to the nearest free sites and no other cell moves; `CTS0020` then reports the moves and the bound is `CTS0021`. The netlist is then traced again and must give the built trees (`CTS0013`). Stages above a limit under the build's model are `CTS0011`. All of it is one transaction. A repeater it would take out or a root net it would buffer that `set_dont_touch` marks stops the build before any change (`OPT0092`). The record holds the planned topology (Steiner points and detours) and the builder `greedy_dme`. Latency and skew in the output are those of the build's delay model; timing with propagated clocks is the timer's work.\n\n\
            The metrics are `cts.build.trees`, `cts.build.sinks`, `cts.build.buffers`, `cts.build.clusters`, `cts.build.area_um2`, `cts.build.wire_dbu`, `cts.build.model_skew_ps` and `cts.build.model_latency_max_ps`. `buffer_levels` is the most repeaters and gates from a root to a leaf of any tree, as `cts.report` gives it.",
        )
        .with_examples(const { &[Example::script("Build the clock tree of a placed netlist", cts_flow!("cts", "cts.build"))] })
        .with_see_also(&["cts.check", "cts.report", "cts.remove"])
        .with_diagnostics(&[
            "APP1426",
            "CTS0001", "CTS0002", "CTS0003", "CTS0004", "CTS0005", "CTS0006", "CTS0007",
            "CTS0008", "CTS0009", "CTS0010", "CTS0011", "CTS0012", "CTS0013", "CTS0014",
            "CTS0015", "CTS0018", "CTS0019", "CTS0020", "CTS0021", "CTS0022", "CTS0023", "CTS0025",
            "CTS0028", "CTS0029", "CTS0030", "CTS0032", "CTS0033", "CTS0101", "PLC0605", "PLC0608", "CTR0005", "CTR0009",
        ])
        .with_undoable(true)
        .with_cancellable(true)
        .with_phases(&["check", "build", "commit", "legalize"])
        .with_optional_phases(&["level"])
        .with_summary(&["cts.build.buffers", "cts.build.model_skew_ps"])
        .with_facts(
            &[Fact::Library, Fact::Netlist, Fact::Constraints, Fact::Floorplan, Fact::Legal],
            &[Fact::ClockTree],
            &[Fact::Parasitics, Fact::GlobalRouted],
        )
    }

    #[allow(clippy::too_many_lines, reason = "the steps of the build in order")]
    fn run(&self, ctx: &mut Ctx, _: BuildParams) -> Result<BuildOut, Diagnostic> {
        sc_timing::ctx::note_first_scenario(ctx, "cts.build");
        let k = CtsKnobs::from_values(&ctx.env.knobs)?;
        let ck = CtsClusterKnobs::from_values(&ctx.env.knobs)?;
        let snap = ctx.db.snapshot();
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
            mut timer,
            existing,
            kept,
            nothing,
            ..
        } = s;
        let mut first_seen = false;
        for f in findings {
            if !first_seen && first.as_ref() == Some(&f) {
                first_seen = true;
                continue;
            }
            ctx.env.emit(f);
        }
        if let Some(e) = first {
            return Err(e);
        }
        if nothing {
            let rec = ClockTreeRecord::live(Vec::new(), super::record_of(ctx).user_arc())
                .map_err(|why| Diagnostic::new(INTERNAL, why))?;
            let mut t = ctx.db.begin();
            t.set_extension(Arc::new(rec))?;
            let _ = t.commit("cts.build");
            let out = BuildOut::default();
            build_metrics(ctx, &out);
            return Ok(out);
        }
        let (Some(cells), Some(a)) = (cells, adopted) else {
            return Err(Diagnostic::new(
                INTERNAL,
                "the checks passed without cells or trees",
            ));
        };
        if let Some(n) = unused_user_data(&super::record_of(ctx).user_arc()) {
            ctx.env.emit(n);
        }
        let marks = sc_timing::ctx::dont_touch_marks(ctx)?;
        let roots = super::model::Roots::of_trees(&snap.design, &a);
        let build_phase = ctx.env.live.phase("build");
        let (mut todo, depth) = jobs(&snap, ctx.db.id(), &a, &timer);
        root_slews(&mut timer, &a, &mut todo, &ctx.env.job)?;
        for j in &mut todo {
            let t = &a.record.trees()[j.tree];
            j.root_drive = t.meta().parent_gate.and_then(|g| {
                let c = super::commit::own_cell(&snap.design, t.root())?;
                roots.get(PinId::new(g), c)
            });
        }
        // The model of the figures: each built stage as the timer of the knobs times it, on the
        // clock wire and in the delay mode of the knobs (the timer of the checks has no wires and
        // reads the tables).
        let libs = snap.design.libs.clone().ok_or_else(|| {
            Diagnostic::new(sc_ctree::codes::NO_LIBRARY, "the design has no library set")
        })?;
        let tk = sc_timing::TimingKnobs::from_values(&ctx.env.knobs)?;
        let wk = sc_timing::WireKnobs::from_values(&ctx.env.knobs)?;
        let wctx = sc_timing::para::wire_ctx(&libs, &tk, &wk)?;
        let delay_mode =
            sc_timing::delay::DelayMode::from_knob(&tk.delay_calc).ok_or_else(|| {
                Diagnostic::new(INTERNAL, format!("unknown delay mode `{}`", tk.delay_calc))
            })?;
        let timer = timer;
        let model = super::model::Timed {
            base: &cells.model,
            calc: timer.stage_calc_on(
                sc_timing::Scenario(0),
                sc_timing::stage::StageWire::Clock,
                &wctx,
                delay_mode,
            )?,
            cells: &cells,
            roots: &roots,
        };
        // The free sites of the buffers that gates drive alone. The notes of the placement
        // model are those of the model of the commit, which emits them.
        let (mut sites, _) = super::sites::Sites::new(&snap, &a, &cells, &ctx.env.job)?;
        let made = build_all(
            &snap,
            &a,
            todo,
            &depth,
            &cells,
            &model,
            &roots,
            &lim,
            &marks,
            &ctx.env.job,
            k.builder == "level_cluster",
            &ctx.env.live,
            Some(&sites),
        )?;
        drop(build_phase);
        let user = super::record_of(ctx).user_arc();
        let meta_knobs = tree_knobs(&k, &ck);
        // One edit of the design with the trees `made`, committed; the trees then carry the
        // places where their buffers landed, and a later commit puts a buffer planned at such a
        // place on the same site again (`legal`).
        let commit = |ctx: &mut Ctx, made: &mut [Made]| -> Result<f64, Diagnostic> {
            let env = &mut ctx.env;
            let mut t = ctx.db.begin();
            let edited = edit(
                env,
                &mut t,
                &Edit {
                    snap: &snap,
                    a: &a,
                    made,
                    cells: &cells,
                    sources: &sources,
                    kept: &kept,
                    user: user.clone(),
                    knobs: meta_knobs.clone(),
                    existing,
                    marks: marks.clone(),
                    max_move_um: k.max_buffer_move_um,
                    builder: k.builder.clone(),
                    skew: k.skew_target_ps,
                    timer: &timer,
                    lim,
                    model: &model,
                },
            );
            match edited {
                Ok((disp, landed)) => {
                    let _ = t.commit("cts.build");
                    super::close::snap(made, &landed, &model, &lim);
                    Ok(disp)
                }
                Err(e) => {
                    drop(t);
                    Err(e)
                }
            }
        };
        // Across gates on the model: a gate input its tree leaves early is made up below it.
        let (mut made, left) = if k.builder == "level_cluster" {
            super::close::balance(&a, &made, &model, &lim, Some(&sites), &ctx.env.job)?
        } else {
            let n = made.len();
            (made, vec![super::close::Residual::default(); n])
        };
        super::close::take_sites(&mut made, &mut sites, &model, &lim);
        let parent = super::close::parents(&a, &made);
        let planned = super::close::local(&made, &model);
        let disp = commit(ctx, &mut made)?;
        let legal = super::close::local(&made, &model);
        let mut out = BuildOut {
            trees: made.len() as u64,
            removed: existing,
            model_latency_min_ps: f64::INFINITY,
            ..BuildOut::default()
        };
        let (mut slew_over, mut cap_over, mut over) = (0u64, 0u64, 0u64);
        let mut worst_slew: f64 = 0.0;
        let dbu_per_um = timer.dbu_per_um().unwrap_or(1000.0);
        let none = vec![0.0; made.len()];
        let start_planned = super::close::starts(&made, &parent, &planned, &none);
        let start_legal = super::close::starts(&made, &parent, &legal, &none);
        let stems =
            sc_kernel::map_range(made.len(), |k| super::close::root_stage(&made[k], &model));
        for (k, m) in made.iter().enumerate() {
            let own: Vec<usize> = (0..m.sinks.len()).filter(|&s| !m.sinks[s].direct).collect();
            let own = if own.is_empty() {
                (0..m.sinks.len()).collect()
            } else {
                own
            };
            let shift = |from: f64, to: f64| -> f64 {
                let moved: Vec<f64> = own
                    .iter()
                    .map(|&s| (to + legal[k][s]) - (from + planned[k][s]))
                    .filter(|d| d.is_finite())
                    .collect();
                #[allow(
                    clippy::cast_precision_loss,
                    reason = "a mean over the sinks of a tree"
                )]
                let mean = if moved.is_empty() {
                    0.0
                } else {
                    moved.iter().sum::<f64>() / moved.len() as f64
                };
                mean
            };
            let snap_shift_ps = shift(start_planned[k], start_legal[k]);
            let snap_shift_own_ps = shift(0.0, 0.0);
            #[allow(clippy::cast_precision_loss, reason = "a length in um")]
            let stem_um = stems[k].0 as f64 / dbu_per_um;
            out.per_tree.push(TreeBuilt {
                root: sc_ctree::netlist::obj_name(&snap.design, a.record.trees()[m.tree].root()),
                sinks: m.sinks.len() as u64,
                buffers: u64::from(m.ev.buffers),
                clusters: u64::from(m.built.clusters),
                model_latency_min_ps: if m.sinks.is_empty() { 0.0 } else { m.ev.min_ps },
                model_latency_max_ps: if m.sinks.is_empty() { 0.0 } else { m.ev.max_ps },
                gated: parent[k].is_some(),
                need_ps: left[k].need_ps,
                achieved_ps: left[k].achieved_ps,
                residual_ps: left[k].residual_ps,
                resolution_ps: left[k].resolution_ps,
                in_gap: left[k].in_gap(),
                snap_shift_ps,
                snap_shift_own_ps,
                stem_um,
                stem_ps: stems[k].1,
            });
            out.sinks += m.sinks.len() as u64;
            out.buffers += u64::from(m.ev.buffers);
            out.clusters += u64::from(m.built.clusters);
            out.area_um2 += m.ev.area_um2;
            out.wire_dbu += m.ev.wire_dbu;
            out.detour_dbu += m.ev.detour_dbu;
            if !m.sinks.is_empty() {
                out.model_latency_max_ps = out.model_latency_max_ps.max(m.ev.max_ps);
                out.model_latency_min_ps = out.model_latency_min_ps.min(m.ev.min_ps);
                let lo =
                    m.ev.latency
                        .iter()
                        .zip(&m.sinks)
                        .filter(|(l, s)| l.is_finite() && !s.direct)
                        .map(|(l, _)| *l)
                        .fold(f64::INFINITY, f64::min);
                if lo.is_finite() {
                    out.model_skew_ps = out.model_skew_ps.max(m.ev.max_ps - lo);
                }
            }
            slew_over += u64::from(m.ev.slew_over);
            cap_over += u64::from(m.ev.cap_over);
            over += u64::from(m.built.over_limit);
            worst_slew = worst_slew.max(m.ev.worst_slew_ps);
        }
        if !out.model_latency_min_ps.is_finite() {
            out.model_latency_min_ps = 0.0;
        }
        let met: Vec<f64> = left.iter().map(|f| -f.miss_ps()).collect();
        out.model_global_skew_balanced_ps =
            super::close::spread(&super::close::global(&made, &parent, &planned, &none));
        out.model_global_skew_ps =
            super::close::spread(&super::close::global(&made, &parent, &legal, &none));
        out.model_global_skew_needs_met_ps =
            super::close::spread(&super::close::global(&made, &parent, &legal, &met));
        if slew_over + cap_over + over > 0 {
            ctx.env.emit(Diagnostic::new(
                OVER_LIMIT,
                format!(
                    "{slew_over} stage leaves above the slew limit of {} ps (worst {worst_slew:.1} ps), {cap_over} buffers above their capacitance limit, {over} merges or clusters the strongest cell does not drive within the limits",
                    lim.max_slew_ps
                ),
            ));
        }
        out.legal_max_disp_dbu = disp;
        // Serial: `report` takes the trees in parallel; this is one maximum over the trees.
        let snap = ctx.db.snapshot();
        if let Some(rec) = ClockTreeRecord::of(&snap.design) {
            out.buffer_levels = sc_ctree::report::report(&snap.design, rec)?
                .iter()
                .map(|r| r.levels)
                .max()
                .unwrap_or(0);
        }
        build_metrics(ctx, &out);
        Ok(out)
    }
}

/// The metrics of `cts.build`.
#[allow(clippy::cast_precision_loss, reason = "counts for metrics")]
fn build_metrics(ctx: &mut Ctx, out: &BuildOut) {
    let ev = &mut ctx.env.events;
    ev.metric(None, "cts.build.trees", out.trees as f64);
    ev.metric(None, "cts.build.sinks", out.sinks as f64);
    ev.metric(None, "cts.build.buffers", out.buffers as f64);
    ev.metric(None, "cts.build.clusters", out.clusters as f64);
    ev.metric(None, "cts.build.area_um2", out.area_um2);
    ev.metric(None, "cts.build.wire_dbu", out.wire_dbu as f64);
    ev.metric(None, "cts.build.model_skew_ps", out.model_skew_ps);
    ev.metric(
        None,
        "cts.build.model_latency_max_ps",
        out.model_latency_max_ps,
    );
}

/// The slew at the root pin of each tree that no gate drives (a clock port, the source of a
/// generated clock), as the timer gives the clock there: the late rising slew, 0 for an ideal
/// clock. The trees below gates take the slew of the gate's output in `build_all`.
fn root_slews(
    timer: &mut sc_timing::Timer,
    a: &Adopted,
    todo: &mut [super::commit::Job],
    job: &sc_kernel::Job,
) -> Result<(), Diagnostic> {
    let trees = a.record.trees();
    let none = sc_timing::VertexId(u32::MAX);
    let tops: Vec<usize> = (0..todo.len())
        .filter(|&i| trees[todo[i].tree].meta().parent_gate.is_none())
        .collect();
    let verts: Vec<sc_timing::VertexId> = tops
        .iter()
        .map(|&i| match trees[todo[i].tree].root() {
            Obj::Pin(p) => timer.pin_vertex(p).unwrap_or(none),
            Obj::Port(p) => timer.port_vertex(p).map_or(none, sc_timing::VertexId),
            Obj::Point => none,
        })
        .collect();
    let at_pins = timer.clock_pin_times(sc_timing::Scenario(0), &verts, job)?;
    for (&i, t) in tops.iter().zip(at_pins) {
        for rf in sc_timing::Rf::ALL {
            let s = t.map_or(0.0, |t| t.slew[sc_timing::El::Late.idx()][rf.idx()]);
            todo[i].root_slew[rf.idx()] = if s.is_finite() { s } else { 0.0 };
        }
    }
    Ok(())
}

/// What the edit reads.
pub(super) struct Edit<'a> {
    snap: &'a Snapshot,
    pub(super) a: &'a Adopted,
    pub(super) made: &'a [Made],
    pub(super) cells: &'a Cells,
    sources: &'a [ClockSource],
    kept: &'a [PinId],
    user: Arc<UserData>,
    knobs: Vec<(String, String)>,
    existing: u64,
    max_move_um: f64,
    builder: String,
    skew: f64,
    /// The timer of the checks: the stage estimates of the clock gates.
    pub(super) timer: &'a sc_timing::Timer,
    /// The limits of the build.
    pub(super) lim: sc_cts::BuildLimits,
    /// The model of the build.
    pub(super) model: &'a super::model::Timed<'a>,
    /// The objects `set_dont_touch` marks.
    pub(super) marks: sc_db::dont_touch::DontTouch,
}

/// Where the committed buffers and the sinks landed: per tree of `made`, per built node, the
/// point of its input pin.
pub(super) type Landed = Vec<Vec<(usize, Point)>>;

/// The leaves (sinks and gates) of each tree of a record by root, and its repeater count.
fn shape(rec: &ClockTreeRecord) -> BTreeMap<Option<u64>, (Vec<Obj>, u64)> {
    let mut out = BTreeMap::new();
    for t in rec.trees() {
        let mut leaves = Vec::new();
        let mut reps = 0;
        for i in 0..t.len() {
            match t.role(i) {
                Role::Sink | Role::Gate => leaves.push(t.obj(i)),
                r if r.is_repeater() => reps += 1,
                _ => {}
            }
        }
        leaves.sort_unstable();
        out.insert(t.root().key(), (leaves, reps));
    }
    out
}

/// The input pin of the new buffer `inst` of cell `cell`.
fn input_pin(t: &Txn<'_>, inst: InstId, cells: &Cells, cell: usize) -> Option<PinId> {
    let d = t.design();
    let libs = d.libs.as_deref()?;
    let m = libs.master(cells.ids[cell]);
    let rep = m.repeater()?;
    let want = m.pins.get(usize::from(rep.input))?.name.as_str();
    d.pins_of(inst)
        .into_iter()
        .find(|&p| t.name(*d.pins.port.get(p.raw())) == want)
}

/// The edit of `cts.build` in `t`: removal of the old repeaters, the buffers and moves of every
/// tree, their placement and legalisation, the self-check and the record. Returns the largest
/// move of legalisation.
#[allow(clippy::too_many_lines, reason = "the steps of the edit in order")]
fn edit(
    env: &mut sc_kernel::Env,
    t: &mut Txn<'_>,
    e: &Edit<'_>,
) -> Result<(f64, Landed), Diagnostic> {
    let d0 = &e.snap.design;
    let libs = d0.libs.clone().ok_or_else(|| {
        Diagnostic::new(sc_ctree::codes::NO_LIBRARY, "the design has no library set")
    })?;
    let top = d0.top.ok_or_else(|| {
        Diagnostic::new(sc_ctree::codes::NOT_FLAT, "the design has no top module")
    })?;
    {
        let _p = env.live.phase("commit");
        if e.existing > 0 {
            let plan = sc_ctree::remove::plan(d0, &e.a.record)?;
            // A marked repeater, or a net a marked tree root drives, cannot be rebuilt.
            let mut blocked = sc_opt::Blocked::default();
            for &i in &plan.insts {
                if e.marks.inst(i) {
                    blocked.add(sc_opt::Object::Inst(i), sc_opt::Fix::Remove);
                }
            }
            for &n in &plan.nets {
                if e.marks.net(n) {
                    blocked.add(sc_opt::Object::Net(n), sc_opt::Fix::Remove);
                }
            }
            if let Some(err) = blocked.refusal("cts.build", d0, d0) {
                return Err(err);
            }
            sc_ctree::remove::apply(t, &e.a.record, &plan)?;
        }
    }
    let trees = e.a.record.trees();
    // Plans in ascending order of their root nets.
    let mut order: Vec<(NetId, usize)> = Vec::with_capacity(e.made.len());
    for (k, m) in e.made.iter().enumerate() {
        let Some(n) = trees[m.tree].net(0) else {
            return Err(Diagnostic::new(INTERNAL, "a clock tree root drives no net"));
        };
        order.push((n, k));
        if e.marks.net(n) {
            let mut blocked = sc_opt::Blocked::default();
            blocked.add(sc_opt::Object::Net(n), sc_opt::Fix::Buffer);
            if let Some(err) = blocked.refusal("cts.build", d0, d0) {
                return Err(err);
            }
        }
    }
    order.sort_unstable();
    let mut plans = Vec::with_capacity(order.len());
    let mut ports = Vec::with_capacity(order.len());
    for &(n, k) in &order {
        let (p, pr) = plan_of(&e.made[k], n, top, e.cells);
        plans.push(p);
        ports.push(pr);
    }
    let mut names = sc_opt::Names::scan(t.design(), &[top]);
    let applied = sc_opt::apply(
        t,
        &libs,
        &mut names,
        &plans,
        &[],
        sc_db::InstOrigin::Netlist,
        &e.marks,
    )?;
    // Ports, and the buffers with their nets, in plan order.
    let mut base = 0;
    let mut bufs: Vec<(usize, usize, InstId, NetId, usize)> = Vec::new();
    let mut b = 0;
    for (pi, &(_, k)) in order.iter().enumerate() {
        let net = |r: NetRef| match r {
            NetRef::Existing(n) => Some(n),
            NetRef::New(j) => applied.nets.get(base + j as usize).copied(),
        };
        for &(port, r) in &ports[pi] {
            t.connect_port(port, net(r))?;
        }
        let mut j = 0;
        for (i, v) in e.made[k].built.nodes.iter().enumerate() {
            if let NodeKind::Buffer(c) = v.kind {
                let pb = &plans[pi].buffers[j];
                j += 1;
                let Some(&(inst, _)) = applied.buffers.get(b) else {
                    return Err(Diagnostic::new(INTERNAL, "fewer buffers made than planned"));
                };
                let onet = net(pb.output)
                    .ok_or_else(|| Diagnostic::new(INTERNAL, "a planned net was not made"))?;
                bufs.push((k, i, inst, onet, usize::from(c)));
                b += 1;
            }
        }
        base += plans[pi].nets.len();
    }
    // Each buffer with its input pin at the planned point; the buffer a gate drives alone on
    // the site the build took for it.
    let mut pinned: BTreeSet<InstId> = BTreeSet::new();
    for &(k, i, inst, _, c) in &bufs {
        if let Some((j, s)) = e.made[k].site
            && j == i
        {
            t.place(inst, s.origin, s.orient, PlaceStatus::Placed)?;
            pinned.insert(inst);
            continue;
        }
        let at = e.made[k].built.nodes[i].at;
        let off = e.cells.in_off[c];
        let origin = Point {
            x: at.x.saturating_sub(off.x),
            y: at.y.saturating_sub(off.y),
        };
        t.place(inst, origin, Orient::N, PlaceStatus::Placed)?;
    }
    // A clock gate whose output stage breaks the slew limit with the buffers at their planned
    // points takes a stronger cell; it keeps its origin and is placed with the buffers.
    let resized = super::gates::size(env, t, &libs, e, &bufs)?;
    // The new buffers and the resized gates go on the sites at their points; the cells they
    // land on and the cells around those move to make room.
    let disp = {
        let _p = env.live.phase("legalize");
        let lsnap = Snapshot {
            design: t.design().clone(),
            epoch: e.snap.epoch,
        };
        let (model, notes) = PlaceModel::build(&lsnap, &env.job)?;
        for n in notes {
            env.emit(n);
        }
        let new: BTreeSet<InstId> = bufs.iter().map(|b| b.2).collect();
        let sized: BTreeSet<InstId> = resized.iter().copied().collect();
        // The other clock gates (and kept inverters) stay where they are.
        let mut gates: BTreeSet<InstId> = BTreeSet::new();
        for tr in e.a.record.trees() {
            for i in 0..tr.len() {
                if tr.role(i) == Role::Gate
                    && let Obj::Pin(pin) = tr.obj(i)
                    && let Some((_, _, inst)) = super::build::master_pin(&lsnap.design, pin)
                    && !sized.contains(&inst)
                {
                    gates.insert(inst);
                }
            }
        }
        let flag = |f: &dyn Fn(InstId) -> bool| -> Vec<bool> {
            model
                .objs
                .src
                .iter()
                .map(|s| matches!(s, ObjSrc::Inst(i) if f(*i)))
                .collect()
        };
        let only = flag(&|i| (new.contains(&i) && !pinned.contains(&i)) || sized.contains(&i));
        let keep = flag(&|i| gates.contains(&i) || pinned.contains(&i));
        let on_site = flag(&|i| pinned.contains(&i));
        let p = place_clock_cells(env, &model, &only, &keep, &on_site)?;
        for (oi, src) in model.objs.src.iter().enumerate() {
            if let ObjSrc::Inst(inst) = src
                && model.objs.movable[oi]
                && p.moved(&model, oi)
            {
                t.place(*inst, p.pos[oi], p.orient[oi], PlaceStatus::Placed)?;
            }
        }
        let moves = buffer_moves(&model, &only, &p.pos);
        check_clock_moves(
            env,
            &moves,
            p.logic.as_deref(),
            i64::from(model.rows.height),
            e.max_move_um,
            f64::from(libs.dbu_per_micron()),
        )?;
        // The largest Euclidean move of a buffer, as legalisation reports it.
        moves
            .iter()
            .filter(|(m, _)| matches!(model.objs.src[m.obj], ObjSrc::Inst(i) if new.contains(&i)))
            .map(|(m, _)| {
                let dx = f64::from(m.to.x) - f64::from(m.from.x);
                let dy = f64::from(m.to.y) - f64::from(m.from.y);
                dx.hypot(dy)
            })
            .fold(0.0, f64::max)
    };
    // The self-check: the netlist traced again gives the built trees.
    let again = sc_ctree::adopt_stopping_at(t.design(), e.sources, e.user.clone(), e.kept)?;
    let want = {
        let mut w = BTreeMap::new();
        for m in e.made {
            let mut leaves: Vec<Obj> = m.objs.iter().map(|o| o.0).collect();
            leaves.sort_unstable();
            w.insert(
                trees[m.tree].root().key(),
                (leaves, u64::from(m.ev.buffers)),
            );
        }
        w
    };
    let got = shape(&again.record);
    if got != want {
        let first = want
            .iter()
            .find(|(r, v)| got.get(*r) != Some(*v))
            .map_or_else(|| "a tree the build did not make".to_owned(), |(r, (l, b))| {
                format!(
                    "the tree of root key {r:?} should have {} leaves and {b} buffers; the netlist gives {:?}",
                    l.len(),
                    got.get(r).map(|g| (g.0.len(), g.1))
                )
            });
        return Err(Diagnostic::new(SELF_CHECK, first));
    }
    // The record: per built buffer its input pin, output net and the place of its input pin.
    let d = t.design();
    let mut per_tree: Vec<BTreeMap<usize, (PinId, NetId, Point)>> =
        vec![BTreeMap::new(); e.made.len()];
    let mut landed: Landed = vec![Vec::new(); e.made.len()];
    for &(k, i, inst, onet, c) in &bufs {
        let pin = input_pin(t, inst, e.cells, c)
            .ok_or_else(|| Diagnostic::new(INTERNAL, "a new buffer has no input pin"))?;
        let m = libs.master(e.cells.ids[c]);
        let rep = m
            .repeater()
            .ok_or_else(|| Diagnostic::new(INTERNAL, "a clock cell is no buffer"))?;
        let origin = Point {
            x: *d.insts.x.get(inst.raw()),
            y: *d.insts.y.get(inst.raw()),
        };
        let orient = *d.insts.orient.get(inst.raw());
        let at = m
            .pin_point(usize::from(rep.input), origin, orient)
            .unwrap_or(origin);
        per_tree[k].insert(i, (pin, onet, at));
        landed[k].push((i, at));
    }
    // The sinks where the placement left them: the cells around the clock cells move.
    for (k, m) in e.made.iter().enumerate() {
        for (i, v) in m.built.nodes.iter().enumerate() {
            let NodeKind::Sink(s) = v.kind else { continue };
            let Some(&(Obj::Pin(p), _)) = m.objs.get(s as usize) else {
                continue;
            };
            let Some((master, pin, inst)) = super::build::master_pin(d, p) else {
                continue;
            };
            let origin = Point {
                x: *d.insts.x.get(inst.raw()),
                y: *d.insts.y.get(inst.raw()),
            };
            if let Some(at) = master.pin_point(pin, origin, *d.insts.orient.get(inst.raw())) {
                landed[k].push((i, at));
            }
        }
    }
    let mut built_trees = Vec::with_capacity(e.made.len());
    for (k, m) in e.made.iter().enumerate() {
        let src = &trees[m.tree];
        let nodes = record_nodes(m, src, &per_tree[k]);
        let meta = TreeMeta {
            clocks: src.meta().clocks.clone(),
            parent_gate: src.meta().parent_gate,
            builder: format!("{} 1", e.builder),
            scenario: 0,
            target_skew_ps: Some(e.skew),
            knobs: e.knobs.clone(),
        };
        let tree = Tree::new(meta, &nodes).map_err(|why| {
            Diagnostic::new(
                INTERNAL,
                format!("a built tree is not a record tree: {why}"),
            )
        })?;
        built_trees.push(Arc::new(tree));
    }
    let rec = ClockTreeRecord::live(built_trees, e.user.clone()).map_err(|why| {
        Diagnostic::new(INTERNAL, format!("the built trees are not a record: {why}"))
    })?;
    t.set_extension(Arc::new(rec))?;
    Ok((disp, landed))
}
