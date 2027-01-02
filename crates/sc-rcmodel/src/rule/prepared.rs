//! Section 5 of the rule, and what of section 6 depends on the wire only.

#![expect(
    clippy::many_single_char_names,
    reason = "the names are those of the page of the rule"
)]

use super::curve::{Curve, Surface, blend, parabola};
use super::lack::{
    Lack, Marks, Where, Word, absent, at_least, at_most, number, numbers, range, unsolved,
};
use super::load::{Layer, Pair, Reaches, SMALL};
use super::next::{Known, Near};
use super::sort::{Plane, Span};
use crate::check::SAME;

/// A wire in silicon, and how it differs from the plain patterns.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct State {
    pub(crate) width: f64,
    /// Infinite where there is no neighbour.
    pub(crate) gaps: [f64; 2],
    /// How far the damage on each side is from the least to the largest one: for the patterns without neighbours, and for
    /// those with them, where the gap leaves room for only so much.
    pub(crate) damage: [[f64; 2]; 2],
    /// One less the width over that of the neighbour.
    pub(crate) neighbour: [f64; 2],
    /// The move of the bottom over the largest one, and how much further that of each neighbour is.
    pub(crate) bottom: f64,
    pub(crate) beside: [f64; 2],
    /// The logarithm of the factor between the masks.
    pub(crate) factor: [f64; 2],
    pub(crate) has_damage: bool,
}

/// What a change does between one extreme pair: its factor, the value that tells where a pair is, and the
/// total there.
#[derive(Clone, Copy, Debug)]
struct Extreme {
    factor: f64,
    value: f64,
    total: f64,
}

/// For a side, a number of neighbours, and the planes or the neighbour: the two extremes.
type Changes = [[[[Result<Extreme, Lack>; 2]; 2]; 3]; 2];

/// The charge of a wire between two planes, in fF for each um.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Charge {
    /// Left, right, below, above.
    pub(crate) each: [f64; 4],
    /// Whether one extreme pair stands for both somewhere.
    pub(crate) replaced: bool,
}

/// The curves of one set of reaches over the logarithm of the spacing, by crossing width.
#[derive(Clone, Debug, Default)]
pub(crate) struct Over {
    made: bool,
    lack: Option<Lack>,
    curves: Vec<[Curve; 4]>,
}

/// The part of a question that depends on the wire only. It is made by [`super::Rule::prepare`], is filled
/// further as questions need it, and can be used for any number of them.
#[derive(Clone, Debug, Default)]
pub struct Prepared {
    pub(crate) layer: usize,
    pub(crate) state: State,
    pub(crate) marks: Marks,
    /// By the place of the planes below and above.
    pairs: [[Option<Result<Charge, Lack>>; 4]; 4],
    changes: Option<Box<Changes>>,
    /// By side, the third layer behind, and nothing on the other side.
    over: [Over; 8],
    /// By side, how the metal of the next layer acts.
    pub(crate) near: [Option<Near>; 2],
    /// What the ends of metal there do.
    pub(crate) known: Known,
}

const HOLE: Lack = unsolved("points without a result");
const NO_CHANGE: Lack = absent("no patterns for a change");

fn read<const T: usize>(
    s: Option<&Surface<T>>,
    w: f64,
    gap: f64,
    none: Lack,
) -> Result<[f64; T], Lack> {
    let s = s.ok_or(none)?;
    if gap.is_finite() {
        s.at(w, gap)
    } else {
        s.alone(w)
    }
}

fn whole(v: &[f64; 3], count: usize) -> f64 {
    v[0] + v[1] + [0.0, 1.0, 2.0][count] * v[2]
}

/// The plain values: to the plane below, to the one above, and to one neighbour. Without a neighbour they are those of
/// the lone wire.
pub(crate) fn plain(
    s: &[Option<Surface<3>>; 3],
    count: usize,
    w: f64,
    gap: f64,
) -> Result<[f64; 3], Lack> {
    const NONE: Lack = absent("no patterns for this pair of planes");
    if count == 0 || gap.is_infinite() {
        let [below, above, _] = read(s[0].as_ref(), w, f64::INFINITY, NONE)?;
        return Ok([below, above, 0.0]);
    }
    s[count].as_ref().ok_or(NONE)?.at(w, gap)
}

impl State {
    fn extreme(
        &self,
        e: &super::load::Extreme,
        side: usize,
        count: usize,
        beside: bool,
    ) -> Result<Extreme, Lack> {
        let w = self.width;
        // Without neighbours there is no gap.
        let gap = if count == 0 {
            f64::INFINITY
        } else {
            self.gaps[side]
        };
        let kind = usize::from(beside);
        let one = |change: usize| {
            let s = e.changes[change][count].as_ref();
            read(s, w, gap, NO_CHANGE).map(|r| r[kind])
        };
        let mut factor = 1.0;
        if self.has_damage {
            let part = self.damage[side][count.min(1)];
            factor *= parabola(part, [0.5, one(2)?], [1.0, one(3)?]);
        }
        if count > 0 && gap.is_finite() {
            factor *= parabola(self.neighbour[side], [-0.5, one(0)?], [0.5, one(1)?]);
        }
        let (count, gap) = if beside {
            (count, gap)
        } else {
            (0, f64::INFINITY)
        };
        let here = plain(&e.coarse, count, w, gap)?;
        Ok(Extreme {
            factor,
            value: if beside { here[2] } else { here[0] + here[1] },
            total: whole(&here, count),
        })
    }

    fn changes(&self, l: &Layer) -> Changes {
        let nothing = Extreme {
            factor: 1.0,
            value: 0.0,
            total: 0.0,
        };
        [0, 1].map(|side| {
            [0, 1, 2].map(|count| {
                [false, true].map(|beside| {
                    if beside && (count == 0 || self.gaps[side].is_infinite()) {
                        return [Ok(nothing); 2];
                    }
                    [0, 1].map(|e: usize| self.extreme(&l.extremes[e], side, count, beside))
                })
            })
        })
    }

    /// The factor of one kind of term for a pair whose value is `here`. Also whether one extreme stands for both.
    fn place(two: &[Result<Extreme, Lack>; 2], here: f64) -> Result<(f64, bool), Lack> {
        match two {
            [Ok(near), Ok(open)] => {
                let d = open.value - near.value;
                let q = if d.abs() <= 0.0 {
                    0.5
                } else {
                    let q = ((here - near.value) / d).clamp(0.0, 1.0);
                    blend(0.5, q, d.abs() / (SMALL * near.total))
                };
                Ok((near.factor + q * (open.factor - near.factor), false))
            }
            [Ok(one), Err(_)] | [Err(_), Ok(one)] => Ok((one.factor, true)),
            [Err(_), Err(e)] => Err(*e),
        }
    }

    /// The factors of the three terms for a part of the largest move.
    fn step(&self, s: Option<&Surface<3>>, gap: f64, part: f64) -> Result<[f64; 3], Lack> {
        if part.abs() <= 0.0 {
            return Ok([1.0; 3]);
        }
        let none = absent("no patterns for a moved bottom");
        let [below, above, side] = read(s, self.width, gap, none)?;
        let out = [
            1.0 / (1.0 + part * (1.0 / below - 1.0)),
            1.0 + part * (above - 1.0),
            1.0 + part * (side - 1.0),
        ];
        if out.iter().all(|x| *x > 0.0) {
            Ok(out)
        } else {
            Err(range("a moved bottom leaves no capacitance"))
        }
    }

    fn masks(&self, all: &[(f64, Surface<3>)], side: usize) -> Result<[f64; 3], Lack> {
        let f = self.factor[side];
        if f.abs() <= 0.0 {
            return Ok([1.0; 3]);
        }
        let (Some(first), Some(last)) = (all.first(), all.last()) else {
            return Err(absent("no patterns with a factor between masks"));
        };
        if !(first.0.min(0.0)..=last.0.max(0.0)).contains(&f) {
            return Err(range("the factor between masks is outside the solved ones"));
        }
        let mut points = Vec::with_capacity(all.len() + 1);
        for (x, s) in all {
            points.push((*x, s.at(self.width, self.gaps[side])?));
        }
        let place = points.partition_point(|p| p.0 < 0.0);
        points.insert(place, (0.0, [1.0; 3]));
        let mut out = [1.0; 3];
        for (t, out) in out.iter_mut().enumerate() {
            let each: Vec<_> = points.iter().map(|(x, v)| (*x, v[t])).collect();
            *out = Curve::new(&each).at(f).ok_or(HOLE)?;
        }
        Ok(out)
    }

    /// The charge of a wire between two planes.
    fn between(&self, p: &Pair, changes: &Changes) -> Result<Charge, Lack> {
        let mut terms = [[[0.0; 3]; 3]; 2];
        let mut replaced = false;
        let alone = plain(&p.plain, 0, self.width, f64::INFINITY)?;
        for (side, terms) in terms.iter_mut().enumerate() {
            let gap = self.gaps[side];
            for (count, out) in terms.iter_mut().enumerate() {
                let gap = if count == 0 { f64::INFINITY } else { gap };
                let values = plain(&p.plain, count, self.width, gap)?;
                let [planes, neighbour] = &changes[side][count];
                let (of_planes, a) = Self::place(planes, alone[0] + alone[1])?;
                let (of_neighbour, b) = Self::place(neighbour, values[2])?;
                replaced |= a || b;
                let down = self.step(p.down[count].as_ref(), gap, self.bottom)?;
                let (mut beside, mut masks) = ([1.0; 3], [1.0; 3]);
                if count > 0 && gap.is_finite() {
                    beside = self.step(p.beside[count].as_ref(), gap, self.beside[side])?;
                    masks = self.masks(&p.between[count], side)?;
                }
                for (t, out) in out.iter_mut().enumerate() {
                    let change = if t == 2 { of_neighbour } else { of_planes };
                    *out = values[t] * change * down[t] * beside[t] * masks[t];
                }
            }
        }
        // Twice one of them less others is a number only when none is near the largest one that there is.
        let all = terms.as_flattened().as_flattened().iter();
        number(all.map(|x| 8.0 * x.abs()).sum())?;
        Ok(Charge {
            each: join(&terms, self.gaps),
            replaced,
        })
    }
}

/// The geometric mean of two numbers of one sign; 0 when they have not the same.
fn mean(a: f64, b: f64) -> f64 {
    if a * b <= 0.0 {
        0.0
    } else {
        (a * b).sqrt().copysign(a)
    }
}

/// Puts both sides together.
fn join(terms: &[[[f64; 3]; 3]; 2], gaps: [f64; 2]) -> [f64; 4] {
    let [l, r] = terms;
    let plane = |t: usize| {
        let extra = |s: &[[f64; 3]; 3]| s[2][t] - 2.0 * s[1][t] + s[0][t];
        let sum = l[1][t] + r[1][t] - f64::midpoint(l[0][t], r[0][t]);
        at_least(sum + mean(extra(l), extra(r)), 0.0)
    };
    let less = at_most(mean(l[2][2] - l[1][2], r[2][2] - r[1][2]), 0.0);
    let side = |s: &[[f64; 3]; 3], gap: f64| {
        if gap.is_finite() {
            at_least(s[1][2] + less, 0.0)
        } else {
            0.0
        }
    };
    [side(l, gaps[0]), side(r, gaps[1]), plane(0), plane(1)]
}

/// The last point at or before a place, and how far it is on the way to the next, in the logarithm.
pub(crate) fn log_place(axis: &[f64], x: f64) -> (usize, f64) {
    let after = axis.partition_point(|a| *a <= x);
    match (after.checked_sub(1), axis.get(after)) {
        (None, _) => (0, 0.0),
        (Some(i), None) => (i, 0.0),
        (Some(i), Some(b)) => {
            let a = axis.get(i).copied().unwrap_or(*b);
            (i, (x / a).ln() / (b / a).ln())
        }
    }
}

/// A gap between metal as the reach of its ends is looked up. Two parts of metal can come so close that nothing is left
/// between them in silicon, or less than that: then the reach is 0, which is the first point of the patterns at a gap of 0.
fn open(spacing: f64) -> f64 {
    if spacing < 0.0 { 0.0 } else { spacing }
}

fn has_all(curves: &[Curve; 4]) -> bool {
    curves.iter().all(|c| !c.is_empty())
}

impl Over {
    /// The curves for a wire.
    pub(crate) fn new(r: &Reaches, s: &State) -> Self {
        let mut out = Self::default();
        out.make(r, s);
        out
    }

    /// Makes the curves for a wire.
    fn make(&mut self, r: &Reaches, s: &State) {
        self.made = true;
        self.lack = None;
        let (w, t) = log_place(&r.ws, s.width);
        self.curves.resize_with(r.widths.len(), Default::default);
        let mut points: [Vec<(f64, f64)>; 4] = Default::default();
        for (width, out) in self.curves.iter_mut().enumerate() {
            points.iter_mut().for_each(Vec::clear);
            for (k, place) in r.spacings.iter().enumerate() {
                let mut sum = [0.0; 4];
                for (w, weight) in [(w, 1.0 - t), (w + 1, t)] {
                    if weight <= 0.0 {
                        continue;
                    }
                    let Some(curves) = r.curve(w, width, k) else {
                        continue;
                    };
                    for gap in s.gaps {
                        let x = 1.0 / gap.max(r.least_gap);
                        for (sum, c) in sum.iter_mut().zip(curves) {
                            match c.at(x) {
                                Some(v) => *sum += 0.5 * weight * v,
                                None => self.lack = Some(HOLE),
                            }
                        }
                    }
                }
                for (p, sum) in points.iter_mut().zip(sum) {
                    p.push((*place, sum.ln()));
                }
            }
            for (c, p) in out.iter_mut().zip(&points) {
                c.set(p);
            }
        }
    }

    /// The reach of the four terms for crossing wires of a width, at the logarithm of a spacing.
    pub(crate) fn at(&self, r: &Reaches, width: f64, spacing: f64) -> Result<[f64; 4], Lack> {
        self.terms(r, width, spacing)
    }

    /// Whether [`Self::at`] has an answer, without working it out.
    fn is_known(&self, r: &Reaches, width: f64, spacing: f64) -> Result<(), Lack> {
        if let Some(l) = self.lack {
            return Err(l);
        }
        let there = |i: usize| self.curves.get(i).is_some_and(has_all);
        let (i, t) = log_place(&r.widths, width);
        if !spacing.is_nan() && there(i) && (t <= 0.0 || there(i + 1)) {
            Ok(())
        } else {
            Err(HOLE)
        }
    }

    /// The same for the first term alone, the coupling to the wires.
    pub(crate) fn first(&self, r: &Reaches, width: f64, spacing: f64) -> Result<f64, Lack> {
        self.terms(r, width, spacing).map(|[x]| x)
    }

    /// The first ones of the terms.
    fn terms<const N: usize>(
        &self,
        r: &Reaches,
        width: f64,
        spacing: f64,
    ) -> Result<[f64; N], Lack> {
        if let Some(l) = self.lack {
            return Err(l);
        }
        let (i, t) = log_place(&r.widths, width);
        let one = |i: usize| -> Option<[f64; N]> {
            // One term without a curve leaves all without an answer, also those that are asked for alone.
            let curves = self.curves.get(i).filter(|c| has_all(c))?;
            let mut out = [0.0; N];
            for (o, c) in out.iter_mut().zip(curves) {
                *o = c.near(spacing)?.exp();
            }
            Some(out)
        };
        let a = one(i).ok_or(HOLE)?;
        numbers(&a)?;
        if t <= 0.0 {
            return Ok(a);
        }
        let b = one(i + 1).ok_or(HOLE)?;
        let out = std::array::from_fn(|k| a[k] + t * (b[k] - a[k]));
        numbers(&out)?;
        Ok(out)
    }
}

impl Prepared {
    /// Begins again with another wire.
    pub(crate) fn set(&mut self, layer: usize, state: State, marks: Marks) {
        self.layer = layer;
        self.state = state;
        self.marks = marks;
        self.pairs = Default::default();
        self.changes = None;
        self.over.iter_mut().for_each(|o| o.made = false);
        self.near = [None; 2];
        self.known.clear();
    }

    /// The width of the wire in silicon.
    #[must_use]
    pub fn width(&self) -> f64 {
        self.state.width
    }

    /// The gaps in silicon to the left and to the right. Infinite without a neighbour.
    #[must_use]
    pub fn gaps(&self) -> [f64; 2] {
        self.state.gaps
    }

    /// The charge between two planes that no question about this wire has.
    pub(crate) fn between(&self, l: &Layer, planes: [Plane; 2]) -> Result<Charge, Lack> {
        let pair = l.pairs.get(&planes);
        let pair = pair.ok_or(absent("no patterns for this pair of planes"))?;
        self.state.between(pair, &self.state.changes(l))
    }

    /// The charge between two planes, by their places on both sides.
    pub(crate) fn pair(
        &mut self,
        l: &Layer,
        place: [usize; 2],
        planes: [Plane; 2],
    ) -> Result<Charge, Lack> {
        if let Some(found) = self.pairs[place[0]][place[1]] {
            return found;
        }
        let state = self.state;
        let changes = self
            .changes
            .get_or_insert_with(|| Box::new(state.changes(l)));
        let pair = l.pairs.get(&planes);
        let pair = pair.ok_or(absent("no patterns for this pair of planes"));
        let found = pair.and_then(|p| state.between(p, changes));
        self.pairs[place[0]][place[1]] = Some(found);
        found
    }

    /// The part of a plate that crossing wires are for each term: for the coupling to them, and for what
    /// they leave of that to the planes behind, to the other side, and to the neighbours. `above` is the third of
    /// these for the wires above, when this is the side below and only one layer is above.
    pub(crate) fn parts(
        &mut self,
        l: &Layer,
        side: (bool, bool),
        crossing: [f64; 2],
        above: f64,
        marks: &mut Marks,
    ) -> Result<[f64; 4], Lack> {
        let [width, spacing] = crossing;
        let wider = self.acts(l, side, crossing, above, marks)?;
        Ok(wider.map(|r| ((width + r) / (width + spacing)).min(1.0)))
    }

    /// Whether [`Self::acts`] has an answer, without working it out.
    pub(crate) fn can_act(
        &mut self,
        l: &Layer,
        (up, deep): (bool, bool),
        [width, spacing]: [f64; 2],
        above: f64,
    ) -> Result<(), Lack> {
        const NONE: Lack = absent("no patterns with crossing wires");
        let mixed = !up && l.sides[1].len() == 1;
        let state = self.state;
        for (empty, weight) in [
            (false, if mixed { above } else { 1.0 }),
            (true, 1.0 - above),
        ] {
            if empty && !mixed || weight <= 0.0 {
                continue;
            }
            let r = l.reaches.get(&(up, deep, empty)).ok_or(NONE)?;
            let place = usize::from(up) * 4 + usize::from(deep) * 2 + usize::from(empty);
            let over = &mut self.over[place];
            if !over.made {
                over.make(r, &state);
            }
            over.is_known(r, width, open(spacing).ln())?;
        }
        Ok(())
    }

    /// How much wider than they are crossing wires act for each of the four terms, at their spacing. One that is
    /// larger than all solved ones gives what the last of these does.
    pub(crate) fn acts(
        &mut self,
        l: &Layer,
        (up, deep): (bool, bool),
        [width, spacing]: [f64; 2],
        above: f64,
        marks: &mut Marks,
    ) -> Result<[f64; 4], Lack> {
        const NONE: Lack = absent("no patterns with crossing wires");
        let mixed = !up && l.sides[1].len() == 1;
        let state = self.state;
        let mut reach = [0.0; 4];
        let mut least = 0.0;
        for (empty, weight) in [
            (false, if mixed { above } else { 1.0 }),
            (true, 1.0 - above),
        ] {
            if empty && !mixed || weight <= 0.0 {
                continue;
            }
            let r = l.reaches.get(&(up, deep, empty)).ok_or(NONE)?;
            let place = usize::from(up) * 4 + usize::from(deep) * 2 + usize::from(empty);
            let over = &mut self.over[place];
            if !over.made {
                over.make(r, &state);
            }
            let ln = open(spacing).ln();
            // A file has rounded sizes, so one that is the last point can lie a little beyond it.
            let inside = |axis: &[f64], x: f64, size: fn(f64) -> f64| {
                axis.first().is_some_and(|a| size(*a) <= x + SAME)
                    && axis.last().is_some_and(|b| x - SAME <= size(*b))
            };
            let solved = inside(&r.ws, state.width, |x| x)
                && inside(&r.widths, width, |x| x)
                && inside(&r.spacings, open(spacing), f64::exp)
                && state.gaps.iter().all(|g| *g >= r.least_gap - SAME);
            if !solved {
                marks.add(Word::Beyond, if up { Where::Above } else { Where::Below });
            }
            let found = over.at(r, width, ln)?;
            for (sum, x) in reach.iter_mut().zip(found) {
                *sum += weight * x;
            }
            least = r.spacings.first().copied().unwrap_or(0.0).exp();
        }
        let closer = (open(spacing) / least).min(1.0);
        Ok(reach.map(|r| r * closer))
    }
}

/// The least and the largest damage, and the largest move of the bottom, of a metal.
pub(crate) fn span(m: &crate::content::Metal) -> Span {
    use crate::content::Table;
    let values = |t: &Table| match t {
        Table::Number(x) => vec![*x],
        Table::Grid(g) => g.values.clone(),
    };
    let damage = m.damage.as_ref().map(|d| values(&d.side));
    let damage = damage.map_or([0.0; 2], |v| {
        let least = v.iter().copied().fold(f64::INFINITY, f64::min);
        let most = v.iter().copied().fold(f64::NEG_INFINITY, f64::max);
        [least.max(0.0), most.max(0.0)]
    });
    let moves = m.bottom_move.as_ref().map(values).unwrap_or_default();
    let bottom = moves.into_iter().fold(0.0_f64, |m, x| {
        let larger = x.abs() > m.abs();
        // The lower one of two with the same size.
        let lower = (x.abs() - m.abs()).abs() <= 0.0 && x < m;
        if larger || lower { x } else { m }
    });
    Span { damage, bottom }
}
