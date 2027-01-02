//! Metal of one layer as strips along a wire, and one walk across them. What depends on the metal only is in
//! [`Strips`]; how far its sides and ends act, and what a place is worth, is up to a [`Law`].

use super::metal::Rect;

/// Metal that goes on along the wire with the same sides, the same gaps beside it and the same rectangles.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Strip {
    /// Where it begins and ends along the wire.
    pub(crate) along: [f64; 2],
    /// Its sides across the wire.
    pub(crate) across: [f64; 2],
    /// To the metal beside it on both sides. Infinite without any.
    pub(crate) gaps: [f64; 2],
    /// The range in the list of owners.
    owners: [u32; 2],
}

/// How metal acts.
pub(crate) trait Law {
    /// How far each side of a strip acts past itself, by its number in the list and what it is.
    fn sides(&self, number: usize, strip: &Strip) -> [f64; 2];
    /// What a side has to be placed by for another reach: how far it can act at most, and how short the metal behind it is.
    fn edge(&self, _: usize, _: &Strip, _side: usize) -> [f64; 2] {
        [0.0; 2]
    }
    /// How far an end of a strip acts into the gap in front of it. It never falls with the gap.
    fn end(&self, strip: &Strip, gap: f64) -> f64;
    /// The places across the wire from which on nothing changes.
    fn range(&self) -> [f64; 2];
    /// What all places up to this one are worth.
    fn up_to(&self, place: f64) -> f64;
}

/// A strip that still goes on, with the range of its rectangles in the list of members.
#[derive(Clone, Copy, Debug)]
struct Open {
    from: f64,
    across: [f64; 2],
    gaps: [f64; 2],
    members: [u32; 2],
}

/// The strips of some rectangles, which are their union: how the metal is cut into rectangles has no say, and
/// neither has their order.
#[derive(Clone, Debug, Default)]
pub(crate) struct Strips {
    /// The rectangles that the strips are of.
    metal: Vec<Rect>,
    all: Vec<Strip>,
    /// From which place on across a strip which rectangle has it: the first one of the list that is there.
    owners: Vec<(f64, u32)>,
    cuts: Vec<f64>,
    /// The rectangles by where they begin and by where they end.
    begins: Vec<u32>,
    ends: Vec<u32>,
    /// Those at a place along the wire, by their left side.
    here: Vec<u32>,
    open: Vec<Open>,
    fresh: Vec<Open>,
    members: Vec<u32>,
    /// For each strip, see [`Strips::measure`].
    pub(crate) lengths: Vec<[f64; 2]>,
    /// The sides of all strips across the wire, for the lengths.
    sides: Vec<(f64, Side, u32)>,
    at: Vec<usize>,
}

/// A side of a strip. A strip that ends at a place comes before one that begins there.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Side {
    Right,
    Left,
}

pub(crate) fn number(i: usize) -> u32 {
    u32::try_from(i).unwrap_or(u32::MAX)
}

fn equal(a: [f64; 2], b: [f64; 2]) -> bool {
    a.map(f64::to_bits) == b.map(f64::to_bits)
}

fn span([a, b]: [u32; 2]) -> std::ops::Range<usize> {
    a as usize..b as usize
}

/// Adds the owners of a strip of several rectangles from side to side. What the strip acts past a side belongs to
/// the metal at that side.
fn own(metal: &[Rect], members: &[u32], across: [f64; 2], owners: &mut Vec<(f64, u32)>) {
    let sides = |i: u32| metal[i as usize].across;
    let at_side = |x: f64| {
        let there = members
            .iter()
            .filter(|i| sides(**i)[0] <= x && x <= sides(**i)[1]);
        there.copied().min()
    };
    let begin = owners.len();
    let mut add = |x: f64, owner: Option<u32>| {
        let known = owners.get(begin..).and_then(<[_]>::last).map(|o| o.1);
        if let Some(owner) = owner.filter(|o| known != Some(*o)) {
            owners.push((x, owner));
        }
    };
    add(f64::NEG_INFINITY, at_side(across[0]));
    let mut x = across[0];
    while x < across[1] {
        let there = |i: &u32| sides(*i)[0] <= x && x < sides(*i)[1];
        let Some(first) = members.iter().copied().filter(there).min() else {
            break;
        };
        add(x, Some(first));
        // It has the strip until it ends, or until one that is before it in the list begins.
        let begins = members.iter().filter(|i| **i < first);
        let begins = begins.map(|i| sides(*i)[0]).filter(|a| *a > x);
        x = begins.fold(sides(first)[1], f64::min);
    }
    add(across[1], at_side(across[1]));
}

/// A length on a grid of 1e-9 um. What is the same by its definition is the same here, however it was worked out: the
/// order of metal hangs on that, and has to be that of every other reader.
pub(crate) fn on_grid(x: f64) -> f64 {
    const STEPS: f64 = 1e9;
    (x * STEPS).round() / STEPS + 0.0
}

/// From the end of what is before to the begin of what comes after. Infinite when one is not there.
fn gap(before: Option<f64>, after: Option<f64>) -> f64 {
    before.zip(after).map_or(f64::INFINITY, |(a, b)| b - a)
}

/// Where the strips of one stretch along the wire differ from those of the stretch before it.
#[derive(Clone, Copy, Debug)]
struct Change {
    /// Where the one ends and the other begins.
    cut: f64,
    /// The strips that end or go on there, and the sides of those next to them.
    old: [usize; 2],
    beside: [Option<f64>; 2],
}

impl Strips {
    /// Makes the strips, unless they are of the same rectangles already. A caller makes sure that each has a size; one
    /// without a length is no metal.
    ///
    /// From one cut along the wire to the next only the metal near the rectangles that begin or end there
    /// changes, and only that is looked at.
    pub(crate) fn set(&mut self, metal: &[Rect]) {
        // By all bits, so that no answer depends on the questions before it.
        let same = |a: &Rect, b: &Rect| equal(a.across, b.across) && equal(a.along, b.along);
        // A place at -0 is at 0.
        let plain = |m: &Rect| Rect {
            across: m.across.map(|x| x + 0.0),
            along: m.along.map(|x| x + 0.0),
        };
        let known = self.metal.iter().zip(metal);
        if self.metal.len() == metal.len() && known.into_iter().all(|(a, b)| same(a, &plain(b))) {
            return;
        }
        self.metal.clear();
        self.metal.extend(metal.iter().map(plain));
        let all = std::mem::take(&mut self.metal);
        self.make(&all);
        self.metal = all;
    }

    fn make(&mut self, metal: &[Rect]) {
        let along = |i: u32| metal[i as usize].along;
        let across = |i: u32| metal[i as usize].across;
        for list in [
            &mut self.begins,
            &mut self.ends,
            &mut self.here,
            &mut self.members,
        ] {
            list.clear();
        }
        self.all.clear();
        self.owners.clear();
        self.open.clear();
        let is_metal = |i: &u32| along(*i)[0] < along(*i)[1] && across(*i)[0] <= across(*i)[1];
        self.begins
            .extend((0..number(metal.len())).filter(is_metal));
        self.ends.extend_from_slice(&self.begins);
        self.begins
            .sort_unstable_by(|a, b| along(*a)[0].total_cmp(&along(*b)[0]));
        self.ends
            .sort_unstable_by(|a, b| along(*a)[1].total_cmp(&along(*b)[1]));
        self.cuts.clear();
        self.cuts.extend(self.begins.iter().flat_map(|i| along(*i)));
        self.cuts.sort_unstable_by(f64::total_cmp);
        self.cuts.dedup();
        let (mut begun, mut ended) = (0, 0);
        for k in 0..self.cuts.len() {
            let cut = self.cuts[k];
            let mut changed = [f64::INFINITY, f64::NEG_INFINITY];
            // By the left side, and by the place in the list where two are equal.
            let mut place = |here: &[u32], i: u32| {
                let [a, b] = across(i);
                changed = [changed[0].min(a), changed[1].max(b)];
                here.partition_point(|o| across(*o)[0].total_cmp(&a).then(o.cmp(&i)).is_lt())
            };
            while let Some(i) = self.ends.get(ended).filter(|i| along(**i)[1] <= cut) {
                self.here.remove(place(&self.here, *i));
                ended += 1;
            }
            while let Some(i) = self.begins.get(begun).filter(|i| along(**i)[0] <= cut) {
                self.here.insert(place(&self.here, *i), *i);
                begun += 1;
            }
            // From the first strip that touches what changed to the one after the last.
            let first = self.open.partition_point(|o| o.across[1] < changed[0]);
            let after = self.open.partition_point(|o| o.across[0] <= changed[1]);
            let before = first.checked_sub(1).map(|k| self.open[k].across[1]);
            let change = Change {
                cut,
                old: [first, after],
                beside: [before, self.open.get(after).map(|o| o.across[0])],
            };
            self.join(metal, &change);
            self.replace(metal, &change);
        }
    }

    #[cfg(test)]
    pub(crate) fn all(&self) -> &[Strip] {
        &self.all
    }

    /// Works out how long the metal is along the wire just inside each side of each strip, over all strips that
    /// touch. It is what a place has that is as close to the side as one likes, so how the metal is cut into
    /// rectangles has no say.
    pub(crate) fn measure(&mut self) {
        let all = &self.all;
        self.sides.clear();
        for (i, s) in all.iter().enumerate() {
            // A strip without a width has no inside.
            if s.across[0] < s.across[1] {
                let i = number(i);
                let [a, b] = s.across;
                self.sides.extend([(a, Side::Left, i), (b, Side::Right, i)]);
            }
        }
        self.sides.sort_unstable_by(|a, b| {
            a.0.total_cmp(&b.0)
                .then_with(|| (a.1, a.2).cmp(&(b.1, b.2)))
        });
        self.lengths.clear();
        let own = |s: &Strip| [s.along[1] - s.along[0]; 2];
        self.lengths.extend(all.iter().map(own));
        let here = &mut self.here;
        here.clear();
        for at in self
            .sides
            .chunk_by(|a, b| a.0.total_cmp(&b.0).is_eq() && a.1 == b.1)
        {
            let side = at[0].1;
            // Just inside a right side all that end here are still there, and just inside a left one all that begin.
            if side == Side::Left {
                for (_, _, i) in at {
                    here.insert(place(all, here, *i), *i);
                }
            }
            self.at.clear();
            self.at
                .extend(at.iter().map(|(_, _, i)| place(all, here, *i)));
            self.at.sort_unstable();
            let along = |k: usize| all[here[k] as usize].along;
            // The metal that touches the last one, by its places in the list, and how long it is.
            let mut run = (0, 0.0);
            for k in self.at.iter().copied() {
                if k >= run.0 {
                    let touch = |k: &usize| along(*k)[0] <= along(k - 1)[1];
                    let before = (1..=k).rev().take_while(touch).count();
                    let after = (k + 1..here.len()).take_while(touch).count();
                    run = (k + after + 1, along(k + after)[1] - along(k - before)[0]);
                }
                self.lengths[here[k] as usize][usize::from(side == Side::Right)] = run.1;
            }
            if side == Side::Right {
                for (_, _, i) in at {
                    here.remove(place(all, here, *i));
                }
            }
        }
    }

    /// Joins the metal behind a cut that touches, where something changed.
    fn join(&mut self, metal: &[Rect], c: &Change) {
        let across = |i: u32| metal[i as usize].across;
        let here = &self.here;
        let [before, beyond] = c.beside;
        let from = before.map_or(0, |x| here.partition_point(|i| across(*i)[0] <= x));
        let to = beyond.map_or(here.len(), |x| here.partition_point(|i| across(*i)[0] < x));
        self.fresh.clear();
        for i in here[from..to].iter().copied() {
            let [a, b] = across(i);
            let start = number(self.members.len());
            self.members.push(i);
            match self.fresh.last_mut() {
                Some(last) if a <= last.across[1] => {
                    last.across[1] = last.across[1].max(b);
                    last.members[1] = start + 1;
                }
                _ => self.fresh.push(Open {
                    from: c.cut,
                    across: [a, b],
                    gaps: [f64::INFINITY; 2],
                    members: [start, start + 1],
                }),
            }
        }
        let mut left = before;
        for k in 0..self.fresh.len() {
            let right = self.fresh.get(k + 1).map_or(beyond, |o| Some(o.across[0]));
            let o = &mut self.fresh[k];
            o.gaps = [gap(left, Some(o.across[0])), gap(Some(o.across[1]), right)];
            left = Some(o.across[1]);
        }
    }

    /// Puts the strips behind a cut in the place of those before it. One that is the same goes on.
    fn replace(&mut self, metal: &[Rect], c: &Change) {
        let [first, after] = c.old;
        let mut at = first;
        for k in 0..self.fresh.len() {
            let f = self.fresh[k];
            while at < after && self.open[at].across[0] < f.across[0] {
                self.close(metal, self.open[at], c.cut);
                at += 1;
            }
            let Some(o) = self.open[..after].get(at) else {
                break;
            };
            let members = |o: &Open| &self.members[span(o.members)];
            if equal(o.across, f.across) && equal(o.gaps, f.gaps) && members(o) == members(&f) {
                self.fresh[k] = *o;
                at += 1;
            }
        }
        for k in at..after {
            self.close(metal, self.open[k], c.cut);
        }
        // The gap of the strips beside them can be another one now.
        let [before, beyond] = c.beside;
        let left = self.fresh.first().map_or(beyond, |o| Some(o.across[0]));
        let right = self.fresh.last().map_or(before, |o| Some(o.across[1]));
        if let Some(k) = first.checked_sub(1) {
            self.beside(metal, k, 1, gap(before, left), c.cut);
        }
        if after < self.open.len() {
            self.beside(metal, after, 0, gap(right, beyond), c.cut);
        }
        self.open.splice(first..after, self.fresh.drain(..));
    }

    /// Gives a strip that goes on another gap on one side.
    fn beside(&mut self, metal: &[Rect], k: usize, side: usize, gap: f64, cut: f64) {
        let o = self.open[k];
        if o.gaps[side].to_bits() != gap.to_bits() {
            self.close(metal, o, cut);
            self.open[k].from = cut;
            self.open[k].gaps[side] = gap;
        }
    }

    /// Keeps a strip that ends at a cut.
    fn close(&mut self, metal: &[Rect], o: Open, cut: f64) {
        let start = number(self.owners.len());
        match &self.members[span(o.members)] {
            [one] => self.owners.push((f64::NEG_INFINITY, *one)),
            several => own(metal, several, o.across, &mut self.owners),
        }
        self.all.push(Strip {
            along: [o.from, cut],
            across: o.across,
            gaps: o.gaps,
            owners: [start, number(self.owners.len())],
        });
    }
}

/// Something that happens at a place across the wire.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum What {
    Ends,
    Begins,
    /// Another rectangle has the strip from here on.
    Owner(u32),
}

/// A strip where the walk is.
#[derive(Clone, Copy, Debug, Default)]
struct Now {
    /// The part of the piece that it covers.
    covers: f64,
    /// What the places were worth up to where this was last added to the sum, and to the part of its owner.
    summed: f64,
    shared: f64,
    owner: u32,
}

#[cfg(test)]
/// Metal along the wire at one place across it, and the rectangle that has it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Piece {
    pub(crate) along: [f64; 2],
    pub(crate) owner: usize,
}

/// Metal along the wire without a gap, at one place across it.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Row {
    pub(crate) along: [f64; 2],
    /// The gaps in front of its two ends.
    pub(crate) gaps: [f64; 2],
    /// For each end the rectangle that has it, and the one in front of it.
    pub(crate) ends: [[Option<u32>; 2]; 2],
    /// The range of its strips in the list of parts.
    parts: [u32; 2],
}

/// A part of a row along the wire, and the rectangle that has it.
pub(crate) type Part = ([f64; 2], u32);

/// A change across the wire.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct Edge {
    /// Where it is drawn.
    pub(crate) at: f64,
    /// Which way a side acts further out. None where only the owner changes.
    pub(crate) out: f64,
    /// What [`Law::edge`] has for it.
    pub(crate) most: f64,
    pub(crate) part: f64,
}

/// A row with the places across the wire that it goes on between.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Listed {
    pub(crate) row: Row,
    pub(crate) places: [u32; 2],
}

/// All rows of some metal. Each is listed once for all places where it stays the same.
#[derive(Clone, Debug, Default)]
pub(crate) struct Rows {
    pub(crate) all: Vec<Listed>,
    parts: Vec<Part>,
    /// Each place where something changes, in order, with what changes there.
    places: Vec<(f64, Edge)>,
}

impl Edge {
    /// Changes are at one place for every term when these are the same.
    fn key(&self) -> [u64; 4] {
        // What cannot act further out is where it is drawn.
        let still = self.out == 0.0 || self.most <= 0.0;
        let [out, most, part] = if still {
            [0.0; 3]
        } else {
            [self.out, self.most, self.part]
        };
        [self.at, out, most, part].map(|x| on_grid(x).to_bits())
    }

    /// The order of changes at one place in the order of the metal, by what they are and not by other metal.
    fn compare(&self, o: &Self) -> std::cmp::Ordering {
        let of = |e: &Self| [e.out, e.at, e.most, e.part].map(on_grid);
        let each = of(self).into_iter().zip(of(o));
        let order = each.map(|(a, b)| a.total_cmp(&b));
        order.fold(std::cmp::Ordering::Equal, std::cmp::Ordering::then)
    }
}

impl Row {
    fn same(&self, o: &Self, parts: &[Part]) -> bool {
        let [a, b] = [self, o].map(|r| &parts[span(r.parts)]);
        let all = |(a, b): (&Part, &Part)| equal(a.0, b.0) && a.1 == b.1;
        equal(self.along, o.along)
            && equal(self.gaps, o.gaps)
            && self.ends == o.ends
            && a.len() == b.len()
            && a.iter().zip(b).all(all)
    }
}

/// The terms that a walk over rows adds up at the same time, each with what its places are worth.
pub(crate) const TERMS: usize = 4;

/// How far each end of a row acts into the gap in front of it, at most half of that, in two cases and for each term.
pub(crate) type Acts = [[[f64; TERMS]; 2]; 2];

/// A row that goes on across the wire, kept with its first strip, with the places that it began at and that it was last
/// seen at.
#[derive(Clone, Copy, Debug)]
struct Going {
    row: Row,
    since: u32,
    seen: u32,
}

/// A place that is worth no more than this does not count. All of them together are worth 1, and an answer is good to 1e-7
/// of its total. Rounding stays below it: a place at 1e4 um has its last digit at 2e-12 um, and over a few hundredths of a
/// um, the least distance between two planes, that is 1e-10 of all.
const NOTHING: f64 = 1e-9;

/// Whether one of the places between two counts for one of some terms, by what those between two are worth. It does not
/// go by the sum, as places can be worth less than nothing. Sides that act at one place by their definition have
/// nothing between them, whatever rounding makes of it.
pub(crate) fn counts<const N: usize>(
    [from, to]: [u32; 2],
    mut worth: impl FnMut([u32; 2]) -> [f64; N],
) -> bool {
    let mut some = |at: [u32; 2]| {
        // More than so many places without a count can be worth together is from one that counts.
        let least = NOTHING * f64::from(at[1] - at[0]);
        worth(at).iter().any(|x| x.abs() > least)
    };
    some([from, to]) || (from..to).any(|i| some([i, i + 1]))
}

/// What all places up to each one are worth for one piece and each term, worked out when it is asked for: most metal is
/// beside the piece and needs none. Each has the number of the piece that it is for.
#[derive(Clone, Debug, Default)]
pub(crate) struct Worth {
    known: Vec<(u32, [f64; TERMS])>,
    /// For the first term alone, where the others are not asked for.
    first: Vec<(u32, f64)>,
    piece: u32,
}

impl Worth {
    /// Begins again for another piece.
    pub(crate) fn set(&mut self, rows: &Rows) {
        self.piece = self.piece.wrapping_add(1);
        if self.piece == 0 {
            self.known.clear();
            self.first.clear();
            self.piece = 1;
        }
        if self.known.len() < rows.places.len() {
            self.known.resize(rows.places.len(), (0, [0.0; TERMS]));
            self.first.resize(rows.places.len(), (0, 0.0));
        }
    }

    /// The same as [`Self::between`] for the first term alone.
    pub(crate) fn first(
        &mut self,
        rows: &Rows,
        places: [u32; 2],
        up_to: impl Fn(&Edge) -> f64,
    ) -> f64 {
        let [a, b] = places.map(|i| {
            let i = i as usize;
            let (piece, all) = self.known[i];
            if piece == self.piece {
                return all[0];
            }
            let known = &mut self.first[i];
            if known.0 != self.piece {
                *known = (self.piece, up_to(&rows.places[i].1));
            }
            known.1
        });
        b - a
    }

    /// What all places between two are worth. `up_to` tells it up to a place, from where that is in the order and from
    /// what changes there.
    ///
    /// Two places can come to lie in another order for a term than in that of the metal. Then what is between them counts
    /// with a minus sign, which takes back what the rows on both sides have too much. So all rows together have the
    /// right sum, and where a row is parted has no say.
    pub(crate) fn between(
        &mut self,
        rows: &Rows,
        places: [u32; 2],
        up_to: impl Fn(f64, &Edge) -> [f64; TERMS],
    ) -> [f64; TERMS] {
        let [a, b] = places.map(|i| {
            let i = i as usize;
            let known = &mut self.known[i];
            if known.0 != self.piece {
                let (x, edge) = &rows.places[i];
                *known = (self.piece, up_to(*x, edge));
            }
            known.1
        });
        std::array::from_fn(|t| b[t] - a[t])
    }
}

/// What each rectangle has of the metal on the piece for the first term: as it is drawn, and for both cases what is due
/// to ends.
#[derive(Clone, Debug, Default)]
pub(crate) struct Mine {
    pub(crate) drawn: Vec<f64>,
    pub(crate) ends: [Vec<f64>; 2],
}

impl Mine {
    /// Begins again for so many rectangles.
    pub(crate) fn set(&mut self, count: usize) {
        for list in std::iter::once(&mut self.drawn).chain(&mut self.ends) {
            list.clear();
            list.resize(count, 0.0);
        }
    }
}

/// Memory for a walk.
#[derive(Clone, Debug, Default)]
pub(crate) struct Walk {
    events: Vec<(f64, What, u32)>,
    /// The strips at a place across the wire, in order along it.
    here: Vec<u32>,
    now: Vec<Now>,
    touched: Vec<u32>,
    #[cfg(test)]
    pieces: Vec<Piece>,
    old: Vec<u32>,
    going: Vec<Option<Going>>,
}

/// Where a strip is in the list of those at a place, or where it belongs: by its begin. Two can only begin at the
/// same place where both act into one gap.
fn place(all: &[Strip], here: &[u32], i: u32) -> usize {
    let begin = |i: u32| all[i as usize].along[0];
    here.partition_point(|o| begin(*o).total_cmp(&begin(i)).then(o.cmp(&i)).is_lt())
}

/// The piece of the wire, from and to.
#[derive(Clone, Copy)]
struct Span([f64; 2]);

impl Span {
    /// The part of the piece between two places along the wire.
    fn part(self, a: f64, b: f64) -> f64 {
        let [from, to] = self.0;
        (b.min(to) - a.max(from)).max(0.0) / (to - from)
    }
}

impl Rows {
    #[cfg(test)]
    /// What changes at each place, in order.
    pub(crate) fn edges(&self) -> impl DoubleEndedIterator<Item = &Edge> + ExactSizeIterator {
        self.places.iter().map(|(_, e)| e)
    }

    /// The parts of a row along the wire.
    pub(crate) fn parts(&self, row: &Row) -> &[Part] {
        &self.parts[span(row.parts)]
    }

    /// What metal covers of the piece of the wire, each place by its worth, when its ends act as `acts` says. There are
    /// two cases and several terms at once, because all but the ends and the worth is the same in them. What each
    /// rectangle has of it goes to `mine`. `acts` is told which ends are needed: one past an end of the piece adds
    /// nothing to it. Only the terms that are `used` are asked for: metal that counts for none of them is left out, and the sums
    /// of the others are not whole then.
    pub(crate) fn on(
        &self,
        piece: [f64; 2],
        (worth, up_to, used): (
            &mut Worth,
            impl Fn(f64, &Edge) -> [f64; TERMS],
            [bool; TERMS],
        ),
        mine: &mut Mine,
        mut acts: impl FnMut(&Row, [bool; 2]) -> Acts,
    ) -> [[f64; TERMS]; 2] {
        let (on, [from, to]) = (Span(piece), piece);
        let mut all = [[0.0; TERMS]; 2];
        for Listed { row, places } in &self.all {
            let ([a, b], [before, after]) = (row.along, row.gaps);
            if b + 0.5 * after <= from || a - 0.5 * before >= to {
                continue;
            }
            let needed = counts(*places, |at| {
                let mut worth = worth.between(self, at, &up_to);
                worth.iter_mut().zip(used).for_each(|(x, used)| {
                    if !used {
                        *x = 0.0;
                    }
                });
                worth
            });
            if !needed {
                continue;
            }
            let worth = worth.between(self, *places, &up_to);
            let drawn = on.part(a, b);
            // An end that is not before the other end of the piece adds nothing.
            let acts = acts(row, [a > from, b < to]);
            for (case, [low, high]) in acts.into_iter().enumerate() {
                for (t, sum) in all[case].iter_mut().enumerate() {
                    *sum += on.part(a - low[t], b + high[t]) * worth[t];
                }
                let by_end = [on.part(a - low[0], b), on.part(a, b + high[0])];
                for ([owner, _], x) in row.ends.iter().zip(by_end) {
                    if let Some(p) = owner.and_then(|o| mine.ends[case].get_mut(o as usize)) {
                        *p += (x - drawn) * worth[0];
                    }
                }
            }
            for ([a, b], owner) in self.parts(row) {
                if let Some(p) = mine.drawn.get_mut(*owner as usize) {
                    *p += on.part(*a, *b) * worth[0];
                }
            }
        }
        all
    }
}

/// Where the row begins that the strip at a place in the list is of.
fn first(all: &[Strip], here: &[u32], k: usize) -> usize {
    let along = |k: usize| all[here[k] as usize].along;
    let touch = |k: &usize| along(*k)[0] <= along(k - 1)[1];
    k - (1..=k).rev().take_while(touch).count()
}

/// Where the row after that of the strip at a place begins, or the end of the list.
fn after(all: &[Strip], here: &[u32], k: usize) -> usize {
    let along = |k: usize| all[here[k] as usize].along;
    (k + 1..here.len())
        .find(|k| along(*k)[0] > along(k - 1)[1])
        .unwrap_or(here.len())
}

/// Lists the first strips of the row at a place in the list, of the one before it and the one after it. With
/// `between`, there is no strip of its own at the place, and it is the rows on both sides of it.
fn near(all: &[Strip], here: &[u32], k: usize, between: bool, out: &mut Vec<u32>) {
    let mut add = |k: usize| out.extend(here.get(k));
    let before = |k: usize| k.checked_sub(1).map(|k| first(all, here, k));
    if between {
        if let Some(k) = before(k) {
            add(k);
        }
        if k < here.len() {
            add(first(all, here, k));
        }
        return;
    }
    let own = first(all, here, k);
    add(own);
    if let Some(k) = before(own) {
        add(k);
    }
    add(after(all, here, k));
}

/// The row whose first strip is at a place in the list.
fn row(all: &[Strip], here: &[u32], now: &[Now], k: usize, parts: &mut Vec<Part>) -> Row {
    let along = |k: usize| all[here[k] as usize].along;
    let owner = |k: usize| here.get(k).map(|i| now[*i as usize].owner);
    let end = after(all, here, k);
    let [a, b] = [along(k)[0], along(end - 1)[1]];
    let before = k.checked_sub(1);
    let start = number(parts.len());
    parts.extend(here[k..end].iter().map(|i| {
        let i = *i as usize;
        (all[i].along, now[i].owner)
    }));
    Row {
        parts: [start, number(parts.len())],
        along: [a, b],
        gaps: [
            before.map_or(f64::INFINITY, |k| a - along(k)[1]),
            here.get(end).map_or(f64::INFINITY, |_| along(end)[0] - b),
        ],
        ends: [
            [owner(k), before.and_then(owner)],
            [owner(end - 1), owner(end)],
        ],
    }
}

/// The part of a piece that a strip covers with its two ends. `beside` are the strips in line with it.
fn covers(law: &impl Law, s: &Strip, beside: [Option<&Strip>; 2], length: f64) -> f64 {
    let [a, b] = s.along;
    let most = law.end(s, f64::INFINITY);
    if b + most <= 0.0 || a - most >= length {
        return 0.0;
    }
    let end = |gap: Option<f64>| match gap {
        Some(gap) if gap <= 0.0 => 0.0,
        gap => law.end(s, gap.unwrap_or(f64::INFINITY)),
    };
    let low = a - end(beside[0].map(|o| a - o.along[1]));
    let high = b + end(beside[1].map(|o| o.along[0] - b));
    (high.clamp(0.0, length) - low.clamp(0.0, length)).max(0.0) / length
}

impl Walk {
    /// Lists what happens across the wire, in order.
    fn begin(&mut self, strips: &Strips, law: &impl Law) {
        let Self { events, now, .. } = self;
        let all = &strips.all;
        events.clear();
        now.clear();
        let [low, high] = law.range();
        for (i, s) in all.iter().enumerate() {
            let of = &strips.owners[span(s.owners)];
            let [left, right] = law.sides(i, s);
            let [a, b] = [
                (s.across[0] - left).max(low),
                (s.across[1] + right).min(high),
            ];
            // The one that has the strip where it comes into the range.
            let owner = of.iter().rev().find(|o| o.0 <= a).map_or(0, |o| o.1);
            now.push(Now {
                owner,
                ..Now::default()
            });
            if a >= b {
                continue;
            }
            let i = number(i);
            events.extend([(a, What::Begins, i), (b, What::Ends, i)]);
            let inside = of.iter().skip(1).filter(|o| a < o.0 && o.0 < b);
            events.extend(inside.map(|(x, o)| (*x, What::Owner(*o), i)));
        }
        events.sort_unstable_by(|a, b| {
            a.0.total_cmp(&b.0)
                .then_with(|| (a.1, a.2).cmp(&(b.1, b.2)))
        });
    }

    /// Goes once across the wire and lists all rows. A row is all metal along the wire that touches.
    ///
    /// It stays the same from one place to the next until a strip of it or beside it begins or ends.
    pub(crate) fn rows(&mut self, strips: &Strips, law: &impl Law, out: &mut Rows) {
        self.begin(strips, law);
        let all = &strips.all;
        out.all.clear();
        out.parts.clear();
        out.places.clear();
        self.here.clear();
        self.going.clear();
        self.going.resize(all.len(), None);
        let mut events = std::mem::take(&mut self.events);
        let spot = |e: &(f64, What, u32)| on_grid(e.0);
        events.sort_unstable_by(|a, b| {
            let by = spot(a).total_cmp(&spot(b));
            by.then_with(|| (a.1, a.2).cmp(&(b.1, b.2)))
        });
        let edge = |(x, what, i): &(f64, What, u32)| {
            let (i, s) = (*i as usize, &all[*i as usize]);
            let side = |k: usize, out: f64| {
                let [most, part] = law.edge(i, s, k);
                let at = s.across[k];
                Edge {
                    at,
                    out,
                    most,
                    part,
                }
            };
            match what {
                What::Begins => side(0, -1.0),
                What::Ends => side(1, 1.0),
                What::Owner(_) => Edge {
                    at: *x,
                    ..Edge::default()
                },
            }
        };
        // Sides of other sizes can come to one place in this order. They are apart for another reach.
        for at in events.chunk_by_mut(|a, b| spot(a).total_cmp(&spot(b)).is_eq()) {
            let first = edge(&at[0]).key();
            if at.iter().any(|e| edge(e).key() != first) {
                at.sort_by(|a, b| edge(a).compare(&edge(b)));
            }
        }
        let same = |a: &(f64, What, u32), b: &(f64, What, u32)| {
            spot(a).total_cmp(&spot(b)).is_eq() && edge(a).key() == edge(b).key()
        };
        for (now, at) in events.chunk_by(same).enumerate() {
            out.places.push((at[0].0, edge(&at[0])));
            self.old.clear();
            for (_, what, i) in at {
                let k = place(all, &self.here, *i);
                near(all, &self.here, k, *what == What::Begins, &mut self.old);
            }
            for (_, what, i) in at {
                let k = place(all, &self.here, *i);
                match what {
                    What::Begins => self.here.insert(k, *i),
                    What::Ends => {
                        self.here.remove(k);
                    }
                    What::Owner(next) => self.now[*i as usize].owner = *next,
                }
            }
            self.renew(all, at, number(now), out);
        }
        self.events = events;
    }

    /// Looks at all rows again that can have changed at a place, and lists those that end.
    fn renew(&mut self, all: &[Strip], at: &[(f64, What, u32)], now: u32, out: &mut Rows) {
        let (here, touched, going) = (&self.here, &mut self.touched, &mut self.going);
        touched.clear();
        for (_, what, i) in at {
            let k = place(all, here, *i);
            near(all, here, k, *what == What::Ends, touched);
        }
        // Each one that is still there is looked at again, also when it has not changed.
        for i in self.old.iter().copied() {
            let k = place(all, here, i);
            if here.get(k) == Some(&i) {
                touched.push(here[first(all, here, k)]);
            }
        }
        touched.sort_unstable();
        touched.dedup();
        let list = |g: &Going| Listed {
            row: g.row,
            places: [g.since, now],
        };
        for i in touched.iter().copied() {
            let before = out.parts.len();
            let row = row(all, here, &self.now, place(all, here, i), &mut out.parts);
            let known = &mut going[i as usize];
            if let Some(g) = known {
                if g.row.same(&row, &out.parts) {
                    g.seen = now;
                    out.parts.truncate(before);
                    continue;
                }
                out.all.push(list(g));
            }
            *known = Some(Going {
                row,
                since: now,
                seen: now,
            });
        }
        self.old.sort_unstable();
        self.old.dedup();
        for i in self.old.iter().copied() {
            let known = &mut going[i as usize];
            if let Some(g) = known.as_ref().filter(|g| g.seen != now) {
                out.all.push(list(g));
                *known = None;
            }
        }
    }

    #[cfg(test)]
    /// Calls `each` for every place across the wire with its two sides, its worth, and the metal along the wire
    /// there, in order and before its ends act. Metal that touches can come in several pieces.
    pub(crate) fn places(
        &mut self,
        strips: &Strips,
        law: &impl Law,
        mut each: impl FnMut([f64; 2], f64, &[Piece]),
    ) {
        self.begin(strips, law);
        let all = &strips.all;
        self.here.clear();
        let mut last = None;
        for at in self.events.chunk_by(|a, b| a.0.total_cmp(&b.0).is_eq()) {
            let (x, worth) = (at[0].0, law.up_to(at[0].0));
            if let Some((from, before)) = last {
                self.pieces.clear();
                self.pieces.extend(self.here.iter().map(|i| Piece {
                    along: all[*i as usize].along,
                    owner: self.now[*i as usize].owner as usize,
                }));
                if !self.pieces.is_empty() {
                    each([from, x], worth - before, &self.pieces);
                }
            }
            for (_, what, i) in at {
                let k = place(all, &self.here, *i);
                match what {
                    What::Begins => self.here.insert(k, *i),
                    What::Ends => {
                        self.here.remove(k);
                    }
                    What::Owner(next) => self.now[*i as usize].owner = *next,
                }
            }
            last = Some((x, worth));
        }
    }

    /// What the metal covers of a piece of this length, each place by its worth, and how much of that each
    /// rectangle has, which is added to `parts`.
    ///
    /// A strip covers the same part of the piece from one place to the next until a neighbour in line with it
    /// begins or ends. So each of them is worked out where that happens, and not at each place.
    pub(crate) fn covered(
        &mut self,
        strips: &Strips,
        law: &impl Law,
        length: f64,
        parts: &mut [f64],
    ) -> f64 {
        self.begin(strips, law);
        let Self {
            events,
            here,
            now,
            touched,
            ..
        } = self;
        let all = &strips.all;
        here.clear();
        let mut sum = 0.0;
        for at in events.chunk_by(|a, b| a.0.total_cmp(&b.0).is_eq()) {
            let worth = law.up_to(at[0].0);
            touched.clear();
            for (_, what, i) in at {
                let k = place(all, here, *i);
                let n = &mut now[*i as usize];
                match what {
                    What::Begins => {
                        here.insert(k, *i);
                        (n.summed, n.shared) = (worth, worth);
                        touched.extend(here.iter().take(k + 2).skip(k.saturating_sub(1)));
                    }
                    What::Ends => {
                        sum += n.covers * (worth - n.summed);
                        parts[n.owner as usize] += n.covers * (worth - n.shared);
                        n.covers = 0.0;
                        here.remove(k);
                        touched.extend(here.iter().take(k + 1).skip(k.saturating_sub(1)));
                    }
                    What::Owner(next) => {
                        parts[n.owner as usize] += n.covers * (worth - n.shared);
                        (n.shared, n.owner) = (worth, *next);
                    }
                }
            }
            touched.sort_unstable();
            touched.dedup();
            for i in touched.iter().copied() {
                let k = place(all, here, i);
                if here.get(k) != Some(&i) {
                    // It ended here as well.
                    continue;
                }
                let strip = |k: usize| here.get(k).map(|o| &all[*o as usize]);
                let beside = [k.checked_sub(1).and_then(strip), strip(k + 1)];
                let covers = covers(law, &all[i as usize], beside, length);
                let n = &mut now[i as usize];
                if covers.to_bits() != n.covers.to_bits() {
                    sum += n.covers * (worth - n.summed);
                    parts[n.owner as usize] += n.covers * (worth - n.shared);
                    (n.covers, n.summed, n.shared) = (covers, worth, worth);
                }
            }
        }
        sum
    }
}
