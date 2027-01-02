//! Extraction from an interconnect model file, with the made-up one of `sc-rckit`.
//!
//! The file has a layer below m1 and one above m3 that the design does not have, so a match by
//! position would read other layers.

use craft_core::geom::Rect;
use craft_core::id::{LayerId, NetId};
use craft_kernel::Job;
use sc_extract::{AtCut, Extraction, FileModel, Lacks, WireModel as _, extract_model};
use sc_rckit::Corner;
use sc_rckit::expected::planes;
use sc_rckit::testing::{
    self, ABOVE, BULK, CUT, CUT_ALONE, CUT_ON_PIN_ALONE, END, END_REACH, GROUND, LEAST, REACH,
    SIDE, Second, THICKNESS, VIA, corner, ready,
};
use sc_rcmodel::rule::{Around, At, First, Prepared, Rect as Shape, Scratch, Stop, Third, Wire};

use crate::common::*;
use crate::model::padded;

const LAYERS: [&str; 5] = ["sub", "m1", "m2", "m3", "top"];

fn close(a: f64, b: f64) {
    assert!((a - b).abs() < 1e-9, "{a} is not {b}");
}

fn go(w: &World, names: &[&str], metal: &dyn Fn(LayerId) -> Option<u8>) -> (Extraction, FileModel) {
    ask(w, blunt(), names, metal)
}

/// The made-up file with ends that do nothing.
fn blunt() -> Corner {
    ready(testing::blunt(&LAYERS, Second::Plates))
}

fn ask(
    w: &World,
    model: Corner,
    names: &[&str],
    metal: &dyn Fn(LayerId) -> Option<u8>,
) -> (Extraction, FileModel) {
    let (m, _) = FileModel::new(model, names).unwrap();
    let e = extract_model(
        &w.db.snapshot(),
        &sc_extract::ModelOf::new(&m, 35.0),
        metal,
        &|_| None,
        sc_extract::Keep::Nodes,
        &Job::new(None),
    )
    .unwrap();
    (e, m)
}

/// The coupling of `a` to `b`.
fn to(e: &Extraction, a: NetId, b: NetId) -> f64 {
    let n = e.nets.iter().find(|n| n.net == a).unwrap();
    n.couplings
        .by_node()
        .unwrap()
        .iter()
        .filter(|c| c.net == b)
        .map(|c| c.ff)
        .sum()
}

fn codes(e: &Extraction) -> Vec<&str> {
    e.diags.iter().map(|d| d.code().as_str()).collect()
}

/// Breaks when a side, a plane or a term is swapped, a layer is matched by its place, or the
/// temperature is lost.
#[test]
fn a_piece_has_the_values_of_the_file() {
    let mut w = World::new();
    let [a, b, c] = w.route(["a", "b", "c"], |t, [a, b, c]| {
        // 1.2 um of metal, a neighbour 0.2 um below it, two crossing wires of 0.14 um above.
        t.add_seg(wire(a, M1, pt(70, 0), pt(1_130, 0), 140))
            .unwrap();
        t.add_seg(wire(b, M1, pt(70, -340), pt(1_130, -340), 140))
            .unwrap();
        for x in [300, 800] {
            t.add_seg(wire(c, M2, pt(x, -50_000), pt(x, 50_000), 140))
                .unwrap();
        }
    });
    let (e, _) = go(&w, &["m1", "m2", "m3"], &metal_of);
    // The two wires of `c` are not joined.
    assert_eq!(codes(&e), ["EXT0110"]);
    let part = (0.14 + REACH) / 0.6;
    close(to(&e, a, b), 1.2 * SIDE / 0.2);
    close(to(&e, a, c), 1.2 * part * ABOVE[0]);
    let n = &e.nets[0];
    // Below, the next layer of the file is empty: what is behind it is the substrate.
    close(
        n.rc.gnd.iter().sum(),
        1.2 * (GROUND + (1.0 - part) * ABOVE[1]),
    );
    close(
        n.rc.res[0].2,
        1.2 * BULK / 1000.0 / (0.14 * THICKNESS) * 1.1,
    );
}

/// Breaks when a layer that the file lacks is matched to another one, or the message does not name
/// it.
#[test]
fn a_layer_without_a_wire_is_an_error() {
    let e = FileModel::new(corner(&LAYERS), &["m1", "metal2", "m3", "x"])
        .err()
        .unwrap();
    assert_eq!(e.code().as_str(), "EXT0004");
    assert!(
        e.message
            .contains("no layer metal2, x; its layers of wires are sub, m1, m2, m3, top"),
        "{}",
        e.message
    );
}

/// Breaks when crossing wires of a layer that is not the next one of the file get the values of the
/// next one.
#[test]
fn crossing_wires_on_another_layer_have_no_answer() {
    let mut w = World::new();
    w.route(["a", "c"], |t, [a, c]| {
        t.add_seg(wire(a, M1, pt(70, 0), pt(1_130, 0), 140))
            .unwrap();
        t.add_seg(wire(c, M3, pt(70, 0), pt(1_130, 0), 140))
            .unwrap();
        // Nothing crosses here.
        t.add_seg(wire(a, M1, pt(70, 9_000), pt(1_130, 9_000), 140))
            .unwrap();
    });
    let (_, notes) = FileModel::new(corner(&LAYERS), &["m1", "m3"]).unwrap();
    let texts: Vec<&str> = notes.iter().map(|n| n.message.as_str()).collect();
    assert_eq!(notes.len(), 2);
    assert!(notes.iter().all(|n| n.code().as_str() == "EXT0122"));
    assert!(
        texts[0].contains("above m1 in the design is m3, and in the model file m2"),
        "{texts:?}"
    );
    assert!(
        texts[1].contains("below m3 in the design is m1, and in the model file m2"),
        "{texts:?}"
    );
    // The design has no number for m2.
    let metal = |l: LayerId| match l {
        M1 => Some(1),
        M3 => Some(2),
        _ => None,
    };
    let (e, _) = go(&w, &["m1", "m3"], &metal);
    assert_eq!(
        codes(&e),
        [
            "EXT0129", "EXT0110", "EXT0118", "EXT0118", "EXT0137", "EXT0121", "EXT0121"
        ]
    );
    assert!(
        e.diags[2]
            .message
            .contains("not the next layer of the model file; 1.2 um"),
        "{}",
        e.diags[2].message
    );
    let c = &e.coverage[0];
    assert!(
        (c.length_um, c.no_cap_um, c.no_res_um) == (2.4, 1.2, 0.0),
        "{c:?}"
    );
}

/// Breaks when the size of a cut, its layers or the temperature is lost.
#[test]
fn a_via_has_the_resistance_of_the_file() {
    let mut w = World::new();
    w.route(["a", "b"], |t, [a, b]| {
        let shape = |l, x: i32, y: i32| {
            craft_db::library::Shape::unmasked(l, Rect::new(pt(-x, -y), pt(x, y)))
        };
        let shapes = vec![shape(M1, 100, 150), shape(V1, 50, 100), shape(M2, 100, 150)];
        let def = t.add_via_def("v", M1, V1, M2, shapes, None).unwrap();
        let mut v = via_at(a, pt(0, 0));
        v.via = craft_db::ViaRef::Design(def);
        t.add_via(v).unwrap();
        // The definition in the library has no shape.
        t.add_via(via_at(b, pt(0, 9_000))).unwrap();
    });
    let (e, _) = go(&w, &["m1", "m2", "m3"], &metal_of);
    // 0.1 um by 0.2 um, ten degrees above the nominal temperature.
    close(e.nets[0].rc.res[0].2, 1.1 * VIA / 1000.0 / 0.02);
    close(e.nets[1].rc.res[0].2, 0.015);
    assert_eq!(codes(&e), ["EXT0120", "EXT0131", "EXT0137"]);
    let warned = e
        .diags
        .iter()
        .filter(|d| d.severity() == craft_api::diag::Severity::Warning);
    assert_eq!(warned.count(), 3);
    assert_eq!(
        e.lacks,
        Lacks {
            cuts: 1,
            ..Lacks::default()
        }
    );
    for d in e.diags.iter().filter(|d| d.code().as_str() != "EXT0137") {
        assert!(
            d.message
                .contains("net b: via via1_lib: the via definition has no cut shape"),
            "{}",
            d.message
        );
    }
    // The walls of the cut go half to each side of the via, on top of the pads.
    let rc = &e.nets[0].rc;
    let pads = |m: usize| -> f64 {
        let n = e.nets[0]
            .rc
            .nodes
            .iter()
            .position(|n| n.layer == Some([M1, M2][m]));
        rc.gnd[n.unwrap()]
    };
    let mut plain = testing::blunt(&LAYERS, Second::Plates);
    let patterns = &mut plain.capacitance[0].1.patterns;
    patterns.retain(|p| !p.pattern.contains("with the cut"));
    let (without, _) = ask(&w, ready(plain), &["m1", "m2", "m3"], &metal_of);
    let of_cuts = codes(&without).into_iter().filter(|c| *c == "EXT0131");
    assert_eq!(of_cuts.count(), 2);
    assert_eq!(without.lacks.cuts, 2);
    let other = &without.nets[0].rc;
    for (m, layer) in [(0, M1), (1, M2)] {
        let n = other.nodes.iter().position(|n| n.layer == Some(layer));
        close(pads(m) - other.gnd[n.unwrap()], CUT_ALONE / 2.0);
    }
}

/// Breaks when a gap or a pin on one of the two metals is taken for the other one, or the part of the cut on a pin is lost.
#[test]
fn a_cut_has_the_value_of_what_is_around_it() {
    let (m, _) = FileModel::new(corner(&LAYERS), &["m1", "m2", "m3"]).unwrap();
    let pad = sc_extract::Pad {
        x: [-0.05, 0.05],
        y: [-0.05, 0.05],
    };
    let cut = sc_extract::ViaCut {
        below: 1,
        size_um: Some([0.1, 0.1]),
        pads: [pad; 2],
    };
    let reach = m.cut_reach(&cut);
    assert!(reach.iter().all(|r| *r > LEAST), "{reach:?}");
    // The file has pins of one length, and says so for each cut on one.
    let value = |around: [AtCut; 2]| {
        let found = m.cut_cap(&cut, &around).unwrap().unwrap();
        assert_eq!(found.other_pin, around.iter().any(|a| a.on_pin > 0.0));
        found.ff
    };
    let beside = |gaps_um| AtCut {
        gaps_um,
        ..AtCut::default()
    };
    let none = AtCut::default();
    let near = Some(LEAST);
    close(value([none; 2]), CUT_ALONE);
    close(value([beside([near; 2]); 2]), CUT);
    // Each of the four gaps counts the same.
    let quarter = CUT_ALONE + 0.25 * (CUT - CUT_ALONE);
    close(value([beside([near, None]), none]), quarter);
    close(value([none, beside([None, near])]), quarter);
    // Metal ahead of both ends of one metal counts a quarter each.
    let ahead = AtCut {
        ahead_um: [near; 2],
        ..none
    };
    let both = f64::midpoint(CUT_ALONE, CUT);
    close(value([ahead, none]), both);
    close(value([none, ahead]), both);
    // Half of the cut on a pin, below or above, and then the one that has more of it.
    let pin = |on_pin| AtCut {
        on_pin,
        pin_frame: 0.5,
        pin_width_um: LEAST,
        ..none
    };
    let half = f64::midpoint(CUT_ALONE, CUT_ON_PIN_ALONE);
    close(value([pin(0.5), none]), half);
    close(value([none, pin(0.5)]), half);
    close(value([pin(0.25), pin(1.0)]), CUT_ON_PIN_ALONE);
}

/// Breaks when the extraction and the lookup of a stretch with ends give a wire other values, or
/// when a layer without numbers for its ends is not named.
#[test]
fn a_wire_with_two_ends_is_a_stretch_of_the_file() {
    let mut w = World::new();
    let [a, b, c] = w.route(["a", "b", "c"], |t, [a, b, c]| {
        t.add_seg(wire(a, M1, pt(70, 0), pt(1_130, 0), 140))
            .unwrap();
        // It ends 0.05 um before `a` does, which is within the reach of its end.
        t.add_seg(wire(b, M1, pt(0, -340), pt(1_080, -340), 140))
            .unwrap();
        t.add_seg(wire(c, M2, pt(600, -50_000), pt(600, 50_000), 140))
            .unwrap();
    });
    const { assert!(END_REACH > 0.05) };
    let names = ["m1", "m2", "m3"];
    let (e, _) = ask(&w, corner(&LAYERS), &names, &metal_of);
    let part = (0.14 + REACH) / 1.2;
    let (left, cross) = (SIDE / 0.2, part * ABOVE[0]);
    let planes = GROUND + (1.0 - part) * ABOVE[1];
    // All that an end has is on the substrate in this file.
    close(to(&e, a, b), 1.2 * left);
    close(to(&e, a, c), 1.2 * cross);
    close(e.nets[0].rc.gnd.iter().sum(), 1.2 * planes + 2.0 * END);

    let mut without = testing::content(&LAYERS, Second::Plates);
    let patterns = &mut without.capacitance[0].1.patterns;
    patterns.retain(|p| !(p.per_box && p.pattern.starts_with("m1 ")));
    let (e, _) = ask(&w, ready(without), &names, &metal_of);
    assert_eq!(codes(&e), ["EXT0124", "EXT0138", "EXT0137"]);
    assert!(e.lacks.ends > 0 && e.lacks.neighbours > 0, "{:?}", e.lacks);
    for (d, told) in e.diags.iter().zip([
        "net a and 1 more: layer m1: no patterns for ends",
        "; 2 ends of neighbours act only as far as they are drawn",
    ]) {
        assert!(d.message.contains(told), "{}", d.message);
    }
}

/// Breaks when the wires two layers away are a whole plate although the file knows better, their
/// coupling goes to another net or to ground, the one behind them is lost, or a gap, a side or the
/// length of a wire there is taken wrong.
#[test]
fn wires_two_layers_away_are_a_share_of_a_plate() {
    let mut w = World::new();
    let [a, b, c, d] = w.route(["a", "b", "c", "d"], |t, [a, b, c, d]| {
        // 1.2 um of metal on m1 and two wires on m3 over it, 0.2 um apart; `c` ends half way.
        t.add_seg(wire(a, M1, pt(70, 0), pt(1_130, 0), 140))
            .unwrap();
        t.add_seg(wire(b, M3, pt(-50_000, 100), pt(50_000, 100), 300))
            .unwrap();
        t.add_seg(wire(c, M3, pt(-50_000, 550), pt(500, 550), 200))
            .unwrap();
        // On the side of `a`, far past the height.
        t.add_seg(wire(d, M3, pt(-50_000, 90_000), pt(50_000, 90_000), 300))
            .unwrap();
    });
    let names = ["m1", "m2", "m3"];
    let file = testing::blunt(&LAYERS, Second::Wires);
    let asked = ready(file.clone());
    let (e, m) = ask(&w, ready(file.clone()), &names, &metal_of);
    assert!(m.plates_note().is_none());
    assert_eq!(codes(&e), Vec::<&str>::new());

    // The same question by hand. Below m1 the design has no metal, and the file the substrate.
    let rule = asked.rule();
    let wire = Wire {
        layer: rule.layer("m1").unwrap(),
        width: 0.14,
        mask: None,
        sides: [None; 2],
    };
    let shapes = [
        ([-0.05, 0.25], [-49.85, 50.15]),
        ([0.45, 0.65], [-49.9, 0.6]),
    ]
    .map(|(across, along)| Shape { across, along });
    let (mut ready_wire, mut scratch) = (Prepared::default(), Scratch::default());
    rule.prepare(&wire, &mut ready_wire).unwrap();
    let around = Around {
        second: [
            // The design does not use `sub`.
            sc_rcmodel::rule::Second::NoLayer,
            sc_rcmodel::rule::Second::Metal(&shapes),
        ],
        third: [Third::NoLayer, Third::Share(0.0)],
        ..planes(rule, wire.layer, [First::Nothing; 2])
    };
    let want = rule
        .per_um(&mut ready_wire, &around, 1.2, &mut scratch)
        .unwrap();
    let [of_b, of_c] = [scratch.parts[1][0], scratch.parts[1][1]];
    assert!(of_c > 0.0 && of_b > of_c && of_b + of_c < 1.0);
    let [_, second, third, last] = want.planes[1];
    close(to(&e, a, b), 1.2 * second * of_b / (of_b + of_c));
    close(to(&e, a, c), 1.2 * second * of_c / (of_b + of_c));
    close(to(&e, a, d), 0.0);
    let n = e.nets.iter().find(|n| n.net == a).unwrap();
    // The design does not use `top`, and nothing is above it.
    close(third + last, 0.0);
    close(n.rc.gnd.iter().sum(), 1.2 * GROUND);

    // A file without one of them has a plate there and says for how much wire, and the other ones stay.
    let mut lacks = file;
    let patterns = &mut lacks.capacitance[0].1.patterns;
    patterns.retain(|p| !p.pattern.starts_with("m1 with") || !p.pattern.contains("wires of m3"));
    let (e, m) = ask(&w, ready(lacks), &names, &metal_of);
    assert!(m.plates_note().is_none());
    assert_eq!(codes(&e), ["EXT0130"]);
    let text = &e.diags[0].message;
    for part in [
        "net a: layer m1: ",
        "for 1.2 um of wire the metal two metals above it is a solid plate",
    ] {
        assert!(text.contains(part), "{text}");
    }
    let n = e.nets.iter().find(|n| n.net == a).unwrap();
    assert_eq!(n.couplings.by_node().unwrap(), []);
    assert!(e.nets.iter().any(|n| n.net == b && !n.rc.gnd.is_empty()));

    // A file without second layers says so and has a plate there.
    let (e, m) = go(&w, &names, &metal_of);
    assert_eq!(m.plates_note().unwrap().code().as_str(), "EXT0130");
    let n = e.nets.iter().find(|n| n.net == a).unwrap();
    assert_eq!(n.couplings.by_node().unwrap(), []);
}

/// Breaks when a wire with nothing above it on a layer of the file has no answer, or when the metal three
/// layers away is not seen, goes to ground, or counts as if nothing were before it.
#[test]
fn the_third_layer_shows_behind_the_others() {
    let names = ["m1", "m2", "m3", "top"];
    let over = |on: &[LayerId]| {
        let mut w = World::with_m4();
        let [a, b] = w.route(["a", "b"], |t, [a, b]| {
            t.add_seg(wire(a, M1, pt(70, 0), pt(1_130, 0), 140))
                .unwrap();
            for &layer in on {
                let (from, to) = (pt(600, -20_000), pt(600, 20_000));
                t.add_seg(wire(b, layer, from, to, 400)).unwrap();
            }
        });
        let file = testing::blunt(&LAYERS, Second::Wires);
        let (e, _) = ask(&w, ready(file), &names, &metal_of_4);
        let reasons: Vec<_> = e
            .diags
            .iter()
            .filter(|d| d.code().as_str() == "EXT0118")
            .collect();
        assert!(reasons.is_empty(), "{reasons:?}");
        let n = e.nets.iter().find(|n| n.net == a).unwrap();
        (to(&e, a, b), n.rc.gnd.iter().sum::<f64>())
    };
    let (none, ground) = over(&[]);
    close(none, 0.0);
    close(ground, 1.2 * GROUND);
    let (seen, ground) = over(&[M4]);
    assert!(seen > 0.0 && seen < 1.2 * ABOVE[2], "{seen}");
    close(ground, 1.2 * GROUND);
    // Through the openings beside a wire of the next layer.
    let (next, _) = over(&[M2]);
    let (both, _) = over(&[M2, M4]);
    assert!(both > next && both < next + seen, "{both} {next}");
}

/// The made-up file of `sc-rcmodel`, whose layers have patterns of metal ahead of an end, for a design that is not
/// scaled.
fn with_front() -> Corner {
    let here = std::env::var("CARGO_MANIFEST_DIR").unwrap();
    let data = format!("{here}/../sc-rcmodel/tests/data/made-up.json");
    let text = std::fs::read_to_string(data).unwrap();
    let text = text.replace("\"drawn_scale\": 0.9", "\"drawn_scale\": 1");
    Corner::read("made-up.json", text.as_bytes(), "typical", &[]).unwrap()
}

/// Breaks when an extraction takes the nominal thickness of a layer whose thickness follows the density and does not say
/// so, or says it for each wire.
#[test]
fn a_nominal_thickness_is_said_once_for_an_extraction() {
    let notes = |corner: Corner, names: &[&str]| {
        let notes = FileModel::new(corner, names).unwrap().1;
        let notes = notes.iter().filter(|d| d.code().as_str() == "RCM0305");
        notes.map(|d| d.message.clone()).collect::<Vec<_>>()
    };
    let found = notes(with_front(), &["m1", "m2", "m3", "m4", "m5"]);
    assert_eq!(found.len(), 1, "{found:?}");
    assert!(
        found[0].contains("the thickness of m3 follows"),
        "{found:?}"
    );
    assert_eq!(notes(with_front(), &["m1", "m2"]), [""; 0]);
    assert_eq!(notes(corner(&LAYERS), &["m1", "m2", "m3"]), [""; 0]);
    // Nothing of it comes from the wires.
    let mut w = World::new();
    w.route(["a", "b"], |t, [a, b]| {
        for (net, y) in [(a, 0), (b, 340)] {
            let mut s = wire(net, M1, pt(70, y), pt(1_930, y), 140);
            s.mask = std::num::NonZeroU8::new(1);
            t.add_seg(s).unwrap();
        }
    });
    let (e, _) = ask(&w, with_front(), &["m3"], &|l| (l == M1).then_some(1));
    assert!(!codes(&e).contains(&"RCM0305"), "{:?}", e.diags);
}

/// Breaks when the width of a neighbour does not get to the file, or a wire has the answer of one whose neighbour is of
/// another width.
#[test]
fn a_neighbour_has_its_own_width() {
    use sc_extract::{Around as Asked, Line, Neighbour, WireModel as _};
    let (m, _) = FileModel::new(with_front(), &["m1", "m2", "m3", "m4", "m5"]).unwrap();
    let around = Asked {
        length_um: 2.0,
        from_um: 0.0,
        next: [&[], &[]],
        second: [None; 2],
        third: [None; 2],
    };
    let mut kept = sc_extract::Scratch::default();
    let mut ask = |width_um: f64| {
        let line = Line {
            metal: 3,
            width_um: 0.1,
            mask: 1,
            left: None,
            right: Some(Neighbour {
                gap_um: 0.15,
                width_um,
                mask: 2,
            }),
        };
        let got = m.capacitance(&line, &around, &mut kept).unwrap();
        // The same question for the file itself, with nothing kept.
        let corner = m.corner();
        let rule = corner.rule();
        let wire = Wire {
            layer: rule.layer("m3").unwrap(),
            width: 0.1,
            mask: Some(1),
            sides: [
                None,
                Some(sc_rcmodel::rule::Beside {
                    spacing: 0.15,
                    width: width_um,
                    mask: Some(2),
                }),
            ],
        };
        let (mut ready, mut scratch) = (Prepared::default(), Scratch::default());
        rule.prepare(&wire, &mut ready).unwrap();
        let on = planes(rule, wire.layer, [First::Nothing; 2]);
        let want = rule.per_um(&mut ready, &on, 2.0, &mut scratch).unwrap();
        close(got.right, want.beside[1]);
        got.right
    };
    let (narrow, wide) = (ask(0.1), ask(0.4));
    assert!((wide / narrow - 1.0).abs() > 1e-3, "{narrow} {wide}");
}

/// Breaks when the metal ahead of an end does not get to the file, or a charge goes to another rectangle.
#[test]
fn metal_ahead_of_an_end_has_its_charge() {
    use sc_extract::{Around as Asked, Line, Near, Tip, WireModel as _};
    let (m, _) = FileModel::new(with_front(), &["m1", "m2", "m3", "m4", "m5"]).unwrap();
    assert!(m.front_reach(3).iter().all(|r| *r > 0.3));
    let line = Line {
        metal: 3,
        width_um: 0.1,
        mask: 1,
        left: None,
        right: None,
    };
    let near = |across, along, mask| Near {
        shape: sc_extract::model::Shape { across, along },
        mask,
    };
    let around = Asked {
        length_um: 2.0,
        from_um: 0.0,
        next: [&[], &[]],
        second: [None; 2],
        third: [None; 2],
    };
    let tip = |front| Tip {
        at_end: true,
        run_um: 2.0,
        ahead: None,
        front,
    };
    let mut s = sc_extract::Scratch::default();
    m.capacitance(&line, &around, &mut s).unwrap();
    // The second pad is too far away.
    let pads = [
        near([-0.05, 0.05], [2.15, 2.4], 1),
        near([-0.05, 0.05], [90.0, 91.0], 1),
    ];
    let end = m.tip(&line, &tip(&pads), &mut s).unwrap();
    // The same question for the file itself.
    let corner = m.corner();
    let rule = corner.rule();
    let wire = Wire {
        layer: rule.layer("m3").unwrap(),
        width: 0.1,
        mask: Some(1),
        sides: [None; 2],
    };
    let (mut ready, mut scratch) = (Prepared::default(), Scratch::default());
    rule.prepare(&wire, &mut ready).unwrap();
    let on = planes(rule, wire.layer, [First::Nothing; 2]);
    rule.per_um(&mut ready, &on, 2.0, &mut scratch).unwrap();
    let metal = [sc_rcmodel::rule::Shape {
        across: [-0.05, 0.05],
        along: [2.15, 2.4],
        mask: Some(1),
    }];
    let stop = Stop {
        at: At::End,
        width: 0.1,
        run: 2.0,
        ahead: None,
        metal: &metal,
        stops: [false; 2],
    };
    rule.end(&mut ready, wire.mask, &stop, &mut scratch)
        .unwrap();
    assert!(scratch.ahead[0] > 0.0);
    close(s.front[0], scratch.ahead[0]);
    close(s.front[1], 0.0);
    let bare = m.tip(&line, &tip(&[]), &mut s).unwrap();
    assert_eq!(s.front.len(), 0);
    assert!(bare.above.ground + bare.above.behind > end.above.ground + end.above.behind);
}

/// A wire `a` on m1 of 8 um and a neighbour `b` 0.2 um from it that goes on past both its ends. At each of the places
/// `pins` a pin of `b` begins that is 1 um long and touches it on the far side. Wires of `c` cross the middle and the end
/// of `a`.
fn beside_a_strap(
    model: Corner,
    layers: &[&str],
    mask: u8,
    pins: &[i32],
) -> (Extraction, [NetId; 2]) {
    let mut w = World::with_library(|lib| {
        let pin = Rect {
            lo: pt(0, 0),
            hi: pt(1_000, 200),
        };
        let mut tap = master("TAP", "b", craft_db::library::PinUse::Signal, pin, 2);
        tap.size = pt(1_000, 200);
        lib.masters.push(tap);
    });
    let top = w.top;
    let [a, b, _] = w.route(["a", "b", "c"], |t, [a, b, c]| {
        let other = if mask == 0 { 0 } else { 3 - mask };
        for (net, y, from, to, mask) in [(a, 0, 70, 7_930, mask), (b, 340, -3_000, 11_000, other)] {
            let mut s = wire(net, M1, pt(from, y), pt(to, y), 140);
            s.mask = std::num::NonZeroU8::new(mask);
            t.add_seg(s).unwrap();
        }
        for (i, x) in pins.iter().enumerate() {
            let cell = craft_db::MasterRef::LibCell(craft_core::id::LibCellId::new(3));
            let inst = t
                .add_inst(craft_db::ROOT_SCOPE, &format!("tap{i}"), top, cell)
                .unwrap();
            let (at, up) = (pt(*x, 410), craft_core::geom::Orient::N);
            t.place(inst, at, up, craft_db::PlaceStatus::Placed)
                .unwrap();
            let p = t.add_pin(inst, "b").unwrap();
            t.connect(p, Some(b)).unwrap();
        }
        if layers.len() > 1 {
            for x in [4_000, 7_300, 7_700] {
                t.add_seg(wire(c, M2, pt(x, -5_000), pt(x, 5_000), 140))
                    .unwrap();
            }
        }
    });
    let (e, _) = ask(&w, model, layers, &|l| {
        metal_of(l).filter(|m| usize::from(*m) <= layers.len())
    });
    (e, [a, b])
}

/// Breaks when a pin that makes a neighbour wider cuts a wire although no answer of the file depends on that width: an end
/// takes what is around it from the last piece of its wire, so the net gets another value.
#[test]
fn a_width_that_does_not_count_changes_no_bit() {
    let net = |pins: &[i32]| {
        let (e, [a, _]) = beside_a_strap(corner(&LAYERS), &["m1", "m2", "m3"], 0, pins);
        let n = e.nets.iter().find(|n| n.net == a).unwrap();
        let bits = |v: &[f64]| v.iter().map(|v| v.to_bits()).collect::<Vec<_>>();
        let res: Vec<f64> = n.rc.res.iter().map(|r| r.2).collect();
        let to: Vec<f64> = n.couplings.by_net().iter().map(|c| c.1).collect();
        assert!(to.len() == 2 && res.iter().sum::<f64>() > 0.0);
        [bits(&n.rc.gnd), bits(&res), bits(&to)]
    };
    let alone = net(&[]);
    // In the middle, and over the end of the wire, where the last piece would be a short one.
    assert_eq!(net(&[2_110]), alone);
    assert_eq!(net(&[7_510]), alone);
}

/// Breaks when a wire is not cut where the width of a neighbour changes and the file goes by it: each part of the wire has
/// the coupling to the metal that is beside it.
#[test]
fn a_width_that_counts_cuts_the_wire() {
    let to_b = |pins: &[i32]| {
        let (e, [a, b]) = beside_a_strap(with_front(), &["m3"], 1, pins);
        to(&e, a, b)
    };
    let (alone, one, two) = (to_b(&[]), to_b(&[2_000]), to_b(&[2_000, 4_500]));
    assert!(one > alone * 1.000_1, "{alone} {one}");
    close(two - alone, 2.0 * (one - alone));
}

/// Breaks when an end loses its own capacitance because the file does not know what metal ahead of it does, or when that
/// is not said with the number of ends. A file can lack all such patterns, or the result of one of them.
#[test]
fn an_end_keeps_its_capacitance_without_an_answer_for_metal_ahead() {
    let total = |model: Corner, layer: &str, mask: u8| {
        let mut w = World::new();
        let [a, _] = w.route(["a", "b"], |t, [a, b]| {
            for (net, x) in [(a, 0), (b, 2_300)] {
                let mut s = wire(net, M1, pt(x + 70, 0), pt(x + 1_930, 0), 140);
                s.mask = std::num::NonZeroU8::new(mask);
                t.add_seg(s).unwrap();
            }
        });
        let (e, _) = ask(&w, model, &[layer], &|l| (l == M1).then_some(1));
        let n = e.nets.iter().find(|n| n.net == a).unwrap();
        let notes = e.diags.iter().filter(|d| d.code().as_str() == "EXT0133");
        let notes: Vec<String> = notes.map(|d| d.message.clone()).collect();
        let to_b: f64 = n.couplings.by_net().iter().map(|c| c.1).sum();
        assert!(!codes(&e).contains(&"EXT0124"), "{:?}", e.diags);
        // Each of the two wires has an end that faces the other one.
        assert_eq!(e.lacks.ahead, 2 * notes.len() as u64);
        (n.rc.gnd.iter().sum::<f64>(), to_b, notes)
    };
    // The made-up file of this crate has ends and nothing ahead of them.
    let (ground, to_b, notes) = total(corner(&LAYERS), "m1", 0);
    assert_eq!(to_b, 0.0);
    assert!(ground > 2.0 * END, "{ground}");
    assert_eq!(notes.len(), 1, "{notes:?}");
    assert!(
        notes[0].starts_with("net a and 1 more: layer m1: "),
        "{notes:?}"
    );
    assert!(
        notes[0].contains("; 2 ends of wires are taken"),
        "{notes:?}"
    );
    // That of the rule has it.
    let (_, to_b, notes) = total(with_front(), "m3", 1);
    assert!(to_b > 0.0);
    assert_eq!(notes, [""; 0]);
}

/// Breaks when an end whose mask has no table of lengths is taken as drawn without a word, loses the charge that the file has
/// for it, or is counted for a net that has one.
#[test]
fn an_end_without_a_length_keeps_its_charge_and_is_told() {
    let w = |mask: u8| {
        let mut w = World::new();
        // `c` is special wiring: it is not extracted, and other nets see where it ends.
        w.route(["a", "b", "c"], |t, [a, b, c]| {
            for (net, y, mask) in [(a, 0, mask), (b, 9_000, 1), (c, 18_000, mask)] {
                let mut s = wire(net, M1, pt(70, y), pt(1_930, y), 140);
                s.mask = std::num::NonZeroU8::new(mask);
                if net == c {
                    s.kind = craft_db::RouteKind::Special;
                }
                t.add_seg(s).unwrap();
            }
        });
        w
    };
    // The tables of `m3` are for its first mask alone.
    let mut file = with_front().content().clone();
    let metals = file.geometry.iter_mut().flat_map(|g| &mut g.1.metals);
    for (_, metal) in metals.filter(|m| m.0 == "m3") {
        if let Some(ends) = &mut metal.line_ends {
            for table in &mut ends.by_masks {
                table.pairs = Some(vec![[1, 1], [1, 2]]);
            }
        }
    }
    let bytes = testing::bytes(file);
    let of = |mask: u8| {
        let corner = Corner::read("made-up.json", &bytes, "typical", &[]).unwrap();
        ask(&w(mask), corner, &["m3"], &|l| (l == M1).then_some(1)).0
    };
    let ground = |e: &Extraction| e.nets[0].rc.gnd.iter().sum::<f64>();
    let known = of(1);
    assert_eq!(known.lacks, Lacks::default());
    assert!(!codes(&known).contains(&"EXT0136"));
    assert_eq!(known.too_small, 0);
    let open = of(2);
    // Of `a` the charge on the missing length is not there. `b` has its lengths, and `c` is not extracted.
    assert_eq!(open.too_small, 1);
    let first = "of 1 of 2 extracted nets is too small, the first is a: ";
    assert!(
        open.diags.iter().any(|d| d.message.contains(first)),
        "{:?}",
        open.diags
    );
    assert_eq!(
        open.lacks,
        Lacks {
            lengths: 4,
            ..Lacks::default()
        }
    );
    let told: Vec<&str> = open.diags.iter().map(|d| d.message.as_str()).collect();
    let told: Vec<&&str> = told
        .iter()
        .filter(|m| m.contains("ends of metal"))
        .collect();
    assert_eq!(told.len(), 1, "{:?}", open.diags);
    assert!(
        told[0].starts_with("layer m1: ") && told[0].contains("; 4 ends of metal"),
        "{told:?}"
    );
    // The charge that the file has for the two ends is there, and only what their length adds is missing.
    let long = |mask: u8, x: i32| {
        let mut w = World::new();
        w.route(["a"], |t, [a]| {
            let mut s = wire(a, M1, pt(70, 0), pt(x, 0), 140);
            s.mask = std::num::NonZeroU8::new(mask);
            t.add_seg(s).unwrap();
        });
        let corner = Corner::read("made-up.json", &bytes, "typical", &[]).unwrap();
        ground(&ask(&w, corner, &["m3"], &|l| (l == M1).then_some(1)).0)
    };
    // 2 and 4 um: what is left without the length is the ends.
    let ends = |mask| 2.0 * long(mask, 1_930) - long(mask, 3_930);
    assert!(ends(2) > 1e-5, "{}", ends(2));
    assert!(ends(1) > ends(2) + 1e-6, "{} {}", ends(1), ends(2));
}

/// Breaks when the piece of wire below metal whose gap the process closes has no value, or a net with a missing piece is not
/// told as one whose total is too small.
#[test]
fn a_gap_that_the_process_closes_has_a_value() {
    // Each side of the metal grows by 0.01 um, so 0.02 um is the least gap that closes.
    let mut file = testing::content(&LAYERS, Second::Wires);
    for (name, metal) in file.geometry.iter_mut().flat_map(|g| &mut g.1.metals) {
        if name == "m2" {
            metal.bias = vec![vec![sc_rcmodel::content::ByMasks {
                pairs: None,
                table: sc_rcmodel::content::Table::Number(0.01),
            }]];
        }
    }
    let solved = sc_rcmodel::solved_for(&file, "drawn").unwrap();
    for set in &mut file.capacitance {
        set.1.solved_for.clone_from(&solved);
    }
    let bytes = testing::bytes(file);
    let of = |gap: i32| {
        let mut w = World::new();
        let [a, b] = w.route(["a", "b"], |t, [a, b]| {
            t.add_seg(wire(a, M1, pt(70, 0), pt(3_930, 0), 140))
                .unwrap();
            for x in [1_000, 1_140 + gap] {
                t.add_seg(wire(b, M2, pt(x, -2_000), pt(x, 2_000), 140))
                    .unwrap();
            }
        });
        let corner = Corner::read("made-up.json", &bytes, "test", &[]).unwrap();
        let e = ask(&w, corner, &["m1", "m2", "m3"], &metal_of).0;
        let m1 = e.coverage.iter().find(|c| c.layer == M1).unwrap();
        close(m1.no_cap_um, 0.0);
        // The wires of `b` are closer than any file knows, so that net has no value and says so.
        assert_eq!(e.too_small, 1, "{:?}", e.diags);
        let told = e.diags.iter().find(|d| d.code().as_str() == "EXT0137");
        let told = &told.unwrap().message;
        assert!(
            told.starts_with(
                "the total capacitance of 1 of 2 extracted nets is too small, the first is b: "
            ),
            "{told}"
        );
        to(&e, a, b)
    };
    let couplings = [30, 20, 10, 5].map(of);
    assert!(couplings[3] > 0.0, "{couplings:?}");
    // It goes down a little as the wires come closer, and does not jump where the gap closes.
    for pair in couplings.windows(2) {
        let less = 1.0 - pair[1] / pair[0];
        assert!((0.0..0.05).contains(&less), "{couplings:?}");
    }
}

/// Breaks when a size of the design reaches the file without its `drawn_scale`, or a length of an answer stays as it is in
/// silicon: 1000 units for each um in a process that shrinks to 0.8 are 1250 units for each um in one that does not.
#[test]
fn a_process_that_shrinks_the_design_gives_the_values_of_the_shrunk_one() {
    let made = |dbu: u32, scale: f64| {
        let mut w = World::with(pt(340, 340), dbu);
        w.route(["a", "b", "c", "d"], |t, [a, b, c, d]| {
            t.add_seg(wire(a, M1, pt(70, 0), pt(5_000, 0), 140))
                .unwrap();
            padded(t, a, pt(5_000, 0), (100, 90), (110, 80));
            t.add_seg(wire(a, M2, pt(5_000, 0), pt(5_000, 3_000), 140))
                .unwrap();
            t.add_seg(wire(b, M1, pt(0, -340), pt(2_500, -340), 140))
                .unwrap();
            for x in [300, 1_200, 4_100] {
                t.add_seg(wire(c, M2, pt(x, -2_000), pt(x, 2_000), 140))
                    .unwrap();
            }
            t.add_seg(wire(d, M3, pt(-1_000, 200), pt(9_000, 200), 140))
                .unwrap();
        });
        let mut file = testing::content(&LAYERS, Second::Wires);
        file.drawn_scale = scale;
        ask(&w, ready(file), &["m1", "m2", "m3"], &metal_of).0
    };
    let (shrunk, whole) = (made(1000, 0.8), made(1250, 1.0));
    assert_eq!(codes(&shrunk), codes(&whole));
    assert_eq!(shrunk.nets.len(), 4);
    for (x, y) in shrunk.nets.iter().zip(&whole.nets) {
        let (c, d) = (
            x.couplings.by_node().unwrap(),
            y.couplings.by_node().unwrap(),
        );
        assert_eq!(c.len(), d.len());
        assert_ne!(c.len(), 0);
        for (c, d) in c.iter().zip(d) {
            assert_eq!((c.node, c.net), (d.node, d.net));
            close(c.ff, d.ff);
        }
        assert_eq!(x.rc.gnd.len(), y.rc.gnd.len());
        for (c, d) in x.rc.gnd.iter().zip(&y.rc.gnd) {
            close(*c, *d);
        }
        assert_eq!(x.rc.res.len(), y.rc.res.len());
        for (c, d) in x.rc.res.iter().zip(&y.rc.res) {
            close(c.2, d.2);
        }
    }
}
