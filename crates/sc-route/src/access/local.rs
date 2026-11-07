//! A small implementation of [`AccessRules`] over the rules of the library.
//!
//! It checks shorts, minimum width, metal spacing (plain, range, length threshold, parallel run
//! length and two-widths tables), spacing within an owner between shapes that do not touch,
//! end-of-line spacing, minimum step, cut
//! spacing and via enclosure, on maximal rectangles `[@fastpass24, p. 1568]`: a routed rectangle
//! merged with its own pin can be wider than either, and the wider one sets the spacing. With no
//! positive parallel run the spacing is measured as a Euclidean distance `[@drcu2-19, p. 2]`.
//! Whatever else the library says on a layer is listed by [`AccessRules::unchecked`].

use sc_core::geom::{Dbu, Rect};
use sc_db::library::{
    CutSpacing, Enclosure, EnclosureSide, LayerRules, MinStep, MinStepKind, RangeThen, SpacingRule,
    SpacingTable,
};

use super::geom::{Edge, MAX_RECTS, Union, contains, gaps, meets, overlaps, width_of};
use super::model::{AccessLayer, LayerClass};
use super::rules::{AccessRules, Hit, Item, RuleKind};

/// One end-of-line rule.
#[derive(Clone, Copy, Debug)]
struct Eol {
    space: i64,
    width: i64,
    within: i64,
    /// Parallel edge spacing, distance and `TWOEDGES`.
    parallel: Option<(i64, i64, bool)>,
}

/// One cut spacing rule.
#[derive(Clone, Copy, Debug)]
struct CutRule {
    min: i64,
    centre: bool,
    same_net: bool,
}

/// One enclosure rule of a cut layer.
#[derive(Clone, Copy, Debug)]
struct Encl {
    above: Option<bool>,
    o1: i64,
    o2: i64,
    width: i64,
}

/// A parallel run length table: lengths, widths and spacings.
type PrlTable = (Vec<i64>, Vec<i64>, Vec<i64>);
/// A row of a two-widths table: width, run length and spacings.
type TwoRow = (i64, Option<i64>, Vec<i64>);

/// A length threshold: the run below which it applies, the width range and the spacing.
type Threshold = (i64, Option<(i64, i64)>, i64);

/// The compiled rules of a layer.
#[derive(Clone, Debug, Default)]
struct LayerCheck {
    cut: bool,
    min_width: i64,
    plain: i64,
    /// `RANGE lo hi` with its spacing.
    ranges: Vec<(i64, i64, i64)>,
    /// `LENGTHTHRESHOLD max` with its range and spacing.
    thresholds: Vec<Threshold>,
    /// Parallel run lengths, widths and spacings.
    prl: Vec<PrlTable>,
    /// Two-widths tables: per row width, run length and spacings.
    two: Vec<Vec<TwoRow>>,
    same_net: Option<i64>,
    eol: Vec<Eol>,
    steps: Vec<MinStep>,
    cuts: Vec<CutRule>,
    encl: Vec<Encl>,
    /// The metal layers below and above a cut layer.
    below: Option<u16>,
    above: Option<u16>,
    reach: i64,
    unchecked: Vec<String>,
}

/// The rules of the library, compiled for checks over a few shapes.
#[derive(Clone, Debug)]
pub struct LocalRules {
    layers: Vec<LayerCheck>,
}

fn table_lookup(rows: &[i64], v: i64) -> usize {
    rows.partition_point(|&r| r <= v).saturating_sub(1)
}

impl LocalRules {
    /// Compiles `rules`, one entry per layer of `layers` (missing entries have no rules).
    #[must_use]
    #[allow(clippy::too_many_lines, reason = "one arm per kind of rule")]
    pub fn new(layers: &[AccessLayer], rules: &[LayerRules]) -> LocalRules {
        let mut out: Vec<LayerCheck> = Vec::with_capacity(layers.len());
        for (i, l) in layers.iter().enumerate() {
            let mut c = LayerCheck {
                cut: l.class == LayerClass::Cut,
                min_width: i64::from(l.width),
                ..LayerCheck::default()
            };
            if c.cut {
                c.below = neighbour(layers, i, false);
                c.above = neighbour(layers, i, true);
            }
            if let Some(r) = rules.get(i) {
                compile(&mut c, r, &l.name);
            }
            out.push(c);
        }
        LocalRules { layers: out }
    }

    fn check(&self, l: u16) -> Option<&LayerCheck> {
        self.layers.get(usize::from(l))
    }
}

fn neighbour(layers: &[AccessLayer], i: usize, up: bool) -> Option<u16> {
    let is_metal = |k: &usize| layers[*k].class != LayerClass::Cut;
    let found = if up {
        (i + 1..layers.len()).find(is_metal)
    } else {
        (0..i).rev().find(is_metal)
    };
    found.and_then(|k| u16::try_from(k).ok())
}

#[allow(clippy::too_many_lines, reason = "one arm per kind of rule")]
fn compile(c: &mut LayerCheck, r: &LayerRules, name: &str) {
    let d = i64::from;
    if let Some(w) = r.min_width {
        c.min_width = d(w);
    }
    let mut note = |what: &str| c.unchecked.push(format!("{what} on {name}"));
    let mut reach: i64 = 0;
    for s in &r.spacing {
        let min = d(s.min);
        reach = reach.max(min);
        match &s.rule {
            // On a cut layer a plain `SPACING` is the spacing of cuts.
            SpacingRule::Plain if c.cut => c.cuts.push(CutRule {
                min,
                centre: false,
                same_net: false,
            }),
            SpacingRule::Plain => c.plain = c.plain.max(min),
            SpacingRule::Range { lo, hi, then } => match then {
                RangeThen::None => c.ranges.push((d(*lo), d(*hi), min)),
                _ => note("a RANGE spacing with a further clause"),
            },
            SpacingRule::LengthThreshold { max_length, range } => {
                c.thresholds
                    .push((d(*max_length), range.map(|(a, b)| (d(a), d(b))), min));
            }
            SpacingRule::EndOfLine {
                width,
                within,
                parallel,
            } => {
                reach = reach.max(min + d(*within));
                let parallel = parallel.as_ref().map(|p| {
                    reach = reach.max(d(p.space) + d(p.within));
                    (d(p.space), d(p.within), p.two_edges)
                });
                c.eol.push(Eol {
                    space: min,
                    width: d(*width),
                    within: d(*within),
                    parallel,
                });
            }
            SpacingRule::SameNet { pg_only } => {
                if *pg_only {
                    note("SAMENET PGONLY spacing");
                } else {
                    c.same_net = Some(min);
                }
            }
            SpacingRule::NotchLength(_) => note("NOTCHLENGTH"),
            SpacingRule::EndOfNotch { .. } => note("ENDOFNOTCHWIDTH"),
            SpacingRule::Cut {
                center_to_center,
                same_net,
                kind,
            } => match kind {
                CutSpacing::Plain => c.cuts.push(CutRule {
                    min,
                    centre: *center_to_center,
                    same_net: *same_net,
                }),
                CutSpacing::Layer { .. } => note("a cut spacing to another layer"),
                CutSpacing::AdjacentCuts { .. } => note("ADJACENTCUTS cut spacing"),
                CutSpacing::ParallelOverlap => note("PARALLELOVERLAP cut spacing"),
                CutSpacing::Area(_) => note("AREA cut spacing"),
            },
        }
    }
    for t in &r.spacing_tables {
        match t {
            SpacingTable::ParallelRunLength {
                lengths,
                widths,
                spacing,
            } => {
                let sp: Vec<i64> = spacing.iter().map(|&v| d(v)).collect();
                reach = reach.max(sp.iter().copied().max().unwrap_or(0));
                c.prl.push((
                    lengths.iter().map(|&v| d(v)).collect(),
                    widths.iter().map(|&v| d(v)).collect(),
                    sp,
                ));
            }
            SpacingTable::TwoWidths { rows } => {
                let rows: Vec<TwoRow> = rows
                    .iter()
                    .map(|row| {
                        let sp: Vec<i64> = row.spacing.iter().map(|&v| d(v)).collect();
                        reach = reach.max(sp.iter().copied().max().unwrap_or(0));
                        (d(row.width), row.prl.map(d), sp)
                    })
                    .collect();
                c.two.push(rows);
            }
            SpacingTable::Influence { .. } => note("an INFLUENCE spacing table"),
            SpacingTable::Orthogonal { .. } => note("an ORTHOGONAL spacing table"),
        }
    }
    for s in &r.min_step {
        if s.max_edges.is_some() || s.length_sum.is_some() {
            note("MINSTEP with MAXEDGES or LENGTHSUM");
        } else {
            c.steps.push(s.clone());
        }
    }
    for e in &r.enclosure {
        if e.except_extra_cut.is_some() || e.length.is_some() {
            note("ENCLOSURE with EXCEPTEXTRACUT or LENGTH");
            continue;
        }
        c.encl.push(encl_of(e));
    }
    if r.area_um2.is_some() {
        note("AREA (left to the detailed router)");
    }
    if !r.min_enclosed_area.is_empty() {
        note("MINENCLOSEDAREA");
    }
    c.reach = reach;
}

fn encl_of(e: &Enclosure) -> Encl {
    Encl {
        above: e.side.map(|s| matches!(s, EnclosureSide::Above)),
        o1: i64::from(e.overhang1),
        o2: i64::from(e.overhang2),
        width: e.width.map_or(0, i64::from),
    }
}

impl LayerCheck {
    /// The spacing two rectangles of widths `w1` and `w2` with parallel run `prl` need.
    fn spacing(&self, w1: i64, w2: i64, prl: i64) -> i64 {
        let w = w1.max(w2);
        let mut s = self.plain;
        for &(lo, hi, min) in &self.ranges {
            if lo <= w && w <= hi {
                s = s.max(min);
            }
        }
        for &(max, range, min) in &self.thresholds {
            let in_range = range.is_none_or(|(a, b)| a <= w && w <= b);
            if prl < max && in_range {
                s = s.max(min);
            }
        }
        for (lengths, widths, sp) in &self.prl {
            if lengths.is_empty() || widths.is_empty() {
                continue;
            }
            let row = table_lookup(widths, w);
            let col = table_lookup(lengths, prl.max(0));
            if let Some(&v) = sp.get(row * lengths.len() + col) {
                s = s.max(v);
            }
        }
        for rows in &self.two {
            let (a, b) = (w1.min(w2), w);
            let r = rows.partition_point(|x| x.0 <= b).saturating_sub(1);
            let c = rows.partition_point(|x| x.0 <= a).saturating_sub(1);
            if let Some((_, want, sp)) = rows.get(r)
                && want.is_none_or(|p| prl >= p)
                && let Some(&v) = sp.get(c)
            {
                s = s.max(v);
            }
        }
        s
    }
}

/// The parallel run of `a` and `b`: the overlap of their projections along the axis on which
/// they are apart, negative when they do not overlap on it.
fn parallel_run(a: Rect, b: Rect) -> i64 {
    let (gx, gy) = gaps(a, b);
    let over =
        |alo: i32, ahi: i32, blo: i32, bhi: i32| i64::from(ahi.min(bhi)) - i64::from(alo.max(blo));
    if gx > 0 && gy > 0 {
        -gx.min(gy)
    } else if gx > 0 {
        over(a.lo.y, a.hi.y, b.lo.y, b.hi.y)
    } else {
        over(a.lo.x, a.hi.x, b.lo.x, b.hi.x)
    }
}

fn below_dist(a: Rect, b: Rect, s: i64) -> bool {
    let (gx, gy) = gaps(a, b);
    gx * gx + gy * gy < s * s
}

impl AccessRules for LocalRules {
    fn reach(&self, layer: u16) -> Dbu {
        self.check(layer)
            .map_or(0, |c| Dbu::try_from(c.reach).unwrap_or(Dbu::MAX))
    }

    fn first_violation(&self, items: &[Item]) -> Option<Hit> {
        let mut layers: Vec<u16> = items.iter().filter(|i| i.routed).map(|i| i.layer).collect();
        layers.sort_unstable();
        layers.dedup();
        for l in layers {
            let Some(c) = self.check(l) else { continue };
            let hit = if c.cut {
                check_cut(c, l, items)
            } else {
                check_metal(c, l, items)
            };
            if let Some(rule) = hit {
                return Some(Hit { rule, layer: l });
            }
        }
        None
    }

    fn unchecked(&self, layers: &[u16]) -> Vec<String> {
        let mut out = Vec::new();
        for &l in layers {
            if let Some(c) = self.check(l) {
                out.extend(c.unchecked.iter().cloned());
            }
        }
        out
    }
}

/// The rectangles of the polygon of `owner` on the layer that hold the routed shapes.
fn polygon(own: &[Item]) -> Vec<Rect> {
    let mut poly: Vec<Rect> = own.iter().filter(|i| i.routed).map(|i| i.rect).collect();
    let mut rest: Vec<Rect> = own.iter().filter(|i| !i.routed).map(|i| i.rect).collect();
    loop {
        let before = rest.len();
        rest.retain(|&r| {
            if poly.iter().any(|&p| meets(p, r)) {
                poly.push(r);
                false
            } else {
                true
            }
        });
        if rest.len() == before {
            return poly;
        }
    }
}

fn check_metal(c: &LayerCheck, l: u16, items: &[Item]) -> Option<RuleKind> {
    let on: Vec<Item> = items.iter().filter(|i| i.layer == l).copied().collect();
    let mut owners: Vec<u32> = on.iter().filter(|i| i.routed).map(|i| i.owner).collect();
    owners.sort_unstable();
    owners.dedup();
    for o in owners {
        let own: Vec<Item> = on.iter().filter(|i| i.owner == o).copied().collect();
        let routed: Vec<Rect> = own.iter().filter(|i| i.routed).map(|i| i.rect).collect();
        let others: Vec<Rect> = on.iter().filter(|i| i.owner != o).map(|i| i.rect).collect();
        for &a in &routed {
            if others.iter().any(|&b| meets(a, b)) {
                return Some(RuleKind::Short);
            }
        }
        let poly = polygon(&own);
        let fixed: Vec<Rect> = own.iter().filter(|i| !i.routed).map(|i| i.rect).collect();
        let (merged, edges) = if poly.len() > MAX_RECTS {
            (poly.clone(), Vec::new())
        } else {
            let u = Union::new(&poly);
            (u.maximal(), u.edges())
        };
        // A rectangle counts when it holds routed metal and is not the fixed shape alone.
        let new: Vec<Rect> = merged
            .iter()
            .copied()
            .filter(|&m| {
                routed.iter().any(|&a| overlaps(m, a)) && !fixed.iter().any(|&f| contains(f, m))
            })
            .collect();
        for &m in &new {
            if width_of(m) < c.min_width {
                return Some(RuleKind::Width);
            }
            for &b in &others {
                let need = c.spacing(width_of(m), width_of(b), parallel_run(m, b));
                if below_dist(m, b, need) {
                    return Some(RuleKind::Spacing);
                }
            }
        }
        // Metal of the owner that does not touch a new rectangle: the same-net spacing when the
        // layer has one, else the spacing of the layer. This covers the other leg of a U-shaped
        // pin too; a via inside a leg makes no new rectangle and leaves the notch of the cell.
        let own_rects: Vec<Rect> = merged
            .iter()
            .chain(fixed.iter().filter(|b| !poly.contains(b)))
            .copied()
            .collect();
        for &m in &new {
            for &b in own_rects.iter().filter(|&&b| !meets(m, b)) {
                let need = c
                    .same_net
                    .unwrap_or_else(|| c.spacing(width_of(m), width_of(b), parallel_run(m, b)));
                if below_dist(m, b, need) {
                    return Some(RuleKind::Spacing);
                }
            }
        }
        if let Some(rule) = check_edges(c, &edges, &routed, &fixed, &others) {
            return Some(rule);
        }
    }
    None
}

/// True when the edge runs on the outline of a routed rectangle and is not an edge of a fixed
/// shape alone, so this check made it.
fn made_here(e: &Edge, routed: &[Rect], fixed: &[Rect]) -> bool {
    let on = |r: Rect| {
        if e.vertical {
            (r.lo.x == e.pos || r.hi.x == e.pos) && e.lo < r.hi.y && r.lo.y < e.hi
        } else {
            (r.lo.y == e.pos || r.hi.y == e.pos) && e.lo < r.hi.x && r.lo.x < e.hi
        }
    };
    let whole = |r: Rect| {
        if e.vertical {
            (r.lo.x == e.pos || r.hi.x == e.pos) && r.lo.y <= e.lo && e.hi <= r.hi.y
        } else {
            (r.lo.y == e.pos || r.hi.y == e.pos) && r.lo.x <= e.lo && e.hi <= r.hi.x
        }
    };
    routed.iter().any(|&r| on(r)) && !fixed.iter().any(|&r| whole(r))
}

fn check_edges(
    c: &LayerCheck,
    edges: &[Edge],
    routed: &[Rect],
    fixed: &[Rect],
    others: &[Rect],
) -> Option<RuleKind> {
    if c.eol.is_empty() && c.steps.is_empty() {
        return None;
    }
    for e in edges.iter().filter(|e| made_here(e, routed, fixed)) {
        for rule in &c.steps {
            if e.len() < i64::from(rule.length) && step_applies(rule.kind, e) {
                return Some(RuleKind::MinStep);
            }
        }
        for rule in &c.eol {
            if e.lo_convex && e.hi_convex && e.len() < rule.width && eol_hit(e, rule, others) {
                return Some(RuleKind::EndOfLine);
            }
        }
    }
    None
}

fn step_applies(kind: Option<MinStepKind>, e: &Edge) -> bool {
    match kind {
        // A step: one convex and one concave corner.
        None | Some(MinStepKind::Step) => e.lo_convex != e.hi_convex,
        Some(MinStepKind::InsideCorner) => !e.lo_convex && !e.hi_convex,
        Some(MinStepKind::OutsideCorner) => e.lo_convex && e.hi_convex,
    }
}

/// A rectangle from (along, across) ranges, with `vertical` naming the edge direction.
fn region(vertical: bool, along: (i64, i64), across: (i64, i64)) -> [i64; 4] {
    if vertical {
        [across.0, along.0, across.1, along.1]
    } else {
        [along.0, across.0, along.1, across.1]
    }
}

fn hits_region(reg: [i64; 4], others: &[Rect]) -> bool {
    others.iter().any(|r| {
        i64::from(r.lo.x) < reg[2]
            && reg[0] < i64::from(r.hi.x)
            && i64::from(r.lo.y) < reg[3]
            && reg[1] < i64::from(r.hi.y)
    })
}

fn eol_hit(e: &Edge, rule: &Eol, others: &[Rect]) -> bool {
    let (pos, lo, hi) = (i64::from(e.pos), i64::from(e.lo), i64::from(e.hi));
    let forward = if e.outward_up {
        (pos, pos + rule.space)
    } else {
        (pos - rule.space, pos)
    };
    let reg = region(e.vertical, (lo - rule.within, hi + rule.within), forward);
    if !hits_region(reg, others) {
        return false;
    }
    let Some((space, within, two)) = rule.parallel else {
        return true;
    };
    // The sides of the line behind its end.
    let back = if e.outward_up {
        (pos - within, pos)
    } else {
        (pos, pos + within)
    };
    let low = hits_region(region(e.vertical, (lo - space, lo), back), others);
    let high = hits_region(region(e.vertical, (hi, hi + space), back), others);
    if two { low && high } else { low || high }
}

fn check_cut(c: &LayerCheck, l: u16, items: &[Item]) -> Option<RuleKind> {
    let cuts: Vec<Item> = items.iter().filter(|i| i.layer == l).copied().collect();
    for a in cuts.iter().filter(|i| i.routed) {
        for b in &cuts {
            if b.rect == a.rect && b.owner == a.owner {
                continue;
            }
            if meets(a.rect, b.rect) && (b.owner != a.owner || overlaps(a.rect, b.rect)) {
                return Some(if b.owner == a.owner {
                    RuleKind::CutSpacing
                } else {
                    RuleKind::Short
                });
            }
            if cut_too_close(c, a, b) {
                return Some(RuleKind::CutSpacing);
            }
        }
        if let Some(rule) = enclosure_hit(c, a, items) {
            return Some(rule);
        }
    }
    None
}

fn enclosure_hit(c: &LayerCheck, cut: &Item, items: &[Item]) -> Option<RuleKind> {
    for (metal, above) in [(c.below, false), (c.above, true)] {
        let Some(m) = metal else { continue };
        let rules: Vec<Encl> = c
            .encl
            .iter()
            .copied()
            .filter(|e| e.above.is_none_or(|a| a == above))
            .collect();
        if rules.is_empty() {
            continue;
        }
        let own: Vec<Rect> = items
            .iter()
            .filter(|i| i.layer == m && i.owner == cut.owner)
            .map(|i| i.rect)
            .collect();
        let merged = Union::new(&own).maximal();
        let good = merged.iter().filter(|&&r| contains(r, cut.rect)).any(|&r| {
            let w = width_of(r);
            // The rules of the largest width at most `w` apply.
            let best = rules.iter().filter(|e| e.width <= w).map(|e| e.width).max();
            rules
                .iter()
                .filter(|e| Some(e.width) == best)
                .any(|e| encloses(r, cut.rect, e))
        });
        if !good {
            return Some(RuleKind::Enclosure);
        }
    }
    None
}

fn encloses(metal: Rect, cut: Rect, e: &Encl) -> bool {
    let left = i64::from(cut.lo.x) - i64::from(metal.lo.x);
    let right = i64::from(metal.hi.x) - i64::from(cut.hi.x);
    let down = i64::from(cut.lo.y) - i64::from(metal.lo.y);
    let up = i64::from(metal.hi.y) - i64::from(cut.hi.y);
    let (x, y) = (left.min(right), down.min(up));
    (x >= e.o1 && y >= e.o2) || (x >= e.o2 && y >= e.o1)
}

fn cut_too_close(c: &LayerCheck, a: &Item, b: &Item) -> bool {
    let same = a.owner == b.owner;
    let too_close = |r: &CutRule| {
        if r.centre {
            let dx = i64::from(a.rect.lo.x) + i64::from(a.rect.hi.x)
                - i64::from(b.rect.lo.x)
                - i64::from(b.rect.hi.x);
            let dy = i64::from(a.rect.lo.y) + i64::from(a.rect.hi.y)
                - i64::from(b.rect.lo.y)
                - i64::from(b.rect.hi.y);
            dx * dx + dy * dy < 4 * r.min * r.min
        } else {
            below_dist(a.rect, b.rect, r.min)
        }
    };
    // Cuts of one owner take a same-net rule when there is one; else the general rule.
    let has_same = c.cuts.iter().any(|r| r.same_net);
    c.cuts
        .iter()
        .filter(|r| {
            if same && has_same {
                r.same_net
            } else {
                !r.same_net
            }
        })
        .any(too_close)
}
