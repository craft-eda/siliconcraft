//! Section 3 of the rule: tables of the process, and from drawn sizes to those in silicon.

#![expect(
    clippy::many_single_char_names,
    reason = "the names are those of the page of the rule"
)]

use super::lack::{Lack, absent, range, size};
use crate::content::{
    Bias, ByMasks, CutBias, Grid, Metal, Quantity, Sizes, Table, ThicknessChange,
};

/// The mask of a shape, or none.
pub type Mask = Option<u32>;

/// A size as it is drawn and in silicon.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Both {
    pub(crate) drawn: f64,
    pub(crate) silicon: f64,
    /// A table that is an error outside its points is read at the nearest one all the same.
    pub(crate) held: bool,
}

impl Both {
    pub(crate) fn drawn(x: f64) -> Self {
        Self::new(x, x)
    }

    pub(crate) fn new(drawn: f64, silicon: f64) -> Self {
        let held = false;
        Self {
            drawn,
            silicon,
            held,
        }
    }
}

/// A table at a place. An infinite size reads the largest one.
pub(crate) fn table(t: &Table, of: impl Fn(Quantity) -> Option<Both>) -> Result<f64, Lack> {
    let g: &Grid = match t {
        Table::Number(x) => return Ok(*x),
        Table::Grid(g) => g,
    };
    // For each axis the lower point and how far the place is on the way to the next one. Tables have up to three.
    let mut spots = [(0_usize, 0.0_f64, 1_usize); 4];
    for (a, spot) in g.axes.iter().zip(&mut spots) {
        let both = of(a.name).ok_or(absent("a table asks for a size that is not given"))?;
        let x = if a.sizes == Sizes::Silicon {
            both.silicon
        } else {
            both.drawn
        };
        let (Some(first), Some(last)) = (a.points.first(), a.points.last()) else {
            return Err(absent("a table without points"));
        };
        if g.strict && !both.held && x.is_finite() && !(*first..=*last).contains(&x) {
            return Err(range("a size is outside a table"));
        }
        let x = x.clamp(*first, *last);
        let n = a.points.len();
        let i = a.points.partition_point(|p| *p <= x);
        let i = i.saturating_sub(1).min(n.saturating_sub(2));
        let u = match (a.points.get(i), a.points.get(i + 1)) {
            (Some(a), Some(b)) => (x - a) / (b - a),
            _ => 0.0,
        };
        *spot = (i, u, n);
    }
    let count = g.axes.len();
    let spots = spots
        .get(..count)
        .ok_or(absent("a table with too many axes"))?;
    let mut sum = 0.0;
    for corner in 0..1_usize << count {
        let (mut place, mut weight) = (0, 1.0);
        for (k, (i, u, n)) in spots.iter().enumerate() {
            let more = corner >> k & 1;
            place = place * n + i + more;
            weight *= if more == 1 { *u } else { 1.0 - u };
        }
        if weight > 0.0 {
            sum += weight * g.values.get(place).copied().unwrap_or(0.0);
        }
    }
    Ok(sum)
}

/// The size in silicon of a cut of a drawn size.
pub(crate) fn cut(b: &CutBias, drawn: [f64; 2]) -> Result<[f64; 2], Lack> {
    let [x, y] = drawn;
    let (shorter, longer) = (x.min(y), x.max(y));
    let out = |t: &Table| {
        table(t, |q| match q {
            Quantity::Shorter => Some(Both::drawn(shorter)),
            Quantity::Longer => Some(Both::drawn(longer)),
            _ => None,
        })
    };
    let (a, b) = (2.0 * out(&b.shorter)?, 2.0 * out(&b.longer)?);
    Ok(if x <= y {
        [x + a, y + b]
    } else {
        [x + b, y + a]
    })
}

/// The first table for a pair of masks.
pub(crate) fn by_masks(all: &[ByMasks], own: Mask, other: Mask) -> Result<&Table, Lack> {
    let fits = |e: &&ByMasks| match (&e.pairs, own, other) {
        (None, _, _) => true,
        (Some(p), Some(a), Some(b)) => p.contains(&[a, b]),
        _ => false,
    };
    let found = all.iter().find(fits);
    found
        .map(|e| &e.table)
        .ok_or(absent("no table for this pair of masks"))
}

/// Up to three wires in a row.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Row {
    /// Their drawn widths.
    pub(crate) widths: [f64; 3],
    /// The place of our own wire. For the others a width outside a table reads the nearest point.
    pub(crate) own: usize,
    pub(crate) masks: [Mask; 3],
    /// The spacings between them.
    pub(crate) spacings: [f64; 2],
    pub(crate) count: usize,
}

/// The widths and the gaps in silicon.
pub(crate) fn etch(bias: &Bias, row: &Row) -> Result<([f64; 3], [f64; 2]), Lack> {
    let mut widths = row.widths;
    let mut gaps = row.spacings;
    for step in bias {
        let mut moves = [[0.0; 2]; 3];
        for (i, moves) in moves.iter_mut().enumerate().take(row.count) {
            for (k, out) in moves.iter_mut().enumerate() {
                let there = if k == 0 { i > 0 } else { i + 1 < row.count };
                let (drawn, silicon, other) = if there {
                    let gap = i + k - 1;
                    (row.spacings[gap], gaps[gap], row.masks[i + 2 * k - 1])
                } else {
                    (f64::INFINITY, f64::INFINITY, row.masks[i])
                };
                let t = by_masks(step, row.masks[i], other)?;
                *out = table(t, |q| match q {
                    Quantity::Width => Some(Both {
                        drawn: row.widths[i],
                        silicon: widths[i],
                        held: i != row.own,
                    }),
                    Quantity::Spacing => Some(Both::new(drawn, silicon)),
                    _ => None,
                })?;
            }
        }
        for i in 0..row.count {
            widths[i] += moves[i][0] + moves[i][1];
        }
        for (i, gap) in gaps
            .iter_mut()
            .enumerate()
            .take(row.count.saturating_sub(1))
        {
            *gap -= moves[i][1] + moves[i + 1][0];
        }
    }
    let gaps_left = gaps.iter().take(row.count.saturating_sub(1));
    if widths
        .iter()
        .take(row.count)
        .chain(gaps_left)
        .all(|x| *x > 0.0)
    {
        Ok((widths, gaps))
    } else {
        Err(size("no metal or no gap is left in silicon"))
    }
}

/// A wire in silicon with its neighbours.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct Silicon {
    pub(crate) width: f64,
    /// Infinite where there is no neighbour.
    pub(crate) gaps: [f64; 2],
}

/// A neighbour as it is drawn.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Neighbour {
    pub(crate) spacing: f64,
    pub(crate) width: f64,
    pub(crate) mask: Mask,
}

/// What is on the left and on the right.
pub(crate) type Sides = [Option<Neighbour>; 2];

/// A wire between two neighbours, or none.
pub(crate) fn wire(bias: &Bias, width: f64, mask: Mask, beside: Sides) -> Result<Silicon, Lack> {
    let mut row = Row {
        widths: [width; 3],
        own: usize::from(beside[0].is_some()),
        masks: [mask; 3],
        spacings: [0.0; 2],
        count: 1,
    };
    let own = row.own;
    if let Some(near) = beside[0] {
        row.widths[0] = near.width;
        row.masks[0] = near.mask;
        row.spacings[0] = near.spacing;
        row.count += 1;
    }
    if let Some(near) = beside[1] {
        row.widths[own + 1] = near.width;
        row.masks[own + 1] = near.mask;
        row.spacings[own] = near.spacing;
        row.count += 1;
    }
    let (widths, gaps) = etch(bias, &row)?;
    let left = beside[0].map_or(f64::INFINITY, |_| gaps[0]);
    let right = beside[1].map_or(f64::INFINITY, |_| gaps[own]);
    Ok(Silicon {
        width: widths[own],
        gaps: [left, right],
    })
}

/// A table over drawn width and spacing.
pub(crate) fn drawn(t: &Table, width: f64, spacing: f64) -> Result<f64, Lack> {
    table(t, |q| match q {
        Quantity::Width => Some(Both::drawn(width)),
        Quantity::Spacing => Some(Both::drawn(spacing)),
        _ => None,
    })
}

/// A table over drawn width and spacing, for a neighbour: outside its widths it is read at the nearest one.
pub(crate) fn beside(t: &Table, near: &Neighbour) -> Result<f64, Lack> {
    table(t, |q| match q {
        Quantity::Width => Some(Both {
            held: true,
            ..Both::drawn(near.width)
        }),
        Quantity::Spacing => Some(Both::drawn(near.spacing)),
        _ => None,
    })
}

/// A list of sizes with two numbers each, linear between and the nearest outside.
pub(crate) fn rows(all: &[[f64; 3]], x: f64) -> [f64; 2] {
    let after = all.partition_point(|r| r[0] <= x);
    let before = after.checked_sub(1).and_then(|i| all.get(i));
    match (before, all.get(after)) {
        (Some(a), Some(b)) => {
            let u = (x - a[0]) / (b[0] - a[0]);
            [1, 2].map(|k: usize| a[k] + u * (b[k] - a[k]))
        }
        (Some(r), None) | (None, Some(r)) => [r[1], r[2]],
        (None, None) => [0.0; 2],
    }
}

/// The thickness at a drawn density.
pub(crate) fn thickness(m: &Metal, width: Both, density: f64) -> Result<f64, Lack> {
    let Some(c): Option<&ThicknessChange> = m.thickness_change.as_ref() else {
        return Ok(m.thickness);
    };
    let w = if c.sizes == Sizes::Silicon {
        width.silicon
    } else {
        width.drawn
    };
    let mut density = density;
    if c.density == Sizes::Silicon {
        density *= width.silicon / width.drawn;
    }
    if let Some(limits) = &c.density_limits {
        let [least, most] = rows(limits, w);
        density = density.max(least).min(most);
    }
    let fits = |r: &&crate::content::Range| r.up_to.is_none_or(|u| w <= u);
    let terms = c.ranges.iter().find(fits).map(|r| r.terms.as_slice());
    let power = |x: f64, n: u32| (0..n).fold(1.0, |p, _| p * x);
    let each = terms.unwrap_or_default().iter();
    let change: f64 = each
        .map(|t| t.factor * power(density, t.density) * power(w, t.width))
        .sum();
    let found = m.thickness * (1.0 + change);
    let found = c.limits.map_or(found, |[a, b]| found.max(a).min(b));
    if found > 0.0 {
        Ok(found)
    } else {
        Err(size("no metal is left at this density"))
    }
}
