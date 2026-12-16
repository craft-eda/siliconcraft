//! The stage tree of a root with its driver cell swapped, as `rebuffer` times it when it chooses
//! the driver with the tree, against the timer: the required time of the tree with the new cell
//! equals that of the same tree after the resize is made (up to the stage in front, which the
//! sizing charges apart), and the change agrees with the arrivals of the two timers.
#![allow(
    clippy::unwrap_used,
    clippy::cast_possible_truncation,
    reason = "test code"
)]

use std::path::Path;

use sc_buffer::tree::{BufStage, Load, RootStage, StageTree, TreeSink, evaluate};
use sc_core::id::{InstId, LibCellId, PinId};
use sc_db::{Db, DesignPlacement, MasterRef, Snapshot};
use sc_kernel::Job;
use sc_libbuild::netlist_text::NetlistText;
use sc_timing::stage::StageWire;
use sc_timing::{El, Estimator, Scenario, Timer, TimingKnobs, VertexId, WireKnobs};

const CASE: &str = "a_tree_that_is_already_good_is_kept.sn";
/// A driver with a cell in front of it and a second load on the net between them.
const FRONT_CASE: &str = "a_resize_that_slows_a_load_in_front_is_refused.sn";

/// The pass case `case` without its comment lines, as a netlist text.
fn load(case: &str) -> NetlistText {
    let root = std::env::var("CARGO_MANIFEST_DIR").unwrap();
    let path = Path::new(&root).join("tests/passes/rebuffer").join(case);
    let dir = path.parent().unwrap().to_owned();
    let sn = std::fs::read_to_string(&path).unwrap();
    let text: String = sn
        .lines()
        .filter(|l| !l.starts_with("# "))
        .collect::<Vec<_>>()
        .join("\n")
        + "\n";
    NetlistText::read(&text, case, &dir).unwrap()
}

fn inst_named(snap: &Snapshot, name: &str) -> InstId {
    (0..snap.design.insts.len())
        .map(InstId::new)
        .find(|&i| {
            snap.design.insts.is_alive(i)
                && snap
                    .design
                    .names
                    .get(snap.design.insts.name.get(i.raw()).raw())
                    .as_ref()
                    == name
        })
        .unwrap()
}

fn pin_named(snap: &Snapshot, inst: &str, pin: &str) -> PinId {
    let i = inst_named(snap, inst);
    snap.design
        .pins_of(i)
        .into_iter()
        .find(|&p| {
            snap.design
                .names
                .get(snap.design.pins.port.get(p.raw()).raw())
                .as_ref()
                == pin
        })
        .unwrap()
}

fn timer(db: &Db, para: &mut Estimator, wk: &WireKnobs) -> Timer {
    let snap = db.snapshot();
    let at = DesignPlacement::of(db.id(), &snap);
    let tk = TimingKnobs::default().for_drc(true);
    let (mut tm, _) = Timer::from_db(db, &at, para, &tk, wk, &Job::new(None)).unwrap();
    tm.update(&Job::new(None)).unwrap();
    tm
}

/// The tree of the case: the driver `d` into the buffer `b1`, which drives every flop, with the
/// root stage driven by `cell` at the output pin named `Y`.
fn tree(tm: &Timer, snap: &Snapshot, at: &DesignPlacement, cell: LibCellId) -> StageTree {
    let leaf = |p: PinId| tm.leaf_pin(Scenario(0), p, at).unwrap();
    let libs = snap.design.libs.as_deref().unwrap();
    let out = leaf(pin_named(snap, "d", "Y"));
    let b_in = leaf(pin_named(snap, "b1", "A"));
    let b_out = leaf(pin_named(snap, "b1", "X"));
    // The output pin of the swapped cell, by name.
    let y = libs
        .master(cell)
        .pins
        .iter()
        .position(|p| p.name == "Y")
        .unwrap() as u16;
    let flops: Vec<TreeSink> = (0..16)
        .map(|k| {
            let l = leaf(pin_named(snap, &format!("f{k}"), "D"));
            TreeSink {
                at: l.at.unwrap(),
                cap_ff: l.cap_ff,
                load: Load::Leaf { q_ps: 0.0 },
            }
        })
        .collect();
    StageTree {
        root: RootStage {
            cell,
            out_pin: y,
            driver: out.vertex,
            port: None,
            at: out.at.unwrap(),
            sinks: vec![TreeSink {
                at: b_in.at.unwrap(),
                cap_ff: b_in.cap_ff,
                load: Load::Buf(0),
            }],
        },
        bufs: vec![BufStage {
            cell: b_in.cell,
            out_at: b_out.at.unwrap(),
            sites: 1,
            sinks: flops,
        }],
    }
}

/// The required time of the tree with driver cell `cell` on the timer `tm`.
fn q_of(tm: &mut Timer, snap: &Snapshot, at: &DesignPlacement, cell: LibCellId) -> f64 {
    let t = tree(tm, snap, at, cell);
    q_tree(tm, &t)
}

fn q_tree(tm: &mut Timer, t: &StageTree) -> f64 {
    let g = tm.drc_ready(Scenario(0)).unwrap();
    let ready = g.ready();
    let inputs = ready.driver_inputs();
    let model = ready
        .timer()
        .placed_stage(Scenario(0), StageWire::of(!ready.has_wire_model()), &inputs)
        .unwrap();
    evaluate(&model, t).unwrap().q_root
}

#[test]
fn a_tree_timed_with_a_swapped_driver_cell_agrees_with_the_timer_after_the_resize() {
    let mut nt = load(CASE);
    let mut wk = WireKnobs::default();
    if let Some((r, c)) = nt.wire_rc() {
        wk.signal_r_kohm_per_um = r;
        wk.signal_c_ff_per_um = c;
    }
    let db = nt.db_mut();
    let snap = db.snapshot();
    let at = DesignPlacement::of(db.id(), &snap);
    let libs = snap.design.libs.as_deref().unwrap().clone();
    let inv_1 = libs.cell("sky130_fd_sc_hd__inv_1").unwrap();
    let d = inst_named(&snap, "d");
    let mut para = Estimator::new();
    let mut tm = timer(db, &mut para, &wk);
    tm.forward_ready(&Job::new(None)).unwrap();
    for to_name in ["inv_2", "inv_4"] {
        let to = libs.cell(&format!("sky130_fd_sc_hd__{to_name}")).unwrap();
        // Before: the tree with the driver as it is and with the other cell swapped in.
        let q_now = q_of(&mut tm, &snap, &at, inv_1);
        // The output pin of the other cell, at the place of the driver, as `rebuffer` puts it.
        let place = sc_db::PlacementView::inst_place(&at, d).unwrap();
        let y = libs
            .master(to)
            .pins
            .iter()
            .position(|p| p.name == "Y")
            .unwrap();
        let out_at = sc_timing::stage::pin_at(libs.master(to), y, place.at, place.orient).unwrap();
        let q_swapped = {
            let mut t = tree(&tm, &snap, &at, to);
            t.root.at = out_at;
            q_tree(&mut tm, &t)
        };
        // After: the resize made, the timer synced, the same tree with the cell it has.
        let mut db2 = db.fork();
        let mut txn = db2.begin();
        txn.set_master(d, MasterRef::LibCell(to)).unwrap();
        let _ = txn.commit("resize");
        let snap2 = db2.snapshot();
        let at2 = DesignPlacement::of(db2.id(), &snap2);
        let mut para2 = Estimator::new();
        let mut tm2 = timer(&db2, &mut para2, &wk);
        tm2.forward_ready(&Job::new(None)).unwrap();
        let q_after = q_of(&mut tm2, &snap2, &at2, to);
        // The tree of the stage model before the resize is the tree after it, up to the stage in
        // front: the wire from the port to the input pin reads the capacitance of the pin, so
        // the slew at the pin moves with the new cell. That is the effect `rebuffer` charges to
        // the stage in front (`Front`), and the tree does not have it; it is a few percent
        // of the change of the delay.
        let change = (q_swapped - q_now).abs();
        assert!(
            (q_swapped - q_after).abs() < 0.15 * change,
            "{to_name}: swapped {q_swapped}, after {q_after}"
        );
        // The timers see the same change at the arrival at the data pin of a flop, less the slew
        // in front, which the larger pin also slows (under a ps here). The setup time of the
        // flop reads the slew at its pin, which the tree leaves out, so the arrival is compared,
        // not the slack.
        let arr = |t: &mut Timer, snap: &Snapshot, i: &str, p: &str| {
            let v = t.pin_vertex(pin_named(snap, i, p)).unwrap();
            t.arrival(v, Scenario(0))
                .unwrap()
                .iter()
                .flat_map(|(_, a)| a[1])
                .fold(f64::NEG_INFINITY, f64::max)
        };
        let at_d = |t: &mut Timer, s: &Snapshot| arr(t, s, "f3", "D");
        // The input pin of the driver is later by the larger pin capacitance on its wire: the
        // stage in front, which the sizing charges as `r_prev` times the change (`Front`).
        let front = arr(&mut tm2, &snap2, "d", "A") - arr(&mut tm, &snap, "d", "A");
        assert!(
            front > 0.0,
            "{to_name}: the larger pin slows the wire in front"
        );
        let moved = at_d(&mut tm2, &snap2) - at_d(&mut tm, &snap) - front;
        assert!(
            ((q_swapped - q_now) + moved).abs() < 0.15 * change,
            "{to_name}: model {} ps, timer {} ps",
            q_swapped - q_now,
            -moved
        );
        assert!(change > 1.0, "{to_name} changes the delay");
    }
}

/// The slack of the output of the cell in front of a resized driver, read after the partial
/// update the level loop makes, against a timer built after the resize. The load of the net in
/// front changed, so the stage of its driver is an edit: without it among the starts of the
/// update, the slack read there is that of the old pin capacitance.
#[test]
fn the_stage_in_front_of_a_resized_driver_is_updated_with_it() {
    let mut nt = load(FRONT_CASE);
    let mut wk = WireKnobs::default();
    if let Some((r, c)) = nt.wire_rc() {
        wk.signal_r_kohm_per_um = r;
        wk.signal_c_ff_per_um = c;
    }
    let db = nt.db_mut();
    let snap = db.snapshot();
    let libs = snap.design.libs.as_deref().unwrap().clone();
    let big = libs.cell("sky130_fd_sc_hd__inv_4").unwrap();
    let d = inst_named(&snap, "d");
    let job = Job::new(None);
    let slack_of = |t: &mut Timer, snap: &Snapshot, i: &str, p: &str| {
        let v = t.pin_vertex(pin_named(snap, i, p)).unwrap();
        let s = t.slack_stored(v, Scenario(0), El::Late).unwrap().unwrap();
        s[0].min(s[1])
    };
    // The reference: a timer built on the design after the resize.
    let mut db2 = db.fork();
    let mut txn = db2.begin();
    txn.set_master(d, MasterRef::LibCell(big)).unwrap();
    let _ = txn.commit("resize");
    let snap2 = db2.snapshot();
    let mut para2 = Estimator::new();
    let mut fresh = timer(&db2, &mut para2, &wk);
    let want = slack_of(&mut fresh, &snap2, "u0", "Y");
    // The partial update after the same resize on a timer that was up to date before it.
    let run = |with_front: bool| {
        let mut db3 = db.fork();
        let mut para = Estimator::new();
        let mut tm = timer(&db3, &mut para, &wk);
        let before = slack_of(&mut tm, &snap, "u0", "Y");
        let mut txn = db3.begin();
        txn.set_master(d, MasterRef::LibCell(big)).unwrap();
        let _ = txn.commit("resize");
        let snap3 = db3.snapshot();
        let at = DesignPlacement::of(db3.id(), &snap3);
        tm.sync(&db3, &at, &mut para, &job).unwrap();
        let v = |t: &Timer, i: &str, p: &str| t.pin_vertex(pin_named(&snap3, i, p)).unwrap();
        let mut starts: Vec<VertexId> = vec![v(&tm, "d", "Y")];
        let mut stops: Vec<VertexId> = (0..16).map(|k| v(&tm, &format!("f{k}"), "D")).collect();
        if with_front {
            starts.push(v(&tm, "u0", "Y"));
            stops.push(v(&tm, "d", "A"));
            stops.push(v(&tm, "g", "A"));
        }
        tm.bring_partial(&starts, &stops, 3, 0, &sc_timing::Timing::meter(&job))
            .unwrap();
        (before, slack_of(&mut tm, &snap3, "u0", "Y"))
    };
    let (before, with_front) = run(true);
    let (_, without) = run(false);
    assert!(
        (before - want).abs() > 1.0,
        "the resize changes the slack in front: {before} to {want}"
    );
    assert!(
        (with_front - want).abs() < 0.01,
        "partial {with_front}, rebuild {want}"
    );
    assert!(
        (without - want).abs() > 1.0,
        "without the front among the starts the slack there stays stale: {without}, rebuild {want}"
    );
}
