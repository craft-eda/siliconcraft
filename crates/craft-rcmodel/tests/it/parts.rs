//! The metal on a next layer is its outline: how it is cut into rectangles has no say, also where the process makes it
//! wider or narrower.

use craft_rcmodel::rule::{
    Around, At, Beside, First, Lack, Marks, NeighbourEnd, Prepared, Rule, Scratch, Second, Shape,
    Side, Stop, Third, Wire,
};
use craft_rcmodel::{Kit, Limits};
use proptest::prelude::*;
use serde_json::{Value, json};

/// The made-up file with a next layer above whose metal grows by this on each side where it is narrow and close, and by
/// more elsewhere. Below 0 it shrinks.
fn kit(grows: f64) -> Kit {
    let text = include_bytes!("../data/made-up.json");
    let mut v: Value = serde_json::from_slice(text).unwrap();
    let table = &mut v["geometry"]["nominal"]["metals"]["m4"]["bias"][0][0]["table"];
    let values = &mut table["values"];
    assert!(values.is_array());
    *values = json!([grows, 1.5 * grows, 2.0 * grows, 3.0 * grows]);
    Kit::read(&serde_json::to_vec(&v).unwrap(), &Limits::default()).unwrap()
}

/// In steps of 5 nm: across and along, from and to.
type Steps = [[i32; 2]; 2];

/// Rectangles, some close to others, with gaps down to one step.
fn metal() -> impl Strategy<Value = Vec<Steps>> {
    let one = (-160..120_i32, 8..120_i32, -120..320_i32, 8..120_i32);
    let near = (0..12_usize, 1..9_i32, 8..60_i32, -40..40_i32);
    let first = proptest::collection::vec(one, 1..6);
    (first, proptest::collection::vec(near, 0..5)).prop_map(|(first, near)| {
        let of = |(x, w, y, l): (i32, i32, i32, i32)| [[x, x + w], [y, y + l]];
        let mut all: Vec<Steps> = first.into_iter().map(of).collect();
        for (i, gap, long, by) in near {
            let [[x0, x1], [_, y]] = all[i % all.len()];
            all.push([[x0 + by, x1 + by], [y + gap, y + gap + long]]);
        }
        all
    })
}

/// The same metal in parts that touch, or that lie on each other. `at` is where, in parts of 64.
fn parts(all: &[Steps], at: [i32; 4], over: i32) -> Vec<Steps> {
    let cut = |[a, b]: [i32; 2], at: i32| (a + (b - a) * at / 64).clamp(a + 1, b - 1);
    let mut out = Vec::new();
    for (i, [x, y]) in all.iter().enumerate() {
        let [p, q] = [cut(*x, at[i % 4]), cut(*y, at[(i + 1) % 4])];
        let low = |[a, _]: [i32; 2], at: i32| (at - over).max(a);
        // Out of order, as a search gives them.
        out.push([[low(*x, p), x[1]], [low(*y, q), y[1]]]);
        out.insert(0, [[x[0], p], [low(*y, q), y[1]]]);
        out.push([[x[0], p], [y[0], q]]);
        out.insert(out.len() / 2, [[low(*x, p), x[1]], [y[0], q]]);
    }
    out
}

/// What the piece, its two ends and a neighbour's end have, without who has it.
fn ask(rule: &Rule, metal: &[Steps], beside: bool) -> Vec<Result<(Vec<f64>, Marks), Lack>> {
    let layer = rule.layer("m3").unwrap();
    let side = beside.then_some(Beside {
        spacing: 0.2,
        width: 0.2,
        mask: Some(2),
    });
    let wire = Wire {
        layer,
        width: 0.2,
        mask: Some(1),
        sides: [side; 2],
    };
    let um = |x: [i32; 2]| x.map(|x| f64::from(x) * 0.005);
    let metal: Vec<Shape> = metal
        .iter()
        .map(|[across, along]| Shape {
            across: um(*across),
            along: um(*along),
            mask: Some(1),
        })
        .collect();
    let (mut p, mut scratch) = (Prepared::default(), Scratch::default());
    rule.prepare(&wire, &mut p).unwrap();
    rule.next_metal(layer, Side::Above, &metal, &mut scratch)
        .unwrap();
    let around = Around {
        first: [First::Nothing, First::Window(0.0)],
        second: [Second::Share(0.5); 2],
        third: [Third::NoLayer; 2],
    };
    let sum = |v: &[Vec<f64>; 2]| v.iter().flatten().sum::<f64>();
    let piece = rule.per_um(&mut p, &around, 1.0, &mut scratch);
    let mut out = vec![piece.map(|f| {
        let of = f.planes.into_iter().flatten().chain(f.beside);
        (of.chain([sum(&scratch.next)]).collect(), f.marks)
    })];
    for at in [At::Start, At::End] {
        let stop = Stop {
            at,
            width: wire.width,
            run: 1.0,
            ahead: None,
            metal: &[],
            stops: [false; 2],
        };
        let end = rule.end(&mut p, wire.mask, &stop, &mut scratch);
        out.push(end.map(|e| {
            let of = e.planes.into_iter().flatten().chain(e.beside);
            (of.chain([sum(&scratch.ends)]).collect(), e.marks)
        }));
    }
    if beside {
        let end = NeighbourEnd {
            side: 0,
            first: [First::Nothing, First::Metal(&metal)],
            wire: [-1.0, 1.0],
            half: None,
        };
        let reach = rule.neighbour_reach(&mut p, &end, &mut scratch);
        out.push(reach.map(|x| (vec![x], Marks::default())));
    }
    out
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(400))]

    #[test]
    fn metal_is_its_outline(
        metal in metal(),
        at in [4..60_i32, 4..60, 4..60, 4..60],
        over in 0..30_i32,
        grows in prop::sample::select(vec![-0.01, 0.0, 0.01, 0.02]),
        beside: bool,
    ) {
        let kit = kit(grows);
        let rule = Rule::new(&kit, Some("typical")).unwrap();
        let whole = ask(&rule, &metal, beside);
        for over in [0, over] {
            let found = ask(&rule, &parts(&metal, at, over), beside);
            for (a, b) in whole.iter().zip(&found) {
                match (a, b) {
                    (Ok((x, marks)), Ok((y, others))) => {
                        prop_assert_eq!(marks, others);
                        let far = x.iter().zip(y).map(|(x, y)| (x - y).abs()).fold(0.0, f64::max);
                        prop_assert!(far < 1e-12, "{far} {x:?} {y:?}");
                    }
                    (a, b) => prop_assert_eq!(a, b),
                }
            }
            prop_assert!(whole.iter().all(Result::is_ok), "{:?}", whole);
        }
    }
}

/// Two pads that lie diagonally, as vias leave them: where both act they face each other with the small gap along the wire
/// that is between them. The process closes it from some place on, and nothing jumps there. The one step that the page has
/// is where the drawn pads stop touching: one long piece of metal is two short ones then.
#[test]
fn a_gap_that_closes_makes_no_jump() {
    // In nm. The process takes all of a gap of 40.
    let kit = kit(0.02);
    let rule = Rule::new(&kit, Some("typical")).unwrap();
    let layer = rule.layer("m3").unwrap();
    let wire = Wire {
        layer,
        width: 0.2,
        mask: Some(1),
        sides: [None; 2],
    };
    let ask = |gap: i32, begin: f64| {
        let um = |x: i32| f64::from(x) * 0.001 + begin;
        let of = |across: [f64; 2], along: [i32; 2]| Shape {
            across,
            along: along.map(um),
            mask: Some(1),
        };
        let pads = [
            of([0.2, 0.5], [500, 800]),
            of([0.6, 0.9], [200 - gap, 500 - gap]),
        ];
        let (mut p, mut scratch) = (Prepared::default(), Scratch::default());
        rule.prepare(&wire, &mut p).unwrap();
        rule.next_metal(layer, Side::Above, &pads, &mut scratch)
            .unwrap();
        let around = Around {
            first: [First::Nothing, First::Window(begin)],
            second: [Second::Share(1.0); 2],
            third: [Third::NoLayer; 2],
        };
        let piece = rule.per_um(&mut p, &around, 1.0, &mut scratch).unwrap();
        let stop = Stop {
            at: At::End,
            width: wire.width,
            run: 1.0,
            ahead: None,
            metal: &[],
            stops: [false; 2],
        };
        let end = rule.end(&mut p, wire.mask, &stop, &mut scratch).unwrap();
        [piece.planes[1][0], end.planes[1][0]]
    };
    for begin in [0.0, 0.3, 10.0] {
        let all: Vec<[f64; 2]> = (1..=120).map(|gap| ask(gap, begin)).collect();
        for k in [0, 1] {
            let steps: Vec<f64> = all.windows(2).map(|w| w[1][k] - w[0][k]).collect();
            let most = steps.iter().map(|x| x.abs()).fold(0.0, f64::max);
            // The pads have a say here, and no step is more than a small part of it.
            assert!(all[0][k] > 1e-3, "{begin} {k} {:?}", all[0]);
            assert!(most < 2e-3 * all[0][k], "{begin} {k} {most} {:?}", all[0]);
            // Where the gap closes the slope is another one. A jump is a step that stands out.
            for s in steps.windows(3) {
                let [before, here, after] = [s[0], s[1], s[2]].map(f64::abs);
                assert!(here < before.max(after) + 1e-9, "{begin} {k} {s:?}");
            }
        }
    }
}
