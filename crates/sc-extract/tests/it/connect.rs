use craft_core::geom::{Orient, Rect};
use craft_core::id::{NetId, PinId};
use craft_db::{MasterRef, PlaceStatus, RouteKind, Seg, SegForm};

use crate::common::*;

fn close(a: f64, b: f64) -> bool {
    (a - b).abs() < 1e-9
}

fn codes(out: &Out) -> Vec<(&str, &str)> {
    out.1
        .iter()
        .map(|d| (d.code().as_str(), d.message.as_str()))
        .filter(|c| c.0 != "EXT0108" && c.0 != "EXT0111")
        .collect()
}

/// A cell of `cell` at `at`, its pin `a` connected to `net`.
fn pin_on(
    t: &mut craft_db::Txn<'_>,
    top: craft_core::id::ModuleId,
    net: craft_core::id::NetId,
    cell: craft_core::id::LibCellId,
    at: craft_core::geom::Point,
) -> PinId {
    let inst = t
        .add_inst(craft_db::ROOT_SCOPE, "u", top, MasterRef::LibCell(cell))
        .unwrap();
    t.place(inst, at, Orient::N, PlaceStatus::Placed).unwrap();
    let p = t.add_pin(inst, "a").unwrap();
    t.connect(p, Some(net)).unwrap();
    p
}

#[test]
fn a_pin_attaches_on_its_own_layer_through_the_access_via() {
    let mut w = World::new();
    let top = w.top;
    let mut pin = None;
    let [n] = w.route(["n"], |t, [n]| {
        // The pin is 2 um long on m1; an m2 wire passes over its centre and the access via is
        // inside the pin, off the centre.
        t.add_seg(wire(n, M2, pt(4_500, 0), pt(9_000, 0), 140))
            .unwrap();
        t.add_via(via_at(n, pt(5_800, 0))).unwrap();
        pin = Some(pin_on(t, top, n, LONG, pt(5_000, 0)));
    });
    let out = run(&w, &rules(), &metal_of);
    assert_eq!(codes(&out), []);
    let rc = rc_of(&out, n);
    let at_pin = rc.nodes.iter().position(|x| x.pin == pin).unwrap();
    assert_eq!(rc.nodes[at_pin].layer, Some(M1));
    assert_eq!(rc.nodes[at_pin].at, pt(5_800, 0));
    // The way from the pin to the m2 wire is the via.
    let up = node_at(rc, M2, pt(5_800, 0));
    assert!(rc.res.iter().any(|r| {
        [(r.0 as usize, r.1 as usize), (r.1 as usize, r.0 as usize)].contains(&(at_pin, up))
            && r.2 == 0.015
    }));
    assert_eq!(pieces(rc), 1);
}

#[test]
fn a_pin_that_touches_no_wire_of_its_layer_is_reported_and_no_node() {
    let mut w = World::new();
    let top = w.top;
    let [n] = w.route(["n"], |t, [n]| {
        t.add_seg(wire(n, M1, pt(0, 3_000), pt(1_000, 3_000), 140))
            .unwrap();
        // An m2 wire passes over the pin: not the layer of the pin.
        t.add_seg(wire(n, M2, pt(4_500, 0), pt(9_000, 0), 140))
            .unwrap();
        pin_on(t, top, n, LONG, pt(5_000, 0));
    });
    let out = run(&w, &rules(), &metal_of);
    let c = codes(&out);
    assert!(
        c.iter()
            .any(|c| c.0 == "EXT0109" && c.1.contains("net n") && c.1.contains("pin u/a")),
        "{c:?}"
    );
    assert!(rc_of(&out, n).nodes.iter().all(|x| x.pin.is_none()));
}

#[test]
fn io_pins_without_a_point_or_a_wire_are_reported() {
    let mut w = World::new();
    let top = w.top;
    let [n, _] = w.route(["n", "m"], |t, [n, m]| {
        t.add_seg(wire(n, M1, pt(0, 0), pt(3_000, 0), 140)).unwrap();
        t.add_seg(wire(m, M1, pt(0, 9_000), pt(3_000, 9_000), 140))
            .unwrap();
        for (name, net) in [("p", n), ("q", m)] {
            let port = t
                .add_port(top, name, None, craft_db::PortDir::Input)
                .unwrap();
            t.connect_port(port, Some(net)).unwrap();
            let io = t.add_io_pin(port).unwrap();
            if name == "q" {
                // Placed on m1, far from the wire of its net.
                t.set_io_pin_shape(
                    io,
                    Some(M1),
                    Rect {
                        lo: pt(-50, -50),
                        hi: pt(50, 50),
                    },
                )
                .unwrap();
                t.place_io_pin(io, pt(0, 0), Orient::N, PlaceStatus::Placed)
                    .unwrap();
            }
        }
    });
    let out = run(&w, &rules(), &metal_of);
    let c = codes(&out);
    assert!(
        c.iter().any(|c| c.0 == "EXT0107"
            && c.1.contains("net n")
            && c.1.contains("I/O pin of port p")),
        "{c:?}"
    );
    assert!(
        c.iter().any(|c| c.0 == "EXT0109"
            && c.1.contains("net m")
            && c.1.contains("I/O pin of port q")),
        "{c:?}"
    );
    assert_eq!(rc_of(&out, n).nodes.len(), 2);
}

#[test]
fn a_via_off_the_centre_of_a_wide_wire_is_connected() {
    let mut w = World::new();
    let [n] = w.route(["n"], |t, [n]| {
        t.add_seg(wire(n, M1, pt(0, 0), pt(4_000, 0), 280)).unwrap();
        // 100 units off the centre line, inside the wire (half the width is 140).
        t.add_via(via_at(n, pt(2_000, 100))).unwrap();
        t.add_seg(wire(n, M2, pt(2_000, 100), pt(2_000, 3_000), 140))
            .unwrap();
    });
    let out = run(&w, &rules(), &metal_of);
    assert_eq!(codes(&out), []);
    let rc = rc_of(&out, n);
    assert_eq!(pieces(rc), 1);
    // The landing is joined to the centre line by a resistor of 0.
    let land = node_at(rc, M1, pt(2_000, 100));
    let centre = node_at(rc, M1, pt(2_000, 0));
    assert!(rc.res.iter().any(|r| r.2 == 0.0
        && [(r.0 as usize, r.1 as usize), (r.1 as usize, r.0 as usize)].contains(&(land, centre))));
}

#[test]
fn two_wires_crossing_on_one_layer_are_joined() {
    let mut w = World::new();
    let [n] = w.route(["n"], |t, [n]| {
        t.add_seg(wire(n, M1, pt(0, 0), pt(4_000, 0), 140)).unwrap();
        t.add_seg(wire(n, M1, pt(2_000, -2_000), pt(2_000, 2_000), 140))
            .unwrap();
    });
    let out = run(&w, &rules(), &metal_of);
    assert_eq!(codes(&out), []);
    let rc = rc_of(&out, n);
    assert_eq!(pieces(rc), 1);
    let x = node_at(rc, M1, pt(2_000, 0));
    let around = rc
        .res
        .iter()
        .filter(|r| r.0 as usize == x || r.1 as usize == x)
        .count();
    assert_eq!(around, 4);
}

#[test]
fn a_path_ending_on_the_edge_of_a_rectangle_and_a_square_patch_are_joined() {
    let mut w = World::new();
    let [n, m] = w.route(["n", "m"], |t, [n, m]| {
        let rect = |net, a, b| Seg {
            form: SegForm::Rect,
            width: 0,
            kind: RouteKind::Regular,
            ..Seg::wire(net, M1, a, b, 0)
        };
        // A rectangle 1 um by 0.14 um and a path that ends on its right edge.
        t.add_seg(rect(n, pt(0, -70), pt(1_000, 70))).unwrap();
        t.add_seg(wire(n, M1, pt(1_000, 0), pt(1_000, 2_000), 140))
            .unwrap();
        // A square patch next to the end of a path.
        t.add_seg(wire(m, M1, pt(0, 9_000), pt(1_000, 9_000), 140))
            .unwrap();
        t.add_seg(rect(m, pt(1_000, 8_930), pt(1_140, 9_070)))
            .unwrap();
    });
    let out = run(&w, &rules(), &metal_of);
    assert_eq!(codes(&out), []);
    assert_eq!(pieces(rc_of(&out, n)), 1);
    assert_eq!(pieces(rc_of(&out, m)), 1);
}

#[test]
fn shapes_that_do_not_touch_are_reported_as_pieces() {
    let mut w = World::new();
    let [n] = w.route(["n"], |t, [n]| {
        t.add_seg(wire(n, M1, pt(0, 0), pt(4_000, 0), 140)).unwrap();
        t.add_seg(wire(n, M1, pt(0, 5_000), pt(4_000, 5_000), 140))
            .unwrap();
    });
    let out = run(&w, &rules(), &metal_of);
    let c = codes(&out);
    assert_eq!(c.len(), 1, "{c:?}");
    assert_eq!(c[0].0, "EXT0110");
    assert!(
        c[0].1.contains("net n") && c[0].1.contains("2 pieces"),
        "{}",
        c[0].1
    );
    assert_eq!(pieces(rc_of(&out, n)), 2);
}

#[test]
fn collinear_overlaps_of_one_net_count_once_with_the_widest_width() {
    let mut w = World::new();
    let [a, b] = w.route(["a", "b"], |t, [a, b]| {
        // 0..6 um and 4..10 um on one line: one wire of 10 um.
        t.add_seg(wire(a, M1, pt(0, 0), pt(6_000, 0), 140)).unwrap();
        t.add_seg(wire(a, M1, pt(4_000, 0), pt(10_000, 0), 140))
            .unwrap();
        // The same, the second twice as wide: 140 over 0..4 um, 280 over 4..10 um.
        t.add_seg(wire(b, M1, pt(0, 90_000), pt(6_000, 90_000), 140))
            .unwrap();
        t.add_seg(wire(b, M1, pt(4_000, 90_000), pt(10_000, 90_000), 280))
            .unwrap();
    });
    let out = run(&w, &rules(), &metal_of);
    let ra = rc_of(&out, a);
    let sum: f64 = ra.res.iter().map(|r| r.2).sum();
    assert!(close(sum, 10.14 * R1), "{sum}");
    assert!(close(total(ra), 10.14 * 2.0 * FAR), "{}", total(ra));
    assert_eq!(pieces(ra), 1);
    let rb = rc_of(&out, b);
    let sum: f64 = rb.res.iter().map(|r| r.2).sum();
    // The ends carry the extensions of their own wires: 0.07 um and 0.14 um.
    assert!(close(sum, 4.07 * R1 + 6.14 * R1 * 0.5), "{sum}");
    assert_eq!(pieces(rb), 1);
}

#[test]
fn a_supply_net_is_not_extracted_and_is_named() {
    let mut w = World::new();
    let top = w.top;
    let [vdd, sig] = w.route(["vdd", "sig"], |t, [vdd, sig]| {
        t.add_seg(wire(vdd, M1, pt(0, 0), pt(4_000, 0), 140))
            .unwrap();
        t.add_seg(wire(sig, M1, pt(0, 480), pt(4_000, 480), 140))
            .unwrap();
        let inst = t
            .add_inst(craft_db::ROOT_SCOPE, "tie", top, MasterRef::LibCell(TIE))
            .unwrap();
        t.place(inst, pt(0, 0), Orient::N, PlaceStatus::Placed)
            .unwrap();
        let p = t.add_pin(inst, "vdd").unwrap();
        t.connect(p, Some(vdd)).unwrap();
    });
    let out = run(&w, &rules(), &metal_of);
    assert!(out.0.iter().all(|(n, _)| *n != vdd));
    let c = codes(&out);
    assert!(
        c.iter().any(|c| c.0 == "EXT0112"
            && c.1.contains("net vdd")
            && c.1.contains("power or ground pin")),
        "{c:?}"
    );
    // It stays a neighbour of the signal wire.
    assert!(close(total(rc_of(&out, sig)), 4.14 * (NEAR + FAR)));
}

#[test]
fn a_net_of_special_wiring_only_is_not_extracted() {
    let mut w = World::new();
    let [grid, sig] = w.route(["grid", "sig"], |t, [grid, sig]| {
        let special = Seg {
            kind: RouteKind::Special,
            ..Seg::wire(grid, M1, pt(0, 0), pt(4_000, 0), 140)
        };
        t.add_seg(special).unwrap();
        t.add_seg(wire(sig, M1, pt(0, 480), pt(4_000, 480), 140))
            .unwrap();
    });
    let out = run(&w, &rules(), &metal_of);
    assert!(out.0.iter().all(|(n, _)| *n != grid));
    assert!(out.0.iter().any(|(n, _)| *n == sig));
    let c = codes(&out);
    assert!(
        c.iter().any(|c| c.0 == "EXT0112"
            && c.1.contains("net grid")
            && c.1.contains("special wiring only")),
        "{c:?}"
    );
}

#[test]
fn a_wire_below_the_narrowest_table_is_noted_once_for_all_nets() {
    let mut w = World::new();
    w.route(["a", "b"], |t, [a, b]| {
        t.add_seg(wire(a, M1, pt(0, 0), pt(4_000, 0), 140)).unwrap();
        t.add_seg(wire(b, M1, pt(0, 9_000), pt(4_000, 9_000), 140))
            .unwrap();
    });
    let out = run(&w, &rules(), &metal_of);
    let n: Vec<&str> = out
        .1
        .iter()
        .filter(|d| d.code().as_str() == "EXT0111")
        .map(|d| d.message.as_str())
        .collect();
    assert_eq!(n.len(), 1, "{n:?}");
    assert!(
        n[0].contains("net a and 1 more")
            && n[0].contains("metal 1, OVER 0")
            && n[0].contains("0.14 um")
            && n[0].contains("0.17 um"),
        "{}",
        n[0]
    );
}

#[test]
fn the_metal_of_a_pin_joins_the_wires_that_touch_it() {
    let mut w = World::new();
    let top = w.top;
    let [n] = w.route(["n"], |t, [n]| {
        // Two wires on m2 with a gap between them, each with a via up to the long m1 pin that
        // lies between them: the pin metal is the only join.
        t.add_seg(wire(n, M2, pt(4_000, 5_000), pt(4_300, 5_000), 140))
            .unwrap();
        t.add_seg(wire(n, M2, pt(5_700, 5_000), pt(6_000, 5_000), 140))
            .unwrap();
        t.add_via(via_at(n, pt(4_300, 0))).unwrap();
        t.add_via(via_at(n, pt(5_700, 0))).unwrap();
        t.add_seg(wire(n, M2, pt(4_300, 0), pt(4_300, 5_000), 140))
            .unwrap();
        t.add_seg(wire(n, M2, pt(5_700, 0), pt(5_700, 5_000), 140))
            .unwrap();
        pin_on(t, top, n, LONG, pt(5_000, 0));
    });
    let out = run(&w, &rules(), &metal_of);
    assert_eq!(codes(&out), []);
    assert_eq!(pieces(rc_of(&out, n)), 1);
}

#[test]
fn touching_wires_that_other_wiring_already_joins_give_a_tree() {
    let mut w = World::new();
    let [n] = w.route(["n"], |t, [n]| {
        // Two abutting side-by-side wires, also joined by a short wire at their left ends.
        t.add_seg(wire(n, M1, pt(0, 0), pt(2_000, 0), 140)).unwrap();
        t.add_seg(wire(n, M1, pt(0, 140), pt(2_000, 140), 140))
            .unwrap();
        t.add_seg(wire(n, M1, pt(0, 0), pt(0, 140), 140)).unwrap();
    });
    let out = run(&w, &rules(), &metal_of);
    assert!(out.1.iter().all(|d| d.code().as_str() != "EXT0110"));
    let rc = rc_of(&out, n);
    assert_eq!(pieces(rc), 1);
    // A connected net is a tree: one resistor fewer than nodes.
    assert_eq!(rc.res.len(), rc.nodes.len() - 1, "{rc:?}");
}

#[test]
fn an_io_pin_without_a_layer_has_its_own_message() {
    let mut w = World::new();
    let top = w.top;
    let [n] = w.route(["n"], |t, [n]| {
        t.add_seg(wire(n, M1, pt(0, 0), pt(3_000, 0), 140)).unwrap();
        let port = t
            .add_port(top, "p", None, craft_db::PortDir::Input)
            .unwrap();
        t.connect_port(port, Some(n)).unwrap();
        let io = t.add_io_pin(port).unwrap();
        t.set_io_pin_shape(
            io,
            None,
            Rect {
                lo: pt(-50, -50),
                hi: pt(50, 50),
            },
        )
        .unwrap();
        t.place_io_pin(io, pt(0, 0), Orient::N, PlaceStatus::Placed)
            .unwrap();
    });
    let _ = n;
    let out = run(&w, &rules(), &metal_of);
    let c = codes(&out);
    assert!(
        c.iter().any(|c| c.0 == "EXT0113"
            && c.1.contains("net n")
            && c.1.contains("I/O pin of port p has no shape")),
        "{c:?}"
    );
    assert!(c.iter().all(|c| c.0 != "EXT0109"), "{c:?}");
}

/// A net of an m1 wire from 0 to 3 um with a port whose I/O pin is centred at `x`.
fn port_net(w: &mut World, x: i32) -> NetId {
    let top = w.top;
    let [n] = w.route(["n"], |t, [n]| {
        t.add_seg(wire(n, M1, pt(0, 0), pt(3_000, 0), 140)).unwrap();
        let port = t
            .add_port(top, "p", None, craft_db::PortDir::Input)
            .unwrap();
        t.connect_port(port, Some(n)).unwrap();
        let io = t.add_io_pin(port).unwrap();
        t.set_io_pin_shape(
            io,
            Some(M1),
            Rect {
                lo: pt(-50, -50),
                hi: pt(50, 50),
            },
        )
        .unwrap();
        t.place_io_pin(io, pt(x, 0), Orient::N, PlaceStatus::Placed)
            .unwrap();
    });
    n
}

#[test]
fn an_io_pin_beside_the_end_of_the_wire_has_a_node_at_its_own_point() {
    let mut w = World::new();
    let n = port_net(&mut w, 3_010);
    let out = run(&w, &rules(), &metal_of);
    let rc = rc_of(&out, n);
    // The wire ends at 3000; the I/O pin is centred at 3010: its point is a node of its own,
    // joined to the end by a resistor of 0, so a reader finds the node at the point.
    assert_eq!(rc.nodes.len(), 3, "{rc:?}");
    let port = node_at(rc, M1, pt(3_010, 0));
    let end = node_at(rc, M1, pt(3_000, 0));
    assert!(
        rc.res
            .iter()
            .any(|r| (r.0 as usize, r.1 as usize) == (end, port)
                || (r.0 as usize, r.1 as usize) == (port, end)),
        "{rc:?}"
    );
    assert!(rc.res.iter().any(|r| r.2 == 0.0));
    assert_eq!(pieces(rc), 1);
}

#[test]
fn an_io_pin_centred_on_the_wire_end_adds_no_node() {
    let mut w = World::new();
    let n = port_net(&mut w, 3_000);
    let out = run(&w, &rules(), &metal_of);
    let rc = rc_of(&out, n);
    assert_eq!(rc.nodes.len(), 2, "{rc:?}");
    let _ = node_at(rc, M1, pt(3_000, 0));
}
