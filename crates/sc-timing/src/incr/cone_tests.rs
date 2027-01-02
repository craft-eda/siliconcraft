//! `Timer::evaluate` on the small sky130 design of `incr::tests` (needs `SC_SKY130_HD`).
//!
//! `in0 -> g1 (inv) -> n1`; `n1 -> g2 (buf) -> f1/D`, `n1 -> g3 (inv) -> out0`; `f1/Q -> out1`.

#![allow(
    clippy::many_single_char_names,
    reason = "t is a timer, d a delta, g a graph, v a vertex"
)]

use craft_core::geom::Point;
use craft_core::id::LibCellId;
use craft_db::{Db, MasterRef};
use craft_kernel::Job;

use crate::incr::cone::{ConeStats, Delta, Move};
use crate::incr::edit::tests::{insert_buffer, inst, knobs, net, pin, timer};
use crate::incr::tests::{chain, common};
use crate::{El, Scenario, Timer, TimingKnobs};

const SC: Scenario = Scenario(0);
const NOJOB: fn() -> Job = || Job::new(None);
/// The endpoints of the design.
const ENDS: [&str; 4] = ["f1/D", "out0", "out1", "out2"];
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
pub(super) fn placed_chain() -> Db {
    placed_chain_with(false)
}

/// [`placed_chain`], and with `port` an output port `out2` on the net `n1`, which the cell pins
/// `g2/A` and `g3/A` read: a sink that is a port beside the cell pins.
fn placed_chain_with(port: bool) -> Db {
    use craft_core::geom::{Orient, Rect};
    use craft_db::PlaceStatus;
    let (mut db, _) = chain();
    if port {
        let net = {
            let snap = db.snapshot();
            (0..snap.design.nets.len())
                .map(craft_core::id::NetId::new)
                .find(|&n| snap.design.net_name(n) == "n1")
                .unwrap()
        };
        let mut x = db.begin();
        let top = x.design().top.unwrap();
        let p = x
            .add_port(top, "out2", None, craft_db::PortDir::Output)
            .unwrap();
        x.connect_port(p, Some(net)).unwrap();
        let _ = x.commit("port");
    }
    let ports: Vec<_> = {
        let snap = db.snapshot();
        let d = &snap.design;
        (0..d.ports.len())
            .map(craft_core::id::PortId::new)
            .map(|p| (p, db.name(*d.ports.name.get(p.raw())).to_owned()))
            .collect()
    };
    let mut x = db.begin();
    for (i, n) in ["g1", "g2", "g3", "f1"].iter().enumerate() {
        let inst = {
            let snap = x.design();
            (0..snap.insts.len())
                .map(craft_core::id::InstId::new)
                .find(|&k| snap.inst_name(k) == *n)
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
    let v = &t.sv[0].vals;
    let bits = |a: &[f64]| a.iter().map(|x| x.to_bits()).collect::<Vec<_>>();
    format!(
        "{:?}|{:?}|{:?}|{:?}|{:?}|{:?}|{:?}|{:?}|{:?}|{:?}|{:?}|{:?}|{:?}|{:?}|{:?}|{:?}",
        bits(&v.arrival),
        bits(&v.required),
        bits(&v.slew),
        v.tag_slots,
        v.tag_lo,
        v.tag_hi,
        t.sv[0]
            .arc_delay
            .iter()
            .map(|d| d.map(|x| x.map(|y| y.map(f64::to_bits))))
            .collect::<Vec<_>>(),
        t.sv[0].loads,
        t.graph.models,
        t.info,
        t.wire,
        t.sv[0].init,
        t.sv[0].pending,
        t.incr_stats(),
        t.src
            .as_netlist()
            .map(|n| format!("{:?}", n.design().insts.master.iter().collect::<Vec<_>>())),
        (
            t.sv[0].stale,
            t.sv[0].v_dropped.clone(),
            t.sv[0].notes.len()
        ),
    )
}

/// The setup slack of the endpoints by edge.
fn slacks(t: &mut Timer) -> Vec<[f64; 2]> {
    ENDS.iter()
        .map(|n| {
            let Some(v) = t.vertex(n) else {
                return [f64::INFINITY; 2];
            };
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
    t.sync_db(db, &NOJOB()).unwrap();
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
            ..crate::timer::tests::knobs()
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
                let d = t.evaluate_here(mv, limit, &NOJOB()).unwrap();
                assert!(limit == BIG || d.truncated, "{mv:?} at {limit}");
                assert!(fingerprint(&t) == before, "{wire}: {mv:?} at {limit}");
            }
            // A budget spent in the middle of the cone.
            let e = t.evaluate_here(mv, BIG, &Job::new(Some(2))).unwrap_err();
            assert_eq!(e.code().as_str(), "KRN0002", "{mv:?}");
            assert!(fingerprint(&t) == before, "{wire}: {mv:?} after the budget");
        }
        // Errors leave the state as it was too.
        let bad = resize_move(&db, "g1", "buf_1");
        assert!(t.evaluate_here(&bad, BIG, &NOJOB()).is_err());
        assert_eq!(fingerprint(&t), before);
    }
}

#[test]
fn evaluate_resize_matches_commit_on_small_cone() {
    for wire in ["none", "steiner"] {
        for model in ["correlate", "gain"] {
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
                    delay_calc: model.to_owned(),
                    ..crate::timer::tests::knobs()
                };
                let mut t = timer(&db, &k);
                let before = slacks(&mut t);
                let d = t
                    .evaluate_here(&resize_move(&db, i, to), BIG, &NOJOB())
                    .unwrap();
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

/// A set of resizes is one cone: its answer is that of the commit of all of them in one
/// transaction, bit for bit, also where two of them share a net (`g1` drives `n1`, which `g2`
/// and `g3` read), and the timer is as it was afterwards. The set is no kept move.
#[test]
fn a_set_of_resizes_matches_their_commit_in_one_transaction() {
    let set = [("g1", "inv_2"), ("g2", "buf_2"), ("g3", "inv_4")];
    for wire in ["none", "steiner"] {
        for model in ["correlate", "gain"] {
            let mut db = if wire == "none" {
                chain().0
            } else {
                placed_chain()
            };
            let k = TimingKnobs {
                wire: wire.to_owned(),
                delay_calc: model.to_owned(),
                ..crate::timer::tests::knobs()
            };
            let mut t = timer(&db, &k);
            let before = slacks(&mut t);
            let state = fingerprint(&t);
            let moves: Vec<_> = set
                .iter()
                .map(|&(i, to)| (inst(&db, i), cell(to)))
                .collect();
            let d = t
                .evaluate_resizes_here(&moves, BIG, &NOJOB(), None)
                .unwrap();
            let what = format!("wire {wire}, {model}");
            assert!(!d.truncated, "{what}");
            assert!(fingerprint(&t) == state, "{what}: the set left a trace");
            assert!(t.last_eval.is_empty(), "{what}");
            let got = bits(&t, &d);
            // The set is not the answer of one of its members: the others count.
            for &(i, to) in &set {
                let one = t
                    .evaluate_here(&resize_move(&db, i, to), BIG, &NOJOB())
                    .unwrap();
                assert_ne!(bits(&t, &one), got, "{what}: {i} alone");
            }
            // An empty set, and a set of the cells the design has, change nothing.
            let none = t.evaluate_resizes_here(&[], BIG, &NOJOB(), None).unwrap();
            assert!(none.endpoints.is_empty() && !none.truncated, "{what}");
            for &(i, to) in &set {
                resize(&mut db, i, to);
            }
            let after = commit_and_read(&mut t, &db);
            assert_eq!(got, changes(&before, &after), "{what}");
            assert_eq!(t.incr_stats().rebuilds, 0, "{what}");
        }
    }
}

/// The stop of a cone is asked once for each endpoint whose slack changes, with the slack
/// before and the change of the answer, and a `true` ends the cone: no endpoint after it is
/// asked, the answer is cut, the timer is as it was and nothing is kept.
#[test]
fn the_stop_of_a_cone_sees_each_changed_endpoint_once_and_ends_the_cone() {
    for wire in ["none", "steiner"] {
        let db = if wire == "none" {
            chain().0
        } else {
            placed_chain()
        };
        let k = TimingKnobs {
            wire: wire.to_owned(),
            ..crate::timer::tests::knobs()
        };
        let mut t = timer(&db, &k);
        let state = fingerprint(&t);
        // `g1` drives both branches: its resize changes more than one endpoint.
        let moves = [(inst(&db, "g1"), cell("inv_2"))];
        let whole = t
            .evaluate_resizes_here(&moves, BIG, &NOJOB(), None)
            .unwrap();
        assert!(whole.endpoints.len() > 1, "{wire}: {whole:?}");
        let mut asked: Vec<(crate::VertexId, [f64; 2], [f64; 2])> = Vec::new();
        let mut every = |v, old, delta| {
            asked.push((v, old, delta));
            false
        };
        let again = t
            .evaluate_resizes_here(&moves, BIG, &NOJOB(), Some(&mut every))
            .unwrap();
        assert_eq!(
            again, whole,
            "{wire}: a stop that never stops changes nothing"
        );
        let mut rows: Vec<_> = asked.iter().map(|&(v, _, d)| (v, d)).collect();
        rows.sort_by_key(|r| t.graph.key(r.0.0));
        assert_eq!(rows, whole.endpoints, "{wire}");
        for &(v, old, _) in &asked {
            assert_eq!(t.slack(v, SC, El::Late).unwrap(), Some(old), "{wire}");
        }
        // The first endpoint ends the cone.
        t.last_eval.clear();
        let mut calls = 0;
        let mut first = |_, _, _| {
            calls += 1;
            true
        };
        let cut = t
            .evaluate_resizes_here(&moves, BIG, &NOJOB(), Some(&mut first))
            .unwrap();
        assert_eq!(calls, 1, "{wire}");
        assert!(cut.truncated && cut.endpoints.is_empty(), "{wire}: {cut:?}");
        assert!(t.last_eval.is_empty(), "{wire}: a cut cone is no kept move");
        assert!(
            fingerprint(&t) == state,
            "{wire}: the cut cone left a trace"
        );
    }
}

#[test]
fn evaluate_buffer_matches_commit_without_wires() {
    let (mut db, _) = chain();
    let mut t = timer(&db, &crate::timer::tests::knobs());
    let before = slacks(&mut t);
    let mv = buffer_move(&db, &[("g3", "A")]);
    let d = t.evaluate_here(&mv, BIG, &NOJOB()).unwrap();
    assert!(!d.truncated);
    assert_ne!(d.endpoints.len(), 0);
    let got = bits(&t, &d);
    insert_buffer(&mut db, "b1", &[("g3", "A")]);
    let after = commit_and_read(&mut t, &db);
    assert_eq!(got, changes(&before, &after));
}

/// A level of a cone is computed on the calling thread below the bound of the pool and on the
/// pool from it on: the answer is the same bit for bit, and it is that of the commit. The cones
/// of this design are far below the bound, so with the bound of the code no level goes to the
/// pool.
#[test]
fn a_cone_is_the_same_on_the_pool_and_on_the_calling_thread() {
    use crate::incr::cone::POOL_FROM_TEST;
    use crate::prop::fwd::POOL_CALLS;
    let knobs = TimingKnobs {
        grain: 1,
        ..crate::timer::tests::knobs()
    };
    for (inst, to) in [("g1", "inv_2"), ("g3", "inv_4"), ("g2", "buf_2")] {
        let mut got = Vec::new();
        // The bound of the code, every level on the pool, no level on the pool.
        for from in [None, Some(0), Some(usize::MAX)] {
            let mut db = chain().0;
            let mut t = timer(&db, &knobs);
            let before = slacks(&mut t);
            POOL_FROM_TEST.with(|p| p.set(from));
            POOL_CALLS.with(|c| c.set(0));
            let delta = t.evaluate_here(&resize_move(&db, inst, to), BIG, &NOJOB());
            let on_pool = POOL_CALLS.with(std::cell::Cell::get);
            POOL_FROM_TEST.with(|p| p.set(None));
            let delta = delta.unwrap();
            let what = format!("{inst} to {to}, pool from {from:?}");
            assert!(!delta.endpoints.is_empty(), "{what} changes no endpoint");
            if from == Some(0) {
                assert_ne!(on_pool, 0, "{what}: no level went to the pool");
            } else {
                assert_eq!(on_pool, 0, "{what}: levels on the pool");
            }
            let cone = bits(&t, &delta);
            resize(&mut db, inst, to);
            let after = commit_and_read(&mut t, &db);
            assert_eq!(cone, changes(&before, &after), "{what}");
            got.push(cone);
        }
        assert_eq!(got[0], got[1], "{inst} to {to}");
        assert_eq!(got[0], got[2], "{inst} to {to}");
    }
}

#[test]
fn cone_limit_truncates_and_flags() {
    let (db, _) = chain();
    let mut t = timer(&db, &crate::timer::tests::knobs());
    let mv = resize_move(&db, "g1", "inv_2");
    let full = t.evaluate_here(&mv, BIG, &NOJOB()).unwrap();
    assert!(!full.truncated);
    // The smallest limit that does not cut the cone gives the full answer, and every smaller
    // one is flagged.
    let sizes: Vec<(u32, bool)> = (1..40)
        .map(|l| (l, t.evaluate_here(&mv, l, &NOJOB()).unwrap().truncated))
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
    let whole = t.evaluate_here(&mv, first_whole, &NOJOB()).unwrap();
    assert_eq!(whole, full);
    // The job is charged for the vertices of the cone, before it computes them.
    let n = u64::from(first_whole);
    t.evaluate_here(&mv, BIG, &Job::new(Some(n))).unwrap();
    let e = t
        .evaluate_here(&mv, BIG, &Job::new(Some(n - 1)))
        .unwrap_err();
    assert_eq!(e.code().as_str(), "KRN0002");
    let cancelled = Job::new(None);
    cancelled.cancel();
    let e = t.evaluate_here(&mv, BIG, &cancelled).unwrap_err();
    assert_eq!(e.code().as_str(), "KRN0003");
    // A cone cut before the endpoints reaches none of them.
    let cut = t.evaluate_here(&mv, 1, &NOJOB()).unwrap();
    assert!(cut.truncated && cut.endpoints.is_empty());
    assert_ne!(cut, full);
}

#[test]
fn swap_candidate_is_tim0604() {
    let (db, _) = chain();
    let mut t = timer(&db, &crate::timer::tests::knobs());
    let mv = Move::SwapCandidate {
        region: craft_core::id::DpRegionId::new(0),
        candidate: 3,
    };
    let e = t.evaluate_here(&mv, BIG, &NOJOB()).unwrap_err();
    assert_eq!(e.code().as_str(), "TIM0604");
    assert!(e.message.contains("candidate 3"), "{}", e.message);
}

#[test]
fn moves_that_do_not_apply_are_tim0605_and_tim0606() {
    let (db, _) = chain();
    let mut t = timer(&db, &crate::timer::tests::knobs());
    // An inverter becomes a buffer: another shape.
    let e = t
        .evaluate_here(&resize_move(&db, "g1", "buf_1"), BIG, &NOJOB())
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
    let with = |f: &dyn Fn(&mut Vec<craft_core::id::PinId>, &mut LibCellId)| {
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
        let e = t.evaluate_here(&mv, BIG, &NOJOB()).unwrap_err();
        assert_eq!(e.code().as_str(), "TIM0606", "{what}");
        assert!(e.message.contains(what), "{what}: {}", e.message);
    }
}

/// The sky130 set with the cell `name` stripped of its delay tables (and fits) on every arc:
/// same pins and arcs, no edge with a delay.
fn without_delay_tables(name: &str) -> craft_db::LibSet {
    let mut set = common::sky130().clone();
    let full = format!("sky130_fd_sc_hd__{name}");
    for l in &mut set.libs {
        let lib = std::sync::Arc::make_mut(&mut l.library);
        for m in lib.masters.iter_mut().filter(|m| m.name == full) {
            for a in &mut m.arcs {
                let mut t = (*a.tables).clone();
                t.cell_rise = None;
                t.cell_fall = None;
                a.tables = std::sync::Arc::new(t);
                if let Some(f) = &a.fit {
                    let mut f = (**f).clone();
                    f.rise = None;
                    f.fall = None;
                    a.fit = Some(std::sync::Arc::new(f));
                }
            }
        }
    }
    set
}

#[test]
fn a_resize_that_loses_a_delay_table_is_tim0607() {
    let ((db, _), _) = crate::incr::tests::chain_in(without_delay_tables("dfxtp_2"), false);
    let mut t = timer(&db, &crate::timer::tests::knobs());
    // The control: the same shape with its tables is a move that applies.
    t.evaluate_here(&resize_move(&db, "f1", "dfxtp_4"), BIG, &NOJOB())
        .unwrap();
    let before = fingerprint(&t);
    let e = t
        .evaluate_here(&resize_move(&db, "f1", "dfxtp_2"), BIG, &NOJOB())
        .unwrap_err();
    assert_eq!(e.code().as_str(), "TIM0607");
    assert!(
        e.message == "the move gives vertex `f1/Q` other tags than it has",
        "{}",
        e.message
    );
    // The failed evaluation leaves no trace.
    assert_eq!(fingerprint(&t), before);
}

#[test]
fn cone_stats_count_disagreement() {
    // A whole cone agrees with its commit.
    let (mut db, _) = chain();
    let mut t = timer(&db, &crate::timer::tests::knobs());
    assert_eq!(t.cone_stats(), ConeStats::default());
    let mv = resize_move(&db, "g1", "inv_2");
    let _ = t.evaluate_here(&mv, BIG, &NOJOB()).unwrap();
    // Evaluating alone counts nothing.
    assert_eq!(t.cone_stats(), ConeStats::default());
    resize(&mut db, "g1", "inv_2");
    t.sync_db(&db, &NOJOB()).unwrap();
    t.update(&NOJOB()).unwrap();
    assert_eq!(
        t.cone_stats(),
        ConeStats {
            evaluated: 1,
            disagreed: 0,
            truncated: 0,
            clock_held: 0
        }
    );
    // The statistic survives the next sync, and an evaluated move that is not the one
    // committed counts nothing.
    let (mut db, _) = chain();
    let mut t = timer(&db, &crate::timer::tests::knobs());
    let _ = t
        .evaluate_here(&resize_move(&db, "g3", "inv_4"), BIG, &NOJOB())
        .unwrap();
    resize(&mut db, "g1", "inv_2");
    t.sync_db(&db, &NOJOB()).unwrap();
    t.update(&NOJOB()).unwrap();
    assert_eq!(t.cone_stats(), ConeStats::default());
    // A buffer move is compared with its commit as well.
    let (mut db, _) = chain();
    let mut t = timer(&db, &crate::timer::tests::knobs());
    let _ = t
        .evaluate_here(&buffer_move(&db, &[("g3", "A")]), BIG, &NOJOB())
        .unwrap();
    insert_buffer(&mut db, "b1", &[("g3", "A")]);
    t.sync_db(&db, &NOJOB()).unwrap();
    t.update(&NOJOB()).unwrap();
    assert_eq!(
        t.cone_stats(),
        ConeStats {
            evaluated: 1,
            disagreed: 0,
            truncated: 0,
            clock_held: 0
        }
    );
    // Two evaluated moves committed together have no single prediction: nothing is counted.
    let (mut db, _) = chain();
    let mut t = timer(&db, &crate::timer::tests::knobs());
    for (i, to) in [("g1", "inv_2"), ("g3", "inv_4")] {
        let _ = t
            .evaluate_here(&resize_move(&db, i, to), BIG, &NOJOB())
            .unwrap();
    }
    let (g1, g3) = (inst(&db, "g1"), inst(&db, "g3"));
    let mut x = db.begin();
    x.set_master(g1, MasterRef::LibCell(cell("inv_2"))).unwrap();
    x.set_master(g3, MasterRef::LibCell(cell("inv_4"))).unwrap();
    let _ = x.commit("both");
    t.sync_db(&db, &NOJOB()).unwrap();
    t.update(&NOJOB()).unwrap();
    assert_eq!(t.cone_stats(), ConeStats::default());
}

/// The statistic survives a rebuild of the timer.
#[test]
fn cone_stats_survive_a_rebuild() {
    let (mut db, _) = chain();
    let mut t = timer(&db, &crate::timer::tests::knobs());
    let _ = t
        .evaluate_here(&resize_move(&db, "g1", "inv_2"), BIG, &NOJOB())
        .unwrap();
    resize(&mut db, "g1", "inv_2");
    synced(&mut t, &db);
    assert_eq!(t.cone_stats(), stats(1, 0));
    // A new constraint builds the timer again.
    let mut x = db.begin();
    x.add_constraints(
        "e.sdc",
        "default",
        common::sdc(
            "set_units -time ps -capacitance fF\nset_load 12 [get_ports out1]\n",
            "e.sdc",
        ),
    )
    .unwrap();
    let _ = x.commit("load");
    synced(&mut t, &db);
    assert_eq!(t.incr_stats().rebuilds, 1);
    assert_eq!(t.cone_stats(), stats(1, 0));
}

#[test]
fn wns_and_tns_are_the_change_over_the_endpoints_of_the_cone() {
    // Slow clock period 2000: shorten it so that some endpoints fail.
    let (mut db, _) = chain();
    let mut x = db.begin();
    x.add_constraints(
        "tight.sdc", "default",
        common::sdc(
            "set_units -time ps -capacitance fF\nset_output_delay 1900 -clock clk [get_ports out0]\n",
            "tight.sdc",
        ),
    )
    .unwrap();
    let _ = x.commit("tight");
    let mut t = timer(&db, &crate::timer::tests::knobs());
    let (w0, n0) = t.wns_tns(SC, El::Late).unwrap();
    assert!(n0 < 0.0, "the design has no violation: {n0}");
    let d = t
        .evaluate_here(&resize_move(&db, "g3", "inv_4"), BIG, &NOJOB())
        .unwrap();
    resize(&mut db, "g3", "inv_4");
    t.sync_db(&db, &NOJOB()).unwrap();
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
    let mut t = timer(&db, &crate::timer::tests::knobs());
    resize(&mut db, "g1", "inv_2");
    t.sync_db(&db, &NOJOB()).unwrap();
    // Not updated yet: the evaluation of a second move starts from the values of the new epoch.
    let mut f = timer(&db, &crate::timer::tests::knobs());
    let mv = resize_move(&db, "g3", "inv_4");
    let a = t.evaluate_here(&mv, BIG, &NOJOB()).unwrap();
    let b = f.evaluate_here(&mv, BIG, &NOJOB()).unwrap();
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
    t.sync_db(&db, &NOJOB()).unwrap();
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
                .find(|&l| !t.evaluate_here(&mv, l, &NOJOB()).unwrap().truncated)
                .unwrap()
        };
        assert_eq!(size(&mut t), size(&mut f), "{i}");
    }
    for (i, to) in [("g1", "inv_2"), ("g3", "inv_4")] {
        let before = slacks(&mut t);
        let d = t
            .evaluate_here(&resize_move(&db, i, to), BIG, &NOJOB())
            .unwrap();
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
    for model in ["correlate", "gain"] {
        for sinks in [&[("g3", "A")][..], &[("g3", "A"), ("g2", "A")][..]] {
            let mut db = placed_chain();
            let k = TimingKnobs {
                wire: "steiner".to_owned(),
                delay_calc: model.to_owned(),
                ..crate::timer::tests::knobs()
            };
            let mut t = timer(&db, &k);
            let before = slacks(&mut t);
            let d = t
                .evaluate_here(&buffer_move(&db, sinks), BIG, &NOJOB())
                .unwrap();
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
        "default",
        common::sdc(
            "set_units -time ps -capacitance fF\n\
             set_multicycle_path 3 -setup -through [get_pins g3/A]\n",
            "mcp.sdc",
        ),
    )
    .unwrap();
    let _ = x.commit("mcp");
    let mut t = timer(&db, &crate::timer::tests::knobs());
    let before = slacks(&mut t);
    let d = t
        .evaluate_here(&buffer_move(&db, &[("g3", "A")]), BIG, &NOJOB())
        .unwrap();
    assert!(!d.truncated && !d.endpoints.is_empty());
    let got = bits(&t, &d);
    insert_buffer(&mut db, "b1", &[("g3", "A")]);
    let after = commit_and_read(&mut t, &db);
    // The commit builds the timer again (the through pin sits on a net the edit changes).
    assert_eq!(got, changes(&before, &after));
}

fn synced(t: &mut Timer, db: &Db) {
    t.sync_db(db, &NOJOB()).unwrap();
    t.update(&NOJOB()).unwrap();
}

fn stats(evaluated: u64, disagreed: u64) -> ConeStats {
    ConeStats {
        evaluated,
        disagreed,
        truncated: 0,
        clock_held: 0,
    }
}

/// A move evaluated twice is compared by its last evaluation: the first one was cut short,
/// the second is whole, and the second is the one that counts.
#[test]
fn cone_stats_use_the_last_evaluation_of_a_move() {
    let (mut db, _) = chain();
    let mut t = timer(&db, &crate::timer::tests::knobs());
    let mv = resize_move(&db, "g1", "inv_2");
    let _ = t.evaluate_here(&mv, 1, &NOJOB()).unwrap();
    let whole = t.evaluate_here(&mv, BIG, &NOJOB()).unwrap();
    assert!(!whole.truncated);
    resize(&mut db, "g1", "inv_2");
    synced(&mut t, &db);
    assert_eq!(t.cone_stats(), stats(1, 0));
}

/// A move the design already holds (a resize to the cell the instance has) is not recorded,
/// so it cannot pair with the commit of another move.
#[test]
fn cone_stats_ignore_a_move_the_design_already_holds() {
    let (mut db, _) = chain();
    let mut t = timer(&db, &crate::timer::tests::knobs());
    let noop = t
        .evaluate_here(&resize_move(&db, "g1", "inv_1"), BIG, &NOJOB())
        .unwrap();
    assert!(noop.endpoints.is_empty() && !noop.truncated);
    let _ = t
        .evaluate_here(&resize_move(&db, "g3", "inv_4"), BIG, &NOJOB())
        .unwrap();
    resize(&mut db, "g3", "inv_4");
    synced(&mut t, &db);
    assert_eq!(t.cone_stats(), stats(1, 0));
}

/// The statistic compares the endpoints the cone reached, not every endpoint, and charges the
/// job for each of them, one that does not change included: `out1` is not in the cone of the
/// resize of `g1`, and is added to the reached endpoints with no change.
#[test]
fn cone_stats_cost_the_endpoints_of_the_cone() {
    let work = |evaluate: bool| {
        let (mut db, _) = chain();
        let mut t = timer(&db, &crate::timer::tests::knobs());
        let mv = resize_move(&db, "g1", "inv_2");
        let reached = if evaluate {
            let d = t.evaluate_here(&mv, BIG, &NOJOB()).unwrap();
            let v = t.vertex("out1").unwrap();
            let old = t.slack(v, SC, El::Late).unwrap().unwrap();
            let base = t.src.as_netlist().unwrap().pin_base();
            let pin = t.graph.vertex_src[v.0 as usize].0 - base;
            let e = t.last_eval.values_mut().next().unwrap();
            assert_eq!(e.reached.len(), d.endpoints.len());
            e.reached.push(crate::incr::cone::Reach {
                pin,
                port: true,
                old,
                pred: [0, 0],
            });
            e.reached.len() as u64
        } else {
            0
        };
        resize(&mut db, "g1", "inv_2");
        t.sync_db(&db, &NOJOB()).unwrap();
        let job = Job::new(None);
        t.update(&job).unwrap();
        (job.progress().done, reached, t.cone_stats().evaluated)
    };
    let (with, reached, counted) = work(true);
    let (without, _, none) = work(false);
    assert_eq!((counted, none), (1, 0));
    assert_eq!(reached, 3);
    assert_eq!(with - without, reached);
    // A budget that covers the update but not the comparison fails and keeps the comparison.
    let (mut db, _) = chain();
    let mut t = timer(&db, &crate::timer::tests::knobs());
    let _ = t
        .evaluate_here(&resize_move(&db, "g1", "inv_2"), BIG, &NOJOB())
        .unwrap();
    resize(&mut db, "g1", "inv_2");
    t.sync_db(&db, &NOJOB()).unwrap();
    let e = t.update(&Job::new(Some(without))).unwrap_err();
    assert_eq!(e.code().as_str(), "KRN0002");
    assert_eq!(t.cone_stats(), ConeStats::default());
    t.update(&NOJOB()).unwrap();
    assert_eq!(t.cone_stats(), stats(1, 0));
}

/// A sample is counted only when the commit changes the objects of the evaluated move and
/// nothing else.
#[test]
fn cone_stats_skip_a_commit_that_touches_other_objects() {
    let (mut db, _) = chain();
    let mut t = timer(&db, &crate::timer::tests::knobs());
    let _ = t
        .evaluate_here(&resize_move(&db, "g1", "inv_2"), BIG, &NOJOB())
        .unwrap();
    let (g1, g3) = (inst(&db, "g1"), inst(&db, "g3"));
    let mut x = db.begin();
    x.set_master(g1, MasterRef::LibCell(cell("inv_2"))).unwrap();
    x.place(
        g3,
        Point { x: 460, y: 0 },
        craft_core::geom::Orient::N,
        craft_db::PlaceStatus::Placed,
    )
    .unwrap();
    let _ = x.commit("resize and move");
    synced(&mut t, &db);
    assert_eq!(t.cone_stats(), ConeStats::default());
    // The same for a buffer committed together with another change.
    let (mut db, _) = chain();
    let mut t = timer(&db, &crate::timer::tests::knobs());
    let _ = t
        .evaluate_here(&buffer_move(&db, &[("g3", "A")]), BIG, &NOJOB())
        .unwrap();
    insert_buffer(&mut db, "b1", &[("g3", "A")]);
    let g1 = inst(&db, "g1");
    let mut x = db.begin();
    x.set_master(g1, MasterRef::LibCell(cell("inv_2"))).unwrap();
    let _ = x.commit("other");
    synced(&mut t, &db);
    assert_eq!(t.cone_stats(), ConeStats::default());
}

/// A comparison pending from one sync is dropped by the next sync, which commits something
/// else: the update after both does not count it.
#[test]
fn a_second_sync_drops_the_pending_comparison() {
    let (mut db, _) = chain();
    let mut t = timer(&db, &crate::timer::tests::knobs());
    let _ = t
        .evaluate_here(&resize_move(&db, "g1", "inv_2"), BIG, &NOJOB())
        .unwrap();
    resize(&mut db, "g1", "inv_2");
    t.sync_db(&db, &NOJOB()).unwrap();
    resize(&mut db, "g3", "inv_4");
    t.sync_db(&db, &NOJOB()).unwrap();
    t.update(&NOJOB()).unwrap();
    assert_eq!(t.cone_stats(), ConeStats::default());
}

/// A comparison that disagrees counts: the predicted change of a reached endpoint is
/// changed by one bit.
#[test]
fn cone_stats_count_a_disagreeing_endpoint() {
    let (mut db, _) = chain();
    let mut t = timer(&db, &crate::timer::tests::knobs());
    let _ = t
        .evaluate_here(&resize_move(&db, "g1", "inv_2"), BIG, &NOJOB())
        .unwrap();
    t.last_eval.values_mut().next().unwrap().reached[0].pred[0] ^= 1;
    resize(&mut db, "g1", "inv_2");
    synced(&mut t, &db);
    assert_eq!(t.cone_stats(), stats(1, 1));
}

/// A panic in the middle of a cone leaves the timer as it was: the values written, the
/// patched tables and the master the source reads are put back.
#[test]
fn a_panic_in_a_cone_restores_the_timer() {
    for wire in ["none", "steiner"] {
        let db = if wire == "none" {
            chain().0
        } else {
            placed_chain()
        };
        let k = TimingKnobs {
            wire: wire.to_owned(),
            ..crate::timer::tests::knobs()
        };
        let mut t = timer(&db, &k);
        let before = fingerprint(&t);
        for mv in [
            resize_move(&db, "g1", "inv_2"),
            buffer_move(&db, &[("g3", "A")]),
        ] {
            for level in [0, 1, 2] {
                super::cone::PANIC_AT_LEVEL.with(|p| p.set(Some(level)));
                let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    t.evaluate_here(&mv, BIG, &NOJOB())
                }));
                super::cone::PANIC_AT_LEVEL.with(|p| p.set(None));
                assert!(r.is_err(), "{wire} {mv:?} level {level}: no panic");
                assert!(
                    fingerprint(&t) == before,
                    "{wire} {mv:?} level {level}: the timer changed"
                );
            }
            // And it still answers.
            let d = t.evaluate_here(&mv, BIG, &NOJOB()).unwrap();
            assert_ne!(d.endpoints.len(), 0);
        }
    }
}

/// A net with a retained output port beside cell pins, under Steiner wires: the answer equals
/// the commit bit for bit. The buffer input is placed among the sinks as in the committed
/// graph (after the cell pins, before the ports); no case found makes that order change a
/// bit, so this test pins the equality, not the order.
#[test]
fn evaluate_buffer_matches_commit_with_a_retained_port() {
    for model in ["correlate", "gain"] {
        let mut db = placed_chain_with(true);
        let k = TimingKnobs {
            wire: "steiner".to_owned(),
            delay_calc: model.to_owned(),
            ..crate::timer::tests::knobs()
        };
        let mut t = timer(&db, &k);
        let before = slacks(&mut t);
        let d = t
            .evaluate_here(&buffer_move(&db, &[("g3", "A")]), BIG, &NOJOB())
            .unwrap();
        assert!(!d.truncated && !d.endpoints.is_empty());
        let got = bits(&t, &d);
        insert_buffer(&mut db, "b1", &[("g3", "A")]);
        let after = commit_and_read(&mut t, &db);
        assert_eq!(got, changes(&before, &after), "{model}");
    }
}

/// Many evaluations between syncs keep one answer per move, not one per evaluation.
#[test]
fn last_evaluations_are_kept_once_per_move() {
    let (db, _) = chain();
    let mut t = timer(&db, &crate::timer::tests::knobs());
    let g1 = resize_move(&db, "g1", "inv_2");
    for limit in 1..200 {
        let _ = t.evaluate_here(&g1, limit, &NOJOB()).unwrap();
    }
    assert_eq!(t.last_eval.len(), 1);
    let _ = t
        .evaluate_here(&resize_move(&db, "g3", "inv_4"), BIG, &NOJOB())
        .unwrap();
    let _ = t
        .evaluate_here(&buffer_move(&db, &[("g3", "A")]), BIG, &NOJOB())
        .unwrap();
    assert_eq!(t.last_eval.len(), 3);
    // The kept answer of the first is the last one asked for.
    let _ = t.evaluate_here(&g1, 1, &NOJOB()).unwrap();
    let cut = t.last_eval.get(&(0, g1.clone())).unwrap();
    assert!(cut.truncated && cut.reached.is_empty());
    let whole = t.evaluate_here(&g1, BIG, &NOJOB()).unwrap();
    assert!(!whole.truncated);
    let kept = t.last_eval.get(&(0, g1.clone())).unwrap();
    assert!(!kept.truncated && kept.reached.len() == 2);
}

/// A buffer evaluated at one place and committed at another is not the evaluated move.
#[test]
fn cone_stats_need_the_place_of_the_buffer() {
    let (mut db, _) = chain();
    let mut t = timer(&db, &crate::timer::tests::knobs());
    let Move::Buffer {
        net, cell, sinks, ..
    } = buffer_move(&db, &[("g3", "A")])
    else {
        unreachable!()
    };
    let at = |x| Move::Buffer {
        net,
        cell,
        sinks: sinks.clone(),
        at: Point { x, y: 0 },
    };
    // Evaluated at P = 5000, committed at Q = 920 (where `insert_buffer` places it).
    let _ = t.evaluate_here(&at(5000), BIG, &NOJOB()).unwrap();
    insert_buffer(&mut db, "b1", &[("g3", "A")]);
    synced(&mut t, &db);
    assert_eq!(t.cone_stats(), ConeStats::default());
    // Evaluated at Q it is the move.
    let (mut db, _) = chain();
    let mut t = timer(&db, &crate::timer::tests::knobs());
    let _ = t.evaluate_here(&at(5000), BIG, &NOJOB()).unwrap();
    let _ = t.evaluate_here(&at(920), BIG, &NOJOB()).unwrap();
    insert_buffer(&mut db, "b1", &[("g3", "A")]);
    synced(&mut t, &db);
    assert_eq!(t.cone_stats(), stats(1, 0));
}

/// A sample whose cone was cut is counted apart.
#[test]
fn cone_stats_count_the_truncated_samples() {
    let (mut db, _) = chain();
    let mut t = timer(&db, &crate::timer::tests::knobs());
    let d = t
        .evaluate_here(&resize_move(&db, "g1", "inv_2"), 1, &NOJOB())
        .unwrap();
    assert!(d.truncated);
    resize(&mut db, "g1", "inv_2");
    synced(&mut t, &db);
    assert_eq!(
        t.cone_stats(),
        ConeStats {
            evaluated: 1,
            disagreed: 0,
            truncated: 1,
            clock_held: 0
        }
    );
}
