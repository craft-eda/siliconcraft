//! `timing.check_full` on a small sky130 design (needs `SC_SKY130_HD`).

#![allow(
    clippy::many_single_char_names,
    reason = "t is a timer, a an arc, e an error, m a message"
)]

#[path = "../../tests/it/common/mod.rs"]
pub(crate) mod common;

use craft_core::geom::{Orient, Point};
use craft_core::id::InstId;
use craft_db::{Db, MasterRef, PlaceStatus, PortDir};
use craft_kernel::Job;

use crate::codes::{CACHE_MISMATCH, INCR_MISMATCH};
use crate::{Timer, TimingKnobs, WireKnobs};

const SDC: &str = "set_units -time ps -capacitance fF\n\
                   create_clock -name clk -period 2000 -waveform {0 1000} [get_ports clk]\n\
                   set_input_delay 100 -clock clk [get_ports in0]\n\
                   set_input_transition 30 [get_ports in0]\n\
                   set_output_delay 150 -clock clk [get_ports out*]\n\
                   set_load 10 [get_ports out*]\n";

/// The edits of a run that hit the log of the queries of the resolution, patched or built again.
pub(crate) fn hits(s: &super::IncrStats) -> u64 {
    s.rebuilds_resolution + s.resolution_patched
}

/// `in0 -> g1 (inv) -> n1`; `n1 -> g2 (buf) -> f1/D`, `n1 -> g3 (inv) -> out0`;
/// `f1/Q -> out1`. Returns the database and the flop.
pub(crate) fn chain() -> (Db, InstId) {
    chain_with(false).0
}

/// [`chain`], and with `floating` an inverter `g4` whose input is on net `n_float`, which
/// has no driver. Returns `g4` as well.
pub(crate) fn chain_with(floating: bool) -> ((Db, InstId), Option<InstId>) {
    chain_in(common::sky130().clone(), floating)
}

/// [`chain_with`] on the library set `libs`, which must have the sky130 cells it names.
pub(crate) fn chain_in(libs: craft_db::LibSet, floating: bool) -> ((Db, InstId), Option<InstId>) {
    let cell = |n: &str| MasterRef::LibCell(libs.cell(n).unwrap());
    let (inv, buf, dff) = (
        cell("sky130_fd_sc_hd__inv_1"),
        cell("sky130_fd_sc_hd__buf_1"),
        cell("sky130_fd_sc_hd__dfxtp_1"),
    );
    let mut db = Db::new();
    let mut t = db.begin();
    t.set_libs(libs).unwrap();
    let top = t.add_module("top");
    t.set_top(Some(top)).unwrap();
    let net = |t: &mut craft_db::Txn<'_>, n: &str| t.add_net(craft_db::ROOT_SCOPE, n, top).unwrap();
    let nets: Vec<_> = ["n_clk", "n_in0", "n1", "n2", "n3", "n4"]
        .iter()
        .map(|n| net(&mut t, n))
        .collect();
    for (name, dir, n) in [
        ("clk", PortDir::Input, 0),
        ("in0", PortDir::Input, 1),
        ("out0", PortDir::Output, 4),
        ("out1", PortDir::Output, 5),
    ] {
        let p = t.add_port(top, name, None, dir).unwrap();
        t.connect_port(p, Some(nets[n])).unwrap();
    }
    let mut flop = None;
    for (name, master, pins) in [
        ("g1", inv, &[("A", 1), ("Y", 2)][..]),
        ("g2", buf, &[("A", 2), ("X", 3)][..]),
        ("g3", inv, &[("A", 2), ("Y", 4)][..]),
        ("f1", dff, &[("CLK", 0), ("D", 3), ("Q", 5)][..]),
    ] {
        let i = t.add_inst(craft_db::ROOT_SCOPE, name, top, master).unwrap();
        for &(p, n) in pins {
            let pin = t.add_pin(i, p).unwrap();
            t.connect(pin, Some(nets[n])).unwrap();
        }
        t.place(i, Point { x: 0, y: 0 }, Orient::N, PlaceStatus::Placed)
            .unwrap();
        flop = Some(i);
    }
    let mut g4 = None;
    if floating {
        let i = t.add_inst(craft_db::ROOT_SCOPE, "g4", top, inv).unwrap();
        for (p, n) in [("A", "n_float"), ("Y", "n5")] {
            let n = t.add_net(craft_db::ROOT_SCOPE, n, top).unwrap();
            let pin = t.add_pin(i, p).unwrap();
            t.connect(pin, Some(n)).unwrap();
        }
        t.place(i, Point { x: 0, y: 0 }, Orient::N, PlaceStatus::Placed)
            .unwrap();
        g4 = Some(i);
    }
    t.add_constraints("t.sdc", "default", common::sdc(SDC, "t.sdc"))
        .unwrap();
    let _ = t.commit("chain");
    ((db, flop.unwrap()), g4)
}

/// A timer with `timing.check_full` on, up to date.
fn checked(db: &Db) -> Timer {
    let k = TimingKnobs {
        check_full: true,
        ..crate::timer::tests::knobs()
    };
    let (mut t, _) =
        Timer::from_db_committed(db, &k, &WireKnobs::default(), &Job::new(None)).unwrap();
    t.update(&Job::new(None)).unwrap();
    t
}

/// The arc from pin `from` to pin `to`.
fn arc(t: &Timer, from: &str, to: &str) -> usize {
    let (u, v) = (t.vertex(from).unwrap().0, t.vertex(to).unwrap().0);
    let g = t.graph();
    (0..g.arcs.len())
        .find(|&a| g.arcs.from[a] == u && g.arcs.to[a] == v)
        .unwrap()
}

/// Moves `inst` in one commit: a local edit.
fn nudge(db: &mut Db, inst: InstId) {
    let mut x = db.begin();
    x.place(inst, Point { x: 460, y: 0 }, Orient::N, PlaceStatus::Placed)
        .unwrap();
    let _ = x.commit("move");
}

#[test]
fn check_full_passes_a_correct_update() {
    let (mut db, flop) = chain();
    let mut t = checked(&db);
    nudge(&mut db, flop);
    t.sync_db(&db, &Job::new(None)).unwrap();
    assert_eq!(t.incr_stats().rebuilds, 0);
}

#[test]
fn check_full_reports_tim0601_on_injected_error() {
    let (mut db, flop) = chain();
    let mut t = checked(&db);
    // A stale delay of the net arc `g1/Y -> g2/A` that the backward propagation then reads.
    let a = arc(&t, "g1/Y", "g2/A");
    t.corrupt_arc_delay(a, true);
    nudge(&mut db, flop);
    let e = t.sync_db(&db, &Job::new(None)).unwrap_err();
    assert_eq!(*e.code(), INCR_MISMATCH);
    let m = &e.message;
    assert!(
        m.starts_with("the required time of vertex `in0` for tag "),
        "{m}"
    );
    assert!(
        m.contains(" incrementally and ") && m.ends_with(" in a full recompute"),
        "{m}"
    );
    // The stale delay moves every required time before it; the first in vertex order is that
    // of the input port, by the 1 ps the delay was off.
    let nums: Vec<f64> = m.split(' ').filter_map(|w| w.parse::<f64>().ok()).collect();
    assert_eq!(nums.len(), 3, "{m}");
    assert!((nums[2] - nums[1] - 1.0).abs() < 1e-9, "{m}");
    // Until the next sync a reader returns the error; that sync builds again.
    let v = t.vertex("in0").unwrap();
    let again = t.arrival(v, crate::Scenario(0)).unwrap_err();
    assert_eq!(*again.code(), INCR_MISMATCH);
    nudge(&mut db, flop);
    t.sync_db(&db, &Job::new(None)).unwrap();
    assert_eq!(t.incr_stats().rebuilds, 1);
}

#[test]
fn check_full_reports_tim0602_on_a_stale_cache_entry() {
    let (mut db, flop) = chain();
    let mut t = checked(&db);
    // A stale delay that nothing reads: every value agrees, the cache does not.
    let a = arc(&t, "g1/Y", "g3/A");
    t.corrupt_arc_delay(a, false);
    nudge(&mut db, flop);
    let e = t.sync_db(&db, &Job::new(None)).unwrap_err();
    assert_eq!(*e.code(), CACHE_MISMATCH);
    let m = &e.message;
    assert!(
        m.starts_with(&format!("the delay of arc {a} from `g1/Y` to `g3/A` is ")),
        "{m}"
    );
    assert!(m.ends_with(" when computed from scratch"), "{m}");
}

/// A resize of the only sink of a net without a driver changes the load of that net: the
/// net has no arc, so it is found from the pins of the instance.
#[test]
fn a_resize_on_a_floating_net_computes_its_load_again() {
    let ((mut db, _), g4) = chain_with(true);
    let g4 = g4.unwrap();
    let mut t = checked(&db);
    let libs = common::sky130();
    let mut x = db.begin();
    x.set_master(
        g4,
        MasterRef::LibCell(libs.cell("sky130_fd_sc_hd__inv_2").unwrap()),
    )
    .unwrap();
    let _ = x.commit("resize");
    t.sync_db(&db, &Job::new(None)).unwrap();
    assert_eq!(t.incr_stats().rebuilds, 0);
}

/// A full update that a spent budget stops leaves the timer stale, so the next read computes
/// everything again and equals a fresh timer. Here the full update is the fallback of a
/// change of the tags of a vertex.
#[test]
fn a_full_update_stopped_by_the_budget_leaves_the_timer_stale() {
    let (mut db, _) = chain();
    let k = crate::timer::tests::knobs();
    let (mut t, _) =
        Timer::from_db_committed(&db, &k, &WireKnobs::default(), &Job::new(None)).unwrap();
    t.update(&Job::new(None)).unwrap();
    let design = db.snapshot().design;
    let g1 = (0..design.insts.len())
        .position(|i| design.inst_name(i) == "g1")
        .unwrap();
    nudge(&mut db, InstId::new(u32::try_from(g1).unwrap()));
    t.sync_db(&db, &Job::new(None)).unwrap();
    // `in0` drives the net of `g1/A`, so it is computed first, at level 0, and finds other
    // tags than its slots hold.
    let in0 = t.vertex("in0").unwrap();
    t.corrupt_tag_slot(in0);
    let e = t.update(&Job::new(Some(2))).unwrap_err();
    assert_eq!(e.code().as_str(), "KRN0002");
    assert_eq!(t.incr_stats().tag_changes, 1);
    let sc = crate::Scenario(0);
    let (mut f, _) =
        Timer::from_db_committed(&db, &k, &WireKnobs::default(), &Job::new(None)).unwrap();
    let bits = |a: crate::timer::PerTag| -> Vec<u64> {
        a.iter()
            .flat_map(|(id, x)| {
                std::iter::once(u64::from(id.0)).chain(x.iter().flatten().map(|y| y.to_bits()))
            })
            .collect()
    };
    for v in 0..t.graph().vertices() {
        let v = crate::VertexId(u32::try_from(v).unwrap());
        assert_eq!(
            bits(t.arrival(v, sc).unwrap()),
            bits(f.arrival(v, sc).unwrap())
        );
        assert_eq!(
            bits(t.required(v, sc).unwrap()),
            bits(f.required(v, sc).unwrap())
        );
    }
}
