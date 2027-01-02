//! The time of the rule on the made-up file, whose layer `m3` has every correction that the rule knows: etch in
//! three steps, damage, a moved bottom, and neighbours of another width.
//!
//! - `load`: a corner made ready.
//! - `prepare`: a wire, with the pairs of planes that a piece with crossing wires on both sides needs.
//! - `per_um`: such a piece of a wire that is prepared.
//! - `shares`: the same with a part of a plate on both second layers.
//! - `metal`: the same with this many rectangles on the second layer below: tracks along the wire, cut
//!   into pieces, and other ones each time.
//! - `pieces`: 1000 pieces with 300 different wires, both together, which is about what a routed block has.
#![allow(clippy::unwrap_used)] // A bench may unwrap, like a test.

use craft_rcmodel::rule::{
    Around, At, Beside, First, Prepared, Rect, Rule, Scratch, Second, Shape, Side, Stop, Third,
    Wire,
};
use craft_rcmodel::{Kit, Limits};
use divan::Bencher;

const COUNT: u32 = 1000;
const WIRES: usize = 300;

fn main() {
    divan::main();
}

fn rule() -> Rule {
    let text = include_str!("../tests/data/made-up.json");
    let kit = Kit::read(text.as_bytes(), &Limits::default()).unwrap();
    Rule::new(&kit, Some("typical")).unwrap()
}

/// Numbers from 0 to 1 that are the same in every run.
struct Numbers(u32);

impl Numbers {
    fn between(&mut self, a: f64, b: f64) -> f64 {
        self.0 = self.0.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        a + (b - a) * f64::from(self.0 >> 8) / f64::from(1_u32 << 24)
    }
}

fn wires(rule: &Rule) -> Vec<Wire> {
    let layer = rule.layer("m3").unwrap();
    let mut n = Numbers(1);
    let mut one = || {
        let mut side = || {
            Some(Beside {
                spacing: n.between(0.12, 1.0),
                width: 0.3,
                mask: Some(2),
            })
        };
        let sides = [side(), side()];
        Wire {
            layer,
            width: n.between(0.12, 0.6),
            mask: Some(1),
            sides,
        }
    };
    (0..WIRES).map(|_| one()).collect()
}

fn around(rule: &Rule, n: &mut Numbers, shares: bool) -> Around<'static> {
    let [below, above] = ["m2", "m4"].map(|l| rule.layer(l).unwrap());
    let mut wires = |layer, masks| First::Wires {
        width: n.between(0.1, 0.5),
        spacing: n.between(0.15, 2.0),
        masks,
        layer,
    };
    let first = [wires(below, [None; 2]), wires(above, [Some(1), Some(2)])];
    let share = if shares { 0.5 } else { 1.0 };
    Around {
        first,
        second: [Second::Share(share); 2],
        third: [Third::NoLayer; 2],
    }
}

fn arounds(rule: &Rule, shares: bool) -> Vec<Around<'static>> {
    let mut n = Numbers(7);
    (0..COUNT).map(|_| around(rule, &mut n, shares)).collect()
}

fn ready(rule: &Rule, all: &[Wire], around: &Around) -> Vec<Prepared> {
    let mut s = Scratch::default();
    let one = |w: &Wire| {
        let mut p = Prepared::default();
        rule.prepare(w, &mut p).unwrap();
        rule.per_um(&mut p, around, 1.0, &mut s).unwrap();
        p
    };
    all.iter().map(one).collect()
}

#[divan::bench]
fn load(b: Bencher) {
    let text = include_str!("../tests/data/made-up.json");
    let kit = Kit::read(text.as_bytes(), &Limits::default()).unwrap();
    b.bench_local(|| Rule::new(&kit, Some("typical")).unwrap());
}

#[divan::bench(items_count = WIRES)]
fn prepare(b: Bencher) {
    let rule = rule();
    let all = wires(&rule);
    let around = arounds(&rule, false)[0];
    let (mut p, mut s) = (Prepared::default(), Scratch::default());
    b.bench_local(|| {
        for w in &all {
            rule.prepare(w, &mut p).unwrap();
            divan::black_box(rule.per_um(&mut p, &around, 1.0, &mut s).unwrap());
        }
    });
}

fn prepared(b: Bencher, shares: bool) {
    let rule = rule();
    let around = arounds(&rule, shares);
    let mut all = ready(&rule, &wires(&rule), &around[0]);
    let mut s = Scratch::default();
    b.bench_local(|| {
        for (i, a) in around.iter().enumerate() {
            let p = &mut all[i % WIRES];
            divan::black_box(rule.per_um(p, a, 1.0, &mut s).unwrap());
        }
    });
}

#[divan::bench(items_count = COUNT)]
fn per_um(b: Bencher) {
    prepared(b, false);
}

#[divan::bench(items_count = COUNT)]
fn shares(b: Bencher) {
    prepared(b, true);
}

#[divan::bench(items_count = COUNT)]
fn pieces(b: Bencher) {
    let rule = rule();
    let around = arounds(&rule, false);
    let wires = wires(&rule);
    let mut all = vec![Prepared::default(); WIRES];
    let mut s = Scratch::default();
    b.bench_local(|| {
        for (w, p) in wires.iter().zip(&mut all) {
            rule.prepare(w, p).unwrap();
        }
        for (i, a) in around.iter().enumerate() {
            divan::black_box(rule.per_um(&mut all[i % WIRES], a, 1.0, &mut s).unwrap());
        }
    });
}

#[divan::bench(args = [10, 50, 200, 400], items_count = 8_usize)]
fn metal(b: Bencher, count: usize) {
    const LENGTH: f64 = 5.0;
    let rule = rule();
    let mut around = arounds(&rule, true)[0];
    let mut p = ready(&rule, &wires(&rule), &around).swap_remove(0);
    let [across, along] = rule.second_reach(&p, Side::Below).unwrap();
    let mut n = Numbers(3);
    let mut rect = || {
        // One of 20 tracks, and from any place on.
        let track = across * (n.between(-10.0, 10.0).floor() + 0.5) / 10.0;
        let (from, long) = (n.between(-along, LENGTH + along), n.between(0.1, 3.0));
        Rect {
            across: [track - 0.02 * across, track + 0.02 * across],
            along: [from, from + long],
        }
    };
    // Another one each time: the rule keeps what it made of the metal of the question before.
    let mut list = || (0..count).map(|_| rect()).collect();
    let all: [Vec<Rect>; 8] = std::array::from_fn(|_| list());
    let mut s = Scratch::default();
    b.bench_local(|| {
        for metal in &all {
            around.second[0] = Second::Metal(metal);
            divan::black_box(rule.per_um(&mut p, &around, LENGTH, &mut s).unwrap());
        }
    });
}

/// Wires that cross on both sides, one in five of them over half of the wire only, with other metal for each question: the
/// rule keeps what it made of the metal of the question before.
#[divan::bench(args = [1, 3, 10])]
fn crossing(b: Bencher, count: usize) {
    with_crossing(b, count, Ask::Piece);
}

#[divan::bench(args = [1, 3, 10])]
fn crossing_at_an_end(b: Bencher, count: usize) {
    with_crossing(b, count, Ask::End);
}

/// The same metal for four pieces that share it, for all of them together.
#[divan::bench(args = [3, 10])]
fn window(b: Bencher, count: usize) {
    with_crossing(b, count, Ask::Window);
}

#[derive(Clone, Copy)]
enum Ask {
    Piece,
    End,
    Window,
}

/// This many wires and two more on both sides, from the start of the piece on.
fn crossing_wires(n: &mut Numbers, count: usize) -> [Vec<Shape>; 2] {
    [None, Some(1)].map(|mask| {
        let mut at = -0.5;
        let mut one = |i: usize| {
            at += n.between(0.2, 0.6);
            let from = at;
            at += 0.1;
            Shape {
                across: [-3.0, if i % 5 == 2 { 0.0 } else { 3.0 }],
                along: [from, at],
                mask,
            }
        };
        (0..count + 2).map(&mut one).collect()
    })
}

fn with_crossing(b: Bencher, count: usize, ask: Ask) {
    const LISTS: usize = 8;
    let rule = rule();
    let plain = arounds(&rule, false)[0];
    let wire = wires(&rule).swap_remove(0);
    let mut p = ready(&rule, &[wire], &plain).swap_remove(0);
    let mut n = Numbers(3);
    let lists: [_; LISTS] = std::array::from_fn(|_| crossing_wires(&mut n, count));
    let mut s = Scratch::default();
    b.counter(divan::counter::ItemsCount::new(LISTS))
        .bench_local(|| {
            for metal in &lists {
                let mut around = plain;
                let length = metal[0].last().unwrap().along[1].max(1.0);
                if let Ask::Window = ask {
                    for (side, metal) in [Side::Below, Side::Above].into_iter().zip(metal) {
                        rule.next_metal(wire.layer, side, metal, &mut s).unwrap();
                    }
                    for k in 0..4 {
                        around.first = [First::Window(0.25 * length * f64::from(k)); 2];
                        let found = rule.per_um(&mut p, &around, 0.25 * length, &mut s);
                        divan::black_box(found.unwrap());
                    }
                    continue;
                }
                around.first = [First::Metal(&metal[0]), First::Metal(&metal[1])];
                divan::black_box(rule.per_um(&mut p, &around, length, &mut s).unwrap());
                if let Ask::End = ask {
                    let stop = Stop {
                        at: At::End,
                        width: wire.width,
                        run: length,
                        ahead: None,
                        metal: &[],
                        stops: [false; 2],
                    };
                    divan::black_box(rule.end(&mut p, wire.mask, &stop, &mut s).unwrap());
                }
            }
        });
}
