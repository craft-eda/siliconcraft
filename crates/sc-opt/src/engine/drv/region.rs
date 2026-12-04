//! The fanout repair by bisection of the load box (`RepairDesign::subdivideRegion`,
//! `makeRegionRepeaters`, `makeFanoutRepeater` \[@openroad-rsz-design-code\]).
//!
//! The box of the loads is cut across its longer side until each part has at most the limit.
//! Repeaters are made bottom up: the loads of the parts, in the order the published code pops
//! them, go in groups of the limit behind one repeater placed at the load nearest the driver; a
//! remainder of at least half the limit gets a repeater too, a smaller one is passed up to the
//! enclosing part with the repeater inputs. What the driver is left with can still be above the
//! limit; the repair of a repeater net runs again without the fanout check.

use sc_core::geom::Point;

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
    /// What the driver drives: loads passed up and repeaters.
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
    limit: usize,
    unit: i64,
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
    fn repeater(&mut self, loads: &mut Vec<Item>, inputs: &mut Vec<Item>) {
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
        let j = self.reps.len();
        self.reps.push(Repeater {
            at,
            members: std::mem::take(loads),
        });
        inputs.push(Item::Buffer(j));
    }

    /// `makeRegionRepeaters`.
    fn make(&mut self, r: &mut Region) {
        if r.parts.is_empty() {
            return;
        }
        for s in &mut r.parts {
            self.make(s);
        }
        let mut inputs = Vec::new();
        let mut loads: Vec<Item> = Vec::new();
        for s in &mut r.parts {
            while let Some(it) = s.pins.pop() {
                loads.push(it);
                if loads.len() == self.limit {
                    self.repeater(&mut loads, &mut inputs);
                }
            }
        }
        if !loads.is_empty() && loads.len() >= self.limit / 2 {
            self.repeater(&mut loads, &mut inputs);
        } else {
            r.pins = loads;
        }
        r.pins.extend(inputs);
    }
}

/// Repairs the fanout of a driver at `drvr` with the loads at `loads` (the index is the load
/// number of `Item::Load`) to at most `limit` per net. `unit` is the length of one micron in
/// the units of the points: a box not wider and taller than it is not cut.
#[must_use]
pub fn plan(drvr: Point, loads: &[Point], limit: usize, unit: i64) -> Fanout {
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
        limit,
        unit,
    };
    cx.subdivide(&mut root);
    cx.make(&mut root);
    Fanout {
        repeaters: cx.reps,
        top: root.pins,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn p(x: i32, y: i32) -> Point {
        Point { x, y }
    }

    #[test]
    fn a_net_within_the_limit_is_left_alone() {
        let loads = [p(0, 0), p(100, 100)];
        let f = plan(p(0, 0), &loads, 2, 1);
        assert_eq!(f.repeaters.len(), 0);
        assert_eq!(f.top, vec![Item::Load(0), Item::Load(1)]);
    }

    #[test]
    fn a_square_of_four_with_limit_two_gets_two_repeaters() {
        // Equal sides: the cut is across y at 50. Each half has two loads, popped from the back.
        let loads = [p(0, 0), p(100, 0), p(0, 100), p(100, 100)];
        let f = plan(p(0, 0), &loads, 2, 1);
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
        let f = plan(p(0, 0), &loads, 4, 1);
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
        let f = plan(p(0, 0), &loads, 4, 1);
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
        let f = plan(p(0, 0), &loads, 4, 1);
        assert_eq!(f.repeaters.len(), 2);
        assert_eq!(f.repeaters[0].members.len(), 4);
        assert_eq!(f.repeaters[1].members.len(), 2);
        assert_eq!(f.top, vec![Item::Buffer(0), Item::Buffer(1)]);
    }

    #[test]
    fn a_box_not_larger_than_a_unit_is_not_cut() {
        let loads = [p(0, 0), p(0, 0), p(0, 0)];
        let f = plan(p(0, 0), &loads, 2, 1);
        assert_eq!(f.repeaters.len(), 0);
        assert_eq!(f.top.len(), 3);
    }
}
