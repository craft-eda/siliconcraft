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
use sc_core::id::InstId;
use sc_db::PlaceStatus;
use sc_kernel::Ctx;
use sc_opt::codes::CHANGED_MOVES;
use sc_place::{ObjSrc, PlaceModel, Scope, hpwl, legalize};
use schemars::JsonSchema;
use serde::Serialize;

/// What the placement of the changed cells did.
#[derive(Debug, Serialize, JsonSchema)]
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

/// Places the live cells of `changed` on free sites in one transaction and emits the note of the
/// moves. Returns what it did and whether it committed. Nothing is committed on an error.
pub(super) fn place_changed(
    ctx: &mut Ctx,
    changed: &BTreeSet<InstId>,
) -> Result<(ChangedPlaced, bool), Diagnostic> {
    let snap = ctx.db.snapshot();
    let (model, notes) = PlaceModel::build(&snap, &ctx.env.job)?;
    for n in notes {
        ctx.env.emit(n);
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
    // The moves of the placed cells, by distance and then by object.
    let mut moves: Vec<(i64, usize)> = (0..model.objs.len())
        .filter(|&i| only[i])
        .map(|i| {
            let (a, b) = (model.objs.at[i], pos[i]);
            let d = |p: i32, q: i32| (i64::from(p) - i64::from(q)).abs();
            (d(a.x, b.x) + d(a.y, b.y), i)
        })
        .collect();
    moves.sort_unstable();
    let away = moves.iter().filter(|m| m.0 > 0).count();
    let mut did = false;
    if away > 0
        || moves
            .iter()
            .any(|&(_, i)| orient[i] != model.objs.orient[i])
    {
        let mut t = ctx.db.begin();
        let applied = (|| {
            for &(_, i) in &moves {
                if let ObjSrc::Inst(inst) = model.objs.src[i]
                    && (pos[i] != model.objs.at[i] || orient[i] != model.objs.orient[i])
                {
                    t.place(inst, pos[i], orient[i], PlaceStatus::Placed)?;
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
    let median = moves.get(moves.len() / 2).map_or(0, |m| m.0);
    let largest = moves.last().copied();
    if let Some((far, i)) = largest {
        let name = &model.objs.name[i];
        let dbu = f64::from(model.dbu_per_um.max(1));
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
    ctx.env.events.metric(None, "place.hpwl.dbu", wire.dbu());
    Ok((
        ChangedPlaced {
            cells: moves.len() as u64,
            moved: away as u64,
            median_move_dbu: median,
            max_move_dbu: largest.map_or(0, |m| m.0),
            hpwl_dbu: wire.dbu(),
        },
        did,
    ))
}
