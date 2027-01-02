//! Files with numbers that the format allows and no process has: each answer is a finite number or a lack, and comes soon.

use std::sync::mpsc;
use std::time::Duration;

use sc_rcmodel::content::{Content, Edge, Record, What};
use sc_rcmodel::rule::{
    Around, AroundCut, At, Beside, First, NeighbourEnd, PerUm, Pin, Prepared, Rect, Rule, Scratch,
    Second, Shape, Side, Stop, Third, Wire,
};
use sc_rcmodel::{Kit, Limits};

const MADE_UP: &str = include_str!("../data/made-up.json");

/// Each file has so long, which is hundreds of times what one takes.
const LONG: Duration = Duration::from_secs(30);

fn content() -> Content {
    let kit = Kit::read(MADE_UP.as_bytes(), &Limits::default()).unwrap();
    kit.content().clone()
}

fn records(c: &mut Content) -> &mut Vec<Record> {
    let set = c.capacitance.iter_mut().find(|(n, _)| n == "nominal");
    &mut set.unwrap().1.patterns
}

#[track_caller]
fn finite(name: &str, all: impl IntoIterator<Item = f64>) {
    let all: Vec<f64> = all.into_iter().collect();
    assert!(all.iter().all(|x| x.is_finite()), "{name}: {all:?}");
}

fn charges(f: &PerUm) -> Vec<f64> {
    let planes = f.planes.iter().flatten();
    f.beside.iter().chain(planes).copied().collect()
}

/// Asks for all that a file can have an answer for, on each layer.
fn ask(name: &str, rule: &Rule) {
    let metal = [Rect {
        across: [-0.2, 0.3],
        along: [0.1, 0.5],
    }];
    let shape = |across, along| Shape {
        across,
        along,
        mask: Some(1),
    };
    let next = [
        shape([-3.0, 0.2], [0.1, 0.2]),
        shape([-3.0, 3.0], [0.7, 0.8]),
        shape([-3.0, 0.2], [1.1, 1.3]),
    ];
    let ahead = [
        shape([-0.1, 0.3], [1.2, 1.5]),
        shape([-2.0, 2.0], [1.7, 1.8]),
    ];
    let mut scratch = Scratch::default();
    for (layer, _) in rule.layers() {
        for side in [Side::Below, Side::Above] {
            let one = [rule.end_reach(layer, side), rule.third_reach(layer, side)];
            finite(name, one.into_iter().flatten());
            finite(name, rule.end_rows(layer, side).into_iter().flatten());
            finite(name, rule.crossing_reach(layer, side, [0.1, 0.3]));
        }
        finite(name, rule.furthest_neighbour(layer));
        finite(name, rule.ahead_reach(layer));
        for spacing in [None, Some(0.1), Some(0.5)] {
            let beside = spacing.map(|spacing| Beside {
                spacing,
                mask: Some(2),
            });
            let w = Wire {
                layer,
                width: 0.2,
                mask: Some(1),
                sides: [beside; 2],
            };
            finite(name, rule.ohm_per_um(&w, 50.0, Some(0.5)).map(|o| o.0));
            let mut p = Prepared::default();
            if rule.prepare(&w, &mut p).is_err() {
                continue;
            }
            let crossing = rule.next(layer).map(|next| {
                next.map_or(First::Nothing, |layer| First::Wires {
                    width: 0.2,
                    spacing: 0.4,
                    masks: [Some(1), Some(2)],
                    layer,
                })
            });
            for first in [crossing, [First::Metal(&next); 2], [First::Nothing; 2]] {
                let end = NeighbourEnd {
                    side: 0,
                    first,
                    wire: [-0.5, 0.5],
                    half: Some(0.1),
                };
                finite(name, rule.neighbour_reach(&mut p, &end, &mut scratch));
                for second in [Second::Metal(&metal), Second::Share(0.5), Second::NoLayer] {
                    let around = Around {
                        first,
                        second: [second; 2],
                        third: rule
                            .third(layer)
                            .map(|l| l.map_or(Third::NoLayer, |_| Third::Share(0.5))),
                    };
                    let Ok(found) = rule.per_um(&mut p, &around, 1.0, &mut scratch) else {
                        continue;
                    };
                    finite(name, charges(&found));
                    finite(name, scratch.next.iter().flatten().copied());
                    let stop = Stop {
                        at: At::End,
                        width: 0.2,
                        run: 1.0,
                        ahead: None,
                        metal: &ahead,
                        stops: [true, false],
                    };
                    if let Ok(e) = rule.end(&mut p, Some(1), &stop, &mut scratch) {
                        finite(
                            name,
                            e.beside.into_iter().chain(e.planes.into_iter().flatten()),
                        );
                        let each = scratch.ends.iter().flatten().chain(&scratch.ahead);
                        finite(name, each.copied());
                    }
                }
            }
            for side in [Side::Below, Side::Above] {
                finite(name, rule.next_reach(&mut p, side).into_iter().flatten());
                finite(name, rule.second_reach(&p, side).into_iter().flatten());
            }
        }
    }
    cuts(name, rule);
}

fn cuts(name: &str, rule: &Rule) {
    let layer = |n: &str| rule.layer(n).unwrap();
    for (lower, upper, size) in [("m2", "m3", [0.06, 0.08]), ("m3", "m4", [0.06, 0.08])] {
        let Some(via) = rule.via(Some(layer(lower)), layer(upper), size) else {
            continue;
        };
        finite(name, rule.cut_reach(via).into_iter().flatten());
        for gap in [0.0, 0.1, 0.3, f64::INFINITY] {
            for above in [None, Some(false), Some(true)] {
                let around = AroundCut {
                    gaps: [[gap; 2]; 2],
                    ahead: [[gap, f64::INFINITY]; 2],
                    pin: above.map(|above| Pin {
                        above,
                        covers: 0.9,
                        frame: 0.5,
                        width: 0.2,
                        past: [0.03, 0.2],
                    }),
                };
                finite(name, rule.cut(via, size, &around).map(|f| f.0));
            }
        }
    }
}

/// Runs all in one thread, and breaks when one of them takes too long.
#[expect(
    clippy::disallowed_methods,
    reason = "a thread of a scope has to end, and this one is there for work that does not"
)]
fn soon(all: Vec<(String, Content)>) {
    let (send, done) = mpsc::channel();
    let count = all.len();
    let names: Vec<String> = all.iter().map(|(n, _)| n.clone()).collect();
    let work = std::thread::spawn(move || {
        for (name, c) in all {
            if let Ok(kit) = Kit::new(c)
                && let Ok(rule) = Rule::new(&kit, Some("typical"))
            {
                ask(&name, &rule);
            }
            send.send(()).unwrap();
        }
    });
    for name in names.iter().take(count) {
        match done.recv_timeout(LONG) {
            Ok(()) => {}
            Err(mpsc::RecvTimeoutError::Timeout) => panic!("{name} takes too long"),
            // It says itself what is wrong.
            Err(mpsc::RecvTimeoutError::Disconnected) => break,
        }
    }
    if let Err(e) = work.join() {
        std::panic::resume_unwind(e);
    }
}

/// The values of one group of a record are far larger or smaller than all others, by turns.
#[test]
fn charges_of_any_size_have_answers() {
    const TIMES: [f64; 6] = [1e-300, 1e-12, 1e-4, 1e4, 1e12, 1e300];
    let usual = content();
    let count = records(&mut usual.clone()).len();
    let mut all = Vec::new();
    for i in 0..count {
        let groups = records(&mut usual.clone())[i].charge.len();
        for g in 0..groups {
            let times = TIMES[(i + 2 * g) % TIMES.len()];
            let mut c = usual.clone();
            let r = &mut records(&mut c)[i];
            let (group, list) = &mut r.charge[g];
            list.iter_mut().flatten().for_each(|x| *x *= times);
            all.push((format!("{}, `{group}` times {times:e}", r.pattern), c));
        }
    }
    soon(all);
}

/// Each charge of a record is the same, so that no change of a size changes anything, or differs by rounding only.
#[test]
fn equal_charges_have_answers() {
    let usual = content();
    let count = records(&mut usual.clone()).len();
    let mut all = Vec::new();
    for i in 0..count {
        for more in [0.0, 1e-16, 1e-9] {
            let mut c = usual.clone();
            let r = &mut records(&mut c)[i];
            for (k, (_, list)) in r.charge.iter_mut().enumerate() {
                for (n, x) in list.iter_mut().flatten().enumerate() {
                    let place = f64::from(u32::try_from((n + k) % 3).unwrap());
                    *x = 0.05 * (1.0 + more * place);
                }
            }
            all.push((format!("{}, equal but for {more:e}", r.pattern), c));
        }
    }
    soon(all);
}

/// Sizes of shapes and of the layers that are far too large or too small.
#[test]
fn sizes_of_any_kind_have_answers() {
    const TIMES: [f64; 6] = [1e-300, 1e-7, 0.5, 3.0, 1e7, 1e300];
    let usual = content();
    let mut all = Vec::new();
    for (i, times) in (0..records(&mut usual.clone()).len())
        .flat_map(|i| [0, 3].map(|k| (i, TIMES[(i + k) % TIMES.len()])))
    {
        let mut c = usual.clone();
        let r = &mut records(&mut c)[i];
        for a in &mut r.axes {
            a.points.iter_mut().flatten().for_each(|x| *x *= times);
        }
        let metal = r
            .shapes
            .iter_mut()
            .filter(|s| matches!(&s.what, What::Metal { group, .. } if group != "own"));
        for s in metal {
            for e in s.x.iter_mut().chain(&mut s.y) {
                if let Edge::At(sum) = e {
                    sum.iter_mut()
                        .filter(|(n, _)| n == "um")
                        .for_each(|(_, x)| *x *= times);
                }
            }
        }
        all.push((format!("{}, sizes times {times:e}", r.pattern), c));
    }
    for times in TIMES {
        for i in 0..usual.layers.len() {
            let mut c = usual.clone();
            let (name, l) = &mut c.layers[i];
            l.width = l.width.map(|w| w.map(|w| w * times));
            l.spacing *= times;
            all.push((format!("{name}, limits times {times:e}"), c));
        }
    }
    soon(all);
}
