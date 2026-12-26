//! `route.diodes`: places antenna diodes at the gates that the jumper repair leaves over the
//! limit. The count per net comes from `sc_route::diodes` (the ratio model of `sc_drc::antenna`
//! with the diffusion of the diodes added); the places come from the free row sites of
//! `sc_place::FreeSites`, and the cells around a diode that finds none within reach move by
//! the window scope of legalisation. The wiring stays as it is; `route.eco` routes the changed
//! nets afterwards.

#![allow(
    clippy::many_single_char_names,
    clippy::cast_precision_loss,
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    reason = "coordinates and sizes of a layout (w, h, d), counts far below 2^52, a rank of a list"
)]

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;

use sc_api::command::{Command, CommandKind, CommandMeta, Example, Stability};
use sc_api::diag::Diagnostic;
use sc_api::fact::Fact;
use sc_core::geom::{Orient, Point};
use sc_core::id::{InstId, LibCellId, NetId};
use sc_db::library::{MasterClass, PinDirection};
use sc_db::{Design, LibSet, MasterRef, PlaceStatus, RouteKind, Snapshot};
use sc_drc::antenna::{self, AntennaTech, tech::at_or_below};
use sc_format::IO0002;
use sc_kernel::Ctx;
use sc_place::{FreeSites, ObjSrc, PlaceModel, Scope, Window, legalize_weighted};
use sc_route::codes::{
    DIODE_AMBIGUOUS, DIODE_FILLERS, DIODE_LEFT, DIODE_NO_CELL, DIODE_NO_DIFFUSION, DIODE_NO_WIRING,
    DIODE_NOT_LEGAL, DIODE_PARAM, DIODE_REMAINS, DIODE_UNKNOWN_CELL, DIODES_INSERTED,
};
use sc_route::diodes::{Diode, DiodeCell, Reason, plan};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::check::RequireParam;

pub(super) fn add(reg: &mut dyn sc_api::command::Registry<sc_kernel::Ctx>) {
    reg.add(Box::new(DiodesCmd));
}

/// The parameters of `route.diodes`.
#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct DiodesParams {
    /// Whether a gate that keeps its violation fails the step (`clean`) or is only reported
    /// (`report`). There is no default.
    pub require: RequireParam,
    /// How far from its gate a diode may sit on a free site before the cells around it move,
    /// in microns (the Manhattan distance of the centre of the diode to the pad of the gate).
    /// There is no default; 0 lets a cell move for every diode that has no site at its gate.
    pub reach_um: f64,
    /// The antenna cell to use. Needed when the library has more than one antenna cell with a
    /// diffusion area.
    #[serde(default)]
    pub cell: Option<String>,
    /// What to do with filler cells (class `CORE SPACER`, no connected pin), which take every
    /// free site: `refuse` stops with `RTE0067`, `remove` deletes them in the same transaction
    /// as the diodes (`finish.fillers` fills the free sites again afterwards). There is no
    /// default.
    pub fillers: FillersParam,
    /// A file for every gate that keeps a violation, one line each: net, layer, oxide model,
    /// gate and the reason, sorted by net name, layer and gate.
    #[serde(default)]
    pub left_out: Option<String>,
}

/// What `route.diodes` does with filler cells.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum FillersParam {
    /// Stop with an error when the design has fillers.
    Refuse,
    /// Delete the fillers.
    Remove,
}

/// A distance distribution in microns.
#[derive(Debug, Default, Serialize, JsonSchema)]
pub struct Spread {
    /// The median.
    pub median: f64,
    /// The 90th percentile (nearest rank).
    pub p90: f64,
    /// The largest.
    pub max: f64,
}

/// The output of `route.diodes`.
#[derive(Debug, Serialize, JsonSchema)]
pub struct DiodesOut {
    /// The violations before (one per gate, layer, oxide model and kind).
    pub violations_before: u64,
    /// The antenna cell used; empty when there was nothing to do.
    pub cell: String,
    /// The filler cells deleted (`fillers = remove`).
    pub fillers_removed: u64,
    /// The nets that got a diode.
    pub nets_changed: u64,
    /// The gates a diode serves (the gate a diode was added for; gates in the same partial
    /// net share it).
    pub gates_served: u64,
    /// The diodes added.
    pub diodes: u64,
    /// The area of the diodes added in square microns.
    pub diode_area_um2: f64,
    /// The diodes on a free site within reach, no cell moved for them.
    pub placed_free: u64,
    /// The diodes that needed the cells around them to move.
    pub placed_moved: u64,
    /// The existing cells that moved.
    pub cells_moved: u64,
    /// The nets with a pin on a cell that moved.
    pub nets_of_moved_cells: u64,
    /// The distance of the diodes from their gates.
    pub distance_um: Spread,
    /// The cell area over the row area before.
    pub density_before: f64,
    /// The cell area over the row area after.
    pub density_after: f64,
    /// The gates that keep a violation, by reason.
    pub gates_left: BTreeMap<String, u64>,
    /// The nets that got a diode, by name: the wiring of these nets must be routed again.
    pub nets: Vec<String>,
    /// The nets with a pin on a cell that moved, by name.
    pub nets_of_moved: Vec<String>,
}

pub(super) struct DiodesCmd;

/// The antenna cell the library gives: the cell, its diode pin and the diffusion area.
struct Chosen {
    cell: LibCellId,
    pin: String,
    diff_um2: f64,
    size: Point,
    name: String,
}

/// The diffusion of the diode pin of a master, when it has one: an input pin with no gate area
/// and a diffusion area above zero.
fn diode_pin(m: &sc_db::library::Master, layers: usize) -> Option<(String, f64)> {
    m.pins.iter().find_map(|p| {
        let gate = p
            .antenna
            .models
            .iter()
            .any(|x| x.gate_area.iter().any(|a| a.area_um2 > 0.0));
        let diff = at_or_below(&p.antenna.diff_area, layers);
        (p.direction == PinDirection::Input && !gate && diff > 0.0).then(|| (p.name.clone(), diff))
    })
}

fn choose(libs: &LibSet, named: Option<&str>) -> Result<Chosen, Diagnostic> {
    let layers = libs.layers().len();
    let mut all: Vec<LibCellId> = Vec::new();
    let mut usable: Vec<Chosen> = Vec::new();
    for i in 0..libs.cell_count() {
        let id = LibCellId::new(i);
        let m = libs.master(id);
        if m.class != MasterClass::CoreAntenna {
            continue;
        }
        all.push(id);
        if let Some((pin, diff_um2)) = diode_pin(m, layers) {
            usable.push(Chosen {
                cell: id,
                pin,
                diff_um2,
                size: m.size,
                name: m.name.clone(),
            });
        }
    }
    if let Some(n) = named {
        let Some(id) = libs.cell(n) else {
            return Err(Diagnostic::new(
                DIODE_UNKNOWN_CELL,
                format!("`{n}` is not a cell of the library"),
            ));
        };
        return usable.into_iter().find(|c| c.cell == id).ok_or_else(|| {
            Diagnostic::new(
                DIODE_NO_DIFFUSION,
                format!(
                    "`{n}` is not an antenna cell with an input pin that has a diffusion area and no gate area"
                ),
            )
        });
    }
    if all.is_empty() {
        return Err(Diagnostic::new(
            DIODE_NO_CELL,
            "the library has no cell of class CORE ANTENNACELL",
        ));
    }
    match usable.len() {
        0 => Err(Diagnostic::new(
            DIODE_NO_DIFFUSION,
            format!(
                "the antenna cell `{}` has no input pin with ANTENNADIFFAREA above zero and no gate area, so the antenna check cannot count it",
                libs.master(all[0]).name
            ),
        )),
        1 => Ok(usable.remove(0)),
        _ => Err(Diagnostic::new(
            DIODE_AMBIGUOUS,
            format!(
                "the library has {} antenna cells with a diffusion area ({}); name one with `cell`",
                usable.len(),
                usable
                    .iter()
                    .map(|c| c.name.as_str())
                    .collect::<Vec<_>>()
                    .join(", ")
            ),
        )),
    }
}

/// The filler cells of the design: the instance rows of the cells of class `CORE SPACER` that
/// have no connected pin.
fn fillers(d: &Design, libs: &LibSet) -> Vec<u32> {
    (0..d.insts.len())
        .filter(|&r| *d.insts.alive.get(r))
        .filter(|&r| {
            matches!(*d.insts.master.get(r), MasterRef::LibCell(c)
                if c.raw() < libs.cell_count() && libs.master(c).class == MasterClass::CoreSpacer)
        })
        .filter(|&r| {
            d.pins_of(InstId::new(r))
                .iter()
                .all(|p| d.pins.net.get(p.raw()).is_none())
        })
        .collect()
}

/// The number after the highest `prefix<n>` instance name of the design, 0 when there is none.
fn next_serial(d: &Design, prefix: &str) -> u64 {
    (0..d.insts.len())
        .filter(|&r| *d.insts.alive.get(r))
        .filter_map(|r| d.inst_local(r).strip_prefix(prefix)?.parse::<u64>().ok())
        .max()
        .map_or(0, |n| n + 1)
}

/// The cell area over the row area of a model, and the cell area in square microns.
fn density(m: &PlaceModel) -> f64 {
    let cells: f64 = (0..m.objs.len())
        .filter(|&i| matches!(m.objs.src[i], ObjSrc::Inst(_)))
        .map(|i| f64::from(m.objs.w[i]) * f64::from(m.objs.h[i]))
        .sum();
    let rows: f64 = m
        .rows
        .rows
        .iter()
        .map(|s| f64::from(s.x_hi - s.x_lo) * f64::from(m.rows.height))
        .sum();
    if rows > 0.0 { cells / rows } else { 0.0 }
}

fn spread(mut v: Vec<i64>, dbu_per_um: f64) -> Spread {
    if v.is_empty() {
        return Spread::default();
    }
    v.sort_unstable();
    let at = |q: f64| {
        let k = ((v.len() as f64 * q).ceil() as usize).clamp(1, v.len()) - 1;
        v[k] as f64 / dbu_per_um
    };
    Spread {
        median: at(0.5),
        p90: at(0.9),
        max: v[v.len() - 1] as f64 / dbu_per_um,
    }
}

/// Writes the gates left, one line each, when a file is asked for.
fn write_left(
    path: Option<&str>,
    libs: &LibSet,
    rows: &[(String, u16, u8, String, Reason)],
) -> Result<(), Diagnostic> {
    let Some(path) = path else { return Ok(()) };
    let text = left_text(libs, rows);
    std::fs::write(path, text)
        .map_err(|e| Diagnostic::new(IO0002, format!("cannot write {path}: {e}")))
}

/// Writes the file of the gates left next to its path, to be renamed once the commit is done:
/// the only step after the commit that can fail is the rename.
fn stage_left(
    path: Option<&str>,
    libs: &LibSet,
    rows: &[(String, u16, u8, String, Reason)],
) -> Result<Option<(String, String)>, Diagnostic> {
    let Some(path) = path else { return Ok(None) };
    let part = format!("{path}.part");
    std::fs::write(&part, left_text(libs, rows))
        .map_err(|e| Diagnostic::new(IO0002, format!("cannot write {part}: {e}")))?;
    Ok(Some((part, path.to_owned())))
}

fn left_text(libs: &LibSet, rows: &[(String, u16, u8, String, Reason)]) -> String {
    let mut text = String::from("net\tlayer\toxide\tgate\treason\n");
    for (net, layer, oxide, gate, reason) in rows {
        let _ = writeln!(
            text,
            "{net}\t{}\t{oxide}\t{gate}\t{}",
            super::check::layer_name(libs, *layer),
            reason.name()
        );
    }
    text
}

/// A diode with the place chosen for it.
struct Placed {
    d: Diode,
    origin: Point,
    orient: Orient,
    /// True when the cells around it may have to move.
    moved: bool,
}

impl Command<Ctx> for DiodesCmd {
    type Params = DiodesParams;
    type Output = DiodesOut;

    fn meta(&self) -> CommandMeta {
        CommandMeta::new(
            "route.diodes",
            "Place antenna diodes at the gates the jumper repair cannot fix",
            CommandKind::Mutation,
            Stability::Experimental,
            &[],
            &[],
        )
        .with_outputs(&["left_out"])
        .with_plain_strings(&["cell"])
        .with_phases(&["gather", "check", "plan", "model", "place", "legalize", "commit"])
        .with_description(
            "Adds an antenna diode to every partial net whose gates are over their antenna limit (as `route.antenna_check` finds them), and connects it to the net of the gate. A diode adds its diffusion area to the partial net, which raises the limit of the ratios. For each net the fewest diodes are added that bring every violating gate to 98 percent of its limit or less, found with the ratio model of the check itself with the diffusion of the diodes added; gates in the same partial net share a diode. The diode joins the net on the layer of the violation or below, so the wiring that connects it must stay at or below that layer.\n\n\
            The diode goes to the free row site nearest to the gate. A site within `reach_um` of the pad of the gate (Manhattan distance of the centre of the diode) is taken as it is and no cell moves. Where there is none, the diode goes to the nearest row site, and the cells around it move to make room by the window scope of `place.legalize` (Abacus in a window, the diode held near its place); fixed cells and the cells of a live clock tree never move. A gate with no row space for its diode keeps its violation as `no_place`. The diode cell is the one cell of class `CORE ANTENNACELL` of the library with an input pin that has `ANTENNADIFFAREA` and no gate area; `cell` names it when there are several. Filler cells (class `CORE SPACER`, no connected pin) take every free site: `fillers` is `refuse` (an error, `RTE0067`) or `remove` (they are deleted in the same transaction, and `finish.fillers` fills the free sites again afterwards).\n\n\
            No wire is changed. The wiring of the nets named in `nets` does not reach the new pins, and the wiring of the nets named in `nets_of_moved` does not reach the pins of cells that moved: route them with `route.eco`. A gate that no diode fixes is reported with its reason (`RTE0068`: `no_place`, `no_effect`, `too_many`). `require` is `clean` (a gate left is an error, `RTE0069`, and the design is unchanged) or `report`. `left_out` writes the gates left. The step invalidates the parasitics.",
        )
        .with_examples(const { &[Example::script(
            "Place antenna diodes in a routed DEF after the jumper repair",
            r"lib.load -corner tt -sclib out/help/hd.sclib -label load
io.read_placed_def -def bench/reference/routed-def/routed.def -label place
route.antenna -require report -label jumpers
route.diodes -require report -reach_um 10 -fillers refuse -label diodes
",
        )]})
        .with_see_also(&["route.antenna", "route.antenna_check", "place.legalize", "finish.fillers"])
        .with_diagnostics(&[
            "RTE0063", "RTE0064", "RTE0065", "RTE0066", "RTE0067", "RTE0068", "RTE0069",
            "RTE0070", "RTE0071", "RTE0072", "RTE0073", "DRC0102", "DRC0103", "DRC0104", "DRC0105",
            "DRC0210", "DRC0211", "DRC0212", "DRC0213", "DRC0214", "DRC0215", "DRC0216",
            "DRC0217", "IO0002", "KRN0002", "KRN0003",
        ])
        .with_facts(
            &[Fact::Library, Fact::Netlist, Fact::Floorplan, Fact::Placed],
            &[],
            &[Fact::Parasitics],
        )
    }

    fn run(&self, ctx: &mut Ctx, p: DiodesParams) -> Result<DiodesOut, Diagnostic> {
        let snap = ctx.db.snapshot();
        let d = &snap.design;
        let libs = check_inputs(&p, d)?;
        let job = ctx.env.job.clone();
        let (g, c) = gather_check(ctx, d, libs, &job)?;
        let mut out = DiodesOut::at_start(c.counts.iter().flatten().sum());
        if c.rows.is_empty() {
            return Ok(out);
        }
        let diode = choose(libs, p.cell.as_deref())?;
        out.cell.clone_from(&diode.name);
        let fill = fillers(d, libs);
        if let (Some(&f), FillersParam::Refuse) = (fill.first(), p.fillers) {
            return Err(Diagnostic::new(
                DIODE_FILLERS,
                format!(
                    "the design has {} filler cells (first: {}) and no free site; run `route.diodes` before `finish.fillers` or with `fillers = remove`",
                    fill.len(),
                    d.inst_name(f)
                ),
            ));
        }
        let plans = plan_diodes(ctx, libs, &g, &c, &diode, &job)?;
        let dbu = f64::from(libs.dbu_per_micron());
        let reach = (p.reach_um * dbu).round() as i64;
        let (w, h) = (i64::from(diode.size.x), i64::from(diode.size.y));
        // The places, in net order and plan order: serial, sized by the diodes.
        // The transaction holds the deletion of the fillers; it is committed with the diodes,
        // and dropped (nothing changes) on every return before.
        let mut t = ctx.db.begin();
        for &f in &fill {
            t.delete_inst(InstId::new(f)).map_err(Diagnostic::from)?;
        }
        out.fillers_removed = fill.len() as u64;
        let (model, notes) = {
            let _p = ctx.env.live.phase("model");
            let msnap = Snapshot {
                design: t.design().clone(),
                epoch: snap.epoch,
            };
            PlaceModel::build(&msnap, &job)?
        };
        for n in notes {
            ctx.env.emit(n);
        }
        out.density_before = density(&model);
        let (mut free, mut rows_only) = site_maps(d, &model)?;
        let (placed, left) = {
            let _p = ctx.env.live.phase("place");
            pick_places(&plans, &mut free, &mut rows_only, (w, h), reach)
        };
        // The rows of a gate whose diode found no place stay as they were.
        let left_rows = left_rows_of(d, libs, &left, &mut out.gates_left);
        if !left_rows.is_empty() {
            let msg = left_message(&out, &left_rows);
            ctx.env.emit(Diagnostic::new(DIODE_LEFT, msg.clone()));
            if p.require == RequireParam::Clean {
                write_left(p.left_out.as_deref(), libs, &left_rows)?;
                return Err(Diagnostic::new(DIODE_REMAINS, msg));
            }
        }
        if placed.is_empty() {
            out.fillers_removed = 0;
            write_left(p.left_out.as_deref(), libs, &left_rows)?;
            return Ok(out);
        }
        // The commit: instances, connections, places, and the neighbours that move.
        let insts = add_diode_cells(&mut t, d, &placed, &diode)?;
        let mut fin = Finals {
            at: placed.iter().map(|pl| (pl.origin, pl.orient)).collect(),
            moved: Vec::new(),
        };
        let density_after = if placed.iter().any(|pl| pl.moved) {
            legalize_moved(&mut ctx.env, &mut t, snap.epoch, &placed, &insts, &mut fin)?
        } else {
            0.0
        };
        let dists = tally_placed(&mut out, t.design(), &placed, &fin, (w, h));
        out.diodes = placed.len() as u64;
        let cell_area = w as f64 * h as f64 / (dbu * dbu);
        out.diode_area_um2 = cell_area * out.diodes as f64;
        out.distance_um = spread(dists, dbu);
        out.density_after = if density_after > 0.0 {
            density_after
        } else {
            added_density(&model, out.density_before, (w, h), out.diodes)
        };
        let staged = stage_left(p.left_out.as_deref(), libs, &left_rows)?;
        {
            let _p = ctx.env.live.phase("commit");
            let _ = t.commit("route.diodes");
        }
        // The file describes the design that was changed.
        if let Some((part, path)) = staged {
            std::fs::rename(&part, &path)
                .map_err(|e| Diagnostic::new(IO0002, format!("cannot write {path}: {e}")))?;
        }
        record_metrics(&mut ctx.env.events, &out);
        ctx.env.emit(inserted_note(&out));
        Ok(out)
    }
}

/// The refusal of a bad reach, a design with no library set or no regular wiring; gives the
/// library set.
fn check_inputs<'a>(p: &DiodesParams, d: &'a Design) -> Result<&'a LibSet, Diagnostic> {
    if !(p.reach_um.is_finite() && p.reach_um >= 0.0) {
        return Err(Diagnostic::new(
            DIODE_PARAM,
            format!(
                "`reach_um` is {}, it must be a number of at least 0",
                p.reach_um
            ),
        ));
    }
    let Some(libs) = d.libs.as_deref() else {
        return Err(Diagnostic::new(
            sc_drc::codes::NO_LIBRARY,
            "the design has no library set",
        ));
    };
    let wired = (0..d.segs.len())
        .any(|r| *d.segs.alive.get(r) && *d.segs.kind.get(r) == RouteKind::Regular);
    if !wired {
        return Err(Diagnostic::new(
            DIODE_NO_WIRING,
            "the design has no regular wiring; run `route.detailed` or read a routed DEF",
        ));
    }
    Ok(libs)
}

/// The free sites of the model: with every cell an obstacle, and with only the cells of the
/// clock tree of `d` an obstacle.
fn site_maps(d: &Design, model: &PlaceModel) -> Result<(FreeSites, FreeSites), Diagnostic> {
    let all: Vec<bool> = model
        .objs
        .src
        .iter()
        .map(|s| matches!(s, ObjSrc::Inst(_)))
        .collect();
    let free = FreeSites::new(model, &all)?;
    let tree: BTreeSet<InstId> = sc_ctree::tree_cells(d).into_iter().collect();
    let tree_flags: Vec<bool> = model
        .objs
        .src
        .iter()
        .map(|s| matches!(s, ObjSrc::Inst(i) if tree.contains(i)))
        .collect();
    let rows_only = FreeSites::new(model, &tree_flags)?;
    Ok((free, rows_only))
}

/// Gathers the antenna data of the design and checks it, in the phases `gather` and `check`.
fn gather_check<'a>(
    ctx: &mut Ctx,
    d: &'a Design,
    libs: &'a LibSet,
    job: &sc_kernel::Job,
) -> Result<(antenna::Gathered<'a>, antenna::Checked), Diagnostic> {
    let g = {
        let _p = ctx.env.live.phase("gather");
        antenna::gather(d, libs, job)?
    };
    let c = {
        let _p = ctx.env.live.phase("check");
        antenna::check(&g, false, job)?
    };
    for n in &c.notes {
        ctx.env.emit(n.clone());
    }
    Ok((g, c))
}

/// The diodes of every net with a violation, in the phase `plan`.
fn plan_diodes(
    ctx: &mut Ctx,
    libs: &LibSet,
    g: &antenna::Gathered<'_>,
    c: &antenna::Checked,
    diode: &Chosen,
    job: &sc_kernel::Job,
) -> Result<Vec<sc_route::diodes::NetPlan>, Diagnostic> {
    let (at, notes) = AntennaTech::new(libs.layers(), libs.layer_rules(), libs.dbu_per_micron());
    for n in notes {
        ctx.env.emit(n);
    }
    let _p = ctx.env.live.phase("plan");
    plan(
        g,
        &at,
        DiodeCell {
            diff_um2: diode.diff_um2,
        },
        libs.layers().len(),
        &c.rows,
        job,
    )
}

/// The note of the diodes inserted.
fn inserted_note(out: &DiodesOut) -> Diagnostic {
    Diagnostic::new(
        DIODES_INSERTED,
        format!(
            "{} diodes `{}` for {} gates on {} nets ({} on a free site, {} with cells moved; {} cells moved, on {} nets); violations before {}; route the nets of `nets` and `nets_of_moved` with route.eco",
            out.diodes,
            out.cell,
            out.gates_served,
            out.nets_changed,
            out.placed_free,
            out.placed_moved,
            out.cells_moved,
            out.nets_of_moved_cells,
            out.violations_before
        ),
    )
}

impl DiodesOut {
    /// The output of a run that changes nothing: `violations` before and no diode.
    fn at_start(violations: u64) -> Self {
        Self {
            violations_before: violations,
            cell: String::new(),
            fillers_removed: 0,
            nets_changed: 0,
            gates_served: 0,
            diodes: 0,
            diode_area_um2: 0.0,
            placed_free: 0,
            placed_moved: 0,
            cells_moved: 0,
            nets_of_moved_cells: 0,
            distance_um: Spread::default(),
            density_before: 0.0,
            density_after: 0.0,
            gates_left: BTreeMap::new(),
            nets: Vec::new(),
            nets_of_moved: Vec::new(),
        }
    }
}

/// A gate that keeps its violation: net, layer, oxide model, instance, pin and reason.
type LeftGate = (u32, u16, u8, u32, u16, Reason);

/// The final places of the diodes and the cells that moved for them.
struct Finals {
    /// The origin and orientation of each diode, in the order of the places.
    at: Vec<(Point, Orient)>,
    /// The cells other than the diodes that moved.
    moved: Vec<InstId>,
}

/// The places of the diodes, in net order and plan order: serial, sized by the diodes. A diode
/// takes the free site nearest its gate when that is within `reach`, else the nearest row site
/// with the cells around it to move; a diode with no site is a gate left. `size` is the width
/// and height of the diode cell.
fn pick_places(
    plans: &[sc_route::diodes::NetPlan],
    free: &mut FreeSites,
    rows_only: &mut FreeSites,
    size: (i64, i64),
    reach: i64,
) -> (Vec<Placed>, Vec<LeftGate>) {
    let (w, h) = size;
    let mut left: Vec<LeftGate> = Vec::new();
    let mut placed: Vec<Placed> = Vec::new();
    for np in plans {
        for l in &np.left {
            left.push((l.net, l.layer, l.oxide, l.inst, l.pin, l.reason));
        }
        for dd in &np.diodes {
            let want = Point {
                x: dd.at.x.saturating_sub(i32::try_from(w / 2).unwrap_or(0)),
                y: dd.at.y.saturating_sub(i32::try_from(h / 2).unwrap_or(0)),
            };
            let dist = |o: Point| {
                (i64::from(o.x) + w / 2 - i64::from(dd.at.x)).abs()
                    + (i64::from(o.y) + h / 2 - i64::from(dd.at.y)).abs()
            };
            if let Some((o, orient)) = free.nearest(want, w)
                && dist(o) <= reach
                && free.take(o, w)
            {
                rows_only.take(o, w);
                placed.push(Placed {
                    d: *dd,
                    origin: o,
                    orient,
                    moved: false,
                });
                continue;
            }
            if let Some((o, orient)) = rows_only.nearest(want, w)
                && rows_only.take(o, w)
            {
                placed.push(Placed {
                    d: *dd,
                    origin: o,
                    orient,
                    moved: true,
                });
            } else {
                left.push((dd.net, dd.layer, dd.oxide, dd.inst, dd.pin, Reason::NoPlace));
            }
        }
    }
    (placed, left)
}

/// The rows of the gates left, sorted by net name, layer and gate, and the count per reason
/// added to `gates_left`. A gate with several diodes that found no place is one row (`left` is
/// sorted and made unique here).
fn left_rows_of(
    d: &Design,
    libs: &LibSet,
    left: &[LeftGate],
    gates_left: &mut BTreeMap<String, u64>,
) -> Vec<(String, u16, u8, String, Reason)> {
    let mut left = left.to_vec();
    left.sort_by_key(|l| (l.0, l.1, l.2, l.3, l.4, l.5));
    left.dedup();
    let mut left_rows: Vec<(String, u16, u8, String, Reason)> = Vec::new();
    for &(net, layer, oxide, inst, pin, reason) in &left {
        *gates_left.entry(reason.name().to_owned()).or_insert(0) += 1;
        let name = sc_io::def::write::net_name(d, NetId::new(net))
            .unwrap_or_else(|_| format!("net#{net}"));
        left_rows.push((
            name,
            layer,
            oxide,
            antenna::gate_name(d, libs, inst, pin),
            reason,
        ));
    }
    sc_kernel::sort_by(&mut left_rows, |a, b| {
        (&a.0, a.1, a.2, &a.3).cmp(&(&b.0, b.1, b.2, &b.3))
    });
    left_rows
}

/// The message of the gates that keep a violation: the count per reason with the first of each.
fn left_message(out: &DiodesOut, left_rows: &[(String, u16, u8, String, Reason)]) -> String {
    let mut text = String::new();
    for reason in Reason::ALL {
        if let Some(f) = left_rows.iter().find(|r| r.4 == reason) {
            let n = out.gates_left.get(reason.name()).copied().unwrap_or(0);
            let _ = write!(
                text,
                "{}{n} {} (first: net {} gate {})",
                if text.is_empty() { "" } else { "; " },
                reason.name(),
                f.0,
                f.3
            );
        }
    }
    format!(
        "{} gates keep an antenna violation: {text}",
        left_rows.len()
    )
}

/// Adds the diode instances at their places, each with its pin connected to the net of its gate.
fn add_diode_cells(
    t: &mut sc_db::Txn<'_>,
    d: &Design,
    placed: &[Placed],
    diode: &Chosen,
) -> Result<Vec<InstId>, Diagnostic> {
    let prefix = "antenna_diode_";
    let first_serial = next_serial(d, prefix);
    let mut insts: Vec<InstId> = Vec::with_capacity(placed.len());
    for (serial, pl) in (first_serial..).zip(placed) {
        let scope = *d.insts.scope.get(pl.d.inst);
        let parent = *d.insts.parent.get(pl.d.inst);
        let name = format!("{prefix}{serial}");
        let inst = t
            .add_inst(scope, &name, parent, MasterRef::LibCell(diode.cell))
            .map_err(Diagnostic::from)?;
        let pin = t.add_pin(inst, &diode.pin).map_err(Diagnostic::from)?;
        t.connect(pin, Some(NetId::new(pl.d.net)))
            .map_err(Diagnostic::from)?;
        t.place(inst, pl.origin, pl.orient, PlaceStatus::Placed)
            .map_err(Diagnostic::from)?;
        insts.push(inst);
    }
    Ok(insts)
}

/// Legalises the cells around the diodes that found no free site: the window scope, the diodes
/// that moved the cells free to move and the other diodes and the clock tree held. Places the
/// cells that moved in `t`, records the final places in `fin` and gives the density after.
fn legalize_moved(
    env: &mut sc_kernel::Env,
    t: &mut sc_db::Txn<'_>,
    epoch: sc_db::Epoch,
    placed: &[Placed],
    insts: &[InstId],
    fin: &mut Finals,
) -> Result<f64, Diagnostic> {
    let job = env.job.clone();
    let _p = env.live.phase("legalize");
    let lsnap = Snapshot {
        design: t.design().clone(),
        epoch,
    };
    let (m2, notes) = PlaceModel::build(&lsnap, &job)?;
    for n in notes {
        env.emit(n);
    }
    let tree: BTreeSet<InstId> = sc_ctree::tree_cells(&lsnap.design).into_iter().collect();
    let moving: BTreeSet<InstId> = placed
        .iter()
        .zip(insts)
        .filter(|(pl, _)| pl.moved)
        .map(|(_, &i)| i)
        .collect();
    let new: BTreeSet<InstId> = insts.iter().copied().collect();
    let flag = |f: &dyn Fn(InstId) -> bool| -> Vec<bool> {
        m2.objs
            .src
            .iter()
            .map(|s| matches!(s, ObjSrc::Inst(i) if f(*i)))
            .collect()
    };
    let changed = flag(&|i| moving.contains(&i));
    let held = flag(&|i| tree.contains(&i) || (new.contains(&i) && !moving.contains(&i)));
    let (pos, orient, stats) = legalize_weighted(
        &m2,
        &m2.objs.at,
        Scope::Window {
            changed: &changed,
            held: &held,
            window: Window::proposed(m2.dbu_per_um.max(1)),
        },
        None,
        &job,
    )?;
    let report = sc_place::check(&m2, &pos, &orient);
    if !report.is_legal() {
        return Err(Diagnostic::new(DIODE_NOT_LEGAL, report.summary()));
    }
    for n in stats.notes() {
        env.emit(n);
    }
    for (i, src) in m2.objs.src.iter().enumerate() {
        let ObjSrc::Inst(inst) = *src else { continue };
        if !m2.objs.movable[i] {
            continue;
        }
        let same = pos[i] == m2.objs.at[i] && orient[i] == m2.objs.orient[i];
        if same {
            continue;
        }
        t.place(inst, pos[i], orient[i], PlaceStatus::Placed)
            .map_err(Diagnostic::from)?;
        if let Some(k) = insts.iter().position(|&x| x == inst) {
            fin.at[k] = (pos[i], orient[i]);
        } else {
            fin.moved.push(inst);
        }
    }
    Ok(density(&m2))
}

/// Sets the nets, the gates served and the counts of the places in `out` and gives the distance
/// of each diode from its gate. `size` is the width and height of the diode cell, `td` the
/// design with the diodes.
fn tally_placed(
    out: &mut DiodesOut,
    td: &Design,
    placed: &[Placed],
    fin: &Finals,
    size: (i64, i64),
) -> Vec<i64> {
    let (w, h) = size;
    let mut nets: BTreeSet<u32> = BTreeSet::new();
    let mut gates: BTreeSet<(u32, u16)> = BTreeSet::new();
    let mut dists: Vec<i64> = Vec::with_capacity(placed.len());
    for (pl, (o, _)) in placed.iter().zip(&fin.at) {
        nets.insert(pl.d.net);
        gates.insert((pl.d.inst, pl.d.pin));
        dists.push(
            (i64::from(o.x) + w / 2 - i64::from(pl.d.at.x)).abs()
                + (i64::from(o.y) + h / 2 - i64::from(pl.d.at.y)).abs(),
        );
        if pl.moved {
            out.placed_moved += 1;
        } else {
            out.placed_free += 1;
        }
    }
    let mut moved_nets: BTreeSet<u32> = BTreeSet::new();
    for &i in &fin.moved {
        for pin in td.pins_of(i) {
            if let Some(n) = *td.pins.net.get(pin.raw()) {
                moved_nets.insert(n.raw());
            }
        }
    }
    let name_of = |n: u32| {
        sc_io::def::write::net_name(td, NetId::new(n)).unwrap_or_else(|_| format!("net#{n}"))
    };
    out.nets = nets.iter().map(|&n| name_of(n)).collect();
    out.nets.sort_unstable();
    out.nets_of_moved = moved_nets.iter().map(|&n| name_of(n)).collect();
    out.nets_of_moved.sort_unstable();
    out.nets_changed = nets.len() as u64;
    out.gates_served = gates.len() as u64;
    out.cells_moved = fin.moved.len() as u64;
    out.nets_of_moved_cells = moved_nets.len() as u64;
    dists
}

/// The density after, when no window ran: the diodes added their area to the rows of the first
/// model, whose density before is `before`.
fn added_density(model: &PlaceModel, before: f64, size: (i64, i64), diodes: u64) -> f64 {
    let rows: f64 = model
        .rows
        .rows
        .iter()
        .map(|s| f64::from(s.x_hi - s.x_lo) * f64::from(model.rows.height))
        .sum();
    let added = size.0 as f64 * size.1 as f64 * diodes as f64;
    if rows > 0.0 {
        before + added / rows
    } else {
        0.0
    }
}

/// The metrics of the step.
fn record_metrics(ev: &mut sc_api::event::EventBuf, out: &DiodesOut) {
    ev.metric(None, "route.diodes.diodes", out.diodes as f64);
    ev.metric(None, "route.diodes.nets", out.nets_changed as f64);
    ev.metric(None, "route.diodes.cells_moved", out.cells_moved as f64);
    ev.metric(None, "route.diodes.distance_max_um", out.distance_um.max);
}
