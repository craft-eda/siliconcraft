//! The work on a file never comes from a product of sizes that the file has chosen. These tests count steps and take no
//! time: a file that asks for too much is refused before they are made.

use crate::content::{
    Axis, Content, Edge, GeometrySet, Grid, Quantity, Record, Shape, Sizes, Table, TableAxis, What,
};
use crate::rule::{Prepared, Rule, Side, Wire};
use crate::{Fault, Kit, Limits, RCM0102, RCM0201, json, solved_for, steps, write};

fn made_up() -> Content {
    let bytes = include_bytes!("../tests/data/made-up.json");
    let kit = Kit::read(bytes, &Limits::default()).unwrap();
    kit.content().clone()
}

fn patterns(c: &mut Content) -> &mut Vec<Record> {
    let set = c.capacitance.iter_mut().find(|(n, _)| n == "nominal");
    &mut set.unwrap().1.patterns
}

/// The fault of this code, and the steps that were made until then.
fn refused<T: std::fmt::Debug>(found: Result<T, Vec<Fault>>) -> (Fault, usize) {
    let all = found.unwrap_err();
    let mut first = all.into_iter().filter(|f| f.code == RCM0102);
    (first.next().unwrap(), steps::take())
}

#[expect(clippy::cast_precision_loss, reason = "small counts")]
fn axis(name: &str, count: usize) -> Axis {
    Axis {
        sets: vec![name.to_owned()],
        points: (0..count).map(|i| vec![i as f64]).collect(),
    }
}

/// Breaks when `null` is free: a list of it takes as much memory as one of numbers.
#[test]
fn null_counts_as_a_value() {
    let limits = Limits {
        values: 3,
        ..Limits::default()
    };
    assert!(json::parse(b"[null, 1, [null]]", &limits).is_ok());
    for text in ["[null, 1, [null, null]]", "{\"a\": [1, 2, 3], \"b\": null}"] {
        let fault = json::parse(text.as_bytes(), &limits).unwrap_err();
        assert_eq!(fault.code, RCM0102, "{text}");
        assert!(fault.text.contains("more than 3 numbers"), "{fault}");
    }
}

/// Reads the text of a content that no tool may write.
fn read(c: &Content) -> Result<Kit, Vec<Fault>> {
    steps::take();
    Kit::read(write::content(c).to_text().as_bytes(), &Limits::default())
}

/// Breaks when the places of a repeated shape are worked out for each point of the axes although there are no values for them.
#[test]
fn values_come_before_points() {
    let mut c = made_up();
    let usual = {
        let kit = read(&c).unwrap();
        assert!(kit.notes().iter().all(|f| f.code != RCM0201));
        steps::take()
    };
    let repeated = |r: &&mut Record| r.shapes.iter().any(|s| s.repeat.is_some());
    let r = patterns(&mut c).iter_mut().find(repeated).unwrap();
    // 16 values for 800 points.
    assert_eq!(r.points(), 16);
    r.axes.push(axis("more", 50));
    let kit = read(&c).unwrap();
    let is_it = |f: &&Fault| f.code == RCM0201 && f.text.contains("has 16 values for 800 points");
    assert_eq!(
        kit.notes().iter().filter(is_it).count(),
        1,
        "{:?}",
        kit.notes()
    );
    assert_eq!(steps::take(), usual - 16);
}

/// Breaks when a record can have more points than it may, or its sums more terms at all points.
#[test]
fn a_record_has_few_points() {
    let mut c = made_up();
    let r = &mut patterns(&mut c)[0];
    r.axes = vec![axis("p", 32), axis("q", 32)];
    let (fault, count) = refused(read(&c));
    assert!(
        fault.text.contains("more than 1000 points of a record"),
        "{fault}"
    );
    assert!(count < 2000, "{count}");
    let mut c = made_up();
    patterns(&mut c)[0]
        .fixed
        .extend((0..17).map(|i| (format!("p{i}"), 1.0)));
    let (fault, _) = refused(read(&c));
    assert!(fault.text.contains("more than 16 parameters"), "{fault}");
    // A tool that makes a file is told as well.
    let (fault, _) = refused(Kit::new(c));
    assert!(fault.text.contains("more than 16 parameters"), "{fault}");
    let few = Limits {
        terms: 1000,
        ..Limits::default()
    };
    let (fault, _) = refused(Kit::read(
        include_bytes!("../tests/data/made-up.json"),
        &few,
    ));
    assert!(
        fault.text.contains("more than 1000 terms of records"),
        "{fault}"
    );
}

/// Breaks when a file can have so many names that looking for each one is work of its own.
#[test]
fn there_are_few_names() {
    type Change = fn(&mut Content);
    let cases: [(Change, &str); 6] = [
        (
            |c| c.layers[0].1.masks = (0..17).collect(),
            "more than 16 masks",
        ),
        (|c| more(&mut c.layers, 257), "more than 256 layers"),
        (|c| more(&mut c.corners, 257), "more than 256 corners"),
        (|c| more(&mut c.vias, 257), "more than 256 kinds of vias"),
        (|c| more(&mut c.geometry, 65), "more than 64 sets"),
        (|c| tables(&mut c.geometry[0].1), "more than 500000 numbers"),
    ];
    for (change, text) in cases {
        let mut c = made_up();
        change(&mut c);
        let (fault, _) = refused(Kit::new(c));
        assert!(fault.text.contains(text), "{fault}");
    }
}

fn more<T: Clone>(all: &mut Vec<(String, T)>, count: usize) {
    let one = all[0].1.clone();
    let names = (all.len()..count).map(|i| (format!("more {i}"), one.clone()));
    all.extend(names.collect::<Vec<_>>());
}

/// A table that no process has.
fn tables(set: &mut GeometrySet) {
    let points: Vec<f64> = (1..=250_001).map(f64::from).collect();
    let table = Table::Grid(Grid {
        axes: vec![TableAxis {
            name: Quantity::Width,
            sizes: Sizes::Drawn,
            points: points.clone(),
        }],
        values: points,
        strict: false,
    });
    set.metals[0].1.bottom_move = Some(table);
}

/// The patterns with crossing wires, and those of the same wires without, as if one axis set all sizes at once.
fn at_once(count: usize) -> Kit {
    let mut c = made_up();
    for r in patterns(&mut c) {
        let sets: Vec<String> = r.axes.iter().flat_map(|a| a.sets.clone()).collect();
        if !sets.iter().any(|s| s == "cw" || s == "g") || sets.iter().any(|s| s == "shift") {
            continue;
        }
        let least: Vec<f64> = r.axes.iter().flat_map(|a| a.points[0].clone()).collect();
        // Each point has another value of each size, and in no order that is like another one's.
        let point = |i: usize| {
            let one = |(k, (name, x)): (usize, (&String, &f64))| {
                let place = (i * (2 * k + 1)) % count;
                #[expect(clippy::cast_precision_loss, reason = "small counts")]
                let more = 1e-3 * place as f64;
                if name == "sunk" || name == "kf" {
                    *x
                } else {
                    x + more
                }
            };
            sets.iter().zip(&least).enumerate().map(one).collect()
        };
        let points = (0..count).map(point).collect();
        r.axes = vec![Axis {
            sets: sets.clone(),
            points,
        }];
        for (_, list) in r.charge.iter_mut().chain(&mut r.potential) {
            let first = list.iter().flatten().next().copied();
            *list = vec![first; count];
        }
        r.missing.clear();
        r.reached = vec![Some(1e-3)];
    }
    Kit::new(c).unwrap()
}

/// Breaks when curves are made for a grid of sizes before its places are counted, and when one place costs more than a look
/// at each point of its use.
#[test]
fn a_grid_has_few_places() {
    steps::take();
    let kit = at_once(8);
    steps::take();
    Rule::new(&kit, Some("typical")).unwrap();
    let small = steps::take();
    assert!(small < 20 * 8 * 1_000_000, "{small}");
    // 32 points are a grid of 32^4 places.
    let kit = at_once(32);
    steps::take();
    let fault = Rule::new(&kit, Some("typical")).unwrap_err();
    assert_eq!(fault.code, RCM0102);
    assert!(fault.text.contains("more than 1000000 places"), "{fault}");
    let points = kit
        .content()
        .capacitance
        .iter()
        .flat_map(|(_, s)| &s.patterns);
    let all: usize = points.map(|r| r.points() * r.shapes.len()).sum();
    // The shapes of each point, once for each use that a record could have and once for the checks.
    let count = steps::take();
    assert!(count <= 4 * all, "{count} for {all}");
}

/// The charges on the wires of one second layer are this many times larger, or its drawn width is.
fn rows(times: f64, narrow: Option<f64>) -> Kit {
    let mut c = made_up();
    let rows = |r: &&mut Record| r.pattern.contains("alone, wires of m1 along");
    for r in patterns(&mut c).iter_mut().filter(rows) {
        let on = r.charge.iter_mut().filter(|(g, _)| g == "row");
        on.flat_map(|(_, l)| l).flatten().for_each(|x| *x *= times);
    }
    let m1 = c.layers.iter_mut().find(|(n, _)| n == "m1").unwrap();
    m1.1.width = [narrow.or(m1.1.width[0]), None];
    Kit::new(c).unwrap()
}

/// Breaks when a charge of the file says how many wires of a row are added up. With the first factors that takes time, and
/// with the last one it has no end.
#[test]
fn a_charge_is_no_number_of_wires() {
    let count = |kit: &Kit| {
        steps::take();
        let found = Rule::new(kit, Some("typical"));
        (found, steps::take())
    };
    let (_, usual) = count(&rows(1.0, None));
    for times in [1e3, 1e5, 1e300] {
        let (found, here) = count(&rows(times, None));
        found.unwrap();
        assert!(here <= usual, "{here} for {usual} at {times}");
    }
    // The reach is without the drawn width, so wires can be as wide as this lets them be.
    let (found, here) = count(&rows(1e7, Some(1e7)));
    let fault = found.unwrap_err();
    assert_eq!(fault.code, RCM0102);
    assert!(fault.text.contains("more than 1000000 places"), "{fault}");
    assert!(here <= usual, "{here} for {usual}");
}

/// Wires without neighbours at so many widths, and those with one and with two at as many gaps, each in a record of its own.
fn apart(count: usize) -> Kit {
    let mut c = made_up();
    let places = |name: &str, from: f64| {
        let mut all = axis(name, count);
        for p in &mut all.points {
            p[0] = from + 1e-3 * p[0];
        }
        all
    };
    for r in patterns(&mut c) {
        let sizes = match r.pattern.as_str() {
            "alone, planes m2 and m4" => [places("w", 0.1), axis("g", 0)],
            "one beside, planes m2 and m4" | "two beside, planes m2 and m4" => [
                Axis {
                    sets: vec!["w".to_owned()],
                    points: vec![vec![0.1]],
                },
                places("g", 0.1),
            ],
            _ => continue,
        };
        r.axes = sizes.into_iter().filter(|a| !a.points.is_empty()).collect();
        for (_, list) in r.charge.iter_mut().chain(&mut r.potential) {
            let first = list.iter().flatten().next().copied();
            *list = vec![first; count];
        }
        r.missing.clear();
        r.reached = vec![Some(1e-3)];
    }
    Kit::new(c).unwrap()
}

/// Breaks when the widths of one record and the gaps of another one make a grid that nobody counts, and when one place of it
/// costs a look at all points.
#[test]
fn sizes_of_two_records_are_a_grid() {
    let work = |count: usize| {
        let kit = apart(count);
        steps::take();
        let found = Rule::new(&kit, Some("typical"));
        (found.map(|_| ()), steps::take())
    };
    let (found, few) = work(50);
    found.unwrap();
    let (found, more) = work(200);
    found.unwrap();
    // 16 times as many places.
    assert!(more < 20 * few, "{more} for {few}");
    assert!(more < 20 * 200 * 200, "{more}");
    let (found, count) = work(1000);
    let fault = found.unwrap_err();
    assert_eq!(fault.code, RCM0102);
    assert!(fault.text.contains("more than 1000000 places"), "{fault}");
    assert!(count < 1_000_000, "{count}");
}

/// Breaks when the spacings of crossing wires say how many gaps are tried for how far metal has a say. That goes on for as long
/// as the reach changes by little against the height of the layers, which here are far apart too.
#[test]
fn spacings_far_apart_are_few_steps() {
    let count = |times: f64| {
        let mut c = made_up();
        for (_, set) in &mut c.geometry {
            for (_, m) in &mut set.metals {
                (m.bottom, m.thickness) = (times * m.bottom, times * m.thickness);
            }
        }
        for r in patterns(&mut c) {
            for a in &mut r.axes {
                let Some(k) = a.sets.iter().position(|s| s == "cs") else {
                    continue;
                };
                let last = a.points.iter().map(|p| p[k]).fold(0.0, f64::max);
                let last = a.points.iter_mut().filter(|p| p[k] >= last);
                last.for_each(|p| p[k] *= times.powf(0.99));
            }
        }
        for i in 0..c.capacitance.len() {
            let of = c.capacitance[i].1.geometry.clone();
            c.capacitance[i].1.solved_for = solved_for(&c, &of).unwrap();
        }
        let rule = Rule::new(&Kit::new(c).unwrap(), Some("typical")).unwrap();
        let w = Wire {
            layer: rule.layer("m3").unwrap(),
            width: 0.2,
            mask: Some(1),
            sides: [None; 2],
        };
        let mut p = Prepared::default();
        rule.prepare(&w, &mut p).unwrap();
        steps::take();
        rule.next_reach(&mut p, Side::Below).unwrap();
        steps::take()
    };
    let usual = count(1.0);
    assert!(usual > 0 && usual < 1000, "{usual}");
    // Two widths of crossing wires, and with each of two planes behind them.
    let far = count(1e270);
    assert!(far <= 4000, "{far}");
}

/// Breaks when each point is compared with any number of others.
#[test]
fn a_use_has_few_points() {
    let mut c = made_up();
    let all = patterns(&mut c);
    let r = all
        .iter()
        .find(|r| r.pattern.contains("one beside, planes m2 and m4"));
    let mut r = r.unwrap().clone();
    let gaps = |from: u32| Axis {
        points: axis("g", 500)
            .points
            .iter()
            .map(|p| vec![1.0 + 0.002 * (p[0] + 500.0 * f64::from(from))])
            .collect(),
        sets: vec!["g".to_owned()],
    };
    for i in 0..3 {
        r.pattern = format!("more {i}");
        r.axes = vec![
            Axis {
                points: vec![vec![0.1]],
                sets: vec!["w".to_owned()],
            },
            gaps(i),
        ];
        for (_, list) in &mut r.charge {
            *list = vec![list[0]; 500];
        }
        r.reached.truncate(1);
        all.push(r.clone());
    }
    let fault = Rule::new(&Kit::new(c).unwrap(), Some("typical")).unwrap_err();
    assert_eq!(fault.code, RCM0102);
    assert!(
        fault
            .text
            .contains("more than 1000 points of records for one use"),
        "{fault}"
    );
    assert!(fault.place.ends_with("more 1"), "{fault}");
}

/// Breaks when the shapes beside each cut are compared with those of all others without an end.
#[test]
fn cuts_are_compared_with_an_end() {
    let mut c = made_up();
    let all = patterns(&mut c);
    let is_cut = |r: &&Record| r.shapes.iter().any(|s| matches!(s.what, What::Cut { .. }));
    let r = all.iter().find(is_cut).unwrap().clone();
    let beside = |s: &&Shape| matches!(&s.what, What::Metal { group, .. } if group != "own");
    let one = r.shapes.iter().find(beside).unwrap().clone();
    let place = |i: u32| Edge::At(vec![("um".to_owned(), 1.0 + 0.01 * f64::from(i))]);
    for k in 0..400 {
        let mut r = r.clone();
        r.pattern = format!("more {k}");
        // The same shapes in the other order for every second one, and one that no other record has.
        let count = 240;
        for i in 0..count {
            let i = if k % 2 == 0 { i } else { count - i };
            let i = if i == count / 2 { 1000 + k } else { i };
            let mut s = one.clone();
            s.x = [place(i), place(i + 1)];
            r.shapes.push(s);
        }
        all.push(r);
    }
    let kit = Kit::new(c).unwrap();
    steps::take();
    let fault = Rule::new(&kit, Some("typical")).unwrap_err();
    assert_eq!(fault.code, RCM0102, "{fault}");
    assert!(
        fault.text.contains("10000000 comparisons of shapes"),
        "{fault}"
    );
    assert!(steps::take() < 11_000_000);
}
