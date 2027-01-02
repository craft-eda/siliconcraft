use craft_core::geom::Orient;
use craft_core::id::{LibCellId, NetId};
use craft_db::{MasterRef, PlaceStatus, Via, ViaRef};
use craft_kernel::determinism_check;

use crate::common::*;

fn close(a: f64, b: f64) -> bool {
    (a - b).abs() < 1e-9
}

#[test]
fn straight_wire_r_is_exact() {
    let mut w = World::new();
    let [a, b] = w.route(["a", "b"], |t, [a, b]| {
        t.add_seg(wire(a, M1, pt(0, 0), pt(10_000, 0), 140))
            .unwrap();
        // Twice the default width halves the resistance.
        t.add_seg(wire(b, M1, pt(0, 100_000), pt(10_000, 100_000), 280))
            .unwrap();
    });
    let out = run(&w, &rules(), &metal_of);
    let rc = rc_of(&out, a);
    assert_eq!(rc.nodes.len(), 2);
    assert_eq!(rc.res.len(), 1);
    // The metal is the centre line and half the width at both ends: 10.14 um, at the value of
    // the rules for the metal, whatever the library says (0.125).
    assert!(close(rc.res[0].2, 10.14 * R1), "{}", rc.res[0].2);
    // 10.28 um at twice the default width: half the resistance per um.
    assert!(
        close(rc_of(&out, b).res[0].2, 10.28 * R1 * 0.5),
        "{}",
        rc_of(&out, b).res[0].2
    );
    // No neighbour: the last row of the table on both sides, half to each end.
    assert!(close(total(rc), 10.14 * 2.0 * FAR), "{}", total(rc));
    assert_eq!(rc.gnd[0], rc.gnd[1]);
    assert_eq!(rc.couple.len(), 0);
}

#[test]
fn wire_with_one_neighbour_at_a_table_distance_has_the_table_c() {
    let mut w = World::new();
    // Edge to edge the wires are 480 - 140 = 340 units, 0.34 um, a row of the table.
    let [a, b] = w.route(["a", "b"], |t, [a, b]| {
        t.add_seg(wire(a, M1, pt(0, 0), pt(10_000, 0), 140))
            .unwrap();
        t.add_seg(wire(b, M1, pt(0, 480), pt(10_000, 480), 140))
            .unwrap();
    });
    let out = run(&w, &rules(), &metal_of);
    for n in [a, b] {
        assert!(
            close(total(rc_of(&out, n)), 10.14 * (NEAR + FAR)),
            "{}",
            total(rc_of(&out, n))
        );
    }
}

#[test]
fn a_neighbour_over_part_of_the_wire_cuts_it() {
    let mut w = World::new();
    let [a, _] = w.route(["a", "b"], |t, [a, b]| {
        t.add_seg(wire(a, M1, pt(0, 0), pt(10_000, 0), 140))
            .unwrap();
        t.add_seg(wire(b, M1, pt(0, 480), pt(5_000, 480), 140))
            .unwrap();
    });
    let out = run(&w, &rules(), &metal_of);
    // The neighbour's metal is -0.07 to 5.07 um, the wire's -0.07 to 10.07 um.
    let want = 5.14 * (NEAR + FAR) + 5.0 * 2.0 * FAR;
    assert!(
        close(total(rc_of(&out, a)), want),
        "{}",
        total(rc_of(&out, a))
    );
}

#[test]
fn a_same_net_neighbour_takes_the_position_and_gives_the_fringe_to_the_lower_wire() {
    let mut w = World::new();
    let [a] = w.route(["a"], |t, [a]| {
        t.add_seg(wire(a, M1, pt(0, 0), pt(10_000, 0), 140))
            .unwrap();
        t.add_seg(wire(a, M1, pt(0, 480), pt(10_000, 480), 140))
            .unwrap();
    });
    let out = run(&w, &rules(), &metal_of);
    // Each wire has no neighbour on its far side (`FAR`). On the sides that face each other,
    // the lower wire has the fringe of the row at 0.34 um (the second term of `NEAR`) and the
    // upper wire nothing, and neither has coupling.
    let want = 10.14 * (2.0 * FAR + 0.013_380_1);
    assert!(
        close(total(rc_of(&out, a)), want),
        "{} {want}",
        total(rc_of(&out, a))
    );
}

#[test]
fn dangling_stub_is_an_internal_node() {
    let mut w = World::new();
    let [n] = w.route(["n"], |t, [n]| {
        t.add_seg(wire(n, M1, pt(0, 0), pt(4_000, 0), 140)).unwrap();
        t.add_seg(wire(n, M2, pt(4_000, 0), pt(4_000, 3_000), 140))
            .unwrap();
        // The stub starts on the first wire and ends on nothing.
        t.add_seg(wire(n, M1, pt(2_000, 0), pt(2_000, 1_000), 140))
            .unwrap();
        t.add_via(Via {
            mask: craft_core::mask::ViaMask::NONE,
            net: n,
            via: ViaRef::Lib(0),
            at: pt(4_000, 0),
            orient: Orient::N,
            kind: craft_db::RouteKind::Regular,
            status: craft_db::RouteStatus::Routed,
            shape: craft_db::RouteShape::None,
        })
        .unwrap();
    });
    let out = run(&w, &rules(), &metal_of);
    assert!(
        out.1
            .iter()
            .all(|d| ["EXT0108", "EXT0111"].contains(&d.code().as_str())),
        "{:?}",
        out.1
    );
    let rc = rc_of(&out, n);
    // m1: both ends of the wire, the junction and the stub end; m2: the via and the far end.
    assert_eq!(rc.nodes.len(), 6);
    let stub = node_at(rc, M1, pt(2_000, 1_000));
    let touching: Vec<f64> = rc
        .res
        .iter()
        .filter(|r| r.0 as usize == stub || r.1 as usize == stub)
        .map(|r| r.2)
        .collect();
    // 1 um of centre line and half the width at both ends: 1.14 um.
    assert_eq!(touching.len(), 1);
    assert!(close(touching[0], 1.14 * R1), "{touching:?}");
    // 1.14 um of metal with no neighbour: half of it sits on the free end.
    assert!(
        close(rc.gnd[stub], 0.5 * 1.14 * 2.0 * FAR),
        "{}",
        rc.gnd[stub]
    );
    // The junction splits the wire into two resistors of 2 um.
    let junction = node_at(rc, M1, pt(2_000, 0));
    let to_junction = rc
        .res
        .iter()
        .filter(|r| r.0 as usize == junction || r.1 as usize == junction)
        .count();
    assert_eq!(to_junction, 3);
}

#[test]
fn via_r_from_the_library() {
    let mut w = World::new();
    let [n] = w.route(["n"], |t, [n]| {
        t.add_seg(wire(n, M1, pt(0, 0), pt(1_000, 0), 140)).unwrap();
        t.add_seg(wire(n, M2, pt(1_000, 0), pt(1_000, 2_000), 140))
            .unwrap();
        t.add_via(Via {
            mask: craft_core::mask::ViaMask::NONE,
            net: n,
            via: ViaRef::Lib(0),
            at: pt(1_000, 0),
            orient: Orient::N,
            kind: craft_db::RouteKind::Regular,
            status: craft_db::RouteStatus::Routed,
            shape: craft_db::RouteShape::None,
        })
        .unwrap();
    });
    let out = run(&w, &rules(), &metal_of);
    let rc = rc_of(&out, n);
    let (lo, hi) = (node_at(rc, M1, pt(1_000, 0)), node_at(rc, M2, pt(1_000, 0)));
    let via: Vec<f64> = rc
        .res
        .iter()
        .filter(|r| {
            (r.0 as usize, r.1 as usize) == (lo, hi) || (r.0 as usize, r.1 as usize) == (hi, lo)
        })
        .map(|r| r.2)
        .collect();
    assert_eq!(via, [0.015]);
    // The m2 wire is 2.14 um at the value of metal 2 of the rules.
    assert!(rc.res.iter().any(|r| close(r.2, 2.14 * R2)));
}

#[test]
fn a_pin_is_the_node_at_its_point() {
    let mut w = World::new();
    let mut pin = None;
    let top = w.top;
    let [n] = w.route(["n"], |t, [n]| {
        t.add_seg(wire(n, M1, pt(0, 0), pt(3_000, 0), 140)).unwrap();
        let inst = t
            .add_inst(
                craft_db::ROOT_SCOPE,
                "u",
                top,
                MasterRef::LibCell(LibCellId::new(0)),
            )
            .unwrap();
        t.place(inst, pt(3_000, 0), Orient::N, PlaceStatus::Placed)
            .unwrap();
        let p = t.add_pin(inst, "a").unwrap();
        t.connect(p, Some(n)).unwrap();
        pin = Some(p);
    });
    let out = run(&w, &rules(), &metal_of);
    let rc = rc_of(&out, n);
    assert_eq!(rc.nodes.len(), 2);
    assert_eq!(rc.nodes[node_at(rc, M1, pt(3_000, 0))].pin, pin);
    assert_eq!(rc.nodes[node_at(rc, M1, pt(0, 0))].pin, None);
}

#[test]
fn identical_at_1_and_8_threads() {
    let mut w = World::new();
    let names: Vec<String> = (0..60).map(|i| format!("n{i}")).collect();
    let mut t = w.db.begin();
    let nets: Vec<NetId> = names
        .iter()
        .map(|n| t.add_net(craft_db::ROOT_SCOPE, n, w.top).unwrap())
        .collect();
    for (i, &n) in nets.iter().enumerate() {
        let y = i32::try_from(i).unwrap() * 480;
        let len = 3_000 + 1_000 * i32::try_from(i % 7).unwrap();
        t.add_seg(wire(n, M1, pt(0, y), pt(len, y), 140)).unwrap();
        if i % 4 == 1 {
            // An m3 wire along the m1 wires: the diagonal pass has overlaps to cut and to give
            // to the cursor of the track of m3.
            t.add_seg(wire(n, M3, pt(200, y + 700), pt(len + 500, y + 700), 140))
                .unwrap();
        }
        if i % 3 == 0 {
            let x = 500 + 100 * i32::try_from(i).unwrap();
            t.add_seg(wire(n, M2, pt(x, y), pt(x, y + 5_000), 140))
                .unwrap();
            t.add_via(Via {
                mask: craft_core::mask::ViaMask::NONE,
                net: n,
                via: ViaRef::Lib(0),
                at: pt(x, y),
                orient: Orient::N,
                kind: craft_db::RouteKind::Regular,
                status: craft_db::RouteStatus::Routed,
                shape: craft_db::RouteShape::None,
            })
            .unwrap();
        }
    }
    let _ = t.commit("routes");
    let rules = rules();
    let snap = w.db.snapshot();
    let bits = determinism_check(|| {
        let ((nets, diags), terms) =
            sc_extract::extract_terms(&snap, &rules, &metal_of, &craft_kernel::Job::new(None))
                .unwrap();
        let mut v: Vec<u64> = Vec::new();
        for (n, t) in &terms {
            v.push(u64::from(n.raw()));
            v.extend(t.fringe.iter().chain(&t.coupling).map(|x| x.to_bits()));
        }

        for (n, rc) in &nets {
            v.push(u64::from(n.raw()));
            for node in &rc.nodes {
                v.push(
                    u64::try_from(node.at.x).unwrap_or(0) ^ u64::try_from(node.at.y).unwrap_or(0),
                );
            }
            v.extend(
                rc.res
                    .iter()
                    .flat_map(|r| [u64::from(r.0), u64::from(r.1), r.2.to_bits()]),
            );
            v.extend(rc.gnd.iter().map(|g| g.to_bits()));
        }
        (
            v,
            diags.iter().map(|d| d.message.clone()).collect::<Vec<_>>(),
        )
    });
    assert!(bits.0.len() > 60 * 5);
    // The m3 wires over the m1 wires have a diagonal term, so the pass is part of what is
    // compared.
    let (_, terms) =
        sc_extract::extract_terms(&snap, &rules, &metal_of, &craft_kernel::Job::new(None)).unwrap();
    let diag: f64 = terms
        .iter()
        .map(|(_, t)| t.fringe[sc_extract::Group::Diag as usize])
        .sum();
    assert!(diag > 1.0, "{diag}");
}

/// A net of an m1 wire, an m2 wire and the via of the library with the index `via`.
fn via_route(w: &mut World, name: &str, via: u32, y: i32) -> NetId {
    let [n] = w.route([name], |t, [n]| {
        t.add_seg(wire(n, M1, pt(0, y), pt(1_000, y), 140)).unwrap();
        t.add_seg(wire(n, M2, pt(1_000, y), pt(1_000, y + 2_000), 140))
            .unwrap();
        t.add_via(Via {
            mask: craft_core::mask::ViaMask::NONE,
            net: n,
            via: ViaRef::Lib(via),
            at: pt(1_000, y),
            orient: Orient::N,
            kind: craft_db::RouteKind::Regular,
            status: craft_db::RouteStatus::Routed,
            shape: craft_db::RouteShape::None,
        })
        .unwrap();
    });
    n
}

#[test]
fn a_via_adds_no_capacitance() {
    let mut w = World::new();
    let plain = via_route(&mut w, "plain", 0, 0);
    // 109.48 um is a multiple of the pixel rows of m1 and m2, so both nets see the same grid.
    let padded = via_route(&mut w, "padded", 1, 109_480);
    let rules = rules();
    let out = run(&w, &rules, &metal_of);
    // `OpenRCX` computes the fringe of a via pad (`getViaCapacitance`) and drops it: the
    // capacitance is stored only for a scaled corner, which no run defines.
    let (a, b) = (rc_of(&out, plain), rc_of(&out, padded));
    assert!(total(a) > 0.1, "{}", total(a));
    assert!(close(total(a), total(b)), "{} {}", total(a), total(b));
    for layer in [M1, M2] {
        let (x, y) = (
            a.gnd[node_at(a, layer, pt(1_000, 0))],
            b.gnd[node_at(b, layer, pt(1_000, 109_480))],
        );
        assert!(close(x, y), "{x} {y}");
    }
}
#[test]
fn a_path_without_extensions_has_the_centre_line_only() {
    let mut w = World::new();
    let [a, b] = w.route(["a", "b"], |t, [a, b]| {
        t.add_seg(wire(a, M1, pt(0, 0), pt(10_000, 0), 140))
            .unwrap();
        // The same path with the extensions of the file given as 0.
        t.add_seg(craft_db::Seg {
            ext_a: Some(0),
            ext_b: Some(0),
            ..wire(b, M1, pt(0, 100_000), pt(10_000, 100_000), 140)
        })
        .unwrap();
    });
    let out = run(&w, &rules(), &metal_of);
    let (ra, rb) = (rc_of(&out, a), rc_of(&out, b));
    assert!(close(ra.res[0].2, 10.14 * R1), "{}", ra.res[0].2);
    assert!(close(rb.res[0].2, 10.0 * R1), "{}", rb.res[0].2);
    assert!(close(total(rb), 10.0 * 2.0 * FAR), "{}", total(rb));
    // Half of the extension on each end node.
    assert!(close(ra.gnd[0], 10.14 * FAR), "{}", ra.gnd[0]);
}

#[test]
fn the_extension_of_a_neighbour_is_part_of_its_box() {
    let mut w = World::new();
    // `a` has no extensions; `b` has the default ones, so its box is 0 to 5.07 um (and
    // -0.07), 0.34 um from `a`.
    let [a, _] = w.route(["a", "b"], |t, [a, b]| {
        t.add_seg(craft_db::Seg {
            ext_a: Some(0),
            ext_b: Some(0),
            ..wire(a, M1, pt(0, 0), pt(10_000, 0), 140)
        })
        .unwrap();
        t.add_seg(wire(b, M1, pt(0, 480), pt(5_000, 480), 140))
            .unwrap();
    });
    let out = run(&w, &rules(), &metal_of);
    // The neighbour covers 0 to 5.07 um of the wire (its box starts left of it).
    let want = 5.07 * (NEAR + FAR) + (10.0 - 5.07) * 2.0 * FAR;
    assert!(
        close(total(rc_of(&out, a)), want),
        "{} {want}",
        total(rc_of(&out, a))
    );
}

#[test]
fn a_narrow_wire_has_the_resistance_of_the_default_width() {
    let mut w = World::new();
    // 0.1 um wide against a default width of 0.14 um: OpenRCX has no width term, and the
    // wire is not scaled up. Its metal is 10.1 um long (extensions of 0.05 um).
    let [a] = w.route(["a"], |t, [a]| {
        t.add_seg(wire(a, M1, pt(0, 0), pt(10_000, 0), 100))
            .unwrap();
    });
    let out = run(&w, &rules(), &metal_of);
    let r = rc_of(&out, a).res[0].2;
    assert!(close(r, 10.1 * R1), "{r}");
}

#[test]
fn without_a_resistance_table_the_library_resistance_is_used_with_a_note() {
    let mut w = World::new();
    let [a] = w.route(["a"], |t, [a]| {
        t.add_seg(wire(a, M1, pt(0, 0), pt(10_000, 0), 140))
            .unwrap();
    });
    // Tables for metal 1 over the substrate only.
    let row = |dist_um, fringe| craft_rcx_rules::Row {
        dist_um,
        coupling: 0.0,
        fringe,
        res: 0.0,
    };
    let rules = craft_rcx_rules::Rules::from_tables(
        3,
        false,
        craft_rcx_rules::SectionCounts::default(),
        vec![craft_rcx_rules::Table {
            metal: 1,
            context: craft_rcx_rules::Context::Over { below: 0 },
            width_um: 0.14,
            rows: vec![row(0.34, 0.1), row(2.0, 0.05)],
        }],
    );
    let out = run(&w, &rules, &metal_of);
    // Library value: 0.125 kOhm/um at the default width.
    let r = rc_of(&out, a).res[0].2;
    assert!(close(r, 10.14 * 0.125), "{r}");
    let notes: Vec<&str> = out
        .1
        .iter()
        .filter(|d| d.code().as_str() == "EXT0116")
        .map(|d| d.message.as_str())
        .collect();
    assert_eq!(notes.len(), 3, "{:?}", out.1);
    assert!(
        notes[0].contains("layer m1") && notes[0].contains("0.14 um"),
        "{}",
        notes[0]
    );
}
