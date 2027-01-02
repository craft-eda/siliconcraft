//! The share of a second layer against the plain way from the page, which goes through all metal for each place.

use proptest::prelude::*;

use super::*;
use crate::rule::strips::{Edge, Mine, Piece, Row, Rows, TERMS, Worth};

#[derive(Default)]
struct Plain {
    cuts: Vec<f64>,
    places: Vec<f64>,
    runs: Vec<Run>,
    row: Vec<Run>,
}

/// Metal without a gap: its two ends, and the rectangle at each.
#[derive(Clone, Copy, Debug)]
struct Run {
    /// The place in the other direction that it is at.
    at: [f64; 2],
    ends: [f64; 2],
    /// The ends further out.
    acts: [f64; 2],
}

fn order(all: &mut Vec<f64>) {
    all.sort_unstable_by(f64::total_cmp);
    all.dedup();
}

/// Joins what touches and moves each end out by half of the reach or of the gap, whichever is less.
fn join(row: &mut Vec<Run>, reach: f64) {
    row.sort_unstable_by(|a, b| a.ends[0].total_cmp(&b.ends[0]));
    row.dedup_by(|next, last| {
        let touches = next.ends[0] <= last.ends[1];
        if touches {
            last.ends[1] = last.ends[1].max(next.ends[1]);
        }
        touches
    });
    for i in 0..row.len() {
        let before = i.checked_sub(1).and_then(|k| row.get(k)).map(|r| r.ends[1]);
        let after = row.get(i + 1).map(|r| r.ends[0]);
        let Some(r) = row.get_mut(i) else { continue };
        let [a, b] = r.ends;
        let out = |gap: f64| 0.5 * within(reach, gap);
        r.acts = [
            a - out(before.map_or(f64::INFINITY, |x| a - x)),
            b + out(after.map_or(f64::INFINITY, |x| x - b)),
        ];
    }
}

fn is_over(s: [f64; 2], [a, b]: [f64; 2]) -> bool {
    s[0] <= a && b <= s[1]
}

/// The rectangle that has the metal at a place, or the nearest one of a row that reaches there.
fn owner(metal: &[Rect], across: [f64; 2], along: [f64; 2], run: [f64; 2]) -> Option<usize> {
    let middle = f64::midpoint(across[0], across[1]);
    let inside = middle.clamp(run[0], run[1]);
    let fits = |m: &Rect| {
        let [a, b] = m.across;
        // The sides of a run belong to the metal there.
        is_over(m.along, along) && a <= inside && inside <= b
    };
    metal.iter().position(fits)
}

/// The share as the page tells it: for each place across the wire all metal along it.
fn plain(metal: &[Rect], length: f64, height: f64, reach: f64) -> (f64, Vec<f64>) {
    let mut s = Plain::default();
    let mut parts = vec![0.0; metal.len()];
    s.cuts.clear();
    s.cuts.extend(metal.iter().flat_map(|m| m.along));
    order(&mut s.cuts);
    s.runs.clear();
    for cut in s.cuts.windows(2) {
        let at = [cut[0], cut[1]];
        let here = metal.iter().filter(|m| is_over(m.along, at));
        s.row.clear();
        s.row.extend(here.map(|m| Run {
            at,
            ends: m.across,
            acts: m.across,
        }));
        join(&mut s.row, reach);
        s.runs.append(&mut s.row);
    }
    s.places.clear();
    s.places.extend(s.runs.iter().flat_map(|r| r.acts));
    // A place has one owner, so the sides of the rectangles are cuts as well.
    s.places.extend(metal.iter().flat_map(|m| m.across));
    order(&mut s.places);
    let mut sum = 0.0;
    for place in s.places.windows(2) {
        let here = [place[0], place[1]];
        let weight = part(here[1] / height) - part(here[0] / height);
        if weight <= 0.0 {
            continue;
        }
        s.row.clear();
        let rows = s.runs.iter().filter(|r| is_over(r.acts, here));
        s.row.extend(rows.map(|r| Run {
            at: r.ends,
            ends: r.at,
            acts: r.at,
        }));
        // Two ends that are close act a little further than their gap. Such a row still covers the place once.
        s.row.dedup_by(|next, last| is_over(last.ends, next.ends));
        // What each row covers by itself goes to its metal, and what an end adds to that at the end.
        let on = |a: f64, b: f64| (b.clamp(0.0, length) - a.clamp(0.0, length)).max(0.0);
        for i in 0..s.row.len() {
            let Some(r) = s.row.get(i).copied() else {
                continue;
            };
            let gap = |x: Option<f64>| x.unwrap_or(f64::INFINITY);
            let before = i.checked_sub(1).and_then(|k| s.row.get(k));
            let before = gap(before.map(|b| r.ends[0] - b.ends[1]));
            let after = gap(s.row.get(i + 1).map(|a| a.ends[0] - r.ends[1]));
            let low = r.ends[0] - 0.5 * within(reach, before);
            let high = r.ends[1] + 0.5 * within(reach, after);
            let covered = weight * on(low, high) / length;
            sum += covered;
            if let Some(p) = owner(metal, here, r.ends, r.at).and_then(|i| parts.get_mut(i)) {
                *p += covered;
            }
        }
    }
    if sum > 1.0 {
        for p in &mut parts {
            *p /= sum;
        }
    }
    (sum.min(1.0), parts)
}

/// Across the wire beyond all that counts. The plain way finds no owner for metal without an end there.
const OUTSIDE: f64 = 1e3;

/// On a grid, so that sides touch and are equal. Some rectangles have no width and some no length.
fn rect(size: i32) -> impl Strategy<Value = Rect> {
    let place = |most: i32| (-size..size, 0..most);
    (place(size / 2), place(size), 0..8).prop_map(move |((x, w), (y, l), kind)| {
        let at = |a: i32, b: i32| [0.25 * f64::from(a), 0.25 * f64::from(a + b)];
        let everywhere = [f64::NEG_INFINITY, f64::INFINITY];
        Rect {
            across: if kind == 0 {
                [-OUTSIDE, OUTSIDE]
            } else {
                at(x, w)
            },
            along: if kind == 1 {
                everywhere
            } else {
                at(y + size / 2, l)
            },
        }
    })
}

/// Any sizes at all.
fn free() -> impl Strategy<Value = Rect> {
    (-4.0..4.0, 0.0..2.0, -3.0..6.0, 0.0..5.0).prop_map(|(x, w, y, l)| Rect {
        across: [x, x + w],
        along: [y, y + l],
    })
}

fn new(metal: &[Rect], [length, height, reach]: [f64; 3], s: &mut Scratch) -> (f64, Vec<f64>) {
    let sum = share(metal, length, height, reach, 1, s);
    (sum, s.parts[1].clone())
}

fn compare(metal: &[Rect], sizes: [f64; 3]) -> Result<(), TestCaseError> {
    const NEAR: f64 = 1e-12;
    let mut s = Scratch::default();
    let (sum, parts) = new(metal, sizes, &mut s);
    let (wanted, wanted_parts) = plain(metal, sizes[0], sizes[1], sizes[2]);
    prop_assert!((sum - wanted).abs() < NEAR, "{sum} {wanted}");
    for (i, (a, b)) in parts.iter().zip(&wanted_parts).enumerate() {
        prop_assert!((a - b).abs() < NEAR, "part {i}: {a} {b}");
    }
    // The memory of a question has no say in the next one.
    let again = new(metal, sizes, &mut s);
    prop_assert_eq!(sum.to_bits(), again.0.to_bits());
    // Neither has the order of the metal in the sum.
    let mut turned = metal.to_vec();
    turned.reverse();
    prop_assert_eq!(sum.to_bits(), new(&turned, sizes, &mut s).0.to_bits());
    turned.sort_by(|a, b| a.across[1].total_cmp(&b.across[1]));
    prop_assert_eq!(sum.to_bits(), new(&turned, sizes, &mut s).0.to_bits());
    Ok(())
}

fn sizes() -> impl Strategy<Value = [f64; 3]> {
    let reach = prop_oneof![Just(0.0), 0.01..0.2, 0.2..6.0];
    (0.3..6.0, 0.2..3.0, reach).prop_map(|(length, height, reach)| [length, height, reach])
}

proptest! {
    #[test]
    fn metal_on_a_grid_is_as_on_the_page(all in prop::collection::vec(rect(10), 0..24), sizes in sizes()) {
        compare(&all, sizes)?;
    }

    #[test]
    fn much_metal_is_as_on_the_page(all in prop::collection::vec(rect(40), 60..160), sizes in sizes()) {
        compare(&all, sizes)?;
    }

    #[test]
    fn any_metal_is_as_on_the_page(all in prop::collection::vec(free(), 0..40), sizes in sizes()) {
        compare(&all, sizes)?;
    }
}

/// Metal over everything is a plate, and each part has an owner: the first one in the list where two are.
#[test]
fn metal_without_an_end_has_its_part() {
    let all = [f64::NEG_INFINITY, f64::INFINITY];
    let rect = |across, along| Rect { across, along };
    let mut s = Scratch::default();
    let near = |a: f64, b: f64| (a - b).abs() < 1e-12;
    for reach in [0.0, 0.3, 20.0] {
        let sizes = [2.0, 0.5, reach];
        let (sum, parts) = new(&[rect(all, all)], sizes, &mut s);
        assert!(near(sum, 1.0) && near(parts[0], 1.0), "{sum} {parts:?}");
        let (sum, parts) = new(&[rect([0.0, 0.5], all), rect(all, all)], sizes, &mut s);
        assert!(
            near(sum, 1.0) && near(parts[0], part(1.0)),
            "{sum} {parts:?}"
        );
        assert!(near(parts[1], 1.0 - part(1.0)), "{parts:?}");
        // Without a width there is an end on both sides, and without a length nothing.
        let (sum, parts) = new(
            &[rect([0.1, 0.1], all), rect(all, [1.0, 1.0])],
            sizes,
            &mut s,
        );
        let wide = part((0.1 + 0.5 * reach) / 0.5) - part((0.1 - 0.5 * reach) / 0.5);
        assert!(near(sum, wide) && near(parts[0], wide), "{sum} {wide}");
        assert!(parts[1].abs() <= 0.0);
    }
    assert_eq!(new(&[], [2.0, 0.5, 0.3], &mut s), (0.0, vec![]));
}

/// The length along the wire of the metal at a place, from a place of it on: the plain way.
fn long(metal: &[Rect], x: f64, y: f64) -> f64 {
    let there = |r: &&Rect| r.across[0] < x && x < r.across[1] && r.along[0] < r.along[1];
    let all: Vec<[f64; 2]> = metal.iter().filter(there).map(|r| r.along).collect();
    let mut run = [y, y];
    loop {
        let before = run;
        for a in &all {
            if a[0] <= run[1] && run[0] <= a[1] {
                run = [run[0].min(a[0]), run[1].max(a[1])];
            }
        }
        if before.map(f64::to_bits) == run.map(f64::to_bits) {
            return run[1] - run[0];
        }
    }
}

fn check_lengths(metal: &[Rect]) -> Result<(), TestCaseError> {
    let mut strips = Strips::default();
    strips.set(metal);
    strips.measure();
    prop_assert_eq!(strips.all().len(), strips.lengths.len());
    for (s, found) in strips.all().iter().zip(&strips.lengths) {
        if s.across[0] >= s.across[1] {
            continue;
        }
        let y = s.along[0].max(-1e6).midpoint(s.along[1].min(1e6));
        for (side, inside) in [(0, 1e-9), (1, -1e-9)] {
            let wanted = long(metal, s.across[side] + inside, y);
            let same =
                found[side].to_bits() == wanted.to_bits() || (found[side] - wanted).abs() < 1e-12;
            prop_assert!(same, "{s:?} side {side}: {} {wanted}", found[side]);
        }
    }
    Ok(())
}

/// The share from the metal at each place, with its ends moved out here.
fn check_places(metal: &[Rect], [length, height, reach]: [f64; 3]) -> Result<(), TestCaseError> {
    let (mut strips, mut walk) = (Strips::default(), Walk::default());
    strips.set(metal);
    let mut sum = 0.0;
    let mut parts = vec![0.0; metal.len()];
    walk.places(&strips, &Second::new(height, reach), |x, worth, all| {
        assert!(x[0] < x[1] && all.windows(2).all(|w| w[0].along[0] <= w[1].along[0]));
        for (i, p) in all.iter().enumerate() {
            let gap =
                |k: Option<&Piece>, d: &dyn Fn(&Piece) -> f64| k.map_or(f64::INFINITY, d).max(0.0);
            let before = gap(i.checked_sub(1).and_then(|k| all.get(k)), &|o| {
                p.along[0] - o.along[1]
            });
            let after = gap(all.get(i + 1), &|o| o.along[0] - p.along[1]);
            let low = (p.along[0] - 0.5 * within(reach, before)).clamp(0.0, length);
            let high = (p.along[1] + 0.5 * within(reach, after)).clamp(0.0, length);
            let c = worth * (high - low).max(0.0) / length;
            sum += c;
            parts[p.owner] += c;
        }
    });
    let all = f64::max(sum, 1.0);
    let (wanted, wanted_parts) = plain(metal, length, height, reach);
    prop_assert!((sum / all - wanted).abs() < 1e-12, "{sum} {wanted}");
    for (a, b) in parts.iter().zip(&wanted_parts) {
        prop_assert!((a / all - b).abs() < 1e-12, "{a} {b}");
    }
    Ok(())
}

proptest! {
    #[test]
    fn lengths_go_on_over_all_metal_that_touches(all in prop::collection::vec(rect(10), 0..30)) {
        check_lengths(&all)?;
    }

    #[test]
    fn the_places_have_all_metal(all in prop::collection::vec(rect(10), 0..30), sizes in sizes()) {
        check_places(&all, sizes)?;
    }
}

/// An end acts by the length of its row, by the gap, and by the two rectangles there.
fn acts(length: f64, gap: f64, [own, other]: [Option<usize>; 2]) -> f64 {
    let by_metal =
        [0.0, 1.0, 2.0][own.map_or(0, |o| o % 3)] + [0.0, 1.0, 0.5][other.map_or(2, |o| o % 2)];
    0.5 * gap.min(0.1 * by_metal + 1.0 / (1.0 + length.min(1e3)))
}

/// What metal covers, and the part of each rectangle: each row at each place.
fn plain_rows(metal: &[Rect], piece: [f64; 2], law: &Second) -> (f64, Vec<f64>) {
    let (mut strips, mut walk) = (Strips::default(), Walk::default());
    strips.set(metal);
    let on = |a: f64, b: f64| (b.min(piece[1]) - a.max(piece[0])).max(0.0) / (piece[1] - piece[0]);
    let (mut sum, mut parts) = (0.0, vec![0.0; metal.len()]);
    walk.places(&strips, law, |_, worth, all| {
        let mut rows: Vec<&[Piece]> = Vec::new();
        let mut rest = all;
        while !rest.is_empty() {
            let apart = |w: &[Piece]| w[1].along[0] > w[0].along[1];
            let n = rest
                .windows(2)
                .position(apart)
                .map_or(rest.len(), |k| k + 1);
            rows.push(&rest[..n]);
            rest = &rest[n..];
        }
        for (i, row) in rows.iter().enumerate() {
            let [a, b] = [row[0].along[0], row[row.len() - 1].along[1]];
            let before = i.checked_sub(1).map(|k| rows[k][rows[k].len() - 1]);
            let after = rows.get(i + 1).map(|r| r[0]);
            let gaps = [
                before.map_or(f64::INFINITY, |p| a - p.along[1]),
                after.map_or(f64::INFINITY, |p| p.along[0] - b),
            ];
            let (own, last) = (row[0].owner, row[row.len() - 1].owner);
            let low = acts(b - a, gaps[0], [Some(own), before.map(|p| p.owner)]);
            let high = acts(b - a, gaps[1], [Some(last), after.map(|p| p.owner)]);
            sum += worth * on(a - low, b + high);
            for p in *row {
                parts[p.owner] += worth * on(p.along[0], p.along[1]);
            }
            parts[own] += worth * (on(a - low, b) - on(a, b));
            parts[last] += worth * (on(a, b + high) - on(a, b));
        }
    });
    (sum, parts)
}

fn check_rows(metal: &[Rect], [length, height, reach]: [f64; 3]) -> Result<(), TestCaseError> {
    let (mut strips, mut walk, mut mine) = (Strips::default(), Walk::default(), Mine::default());
    strips.set(metal);
    let law = Second::new(height, reach);
    let (mut rows, mut worth) = (Rows::default(), Worth::default());
    walk.rows(&strips, &law, &mut rows);
    for piece in [[0.0, length], [-1.5, 0.25], [2.0, 2.5]] {
        mine.set(metal.len());
        let of = |row: &Row, needed: [bool; 2]| {
            let size = row.along[1] - row.along[0];
            let ends = row.ends.map(|e| e.map(|i| i.map(|i| i as usize)));
            let of = |k: usize| {
                let x = if needed[k] {
                    acts(size, row.gaps[k], ends[k])
                } else {
                    f64::NAN
                };
                [x, 0.5 * x, 0.0, x]
            };
            [[[0.0; TERMS]; 2], [0, 1].map(of)]
        };
        // The last term has another worth.
        let up_to = |x: f64, _: &Edge| {
            let a = law.up_to(x);
            [a, a, a, 3.0 * a]
        };
        worth.set(&rows);
        let [[drawn, ..], sums] = rows.on(piece, (&mut worth, up_to, [true; TERMS]), &mut mine, of);
        let sum = sums[0];
        let (wanted, wanted_parts) = plain_rows(metal, piece, &law);
        prop_assert!((sum - wanted).abs() < 1e-12, "{sum} {wanted}");
        prop_assert!((sums[2] - drawn).abs() < 1e-12 && (sums[3] - 3.0 * sum).abs() < 1e-11);
        prop_assert!(sums[2] - 1e-12 < sums[1] && sums[1] < sum + 1e-12);
        prop_assert!((drawn - mine.drawn.iter().sum::<f64>()).abs() < 1e-12);
        prop_assert!(mine.ends[0].iter().all(|x| x.abs() <= 0.0));
        let parts = mine.drawn.iter().zip(&mine.ends[1]).map(|(a, b)| a + b);
        for (i, (a, b)) in parts.zip(&wanted_parts).enumerate() {
            prop_assert!((a - b).abs() < 1e-12, "part {i}: {a} {b}");
        }
    }
    Ok(())
}

proptest! {
    #[test]
    fn rows_are_as_at_each_place(all in prop::collection::vec(rect(10), 0..30), sizes in sizes()) {
        check_rows(&all, sizes)?;
    }

    #[test]
    fn rows_of_much_metal_are_as_at_each_place(all in prop::collection::vec(rect(40), 40..100), sizes in sizes()) {
        check_rows(&all, sizes)?;
    }

    #[test]
    fn rows_of_any_metal_are_as_at_each_place(all in prop::collection::vec(free(), 0..40), sizes in sizes()) {
        check_rows(&all, sizes)?;
    }
}

/// Sides that act by how near they are to the middle, in the order of one factor.
struct Apart(f64);

/// How far a side acts for a factor.
fn apart(by: f64, [most, part]: [f64; 2]) -> f64 {
    most.min(by * part)
}

impl Law for Apart {
    fn sides(&self, i: usize, strip: &Strip) -> [f64; 2] {
        [0, 1].map(|k| apart(self.0, self.edge(i, strip, k)))
    }

    fn edge(&self, _: usize, strip: &Strip, k: usize) -> [f64; 2] {
        [
            strip.gaps[k] / 3.0,
            1.0 - 0.1 * strip.across[k].abs().min(5.0),
        ]
    }

    fn end(&self, _: &Strip, _: f64) -> f64 {
        0.0
    }

    fn range(&self) -> [f64; 2] {
        [f64::NEG_INFINITY, f64::INFINITY]
    }

    fn up_to(&self, place: f64) -> f64 {
        place.clamp(-3.0, 3.0).atan()
    }
}

/// On a coarse grid no two places come to lie in another order when they are moved by less than half of it. Then each
/// term has from one walk, in any order, what it has from a walk in its own.
fn check_terms(metal: &[Rect]) -> Result<(), TestCaseError> {
    let (mut strips, mut walk) = (Strips::default(), Walk::default());
    strips.set(metal);
    let by = [0.1, 0.15, 0.03, 0.3];
    let mut ask = |order: f64, by: [f64; TERMS]| {
        let law = Apart(order);
        let (mut mine, mut rows, mut worth) = (Mine::default(), Rows::default(), Worth::default());
        mine.set(metal.len());
        walk.rows(&strips, &law, &mut rows);
        worth.set(&rows);
        let act = |row: &Row, _: [bool; 2]| {
            let act = |k: usize| acts(row.along[1] - row.along[0], row.gaps[k], [None; 2]);
            [[0, 1].map(|k| [act(k); TERMS]); 2]
        };
        let up_to =
            |_: f64, e: &Edge| by.map(|by| law.up_to(e.at + e.out * apart(by, [e.most, e.part])));
        rows.on(
            [0.0, 2.5],
            (&mut worth, up_to, [true; TERMS]),
            &mut mine,
            act,
        )[1]
    };
    let all = ask(0.2, by);
    for (t, x) in by.into_iter().enumerate() {
        let own = ask(x, [x; TERMS])[t];
        prop_assert!((all[t] - own).abs() < 1e-12, "term {t}: {} {own}", all[t]);
    }
    Ok(())
}

proptest! {
    #[test]
    fn each_term_has_its_own_places(all in prop::collection::vec((-5..5_i32, 1..5_i32, -4..6_i32, 1..5_i32), 0..30)) {
        let side = |x: i32, w: i32| [x, x + w].map(f64::from);
        let all: Vec<Rect> = all
            .into_iter()
            .map(|(x, w, y, l)| Rect { across: side(x, w), along: side(y, l) })
            .collect();
        check_terms(&all)?;
    }
}

/// Where two places change their order for a term the metal between them counts with a minus sign, so each rectangle still
/// has all from its own begin to its own end.
#[test]
fn places_in_another_order_add_up() {
    let rect = |across, y: f64| Rect {
        across,
        along: [y, y + 0.5],
    };
    let metal = [rect([0.0, 1.0], 0.0), rect([0.2, 3.0], 1.0)];
    let (mut strips, mut rows) = (Strips::default(), Rows::default());
    let (mut worth, mut mine) = (Worth::default(), Mine::default());
    strips.set(&metal);
    mine.set(2);
    Walk::default().rows(&strips, &Apart(0.0), &mut rows);
    worth.set(&rows);
    // The first one begins behind the second one.
    let up_to = |x: f64, _: &Edge| [if x <= 0.0 { x + 0.3 } else { x }; TERMS];
    assert!(worth.between(&rows, [0, 1], up_to)[0] < -0.09);
    let none = |_: &Row, _: [bool; 2]| [[[0.0; TERMS]; 2]; 2];
    let sums = rows.on(
        [0.0, 1.5],
        (&mut worth, up_to, [true; TERMS]),
        &mut mine,
        none,
    );
    for (found, wanted) in mine.drawn.iter().zip([0.7, 2.8]) {
        assert!((found - wanted / 3.0).abs() < 1e-12, "{found} {wanted}");
    }
    assert!((sums[0][0] - 3.5 / 3.0).abs() < 1e-12, "{sums:?}");
}

/// Zero has no sign for a place: metal that begins at -0 touches what begins at 0, and both sides are one place.
#[test]
fn zero_has_no_sign() {
    let of = |zero: f64| {
        let metal = [
            Rect {
                across: [zero, 1.0],
                along: [-1.0, zero],
            },
            Rect {
                across: [0.0, 1.0],
                along: [0.0, 1.0],
            },
        ];
        let mut strips = Strips::default();
        strips.set(&metal);
        strips.measure();
        strips.lengths
    };
    assert_eq!(of(0.0), [[2.0; 2]; 2]);
    assert_eq!(of(-0.0), of(0.0));
}
