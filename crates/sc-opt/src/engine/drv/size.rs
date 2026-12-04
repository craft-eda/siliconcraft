//! The resize of a driver for its output slew and the cap limit the slew left implies
//! (`RepairDesign::repairDriverSlew`, `findSlewLoadCap` \[@openroad-rsz-design-code\]).
//!
//! The caller lists the cells that may stand for the driver (`moves::swappable`, the cell
//! itself included) and reads, per cell, the output slew of each arc at the present load and
//! input slew. The choice is on those numbers only.

use super::super::elmore::load_at_slew;

/// A cell the resize may pick, with what the choice reads of it.
#[derive(Clone, Debug, PartialEq)]
pub struct Cand {
    /// The area in um2.
    pub area: f64,
    /// The slew limit of the output pin of this cell in ps, none when it has none.
    pub limit: Option<f64>,
    /// The output slew of each timing arc of the cell at the present load and input slew, in ps.
    pub arc_slews: Vec<f64>,
}

/// `limit` less the margin `margin_pct` (`maxSlewMargined`).
#[must_use]
pub fn margined(limit: f64, margin_pct: f64) -> f64 {
    limit * (1.0 - margin_pct / 100.0)
}

/// How far the worst arc of `c` is over its margined limit, in ps; 0 when it is within it or the
/// cell has no limit.
#[must_use]
pub fn violation(c: &Cand, margin_pct: f64) -> f64 {
    let Some(limit) = c.limit else { return 0.0 };
    let m = margined(limit, margin_pct);
    c.arc_slews
        .iter()
        .fold(0.0, |v, &s| if s > m { v.max(s - m) } else { v })
}

/// The index of the cell with the least violation; cells with none go by area, and equal ones by
/// position (`repairDriverSlew`). None for an empty list.
#[must_use]
pub fn least_violation(cands: &[Cand], margin_pct: f64) -> Option<usize> {
    let mut best: Option<(usize, f64)> = None;
    for (i, c) in cands.iter().enumerate() {
        let v = violation(c, margin_pct);
        let better = match best {
            None => true,
            Some((b, bv)) => {
                if v == 0.0 && bv == 0.0 {
                    c.area < cands[b].area
                } else {
                    v < bv
                }
            }
        };
        if better {
            best = Some((i, v));
        }
    }
    best.map(|(i, _)| i)
}

/// The load limit a driver gets from the slew left after its resize (`findSlewLoadCap`): the
/// load at which `slew_at` reaches `limit` (already margined), for a driver of resistance
/// `drive_res` in kOhm. The repair walks the net against it as its cap limit. A driver with no
/// resistance has no limit.
#[must_use]
pub fn slew_cap_limit(slew_at: impl Fn(f64) -> Option<f64>, limit: f64, drive_res: f64) -> f64 {
    load_at_slew(slew_at, limit, drive_res)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cand(area: f64, limit: Option<f64>, arcs: &[f64]) -> Cand {
        Cand {
            area,
            limit,
            arc_slews: arcs.to_vec(),
        }
    }

    #[test]
    fn the_violation_is_the_worst_arc_over_the_margined_limit() {
        let c = cand(1.0, Some(100.0), &[80.0, 130.0, 110.0]);
        assert!((violation(&c, 0.0) - 30.0).abs() < 1e-12);
        // 10 % margin: limit 90, worst arc 130.
        assert!((violation(&c, 10.0) - 40.0).abs() < 1e-12);
        assert_eq!(violation(&cand(1.0, Some(100.0), &[80.0, 100.0]), 0.0), 0.0);
        assert_eq!(violation(&cand(1.0, None, &[500.0]), 0.0), 0.0);
    }

    #[test]
    fn the_cell_with_the_least_violation_wins() {
        // Over the limit by 20, 5 and 40: the second is least.
        let c = [
            cand(3.0, Some(100.0), &[120.0]),
            cand(2.0, Some(100.0), &[105.0]),
            cand(5.0, Some(100.0), &[140.0]),
        ];
        assert_eq!(least_violation(&c, 0.0), Some(1));
    }

    #[test]
    fn cells_with_no_violation_go_by_area() {
        let c = [
            cand(5.0, Some(100.0), &[90.0]),
            cand(4.0, Some(100.0), &[100.0]),
            cand(6.0, Some(100.0), &[50.0]),
            cand(2.0, Some(100.0), &[130.0]),
        ];
        assert_eq!(least_violation(&c, 0.0), Some(1));
    }

    #[test]
    fn a_tie_at_zero_and_equal_area_keeps_the_first() {
        let c = [
            cand(4.0, Some(100.0), &[90.0]),
            cand(4.0, Some(100.0), &[10.0]),
        ];
        assert_eq!(least_violation(&c, 0.0), Some(0));
    }

    #[test]
    fn a_violating_cell_never_beats_a_clean_larger_one() {
        let c = [
            cand(1.0, Some(100.0), &[100.5]),
            cand(9.0, Some(100.0), &[99.0]),
        ];
        assert_eq!(least_violation(&c, 0.0), Some(1));
        assert_eq!(least_violation(&[], 0.0), None);
    }

    #[test]
    fn the_slew_left_gives_the_load_where_it_reaches_the_limit() {
        // slew = 10 + 2 * load; limit 50 is reached at load 20; the bisection is within 1 %.
        let c = slew_cap_limit(|l| Some(10.0 + 2.0 * l), 50.0, 2.0);
        assert!((19.8..=20.0).contains(&c), "{c}");
        assert!(slew_cap_limit(Some, 50.0, 0.0).is_infinite());
        assert!(slew_cap_limit(|_| Some(1.0), 50.0, 2.0) > 1e3);
    }
}
