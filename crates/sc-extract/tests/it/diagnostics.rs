use craft_rcx_rules::{Rules, SectionCounts};

use crate::common::*;

fn codes(out: &Out) -> Vec<(&str, &str)> {
    out.1
        .iter()
        .map(|d| (d.code().as_str(), d.message.as_str()))
        // The notes of the rules without tables, tested in `extract.rs`.
        .filter(|c| !["EXT0108", "EXT0111", "EXT0116"].contains(&c.0))
        .collect()
}

#[test]
fn a_layer_without_a_metal_number_is_named_and_folded() {
    let mut w = World::new();
    w.route(["a", "b"], |t, [a, b]| {
        t.add_seg(wire(a, M2, pt(0, 0), pt(0, 5_000), 140)).unwrap();
        t.add_seg(wire(b, M2, pt(9_000, 0), pt(9_000, 5_000), 140))
            .unwrap();
    });
    let out = run(&w, &rules(), &|l| (l.raw() == 0).then_some(1));
    let c = codes(&out);
    assert_eq!(c.len(), 1, "{c:?}");
    assert_eq!(c[0].0, "EXT0101");
    assert!(
        c[0].1.contains("net a and 1 more") && c[0].1.contains("layer m2"),
        "{}",
        c[0].1
    );
    // The resistance is still there.
    assert!((out.0[0].1.res[0].2 - 5.14 * 0.0625).abs() < 1e-12);
    assert_eq!(out.0[0].1.gnd, [0.0, 0.0]);
}

#[test]
fn a_missing_table_is_named_and_gives_no_capacitance() {
    let mut w = World::new();
    let [a] = w.route(["a"], |t, [a]| {
        t.add_seg(wire(a, M1, pt(0, 0), pt(5_000, 0), 140)).unwrap();
    });
    let empty = Rules::from_tables(2, false, SectionCounts::default(), Vec::new());
    let out = run(&w, &empty, &metal_of);
    let c = codes(&out);
    assert_eq!(c.len(), 1, "{c:?}");
    assert_eq!(c[0].0, "EXT0102");
    assert!(
        c[0].1.contains("net a") && c[0].1.contains("metal 1, OVER 0"),
        "{}",
        c[0].1
    );
    assert_eq!(total(rc_of(&out, a)), 0.0);
}

#[test]
fn the_run_says_that_coupling_is_folded() {
    let mut w = World::new();
    w.route(["a"], |t, [a]| {
        t.add_seg(wire(a, M1, pt(0, 0), pt(5_000, 0), 140)).unwrap();
    });
    let out = run(&w, &rules(), &metal_of);
    assert_eq!(out.1.last().unwrap().code().as_str(), "EXT0108");
}

#[test]
fn two_pins_of_one_net_without_a_point_are_both_named() {
    use craft_core::id::PinId;
    use craft_db::MasterRef;
    let mut w = World::new();
    let top = w.top;
    w.route(["n"], |t, [n]| {
        t.add_seg(wire(n, M1, pt(0, 0), pt(3_000, 0), 140)).unwrap();
        let pins: Vec<PinId> = ["u1", "u2"]
            .iter()
            .map(|name| {
                // Not placed: no point.
                let inst = t
                    .add_inst(craft_db::ROOT_SCOPE, name, top, MasterRef::LibCell(LONG))
                    .unwrap();
                t.add_pin(inst, "a").unwrap()
            })
            .collect();
        for p in pins {
            t.connect(p, Some(n)).unwrap();
        }
    });
    let out = run(&w, &rules(), &metal_of);
    let c = codes(&out);
    assert_eq!(c.len(), 1, "{c:?}");
    assert_eq!(c[0].0, "EXT0107");
    assert!(
        c[0].1.contains("u1/a") && c[0].1.contains("u2/a"),
        "{}",
        c[0].1
    );
}

#[test]
fn a_layer_without_a_pitch_gets_no_diagonal_capacitance_and_says_so() {
    let mut w = World::with_m1_pitch(pt(0, 0));
    w.route(["a", "b"], |t, [a, b]| {
        t.add_seg(wire(a, M1, pt(0, 0), pt(5_000, 0), 140)).unwrap();
        t.add_seg(wire(b, M3, pt(0, 340), pt(5_000, 340), 140))
            .unwrap();
    });
    let out = run(&w, &rules(), &metal_of);
    let notes: Vec<_> = out
        .1
        .iter()
        .filter(|d| d.code().as_str() == "EXT0117")
        .collect();
    assert_eq!(notes.len(), 1, "{:?}", out.1);
    assert!(
        notes[0].message.contains("layer m1") && notes[0].message.contains("no pitch"),
        "{}",
        notes[0].message
    );
    // The note is about the diagonal term only: the pitch of m3 is there.
    assert!(!notes[0].message.contains("m3"), "{}", notes[0].message);
    let no_pitch = out
        .1
        .iter()
        .filter(|d| d.code().as_str() == "EXT0115")
        .count();
    assert_eq!(no_pitch, 1, "{:?}", out.1);
}
