//! Tests of propagated clocks (`prop::clock`) on the hand library of `timer_tests`: linear
//! tables and no wire unless a test says so, so every expected value is computed here from
//! the formulas.

#![allow(
    clippy::float_cmp,
    clippy::many_single_char_names,
    reason = "hand values and short names in numeric tests"
)]

use sc_api::diag::Diagnostic;
use sc_db::PortDir;

use crate::knobs::TimingKnobs;
use crate::timer::Timer;
use crate::timer::tests::{
    HEAD, Insts, Ports, SC, at, ckq_d, ckq_s, close, close2, design, design_db, hold, inv_d, inv_s,
    knobs, setup, timer, timer_with,
};
use crate::types::{El, Rf};

fn codes(d: &[Diagnostic]) -> Vec<&str> {
    d.iter().map(|d| d.code().as_str()).collect()
}

/// The arrival of the clock at clock pin `name` for the edge `pin_edge` at the pin and `el`.
fn clock_at(t: &mut Timer, name: &str, pin_edge: Rf, el: El) -> f64 {
    let v = at(t, name);
    let arr = t.arrival(v, SC).unwrap();
    let hits: Vec<f64> = arr
        .iter()
        .map(|(_, a)| a[el.idx()][pin_edge.idx()])
        .filter(|x| !x.is_nan())
        .collect();
    assert_eq!(hits.len(), 1, "{name}: {arr:?}");
    hits[0]
}

/// The late arrival `[rise, fall]` of the one tag at `name`.
fn late(t: &mut Timer, name: &str) -> [f64; 2] {
    crate::timer::tests::late(t, name)
}

const INSTS: Insts<'static> = &[
    ("u_i1", "INV", &[("A", "n_clk"), ("Y", "n1")]),
    ("u_i2", "INV", &[("A", "n1"), ("Y", "n2")]),
    ("u_ff1", "DFF", &[("CK", "n2"), ("D", "n_d"), ("Q", "n_q")]),
    ("u_ff2", "DFF", &[("CK", "n2"), ("D", "n_q"), ("Q", "n_o")]),
];

const PORTS: Ports<'static> = &[
    ("clk", PortDir::Input, "n_clk"),
    ("din", PortDir::Input, "n_d"),
    ("dout", PortDir::Output, "n_o"),
];

/// `clk -> u_i1 -> u_i2 -> {u_ff1/CK, u_ff2/CK}`, `din -> u_ff1 -> u_ff2 -> dout`.
fn tree() -> sc_db::Snapshot {
    design(INSTS, PORTS)
}

/// [`tree`] in a database with every port placed at the left edge (the cells are in a row,
/// 10 um apart), for Steiner wires.
fn placed_db() -> sc_db::Db {
    use sc_core::geom::{Orient, Point, Rect};
    let mut db = design_db(INSTS, PORTS);
    let mut x = db.begin();
    for k in 0..PORTS.len() {
        let pin = x
            .add_io_pin(sc_core::id::PortId::new(u32::try_from(k).unwrap()))
            .unwrap();
        x.set_io_pin_shape(
            pin,
            None,
            Rect::new(Point { x: 0, y: 0 }, Point { x: 10, y: 10 }),
        )
        .unwrap();
        let at = Point {
            x: 0,
            y: 3_000 * i32::try_from(k).unwrap(),
        };
        x.place_io_pin(pin, at, Orient::N, sc_db::PlaceStatus::Placed)
            .unwrap();
    }
    let _ = x.commit("ports");
    db
}

fn placed() -> sc_db::Snapshot {
    placed_db().snapshot()
}

/// The port slew of `clk` in the tests.
const S0: f64 = 20.0;
const CLK_SLEW: &str = "set_input_transition 20 [get_ports clk]\n";

/// The propagated latency and slew at the clock pins of `tree`, `[rise, fall]` at the pin.
/// `u_i1` drives `u_i2/A` (2 fF), `u_i2` drives two clock pins (1 fF each).
fn tree_lat() -> ([f64; 2], [f64; 2]) {
    // A rising edge at the port falls at `u_i1/Y` and rises at the clock pins.
    let (d1f, s1f) = (inv_d(false, S0, 2.0), inv_s(false, S0, 2.0));
    let (d1r, s1r) = (inv_d(true, S0, 2.0), inv_s(true, S0, 2.0));
    let (d2r, s2r) = (inv_d(true, s1f, 2.0), inv_s(true, s1f, 2.0));
    let (d2f, s2f) = (inv_d(false, s1r, 2.0), inv_s(false, s1r, 2.0));
    ([d1f + d2r, d1r + d2f], [s2r, s2f])
}

/// The latency through two inverters is the sum of their arc delays at the slews and loads
/// they see, rise and fall, early and late (no wire, no derate).
#[test]
fn latency_through_two_inverters_is_the_sum_of_the_arcs() {
    let (mut t, d) = timer(
        &tree(),
        &format!("{HEAD}{CLK_SLEW}set_propagated_clock [get_clocks clk]\n"),
    );
    assert!(!codes(&d).iter().any(|c| c.starts_with("TIM028")), "{d:?}");
    let (lat, slew) = tree_lat();
    for el in El::ALL {
        close(clock_at(&mut t, "u_ff1/CK", Rf::Rise, el), lat[0]);
        close(clock_at(&mut t, "u_ff2/CK", Rf::Fall, el), 500.0 + lat[1]);
    }
    let v = at(&mut t, "u_ff1/CK");
    let s = t.slew(v, SC).unwrap();
    close2(s[El::Late.idx()], slew);
    close2(s[El::Early.idx()], slew);
    // The inner pin of the tree reports its arrival too: the fall of `u_i1/Y` is the rise of
    // the clock.
    close(
        clock_at(&mut t, "u_i1/Y", Rf::Fall, El::Late),
        inv_d(false, S0, 2.0),
    );
}

/// The ideal default: without `set_propagated_clock` the clock pins see the edge time and
/// slew 0, as before; `timing.clocks = propagated` equals `set_propagated_clock` on every
/// clock, and `timing.clocks = ideal` overrides it.
#[test]
fn the_mode_follows_the_constraints_and_the_knob() {
    let base = format!("{HEAD}{CLK_SLEW}");
    let (mut ideal, _) = timer(&tree(), &base);
    close(clock_at(&mut ideal, "u_ff1/CK", Rf::Rise, El::Late), 0.0);
    let v = at(&mut ideal, "u_ff1/CK");
    close2(ideal.slew(v, SC).unwrap()[El::Late.idx()], [0.0, 0.0]);
    let by_knob = |mode: &str, sdc: &str| {
        let k = TimingKnobs {
            clocks: mode.to_owned(),
            ..knobs()
        };
        timer_with(&tree(), sdc, &k).unwrap().0
    };
    let (lat, _) = tree_lat();
    let mut p = by_knob("propagated", &base);
    close(clock_at(&mut p, "u_ff1/CK", Rf::Rise, El::Late), lat[0]);
    let mut i = by_knob(
        "ideal",
        &format!("{base}set_propagated_clock [get_clocks clk]\n"),
    );
    close(clock_at(&mut i, "u_ff1/CK", Rf::Rise, El::Late), 0.0);
    // The data side of the ideal timer is that of a timer with the knob `ideal`.
    let q = at(&mut ideal, "u_ff2/D");
    let q2 = at(&mut i, "u_ff2/D");
    assert_eq!(
        ideal.slack(q, SC, El::Late).unwrap(),
        i.slack(q2, SC, El::Late).unwrap()
    );
}

/// BC09 section 7.2: the propagated delay replaces the network latency of the constraints
/// (`TIM0286`) and the source latency stays.
#[test]
fn propagated_replaces_network_latency_and_keeps_source_latency() {
    let (mut t, d) = timer(
        &tree(),
        &format!(
            "{HEAD}{CLK_SLEW}set_clock_latency 100 [get_clocks clk]\n\
             set_clock_latency -source 30 [get_clocks clk]\n\
             set_propagated_clock [get_clocks clk]\n"
        ),
    );
    let (lat, _) = tree_lat();
    close(
        clock_at(&mut t, "u_ff1/CK", Rf::Rise, El::Late),
        30.0 + lat[0],
    );
    assert!(!codes(&d).contains(&"TIM0286"), "{d:?}");
    let n = notes_of(&mut t, "TIM0286");
    assert_eq!(n.len(), 1, "{n:?}");
    assert!(n[0].contains("on clock `clk` is ignored"), "{}", n[0]);
    // The ideal timer keeps both.
    let (mut i, _) = timer(
        &tree(),
        &format!(
            "{HEAD}{CLK_SLEW}set_clock_latency 100 [get_clocks clk]\n\
             set_clock_latency -source 30 [get_clocks clk]\n"
        ),
    );
    assert_eq!(notes_of(&mut i, "TIM0286"), Vec::<String>::new());
    close(clock_at(&mut i, "u_ff1/CK", Rf::Rise, El::Late), 130.0);
}

/// The slew of the clock at a register's clock pin feeds its clock-to-output arc (the table
/// reads the input slew) and its setup and hold tables (the setup table reads the clock slew).
#[test]
fn clock_slew_changes_the_clock_to_output_delay_and_the_setup() {
    let (mut t, _) = timer(
        &tree(),
        &format!("{HEAD}{CLK_SLEW}set_propagated_clock [get_clocks clk]\n"),
    );
    let (lat, slew) = tree_lat();
    // `u_ff1/Q` drives `u_ff2/D` (1.5 fF), launched at the rising clock edge.
    let q = late(&mut t, "u_ff1/Q");
    close2(
        q,
        [
            lat[0] + ckq_d(true, slew[0], 1.5),
            lat[0] + ckq_d(false, slew[0], 1.5),
        ],
    );
    // Setup at `u_ff2/D` against the next rising edge, with the clock slew in the table; the
    // capture latency is that of the launch, so the slack is free of it.
    let d2 = at(&mut t, "u_ff2/D");
    let s = t.slack(d2, SC, El::Late).unwrap().unwrap();
    let ds = [ckq_s(true, 1.5), ckq_s(false, 1.5)];
    close2(
        s,
        [
            1000.0 + lat[0] - setup(true, ds[0], slew[0]) - q[0],
            1000.0 + lat[0] - setup(false, ds[1], slew[0]) - q[1],
        ],
    );
    let h = t.slack(d2, SC, El::Early).unwrap().unwrap();
    close2(
        h,
        [
            lat[0] + ckq_d(true, slew[0], 1.5) - (lat[0] + hold(true, ds[0])),
            lat[0] + ckq_d(false, slew[0], 1.5) - (lat[0] + hold(false, ds[1])),
        ],
    );
}

/// A pin of `set_propagated_clock`: the clock is propagated from that pin on, with its delay
/// from the source (the reading of the reference timer on the harness case), and the pins
/// before it stay ideal.
#[test]
fn a_propagated_pin_counts_the_delay_from_the_source() {
    let (mut t, _) = timer(
        &tree(),
        &format!("{HEAD}{CLK_SLEW}set_propagated_clock [get_pins u_i2/A]\n"),
    );
    let (lat, _) = tree_lat();
    close(clock_at(&mut t, "u_ff1/CK", Rf::Rise, El::Late), lat[0]);
    // The part before the pin stays ideal.
    close(clock_at(&mut t, "u_i1/Y", Rf::Fall, El::Late), 0.0);
    let job = sc_kernel::Job::new(None);
    let sinks = t.clock_latency(crate::types::Scenario(0), &job).unwrap();
    assert!(sinks.iter().all(|s| s.propagated));
}

/// The enable of a clock gate is checked against the propagated arrival and slew at the
/// gate's clock pin: `u_src` (clocked at the port) launches into `u_g/GATE`, whose `CLK`
/// sits behind two inverters.
#[test]
fn the_gate_enable_reads_the_propagated_gate_arrival() {
    let snap = design(
        &[
            ("u_i1", "INV", &[("A", "n_clk"), ("Y", "n1")]),
            ("u_i2", "INV", &[("A", "n1"), ("Y", "n2")]),
            (
                "u_src",
                "DFF",
                &[("CK", "n_clk"), ("D", "n_din"), ("Q", "n_en")],
            ),
            (
                "u_g",
                "ICG",
                &[("CLK", "n2"), ("GATE", "n_en"), ("GCLK", "n_gclk")],
            ),
            (
                "u_ff",
                "DFF",
                &[("CK", "n_gclk"), ("D", "n_din"), ("Q", "n_o")],
            ),
        ],
        &[
            ("clk", PortDir::Input, "n_clk"),
            ("din", PortDir::Input, "n_din"),
            ("dout", PortDir::Output, "n_o"),
        ],
    );
    let (mut t, _) = timer(
        &snap,
        &format!("{HEAD}{CLK_SLEW}set_propagated_clock [get_clocks clk]\n"),
    );
    // `u_i1` drives `u_i2/A` (2 fF), `u_i2` drives `u_g/CLK` (1 fF).
    let s1f = inv_s(false, S0, 2.0);
    let lat = inv_d(false, S0, 2.0) + inv_d(true, s1f, 1.0);
    let cs = inv_s(true, s1f, 1.0);
    close(clock_at(&mut t, "u_g/CLK", Rf::Rise, El::Late), lat);
    // `u_src/CK` is on the port net (slew 20, latency 0); its `Q` drives `GATE` (1.5 fF).
    let (ar, af) = (ckq_d(true, S0, 1.5), ckq_d(false, S0, 1.5));
    let (sr, sf) = (ckq_s(true, 1.5), ckq_s(false, 1.5));
    let g = at(&mut t, "u_g/GATE");
    let s = t.slack(g, SC, El::Late).unwrap().unwrap();
    close2(
        s,
        [
            1000.0 + lat - setup(true, sr, cs) - ar,
            1000.0 + lat - setup(false, sf, cs) - af,
        ],
    );
}

/// `clk` clocks the divider `u_div` behind two inverters; the generated clock `div` on
/// `u_div/Q` clocks `u_ff`.
fn divider() -> sc_db::Snapshot {
    design(
        &[
            ("u_i1", "INV", &[("A", "n_clk"), ("Y", "n1")]),
            ("u_i2", "INV", &[("A", "n1"), ("Y", "n2")]),
            (
                "u_div",
                "DFF",
                &[("CK", "n2"), ("D", "n_din"), ("Q", "n_div")],
            ),
            (
                "u_ff",
                "DFF",
                &[("CK", "n_div"), ("D", "n_din"), ("Q", "n_o")],
            ),
        ],
        &[
            ("clk", PortDir::Input, "n_clk"),
            ("din", PortDir::Input, "n_din"),
            ("dout", PortDir::Output, "n_o"),
        ],
    )
}

/// BC09 section 7.3: with a propagated master, the delay of the master from its source to the
/// pin of the generated clock (here through the clock-to-output arc of the divider) is the
/// source latency of the generated clock, and the source latency the constraints give it is
/// ignored (`TIM0287`).
#[test]
fn a_generated_clock_through_a_divider_takes_the_master_delay() {
    let (mut t, d) = timer(
        &divider(),
        &format!(
            "{HEAD}{CLK_SLEW}create_generated_clock -name div -source [get_pins u_div/CK] \
             -divide_by 2 [get_pins u_div/Q]\n\
             set_clock_latency -source 7 [get_clocks div]\n\
             set_propagated_clock [get_clocks {{clk div}}]\n"
        ),
    );
    assert!(!codes(&d).contains(&"TIM0287"), "{d:?}");
    let n = notes_of(&mut t, "TIM0287");
    assert_eq!(n.len(), 1, "{n:?}");
    assert!(n[0].contains("generated clock `div`"), "{}", n[0]);
    // `u_i2` drives one clock pin (1 fF).
    let s1f = inv_s(false, S0, 2.0);
    let lat = inv_d(false, S0, 2.0) + inv_d(true, s1f, 1.0);
    let slew = inv_s(true, s1f, 1.0);
    close(clock_at(&mut t, "u_div/CK", Rf::Rise, El::Late), lat);
    // `u_div/Q` drives `u_ff/CK` (1 fF); the rise of `div` comes from the rise of `u_div/CK`.
    close(
        clock_at(&mut t, "u_ff/CK", Rf::Rise, El::Late),
        lat + ckq_d(true, slew, 1.0),
    );
    // An ideal master leaves the source latency of the constraints.
    let (mut i, _) = timer(
        &divider(),
        &format!(
            "{HEAD}{CLK_SLEW}create_generated_clock -name div -source [get_pins u_div/CK] \
             -divide_by 2 [get_pins u_div/Q]\n\
             set_clock_latency -source 7 [get_clocks div]\n\
             set_propagated_clock [get_clocks div]\n"
        ),
    );
    close(clock_at(&mut i, "u_ff/CK", Rf::Rise, El::Late), 7.0);
}

/// The values of the pre-pass are the same at 1, 8 and 16 threads, with Steiner wires on the
/// clock nets.
#[test]
fn propagated_values_are_bit_identical_at_1_8_16_threads() {
    let k = TimingKnobs {
        wire: "steiner".to_owned(),
        grain: 1,
        ..knobs()
    };
    let sdc = format!("{HEAD}{CLK_SLEW}set_propagated_clock [get_clocks clk]\n");
    let bits = |threads| {
        sc_kernel::run_at(threads, || {
            let (mut t, _) = timer_with(&placed(), &sdc, &k).unwrap();
            let mut out = Vec::new();
            for name in ["u_ff1/CK", "u_ff2/CK", "u_ff2/D", "u_i2/Y"] {
                let v = at(&mut t, name);
                for (_, a) in t.arrival(v, SC).unwrap() {
                    out.extend(a.iter().flatten().map(|x| x.to_bits()));
                }
                out.extend(t.slew(v, SC).unwrap().iter().flatten().map(|x| x.to_bits()));
            }
            out
        })
    };
    let one = bits(1);
    assert_eq!(one, bits(8));
    assert_eq!(one, bits(16));
}

/// With Steiner wires the clock nets have a wire model in propagated mode: the latency grows
/// by the wire, and the ideal mode keeps no wire on them.
#[test]
fn clock_nets_get_a_wire_in_propagated_mode() {
    let k = TimingKnobs {
        wire: "steiner".to_owned(),
        ..knobs()
    };
    let sdc = format!("{HEAD}{CLK_SLEW}set_propagated_clock [get_clocks clk]\n");
    let (mut w, _) = timer_with(&placed(), &sdc, &k).unwrap();
    let (mut n, _) = timer(&tree(), &sdc);
    let (lat_w, lat_n) = (
        clock_at(&mut w, "u_ff2/CK", Rf::Rise, El::Late),
        clock_at(&mut n, "u_ff2/CK", Rf::Rise, El::Late),
    );
    assert!(lat_w > lat_n, "{lat_w} {lat_n}");
    let n2 = w.graph().nets.name_id.len();
    let wired = (0..n2)
        .filter(|&i| {
            let d = w.graph().nets.driver[i];
            d != crate::graph::NONE
                && w.clock_net().is_ideal(crate::types::VertexId(d))
                && w.wire.as_ref().unwrap().nets[i].is_some()
        })
        .count();
    assert_eq!(wired, 3, "the nets of clk, u_i1/Y and u_i2/Y");
    let (i, _) = timer_with(&placed(), &format!("{HEAD}{CLK_SLEW}"), &k).unwrap();
    let wired = (0..n2)
        .filter(|&x| {
            let d = i.graph().nets.driver[x];
            d != crate::graph::NONE
                && i.clock_net().is_ideal(crate::types::VertexId(d))
                && i.wire.as_ref().unwrap().nets[x].is_some()
        })
        .count();
    assert_eq!(wired, 0);
}

/// A move of a clock inverter changes the wire of the clock nets: the sync makes the values
/// stale, the next read runs the pre-pass again, and `timing.check_full` agrees with a fresh
/// timer.
#[test]
fn a_move_in_the_clock_network_equals_a_fresh_timer() {
    use sc_core::geom::{Orient, Point};
    let mut db = placed_db();
    let k = TimingKnobs {
        wire: "steiner".to_owned(),
        check_full: true,
        ..knobs()
    };
    let mut cons = db.begin();
    cons.add_constraints(
        "t.sdc",
        "default",
        crate::timer::tests::parse(&format!(
            "{HEAD}{CLK_SLEW}set_propagated_clock [get_clocks clk]\n"
        ))
        .cmds,
    )
    .unwrap();
    let _ = cons.commit("sdc");
    let job = sc_kernel::Job::new(None);
    let (mut t, _) =
        Timer::from_db_committed(&db, &k, &crate::knobs::WireKnobs::default(), &job).unwrap();
    t.update(&job).unwrap();
    let before = clock_at(&mut t, "u_ff2/CK", Rf::Rise, El::Late);
    let snap = db.snapshot();
    let d = &snap.design;
    let i2 = (0..d.insts.len())
        .map(sc_core::id::InstId::new)
        .find(|&i| db.name(*d.insts.name.get(i.raw())) == "u_i2")
        .unwrap();
    let mut x = db.begin();
    x.place(
        i2,
        Point { x: 200_000, y: 0 },
        Orient::N,
        sc_db::PlaceStatus::Placed,
    )
    .unwrap();
    let _ = x.commit("move");
    t.sync_db(&db, &job).unwrap();
    assert_eq!(t.incr_stats().rebuilds, 0);
    assert_eq!(t.incr_stats().clock_updates, 1);
    let after = clock_at(&mut t, "u_ff2/CK", Rf::Rise, El::Late);
    // The read after the edit ran one full update, for the edit of a net of a propagated clock.
    let by = t.incr_stats().full_by_cause;
    assert_eq!(
        (
            by[crate::incr::why::FullCause::FirstBuild as usize],
            by[crate::incr::why::FullCause::NetEdit as usize]
        ),
        (1, 1),
        "{by:?}"
    );
    assert!(after > before, "{after} {before}");
    let (mut f, _) =
        Timer::from_db_committed(&db, &k, &crate::knobs::WireKnobs::default(), &job).unwrap();
    assert_eq!(
        after.to_bits(),
        clock_at(&mut f, "u_ff2/CK", Rf::Rise, El::Late).to_bits()
    );
    let v = at(&mut t, "u_ff2/D");
    let fv = at(&mut f, "u_ff2/D");
    assert_eq!(
        t.slack(v, SC, El::Late).unwrap(),
        f.slack(fv, SC, El::Late).unwrap()
    );
    // The cone of a move does not run the pre-pass: a buffer on a clock net is refused.
    let snap = db.snapshot();
    let d = &snap.design;
    let n2 = (0..d.nets.len())
        .map(sc_core::id::NetId::new)
        .find(|&n| db.name(*d.nets.name.get(n.raw())) == "n2")
        .unwrap();
    let inv = d.libs.as_ref().unwrap().cell("INV").unwrap();
    let mv = crate::incr::cone::Move::Buffer {
        net: n2,
        cell: inv,
        sinks: Vec::new(),
        at: Point { x: 0, y: 0 },
    };
    let e = t.evaluate_here(&mv, 1000, &job).unwrap_err();
    assert_eq!(e.code().as_str(), "TIM0611");
    assert!(e.message.contains("net `n2`"), "{}", e.message);
}

/// A clock that starts as data (here at the data pin of `u_ff2`) starts at its propagated
/// arrival there, with the propagated slew.
#[test]
fn a_clock_used_as_data_starts_at_the_propagated_arrival() {
    let snap = design(
        &[
            ("u_i1", "INV", &[("A", "n_clk"), ("Y", "n1")]),
            ("u_i2", "INV", &[("A", "n1"), ("Y", "n2")]),
            ("u_ff1", "DFF", &[("CK", "n2"), ("D", "n_d"), ("Q", "n_q")]),
            (
                "u_ff2",
                "DFF",
                &[("CK", "n_clk"), ("D", "n2"), ("Q", "n_o")],
            ),
        ],
        PORTS,
    );
    let (mut t, d) = timer(
        &snap,
        &format!("{HEAD}{CLK_SLEW}set_propagated_clock [get_clocks clk]\n"),
    );
    assert!(codes(&d).contains(&"TIM0274"), "{d:?}");
    // `u_i2` drives `u_ff1/CK` (1 fF) and `u_ff2/D` (1.5 fF).
    let s1f = inv_s(false, S0, 2.0);
    let lat = inv_d(false, S0, 2.0) + inv_d(true, s1f, 2.5);
    let v = at(&mut t, "u_ff2/D");
    let a = t.arrival(v, SC).unwrap();
    let rise: Vec<f64> = a
        .iter()
        .map(|(_, x)| x[El::Late.idx()][Rf::Rise.idx()])
        .filter(|x| !x.is_nan())
        .collect();
    assert_eq!(rise.len(), 1, "{a:?}");
    close(rise[0], lat);
    let s = t.slew(v, SC).unwrap();
    close(s[El::Late.idx()][Rf::Rise.idx()], inv_s(true, s1f, 2.5));
}

/// `u_ff1` behind two inverters launches into `u_ff2` on the port net, and `u_ff2` into
/// `u_ff1` through an inverter.
fn skewed() -> sc_db::Snapshot {
    design(
        &[
            ("u_i1", "INV", &[("A", "n_clk"), ("Y", "n1")]),
            ("u_i2", "INV", &[("A", "n1"), ("Y", "n2")]),
            ("u_ff1", "DFF", &[("CK", "n2"), ("D", "n_b"), ("Q", "n_q")]),
            (
                "u_ff2",
                "DFF",
                &[("CK", "n_clk"), ("D", "n_q"), ("Q", "n_o")],
            ),
            ("u_b", "INV", &[("A", "n_o"), ("Y", "n_b")]),
        ],
        PORTS,
    )
}

/// Latency per sink, global skew (largest minus smallest latency) and the worst pair of the
/// reference definition, from the formulas: `u_ff1` sees the latency of the two inverters,
/// `u_ff2` none.
#[test]
fn latency_and_skew_queries_give_the_hand_values() {
    let (mut t, _) = timer(
        &skewed(),
        &format!(
            "{HEAD}{CLK_SLEW}set_clock_uncertainty -setup 3 [get_clocks clk]\n\
             set_clock_uncertainty -hold 2 [get_clocks clk]\n\
             set_propagated_clock [get_clocks clk]\n"
        ),
    );
    let job = sc_kernel::Job::new(None);
    // `u_i2` drives one clock pin (1 fF).
    let s1f = inv_s(false, S0, 2.0);
    let s1r = inv_s(true, S0, 2.0);
    let lat = [
        inv_d(false, S0, 2.0) + inv_d(true, s1f, 1.0),
        inv_d(true, S0, 2.0) + inv_d(false, s1r, 1.0),
    ];
    let sinks = t.clock_latency(crate::types::Scenario(0), &job).unwrap();
    assert_eq!(sinks.len(), 2);
    let ff1 = at(&mut t, "u_ff1/CK");
    let ff2 = at(&mut t, "u_ff2/CK");
    let s1 = sinks.iter().find(|s| s.pin == ff1).unwrap();
    assert!(s1.propagated);
    assert_eq!(s1.kind, crate::skew::SinkKind::Register);
    close(s1.latency(El::Late, Rf::Rise), lat[0]);
    close(s1.latency(El::Early, Rf::Fall), lat[1]);
    close(
        s1.slew[El::Late.idx()][Rf::Rise.idx()],
        inv_s(true, s1f, 1.0),
    );
    let s2 = sinks.iter().find(|s| s.pin == ff2).unwrap();
    close(s2.latency(El::Late, Rf::Rise), 0.0);
    close(s2.slew[El::Late.idx()][Rf::Rise.idx()], S0);
    let sk = t.clock_skew(crate::types::Scenario(0), &job).unwrap();
    assert_eq!(sk.len(), 1);
    let g = sk[0].global[Rf::Rise.idx()].unwrap();
    assert_eq!((g.min.pin, g.max.pin), (ff2, ff1));
    close(g.skew(), lat[0]);
    // Setup: the late launch at `u_ff1` plus the setup uncertainty minus the early capture at
    // `u_ff2`; the pair `u_ff2 -> u_ff1` gives 3 - lat, smaller in magnitude.
    let w = sk[0].worst[El::Late.idx()].unwrap();
    assert_eq!((w.launch.0, w.capture.0), (ff1, ff2));
    close(w.skew, lat[0] + 3.0);
    close(w.uncertainty, 3.0);
    // Hold: the early launch minus the hold uncertainty minus the late capture; the pair
    // `u_ff2 -> u_ff1` gives -2 - lat, the larger in magnitude.
    let h = sk[0].worst[El::Early.idx()].unwrap();
    assert_eq!((h.launch.0, h.capture.0), (ff2, ff1));
    close(h.skew, -2.0 - lat[0]);
}

/// The clock at any pin of the network: an inner pin of the tree gives the latency and slew of
/// the clock there (the rise of the clock falls at `u_i1/Y`), a register clock pin the values of
/// `clock_latency` and its active edge, a pin of the data path nothing.
#[test]
fn the_clock_at_a_pin_of_the_network_gives_the_hand_values() {
    let (mut t, _) = timer(
        &tree(),
        &format!("{HEAD}{CLK_SLEW}set_propagated_clock [get_clocks clk]\n"),
    );
    let job = sc_kernel::Job::new(None);
    let (lat, slew) = tree_lat();
    let pins = [
        at(&mut t, "u_i1/Y"),
        at(&mut t, "u_ff1/CK"),
        at(&mut t, "u_ff1/Q"),
    ];
    let got = t
        .clock_pin_times(crate::types::Scenario(0), &pins, &job)
        .unwrap();
    let inner = got[0].unwrap();
    let (late, early) = (El::Late.idx(), El::Early.idx());
    close(inner.latency[late][Rf::Fall.idx()], inv_d(false, S0, 2.0));
    close(inner.latency[early][Rf::Rise.idx()], inv_d(true, S0, 2.0));
    close(inner.slew[late][Rf::Fall.idx()], inv_s(false, S0, 2.0));
    assert_eq!(inner.active, [false, false]);
    let ck = got[1].unwrap();
    close2(ck.latency[late], lat);
    close2(ck.latency[early], lat);
    close2(ck.slew[late], slew);
    assert_eq!(ck.active, [true, false]);
    let sinks = t.clock_latency(crate::types::Scenario(0), &job).unwrap();
    let s1 = sinks.iter().find(|s| s.pin == pins[1]).unwrap();
    close(
        s1.latency(El::Late, Rf::Rise),
        ck.latency[late][Rf::Rise.idx()],
    );
    assert_eq!(got[2], None);
}

/// [`divider`] with an OR gate that joins the master clock and the divided one ahead of a
/// second register: `u_m/Y` carries `clk` and `div`.
fn divider_mux() -> sc_db::Snapshot {
    design(
        &[
            ("u_i1", "INV", &[("A", "n_clk"), ("Y", "n1")]),
            ("u_i2", "INV", &[("A", "n1"), ("Y", "n2")]),
            (
                "u_div",
                "DFF",
                &[("CK", "n2"), ("D", "n_din"), ("Q", "n_div")],
            ),
            ("u_m", "OR2", &[("A", "n2"), ("B", "n_div"), ("Y", "n_m")]),
            (
                "u_ff",
                "DFF",
                &[("CK", "n_m"), ("D", "n_din"), ("Q", "n_o")],
            ),
        ],
        &[
            ("clk", PortDir::Input, "n_clk"),
            ("din", PortDir::Input, "n_din"),
            ("dout", PortDir::Output, "n_o"),
        ],
    )
}

/// The latest late and earliest early latency of every entry `clock_latency` gives at `pin`
/// (source plus network), the entries that `keep` admits, `[el][rf]`.
fn merged_latency(
    sinks: &[crate::skew::SinkLatency],
    pin: crate::types::VertexId,
    keep: impl Fn(&crate::skew::SinkLatency) -> bool,
) -> [[f64; 2]; 2] {
    let mut out = [[f64::INFINITY; 2], [f64::NEG_INFINITY; 2]];
    for s in sinks.iter().filter(|s| s.pin == pin && keep(s)) {
        for rf in Rf::ALL {
            let e = &mut out[El::Early.idx()][rf.idx()];
            *e = e.min(s.latency(El::Early, rf));
            let l = &mut out[El::Late.idx()][rf.idx()];
            *l = l.max(s.latency(El::Late, rf));
        }
    }
    out
}

/// At a pin that two clocks reach, a generated clock and its master, the merged latency counts
/// each entry from the master's source (the divided clock carries the delay of the master to
/// its source pin), as `clock_latency` gives it; the divided clock is the later one there. An
/// entry that is not propagated is left out.
#[test]
fn the_clock_at_a_pin_of_two_clocks_counts_both_from_the_master_source() {
    let job = sc_kernel::Job::new(None);
    let div = "create_generated_clock -name div -source [get_pins u_div/CK] -divide_by 2 \
               [get_pins u_div/Q]\n";
    let (mut t, _) = timer(
        &divider_mux(),
        &format!("{HEAD}{CLK_SLEW}{div}set_propagated_clock [get_clocks {{clk div}}]\n"),
    );
    let ff = at(&mut t, "u_ff/CK");
    let sinks = t.clock_latency(crate::types::Scenario(0), &job).unwrap();
    let both = sinks.iter().filter(|s| s.pin == ff).count();
    assert!(both >= 2, "{sinks:?}");
    let want = merged_latency(&sinks, ff, |s| s.propagated);
    let got = t
        .clock_pin_times(crate::types::Scenario(0), &[ff], &job)
        .unwrap()[0]
        .unwrap();
    close2(got.latency[El::Late.idx()], want[El::Late.idx()]);
    close2(got.latency[El::Early.idx()], want[El::Early.idx()]);
    // The divided clock is the later entry and the master the earlier one, so the merge reads
    // both: the late value above the master's, the early one below the divided clock's.
    let master = merged_latency(&sinks, ff, |s| t.clock_name(s.clock) == "clk");
    let divided = merged_latency(&sinks, ff, |s| t.clock_name(s.clock) == "div");
    let r = Rf::Rise.idx();
    assert!(divided[El::Late.idx()][r] > master[El::Late.idx()][r] + 1.0);
    assert!(got.latency[El::Late.idx()][r] > master[El::Late.idx()][r] + 1.0);
    assert!(got.latency[El::Early.idx()][r] < divided[El::Early.idx()][r] - 1.0);
    // Only the master propagated: the divided clock's entry is ideal and left out.
    let (mut i, _) = timer(
        &divider_mux(),
        &format!("{HEAD}{CLK_SLEW}{div}set_propagated_clock [get_clocks clk]\n"),
    );
    let ff = at(&mut i, "u_ff/CK");
    let sinks = i.clock_latency(crate::types::Scenario(0), &job).unwrap();
    let want = merged_latency(&sinks, ff, |s| s.propagated);
    let got = i
        .clock_pin_times(crate::types::Scenario(0), &[ff], &job)
        .unwrap()[0]
        .unwrap();
    close2(got.latency[El::Late.idx()], want[El::Late.idx()]);
    close2(got.latency[El::Early.idx()], want[El::Early.idx()]);
    // The source pin of the divided clock carries only its ideal entry: no propagated clock.
    let q = at(&mut i, "u_div/Q");
    assert_eq!(
        i.clock_pin_times(crate::types::Scenario(0), &[q], &job)
            .unwrap()[0],
        None
    );
}

/// The skew query of an ideal clock reads the latencies of the constraints.
#[test]
fn the_skew_of_an_ideal_clock_reads_the_constraints() {
    let (mut t, _) = timer(
        &skewed(),
        &format!("{HEAD}set_clock_latency 40 [get_pins u_ff1/CK]\n"),
    );
    let job = sc_kernel::Job::new(None);
    let sk = t.clock_skew(crate::types::Scenario(0), &job).unwrap();
    close(sk[0].global[Rf::Rise.idx()].unwrap().skew(), 40.0);
    // Both pairs have a skew of magnitude 40; the tie goes to the pair first by key: the
    // launch `u_ff2/CK`, on the port net, is at a lower level than `u_ff1/CK`.
    let w = sk[0].worst[El::Late.idx()].unwrap();
    let (ff1, ff2) = (at(&mut t, "u_ff1/CK"), at(&mut t, "u_ff2/CK"));
    assert_eq!((w.launch.0, w.capture.0), (ff2, ff1));
    close(w.skew, -40.0);
    let sinks = t.clock_latency(crate::types::Scenario(0), &job).unwrap();
    assert!(sinks.iter().all(|s| !s.propagated));
}

/// The notes of the timer after its update, by code.
fn notes_of(t: &mut Timer, code: &str) -> Vec<String> {
    t.notes()
        .unwrap()
        .iter()
        .filter(|d| d.code().as_str() == code)
        .map(|d| d.message.clone())
        .collect()
}

/// [`placed_db`] for any design: every port placed at the left edge.
fn placed_db_of(insts: Insts<'_>, ports: Ports<'_>) -> sc_db::Db {
    use sc_core::geom::{Orient, Point, Rect};
    let mut db = design_db(insts, ports);
    let mut x = db.begin();
    for k in 0..ports.len() {
        let pin = x
            .add_io_pin(sc_core::id::PortId::new(u32::try_from(k).unwrap()))
            .unwrap();
        x.set_io_pin_shape(
            pin,
            None,
            Rect::new(Point { x: 0, y: 0 }, Point { x: 10, y: 10 }),
        )
        .unwrap();
        let at = Point {
            x: 0,
            y: 3_000 * i32::try_from(k).unwrap(),
        };
        x.place_io_pin(pin, at, Orient::N, sc_db::PlaceStatus::Placed)
            .unwrap();
    }
    let _ = x.commit("ports");
    db
}

const DIV_INSTS: Insts<'static> = &[
    ("u_i1", "INV", &[("A", "n_clk"), ("Y", "n1")]),
    ("u_i2", "INV", &[("A", "n1"), ("Y", "n2")]),
    (
        "u_div",
        "DFF",
        &[("CK", "n2"), ("D", "n_din"), ("Q", "n_div")],
    ),
    (
        "u_ff",
        "DFF",
        &[("CK", "n_div"), ("D", "n_din"), ("Q", "n_o")],
    ),
];

const DIV_PORTS: Ports<'static> = &[
    ("clk", PortDir::Input, "n_clk"),
    ("din", PortDir::Input, "n_din"),
    ("dout", PortDir::Output, "n_o"),
];

const DIV_SDC: &str = "create_generated_clock -name div -source [get_pins u_div/CK] \
                       -divide_by 2 [get_pins u_div/Q]\n";

/// A propagated master with an ideal generated clock: the source latency of the generated
/// clock is the master's propagated delay to its pin (BC09 section 7.3, p. 200), its own
/// `-source` latency is ignored (`TIM0287`), and the note follows the value.
#[test]
fn an_ideal_generated_clock_takes_the_delay_of_its_propagated_master() {
    let (mut t, _) = timer(
        &divider(),
        &format!(
            "{HEAD}{CLK_SLEW}{DIV_SDC}set_clock_latency -source 7 [get_clocks div]\n\
             set_propagated_clock [get_clocks clk]\n"
        ),
    );
    let s1f = inv_s(false, S0, 2.0);
    let lat = inv_d(false, S0, 2.0) + inv_d(true, s1f, 1.0);
    let slew = inv_s(true, s1f, 1.0);
    // `div` is ideal: its network latency is 0, its clock pin has slew 0.
    close(
        clock_at(&mut t, "u_ff/CK", Rf::Rise, El::Late),
        lat + ckq_d(true, slew, 1.0),
    );
    let v = at(&mut t, "u_ff/CK");
    close2(t.slew(v, SC).unwrap()[El::Late.idx()], [0.0, 0.0]);
    let n = notes_of(&mut t, "TIM0287");
    assert_eq!(n.len(), 1, "{n:?}");
    assert!(n[0].contains("generated clock `div`"), "{}", n[0]);
    // An ideal master: the `-source` latency stays and there is no note.
    let (mut i, _) = timer(
        &divider(),
        &format!("{HEAD}{CLK_SLEW}{DIV_SDC}set_clock_latency -source 7 [get_clocks div]\n"),
    );
    close(clock_at(&mut i, "u_ff/CK", Rf::Rise, El::Late), 7.0);
    assert_eq!(notes_of(&mut i, "TIM0287"), Vec::<String>::new());
}

/// A network latency on a pin behind a propagated pin is ignored with `TIM0286`, and one on
/// a pin before it is kept without a note.
#[test]
fn a_network_latency_behind_a_propagated_pin_is_tim0286() {
    let snap = design(
        &[
            ("u_i1", "INV", &[("A", "n_clk"), ("Y", "n1")]),
            ("u_i2", "INV", &[("A", "n1"), ("Y", "n2")]),
            ("u_ff1", "DFF", &[("CK", "n2"), ("D", "n_d"), ("Q", "n_q")]),
            ("u_ffx", "DFFN", &[("CK", "n1"), ("D", "n_q"), ("Q", "n_o")]),
        ],
        PORTS,
    );
    let (mut t, _) = timer(
        &snap,
        &format!(
            "{HEAD}{CLK_SLEW}set_propagated_clock [get_pins u_i2/A]\n\
             set_clock_latency 100 [get_pins u_ff1/CK]\n\
             set_clock_latency 40 [get_pins u_ffx/CK]\n"
        ),
    );
    // `u_i1` drives `u_i2/A` and `u_ffx/CK` (3 fF), `u_i2` drives `u_ff1/CK` (1 fF).
    close(
        clock_at(&mut t, "u_ff1/CK", Rf::Rise, El::Late),
        inv_d(false, S0, 3.0) + inv_d(true, inv_s(false, S0, 3.0), 1.0),
    );
    let n = notes_of(&mut t, "TIM0286");
    assert_eq!(n.len(), 1, "{n:?}");
    assert!(n[0].contains("pin `u_ff1/CK`"), "{}", n[0]);
    // `u_ffx` is before the propagated pin: ideal, with the latency of the constraints and
    // slew 0, also as `Timer::slew` reads it.
    close(clock_at(&mut t, "u_ffx/CK", Rf::Fall, El::Late), 40.0);
    let v = at(&mut t, "u_ffx/CK");
    close2(t.slew(v, SC).unwrap()[El::Late.idx()], [0.0, 0.0]);
    let job = sc_kernel::Job::new(None);
    let sinks = t.clock_latency(crate::types::Scenario(0), &job).unwrap();
    let x = sinks.iter().find(|s| s.pin == v).unwrap();
    assert!(!x.propagated);
    close(x.slew[El::Late.idx()][Rf::Fall.idx()], 0.0);
}

/// A propagated clock defined on a pin that is not a port: `TIM0288`, and slew 0 there.
#[test]
fn a_propagated_clock_on_a_pin_is_tim0288() {
    let (mut t, d) = timer(
        &tree(),
        "set_units -time ps -capacitance fF\n\
         create_clock -name c -period 1000 -waveform {0 500} [get_pins u_i1/Y]\n\
         set_propagated_clock [get_clocks c]\n",
    );
    let n: Vec<&Diagnostic> = d
        .iter()
        .filter(|x| x.code().as_str() == "TIM0288")
        .collect();
    assert_eq!(n.len(), 1, "{d:?}");
    assert!(
        n[0].message
            .contains("clock `c` is defined on pin `u_i1/Y`"),
        "{}",
        n[0].message
    );
    // From slew 0 at `u_i1/Y`: a rising edge there falls at the clock pins through `u_i2`
    // (two clock pins, 2 fF).
    close(
        clock_at(&mut t, "u_ff1/CK", Rf::Fall, El::Late),
        inv_d(false, 0.0, 2.0),
    );
    // A port source has no note.
    let (_, d) = timer(
        &tree(),
        &format!("{HEAD}set_propagated_clock [get_clocks clk]\n"),
    );
    assert!(!codes(&d).contains(&"TIM0288"), "{d:?}");
}

/// A virtual clock has no network: under `timing.clocks = propagated` the input delays that
/// refer to it keep its latency.
#[test]
fn a_virtual_clock_keeps_its_latency_under_the_propagated_knob() {
    let k = TimingKnobs {
        clocks: "propagated".to_owned(),
        ..knobs()
    };
    let (mut t, _) = timer_with(
        &tree(),
        &format!(
            "{HEAD}create_clock -name v -period 1000 -waveform {{0 500}}\n\
             set_clock_latency 50 [get_clocks v]\n\
             set_input_delay 100 -clock v [get_ports din]\n"
        ),
        &k,
    )
    .unwrap();
    close2(late(&mut t, "din"), [150.0, 150.0]);
}

/// Setup and hold slacks with different launch and capture latencies through the data pass:
/// `u_ff1` behind two inverters launches into `u_ff2` on the port net.
#[test]
fn setup_and_hold_slacks_take_the_launch_and_capture_latencies() {
    let (mut t, _) = timer(
        &skewed(),
        &format!("{HEAD}{CLK_SLEW}set_propagated_clock [get_clocks clk]\n"),
    );
    let s1f = inv_s(false, S0, 2.0);
    let lat = inv_d(false, S0, 2.0) + inv_d(true, s1f, 1.0);
    let ck1 = inv_s(true, s1f, 1.0);
    // `u_ff1/Q` drives `u_ff2/D` (1.5 fF); `u_ff2/CK` sits on the port net: latency 0, slew 20.
    let arr = [lat + ckq_d(true, ck1, 1.5), lat + ckq_d(false, ck1, 1.5)];
    let ds = [ckq_s(true, 1.5), ckq_s(false, 1.5)];
    let d2 = at(&mut t, "u_ff2/D");
    let s = t.slack(d2, SC, El::Late).unwrap().unwrap();
    close2(
        s,
        [
            1000.0 - setup(true, ds[0], S0) - arr[0],
            1000.0 - setup(false, ds[1], S0) - arr[1],
        ],
    );
    let h = t.slack(d2, SC, El::Early).unwrap().unwrap();
    close2(h, [arr[0] - hold(true, ds[0]), arr[1] - hold(false, ds[1])]);
}

/// The values of a propagated master and its generated clock are the same at 1, 8 and 16
/// threads: the barrier of each generation and the seeds of the generated clock.
#[test]
fn a_generated_clock_is_bit_identical_at_1_8_16_threads() {
    let k = TimingKnobs {
        grain: 1,
        ..knobs()
    };
    let sdc = format!("{HEAD}{CLK_SLEW}{DIV_SDC}set_propagated_clock [get_clocks {{clk div}}]\n");
    let bits = |threads| {
        sc_kernel::run_at(threads, || {
            let (mut t, _) = timer_with(&divider(), &sdc, &k).unwrap();
            let mut out = Vec::new();
            for name in ["u_div/CK", "u_ff/CK", "u_ff/Q", "u_i2/Y"] {
                let v = at(&mut t, name);
                for (_, a) in t.arrival(v, SC).unwrap() {
                    out.extend(a.iter().flatten().map(|x| x.to_bits()));
                }
                out.extend(t.slew(v, SC).unwrap().iter().flatten().map(|x| x.to_bits()));
            }
            out
        })
    };
    let one = bits(1).unwrap();
    assert_ne!(one.len(), 0);
    assert_eq!(one, bits(8).unwrap());
    assert_eq!(one, bits(16).unwrap());
}

/// A move of the register a generated clock drives changes the load of the generated
/// clock's net, so its clock pin and the master's delay to it: the sync makes the values
/// stale and `timing.check_full` agrees with a fresh timer.
#[test]
fn a_move_on_a_generated_clock_net_equals_a_fresh_timer() {
    use sc_core::geom::{Orient, Point};
    let mut db = placed_db_of(DIV_INSTS, DIV_PORTS);
    let k = TimingKnobs {
        wire: "steiner".to_owned(),
        check_full: true,
        ..knobs()
    };
    let mut cons = db.begin();
    cons.add_constraints(
        "t.sdc",
        "default",
        crate::timer::tests::parse(&format!(
            "{HEAD}{CLK_SLEW}{DIV_SDC}set_propagated_clock [get_clocks {{clk div}}]\n"
        ))
        .cmds,
    )
    .unwrap();
    let _ = cons.commit("sdc");
    let job = sc_kernel::Job::new(None);
    let (mut t, _) =
        Timer::from_db_committed(&db, &k, &crate::knobs::WireKnobs::default(), &job).unwrap();
    t.update(&job).unwrap();
    let before = clock_at(&mut t, "u_ff/CK", Rf::Rise, El::Late);
    let snap = db.snapshot();
    let d = &snap.design;
    let ff = (0..d.insts.len())
        .map(sc_core::id::InstId::new)
        .find(|&i| db.name(*d.insts.name.get(i.raw())) == "u_ff")
        .unwrap();
    let mut x = db.begin();
    x.place(
        ff,
        Point { x: 300_000, y: 0 },
        Orient::N,
        sc_db::PlaceStatus::Placed,
    )
    .unwrap();
    let _ = x.commit("move");
    t.sync_db(&db, &job).unwrap();
    assert_eq!(t.incr_stats().rebuilds, 0);
    assert_eq!(t.incr_stats().clock_updates, 1);
    let after = clock_at(&mut t, "u_ff/CK", Rf::Rise, El::Late);
    assert!(after > before, "{after} {before}");
    let (mut f, _) =
        Timer::from_db_committed(&db, &k, &crate::knobs::WireKnobs::default(), &job).unwrap();
    assert_eq!(
        after.to_bits(),
        clock_at(&mut f, "u_ff/CK", Rf::Rise, El::Late).to_bits()
    );
}

/// [`libs`](crate::timer::tests::libs) with `INV2`, an `INV` with four times the input
/// capacitance, for a resize on the clock network.
fn libs_inv2() -> sc_db::LibSet {
    crate::timer::tests::libs_edit(|l| {
        let k = l.masters.iter().position(|m| m.name == "INV").unwrap();
        let mut m = l.masters[k].clone();
        m.name = "INV2".to_owned();
        for p in &mut m.pins {
            p.cap_ff *= 4.0;
            p.rise_cap_ff = p.rise_cap_ff.map(|c| c * 4.0);
            p.fall_cap_ff = p.fall_cap_ff.map(|c| c * 4.0);
        }
        let at = l.masters.partition_point(|x| x.name.as_str() < "INV2");
        l.masters.insert(at, m);
    })
}

/// The latency and slew of `v`, as bits, so that NaN compares equal to NaN.
fn times_bits(v: &[Option<crate::skew::PinClockTimes>]) -> Vec<u64> {
    v.iter()
        .flatten()
        .flat_map(|p| {
            p.latency
                .iter()
                .chain(&p.slew)
                .flatten()
                .map(|x| x.to_bits())
                .collect::<Vec<_>>()
        })
        .collect()
}

/// The pins of the clock network that `edit` changes.
const ALONE_PINS: [&str; 3] = ["u_i2/Y", "u_ff2/CK", "u_ff1/CK"];

/// After `edit` of the clock network the clock alone is brought up to date: the times at the
/// pins of the network changed, equal those of a fresh full update bit for bit, and no full
/// update runs; a second read while the data are still stale runs nothing; a read of a value
/// then runs the full update.
fn clock_alone_after(edit: impl FnOnce(&mut sc_db::Db)) {
    use sc_core::geom::{Orient, Point, Rect};
    let libs = libs_inv2();
    let mut db = crate::timer::tests::design_db_in(libs, INSTS, PORTS);
    let mut x = db.begin();
    for k in 0..PORTS.len() {
        let pin = x
            .add_io_pin(sc_core::id::PortId::new(u32::try_from(k).unwrap()))
            .unwrap();
        x.set_io_pin_shape(
            pin,
            None,
            Rect::new(Point { x: 0, y: 0 }, Point { x: 10, y: 10 }),
        )
        .unwrap();
        let at = Point {
            x: 0,
            y: 3_000 * i32::try_from(k).unwrap(),
        };
        x.place_io_pin(pin, at, Orient::N, sc_db::PlaceStatus::Placed)
            .unwrap();
    }
    let _ = x.commit("ports");
    let k = crate::knobs::TimingKnobs {
        wire: "steiner".to_owned(),
        ..crate::knobs::TimingKnobs::default()
    };
    let mut cons = db.begin();
    cons.add_constraints(
        "t.sdc",
        "default",
        crate::timer::tests::parse(&format!(
            "{HEAD}{CLK_SLEW}set_propagated_clock [get_clocks clk]\n"
        ))
        .cmds,
    )
    .unwrap();
    let _ = cons.commit("sdc");
    let job = sc_kernel::Job::new(None);
    let (mut t, _) =
        Timer::from_db_committed(&db, &k, &crate::knobs::WireKnobs::default(), &job).unwrap();
    t.update(&job).unwrap();
    let pins: Vec<crate::VertexId> = ALONE_PINS.iter().map(|p| at(&mut t, p)).collect();
    let before = t
        .clock_pin_times(crate::types::Scenario(0), &pins, &job)
        .unwrap();
    edit(&mut db);
    t.sync_db(&db, &job).unwrap();
    let (runs, passes) = (t.full_runs, t.incr_stats().clock_passes);
    let alone = t
        .clock_pin_times_alone(crate::types::Scenario(0), &pins, &job)
        .unwrap();
    assert_eq!(t.full_runs, runs, "a full update ran");
    assert_eq!(t.incr_stats().clock_passes, passes + 1);
    assert_eq!(alone.iter().filter(|x| x.is_some()).count(), 3);
    for (a, b) in alone.iter().zip(&before) {
        assert_ne!(
            times_bits(&[*a]),
            times_bits(&[*b]),
            "the edit changes every pin"
        );
    }
    let (mut f, _) =
        Timer::from_db_committed(&db, &k, &crate::knobs::WireKnobs::default(), &job).unwrap();
    let fpins: Vec<crate::VertexId> = ALONE_PINS.iter().map(|p| at(&mut f, p)).collect();
    let full = f
        .clock_pin_times(crate::types::Scenario(0), &fpins, &job)
        .unwrap();
    assert_eq!(times_bits(&alone), times_bits(&full));
    // Again while the data are stale: the clock times are current, nothing runs.
    let again = t
        .clock_pin_times_alone(crate::types::Scenario(0), &pins, &job)
        .unwrap();
    assert_eq!(t.incr_stats().clock_passes, passes + 1);
    assert_eq!(times_bits(&again), times_bits(&full));
    // The data path is still to be updated: a slack query runs the full update.
    let v = at(&mut t, "u_ff2/D");
    let fv = at(&mut f, "u_ff2/D");
    assert_eq!(
        t.slack(v, SC, El::Late).unwrap(),
        f.slack(fv, SC, El::Late).unwrap()
    );
    assert_eq!(t.full_runs, runs + 1);
}

/// The instance of `name`.
fn inst_named(db: &sc_db::Db, name: &str) -> sc_core::id::InstId {
    let snap = db.snapshot();
    let d = &snap.design;
    (0..d.insts.len())
        .map(sc_core::id::InstId::new)
        .find(|&i| db.name(*d.insts.name.get(i.raw())) == name)
        .unwrap()
}

#[test]
fn the_clock_alone_gives_the_times_of_a_full_update_after_a_move() {
    clock_alone_after(|db| {
        let i2 = inst_named(db, "u_i2");
        let mut x = db.begin();
        x.place(
            i2,
            sc_core::geom::Point { x: 200_000, y: 0 },
            sc_core::geom::Orient::N,
            sc_db::PlaceStatus::Placed,
        )
        .unwrap();
        let _ = x.commit("move");
    });
}

#[test]
fn the_clock_alone_gives_the_times_of_a_full_update_after_a_resize() {
    clock_alone_after(|db| {
        let i2 = inst_named(db, "u_i2");
        let inv2 = db
            .snapshot()
            .design
            .libs
            .as_ref()
            .unwrap()
            .cell("INV2")
            .unwrap();
        let mut x = db.begin();
        x.set_master(i2, sc_db::MasterRef::LibCell(inv2)).unwrap();
        let _ = x.commit("resize");
    });
}

/// The latencies as bits, so that NaN compares equal to NaN and `-0.0` differs from `0.0`.
fn latency_bits(s: &[crate::skew::SinkLatency]) -> Vec<(u32, u32, Vec<u64>)> {
    s.iter()
        .map(|x| {
            let bits = [x.source, x.network, x.slew]
                .iter()
                .flatten()
                .flatten()
                .map(|v| v.to_bits())
                .collect();
            (x.pin.0, x.clock.0, bits)
        })
        .collect()
}

/// The latencies of the full timer and of the clock network alone, with Steiner wires, and the
/// clock network timer.
fn both_latencies(
    insts: Insts<'_>,
    ports: Ports<'_>,
    sdc: &str,
) -> (
    Vec<crate::skew::SinkLatency>,
    Vec<crate::skew::SinkLatency>,
    crate::skew::ClockNetworkTimer,
) {
    let mut db = placed_db_of(insts, ports);
    let mut cons = db.begin();
    cons.add_constraints("t.sdc", "default", crate::timer::tests::parse(sdc).cmds)
        .unwrap();
    let _ = cons.commit("sdc");
    let k = TimingKnobs {
        wire: "steiner".to_owned(),
        ..knobs()
    };
    let (w, job) = (
        crate::knobs::WireKnobs::default(),
        sc_kernel::Job::new(None),
    );
    let (mut f, _) = Timer::from_db_committed(&db, &k, &w, &job).unwrap();
    let full = f.clock_latency(crate::types::Scenario(0), &job).unwrap();
    let (mut c, _) = crate::skew::ClockNetworkTimer::new(&db.snapshot(), &k, &w, &job).unwrap();
    let only = c.latency(crate::types::Scenario(0), &job).unwrap();
    (full, only, c)
}

/// With Steiner wires the clock network alone gives the latencies and slews of the full timer
/// bit for bit: buffers, a clock gate, a generated clock with a propagated and with an ideal
/// master path, a clock used as data. Each case has a wire that moves the latency, so a clock
/// net left without its model fails here.
#[test]
fn the_clock_network_alone_gives_the_latencies_of_the_full_timer() {
    const GATED: Insts<'static> = &[
        ("u_i1", "INV", &[("A", "n_clk"), ("Y", "n1")]),
        ("u_i2", "INV", &[("A", "n1"), ("Y", "n2")]),
        (
            "u_src",
            "DFF",
            &[("CK", "n_clk"), ("D", "n_din"), ("Q", "n_en")],
        ),
        (
            "u_g",
            "ICG",
            &[("CLK", "n2"), ("GATE", "n_en"), ("GCLK", "n_gclk")],
        ),
        (
            "u_ff",
            "DFF",
            &[("CK", "n_gclk"), ("D", "n_din"), ("Q", "n_o")],
        ),
    ];
    const AS_DATA: Insts<'static> = &[
        ("u_i1", "INV", &[("A", "n_clk"), ("Y", "n1")]),
        ("u_i2", "INV", &[("A", "n1"), ("Y", "n2")]),
        ("u_ff1", "DFF", &[("CK", "n2"), ("D", "n_d"), ("Q", "n_q")]),
        (
            "u_ff2",
            "DFF",
            &[("CK", "n_clk"), ("D", "n2"), ("Q", "n_o")],
        ),
    ];
    let prop = "set_propagated_clock [get_clocks clk]\n";
    let cases: [(&str, Insts<'_>, Ports<'_>, String); 5] = [
        ("tree", INSTS, PORTS, format!("{HEAD}{CLK_SLEW}{prop}")),
        ("gate", GATED, DIV_PORTS, format!("{HEAD}{CLK_SLEW}{prop}")),
        ("as data", AS_DATA, PORTS, format!("{HEAD}{CLK_SLEW}{prop}")),
        (
            "generated",
            DIV_INSTS,
            DIV_PORTS,
            format!("{HEAD}{CLK_SLEW}{DIV_SDC}set_propagated_clock [get_clocks {{clk div}}]\n"),
        ),
        (
            "ideal generated",
            DIV_INSTS,
            DIV_PORTS,
            format!("{HEAD}{CLK_SLEW}{DIV_SDC}{prop}"),
        ),
    ];
    for (name, insts, ports, sdc) in cases {
        let (full, only, _) = both_latencies(insts, ports, &sdc);
        assert!(!full.is_empty(), "{name}");
        assert_eq!(latency_bits(&full), latency_bits(&only), "{name}");
        // The wires count: the same design with no wire has other latencies.
        let snap = placed_db_of(insts, ports).snapshot();
        let (mut bare, _) = timer(&snap, &sdc);
        let none = bare
            .clock_latency(crate::types::Scenario(0), &sc_kernel::Job::new(None))
            .unwrap();
        assert_ne!(latency_bits(&none), latency_bits(&full), "{name}");
    }
}

/// The clock network timer has wire models on the nets of the clock network only and gives the
/// same answer at any thread count.
#[test]
fn the_clock_network_timer_has_no_data_wire() {
    let sdc = format!("{HEAD}{CLK_SLEW}set_propagated_clock [get_clocks clk]\n");
    let (_, only, c) = both_latencies(INSTS, PORTS, &sdc);
    let c = c.timer_for_tests();
    let mut wired: Vec<String> = c
        .wire
        .as_ref()
        .unwrap()
        .nets
        .iter()
        .enumerate()
        .filter(|(_, m)| m.is_some())
        .map(|(n, _)| c.src.names().net(c.graph.nets.name_id[n]))
        .collect();
    wired.sort();
    assert_eq!(wired, ["n1", "n2", "n_clk"], "{wired:?}");
    for threads in [1, 8, 16] {
        let got = sc_kernel::run_at(threads, || both_latencies(INSTS, PORTS, &sdc).1).unwrap();
        assert_eq!(latency_bits(&got), latency_bits(&only), "{threads} threads");
    }
}

/// [`tree`] with Steiner wires and I/O pins on the ports named `placed` only, and its
/// constraints.
fn tree_with_io_pins(placed: &[&str]) -> sc_db::Db {
    use sc_core::geom::{Orient, Point, Rect};
    let mut db = design_db(INSTS, PORTS);
    let mut x = db.begin();
    for (k, &(name, _, _)) in PORTS.iter().enumerate() {
        if !placed.contains(&name) {
            continue;
        }
        let pin = x
            .add_io_pin(sc_core::id::PortId::new(u32::try_from(k).unwrap()))
            .unwrap();
        x.set_io_pin_shape(
            pin,
            None,
            Rect::new(Point { x: 0, y: 0 }, Point { x: 10, y: 10 }),
        )
        .unwrap();
        let at = Point {
            x: 0,
            y: 3_000 * i32::try_from(k).unwrap(),
        };
        x.place_io_pin(pin, at, Orient::N, sc_db::PlaceStatus::Placed)
            .unwrap();
    }
    let sdc = format!("{HEAD}{CLK_SLEW}set_propagated_clock [get_clocks clk]\n");
    x.add_constraints("t.sdc", "default", crate::timer::tests::parse(&sdc).cmds)
        .unwrap();
    let _ = x.commit("ports");
    db
}

/// A pin on a data net with no location stops a full timer with `TIM0401` and not the timer of
/// the clock network, which needs no wire there and gives the latency; a pin on a net of the
/// clock network with no location stops both.
#[test]
fn an_unplaced_pin_stops_the_clock_network_timer_only_on_a_clock_net() {
    let k = TimingKnobs {
        wire: "steiner".to_owned(),
        ..knobs()
    };
    let (w, job) = (
        crate::knobs::WireKnobs::default(),
        sc_kernel::Job::new(None),
    );
    let clock_timer =
        |db: &sc_db::Db| crate::skew::ClockNetworkTimer::new(&db.snapshot(), &k, &w, &job);
    let data = tree_with_io_pins(&["clk", "dout"]);
    let e = Timer::from_db_committed(&data, &k, &w, &job)
        .map(|_| ())
        .unwrap_err();
    assert_eq!(e.code().as_str(), "TIM0401", "{e:?}");
    assert!(e.message.contains("din"), "{}", e.message);
    let (mut c, _) = clock_timer(&data).unwrap();
    let got = c.latency(crate::types::Scenario(0), &job).unwrap();
    assert_eq!(got.len(), 2, "{got:?}");
    assert!(got.iter().all(|s| s.propagated && s.network[1][0] > 0.0));
    let clock = tree_with_io_pins(&["din", "dout"]);
    let e = clock_timer(&clock).map(|_| ()).unwrap_err();
    assert_eq!(e.code().as_str(), "TIM0401", "{e:?}");
    assert!(e.message.contains("clk"), "{}", e.message);
}
