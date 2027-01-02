//! Files with numbers that the format allows and no process has: each answer is a finite number or a lack, and comes soon.

use std::collections::BTreeMap;
use std::sync::mpsc;
use std::time::Duration;

use craft_rcmodel::content::{Content, Edge, Record, What};
use craft_rcmodel::rule::{
    Around, AroundCut, At, Beside, First, Kind, LayerId, NeighbourEnd, PerUm, Pin, Prepared, Rect,
    Rule, Scratch, Second, Shape, Side, Stop, Third, Wire,
};
use craft_rcmodel::{Kit, Limits};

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

/// All that a file answers, by what was asked. A lack is not in it.
struct Found<'a> {
    name: &'a str,
    asked: String,
    count: usize,
    all: BTreeMap<(String, usize), Vec<f64>>,
}

impl<'a> Found<'a> {
    fn of(name: &'a str, rule: &Rule) -> Self {
        let mut out = Self {
            name,
            asked: String::new(),
            count: 0,
            all: BTreeMap::new(),
        };
        ask(&mut out, rule);
        out
    }

    /// What is asked next.
    fn at(&mut self, asked: String) {
        (self.asked, self.count) = (asked, 0);
    }

    #[track_caller]
    fn add(&mut self, all: impl IntoIterator<Item = f64>) {
        let all: Vec<f64> = all.into_iter().collect();
        let name = self.name;
        assert!(all.iter().all(|x| x.is_finite()), "{name}: {all:?}");
        if !all.is_empty() {
            self.all.insert((self.asked.clone(), self.count), all);
        }
        self.count += 1;
    }
}

fn charges(f: &PerUm) -> Vec<f64> {
    let planes = f.planes.iter().flatten();
    f.beside.iter().chain(planes).copied().collect()
}

/// Asks for all that a file can have an answer for, on each layer.
fn ask(out: &mut Found, rule: &Rule) {
    for (layer, _) in rule.layers() {
        for side in [Side::Below, Side::Above] {
            out.at(format!("{layer:?} {side:?}"));
            let one = [rule.end_reach(layer, side), rule.third_reach(layer, side)];
            out.add(one.into_iter().flatten());
            out.add(rule.end_rows(layer, side).into_iter().flatten());
            out.add(rule.crossing_reach(layer, side, [0.1, 0.3]));
        }
        out.at(format!("{layer:?}"));
        out.add(rule.furthest_neighbour(layer));
        out.add(rule.ahead_reach(layer));
        wires(out, rule, layer);
    }
    cuts(out, rule);
}

/// The same for wires with and without neighbours, their ends, and the ends of the neighbours.
fn wires(out: &mut Found, rule: &Rule, layer: LayerId) {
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
    for spacing in [None, Some(0.1), Some(0.5)] {
        let beside = spacing.map(|spacing| Beside {
            spacing,
            width: 0.2,
            mask: Some(2),
        });
        let w = Wire {
            layer,
            width: 0.2,
            mask: Some(1),
            sides: [beside; 2],
        };
        out.at(format!("{layer:?} {spacing:?}"));
        out.add(rule.ohm_per_um(&w, 50.0, Some(0.5)).map(|o| o.0));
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
            out.at(format!("{layer:?} {spacing:?} {first:?}"));
            let end = NeighbourEnd {
                side: 0,
                first,
                wire: [-0.5, 0.5],
                half: Some(0.1),
            };
            out.add(rule.neighbour_reach(&mut p, &end, &mut scratch));
            for second in [Second::Metal(&metal), Second::Share(0.5), Second::NoLayer] {
                out.at(format!("{layer:?} {spacing:?} {first:?} {second:?}"));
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
                out.add(charges(&found));
                out.add(scratch.next.iter().flatten().copied());
                let stop = Stop {
                    at: At::End,
                    width: 0.2,
                    run: 1.0,
                    ahead: None,
                    metal: &ahead,
                    stops: [true, false],
                };
                if let Ok(e) = rule.end(&mut p, Some(1), &stop, &mut scratch) {
                    out.add(e.beside.into_iter().chain(e.planes.into_iter().flatten()));
                    let each = scratch.ends.iter().flatten().chain(&scratch.ahead);
                    out.add(each.copied());
                }
            }
        }
        out.at(format!("{layer:?} {spacing:?} reaches"));
        for side in [Side::Below, Side::Above] {
            out.add(rule.next_reach(&mut p, side).into_iter().flatten());
            out.add(rule.second_reach(&p, side).into_iter().flatten());
        }
    }
}

fn cuts(out: &mut Found, rule: &Rule) {
    let layer = |n: &str| rule.layer(n).unwrap();
    for (lower, upper, size) in [("m2", "m3", [0.06, 0.08]), ("m3", "m4", [0.06, 0.08])] {
        let Some(via) = rule.via(Some(layer(lower)), layer(upper), size) else {
            continue;
        };
        out.at(format!("{lower} {upper}"));
        out.add(rule.cut_reach(via).into_iter().flatten());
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
                out.add(rule.cut(via, size, &around).map(|f| f.0));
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
                Found::of(&name, &rule);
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

/// The answers are as large as the charges: with all of them so many times larger, each number is too, or it is a lack.
/// Breaks when a limit makes a number, mostly 0, of what is none any more.
#[test]
fn no_number_stands_for_one_that_is_lost() {
    let of = |times: f64| {
        let mut c = content();
        for (_, set) in &mut c.capacitance {
            for r in &mut set.patterns {
                let each = r.charge.iter_mut().flat_map(|(_, list)| list);
                each.flatten().for_each(|x| *x *= times);
            }
        }
        Rule::new(&Kit::new(c).unwrap(), Some("typical"))
    };
    let usual = Found::of("usual", &of(1.0).unwrap()).all;
    let (mut kept, mut wrong) = (0, Vec::new());
    for power in [1, 50, 100, 140, 150, 160, 200, 250, 300, 305, 307, 308] {
        let times = 10_f64.powi(power);
        let Ok(rule) = of(times) else { continue };
        for (asked, now) in Found::of("larger", &rule).all {
            let Some(old) = usual.get(&asked) else {
                wrong.push(format!("1e{power} {asked:?}: {now:?} for a lack"));
                continue;
            };
            // Sizes and resistances stay.
            let near = |k: f64| {
                let most = old.iter().fold(0.0, |m: f64, x| m.max(x.abs()));
                let all = old.iter().zip(&now);
                all.clone().all(|(a, b)| (b / k - a).abs() <= 1e-6 * most)
            };
            if now.len() == old.len() && (near(times) || near(1.0)) {
                kept += 1;
            } else {
                wrong.push(format!("1e{power} {asked:?}: {now:?} for {old:?}"));
            }
        }
    }
    assert!(
        wrong.is_empty(),
        "{} of {kept}: {:#?}",
        wrong.len(),
        &wrong[..wrong.len().min(20)]
    );
    assert!(kept > 500, "{kept}");
}

/// Breaks when an end gets a number although what it loses to the metal ahead is none, as a limit hides that.
#[test]
fn an_end_says_when_a_part_of_it_is_lost() {
    let ask = |times: f64| {
        let mut c = content();
        let same = |r: &&mut Record| r.pattern == "two beside, its end with nothing ahead";
        let r = records(&mut c).iter_mut().find(same).unwrap();
        let away = r.shapes.iter_mut().flat_map(|s| {
            let own = matches!(&s.what, What::Metal { group, .. } if group == "own");
            s.x.iter_mut().chain(&mut s.y).filter(move |_| !own)
        });
        for e in away {
            if let Edge::At(sum) = e {
                let um = sum.iter_mut().filter(|(n, _)| n == "um");
                um.for_each(|(_, x)| *x *= times);
            }
        }
        let rule = Rule::new(&Kit::new(c).unwrap(), Some("typical")).unwrap();
        let wire = Wire {
            layer: rule.layer("m3").unwrap(),
            width: 0.2,
            mask: Some(1),
            sides: [Some(Beside {
                spacing: 0.1,
                width: 0.2,
                mask: Some(2),
            }); 2],
        };
        let (mut p, mut scratch) = (Prepared::default(), Scratch::default());
        rule.prepare(&wire, &mut p).unwrap();
        let around = Around {
            first: [First::Nothing; 2],
            second: [Second::Share(0.5); 2],
            third: [Third::NoLayer; 2],
        };
        rule.per_um(&mut p, &around, 1.0, &mut scratch).unwrap();
        let ahead = [Shape {
            across: [-0.1, 0.3],
            along: [1.2, 1.5],
            mask: Some(1),
        }];
        let stop = Stop {
            at: At::End,
            width: 0.2,
            run: 1.0,
            ahead: None,
            metal: &ahead,
            stops: [true, false],
        };
        rule.end(&mut p, Some(1), &stop, &mut scratch)
            .map(|e| e.planes)
    };
    ask(1.0).unwrap();
    assert_eq!(ask(1e300).unwrap_err().kind, Kind::Range);
}
