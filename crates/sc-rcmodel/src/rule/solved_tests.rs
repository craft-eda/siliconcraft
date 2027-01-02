//! At a place that was solved the rule gives what was solved there.

use std::collections::BTreeMap;

use super::load::SMALL;
use super::sort::{Change, Entry, Plane as Behind, Role, Stops, Tip};
use super::tip::{FAR, PAST};
use super::walls::{Counts, Walls};
use super::*;
use crate::content::{ByMasks, Content, Damage, Grid, Quantity, Sizes, Table, TableAxis};

/// What a process does to all walls of a layer, whatever is drawn.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Same {
    damage: f64,
    bottom: f64,
    factor: f64,
}

/// A table that has one value for all wires. Others are there for wires that are far too narrow, so that the largest and the
/// least value stay what they are.
fn table(other: [f64; 2], one: f64) -> Table {
    Table::Grid(Grid {
        axes: vec![TableAxis {
            name: Quantity::Width,
            sizes: Sizes::Drawn,
            points: vec![1e-6, 2e-6, 3e-6],
        }],
        values: vec![other[0], other[1], one],
        strict: false,
    })
}

/// The file with a process that leaves every wire as it is drawn, and does the same to all walls of one layer.
fn with(c: &Content, layer: &str, span: Span, same: Same) -> Kit {
    let mut c = c.clone();
    for (_, l) in &mut c.layers {
        (l.width, l.spacing) = ([Some(1e-5), None], 1e-5);
    }
    for (_, set) in &mut c.geometry {
        for (name, m) in &mut set.metals {
            (m.bias, m.thickness_change, m.line_ends) = (Vec::new(), None, None);
            if name != layer {
                continue;
            }
            if let Some(d) = &mut m.damage {
                *d = Damage {
                    side: table(span.damage, same.damage),
                    ..d.clone()
                };
            }
            if m.bottom_move.is_some() {
                m.bottom_move = Some(table([span.bottom; 2], same.bottom));
            }
            m.mask_factor = Some(vec![ByMasks {
                pairs: None,
                table: Table::Number(same.factor),
            }]);
        }
    }
    let digests: Vec<_> = c
        .capacitance
        .iter()
        .map(|(_, s)| crate::solved_for(&c, &s.geometry).unwrap())
        .collect();
    for ((_, s), digest) in c.capacitance.iter_mut().zip(digests) {
        s.solved_for = digest;
    }
    Kit::new(c).unwrap()
}

/// How many places agree, and those that do not.
#[derive(Debug, Default)]
struct Score {
    right: BTreeMap<&'static str, usize>,
    wrong: Vec<String>,
    /// How much of the tolerance of a solver the two may be apart, above what rounding does. Between far neighbours the rule
    /// takes no more charge with two of them than with one, and where there is hardly any, solved values are not so.
    slack: f64,
}

impl Score {
    fn add(
        &mut self,
        kind: &'static str,
        what: &str,
        [found, want]: [[f64; 4]; 2],
        [total, asked]: [f64; 2],
    ) {
        let near = |(a, b): (&f64, &f64)| (a - b).abs() <= (1e-6 + self.slack * asked) * total;
        if found.iter().zip(&want).all(near) {
            *self.right.entry(kind).or_default() += 1;
        } else {
            let text = format!("{kind} {what}: {found:?} for {want:?}");
            self.wrong.push(text);
        }
    }
}

/// What goes to both planes as one number, where only that is known.
fn together(is_one: bool, all: [[f64; 4]; 2]) -> [[f64; 4]; 2] {
    all.map(|[left, right, below, above]| {
        if is_one {
            [left, right, below + above, 0.0]
        } else {
            [left, right, below, above]
        }
    })
}

/// A plate on the second and on the third layer of each side that has so many.
fn plates(layers: [usize; 2]) -> ([Second<'static>; 2], [Third; 2]) {
    let second = |n| {
        if n > 1 {
            Second::Share(1.0)
        } else {
            Second::NoLayer
        }
    };
    let third = |n| {
        if n > 2 {
            Third::Share(1.0)
        } else {
            Third::NoLayer
        }
    };
    (layers.map(second), layers.map(third))
}

struct Asker<'a> {
    content: &'a Content,
    corner: &'a str,
    layer: usize,
    span: Span,
    /// The rules for processes that were needed.
    known: Vec<(Same, Rule)>,
}

impl Asker<'_> {
    fn rule(&mut self, same: Same) -> &Rule {
        let at = self.known.iter().position(|(s, _)| *s == same);
        let at = at.unwrap_or_else(|| {
            let name = &self.content.layers[self.layer].0;
            let kit = with(self.content, name, self.span, same);
            let rule = Rule::new(&kit, Some(self.corner)).unwrap();
            self.known.push((same, rule));
            self.known.len() - 1
        });
        &self.known[at].1
    }

    fn wire(&self, width: f64, gap: f64, count: u8) -> Wire {
        let mask = self.content.layers[self.layer].1.masks.first().copied();
        let beside = Some(Beside {
            spacing: gap,
            width,
            mask,
        });
        Wire {
            layer: id(self.layer),
            width,
            mask,
            sides: [(count > 1).then_some(beside), (count > 0).then_some(beside)]
                .map(Option::flatten),
        }
    }

    /// Parallel wires between two planes.
    fn wires(
        &mut self,
        (change, planes, count): (Change, [Behind; 2], u8),
        e: &Entry,
        plain: Option<[f64; 4]>,
        score: &mut Score,
    ) {
        let Some(want) = e.charge else { return };
        let [width, gap, factor, ..] = e.at;
        let count_ = f64::from(count);
        let total = |c: &[f64; 4]| c[0] + c[1] + count_ * c[2];
        let [least, most] = self.span.damage;
        let room = if count > 0 { 0.5 * gap } else { f64::INFINITY };
        let here = [least, most].map(|d| d.min(room));
        let mut same = Same {
            damage: least,
            bottom: 0.0,
            factor: 1.0,
        };
        match change {
            Change::Plain => {}
            Change::Half => same.damage = f64::midpoint(here[0], here[1]),
            Change::Full => same.damage = here[1],
            Change::Down => same.bottom = self.span.bottom,
            Change::Between => same.factor = factor,
            // No process makes the neighbours wider than the wire, or lower, and nothing else.
            Change::Thin | Change::Wide | Change::Beside => return,
        }
        if plain.is_none() {
            // The curves go over a point without a result.
            *score.right.entry("without").or_default() += 1;
            return;
        }
        // What is next to nothing is not scaled by what a change makes of it.
        if let Some(plain) = plain.filter(|_| change != Change::Plain) {
            let small = |with: f64, without: f64| with.min(without) < 2.0 * SMALL * total(&plain);
            let sums = (plain[0] + plain[1], want[0] + want[1]);
            let each = (0..3).any(|k| plain[k] > 0.0 && small(plain[k], want[k]));
            if each || small(sums.0, sums.1) {
                return;
            }
        }
        let wire = self.wire(width, if count > 0 { gap } else { f64::INFINITY }, count);
        let layer = self.layer;
        let rule = self.rule(same);
        let mut p = Prepared::default();
        rule.prepare(&wire, &mut p).unwrap();
        let found = p.between(rule.model(id(layer)).unwrap(), planes);
        // A point without a result beside this one takes the answer with it.
        let found = match found {
            Err(e) if e.kind.word() == "unsolved" => {
                *score.right.entry("without").or_default() += 1;
                return;
            }
            other => other.unwrap().each,
        };
        let side = |k: u8| if count >= k { want[2] } else { 0.0 };
        let what = format!("{change:?} {planes:?} {count} at {:?}", &e.at[..3]);
        score.add(
            "wires",
            &what,
            // Damage changes what goes to both planes by one factor.
            together(
                matches!(change, Change::Half | Change::Full),
                [found, [side(2), side(1), want[0], want[1]]],
            ),
            [total(&want), e.asked],
        );
    }

    /// An end between planes, with what goes on taken off.
    fn end(&mut self, count: u8, full: &Entry, stop: &Entry, score: &mut Score) {
        let (at, asked) = (stop.at, stop.asked);
        let (Some(full), Some(stop)) = (full.charge, stop.charge) else {
            return;
        };
        let want: [f64; 3] = std::array::from_fn(|k| stop[k] - 0.5 * full[k]);
        let same = Same {
            damage: self.span.damage[0],
            bottom: 0.0,
            factor: 1.0,
        };
        let wire = self.wire(at[0], at[1], count);
        let rule = self.rule(same);
        let (mut p, mut scratch) = (Prepared::default(), Scratch::default());
        rule.prepare(&wire, &mut p).unwrap();
        let open = |side: Side| {
            let all = rule.planes(wire.layer, side);
            let layers = all.iter().flatten();
            layers.filter(|p| matches!(p, Plane::Layer(_))).count()
        };
        let (below, above) = (open(Side::Below), open(Side::Above));
        let (second, third) = plates([below, above]);
        let around = Around {
            first: [First::Nothing; 2],
            second,
            third,
        };
        rule.per_um(&mut p, &around, 5.0, &mut scratch).unwrap();
        let end = Stop {
            at: At::End,
            width: at[0],
            run: 5.0,
            ahead: None,
            metal: &[],
            stops: [false; 2],
        };
        let found = rule.end(&mut p, wire.mask, &end, &mut scratch).unwrap();
        let [low, high] = found.planes.map(|p| p.iter().sum::<f64>());
        let side = |k: u8| if count >= k { want[2] } else { 0.0 };
        score.add(
            "ends",
            &format!("{count} at {:?}", &at[..2]),
            // With one layer on a side the pattern has a plate there, and the question nothing: all of it goes to the other side.
            together(
                below == 1 || above == 1,
                [
                    [found.beside[0], found.beside[1], low, high],
                    [side(2), side(1), want[0], want[1]],
                ],
            ),
            [full.iter().sum(), asked],
        );
    }

    /// An end near crossing wires with the piece before it, as far as the rule takes what was solved as it is: where the
    /// wire next to the end is a solved place for the gaps on both sides of it.
    fn near(&mut self, t: &Tip, score: &mut Score) {
        let Some((charges, planes)) = &t.charge else {
            return;
        };
        let same = Same {
            damage: self.span.damage[0],
            bottom: 0.0,
            factor: 1.0,
        };
        let wire = self.wire(t.width, f64::INFINITY, 0);
        let mask = self.content.layers[t.next].1.masks.first().copied();
        let rule = self.rule(same);
        let model = rule.model(wire.layer).unwrap();
        let (here, there) = (usize::from(t.up), usize::from(!t.up));
        // With one layer above, the pattern has a plate there, which no question has without an answer of its own.
        if !t.up && model.sides[there].len() == 1 {
            *score.right.entry("without").or_default() += 1;
            return;
        }
        let far = |w: &([f64; 2], usize)| (f64::midpoint(w.0[0], w.0[1]) - t.length).abs();
        let order = |a: &usize, b: &usize| far(&t.wires[*a]).total_cmp(&far(&t.wires[*b]));
        let next = (0..t.wires.len()).min_by(order).unwrap();
        // The rule takes no more from a wire that is too far from the end.
        let lone = match &model.tips[here] {
            Ok(tips) => tips.single(),
            // A pattern without a result takes its whole side with it.
            Err(e) => {
                assert_eq!(e.kind.word(), "unsolved", "{e}");
                *score.right.entry("without").or_default() += 1;
                return;
            }
        };
        let place = f64::midpoint(t.wires[next].0[0], t.wires[next].0[1]) - t.length;
        let last = model.reaches[&(t.up, false, false)].last();
        let gap = |k: Option<usize>, n: usize| {
            let (a, b) = (t.wires.get(k?)?.0, t.wires.get(n)?.0);
            Some((b[0] - a[1]).min(last))
        };
        let gaps = [gap(next.checked_sub(1), next), gap(Some(next), next + 1)];
        let [low, high] = gaps.map(|g| g.unwrap_or(last));
        let alone = t.wires.iter().filter(|w| w.1 == t.wires[next].1).count() == 1;
        if (low - high).abs() > 1e-6 || !alone || !(-FAR * lone..PAST * lone).contains(&place) {
            *score.right.entry("without").or_default() += 1;
            return;
        }
        let shape = |w: &([f64; 2], usize)| Shape {
            across: [-1e3, 1e3],
            along: w.0,
            mask,
        };
        let metal: Vec<Shape> = t.wires.iter().map(shape).collect();
        let sides = [0, 1].map(|k: usize| model.sides[k].len());
        let (second, third) = plates(sides);
        let mut first = [First::Nothing; 2];
        first[here] = First::Metal(&metal);
        let around = Around {
            first,
            second,
            third,
        };
        let end = Stop {
            at: At::End,
            width: t.width,
            run: t.length,
            ahead: None,
            metal: &[],
            stops: [false; 2],
        };
        let (mut p, mut scratch) = (Prepared::default(), Scratch::default());
        rule.prepare(&wire, &mut p).unwrap();
        let piece = rule
            .per_um(&mut p, &around, t.length, &mut scratch)
            .unwrap();
        let run = t.length * piece.planes[here][0] * scratch.next[here][next];
        let end = rule.end(&mut p, wire.mask, &end, &mut scratch).unwrap();
        let own = run + scratch.ends[here][next];
        let [found, more] = [&piece.planes, &end.planes].map(|p| p.map(|p| p.iter().sum::<f64>()));
        let all = [0, 1].map(|k: usize| t.length * found[k] + more[k]);
        let crossing: f64 = charges.iter().sum();
        // What the other wires of the pattern have by themselves comes from other patterns.
        score.add(
            "near",
            &format!("{} at {:?}", ["below", "above"][here], t.wires[next].0),
            [
                [own, 0.0, all[here], all[there]],
                [
                    charges[t.wires[next].1],
                    0.0,
                    crossing + planes[here],
                    planes[there],
                ],
            ]
            // What is left for nothing above goes to the planes below.
            .map(|all| together(t.up && t.planes[1].is_none(), [all; 2])[0]),
            [crossing + planes[0] + planes[1], 0.0],
        );
    }
}

/// Every pattern of a cut at its own gaps and on its own pin. The process stays as it is, as all sizes of a pattern are met
/// without it: a gap by being the smallest one or far away, and a pin by acting as wide and as long as it is in silicon.
fn cut_places(c: &Content, corner: &str, score: &mut Score) {
    let rule = Rule::new(&Kit::new(c.clone()).unwrap(), Some(corner)).unwrap();
    for (i, via) in rule.vias.iter().enumerate() {
        let all = || via.cuts.iter();
        for w in all() {
            let Ok(want) = w.adds else {
                *score.right.entry("without").or_default() += 1;
                continue;
            };
            let name = &c.vias[i].0;
            let drawn = via.sizes.iter().flatten().find(|size| {
                let made = via.bias.as_ref().map_or(Ok(**size), |b| cut(b, **size));
                is_cut(w.size, made.unwrap())
            });
            let drawn = *drawn.unwrap_or_else(|| panic!("{name}: a pattern of no drawn cut"));
            let like = all().filter(|o| is_cut(o.size, w.size) && o.place.counts == w.place.counts);
            let sum = |w: &Walls| w.place.gaps[0] + w.place.gaps[1];
            let least = like.map(sum).fold(f64::INFINITY, f64::min);
            // The far neighbours are several times as far as the close ones, which differ by what the process does.
            let gaps = if sum(w) > 2.0 * least {
                [f64::INFINITY; 2]
            } else {
                rule.least_gaps(via).unwrap()
            };
            let p = w.place;
            let pin = (p.counts != Counts::All).then_some(Pin {
                above: p.counts == Counts::NotAbove,
                covers: 1.0,
                frame: 1.0,
                width: p.width,
                past: [p.past; 2],
            });
            let around = AroundCut {
                gaps: gaps.map(|g| [g; 2]),
                pin,
                ..AroundCut::NOTHING
            };
            let id = ViaId(u16::try_from(i).unwrap());
            let found = rule.cut(id, drawn, &around).map_or(f64::NAN, |f| f.0);
            score.add(
                "cuts",
                &format!("{name} {drawn:?} {p:?}"),
                [[found, 0.0, 0.0, 0.0], [want, 0.0, 0.0, 0.0]],
                [want.abs(), 0.0],
            );
        }
    }
}

/// Every place of the patterns for parallel wires, for ends and for cuts that a process can lead to.
fn ask(c: &Content, corner: &str, slack: f64) -> Score {
    let chosen = find(&c.corners, corner).unwrap();
    let geometry = Geometry::new(&c.geometry, &chosen.geometry).unwrap();
    let all = c.layers.iter().map(|(name, _)| geometry.metal(name));
    let spans: Vec<Span> = all.map(|m| m.map_or_else(Span::default, span)).collect();
    let found = sort(c, chosen, &Sorter::new(c, &geometry, spans.clone())).unwrap();
    let mut askers: BTreeMap<usize, Asker> = BTreeMap::new();
    let mut score = Score {
        slack,
        ..Score::default()
    };
    for (role, entries) in &found.records {
        let (Role::Wires { layer, .. } | Role::End { layer, .. }) = role else {
            continue;
        };
        let asker = askers.entry(*layer).or_insert_with(|| Asker {
            content: c,
            corner,
            layer: *layer,
            span: spans[*layer],
            known: Vec::new(),
        });
        let like = |role: Role, e: &Entry, n: usize| {
            let all = found.records.get(&role)?;
            let same = |o: &&Entry| (0..n).all(|k| o.at[k].total_cmp(&e.at[k]).is_eq());
            all.iter().find(same).copied()
        };
        for e in entries {
            match *role {
                Role::Wires {
                    layer,
                    change,
                    planes,
                    count,
                } => {
                    let plain = Role::Wires {
                        layer,
                        change: Change::Plain,
                        planes,
                        count,
                    };
                    let plain = like(plain, e, 2).and_then(|p| p.charge);
                    asker.wires((change, planes, count), e, plain, &mut score);
                }
                Role::End {
                    layer,
                    stops: Stops::Own,
                    planes,
                    count,
                } => {
                    let full = Role::End {
                        layer,
                        stops: Stops::None,
                        planes,
                        count,
                    };
                    if let Some(full) = like(full, e, 2) {
                        asker.end(count, &full, e, &mut score);
                    }
                }
                _ => {}
            }
        }
    }
    for t in &found.tips {
        if let Some(asker) = askers.get_mut(&t.layer) {
            asker.near(t, &mut score);
        }
    }
    cut_places(c, corner, &mut score);
    score
}

/// Breaks when a correction is not the whole one at a place that was solved with it. In the corner `damaged` the gap leaves
/// room for a part of the damage only.
#[test]
fn a_solved_place_comes_back() {
    let text = include_bytes!("../../tests/data/made-up.json");
    let kit = Kit::read(text, &crate::Limits::default()).unwrap();
    for (corner, _) in &kit.content().corners {
        let score = ask(kit.content(), corner, 0.0);
        assert_eq!(score.wrong, Vec::<String>::new(), "{corner}");
        assert!(
            score.right["wires"] > 900 && score.right["without"] < 60 && score.right["ends"] > 4,
            "{corner}: {:?}",
            score.right
        );
    }
}

/// The same with the tolerance of a solver, for the file that `MODEL` names, or the made-up one.
#[test]
fn a_solved_place_of_a_file_comes_back() {
    let made_up = || include_bytes!("../../tests/data/made-up.json").to_vec();
    let text = std::env::var("MODEL").map_or_else(|_| made_up(), |f| std::fs::read(f).unwrap());
    let kit = Kit::read(&text, &crate::Limits::default()).unwrap();
    for (corner, _) in &kit.content().corners {
        let score = ask(kit.content(), corner, 1.0);
        println!("{corner}: {:?}, {} wrong", score.right, score.wrong.len());
        assert_eq!(score.wrong, Vec::<String>::new(), "{corner}");
        assert!(
            ["wires", "ends", "near", "cuts"]
                .iter()
                .all(|k| score.right.contains_key(k)),
            "{corner}"
        );
    }
}
