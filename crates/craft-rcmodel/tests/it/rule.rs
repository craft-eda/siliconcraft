//! The rule against the answers of a program that was written beside its page.

use craft_rcmodel::rule::{
    Ahead, Around, AroundCut, At, Beside, Covers, First, Kind, Lack, LayerId, Marks, NeighbourEnd,
    PerUm, Pin, Plane, Prepared, Rect, Rule, Scratch, Second, Shape, Side, Stop, Third, Where,
    Wire, Word,
};
use craft_rcmodel::{Kit, Limits, solved_for};
use serde_json::Value;

const MADE_UP: &str = include_str!("../data/made-up.json");
const QUESTIONS: &str = include_str!("../data/made-up-questions.json");
const ANSWERS: &str = include_str!("../data/made-up-answers.json");

fn kit() -> Kit {
    Kit::read(MADE_UP.as_bytes(), &Limits::default()).unwrap()
}

fn list(text: &str, key: &str) -> Vec<Value> {
    let all: Value = serde_json::from_str(text).unwrap();
    all[key].as_array().unwrap().clone()
}

fn number(v: &Value) -> f64 {
    v.as_f64().unwrap_or_else(|| panic!("{v}"))
}

fn two(v: &Value) -> [f64; 2] {
    [number(&v[0]), number(&v[1])]
}

fn mask(v: &Value) -> Option<u32> {
    v.as_u64().map(|m| u32::try_from(m).unwrap())
}

fn layer(rule: &Rule, v: &Value) -> LayerId {
    rule.layer(v.as_str().unwrap()).unwrap()
}

fn wire(rule: &Rule, q: &Value) -> Wire {
    let width = number(&q["width"]);
    let side = |v: &Value| {
        (!v.is_null()).then(|| Beside {
            spacing: number(&v["spacing"]),
            width: v.get("width").map_or(width, number),
            mask: mask(&v["mask"]),
        })
    };
    Wire {
        layer: layer(rule, &q["layer"]),
        width,
        mask: mask(&q["mask"]),
        sides: [side(&q["left"]), side(&q["right"])],
    }
}

fn third(v: &Value) -> Third {
    if v.is_null() {
        Third::NoLayer
    } else if let Some(s) = v.as_f64() {
        Third::Share(s)
    } else {
        Third::Wires {
            width: number(&v["width"]),
            spacing: number(&v["spacing"]),
        }
    }
}

/// A question of its kind, with the metal on second layers.
fn around(rule: &Rule, q: &Value, w: &Wire) -> ([First<'static>; 2], [Option<Vec<Rect>>; 2]) {
    let next = rule.next(w.layer);
    let first = |v: &Value, next: Option<LayerId>| {
        if v.is_null() || v.get("metal").is_some() {
            return First::Nothing;
        }
        First::Wires {
            width: number(&v["width"]),
            spacing: number(&v["spacing"]),
            masks: [mask(&v["masks"][0]), mask(&v["masks"][1])],
            layer: v.get("layer").map_or(next.unwrap(), |l| layer(rule, l)),
        }
    };
    let second = |v: &Value| {
        let rect = |r: &Value| Rect {
            across: two(&r["across"]),
            along: two(&r["along"]),
        };
        v.as_array().map(|a| a.iter().map(rect).collect())
    };
    (
        [first(&q["below"], next[0]), first(&q["above"], next[1])],
        [second(&q["second_below"]), second(&q["second_above"])],
    )
}

/// Compares a number with an answer, to a part of `total`.
#[track_caller]
fn compare(found: Result<f64, Lack>, wanted: &Value, total: f64, what: &str) {
    match (found, wanted.get("none")) {
        (Ok(x), None) => {
            let y = number(wanted);
            assert!((x - y).abs() <= 1e-7 * total.abs(), "{what}: {x} for {y}");
        }
        (Err(e), Some(kind)) => assert_eq!(e.kind.word(), kind, "{what}: {e}"),
        (found, _) => panic!("{what}: {found:?} for {wanted}"),
    }
}

fn compare_per_um(
    rule: &Rule,
    layer: LayerId,
    found: Result<PerUm, Lack>,
    wanted: &Value,
    what: &str,
) {
    let found = match found {
        Err(e) => return compare(Err(e), wanted, 1.0, what),
        Ok(f) => f,
    };
    assert!(
        wanted.get("none").is_none(),
        "{what}: {found:?} for {wanted}"
    );
    // Charges of an end can have both signs.
    let mut total = number(&wanted["left"]).abs() + number(&wanted["right"]).abs();
    for side in ["below", "above"] {
        let all = wanted[side].as_object().unwrap();
        total += all.values().map(|x| number(x).abs()).sum::<f64>();
    }
    compare(Ok(found.beside[0]), &wanted["left"], total, what);
    compare(Ok(found.beside[1]), &wanted["right"], total, what);
    for (i, (side, key)) in [(Side::Below, "below"), (Side::Above, "above")]
        .into_iter()
        .enumerate()
    {
        let planes = rule.planes(layer, side);
        for (plane, x) in planes.iter().zip(found.planes[i]) {
            let Some(plane) = plane else {
                // To nothing above there is no charge.
                assert!(x.abs() <= 1e-12, "{what}");
                continue;
            };
            let name = match plane {
                Plane::Ground => "ground",
                Plane::Layer(l) => &rule.info(*l).unwrap().name,
            };
            compare(Ok(x), &wanted[key][name], total, &format!("{what}, {name}"));
        }
        let count = planes.iter().flatten().count();
        assert_eq!(wanted[key].as_object().unwrap().len(), count, "{what}");
    }
}

/// What each rectangle on a next layer has. `all` is what the values of `found` are parts of.
fn compare_wires(found: &[Vec<f64>; 2], all: [f64; 2], wanted: &Value, total: f64, what: &str) {
    for (i, key) in ["wires below", "wires above"].into_iter().enumerate() {
        let wanted = wanted.get(key).and_then(Value::as_array);
        let wanted = wanted.map_or(&[][..], Vec::as_slice);
        assert_eq!(found[i].len(), wanted.len(), "{what}, {key}");
        for (x, y) in found[i].iter().zip(wanted) {
            compare(Ok(x * all[i]), y, total, &format!("{what}, {key}"));
        }
    }
}

/// The metal on a next layer of a question that lists it.
fn shapes(q: &Value) -> Option<Vec<Shape>> {
    rectangles(q.get("metal")?)
}

fn rectangles(all: &Value) -> Option<Vec<Shape>> {
    let one = |w: &Value| Shape {
        across: two(&w["across"]),
        along: two(&w["along"]),
        mask: mask(&w["mask"]),
    };
    Some(all.as_array()?.iter().map(one).collect())
}

fn piece(rule: &Rule, q: &Value, a: &Value, what: &str) {
    let w = wire(rule, q);
    let length = number(&q["length"]);
    let placed = [&q["below"], &q["above"]].map(shapes);
    let (mut first, metal) = around(rule, q, &w);
    for (f, all) in first.iter_mut().zip(&placed) {
        if let Some(all) = all {
            *f = First::Metal(all);
        }
    }
    let share = |i: usize, key: &str| match &metal[i] {
        Some(m) => Second::Metal(m),
        None if q[key].is_null() => Second::NoLayer,
        None => Second::Share(number(&q[key])),
    };
    let second = [share(0, "second_below"), share(1, "second_above")];
    let third = [third(&q["third_below"]), third(&q["third_above"])];
    let mut p = Prepared::default();
    let mut scratch = Scratch::default();
    let around = Around {
        first,
        second,
        third,
    };
    let found = rule
        .prepare(&w, &mut p)
        .and_then(|()| rule.per_um(&mut p, &around, length, &mut scratch));
    // The second time nothing is left to make, and the answer has the same bits.
    if found.is_ok() {
        assert_eq!(rule.per_um(&mut p, &around, length, &mut scratch), found);
    }
    compare_per_um(rule, w.layer, found, &a["per_um"], what);
    if let Ok(f) = found {
        let all = [f.planes[0][0], f.planes[1][0]];
        compare_wires(&scratch.next, all, &a["per_um"], f.total(), what);
    }
    let mut marks = found.map(|f| f.marks).unwrap_or_default();
    let stops = q["stops"].as_array().unwrap();
    for (i, s) in stops.iter().enumerate() {
        let ahead = &s["ahead"];
        let metal = s.get("metal").and_then(rectangles).unwrap_or_default();
        let stops = s.get("stops").and_then(Value::as_array);
        let stop = Stop {
            at: if s["at"] == "end" { At::End } else { At::Start },
            width: number(&s["width"]),
            run: number(&s["run"]),
            ahead: (!ahead.is_null()).then(|| Ahead {
                gap: number(&ahead["gap"]),
                width: number(&ahead["width"]),
                mask: mask(&ahead["mask"]),
            }),
            metal: &metal,
            stops: stops.map_or([false; 2], |v| [0, 1].map(|k: usize| v[k] == true)),
        };
        let longer = rule.longer(w.layer, w.mask, &stop);
        compare(longer, &a["longer"][i], 1.0, what);
        // An end of a piece without an answer has none either.
        let end = found.and_then(|_| rule.end(&mut p, w.mask, &stop, &mut scratch));
        let of_end = end.map(|e| PerUm {
            beside: e.beside,
            planes: e.planes,
            marks: e.marks,
        });
        let what = format!("{what}, end {i}");
        compare_per_um(rule, w.layer, of_end, &a["ends"][i], &what);
        if let Ok(e) = end {
            let sum = |v: &[f64]| v.iter().map(|x| x.abs()).sum::<f64>();
            let total = sum(&e.beside) + sum(&e.planes.concat()) + sum(&scratch.ahead);
            let wanted = a["ends"][i].get("ahead").and_then(Value::as_array);
            let wanted = wanted.map_or(&[][..], Vec::as_slice);
            assert_eq!(scratch.ahead.len(), wanted.len(), "{what}");
            for (x, y) in scratch.ahead.iter().zip(wanted) {
                compare(Ok(*x), y, total, &format!("{what}, ahead"));
            }
            compare_wires(&scratch.ends, [1.0; 2], &a["ends"][i], total, &what);
            marks.extend(e.marks);
        }
    }
    let density = q.get("density").map(number);
    let ohm = rule.ohm_per_um(&w, number(&q["temperature"]), density);
    compare(ohm.map(|o| o.0 * length), &a["ohm"], 1.0, what);
    let close = |w: Word, p: Where| w == Word::Beyond && p == Where::Wire;
    let of_ohm = ohm.is_ok_and(|o| o.1.iter().any(|(w, p)| close(w, p)));
    let told = a["marks"].as_array().unwrap().iter();
    let told = told.filter(|m| m["word"] == "beyond" && m["where"] == "wire");
    assert_eq!(of_ohm, told.count() > 0, "{what}");
    if found.is_ok() {
        compare_marks(marks, a, density.is_some(), what);
    }
}

fn neighbour_end(rule: &Rule, q: &Value, a: &Value, what: &str) {
    let w = wire(rule, q);
    let (length, at) = (number(&q["length"]), number(&q["at"]));
    // The crate has places from the end of the neighbour.
    let from = |r: [f64; 2]| r.map(|y| y - at);
    let (mut first, _) = around(rule, q, &w);
    let mut placed = [&q["below"], &q["above"]].map(shapes);
    for s in placed.iter_mut().flatten().flatten() {
        s.along = from(s.along);
    }
    for (f, all) in first.iter_mut().zip(&placed) {
        if let Some(all) = all {
            *f = First::Metal(all);
        }
    }
    let end = NeighbourEnd {
        side: usize::from(q["side"] == "right"),
        first,
        wire: from([0.0, length]),
        half: q["half"].as_f64(),
    };
    let (mut p, mut scratch) = (Prepared::default(), Scratch::default());
    let found = rule
        .prepare(&w, &mut p)
        .and_then(|()| rule.neighbour_reach(&mut p, &end, &mut scratch));
    compare(found, &a["um"], 1.0, what);
}

fn compare_marks(marks: Marks, a: &Value, nominal: bool, what: &str) {
    let mut found: Vec<_> = marks.iter().map(|(w, p)| (w.word(), p.word())).collect();
    // The one that asks knows that it gave a density.
    found.extend(nominal.then_some(("nominal", "wire")));
    let text = |v: &Value| v.as_str().unwrap().to_owned();
    let wanted = a["marks"].as_array().unwrap().iter();
    let mut wanted: Vec<_> = wanted
        .map(|m| (text(&m["word"]), text(&m["where"])))
        .collect();
    wanted.sort();
    wanted.dedup();
    found.sort_unstable();
    let found: Vec<_> = found
        .iter()
        .map(|(a, b)| ((*a).to_owned(), (*b).to_owned()))
        .collect();
    assert_eq!(found, wanted, "{what}");
}

fn ask(rule: &Rule, q: &Value, a: &Value, what: &str) {
    let via = || {
        let (lower, upper) = match q["via"].as_str().unwrap() {
            "v2" => ("m2", "m3"),
            _ => ("m3", "m4"),
        };
        let size = two(&q["size"]);
        (
            rule.via(rule.layer(lower), rule.layer(upper).unwrap(), size),
            size,
        )
    };
    match q["ask"].as_str().unwrap() {
        "piece" => piece(rule, q, a, what),
        "neighbour end" => neighbour_end(rule, q, a, what),
        "wire resistance" => {
            let ohm = rule.ohm_per_um(&wire(rule, q), number(&q["temperature"]), None);
            compare(
                ohm.map(|o| o.0 * number(&q["length"])),
                &a["ohm"],
                1.0,
                what,
            );
        }
        "via resistance" => {
            let (via, size) = via();
            let cover = (!q["cover"].is_null()).then(|| two(&q["cover"]));
            let covers = Covers {
                both: cover,
                upper: None,
            };
            let Some(via) = via else {
                assert_eq!(a["ohm"]["none"], "absent", "{what}");
                return;
            };
            let ohm = rule.via_ohm(via, size, &covers, number(&q["temperature"]));
            compare(ohm, &a["ohm"], 1.0, what);
        }
        "cut capacitance" => {
            let (via, size) = via();
            let gap = |v: &Value| v.as_f64().unwrap_or(f64::INFINITY);
            let gaps =
                |what: &str| ["below", "above"].map(|k| [0, 1].map(|i: usize| gap(&q[what][k][i])));
            let pin = &q["pin"];
            let around = AroundCut {
                gaps: gaps("gaps"),
                ahead: gaps("ahead"),
                pin: (!pin.is_null()).then(|| Pin {
                    above: pin["side"] == "above",
                    covers: number(&pin["covers"]),
                    frame: number(&pin["frame"]),
                    width: number(&pin["width"]),
                    past: two(&pin["past"]),
                }),
            };
            let found = rule.cut(via.unwrap(), size, &around);
            compare(found.map(|f| f.0), &a["fF"], 0.01, what);
            compare_marks(found.map(|f| f.1).unwrap_or_default(), a, false, what);
        }
        "capacitor" => {
            let found = rule.capacitor(q["name"].as_str().unwrap(), two(&q["overlap"]));
            compare(found, &a["fF"], 1.0, what);
        }
        other => panic!("{other}"),
    }
}

/// Every question of the made-up file has the answer that its page gives, to 1e-7 of the total.
#[test]
fn all_answers_are_those_of_the_page() {
    let kit = kit();
    let (questions, answers) = (list(QUESTIONS, "questions"), list(ANSWERS, "answers"));
    assert_eq!(questions.len(), answers.len());
    assert!(questions.len() > 85);
    for (q, a) in questions.iter().zip(&answers) {
        let what = format!("{} {}", q["id"], q["about"]);
        let corner = q.get("corner").map_or("typical", |c| c.as_str().unwrap());
        let Ok(rule) = Rule::new(&kit, Some(corner)) else {
            assert_eq!(a["answer"]["fF"]["none"], "absent", "{what}");
            continue;
        };
        ask(&rule, q, &a["answer"], &what);
    }
}

/// The reader reports what the rule does not use, and how well it meets the patterns for checks.
#[test]
fn the_report_is_that_of_the_page() {
    let kit = kit();
    let all: Value = serde_json::from_str(ANSWERS).unwrap();
    let rule = Rule::new(&kit, Some("typical")).unwrap();
    let unused: Vec<_> = all["report"]["unused"].as_array().unwrap().iter().collect();
    assert_eq!(rule.unused().iter().collect::<Vec<_>>().len(), unused.len());
    assert!(rule.unused().iter().zip(unused).all(|(a, b)| b == a));
    let checks = all["report"]["checks"].as_array().unwrap();
    assert_eq!(rule.checks().len(), checks.len());
    for (found, wanted) in rule.checks().iter().zip(checks) {
        assert_eq!(wanted["pattern"], found.pattern);
        compare(found.error, &wanted["error"], 1.0, &found.pattern);
    }
    // This corner has the same patterns and another process.
    let other = Rule::new(&kit, Some("factors")).unwrap();
    assert_eq!(other.checks(), []);
}

/// Which second layers are known is told without a question: `m3` has both, `m4` has none above, and one
/// below whose patterns have a point without a result.
#[test]
fn second_layers_are_told() {
    let rule = Rule::new(&kit(), Some("typical")).unwrap();
    let known = |layer: &str, side| {
        let wire = Wire {
            layer: rule.layer(layer).unwrap(),
            width: 0.2,
            mask: None,
            sides: [None; 2],
        };
        let mut p = Prepared::default();
        // A layer without patterns has no wire either.
        let ready = rule.prepare(
            &Wire {
                mask: Some(1),
                ..wire
            },
            &mut p,
        );
        let found = ready.and_then(|()| rule.second_reach(&p, side));
        found.map(|_| ()).map_err(|e| e.kind.word())
    };
    assert_eq!(known("m3", Side::Below), Ok(()));
    assert_eq!(known("m3", Side::Above), Ok(()));
    assert_eq!(known("m4", Side::Below), Err("unsolved"));
    assert_eq!(known("m4", Side::Above), Err("absent"));
    assert_eq!(known("m1", Side::Above), Err("absent"));
}

/// Where to look for the third layer, and when that is needed.
#[test]
fn third_layers_are_told() {
    let rule = Rule::new(&kit(), Some("typical")).unwrap();
    let layer = rule.layer("m4").unwrap();
    let on = rule.third(layer)[0].unwrap();
    let info = |l| rule.info(l).unwrap().name.clone();
    assert_eq!(info(on), "m1");
    // From the middle of `m4` to the top of `m1`.
    let height = 2.8 + 0.5 * 0.2 - 1.0 - 0.2;
    let found = rule.third_reach(layer, Side::Below).unwrap();
    assert!((found - height).abs() < 1e-12, "{found} {height}");
    let none = rule.third_reach(layer, Side::Above).unwrap_err();
    assert_eq!(none.kind.word(), "absent");

    let next = rule.next(layer)[0].unwrap();
    let needs = |first, second| {
        let around = Around {
            first: [first, First::Nothing],
            second: [second, Second::NoLayer],
            third: [Third::Share(1.0), Third::NoLayer],
        };
        assert!(!around.needs_third(Side::Above), "there is no second layer");
        around.needs_third(Side::Below)
    };
    let wires = |spacing| First::Wires {
        width: 0.1,
        spacing,
        masks: [None; 2],
        layer: next,
    };
    assert!(needs(First::Nothing, Second::Share(0.9)));
    assert!(!needs(First::Nothing, Second::Share(1.0)));
    assert!(needs(First::Nothing, Second::Metal(&[])));
    assert!(needs(wires(1.0), Second::Share(0.0)));
    assert!(!needs(wires(0.8), Second::Share(0.0)));
}

/// Metal on a second layer beyond the distance that the rule states changes an answer by less than half a
/// percent, and metal well within it by more.
#[test]
fn metal_far_away_has_no_say() {
    const LENGTH: f64 = 4.0;
    let rule = Rule::new(&kit(), Some("typical")).unwrap();
    let layer = rule.layer("m3").unwrap();
    let next = rule.next(layer);
    let beside = |spacing| {
        Some(Beside {
            spacing,
            width: 0.2,
            mask: Some(2),
        })
    };
    let (mut p, mut scratch) = (Prepared::default(), Scratch::default());
    let mut counts = [0; 2];
    for (up, side) in [Side::Below, Side::Above].into_iter().enumerate() {
        let rect = |across, along| Rect { across, along };
        let all = [-0.5 * LENGTH, 1.5 * LENGTH];
        for (width, sides) in [
            (0.1, [None, None]),
            (0.1, [beside(0.2), beside(0.2)]),
            (0.4, [beside(0.2), None]),
        ] {
            let mask = Some(1);
            rule.prepare(
                &Wire {
                    layer,
                    width,
                    mask,
                    sides,
                },
                &mut p,
            )
            .unwrap();
            let [across, along] = rule.second_reach(&p, side).unwrap();
            // Near metal leaves room at its right side and at its end.
            let near = [
                rect([-0.3, 0.2], [1.0, 0.95 * LENGTH]),
                rect([0.2, 0.8 * across], [1.0, 1.5]),
            ];
            let far = |k: f64| {
                let (a, b) = (k * across, LENGTH + k * along);
                [
                    rect([a, a + 5.0], all),
                    rect([-a - 5.0, -a], all),
                    rect([-5.0, 5.0], [b, b + 3.0]),
                ]
            };
            for crossing in [None, Some([0.1, 3.0]), Some([0.1, 0.9]), Some([0.5, 0.1])] {
                let mut first = [First::Nothing; 2];
                if let Some([width, spacing]) = crossing {
                    first[up] = First::Wires {
                        width,
                        spacing,
                        masks: [Some(1); 2],
                        layer: next[up].unwrap(),
                    };
                }
                let mut ask = |more: &[Rect]| {
                    let metal = [&near[..], more].concat();
                    let mut second = [Second::Share(1.0); 2];
                    let third = [Third::NoLayer; 2];
                    second[up] = Second::Metal(&metal);
                    let around = Around {
                        first,
                        second,
                        third,
                    };
                    rule.per_um(&mut p, &around, LENGTH, &mut scratch).unwrap()
                };
                let plain = ask(&[]);
                let change = |f: PerUm| (f.total() / plain.total() - 1.0).abs();
                let moved = |f: PerUm| {
                    let pairs = f.planes[up].iter().zip(plain.planes[up]);
                    pairs.fold(0.0_f64, |m, (a, b)| m.max((a - b).abs())) / plain.total()
                };
                let beyond = ask(&far(1.0));
                assert!(
                    change(beyond) < 5e-3 && moved(beyond) < 5e-3,
                    "{beyond:?} {plain:?}"
                );
                for (count, r) in counts.iter_mut().zip([0, 2]) {
                    *count += u32::from(moved(ask(&far(0.3)[r..=r])) > 5e-3);
                }
            }
        }
    }
    assert!(counts.iter().all(|c| *c > 8), "{counts:?}");
}

/// An even row of wires is the same by its rectangles and by its width and spacing, and it does not matter how the
/// rectangles are cut.
#[test]
fn an_even_row_is_the_mean() {
    let rule = Rule::new(&kit(), Some("typical")).unwrap();
    let layer = rule.layer("m3").unwrap();
    let wire = Wire {
        layer,
        width: 0.2,
        mask: Some(1),
        sides: [Some(Beside {
            spacing: 0.2,
            width: 0.2,
            mask: Some(2),
        }); 2],
    };
    let (mut p, mut scratch) = (Prepared::default(), Scratch::default());
    rule.prepare(&wire, &mut p).unwrap();
    let below = rule.next(layer)[0].unwrap();
    let mut ask = |first: [First<'_>; 2], share: f64| {
        let around = Around {
            first,
            second: [Second::Share(share); 2],
            third: [Third::NoLayer; 2],
        };
        rule.per_um(&mut p, &around, 1.5, &mut scratch).unwrap()
    };
    for (width, spacing) in [(0.1, 0.4), (0.15, 0.6), (0.3, 0.2)] {
        // `cut` parts each wire over ours.
        let row = |cut: bool| -> Vec<Shape> {
            let one = |i: i32| {
                let from = 0.05 + (width + spacing) * f64::from(i);
                let sides: &[[f64; 2]] = if cut {
                    &[[-9.0, 0.03], [-0.05, 9.0]]
                } else {
                    &[[-9.0, 9.0]]
                };
                let shape = |across| Shape {
                    across,
                    along: [from, from + width],
                    mask: None,
                };
                sides.iter().copied().map(shape).collect::<Vec<_>>()
            };
            (-40..40).flat_map(one).collect()
        };
        // The length is a whole number of pitches.
        let mean = First::Wires {
            width,
            spacing,
            masks: [None; 2],
            layer: below,
        };
        for share in [0.0, 0.4, 1.0] {
            let wanted = ask([mean, First::Nothing], share);
            for cut in [false, true] {
                let row = row(cut);
                let found = ask([First::Metal(&row), First::Nothing], share);
                assert!(
                    (found.total() / wanted.total() - 1.0).abs() < 1e-9,
                    "{width} {spacing}: {found:?} for {wanted:?}"
                );
            }
        }
    }
}

/// Metal over all of a second layer is a plate.
#[test]
fn metal_everywhere_is_a_plate() {
    let rule = Rule::new(&kit(), Some("typical")).unwrap();
    let layer = rule.layer("m3").unwrap();
    let mut p = Prepared::default();
    let wire = Wire {
        layer,
        width: 0.1,
        mask: Some(1),
        sides: [None; 2],
    };
    rule.prepare(&wire, &mut p).unwrap();
    let mut ask = |second| {
        let around = Around {
            first: [First::Nothing; 2],
            second: [second, Second::Share(1.0)],
            third: [Third::NoLayer; 2],
        };
        let found = rule.per_um(&mut p, &around, 1.0, &mut Scratch::default());
        found.unwrap().total()
    };
    let all = [Rect {
        across: [-50.0, 50.0],
        along: [-1.0, 2.0],
    }];
    let (metal, plate) = (ask(Second::Metal(&all)), ask(Second::Share(1.0)));
    assert!((metal / plate - 1.0).abs() < 1e-12, "{metal} {plate}");
    assert!((ask(Second::Share(0.99)) / plate - 1.0).abs() > 1e-4);
}

/// A size that rounding has put below the first solved one is that one, and a little more below it is not.
#[test]
fn rounding_is_no_lack() {
    let text = MADE_UP.replace("\"spacing\": 0.1,", "\"spacing\": 0.05,");
    let rule = Kit::read(text.as_bytes(), &Limits::default()).unwrap();
    let rule = Rule::new(&rule, Some("typical")).unwrap();
    let layer = rule.layer("m4").unwrap();
    let mut p = Prepared::default();
    let mut ask = |spacing: f64| {
        let side = Some(Beside {
            spacing,
            width: 0.2,
            mask: Some(1),
        });
        let sides = [side, side];
        let mask = Some(1);
        rule.prepare(
            &Wire {
                layer,
                width: 0.2,
                mask,
                sides,
            },
            &mut p,
        )?;
        let around = Around {
            first: [First::Nothing; 2],
            // `m4` has three layers below and one above.
            second: [Second::Share(1.0), Second::NoLayer],
            third: [Third::Share(1.0), Third::NoLayer],
        };
        let found = rule.per_um(&mut p, &around, 1.0, &mut Scratch::default());
        found.map(|f| f.total())
    };
    let first = (40..200)
        .map(|i| 1e-3 * f64::from(i))
        .find(|s| ask(*s).is_ok())
        .unwrap();
    let last = {
        let (mut bad, mut good) = (first - 1e-3, first);
        for _ in 0..50 {
            let middle = f64::midpoint(bad, good);
            if ask(middle).is_ok() {
                good = middle;
            } else {
                bad = middle;
            }
        }
        good
    };
    // The first gap is 1e-9 um above the last answer, and the answers there are those of the first gap.
    let (at, below) = (ask(last + 1e-9).unwrap(), ask(last).unwrap());
    assert!((at / below - 1.0).abs() < 1e-9, "{at} {below}");
    assert_eq!(ask(last - 1e-9).unwrap_err().kind.word(), "range");
}

/// Metal over metal: a lining on top of the lower one and the dielectrics in a row, and no layer over itself.
#[test]
fn metal_over_metal_is_a_row_of_dielectrics() {
    let rule = Rule::new(&kit(), Some("typical")).unwrap();
    let layer = |name: &str| rule.layer(name).unwrap();
    let check = |one: &str, other: &str, height: f64, row: f64| {
        let found = rule.plates(layer(one), layer(other)).unwrap();
        assert!((found.height - height).abs() < 1e-12, "{found:?}");
        let wanted = 8.854_187_812_8e-3 / row;
        assert!((found.per_area / wanted - 1.0).abs() < 1e-12, "{found:?}");
    };
    check("m1", "m2", 0.4, 0.4 / 4.0);
    check("m2", "m1", 0.4, 0.4 / 4.0);
    check("m3", "m4", 0.4, 0.02 / 5.0 + 0.38 / 4.0);
    check("m3", "m5", 1.0, 0.02 / 5.0 + 0.58 / 4.0 + 0.4 / 3.0);
    let same = rule.plates(layer("m2"), layer("m2")).unwrap_err();
    assert_eq!(same.kind.word(), "absent");
}

/// A file with several corners asks for one.
#[test]
fn a_corner_has_to_be_named() {
    let fault = Rule::new(&kit(), None).unwrap_err();
    assert!(
        fault.text.contains("`typical`, `factors`, `low`"),
        "{fault}"
    );
}

/// Metal on one side, with plates on the second layers.
fn before_plates(up: usize, on: First<'_>) -> Around<'_> {
    let mut first = [First::Nothing; 2];
    first[up] = on;
    Around {
        first,
        second: [Second::Share(1.0); 2],
        third: [Third::NoLayer; 2],
    }
}

/// Rectangles on both next layers, of many sizes, some on each other.
fn without_order(rule: &Rule, layer: LayerId) -> [Vec<Shape>; 2] {
    let mut state = 7_u32;
    let mut next = |most: f64| {
        state = state.wrapping_mul(1_103_515_245).wrapping_add(12_345);
        most * f64::from(state >> 16) / 65_536.0
    };
    rule.next(layer).map(|l| {
        let mask = rule.info(l.unwrap()).unwrap().masks.first().copied();
        let one = |_| {
            let (x, y) = (next(5.0) - 2.5, next(9.0) - 2.0);
            Shape {
                across: [x, x + 0.05 + next(0.8)],
                along: [y, y + 0.05 + next(0.8)],
                mask,
            }
        };
        (0..90).map(one).collect()
    })
}

/// Metal that is taken once for a window gives each of its pieces, and the ends there, what they have with the metal
/// taken from their own start.
#[test]
fn a_window_is_its_pieces() {
    let rule = Rule::new(&kit(), Some("typical")).unwrap();
    let layer = rule.layer("m3").unwrap();
    let (mut p, mut scratch) = (Prepared::default(), Scratch::default());
    let metal = without_order(&rule, layer);
    let mut window = Scratch::default();
    for (side, metal) in [Side::Below, Side::Above].into_iter().zip(&metal) {
        rule.next_metal(layer, side, metal, &mut window).unwrap();
    }
    let pieces = [(0.0, 1.3, None), (1.3, 0.4, Some(0.3)), (1.7, 2.6, None)];
    let (mut known, mut ends) = ([0; 2], 0);
    for (up, metal) in metal.iter().enumerate() {
        for (from, length, spacing) in pieces {
            let beside = spacing.map(|spacing| Beside {
                spacing,
                width: 0.1,
                mask: Some(2),
            });
            let wire = Wire {
                layer,
                width: 0.1,
                mask: Some(1),
                sides: [beside, None],
            };
            rule.prepare(&wire, &mut p).unwrap();
            let moved = |m: &Shape| Shape {
                along: m.along.map(|y| y - from),
                ..*m
            };
            let own: Vec<Shape> = metal.iter().map(moved).collect();
            let near = |a: f64, b: f64| assert!((a - b).abs() < 1e-12, "{from}: {a} {b}");
            let alike = |a: &[f64], b: &[f64]| {
                assert_eq!([a.len(), b.len()], [90; 2]);
                a.iter().zip(b).for_each(|(a, b)| near(*a, *b));
            };
            let wanted = rule.per_um(
                &mut p,
                &before_plates(up, First::Metal(&own)),
                length,
                &mut scratch,
            );
            let found = rule.per_um(
                &mut p,
                &before_plates(up, First::Window(from)),
                length,
                &mut window,
            );
            // The file has points without a result.
            let (Ok(wanted), Ok(found)) = (wanted, found) else {
                assert_eq!(wanted, found);
                continue;
            };
            known[up] += 1;
            near(found.total(), wanted.total());
            assert!(window.next[up].iter().sum::<f64>() > 0.9);
            alike(&window.next[up], &scratch.next[up]);
            for at in [At::Start, At::End] {
                let stop = Stop {
                    at,
                    width: 0.1,
                    run: 5.0,
                    ahead: None,
                    metal: &[],
                    stops: [false; 2],
                };
                let wanted = rule.end(&mut p, wire.mask, &stop, &mut scratch);
                let found = rule.end(&mut p, wire.mask, &stop, &mut window);
                let (Ok(wanted), Ok(found)) = (wanted, found) else {
                    assert_eq!(wanted, found);
                    continue;
                };
                ends += 1;
                near(found.total(), wanted.total());
                alike(&window.ends[up], &scratch.ends[up]);
                assert!(window.ends[up].iter().any(|x| x.abs() > 1e-4));
            }
        }
    }
    assert!(
        known.iter().all(|k| *k > 0) && ends >= 4,
        "{known:?} {ends}"
    );
}

/// Metal further away than it has a say changes nothing, whatever sides of it lie at the same places across the wire. So it
/// does not matter how large a caller makes his windows.
#[test]
fn a_larger_window_has_the_same_answer() {
    let rule = Rule::new(&kit(), Some("typical")).unwrap();
    let layer = rule.layer("m3").unwrap();
    let wire = Wire {
        layer,
        width: 0.1,
        mask: Some(1),
        sides: [None; 2],
    };
    let (mut p, mut scratch) = (Prepared::default(), Scratch::default());
    rule.prepare(&wire, &mut p).unwrap();
    let all = without_order(&rule, layer);
    let mut known = 0;
    for (up, near) in all.iter().enumerate() {
        let side = [Side::Below, Side::Above][up];
        // Sides at the same places, a little beside them, and of other lengths, before and behind.
        let far = near.iter().enumerate().flat_map(|(i, m)| {
            let more = [0.0, 0.01, 0.03][i % 3];
            [-60.0, 50.0].map(|y| Shape {
                across: m.across.map(|x| x + more),
                along: [m.along[0] + y, m.along[1] + y + more],
                ..*m
            })
        });
        // And a wire beside all of it.
        let beside = Shape {
            across: [40.0, 41.0],
            along: [-60.0, 60.0],
            ..near[0]
        };
        let more: Vec<Shape> = near.iter().copied().chain(far).chain([beside]).collect();
        let stop = Stop {
            at: At::End,
            width: 0.1,
            run: 5.0,
            ahead: None,
            metal: &[],
            stops: [false; 2],
        };
        for from in [-0.5, 0.0, 1.0, 2.5, 4.0] {
            let mut ask = |metal: &[Shape]| -> Result<Vec<f64>, Lack> {
                rule.next_metal(layer, side, metal, &mut scratch)?;
                let around = before_plates(up, First::Window(from));
                let found = rule.per_um(&mut p, &around, 1.5, &mut scratch)?;
                let end = rule.end(&mut p, wire.mask, &stop, &mut scratch)?;
                let mut out = vec![found.total(), end.total()];
                out.extend(&scratch.next[up][..near.len()]);
                out.extend(&scratch.ends[up][..near.len()]);
                Ok(out)
            };
            let (found, wanted) = (ask(&more), ask(near));
            let (Ok(found), Ok(wanted)) = (&found, &wanted) else {
                assert_eq!(found, wanted);
                continue;
            };
            known += 1;
            for (i, (a, b)) in found.iter().zip(wanted).enumerate() {
                assert!((a - b).abs() < 1e-12, "{side:?} {from} {i}: {a} {b}");
            }
        }
    }
    assert!(known >= 4, "{known}");
}

/// A window with metal around a wire on another layer, or without any, is a lack.
#[test]
fn a_window_is_of_one_layer() {
    let rule = Rule::new(&kit(), Some("typical")).unwrap();
    let [layer, other] = ["m3", "m4"].map(|l| rule.layer(l).unwrap());
    let wire = Wire {
        layer,
        width: 0.1,
        mask: Some(1),
        sides: [None; 2],
    };
    let (mut p, mut scratch) = (Prepared::default(), Scratch::default());
    rule.prepare(&wire, &mut p).unwrap();
    let mut ask = |scratch: &mut Scratch, from| {
        let around = before_plates(0, First::Window(from));
        let found = rule.per_um(&mut p, &around, 1.0, scratch);
        found.map(|_| ()).map_err(|e| e.kind.word())
    };
    assert_eq!(ask(&mut scratch, 0.0), Err("absent"));
    for (layer, wanted) in [(other, Err("absent")), (layer, Ok(()))] {
        rule.next_metal(layer, Side::Below, &[], &mut scratch)
            .unwrap();
        assert_eq!(ask(&mut scratch, 0.0), wanted);
    }
    assert_eq!(ask(&mut scratch, f64::NAN), Err("size"));
    // Nothing is left of the last window when the next one is not taken.
    let flat = Shape {
        across: [0.0, 1.0],
        along: [1.0, 1.0],
        mask: None,
    };
    let failed = rule.next_metal(layer, Side::Below, &[flat], &mut scratch);
    assert_eq!(failed.unwrap_err().kind.word(), "size");
    assert_eq!(ask(&mut scratch, 0.0), Err("absent"));
}

/// A pattern of ends without a result takes all of its kind with it, and the answer names it.
#[test]
fn a_missing_end_is_named() {
    let rule = Rule::new(&kit(), Some("low")).unwrap();
    let layer = rule.layer("m3").unwrap();
    let wire = Wire {
        layer,
        width: 0.1,
        mask: Some(1),
        sides: [None; 2],
    };
    let (mut p, mut scratch) = (Prepared::default(), Scratch::default());
    rule.prepare(&wire, &mut p).unwrap();
    let crossing = [Shape {
        across: [-9.0, 9.0],
        along: [1.85, 1.95],
        mask: None,
    }];
    let pad = [Shape {
        across: [-0.05, 0.05],
        along: [2.15, 2.4],
        mask: Some(2),
    }];
    let mut ask = |below: First, metal: &[Shape]| {
        let around = before_plates(0, below);
        rule.per_um(&mut p, &around, 2.0, &mut scratch).unwrap();
        let stop = Stop {
            at: At::End,
            width: 0.1,
            run: 2.0,
            ahead: None,
            metal,
            stops: [false; 2],
        };
        let found = rule.end(&mut p, wire.mask, &stop, &mut scratch);
        found.map(|_| ()).map_err(|e| (e.kind.word(), e.why))
    };
    assert_eq!(ask(First::Nothing, &[]), Ok(()));
    let why = "an end with a pad ahead, neighbours that go on, has no result";
    assert_eq!(ask(First::Nothing, &pad), Err(("unsolved", why)));
    let why = "an end near wires that cross below has no result";
    assert_eq!(ask(First::Metal(&crossing), &[]), Err(("unsolved", why)));
}

/// Metal further from an end than [`Rule::end_rows`] says has nothing of it, and metal within does, on both sides of the
/// end.
#[test]
fn an_end_says_how_far_it_needs_metal() {
    let rule = Rule::new(&kit(), Some("typical")).unwrap();
    let layer = rule.layer("m3").unwrap();
    let wire = Wire {
        layer,
        width: 0.1,
        mask: Some(1),
        sides: [None; 2],
    };
    let (mut p, mut scratch) = (Prepared::default(), Scratch::default());
    rule.prepare(&wire, &mut p).unwrap();
    let [back, past] = rule.end_rows(layer, Side::Below).unwrap();
    assert!(back > past && past > 0.1, "{back} {past}");
    let length = 2.0 * back;
    // What the end has on one crossing wire, with its middle this far past the end.
    let mut ask = |at: f64| {
        let crossing = Shape {
            across: [-9.0, 9.0],
            along: [length + at - 0.05, length + at + 0.05],
            mask: None,
        };
        let metal = [crossing];
        let around = before_plates(0, First::Metal(&metal));
        rule.per_um(&mut p, &around, length, &mut scratch).unwrap();
        let stop = Stop {
            at: At::End,
            width: 0.1,
            run: length,
            ahead: None,
            metal: &[],
            stops: [false; 2],
        };
        rule.end(&mut p, wire.mask, &stop, &mut scratch).unwrap();
        scratch.ends[0][0].abs()
    };
    for at in [-back - 0.11, past + 0.11] {
        assert!(ask(at) <= 0.0, "{at}");
    }
    for at in [-0.5 * back, 0.5 * past] {
        assert!(ask(at) > 1e-6, "{at}");
    }
}

/// An end has the same answer, to the last bit, whether a caller gives all metal or only what comes nearer than
/// [`Rule::end_reach`], each rectangle whole; and not when some of that is missing. What is further away is in front of long
/// rows and of short ones.
#[test]
fn an_end_sees_metal_as_far_as_its_reach() {
    let rule = Rule::new(&kit(), Some("typical")).unwrap();
    let layer = rule.layer("m3").unwrap();
    let wire = Wire {
        layer,
        width: 0.1,
        mask: Some(1),
        sides: [None; 2],
    };
    let (mut p, mut scratch) = (Prepared::default(), Scratch::default());
    rule.prepare(&wire, &mut p).unwrap();
    let reach = rule.end_reach(layer, Side::Below).unwrap();
    let length = 3.0 * reach;
    let [near, far] = [length - reach, length + reach];
    let of = |across, along, mask| Shape {
        across,
        along,
        mask,
    };
    let metal = [
        // Under the wire from far before the end to far past it, and only past it.
        of([-0.05, 0.02], [near - 2.0, length + 0.1], None),
        of([0.06, 0.16], [length - 0.1, far + 2.0], Some(1)),
        // A crossing wire, and what is in front of it.
        of([-9.0, 9.0], [length + 0.3, length + 0.4], None),
        of([-9.0, 9.0], [far - 0.05, far + 0.05], Some(2)),
        // All of it is further away.
        of([-0.03, 0.01], [near - 3.0, near - 2.1], Some(2)),
        of([-0.3, 0.1], [far + 2.1, far + 3.0], Some(2)),
        of([1.0, 9.0], [near - 0.2, near], Some(1)),
        of([-9.0, 9.0], [far + 3.0, far + 3.1], Some(1)),
    ];
    let mut ask = |metal: &[Shape]| {
        let around = before_plates(0, First::Metal(metal));
        rule.per_um(&mut p, &around, length, &mut scratch).unwrap();
        let stop = Stop {
            at: At::End,
            width: 0.1,
            run: length,
            ahead: None,
            metal: &[],
            stops: [false; 2],
        };
        let found = rule.end(&mut p, wire.mask, &stop, &mut scratch).unwrap();
        let ends = scratch.ends[0].iter().take(4);
        ends.chain([&found.total()]).map(|x| x.to_bits()).collect()
    };
    let within = |by: f64| -> Vec<Shape> {
        let comes = |m: &&Shape| m.along[0] < length + by && m.along[1] > length - by;
        metal.iter().filter(comes).copied().collect()
    };
    let wanted: Vec<u64> = ask(&metal);
    assert_eq!(within(reach).len(), 4);
    assert_eq!(ask(&within(reach)), wanted);
    assert_ne!(ask(&metal[..2]), wanted);
}

/// What goes on from a rectangle has to be given too where the two touch over more than a corner, and not where they meet
/// at a corner only. That is so for a piece and for its end.
#[test]
fn metal_goes_on_over_more_than_a_corner() {
    let rule = Rule::new(&kit(), Some("typical")).unwrap();
    let layer = rule.layer("m3").unwrap();
    let wire = Wire {
        layer,
        width: 0.1,
        mask: Some(1),
        sides: [None; 2],
    };
    let (mut p, mut scratch) = (Prepared::default(), Scratch::default());
    rule.prepare(&wire, &mut p).unwrap();
    let length = 2.0;
    let far = length + 1.5 * rule.end_reach(layer, Side::Below).unwrap();
    let of = |across, along| Shape {
        across,
        along,
        mask: None,
    };
    let under = of([-0.02, 0.06], [-0.5, far]);
    let mut ask = |more: [f64; 2]| -> Vec<u64> {
        let metal = [under, of(more, [far, far + 2.0])];
        let around = before_plates(0, First::Metal(&metal));
        let piece = rule.per_um(&mut p, &around, length, &mut scratch).unwrap();
        let stop = Stop {
            at: At::End,
            width: 0.1,
            run: length,
            ahead: None,
            metal: &[],
            stops: [false; 2],
        };
        let end = rule.end(&mut p, wire.mask, &stop, &mut scratch).unwrap();
        let (next, ends) = (scratch.next[0][0], scratch.ends[0][0]);
        let all = [piece.total(), end.total(), next, ends];
        all.map(f64::to_bits).to_vec()
    };
    let alone = ask([5.0, 6.0]);
    for corner in [[0.06, 0.2], [-0.2, -0.02]] {
        assert_eq!(ask(corner), alone, "{corner:?}");
    }
    for goes_on in [[-0.02, 0.06], [0.0, 0.2], [0.059, 0.2]] {
        assert_ne!(ask(goes_on), alone, "{goes_on:?}");
    }
}

/// Metal on a second layer with its sides the wrong way round, without a width or a length, or without a number is no
/// answer, as on the next layer.
#[test]
fn metal_on_a_second_layer_has_a_size() {
    let rule = Rule::new(&kit(), Some("typical")).unwrap();
    let layer = rule.layer("m3").unwrap();
    let wire = Wire {
        layer,
        width: 0.1,
        mask: Some(1),
        sides: [None; 2],
    };
    let (mut p, mut scratch) = (Prepared::default(), Scratch::default());
    rule.prepare(&wire, &mut p).unwrap();
    let mut ask = |across, along| {
        let metal = [Rect { across, along }];
        let mut around = before_plates(0, First::Nothing);
        around.second[0] = Second::Metal(&metal);
        let found = rule.per_um(&mut p, &around, 1.0, &mut scratch);
        found.map(|_| ()).map_err(|e| e.kind.word())
    };
    let right = [0.0, 1.0];
    assert_eq!(ask(right, right), Ok(()));
    for wrong in [[1.0, 0.0], [1.0, 1.0], [f64::NAN, 1.0], [0.0, f64::NAN]] {
        assert_eq!(ask(wrong, right), Err("size"), "{wrong:?}");
        assert_eq!(ask(right, wrong), Err("size"), "{wrong:?}");
    }
}

/// The gap in front of metal over a piece matters far beyond the metal itself. What is further away than
/// [`Rule::next_reach`] moves an end by less than a tenth of the height, and nearer metal does move it.
#[test]
fn a_caller_finds_the_metal_in_front() {
    let rule = Rule::new(&kit(), Some("typical")).unwrap();
    let layer = rule.layer("m3").unwrap();
    let wire = Wire {
        layer,
        width: 0.1,
        mask: Some(1),
        sides: [None; 2],
    };
    let (mut p, mut scratch) = (Prepared::default(), Scratch::default());
    rule.prepare(&wire, &mut p).unwrap();
    let reach = rule.next_reach(&mut p, Side::Below).unwrap()[1];
    let shape = |from: f64, to: f64| Shape {
        across: [-9.0, 9.0],
        along: [from, to],
        mask: None,
    };
    let length = 1.0;
    let mut ask = |metal: &[Shape]| {
        let around = before_plates(0, First::Metal(metal));
        rule.per_um(&mut p, &around, length, &mut scratch).unwrap()
    };
    let over = shape(0.3, 0.4);
    let plate = ask(&[shape(-20.0, 20.0)]).planes[0][0];
    let alone = ask(&[over]).planes[0][0];
    let moved = |found: PerUm| (found.planes[0][0] - alone).abs() / plate * length;
    let front = |from: f64| [over, shape(from, from + 0.1)];
    // The distance between the two metals is a little less than the height from the middle of the wire.
    let height = rule
        .plates(rule.next(layer)[0].unwrap(), layer)
        .unwrap()
        .height;
    let beyond = moved(ask(&front(length + reach + 1e-6)));
    assert!(beyond < 0.1 * height, "{beyond} {height}");
    let near = moved(ask(&front(length + 0.1)));
    assert!(near > beyond, "{near} {beyond}");
}

/// Two pieces of metal so close that no gap is left between them in silicon have a value, and the last digit of where they
/// are has no say in that.
#[test]
fn metal_without_a_gap_in_silicon_has_a_value() {
    let kit = kit();
    let rule = Rule::new(&kit, Some("typical")).unwrap();
    let wire = Wire {
        layer: rule.layer("m3").unwrap(),
        width: 0.2,
        mask: Some(1),
        sides: [None; 2],
    };
    // What the piece and its end have of two pieces with a gap between them, all moved along the wire.
    let ask = |gap: f64, begin: f64| {
        let of = |along: [f64; 2], mask: u32| Shape {
            across: [-2.0, 2.0],
            along: along.map(|y| y + begin),
            mask: Some(mask),
        };
        let metal = [of([0.2, 0.3], 2), of([0.3 + gap, 0.6 + gap], 1)];
        let (mut p, mut scratch) = (Prepared::default(), Scratch::default());
        rule.prepare(&wire, &mut p).unwrap();
        rule.next_metal(wire.layer, Side::Above, &metal, &mut scratch)
            .unwrap();
        let around = before_plates(1, First::Window(begin));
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
    // The process takes all of a drawn gap of 0.04.
    let none = ask(0.04, 0.0);
    for begin in [0.0, 0.3, 0.7, 1.1, 1000.1] {
        for (gap, near) in [(0.04, 1e-10), (0.04 + 1e-9, 1e-8), (0.04 - 1e-9, 1e-8)] {
            for (x, y) in ask(gap, begin).iter().zip(none) {
                assert!((x - y).abs() < near, "{gap} {begin} {x} {y}");
            }
        }
    }
    // The ends of both then act over what is between them, and no further: the metal covers the piece without a hole, so
    // closer metal of the same sizes covers as much less as it lies closer.
    let [a, b, c] = [0.03, 0.02, 0.01].map(|gap| ask(gap, 0.0)[0]);
    assert!(none[0] > a && a > b && b > c);
    assert!(((none[0] - a) - (a - b)).abs() < 1e-10 && ((a - b) - (b - c)).abs() < 1e-10);
}

/// Metal is needed when one of its places lies where places count, also when they come to 0 in all, and not when all of
/// them lie further to one side. What is not needed has no lack and no mark, and never a say in a number.
#[test]
fn metal_is_needed_by_its_places_and_not_by_their_sum() {
    let kit = kit();
    let rule = Rule::new(&kit, Some("typical")).unwrap();
    let wire = Wire {
        layer: rule.layer("m3").unwrap(),
        width: 0.2,
        mask: Some(1),
        sides: [None; 2],
    };
    let ask = |metal: &[Shape], begin: f64| {
        let moved = |m: &Shape| Shape {
            along: m.along.map(|y| y + begin),
            ..*m
        };
        let metal: Vec<Shape> = metal.iter().map(moved).collect();
        let (mut p, mut scratch) = (Prepared::default(), Scratch::default());
        rule.prepare(&wire, &mut p).unwrap();
        rule.next_metal(wire.layer, Side::Above, &metal, &mut scratch)
            .unwrap();
        let around = before_plates(1, First::Window(begin));
        rule.per_um(&mut p, &around, 1.0, &mut scratch)
    };
    let of = |across: [f64; 2], along: [f64; 2], mask: u32| Shape {
        across,
        along,
        mask: Some(mask),
    };
    let is_beyond = |found: &PerUm| found.marks.iter().any(|m| m.0 == Word::Beyond);
    // The places of the last one come to 0. It is wider than all that were solved, or has no table for its mask.
    let metal = [
        of([-3.8, 1.86], [-0.18, 1.02], 2),
        of([2.01, 3.92], [3.22, 4.42], 1),
        of([-2.41, 1.91], [3.32, 4.52], 2),
        of([1.6, 2.37], [0.42, 1.62], 1),
    ];
    // Here the sides of the last one act at one place, and nothing counts between them.
    let none = [
        of([-1.01, 3.04], [2.04, 2.14], 2),
        of([-2.79, -2.55], [3.47, 3.99], 1),
        of([-1.01, 3.04], [3.82, 3.92], 3),
    ];
    for begin in [0.0, 0.3, 0.7, 1.1] {
        assert!(is_beyond(&ask(&metal, begin).unwrap()), "{begin}");
        let plain = ask(&metal[..3], begin).unwrap();
        let [a, b, c, last] = metal;
        let no_table = Shape {
            mask: Some(3),
            ..last
        };
        let found = ask(&[a, b, c, no_table], begin);
        assert_eq!(found.unwrap_err().why, "no table for this pair of masks");
        // The same one far to the side has no say at all.
        let far = Shape {
            across: last.across.map(|x| x + 40.0),
            ..no_table
        };
        assert_eq!(ask(&[a, b, c, far], begin), Ok(plain), "{begin}");
        assert!(ask(&none, begin).is_ok(), "{begin}");
    }
}

/// Breaks when a neighbour counts as wide as our wire, or when its width makes a lack.
#[test]
fn a_neighbour_has_its_own_width() {
    // Tables of etch that are an error outside their points, the last of which is 0.4 for the width.
    let strict = MADE_UP.replace("\"outside\": \"hold\"", "\"outside\": \"error\"");
    assert_ne!(strict, MADE_UP);
    let read = |text: &str| Kit::read(text.as_bytes(), &Limits::default()).unwrap();
    // Its patterns are for the geometry with such tables.
    let [old, new] = [&kit(), &read(&strict)].map(|k| solved_for(k.content(), "nominal").unwrap());
    let strict = read(&strict.replace(&old, &new));
    let ask = |kit: &Kit, name: &str, ours: f64, other: f64| {
        let rule = Rule::new(kit, Some("typical")).unwrap();
        let wire = Wire {
            layer: rule.layer(name).unwrap(),
            width: ours,
            mask: Some(1),
            sides: [
                Some(Beside {
                    spacing: 0.2,
                    width: other,
                    mask: Some(2),
                }),
                None,
            ],
        };
        let (mut p, mut scratch) = (Prepared::default(), Scratch::default());
        rule.prepare(&wire, &mut p)?;
        let around = Around {
            first: [First::Nothing; 2],
            second: [Second::Share(1.0), Second::Share(1.0)],
            third: [Third::Share(1.0), Third::Share(1.0)],
        };
        let around = if name == "m3" {
            Around {
                third: [Third::NoLayer; 2],
                ..around
            }
        } else {
            Around {
                second: [Second::Share(1.0), Second::NoLayer],
                third: [Third::Share(1.0), Third::NoLayer],
                ..around
            }
        };
        rule.per_um(&mut p, &around, 1.0, &mut scratch)
            .map(|c| c.beside[0])
    };
    let usual = kit();
    // Wider metal grows more here, so the gap is smaller and the coupling larger.
    let [narrow, same, wide] = [0.1, 0.2, 0.4].map(|w| ask(&usual, "m3", 0.2, w).unwrap());
    assert!(
        1.005 * narrow < same && 1.005 * same < wide,
        "{narrow} {same} {wide}"
    );
    // The layer has no largest width: the last point of the table, for the neighbour only.
    let widest = ask(&strict, "m3", 0.2, 0.4).unwrap();
    assert_eq!(ask(&strict, "m3", 0.2, 50.0), Ok(widest));
    assert_eq!(ask(&strict, "m3", 0.5, 0.2).unwrap_err().kind, Kind::Range);
    // Between the smallest and the largest width of the layer, or up to ours where that is larger.
    let [least, most] = [0.1, 0.6].map(|w| ask(&usual, "m4", 0.2, w).unwrap());
    assert_ne!(least, most);
    assert_eq!(ask(&usual, "m4", 0.2, 0.01), Ok(least));
    assert_eq!(ask(&usual, "m4", 0.2, 50.0), Ok(most));
    assert_ne!(ask(&usual, "m4", 0.7, 0.6), ask(&usual, "m4", 0.7, 0.7));
    assert_eq!(ask(&usual, "m4", 0.7, 50.0), ask(&usual, "m4", 0.7, 0.7));
    for none in [0.0, -1.0, f64::NAN, f64::INFINITY] {
        assert_eq!(ask(&usual, "m3", 0.2, none).unwrap_err().kind, Kind::Size);
    }
}

/// Breaks when a layer is said to go by the width of a neighbour and does not, or the other way round.
#[test]
fn a_layer_says_whether_the_width_of_a_neighbour_counts() {
    let says = |kit: &Kit| {
        let rule = Rule::new(kit, Some("typical")).unwrap();
        ["m1", "m2", "m3", "m4", "m5"].map(|n| rule.neighbour_width(rule.layer(n).unwrap()))
    };
    // `m2` by its bottom only, `m3` and `m4` by their etch too.
    assert_eq!(says(&kit()), [false, true, true, true, false]);
    let mut c = kit().content().clone();
    let set = c.geometry.iter_mut().find(|(n, _)| n == "nominal").unwrap();
    let metal = set.1.metals.iter_mut().find(|(n, _)| n == "m3").unwrap();
    metal.1.bias.clear();
    metal.1.bottom_move = None;
    let new = solved_for(&c, "nominal").unwrap();
    let solved = c.capacitance.iter_mut().filter(|(n, _)| n == "nominal");
    solved.for_each(|(_, set)| set.solved_for.clone_from(&new));
    // The etch for its resistance still does.
    assert!(says(&Kit::new(c.clone()).unwrap())[2]);
    let wires = c.resistance.iter_mut().flat_map(|(_, r)| &mut r.wires);
    wires.for_each(|(_, w)| w.bias = None);
    let plain = Kit::new(c).unwrap();
    assert_eq!(says(&plain), [false, true, false, true, false]);
    for (kit, same) in [(&plain, true), (&kit(), false)] {
        let rule = Rule::new(kit, Some("typical")).unwrap();
        let ask = |other: f64| {
            let beside = Some(Beside {
                spacing: 0.17,
                width: other,
                mask: Some(2),
            });
            let wire = Wire {
                layer: rule.layer("m3").unwrap(),
                width: 0.2,
                mask: Some(1),
                sides: [beside, None],
            };
            let around = Around {
                first: [First::Nothing; 2],
                second: [Second::Share(1.0); 2],
                third: [Third::NoLayer; 2],
            };
            let (mut p, mut scratch) = (Prepared::default(), Scratch::default());
            rule.prepare(&wire, &mut p).unwrap();
            let found = rule.per_um(&mut p, &around, 1.0, &mut scratch).unwrap();
            let ohm = rule.ohm_per_um(&wire, 25.0, None).unwrap().0;
            (found, ohm)
        };
        for other in [0.1, 0.33, 7.0] {
            assert_eq!(ask(other) == ask(0.2), same, "{other}");
        }
    }
}
