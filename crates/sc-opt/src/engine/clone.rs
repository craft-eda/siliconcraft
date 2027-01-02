//! The clone move of the legacy sequence (`move/CloneGenerator.cc`, `Resizer::
//! halfDrivingPowerCell` \[@openroad-rsz-setup-code\]): a combinational gate with more than 8
//! loads gets a copy that drives the half of its loads with the most slack, at the centroid of
//! the driver and those loads. The copy is the cell of the footprint whose output capacitance
//! limit is nearest half the limit of the gate.

use craft_api::diag::Diagnostic;
use craft_core::geom::Point;
use craft_core::id::{InstId, LibCellId, ModuleId, NetId, PinId};
use craft_db::Design;

use super::family::{CloneEdit, Edit};
use super::moves::{MoveEnv, Target, ranked_sinks, swappable};
use super::vt::outputs;

/// The fanout above which a gate is cloned (`kCloneMinFanout`).
pub const MIN_FANOUT: usize = 8;

/// The cell nearest `scale` times the limit of `limit(cell)` among `cells` (`closestDriver`): an
/// equal limit wins at once, else the nearest, the first of equals.
#[must_use]
pub fn closest(
    cells: &[LibCellId],
    now: f64,
    scale: f64,
    limit: impl Fn(LibCellId) -> Option<f64>,
) -> Option<LibCellId> {
    let want = scale * now;
    let mut best: Option<(f64, LibCellId)> = None;
    for &c in cells {
        let Some(l) = limit(c) else { continue };
        if l.total_cmp(&want).is_eq() {
            return Some(c);
        }
        let d = (l - want).abs();
        if best.is_none_or(|(bd, _)| d < bd) {
            best = Some((d, c));
        }
    }
    best.map(|b| b.1)
}

/// The mean place of the driver and the loads that move (`computeCloneLocation`).
#[must_use]
pub fn centroid(driver: Point, loads: &[Point]) -> Point {
    let n = i64::try_from(loads.len() + 1).unwrap_or(1);
    let sx: i64 = i64::from(driver.x) + loads.iter().map(|p| i64::from(p.x)).sum::<i64>();
    let sy: i64 = i64::from(driver.y) + loads.iter().map(|p| i64::from(p.y)).sum::<i64>();
    Point {
        x: i32::try_from(sx / n).unwrap_or(driver.x),
        y: i32::try_from(sy / n).unwrap_or(driver.y),
    }
}

/// Whether every pin of `pins` is a pin on `net` of an instance of `module`: the copy and its
/// net are made in that module, so a load behind a module port or inside a child stays.
#[must_use]
pub fn loads_in_module(design: &Design, net: NetId, module: ModuleId, pins: &[PinId]) -> bool {
    pins.iter().all(|&p| {
        let inst = *design.pins.inst.get(p.raw());
        *design.pins.net.get(p.raw()) == Some(net) && *design.insts.parent.get(inst.raw()) == module
    })
}

/// Whether a pin of `inst` is in a `-through` list of a timing exception. The pins of a copy and
/// its output net are in none, so the paths of the loads it takes would leave the exception. A
/// list that names the net of an input pin has that pin too, and the gate is then left with no
/// need: the copy would be on that net.
fn in_through(env: &MoveEnv<'_>, inst: InstId) -> bool {
    let t = env.rd.drc.timer();
    env.design
        .pins_of(inst)
        .into_iter()
        .filter_map(|p| t.pin_vertex(p))
        .any(|v| t.is_through(v))
}

/// The edit of the clone of the driver of the stage, or none.
///
/// # Errors
/// What the stage model reports.
pub fn generate(env: &MoveEnv<'_>, t: &Target<'_>) -> Result<Option<Edit>, Diagnostic> {
    let s = t.stage;
    if s.sinks.len() <= MIN_FANOUT || env.keeps_whole(s.net, env.faults.bidir_clone) {
        return Ok(None);
    }
    if !env.faults.through_clone && in_through(env, s.inst) {
        return Ok(None);
    }
    let m = env.libs.master(s.cell);
    if outputs(m).len() != 1 || m.seq.is_some() {
        return Ok(None);
    }
    let ranked = ranked_sinks(env, t);
    let half = ranked.len() / 2;
    let moved: Vec<(usize, PinId)> = ranked[..half]
        .iter()
        .filter_map(|&(i, _)| t.extra.sink_pins.get(i).copied().flatten().map(|p| (i, p)))
        .collect();
    if moved.is_empty() {
        return Ok(None);
    }
    let g = sc_timing::drc::GenericLimits {
        cap: None,
        fanout: None,
        transition: None,
    };
    let limit = |c: LibCellId| {
        let op = outputs(env.libs.master(c)).first().copied()?;
        env.rd.drc.pin_limits(&g, c, op).max_cap
    };
    let now = limit(s.cell).unwrap_or(f64::INFINITY);
    let cell = if now.is_finite() {
        closest(&swappable(env.libs, env.sizes, s.cell), now, 0.5, limit).unwrap_or(s.cell)
    } else {
        s.cell
    };
    // Every moved load must be a pin of the module of the net on that net: the copy and its net
    // are made there (as for the split).
    let design = env.design;
    let module = *design.insts.parent.get(s.inst.raw());
    let pins: Vec<PinId> = moved.iter().map(|&(_, p)| p).collect();
    if !loads_in_module(design, s.net, module, &pins) {
        return Ok(None);
    }
    let pts: Vec<Point> = ranked[..half].iter().map(|&(i, _)| s.sinks[i].at).collect();
    Ok(Some(Edit::Clone(CloneEdit {
        inst: s.inst,
        module,
        net: s.net,
        cell,
        at: centroid(s.at, &pts),
        load_insts: moved
            .iter()
            .map(|&(_, p)| *design.pins.inst.get(p.raw()))
            .collect(),
        moved: moved.into_iter().map(|(_, p)| p).collect(),
    })))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_cell_nearest_half_the_limit_is_the_clone_and_an_equal_one_wins_at_once() {
        let id = LibCellId::new;
        let lim = |c: LibCellId| Some([40.0, 20.0, 10.0, 21.0][c.raw() as usize]);
        let cells = [id(0), id(1), id(2), id(3)];
        // Half of 40 is 20: cell 1 equals it.
        assert_eq!(closest(&cells, 40.0, 0.5, lim), Some(id(1)));
        // Half of 44 is 22: cell 3 (21) is nearer than cell 1 (20).
        assert_eq!(closest(&cells, 44.0, 0.5, lim), Some(id(3)));
        // No limit known: none.
        assert_eq!(closest(&cells, 40.0, 0.5, |_| None), None);
    }

    #[test]
    fn the_clone_goes_to_the_mean_of_the_driver_and_the_moved_loads() {
        let p = |x, y| Point { x, y };
        assert_eq!(centroid(p(0, 0), &[p(10, 20), p(20, 10)]), p(10, 10));
        assert_eq!(centroid(p(5, 5), &[]), p(5, 5));
    }
}
