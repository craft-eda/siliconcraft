//! The local rule for constants of a topology edit (needs `SC_SKY130_HD`): an edit that
//! touches no constant net, no pin with a case value and no net whose pins carry one patches
//! the graph and keeps the propagated constants; one that does builds the timer again
//! (`rebuilds_constants`). Every sync runs with `timing.check_full`, which compares the
//! constants, the case values, the disabled arcs and the levels with a fresh build.

#![allow(
    clippy::many_single_char_names,
    reason = "t is a timer, x a transaction, n a net"
)]

use craft_core::geom::{Orient, Point};
use craft_core::id::NetId;
use craft_db::{Db, MasterRef, PlaceStatus, PortDir};
use craft_kernel::Job;

use super::IncrStats;
use super::edit::tests::{assert_fresh, insert_buffer, knobs, net, pin, timer};
use super::tests::{chain, common};
use crate::Timer;

/// A cell to add: its name, its library cell and its pins on nets.
type Cell<'a> = (&'a str, &'a str, &'a [(&'a str, NetId)]);

/// The constants of [`cased`]: a case value on the port `mode`, and on the `A` input of every
/// cell whose name starts with `cb`.
const CASE_SDC: &str = "set_case_analysis 0 [get_ports mode]\n\
                        set_case_analysis 1 [get_pins cb*/A]\n";

/// `chain` with constants of every kind next to its data paths:
///
/// - the port `mode` on `n_mode`, held at 0 by case analysis; the AND gate `g5` (`A` on
///   `n_mode`, `B` on `n1`) makes `n_m` a constant 0 by propagation, and the inverter `g6`
///   holds its output at 1, but `n_m2` has no sink, so it is no constant net;
/// - the multiplexer `m1` with its select on `n_mode`: `A0` on `n_in0` (level 1) is the input
///   it passes, `A1` on `n3` (level 5) and `S` cannot change its output, so their arcs are
///   disabled but still count for the level of `m1/X`;
/// - the tie cell `t1` drives `n_hi` (a constant 1), which the AND gate `g7` reads on `A`, with
///   `B` on `n_in0`;
/// - the AND gate `cb0` with a case value 1 on its input `A` (a sink of `n2`, the net of
///   `f1/D`) and `B` on `n_in0`.
fn cased() -> Db {
    let (mut db, _) = chain();
    let libs = common::sky130();
    let cell = |c: &str| MasterRef::LibCell(libs.cell(c).unwrap());
    let n_in0 = net(&db, pin(&db, "g1", "A"));
    let n1 = net(&db, pin(&db, "g2", "A"));
    let n2 = net(&db, pin(&db, "f1", "D"));
    let n3 = net(&db, pin(&db, "g3", "Y"));
    let mut x = db.begin();
    let top = x.design().top.unwrap();
    let mut new = |name: &str| x.add_net(craft_db::ROOT_SCOPE, name, top).unwrap();
    let (mode, m, m2, mx, hi, n7, ncb) = (
        new("n_mode"),
        new("n_m"),
        new("n_m2"),
        new("n_mx"),
        new("n_hi"),
        new("n_7"),
        new("n_cb"),
    );
    let p = x.add_port(top, "mode", None, PortDir::Input).unwrap();
    x.connect_port(p, Some(mode)).unwrap();
    let cells: [Cell<'_>; 6] = [
        (
            "g5",
            "sky130_fd_sc_hd__and2_1",
            &[("A", mode), ("B", n1), ("X", m)],
        ),
        ("g6", "sky130_fd_sc_hd__inv_1", &[("A", m), ("Y", m2)]),
        (
            "m1",
            "sky130_fd_sc_hd__mux2_1",
            &[("A0", n_in0), ("A1", n3), ("S", mode), ("X", mx)],
        ),
        ("t1", "sky130_fd_sc_hd__conb_1", &[("HI", hi)]),
        (
            "g7",
            "sky130_fd_sc_hd__and2_1",
            &[("A", hi), ("B", n_in0), ("X", n7)],
        ),
        (
            "cb0",
            "sky130_fd_sc_hd__and2_1",
            &[("A", n2), ("B", n_in0), ("X", ncb)],
        ),
    ];
    for (name, master, pins) in cells {
        let i = x
            .add_inst(craft_db::ROOT_SCOPE, name, top, cell(master))
            .unwrap();
        for &(p, n) in pins {
            let pin = x.add_pin(i, p).unwrap();
            x.connect(pin, Some(n)).unwrap();
        }
        x.place(i, Point { x: 0, y: 0 }, Orient::N, PlaceStatus::Placed)
            .unwrap();
    }
    x.add_constraints("case.sdc", "default", common::sdc(CASE_SDC, "case.sdc"))
        .unwrap();
    let _ = x.commit("constants");
    db
}

/// A timer of [`cased`] with `timing.check_full`, after checking the constants it was built
/// with.
fn cased_timer(db: &Db) -> Timer {
    let t = timer(db, &knobs(0.125, 1.0));
    let g = t.graph();
    let tie = |p: &str| {
        let v = t.vertex(p).unwrap().0;
        let nl = t.src.as_netlist().unwrap();
        let n = nl.net_of(g.vertex_src[v as usize]).unwrap() as usize;
        (g.nets.tie[n], g.nets.val[n])
    };
    assert_eq!(tie("mode"), (true, false));
    assert_eq!(tie("g5/X"), (true, false));
    // `n_m2` has no sink, so no net arc carries the 1 of `g6/Y`: no constant net.
    assert_eq!(tie("g6/Y"), (false, false));
    assert_eq!(tie("t1/HI"), (true, true));
    assert!(!tie("m1/X").0, "the multiplexer passes A0");
    let cb = t.vertex("cb0/A").unwrap().0;
    assert!(g.sink_const.contains(&cb));
    assert!(g.derived);
    t
}

fn synced(db: &mut Db, t: &mut Timer) -> IncrStats {
    t.sync_db(db, &Job::new(None)).unwrap();
    t.incr_stats()
}

/// Moves pin `p` of instance `i` onto net `n`. One commit.
fn move_pin(db: &mut Db, i: &str, p: &str, n: NetId) {
    let pin = pin(db, i, p);
    let mut x = db.begin();
    x.connect(pin, Some(n)).unwrap();
    let _ = x.commit("reconnect");
}

/// Asserts that the last sync patched the edit in place.
fn assert_kept(s: &IncrStats) {
    assert_eq!((s.rebuilds, s.topology), (0, 1), "{s:?}");
}

/// Asserts that the last sync built the timer again on the rule for constants.
fn assert_rebuilt(s: &IncrStats) {
    assert_eq!((s.rebuilds, s.rebuilds_constants), (1, 1), "{s:?}");
}

/// A buffer far from the constants (in front of `g3/A`, on `n1` whose other sinks are `g2/A`
/// and `g5/B`, which carry no value) is patched, though the constraints have a case analysis
/// and the graph has propagated constants.
#[test]
fn a_buffer_far_from_the_case_pin_is_patched() {
    let mut db = cased();
    let mut t = cased_timer(&db);
    insert_buffer(&mut db, "b1", &[("g3", "A")]);
    assert_kept(&synced(&mut db, &mut t));
    assert_fresh(&mut t, &db);
}

/// A buffer on the net that the case value holds (in front of `g5/A` on `n_mode`) builds again.
#[test]
fn a_buffer_on_the_case_net_rebuilds() {
    let mut db = cased();
    let mut t = cased_timer(&db);
    insert_buffer(&mut db, "b1", &[("g5", "A")]);
    assert_rebuilt(&synced(&mut db, &mut t));
    assert_fresh(&mut t, &db);
}

/// A buffer on a net that propagation made constant (in front of `g6/A` on `n_m`) builds
/// again, and so does one on the net of a tie cell (in front of `g7/A`).
#[test]
fn a_buffer_in_a_constant_cone_rebuilds() {
    for (cell, input) in [("g6", "A"), ("g7", "A")] {
        let mut db = cased();
        let mut t = cased_timer(&db);
        insert_buffer(&mut db, "b1", &[(cell, input)]);
        assert_rebuilt(&synced(&mut db, &mut t));
        assert_fresh(&mut t, &db);
    }
}

/// A buffer in front of a pin with a case value (`cb0/A`) builds again: the pin moves, and its
/// value with it.
#[test]
fn a_buffer_in_front_of_a_case_pin_rebuilds() {
    let mut db = cased();
    let mut t = cased_timer(&db);
    insert_buffer(&mut db, "b1", &[("cb0", "A")]);
    assert_rebuilt(&synced(&mut db, &mut t));
    assert_fresh(&mut t, &db);
}

/// A buffer in front of the input of the multiplexer that its select passes (`m1/A0`) is
/// patched: the level of `m1/X` still counts the arcs from `A1` and `S`, which the constants
/// disabled, as in a fresh build that levels the graph before it propagates the constants.
#[test]
fn a_buffer_in_front_of_a_selected_input_keeps_the_levels_of_disabled_arcs() {
    let mut db = cased();
    let mut t = cased_timer(&db);
    let x = t.vertex("m1/X").unwrap().0;
    let before = t.graph().vlevel[x as usize];
    insert_buffer(&mut db, "b1", &[("m1", "A0")]);
    assert_kept(&synced(&mut db, &mut t));
    assert_eq!(t.graph().vlevel[x as usize], before, "the level of m1/X");
    assert_fresh(&mut t, &db);
}

/// A buffer in front of a cell with an input on the net of a tie cell that does not move
/// (`g7/B`; `g7/A` stays on `n_hi`) is patched, and the net keeps its constant 1.
#[test]
fn a_buffer_next_to_a_tied_input_that_stays_is_patched() {
    let mut db = cased();
    let mut t = cased_timer(&db);
    insert_buffer(&mut db, "b1", &[("g7", "B")]);
    assert_kept(&synced(&mut db, &mut t));
    assert_fresh(&mut t, &db);
}

/// A buffer in front of `g2/A` moves the levels of `g2` and of the sinks of `n2`, among them
/// `cb0/A`, which holds a case value: it keeps its disabled net arc, its value and its flag of
/// constant reach, though the patch sets the net `n2` again (`g2` is a reconnected cell).
#[test]
fn a_case_pin_behind_a_moved_level_keeps_its_value() {
    let mut db = cased();
    let mut t = cased_timer(&db);
    let cb = t.vertex("cb0/A").unwrap();
    let before = t.graph().vlevel[cb.0 as usize];
    assert!(t.tied.contains(cb));
    insert_buffer(&mut db, "b1", &[("g2", "A")]);
    assert_kept(&synced(&mut db, &mut t));
    assert!(
        t.graph().vlevel[cb.0 as usize] > before,
        "the level of cb0/A moved"
    );
    assert!(t.tied.contains(cb));
    assert_fresh(&mut t, &db);
}

/// A reconnect that puts a pin on the net of an output the constants hold (`g7/B` onto `n_m2`,
/// which then becomes a constant net; `g7/B` and its net `n_in0` hold no constant) builds
/// again, and so does one that takes the last sink off a constant net (`g6/A` onto `n1`: `n_m`
/// stops being constant).
#[test]
fn a_reconnect_that_changes_a_constant_net_rebuilds() {
    let mut db = cased();
    let mut t = cased_timer(&db);
    let m2 = net(&db, pin(&db, "g6", "Y"));
    move_pin(&mut db, "g7", "B", m2);
    assert_rebuilt(&synced(&mut db, &mut t));
    assert_fresh(&mut t, &db);

    let mut db = cased();
    let mut t = cased_timer(&db);
    let n1 = net(&db, pin(&db, "g2", "A"));
    move_pin(&mut db, "g6", "A", n1);
    assert_rebuilt(&synced(&mut db, &mut t));
    assert_fresh(&mut t, &db);
}

/// A pin of a cell to add: on an existing net, on a new net by name, or on no net.
type PinOn<'a> = (&'a str, Option<Result<NetId, &'a str>>);

/// Adds the cells `cells` (name, library cell, pins) to `top` of `db` in one commit.
fn add_cells(db: &mut Db, cells: &[(&str, &str, &[PinOn<'_>])]) {
    let libs = common::sky130();
    let mut x = db.begin();
    let top = x.design().top.unwrap();
    for &(name, master, pins) in cells {
        let i = x
            .add_inst(
                craft_db::ROOT_SCOPE,
                name,
                top,
                MasterRef::LibCell(libs.cell(master).unwrap()),
            )
            .unwrap();
        for &(p, n) in pins {
            let pin = x.add_pin(i, p).unwrap();
            let net = match n {
                Some(Ok(n)) => Some(n),
                Some(Err(name)) => Some(x.add_net(craft_db::ROOT_SCOPE, name, top).unwrap()),
                None => None,
            };
            if net.is_some() {
                x.connect(pin, net).unwrap();
            }
        }
        x.place(i, Point { x: 0, y: 0 }, Orient::N, PlaceStatus::Placed)
            .unwrap();
    }
    let _ = x.commit("cells");
}

/// A tie cell onto a net with no driver (`n_fl`, read by the inverter `g8`) makes it a
/// constant net. A new tie cell is no plain cell, so its insertion builds again
/// (`rebuilds_topology`). An existing tie cell `t2` whose output was on no net, connected onto
/// `n_fl`, is a topology edit: no pin of it holds a constant before, and the patch finds the
/// net that becomes constant and builds again on the rule for constants.
#[test]
fn a_tie_cell_onto_an_undriven_net_rebuilds() {
    let mut db = cased();
    add_cells(
        &mut db,
        &[(
            "g8",
            "sky130_fd_sc_hd__inv_1",
            &[("A", Some(Err("n_fl"))), ("Y", Some(Err("n_8")))],
        )],
    );
    let fl = net(&db, pin(&db, "g8", "A"));
    let mut t = cased_timer(&db);
    add_cells(
        &mut db,
        &[("t3", "sky130_fd_sc_hd__conb_1", &[("HI", Some(Ok(fl)))])],
    );
    let s = synced(&mut db, &mut t);
    assert_eq!((s.rebuilds, s.rebuilds_topology), (1, 1), "{s:?}");
    assert_fresh(&mut t, &db);

    let mut db = cased();
    add_cells(
        &mut db,
        &[
            (
                "g8",
                "sky130_fd_sc_hd__inv_1",
                &[("A", Some(Err("n_fl"))), ("Y", Some(Err("n_8")))],
            ),
            ("t2", "sky130_fd_sc_hd__conb_1", &[("HI", None)]),
        ],
    );
    let fl = net(&db, pin(&db, "g8", "A"));
    let mut t = cased_timer(&db);
    move_pin(&mut db, "t2", "HI", fl);
    assert_rebuilt(&synced(&mut db, &mut t));
    assert_fresh(&mut t, &db);
}

/// A case value on a pin with no net, then the pin connected, builds again. On the output
/// `cu0/X` the value is not applied (`TIM0113`); on the net `n_fl` a fresh build makes it a
/// constant net. On the input `cb2/A` (matched by `cb*/A`) the value holds the pin, whose
/// cell arc it disables; on `n_in0` a fresh build disables its net arc too.
#[test]
fn a_case_pin_on_no_net_that_gets_one_rebuilds() {
    for (cell, p) in [("cu0", "X"), ("cb2", "A")] {
        let mut db = cased();
        let n_in0 = net(&db, pin(&db, "g1", "A"));
        add_cells(
            &mut db,
            &[
                (
                    "g8",
                    "sky130_fd_sc_hd__inv_1",
                    &[("A", Some(Err("n_fl"))), ("Y", Some(Err("n_8")))],
                ),
                (
                    "cu0",
                    "sky130_fd_sc_hd__and2_1",
                    &[("A", Some(Ok(n_in0))), ("B", Some(Ok(n_in0))), ("X", None)],
                ),
                (
                    "cb2",
                    "sky130_fd_sc_hd__and2_1",
                    &[
                        ("A", None),
                        ("B", Some(Ok(n_in0))),
                        ("X", Some(Err("n_cb2"))),
                    ],
                ),
            ],
        );
        let mut x = db.begin();
        let sdc = "set_case_analysis 0 [get_pins cu0/X]\n";
        x.add_constraints("case2.sdc", "default", common::sdc(sdc, "case2.sdc"))
            .unwrap();
        let _ = x.commit("case on no net");
        let to = if cell == "cu0" {
            net(&db, pin(&db, "g8", "A"))
        } else {
            n_in0
        };
        let mut t = cased_timer(&db);
        move_pin(&mut db, cell, p, to);
        assert_rebuilt(&synced(&mut db, &mut t));
        assert_fresh(&mut t, &db);
    }
}

/// A new cell whose pin a pattern of `set_case_analysis` matches (`cb1/A`) builds the
/// resolution again: a fresh build gives the pin a value.
#[test]
fn a_new_pin_a_case_pattern_matches_rebuilds() {
    let mut db = cased();
    let mut t = cased_timer(&db);
    insert_buffer(&mut db, "cb1", &[("g3", "A")]);
    let s = synced(&mut db, &mut t);
    assert_eq!((s.rebuilds, s.rebuilds_resolution), (1, 1), "{s:?}");
    assert_fresh(&mut t, &db);
}

/// With no spare slots and an overflow bound of 0, each patched edit renumbers the graph in
/// place: the vertices that hold a constant and the case values on sinks move with their
/// vertices, the arcs propagation disabled keep their IDs, and every sync passes
/// `timing.check_full`. The rule for constants then reads the renumbered lists: a buffer on
/// the case net still builds again.
#[test]
fn a_renumbering_in_place_keeps_the_constants() {
    let mut db = cased();
    let mut t = timer(&db, &knobs(0.0, 0.0));
    let cb = t.vertex("cb0/A").unwrap();
    for (name, at) in [
        ("b1", ("g3", "A")),
        ("b2", ("m1", "A0")),
        ("b3", ("g2", "A")),
    ] {
        let before = t.incr_stats();
        insert_buffer(&mut db, name, &[at]);
        let s = synced(&mut db, &mut t);
        assert_eq!((s.rebuilds, s.topology - before.topology), (0, 1), "{s:?}");
        assert_eq!(s.renumbers - before.renumbers, 1, "{name} renumbers: {s:?}");
    }
    assert_ne!(t.vertex("cb0/A").unwrap(), cb, "cb0/A has another ID");
    assert!(t.tied.contains(t.vertex("cb0/A").unwrap()));
    insert_buffer(&mut db, "b4", &[("g5", "A")]);
    let s = synced(&mut db, &mut t);
    assert_eq!((s.rebuilds, s.rebuilds_constants), (1, 1), "{s:?}");
    assert_fresh(&mut t, &db);
}

/// The statistics and slacks of the edits above in one run.
fn run() -> (IncrStats, Vec<u64>) {
    let mut db = cased();
    let mut t = cased_timer(&db);
    for (name, at) in [
        ("b1", ("g3", "A")),
        ("b2", ("m1", "A0")),
        ("b3", ("g7", "B")),
        ("b4", ("g2", "A")),
        ("b5", ("g6", "A")),
        ("b6", ("f1", "D")),
    ] {
        insert_buffer(&mut db, name, &[at]);
        synced(&mut db, &mut t);
    }
    let mut out = Vec::new();
    for p in ["out0", "out1", "f1/D", "m1/X", "g7/X", "cb0/X"] {
        let v = t.vertex(p).unwrap();
        for el in crate::El::ALL {
            let s = t.slack(v, crate::Scenario(0), el).unwrap();
            out.extend(s.into_iter().flatten().map(f64::to_bits));
        }
    }
    (t.incr_stats(), out)
}

#[test]
fn the_rule_for_constants_is_identical_at_any_thread_count() {
    let one = craft_kernel::run_at(1, run).unwrap();
    assert!(
        one.0.topology >= 4 && one.0.rebuilds_constants >= 2,
        "{:?}",
        one.0
    );
    for threads in [8, 16] {
        let again = craft_kernel::run_at(threads, run).unwrap();
        assert!(again == one, "{threads} threads differ from 1 thread");
    }
}
