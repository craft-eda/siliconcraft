//! A record with numbers in place of its parameters, seen along the wire.

use crate::check::SAME;
use crate::content::{Content, Edge, Metal, Record, Shape, Sum, What};
use crate::steps;
use crate::write::Geometry;

/// What a shape is, by the places of names in the file.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(crate) enum Of {
    Metal(usize),
    Cut(usize),
    Times(usize),
}

/// A shape repeated without end.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Again {
    /// Across the wire, and not along it.
    pub(crate) across: bool,
    pub(crate) step: f64,
}

/// A shape at one point of a record. Sides without an end are infinite.
#[derive(Clone, Debug)]
pub(crate) struct Solid<'a> {
    pub(crate) of: Of,
    /// The group; empty for a shape that is no metal.
    pub(crate) group: &'a str,
    /// Across the wire, from its middle.
    pub(crate) across: [f64; 2],
    pub(crate) along: [f64; 2],
    /// Bottom and top.
    pub(crate) z: [f64; 2],
    /// Whether these are the nominal ones.
    pub(crate) nominal_top: bool,
    pub(crate) nominal_slope: bool,
    pub(crate) nominal_linings: bool,
    pub(crate) damage: [f64; 2],
    pub(crate) again: Option<Again>,
    pub(crate) times: f64,
}

pub(crate) fn same(a: f64, b: f64) -> bool {
    a.total_cmp(&b).is_eq() || (a - b).abs() <= SAME
}

impl Solid<'_> {
    pub(crate) fn width(&self) -> f64 {
        self.across[1] - self.across[0]
    }

    /// Endless along the wire.
    pub(crate) fn is_long(&self) -> bool {
        self.along.iter().all(|x| x.is_infinite())
    }

    /// Endless across the wire.
    pub(crate) fn is_wide(&self) -> bool {
        self.across.iter().all(|x| x.is_infinite())
    }

    /// Nominal in all but its bottom and its damage.
    pub(crate) fn is_nominal(&self) -> bool {
        self.nominal_top && self.nominal_slope && self.nominal_linings
    }

    /// Without an end and no more than one of it.
    pub(crate) fn is_plate(&self) -> bool {
        self.is_long() && self.is_wide() && self.again.is_none()
    }
}

/// The numbers of a record.
pub(crate) struct Numbers<'a> {
    pub(crate) content: &'a Content,
    geometry: &'a Geometry<'a>,
    /// The least damage of each layer, which goes through a whole table.
    least: Vec<f64>,
}

impl<'a> Numbers<'a> {
    pub(crate) fn new(content: &'a Content, geometry: &'a Geometry<'a>) -> Self {
        let least = |(name, _): &(String, crate::content::Layer)| {
            let damage = geometry.metal(name)?.damage.as_ref()?;
            Some(damage.side.least().max(0.0))
        };
        Self {
            least: content
                .layers
                .iter()
                .map(|l| least(l).unwrap_or(0.0))
                .collect(),
            content,
            geometry,
        }
    }

    /// The metal of a layer by its place in the file.
    pub(crate) fn metal(&self, layer: usize) -> Option<&'a Metal> {
        self.geometry.metal(&self.content.layers.get(layer)?.0)
    }

    /// The parameters at a point, by the index on each axis.
    fn parameters(r: &'a Record, mut point: usize) -> Vec<(&'a str, f64)> {
        let mut all: Vec<_> = r.fixed.iter().map(|(n, x)| (n.as_str(), *x)).collect();
        for a in r.axes.iter().rev() {
            let n = a.points.len();
            let here = a.points.get(point % n);
            point /= n;
            let values = a.sets.iter().zip(here.into_iter().flatten());
            all.extend(values.map(|(s, x)| (s.as_str(), *x)));
        }
        all
    }

    /// The shapes at a point, as the record has them. `None` when one is of a kind that no rule reads.
    /// The shapes of a record at a point. `None` when one is not metal as the rule knows it, also for metal of the own net
    /// that does not count.
    pub(crate) fn solids(&self, r: &'a Record, point: usize) -> Option<Vec<Solid<'a>>> {
        let all = self.with_rest(r, point)?;
        all.iter().all(|s| s.group != "own_rest").then_some(all)
    }

    /// The same with that metal.
    pub(crate) fn with_rest(&self, r: &'a Record, point: usize) -> Option<Vec<Solid<'a>>> {
        let set = Self::parameters(r, point);
        steps::count(r.shapes.len());
        r.shapes.iter().map(|s| self.solid(&set, s)).collect()
    }

    fn solid(&self, set: &[(&str, f64)], s: &'a Shape) -> Option<Solid<'a>> {
        let value = |sum: &Sum| -> f64 {
            let one = |(name, k): &(String, f64)| {
                let found = set.iter().find(|(n, _)| n == name);
                k * found.map_or(1.0, |f| f.1)
            };
            sum.iter().map(one).sum()
        };
        let side = |[a, b]: &[Edge; 2]| {
            let low = a.place().map_or(f64::NEG_INFINITY, value);
            [low, b.place().map_or(f64::INFINITY, value)]
        };
        let layers = &self.content.layers;
        let layer = |name: &str| layers.iter().position(|(n, _)| n == name);
        let (of, group, metal, times) = match &s.what {
            What::Metal { group, layer: l } => {
                let metal = self.geometry.metal(l)?;
                (Of::Metal(layer(l)?), group.as_str(), Some(metal), 1.0)
            }
            What::Cut { group, via } => {
                let at = self.content.vias.iter().position(|(n, _)| n == via)?;
                (Of::Cut(at), group.as_str(), None, 1.0)
            }
            What::Times { layer: l, times } => {
                let metal = self.geometry.metal(l)?;
                (Of::Times(layer(l)?), "", Some(metal), value(times))
            }
            What::Dielectric { .. } => return None,
        };
        if s.floating {
            return None;
        }
        let nominal = metal.map_or([0.0; 2], |m| [m.bottom, m.bottom + m.thickness]);
        let z =
            s.z.as_ref()
                .map_or(nominal, |z| [value(&z[0]), value(&z[1])]);
        let least = match of {
            Of::Metal(l) | Of::Times(l) => self.least.get(l).copied().unwrap_or(0.0),
            Of::Cut(_) => 0.0,
        };
        let damage = match s.damage.as_deref() {
            None => [least; 2],
            Some([one]) => [value(one); 2],
            Some(both) => [
                both.first().map_or(0.0, value),
                both.last().map_or(0.0, value),
            ],
        };
        let own = metal.and_then(|m| m.linings.as_deref()).unwrap_or_default();
        let again = match &s.repeat {
            None => None,
            Some(r) if r.times.is_some() => return None,
            Some(r) => Some(Again {
                across: r.along_x,
                step: value(&r.step),
            }),
        };
        let slope = metal.and_then(|m| m.slope).unwrap_or(0.0);
        Some(Solid {
            of,
            group,
            across: side(&s.x),
            along: side(&s.y),
            z,
            nominal_top: same(z[1], nominal[1]),
            nominal_slope: s.slope.is_none_or(|x| same(x, slope)),
            nominal_linings: s.linings.as_deref().is_none_or(|l| l == own),
            damage,
            again,
            times,
        })
    }
}

/// Turns the shapes so that the own wire of this layer is along the wire, with its middle at 0. `half` tells
/// for a wire with four ends whether it is along `x`. `None` without one such wire.
pub(crate) fn align(all: &mut [Solid], half: bool) -> Option<(usize, bool)> {
    let own = |s: &&Solid| s.group == "own" && matches!(s.of, Of::Metal(_));
    let mut wires = all.iter().filter(own);
    let wire = wires.next()?;
    if wires.next().is_some() {
        return None;
    }
    let Of::Metal(layer) = wire.of else {
        return None;
    };
    let has_ends = |s: [f64; 2]| s.iter().all(|x| x.is_finite());
    let turned = match (has_ends(wire.across), has_ends(wire.along)) {
        (true, true) => half,
        (true, false) => false,
        (false, true) => true,
        (false, false) => return None,
    };
    let sides = if turned { wire.along } else { wire.across };
    let middle = f64::midpoint(sides[0], sides[1]);
    for s in all.iter_mut() {
        if turned {
            std::mem::swap(&mut s.across, &mut s.along);
            if let Some(a) = &mut s.again {
                a.across = !a.across;
            }
        }
        s.across = s.across.map(|x| x - middle);
    }
    Some((layer, turned))
}

/// A range of the box at a point.
pub(crate) fn extent(r: &Record, point: usize, axis: usize) -> Option<[f64; 2]> {
    let set = Numbers::parameters(r, point);
    let sum = |s: &Sum| -> f64 {
        let of = |n: &str| set.iter().find(|p| p.0 == n).map_or(1.0, |p| p.1);
        s.iter().map(|(n, k)| k * of(n)).sum()
    };
    let range = r.frame.ranges.get(axis)?.as_ref()?;
    Some([sum(&range[0]), sum(&range[1])])
}

/// The layers that a kind of via joins; `None` is the ground.
pub(crate) fn via_layers(c: &Content, via: usize) -> Option<[Option<usize>; 2]> {
    let (_, kind) = c.vias.get(via)?;
    let layer = |name: &str| c.layers.iter().position(|(n, _)| n == name);
    let lower = kind.lower.as_deref().map(layer);
    Some([lower.flatten(), layer(&kind.upper)])
}
