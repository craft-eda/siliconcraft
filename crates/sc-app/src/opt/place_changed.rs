//! The placement of `legalize_changed` in `opt.repair_design` and `opt.repair_timing`: the buffers
//! the command inserted and the cells it resized go to the nearest free sites. The model and the
//! rows are read once, as for `place.legalize`.
//!
//! The cells are placed with `sc_place::Scope::Window` first: the cells around a changed cell
//! may move to make room (the changed cells have the larger weight), the repeaters and gates of a
//! live clock tree are held (flops move as neighbours), and the whole result is checked (as
//! `place.legalize` with scope `changed` does). That needs a design that is legal but for the
//! changed cells. When the window scope fails or its result is not legal (the design was not
//! legalised yet), the note `OPT0056` says so and the changed cells are placed with
//! `Scope::Only` instead: they go to free sites and no other cell moves. A job error (cancel or
//! budget) is not caught. Every cell that moved is written back, neighbours included. Serial parts: the obstacle blocks of the kept cells and
//! the cut of the rows (linear in the design, the cost of the `place.legalize` step this
//! replaces), the check of the result (linear, as the model build) and the window scope's merge
//! of intervals (edit-sized).

use std::collections::BTreeSet;

use sc_api::diag::Diagnostic;
use sc_core::geom::{Orient, Point};
use sc_core::id::InstId;
use sc_db::PlaceStatus;
use sc_kernel::{Ctx, map_range};
use sc_opt::codes::{
    CHANGED_MOVES, PASS_PLACEMENT_ILLEGAL, PASS_START_ILLEGAL, TAKE_BACK_ILLEGAL,
    WINDOW_RESULT_ILLEGAL,
};
use sc_place::{ObjSrc, PlaceModel, Scope, Window, check, hpwl, legalize};
use schemars::JsonSchema;
use serde::Serialize;

/// What the placement of the changed cells did.
#[derive(Clone, Debug, Serialize, JsonSchema)]
pub struct ChangedPlaced {
    /// The cells placed: the live buffers the command inserted and the cells it resized.
    pub cells: u64,
    /// The cells of them that moved.
    pub moved: u64,
    /// The cells around them that moved to make room (0 with `Scope::Only`).
    pub neighbours_moved: u64,
    /// The median rectilinear move of the placed cells in database units.
    pub median_move_dbu: i64,
    /// The largest rectilinear move in database units.
    pub max_move_dbu: i64,
    /// The half-perimeter wirelength after the placement, in database units.
    pub hpwl_dbu: f64,
}

/// One placed cell: where it was and where it is now.
#[derive(Clone, Debug)]
pub(crate) struct Moved {
    pub inst: InstId,
    pub name: String,
    pub from: Point,
    pub from_orient: Orient,
    pub to: Point,
    pub to_orient: Orient,
}

impl Moved {
    /// The rectilinear distance between `from` and `to` in database units.
    pub fn dist(&self) -> i64 {
        manhattan(self.from, self.to)
    }
}

/// The rectilinear distance of two points in database units.
pub(super) fn manhattan(a: Point, b: Point) -> i64 {
    (i64::from(a.x) - i64::from(b.x)).abs() + (i64::from(a.y) - i64::from(b.y)).abs()
}

/// The placement of a set of cells, before any note.
pub(crate) struct Placement {
    /// The changed cells in the order of the moves: by distance, then by object.
    pub cells: Vec<Moved>,
    /// The other cells that moved, in object order (the window scope).
    pub neighbours: Vec<Moved>,
    /// Whether a transaction was committed.
    pub did: bool,
    /// Database units per um.
    pub dbu_per_um: u32,
    /// The half-perimeter wirelength after it, in database units.
    pub hpwl_dbu: f64,
}

/// The figures of the moves of `cells`, as the output gives them.
pub(crate) fn stats(dists: &[i64], neighbours_moved: u64, hpwl_dbu: f64) -> ChangedPlaced {
    let mut d = dists.to_vec();
    d.sort_unstable();
    ChangedPlaced {
        cells: d.len() as u64,
        moved: d.iter().filter(|&&x| x > 0).count() as u64,
        neighbours_moved,
        median_move_dbu: d.get(d.len() / 2).copied().unwrap_or(0),
        max_move_dbu: d.last().copied().unwrap_or(0),
        hpwl_dbu,
    }
}

/// Emits `OPT0044` for the moves `cells` (`from` to `to`).
pub(super) fn emit_moves(ctx: &mut Ctx, cells: &[Moved], dbu_per_um: u32) {
    let mut moves: Vec<(i64, &str)> = cells.iter().map(|c| (c.dist(), c.name.as_str())).collect();
    moves.sort_unstable();
    let away = moves.iter().filter(|m| m.0 > 0).count();
    let Some(&(far, name)) = moves.last() else {
        return;
    };
    let median = moves[moves.len() / 2].0;
    let dbu = f64::from(dbu_per_um.max(1));
    #[allow(clippy::cast_precision_loss, reason = "a distance for a message")]
    let um = |d: i64| d as f64 / dbu;
    let message = if away == 0 {
        format!(
            "none of {} cells the repair inserted or resized had to move",
            moves.len()
        )
    } else {
        format!(
            "{away} of {} cells the repair inserted or resized moved to the nearest free sites: median {:.1} um, largest {:.1} um (`{name}`)",
            moves.len(),
            um(median),
            um(far)
        )
    };
    ctx.env.emit(Diagnostic::new(CHANGED_MOVES, message));
}

/// The positions and orientations after placing the flagged objects: the window scope with the
/// cells of a live clock tree held, and when it fails or its result is not legal (note
/// `OPT0056`), `Scope::Only`.
fn place_scoped(
    ctx: &mut Ctx,
    model: &PlaceModel,
    only: &[bool],
) -> Result<(Vec<Point>, Vec<Orient>), Diagnostic> {
    let snap = ctx.db.snapshot();
    let tree = sc_ctree::tree_cells(&snap.design);
    let held: Vec<bool> = model
        .objs
        .src
        .iter()
        .map(|src| matches!(src, ObjSrc::Inst(i) if tree.binary_search(i).is_ok()))
        .collect();
    let scope = Scope::Window {
        changed: only,
        held: &held,
        window: Window::proposed(model.dbu_per_um.max(1)),
    };
    let why = match legalize(model, &model.objs.at, scope, &ctx.env.job) {
        Ok((pos, orient, stats)) => {
            for n in stats.notes() {
                ctx.env.emit(n);
            }
            let report = check(model, &pos, &orient);
            if report.is_legal() {
                return Ok((pos, orient));
            }
            report.summary()
        }
        Err(e) if is_job_error(&e) => return Err(e),
        Err(e) => format!("{}: {}", e.code().as_str(), e.message),
    };
    ctx.env.emit(Diagnostic::new(
        WINDOW_RESULT_ILLEGAL,
        format!("window result not legal, placed with only the changed cells: {why}"),
    ));
    let (pos, orient, _) = legalize(model, &model.objs.at, Scope::Only(only), &ctx.env.job)?;
    Ok((pos, orient))
}

/// Whether `d` is the cancel or the budget of the job.
fn is_job_error(d: &Diagnostic) -> bool {
    let c = d.code().as_str();
    c == sc_kernel::codes::CANCELLED.as_str() || c == sc_kernel::codes::BUDGET.as_str()
}

/// Fails with `OPT0057` when the placement of the committed design is not legal.
pub(super) fn require_legal(ctx: &Ctx) -> Result<(), Diagnostic> {
    let snap = ctx.db.snapshot();
    let (model, _) = PlaceModel::build(&snap, &ctx.env.job)?;
    let report = check(&model, &model.objs.at, &model.objs.orient);
    if report.is_legal() {
        return Ok(());
    }
    Err(Diagnostic::new(
        TAKE_BACK_ILLEGAL,
        format!(
            "the placement after the resizes were taken back is not legal: {}",
            report.summary()
        ),
    ))
}

/// Places the live cells of `changed` on free sites in one transaction (when one moved), with
/// no note of the moves (the notes of the model build only with `build_notes`). Nothing is
/// committed on an error.
pub(crate) fn place_cells(
    ctx: &mut Ctx,
    changed: &BTreeSet<InstId>,
    build_notes: bool,
    label: &str,
) -> Result<Placement, Diagnostic> {
    let snap = ctx.db.snapshot();
    let (model, notes) = PlaceModel::build(&snap, &ctx.env.job)?;
    if build_notes {
        for n in notes {
            ctx.env.emit(n);
        }
    }
    let only: Vec<bool> = model
        .objs
        .src
        .iter()
        .enumerate()
        .map(|(i, s)| model.objs.movable[i] && matches!(s, ObjSrc::Inst(c) if changed.contains(c)))
        .collect();
    let (pos, orient) = place_scoped(ctx, &model, &only)?;
    let wire = hpwl(&model, &pos, &orient);
    ctx.env.job.charge(model.net_count() as u64)?;
    let mk = |i: usize, inst: InstId| Moved {
        inst,
        name: model.objs.name[i].to_string(),
        from: model.objs.at[i],
        from_orient: model.objs.orient[i],
        to: pos[i],
        to_orient: orient[i],
    };
    let mut cells: Vec<(i64, Moved)> = Vec::new();
    let mut neighbours: Vec<Moved> = Vec::new();
    for i in 0..model.objs.len() {
        let ObjSrc::Inst(inst) = model.objs.src[i] else {
            continue;
        };
        if only[i] {
            let m = mk(i, inst);
            cells.push((m.dist(), m));
        } else if model.objs.movable[i]
            && (pos[i] != model.objs.at[i] || orient[i] != model.objs.orient[i])
        {
            neighbours.push(mk(i, inst));
        }
    }
    cells.sort_by_key(|(d, m)| (*d, m.inst));
    let cells: Vec<Moved> = cells.into_iter().map(|c| c.1).collect();
    let mut did = false;
    if !neighbours.is_empty()
        || cells
            .iter()
            .any(|c| c.to != c.from || c.to_orient != c.from_orient)
    {
        let mut t = ctx.db.begin();
        let applied = (|| {
            for c in cells.iter().chain(&neighbours) {
                if c.to != c.from || c.to_orient != c.from_orient {
                    t.place(c.inst, c.to, c.to_orient, PlaceStatus::Placed)?;
                }
            }
            Ok::<(), sc_db::DbError>(())
        })();
        if let Err(e) = applied {
            drop(t);
            return Err(Diagnostic::from(e));
        }
        let _ = t.commit(label);
        did = true;
    }
    Ok(Placement {
        cells,
        neighbours,
        did,
        dbu_per_um: model.dbu_per_um,
        hpwl_dbu: wire.dbu(),
    })
}

/// The placement of the cells of each pass of `opt.repair_timing`: one model of the design for
/// the command, kept up to date with the cells the passes resize and move (`PlaceModel::refresh`,
/// which costs the pins of those cells), so a pass places its own cells on the design it is
/// judged on, and what the pass sees is what is kept. The flagged cells and their neighbours
/// go through the window scope of `place.legalize` (Abacus in a window, the changed cells with
/// the larger weight, the cells of a live clock tree held), as the placement at the end of
/// `opt.repair_design` does, only per pass. When the design is not legal at the start (checked
/// once, linear in the design) the window precondition fails, the note `OPT0119` says so once,
/// and the cells of a pass go to free sites with no other cell moving (`Scope::Only`); a window
/// placement of a pass that fails falls back the same way for that pass (`OPT0056`).
///
/// Cost of a pass: the flags of the pass (one per object, set for its cells), the window
/// placement, which scans the object arrays in parallel to find the cells of its windows and
/// copies the positions, and the scan for the neighbours that moved, in parallel chunks: memory
/// bound and linear in the objects, no net or pin is read. The window work is sized by the
/// window cells, and each window task checks its own result (`PLC0604`); the refresh costs the
/// pins of the moved cells. The model and the clock tree flags are built once per command, and
/// the whole placement is checked once at the end (`finish`).
///
/// A buffer a pass inserts (the split of a load) becomes an object of the model before the
/// placement of the pass (`add`, `PlaceModel::insert_insts`: at its place in instance order,
/// before the ports) and is placed with the resized cells, so the pass is judged on the placed
/// buffer too; an undone pass takes its object out again (`remove`). The module prefixes for the
/// names of new objects are read once per command (a split makes no module).
pub(crate) struct PassPlacer {
    model: PlaceModel,
    held: Vec<bool>,
    window: bool,
    /// The path prefix of each module, as the model names its objects.
    prefix: Vec<Option<String>>,
    /// The places of the pins of the ports in the nets of the model.
    ports: sc_place::PortPins,
}

/// The objects one task of the scan for the neighbours of a pass takes.
const SCAN_CHUNK: usize = 4096;

/// What the placement of one pass did.
pub(crate) struct PassPlaced {
    /// The flagged cells, with their moves.
    pub cells: Vec<Moved>,
    /// The other cells that moved.
    pub neighbours: Vec<Moved>,
    /// Whether a transaction was committed.
    pub did: bool,
}

impl PassPlaced {
    /// The moves of every cell whose place the pass changed, the flagged cells first.
    pub fn touched_moves(self) -> Vec<Moved> {
        self.cells
            .into_iter()
            .chain(self.neighbours)
            .filter(|c| c.to != c.from || c.to_orient != c.from_orient)
            .collect()
    }
}

impl PassPlacer {
    /// The model of the committed design and the check of its legality, once per command.
    pub fn new(ctx: &mut Ctx) -> Result<Self, Diagnostic> {
        let snap = ctx.db.snapshot();
        let (model, notes) = PlaceModel::build(&snap, &ctx.env.job)?;
        for n in notes {
            ctx.env.emit(n);
        }
        let tree = sc_ctree::tree_cells(&snap.design);
        let held: Vec<bool> = model
            .objs
            .src
            .iter()
            .map(|src| matches!(src, ObjSrc::Inst(i) if tree.binary_search(i).is_ok()))
            .collect();
        let report = check(&model, &model.objs.at, &model.objs.orient);
        let window = report.is_legal();
        if !window {
            ctx.env.emit(Diagnostic::new(
                PASS_START_ILLEGAL,
                format!(
                    "the design is not legal at the start, the cells of each pass are placed with no other cell moving: {}",
                    report.summary()
                ),
            ));
        }
        // The build of the model has walked the same hierarchy and refuses a shared module
        // first, with the same code.
        let prefix = sc_db::hier::module_prefixes(&snap.design).map_err(|e| {
            Diagnostic::new(
                sc_place::codes::HIERARCHICAL,
                format!(
                    "instance `{}` is a second instance of module `{}`, or an instance inside it ({} in all); run design.uniquify",
                    e.inst, e.module, e.count
                ),
            )
        })?;
        let ports = model.port_pins();
        Ok(Self {
            model,
            held,
            window,
            prefix,
            ports,
        })
    }

    /// Adds the live buffers `insts` that the commit just made as objects of the model, at
    /// their committed places (`PlaceModel::insert_insts`); they are placed by the next `place`
    /// that names them. Costs the pins of the buffers and a pass over the pins of the nets.
    pub fn add(&mut self, ctx: &Ctx, insts: &[InstId]) -> Result<(), Diagnostic> {
        if insts.is_empty() {
            return Ok(());
        }
        let snap = ctx.db.snapshot();
        let d = &snap.design;
        let named: Vec<(InstId, std::sync::Arc<str>)> = insts
            .iter()
            .filter(|i| i.raw() < d.insts.len() && d.insts.is_alive(**i))
            .filter_map(|&i| {
                let base = self
                    .prefix
                    .get(d.insts.parent.get(i.raw()).index())?
                    .as_deref()?;
                let local = d.names.get(d.insts.name.get(i.raw()).raw());
                let name: std::sync::Arc<str> = if base.is_empty() {
                    local.clone()
                } else {
                    std::sync::Arc::from(format!("{base}{local}"))
                };
                Some((i, name))
            })
            .collect();
        let objs = self.model.insert_insts(&snap, &named, &self.ports)?;
        // The objects are in ascending order, so each goes to its final index.
        for o in objs {
            self.held.insert(o, false);
        }
        Ok(())
    }

    /// Takes the objects of the buffers `insts` (added by `add`) out of the model again, for a
    /// pass that was undone.
    pub fn remove(&mut self, insts: &[InstId]) {
        let mut objs: Vec<usize> = insts.iter().filter_map(|&i| self.model.obj_of(i)).collect();
        objs.sort_unstable();
        objs.dedup();
        for &o in objs.iter().rev() {
            self.held.remove(o);
        }
        self.model.remove_insts(insts, &self.ports);
    }

    /// Database units per micron of the model.
    pub fn dbu_per_um(&self) -> u32 {
        self.model.dbu_per_um
    }

    /// Reads the cells `insts` again from the committed design (after a resize or an undo).
    pub fn refresh(&mut self, ctx: &Ctx, insts: &[InstId]) -> Result<(), Diagnostic> {
        let snap = ctx.db.snapshot();
        self.model.refresh(&snap, insts)
    }

    /// Places the cells `cells` (resized by the commit just made, which the model reads first)
    /// in one transaction when one moved, and keeps the model at the new places.
    #[allow(
        clippy::too_many_lines,
        reason = "the placement of a pass, its moves and its commit in order"
    )]
    pub fn place(
        &mut self,
        ctx: &mut Ctx,
        cells: &[InstId],
        label: &str,
    ) -> Result<PassPlaced, Diagnostic> {
        if cells.is_empty() {
            return Ok(PassPlaced {
                cells: Vec::new(),
                neighbours: Vec::new(),
                did: false,
            });
        }
        self.refresh(ctx, cells)?;
        let m = &self.model;
        let mut flags = vec![false; m.objs.len()];
        for &c in cells {
            if let Some(o) = m.obj_of(c).filter(|&o| m.objs.movable[o]) {
                flags[o] = true;
            }
        }
        let (pos, orient) = if self.window {
            let scope = Scope::Window {
                changed: &flags,
                held: &self.held,
                window: Window::proposed(m.dbu_per_um.max(1)),
            };
            match legalize(m, &m.objs.at, scope, &ctx.env.job) {
                Ok((pos, orient, stats)) => {
                    for n in stats.notes() {
                        ctx.env.emit(n);
                    }
                    (pos, orient)
                }
                Err(e) if is_job_error(&e) => return Err(e),
                Err(e) => {
                    ctx.env.emit(Diagnostic::new(
                        WINDOW_RESULT_ILLEGAL,
                        format!(
                            "window result not legal, placed with only the changed cells: {}: {}",
                            e.code().as_str(),
                            e.message
                        ),
                    ));
                    let (pos, orient, _) =
                        legalize(m, &m.objs.at, Scope::Only(&flags), &ctx.env.job)?;
                    (pos, orient)
                }
            }
        } else {
            let (pos, orient, _) = legalize(m, &m.objs.at, Scope::Only(&flags), &ctx.env.job)?;
            (pos, orient)
        };
        let mk = |i: usize, inst: InstId| Moved {
            inst,
            name: m.objs.name[i].to_string(),
            from: m.objs.at[i],
            from_orient: m.objs.orient[i],
            to: pos[i],
            to_orient: orient[i],
        };
        let mut placed: Vec<Moved> = Vec::new();
        for &c in cells {
            if let Some(o) = m.obj_of(c).filter(|&o| flags[o]) {
                placed.push(mk(o, c));
            }
        }
        // The neighbours: the movable unflagged cells whose place changed, found in parallel
        // chunks of the object arrays and kept in object order.
        let n = m.objs.len();
        let chunks = n.div_ceil(SCAN_CHUNK);
        let found = map_range(chunks, |k| {
            let lo = k * SCAN_CHUNK;
            (lo..n.min(lo + SCAN_CHUNK))
                .filter(|&i| {
                    matches!(m.objs.src[i], ObjSrc::Inst(_))
                        && !flags[i]
                        && m.objs.movable[i]
                        && (pos[i] != m.objs.at[i] || orient[i] != m.objs.orient[i])
                })
                .collect::<Vec<usize>>()
        });
        let neighbours: Vec<Moved> = found
            .into_iter()
            .flatten()
            .filter_map(|i| match m.objs.src[i] {
                ObjSrc::Inst(inst) => Some(mk(i, inst)),
                ObjSrc::Port(_) => None,
            })
            .collect();
        let moved = |c: &&Moved| c.to != c.from || c.to_orient != c.from_orient;
        let did = placed.iter().chain(&neighbours).any(|c| moved(&c));
        if did {
            let mut t = ctx.db.begin();
            for c in placed.iter().chain(&neighbours).filter(moved) {
                if let Err(e) = t.place(c.inst, c.to, c.to_orient, PlaceStatus::Placed) {
                    drop(t);
                    return Err(Diagnostic::from(e));
                }
            }
            let _ = t.commit(label);
            for c in placed.iter().chain(&neighbours).filter(moved) {
                if let Some(o) = self.model.obj_of(c.inst) {
                    self.model.objs.at[o] = c.to;
                    self.model.objs.orient[o] = c.to_orient;
                }
            }
        }
        Ok(PassPlaced {
            cells: placed,
            neighbours,
            did,
        })
    }

    /// The self-check after the passes, once per command (linear, the cost of one model build,
    /// one check and one wirelength): a new model of the committed design must agree with the
    /// kept one in the size, place and orientation of every object, and its placement must be
    /// legal when the design was legal at the start (`OPT0117` otherwise). Returns the
    /// half-perimeter wirelength of the new model in database units, which reads the nets as
    /// they are after the swaps of the passes.
    pub fn finish(&self, ctx: &Ctx) -> Result<f64, Diagnostic> {
        let snap = ctx.db.snapshot();
        let (fresh, _) = PlaceModel::build(&snap, &ctx.env.job)?;
        let (k, f) = (&self.model.objs, &fresh.objs);
        let apart = (0..k.len().min(f.len())).find(|&i| {
            k.src[i] != f.src[i]
                || k.w[i] != f.w[i]
                || k.h[i] != f.h[i]
                || k.at[i] != f.at[i]
                || k.orient[i] != f.orient[i]
        });
        if let Some(i) = apart.or_else(|| (k.len() != f.len()).then_some(k.len().min(f.len()))) {
            let name = f.name.get(i).or_else(|| k.name.get(i)).map_or("", |n| &**n);
            return Err(Diagnostic::new(
                PASS_PLACEMENT_ILLEGAL,
                format!(
                    "the placement model of the passes differs from the committed design at `{name}`"
                ),
            ));
        }
        let report = check(&fresh, &fresh.objs.at, &fresh.objs.orient);
        if report.is_legal() || !self.window {
            return Ok(hpwl(&fresh, &fresh.objs.at, &fresh.objs.orient).dbu());
        }
        Err(Diagnostic::new(
            PASS_PLACEMENT_ILLEGAL,
            format!(
                "the placement after the passes is not legal: {}",
                report.summary()
            ),
        ))
    }
}

/// Places the live cells of `changed` on free sites in one transaction and emits the note of the
/// moves. Returns what it did and whether it committed. Nothing is committed on an error.
pub(super) fn place_changed(
    ctx: &mut Ctx,
    changed: &BTreeSet<InstId>,
    label: &str,
) -> Result<(ChangedPlaced, bool), Diagnostic> {
    let pl = place_cells(ctx, changed, true, label)?;
    emit_moves(ctx, &pl.cells, pl.dbu_per_um);
    ctx.env.events.metric(None, "place.hpwl.dbu", pl.hpwl_dbu);
    let dists: Vec<i64> = pl.cells.iter().map(Moved::dist).collect();
    let out = stats(&dists, pl.neighbours.len() as u64, pl.hpwl_dbu);
    Ok((out, pl.did))
}

/// The placement of `changed` as `legalize_changed` does it, with no note of the model build and
/// the notes `OPT0044` and `OPT0056` as the commands emit them. A harness entry for the tests of
/// the placement of cells an edit inserted, not a pass of its own.
///
/// # Errors
/// As [`place_changed`].
#[doc(hidden)]
pub fn place_changed_cells(
    ctx: &mut Ctx,
    changed: &BTreeSet<InstId>,
) -> Result<ChangedPlaced, Diagnostic> {
    place_changed(ctx, changed, "place changed cells").map(|(out, _)| out)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The cancel and the budget of the job stop the command; any other failure of the window
    /// scope is a reason to place with only the changed cells.
    #[test]
    fn only_the_errors_of_the_job_are_not_caught() {
        let d = |c, m: &str| Diagnostic::new(c, m);
        assert!(is_job_error(&d(
            sc_kernel::codes::CANCELLED,
            "job cancelled"
        )));
        assert!(is_job_error(&d(sc_kernel::codes::BUDGET, "budget")));
        assert!(!is_job_error(&d(sc_place::codes::NO_SEGMENT, "no segment")));
        assert!(!is_job_error(&d(sc_place::codes::WINDOW_PARAMS, "params")));
    }
}
