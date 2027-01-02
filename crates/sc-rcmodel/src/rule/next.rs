//! Metal on the next layer as rectangles, where it crosses, stops, or runs beside the wire: section 6 of the rule.

use std::f64::consts::PI;

use super::lack::{Lack, Marks, absent};
use super::load::Layer;
use super::metal::Rect;
use super::prepared::{Over, Prepared, State};
use super::silicon::{Mask, wire};
use super::strips::{Edge, Law, Mine, Row, Rows, Strip, Strips, TERMS, Walk, Worth};
use super::{LayerInfo, Rule, tip};
use crate::content::Metal;
use crate::steps;

/// A rectangle of metal on the next layer, drawn. Lengths are in um.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Shape {
    /// Its two sides across the wire, from the middle of the wire.
    pub across: [f64; 2],
    /// Its two sides along the wire, from the start of the piece or of the window.
    pub along: [f64; 2],
    /// Its mask.
    pub mask: Mask,
}

/// How metal acts for one of the four terms. All are parts of the reach of a crossing wire that is alone.
struct Fall {
    /// How much further out a side acts behind which the metal is much shorter along the wire than the height, and
    /// much longer.
    short: f64,
    long: f64,
    /// What is added to the heights.
    height: f64,
}

impl Fall {
    /// How much further out a side acts behind which metal is a part of short.
    fn side(&self, part: f64) -> f64 {
        self.long + (self.short - self.long) * part
    }
}

/// For the coupling to the metal, and for what it takes from the planes behind, from the other side, and from the
/// neighbours.
const FALLS: [Fall; TERMS] = [
    Fall {
        short: 0.25,
        long: 0.55,
        height: 0.3,
    },
    Fall {
        short: 0.25,
        long: 0.7,
        height: 0.6,
    },
    Fall {
        short: 0.2,
        long: 0.9,
        height: 1.1,
    },
    Fall {
        short: 0.3,
        long: 0.8,
        height: 0.95,
    },
];
/// A side acts further out by this part of the gap at most.
const CAP: f64 = 1.0 / 3.0;
/// The gap of the wires that the reach is taken for, over the height. There each one is alone.
const ALONE: f64 = 3.0;
/// The plane on the other side counts as this much further away than the metal at most.
const OTHER: f64 = 4.0;
/// Places further to the side do not count, over the distance between the two planes.
const FAR: f64 = 1.0;

/// How the next layer of a side acts on a wire.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Near {
    /// From the middle of the wire to the layer, and to the plane on the other side.
    pub(crate) height: f64,
    pub(crate) other: f64,
    /// The reach of a crossing wire that is alone, over the narrowest wire with these gaps.
    pub(crate) reach: f64,
    /// The same without neighbours. The order of the metal across the wire comes from it.
    pub(crate) order: f64,
    /// How far past a piece metal has a say.
    along: f64,
}

/// What the places across the wire are worth for one term.
#[derive(Clone, Copy, Debug)]
struct Term {
    /// Of both planes from each other.
    apart: f64,
    /// The place of the nearer plane as an angle, and what all places are worth.
    angle: f64,
    full: f64,
}

impl Term {
    fn new(near: Near, height: f64) -> Self {
        let here = near.height + height * near.reach;
        let there = (near.other + height * near.reach).min(OTHER * here);
        let apart = here + there;
        let mut out = Self {
            apart,
            angle: (0.5 * PI * here / apart).tan(),
            full: 1.0,
        };
        out.full = 2.0 * out.inside(FAR * apart);
        out
    }

    fn up_to(&self, place: f64) -> f64 {
        if place.abs() < FAR * self.apart {
            self.inside(place)
        } else {
            // All of one half.
            0.5_f64.copysign(place)
        }
    }

    fn inside(&self, x: f64) -> f64 {
        ((0.5 * PI * x / self.apart).tanh() / self.angle).atan() / self.full
    }
}

/// How the sides of metal act, for the order of the metal across the wire.
struct Sides<'a> {
    height: f64,
    order: f64,
    lengths: &'a [[f64; 2]],
}

impl Law for Sides<'_> {
    fn sides(&self, number: usize, strip: &Strip) -> [f64; 2] {
        [0, 1].map(|k| {
            let [most, part] = self.edge(number, strip, k);
            most.min(self.order * FALLS[0].side(part))
        })
    }

    fn edge(&self, number: usize, strip: &Strip, k: usize) -> [f64; 2] {
        let length = self.lengths.get(number).map_or(0.0, |l| l[k]);
        [CAP * strip.gaps[k], self.height / (self.height + length)]
    }

    /// Ends need the whole length of metal in several strips, so they are not asked for here.
    fn end(&self, _: &Strip, _: f64) -> f64 {
        0.0
    }

    /// Other pieces see another part of it.
    fn range(&self) -> [f64; 2] {
        [f64::NEG_INFINITY, f64::INFINITY]
    }

    fn up_to(&self, _: f64) -> f64 {
        0.0
    }
}

/// What metal of a length does along the wire at a gap in front of its end.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Ended {
    /// How much longer than drawn it acts, at both ends together, for each term.
    more: [f64; 4],
}

/// All that [`Ended`] depends on for one wire: the length and the gap, how much of a plate the wires above are, the
/// masks, and the side with the plane behind it.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Key {
    sizes: [u64; 3],
    ends: [Mask; 2],
    side: (bool, bool),
}

impl Key {
    /// Where to look for it first, by all of its bits.
    fn place(&self, size: usize) -> usize {
        /// 2^64 over the golden ratio.
        const SPREAD: u64 = 0x9e37_79b9_7f4a_7c15;
        let mix = |h: u64, x: u64| (h.rotate_left(23) ^ x).wrapping_mul(SPREAD);
        let [own, other] = self.ends.map(|m| m.map_or(0, |m| u64::from(m) + 1));
        let plane = u64::from(self.side.0) * 2 + u64::from(self.side.1);
        let [length, gap, above] = self.sizes;
        let mixed = mix(
            mix(mix(mix(mix(mix(0, length), gap), above), own), other),
            plane,
        );
        usize::try_from(mixed >> 40).unwrap_or(0) % size.max(1)
    }
}

/// The ends of metal that were asked for with one wire, each worked out once. They come again with the next piece of
/// the wire, for the four terms, and for the ends of the wire.
#[derive(Clone, Debug, Default)]
pub(crate) struct Known {
    /// Twice as many places as there are ends, or more. One that is taken is followed by the next one.
    table: Vec<Option<(Key, Ended, Marks)>>,
    count: usize,
}

impl Known {
    /// The most ends that are kept. Then it begins again, so the memory stays below 200 kB for a wire.
    const MOST: usize = 1024;

    pub(crate) fn clear(&mut self) {
        self.table.clear();
        self.count = 0;
    }

    fn find(&self, key: &Key) -> Option<(Ended, Marks)> {
        let size = self.table.len();
        let mut place = key.place(size);
        while let Some((known, found, marks)) = self.table.get(place)?.as_ref() {
            if known == key {
                return Some((*found, *marks));
            }
            place = (place + 1) % size;
        }
        None
    }

    fn put(&mut self, one: (Key, Ended, Marks)) {
        let size = self.table.len();
        let mut place = one.0.place(size);
        while self.table.get(place).is_some_and(Option::is_some) {
            place = (place + 1) % size;
        }
        if let Some(free) = self.table.get_mut(place) {
            *free = Some(one);
            self.count += 1;
        }
    }

    fn insert(&mut self, one: (Key, Ended, Marks)) {
        if self.count >= Self::MOST {
            self.clear();
        }
        if 2 * (self.count + 1) > self.table.len() {
            let size = (2 * self.table.len()).max(32);
            let before = std::mem::replace(&mut self.table, vec![None; size]);
            self.count = 0;
            before.into_iter().flatten().for_each(|one| self.put(one));
        }
        self.put(one);
    }
}

/// What is asked about the metal on the next layer.
pub(crate) struct Question<'a> {
    pub(crate) layer: &'a Layer,
    /// Whether it is above.
    pub(crate) up: bool,
    /// The metal of the next layer, and its smallest width and spacing.
    pub(crate) metal: &'a Metal,
    pub(crate) least: [f64; 2],
    /// What the file says about it, for the masks.
    pub(crate) info: &'a LayerInfo,
    pub(crate) above: f64,
}

impl Question<'_> {
    /// What the process makes of metal of a length with a gap in front of its end, with the masks of both.
    pub(crate) fn silicon(
        &self,
        [length, gap]: [f64; 2],
        ends: [Mask; 2],
    ) -> Result<[f64; 2], Lack> {
        // Less than the smallest metal or gap, which is a part of one, has what that has.
        let [own, other] = ends;
        let own = Rule::mask(self.info, own)?;
        let size = [length.max(self.least[0]), gap.max(self.least[1])];
        let beside = if gap.is_finite() {
            Some((size[1], Rule::mask(self.info, other)?))
        } else {
            None
        };
        let silicon = wire(&self.metal.bias, size[0], own, [beside; 2])?.width;
        let silicon = (length + silicon - size[0]).max(0.0);
        Ok([silicon, length + gap - silicon])
    }
}

impl Ended {
    /// What the process adds to the metal, and the reach that it has then, with the second layer behind it or, `deep`,
    /// the third one. Kept with the wire.
    pub(crate) fn new(
        p: &mut Prepared,
        q: &Question,
        deep: bool,
        [length, gap]: [f64; 2],
        ends: [Mask; 2],
        marks: &mut Marks,
    ) -> Result<Self, Lack> {
        let key = Key {
            sizes: [length, gap, q.above].map(f64::to_bits),
            ends,
            side: (q.up, deep),
        };
        if let Some((found, with)) = p.known.find(&key) {
            marks.extend(with);
            return Ok(found);
        }
        let mut with = Marks::default();
        let found = Self::make(p, q, deep, [length, gap], ends, &mut with)?;
        marks.extend(with);
        p.known.insert((key, found, with));
        Ok(found)
    }

    fn make(
        p: &mut Prepared,
        q: &Question,
        deep: bool,
        [length, gap]: [f64; 2],
        ends: [Mask; 2],
        marks: &mut Marks,
    ) -> Result<Self, Lack> {
        let none = absent("no patterns with crossing wires");
        let last = q.layer.reaches.get(&(q.up, deep, false));
        let last = last.ok_or(none)?.last();
        let [silicon, open] = q.silicon([length, gap], ends)?;
        let acts = p.acts(
            q.layer,
            (q.up, deep),
            [silicon, open.min(last)],
            q.above,
            marks,
        )?;
        Ok(Self {
            more: acts.map(|r| silicon + r.min(open) - length),
        })
    }
}

/// The reach of a crossing wire that is alone, over the narrowest wire in a state.
fn alone(l: &Layer, up: bool, height: f64, state: State) -> Result<f64, Lack> {
    let none = absent("no patterns with crossing wires");
    let r = l.reaches.get(&(up, false, false)).ok_or(none)?;
    let width = r.widths.first().copied().unwrap_or(0.0);
    let first = r.spacings.first().copied().unwrap_or(0.0).exp();
    let spacing = (ALONE * height).min(r.last());
    let narrow = State {
        width: r.ws.first().copied().unwrap_or(0.0),
        ..state
    };
    let reach = Over::new(r, &narrow).first(r, width, spacing.ln())?;
    Ok((reach * (spacing / first).min(1.0)).min(ALONE * height))
}

/// The same without neighbours, for the order of the metal across any wire.
pub(crate) fn order(l: &Layer, up: bool, height: f64) -> Result<f64, Lack> {
    let state = State {
        gaps: [f64::INFINITY; 2],
        ..State::default()
    };
    alone(l, up, height, state)
}

impl Near {
    /// For the wire that was prepared. `height` and `other` are the distances to the next layer and to the plane on
    /// the other side.
    pub(crate) fn new(
        p: &Prepared,
        l: &Layer,
        up: bool,
        [height, other]: [f64; 2],
    ) -> Result<Self, Lack> {
        Ok(Self {
            height,
            other,
            reach: alone(l, up, height, p.state)?,
            order: order(l, up, height)?,
            along: *l.along[usize::from(up)].get_or_init(|| along(l, up, height)),
        })
    }

    /// How far to the side places count for any of the terms. Metal that begins there for one of them can begin further
    /// out for the first one.
    fn far(self) -> f64 {
        let of = |f: &Fall| {
            let more = |a: f64, b: f64| (a * self.reach - b * self.order).max(0.0);
            let more = more(f.long, FALLS[0].long).max(more(f.short, FALLS[0].short));
            FAR * Term::new(self, f.height).apart + more
        };
        FALLS.iter().map(of).fold(0.0, f64::max)
    }

    /// How far metal can have a say: to the side, from the middle of the wire, and along it past the end of a piece.
    pub(crate) fn range(self) -> [f64; 2] {
        let out = FALLS.iter().fold(0.0, |m: f64, f| m.max(f.long));
        let out = out * self.reach.max(self.order);
        [self.far() + out / CAP, self.along]
    }
}

/// An end of metal that moves by less than this part of its height over the wire is as good as still.
const STILL: f64 = 0.1;

/// How far past the end of a piece metal on the next layer can have a say. Metal over the piece, or next to it, has an end
/// that acts further the larger the gap in front of it. From some gap on that is less than [`STILL`], and what comes after
/// it is as good as none.
fn along(l: &Layer, up: bool, height: f64) -> f64 {
    /// From one gap to the next one that is tried.
    const STEP: f64 = 0.97;
    /// So many gaps are tried, down to less than 1e-13 of the largest one. A file whose spacings are further apart has the
    /// one that is left, which is never too small.
    const MOST: u32 = 1000;
    let state = State {
        gaps: [f64::INFINITY; 2],
        ..State::default()
    };
    let mut most = 0.0_f64;
    for (_, r) in l.reaches.iter().filter(|(side, _)| side.0 == up) {
        let narrow = State {
            width: r.ws.first().copied().unwrap_or(0.0),
            ..state
        };
        let over = Over::new(r, &narrow);
        let first = r.spacings.first().copied().unwrap_or(0.0).exp();
        for width in r.widths.iter().copied() {
            let Ok(last) = over.at(r, width, r.last().ln()) else {
                continue;
            };
            let far = last.into_iter().fold(0.0, f64::max);
            let mut gap = r.last();
            for _ in 0..MOST {
                if gap <= first {
                    break;
                }
                steps::count(1);
                let next = STEP * gap;
                let Ok(here) = over.at(r, width, next.ln()) else {
                    break;
                };
                let mut moved = here.iter().zip(last).map(|(a, b)| 0.5 * (a.min(next) - b));
                if moved.any(|x| x.abs() > STILL * height) {
                    break;
                }
                gap = next;
            }
            most = most.max(0.5 * far + gap);
        }
    }
    most
}

/// The part of a plate that metal is for each of the four terms, with one plane behind it.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct Found {
    parts: [f64; 4],
    /// What stands behind it, or why it is not known. Both count only when the parts do.
    marks: Marks,
    lack: Option<Lack>,
}

impl Found {
    pub(crate) fn parts(&self, marks: &mut Marks) -> Result<[f64; 4], Lack> {
        marks.extend(self.marks);
        self.lack.map_or(Ok(self.parts), Err)
    }
}

/// What the places across a wire are worth for all terms.
struct Places {
    terms: [Term; TERMS],
    reach: f64,
}

impl Places {
    fn new(near: Near) -> Self {
        Self {
            terms: FALLS.each_ref().map(|f| Term::new(near, f.height)),
            reach: near.reach,
        }
    }

    /// What all places are worth up to one where something changes: for each term where the side is with the reach of this
    /// piece.
    fn up_to(&self, e: &Edge) -> [f64; TERMS] {
        std::array::from_fn(|t| self.terms[t].up_to(self.side(t, e)))
    }

    /// Where a side is for a term.
    fn side(&self, t: usize, e: &Edge) -> f64 {
        let side = e.most.min(self.reach * FALLS[t].side(e.part));
        e.at + e.out * side
    }

    /// The first term of [`Self::up_to`].
    fn first(&self, e: &Edge) -> f64 {
        self.terms[0].up_to(self.side(0, e))
    }

    /// Where a side is for the first term: before the places that count, among them, or after them.
    fn among(&self, e: &Edge) -> std::cmp::Ordering {
        let (x, far) = (self.side(0, e), FAR * self.terms[0].apart);
        if x <= -far {
            std::cmp::Ordering::Less
        } else if x >= far {
            std::cmp::Ordering::Greater
        } else {
            std::cmp::Ordering::Equal
        }
    }
}

/// What the places across a wire are worth for an end, which is what they are for the first term.
struct Weights<'a> {
    worth: &'a mut Worth,
    rows: &'a Rows,
    places: Places,
    /// The first place that is not before those that count, and the last one that is not after them.
    range: [usize; 2],
}

impl<'a> Weights<'a> {
    fn new(worth: &'a mut Worth, rows: &'a Rows, places: Places) -> Self {
        let mut all = rows.edges().map(|e| places.among(e));
        let first = all
            .position(std::cmp::Ordering::is_ge)
            .unwrap_or(usize::MAX);
        let mut all = rows.edges().map(|e| places.among(e));
        let last = all.rposition(std::cmp::Ordering::is_le).unwrap_or(0);
        Self {
            worth,
            rows,
            places,
            range: [first, last],
        }
    }
}

impl tip::Weigh for Weights<'_> {
    fn of(&mut self, at: [u32; 2]) -> f64 {
        let Self {
            worth,
            rows,
            places,
            ..
        } = self;
        worth.first(rows, at, |e| places.first(e))
    }

    fn counts(&self, at: [u32; 2]) -> bool {
        let [from, to] = at.map(|i| i as usize);
        let [first, last] = self.range;
        if to < first || from > last {
            return false;
        }
        // Sides act out differently far, so a place that counts can be between two that do not.
        let mut all = self.rows.edges().skip(from).take(to - from + 1);
        let side = all.next().map(|e| self.places.among(e));
        side.is_some_and(|s| s.is_eq() || all.any(|e| self.places.among(e) != s))
    }
}

/// The metal on the next layer of a side around some pieces of a wire, with its rows.
#[derive(Clone, Debug, Default)]
struct Window {
    /// The layer of the wire, its distance to the metal, and the reach for the order.
    of: Option<(usize, [f64; 2])>,
    metal: Vec<Shape>,
    rects: Vec<Rect>,
    strips: Strips,
    rows: Rows,
}

/// Memory for the law.
#[derive(Clone, Debug, Default)]
pub(crate) struct Memory {
    window: Window,
    walk: Walk,
    worth: Worth,
    /// The numbers that the worth is for. `None` when the metal is another one since.
    last: Option<[u64; 3]>,
    mine: Mine,
    ends: tip::Work,
}

impl Memory {
    /// Takes the metal around the next pieces of a wire on a layer, with its distance and the reach for the order.
    pub(crate) fn set(&mut self, layer: usize, [height, order]: [f64; 2], metal: &[Shape]) {
        let w = &mut self.window;
        let of = Some((layer, [height, order]));
        // By all bits, so that no answer depends on the questions before it.
        let bits = |m: &Shape| {
            let sides = [m.across, m.along].map(|x| x.map(f64::to_bits));
            (sides, m.mask)
        };
        if w.of == of && w.metal.iter().map(bits).eq(metal.iter().map(bits)) {
            return;
        }
        self.last = None;
        w.of = of;
        w.metal.clear();
        w.metal.extend_from_slice(metal);
        w.rects.clear();
        w.rects.extend(metal.iter().map(|m| Rect {
            across: m.across,
            along: m.along,
        }));
        w.strips.set(&w.rects);
        w.strips.measure();
        let law = Sides {
            height,
            order,
            lengths: &w.strips.lengths,
        };
        self.walk.rows(&w.strips, &law, &mut w.rows);
    }

    /// Forgets the metal, so that no piece takes that of an earlier window.
    pub(crate) fn forget(&mut self) {
        self.last = None;
        self.window.of = None;
    }

    /// Whether the metal is that around a wire on this layer.
    pub(crate) fn is_of(&self, layer: usize) -> bool {
        self.window.of.is_some_and(|of| of.0 == layer)
    }

    /// The part of a plate that the metal is for each of the four terms, at most one, with the second layer behind it and
    /// with the third one. What each rectangle has of the first term is then in the memory. `piece` is where the piece is
    /// along the wire, and `behind` tells which of the two is asked for; the other one is not worked out.
    pub(crate) fn parts(
        &mut self,
        p: &mut Prepared,
        q: &Question,
        near: Near,
        piece: [f64; 2],
        behind: [bool; 2],
    ) -> [Found; 2] {
        let mut out = [Found::default(); 2];
        let Self {
            window: Window { metal, rows, .. },
            worth,
            mine,
            last,
            ..
        } = self;
        mine.set(metal.len());
        let places = Places::new(near);
        // The next question is often for the same wire at the same gaps, and each place is worth the same then.
        let key = [near.height, near.other, near.reach].map(f64::to_bits);
        if last.replace(key) != Some(key) {
            worth.set(rows);
        }
        let acts = |row: &Row, needed: [bool; 2]| {
            let size = row.along[1] - row.along[0];
            let mask = |i: Option<u32>| i.and_then(|i| metal.get(i as usize)?.mask);
            let ends = row.ends.map(|e| e.map(mask));
            let mut acts = [[[0.0; TERMS]; 2]; 2];
            for (case, acts) in acts.iter_mut().enumerate() {
                let Found { lack, marks, .. } = &mut out[case];
                if !behind[case] || lack.is_some() {
                    continue;
                }
                for (k, act) in acts.iter_mut().enumerate().filter(|(k, _)| needed[*k]) {
                    let size = [size, row.gaps[k]];
                    match Ended::new(p, q, case == 1, size, ends[k], marks) {
                        Ok(found) => *act = found.more.map(|x| 0.5 * x),
                        Err(e) => *lack = Some(e),
                    }
                }
            }
            acts
        };
        let sums = rows.on(piece, (worth, |_, e| places.up_to(e)), mine, acts);
        for (out, sums) in out.iter_mut().zip(sums) {
            out.parts = sums.map(|x| x.clamp(0.0, 1.0));
        }
        out
    }

    /// What each rectangle has of the first term, by the weights of the two planes behind, and never less than nothing: one
    /// that is only seen between two places that change their order has no part.
    pub(crate) fn mine(&self, weights: [f64; 2], out: &mut Vec<f64>) {
        let [near, far] = &self.mine.ends;
        let all = self.mine.drawn.iter().zip(near).zip(far);
        out.clear();
        out.extend(
            all.map(|((drawn, a), b)| {
                (weights[0] * (drawn + a) + weights[1] * (drawn + b)).max(0.0)
            }),
        );
    }

    /// Counts the metal for an end of the last piece, each place by what it is worth for the first term.
    pub(crate) fn end(
        &mut self,
        near: Near,
        tip: &tip::Near,
        silicon: &mut tip::Silicon,
        out: &mut [f64],
    ) -> Result<[f64; 2], Lack> {
        let Self {
            window: Window { metal, rows, .. },
            worth,
            ends,
            ..
        } = self;
        let mut worth = Weights::new(worth, rows, Places::new(near));
        tip.charges(rows, &mut worth, (metal, silicon), (ends, out))
    }
}
