//! A wire that ends with metal of its own layer ahead, or with neighbours that stop too: section 7 of the rule.

use std::f64::consts::{FRAC_PI_2, PI};

use super::lack::{Lack, absent, at_least, at_most, numbers, size, unsolved};
use super::next::Shape;
use super::silicon::Mask;
use super::solid::{Numbers, Of, Solid, align, extent, same};
use super::tip::Targets;
use super::{At, Stop};
use crate::content::Record;

/// What is ahead of the end.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum Kind {
    Nothing,
    /// As wide as the wire, in line with it, and with an end of its own.
    Pad,
    /// The same, beside the line of the wire.
    Aside,
    /// A wire that crosses in front.
    Across,
    /// A wire in line that goes on.
    Wire,
}

/// What the neighbours of the wire do.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum Beside {
    None,
    /// They go on past its end.
    Pass,
    /// They stop where it does.
    Stop,
}

/// Names the pattern that has no result.
fn hole(kind: Kind, beside: Beside) -> Lack {
    unsolved(match (kind, beside) {
        (Kind::Nothing, Beside::None) => "an end with nothing ahead has no result",
        (Kind::Nothing, Beside::Pass) => {
            "an end with nothing ahead, neighbours that go on, has no result"
        }
        (Kind::Nothing, Beside::Stop) => {
            "an end with nothing ahead, neighbours that stop, has no result"
        }
        (Kind::Pad, Beside::None) => "an end with a pad ahead has no result",
        (Kind::Pad, Beside::Pass) => {
            "an end with a pad ahead, neighbours that go on, has no result"
        }
        (Kind::Pad, Beside::Stop) => "an end with a pad ahead, neighbours that stop, has no result",
        (Kind::Aside, _) => "an end with a pad aside ahead has no result",
        (Kind::Across, Beside::None) => "an end with a wire across ahead has no result",
        (Kind::Across, _) => "an end with a wire across ahead, neighbours beside it, has no result",
        (Kind::Wire, Beside::None) => "an end with a wire ahead has no result",
        (Kind::Wire, _) => "an end with a wire ahead, neighbours beside it, has no result",
    })
}

/// Charges of a pattern: to the metal ahead, to both neighbours, below, above, and to all.
#[derive(Clone, Copy, Debug)]
struct Charges {
    ahead: f64,
    planes: [f64; 2],
    beside: f64,
    all: f64,
}

/// A point of such a pattern.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Ahead {
    pub(crate) layer: usize,
    kind: Kind,
    beside: Beside,
    /// From the end of the wire to the metal ahead.
    distance: f64,
    width: f64,
    /// The gap to the neighbours, or 0.
    gap: f64,
    /// The metal ahead, across the wire from its middle, and its length.
    across: [f64; 2],
    long: f64,
    /// `None` without a result.
    charges: Option<Charges>,
}

impl Ahead {
    /// What it is for.
    pub(crate) fn of(&self) -> (usize, Kind, Beside) {
        (self.layer, self.kind, self.beside)
    }

    /// Whether two have the same shapes.
    pub(crate) fn is_like(&self, o: &Self) -> bool {
        let sizes = |a: &Self| {
            let [low, high] = a.across;
            [a.distance, a.width, a.gap, low, high, a.long]
        };
        self.of() == o.of() && sizes(self).iter().zip(sizes(o)).all(|(a, b)| same(*a, b))
    }
}

/// The points of a record, or `None` for another one.
pub(crate) fn points(numbers: &Numbers, r: &Record) -> Option<Vec<Ahead>> {
    if !r.per_box || r.check.is_some() {
        return None;
    }
    (0..r.points()).map(|i| point(numbers, r, i)).collect()
}

fn point(numbers: &Numbers, r: &Record, i: usize) -> Option<Ahead> {
    let mut all = numbers.solids(r, i)?;
    let own = all.iter().find(|s| s.group == "own")?;
    let long = own.across[1] - own.across[0] > own.along[1] - own.along[0];
    let (layer, turned) = align(&mut all, long)?;
    let own = all.iter().find(|s| s.group == "own")?;
    let [low, high] = extent(r, i, usize::from(!turned))?;
    let [start, end] = own.along;
    let half = 0.5 * own.width();
    if !same(start, low) || end <= low || end >= high {
        return None;
    }
    let goes_on = |s: &Solid| s.along[1] >= high || same(s.along[1], high);
    let value = |name: &str| -> Option<f64> {
        let found = r.charge.iter().find(|(n, _)| n == name);
        found.map_or(Some(0.0), |(_, v)| v.get(i).copied().flatten())
    };
    let mut beside = Vec::new();
    let mut ahead: Option<(Kind, &Solid)> = None;
    let (mut planes, mut neighbours, mut gap) = ([value("ground"), Some(0.0)], Some(0.0), 0.0);
    let add = |sum: &mut Option<f64>, x: Option<f64>| *sum = sum.zip(x).map(|(a, b)| a + b);
    for s in all.iter().filter(|s| s.group != "own") {
        let Of::Metal(l) = s.of else { return None };
        if l != layer {
            if s.is_plate() {
                add(&mut planes[usize::from(s.z[0] >= own.z[1])], value(s.group));
                continue;
            }
            return None;
        }
        if s.again.is_some() {
            return None;
        }
        let middle = f64::midpoint(s.across[0], s.across[1]);
        let level = s.along[0] <= low || same(s.along[0], low);
        if level && !s.is_wide() && middle.abs() > half {
            beside.push(if goes_on(s) {
                Beside::Pass
            } else if same(s.along[1], end) {
                Beside::Stop
            } else {
                return None;
            });
            add(&mut neighbours, value(s.group));
            gap = s.across[0].abs().min(s.across[1].abs()) - half;
        } else if s.along[0] > end {
            let kind = if s.is_wide() {
                Kind::Across
            } else if !same(s.width(), own.width()) {
                return None;
            } else if !same(middle, 0.0) {
                // Neighbours that stop have metal ahead too, which is that of none of these kinds.
                if goes_on(s) {
                    continue;
                }
                Kind::Aside
            } else if goes_on(s) {
                Kind::Wire
            } else {
                Kind::Pad
            };
            if ahead.replace((kind, s)).is_some() {
                return None;
            }
        } else {
            return None;
        }
    }
    let beside = match beside.as_slice() {
        [] => Beside::None,
        [a, b] if a == b => *a,
        _ => return None,
    };
    let each = r.charge.iter().map(|(n, _)| value(n));
    let charges = each
        .sum::<Option<f64>>()
        .zip(neighbours)
        .zip(planes[0].zip(planes[1]))
        .zip(ahead.map_or(Some(0.0), |(_, s)| value(s.group)))
        .map(|(((all, beside), (below, above)), ahead)| Charges {
            ahead,
            planes: [below, above],
            beside,
            all,
        });
    Some(Ahead {
        layer,
        kind: ahead.map_or(Kind::Nothing, |a| a.0),
        beside,
        distance: ahead.map_or(0.0, |(_, s)| s.along[0] - end),
        width: own.width(),
        gap,
        across: ahead.map_or([0.0; 2], |(_, s)| s.across),
        long: ahead.map_or(0.0, |(_, s)| s.along[1] - s.along[0]),
        charges,
    })
}

/// A charge below this one is no more than the error of the solver, in fF.
const LEAST: f64 = 1e-4;
/// Metal wider than so many narrowest wires is a wire across.
const WIDE: f64 = 8.0;
/// The metal ahead has nothing from so many times the largest solved distance on.
const END: f64 = 2.0;

/// A charge by distance: its logarithm is a line in the root of the distance.
#[derive(Clone, Debug, Default)]
struct Fall {
    /// The roots of the distances, and the logarithms there.
    points: Vec<(f64, f64)>,
}

impl Fall {
    fn new(points: &[(f64, f64)]) -> Self {
        let of = |(d, y): &(f64, f64)| (d.sqrt(), at_least(*y, LEAST).ln());
        Self {
            points: points.iter().map(of).collect(),
        }
    }

    fn at(&self, distance: f64) -> f64 {
        let x = distance.sqrt();
        let [Some(first), Some(last)] = [self.points.first(), self.points.last()] else {
            return 0.0;
        };
        if x <= first.0 {
            return first.1.exp();
        }
        if x >= last.0 {
            let end = END.sqrt() * last.0;
            return last.1.exp() * ((end - x) / (end - last.0)).max(0.0);
        }
        let i = self.points.partition_point(|p| p.0 <= x);
        let (a, b) = (self.points[i - 1], self.points[i]);
        (a.1 + (x - a.0) / (b.0 - a.0) * (b.1 - a.1)).exp()
    }
}

/// The charge to the metal ahead by distance, how much the total grows with it, and who loses the difference.
#[derive(Clone, Debug)]
struct Case {
    charge: Fall,
    gain: Fall,
    /// The part of both neighbours, and that of the planes below in what the planes lose.
    loss: [f64; 2],
}

/// A kind of metal ahead: between no neighbours, and between two.
#[derive(Clone, Debug)]
struct Cases {
    alone: Case,
    between: Case,
}

/// What metal ahead of the ends of a layer does.
#[derive(Clone, Debug)]
pub(crate) struct Front {
    width: f64,
    /// The gap of the neighbours.
    gap: f64,
    /// The length of the pad.
    pad_length: f64,
    /// How far to the side metal acts right at the end.
    side: f64,
    /// Far away from an end, in silicon.
    reach: f64,
    pad: Cases,
    across: Cases,
    wire: Cases,
    /// What neighbours that stop keep of their charge, and what the planes below and above get of the rest.
    keeps: f64,
    to: [f64; 2],
}

/// An end that is asked about.
pub(crate) struct Asked<'a> {
    pub(crate) end: &'a Stop<'a>,
    /// Where it is in silicon, along the piece.
    pub(crate) tip: f64,
    pub(crate) gaps: [f64; 2],
    /// By how much it is wider than the narrowest one, on each side.
    pub(crate) wider: f64,
    /// Its charge over that of the narrowest one.
    pub(crate) more: f64,
}

/// Metal ahead of an end, in silicon.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Place {
    distance: f64,
    across: [f64; 2],
    long: f64,
    /// Whether it is a wire across.
    wide: bool,
    index: usize,
}

/// What the surroundings of the piece leave of the charge to a neighbour at a gap, and of the growth with it over that.
type Shield<'a> = dyn Fn(f64) -> Result<[f64; 2], Lack> + 'a;

/// The size in silicon of metal of a drawn size with a gap to our wire beside it, and with this mask.
type Size<'a> = dyn Fn([f64; 2], Mask) -> Result<f64, Lack> + 'a;

impl Front {
    pub(crate) fn new(all: &[Ahead], layer: usize, targets: &Targets) -> Result<Self, Lack> {
        const NONE: Lack = absent("no patterns for metal ahead of an end");
        let of = |kind: Kind, beside: Beside| -> Result<Vec<(Ahead, Charges)>, Lack> {
            let fits = |a: &&Ahead| a.of() == (layer, kind, beside);
            let found = all.iter().filter(fits);
            let found = found.map(|a| Ok((*a, a.charges.ok_or(hole(kind, beside))?)));
            let mut found = found.collect::<Result<Vec<_>, Lack>>()?;
            found.sort_by(|a, b| a.0.distance.total_cmp(&b.0.distance));
            found.dedup_by(|a, b| same(a.0.distance, b.0.distance));
            let least = match kind {
                Kind::Nothing | Kind::Aside => 1,
                _ => 2,
            };
            if found.len() < least {
                return Err(NONE);
            }
            Ok(found)
        };
        let bare = |beside| of(Kind::Nothing, beside).map(|v| v[0]);
        let case = |kind, beside| -> Result<(Case, Ahead, f64), Lack> {
            let (points, (_, bare)) = (of(kind, beside)?, bare(beside)?);
            let by = |f: &dyn Fn(&Charges) -> f64| {
                let each = points.iter().map(|(a, c)| (a.distance, f(c)));
                Fall::new(&each.collect::<Vec<_>>())
            };
            let (first, c) = points[0];
            let lost = [0, 1].map(|k: usize| bare.planes[k] - c.planes[k]);
            let (sides, planes) = (bare.beside - c.beside, lost[0] + lost[1]);
            // Of a loss that is hardly one the parts could be many times the whole.
            let part = |x: f64, of: f64| {
                if of <= 0.0 {
                    0.0
                } else {
                    (x / of).clamp(0.0, 1.0)
                }
            };
            let case = Case {
                charge: by(&|c| c.ahead),
                gain: by(&|c| c.all - bare.all),
                loss: [part(sides, sides + planes), part(lost[0], planes)],
            };
            Ok((case, first, c.ahead))
        };
        let last = |kind, beside| -> Result<f64, Lack> {
            let all = of(kind, beside)?;
            Ok(all.last().map_or(0.0, |a| a.0.distance))
        };
        let furthest = last(Kind::Across, Beside::None)?;
        // One charge is taken over another, and both end at twice this distance.
        for (kind, beside) in [
            (Kind::Across, Beside::Stop),
            (Kind::Pad, Beside::None),
            (Kind::Pad, Beside::Pass),
            (Kind::Wire, Beside::None),
            (Kind::Wire, Beside::Stop),
        ] {
            if !same(last(kind, beside)?, furthest) {
                return Err(absent(
                    "the patterns for metal ahead of an end have not one last distance",
                ));
            }
        }
        let (pad, first, of_pad) = case(Kind::Pad, Beside::None)?;
        let (across, _, of_across) = case(Kind::Across, Beside::None)?;
        let (wire, ..) = case(Kind::Wire, Beside::None)?;
        let (shifted, moved) = of(Kind::Aside, Beside::None)?[0];
        let (both, pass) = bare(Beside::Pass)?;
        let (_, stop) = bare(Beside::Stop)?;
        let given = pass.beside - stop.beside;
        let [each, ..] = targets.at(first.width, both.gap)?;
        numbers(&[of_pad, of_across, given, each])?;
        if of_pad <= 0.0 || of_across <= 0.0 || given <= 0.0 || each <= 0.0 {
            return Err(unsolved("metal ahead of an end that takes nothing"));
        }
        let side = side(
            first.width,
            [of_pad / of_across, moved.ahead / of_across],
            shifted.across,
        );
        let between = |alone, kind, beside| -> Result<Cases, Lack> {
            let (between, ..) = case(kind, beside)?;
            Ok(Cases { alone, between })
        };
        Ok(Self {
            width: first.width,
            gap: both.gap,
            pad_length: first.long,
            side: (side * side - shifted.distance * shifted.distance)
                .max(0.0)
                .sqrt(),
            reach: END * furthest,
            pad: between(pad, Kind::Pad, Beside::Pass)?,
            across: between(across, Kind::Across, Beside::Stop)?,
            wire: between(wire, Kind::Wire, Beside::Stop)?,
            keeps: 1.0 - given / (2.0 * each),
            to: [0, 1].map(|k: usize| (stop.planes[k] - pass.planes[k]) / given),
        })
    }

    pub(crate) fn reach(&self) -> f64 {
        self.reach
    }

    /// The width of the ends that were solved.
    pub(crate) fn width(&self) -> f64 {
        self.width
    }

    /// Changes an end (to the left, to the right, below, above) by neighbours that stop, and what its neighbours have by
    /// what is ahead of it. Gives what it loses to that below and above.
    pub(crate) fn around(
        &self,
        asked: &Asked,
        end: &mut [f64; 4],
        (silicon, shield): (&Size, &Shield),
        (places, out): (&mut Vec<Place>, &mut Vec<f64>),
    ) -> Result<[f64; 2], Lack> {
        let mut lost = [0.0; 2];
        for k in 0..2 {
            if asked.end.stops[k] && asked.gaps[k].is_finite() {
                let gone = end[k] * (1.0 - self.keeps);
                end[k] -= gone;
                end[2] += gone * self.to[0];
                end[3] += gone * self.to[1];
            }
        }
        out.resize(asked.end.metal.len(), 0.0);
        self.place(asked, silicon, places)?;
        for i in 0..places.len() {
            let (charge, gain, who) = self.charge(asked, places, i, shield)?;
            if let Some(o) = out.get_mut(places[i].index) {
                *o = charge;
            }
            let half = 0.5 * (charge - gain);
            for (k, [beside, below]) in who.into_iter().enumerate() {
                end[k] -= half * beside;
                lost[0] += half * (1.0 - beside) * below;
                lost[1] += half * (1.0 - beside) * (1.0 - below);
            }
        }
        Ok(lost)
    }

    /// The metal that is near enough, nearest first.
    fn place(&self, asked: &Asked, silicon: &Size, out: &mut Vec<Place>) -> Result<(), Lack> {
        out.clear();
        let metal = asked.end.metal;
        let real = |[a, b]: [f64; 2]| a < b;
        if !metal.iter().all(|m| real(m.across) && real(m.along)) {
            return Err(size("a rectangle without a size"));
        }
        // From the end on.
        let along = |m: &Shape| match asked.end.at {
            At::Start => [asked.tip - m.along[1], asked.tip - m.along[0]],
            At::End => [m.along[0] - asked.tip, m.along[1] - asked.tip],
        };
        for (index, m) in metal.iter().enumerate() {
            let [from, mut to] = along(m);
            if from >= self.reach + self.width {
                continue;
            }
            let middle = f64::midpoint(m.across[0], m.across[1]);
            // How far the metal goes on behind.
            loop {
                let on = |n: &&Shape| n.across[0] <= middle && middle <= n.across[1];
                let on = metal.iter().filter(on).map(along);
                let more = on.filter(|n| n[0] <= to + SAME && n[1] > to);
                match more.map(|n| n[1]).reduce(f64::max) {
                    Some(more) => to = more,
                    None => break,
                }
            }
            let wide = m.across[1] - m.across[0] > WIDE * self.width;
            let long = to - from;
            let place = if wide {
                let found = silicon([long, from.max(0.0)], m.mask)?;
                Place {
                    distance: (from - 0.5 * (found - long)).max(0.0),
                    across: m.across,
                    long: found,
                    wide,
                    index,
                }
            } else {
                let half = 0.5 * silicon([m.across[1] - m.across[0], f64::INFINITY], m.mask)?;
                Place {
                    distance: from.max(0.0),
                    across: [middle - half, middle + half],
                    long,
                    wide,
                    index,
                }
            };
            if place.distance < self.reach {
                out.push(place);
            }
        }
        out.sort_by(|a, b| {
            let key =
                |p: &Place| [p.distance, p.across[0], p.across[1]].map(super::strips::on_grid);
            let both = key(a).into_iter().zip(key(b));
            both.map(|(a, b)| a.total_cmp(&b))
                .find(|o| o.is_ne())
                .unwrap_or(a.index.cmp(&b.index))
        });
        Ok(())
    }

    /// How far to the side a pad acts at a distance, the spread there, and the part of a wire across that it is.
    fn spread(&self, distance: f64) -> [f64; 3] {
        let spread = distance.hypot(self.side);
        let across = self.across.alone.charge.at(distance);
        let part = if across > 0.0 {
            at_most(self.pad.alone.charge.at(distance) / across, 0.999)
        } else {
            0.5
        };
        let out = spread * (FRAC_PI_2 * part).tan() - 0.5 * self.width;
        [at_least(out, 0.0), spread, part]
    }

    /// What metal takes of the front of the end: from side to side, without what nearer metal has.
    fn taken(&self, places: &[Place], i: usize) -> [f64; 2] {
        let Place {
            distance, across, ..
        } = places[i];
        let [out, ..] = self.spread(distance);
        let [mut a, mut b] = [across[0] - out, across[1] + out];
        for (_, o) in places.iter().enumerate().filter(|(j, _)| *j != i) {
            if o.across[0] >= across[1] {
                b = b.min(f64::midpoint(across[1], o.across[0]));
            }
            if o.across[1] <= across[0] {
                a = a.max(f64::midpoint(across[0], o.across[1]));
            }
        }
        [a, b]
    }

    /// The charge to metal ahead, how much the total grows with it, and for each side who loses the difference.
    fn charge(
        &self,
        asked: &Asked,
        places: &[Place],
        i: usize,
        shield: &Shield,
    ) -> Result<(f64, f64, [[f64; 2]; 2]), Lack> {
        let Place {
            distance,
            long,
            wide,
            ..
        } = places[i];
        let [_, spread, of_pad] = self.spread(distance);
        let [a, b] = self.taken(places, i);
        let up_to = |x: f64| field(x, spread, asked.wider);
        // What lies nearer is in order of its distance, so its parts are taken one by one.
        let mut part = 0.0;
        let mut open = vec![[a, b]];
        for j in 0..i {
            let [low, high] = self.taken(places, j);
            open = open
                .iter()
                .flat_map(|[a, b]| [[*a, b.min(low)], [a.max(high), *b]])
                .filter(|[a, b]| b > a)
                .collect();
        }
        for [a, b] in open {
            part += up_to(b) - up_to(a);
        }
        let go_on = if wide || long <= self.pad_length {
            0.0
        } else {
            1.0 - self.pad_length / long
        };
        let of = |c: &Case| [c.charge.at(distance), c.gain.at(distance)];
        let [pad, wire, across] = [&self.pad, &self.wire, &self.across].map(|c| of(&c.alone));
        let ratio = |a: f64, b: f64| if b <= 0.0 { 0.0 } else { a / b };
        let mut charge = asked.more * across[0] * part;
        charge *= 1.0 + go_on * (ratio(wire[0], pad[0]) - 1.0);
        let [pad, wire, across] = [pad, wire, across].map(|[charge, gain]| ratio(gain, charge));
        let line = pad + go_on * (wire - pad);
        let whole = ((part - of_pad) / (1.0 - of_pad)).clamp(0.0, 1.0);
        let growth = line + (across - line) * whole;
        // What the neighbours leave of the charge and of the growth over it.
        let mut left = [1.0; 2];
        let mut who = [[0.0; 2]; 2];
        for (k, who) in who.iter_mut().enumerate() {
            let gap = asked.gaps[k];
            if gap.is_infinite() {
                let cases = if wide { &self.across } else { &self.pad };
                *who = [0.0, cases.alone.loss[1]];
                continue;
            }
            let cases = match (wide, asked.end.stops[k]) {
                (true, _) => &self.across,
                (false, true) => &self.wire,
                (false, false) => &self.pad,
            };
            let near = (self.gap / gap).min(1.0);
            let (alone, between) = (of(&cases.alone), of(&cases.between));
            let less = [0, 1].map(|v: usize| {
                let less = at_most(ratio(between[v], alone[v]), 1.0);
                less.powf(0.5 * near)
            });
            left[0] *= less[0];
            left[1] *= if less[0] <= 0.0 {
                0.0
            } else {
                less[1] / less[0]
            };
            let [beside, below] = cases.between.loss;
            *who = [beside * near, below];
        }
        if charge > 0.0 {
            // The stronger of two shields counts, and not both.
            let around = shield(spread.max(self.gap))?;
            left = [0, 1].map(|k: usize| at_most(left[k], around[k].clamp(0.0, 1.0)));
        }
        let charge = charge * left[0];
        Ok((charge, charge * growth * left[1], who))
    }
}

/// Two sides that touch.
const SAME: f64 = 1e-9;

/// The part of the front of an end up to a place beside its middle, for a spread. Of a wide end it is the mean over
/// where the middle of a narrowest one can be in it.
fn field(x: f64, spread: f64, wider: f64) -> f64 {
    if wider <= SAME {
        return (x / spread).atan() / PI;
    }
    let sum = |x: f64| x * (x / spread).atan() - 0.5 * spread * (spread * spread + x * x).ln();
    (sum(x + wider) - sum(x - wider)) / (2.0 * wider * PI)
}

/// The spread at which a pad aside has the part of a wire across that was solved, when one in line has its part.
fn side(width: f64, [line, aside]: [f64; 2], across: [f64; 2]) -> f64 {
    let [a, b] = across.map(f64::abs);
    let (near, far) = (a.min(b), a.max(b));
    let [mut low, mut high] = [0.1 * width, 30.0 * width];
    for _ in 0..80 {
        let s = f64::midpoint(low, high);
        let out = (s * (FRAC_PI_2 * line).tan() - 0.5 * width).max(0.0);
        let part = (((far + out) / s).atan() - ((near - out) / s).atan()) / PI;
        if part < aside {
            low = s;
        } else {
            high = s;
        }
    }
    f64::midpoint(low, high)
}
