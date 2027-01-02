#![allow(clippy::unwrap_used, reason = "test code")]

use super::*;
use crate::file::{build, parse};
use crate::fixture::{MET1, MET2, MET3, die, geometry, port, ports, pt, request};
use crate::ports::bind;

const RULES: &str = r#"
[[group]]
name = "data"
ports = ["d[*]"]
ordered = true

[[region]]
groups = ["data"]
edge = "left"
from_um = 0.02
to_um = 0.08

[[mirror]]
ports = ["tx_p", "tx_n"]

[[exclude]]
edge = "top"
from_um = 0.0
to_um = 0.03

[[layer]]
ports = ["p0"]
layers = ["met3"]
"#;

fn bound() -> Bound {
    let r = build(
        &parse(RULES, "r.toml").unwrap(),
        &ports(),
        1000,
        Some(&request()),
    )
    .unwrap()
    .rules;
    bind(&r, &geometry(), die(), &ports()).unwrap()
}

fn pin(name: &str, x: i32, y: i32, layer: LayerId) -> PinAt {
    PinAt {
        port: port(name),
        at: pt(x, y),
        layer: Some(layer),
        shape: None,
    }
}

/// A placement that meets every rule: p0 to p9 on the bottom and top, the group down the left
/// edge in list order, the pair across the bottom and top.
fn clean() -> Vec<PinAt> {
    let mut v = vec![pin("p0", 10, 0, MET3)];
    for i in 1..9 {
        v.push(pin(&format!("p{i}"), 10 * i + 10, 0, MET1));
    }
    v.push(pin("p9", 90, 100, MET1));
    // Down the left edge: d[0] at 80, d[1] at 60, ...
    for i in 0..4 {
        v.push(pin(&format!("d[{i}]"), 0, 80 - 20 * i, MET2));
    }
    v.push(pin("tx_p", 50, 0, MET3));
    v.push(pin("tx_n", 50, 100, MET3));
    v
}

fn run(pins: &[PinAt]) -> Report {
    check(&bound(), &geometry(), &ports(), pins)
}

/// The kinds with findings: code and lines.
fn found(r: &Report) -> Vec<(&str, Vec<String>)> {
    r.kinds
        .iter()
        .filter(|k| k.count > 0)
        .map(|k| (k.code.as_str(), k.first.clone()))
        .collect()
}

fn replace(mut v: Vec<PinAt>, p: PinAt) -> Vec<PinAt> {
    let at = v.iter().position(|x| x.port == p.port).unwrap();
    v[at] = p;
    v
}

#[test]
fn a_placement_that_meets_every_rule_is_clean() {
    let r = run(&clean());
    assert_eq!(found(&r), [] as [(&str, Vec<String>); 0]);
    assert!(r.clean());
    assert_eq!((r.ports, r.pins), (16, 16));
    assert_eq!(r.errors(), []);
    assert_eq!(r.summary(), None);
}

#[test]
fn a_pin_below_the_area_of_its_layer_is_pin0042() {
    let mut geo = geometry();
    // met1, width 4: an area of 40 DBU2 needs a depth of 10.
    for e in &mut geo.slots.vertical {
        if e.layer == MET1 {
            e.min_area = Some(40);
        }
    }
    let shaped = |w: i32, d: i32| PinAt {
        shape: Some(crate::pin_rect(crate::Edge::Bottom, w, d)),
        ..pin("p5", 60, 0, MET1)
    };
    // One unit below the area, then exactly the area.
    let r = check(&bound(), &geo, &ports(), &replace(clean(), shaped(4, 9)));
    assert_eq!(
        found(&r),
        [(
            "PIN0042",
            vec![
                "p5 at (60, 0) on met1: 4 by 9 DBU, 36 DBU2, below the area of 40 DBU2".to_owned()
            ]
        )]
    );
    let r = check(&bound(), &geo, &ports(), &replace(clean(), shaped(4, 10)));
    assert_eq!(found(&r), [] as [(&str, Vec<String>); 0]);
    // A layer without an area, and a pin without a shape, have nothing to check.
    let r = run(&replace(clean(), shaped(4, 1)));
    assert_eq!(found(&r), [] as [(&str, Vec<String>); 0]);
    let r = check(&bound(), &geo, &ports(), &clean());
    assert_eq!(found(&r), [] as [(&str, Vec<String>); 0]);
}

#[test]
fn a_port_without_a_pin_is_pin0022() {
    let v: Vec<PinAt> = clean()
        .into_iter()
        .filter(|p| p.port != port("p5"))
        .collect();
    assert_eq!(found(&run(&v)), [("PIN0022", vec!["p5".to_owned()])]);
}

#[test]
fn a_pin_off_the_edges_or_on_a_corner_is_pin0023() {
    for at in [pt(50, 50), pt(0, 0), pt(100, 100), pt(50, -1)] {
        let v = replace(
            clean(),
            PinAt {
                at,
                ..pin("p5", 0, 0, MET1)
            },
        );
        let r = run(&v);
        assert_eq!(
            found(&r),
            [(
                "PIN0023",
                vec![format!(
                    "p5 at ({}, {}) (boundary (0, 0) to (100, 100))",
                    at.x, at.y
                )]
            )]
        );
    }
}

#[test]
fn a_layer_not_of_the_edge_is_pin0024() {
    let v = replace(clean(), pin("p5", 60, 0, MET2));
    assert_eq!(
        found(&run(&v)),
        [(
            "PIN0024",
            vec!["p5 on the bottom edge on met2 (the edge has met1, met3)".to_owned()]
        )]
    );
    let mut v = clean();
    v[5].layer = None;
    assert_eq!(found(&run(&v))[0].0, "PIN0024");
}

#[test]
fn a_pin_between_tracks_is_pin0025() {
    let v = replace(clean(), pin("p9", 65, 100, MET1));
    assert_eq!(
        found(&run(&v)),
        [(
            "PIN0025",
            vec!["p9 at (65, 100) on met1: 65 is not a track (first track 0, pitch 10)".to_owned()]
        )]
    );
}

#[test]
fn two_pins_of_one_layer_too_close_are_pin0026() {
    // p5 moves next to p4 at 50 on met1; tx_p on met3 at 50 is another layer.
    let v = replace(clean(), pin("p5", 50, 0, MET1));
    assert_eq!(
        found(&run(&v)),
        [(
            "PIN0026",
            vec!["p4 and p5 on met1 on the bottom edge, 0 DBU apart, minimum 10 DBU".to_owned()]
        )]
    );
}

#[test]
fn the_spacing_is_in_tracks_of_the_layer() {
    let mut req = request();
    req.min_spacing_tracks = Some(2);
    let tracks = |_: LayerId, _: craft_db::TrackDir| {
        vec![craft_db::tracks::TrackPattern {
            start: 0,
            count: 11,
            step: 10,
            mask: None,
        }]
    };
    let geo = crate::resolve(
        &crate::fixture::tech(&crate::fixture::layers()),
        &req,
        &tracks,
    )
    .unwrap();
    let r = check(&bound(), &geo, &ports(), &clean());
    // p1 to p8 sit one track apart on met1.
    assert_eq!(r.count(&codes::SPACING), 7);
}

#[test]
fn a_pin_inside_the_corner_keep_out_is_pin0027() {
    let mut req = request();
    req.corner_keepout_um = Some(0.015);
    let tracks = |_: LayerId, _: craft_db::TrackDir| {
        vec![craft_db::tracks::TrackPattern {
            start: 0,
            count: 11,
            step: 10,
            mask: None,
        }]
    };
    let geo = crate::resolve(
        &crate::fixture::tech(&crate::fixture::layers()),
        &req,
        &tracks,
    )
    .unwrap();
    let r = check(&bound(), &geo, &ports(), &clean());
    assert_eq!(
        found(&r),
        [(
            "PIN0027",
            vec![
                "p0 at (10, 0): 10 DBU from the corner, keep-out 15 DBU on met3".to_owned(),
                "p8 at (90, 0): 10 DBU from the corner, keep-out 15 DBU on met1".to_owned(),
                "p9 at (90, 100): 10 DBU from the corner, keep-out 15 DBU on met1".to_owned(),
            ]
        )]
    );
}

#[test]
fn a_pin_outside_its_interval_is_pin0028() {
    // d[3] drops to 10, below the interval from 20; the group stays together and in order.
    let v = replace(clean(), pin("d[3]", 0, 10, MET2));
    assert_eq!(
        found(&run(&v)),
        [(
            "PIN0028",
            vec!["d[3] at (0, 10) on the left edge, interval rule 1 is the left edge from 20 to 80 DBU".to_owned()]
        )]
    );
}

#[test]
fn a_pin_in_an_excluded_interval_is_pin0029() {
    let v = replace(clean(), pin("p9", 30, 100, MET1));
    assert_eq!(
        found(&run(&v)),
        [(
            "PIN0029",
            vec!["p9 at (30, 100) in the excluded top edge from 0 to 30 DBU".to_owned()]
        )]
    );
}

#[test]
fn a_group_split_or_with_a_pin_between_is_pin0030() {
    // A pin of another port between the members.
    let mut v = clean();
    v.push(pin("p9", 0, 50, MET2));
    v.retain(|p| !(p.port == port("p9") && p.at.y == 100));
    assert_eq!(
        found(&run(&v)),
        [(
            "PIN0030",
            vec![
                "group data on the left edge from 20 to 80 has p9 at 50 between its pins"
                    .to_owned()
            ]
        )]
    );
    // A member on another edge (also outside its interval).
    let v = replace(clean(), pin("d[3]", 100, 20, MET2));
    let r = run(&v);
    assert_eq!(r.count(&codes::GROUP_APART), 1);
    assert_eq!(
        r.kinds[kind(&codes::GROUP_APART)].first,
        [
            "group data is on more than one edge: d[0] on the left edge at 80, d[1] on the left edge at 60, d[2] on the left edge at 40, d[3] on the right edge at 20"
        ]
    );
    assert_eq!(r.count(&codes::OUTSIDE_REGION), 1);
}

#[test]
fn an_ordered_group_out_of_order_is_pin0031() {
    let mut v = clean();
    let (a, b) = (port("d[1]"), port("d[2]"));
    for p in &mut v {
        if p.port == a {
            p.port = b;
        } else if p.port == b {
            p.port = a;
        }
    }
    assert_eq!(
        found(&run(&v)),
        [(
            "PIN0031",
            vec!["group data on the left edge: d[2] at 60 comes before d[1] at 40, against the list order".to_owned()]
        )]
    );
}

#[test]
fn the_order_runs_counter_clockwise_on_each_edge() {
    // On the bottom edge the list order runs to the right.
    let text = "[[group]]\nname = \"g\"\nports = [\"p1\", \"p2\"]\nordered = true\n";
    let r = build(
        &parse(text, "r.toml").unwrap(),
        &ports(),
        1000,
        Some(&request()),
    )
    .unwrap()
    .rules;
    let b = bind(&r, &geometry(), die(), &ports()).unwrap();
    let two = |x1: i32, x2: i32, y: i32| vec![pin("p1", x1, y, MET1), pin("p2", x2, y, MET1)];
    let order = |pins: &[PinAt]| check(&b, &geometry(), &ports(), pins).count(&codes::GROUP_ORDER);
    assert_eq!(order(&two(20, 30, 0)), 0);
    assert_eq!(order(&two(30, 20, 0)), 1);
    // On the top edge it runs to the left.
    assert_eq!(order(&two(30, 20, 100)), 0);
    assert_eq!(order(&two(20, 30, 100)), 1);
}

#[test]
fn groups_and_pairs_compare_the_members_with_pins() {
    // d[1] and tx_n have no pin: they are missing, and the rest of the group and the pair are
    // not reported again.
    let v: Vec<PinAt> = clean()
        .into_iter()
        .filter(|p| p.port != port("d[1]") && p.port != port("tx_n"))
        .collect();
    assert_eq!(
        found(&run(&v)),
        [("PIN0022", vec!["d[1]".to_owned(), "tx_n".to_owned()])]
    );
    // The order holds over the members with pins: d[2] above d[0] is out of order.
    let v = replace(v, pin("d[2]", 0, 80, MET2));
    let v = replace(v, pin("d[0]", 0, 40, MET2));
    assert_eq!(
        found(&run(&v))[1],
        (
            "PIN0031",
            vec!["group data on the left edge: d[2] at 80 comes before d[0] at 40, against the list order".to_owned()]
        )
    );
}

#[test]
fn a_pair_not_mirrored_is_pin0032() {
    let v = replace(clean(), pin("tx_n", 60, 100, MET3));
    assert_eq!(
        found(&run(&v)),
        [(
            "PIN0032",
            vec!["tx_p on the bottom edge at 50 and tx_n on the top edge at 60".to_owned()]
        )]
    );
    // The same edge is not mirrored either, at the same position on another layer too.
    let v = replace(clean(), pin("tx_n", 50, 0, MET1));
    let v = replace(v, pin("p4", 0, 50, MET2));
    let r = run(&v);
    assert_eq!(r.count(&codes::MIRROR), 1);
    assert_eq!(
        r.kinds[kind(&codes::MIRROR)].first,
        ["tx_p on the bottom edge at 50 and tx_n on the bottom edge at 50"]
    );
}

#[test]
fn a_pin_off_its_layer_rule_is_pin0033() {
    let v = replace(clean(), pin("p0", 10, 0, MET1));
    assert_eq!(
        found(&run(&v)),
        [(
            "PIN0033",
            vec!["p0 on met1, layer rule 1 allows met3".to_owned()]
        )]
    );
}

#[test]
fn errors_and_the_summary_give_counts_and_details() {
    let v: Vec<PinAt> = clean()
        .into_iter()
        .filter(|p| p.port != port("p5") && p.port != port("p6"))
        .collect();
    let v = replace(v, pin("p0", 10, 0, MET1));
    let r = run(&v);
    let errors: Vec<(String, String)> = r
        .errors()
        .into_iter()
        .map(|d| (d.code().as_str().to_owned(), d.message))
        .collect();
    assert_eq!(
        errors,
        [
            ("PIN0022".to_owned(), "2 ports have no placed pin: p5; p6".to_owned()),
            (
                "PIN0033".to_owned(),
                "1 pins are not on a layer of their layer rule: p0 on met1, layer rule 1 allows met3".to_owned()
            ),
        ]
    );
    let s = r.summary().unwrap();
    assert_eq!(s.code().as_str(), "PIN0034");
    assert_eq!(
        s.message,
        "I/O pins of 16 ports, 14 pins: 2 ports have no placed pin (PIN0022), 1 pins are not on a layer of their layer rule (PIN0033)"
    );
}

#[test]
fn a_message_lists_at_most_ten_findings() {
    let r = run(&[]);
    assert_eq!(r.count(&codes::MISSING), 16);
    assert_eq!(r.kinds[0].first.len(), LISTED);
}

#[test]
fn the_report_is_the_same_at_any_thread_count() {
    let mut v = clean();
    v.push(pin("p3", 45, 0, MET1));
    v.push(pin("p4", 0, 30, MET1));
    let one = rayon::ThreadPoolBuilder::new()
        .num_threads(1)
        .build()
        .unwrap()
        .install(|| run(&v));
    let many = rayon::ThreadPoolBuilder::new()
        .num_threads(4)
        .build()
        .unwrap()
        .install(|| run(&v));
    assert_eq!(one, many);
    assert!(!one.clean());
}
