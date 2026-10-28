//! `Timer::evaluate` on the small sky130 design of `incr::tests` (needs `SC_SKY130_HD`).
//!
//! `in0 -> g1 (inv) -> n1`; `n1 -> g2 (buf) -> f1/D`, `n1 -> g3 (inv) -> out0`; `f1/Q -> out1`.

#![allow(
    clippy::many_single_char_names,
    reason = "t is a timer, d a delta, g a graph, v a vertex"
)]

use sc_core::geom::Point;
use sc_core::id::LibCellId;
use sc_db::{Db, MasterRef};
use sc_kernel::Job;

use crate::incr::cone::{ConeStats, Delta, Move};
use crate::incr::edit::tests::{insert_buffer, inst, knobs, net, pin, timer};
use crate::incr::tests::{chain, common};
use crate::{El, Scenario, Timer, TimingKnobs};

const SC: Scenario = Scenario(0);
const NOJOB: fn() -> Job = || Job::new(None);
/// The endpoints of the design.
const ENDS: [&str; 3] = ["f1/D", "out0", "out1"];
const BIG: u32 = 100_000;

fn cell(name: &str) -> LibCellId {
    common::sky130()
        .cell(&format!("sky130_fd_sc_hd__{name}"))
        .unwrap()
}

fn resize_move(db: &Db, i: &str, to: &str) -> Move {
    Move::Resize {
        inst: inst(db, i),
        to: cell(to),
    }
}

fn buffer_move(db: &Db, sinks: &[(&str, &str)]) -> Move {
    let pins: Vec<_> = sinks.iter().map(|&(i, p)| pin(db, i, p)).collect();
    Move::Buffer {
        net: net(db, pins[0]),
        cell: cell("buf_1"),
        sinks: pins,
        at: Point { x: 920, y: 0 },
    }
}

/// `chain()` with its instances spread out and its ports placed, so that `timing.wire = steiner`
/// has a tree for every net.
fn placed_chain() -> Db {
    use sc_core::geom::{Orient, Rect};
    use sc_db::PlaceStatus;
    let (mut db, _) = chain();
    let ports: Vec<_> = {
        let snap = db.snapshot();
        let d = &snap.design;
        (0..d.ports.len())
            .map(sc_core::id::PortId::new)
            .map(|p| (p, db.name(*d.ports.name.get(p.raw())).to_owned()))
            .collect()
    };
    let mut x = db.begin();
    for (i, n) in ["g1", "g2", "g3", "f1"].iter().enumerate() {
        let inst = {
            let snap = x.design();
            (0..snap.insts.len())
                .map(sc_core::id::InstId::new)
                .find(|&k| x.name(*snap.insts.name.get(k.raw())) == *n)
                .unwrap()
        };
        let at = Point {
            x: 20_000 * i32::try_from(i + 1).unwrap(),
            y: 5_000 * i32::try_from(i % 2).unwrap(),
        };
        x.place(inst, at, Orient::N, PlaceStatus::Placed).unwrap();
    }
    for (k, (p, _)) in ports.iter().enumerate() {
        let pin = x.add_io_pin(*p).unwrap();
        x.set_io_pin_shape(
            pin,
            None,
            Rect::new(Point { x: 0, y: 0 }, Point { x: 10, y: 10 }),
        )
        .unwrap();
        let at = Point {
            x: if k < 2 { 0 } else { 120_000 },
            y: 3_000 * i32::try_from(k).unwrap(),
        };
        x.place_io_pin(pin, at, Orient::N, PlaceStatus::Placed)
            .unwrap();
    }
    let _ = x.commit("place");
    db
}

/// Commits the resize of instance `i` to `to`.
fn resize(db: &mut Db, i: &str, to: &str) {
    let inst = inst(db, i);
    let mut x = db.begin();
    x.set_master(inst, MasterRef::LibCell(cell(to))).unwrap();
    let _ = x.commit("resize");
}

/// Every value, table and cache the evaluation could touch, as text that is equal when the
/// bits are (floats print exactly).
fn fingerprint(t: &Timer) -> String {
    let v = &t.vals;
    let bits = |a: &[f64]| a.iter().map(|x| x.to_bits()).collect::<Vec<_>>();
    format!(
        "{:?}|{:?}|{:?}|{:?}|{:?}|{:?}|{:?}|{:?}|{:?}|{:?}|{:?}|{:?}|{:?}|{:?}|{:?}",
        bits(&v.arrival),
        bits(&v.required),
        bits(&v.slew),
        v.tag_slots,
        v.tag_lo,
        v.tag_hi,
        t.arc_delay
            .iter()
            .map(|d| d.map(|x| x.map(|y| y.map(f64::to_bits))))
            .collect::<Vec<_>>(),
        t.loads,
        t.graph.models,
        t.info,
        t.wire,
        t.init,
        t.pending,
        t.incr_stats(),
        (
            t.stale,
            t.v_clamped.clone(),
            t.v_dropped.clone(),
            t.notes.len()
        ),
    )
}

/// The setup slack of the endpoints by edge.
fn slacks(t: &mut Timer) -> Vec<[f64; 2]> {
    ENDS.iter()
        .map(|n| {
            let v = t.vertex(n).unwrap();
            t.slack(v, SC, El::Late)
                .unwrap()
                .unwrap_or([f64::INFINITY; 2])
        })
        .collect()
}

/// The change from `before` to `after` of the endpoints that moved, as `Delta` lists it, by
/// name: a commit may renumber the graph.
fn changes(before: &[[f64; 2]], after: &[[f64; 2]]) -> Vec<(String, [u64; 2])> {
    let mut out = Vec::new();
    for (i, n) in ENDS.iter().enumerate() {
        let d: [f64; 2] = std::array::from_fn(|k| {
            if before[i][k].is_finite() || after[i][k].is_finite() {
                (after[i][k] - before[i][k]) + 0.0
            } else {
                0.0
            }
        });
        if d.iter().any(|x| x.to_bits() != 0) {
            out.push(((*n).to_owned(), d.map(f64::to_bits)));
        }
    }
    out.sort();
    out
}

/// The endpoints of `d` by name, sorted.
fn bits(t: &Timer, d: &Delta) -> Vec<(String, [u64; 2])> {
    let mut v: Vec<_> = d
        .endpoints
        .iter()
        .map(|&(v, x)| (t.name(v), x.map(f64::to_bits)))
        .collect();
    v.sort();
    v
}

fn commit_and_read(t: &mut Timer, db: &Db) -> Vec<[f64; 2]> {
    t.sync(db, &NOJOB()).unwrap();
    t.update(&NOJOB()).unwrap();
    slacks(t)
}

#[test]
fn evaluate_does_not_change_state() {
    for wire in ["none", "steiner"] {
        let db = if wire == "none" {
            chain().0
        } else {
            placed_chain()
        };
        let k = TimingKnobs {
            wire: wire.to_owned(),
            ..TimingKnobs::default()
        };
        let mut t = timer(&db, &k);
        let before = fingerprint(&t);
        let moves = [
            resize_move(&db, "g1", "inv_2"),
            resize_move(&db, "f1", "dfxtp_2"),
            resize_move(&db, "g3", "inv_4"),
            buffer_move(&db, &[("g3", "A")]),
            buffer_move(&db, &[("g3", "A"), ("g2", "A")]),
        ];
        for mv in &moves {
            for limit in [BIG, 2, 1] {
                let d = t.evaluate(mv, limit, &NOJOB()).unwrap();
                assert!(limit == BIG || d.truncated, "{mv:?} at {limit}");
                assert!(fingerprint(&t) == before, "{wire}: {mv:?} at {limit}");
            }
            // A budget spent in the middle of the cone.
            let e = t.evaluate(mv, BIG, &Job::new(Some(2))).unwrap_err();
            assert_eq!(e.code().as_str(), "KRN0002", "{mv:?}");
            assert!(fingerprint(&t) == before, "{wire}: {mv:?} after the budget");
        }
        // Errors leave the state as it was too.
        let bad = resize_move(&db, "g1", "buf_1");
        assert!(t.evaluate(&bad, BIG, &NOJOB()).is_err());
        assert_eq!(fingerprint(&t), before);
    }
}

#[test]
fn evaluate_resize_matches_commit_on_small_cone() {
    for wire in ["none", "steiner"] {
        for model in ["ceff", "lumped"] {
            for (i, to) in [
                ("g1", "inv_2"),
                ("g3", "inv_4"),
                ("g2", "buf_2"),
                ("f1", "dfxtp_2"),
            ] {
                let mut db = if wire == "none" {
                    chain().0
                } else {
                    placed_chain()
                };
                let k = TimingKnobs {
                    wire: wire.to_owned(),
                    net_model: model.to_owned(),
                    ..TimingKnobs::default()
                };
                let mut t = timer(&db, &k);
                let before = slacks(&mut t);
                let d = t.evaluate(&resize_move(&db, i, to), BIG, &NOJOB()).unwrap();
                let what = format!("{i} to {to}, wire {wire}, {model}");
                assert!(!d.truncated, "{what}");
                assert!(!d.endpoints.is_empty(), "{what} changes no endpoint");
                let got = bits(&t, &d);
                resize(&mut db, i, to);
                let after = commit_and_read(&mut t, &db);
                assert_eq!(got, changes(&before, &after), "{what}");
                assert_eq!(t.incr_stats().rebuilds, 0, "{what}");
            }
        }
    }
}

#[test]
fn evaluate_buffer_matches_commit_without_wires() {
    let (mut db, _) = chain();
    let mut t = timer(&db, &TimingKnobs::default());
    let before = slacks(&mut t);
    let mv = buffer_move(&db, &[("g3", "A")]);
    let d = t.evaluate(&mv, BIG, &NOJOB()).unwrap();
    assert!(!d.truncated);
    assert_ne!(d.endpoints.len(), 0);
    let got = bits(&t, &d);
    insert_buffer(&mut db, "b1", &[("g3", "A")]);
    let after = commit_and_read(&mut t, &db);
    assert_eq!(got, changes(&before, &after));
}

#[test]
fn cone_limit_truncates_and_flags() {
    let (db, _) = chain();
    let mut t = timer(&db, &TimingKnobs::default());
    let mv = resize_move(&db, "g1", "inv_2");
    let full = t.evaluate(&mv, BIG, &NOJOB()).unwrap();
    assert!(!full.truncated);
    // The smallest limit that does not cut the cone gives the full answer, and every smaller
    // one is flagged.
    let sizes: Vec<(u32, bool)> = (1..40)
        .map(|l| (l, t.evaluate(&mv, l, &NOJOB()).unwrap().truncated))
        .collect();
    let first_whole = sizes
        .iter()
        .find(|s| !s.1)
        .expect("a limit covers the cone")
        .0;
    assert!(first_whole > 1, "{sizes:?}");
    assert!(
        sizes.iter().all(|&(l, cut)| cut == (l < first_whole)),
        "{sizes:?}"
    );
    let whole = t.evaluate(&mv, first_whole, &NOJOB()).unwrap();
    assert_eq!(whole, full);
    // The job is charged for the vertices of the cone, before it computes them.
    let n = u64::from(first_whole);
    t.evaluate(&mv, BIG, &Job::new(Some(n))).unwrap();
    let e = t.evaluate(&mv, BIG, &Job::new(Some(n - 1))).unwrap_err();
    assert_eq!(e.code().as_str(), "KRN0002");
    let cancelled = Job::new(None);
    cancelled.cancel();
    let e = t.evaluate(&mv, BIG, &cancelled).unwrap_err();
    assert_eq!(e.code().as_str(), "KRN0003");
    // A cone cut before the endpoints reaches none of them.
    let cut = t.evaluate(&mv, 1, &NOJOB()).unwrap();
    assert!(cut.truncated && cut.endpoints.is_empty());
    assert_ne!(cut, full);
}

#[test]
fn swap_candidate_is_tim0604() {
    let (db, _) = chain();
    let mut t = timer(&db, &TimingKnobs::default());
    let mv = Move::SwapCandidate {
        region: sc_core::id::DpRegionId::new(0),
        candidate: 3,
    };
    let e = t.evaluate(&mv, BIG, &NOJOB()).unwrap_err();
    assert_eq!(e.code().as_str(), "TIM0604");
    assert!(e.message.contains("candidate 3"), "{}", e.message);
}

#[test]
fn moves_that_do_not_apply_are_tim0605_and_tim0606() {
    let (db, _) = chain();
    let mut t = timer(&db, &TimingKnobs::default());
    // An inverter becomes a buffer: another shape.
    let e = t
        .evaluate(&resize_move(&db, "g1", "buf_1"), BIG, &NOJOB())
        .unwrap_err();
    assert_eq!(e.code().as_str(), "TIM0605");
    assert!(e.message.contains("g1"), "{}", e.message);
    // Sinks that are not on the net, no sinks, a cell that is no buffer, a net with no driver
    // sink: the buffer does not apply.
    let bad_sink = Move::Buffer {
        net: net(&db, pin(&db, "g3", "A")),
        cell: cell("buf_1"),
        sinks: vec![pin(&db, "f1", "D")],
        at: Point { x: 0, y: 0 },
    };
    let with = |f: &dyn Fn(&mut Vec<sc_core::id::PinId>, &mut LibCellId)| {
        let Move::Buffer {
            net,
            mut cell,
            mut sinks,
            at,
        } = buffer_move(&db, &[("g3", "A")])
        else {
            unreachable!()
        };
        f(&mut sinks, &mut cell);
        Move::Buffer {
            net,
            cell,
            sinks,
            at,
        }
    };
    let none = with(&|s, _| s.clear());
    let inverter = with(&|_, c| *c = cell("inv_1"));
    let flop = with(&|_, c| *c = cell("dfxtp_1"));
    for (mv, what) in [
        (bad_sink, "f1/D"),
        (none, "no sink"),
        (inverter, "inv_1"),
        (flop, "dfxtp_1"),
    ] {
        let e = t.evaluate(&mv, BIG, &NOJOB()).unwrap_err();
        assert_eq!(e.code().as_str(), "TIM0606", "{what}");
        assert!(e.message.contains(what), "{what}: {}", e.message);
    }
}

#[test]
fn cone_stats_count_disagreement() {
    // A whole cone agrees with its commit.
    let (mut db, _) = chain();
    let mut t = timer(&db, &TimingKnobs::default());
    assert_eq!(t.cone_stats(), ConeStats::default());
    let mv = resize_move(&db, "g1", "inv_2");
    let _ = t.evaluate(&mv, BIG, &NOJOB()).unwrap();
    // Evaluating alone counts nothing.
    assert_eq!(t.cone_stats(), ConeStats::default());
    resize(&mut db, "g1", "inv_2");
    t.sync(&db, &NOJOB()).unwrap();
    t.update(&NOJOB()).unwrap();
    assert_eq!(
        t.cone_stats(),
        ConeStats {
            evaluated: 1,
            disagreed: 0
        }
    );
    // A cone cut at one vertex misses the endpoints the commit changes.
    let (mut db, _) = chain();
    let mut t = timer(&db, &TimingKnobs::default());
    let _ = t
        .evaluate(&resize_move(&db, "g1", "inv_2"), 1, &NOJOB())
        .unwrap();
    resize(&mut db, "g1", "inv_2");
    t.sync(&db, &NOJOB()).unwrap();
    t.update(&NOJOB()).unwrap();
    assert_eq!(
        t.cone_stats(),
        ConeStats {
            evaluated: 1,
            disagreed: 1
        }
    );
    // The statistic survives the next sync, and an evaluated move that is not the one
    // committed counts nothing.
    let (mut db, _) = chain();
    let mut t = timer(&db, &TimingKnobs::default());
    let _ = t
        .evaluate(&resize_move(&db, "g3", "inv_4"), BIG, &NOJOB())
        .unwrap();
    resize(&mut db, "g1", "inv_2");
    t.sync(&db, &NOJOB()).unwrap();
    t.update(&NOJOB()).unwrap();
    assert_eq!(t.cone_stats(), ConeStats::default());
    // A buffer move is compared with its commit as well.
    let (mut db, _) = chain();
    let mut t = timer(&db, &TimingKnobs::default());
    let _ = t
        .evaluate(&buffer_move(&db, &[("g3", "A")]), BIG, &NOJOB())
        .unwrap();
    insert_buffer(&mut db, "b1", &[("g3", "A")]);
    t.sync(&db, &NOJOB()).unwrap();
    t.update(&NOJOB()).unwrap();
    assert_eq!(
        t.cone_stats(),
        ConeStats {
            evaluated: 1,
            disagreed: 0
        }
    );
    // Two evaluated moves committed together have no single prediction: nothing is counted.
    let (mut db, _) = chain();
    let mut t = timer(&db, &TimingKnobs::default());
    for (i, to) in [("g1", "inv_2"), ("g3", "inv_4")] {
        let _ = t.evaluate(&resize_move(&db, i, to), BIG, &NOJOB()).unwrap();
    }
    let (g1, g3) = (inst(&db, "g1"), inst(&db, "g3"));
    let mut x = db.begin();
    x.set_master(g1, MasterRef::LibCell(cell("inv_2"))).unwrap();
    x.set_master(g3, MasterRef::LibCell(cell("inv_4"))).unwrap();
    let _ = x.commit("both");
    t.sync(&db, &NOJOB()).unwrap();
    t.update(&NOJOB()).unwrap();
    assert_eq!(t.cone_stats(), ConeStats::default());
}

/// A resize that a rebuild follows still counts: the statistic survives it.
#[test]
fn cone_stats_survive_a_rebuild() {
    let (mut db, _) = chain();
    let mut t = timer(&db, &TimingKnobs::default());
    let _ = t
        .evaluate(&resize_move(&db, "g1", "inv_2"), BIG, &NOJOB())
        .unwrap();
    // The commit that carries the resize also adds a constraint, which builds the timer again.
    let g1 = inst(&db, "g1");
    let mut x = db.begin();
    x.set_master(g1, MasterRef::LibCell(cell("inv_2"))).unwrap();
    x.add_constraints(
        "e.sdc",
        common::sdc(
            "set_units -time ps -capacitance fF\nset_load 12 [get_ports out1]\n",
            "e.sdc",
        ),
    )
    .unwrap();
    let _ = x.commit("resize and load");
    t.sync(&db, &NOJOB()).unwrap();
    assert_eq!(t.incr_stats().rebuilds, 1);
    t.update(&NOJOB()).unwrap();
    // The prediction is of the design before the new load, so it need not agree; it is counted.
    assert_eq!(t.cone_stats().evaluated, 1);
}

#[test]
fn wns_and_tns_are_the_change_over_the_endpoints_of_the_cone() {
    // Slow clock period 2000: shorten it so that some endpoints fail.
    let (mut db, _) = chain();
    let mut x = db.begin();
    x.add_constraints(
        "tight.sdc",
        common::sdc(
            "set_units -time ps -capacitance fF\nset_output_delay 1900 -clock clk [get_ports out0]\n",
            "tight.sdc",
        ),
    )
    .unwrap();
    let _ = x.commit("tight");
    let mut t = timer(&db, &TimingKnobs::default());
    let (w0, n0) = t.wns_tns(SC, El::Late).unwrap();
    assert!(n0 < 0.0, "the design has no violation: {n0}");
    let d = t
        .evaluate(&resize_move(&db, "g3", "inv_4"), BIG, &NOJOB())
        .unwrap();
    resize(&mut db, "g3", "inv_4");
    t.sync(&db, &NOJOB()).unwrap();
    let (w1, n1) = t.wns_tns(SC, El::Late).unwrap();
    // Every violating endpoint is in the cone of this resize, so the changes are the design's.
    let tol = 1e-9;
    assert!(
        (d.wns - (w1.unwrap() - w0.unwrap())).abs() < tol,
        "{} {w0:?} {w1:?}",
        d.wns
    );
    assert!((d.tns - (n1 - n0)).abs() < tol, "{} {n0} {n1}", d.tns);
    assert!(d.tns != 0.0);
}

#[test]
fn evaluating_after_a_sync_brings_the_timer_up_to_date_first() {
    let (mut db, _) = chain();
    let mut t = timer(&db, &TimingKnobs::default());
    resize(&mut db, "g1", "inv_2");
    t.sync(&db, &NOJOB()).unwrap();
    // Not updated yet: the evaluation of a second move starts from the values of the new epoch.
    let mut f = timer(&db, &TimingKnobs::default());
    let mv = resize_move(&db, "g3", "inv_4");
    let a = t.evaluate(&mv, BIG, &NOJOB()).unwrap();
    let b = f.evaluate(&mv, BIG, &NOJOB()).unwrap();
    assert_eq!(a, b);
}

/// After a topology edit the vertices of the graph are not in the order of their levels (the
/// new pins took spare slots or went to the overflow lists), and the cone of a move still
/// runs level by level: it equals the committed move.
#[test]
fn evaluate_after_a_topology_edit_orders_by_level() {
    let (mut db, _) = chain();
    // No bound of the overflow, so the edit is patched in place.
    let mut t = timer(&db, &knobs(0.125, 1.0));
    insert_buffer(&mut db, "b1", &[("g3", "A")]);
    insert_buffer(&mut db, "b2", &[("g2", "A")]);
    t.sync(&db, &NOJOB()).unwrap();
    assert!(t.incr_stats().topology >= 1);
    assert!(
        t.graph().overflow_len() > 0,
        "the edit left the vertices in order"
    );
    // The cone is the same set of vertices, each computed once, in the patched graph and in
    // a graph built fresh from the same design: a cone in vertex order would compute a vertex
    // again when the vertex before it changes.
    let mut f = timer(&db, &knobs(0.125, 1.0));
    for (i, to) in [("g1", "inv_2"), ("g3", "inv_4"), ("g2", "buf_2")] {
        let mv = resize_move(&db, i, to);
        let size = |t: &mut Timer| {
            (1..100)
                .find(|&l| !t.evaluate(&mv, l, &NOJOB()).unwrap().truncated)
                .unwrap()
        };
        assert_eq!(size(&mut t), size(&mut f), "{i}");
    }
    for (i, to) in [("g1", "inv_2"), ("g3", "inv_4")] {
        let before = slacks(&mut t);
        let d = t.evaluate(&resize_move(&db, i, to), BIG, &NOJOB()).unwrap();
        assert!(!d.truncated && !d.endpoints.is_empty());
        let got = bits(&t, &d);
        resize(&mut db, i, to);
        let after = commit_and_read(&mut t, &db);
        assert_eq!(got, changes(&before, &after), "{i}");
        assert_eq!(t.incr_stats().rebuilds, 0);
    }
}

/// With Steiner wires the buffer is placed through its pins' places in the cell, so the nets
/// in front of it and behind it are those of the committed buffer, and the answer equals the
/// commit bit for bit here (a tie between equal trees could differ with the pin IDs).
#[test]
fn evaluate_buffer_matches_commit_with_wires() {
    for model in ["ceff", "lumped"] {
        for sinks in [&[("g3", "A")][..], &[("g3", "A"), ("g2", "A")][..]] {
            let mut db = placed_chain();
            let k = TimingKnobs {
                wire: "steiner".to_owned(),
                net_model: model.to_owned(),
                ..TimingKnobs::default()
            };
            let mut t = timer(&db, &k);
            let before = slacks(&mut t);
            let d = t.evaluate(&buffer_move(&db, sinks), BIG, &NOJOB()).unwrap();
            assert!(!d.truncated && !d.endpoints.is_empty());
            let got = bits(&t, &d);
            insert_buffer(&mut db, "b1", sinks);
            let after = commit_and_read(&mut t, &db);
            assert_eq!(got, changes(&before, &after), "{model} {sinks:?}");
        }
    }
}

/// A sink that moves behind a buffer is a `-through` pin of an exception: its tags move on
/// to the exception state there, and the cone of the buffer does the same, as the update of
/// the committed buffer. The multicycle through `g3/A` moves the slack of `out0` by a period.
#[test]
fn evaluate_buffer_moves_the_exception_states_of_a_moved_sink() {
    let (mut db, _) = chain();
    let mut x = db.begin();
    x.add_constraints(
        "mcp.sdc",
        common::sdc(
            "set_units -time ps -capacitance fF\n\
             set_multicycle_path 3 -setup -through [get_pins g3/A]\n",
            "mcp.sdc",
        ),
    )
    .unwrap();
    let _ = x.commit("mcp");
    let mut t = timer(&db, &TimingKnobs::default());
    let before = slacks(&mut t);
    let d = t
        .evaluate(&buffer_move(&db, &[("g3", "A")]), BIG, &NOJOB())
        .unwrap();
    assert!(!d.truncated && !d.endpoints.is_empty());
    let got = bits(&t, &d);
    insert_buffer(&mut db, "b1", &[("g3", "A")]);
    let after = commit_and_read(&mut t, &db);
    // The commit builds the timer again (the through pin sits on a net the edit changes).
    assert_eq!(got, changes(&before, &after));
}
