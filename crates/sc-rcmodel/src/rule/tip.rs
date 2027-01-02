//! Crossing wires by their places, and the end of a wire near them: sections 6 and 7 of the rule.

use std::collections::BTreeMap;

use super::curve::Curve;
use super::lack::{Lack, Marks, absent, unsolved};
use super::load::{Layer, NO_TIPS, Reaches};
use super::next::Shape;
use super::prepared::{Over, Prepared, State};
use super::silicon::Mask;
use super::sort::{Plane, Tip};
use super::strips::{Listed, Part, Rows as Metal};

/// Past the end nothing is added from this many `c` of a lone crossing wire on.
pub(crate) const PAST: f64 = 3.0;
/// So many of them to both sides of an end it reaches metal. A row is cut there: what lies further away does not count.
pub(crate) const ENDLESS: f64 = 20.0;
/// Further inside than the last solved place the charge falls to nothing over this many of them.
pub(crate) const FADE: f64 = 4.0;
/// A wire of a pattern further from the end than this many of them gives no value.
pub(crate) const FAR: f64 = 4.5;

/// A crossing wire in silicon.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Placed {
    /// Its two sides along the wire.
    pub(crate) at: [f64; 2],
    /// How much of the width of the wire it covers.
    pub(crate) part: f64,
    /// To the next ones.
    pub(crate) gaps: [f64; 2],
    /// Its place in the question.
    pub(crate) index: usize,
}

impl Placed {
    fn width(&self) -> f64 {
        self.at[1] - self.at[0]
    }

    fn middle(&self) -> f64 {
        f64::midpoint(self.at[0], self.at[1])
    }
}

/// Puts the gaps between wires that are in order.
pub(crate) fn gaps(all: &mut [Placed]) {
    for i in 1..all.len() {
        let gap = all[i].at[0] - all[i - 1].at[1];
        all[i].gaps[0] = gap;
        all[i - 1].gaps[1] = gap;
    }
}

/// For each of some wires and each of the four terms, the length of a piece that it takes: its own, and half of what
/// it acts wider at the gap on each side.
pub(crate) fn taken(
    p: &mut Prepared,
    l: &Layer,
    side: (bool, bool),
    placed: &[Placed],
    (length, above): (f64, f64),
    marks: &mut Marks,
) -> Result<Vec<[f64; 4]>, Lack> {
    let none = absent("no patterns with crossing wires");
    let last = l.reaches.get(&(side.0, side.1, false)).ok_or(none)?.last();
    let mut out = Vec::with_capacity(placed.len());
    for w in placed {
        let mut each = [[0.0; 4]; 2];
        for (each, gap) in each.iter_mut().zip(w.gaps) {
            let here = [w.width(), gap.min(last)];
            let wider = p.acts(l, side, here, above, marks)?;
            *each = wider.map(|r| 0.5 * r.min(gap));
        }
        let [low, high] = each;
        out.push(std::array::from_fn(|t| {
            let (a, b) = (w.at[0] - low[t], w.at[1] + high[t]);
            w.part * (b.min(length) - a.max(0.0)).max(0.0)
        }));
    }
    Ok(out)
}

/// What an end adds near one crossing wire: to it, to the planes below and above, and to all crossing wires of its
/// pattern together.
type Adds = [f64; 4];

/// The solved ends near rows of one spacing.
#[derive(Debug)]
struct Rows {
    spacing: f64,
    /// `c` at this spacing.
    half: f64,
    /// By the place of a wire past the end, over `c`.
    points: Vec<(f64, Adds)>,
    /// Further inside than the first place the charge falls to nothing over this.
    fade: f64,
    /// What all places up to each one are worth.
    sums: Vec<Adds>,
}

/// What the places between two with a line between them are worth, up to a part of the way.
fn step(before: &(f64, Adds), after: &(f64, Adds), far: f64) -> Adds {
    std::array::from_fn(|k| {
        let (a, b) = (before.1[k], after.1[k]);
        (after.0 - before.0) * far * (a + 0.5 * far * (b - a))
    })
}

fn add(sum: &mut Adds, more: Adds) {
    for (sum, x) in sum.iter_mut().zip(more) {
        *sum += x;
    }
}

impl Rows {
    /// Ends the places where nothing is added any more, and sums them up.
    fn finish(&mut self, half: f64, lone: f64) {
        self.half = half;
        self.fade = FADE * lone / half;
        let end = PAST * lone / half;
        self.points.retain(|p| p.0 < end);
        let Some(first) = self.points.first() else {
            return;
        };
        let mut sum = first.1.map(|v| 0.5 * v * self.fade);
        self.points.push((end, [0.0; 4]));
        self.sums.push(sum);
        for w in self.points.windows(2) {
            // Two solved places can be the same.
            if w[1].0 > w[0].0 {
                add(&mut sum, step(&w[0], &w[1], 1.0));
            }
            self.sums.push(sum);
        }
    }

    /// The last solved place that is not past this one.
    fn before(&self, x: f64) -> Option<usize> {
        self.points.partition_point(|p| p.0 <= x).checked_sub(1)
    }

    /// What all places up to one are worth: what is added there, a line between the solved places, summed up. Places
    /// are past the end, over `c`.
    fn sum(&self, x: f64) -> Adds {
        let Some(i) = self.before(x) else {
            let Some(first) = self.points.first() else {
                return [0.0; 4];
            };
            let left = (1.0 - (first.0 - x) / self.fade).max(0.0);
            return first.1.map(|v| 0.5 * v * self.fade * left * left);
        };
        let mut sum = self.sums[i];
        if let Some(after) = self.points.get(i + 1) {
            let before = &self.points[i];
            let far = (x - before.0) / (after.0 - before.0);
            add(&mut sum, step(before, after, far));
        }
        sum
    }

    /// What is added at one place.
    fn line(&self, x: f64) -> Adds {
        let Some(i) = self.before(x) else {
            let Some(first) = self.points.first() else {
                return [0.0; 4];
            };
            let left = (1.0 - (first.0 - x) / self.fade).max(0.0);
            return first.1.map(|v| v * left);
        };
        let Some(after) = self.points.get(i + 1) else {
            return [0.0; 4];
        };
        let before = &self.points[i];
        let t = (x - before.0) / (after.0 - before.0);
        std::array::from_fn(|k| before.1[k] + t * (after.1[k] - before.1[k]))
    }
}

/// What is the same for all wires of a size with the same gap beside them.
#[derive(Clone, Copy, Debug)]
struct Size {
    /// In silicon, the gap as one of the solved ones or between two.
    width: f64,
    gap: f64,
    /// The closer one of the two solved spacings, and how far it is to the other one.
    low: usize,
    way: f64,
    /// How much wider than a narrowest one it is, on each side.
    out: f64,
    /// `c` of a narrowest one, and its own over that.
    own: f64,
    more: f64,
}

/// Where a wire lies between the solved ones.
struct Spot<'a> {
    rows: [&'a Rows; 2],
    /// How far from the first of them to the second one.
    way: f64,
    /// Where the middle of a narrowest wire can be in it, over `c`.
    range: [f64; 2],
    /// Its `c` over that of a narrowest one.
    more: f64,
}

impl Spot<'_> {
    /// What is added there: the mean over its range. `part` is the stretch of the width that is asked for, 0 to 1 for
    /// all.
    fn adds(&self, part: [f64; 2]) -> Adds {
        /// Less than this is no range, over `c`.
        const NONE: f64 = 1e-9;
        let [low, high] = self.range;
        let of = |rows: &Rows| -> Adds {
            if high - low <= NONE {
                let here = rows.line(f64::midpoint(low, high));
                return here.map(|v| v * (part[1] - part[0]));
            }
            let before = rows.sum(low + part[0] * (high - low));
            let all = rows.sum(low + part[1] * (high - low));
            std::array::from_fn(|k| (all[k] - before[k]) / (high - low))
        };
        let [near, far] = self.rows;
        let mut sum = if self.way <= 0.0 {
            of(near)
        } else {
            let (near, far) = (of(near), of(far));
            std::array::from_fn(|k| near[k] + self.way * (far[k] - near[k]))
        };
        sum[0] *= self.more;
        sum
    }
}

/// The ends of a wire near crossing wires on one side.
#[derive(Debug)]
pub(crate) struct Tips {
    /// The reach of crossing wires over a lone narrowest wire.
    over: Over,
    /// The width of the crossing wires that were solved.
    width: f64,
    /// `c` of a lone crossing wire.
    lone: f64,
    /// How far back from the end a crossing wire has a say, and how far past it. That is over the gap of the wire too: with
    /// one between two spacings its place is over its own `c`, and the points of the closer spacing go on further.
    inside: f64,
    past: f64,
    /// By spacing.
    rows: Vec<Rows>,
}

/// Ends by target.
#[derive(Debug)]
pub(crate) struct Targets {
    /// The two widths.
    pub(crate) widths: [f64; 2],
    /// For each: to a neighbour, below, and above, over one over the gap.
    pub(crate) curves: [[Curve; 3]; 2],
    pub(crate) least_gap: [f64; 2],
}

impl Targets {
    /// To each of two neighbours at the same gap, below, and above.
    pub(crate) fn at(&self, width: f64, gap: f64) -> Result<[f64; 3], Lack> {
        const HOLE: Lack = unsolved("points without a result");
        let of = |i: usize| -> Option<[f64; 3]> {
            let x = 1.0 / gap.max(self.least_gap[i]);
            let [side, below, above] = &self.curves[i];
            let side = if gap.is_finite() { side.at(x)? } else { 0.0 };
            Some([side, below.at(x)?, above.at(x)?])
        };
        let [a, b] = [of(0).ok_or(HOLE)?, of(1).ok_or(HOLE)?];
        let t = (width - self.widths[0]) / (self.widths[1] - self.widths[0]);
        Ok(std::array::from_fn(|k| a[k] + t * (b[k] - a[k])))
    }

    /// The same for an end without neighbours: below and above.
    pub(crate) fn alone(&self, width: f64) -> Result<[f64; 2], Lack> {
        let [_, below, above] = self.at(width, f64::INFINITY)?;
        Ok([below, above])
    }

    /// The charge of an end of this width over that of a narrow one, without neighbours.
    pub(crate) fn more(&self, width: f64, narrow: f64) -> Result<f64, Lack> {
        let all = |width: f64| self.alone(width).map(|[a, b]| a + b);
        let (here, narrow) = (all(width)?, all(narrow)?);
        Ok(if narrow > 0.0 {
            here.max(0.0) / narrow
        } else {
            1.0
        })
    }

    /// To the left, to the right, below, and above, with the part of its charge that each neighbour has in the piece.
    pub(crate) fn around(
        &self,
        width: f64,
        gaps: [f64; 2],
        left: [f64; 2],
    ) -> Result<[f64; 4], Lack> {
        let alone = self.alone(width)?;
        let side = |k: usize| -> Result<[f64; 3], Lack> {
            let [n, below, above] = self.at(width, gaps[k])?;
            let of = |plane: f64, alone: f64| alone + left[k] * (plane - alone);
            Ok([left[k] * n, of(below, alone[0]), of(above, alone[1])])
        };
        let (a, b) = (side(0)?, side(1)?);
        // What one neighbour leaves to the planes, the other one takes its part of.
        let both = |k: usize| {
            if a[k] > 0.0 && b[k] > 0.0 {
                (a[k] * b[k]).sqrt()
            } else {
                f64::midpoint(a[k], b[k])
            }
        };
        let (below, above) = (both(1), both(2));
        let total = |v: &[f64; 3]| 2.0 * v[0] + v[1] + v[2];
        let all = a[0] + b[0];
        let each = if all.abs() > 0.0 {
            (f64::midpoint(total(&a), total(&b)) - below - above) / all
        } else {
            0.0
        };
        Ok([each * a[0], each * b[0], below, above])
    }
}

impl Reaches {
    /// The largest spacing that was solved.
    pub(crate) fn last(&self) -> f64 {
        self.spacings.last().copied().unwrap_or(0.0).exp()
    }
}

/// Half the length of a long lone narrowest wire on which a crossing wire acts.
fn half(over: &Over, r: &Reaches, width: f64, gap: f64) -> Result<f64, Lack> {
    let first = r.spacings.first().copied().unwrap_or(0.0).exp();
    let s = gap.min(r.last());
    let reach = over.first(r, width, s.ln())?;
    Ok(f64::midpoint(
        width,
        (reach * (s / first).min(1.0)).min(gap),
    ))
}

/// The same for a wire of this width, from the reaches alone.
pub(crate) fn alone(r: &Reaches, wire: f64, [width, gap]: [f64; 2]) -> Result<f64, Lack> {
    let state = State {
        width: wire,
        gaps: [f64::INFINITY; 2],
        ..State::default()
    };
    half(&Over::new(r, &state), r, width, gap)
}

/// What the rule has for a pattern without its end: to each wire, and to the planes below and above.
fn run(
    p: &mut Prepared,
    l: &Layer,
    t: &Tip,
    placed: &[Placed],
) -> Result<(Vec<f64>, [f64; 2]), Lack> {
    let (here, there) = (usize::from(t.up), usize::from(!t.up));
    let mut marks = Marks::default();
    let each = taken(p, l, (t.up, false), placed, (t.length, 1.0), &mut marks)?;
    let sum = |k: usize| each.iter().map(|e| e[k]).sum::<f64>();
    let f: [f64; 4] = std::array::from_fn(|k| (sum(k) / t.length).min(1.0));
    let pair = |plane: Plane| {
        let mut planes = t.planes;
        planes[here] = plane;
        planes
    };
    // The placed are those that these planes never have in a question for this wire.
    let near = p.between(l, pair(Some(t.next)))?.each;
    let far = p.between(l, t.planes)?.each;
    let all = sum(0);
    let share = |e: &[f64; 4]| if all > 0.0 { e[0] / all } else { 0.0 };
    let wires = each
        .iter()
        .map(|e| t.length * f[0] * near[2 + here] * share(e));
    let mut planes = [0.0; 2];
    planes[here] = t.length * (1.0 - f[1]) * far[2 + here];
    planes[there] = t.length * (f[2] * near[2 + there] + (1.0 - f[2]) * far[2 + there]);
    Ok((wires.collect(), planes))
}

/// The largest `c` of a wire that reads the points of each spacing: one with a gap up to the spacings beside it.
fn largest(rows: &[Rows], half: impl Fn(f64) -> Result<f64, Lack>) -> Result<Vec<f64>, Lack> {
    /// `c` is a smooth curve between two spacings, and is looked at in so many places.
    const PLACES: u32 = 64;
    /// What it can have more between two of them.
    const MORE: f64 = 1.001;
    let mut out: Vec<f64> = rows.iter().map(|r| r.half).collect();
    for (i, w) in rows.windows(2).enumerate() {
        let way = (w[1].spacing / w[0].spacing).ln() / f64::from(PLACES);
        for k in 1..PLACES {
            let here = MORE * half(w[0].spacing * (f64::from(k) * way).exp())?;
            out[i] = out[i].max(here);
            out[i + 1] = out[i + 1].max(here);
        }
        out[i] = out[i].max(w[1].half);
        out[i + 1] = out[i + 1].max(w[0].half);
    }
    Ok(out)
}

impl Tips {
    /// From the patterns of one side of a layer.
    pub(crate) fn new(
        l: &Layer,
        targets: &Targets,
        layer: usize,
        all: &[&Tip],
    ) -> Result<Self, Lack> {
        let first = all.first().ok_or(NO_TIPS)?;
        let reaches = l.reaches.get(&(first.up, false, false)).ok_or(NO_TIPS)?;
        let width = targets.widths[0];
        let state = State {
            width,
            gaps: [f64::INFINITY; 2],
            ..State::default()
        };
        let mut p = Prepared::default();
        p.set(layer, state, Marks::default());
        let over = Over::new(reaches, &state);
        let [below, above] = targets.alone(width)?;
        let narrow = |t: &&Tip| {
            t.wires
                .iter()
                .map(|w| w.0[1] - w.0[0])
                .fold(f64::INFINITY, f64::min)
        };
        let cross = all.iter().map(narrow).fold(f64::INFINITY, f64::min);
        let lone = half(&over, reaches, cross, f64::INFINITY)?;
        let mut rows: BTreeMap<u64, Rows> = BTreeMap::new();
        for t in all {
            let hole = unsolved(if t.up {
                "an end near wires that cross above has no result"
            } else {
                "an end near wires that cross below has no result"
            });
            let (charges, planes) = t.charge.as_ref().ok_or(hole)?;
            let one = |(at, index): &([f64; 2], usize)| Placed {
                at: *at,
                part: 1.0,
                gaps: [f64::INFINITY; 2],
                index: *index,
            };
            let mut placed: Vec<Placed> = t.wires.iter().map(one).collect();
            gaps(&mut placed);
            let (wires, far) = run(&mut p, l, t, &placed)?;
            let mut adds = charges.clone();
            let mut count = vec![0_usize; charges.len()];
            for (w, run) in placed.iter().zip(wires) {
                adds[w.index] -= run;
                count[w.index] += 1;
            }
            let all: f64 = adds.iter().sum();
            let change = [planes[0] - far[0] - below, planes[1] - far[1] - above];
            for w in placed.iter().filter(|w| count[w.index] == 1) {
                let place = w.middle() - t.length;
                if place.abs() > FAR * lone {
                    continue;
                }
                let spacing = w.gaps[0].min(w.gaps[1]).min(reaches.last());
                let own = half(&over, reaches, w.width(), spacing)?;
                let x = place / own;
                let row = rows.entry((spacing * 1e6).round().to_bits());
                let row = row.or_insert_with(|| Rows {
                    spacing,
                    half: 0.0,
                    points: Vec::new(),
                    fade: 0.0,
                    sums: Vec::new(),
                });
                let adds = [adds[w.index], change[0], change[1], all];
                row.points.push((x, adds));
            }
        }
        let mut rows: Vec<Rows> = rows.into_values().collect();
        if rows.is_empty() {
            return Err(NO_TIPS);
        }
        rows.sort_by(|a, b| a.spacing.total_cmp(&b.spacing));
        for r in &mut rows {
            r.points.sort_by(|a, b| a.0.total_cmp(&b.0));
            r.finish(half(&over, reaches, cross, r.spacing)?, lone);
        }
        let most = largest(&rows, |gap| half(&over, reaches, cross, gap))?;
        let each = rows.iter().zip(most);
        let (inside, past) = each.fold((0.0_f64, 0.0_f64), |(inside, past), (r, most)| {
            let [first, last] = [r.points.first(), r.points.last()].map(|p| p.map_or(0.0, |p| p.0));
            (inside.max((r.fade - first) * most), past.max(last * most))
        });
        Ok(Self {
            over,
            width: cross,
            lone,
            inside,
            past,
            rows,
        })
    }

    /// How far back from an end, into its piece, and how far past it rows of metal have a say.
    pub(crate) fn rows(&self) -> [f64; 2] {
        [self.inside, self.past]
    }

    /// Half the length on which one narrowest crossing wire acts that has nothing beside it.
    pub(crate) fn single(&self) -> f64 {
        self.lone
    }

    /// How far to both sides of an end metal is needed.
    pub(crate) fn reach(&self) -> f64 {
        self.inside.max(ENDLESS * self.lone)
    }

    /// The solved spacing for a gap, or the one between two.
    fn solved(&self, gap: f64) -> f64 {
        match (self.rows.first(), self.rows.last()) {
            (Some(first), Some(last)) => gap.clamp(first.spacing, last.spacing),
            _ => gap,
        }
    }

    /// Where a wire of a width with a gap beside it, in silicon, lies between the solved ones, wherever it is. `None` without
    /// any, which no side with patterns has.
    fn size(&self, r: &Reaches, [width, gap]: [f64; 2]) -> Result<Option<Size>, Lack> {
        let Some(first) = self.rows.first() else {
            return Ok(None);
        };
        let gap = self.solved(gap);
        let own = half(&self.over, r, self.width, gap)?;
        let after = self.rows.partition_point(|r| r.spacing <= gap);
        let low = after.clamp(1, (self.rows.len() - 1).max(1)) - 1;
        let near = self.rows.get(low).unwrap_or(first);
        let far = self.rows.get(low + 1).unwrap_or(near);
        Ok(Some(Size {
            width,
            gap,
            low,
            way: if far.spacing > near.spacing {
                (gap / near.spacing).ln() / (far.spacing / near.spacing).ln()
            } else {
                0.0
            },
            out: 0.5 * (width - self.width).max(0.0),
            own,
            more: half(&self.over, r, width, gap)? / own,
        }))
    }

    /// The same with its middle at a place past the end.
    fn spot(&self, size: &Size, place: f64) -> Option<Spot<'_>> {
        let near = self.rows.get(size.low)?;
        let far = self.rows.get(size.low + 1).unwrap_or(near);
        Some(Spot {
            rows: [near, far],
            way: size.way,
            range: [place - size.out, place + size.out].map(|x| x / size.own),
            more: size.more,
        })
    }
}

/// A row near an end: how far its middle is from it, where it begins, and what the end adds there.
#[derive(Clone, Copy, Debug)]
struct Beside {
    far: f64,
    begin: f64,
    places: [u32; 2],
    adds: Adds,
}

/// A row as an end reaches it: cut at [`ENDLESS`] `c` from the end.
#[derive(Clone, Copy, Debug)]
struct Cut {
    along: [f64; 2],
    gaps: [f64; 2],
    /// At each of its ends its own mask and that of what is in front.
    masks: [[Mask; 2]; 2],
    /// The range of its parts in the list of these.
    parts: [usize; 2],
    places: [u32; 2],
}

/// Memory for the rows near an end.
#[derive(Clone, Debug, Default)]
pub(crate) struct Work {
    cut: Vec<Cut>,
    parts: Vec<Part>,
    near: Vec<Beside>,
    /// How far rows are where nothing is added, where they begin, and their places.
    others: Vec<(f64, f64, [u32; 2])>,
    /// For each place the next one that no row has yet.
    free: Vec<u32>,
    sizes: Sizes,
}

/// The sizes of an end that were worked out, by what is drawn. Metal near an end has few different ones.
#[derive(Clone, Debug, Default)]
struct Sizes {
    /// Each at the place that its bits give.
    all: Vec<Drawn>,
    /// The number of this end.
    end: u32,
}

/// What a drawn length and gap are near one end.
#[derive(Clone, Debug, Default)]
struct Drawn {
    /// The number of that end.
    end: u32,
    bits: [u64; 2],
    masks: [Mask; 2],
    size: Option<Size>,
}

impl Sizes {
    const COUNT: usize = 64;

    /// Begins again for another end.
    fn clear(&mut self) {
        self.end = self.end.wrapping_add(1);
        if self.end == 0 || self.all.is_empty() {
            self.all.clear();
            self.all.resize(Self::COUNT, Drawn::default());
            self.end = 1;
        }
    }

    /// What is known of a drawn length and gap, or what `make` gives. A size without an answer is not kept.
    fn get(
        &mut self,
        drawn: [f64; 2],
        masks: [Mask; 2],
        make: impl FnOnce() -> Result<Option<Size>, Lack>,
    ) -> Result<Option<Size>, Lack> {
        /// 2^64 over the golden ratio.
        const SPREAD: u64 = 0x9e37_79b9_7f4a_7c15;
        let bits = drawn.map(f64::to_bits);
        let mixed = (bits[0].wrapping_mul(SPREAD).rotate_left(23) ^ bits[1]).wrapping_mul(SPREAD);
        let at = usize::try_from(mixed >> 58).unwrap_or(0) % Self::COUNT;
        if let Some(d) = self.all.get(at)
            && (d.end, d.bits, d.masks) == (self.end, bits, masks)
        {
            return Ok(d.size);
        }
        let size = make()?;
        if let Some(place) = self.all.get_mut(at) {
            *place = Drawn {
                end: self.end,
                bits,
                masks,
                size,
            };
        }
        Ok(size)
    }
}

impl Cut {
    /// What an end at a place reaches of a row within a distance, if anything.
    fn new(
        Listed { row, places }: &Listed,
        whole: &[Part],
        [low, high]: [f64; 2],
        metal: &[Shape],
        parts: &mut Vec<Part>,
    ) -> Option<Self> {
        let within = |[a, b]: [f64; 2]| [a.max(low), b.min(high)];
        let along = within(row.along);
        if along[0] >= along[1] {
            return None;
        }
        let start = parts.len();
        let inside = whole.iter().map(|(along, owner)| (within(*along), *owner));
        parts.extend(inside.filter(|([a, b], _)| a < b));
        let mask = |i: Option<u32>| metal.get(i? as usize)?.mask;
        // At the cut it is what lies there, and not what the row ends with.
        let seen = &parts[start..];
        let own = [seen.first(), seen.last()].map(|p| mask(p.map(|p| p.1)));
        // Nothing is in front of a side at the cut, and neither where the next metal lies past it.
        let reaches = [
            row.along[0] > low && super::strips::on_grid(row.along[0] - row.gaps[0]) > low,
            row.along[1] < high && super::strips::on_grid(row.along[1] + row.gaps[1]) < high,
        ];
        let front = |k: usize| {
            if reaches[k] {
                (row.gaps[k], [own[k], mask(row.ends[k][1])])
            } else {
                (f64::INFINITY, [own[k], None])
            }
        };
        let (low, high) = (front(0), front(1));
        Some(Self {
            along,
            gaps: [low.0, high.0],
            masks: [low.1, high.1],
            parts: [start, parts.len()],
            places: *places,
        })
    }

    /// Whether another one is the same metal for an end, and goes on where this one stops across the wire.
    fn goes_on(&self, o: &Self, parts: &[Part]) -> bool {
        let bits = |x: [f64; 2]| x.map(f64::to_bits);
        let of = |c: &Self| parts[c.parts[0]..c.parts[1]].iter();
        let same = |(a, b): (&Part, &Part)| bits(a.0) == bits(b.0) && a.1 == b.1;
        self.places[1] == o.places[0]
            && bits(self.along) == bits(o.along)
            && bits(self.gaps) == bits(o.gaps)
            && self.masks == o.masks
            && of(self).len() == of(o).len()
            && of(self).zip(of(o)).all(same)
    }
}

/// Puts rows that are cut in order. A row that metal further away has parted is one again, and their order comes from where
/// they are. So no sum depends on metal that the end does not see, not even by its rounding.
fn order(all: &mut Vec<Cut>, parts: &[Part]) {
    all.sort_unstable_by(|a, b| {
        let by = a.along[0].total_cmp(&b.along[0]);
        by.then(a.along[1].total_cmp(&b.along[1]))
            .then(a.places.cmp(&b.places))
    });
    all.dedup_by(|next, last| {
        let same = last.goes_on(next, parts);
        if same {
            last.places[1] = next.places[1];
        }
        same
    });
}

/// What the places across a wire are worth.
pub(crate) trait Weigh {
    /// What all places between two are worth. It can be 0 or less than that, also where single ones are worth something.
    fn of(&mut self, places: [u32; 2]) -> f64;
    /// Whether one of the places between two lies where places count.
    fn counts(&self, places: [u32; 2]) -> bool;
}

/// What the process makes of a piece of metal of a length with a gap in front of its end, with the masks of both.
pub(crate) type Silicon<'a> = dyn FnMut([f64; 2], [Mask; 2]) -> Result<[f64; 2], Lack> + 'a;

/// The end that is asked about, and what is solved for it.
pub(crate) struct Near<'a> {
    pub(crate) tips: &'a Tips,
    pub(crate) reaches: &'a Reaches,
    pub(crate) up: bool,
    /// How much of the charge of a lone narrowest end to this side is there.
    pub(crate) left: f64,
    /// Whether it is the start of the piece, and its place.
    pub(crate) start: bool,
    pub(crate) at: f64,
}

/// Gives each place to the row that is nearest to the end, and adds up what the planes below and above and all metal
/// together have by these rows.
fn paint(near: &mut [Beside], next: &mut Vec<u32>, worth: &mut dyn Weigh) -> [f64; 3] {
    near.sort_unstable_by(|a, b| {
        let by = a.far.total_cmp(&b.far);
        by.then(a.begin.total_cmp(&b.begin))
            .then(a.places.cmp(&b.places))
    });
    // Only the places from the first to the last one of these.
    let range = near.iter().fold([u32::MAX, 0], |m, b| {
        [m[0].min(b.places[0]), m[1].max(b.places[1])]
    });
    let first = range[0].min(range[1]);
    next.clear();
    next.extend(0..=range[1] - first);
    let mut change = [0.0; 3];
    for b in near.iter() {
        let [from, to] = b.places.map(|p| p - first);
        let mut at = free(next, from);
        while at < to {
            let begin = at;
            while at < to && next[at as usize] == at {
                next[at as usize] = at + 1;
                at += 1;
            }
            let [_, more @ ..] = b.adds;
            if more.iter().any(|x| x.abs() > 0.0) {
                let worth = worth.of([begin + first, at + first]);
                change
                    .iter_mut()
                    .zip(more)
                    .for_each(|(sum, x)| *sum += worth * x);
            }
            at = free(next, at);
        }
    }
    change
}

/// The next place from one on that no row has yet.
fn free(all: &mut [u32], mut at: u32) -> u32 {
    while all[at as usize] != at {
        let next = all[at as usize];
        all[at as usize] = all[next as usize];
        at = next;
    }
    at
}

impl Near<'_> {
    /// How far past the end a place is.
    fn beyond(&self, x: f64) -> f64 {
        if self.start { self.at - x } else { x - self.at }
    }

    /// The charge of the end to each rectangle on a next layer, and the changes of the planes below and above. At each
    /// place across the wire the metal is a row of wires that cross. What the planes get there comes from the wire
    /// that is nearest to the end, the one that begins first along the wire when two are as near. It
    /// has the place also when all of its places together are worth nothing.
    pub(crate) fn charges(
        &self,
        rows: &Metal,
        worth: &mut dyn Weigh,
        (metal, silicon): (&[Shape], &mut Silicon),
        (work, out): (&mut Work, &mut [f64]),
    ) -> Result<[f64; 2], Lack> {
        let Work {
            cut: seen,
            parts,
            near,
            others,
            free: next,
            sizes,
        } = work;
        seen.clear();
        parts.clear();
        near.clear();
        others.clear();
        sizes.clear();
        let reach = ENDLESS * self.tips.lone;
        let range = [self.at - reach, self.at + reach].map(super::strips::on_grid);
        for l in &rows.all {
            let along = [l.row.along[0].max(range[0]), l.row.along[1].min(range[1])];
            if along[0] >= along[1] {
                continue;
            }
            let middle = self.beyond(f64::midpoint(along[0], along[1]));
            if self.counts(along[1] - along[0], middle) {
                seen.extend(Cut::new(l, rows.parts(&l.row), range, metal, parts));
            } else {
                // Nothing is added there, whatever the process makes of the metal.
                others.push((middle.abs(), along[0], l.places));
            }
        }
        order(seen, parts);
        // To the metal by its own places, and how far the last row is that has anything.
        let (mut all, mut most) = (0.0, 0.0_f64);
        for row in seen.iter() {
            if !worth.counts(row.places) {
                continue;
            }
            let worth = worth.of(row.places);
            let of = &parts[row.parts[0]..row.parts[1]];
            let adds = self.row((row, of), worth, (silicon, sizes), out)?;
            let middle = self.beyond(f64::midpoint(row.along[0], row.along[1]));
            let far = super::strips::on_grid(middle.abs());
            if adds.iter().any(|x| x.abs() > 0.0) {
                all += worth * adds[0];
                most = most.max(far);
            }
            near.push(Beside {
                far,
                begin: row.along[0],
                places: row.places,
                adds,
            });
        }
        near.retain(|b| b.far <= most);
        // Others can be nearer than one of these. Most are further by more than a step of the grid of lengths.
        for &(middle, begin, places) in others.iter().filter(|o| o.0 <= most + 1e-6) {
            let far = super::strips::on_grid(middle);
            if far <= most && worth.counts(places) {
                near.push(Beside {
                    far,
                    begin,
                    places,
                    adds: [0.0; 4],
                });
            }
        }
        let change = paint(near, next, worth);
        let [below, above, sum] = change;
        let mut change = [below, above];
        change[usize::from(self.up)] += sum - all;
        Ok(change)
    }

    /// Whether a row of a length, with its middle at a place past the end, lies where an end can add anything.
    fn counts(&self, size: f64, place: f64) -> bool {
        // By more than half of a size further than these, as metal can be wider in silicon.
        place - size <= self.tips.past && place + size >= -self.tips.inside
    }

    /// What the end adds near a row, for all of its places together one. Its rectangles get their shares.
    fn row(
        &self,
        (row, parts): (&Cut, &[Part]),
        worth: f64,
        (silicon, sizes): (&mut Silicon, &mut Sizes),
        out: &mut [f64],
    ) -> Result<Adds, Lack> {
        let [a, b] = row.along;
        let (size, place) = (b - a, self.beyond(f64::midpoint(a, b)));
        let mut acts = [None; 2];
        for (k, acts) in acts.iter_mut().enumerate() {
            let (drawn, masks) = ([size, row.gaps[k]], row.masks[k]);
            *acts = sizes.get(drawn, masks, || {
                self.tips.size(self.reaches, silicon(drawn, masks)?)
            })?;
        }
        let [Some(low), Some(high)] = acts else {
            return Ok([0.0; 4]);
        };
        // Metal with nothing near it in front of both of its ends is the same seen from each.
        let bits = |s: &Size| [s.width, s.gap].map(f64::to_bits);
        let same = bits(&low) == bits(&high);
        let high = (!same).then(|| self.tips.spot(&high, place)).flatten();
        let low = self.tips.spot(&low, place);
        let part_of = if same { 1.0 } else { 0.5 };
        let spots = [low, high];
        let of = |part: [f64; 2]| {
            let mut adds = [0.0; 4];
            for spot in spots.iter().flatten() {
                add(&mut adds, spot.adds(part).map(|x| part_of * self.left * x));
            }
            adds
        };
        let adds = of([0.0, 1.0]);
        for (along, owner) in parts {
            let share = if parts.len() == 1 {
                adds[0]
            } else {
                // From the side further inside to the one further out.
                let [a, b] = along.map(|x| self.beyond(x) - place);
                of([a.min(b), a.max(b)].map(|x| 0.5 + x / size))[0]
            };
            if let Some(o) = out.get_mut(*owner as usize) {
                *o += worth * share;
            }
        }
        Ok(adds)
    }
}

#[cfg(test)]
#[path = "tip_tests.rs"]
mod tests;
