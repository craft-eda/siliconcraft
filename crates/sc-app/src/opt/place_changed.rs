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
use sc_kernel::Ctx;
use sc_opt::codes::{CHANGED_MOVES, TAKE_BACK_ILLEGAL, WINDOW_RESULT_ILLEGAL};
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
