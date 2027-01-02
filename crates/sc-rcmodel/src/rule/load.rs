//! From the sorted records of a corner to what a question needs of each layer.

use std::collections::BTreeMap;

use super::curve::{Curve, Lone, Surface, blend};
use super::lack::{Lack, absent, at_least, range, unsolved};
use super::past::{Gone, Past};
use super::solid::same;
use super::sort::{Change, Entry, Plane, Role, Sorted, Sorter, Stops, Tip};
use super::tip::{Targets, Tips};
use crate::check::SAME;
use crate::content::Metal;
use crate::steps;

/// Distances beyond this, over the height of the second layer, do not count.
pub(crate) const FARTHEST: f64 = 3.1;
/// A term below this part of the total has no ratio.
pub(crate) const SMALL: f64 = 0.02;

const HOLE: Lack = unsolved("points without a result");
/// For an end without and with neighbours.
const ENDS: [Lack; 2] = [
    unsolved("an end alone, or the same wire without one, has no result"),
    unsolved("an end between two neighbours, or the same wire without one, has no result"),
];
pub(crate) const NO_TIPS: Lack = absent("no patterns for an end near crossing wires");

/// The values of a wire between two planes, and how changes move them.
#[derive(Debug)]
pub(crate) struct Pair {
    /// With no neighbour, one, and two.
    pub(crate) plain: [Option<Surface<3>>; 3],
    pub(crate) down: [Option<Surface<3>>; 3],
    pub(crate) beside: [Option<Surface<3>>; 3],
    /// By the logarithm of the factor.
    pub(crate) between: [Vec<(f64, Surface<3>)>; 3],
}

/// What changes do between one of the two extreme pairs of planes. The two terms are both planes together,
/// and the neighbour.
#[derive(Debug, Default)]
pub(crate) struct Extreme {
    /// Thin, wide, half, and full, by the number of neighbours.
    pub(crate) changes: [[Option<Surface<2>>; 3]; 4],
    /// The plain values at the points of the thin neighbours only.
    pub(crate) coarse: [Option<Surface<3>>; 3],
}

/// The reach of crossing wires.
#[derive(Debug)]
pub(crate) struct Reaches {
    pub(crate) ws: Vec<f64>,
    pub(crate) least_gap: f64,
    /// Widths of crossing wires, and the logarithms of their spacings.
    pub(crate) widths: Vec<f64>,
    pub(crate) spacings: Vec<f64>,
    /// The curves over one over the gap, for each term, by width, crossing width, and spacing.
    pub(crate) curves: Vec<[Curve; 4]>,
}

impl Reaches {
    pub(crate) fn curve(&self, w: usize, width: usize, spacing: usize) -> Option<&[Curve; 4]> {
        let n = self.spacings.len();
        self.curves
            .get((w * self.widths.len() + width) * n + spacing)
    }
}

/// How metal on a second layer acts.
#[derive(Clone, Debug)]
pub(crate) struct Second {
    /// Over one over the gap: the reach, the spread and the power without crossing wires, and with them.
    curves: [Curve; 6],
    /// Those wires: width and spacing.
    pub(crate) crossing: [f64; 2],
    /// The least part of a plate that these wires are for what is behind them.
    least: f64,
}

/// How metal on a second layer acts for a wire between its neighbours.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Acts {
    /// How much wider than drawn it is, without crossing wires and with them.
    reach: [f64; 2],
    /// How much wider the curve is that its parts are read from.
    spread: [f64; 2],
    /// The power of what it leaves that gets to what is behind it.
    power: [f64; 2],
}

const TOO_LARGE: Lack = range("the reach of the metal on the second layer is too large");

/// The limits of the spread.
const SPREAD: [f64; 2] = [0.5, 3.0];

impl Acts {
    /// The reach and the spread behind crossing wires that are `part` times as much of a plate as those that
    /// were solved.
    pub(crate) fn behind(&self, part: f64) -> [f64; 3] {
        let line = |[a, b]: [f64; 2]| a + (b - a) * part;
        let spread = line(self.spread).clamp(SPREAD[0], SPREAD[1]);
        let [reach, power] = [self.reach, self.power].map(|ends| at_least(line(ends), 0.0));
        [reach, spread, power]
    }
}

impl Second {
    /// The mean of what both gaps give, each no less than the first solved one.
    pub(crate) fn at(&self, gaps: [f64; 2]) -> Acts {
        let one = |i: usize| {
            let curve = self.curves.get(i);
            let of = |gap: f64| curve.and_then(|c| c.near(1.0 / gap)).unwrap_or(0.0);
            f64::midpoint(of(gaps[0]), of(gaps[1]))
        };
        Acts {
            reach: [one(0), one(3)],
            spread: [one(1), one(4)],
            power: [one(2), one(5)],
        }
    }

    /// The largest reach and spread that any crossing wires can give.
    pub(crate) fn most(&self, acts: &Acts) -> [f64; 2] {
        let ([a, b, _], [c, d, _]) = (acts.behind(0.0), acts.behind(1.0 / self.least));
        [a.max(c), b.max(d)]
    }
}

/// How far to the side the sum for a spread can go, over the height of the second layer.
const WIDEST: f64 = FARTHEST * SPREAD[1];
/// The most wires of a row on the second layer on each side that the sum for its spread goes over.
const MOST_WIRES: f64 = 1e4;

/// Whether the places of a row on the second layer, in order, go from 0 to half of the pitch in even steps, and it has no
/// more wires over the width of the curve than are still wires.
fn are_even(here: &[&Entry], height: f64) -> bool {
    let steps = here.len().saturating_sub(1);
    let count = |i: usize| f64::from(u32::try_from(i).unwrap_or(0));
    let pitch = here.first().map_or(0.0, |e| e.at[4]);
    let step = 0.5 * pitch / count(steps);
    let fits = |(i, e): (usize, &&Entry)| same(e.at[5], count(i) * step);
    let few = WIDEST * height < MOST_WIRES * pitch;
    steps > 0 && step > SAME && few && here.iter().enumerate().all(fits)
}

/// The spread with which wires `wide` at a `pitch` and a height have this share of a plate when one of them is over
/// the middle of the wire. They are no wider than the widest drawn one and [`WIDEST`] of the height together, so
/// [`most_wires`] says how many the sum goes over.
fn spread(share: f64, wide: f64, pitch: f64, height: f64) -> f64 {
    /// Halvings of the limits, which leave nothing but rounding.
    const HALVINGS: u32 = 60;
    let over = |spread: f64| {
        let h = height * spread;
        let one = |middle: f64| {
            super::metal::part((middle + 0.5 * wide) / h)
                - super::metal::part((middle - 0.5 * wide) / h)
        };
        let mut sum = one(0.0);
        let mut middle = pitch;
        while middle - 0.5 * wide < FARTHEST * h {
            steps::count(1);
            sum += 2.0 * one(middle);
            middle += pitch;
        }
        sum
    };
    let [mut low, mut high] = SPREAD;
    for _ in 0..HALVINGS {
        let middle = f64::midpoint(low, high);
        // A wider curve gives less to the wire over the middle.
        if over(middle) > share {
            low = middle;
        } else {
            high = middle;
        }
    }
    f64::midpoint(low, high)
}

/// How much wider than drawn the wires of a row act. No spread lets that be more than this, and the sum for one would go over
/// as many wires as the charges say.
fn reach(found: f64, height: f64) -> Result<f64, Lack> {
    if found > 0.0 && found <= WIDEST * height {
        Ok(found)
    } else {
        Err(TOO_LARGE)
    }
}

/// The most wires on one side of a row that a sum for its spread goes over: up to the width of the curve, and half of a wire
/// further. Each acts at most [`WIDEST`] of the height wider than it is drawn, or it has no answer.
fn most_wires(height: f64, narrow: f64, pitch: f64) -> f64 {
    (1.5 * WIDEST * height + 0.5 * narrow) / pitch + 1.0
}

/// What is known about the capacitance of a layer.
#[derive(Debug)]
pub(crate) struct Layer {
    /// The next three layers below, and above.
    pub(crate) sides: [Vec<usize>; 2],
    pub(crate) pairs: BTreeMap<[Plane; 2], Pair>,
    /// Between the next planes, and with nothing around.
    pub(crate) extremes: [Extreme; 2],
    /// By side, then for the third layer behind, then with nothing on the other side.
    pub(crate) reaches: BTreeMap<(bool, bool, bool), Reaches>,
    /// By side: how far past a piece other metal can change how far the metal over it acts.
    pub(crate) along: [std::sync::OnceLock<f64>; 2],
    pub(crate) second: [Result<Second, Lack>; 2],
    pub(crate) ends: Result<Targets, Lack>,
    /// Ends near crossing wires, by side.
    pub(crate) tips: [Result<Tips, Lack>; 2],
    /// How far a neighbour acts past its end.
    pub(crate) past: Result<Past, Lack>,
}

fn total(c: &[f64; 4], count: u8) -> f64 {
    c[0] + c[1] + f64::from(count) * c[2]
}

/// The different sizes, in order.
fn sizes(all: impl Iterator<Item = f64>) -> Vec<f64> {
    let mut all: Vec<f64> = all.collect();
    all.sort_by(f64::total_cmp);
    all.dedup_by(|a, b| same(*a, *b));
    all
}

fn near(list: &[Entry], at: &[(usize, f64)]) -> Option<[f64; 4]> {
    steps::count(list.len());
    let here = |e: &&Entry| at.iter().all(|(i, x)| same(e.at[*i], *x));
    list.iter().find(here)?.charge
}

/// The points of a use, to look for many places among them. Those with one value of the size that has the most values are
/// together, so a look at all places of a grid takes no more than all points for each place of the other sizes.
struct Listed<'a> {
    all: &'a [Entry],
    /// Which size it is, and the points in its order.
    by: usize,
    order: Vec<usize>,
}

impl<'a> Listed<'a> {
    /// `asked` are the sizes that each question has.
    fn new(all: &'a [Entry], asked: &[usize]) -> Self {
        let count = |i: &usize| sizes(all.iter().map(|e| e.at[*i])).len();
        let by = asked.iter().copied().max_by_key(count).unwrap_or(0);
        let mut order: Vec<usize> = (0..all.len()).collect();
        order.sort_by(|a, b| all[*a].at[by].total_cmp(&all[*b].at[by]));
        Self { all, by, order }
    }

    /// The first point there.
    fn find(&self, at: &[(usize, f64)]) -> Option<&'a Entry> {
        let there = |i: &&usize| at.iter().all(|(k, x)| same(self.all[**i].at[*k], *x));
        let here = match at.iter().find(|(k, _)| *k == self.by) {
            Some((_, x)) => {
                // A little more than what counts as the same, which is looked at then.
                let [low, high] = [x - 2.0 * SAME, x + 2.0 * SAME];
                let of = |i: &usize| self.all[*i].at[self.by];
                let first = self.order.partition_point(|i| of(i) < low);
                let after = self.order.partition_point(|i| of(i) <= high);
                &self.order[first..after]
            }
            None => &self.order,
        };
        steps::count(here.len());
        here.iter().filter(there).min().map(|i| &self.all[*i])
    }

    fn charge(&self, at: &[(usize, f64)]) -> Option<[f64; 4]> {
        self.find(at)?.charge
    }
}

/// The ratio of a term with a change to the one without.
fn ratio(without: f64, with: f64, total: f64) -> f64 {
    if without <= 0.0 {
        return 1.0;
    }
    blend(1.0, with / without, without.min(with) / (SMALL * total))
}

/// The most points of all records for one use. Each is compared with each other one.
pub(crate) const MOST_POINTS: usize = 1000;
/// The most places of a corner: those of the grid over all sizes of each use, and the wires of each row on a second layer
/// that the sum for its spread goes over, each as [`SUMS`] places.
pub(crate) const MOST_PLACES: usize = 1_000_000;
/// A wire of such a row is as much work as so many places, as the sum is made for each halving of the limits of the spread.
const SUMS: f64 = 10.0;

/// Builds the layers of a corner.
pub(crate) struct Loader<'a> {
    pub(crate) sorted: &'a Sorted,
    pub(crate) tips: &'a [Tip],
    pub(crate) sorter: &'a Sorter<'a>,
    /// The routing layers with metal, from the lowest up, and the metal of every layer.
    pub(crate) routing: Vec<usize>,
    pub(crate) metals: Vec<Option<&'a Metal>>,
    /// The smallest drawn width of each layer.
    pub(crate) least: Vec<f64>,
}

impl Loader<'_> {
    /// How many places the patterns of the corner have, see [`MOST_PLACES`]. One axis can set all sizes at once, so that is
    /// no number of points. Nothing is made for a place before this is known.
    pub(crate) fn places(&self) -> usize {
        let grid = |all: &[Entry]| {
            let each = (0..6).map(|i| sizes(all.iter().map(|e| e.at[i])).len());
            each.fold(1, usize::saturating_mul)
        };
        let wires = |role: &Role, all: &[Entry]| {
            let Role::Row { layer, on, .. } = role else {
                return 0;
            };
            let height = self.height(*layer, *on).unwrap_or(0.0);
            let narrow = self.least.get(*on).copied().unwrap_or(0.0);
            // Rows with more over the height have no answer, and one that has too many by its drawn width alone is too much.
            let first = all.iter().filter(|e| same(e.at[5], 0.0) && e.at[4] > 0.0);
            let each = first.map(|e| {
                let pitch = e.at[4];
                let counts = WIDEST * height < MOST_WIRES * pitch;
                if counts {
                    most_wires(height, narrow, pitch)
                } else {
                    0.0
                }
            });
            #[expect(
                clippy::cast_possible_truncation,
                clippy::cast_sign_loss,
                reason = "it is above 0, and what is too large for the type is too much"
            )]
            let all = (SUMS * each.sum::<f64>()) as usize;
            all
        };
        // The plain values of wires with neighbours are at the widths of those without.
        let joined = |role: &Role, all: &[Entry]| {
            let Role::Wires {
                layer,
                change: change @ Change::Plain,
                planes,
                count: 1..,
            } = *role
            else {
                return 0;
            };
            let alone = self.wires(layer, change, planes, 0).unwrap_or_default();
            let of = |all: &[Entry], i: usize| sizes(all.iter().map(|e| e.at[i])).len();
            of(alone, 0) * of(all, 1)
        };
        let each = self.sorted.iter();
        let each = each.map(|(role, all)| {
            let own = grid(all).max(joined(role, all));
            own.saturating_add(wires(role, all))
        });
        each.fold(0, usize::saturating_add)
    }

    fn wires(
        &self,
        layer: usize,
        change: Change,
        planes: [Plane; 2],
        count: u8,
    ) -> Option<&[Entry]> {
        let role = Role::Wires {
            layer,
            change,
            planes,
            count,
        };
        self.sorted.get(&role).map(Vec::as_slice)
    }

    /// The next three layers on a side, by height away from it.
    pub(crate) fn side(&self, layer: usize, up: bool) -> Vec<usize> {
        let fits =
            |l: &&usize| **l != layer && self.sorter.side(layer, **l) == Some(usize::from(up));
        let all = self.routing.iter().filter(fits).copied();
        if up {
            all.take(3).collect()
        } else {
            let mut all: Vec<_> = all.collect();
            all.reverse();
            all.truncate(3);
            all
        }
    }

    /// The plain values, over all their points, or over those of other patterns.
    fn plain(
        &self,
        layer: usize,
        planes: [Plane; 2],
        count: u8,
        points: Option<(&[f64], &[f64])>,
    ) -> Option<Surface<3>> {
        let alone = self.wires(layer, Change::Plain, planes, 0)?;
        let list = self.wires(layer, Change::Plain, planes, count)?;
        let (ws, gaps) = match points {
            Some((w, g)) => (w.to_vec(), g.to_vec()),
            None => (
                sizes(alone.iter().map(|e| e.at[0])),
                sizes(list.iter().map(|e| e.at[1])),
            ),
        };
        let three = |c: [f64; 4]| [c[0], c[1], c[2]];
        let (alone, list) = (Listed::new(alone, &[0]), Listed::new(list, &[0, 1]));
        let lone = ws.iter().map(|w| alone.charge(&[(0, *w)]).map(three));
        let lone = Lone::Values(lone.collect());
        let gaps = if count == 0 { Vec::new() } else { gaps };
        let values = gaps.iter().map(|g| {
            let of = |w: &f64| list.charge(&[(0, *w), (1, *g)]).map(three);
            ws.iter().map(of).collect::<Vec<_>>()
        });
        let values: Vec<_> = values.collect();
        Some(Surface::new(ws, gaps, &values, &lone, false))
    }

    /// What a change does, over the points of its own records.
    fn ratios<const T: usize>(
        &self,
        layer: usize,
        change: Change,
        planes: [Plane; 2],
        count: u8,
        factor: f64,
    ) -> Option<Surface<T>> {
        let list = self.wires(layer, change, planes, count)?;
        // The points with the change, and the plain ones.
        let both = |count: u8| {
            let asked: &[usize] = if count == 0 { &[0] } else { &[0, 1] };
            let of = |change| self.wires(layer, change, planes, count);
            Some([of(change)?, of(Change::Plain)?].map(|l| Listed::new(l, asked)))
        };
        let one = |count: u8, both: &[Listed; 2], w: f64, gap: Option<f64>| -> Option<[f64; T]> {
            let place = |f: bool| {
                let mut at = vec![(0, w)];
                at.extend(gap.map(|g| (1, g)));
                at.extend(f.then_some((2, factor)));
                at
            };
            let without = both[1].charge(&place(false))?;
            let with = both[0].charge(&place(true))?;
            let all = total(&without, count);
            Some(std::array::from_fn(|t| {
                // Two terms are both planes together, and the neighbour.
                let of = |c: &[f64; 4]| match (T, t) {
                    (2, 0) => c[0] + c[1],
                    (2, _) => c[2],
                    _ => c[t],
                };
                ratio(of(&without), of(&with), all)
            }))
        };
        let ws = sizes(list.iter().map(|e| e.at[0]));
        let gaps = if count == 0 {
            Vec::new()
        } else {
            sizes(list.iter().map(|e| e.at[1]))
        };
        let lone = if self.wires(layer, change, planes, 0).is_some() {
            let alone = both(0);
            let of = |w: &f64| one(0, alone.as_ref()?, *w, None);
            Lone::Values(ws.iter().map(of).collect())
        } else {
            Lone::Same([1.0; T])
        };
        let here = both(count);
        let values = gaps.iter().map(|g| {
            let of = |w: &f64| one(count, here.as_ref()?, *w, Some(*g));
            ws.iter().map(of).collect::<Vec<_>>()
        });
        let values: Vec<_> = values.collect();
        Some(Surface::new(ws, gaps, &values, &lone, true))
    }

    fn pair(&self, layer: usize, planes: [Plane; 2]) -> Pair {
        let count = [0, 1, 2];
        Pair {
            plain: count.map(|k| self.plain(layer, planes, k, None)),
            down: count.map(|k| self.ratios(layer, Change::Down, planes, k, 1.0)),
            beside: count.map(|k| self.ratios(layer, Change::Beside, planes, k, 1.0)),
            between: count.map(|k| {
                let list = self.wires(layer, Change::Between, planes, k);
                let factors = sizes(list.into_iter().flatten().map(|e| e.at[2]));
                let one =
                    |f: f64| Some((f.ln(), self.ratios(layer, Change::Between, planes, k, f)?));
                factors.into_iter().filter_map(one).collect()
            }),
        }
    }

    fn extreme(&self, layer: usize, planes: [Plane; 2], close: [Plane; 2]) -> Extreme {
        let kinds = [Change::Thin, Change::Wide, Change::Half, Change::Full];
        let points = self.wires(layer, Change::Thin, close, 1).map(|list| {
            let ws = sizes(list.iter().map(|e| e.at[0]));
            (ws, sizes(list.iter().map(|e| e.at[1])))
        });
        let points = points.as_ref().map(|(w, g)| (w.as_slice(), g.as_slice()));
        Extreme {
            changes: kinds.map(|c| [0, 1, 2].map(|k| self.ratios(layer, c, planes, k, 1.0))),
            coarse: [0, 1, 2].map(|k| points.and_then(|p| self.plain(layer, planes, k, Some(p)))),
        }
    }

    /// The reaches of crossing wires on the next layer, with a plane behind them.
    fn reaches(
        &self,
        layer: usize,
        up: bool,
        next: usize,
        behind: Plane,
        opposite: Plane,
    ) -> Option<Reaches> {
        let role = |count| Role::Crossed {
            layer,
            up,
            behind,
            opposite,
            count,
        };
        let lists = [0, 2].map(|k| self.sorted.get(&role(k)));
        let [Some(lone), Some(two)] = lists else {
            return None;
        };
        let pair = |p: Plane| if up { [opposite, p] } else { [p, opposite] };
        // By the plane behind, then without neighbours and with two.
        let plain = [Some(next), behind].map(|p| {
            [(0, &[0][..]), (2, &[0, 1])].map(|(count, asked)| {
                let all = self.wires(layer, Change::Plain, pair(p), count)?;
                Some(Listed::new(all, asked))
            })
        });
        let reach = |e: &Entry, count: u8| -> Option<[f64; 4]> {
            let at = [(0, e.at[0]), (1, e.at[1])];
            let at = if count == 0 { &at[..1] } else { &at[..] };
            let of = |plane: usize| {
                let all = plain[plane][usize::from(count > 0)].as_ref()?;
                all.charge(at)
            };
            let (full, bare) = (of(0)?, of(1)?);
            let c = e.charge?;
            let (here, other) = (usize::from(up), usize::from(!up));
            let crossing = c[0] / full[here];
            let all = total(&full, count);
            let part = |here: f64, plate: f64, bare: f64| {
                let d = plate - bare;
                if d.abs() > 0.0 {
                    blend(crossing, (here - bare) / d, d.abs() / (e.asked * all))
                } else {
                    crossing
                }
            };
            let parts = [
                crossing,
                part(c[1], 0.0, bare[here]),
                part(c[2], full[other], bare[other]),
                part(c[3], full[2], bare[2]),
            ];
            let [cw, cs] = [e.at[2], e.at[3]];
            Some(parts.map(|j| (j * (cw + cs) - cw).clamp(0.001 * cs, cs)))
        };
        let axis = |i: usize| sizes(two.iter().map(|e| e.at[i]));
        let [ws, gaps, widths, spacings] = [0, 1, 2, 3].map(axis);
        let (lone, two) = (
            Listed::new(lone, &[0, 2, 3]),
            Listed::new(two, &[0, 1, 2, 3]),
        );
        let mut curves = Vec::with_capacity(ws.len() * widths.len() * spacings.len());
        for w in &ws {
            for cw in &widths {
                for cs in &spacings {
                    let alone = lone.find(&[(0, *w), (2, *cw), (3, *cs)]);
                    let alone = alone.and_then(|e| reach(e, 0));
                    let each = gaps.iter().rev().filter_map(|g| {
                        let at = [(0, *w), (1, *g), (2, *cw), (3, *cs)];
                        Some((1.0 / g, reach(two.find(&at)?, 2)?))
                    });
                    let each: Vec<(f64, [f64; 4])> = each.collect();
                    curves.push(std::array::from_fn(|t| {
                        // The neighbour term has the value at the last gap.
                        let first = if t == 3 {
                            each.first().map(|p| p.1)
                        } else {
                            alone
                        };
                        let first = first.map(|v| (0.0, v[t]));
                        let rest = each.iter().map(|(x, v)| (*x, v[t]));
                        Curve::new(&first.into_iter().chain(rest).collect::<Vec<_>>())
                    }));
                }
            }
        }
        Some(Reaches {
            least_gap: *gaps.first()?,
            spacings: spacings.iter().map(|s| s.ln()).collect(),
            ws,
            widths,
            curves,
        })
    }

    fn height(&self, layer: usize, other: usize) -> Option<f64> {
        let metal = |i: usize| self.metals.get(i).copied().flatten();
        height(metal(layer)?, metal(other)?)
    }

    fn second(&self, layer: usize, up: bool, sides: &[Vec<usize>; 2]) -> Result<Second, Lack> {
        const NONE: Lack = absent("no patterns for the second layer");
        let here = &sides[usize::from(up)];
        let on = *here.get(1).ok_or(NONE)?;
        let opposite = opposite(sides, up);
        let behind = here.get(2).copied();
        let pair = |p| if up { [opposite, p] } else { [p, opposite] };
        let mut crossing = None;
        let height = self.height(layer, on).ok_or(NONE)?;
        let mut all: [Vec<(f64, [f64; 3])>; 2] = Default::default();
        for (crossed, out) in [false, true].into_iter().zip(&mut all) {
            for k in [0, 2] {
                let found = self.sorted.get(&Role::Row {
                    layer,
                    up,
                    on,
                    crossed,
                    behind,
                    opposite,
                    count: k,
                });
                let found = found.ok_or(NONE)?;
                for gap in sizes(found.iter().map(|e| e.at[1])) {
                    let mut here: Vec<&Entry> =
                        found.iter().filter(|e| same(e.at[1], gap)).collect();
                    here.sort_by(|a, b| a.at[5].total_cmp(&b.at[5]));
                    let first = here.first().ok_or(NONE)?;
                    let steps = f64::from(u32::try_from(here.len() - 1).unwrap_or(0));
                    let pitch = first.at[4];
                    if !are_even(&here, height) {
                        return Err(absent(
                            "the wires on the second layer are not in even steps",
                        ));
                    }
                    // The mean over all places of one of the two charges.
                    let mean = |term: usize| {
                        let all: Option<Vec<f64>> =
                            here.iter().map(|e| Some(e.charge?[term])).collect();
                        let all = all.ok_or(HOLE)?;
                        let ends = all.first().ok_or(NONE)? + all.last().ok_or(NONE)?;
                        Ok((all.iter().sum::<f64>() - 0.5 * ends) / steps)
                    };
                    let (mean, left) = (mean(0)?, mean(1)?);
                    let at = [(0, first.at[0]), (1, gap)];
                    let at = if k == 0 { &at[..1] } else { &at[..] };
                    // The charge on a plate there, and that on what is behind when there is nothing.
                    let solid = |plane: Plane| {
                        let all = self.wires(layer, Change::Plain, pair(plane), k);
                        near(all.ok_or(NONE)?, at).map_or(Err(HOLE), |c| Ok(c[usize::from(up)]))
                    };
                    let over_crossing = |plane: Plane, size: [f64; 2]| {
                        let role = Role::Crossed {
                            layer,
                            up,
                            behind: plane,
                            opposite,
                            count: k,
                        };
                        let mut place = at.to_vec();
                        place.extend([(2, size[0]), (3, size[1])]);
                        let all = self.sorted.get(&role).ok_or(NONE)?;
                        near(all, &place).map_or(Err(HOLE), |c| Ok(c[1]))
                    };
                    let (plane, bare) = if crossed {
                        let size = [first.at[2], first.at[3]];
                        crossing = Some(size);
                        (over_crossing(Some(on), size)?, over_crossing(behind, size)?)
                    } else {
                        (solid(Some(on))?, solid(behind)?)
                    };
                    if !(plane > 0.0 && mean > 0.0) {
                        return Err(range("no charge is on the metal on the second layer"));
                    }
                    let narrow = self.least.get(on).copied().unwrap_or(0.0);
                    let wide = mean / plane * pitch;
                    let reach = reach(wide - narrow, height)?;
                    let over = first.charge.ok_or(HOLE)?[0] / plane;
                    // Without anything behind it does not matter.
                    let known = left > 0.0 && left < bare && mean < plane;
                    let power = if known {
                        (left / bare).ln() / (1.0 - mean / plane).ln()
                    } else {
                        1.0
                    };
                    let spread = spread(over, wide, pitch, height);
                    if !(reach > 0.0 && reach <= FARTHEST * height * spread) {
                        return Err(TOO_LARGE);
                    }
                    out.push((1.0 / gap, [reach, spread, power]));
                }
            }
            out.sort_by(|a, b| a.0.total_cmp(&b.0));
        }
        let curve = |i: usize| {
            let points = all.get(i / 3).into_iter().flatten();
            Curve::new(&points.map(|(x, v)| (*x, v[i % 3])).collect::<Vec<_>>())
        };
        Ok(Second {
            curves: std::array::from_fn(curve),
            crossing: crossing.ok_or(NONE)?,
            least: 1.0,
        })
    }

    /// The patterns with ends between two planes, by what ends and the number of neighbours.
    fn stops(&self, layer: usize, planes: [Plane; 2], stops: Stops, count: u8) -> &[Entry] {
        let role = Role::End {
            layer,
            stops,
            planes,
            count,
        };
        let found = self.sorted.get(&role);
        found.map(Vec::as_slice).unwrap_or_default()
    }

    /// Neighbours of the narrowest wire that end between two planes, with the same wires without an end.
    fn gone(&self, layer: usize, planes: [Plane; 2], w0: f64) -> Result<Vec<Gone>, Lack> {
        let of = |stops, count| self.stops(layer, planes, stops, count);
        let whole = |c: Option<[f64; 4]>, count| c.map(|c| total(&c, count)).ok_or(HOLE);
        let lone = || whole(near(of(Stops::None, 0), &[(0, w0)]), 0);
        let one = |e: &Entry| {
            let full = near(of(Stops::None, 2), &[(0, w0), (1, e.at[1])]);
            Ok(Gone {
                gap: e.at[1],
                half: e.at[2],
                total: whole(e.charge, 2)?,
                full: whole(full, 2)?,
                lone: lone()?,
            })
        };
        let all = of(Stops::Others, 2).iter();
        all.filter(|e| same(e.at[0], w0)).map(one).collect()
    }

    /// What ends add, and how far neighbours act past theirs.
    fn ends(
        &self,
        layer: usize,
        sides: &[Vec<usize>; 2],
    ) -> (Result<Targets, Lack>, Result<Past, Lack>) {
        const NONE: Lack = absent("no patterns for ends");
        let far = [opposite(sides, true), opposite(sides, false)];
        let of = |stops, count| self.stops(layer, far, stops, count);
        let lists = [0, 2].map(|k| (of(Stops::Own, k), of(Stops::None, k)));
        let widths = sizes(lists.iter().flat_map(|(s, _)| s.iter().map(|e| e.at[0])));
        let [Some(w0), Some(w4)] = [widths.first(), widths.last()] else {
            return (Err(NONE), Err(NONE));
        };
        // What an end of this width adds to the planes and to a neighbour, by one over the gap.
        let each = |w: f64| -> Result<([Curve; 3], f64), Lack> {
            let mut points: Vec<(f64, [f64; 4])> = Vec::new();
            for ((stop, full), hole) in lists.iter().zip(ENDS) {
                for e in stop.iter().filter(|e| same(e.at[0], w)) {
                    let fits = |f: &&Entry| same(f.at[0], w) && same(f.at[1], e.at[1]);
                    let whole = full.iter().find(fits).ok_or(NONE)?;
                    let (a, b) = (e.charge.ok_or(hole)?, whole.charge.ok_or(hole)?);
                    points.push((1.0 / e.at[1], [0, 1, 2, 3].map(|k| a[k] - 0.5 * b[k])));
                }
            }
            points.sort_by(|a, b| a.0.total_cmp(&b.0));
            let close = points.last().ok_or(NONE)?.0;
            points.get(1).ok_or(NONE)?;
            let curve = |k: usize| {
                // A neighbour that is infinitely far has nothing.
                let of =
                    |(x, v): &(f64, [f64; 4])| (*x, if k == 2 && *x <= 0.0 { 0.0 } else { v[k] });
                Curve::new(&points.iter().map(of).collect::<Vec<_>>())
            };
            Ok(([curve(2), curve(0), curve(1)], 1.0 / close))
        };
        let line = || {
            if widths.len() < 2 {
                return Err(NONE);
            }
            let ((narrow, a), (wide, b)) = (each(*w0)?, each(*w4)?);
            Ok(Targets {
                widths: [*w0, *w4],
                curves: [narrow, wide],
                least_gap: [a, b],
            })
        };
        let past = || {
            let ends = self.gone(layer, far, *w0)?;
            // Plates on the next layers, when these are not the planes of the others already.
            let next = [0, 1].map(|i: usize| sides[i].first().copied());
            let close = (next != far)
                .then(|| self.gone(layer, next, *w0))
                .transpose()?;
            Past::new(&ends, close.as_deref())
        };
        (line(), past())
    }

    /// Ends near crossing wires on one side of a layer that has everything else.
    fn near(&self, layer: usize, up: bool, l: &Layer) -> Result<Tips, Lack> {
        let here = &l.sides[usize::from(up)];
        let (next, behind) = (here.first().copied(), here.get(1).copied());
        let other = opposite(&l.sides, up);
        let planes = if up { [other, behind] } else { [behind, other] };
        let fits = |t: &&Tip| (t.layer, t.up, Some(t.next), t.planes) == (layer, up, next, planes);
        let all: Vec<&Tip> = self.tips.iter().filter(fits).collect();
        let targets = l.ends.as_ref().map_err(|e| *e)?;
        Tips::new(l, targets, layer, &all)
    }

    /// All of a layer, or `None` for one without patterns of parallel wires.
    pub(crate) fn layer(&self, layer: usize) -> Option<Layer> {
        let layer_id = layer;
        let any = |r: &Role| matches!(r, Role::Wires { layer: l, .. } if *l == layer);
        if !self.sorted.keys().any(any) {
            return None;
        }
        let sides = [self.side(layer, false), self.side(layer, true)];
        let planes = |s: &Vec<usize>| {
            // Behind the last one there is the ground or nothing.
            let layers = s.iter().copied().map(Some);
            layers.chain([None]).collect::<Vec<Plane>>()
        };
        let mut pairs = BTreeMap::new();
        for below in planes(&sides[0]) {
            for above in planes(&sides[1]) {
                let planes = [below, above];
                pairs.insert(planes, self.pair(layer, planes));
            }
        }
        let close = [0, 1].map(|i: usize| sides[i].first().copied());
        let mut reaches = BTreeMap::new();
        for up in [false, true] {
            let here = &sides[usize::from(up)];
            let Some(next) = here.first().copied() else {
                continue;
            };
            let usual = opposite(&sides, up);
            // With one layer above there is a second set, with nothing there.
            let sets = if !up && sides[1].len() == 1 {
                vec![(false, usual), (true, None)]
            } else {
                vec![(false, usual)]
            };
            for (empty, other) in sets {
                let found = self.reaches(layer, up, next, here.get(1).copied(), other);
                reaches.extend(found.map(|r| ((up, false, empty), r)));
                if here.len() > 1 {
                    let found = self.reaches(layer, up, next, here.get(2).copied(), other);
                    reaches.extend(found.map(|r| ((up, true, empty), r)));
                }
            }
        }
        let (ends, past) = self.ends(layer, &sides);
        let second = [false, true].map(|up| {
            let mut found = self.second(layer, up, &sides)?;
            found.least = least_part(&reaches, up, found.crossing);
            Ok(found)
        });
        let mut layer = Layer {
            extremes: [close, [None; 2]].map(|p| self.extreme(layer, p, close)),
            second,
            pairs,
            reaches,
            along: Default::default(),
            ends,
            past,
            sides,
            tips: [const { Err(NO_TIPS) }; 2],
        };
        layer.tips = [false, true].map(|up| self.near(layer_id, up, &layer));
        Some(layer)
    }
}

/// The least part of a plate that crossing wires are for what is behind them, with the third layer there, over
/// all wires and gaps. Between its points a reach is never below the lower one.
fn least_part(
    reaches: &BTreeMap<(bool, bool, bool), Reaches>,
    up: bool,
    [width, spacing]: [f64; 2],
) -> f64 {
    let sets = [false, true].map(|empty| reaches.get(&(up, true, empty)));
    let of = |r: &Reaches| {
        let cw = r.widths.iter().position(|x| same(*x, width))?;
        let cs = r.spacings.iter().position(|x| same(x.exp(), spacing))?;
        let all = (0..r.ws.len()).filter_map(|w| r.curve(w, cw, cs)?[1].least());
        all.reduce(f64::min)
    };
    let least = sets.into_iter().flatten().filter_map(of);
    let least = least.fold(spacing, f64::min);
    (width + least) / (width + spacing)
}

/// From half the height of a layer to the near face of another one.
pub(crate) fn height(own: &Metal, other: &Metal) -> Option<f64> {
    let middle = own.bottom + 0.5 * own.thickness;
    let found = if other.bottom > middle {
        other.bottom - middle
    } else {
        middle - (other.bottom + other.thickness)
    };
    (found > 0.0).then_some(found)
}

/// The plane on the other side of a wire with crossing wires on one: the second layer there, or the
/// first one above when there is no second.
pub(crate) fn opposite(sides: &[Vec<usize>; 2], up: bool) -> Plane {
    let there = &sides[usize::from(!up)];
    let second = there.get(1).copied();
    if up {
        second
    } else {
        second.or_else(|| there.first().copied())
    }
}
