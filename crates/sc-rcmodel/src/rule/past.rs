//! How far a neighbour acts past its end: section 7 of the rule.

use super::First;
use super::lack::{Lack, absent};

/// The power of the smooth smaller one of two lengths. From five made-up stacks and one open kit.
const POWER: f64 = 1.7;
/// The metal around the end counts up to here on both sides of it, over half the length on which one crossing wire acts.
pub(crate) const STRETCH: f64 = 2.0;

/// A neighbour that ends beside a wire.
#[derive(Clone, Copy, Debug)]
pub struct NeighbourEnd<'a> {
    /// Which neighbour of the wire it is: the left one, or the right one.
    pub side: usize,
    /// The next layers below and above. Places along the wire are from the end of the neighbour, where it is in silicon.
    pub first: [First<'a>; 2],
    /// Where the wire beside it begins and ends, from there.
    pub wire: [f64; 2],
    /// Half the distance in silicon to the next metal in line with the neighbour, whatever its net. `None` without any.
    pub half: Option<f64>,
}

/// A length over the gap: a line in one over the gap between the solved gaps, and the nearest one beyond them.
#[derive(Clone, Debug)]
struct Line(Vec<(f64, f64)>);

impl Line {
    fn new(mut points: Vec<(f64, f64)>) -> Option<Self> {
        points.sort_by(|a, b| a.0.total_cmp(&b.0));
        (!points.is_empty()).then_some(Self(points))
    }

    fn at(&self, gap: f64) -> f64 {
        let x = 1.0 / gap;
        let i = self.0.partition_point(|p| p.0 <= x);
        match (i.checked_sub(1).and_then(|i| self.0.get(i)), self.0.get(i)) {
            (Some(a), Some(b)) => a.1 + (x - a.0) / (b.0 - a.0) * (b.1 - a.1),
            (Some(a), None) | (None, Some(a)) => a.1,
            (None, None) => 0.0,
        }
    }
}

/// A neighbour that ends half way through a pattern: its gap, half the length, and the total of the wire with it, with
/// neighbours that do not end, and alone.
pub(crate) struct Gone {
    pub(crate) gap: f64,
    pub(crate) half: f64,
    pub(crate) total: f64,
    pub(crate) full: f64,
    pub(crate) lone: f64,
}

/// The reach of a neighbour past its end by the gap, far from other metal and between plates on the next layers.
#[derive(Clone, Debug)]
pub(crate) struct Past {
    far: Line,
    /// `None` when these are the same planes.
    near: Option<Line>,
}

/// The reach by the gap. A gap at which neighbours add nothing has none.
fn line(ends: &[Gone]) -> Result<Line, Lack> {
    let adds = ends.iter().filter(|e| e.full > e.lone);
    let reach = |e: &Gone| e.half * (2.0 * (e.total - e.lone) / (e.full - e.lone) - 1.0);
    let found = Line::new(adds.map(|e| (1.0 / e.gap, reach(e))).collect());
    found.ok_or(absent("no patterns for a neighbour that ends"))
}

impl Past {
    /// From the ends between both pairs of planes.
    pub(crate) fn new(far: &[Gone], near: Option<&[Gone]>) -> Result<Self, Lack> {
        Ok(Self {
            far: line(far)?,
            near: near.map(line).transpose()?,
        })
    }

    /// The largest of all.
    pub(crate) fn furthest(&self) -> f64 {
        let near = self.near.iter().flat_map(|n| &n.0);
        self.far.0.iter().chain(near).fold(0.0, |m, p| p.1.max(m))
    }

    /// How far it acts at a gap, with this part of a plate around and other metal in line this far away, halved.
    pub(crate) fn reach(&self, gap: f64, part: f64, half: Option<f64>) -> f64 {
        let far = self.far.at(gap);
        let near = self.near.as_ref().map_or(far, |n| n.at(gap));
        let reach = far + part.clamp(0.0, 1.0) * (near - far);
        match half {
            Some(half) if half <= 0.0 || reach <= 0.0 => reach.min(half),
            Some(half) => (reach.powf(-POWER) + half.powf(-POWER)).powf(-1.0 / POWER),
            None => reach,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn past(far: &[(f64, f64)], near: &[(f64, f64)]) -> Past {
        let of = |all: &[(f64, f64)]| Line::new(all.iter().map(|(g, r)| (1.0 / g, *r)).collect());
        Past {
            far: of(far).unwrap(),
            near: of(near),
        }
    }

    /// Breaks when a gap between two solved ones, or beyond them, has another reach than a line in one over the gap.
    #[test]
    fn a_reach_goes_by_the_gap_and_by_what_is_around() {
        let p = past(
            &[(0.1, 0.1), (0.2, 0.2), (0.4, 0.3)],
            &[(0.1, 0.06), (0.2, 0.1)],
        );
        let near = |a: f64, b: f64| assert!((a - b).abs() < 1e-12, "{a} {b}");
        near(p.reach(0.2, 0.0, None), 0.2);
        // Half way in one over the gap.
        near(p.reach(1.0 / 7.5, 0.0, None), 0.15);
        near(p.reach(0.05, 0.0, None), 0.1);
        near(p.reach(9.0, 0.0, None), 0.3);
        near(p.reach(0.1, 1.0, None), 0.06);
        near(p.reach(0.1, 0.5, None), 0.08);
        // The same planes near and far.
        near(past(&[(0.1, 0.1)], &[]).reach(0.1, 1.0, None), 0.1);
    }

    /// Breaks when the reach goes past the middle between two ends, or is cut instead of bent.
    #[test]
    fn an_end_that_faces_another_acts_less_far() {
        let p = past(&[(0.1, 0.1)], &[]);
        let of = |half: f64| p.reach(0.1, 0.0, Some(half));
        assert!((of(0.1) - 0.1 * 2.0_f64.powf(-1.0 / POWER)).abs() < 1e-12);
        assert!(of(0.01) < 0.01 && of(0.01) > 0.0098);
        assert!(of(10.0) < 0.1 && of(10.0) > 0.0999);
        assert_eq!([of(0.0), of(-0.01)], [0.0, -0.01]);
        // One that does not reach its own end.
        assert_eq!(
            past(&[(0.1, -0.02)], &[]).reach(0.1, 0.0, Some(0.05)),
            -0.02
        );
    }
}
