//! The fanout repair by bisection of the load box (`RepairDesign::subdivideRegion`,
//! `makeRegionRepeaters`, `makeFanoutRepeater` \[@openroad-rsz-design-code\]).
//!
//! The box of the loads is cut across its longer side until each part has at most the limit.
//! Repeaters are made bottom up: the loads of the parts, in the order the published code pops
//! them, go in groups of the limit behind one repeater placed at the load nearest the driver; a
//! remainder of at least half the limit gets a repeater too, a smaller one is passed up to the
//! enclosing part with the repeater inputs. What the driver is left with can still be above the
//! limit; the repair of a repeater net runs again without the fanout check.
//!
//! The loads come in the order of the caller (`findLoads` of the published code); that order
//! decides which loads share a group. A repeater is made through a callback that may fail. A
//! group whose repeater fails is not cleared: it grows past the limit, is not tried again
//! until the end of its part, and its loads stay on the driver net if the second try fails
//! as well.

use craft_core::geom::Point;

use super::super::buftree::Item;

/// A repeater: where it goes and what it drives.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Repeater {
    /// The place: the load of the group nearest the driver.
    pub at: Point,
    /// The loads and repeaters behind it, in the order they were taken.
    pub members: Vec<Item>,
}

/// The fanout repair of one driver.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Fanout {
    /// The repeaters in creation order (bottom up). `Item::Buffer(j)` is `repeaters[j]`.
    pub repeaters: Vec<Repeater>,
    /// What the driver drives: loads passed up, repeaters, and the loads of a group whose repeater
    /// could not be made.
    pub top: Vec<Item>,
}

/// A part of the load box.
struct Region {
    x0: i64,
    y0: i64,
    x1: i64,
    y1: i64,
    pins: Vec<Item>,
    parts: Vec<Region>,
}

struct Cx<'a> {
    drvr: Point,
    loads: &'a [Point],
    reps: Vec<Repeater>,
    /// The loads of the last try of a group that failed: they stay on the driver net.
    lost: Vec<Item>,
    limit: usize,
    unit: i64,
    /// Test fault: the loads are grouped in their order, with no bisection of their box.
    flat: bool,
}

impl Cx<'_> {
    fn at(&self, it: Item) -> Point {
        match it {
            Item::Load(k) => self.loads[k],
            Item::Buffer(j) => self.reps[j].at,
        }
    }

    /// `subdivideRegion`: cut across the longer side at its middle; a pin on the cut goes to
    /// the lower part.
    fn subdivide(&self, r: &mut Region) {
        if r.pins.len() <= self.limit || r.x1 - r.x0 <= self.unit || r.y1 - r.y0 <= self.unit {
            return;
        }
        if self.flat {
            // The fault: parts of `limit` loads in the order of the caller.
            let pins = std::mem::take(&mut r.pins);
            for c in pins.chunks(self.limit) {
                r.parts.push(Region {
                    x0: r.x0,
                    y0: r.y0,
                    x1: r.x1,
                    y1: r.y1,
                    pins: c.to_vec(),
                    parts: Vec::new(),
                });
            }
            return;
        }
        let (xm, ym) = (i64::midpoint(r.x0, r.x1), i64::midpoint(r.y0, r.y1));
        let horz = r.x1 - r.x0 > r.y1 - r.y0;
        let (a, b) = if horz {
            ((r.x0, r.y0, xm, r.y1), (xm, r.y0, r.x1, r.y1))
        } else {
            ((r.x0, r.y0, r.x1, ym), (r.x0, ym, r.x1, r.y1))
        };
        let mk = |c: (i64, i64, i64, i64)| Region {
            x0: c.0,
            y0: c.1,
            x1: c.2,
            y1: c.3,
            pins: Vec::new(),
            parts: Vec::new(),
        };
        let (mut lo, mut hi) = (mk(a), mk(b));
        for &it in &r.pins {
            let p = self.at(it);
            let low = if horz {
                i64::from(p.x) <= xm
            } else {
                i64::from(p.y) <= ym
            };
            if low { &mut lo } else { &mut hi }.pins.push(it);
        }
        r.pins.clear();
        for mut s in [lo, hi] {
            if !s.pins.is_empty() {
                self.subdivide(&mut s);
            }
            r.parts.push(s);
        }
    }

    /// `makeFanoutRepeater`: the repeater goes at the load nearest the driver (the first of
    /// equals); its input is a load of the enclosing part.
    fn repeater(
        &mut self,
        loads: &mut Vec<Item>,
        inputs: &mut Vec<Item>,
        place: &mut impl FnMut(&Repeater) -> bool,
    ) -> bool {
        let mut at = self.drvr;
        let mut best = i64::MAX;
        for &it in loads.iter() {
            let p = self.at(it);
            let d = (i64::from(p.x) - i64::from(self.drvr.x)).abs()
                + (i64::from(p.y) - i64::from(self.drvr.y)).abs();
            if d < best {
                best = d;
                at = p;
            }
        }
        let rep = Repeater {
            at,
            members: loads.clone(),
        };
        if !place(&rep) {
            return false;
        }
        loads.clear();
        inputs.push(Item::Buffer(self.reps.len()));
        self.reps.push(rep);
        true
    }

    /// `makeRegionRepeaters`.
    fn make(&mut self, r: &mut Region, place: &mut impl FnMut(&Repeater) -> bool) {
        if r.parts.is_empty() {
            return;
        }
        for s in &mut r.parts {
            self.make(s, place);
        }
        let mut inputs = Vec::new();
        let mut loads: Vec<Item> = Vec::new();
        for s in &mut r.parts {
            while let Some(it) = s.pins.pop() {
                loads.push(it);
                if loads.len() == self.limit {
                    self.repeater(&mut loads, &mut inputs, place);
                }
            }
        }
        if !loads.is_empty() && loads.len() >= self.limit / 2 {
            if !self.repeater(&mut loads, &mut inputs, place) {
                self.lost.append(&mut loads);
            }
        } else {
            r.pins = loads;
        }
        r.pins.extend(inputs);
    }
}

/// Repairs the fanout of a driver at `drvr` with the loads at `loads` (the index is the load
/// number of `Item::Load`) to at most `limit` per net. `unit` is the length of one micron in
/// the units of the points: a box that is not wider and taller than it is not cut. `place` makes
/// the repeater of a group and returns whether it could.
#[must_use]
pub fn plan(
    drvr: Point,
    loads: &[Point],
    limit: usize,
    unit: i64,
    place: impl FnMut(&Repeater) -> bool,
) -> Fanout {
    plan_with(drvr, loads, limit, unit, false, place)
}

/// [`plan`] with the test fault `flat`: the loads are grouped in the order of the caller, with no
/// bisection of their box.
#[must_use]
pub fn plan_with(
    drvr: Point,
    loads: &[Point],
    limit: usize,
    unit: i64,
    flat: bool,
    mut place: impl FnMut(&Repeater) -> bool,
) -> Fanout {
    let all: Vec<Item> = (0..loads.len()).map(Item::Load).collect();
    if limit == 0 || loads.len() <= limit {
        return Fanout {
            repeaters: Vec::new(),
            top: all,
        };
    }
    let xs = loads.iter().map(|p| i64::from(p.x));
    let ys = loads.iter().map(|p| i64::from(p.y));
    let mut root = Region {
        x0: xs.clone().min().unwrap_or(0),
        x1: xs.max().unwrap_or(0),
        y0: ys.clone().min().unwrap_or(0),
        y1: ys.max().unwrap_or(0),
        pins: all,
        parts: Vec::new(),
    };
    let mut cx = Cx {
        drvr,
        loads,
        reps: Vec::new(),
        lost: Vec::new(),
        limit,
        unit,
        flat,
    };
    cx.subdivide(&mut root);
    cx.make(&mut root, &mut place);
    let mut top = root.pins;
    top.append(&mut cx.lost);
    Fanout {
        repeaters: cx.reps,
        top,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn p(x: i32, y: i32) -> Point {
        Point { x, y }
    }

    fn ok(_: &Repeater) -> bool {
        true
    }

    #[test]
    fn a_net_within_the_limit_is_left_alone() {
        let loads = [p(0, 0), p(100, 100)];
        let f = plan(p(0, 0), &loads, 2, 1, ok);
        assert_eq!(f.repeaters.len(), 0);
        assert_eq!(f.top, vec![Item::Load(0), Item::Load(1)]);
    }

    #[test]
    fn a_square_of_four_with_limit_two_gets_two_repeaters() {
        // Equal sides: the cut is across y at 50. Each half has two loads, popped from the back.
        let loads = [p(0, 0), p(100, 0), p(0, 100), p(100, 100)];
        let f = plan(p(0, 0), &loads, 2, 1, ok);
        assert_eq!(
            f.repeaters,
            vec![
                Repeater {
                    at: p(0, 0),
                    members: vec![Item::Load(1), Item::Load(0)]
                },
                Repeater {
                    at: p(0, 100),
                    members: vec![Item::Load(3), Item::Load(2)]
                },
            ]
        );
        assert_eq!(f.top, vec![Item::Buffer(0), Item::Buffer(1)]);
    }

    #[test]
    fn sixteen_loads_with_limit_four_make_five_repeaters() {
        let loads: Vec<Point> = (0..16).map(|i| p(100 * (i % 4), 100 * (i / 4))).collect();
        let f = plan(p(0, 0), &loads, 4, 1, ok);
        // Two cuts give four parts of four; each half forms two repeaters, and the four repeater
        // inputs of the halves form the fifth.
        assert_eq!(f.repeaters.len(), 5);
        assert_eq!(f.top, vec![Item::Buffer(4)]);
        assert!(f.repeaters.iter().all(|r| r.members.len() == 4));
        let mut seen: Vec<usize> = f
            .repeaters
            .iter()
            .flat_map(|r| r.members.iter())
            .filter_map(|m| {
                if let Item::Load(k) = m {
                    Some(*k)
                } else {
                    None
                }
            })
            .collect();
        seen.sort_unstable();
        assert_eq!(seen, (0..16).collect::<Vec<_>>());
    }

    #[test]
    fn a_group_is_filled_across_parts_and_a_small_remainder_goes_up() {
        // Five loads, limit 4: parts of two and three. One group of four, one load left, which
        // is below half the limit and stays on the driver, before the repeater.
        let loads = [p(0, 0), p(100, 0), p(0, 100), p(100, 100), p(50, 100)];
        let f = plan(p(0, 0), &loads, 4, 1, ok);
        assert_eq!(f.repeaters.len(), 1);
        assert_eq!(f.repeaters[0].members.len(), 4);
        assert_eq!(f.top, vec![Item::Load(2), Item::Buffer(0)]);
    }

    #[test]
    fn a_remainder_of_half_the_limit_gets_its_own_repeater() {
        // Six loads, limit 4: a group of four and a remainder of two (= 4 / 2).
        let loads = [
            p(0, 0),
            p(100, 0),
            p(0, 100),
            p(100, 100),
            p(50, 100),
            p(50, 0),
        ];
        let f = plan(p(0, 0), &loads, 4, 1, ok);
        assert_eq!(f.repeaters.len(), 2);
        assert_eq!(f.repeaters[0].members.len(), 4);
        assert_eq!(f.repeaters[1].members.len(), 2);
        assert_eq!(f.top, vec![Item::Buffer(0), Item::Buffer(1)]);
    }

    #[test]
    fn a_box_not_larger_than_a_unit_is_not_cut() {
        let loads = [p(0, 0), p(0, 0), p(0, 0)];
        let f = plan(p(0, 0), &loads, 2, 1, ok);
        assert_eq!(f.repeaters.len(), 0);
        assert_eq!(f.top.len(), 3);
    }

    #[test]
    fn the_repeaters_of_a_grid_are_at_the_loads_nearest_the_driver() {
        let loads: Vec<Point> = (0..16).map(|i| p(100 * (i % 4), 100 * (i / 4))).collect();
        let f = plan(p(0, 0), &loads, 4, 1, ok);
        let at: Vec<Point> = f.repeaters.iter().map(|r| r.at).collect();
        // Lower half left and right part, upper half left and right part, then the four inputs:
        // the nearest member of each part to (0, 0), the first of equals.
        assert_eq!(
            at,
            vec![p(0, 0), p(200, 0), p(0, 200), p(200, 200), p(0, 0)]
        );
        assert_eq!(
            f.repeaters[4].members,
            vec![
                Item::Buffer(1),
                Item::Buffer(0),
                Item::Buffer(3),
                Item::Buffer(2)
            ]
        );
    }

    #[test]
    fn a_wide_row_is_not_cut() {
        // dy is 0: the box is not taller than the unit, whatever its width.
        let loads: Vec<Point> = (0..6).map(|i| p(1000 * i, 0)).collect();
        let f = plan(p(0, 0), &loads, 2, 1000, ok);
        assert_eq!(f.repeaters.len(), 0);
        assert_eq!(f.top.len(), 6);
    }

    #[test]
    fn a_box_one_unit_wide_is_not_cut_and_a_wider_one_is() {
        let loads = [p(0, 0), p(1000, 5000), p(0, 5000)];
        let f = plan(p(0, 0), &loads, 2, 1000, ok);
        assert_eq!(f.repeaters.len(), 0);
        let f = plan(p(0, 0), &loads, 2, 999, ok);
        assert_eq!(f.repeaters.len(), 2);
    }

    #[test]
    fn a_pin_on_the_cut_goes_to_the_lower_part() {
        // The box is 100 by 100, cut across y at 50; the load 2 is on the cut and joins the
        // load 0 below. Limit 2: the lower part is the group [2, 0] (popped from the back).
        let loads = [p(0, 0), p(100, 100), p(50, 50)];
        let f = plan(p(0, 0), &loads, 2, 1, ok);
        assert_eq!(f.repeaters[0].members, vec![Item::Load(2), Item::Load(0)]);
        // The same across x for a wide box: the load 2 at x = 50 is on the cut.
        let loads = [p(0, 0), p(100, 10), p(50, 5)];
        let f = plan(p(0, 0), &loads, 2, 1, ok);
        assert_eq!(f.repeaters[0].members, vec![Item::Load(2), Item::Load(0)]);
    }

    #[test]
    fn a_limit_of_one_puts_every_load_behind_a_repeater() {
        let loads = [p(0, 0), p(100, 0), p(0, 100)];
        let f = plan(p(0, 0), &loads, 1, 1, ok);
        // Five repeaters: the three loads, then the two inputs of the first part again, as the
        // parts cannot reduce below one.
        assert_eq!(f.repeaters.len(), 5);
        assert_eq!(
            f.top,
            vec![Item::Buffer(2), Item::Buffer(3), Item::Buffer(4)]
        );
    }

    #[test]
    fn a_failed_repeater_leaves_the_group_to_grow_and_the_end_retries_it() {
        // The square of four, limit 2: the first group fails and keeps both loads; the next
        // two loads join it (it is never equal to the limit again); the retry at the end of
        // the part succeeds with all four.
        let loads = [p(0, 0), p(100, 0), p(0, 100), p(100, 100)];
        let mut calls = 0;
        let f = plan(p(0, 0), &loads, 2, 1, |_| {
            calls += 1;
            calls > 1
        });
        assert_eq!(calls, 2);
        assert_eq!(f.repeaters.len(), 1);
        assert_eq!(
            f.repeaters[0].members,
            vec![Item::Load(1), Item::Load(0), Item::Load(3), Item::Load(2)]
        );
        assert_eq!(f.top, vec![Item::Buffer(0)]);
    }

    #[test]
    fn a_group_that_fails_twice_stays_on_the_driver() {
        let loads = [p(0, 0), p(100, 0), p(0, 100), p(100, 100)];
        let f = plan(p(0, 0), &loads, 2, 1, |_| false);
        assert_eq!(f.repeaters.len(), 0);
        assert_eq!(
            f.top,
            vec![Item::Load(1), Item::Load(0), Item::Load(3), Item::Load(2)]
        );
    }
}
