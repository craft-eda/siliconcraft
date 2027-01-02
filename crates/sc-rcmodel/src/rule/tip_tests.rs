//! What an end adds to metal on the next layer against the plain way, which goes through all metal for each place.

use proptest::prelude::*;

use super::*;
use crate::rule::Rule;
use crate::rule::metal::Rect;
use crate::rule::strips::{Law, Strip, Strips, TERMS, Walk, Worth};
use crate::{Kit, Limits};

/// Places across the wire from -1 to 1, all worth the same.
struct Even;

impl Law for Even {
    fn sides(&self, _: usize, _: &Strip) -> [f64; 2] {
        [0.0; 2]
    }

    fn end(&self, _: &Strip, _: f64) -> f64 {
        0.0
    }

    fn range(&self) -> [f64; 2] {
        [-1.0, 1.0]
    }

    fn up_to(&self, place: f64) -> f64 {
        place.clamp(-1.0, 1.0)
    }
}

/// A process that makes metal wider, by its mask and by that in front of it.
fn silicon([size, gap]: [f64; 2], [own, other]: [Mask; 2]) -> [f64; 2] {
    let of = |m: Mask, by: f64| m.map_or(0.0, |m| by * f64::from(m));
    let more = of(own, 0.01) + of(other, 0.003);
    [size + more, gap - more]
}

fn cuts(all: impl Iterator<Item = [f64; 2]>) -> Vec<f64> {
    let mut all: Vec<f64> = all.flatten().collect();
    all.sort_by(f64::total_cmp);
    all.dedup();
    all
}

/// Each place by itself: to the metal, and the changes of the planes. The metal is cut first.
fn plain(tip: &Near, metal: &[Shape], up_to: fn(f64) -> f64) -> (Vec<f64>, [f64; 2]) {
    let reach = tip.tips.reach();
    let [low, high] = [tip.at - reach, tip.at + reach].map(crate::rule::strips::on_grid);
    let cut = |m: &Shape| Shape {
        along: m.along.map(|y| y.clamp(low, high)),
        ..*m
    };
    let metal: Vec<Shape> = metal.iter().map(cut).collect();
    let (mut out, mut change) = (vec![0.0; metal.len()], [0.0; 2]);
    let limits = [[-1.0, 1.0]].into_iter();
    let across = cuts(
        metal
            .iter()
            .map(|m| m.across.map(|x| x.clamp(-1.0, 1.0)))
            .chain(limits),
    );
    let along = cuts(metal.iter().map(|m| m.along));
    for at in across.windows(2) {
        let worth = up_to(at[1]) - up_to(at[0]);
        let has = |m: &Shape, x: f64| {
            let y = f64::midpoint(at[0], at[1]);
            m.across[0] < y && y < m.across[1] && m.along[0] < x && x < m.along[1]
        };
        // Each row by its parts.
        let mut rows: Vec<Vec<([f64; 2], usize)>> = Vec::new();
        for a in along.windows(2) {
            let x = f64::midpoint(a[0], a[1]);
            let Some(owner) = metal.iter().position(|m| has(m, x)) else {
                continue;
            };
            let part = ([a[0], a[1]], owner);
            match rows.last_mut().filter(|r| r[r.len() - 1].0[1] >= a[0]) {
                Some(r) => r.push(part),
                None => rows.push(vec![part]),
            }
        }
        let range = |r: &Vec<([f64; 2], usize)>| [r[0].0[0], r[r.len() - 1].0[1]];
        let mut near: Option<(f64, Adds)> = None;
        let mut all = 0.0;
        for (i, row) in rows.iter().enumerate() {
            let [a, b] = range(row);
            let (size, place) = (b - a, tip.beyond(f64::midpoint(a, b)));
            let before = i.checked_sub(1).map(|i| &rows[i]);
            let after = rows.get(i + 1);
            let masks = [
                [Some(row[0].1), before.map(|r| r[r.len() - 1].1)],
                [Some(row[row.len() - 1].1), after.map(|r| r[0].1)],
            ];
            let gaps = [
                before.map_or(f64::INFINITY, |r| a - range(r)[1]),
                after.map_or(f64::INFINITY, |r| range(r)[0] - b),
            ];
            let of = |part: [f64; 2]| {
                let mut adds = [0.0; 4];
                for k in [0, 1] {
                    let masks = masks[k].map(|i| i.and_then(|i| metal[i].mask));
                    let acts = silicon([size, gaps[k]], masks);
                    let size = tip.tips.size(tip.reaches, acts).unwrap().unwrap();
                    let spot = tip.tips.spot(&size, place).unwrap();
                    add(
                        &mut adds,
                        spot.adds(part).map(|x| 0.5 * tip.left * worth * x),
                    );
                }
                adds
            };
            let adds = of([0.0, 1.0]);
            all += adds[0];
            for (along, owner) in row {
                let [a, b] = along.map(|x| 0.5 + (tip.beyond(x) - place) / size);
                out[*owner] += of([a.min(b), a.max(b)])[0];
            }
            let far = crate::rule::strips::on_grid(place.abs());
            if near.is_none_or(|(d, _)| far < d) {
                near = Some((far, adds));
            }
        }
        if let Some((_, [_, below, above, sum])) = near {
            change[0] += below;
            change[1] += above;
            change[usize::from(tip.up)] += sum - all;
        }
    }
    (out, change)
}

/// Rectangles on a coarse grid, so that many touch, overlap, or are as far from the end as others.
fn metal() -> impl Strategy<Value = Vec<Shape>> {
    let one = (-14..12_i32, 1..14_i32, -24..24_i32, 1..16_i32, 0..4_u32);
    let one = one.prop_map(|(x, w, y, l, mask)| Shape {
        across: [x, x + w].map(|x| f64::from(x) * 0.1),
        along: [y, y + l].map(|y| f64::from(y) * 0.1),
        mask: (mask > 0).then_some(mask),
    });
    proptest::collection::vec(one, 0..24)
}

/// What places up to one are worth.
struct Of<'a>(&'a mut Worth, &'a Metal, fn(f64) -> f64);

impl Weigh for Of<'_> {
    fn of(&mut self, at: [u32; 2]) -> f64 {
        self.0.between(self.1, at, |x, _| [self.2(x); TERMS])[0]
    }

    fn counts(&mut self, [from, to]: [u32; 2]) -> bool {
        let all = self.1.edges().skip(from as usize);
        let mut all = all.take((to - from) as usize + 1).map(|e| self.2(e.at));
        let first = all.next();
        all.any(|x| Some(x.to_bits()) != first.map(f64::to_bits))
    }
}

/// All places worth the same.
fn even(x: f64) -> f64 {
    Even.up_to(x)
}

/// Places worth more and less than nothing, as they are where sides act out differently far. Many of them together are
/// worth nothing.
fn mixed(x: f64) -> f64 {
    0.2 * (70.0 * x.clamp(-1.0, 1.0)).round().rem_euclid(5.0)
}

/// What an end of a wire gives to some metal and takes from the planes.
fn charges(tip: &Near, metal: &[Shape], worth: fn(f64) -> f64) -> (Vec<f64>, [f64; 2]) {
    let rects: Vec<Rect> = metal
        .iter()
        .map(|m| Rect {
            across: m.across,
            along: m.along,
        })
        .collect();
    let mut strips = Strips::default();
    strips.set(&rects);
    strips.measure();
    let (mut rows, mut work, mut places) = (Metal::default(), Work::default(), Worth::default());
    Walk::default().rows(&strips, &Even, &mut rows);
    places.set(&rows);
    let mut out = vec![0.0; metal.len()];
    let mut of = Of(&mut places, &rows, worth);
    let mut silicon = |size, masks| Ok(silicon(size, masks));
    let change = tip
        .charges(&rows, &mut of, (metal, &mut silicon), (&mut work, &mut out))
        .unwrap();
    (out, change)
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(1000))]

    #[test]
    fn an_end_is_the_plain_way(metal in metal(), start: bool, up: bool, at in -4..4_i32, by: bool) {
        let kit = Kit::read(
            include_bytes!("../../tests/data/made-up.json"),
            &Limits::default(),
        ).unwrap();
        let rule = Rule::new(&kit, Some("typical")).unwrap();
        let l = rule.model(rule.layer("m3").unwrap()).unwrap();
        let tip = Near {
            tips: l.tips[usize::from(up)].as_ref().unwrap(),
            reaches: &l.reaches[&(up, false, false)],
            up,
            left: 0.7,
            start,
            at: f64::from(at) * 0.1,
        };
        let worth = if by { even } else { mixed };
        let (out, change) = charges(&tip, &metal, worth);
        let (wanted, planes) = plain(&tip, &metal, worth);
        let most = wanted.iter().chain(&planes).fold(1e-3, |m: f64, x| m.max(x.abs()));
        for (a, b) in out.iter().zip(&wanted).chain(change.iter().zip(&planes)) {
            prop_assert!((a - b).abs() < 1e-11 * most, "{out:?} {change:?} {wanted:?} {planes:?}");
        }
        // Not everything may be nothing.
        prop_assert!(!by || metal.len() < 20 || wanted.iter().any(|x| x.abs() > 1e-6));
    }

    /// Metal further away than an end sees changes no bit: rows of its own, what stands in front of a long row, and what
    /// makes that longer, with sides at the same places and between them.
    #[test]
    fn metal_further_away_changes_no_bit(
        near in metal(),
        far in metal(),
        start: bool,
        up: bool,
        past: bool,
        at in -4..4_i32,
    ) {
        let kit = Kit::read(
            include_bytes!("../../tests/data/made-up.json"),
            &Limits::default(),
        ).unwrap();
        let rule = Rule::new(&kit, Some("typical")).unwrap();
        let l = rule.model(rule.layer("m3").unwrap()).unwrap();
        let tip = Near {
            tips: l.tips[usize::from(up)].as_ref().unwrap(),
            reaches: &l.reaches[&(up, false, false)],
            up,
            left: 0.7,
            start,
            at: f64::from(at) * 0.1,
        };
        let reach = tip.tips.reach();
        // Some of the near metal goes on past the distance.
        let mut metal = near;
        for m in metal.iter_mut().step_by(3) {
            let to = if past { tip.at + reach + 1.0 } else { tip.at - reach - 1.0 };
            m.along = [m.along[0].min(to), m.along[1].max(to)];
        }
        let (wanted, planes) = charges(&tip, &metal, even);
        let count = metal.len();
        let edge = if past { tip.at + reach } else { tip.at - reach };
        metal.extend(far.iter().map(|m| {
            // From the place where the distance ends on, or where the long ones do.
            let size = m.along[1] - m.along[0];
            let from = f64::midpoint(m.along[0], 2.4);
            let along = if past { [edge + from, edge + from + size] } else { [edge - from - size, edge - from] };
            Shape { along, across: m.across.map(|x| x + 0.03), ..*m }
        }));
        let (out, change) = charges(&tip, &metal, even);
        let bits = |x: &[f64]| x.iter().map(|x| x.to_bits()).collect::<Vec<_>>();
        prop_assert_eq!(bits(&out[..count]), bits(&wanted));
        prop_assert_eq!(bits(&change), bits(&planes));
        prop_assert!(out[count..].iter().all(|x| x.abs() <= 0.0));
    }
}
