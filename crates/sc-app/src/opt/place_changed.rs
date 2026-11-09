//! The placement of `legalize_changed` in `opt.repair_design`: the buffers the command inserted
//! and the cells it resized go to the nearest free sites (`sc_place::Scope::Only`); every other
//! cell stays where it is and is an obstacle. The model and the rows are read once, as for
//! `place.legalize`. Serial parts: the obstacle blocks of the kept cells and the cut of the rows
//! (linear in the design, the cost of the `place.legalize` step this replaces), and the placement
//! of the flagged cells in x order (edit-sized).
//!
//! The commit below writes only the flagged cells, so this works with `Scope::Only` alone: that
//! scope moves no other cell. A scope that moves neighbours (`Scope::Window`) would lose their
//! moves here and leave overlaps; `place.legalize` with scope `changed` commits every cell that
//! moved.

use std::collections::BTreeSet;

use sc_api::diag::Diagnostic;
use sc_core::geom::{Orient, Point};
use sc_core::id::InstId;
use sc_db::PlaceStatus;
use sc_kernel::Ctx;
use sc_opt::codes::CHANGED_MOVES;
use sc_place::{ObjSrc, PlaceModel, Scope, hpwl, legalize};
use schemars::JsonSchema;
use serde::Serialize;

/// What the placement of the changed cells did.
#[derive(Clone, Debug, Serialize, JsonSchema)]
pub struct ChangedPlaced {
    /// The cells placed: the live buffers the command inserted and the cells it resized.
    pub cells: u64,
    /// The cells of them that moved.
    pub moved: u64,
    /// The median rectilinear move of the placed cells in database units.
    pub median_move_dbu: i64,
    /// The largest rectilinear move in database units.
    pub max_move_dbu: i64,
    /// The half-perimeter wirelength after the placement, in database units.
    pub hpwl_dbu: f64,
}

/// One placed cell: where it was and where it is now.
#[derive(Clone, Debug)]
pub(super) struct Moved {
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
pub(super) struct Placement {
    /// The cells in the order of the moves: by distance, then by object.
    pub cells: Vec<Moved>,
    /// Whether a transaction was committed.
    pub did: bool,
    /// Database units per um.
    pub dbu_per_um: u32,
    /// The half-perimeter wirelength after it, in database units.
    pub hpwl_dbu: f64,
}

/// The figures of the moves of `cells`, as the output gives them.
pub(super) fn stats(dists: &[i64], hpwl_dbu: f64) -> ChangedPlaced {
    let mut d = dists.to_vec();
    d.sort_unstable();
    ChangedPlaced {
        cells: d.len() as u64,
        moved: d.iter().filter(|&&x| x > 0).count() as u64,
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

/// Places the live cells of `changed` on free sites in one transaction (when one moved), with
/// no note of the moves (the notes of the model build only with `build_notes`). Nothing is
/// committed on an error.
pub(super) fn place_cells(
    ctx: &mut Ctx,
    changed: &BTreeSet<InstId>,
    build_notes: bool,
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
    let (pos, orient, _) = legalize(&model, &model.objs.at, Scope::Only(&only), &ctx.env.job)?;
    let wire = hpwl(&model, &pos, &orient);
    ctx.env.job.charge(model.net_count() as u64)?;
    let mut cells: Vec<(i64, Moved)> = Vec::new();
    for i in (0..model.objs.len()).filter(|&i| only[i]) {
        if let ObjSrc::Inst(inst) = model.objs.src[i] {
            let m = Moved {
                inst,
                name: model.objs.name[i].to_string(),
                from: model.objs.at[i],
                from_orient: model.objs.orient[i],
                to: pos[i],
                to_orient: orient[i],
            };
            cells.push((m.dist(), m));
        }
    }
    cells.sort_by_key(|(d, m)| (*d, m.inst));
    let cells: Vec<Moved> = cells.into_iter().map(|c| c.1).collect();
    let mut did = false;
    if cells
        .iter()
        .any(|c| c.to != c.from || c.to_orient != c.from_orient)
    {
        let mut t = ctx.db.begin();
        let applied = (|| {
            for c in &cells {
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
        let _ = t.commit("opt.repair_design legalize_changed");
        did = true;
    }
    Ok(Placement {
        cells,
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
) -> Result<(ChangedPlaced, bool), Diagnostic> {
    let pl = place_cells(ctx, changed, true)?;
    emit_moves(ctx, &pl.cells, pl.dbu_per_um);
    ctx.env.events.metric(None, "place.hpwl.dbu", pl.hpwl_dbu);
    let dists: Vec<i64> = pl.cells.iter().map(Moved::dist).collect();
    Ok((stats(&dists, pl.hpwl_dbu), pl.did))
}
