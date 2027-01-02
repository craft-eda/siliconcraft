//! Section 4 of the rule: which record is which, told by its shapes and never by its names.

use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;

use super::solid::{Numbers, Of, Solid, align, extent, same, via_layers};
use super::walls::{Counts, Place};
use crate::content::{Content, Record};
use crate::steps;
use crate::write::Geometry;

/// How a pattern of parallel wires differs from the plain one.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum Change {
    /// In nothing.
    Plain,
    /// Neighbours two thirds as wide.
    Thin,
    /// Neighbours twice as wide.
    Wide,
    /// Damage halfway to the largest one.
    Half,
    /// The largest damage.
    Full,
    /// All bottoms moved.
    Down,
    /// The bottoms of the neighbours moved.
    Beside,
    /// Another permittivity between the walls.
    Between,
}

impl Change {
    const ALL: [Self; 8] = [
        Self::Plain,
        Self::Thin,
        Self::Wide,
        Self::Half,
        Self::Full,
        Self::Down,
        Self::Beside,
        Self::Between,
    ];
}

/// Which wires stop in a pattern for ends.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum Stops {
    None,
    Own,
    Others,
}

/// A layer by its place in the file, or `None` for the ground or nothing.
pub(crate) type Plane = Option<usize>;

/// What a record is for.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum Role {
    /// Parallel wires of a layer between two planes, with 0 to 2 neighbours.
    Wires {
        layer: usize,
        change: Change,
        planes: [Plane; 2],
        count: u8,
    },
    /// Crossing wires on the next layer of one side, the plane behind them, and that on the other side.
    Crossed {
        layer: usize,
        up: bool,
        behind: Plane,
        opposite: Plane,
        count: u8,
    },
    /// Wires along on the second layer of one side, with or without crossing wires.
    Row {
        layer: usize,
        up: bool,
        on: usize,
        crossed: bool,
        behind: Plane,
        opposite: Plane,
        count: u8,
    },
    /// A wire, or its neighbours, that stop.
    End {
        layer: usize,
        stops: Stops,
        planes: [Plane; 2],
        count: u8,
    },
    /// Two wires that end in a cut, with it, or the same without it. All that is beside the cut has one number.
    Cut {
        via: Option<usize>,
        rest: usize,
        /// What counts; all without the cut.
        counts: Counts,
    },
}

/// A point of a record: its sizes, and its charges when there is a result.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Entry {
    /// Wires: width, gap, factor. Crossed: width, gap, and width and spacing of the crossing wires. Row: the same,
    /// pitch, and shift. End: width, gap, and the length to the end. Cut: its two sides,
    /// the gaps beside the metal below and above, how far a pin goes past it, and how wide that is.
    pub(crate) at: [f64; 6],
    /// Wires and ends: below, above, neighbour. Crossed: to the crossing wires, behind, opposite, neighbour. Row: to
    /// the wires on the second layer. Others: all of it.
    pub(crate) charge: Option<[f64; 4]>,
    /// The tolerance that was asked for.
    pub(crate) asked: f64,
    /// The place of its record among those that were sorted, for its name.
    pub(crate) record: usize,
}

impl Entry {
    fn new(at: [f64; 6], charge: Option<[f64; 4]>, asked: f64) -> Self {
        Self {
            at,
            charge,
            asked,
            record: 0,
        }
    }

    /// Whether two of one use have the same shapes.
    pub(crate) fn is_at(&self, o: &Self) -> bool {
        self.at.iter().zip(&o.at).all(|(a, b)| same(*a, *b))
    }
}

/// What tells the ends near crossing wires of one use: the layer, the side, the layer of the crossing wires, and the planes.
pub(crate) type Near = (usize, bool, usize, [Plane; 2]);

/// A wire that ends near crossing wires on the next layer of one side, with planes behind these and on the other side.
#[derive(Clone, Debug)]
pub(crate) struct Tip {
    pub(crate) layer: usize,
    pub(crate) up: bool,
    pub(crate) next: usize,
    pub(crate) planes: [Plane; 2],
    pub(crate) width: f64,
    /// From the mirror where the wire begins to its end.
    pub(crate) length: f64,
    /// Each crossing wire from where the wire begins: its two sides, and the place of its charge.
    pub(crate) wires: Vec<([f64; 2], usize)>,
    /// The charges of the wires, and to the planes below and above, when there is a result.
    pub(crate) charge: Option<(Vec<f64>, [f64; 2])>,
}

impl Tip {
    /// What it is for.
    pub(crate) fn of(&self) -> Near {
        (self.layer, self.up, self.next, self.planes)
    }

    /// Whether two have the same shapes.
    pub(crate) fn is_like(&self, o: &Self) -> bool {
        let sides = |t: &Self| -> Vec<f64> { t.wires.iter().flat_map(|w| w.0).collect() };
        let (a, b) = (sides(self), sides(o));
        self.of() == o.of()
            && same(self.width, o.width)
            && same(self.length, o.length)
            && a.len() == b.len()
            && a.iter().zip(&b).all(|(x, y)| same(*x, *y))
    }
}

/// The records by what they are for.
pub(crate) type Sorted = BTreeMap<Role, Vec<Entry>>;

/// What tells the changed patterns of a layer.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct Span {
    /// The least and the largest damage.
    pub(crate) damage: [f64; 2],
    /// The largest move of the bottom.
    pub(crate) bottom: f64,
}

/// Sorts the records of a set.
pub(crate) struct Sorter<'a> {
    pub(crate) numbers: Numbers<'a>,
    /// For each layer.
    pub(crate) spans: Vec<Span>,
    /// What is beside a cut, each once, in the order in which the records have it.
    around: RefCell<Vec<Vec<Beside>>>,
    /// How often two shapes beside cuts were compared.
    compared: Cell<usize>,
}

/// The most comparisons of two shapes beside cuts for a corner. Each list of them is compared with all others, and in any
/// order, which takes the square of their number twice.
pub(crate) const MOST_COMPARED: usize = 10_000_000;

/// A shape beside a cut: what it is, its group if it is of the own net, and its sizes.
type Beside = ((Of, Option<bool>), [[f64; 2]; 5]);

/// Whether two lists have the same shapes, in any order, and how many pairs of shapes that took.
fn alike(a: &[Beside], b: &[Beside]) -> (bool, usize) {
    if a.len() != b.len() {
        return (false, 1);
    }

    let like = |x: &Beside, y: &Beside| {
        let mut sizes = x.1.as_flattened().iter().zip(y.1.as_flattened());
        x.0 == y.0 && sizes.all(|(a, b)| same(*a, *b))
    };
    let mut left: Vec<&Beside> = b.iter().collect();
    let mut pairs = 0;
    let taken = a.iter().all(|x| {
        let at = left.iter().position(|y| like(x, y));
        pairs += at.map_or(left.len(), |i| i + 1);
        at.map(|i| left.swap_remove(i)).is_some()
    });
    (taken, pairs)
}

/// The shapes of a point, by what they are to the wire.
struct Parts<'s, 'a> {
    own: &'s Solid<'a>,
    planes: [Option<&'s Solid<'a>>; 2],
    beside: Vec<&'s Solid<'a>>,
    crossing: Option<&'s Solid<'a>>,
    row: Option<&'s Solid<'a>>,
    zones: Vec<&'s Solid<'a>>,
}

fn put_plane(place: &mut Plane, layer: usize) -> Option<()> {
    place.replace(layer).is_none().then_some(())
}

fn put<'s, 'a>(place: &mut Option<&'s Solid<'a>>, s: &'s Solid<'a>) -> Option<()> {
    place.replace(s).is_none().then_some(())
}

impl<'a> Sorter<'a> {
    pub(crate) fn new(content: &'a Content, geometry: &'a Geometry<'a>, spans: Vec<Span>) -> Self {
        Self {
            numbers: Numbers::new(content, geometry),
            spans,
            around: RefCell::default(),
            compared: Cell::default(),
        }
    }

    /// Whether a layer is above another one: 1, below it: 0, or neither.
    pub(crate) fn side(&self, layer: usize, other: usize) -> Option<usize> {
        let metal = |i: usize| self.numbers.metal(i);
        let (a, b) = (metal(layer)?, metal(other)?);
        if b.bottom + b.thickness <= a.bottom {
            Some(0)
        } else if a.bottom + a.thickness <= b.bottom {
            Some(1)
        } else {
            None
        }
    }

    fn nominal(&self, s: &Solid) -> bool {
        let Of::Metal(i) = s.of else { return true };
        let metal = self.numbers.metal(i);
        metal.is_some_and(|m| same(m.bottom, s.z[0])) && s.is_nominal()
    }

    fn parts<'s>(&self, layer: usize, all: &'s [Solid<'a>]) -> Option<Parts<'s, 'a>> {
        let own = all.iter().find(|s| s.group == "own")?;
        let mut parts = Parts {
            own,
            planes: [None; 2],
            beside: Vec::new(),
            crossing: None,
            row: None,
            zones: Vec::new(),
        };
        for s in all.iter().filter(|s| !std::ptr::eq(*s, own)) {
            match s.of {
                Of::Times(l) if l == layer => parts.zones.push(s),
                Of::Cut(_) | Of::Times(_) => return None,
                Of::Metal(l) if l == layer => parts.beside.push(s),
                Of::Metal(l) => {
                    let side = self.side(layer, l)?;
                    match s.again {
                        None if s.is_plate() => put(parts.planes.get_mut(side)?, s)?,
                        Some(a) if s.is_wide() && !a.across => put(&mut parts.crossing, s)?,
                        Some(a) if s.is_long() && a.across => put(&mut parts.row, s)?,
                        _ => return None,
                    }
                }
            }
        }
        Some(parts)
    }

    /// The layer of the wire of a record, and the planes around it.
    pub(crate) fn planes(&self, r: &'a Record) -> Option<(usize, [Plane; 2])> {
        let mut all = self.numbers.solids(r, 0)?;
        let (layer, _) = align(&mut all, is_along_x(r, 0))?;
        let parts = self.parts(layer, &all)?;
        let of = |s: Option<&Solid>| match s?.of {
            Of::Metal(l) => Some(l),
            _ => None,
        };
        Some((layer, parts.planes.map(of)))
    }

    /// The role of a record and its points. `None` for one that the rule has no use for.
    pub(crate) fn sort(&self, r: &'a Record) -> Option<(Role, Vec<Entry>)> {
        if r.check.is_some() {
            return None;
        }
        if r.shapes
            .iter()
            .any(|s| matches!(s.what, crate::content::What::Cut { .. }))
            || is_pair(r)
        {
            return self.cut(r);
        }
        let mut role: Option<(Role, u8)> = None;
        let mut entries = Vec::with_capacity(r.points());
        for point in 0..r.points() {
            let (found, changes, entry) = self.point(r, point)?;
            role = Some(match role {
                None => (found, changes),
                Some((before, all)) if before == found => (before, all & changes),
                _ => return None,
            });
            entries.push(entry);
        }
        let (role, changes) = role?;
        // At some sizes two changes are the same; over all points one is left.
        let change = Change::ALL.iter().find(|c| changes & 1 << **c as u8 != 0);
        let role = match role {
            Role::Wires {
                layer,
                planes,
                count,
                ..
            } => Role::Wires {
                layer,
                change: *change?,
                planes,
                count,
            },
            other => other,
        };
        Some((role, entries))
    }

    /// The role of one point, the changes that it can be, and its numbers.
    fn point(&self, r: &'a Record, point: usize) -> Option<(Role, u8, Entry)> {
        let mut all = self.numbers.solids(r, point)?;
        let (layer, turned) = align(&mut all, is_along_x(r, point))?;
        let parts = self.parts(layer, &all)?;
        let (gap, width) = beside(&parts)?;
        let own = parts.own;
        let count = u8::try_from(parts.beside.len()).ok()?;
        let charge = charges(r, point, &parts)?;
        let asked = r.asked;
        let planes = parts.planes.map(layer_of);
        let sizes = [own.width(), gap];
        if r.per_box {
            let least = self.spans.get(layer)?.damage[0];
            let mut wires = parts.beside.iter().copied().chain([own]);
            let plain = |s: &Solid| s.is_nominal() && s.damage.iter().all(|d| same(*d, least));
            if !wires.all(plain) {
                return None;
            }
            return end(r, point, turned, layer, &parts, sizes, &charge);
        }
        if !own.is_long() || !parts.beside.iter().all(|s| s.is_long()) {
            return None;
        }
        if parts.row.is_none() && parts.crossing.is_none() {
            let factor = parts.zones.first().map_or(1.0, |z| z.times);
            let changes = self.changes(layer, &parts, sizes, width)?;
            let role = Role::Wires {
                layer,
                change: Change::Plain,
                planes,
                count,
            };
            let [_, below, above, side, _] = charge.each;
            let at = [sizes[0], gap, factor, 0.0, 0.0, 0.0];
            let charge = charge.there.then_some([below, above, side, 0.0]);
            return Some((role, changes, Entry::new(at, charge, asked)));
        }
        let plain = self.changes(layer, &parts, sizes, width)? & 1 != 0 && parts.zones.is_empty();
        if !plain || count == 1 {
            return None;
        }
        let crossing = parts.crossing;
        let (cw, cs) = match crossing {
            None => (0.0, 0.0),
            Some(s) => {
                let width = s.along[1] - s.along[0];
                (width, s.again?.step - width)
            }
        };
        let side_of = |s: Option<&Solid>| self.side(layer, layer_of(s)?);
        let at = [sizes[0], gap, cw, cs, 0.0, 0.0];
        let [crossed, below, above, side, row] = charge.each;
        let Some(wires) = parts.row else {
            let up = side_of(crossing)? == 1;
            let (behind, opposite) = if up { (above, below) } else { (below, above) };
            let role = Role::Crossed {
                layer,
                up,
                behind: planes[usize::from(up)],
                opposite: planes[usize::from(!up)],
                count,
            };
            let charge = charge.there.then_some([crossed, behind, opposite, side]);
            return Some((role, 1, Entry::new(at, charge, asked)));
        };
        let on = layer_of(Some(wires))?;
        let up = self.side(layer, on)? == 1;
        if crossing.is_some() && side_of(crossing)? != usize::from(up) {
            return None;
        }
        let role = Role::Row {
            layer,
            up,
            on,
            crossed: crossing.is_some(),
            behind: planes[usize::from(up)],
            opposite: planes[usize::from(!up)],
            count,
        };
        let middle = f64::midpoint(wires.across[0], wires.across[1]);
        let at = [sizes[0], gap, cw, cs, wires.again?.step, middle.abs()];
        let behind = if up { above } else { below };
        let charge = charge.there.then_some([row, behind, 0.0, 0.0]);
        Some((role, 1, Entry::new(at, charge, asked)))
    }

    /// A wire that ends near crossing wires, or `None` for another record.
    pub(crate) fn tip(&self, r: &'a Record) -> Option<Tip> {
        if r.points() != 1 || !r.per_box || r.check.is_some() {
            return None;
        }
        let mut all = self.numbers.solids(r, 0)?;
        // The own wire is longer than wide, and has two ends.
        let own = all.iter().find(|s| s.group == "own")?;
        let long = own.across[1] - own.across[0] > own.along[1] - own.along[0];
        let (layer, turned) = align(&mut all, long)?;
        let own = all.iter().find(|s| s.group == "own")?;
        let [low, high] = extent(r, 0, usize::from(!turned))?;
        let ends = same(own.along[0], low) && own.along[1] > low && own.along[1] < high;
        if !ends || !self.nominal(own) {
            return None;
        }
        let value = |g: &str| r.charge.iter().find(|(n, _)| n == g)?.1.first().copied()?;
        let there = value("ground").is_some();
        let mut planes = [None; 2];
        let mut next = None;
        let (mut wires, mut names) = (Vec::new(), Vec::<&str>::new());
        for s in all.iter().filter(|s| s.group != "own") {
            let Of::Metal(l) = s.of else { return None };
            let side = self.side(layer, l)?;
            if s.is_plate() {
                put_plane(planes.get_mut(side)?, l)?;
                continue;
            }
            let bounded = s.along.iter().all(|x| x.is_finite());
            if !s.is_wide() || !bounded || s.again.is_some() || next.is_some_and(|n| n != l) {
                return None;
            }
            next = Some(l);
            let place = names.iter().position(|n| *n == s.group).unwrap_or_else(|| {
                names.push(s.group);
                names.len() - 1
            });
            wires.push((s.along.map(|y| y - low), place));
        }
        let next = next?;
        wires.sort_by(|a, b| a.0[0].total_cmp(&b.0[0]));
        let group = |side: usize| {
            let of = |s: &&Solid| {
                matches!(s.of, Of::Metal(l) if Some(l) == planes[side]) && s.is_plate()
            };
            all.iter().find(of).map(|s| s.group)
        };
        let plane = |side: usize| group(side).and_then(value).unwrap_or(0.0);
        let charge = there.then(|| {
            let each = names.iter().map(|n| value(n).unwrap_or(0.0)).collect();
            let ground = value("ground").unwrap_or(0.0);
            (each, [plane(0) + ground, plane(1)])
        });
        Some(Tip {
            layer,
            up: self.side(layer, next)? == 1,
            next,
            planes,
            width: own.width(),
            length: own.along[1] - low,
            wires,
            charge,
        })
    }

    /// The changes that parallel wires can be, as bits.
    fn changes(&self, layer: usize, parts: &Parts, [w, gap]: [f64; 2], width: f64) -> Option<u8> {
        let span = self.spans.get(layer)?;
        let (own, beside) = (parts.own, &parts.beside);
        if !own.is_nominal() || !beside.iter().all(|s| s.is_nominal()) {
            return None;
        }
        let planes = parts.planes.iter().flatten();
        let others = planes.chain(&parts.row);
        // The bottom of crossing wires is that of their size, and the record says where it is.
        if !others.clone().all(|s| self.nominal(s)) {
            return None;
        }
        let bottom = self.numbers.metal(layer)?.bottom;
        let moved = own.z[0] - bottom;
        let other = beside.first().map_or(moved, |s| s.z[0] - bottom);
        let as_one = |s: &Solid| {
            same(s.z[0] - bottom, other)
                && same(s.damage[0], own.damage[0])
                && same(s.damage[1], own.damage[1])
        };
        if !beside.iter().all(|s| as_one(s)) || !same(own.damage[0], own.damage[1]) {
            return None;
        }
        let damage = own.damage[0];
        let [least, most] = span.damage.map(|d| d.min(0.5 * gap));
        let zones = parts.zones.len();
        let apart = [moved, other, 0.0].map(|x| same(x, 0.0));
        let is_like = |ratio: f64| beside.is_empty() || same(width, ratio * w);
        let even = is_like(1.0);
        let still = apart[0] && apart[1];
        let usual = same(damage, span.damage[0]);
        let has = |yes: bool, c: Change| if yes { 1 << c as u8 } else { 0_u8 };
        if zones > 0 {
            let first = parts.zones.first()?.times;
            let fits = zones == beside.len()
                && parts
                    .zones
                    .iter()
                    .all(|z| same(z.times, first) && in_gap(z, w, gap));
            return (fits && even && still && usual).then_some(1 << Change::Between as u8);
        }
        let two = !beside.is_empty();
        let down = span.bottom;
        let changed = has(even && still && usual, Change::Plain)
            | has(two && still && usual && is_like(2.0 / 3.0), Change::Thin)
            | has(two && still && usual && is_like(2.0), Change::Wide)
            | has(
                even && still && same(damage, f64::midpoint(least, most)),
                Change::Half,
            )
            | has(even && still && same(damage, most), Change::Full)
            | has(
                even && usual && !apart[0] && same(moved, down) && same(other, down),
                Change::Down,
            )
            | has(
                two && even && usual && apart[0] && !apart[1] && same(other, down),
                Change::Beside,
            );
        (changed != 0).then_some(changed)
    }

    /// Whether the shapes beside cuts took more comparisons than they may.
    pub(crate) fn compares_too_much(&self) -> bool {
        self.compared.get() > MOST_COMPARED
    }

    /// The place in the list of what is beside a cut. What comes after too many comparisons is of no use.
    fn beside<'s>(&self, all: impl Iterator<Item = &'s Solid<'a>>) -> usize
    where
        'a: 's,
    {
        let one = |s: &Solid| {
            let step = s
                .again
                .map_or([0.0; 2], |a| [a.step, f64::from(u8::from(a.across))]);
            let sizes = [s.across, s.along, s.z, s.damage, step];
            let of_net = match s.group {
                "own" => Some(true),
                "own_rest" => Some(false),
                _ => None,
            };
            ((s.of, of_net), sizes)
        };
        let all: Vec<Beside> = all.map(one).collect();
        let mut known = self.around.borrow_mut();
        known
            .iter()
            .position(|k| {
                let (found, pairs) = alike(k, &all);
                steps::count(pairs);
                self.compared.set(self.compared.get() + pairs);
                found || self.compares_too_much()
            })
            .unwrap_or_else(|| {
                known.push(all);
                known.len() - 1
            })
    }

    /// Two wires that end in one cut, or the same without it.
    fn cut(&self, r: &'a Record) -> Option<(Role, Vec<Entry>)> {
        if r.points() != 1 || !r.per_box {
            return None;
        }
        let all = self.numbers.with_rest(r, 0)?;
        let mut cuts = all.iter().filter_map(|s| match s.of {
            Of::Cut(v) => Some((v, s)),
            _ => None,
        });
        let found = cuts.next();
        if cuts.next().is_some() {
            return None;
        }
        let total = r.charge.iter().map(|(_, v)| v.first().copied().flatten());
        let total: Option<f64> = total.sum();
        let size = found.map_or([0.0; 2], |(_, s)| {
            [s.across[1] - s.across[0], s.along[1] - s.along[0]]
        });
        let mut counts = Counts::All;
        let mut at = [size[0], size[1], 0.0, 0.0, 0.0, 0.0];
        if let Some((via, _)) = found {
            let [lower, upper] = via_layers(self.numbers.content, via)?;
            let place = Place::new(&all, [lower?, upper?], size)?;
            let [lower, upper] = place.gaps;
            at = [size[0], size[1], lower, upper, place.past, place.width];
            counts = place.counts;
        }
        let role = Role::Cut {
            via: found.map(|(v, _)| v),
            counts,
            rest: self.beside(all.iter().filter(|s| !matches!(s.of, Of::Cut(_)))),
        };
        let charge = total.map(|t| [t, 0.0, 0.0, 0.0]);
        let asked = r.asked;
        Some((role, vec![Entry::new(at, charge, asked)]))
    }
}

/// The layer of a plane, or `None` for the ground or nothing.
fn layer_of(s: Option<&Solid>) -> Plane {
    match s?.of {
        Of::Metal(l) => Some(l),
        _ => None,
    }
}

/// The role of a pattern for ends.
fn end(
    r: &Record,
    point: usize,
    turned: bool,
    layer: usize,
    parts: &Parts,
    [w, gap]: [f64; 2],
    charge: &Charges,
) -> Option<(Role, u8, Entry)> {
    let even = parts.beside.iter().all(|s| same(s.width(), w));
    let empty = parts.crossing.is_none() && parts.row.is_none() && parts.zones.is_empty();
    if !even || !empty || parts.beside.len() == 1 {
        return None;
    }
    let [low, high] = extent(r, point, usize::from(!turned))?;
    let a = 0.5 * (high - low);
    let stops = |s: &Solid| same(s.along[0], low) && same(s.along[1], low + a);
    let rest = |long: bool| {
        parts
            .beside
            .iter()
            .all(|s| if long { s.is_long() } else { stops(s) })
    };
    let stops = if parts.own.is_long() && rest(true) {
        Stops::None
    } else if stops(parts.own) && rest(true) {
        Stops::Own
    } else if parts.own.is_long() && rest(false) {
        Stops::Others
    } else {
        return None;
    };
    let role = Role::End {
        layer,
        stops,
        planes: parts.planes.map(layer_of),
        count: u8::try_from(parts.beside.len()).ok()?,
    };
    let [_, below, above, side, _] = charge.each;
    let charge = charge.there.then_some([below, above, side, 0.0]);
    let entry = Entry::new([w, gap, a, 0.0, 0.0, 0.0], charge, r.asked);
    Some((role, 1, entry))
}

/// Whether two metals of the own net are in a record.
fn is_pair(r: &Record) -> bool {
    let own = |s: &&crate::content::Shape| matches!(&s.what, crate::content::What::Metal { group, .. } if group == "own" || group == "own_rest");
    r.shapes.iter().filter(own).count() > 1
}

/// Whether a wire that stops is along `x`: it goes from one side of the box to its middle there.
fn is_along_x(r: &Record, point: usize) -> bool {
    use crate::content::What;
    let own =
        |s: &&crate::content::Shape| matches!(&s.what, What::Metal { group, .. } if group == "own");
    let x = r.shapes.iter().find(own).map(|s| &s.x);
    let Some([low, high]) = extent(r, point, 0) else {
        return false;
    };
    let plain = |e: &crate::content::Edge| {
        let sum = e.place()?;
        sum.iter()
            .all(|(n, _)| n == "um")
            .then(|| sum.iter().map(|(_, k)| k).sum::<f64>())
    };
    let ends = x.and_then(|[a, b]| Some([plain(a)?, plain(b)?]));
    ends.is_some_and(|[a, b]| same(a, low) && same(b, f64::midpoint(low, high)))
}

/// The gap to the neighbours and their width: the same on both sides, or none.
fn beside(parts: &Parts) -> Option<(f64, f64)> {
    let half = 0.5 * parts.own.width();
    let one = |s: &&Solid| {
        // Its mirror image is the same.
        let [a, b] = s.across;
        let right = a > 0.0;
        let near = if right { a } else { -b };
        (right, near - half, b - a)
    };
    let mut all = parts.beside.iter().map(one);
    let Some((right, gap, width)) = all.next() else {
        return Some((f64::INFINITY, 0.0));
    };
    let fits = match all.next() {
        None => true,
        Some((other, g, w)) => right != other && same(g, gap) && same(w, width),
    };
    (fits && all.next().is_none() && gap > 0.0).then_some((gap, width))
}

/// Whether a region fills the gap on one side of a wire.
fn in_gap(z: &Solid, w: f64, gap: f64) -> bool {
    let [a, b] = z.across;
    let near = a.abs().min(b.abs());
    z.is_long() && same(near, 0.5 * w) && same(z.width(), gap)
}

/// The charges of a point.
struct Charges {
    /// To crossing wires, below, above, to one neighbour, to wires along on a second layer.
    each: [f64; 5],
    /// Whether there is a result.
    there: bool,
}

/// `None` when a group is two things at once, so that nobody can tell its parts apart.
fn charges<'a>(r: &Record, point: usize, parts: &Parts<'_, 'a>) -> Option<Charges> {
    let names = |s: Option<&Solid<'a>>| s.map(|s| s.group);
    let side: Vec<&str> = parts.beside.iter().map(|s| s.group).collect();
    let [below, above] = parts.planes.map(names);
    let (crossing, row) = (names(parts.crossing), names(parts.row));
    let of = |g: &str| r.charge.iter().find(|(n, _)| n == g)?.1.get(point).copied();
    let there = of("ground")?.is_some();
    let value = |g: Option<&str>| g.and_then(of).flatten().unwrap_or(0.0);
    let single = [below, above, crossing, row];
    for (i, g) in single.iter().enumerate() {
        let twice = g.is_some() && single.iter().take(i).any(|h| h == g);
        if twice || g.is_some_and(|g| side.contains(&g)) {
            return None;
        }
    }
    let mut sides = side.clone();
    sides.sort_unstable();
    sides.dedup();
    let sum: f64 = sides.iter().map(|g| value(Some(*g))).sum();
    let count = f64::from(u32::try_from(side.len()).ok()?);
    let each = [
        value(crossing),
        // The ground is the last plane below.
        value(below) + value(Some("ground")),
        value(above),
        if side.is_empty() { 0.0 } else { sum / count },
        value(row),
    ];
    Some(Charges { each, there })
}
