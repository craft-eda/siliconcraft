//! The pins and obstructions of placed cells around the wires, with the closed wire model of
//! `model.rs`.

use craft_core::geom::{Orient, Point, Rect};
use craft_core::id::{LibCellId, NetId};
use craft_db::library::{Library, PinUse, Shape};
use craft_db::{MasterRef, PlaceStatus};
use sc_extract::Extraction;

use crate::common::*;
use crate::model::{Closed, END, G_DOWN, G_UP, RHO, SIDE, UP, close, codes, go, ground, to};

/// The cell `MAC`, after the others.
const MAC: LibCellId = LibCellId::new(3);

fn shape(layer: craft_core::id::LayerId, (x0, y0): (i32, i32), (x1, y1): (i32, i32)) -> Shape {
    Shape {
        mask: None,
        layer,
        rect: Rect {
            lo: pt(x0, y0),
            hi: pt(x1, y1),
        },
    }
}

/// Adds a cell of 4 by 2 um: the pin `a` on m1 from side to side at 0.5 to 0.64 um, an obstruction
/// beside it at 1.5 to 1.64 um, one on m2 across both, and one on all of m1 for the router only.
fn add_cell(lib: &mut Library) {
    let pin = Rect {
        lo: pt(0, 500),
        hi: pt(4_000, 640),
    };
    let mut m = master("MAC", "a", PinUse::Signal, pin, 2);
    m.size = pt(4_000, 2_000);
    m.obstructions = vec![
        shape(M1, (0, 1_500), (4_000, 1_640)),
        shape(M1, (0, 0), (4_000, 2_000)),
        shape(M2, (1_000, 0), (1_140, 2_000)),
    ];
    lib.masters.push(m);
    lib.extra.router_only = vec![(MAC, vec![1])];
}

/// The cell at `at`, its pin on a net of its own or on that of the wire, and a wire on m1 of 4 um
/// at the height `y`.
fn placed(w: &mut World, at: Point, o: Orient, y: i32, own: bool) -> [NetId; 2] {
    let top = w.top;
    w.route(["a", "x"], |t, [a, x]| {
        let inst = t
            .add_inst(craft_db::ROOT_SCOPE, "u", top, MasterRef::LibCell(MAC))
            .unwrap();
        t.place(inst, at, o, PlaceStatus::Placed).unwrap();
        let p = t.add_pin(inst, "a").unwrap();
        t.connect(p, Some(if own { a } else { x })).unwrap();
        let seg = wire(a, M1, pt(at.x + 70, y), pt(at.x + 3_930, y), 140);
        t.add_seg(seg).unwrap();
    })
}

fn res(e: &Extraction) -> f64 {
    e.nets[0].rc.res.iter().map(|r| r.2).sum()
}

/// Breaks when the metal of a cell is not seen beside or across a wire, goes to the wrong net, does
/// not follow the cell, or when a shape for the router only counts. The resistance of a wire does
/// not depend on a cell: the model here doubles it for a neighbour on the left.
#[test]
fn pins_and_obstructions_are_metal_around_a_wire() {
    let at = pt(20_000, 30_000);
    // Turned upside down the pin is above the wire and the obstruction below.
    for (o, up) in [
        (Orient::N, true),
        (Orient::FN, true),
        (Orient::S, false),
        (Orient::FS, false),
    ] {
        let mut w = World::with_library(add_cell);
        // 0.2 um to the pin and 0.52 um to the obstruction.
        let y = at.y + if up { 910 } else { 1_090 };
        let [a, x] = placed(&mut w, at, o, y, false);
        let e = go(&w, &Closed::default());
        // The coupling to the right counts twice in this model.
        let (pin, blocked) = if up { (1.0, 2.0) } else { (2.0, 1.0) };
        close(to(&e, a, x), 4.0 * pin * SIDE / 0.2);
        let behind = 4.0 * (G_DOWN + G_UP);
        let beside = 4.0 * blocked * SIDE / 0.52;
        // 0.14 um of the wire are under the obstruction on m2.
        close(ground(&e, a), behind + beside + 0.14 * UP);
        close(res(&e), 4.0 * RHO / 0.14 * 1.25);
        assert_eq!(codes(&e), ["EXT0128"], "{o:?}");
        assert!(
            e.diags[0].message.starts_with("layer m1: 1 obstruction"),
            "{}",
            e.diags[0].message
        );
    }
}

/// Breaks when the pin of the net itself does not shield its wire, or adds capacitance: the library has
/// it.
#[test]
fn a_pin_of_the_net_itself_shields_and_adds_nothing() {
    let mut w = World::with_library(add_cell);
    let at = pt(20_000, 30_000);
    let [a, _] = placed(&mut w, at, Orient::N, at.y + 910, true);
    let m = Closed::default();
    let e = go(&w, &m);
    assert!(
        e.nets[0].couplings.by_node().unwrap().is_empty(),
        "{:?}",
        e.nets[0].couplings.by_node().unwrap()
    );
    let beside = 4.0 * 2.0 * SIDE / 0.52;
    close(ground(&e, a), 4.0 * (G_DOWN + G_UP) + beside + 0.14 * UP);
    let asked = m.asked.lock().unwrap();
    assert!(!asked.is_empty());
    for (line, _) in asked.iter() {
        assert!(line.left.is_some_and(|n| (n.gap_um - 0.2).abs() < 1e-9));
    }
}

/// Breaks when routed metal inside a pin of its net counts, when what sticks out of the pin does not, or
/// when an end that lies in a pin has its capacitance.
#[test]
fn metal_inside_the_own_pin_is_that_of_the_cell() {
    let at = pt(20_000, 30_000);
    let ends = || Closed {
        end: Some(Ok((END, 0.0))),
        ..Closed::default()
    };
    // The pin is 0.14 um wide, its middle at 0.57 um.
    // What sticks out of it on the right has all of the charge to the right.
    for (y, out, edge) in [
        (535, 0.25, 0.0),
        (570, 0.0, 0.0),
        (605, 0.25, 1.0),
        (640, 0.5, 1.0),
        (710, 1.0, 1.0),
    ] {
        let mut w = World::with_library(add_cell);
        let [a, _] = placed(&mut w, at, Orient::N, at.y + y, true);
        let e = go(&w, &ends());
        // The obstruction on the right is the only neighbour, and the pin touches the wire.
        let gap = (1_500.0 - f64::from(y) - 70.0) / 1_000.0;
        let right = if gap <= 1.0 { 2.0 * SIDE / gap } else { 0.0 };
        let faces = 4.0 * (G_DOWN + G_UP) + 0.14 * UP + 2.0 * END;
        close(ground(&e, a), out * faces + edge * 4.0 * right);
    }
}

/// Breaks when an edge beside a pin of the net has more or less of an end than the width although the pin stops there as
/// well, or any of it although the pin goes on and leaves a step.
#[test]
fn an_edge_beside_the_own_pin_has_its_end() {
    let at = pt(20_000, 30_000);
    let ends = Closed {
        end: Some(Ok((END, 0.0))),
        aside: [0.0, 0.25],
        ..Closed::default()
    };
    // The pin is 4 um long. A quarter of the wire is out of it on the right, where the obstruction is.
    for (from, part) in [(0, 0.25), (400, 0.0)] {
        let mut w = World::with_library(add_cell);
        let top = w.top;
        let [a] = w.route(["a"], |t, [a]| {
            let inst = t
                .add_inst(craft_db::ROOT_SCOPE, "u", top, MasterRef::LibCell(MAC))
                .unwrap();
            t.place(inst, at, Orient::N, PlaceStatus::Placed).unwrap();
            let p = t.add_pin(inst, "a").unwrap();
            t.connect(p, Some(a)).unwrap();
            let y = at.y + 605;
            let (low, high) = (pt(at.x + 70 + from, y), pt(at.x + 3_930 - from, y));
            t.add_seg(wire(a, M1, low, high, 140)).unwrap();
        });
        let length = 4.0 - 2.0 * f64::from(from) / 1_000.0;
        let gap = (1_500.0 - 605.0 - 70.0) / 1_000.0;
        let faces = length * (G_DOWN + G_UP) + 0.14 * UP + 2.0 * END;
        let right = length * 2.0 * SIDE / gap + 2.0 * part * 0.25;
        close(ground(&go(&w, &ends), a), 0.25 * faces + right);
    }
}

/// Breaks when a shape without a mask leaves a wire without an answer, or is taken on the mask of
/// the wire, or nothing says so.
#[test]
fn a_shape_without_a_mask_is_on_the_other_one() {
    let mut w = World::with_library(|lib| {
        add_cell(lib);
        for l in &mut lib.layers {
            l.masks = Some(2);
        }
    });
    let at = pt(20_000, 30_000);
    let top = w.top;
    w.route(["a"], |t, [a]| {
        let inst = t
            .add_inst(craft_db::ROOT_SCOPE, "u", top, MasterRef::LibCell(MAC))
            .unwrap();
        t.place(inst, at, Orient::N, PlaceStatus::Placed).unwrap();
        let mut seg = wire(
            a,
            M1,
            pt(at.x + 70, at.y + 910),
            pt(at.x + 3_930, at.y + 910),
            140,
        );
        seg.mask = std::num::NonZero::new(2);
        t.add_seg(seg).unwrap();
    });
    let m = Closed::default();
    let e = go(&w, &m);
    let asked = m.asked.lock().unwrap();
    for (line, around) in asked.iter() {
        assert_eq!(line.mask, 2);
        let masks = [line.left, line.right].map(|n| n.unwrap().mask);
        assert_eq!(masks, [1, 1]);
        // It is for the model to choose one.
        assert!(around.next[1].iter().all(|n| n.mask == u8::MAX));
    }
    assert!(asked.iter().any(|q| !q.1.next[1].is_empty()));
    assert_eq!(codes(&e), ["EXT0127", "EXT0128"]);
    assert!(
        e.diags[0].message.starts_with("layer m1: 4 um of 4 um"),
        "{}",
        e.diags[0].message
    );
}

/// Breaks when a shape closer than any two wires is asked for as it is, or nothing says so.
#[test]
fn a_shape_too_close_is_taken_at_the_least_spacing() {
    let mut w = World::with_library(add_cell);
    let at = pt(20_000, 30_000);
    // 0.05 um from the pin.
    let [a, x] = placed(&mut w, at, Orient::N, at.y + 760, false);
    let m = Closed {
        least_um: 0.1,
        ..Closed::default()
    };
    let e = go(&w, &m);
    close(to(&e, a, x), 4.0 * SIDE / 0.1);
    assert_eq!(codes(&e), ["EXT0126", "EXT0128"]);
}

/// Breaks when the question about a cut has not the gaps on both sides of the wires of each layer, the part of it that stands
/// on a pin and how far the pin goes on, or when what the cut has is not in the net.
#[test]
fn a_cut_is_asked_for_with_what_is_around_it() {
    let at = pt(20_000, 30_000);
    // The middle of the pin, 0.5 um from its end, and 0.07 um up from there.
    for (up, on_pin, high) in [(0, 1.0, 0.14), (70, 0.5, 0.1)] {
        let all = |cut: Option<f64>| {
            let mut w = World::with_library(add_cell);
            let top = w.top;
            let [a, _] = w.route(["a", "b"], |t, [a, b]| {
                let inst = t
                    .add_inst(craft_db::ROOT_SCOPE, "u", top, MasterRef::LibCell(MAC))
                    .unwrap();
                t.place(inst, at, Orient::N, PlaceStatus::Placed).unwrap();
                let p = t.add_pin(inst, "a").unwrap();
                t.connect(p, Some(a)).unwrap();
                let shape = |layer, half: i32| {
                    let r = Rect {
                        lo: pt(-half, -half),
                        hi: pt(half, half),
                    };
                    Shape::unmasked(layer, r)
                };
                let shapes = vec![shape(V1, 50), shape(M1, 70), shape(M2, 70)];
                let def = t.add_via_def("v", M1, V1, M2, shapes, None).unwrap();
                let here = pt(at.x + 500, at.y + 570 + up);
                let mut v = via_at(a, here);
                v.via = craft_db::ViaRef::Design(def);
                t.add_via(v).unwrap();
                t.add_seg(wire(a, M2, here, pt(here.x, at.y + 5_000), 140))
                    .unwrap();
                // Another net ends below it, at 0.1 um.
                let (from, to) = (pt(here.x, at.y - 3_000), pt(here.x, at.y + 30));
                t.add_seg(wire(b, M2, from, to, 140)).unwrap();
            });
            let m = Closed {
                cut,
                ..Closed::default()
            };
            let e = go(&w, &m);
            let couplings = e.nets[0].couplings.by_net();
            let sum: f64 = couplings.iter().map(|c| c.1).sum();
            let asked = m.cuts.lock().unwrap().clone();
            (ground(&e, a) + sum, asked)
        };
        let ((without, _), (with, asked)) = (all(None), all(Some(0.25)));
        close(with - without, 0.25);
        let [[below, above]] = asked[..] else {
            panic!("{asked:?}");
        };
        let near = |x: f64, y: f64| assert!((x - y).abs() < 1e-9, "{x} {y}: {below:?} {above:?}");
        // The wires of m1 run along x. The obstruction begins at 1.5 um, and the pad ends at 0.64 um and what it is up.
        assert_eq!(below.gaps_um[0], None);
        near(below.gaps_um[1].unwrap(), 0.86 - f64::from(up) / 1_000.0);
        near(below.on_pin, on_pin);
        near(below.past_um[0], 0.45);
        near(below.past_um[1], 3.45);
        near(below.pin_width_um, 0.14);
        // It covers `high` of the 0.2 um around the middle of the cut, up and down; the cut is a quarter of that.
        near(below.pin_frame, (high / 0.2 - 0.25 * on_pin) / 0.75);
        // The pin goes on, so nothing is ahead of it.
        assert_eq!(below.ahead_um, [None; 2]);
        // On m2 there is one from 1.0 um on, to the right.
        assert_eq!(above.gaps_um[0], None);
        near(above.gaps_um[1].unwrap(), 0.43);
        near(above.on_pin, 0.0);
        near(above.past_um[0] + above.past_um[1], 0.0);
        near(above.pin_width_um, 0.0);
        // The m2 wire goes up. Below the pad, which ends at 0.5 um and what it is up, is the other net.
        near(above.ahead_um[0].unwrap(), 0.4 + f64::from(up) / 1_000.0);
        assert_eq!(above.ahead_um[1], None);
    }
}

/// Breaks when metal ahead of a cut counts although it is only ahead of the rest of the pad, or is not taken where the pad ends.
#[test]
fn metal_ahead_of_a_cut_is_straight_ahead_of_it() {
    let asked = |x: i32| {
        let mut w = World::new();
        w.route(["a", "b"], |t, [a, b]| {
            let shape = |layer, (x, y): (i32, i32)| {
                let r = Rect {
                    lo: pt(-x, -y),
                    hi: pt(x, y),
                };
                Shape::unmasked(layer, r)
            };
            // The cut is 0.1 um wide, and its pad on m2 0.4 um.
            let shapes = vec![
                shape(V1, (50, 50)),
                shape(M1, (70, 70)),
                shape(M2, (200, 70)),
            ];
            let def = t.add_via_def("v", M1, V1, M2, shapes, None).unwrap();
            let here = pt(20_000, 30_000);
            let mut v = via_at(a, here);
            v.via = craft_db::ViaRef::Design(def);
            t.add_via(v).unwrap();
            t.add_seg(wire(a, M2, here, pt(here.x, here.y + 5_000), 140))
                .unwrap();
            // The other net begins 0.1 um below the pad, `x` to the right of the cut.
            let (from, to) = (pt(here.x + x, 25_000), pt(here.x + x, 29_760));
            t.add_seg(wire(b, M2, from, to, 140)).unwrap();
        });
        let m = Closed {
            cut: Some(0.25),
            ..Closed::default()
        };
        go(&w, &m);
        let cuts = m.cuts.lock().unwrap();
        let [[_, above]] = cuts[..] else {
            panic!("{cuts:?}");
        };
        assert_eq!(above.ahead_um[1], None);
        above.ahead_um[0]
    };
    // 0.07 um of the other wire are on each side of its middle.
    for x in [0, 119] {
        let gap = asked(x).unwrap();
        assert!((gap - 0.1).abs() < 1e-9, "{x} {gap}");
    }
    assert_eq!(asked(120), None);
    assert_eq!(asked(200), None);
}

/// Breaks when a pin that stops inside a cut has a length below 0 past it.
#[test]
fn a_pin_that_stops_inside_a_cut_goes_no_distance_past_it() {
    let at = pt(20_000, 30_000);
    let mut w = World::with_library(add_cell);
    let top = w.top;
    w.route(["a"], |t, [a]| {
        let inst = t
            .add_inst(craft_db::ROOT_SCOPE, "u", top, MasterRef::LibCell(MAC))
            .unwrap();
        t.place(inst, at, Orient::N, PlaceStatus::Placed).unwrap();
        let p = t.add_pin(inst, "a").unwrap();
        t.connect(p, Some(a)).unwrap();
        let shape = |layer, half: i32| {
            let r = Rect {
                lo: pt(-half, -half),
                hi: pt(half, half),
            };
            Shape::unmasked(layer, r)
        };
        let shapes = vec![shape(V1, 50), shape(M1, 70), shape(M2, 70)];
        let def = t.add_via_def("v", M1, V1, M2, shapes, None).unwrap();
        // The pin ends at 4 um, 0.03 um before the cut does.
        let here = pt(at.x + 3_980, at.y + 570);
        let mut v = via_at(a, here);
        v.via = craft_db::ViaRef::Design(def);
        t.add_via(v).unwrap();
        t.add_seg(wire(a, M2, here, pt(here.x, at.y + 5_000), 140))
            .unwrap();
    });
    let m = Closed {
        cut: Some(0.25),
        ..Closed::default()
    };
    go(&w, &m);
    let cuts = m.cuts.lock().unwrap();
    let [[below, _]] = cuts[..] else {
        panic!("{cuts:?}");
    };
    assert!((below.on_pin - 0.7).abs() < 1e-9, "{below:?}");
    assert!((below.past_um[0] - 3.93).abs() < 1e-9, "{below:?}");
    assert!(below.past_um[1].abs() < 1e-9, "{below:?}");
}

/// Breaks when a wire that stops at the edge of a pin of its net has an end there: the pin goes on from it.
#[test]
fn a_pin_goes_on_from_the_end_of_its_wire() {
    for (gap, count) in [(0, 1.0), (10, 2.0)] {
        let mut w = World::with_library(add_cell);
        let (top, at) = (w.top, pt(20_000, 30_000));
        let [a] = w.route(["a"], |t, [a]| {
            let inst = t
                .add_inst(craft_db::ROOT_SCOPE, "u", top, MasterRef::LibCell(MAC))
                .unwrap();
            t.place(inst, at, Orient::N, PlaceStatus::Placed).unwrap();
            let p = t.add_pin(inst, "a").unwrap();
            t.connect(p, Some(a)).unwrap();
            // The pin begins at the side of the cell.
            let y = at.y + 570;
            let (from, to) = (pt(at.x - 2_000, y), pt(at.x - 70 - gap, y));
            t.add_seg(wire(a, M1, from, to, 140)).unwrap();
        });
        let m = Closed {
            end: Some(Ok((END, 0.0))),
            ..Closed::default()
        };
        let length = 2.07 - f64::from(gap) / 1_000.0;
        close(
            ground(&go(&w, &m), a),
            length * (G_DOWN + G_UP) + count * END,
        );
    }
}

/// Breaks when the rail of a cell that is not in the netlist is ground although the caller knows its supply net, or when
/// a pin of another name gets that net.
#[test]
fn a_pin_without_a_net_has_the_supply_net_of_its_name() {
    let mut w = World::with_library(add_cell);
    let (at, top) = (pt(20_000, 30_000), w.top);
    let [a, vdd] = w.route(["a", "vdd"], |t, [a, _]| {
        let inst = t
            .add_inst(craft_db::ROOT_SCOPE, "u", top, MasterRef::LibCell(MAC))
            .unwrap();
        t.place(inst, at, Orient::N, PlaceStatus::Placed).unwrap();
        // 0.2 um from the pin, 0.52 um from the obstruction.
        let y = at.y + 910;
        t.add_seg(wire(a, M1, pt(at.x + 70, y), pt(at.x + 3_930, y), 140))
            .unwrap();
    });
    let run = |name: &'static str| {
        let m = Closed::default();
        let supply = move |pin: &str| (pin == name).then_some(vdd);
        let keep = sc_extract::Keep::Nodes;
        let job = craft_kernel::Job::new(None);
        sc_extract::extract_model(
            &w.db.snapshot(),
            &sc_extract::ModelOf::new(&m, 25.0),
            &metal_of,
            &supply,
            keep,
            &job,
        )
        .unwrap()
    };
    let (named, other) = (run("a"), run("b"));
    let rail = 4.0 * SIDE / 0.2;
    let rest = 4.0 * (G_DOWN + G_UP) + 4.0 * 2.0 * SIDE / 0.52 + 0.14 * UP;
    close(to(&named, a, vdd), rail);
    close(ground(&named, a), rest);
    close(to(&other, a, vdd), 0.0);
    close(ground(&other, a), rest + rail);
}
