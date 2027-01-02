//! Repair straps for channels: places where rail pieces have no strap over them.
//!
//! A gap between two macros can be narrower than the pitch of the straps, so no strap of the
//! vertical layer falls into it and the rails there reach no supply. The reference generator
//! finds such places by growing the unconnected rails across their direction by the strap pitch
//! and merging them, adds the straps of the nets of a channel as one group in the middle of
//! it (the width halved down to the minimum width of the layer when the group does not fit,
//! spacing from the layer), and reports a channel that stays unrepaired \[@openroad-pdn\].
//!
//! Here a rail piece is served when a strap of its net has a stack of vias to it. The pieces
//! that no strap serves are channels: pieces of any net that overlap along the rails and lie
//! within one pitch of each other across them. For each channel the group of straps, one per
//! net that has an unserved piece, goes at the free place of the layer that serves most of the
//! pieces, tried at the width of the straps first and then at half of it down to the minimum
//! width, each place the middle of a free gap first. A free place is a column that no blocker,
//! no obstacle of another net and no strap (of any net) comes within its spacing of. A strap
//! runs over the channel and on to the nearest strap of the layer above that feeds it by a
//! stack of vias, and is cut at what is in its way; a piece that serves no rail or reaches no
//! feed is not made.
//!
//! The work is one served test per rail piece (in parallel) and, per channel, a few candidates
//! over the blockers, rails and feeds near it, found by indexes. The channels are done one
//! after the other, since a strap changes the free places of the next.

use std::cmp::Reverse;
use std::collections::BTreeMap;

use craft_core::geom::{Dbu, Point, Rect};
use rayon::prelude::*;

use super::geom::{Index, cut_interval, grow, overlap, touch};

/// A rail piece that a strap has to serve.
#[derive(Clone, Copy, Debug)]
pub(super) struct Rail {
    /// The index of the net in the strategy.
    pub net: usize,
    /// The routing layer of the rail.
    pub layer: u32,
    /// The part of the rail inside the region of the strategy.
    pub rect: Rect,
}

/// A shape of the layer above that can feed a strap.
#[derive(Clone, Copy, Debug)]
pub(super) struct Feed {
    /// The index of the net in the strategy.
    pub net: usize,
    /// The routing layer.
    pub layer: u32,
    /// The line of the strap.
    pub rect: Rect,
}

/// What the repair reads.
#[allow(clippy::struct_field_names, reason = "the inputs of one step")]
pub(super) struct Inputs<'a> {
    /// The width of the straps of the pattern.
    pub width: Dbu,
    /// The least width of the layer.
    pub min_width: Dbu,
    /// The manufacturing grid, at least 1.
    pub grid: Dbu,
    /// The pitch of the straps: channels that are nearer than this along the rails are one.
    pub pitch: Dbu,
    /// The rail pieces of the nets of the strategy that this layer serves.
    pub rails: &'a [Rail],
    /// The vertical straps of the layer by net index: made by the strategy or of the design.
    pub straps: &'a [(usize, Rect)],
    /// Per net, where a strap may stand along its length.
    pub extents: &'a [Rect],
    /// The shapes of the layer above that feed a strap.
    pub feeds: &'a [Feed],
    /// The shapes a strap keeps clear of, grown by their spacing already.
    pub cuts: &'a [Rect],
    /// The spacing of the layer between a wire of the first width and a shape of the second.
    pub spacing: &'a (dyn Fn(Dbu, Dbu) -> Dbu + Sync),
    /// The shapes of the layer of nets other than the one, that touch the window.
    pub others: &'a (dyn Fn(&Rect, usize) -> Vec<Rect> + Sync),
    /// Whether a strap of the net, as the rectangle, gets a stack of vias to the rail piece: no
    /// blockage or macro shape on a layer of the stack and room for a via.
    pub crossing: &'a (dyn Fn(usize, &Rect, &Rail, Mode) -> bool + Sync),
    /// Whether a strap of the net, as the rectangle, gets a stack of vias to the feed.
    pub feed_ok: &'a (dyn Fn(usize, &Rect, &Feed) -> bool + Sync),
}

/// How a crossing of a strap and a rail piece is asked for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Mode {
    /// A strap that exists: the stack the build makes, as the build makes it.
    Existing,
    /// As `Existing`, and a crossing whose via the rules or the arrays of the plan cannot make
    /// counts too: no strap elsewhere would help it, and the build reports it.
    Reported,
    /// A strap to place: the stack can be made and keeps the spacing of its layers to the
    /// obstructions of macros.
    New,
}

/// A channel that stays without a strap.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Channel {
    /// The indexes of its nets, ascending.
    pub nets: Vec<usize>,
    /// The rail pieces it still has, one box around them.
    pub area: Rect,
    /// How many.
    pub rails: usize,
}

/// What the repair makes.
#[derive(Debug, Default)]
pub(super) struct Repair {
    /// The straps: net index and rectangle, in the order they were made.
    pub straps: Vec<(usize, Rect)>,
    /// The channels that no strap serves, in the order of their place.
    pub left: Vec<Channel>,
}

/// The ladder of widths: the width of the pattern, then half of it down to the minimum width.
fn widths(width: Dbu, min_width: Dbu, grid: Dbu) -> Vec<Dbu> {
    let step = 2 * grid;
    let min = (min_width.max(1) + step - 1) / step * step;
    let mut out = vec![width];
    let mut cur = width;
    while cur > min {
        let half = cur / 2 / step * step;
        cur = half.max(min);
        out.push(cur);
    }
    out
}

/// Whether the strap `s` covers the rail piece `r` across and overlaps it over the width of the
/// strap or the length of the piece.
fn covers(s: &Rect, r: &Rect) -> bool {
    s.lo.y <= r.lo.y
        && s.hi.y >= r.hi.y
        && overlap(s, r).is_some_and(|o| o.width() >= s.width().min(r.width()))
}

/// The rail pieces that no strap serves, in the order of `rails`: a piece is served when a strap
/// of its net has a stack of vias to it at the real overlap, or covers it where only the rules
/// of the vias fail.
fn unserved(inp: &Inputs<'_>, nets: usize) -> Vec<usize> {
    let ix: Vec<(Index, Vec<Rect>)> = (0..nets)
        .map(|n| {
            let rects: Vec<Rect> = inp
                .straps
                .iter()
                .filter(|(m, _)| *m == n)
                .map(|(_, r)| *r)
                .collect();
            (
                Index::new(rects.iter().enumerate().map(|(k, r)| (*r, k))),
                rects,
            )
        })
        .collect();
    (0..inp.rails.len())
        .into_par_iter()
        .filter(|&i| {
            let rail = &inp.rails[i];
            let (index, rects) = &ix[rail.net];
            !index
                .query(&rail.rect, |a, b| overlap(a, b).is_some())
                .into_iter()
                .any(|k| {
                    (inp.crossing)(rail.net, &rects[k], rail, Mode::Existing)
                        || (covers(&rects[k], &rail.rect)
                            && (inp.crossing)(rail.net, &rects[k], rail, Mode::Reported))
                })
        })
        .collect()
}

/// The root of `a` in the union-find `p`.
fn find(p: &mut [usize], mut a: usize) -> usize {
    while p[a] != a {
        p[a] = p[p[a]];
        a = p[a];
    }
    a
}

/// A group of unserved rail pieces, as indexes into the rails.
struct Group {
    members: Vec<usize>,
    area: Rect,
}

/// The bounding box of the rail pieces `members`.
fn bbox(inp: &Inputs<'_>, members: &[usize]) -> Rect {
    members
        .iter()
        .map(|&i| inp.rails[i].rect)
        .reduce(|a, b| a.union(&b))
        .unwrap_or_default()
}

/// The channels: the unserved pieces that overlap along the rails and lie within a pitch of each
/// other across them, as one group, in the order of their place.
fn groups(inp: &Inputs<'_>, unserved: &[usize]) -> Vec<Group> {
    let index = Index::new(unserved.iter().map(|&i| (inp.rails[i].rect, i)));
    let mut parent: Vec<usize> = (0..unserved.len()).collect();
    for (pos, &i) in unserved.iter().enumerate() {
        let r = inp.rails[i].rect;
        let q = Rect {
            lo: Point {
                x: r.lo.x,
                y: r.lo.y.saturating_sub(inp.pitch),
            },
            hi: Point {
                x: r.hi.x,
                y: r.hi.y.saturating_add(inp.pitch),
            },
        };
        for k in index.query(&q, |a, b| {
            a.lo.x < b.hi.x && b.lo.x < a.hi.x && a.lo.y <= b.hi.y && b.lo.y <= a.hi.y
        }) {
            if let Ok(other) = unserved.binary_search(&k) {
                let (a, b) = (find(&mut parent, pos), find(&mut parent, other));
                if a != b {
                    parent[a.max(b)] = a.min(b);
                }
            }
        }
    }
    let mut by_root: BTreeMap<usize, Vec<usize>> = BTreeMap::new();
    for (pos, &i) in unserved.iter().enumerate() {
        let root = find(&mut parent, pos);
        by_root.entry(root).or_default().push(i);
    }
    let mut out: Vec<Group> = by_root
        .into_values()
        .map(|members| Group {
            area: bbox(inp, &members),
            members,
        })
        .collect();
    out.sort_by_key(|g| (g.area.lo.y, g.area.lo.x));
    out
}

/// How good a strap or a group is: the rails it serves, its width, the metal it takes (less is
/// better).
type Score = (usize, Dbu, Reverse<i64>);

/// A column to try: the rails its shapes serve (more first), the width (wider first), the metal,
/// the width index and the column index.
type Cand = (Reverse<usize>, Reverse<Dbu>, i64, usize, usize);

/// One placed strap: the pieces and the rails they serve.
#[derive(Default)]
struct Eval {
    rect: Vec<Rect>,
    served: Vec<usize>,
    length: i64,
}

/// The straps added so far, found by the bucket of their left edge.
#[derive(Default)]
struct Added {
    all: Vec<(usize, Rect)>,
    by_bucket: BTreeMap<i32, Vec<usize>>,
}

/// The width of a bucket of [`Added`].
const BUCKET: i32 = 1 << 17;

impl Added {
    fn push(&mut self, net: usize, r: Rect) {
        self.by_bucket
            .entry(r.lo.x.div_euclid(BUCKET))
            .or_default()
            .push(self.all.len());
        self.all.push((net, r));
    }

    /// The straps that touch `w`.
    fn near(&self, w: &Rect) -> Vec<Rect> {
        let mut out = Vec::new();
        // A strap is narrower than a bucket, so it starts in this one or the one before.
        for b in (w.lo.x.div_euclid(BUCKET) - 1)..=w.hi.x.div_euclid(BUCKET) {
            for &k in self.by_bucket.get(&b).into_iter().flatten() {
                if touch(&self.all[k].1, w) {
                    out.push(self.all[k].1);
                }
            }
        }
        out
    }
}

/// What the channels work on.
struct Work<'a> {
    inp: &'a Inputs<'a>,
    cut_ix: Index,
    straps_ix: Index,
    /// Per net: the rails, as an index by rail.
    rail_ix: Vec<Index>,
    /// Per net: the feeds sorted by their lower edge, and the largest height.
    feeds: Vec<(Vec<Feed>, Dbu)>,
    /// Per width of the ladder: the largest spacing a shape of that layer can ask for.
    reach: Vec<(Dbu, Dbu)>,
}

impl<'a> Work<'a> {
    fn new(inp: &'a Inputs<'a>, nets: usize, ladder: &[Dbu]) -> Work<'a> {
        let mut feeds: Vec<(Vec<Feed>, Dbu)> = vec![(Vec::new(), 0); nets];
        for f in inp.feeds {
            if let Some(e) = feeds.get_mut(f.net) {
                e.0.push(*f);
            }
        }
        for e in &mut feeds {
            e.0.sort_by_key(|f| (f.rect.lo.y, f.rect.hi.y));
            e.1 =
                e.0.iter()
                    .map(|f| Dbu::try_from(f.rect.height()).unwrap_or(Dbu::MAX))
                    .max()
                    .unwrap_or(0);
        }
        Work {
            inp,
            cut_ix: Index::new(inp.cuts.iter().enumerate().map(|(k, r)| (*r, k))),
            straps_ix: Index::new(inp.straps.iter().enumerate().map(|(k, s)| (s.1, k))),
            rail_ix: (0..nets)
                .map(|n| {
                    Index::new(
                        inp.rails
                            .iter()
                            .enumerate()
                            .filter(|(_, r)| r.net == n)
                            .map(|(k, r)| (r.rect, k)),
                    )
                })
                .collect(),
            feeds,
            reach: ladder
                .iter()
                .map(|&w| (w, (inp.spacing)(w, Dbu::MAX / 4).saturating_add(w)))
                .collect(),
        }
    }

    /// The shapes a strap of width `wd` and net `net` keeps clear of near `win`, each grown by
    /// its spacing: the blockers of the layer, the shapes of other nets, and the straps of any
    /// net, those of the design and the repair made so far.
    fn keepouts(&self, win: &Rect, net: usize, wd: Dbu, added: &Added) -> Vec<Rect> {
        let inp = self.inp;
        let reach = self.reach.iter().find(|r| r.0 == wd).map_or(wd, |r| r.1);
        let w = grow(*win, reach);
        let mut out: Vec<Rect> = self
            .cut_ix
            .query(&w, touch)
            .into_iter()
            // One unit more: a shape that touches a blocker is blocked.
            .map(|k| grow(inp.cuts[k], 1))
            .collect();
        let near = |r: &Rect| {
            let other = Dbu::try_from(r.width().min(r.height())).unwrap_or(Dbu::MAX);
            grow(*r, (inp.spacing)(wd, other).max(1))
        };
        out.extend((inp.others)(&w, net).iter().map(near));
        out.extend(
            self.straps_ix
                .query(&w, touch)
                .into_iter()
                .map(|k| near(&inp.straps[k].1)),
        );
        out.extend(added.near(&w).iter().map(near));
        out
    }

    /// A shape of the net (a rail or a feed) that the column `x0..x1` crosses and that has `y`
    /// strictly inside: its edges along the strap.
    fn crossing_at(&self, net: usize, (x0, x1): (Dbu, Dbu), y: Dbu) -> Option<(Dbu, Dbu)> {
        let probe = Rect {
            lo: Point { x: x0, y },
            hi: Point { x: x1, y },
        };
        let rail = self.rail_ix[net]
            .query(&probe, |a, b| {
                a.lo.x < b.hi.x && b.lo.x < a.hi.x && a.lo.y < y && y < a.hi.y
            })
            .into_iter()
            .next()
            .map(|k| (self.inp.rails[k].rect.lo.y, self.inp.rails[k].rect.hi.y));
        if rail.is_some() {
            return rail;
        }
        let (feeds, tall) = &self.feeds[net];
        let end = feeds.partition_point(|f| f.rect.lo.y < y);
        feeds[..end]
            .iter()
            .rev()
            .take_while(|f| f.rect.lo.y + tall > y)
            .find(|f| f.rect.hi.y > y && f.rect.lo.x < x1 && x0 < f.rect.hi.x)
            .map(|f| (f.rect.lo.y, f.rect.hi.y))
    }

    /// The pieces along `ys..ye` that a strap in the column `c` of width `wd` leaves after the
    /// cuts, on the grid, that reach a feed it has a stack to and serve at least one of
    /// `members`.
    fn place(
        &self,
        net: usize,
        (c, wd): (Dbu, Dbu),
        (ys, ye): (Dbu, Dbu),
        keep: &[Rect],
        members: &[usize],
        exact: bool,
    ) -> Eval {
        let inp = self.inp;
        let (x0, x1) = (c - wd / 2, c + wd / 2);
        let cuts: Vec<(Dbu, Dbu)> = keep
            .iter()
            .filter(|k| k.lo.x < x1 && k.hi.x > x0 && k.lo.y < ye && k.hi.y > ys)
            .map(|k| (k.lo.y, k.hi.y))
            .collect();
        let (feeds, _) = &self.feeds[net];
        let mut eval = Eval::default();
        let g = inp.grid;
        for (p0, p1) in cut_interval(ys, ye, cuts) {
            // The ends on the grid, inward.
            let (mut p0, mut p1) = ((p0 + g - 1).div_euclid(g) * g, p1.div_euclid(g) * g);
            // An end inside a shape of the net that crosses the strap along its length overlaps
            // it too little for a via, and the build moves it out.
            for _ in 0..16 {
                if p0 >= p1 {
                    break;
                }
                let mut moved = false;
                if let Some((q0, _)) = self.crossing_at(net, (x0, x1), p1) {
                    p1 = q0.div_euclid(g) * g;
                    moved = true;
                }
                if let Some((_, q1)) = self.crossing_at(net, (x0, x1), p0) {
                    p0 = (q1 + g - 1).div_euclid(g) * g;
                    moved = true;
                }
                if !moved {
                    break;
                }
            }
            if p0 >= p1 {
                continue;
            }
            let strap = Rect {
                lo: Point { x: x0, y: p0 },
                hi: Point { x: x1, y: p1 },
            };
            let first = feeds.partition_point(|f| f.rect.lo.y < p0);
            let fed = feeds.is_empty()
                || feeds[first..]
                    .iter()
                    .take_while(|f| f.rect.lo.y <= p1)
                    .any(|f| {
                        f.rect.hi.y <= p1
                            && f.rect.lo.x < x1
                            && x0 < f.rect.hi.x
                            && (!exact || (inp.feed_ok)(net, &strap, f))
                    });
            if !fed {
                continue;
            }
            let before = eval.served.len();
            for &m in members {
                let rail = &inp.rails[m];
                let r = rail.rect;
                if r.lo.x <= x0
                    && r.hi.x >= x1
                    && p0 <= r.lo.y
                    && p1 >= r.hi.y
                    && (!exact || (inp.crossing)(net, &strap, rail, Mode::New))
                {
                    eval.served.push(m);
                }
            }
            if eval.served.len() > before {
                eval.rect.push(strap);
                eval.length += i64::from(p1 - p0);
            }
        }
        eval
    }

    /// The columns to try for a group of width `gw` over the area `x` (the span of the rails of
    /// the channel) and `y`: the middle of each free gap between the keepouts first, then both
    /// ends of it, per slab of the keepouts' edges along the strap.
    fn columns(x: (Dbu, Dbu), y: (Dbu, Dbu), keep: &[Rect], gw: Dbu, grid: Dbu) -> Vec<Dbu> {
        let mut ys: Vec<Dbu> = vec![y.0, y.1];
        for k in keep {
            for v in [k.lo.y, k.hi.y] {
                if v > y.0 && v < y.1 {
                    ys.push(v);
                }
            }
        }
        ys.sort_unstable();
        ys.dedup();
        let up = |v: Dbu| (v + grid - 1).div_euclid(grid) * grid;
        let down = |v: Dbu| v.div_euclid(grid) * grid;
        let mut out = Vec::new();
        for s in ys.windows(2) {
            let cuts: Vec<(Dbu, Dbu)> = keep
                .iter()
                .filter(|k| k.lo.y < s[1] && k.hi.y > s[0])
                .map(|k| (k.lo.x, k.hi.x))
                .collect();
            for (g0, g1) in cut_interval(x.0, x.1, cuts) {
                if g1 - g0 < gw {
                    continue;
                }
                let (lo, hi) = (up(g0 + gw / 2), down(g1 - gw / 2));
                if lo > hi {
                    continue;
                }
                let mid = (i32::midpoint(g0, g1) + grid / 2).div_euclid(grid) * grid;
                out.push(mid.clamp(lo, hi));
                out.push(lo);
                out.push(hi);
            }
        }
        // The first of equally good columns wins.
        let mut seen = std::collections::BTreeSet::new();
        out.retain(|c| seen.insert(*c));
        out
    }

    /// The along-the-strap ranges to try for a strap of `net` over `y`: the span of the rails,
    /// and with the nearest feed above and below added.
    fn spans(&self, net: usize, y: (Dbu, Dbu)) -> Vec<(Dbu, Dbu)> {
        let ext = self.inp.extents[net];
        let (feeds, _) = &self.feeds[net];
        let at = feeds.partition_point(|f| f.rect.lo.y < y.0);
        let up = feeds[at..]
            .iter()
            .find(|f| f.rect.hi.y > y.1)
            .filter(|f| f.rect.hi.y <= ext.hi.y)
            .map(|f| f.rect.hi.y);
        let down = feeds[..at]
            .iter()
            .rev()
            .find(|f| f.rect.hi.y <= y.1)
            .filter(|f| f.rect.lo.y >= ext.lo.y)
            .map(|f| f.rect.lo.y);
        let mut out = vec![y];
        if let Some(u) = up {
            out.push((y.0, u));
        }
        if let Some(d) = down {
            out.push((d, y.1));
        }
        if let (Some(u), Some(d)) = (up, down) {
            out.push((d, u));
        }
        out
    }

    /// The best strap of `net` in the column `c`: the span that serves most of `members`, then
    /// the least metal.
    fn best_strap(
        &self,
        net: usize,
        (c, wd): (Dbu, Dbu),
        spans: &[(Dbu, Dbu)],
        keep: &[Rect],
        members: &[usize],
        exact: bool,
    ) -> Eval {
        let mut best: Option<(usize, Reverse<i64>, Eval)> = None;
        for &span in spans {
            let eval = self.place(net, (c, wd), span, keep, members, exact);
            let key = (eval.served.len(), Reverse(eval.length));
            if !eval.served.is_empty() && best.as_ref().is_none_or(|b| (b.0, b.1) < key) {
                best = Some((key.0, key.1, eval));
            }
        }
        best.map(|b| b.2).unwrap_or_default()
    }

    /// Per width of the round: the spacing and width of the group of `subset`, the keepouts of
    /// each net, and the columns the group can stand in.
    fn levels(&self, rd: &Round<'_>, subset: &[usize], added: &Added) -> Vec<(Level, Vec<Dbu>)> {
        let mut out = Vec::new();
        for &wd in rd.ladder {
            let step = 2 * self.inp.grid;
            let sp = ((self.inp.spacing)(wd, wd).max(1) + step - 1) / step * step;
            let n = Dbu::try_from(subset.len()).unwrap_or(1);
            let gw = n * wd + (n - 1) * sp;
            let keeps: Vec<Vec<Rect>> = subset
                .iter()
                .map(|&net| self.keepouts(&rd.win, net, wd, added))
                .collect();
            let all: Vec<Rect> = keeps.iter().flatten().copied().collect();
            let cols = Work::columns(
                (rd.win.lo.x, rd.win.hi.x),
                (rd.win.lo.y, rd.win.hi.y),
                &all,
                gw,
                self.inp.grid,
            );
            out.push((Level { wd, sp, gw, keeps }, cols));
        }
        out
    }

    /// The group of `subset` in the column `c` at the width of `w`: the rails it serves, the
    /// metal, the straps. `exact` asks the via rules; without it only the shapes.
    fn group_at(
        &self,
        rd: &Round<'_>,
        subset: &[usize],
        w: &Level,
        c: Dbu,
        exact: bool,
    ) -> (usize, i64, Vec<(usize, Eval)>) {
        let left = c - w.gw / 2;
        let mut evals = Vec::new();
        let (mut total, mut length) = (0, 0);
        for (i, &net) in subset.iter().enumerate() {
            let ci = left + w.wd / 2 + Dbu::try_from(i).unwrap_or(0) * (w.wd + w.sp);
            let mine: Vec<usize> = rd
                .members
                .iter()
                .copied()
                .filter(|&m| self.inp.rails[m].net == net)
                .collect();
            let at = rd.nets.iter().position(|&x| x == net).unwrap_or(0);
            let eval = self.best_strap(net, (ci, w.wd), &rd.spans[at], &w.keeps[i], &mine, exact);
            total += eval.served.len();
            length += eval.length;
            evals.push((net, eval));
        }
        (total, length, evals)
    }

    /// The best group of the nets of `subset`, over the widths and the columns.
    fn best_group(&self, rd: &Round<'_>, subset: &[usize], added: &Added) -> Option<Best> {
        let wds = self.levels(rd, subset, added);
        // The columns by what their shapes serve, best first; the via rules are asked in that
        // order, and the first column that loses nothing to them is the choice, since no later
        // one can serve more.
        let mut cands: Vec<Cand> = Vec::new();
        for (k, (w, cols)) in wds.iter().enumerate() {
            for (at, &c) in cols.iter().enumerate() {
                let (total, length, _) = self.group_at(rd, subset, w, c, false);
                if total > 0 {
                    cands.push((Reverse(total), Reverse(w.wd), length, k, at));
                }
            }
        }
        cands.sort();
        let mut best: Option<Best> = None;
        for (Reverse(geo), _, _, k, at) in cands {
            if best.as_ref().is_some_and(|(key, _)| geo < key.0) {
                break;
            }
            let (w, cols) = &wds[k];
            let (total, length, evals) = self.group_at(rd, subset, w, cols[at], true);
            let key = (total, w.wd, Reverse(length));
            if total > 0 && best.as_ref().is_none_or(|(k, _)| key > *k) {
                best = Some((key, evals));
            }
            if total == geo {
                break;
            }
        }
        best
    }
}

/// The best group so far: its score and the strap of each net.
type Best = (Score, Vec<(usize, Eval)>);

/// One width of a round: the width of a strap, the spacing in the group, the width of the group
/// and the keepouts of each net.
struct Level {
    wd: Dbu,
    sp: Dbu,
    gw: Dbu,
    keeps: Vec<Vec<Rect>>,
}

/// What one round of a channel places a group for.
struct Round<'a> {
    /// The rail pieces still without a strap.
    members: &'a [usize],
    /// Their nets, ascending.
    nets: Vec<usize>,
    /// Per net: the spans a strap can take.
    spans: Vec<Vec<(Dbu, Dbu)>>,
    /// The box of the pieces along the rails and of the spans across them.
    win: Rect,
    /// The widths to try.
    ladder: &'a [Dbu],
}

impl<'a> Round<'a> {
    fn new(work: &Work<'_>, members: &'a [usize], ladder: &'a [Dbu]) -> Round<'a> {
        let area = bbox(work.inp, members);
        let nets = nets_of(work.inp, members);
        let spans: Vec<Vec<(Dbu, Dbu)>> = nets
            .iter()
            .map(|&n| work.spans(n, (area.lo.y, area.hi.y)))
            .collect();
        let (y0, y1) = spans
            .iter()
            .flatten()
            .fold((area.lo.y, area.hi.y), |a, s| (a.0.min(s.0), a.1.max(s.1)));
        let win = Rect {
            lo: Point {
                x: area.lo.x,
                y: y0,
            },
            hi: Point {
                x: area.hi.x,
                y: y1,
            },
        };
        Round {
            members,
            nets,
            spans,
            win,
            ladder,
        }
    }
}

/// The nets of the rail pieces `members`, ascending.
fn nets_of(inp: &Inputs<'_>, members: &[usize]) -> Vec<usize> {
    let mut out: Vec<usize> = members.iter().map(|&i| inp.rails[i].net).collect();
    out.sort_unstable();
    out.dedup();
    out
}

/// The straps that serve the unserved rail pieces of `inp`, and the channels left.
///
/// `nets` is the number of nets of the strategy. The result does not depend on the thread count.
pub(super) fn repair(inp: &Inputs<'_>, nets: usize) -> Repair {
    let mut out = Repair::default();
    let unserved = unserved(inp, nets);
    if unserved.is_empty() {
        return out;
    }
    let ladder = widths(inp.width, inp.min_width, inp.grid);
    let work = Work::new(inp, nets, &ladder);
    let mut added = Added::default();
    for g in groups(inp, &unserved) {
        let mut members = g.members.clone();
        // Each round places one group, so a channel of several columns takes several rounds.
        for _ in 0..g.members.len() {
            let rd = Round::new(&work, &members, &ladder);
            // The nets as one group; where no group of them fits at any width, one net at a
            // time, so that a gap that takes one strap serves what it can.
            let mut best = work.best_group(&rd, &rd.nets, &added);
            if best.is_none() && rd.nets.len() > 1 {
                for &net in &rd.nets {
                    if let Some(one) = work.best_group(&rd, &[net], &added)
                        && best.as_ref().is_none_or(|(k, _)| one.0 > *k)
                    {
                        best = Some(one);
                    }
                }
            }
            let Some((_, evals)) = best else { break };
            for (net, eval) in evals {
                members.retain(|m| !eval.served.contains(m));
                for r in eval.rect {
                    added.push(net, r);
                    out.straps.push((net, r));
                }
            }
            if members.is_empty() {
                break;
            }
        }
        if !members.is_empty() {
            out.left.push(Channel {
                nets: nets_of(inp, &members),
                area: bbox(inp, &members),
                rails: members.len(),
            });
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_widths_halve_down_to_the_minimum() {
        assert_eq!(widths(1600, 300, 5), vec![1600, 800, 400, 300]);
        assert_eq!(widths(300, 300, 5), vec![300]);
        assert_eq!(widths(1000, 300, 5), vec![1000, 500, 300]);
    }
}
