//! Tests of propagated clocks (`prop::clock`) on the hand library of `timer_tests`: linear
//! tables and no wire unless a test says so, so every expected value is computed here from
//! the formulas.

#![allow(
    clippy::float_cmp,
    clippy::many_single_char_names,
    reason = "hand values and short names in numeric tests"
)]

use craft_api::diag::Diagnostic;
use craft_db::PortDir;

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
fn tree() -> craft_db::Snapshot {
    design(INSTS, PORTS)
}

/// [`tree`] in a database with every port placed at the left edge (the cells are in a row,
/// 10 um apart), for Steiner wires.
fn placed_db() -> craft_db::Db {
    use craft_core::geom::{Orient, Point, Rect};
    let mut db = design_db(INSTS, PORTS);
    let mut x = db.begin();
    for k in 0..PORTS.len() {
        let pin = x
            .add_io_pin(craft_core::id::PortId::new(u32::try_from(k).unwrap()))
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
        x.place_io_pin(pin, at, Orient::N, craft_db::PlaceStatus::Placed)
            .unwrap();
    }
    let _ = x.commit("ports");
    db
}

fn placed() -> craft_db::Snapshot {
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

/// The early or late arrival `[rise, fall]` of the one tag at `name`.
fn arrival_of(t: &mut Timer, name: &str, el: El) -> [f64; 2] {
    let v = at(t, name);
    let a = t.arrival(v, SC).unwrap();
    assert_eq!(a.len(), 1, "{name}: {a:?}");
    a[0].1[el.idx()]
}

/// `set_clock_transition` is the slew at the clock pins of an ideal clock: the clock-to-output
/// arc and the setup table read it (late side `-max`, early side `-min`, edge at the pin).
#[test]
fn the_clock_transition_of_an_ideal_clock_is_the_slew_at_its_clock_pins() {
    let (mut t, d) = timer(
        &tree(),
        &format!(
            "{HEAD}{CLK_SLEW}set_clock_transition -max 40 [get_clocks clk]\n\
             set_clock_transition -min 10 [get_clocks clk]\n"
        ),
    );
    assert!(!codes(&d).contains(&"SDC0015"), "{d:?}");
    let v = at(&mut t, "u_ff1/CK");
    let s = t.slew(v, SC).unwrap();
    // The pin slew itself stays the ideal 0; the flop reads the transition.
    close2(s[El::Late.idx()], [0.0, 0.0]);
    close2(
        arrival_of(&mut t, "u_ff1/Q", El::Late),
        [ckq_d(true, 40.0, 1.5), ckq_d(false, 40.0, 1.5)],
    );
    close2(
        arrival_of(&mut t, "u_ff1/Q", El::Early),
        [ckq_d(true, 10.0, 1.5), ckq_d(false, 10.0, 1.5)],
    );
    // Setup at `u_ff2/D`: the setup table reads the late clock slew at the capture pin.
    let q = late(&mut t, "u_ff1/Q");
    let d2 = at(&mut t, "u_ff2/D");
    let s = t.slack(d2, SC, El::Late).unwrap().unwrap();
    let ds = [ckq_s(true, 1.5), ckq_s(false, 1.5)];
    close2(
        s,
        [
            1000.0 - setup(true, ds[0], 40.0) - q[0],
            1000.0 - setup(false, ds[1], 40.0) - q[1],
        ],
    );
}

/// The transition of a clock with a rise and a fall value is read at the edge at the clock pin,
/// and a propagated clock ignores it (SDC 2.2: the transition applies to ideal clocks).
#[test]
fn the_clock_transition_is_per_edge_and_ignored_by_a_propagated_clock() {
    let (mut t, _) = timer(
        &tree(),
        &format!(
            "{HEAD}{CLK_SLEW}set_clock_transition -rise 40 [get_clocks clk]\n\
             set_clock_transition -fall 90 [get_clocks clk]\n"
        ),
    );
    // The flop launches at the rising edge at its pin.
    close2(
        late(&mut t, "u_ff1/Q"),
        [ckq_d(true, 40.0, 1.5), ckq_d(false, 40.0, 1.5)],
    );
    let (mut p, _) = timer(
        &tree(),
        &format!(
            "{HEAD}{CLK_SLEW}set_clock_transition 90 [get_clocks clk]\n\
             set_propagated_clock [get_clocks clk]\n"
        ),
    );
    let (lat, slew) = tree_lat();
    close2(
        late(&mut p, "u_ff1/Q"),
        [
            lat[0] + ckq_d(true, slew[0], 1.5),
            lat[0] + ckq_d(false, slew[0], 1.5),
        ],
    );
}

/// The clock slew `[rf]` of the timer at `name` for `el`, as the checks read it.
fn clock_slew_at(t: &mut Timer, name: &str, el: El) -> [f64; 2] {
    let v = at(t, name);
    t.forward_ready(&craft_kernel::Job::new(None)).unwrap();
    t.clock_slew_ready(v, SC, el).unwrap()
}

const TWO_CLOCKS: &str = "create_clock -name clkb -period 800 -add [get_ports clk]\n\
     set_clock_transition -rise -max 40 [get_clocks clk]\n\
     set_clock_transition -rise -min 10 [get_clocks clk]\n\
     set_clock_transition -fall -max 55 [get_clocks clk]\n\
     set_clock_transition -fall -min 15 [get_clocks clk]\n\
     set_clock_transition -rise -max 90 [get_clocks clkb]\n\
     set_clock_transition -rise -min 20 [get_clocks clkb]\n\
     set_clock_transition -fall -max 65 [get_clocks clkb]\n\
     set_clock_transition -fall -min 5 [get_clocks clkb]\n";

/// Two ideal clocks reach one pin: the late side takes the larger transition of the clocks and
/// the early side the smaller, per edge at the pin (behind one inverter, so that the edge at
/// the pin is not the edge at the source).
#[test]
fn two_ideal_clocks_at_a_pin_give_the_larger_late_and_the_smaller_early_transition() {
    let snap = design(
        &[
            ("u_i1", "INV", &[("A", "n_clk"), ("Y", "n1")]),
            ("u_ff1", "DFF", &[("CK", "n1"), ("D", "n_d"), ("Q", "n_o")]),
        ],
        PORTS,
    );
    let (mut t, _) = timer(&snap, &format!("{HEAD}{CLK_SLEW}{TWO_CLOCKS}"));
    close2(clock_slew_at(&mut t, "u_ff1/CK", El::Late), [90.0, 65.0]);
    close2(clock_slew_at(&mut t, "u_ff1/CK", El::Early), [10.0, 5.0]);
}

/// The early side of the transition is the one hold reads: the early clock-to-output arrival
/// takes `-min`, so the hold slack follows it.
#[test]
fn the_hold_side_reads_the_minimum_transition() {
    let (mut t, _) = timer(
        &tree(),
        &format!(
            "{HEAD}{CLK_SLEW}set_clock_transition -max 40 [get_clocks clk]\n\
             set_clock_transition -min 10 [get_clocks clk]\n"
        ),
    );
    let d2 = at(&mut t, "u_ff2/D");
    let h = t.slack(d2, SC, El::Early).unwrap().unwrap();
    let ds = [ckq_s(true, 1.5), ckq_s(false, 1.5)];
    close2(
        h,
        [
            ckq_d(true, 10.0, 1.5) - hold(true, ds[0]),
            ckq_d(false, 10.0, 1.5) - hold(false, ds[1]),
        ],
    );
}

/// A flop clocked on the falling edge reads the transition of the falling edge at its pin.
#[test]
fn a_falling_edge_flop_reads_the_fall_transition() {
    let snap = design(
        &[
            (
                "u_ff1",
                "DFFN",
                &[("CK", "n_clk"), ("D", "n_d"), ("Q", "n_q")],
            ),
            (
                "u_ff2",
                "DFF",
                &[("CK", "n_clk"), ("D", "n_q"), ("Q", "n_o")],
            ),
        ],
        PORTS,
    );
    let (mut t, _) = timer(
        &snap,
        &format!(
            "{HEAD}{CLK_SLEW}set_clock_transition -rise 40 [get_clocks clk]\n\
             set_clock_transition -fall 90 [get_clocks clk]\n"
        ),
    );
    close2(
        late(&mut t, "u_ff1/Q"),
        [
            500.0 + ckq_d(true, 90.0, 1.5),
            500.0 + ckq_d(false, 90.0, 1.5),
        ],
    );
    close2(
        late(&mut t, "u_ff2/Q"),
        [ckq_d(true, 40.0, 0.0), ckq_d(false, 40.0, 0.0)],
    );
}

/// A pin that an ideal and a propagated clock both reach is an ideal pin: the transition of the
/// ideal clock is its slew.
#[test]
fn a_pin_of_an_ideal_and_a_propagated_clock_has_the_ideal_transition() {
    let (mut t, _) = timer(
        &tree(),
        &format!(
            "{HEAD}{CLK_SLEW}create_clock -name clkb -period 800 -add [get_ports clk]\n\
             set_propagated_clock [get_clocks clk]\n\
             set_clock_transition -rise 40 [get_clocks clkb]\n\
             set_clock_transition -fall 55 [get_clocks clkb]\n"
        ),
    );
    let (_, slew) = tree_lat();
    assert!(
        (slew[0] - 40.0).abs() > 1.0,
        "the cases must differ: {slew:?}"
    );
    close2(clock_slew_at(&mut t, "u_ff1/CK", El::Late), [40.0, 55.0]);
}

/// A pin that only a propagated clock reaches keeps the propagated slew whatever the transition
/// says.
#[test]
fn a_propagated_pin_ignores_the_transition_in_the_accessor() {
    let (mut t, _) = timer(
        &tree(),
        &format!(
            "{HEAD}{CLK_SLEW}set_clock_transition 90 [get_clocks clk]\n\
             set_propagated_clock [get_clocks clk]\n"
        ),
    );
    let (_, slew) = tree_lat();
    close2(clock_slew_at(&mut t, "u_ff1/CK", El::Late), slew);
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
    let job = craft_kernel::Job::new(None);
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
fn divider() -> craft_db::Snapshot {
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
        craft_kernel::run_at(threads, || {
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
                && w.clock_net().is_member(crate::types::VertexId(d))
                && w.wire.as_ref().unwrap().nets[i].is_some()
        })
        .count();
    assert_eq!(wired, 3, "the nets of clk, u_i1/Y and u_i2/Y");
    let (i, _) = timer_with(&placed(), &format!("{HEAD}{CLK_SLEW}"), &k).unwrap();
    let wired = (0..n2)
        .filter(|&x| {
            let d = i.graph().nets.driver[x];
            d != crate::graph::NONE
                && i.clock_net().is_member(crate::types::VertexId(d))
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
    use craft_core::geom::{Orient, Point};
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
    let job = craft_kernel::Job::new(None);
    let (mut t, _) =
        Timer::from_db_committed(&db, &k, &crate::knobs::WireKnobs::default(), &job).unwrap();
    t.update(&job).unwrap();
    let before = clock_at(&mut t, "u_ff2/CK", Rf::Rise, El::Late);
    let snap = db.snapshot();
    let d = &snap.design;
    let i2 = (0..d.insts.len())
        .map(craft_core::id::InstId::new)
        .find(|&i| d.inst_name(i) == "u_i2")
        .unwrap();
    let mut x = db.begin();
    x.place(
        i2,
        Point { x: 200_000, y: 0 },
        Orient::N,
        craft_db::PlaceStatus::Placed,
    )
    .unwrap();
    let _ = x.commit("move");
    t.sync_db(&db, &job).unwrap();
    assert_eq!(t.incr_stats().rebuilds, 0);
    assert_eq!(t.incr_stats().clock_updates, 1);
    let after = clock_at(&mut t, "u_ff2/CK", Rf::Rise, El::Late);
    // The sync refreshed the clock times and marked what changed: no full update ran for the
    // edit of a net of a propagated clock.
    let by = t.incr_stats().full_by_cause;
    assert_eq!(
        (
            by[crate::incr::why::FullCause::FirstBuild as usize],
            by[crate::incr::why::FullCause::NetEdit as usize]
        ),
        (1, 0),
        "{by:?}"
    );
    assert_eq!(t.incr_stats().clock_refreshes, 1);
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
        .map(craft_core::id::NetId::new)
        .find(|&n| d.net_name(n) == "n2")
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
fn skewed() -> craft_db::Snapshot {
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
    let job = craft_kernel::Job::new(None);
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
    let job = craft_kernel::Job::new(None);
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
fn divider_mux() -> craft_db::Snapshot {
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
    let job = craft_kernel::Job::new(None);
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
    let job = craft_kernel::Job::new(None);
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
fn placed_db_of(insts: Insts<'_>, ports: Ports<'_>) -> craft_db::Db {
    placed_db_with(crate::timer::tests::libs(), insts, ports)
}

/// [`placed_db_of`] with the library set `libs`.
fn placed_db_with(libs: craft_db::LibSet, insts: Insts<'_>, ports: Ports<'_>) -> craft_db::Db {
    use craft_core::geom::{Orient, Point, Rect};
    let mut db = crate::timer::tests::design_db_in(libs, insts, ports);
    let mut x = db.begin();
    for k in 0..ports.len() {
        let pin = x
            .add_io_pin(craft_core::id::PortId::new(u32::try_from(k).unwrap()))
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
        x.place_io_pin(pin, at, Orient::N, craft_db::PlaceStatus::Placed)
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
    let job = craft_kernel::Job::new(None);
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
        craft_kernel::run_at(threads, || {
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
    use craft_core::geom::{Orient, Point};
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
    let job = craft_kernel::Job::new(None);
    let (mut t, _) =
        Timer::from_db_committed(&db, &k, &crate::knobs::WireKnobs::default(), &job).unwrap();
    t.update(&job).unwrap();
    let before = clock_at(&mut t, "u_ff/CK", Rf::Rise, El::Late);
    let snap = db.snapshot();
    let d = &snap.design;
    let ff = (0..d.insts.len())
        .map(craft_core::id::InstId::new)
        .find(|&i| d.inst_name(i) == "u_ff")
        .unwrap();
    let mut x = db.begin();
    x.place(
        ff,
        Point { x: 300_000, y: 0 },
        Orient::N,
        craft_db::PlaceStatus::Placed,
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
fn libs_inv2() -> craft_db::LibSet {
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
/// then runs the full update. With `stale` the values were stale before the edit (a bulk
/// change of positions): the sync leaves the clock times out of date and the read of the clock
/// alone runs the pre-pass. Without it the sync refreshes them and marks what changed: the
/// read of the clock alone runs nothing, and no full update runs at all.
fn clock_alone_after(stale: bool, edit: impl FnOnce(&mut craft_db::Db)) {
    use craft_core::geom::{Orient, Point, Rect};
    let libs = libs_inv2();
    let mut db = crate::timer::tests::design_db_in(libs, INSTS, PORTS);
    let mut x = db.begin();
    for k in 0..PORTS.len() {
        let pin = x
            .add_io_pin(craft_core::id::PortId::new(u32::try_from(k).unwrap()))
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
        x.place_io_pin(pin, at, Orient::N, craft_db::PlaceStatus::Placed)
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
    let job = craft_kernel::Job::new(None);
    let (mut t, _) =
        Timer::from_db_committed(&db, &k, &crate::knobs::WireKnobs::default(), &job).unwrap();
    t.update(&job).unwrap();
    let pins: Vec<crate::VertexId> = ALONE_PINS.iter().map(|p| at(&mut t, p)).collect();
    let before = t
        .clock_pin_times(crate::types::Scenario(0), &pins, &job)
        .unwrap();
    if stale {
        t.locations_changed_db(&db).unwrap();
    }
    edit(&mut db);
    t.sync_db(&db, &job).unwrap();
    let (runs, passes) = (t.full_runs, t.incr_stats().clock_passes);
    assert_eq!(t.incr_stats().clock_refreshes, u64::from(!stale));
    let alone = t
        .clock_pin_times_alone(crate::types::Scenario(0), &pins, &job)
        .unwrap();
    assert_eq!(t.full_runs, runs, "a full update ran");
    let one = u64::from(stale);
    assert_eq!(t.incr_stats().clock_passes, passes + one);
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
    assert_eq!(t.incr_stats().clock_passes, passes + one);
    assert_eq!(times_bits(&again), times_bits(&full));
    // The data path is still to be updated: a slack query runs the full update.
    let v = at(&mut t, "u_ff2/D");
    let fv = at(&mut f, "u_ff2/D");
    assert_eq!(
        t.slack(v, SC, El::Late).unwrap(),
        f.slack(fv, SC, El::Late).unwrap()
    );
    assert_eq!(t.full_runs, runs + one);
}

/// The instance of `name`.
fn inst_named(db: &craft_db::Db, name: &str) -> craft_core::id::InstId {
    let snap = db.snapshot();
    let d = &snap.design;
    (0..d.insts.len())
        .map(craft_core::id::InstId::new)
        .find(|&i| d.inst_name(i) == name)
        .unwrap()
}

#[test]
fn the_clock_alone_gives_the_times_of_a_full_update_after_a_move() {
    for stale in [true, false] {
        clock_alone_after(stale, move_u_i2);
    }
}

/// The move of `u_i2` that the tests of the clock alone make.
fn move_u_i2(db: &mut craft_db::Db) {
    let i2 = inst_named(db, "u_i2");
    let mut x = db.begin();
    x.place(
        i2,
        craft_core::geom::Point { x: 200_000, y: 0 },
        craft_core::geom::Orient::N,
        craft_db::PlaceStatus::Placed,
    )
    .unwrap();
    let _ = x.commit("move");
}

/// The resize of `u_i2` to `INV2` that the tests of the clock alone make.
fn resize_u_i2(db: &mut craft_db::Db) {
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
    x.set_master(i2, craft_db::MasterRef::LibCell(inv2))
        .unwrap();
    let _ = x.commit("resize");
}

#[test]
fn the_clock_alone_gives_the_times_of_a_full_update_after_a_resize() {
    for stale in [true, false] {
        clock_alone_after(stale, resize_u_i2);
    }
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
        craft_kernel::Job::new(None),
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
            .clock_latency(crate::types::Scenario(0), &craft_kernel::Job::new(None))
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
        let got = craft_kernel::run_at(threads, || both_latencies(INSTS, PORTS, &sdc).1).unwrap();
        assert_eq!(latency_bits(&got), latency_bits(&only), "{threads} threads");
    }
}

/// [`tree`] with Steiner wires and I/O pins on the ports named `placed` only, and its
/// constraints.
fn tree_with_io_pins(placed: &[&str]) -> craft_db::Db {
    use craft_core::geom::{Orient, Point, Rect};
    let mut db = design_db(INSTS, PORTS);
    let mut x = db.begin();
    for (k, &(name, _, _)) in PORTS.iter().enumerate() {
        if !placed.contains(&name) {
            continue;
        }
        let pin = x
            .add_io_pin(craft_core::id::PortId::new(u32::try_from(k).unwrap()))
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
        x.place_io_pin(pin, at, Orient::N, craft_db::PlaceStatus::Placed)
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
        craft_kernel::Job::new(None),
    );
    let clock_timer =
        |db: &craft_db::Db| crate::skew::ClockNetworkTimer::new(&db.snapshot(), &k, &w, &job);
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

// The refresh of the clock times after an edit of a net of a propagated clock
// (`incr::clock_diff`): the sync runs the pre-pass again and marks the readers of the entries
// that changed, so no full update runs. Every sync runs with `timing.check_full`, which
// compares the timer with a fresh build, the clock times included (`TIM0614`).

use crate::cons::fault::{Fault, set};
use crate::incr::why::FullCause;

/// A database and its timer, with Steiner wires and `timing.check_full`.
struct Rig {
    db: craft_db::Db,
    t: Timer,
    k: TimingKnobs,
}

impl Rig {
    fn new(libs: craft_db::LibSet, insts: Insts<'_>, ports: Ports<'_>, sdc: &str) -> Rig {
        Rig::with(libs, insts, ports, sdc, true)
    }

    fn with(
        libs: craft_db::LibSet,
        insts: Insts<'_>,
        ports: Ports<'_>,
        sdc: &str,
        check_full: bool,
    ) -> Rig {
        Rig::build(libs, insts, ports, sdc, check_full, "steiner")
    }

    fn build(
        libs: craft_db::LibSet,
        insts: Insts<'_>,
        ports: Ports<'_>,
        sdc: &str,
        check_full: bool,
        wire: &str,
    ) -> Rig {
        let mut db = placed_db_with(libs, insts, ports);
        let k = TimingKnobs {
            wire: wire.to_owned(),
            check_full,
            ..knobs()
        };
        let mut cons = db.begin();
        cons.add_constraints(
            "t.sdc",
            "default",
            crate::timer::tests::parse(&format!("{HEAD}{CLK_SLEW}{sdc}")).cmds,
        )
        .unwrap();
        let _ = cons.commit("sdc");
        let job = craft_kernel::Job::new(None);
        let (mut t, _) =
            Timer::from_db_committed(&db, &k, &crate::knobs::WireKnobs::default(), &job).unwrap();
        t.update(&job).unwrap();
        Rig { db, t, k }
    }

    /// Places the instance `name` at `x` (database units).
    fn place(&mut self, name: &str, x: i32) {
        let i = inst_named(&self.db, name);
        let mut tx = self.db.begin();
        tx.place(
            i,
            craft_core::geom::Point { x, y: 0 },
            craft_core::geom::Orient::N,
            craft_db::PlaceStatus::Placed,
        )
        .unwrap();
        let _ = tx.commit("move");
    }

    /// Gives the instance `name` the cell `cell`.
    fn resize(&mut self, name: &str, cell: &str) {
        let i = inst_named(&self.db, name);
        let c = self
            .db
            .snapshot()
            .design
            .libs
            .as_ref()
            .unwrap()
            .cell(cell)
            .unwrap();
        let mut tx = self.db.begin();
        tx.set_master(i, craft_db::MasterRef::LibCell(c)).unwrap();
        let _ = tx.commit("resize");
    }

    /// The sync, with its error as `code message`.
    fn sync(&mut self) -> Result<(), String> {
        self.t
            .sync_db(&self.db, &craft_kernel::Job::new(None))
            .map_err(|e| format!("{} {}", e.code().as_str(), e.message))
    }

    /// A fresh timer of the database.
    fn fresh(&self) -> Timer {
        let job = craft_kernel::Job::new(None);
        let (mut f, _) =
            Timer::from_db_committed(&self.db, &self.k, &crate::knobs::WireKnobs::default(), &job)
                .unwrap();
        f.update(&job).unwrap();
        f
    }

    /// The timer reads what a fresh one reads: the slack of every endpoint, the worst and total
    /// negative slack against the scan of every endpoint, and the clock times at the pins.
    fn assert_fresh(&mut self) {
        let mut f = self.fresh();
        for el in El::ALL {
            let (kept, full) = (
                self.t.wns_tns(SC, el).unwrap(),
                self.t.wns_tns_full(SC, el).unwrap(),
            );
            assert_eq!(
                (kept.0.map(f64::to_bits), kept.1.to_bits()),
                (full.0.map(f64::to_bits), full.1.to_bits()),
                "{el:?}: the kept figures differ from a scan"
            );
            let want = f.wns_tns(SC, el).unwrap();
            assert_eq!(
                (kept.0.map(f64::to_bits), kept.1.to_bits()),
                (want.0.map(f64::to_bits), want.1.to_bits()),
                "{el:?}: the figures differ from a fresh timer"
            );
        }
        assert_eq!(self.t.clock_difference(&f, 0), None);
    }
}

/// `INSTS` with `INV2` for a resize on the clock network.
fn inv2_rig(sdc: &str) -> Rig {
    Rig::new(
        libs_inv2(),
        INSTS,
        PORTS,
        &format!("{sdc}set_propagated_clock [get_clocks clk]\n"),
    )
}

/// A resize in the propagated clock network is marked, not run in full: the clock pre-pass
/// runs again, the entries that changed mark their readers, and the values equal a fresh
/// timer's. Each rule that marks a reader has a hook that makes the check fail.
#[test]
fn a_resize_in_the_propagated_clock_network_is_marked_not_full() {
    let mut r = inv2_rig("");
    r.resize("u_i2", "INV2");
    r.sync().unwrap();
    let s = r.t.incr_stats();
    assert_eq!(
        (s.rebuilds, s.clock_updates, s.clock_refreshes),
        (0, 1, 1),
        "{s:?}"
    );
    assert!(s.clock_marks > 0, "{s:?}");
    r.assert_fresh();
    let by = r.t.incr_stats().full_by_cause;
    assert_eq!(by[FullCause::NetEdit as usize], 0, "{by:?}");
    assert_eq!(by[FullCause::ClockInsertion as usize], 0, "{by:?}");
    // The rules for the launch, the ends of the checks and the starts are covered here by the
    // ordinary propagation, which marks them when the slew of the member that drives them
    // changes (it always does on this tree); they matter when a clock time moves and its slew
    // does not, which no hand design here makes.
    {
        let f = Fault::ClockNoMember;
        let mut r = inv2_rig("");
        r.resize("u_i2", "INV2");
        let _on = set(f);
        let e = r.sync().expect_err("the hook left the sync as it was");
        assert!(e.starts_with("TIM0601"), "{f:?}: {e}");
    }
}

/// The edit of a clock net whose entries do not change (a flop of the same capacitance takes
/// the place of one on the clock net) refreshes, marks nothing and equals a fresh timer's.
#[test]
fn an_edit_of_a_propagated_clock_net_with_no_change_of_the_clock_times_marks_nothing() {
    let libs = crate::timer::tests::libs_edit(|l| {
        let k = l.masters.iter().position(|m| m.name == "DFF").unwrap();
        let mut m = l.masters[k].clone();
        m.name = "DFF2".to_owned();
        let at = l.masters.partition_point(|x| x.name.as_str() < "DFF2");
        l.masters.insert(at, m);
    });
    let mut r = Rig::new(
        libs,
        INSTS,
        PORTS,
        "set_propagated_clock [get_clocks clk]\n",
    );
    r.resize("u_ff2", "DFF2");
    r.sync().unwrap();
    let s = r.t.incr_stats();
    assert_eq!(
        (s.rebuilds, s.clock_refreshes, s.clock_marks),
        (0, 1, 0),
        "{s:?}"
    );
    r.assert_fresh();
}

/// Two edits of the clock network and two syncs before one read, with `timing.check_full` off:
/// the second sync pays no second pre-pass (the scenario goes stale for one full update at the
/// read), and the read equals a fresh timer's. With a read between the two edits both are
/// refreshed and marked.
#[test]
fn two_clock_edits_and_two_syncs_before_a_read_equal_a_fresh_timer() {
    let rig = || {
        Rig::with(
            libs_inv2(),
            INSTS,
            PORTS,
            "set_propagated_clock [get_clocks clk]\n",
            false,
        )
    };
    let mut r = rig();
    r.resize("u_i2", "INV2");
    r.sync().unwrap();
    r.place("u_i1", 150_000);
    r.sync().unwrap();
    assert!(r.t.sv[0].stale, "the second edit left the scenario current");
    r.assert_fresh();
    let s = r.t.incr_stats();
    assert_eq!((s.rebuilds, s.clock_refreshes), (0, 1), "{s:?}");
    assert_eq!(s.full_by_cause[FullCause::NetEdit as usize], 1, "{s:?}");
    let mut r = rig();
    let job = craft_kernel::Job::new(None);
    r.resize("u_i2", "INV2");
    r.sync().unwrap();
    r.t.update(&job).unwrap();
    r.place("u_i1", 150_000);
    r.sync().unwrap();
    r.assert_fresh();
    let s = r.t.incr_stats();
    assert_eq!(
        (
            s.clock_refreshes,
            s.full_by_cause[FullCause::NetEdit as usize]
        ),
        (2, 0),
        "{s:?}"
    );
}

/// A clock that starts as data (the data pin of `u_ff2` is on the clock net `n2`) starts at its
/// propagated arrival: a resize of the inverter behind changes it, and the pin is marked.
#[test]
fn a_resize_on_a_net_a_clock_starts_as_data_from_marks_the_start() {
    const STARTS: Insts<'static> = &[
        ("u_i1", "INV", &[("A", "n_clk"), ("Y", "n1")]),
        ("u_i2", "INV", &[("A", "n1"), ("Y", "n2")]),
        ("u_ff1", "DFF", &[("CK", "n2"), ("D", "n_d"), ("Q", "n_q")]),
        (
            "u_ff2",
            "DFF",
            &[("CK", "n_clk"), ("D", "n2"), ("Q", "n_o")],
        ),
    ];
    let sdc = "set_propagated_clock [get_clocks clk]\n";
    let mut r = Rig::new(libs_inv2(), STARTS, PORTS, sdc);
    r.resize("u_i2", "INV2");
    r.sync().unwrap();
    r.assert_fresh();
}

/// An output delay and an input delay that count from a reference pin on the clock network
/// follow a resize that changes the clock there.
#[test]
fn a_delay_with_a_reference_pin_in_the_clock_network_follows_the_edit() {
    let sdc = "set_propagated_clock [get_clocks clk]\n\
               set_output_delay 100 -clock clk -reference_pin [get_pins u_ff2/CK] [get_ports dout]\n\
               set_input_delay 100 -clock clk -reference_pin [get_pins u_ff1/CK] [get_ports din]\n";
    let mut r = Rig::new(libs_inv2(), INSTS, PORTS, sdc);
    r.resize("u_i2", "INV2");
    r.sync().unwrap();
    r.assert_fresh();
    let mut r = Rig::new(libs_inv2(), INSTS, PORTS, sdc);
    r.resize("u_i2", "INV2");
    let _on = set(Fault::ClockNoIoRef);
    let e = r.sync().unwrap_err();
    assert!(e.starts_with("TIM0601"), "{e}");
}

/// A move of an inverter of the clock network, then a read: the same values as a fresh timer,
/// the same at 1, 8 and 16 threads, and the statistics are the same.
#[test]
fn the_refresh_gives_the_same_values_and_counts_at_1_8_16_threads() {
    let run = |threads| {
        craft_kernel::run_at(threads, || {
            let mut r = inv2_rig("");
            r.resize("u_i2", "INV2");
            r.sync().unwrap();
            r.place("u_i1", 120_000);
            r.sync().unwrap();
            r.assert_fresh();
            let mut out = Vec::new();
            for name in ["u_ff1/CK", "u_ff2/CK", "u_ff2/D"] {
                let v = at(&mut r.t, name);
                out.extend(
                    r.t.slew(v, SC)
                        .unwrap()
                        .iter()
                        .flatten()
                        .map(|x| x.to_bits()),
                );
            }
            (out, r.t.incr_stats())
        })
        .unwrap()
    };
    let one = run(1);
    assert!(one.1.clock_refreshes >= 2, "{:?}", one.1);
    assert_eq!(one, run(8));
    assert_eq!(one, run(16));
}

/// `run.self_check` at the end of a step (`Timer::check_patched`) compares a timer that
/// refreshed its clock times with a fresh build: wrong marks (a hook on, `timing.check_full`
/// off) fail it with `TIM0601`, a corrupted clock time with `TIM0614`, and it runs once for
/// the refreshes it has checked.
#[test]
fn the_check_of_a_step_covers_the_clock_refreshes() {
    let job = craft_kernel::Job::new(None);
    let rig = || {
        let mut r = Rig::with(
            libs_inv2(),
            INSTS,
            PORTS,
            "set_propagated_clock [get_clocks clk]\n",
            false,
        );
        r.resize("u_i2", "INV2");
        r
    };
    let mut r = rig();
    r.sync().unwrap();
    r.t.check_patched_db(&r.db, &job).unwrap();
    // Corrupting a clock time after the check changes nothing until a refresh is counted again.
    let k = r.t.sv[0]
        .ct
        .lat
        .iter()
        .position(|a| a[0][0].is_finite())
        .unwrap();
    r.t.sv[0].ct.lat[k][0][0] += 1.0;
    r.t.check_patched_db(&r.db, &job).unwrap();
    let mut r = rig();
    r.sync().unwrap();
    let k = r.t.sv[0]
        .ct
        .lat
        .iter()
        .position(|a| a[0][0].is_finite())
        .unwrap();
    r.t.sv[0].ct.lat[k][0][0] += 1.0;
    let e = r.t.check_patched_db(&r.db, &job).unwrap_err();
    assert_eq!(e.code().as_str(), "TIM0614", "{e:?}");
    assert!(e.message.contains("clock latency"), "{}", e.message);
    let mut r = rig();
    let _on = set(Fault::ClockNoMember);
    r.sync().unwrap();
    let e = r.t.check_patched_db(&r.db, &job).unwrap_err();
    assert_eq!(e.code().as_str(), "TIM0601", "{e:?}");
}

/// A move in a timer that is partial: the marks wait for the end of the partial mode, and the
/// values equal a fresh timer's.
#[test]
fn a_clock_edit_in_the_partial_mode_ends_equal_to_a_fresh_timer() {
    // The flat-slew library: only the refresh marks `u_ff1/Q` (the launch rule), since the
    // resize touches the pins of `u_i2` and no slew moves.
    let mut r = Rig::build(
        libs_flat_slew(),
        INSTS,
        PORTS,
        "set_propagated_clock [get_clocks clk]\nset_input_delay 0 -clock clk [get_ports din]\n",
        false,
        "none",
    );
    let job = craft_kernel::Job::new(None);
    r.t.bring_partial(&[], &[], 0, u32::MAX, &job).unwrap();
    r.resize("u_i2", "INV2");
    r.sync().unwrap();
    let q = at(&mut r.t, "u_ff1/Q").0;
    assert!(
        r.t.sv[0].pending.fwd.iter().any(|&(_, v)| v == q),
        "the launch mark of the refresh is not pending"
    );
    r.t.end_partial(&job).unwrap();
    r.t.update(&job).unwrap();
    r.assert_fresh();
}

/// The edits that change the insertion delay of a generated clock (the master is propagated to
/// the pin of the divider) make the values stale, with their own cause.
#[test]
fn an_edit_that_changes_the_insertion_of_a_generated_clock_runs_in_full_for_its_cause() {
    let sdc = format!("{DIV_SDC}set_propagated_clock [get_clocks {{clk div}}]\n");
    let mut r = Rig::new(libs_inv2(), DIV_INSTS, DIV_PORTS, &sdc);
    r.resize("u_i2", "INV2");
    r.sync().unwrap();
    r.assert_fresh();
    let s = r.t.incr_stats();
    assert_eq!(s.clock_insertion, 1, "{s:?}");
    assert_eq!(
        s.full_by_cause[FullCause::ClockInsertion as usize],
        1,
        "{s:?}"
    );
    let mut r = Rig::new(libs_inv2(), DIV_INSTS, DIV_PORTS, &sdc);
    r.resize("u_i2", "INV2");
    let _on = set(Fault::ClockIgnoresInsertion);
    let e = r.sync().unwrap_err();
    assert!(e.starts_with("TIM06"), "{e}");
}

/// A buffer put on a net of the propagated clock builds the timer again (the clock network
/// changes), and the rebuilt timer is a fresh one's.
#[test]
fn a_propagated_clock_net_buffered_equals_a_fresh_build() {
    let mut r = inv2_rig("");
    let inv =
        r.db.snapshot()
            .design
            .libs
            .as_ref()
            .unwrap()
            .cell("INV")
            .unwrap();
    let ck2 = {
        let snap = r.db.snapshot();
        let d = &snap.design;
        let i = inst_named(&r.db, "u_ff2");
        d.pins_of(i)
            .into_iter()
            .find(|p| r.db.name(*d.pins.port.get(p.raw())) == "CK")
            .unwrap()
    };
    let n2 = {
        let snap = r.db.snapshot();
        let d = &snap.design;
        (0..d.nets.len())
            .map(craft_core::id::NetId::new)
            .find(|&n| d.net_name(n) == "n2")
            .unwrap()
    };
    let mut x = r.db.begin();
    let top = x.design().top.unwrap();
    let b = x
        .add_inst(
            craft_db::ROOT_SCOPE,
            "u_x",
            top,
            craft_db::MasterRef::LibCell(inv),
        )
        .unwrap();
    let out = x.add_net(craft_db::ROOT_SCOPE, "n_x", top).unwrap();
    let a = x.add_pin(b, "A").unwrap();
    x.connect(a, Some(n2)).unwrap();
    let y = x.add_pin(b, "Y").unwrap();
    x.connect(y, Some(out)).unwrap();
    x.connect(ck2, Some(out)).unwrap();
    x.place(
        b,
        craft_core::geom::Point { x: 20_000, y: 0 },
        craft_core::geom::Orient::N,
        craft_db::PlaceStatus::Placed,
    )
    .unwrap();
    let _ = x.commit("buffer");
    r.sync().unwrap();
    assert_eq!(r.t.incr_stats().rebuilds_clock_network, 1);
    r.assert_fresh();
}

/// The readers of the clock times outside `prop::clock` are the files listed here, each with
/// its mark rule (`incr::clock_diff`) or the reason it reads on demand.
const CLOCK_READERS: &[(&str, &str)] = &[
    (
        "prop/fwd.rs",
        "compute_vertex member and start, launch, timer_slews (the clock input behind a register): marked by the rules of `incr::clock_diff`, also read by the design-rule check (`drc.rs`) and the cone of a move (`incr/cone.rs`) on demand",
    ),
    (
        "prop/mod.rs",
        "the environment of the passes holds the clock times",
    ),
    (
        "checks/flop.rs",
        "required_at: the endpoints of the check arcs and the ports of the delays with a reference pin are marked",
    ),
    (
        "checks/latch.rs",
        "opening edges: the latches are settled again",
    ),
    (
        "timer.rs",
        "value_notes: the notes are made again; `clock_pin_arrival` reads on demand",
    ),
    ("path.rs", "reads on demand: the report of a path"),
    (
        "skew.rs",
        "reads on demand: the latency and skew queries; the pre-pass of a stale scenario (`clock_pin_times_alone`)",
    ),
    ("sdf.rs", "reads on demand: the SDF writer"),
    (
        "scenario.rs",
        "the state of a scenario holds the clock times",
    ),
    ("incr/clock_diff.rs", "this module"),
    (
        "incr/edit.rs",
        "a topology edit renumbers the nets of what the pass found",
    ),
    (
        "incr/mod.rs",
        "the settle, the rebuilds and the comparison of `check_full`",
    ),
];

/// Every file that reads the propagated clock times is listed in `CLOCK_READERS` with its mark
/// rule or the reason it reads on demand: a new reader needs a rule in `incr::clock_diff`.
#[test]
fn every_reader_of_the_clock_times_has_a_mark_rule() {
    fn walk(dir: &std::path::Path, out: &mut Vec<std::path::PathBuf>) {
        for e in std::fs::read_dir(dir).unwrap() {
            let p = e.unwrap().path();
            if p.is_dir() {
                walk(&p, out);
            } else if p.extension().is_some_and(|x| x == "rs") {
                out.push(p);
            }
        }
    }
    let src = std::path::PathBuf::from(std::env::var("CARGO_MANIFEST_DIR").unwrap()).join("src");
    let mut files = Vec::new();
    walk(&src, &mut files);
    let mut found: Vec<String> = Vec::new();
    for f in files {
        let rel = f
            .strip_prefix(&src)
            .unwrap()
            .to_string_lossy()
            .replace('\\', "/");
        if rel.ends_with("tests.rs") || rel.starts_with("prop/clock.rs") {
            continue;
        }
        let text = std::fs::read_to_string(&f).unwrap();
        let reads = text
            .lines()
            .filter(|l| !l.trim_start().starts_with("//"))
            .any(|l| {
                [
                    ".ct.",
                    "env.ct",
                    "clocks()",
                    "ClockView",
                    "ClockTimes",
                    "sv[self.cur].ct",
                    ".ct,",
                ]
                .iter()
                .any(|p| l.contains(p))
            });
        if reads {
            found.push(rel);
        }
    }
    found.sort();
    let mut want: Vec<String> = CLOCK_READERS.iter().map(|r| r.0.to_owned()).collect();
    want.sort();
    assert_eq!(
        found, want,
        "a reader of the clock times is new or gone: give it a mark rule (`incr::clock_diff`) and list it"
    );
}

/// The library of the tests of a latency that moves alone: every `INV` has a slew of 20 ps
/// whatever its input slew and load, so the slews of the clock network stay bit for bit the
/// same when a resize moves only its delays; `INV2` has four times the input capacitance and a
/// delay 30 ps longer.
fn libs_flat_slew() -> craft_db::LibSet {
    use crate::timer::tests::{delay_table, inv_d};
    use craft_db::library::Nldm;
    crate::timer::tests::libs_edit(|l| {
        let flat = |extra: f64| {
            std::sync::Arc::new(Nldm {
                cell_rise: Some(delay_table(move |s, c| inv_d(true, s, c) + extra)),
                cell_fall: Some(delay_table(move |s, c| inv_d(false, s, c) + extra)),
                rise_transition: Some(delay_table(|_, _| 20.0)),
                fall_transition: Some(delay_table(|_, _| 20.0)),
                ..Nldm::default()
            })
        };
        let k = l.masters.iter().position(|m| m.name == "INV").unwrap();
        l.masters[k].arcs[0].tables = flat(0.0);
        let mut m = l.masters[k].clone();
        m.name = "INV2".to_owned();
        for p in &mut m.pins {
            p.cap_ff *= 4.0;
            p.rise_cap_ff = p.rise_cap_ff.map(|c| c * 4.0);
            p.fall_cap_ff = p.fall_cap_ff.map(|c| c * 4.0);
        }
        m.arcs[0].tables = flat(30.0);
        let at = l.masters.partition_point(|x| x.name.as_str() < "INV2");
        l.masters.insert(at, m);
    })
}

/// A rig of the flat-slew library without wires, so that a resize of `u_i2` moves the clock
/// latencies and no slew.
fn flat_rig(insts: Insts<'_>, ports: Ports<'_>) -> Rig {
    Rig::build(
        libs_flat_slew(),
        insts,
        ports,
        "set_propagated_clock [get_clocks clk]\n\
         set_input_delay 0 -clock clk [get_ports din]\n",
        true,
        "none",
    )
}

/// The hooked sync of the resize of `u_i2` fails the check with `TIM0601`; without the hook the
/// timer equals a fresh one's.
fn the_hook_is_needed(mk: &dyn Fn() -> Rig, cell: &str, f: Fault) {
    let mut r = mk();
    r.resize("u_i2", cell);
    r.sync().unwrap();
    r.assert_fresh();
    let mut r = mk();
    r.resize("u_i2", cell);
    let _on = set(f);
    let e = r
        .sync()
        .expect_err(&format!("{f:?} left the sync as it was"));
    assert!(e.starts_with("TIM0601"), "{f:?}: {e}");
}

/// A resize that moves the latency at the clock pins and no slew: the flop that launches and
/// the checks that read the clock pin are marked by their own rules, since no slew changes
/// to mark them (`ClockNoLaunch`, `ClockNoEnds`).
#[test]
fn a_latency_that_moves_alone_is_marked_where_it_is_read() {
    let mk = || flat_rig(INSTS, PORTS);
    let mut r = mk();
    let before: Vec<u64> = r.t.sv[0]
        .ct
        .slew
        .iter()
        .flatten()
        .flatten()
        .map(|x| x.to_bits())
        .collect();
    let lat: Vec<u64> = r.t.sv[0]
        .ct
        .lat
        .iter()
        .flatten()
        .flatten()
        .map(|x| x.to_bits())
        .collect();
    r.resize("u_i2", "INV2");
    r.sync().unwrap();
    let after: Vec<u64> = r.t.sv[0]
        .ct
        .slew
        .iter()
        .flatten()
        .flatten()
        .map(|x| x.to_bits())
        .collect();
    let lat2: Vec<u64> = r.t.sv[0]
        .ct
        .lat
        .iter()
        .flatten()
        .flatten()
        .map(|x| x.to_bits())
        .collect();
    assert_eq!(before, after, "the slews moved");
    assert_ne!(lat, lat2, "the latencies did not move");
    for f in [Fault::ClockNoLaunch, Fault::ClockNoEnds] {
        the_hook_is_needed(&mk, "INV2", f);
    }
}

/// A clock that starts as data at a pin: its arrival there moves with the latency alone.
#[test]
fn a_start_that_moves_with_the_latency_alone_is_marked() {
    const STARTS: Insts<'static> = &[
        ("u_i1", "INV", &[("A", "n_clk"), ("Y", "n1")]),
        ("u_i2", "INV", &[("A", "n1"), ("Y", "n2")]),
        ("u_ff1", "DFF", &[("CK", "n2"), ("D", "n_d"), ("Q", "n_q")]),
        (
            "u_ff2",
            "DFF",
            &[("CK", "n_clk"), ("D", "n2"), ("Q", "n_o")],
        ),
    ];
    the_hook_is_needed(&|| flat_rig(STARTS, PORTS), "INV2", Fault::ClockNoStart);
}

/// A latch whose enable is behind the resized inverter opens at another time: the time
/// borrowing runs again.
#[test]
fn a_latch_enable_behind_a_resized_clock_buffer_settles_again() {
    const LATCH: Insts<'static> = &[
        ("u_i1", "INV", &[("A", "n_clk"), ("Y", "n1")]),
        ("u_i2", "INV", &[("A", "n1"), ("Y", "n2")]),
        ("u_ff1", "DFF", &[("CK", "n2"), ("D", "n_d"), ("Q", "n_q")]),
        ("u_l", "LAT", &[("D", "n_d"), ("G", "n2"), ("Q", "n_lq")]),
        ("u_ff2", "DFF", &[("CK", "n2"), ("D", "n_lq"), ("Q", "n_o")]),
    ];
    the_hook_is_needed(&|| flat_rig(LATCH, PORTS), "INV2", Fault::ClockNoLatch);
}

/// With the waveform model the sinks of the net behind a register read the clock slew at its
/// clock pin: the marks of the sinks (part of the launch rule, with no hook of its own)
/// give a timer equal to a fresh one on a design with a wire behind the register. No test fails
/// with only that branch removed: the output slew of the flop comes from the same waveform that
/// shapes the net, so its bits move with the clock slew and the ordinary propagation marks the
/// sinks.
#[test]
fn a_clock_slew_change_reaches_the_sinks_behind_the_register() {
    use craft_db::library::{DriverWaves, WaveSource};
    let mut libs = crate::timer::wave_model_tests::wave_libs_on(1.0, &[("INV", usize::MAX)], 0.0);
    {
        let slews = [0.0, 50.0, 200.0];
        let loads = [1.0, 5.0, 50.0];
        let levels = [0.1, 0.2, 0.3, 0.5, 0.65, 0.8, 0.9];
        let (mut time, mut current) = (Vec::new(), Vec::new());
        for s in slews {
            for c in loads {
                for v in levels {
                    time.push(7.0 + 4.0 * c * v);
                    current.push(1.0 / (4.0 * (1.0 + 0.04 * s * v)));
                }
            }
        }
        let w = DriverWaves {
            slew: slews.to_vec(),
            load: loads.to_vec(),
            levels: levels.to_vec(),
            time,
            current,
            reference: vec![0.0; 3],
            swing: 1.0,
            source: WaveSource::Ccs,
        };
        let l = std::sync::Arc::make_mut(&mut libs.libs[0].library);
        let d = l.masters.iter().position(|m| m.name == "DFF").unwrap();
        let t = std::sync::Arc::make_mut(&mut l.masters[d].arcs[0].tables);
        t.rise_wave = Some(w.clone());
        t.fall_wave = Some(w);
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
    }
    // The sink of the net behind the register is far from it, so that the net has a wire.
    let mk = || {
        let mut r = Rig::new(
            libs.clone(),
            INSTS,
            PORTS,
            "set_propagated_clock [get_clocks clk]\nset_input_delay 0 -clock clk [get_ports din]\n",
        );
        r.place("u_ff2", 150_000);
        r.sync().unwrap();
        r
    };
    let mut r = mk();
    r.resize("u_i2", "INV2");
    r.sync().unwrap();
    r.assert_fresh();
}

/// A move of a clock inverter changes the wires of the clock nets and no pin of them is marked
/// by the sync; the pass finds fallbacks of the waveform model at members (the hand library has
/// no waveforms), and the notes equal a fresh timer's. `mark_nets` makes the notes again
/// (a conservative refresh with no hook: no hand design changes a note through that flag alone).
#[test]
fn the_notes_of_the_clock_times_follow_an_edit() {
    let mut r = inv2_rig("");
    assert!(!r.t.sv[0].ct.found.is_empty(), "the pass found nothing");
    r.place("u_i2", 200_000);
    r.sync().unwrap();
    r.assert_fresh();
}

/// A sync at a placement that moved a cell with no change of the database: nothing but the
/// refresh of the clock times marks the design, and with a latch behind the clock net the time
/// borrowing must run again for it.
#[test]
fn a_placement_only_sync_settles_the_latches_for_the_refresh() {
    use craft_core::geom::{Orient, Point, Rect};
    const LATCH: Insts<'static> = &[
        ("u_i1", "INV", &[("A", "n_clk"), ("Y", "n1")]),
        ("u_i2", "INV", &[("A", "n1"), ("Y", "n2")]),
        ("u_ff1", "DFF", &[("CK", "n2"), ("D", "n_d"), ("Q", "n_q")]),
        ("u_l", "LAT", &[("D", "n_q"), ("G", "n_clk"), ("Q", "n_lq")]),
        (
            "u_ff2",
            "DFF",
            &[("CK", "n_clk"), ("D", "n_lq"), ("Q", "n_o")],
        ),
    ];
    let r = Rig::new(
        crate::timer::tests::libs(),
        LATCH,
        PORTS,
        "set_propagated_clock [get_clocks clk]\nset_input_delay 0 -clock clk [get_ports din]\n",
    );
    let db = r.db;
    let snap = db.snapshot();
    let d = &snap.design;
    let io: Vec<craft_db::overlay::OverlayPin> = (0..PORTS.len())
        .map(|k| craft_db::overlay::OverlayPin {
            port: craft_core::id::PortId::new(u32::try_from(k).unwrap()),
            at: Point {
                x: 0,
                y: 3_000 * i32::try_from(k).unwrap(),
            },
            orient: Orient::N,
            shape: Rect::new(Point { x: 0, y: 0 }, Point { x: 10, y: 10 }),
            layer: None,
        })
        .collect();
    let die = Rect::new(Point { x: 0, y: 0 }, Point { x: 1, y: 1 });
    let mut ov = craft_db::PlacementOverlay::new(
        die,
        die,
        Vec::new(),
        io,
        d.insts.len() as usize,
        d.generation,
    );
    for i in 0..d.insts.len() {
        ov.place(
            craft_core::id::InstId::new(i),
            Point {
                x: *d.insts.x.get(i),
                y: *d.insts.y.get(i),
            },
            *d.insts.orient.get(i),
        );
    }
    let job = craft_kernel::Job::new(None);
    let mut para = crate::para::Estimator::new();
    let (mut t, _) = Timer::from_db(
        &db,
        &ov,
        &mut para,
        &r.k,
        &crate::knobs::WireKnobs::default(),
        &job,
    )
    .unwrap();
    t.update(&job).unwrap();
    let i2 = inst_named(&db, "u_i2");
    ov.place(i2, Point { x: 200_000, y: 0 }, Orient::N);
    t.sync(&db, &ov, &mut para, &job).unwrap();
    let s = t.incr_stats();
    assert_eq!((s.rebuilds, s.clock_refreshes), (0, 1), "{s:?}");
}

// An ideal clock that starts as data (`prop::clock::time_starts`): the delay from its source to
// that pin is timed, over the members on the way there alone; the rest of its network keeps the
// values of the constraints.

/// `clk -> u_i1 -> n1 -> {u_ff2/D, the port mon}`; `clk` clocks `u_ff1` and `u_ff2` directly,
/// and `u_ff3` behind `u_i3`.
const DATA_INSTS: Insts<'static> = &[
    ("u_i1", "INV", &[("A", "n_clk"), ("Y", "n1")]),
    ("u_i3", "INV", &[("A", "n_clk"), ("Y", "n3")]),
    (
        "u_ff1",
        "DFF",
        &[("CK", "n_clk"), ("D", "n_d"), ("Q", "n_q")],
    ),
    (
        "u_ff2",
        "DFF",
        &[("CK", "n_clk"), ("D", "n1"), ("Q", "n_o")],
    ),
    ("u_ff3", "DFF", &[("CK", "n3"), ("D", "n_q"), ("Q", "n_q3")]),
];

const DATA_PORTS: Ports<'static> = &[
    ("clk", PortDir::Input, "n_clk"),
    ("din", PortDir::Input, "n_d"),
    ("dout", PortDir::Output, "n_o"),
    ("mon", PortDir::Output, "n1"),
];

/// The arrival `[rise, fall]` at `name` for `el`, each edge from the one tag that has it, and the
/// slew.
fn data_at(t: &mut Timer, name: &str, el: El) -> ([f64; 2], [f64; 2]) {
    let v = at(t, name);
    let arr = t.arrival(v, SC).unwrap();
    let one = Rf::ALL.map(|rf| {
        let x: Vec<f64> = (arr.iter())
            .map(|(_, a)| a[el.idx()][rf.idx()])
            .filter(|x| !x.is_nan())
            .collect();
        assert_eq!(x.len(), 1, "{name}: {arr:?}");
        x[0]
    });
    (one, t.slew(v, SC).unwrap()[el.idx()])
}

/// Behind an inverter an ideal clock is late by the delay of the inverter at the slew of the
/// clock port and the load of its net, at the data pin and at the output port alike, and has the
/// slew of the inverter. The source latency counts and the network latency does not; the clock
/// pins of the same clock have both, no delay and slew 0.
#[test]
fn an_ideal_clock_as_data_counts_the_delay_from_its_source() {
    let snap = design(DATA_INSTS, DATA_PORTS);
    for (extra, source, network) in [
        ("", 0.0, 0.0),
        (
            "set_clock_latency 100 [get_clocks clk]\n\
             set_clock_latency -source 30 [get_clocks clk]\n",
            30.0,
            100.0,
        ),
    ] {
        let (mut t, d) = timer(&snap, &format!("{HEAD}{CLK_SLEW}{extra}"));
        assert!(codes(&d).contains(&"TIM0274"), "{d:?}");
        // `u_i1` drives `u_ff2/D` (1.5 fF); the fall of the clock at 500 rises behind it.
        let want = [
            500.0 + source + inv_d(true, S0, 1.5),
            source + inv_d(false, S0, 1.5),
        ];
        let slew = [inv_s(true, S0, 1.5), inv_s(false, S0, 1.5)];
        for el in El::ALL {
            for pin in ["u_ff2/D", "mon"] {
                let (a, s) = data_at(&mut t, pin, el);
                close2(a, want);
                close2(s, slew);
            }
            for ck in ["u_ff1/CK", "u_ff2/CK", "u_ff3/CK"] {
                let v = at(&mut t, ck);
                let edge = if ck == "u_ff3/CK" { Rf::Fall } else { Rf::Rise };
                close(clock_at(&mut t, ck, edge, el), source + network);
                close2(t.slew(v, SC).unwrap()[el.idx()], [0.0, 0.0]);
            }
        }
        // The clock is not propagated: no query of a propagated clock has a value.
        let sinks = t
            .clock_latency(crate::types::Scenario(0), &craft_kernel::Job::new(None))
            .unwrap();
        assert!(sinks.iter().all(|s| !s.propagated), "{sinks:?}");
        assert!(t.sv[0].ct.lat.is_empty() && t.sv[0].ct.prop.is_empty());
    }
}

/// A network latency on the very pin where an ideal clock starts as data takes the place of the
/// timed delay there and nowhere else; the slew stays the timed one.
#[test]
fn a_latency_on_the_pin_takes_the_place_of_the_timed_delay() {
    let (mut t, _) = timer(
        &design(DATA_INSTS, DATA_PORTS),
        &format!("{HEAD}{CLK_SLEW}set_clock_latency 70 [get_pins u_ff2/D]\n"),
    );
    let (a, s) = data_at(&mut t, "u_ff2/D", El::Late);
    close2(a, [570.0, 70.0]);
    close2(s, [inv_s(true, S0, 1.5), inv_s(false, S0, 1.5)]);
    let (a, _) = data_at(&mut t, "mon", El::Late);
    close2(a, [500.0 + inv_d(true, S0, 1.5), inv_d(false, S0, 1.5)]);
}

/// The generated clock `div` on the output of the divider `u_div`, which drives the inverter
/// `u_b` to the port `sck` and the clock pin of `u_ff`.
const GEN_INSTS: Insts<'static> = &[
    (
        "u_div",
        "DFF",
        &[("CK", "n_clk"), ("D", "n_din"), ("Q", "n_div")],
    ),
    ("u_b", "INV", &[("A", "n_div"), ("Y", "n_b")]),
    (
        "u_ff",
        "DFF",
        &[("CK", "n_div"), ("D", "n_din"), ("Q", "n_o")],
    ),
];

const GEN_PORTS: Ports<'static> = &[
    ("clk", PortDir::Input, "n_clk"),
    ("din", PortDir::Input, "n_din"),
    ("dout", PortDir::Output, "n_o"),
    ("sck", PortDir::Output, "n_b"),
];

/// A generated clock on a register output leaves its pin at its own edge with the slew of the
/// clock-to-output arc, and is late behind the inverter by the delay at that slew. The delay of
/// the clock-to-output arc is not in its arrival. The register on it keeps the ideal arrival.
#[test]
fn a_generated_clock_as_data_has_the_slew_of_the_clock_to_output_arc() {
    let (mut t, _) = timer(&design(GEN_INSTS, GEN_PORTS), &format!("{HEAD}{DIV_SDC}"));
    // `u_div/Q` drives `u_b/A` (2 fF) and `u_ff/CK` (1 fF). `div` rises at 0 and falls at 1000.
    let (qr, qf) = (ckq_s(true, 3.0), ckq_s(false, 3.0));
    for el in El::ALL {
        let (a, s) = data_at(&mut t, "sck", el);
        close2(a, [1000.0 + inv_d(true, qf, 0.0), inv_d(false, qr, 0.0)]);
        close2(s, [inv_s(true, qf, 0.0), inv_s(false, qr, 0.0)]);
        close(clock_at(&mut t, "u_ff/CK", Rf::Rise, el), 0.0);
    }
}

/// The pre-pass times the members on the way to a start and no other, and a design whose ideal
/// clocks never start as data has no clock times, no such member and no net to mark.
#[test]
fn only_the_way_to_a_start_is_timed() {
    let names = |t: &Timer, v: &[crate::types::VertexId]| -> Vec<String> {
        let mut n: Vec<String> = v
            .iter()
            .map(|v| t.src.names().pin(t.graph.vertex_src[v.0 as usize]))
            .collect();
        n.sort();
        n
    };
    let (mut t, _) = timer(&design(DATA_INSTS, DATA_PORTS), HEAD);
    t.update(&craft_kernel::Job::new(None)).unwrap();
    let way: Vec<_> = t.clock_net().to_data.iter().map(|e| e.0).collect();
    assert_eq!(names(&t, &way), ["clk", "u_i1/A", "u_i1/Y"]);
    let read: Vec<_> = (0..u32::try_from(t.graph.vertices()).unwrap())
        .map(crate::types::VertexId)
        .filter(|&v| t.clock_net().is_timed(v))
        .collect();
    assert_eq!(t.clock_net().propagated.count(), 0);
    assert_eq!(
        names(&t, &read),
        ["clk", "mon", "u_ff2/D", "u_i1/A", "u_i1/Y"]
    );
    let (mut t, _) = timer(&tree(), HEAD);
    t.update(&craft_kernel::Job::new(None)).unwrap();
    assert_eq!(t.clock_net().to_data, []);
    assert_eq!(t.clock_net().timed.count(), 0);
    assert!(!t.sv[0].ct.active());
}

/// An ideal clock that shares its buffers with a propagated one starts as data at its own timed
/// delay, and the propagated clock has the delays and slews it has alone, bit for bit.
#[test]
fn an_ideal_clock_beside_a_propagated_one_leaves_it_as_it_is() {
    let sdc = format!("{HEAD}{CLK_SLEW}set_propagated_clock [get_clocks clk]\n");
    let snap = design(DATA_INSTS, DATA_PORTS);
    let (mut alone, _) = timer(&snap, &sdc);
    let (mut both, _) = timer(
        &snap,
        &format!(
            "{sdc}create_clock -add -name other -period 3000 -waveform {{100 1600}} \
             [get_ports clk]\n"
        ),
    );
    let job = craft_kernel::Job::new(None);
    let lat = |t: &mut Timer| -> Vec<_> {
        t.update(&job).unwrap();
        let (clk, ct) = (t.clock_net(), &t.sv[0].ct);
        (clk.reach.iter().zip(ct.lat.iter().zip(&ct.slew)))
            .filter(|(e, _)| e.1 == crate::types::ClockId(0))
            .map(|(e, (l, s))| {
                let bits = |x: &crate::prop::Arr| x.map(|r| r.map(f64::to_bits));
                (*e, bits(l), bits(s))
            })
            .collect()
    };
    assert_eq!(lat(&mut alone), lat(&mut both));
    let v = at(&mut both, "u_ff2/D");
    let arr = both.arrival(v, SC).unwrap();
    let rises: Vec<f64> = arr
        .iter()
        .map(|(_, a)| a[El::Late.idx()][Rf::Rise.idx()])
        .filter(|x| !x.is_nan())
        .collect();
    let d = inv_d(true, S0, 1.5);
    assert_eq!(rises.len(), 2, "{arr:?}");
    close(rises.iter().copied().fold(f64::NAN, f64::min), 500.0 + d);
    close(rises.iter().copied().fold(f64::NAN, f64::max), 1600.0 + d);
}

/// The libraries of the edits: `INV2`, `DFF2`, a flop with four times the pin capacitances, and
/// `DFF3`, one with the capacitances of `DFF` and another delay.
fn libs_data() -> craft_db::LibSet {
    crate::timer::tests::libs_edit(|l| {
        for (of, name) in [("INV", "INV2"), ("DFF", "DFF2"), ("DFF", "DFF3")] {
            let k = l.masters.iter().position(|m| m.name == of).unwrap();
            let mut m = l.masters[k].clone();
            m.name = name.to_owned();
            if name == "DFF3" {
                slower_output(&mut m);
                let at = l.masters.partition_point(|x| x.name.as_str() < name);
                l.masters.insert(at, m);
                continue;
            }
            for p in &mut m.pins {
                p.cap_ff *= 4.0;
                p.rise_cap_ff = p.rise_cap_ff.map(|c| c * 4.0);
                p.fall_cap_ff = p.fall_cap_ff.map(|c| c * 4.0);
            }
            let at = l.masters.partition_point(|x| x.name.as_str() < name);
            l.masters.insert(at, m);
        }
    })
}

/// Gives the clock-to-output arcs of `m` a delay 11 ps longer.
fn slower_output(m: &mut craft_db::library::Master) {
    use crate::timer::tests::delay_table;
    for a in &mut m.arcs {
        if a.kind != craft_db::library::ArcKind::RisingEdge {
            continue;
        }
        let mut t = (*a.tables).clone();
        t.cell_rise = Some(delay_table(|s, c| ckq_d(true, s, c) + 11.0));
        t.cell_fall = Some(delay_table(|s, c| ckq_d(false, s, c) + 11.0));
        a.tables = std::sync::Arc::new(t);
    }
}

/// What `mon` (or any pin) sees, as bits.
fn pin_bits(t: &mut Timer, name: &str) -> Vec<u64> {
    let v = at(t, name);
    let a = t.arrival(v, SC).unwrap();
    let s = t.slew(v, SC).unwrap();
    (a.iter().flat_map(|x| x.1.iter().flatten()))
        .chain(s.iter().flatten())
        .map(|x| x.to_bits())
        .collect()
}

/// A resize of an inverter on the way to a start and a change of the load of its net are
/// refreshed and marked, never run in full, and equal a fresh timer's (`timing.check_full`
/// compares each sync too); so are two syncs with no read between them. Without the mark of the
/// net the check fails.
#[test]
fn an_edit_on_the_way_to_a_start_equals_a_fresh_timer() {
    type Edit = fn(&mut Rig);

    let rig = || Rig::new(libs_data(), ROOT_INSTS, DATA_PORTS, "");
    let edits: [(&str, Edit); 2] = [
        ("resize", |r| r.resize("u_i1", "INV2")),
        ("load", |r| r.resize("u_ff2", "DFF2")),
    ];
    for (name, edit) in edits {
        let mut r = rig();
        let before = pin_bits(&mut r.t, "mon");
        edit(&mut r);
        r.sync().unwrap();
        let s = r.t.incr_stats();
        assert_eq!(
            (s.rebuilds, s.clock_updates, s.clock_refreshes),
            (0, 1, 1),
            "{name}: {s:?}"
        );
        r.assert_fresh();
        let after = pin_bits(&mut r.t, "mon");
        assert_ne!(after, before, "{name}: the edit changes nothing");
        assert_eq!(after, pin_bits(&mut r.fresh(), "mon"), "{name}");
        let by = r.t.incr_stats().full_by_cause;
        assert_eq!(by[FullCause::NetEdit as usize], 0, "{name}: {by:?}");

        let mut r = rig();
        edit(&mut r);
        let _on = set(Fault::ClockNetUnmarked);
        let e = r.sync().expect_err(name);
        assert!(e.starts_with("TIM0601"), "{name}: {e}");
    }
    let mut r = Rig::with(libs_data(), ROOT_INSTS, DATA_PORTS, "", false);
    for (_, edit) in edits {
        edit(&mut r);
        r.sync().unwrap();
        assert!(!r.t.sv[0].stale);
    }
    r.assert_fresh();
    assert_eq!(r.t.incr_stats().clock_refreshes, 2);
}

/// An edit on a net of the ideal clock that leads to no start runs no pre-pass.
#[test]
fn an_edit_on_an_ideal_clock_net_off_the_way_is_free() {
    let mut r = Rig::new(libs_data(), DATA_INSTS, DATA_PORTS, "");
    r.resize("u_ff3", "DFF2");
    r.sync().unwrap();
    let s = r.t.incr_stats();
    assert_eq!(
        (s.rebuilds, s.clock_updates, s.clock_refreshes),
        (0, 0, 0),
        "{s:?}"
    );
    r.assert_fresh();
}

/// A resize of the divider changes the slew its generated clock leaves with.
#[test]
fn a_resize_behind_a_generated_clock_as_data_equals_a_fresh_timer() {
    let mut r = Rig::new(libs_data(), GEN_INSTS, GEN_PORTS, DIV_SDC);
    let before = pin_bits(&mut r.t, "sck");
    r.resize("u_ff", "DFF2");
    r.sync().unwrap();
    r.resize("u_b", "INV2");
    r.sync().unwrap();
    r.assert_fresh();
    let s = r.t.incr_stats();
    assert_eq!((s.rebuilds, s.clock_refreshes), (0, 2), "{s:?}");
    assert_ne!(pin_bits(&mut r.t, "sck"), before);
    let mut f = r.fresh();
    assert_eq!(pin_bits(&mut r.t, "sck"), pin_bits(&mut f, "sck"));
}

/// The start of an ideal clock whose delay moves and whose slew does not is marked by its own
/// rule (`ClockNoStart`).
#[test]
fn a_start_of_an_ideal_clock_that_moves_alone_is_marked() {
    const WAY: Insts<'static> = &[
        ("u_i1", "INV", &[("A", "n_clk"), ("Y", "n1")]),
        ("u_i2", "INV", &[("A", "n1"), ("Y", "n2")]),
        (
            "u_ff2",
            "DFF",
            &[("CK", "n_clk"), ("D", "n2"), ("Q", "n_o")],
        ),
    ];
    const WAY_PORTS: Ports<'static> = &[
        ("clk", PortDir::Input, "n_clk"),
        ("dout", PortDir::Output, "n_o"),
    ];
    let mk = || Rig::build(libs_flat_slew(), WAY, WAY_PORTS, "", true, "none");
    the_hook_is_needed(&mk, "INV2", Fault::ClockNoStart);
}

/// The times at the starts are bit-identical at 1, 8 and 16 threads, after a build and after an
/// edit.
#[test]
fn the_starts_of_ideal_clocks_are_bit_identical_at_1_8_16_threads() {
    let run = |threads| {
        craft_kernel::run_at(threads, || {
            let mut r = Rig::new(libs_data(), ROOT_INSTS, DATA_PORTS, "");
            let mut out = pin_bits(&mut r.t, "u_ff2/D");
            r.resize("u_i1", "INV2");
            r.sync().unwrap();
            out.extend(pin_bits(&mut r.t, "mon"));
            (out, r.t.incr_stats())
        })
        .unwrap()
    };
    let one = run(1);
    assert_eq!(one, run(8));
    assert_eq!(one, run(16));
}

/// The cone of a move does not run the pre-pass: a buffer on a net on the way to a start is
/// refused with `TIM0615`; on any other net of the ideal clock with `TIM0606`, as before.
#[test]
fn a_move_on_the_way_to_a_start_is_refused() {
    let mut r = Rig::new(libs_data(), DATA_INSTS, DATA_PORTS, "");
    let snap = r.db.snapshot();
    let d = &snap.design;
    let job = craft_kernel::Job::new(None);
    for (net, code) in [("n1", "TIM0615"), ("n3", "TIM0606")] {
        let id = (0..d.nets.len())
            .map(craft_core::id::NetId::new)
            .find(|&n| d.net_name(n) == net)
            .unwrap();
        let mv = crate::incr::cone::Move::Buffer {
            net: id,
            cell: d.libs.as_ref().unwrap().cell("INV").unwrap(),
            sinks: Vec::new(),
            at: craft_core::geom::Point { x: 0, y: 0 },
        };
        let e = r.t.evaluate_here(&mv, 1000, &job).unwrap_err();
        assert_eq!(e.code().as_str(), code, "{net}: {}", e.message);
        assert!(e.message.contains(&format!("net `{net}`")), "{}", e.message);
    }
}

/// A topology edit in the data that renumbers the vertices in place keeps the members on the way
/// to a start with their pins: an edit on the way after it still equals a fresh timer's.
#[test]
fn a_renumbering_keeps_the_way_to_a_start() {
    let mut r = Rig::build(
        libs_data(),
        ROOT_INSTS,
        DATA_PORTS,
        "set_input_delay 0 -clock clk [get_ports din]\n",
        true,
        "none",
    );
    let k = TimingKnobs {
        check_full: true,
        level_spare: 0.0,
        overflow_rebuild: 0.0,
        ..knobs()
    };
    let job = craft_kernel::Job::new(None);
    r.t = Timer::from_db_committed(&r.db, &k, &crate::knobs::WireKnobs::default(), &job)
        .unwrap()
        .0;
    r.t.update(&job).unwrap();
    let way = |t: &Timer| -> Vec<u32> { t.clock_net().to_data.iter().map(|e| e.0.0).collect() };
    let before = way(&r.t);
    // Two inverters on the data input: pins past the last slot of their levels.
    let snap = r.db.snapshot();
    let d = &snap.design;
    let inv = d.libs.as_ref().unwrap().cell("INV").unwrap();
    let mut nets: std::collections::BTreeMap<&str, craft_core::id::NetId> = (0..d.nets.len())
        .map(craft_core::id::NetId::new)
        .filter(|&n| d.net_name(n) == "n_d")
        .map(|n| ("n_d", n))
        .collect();
    let top = d.top.unwrap();
    let mut x = r.db.begin();
    for n in ["n_c1", "n_c2"] {
        nets.insert(n, x.add_net(craft_db::ROOT_SCOPE, n, top).unwrap());
    }
    for (name, a, y) in [("u_c1", "n_d", "n_c1"), ("u_c2", "n_c1", "n_c2")] {
        let i = x
            .add_inst(
                craft_db::ROOT_SCOPE,
                name,
                top,
                craft_db::MasterRef::LibCell(inv),
            )
            .unwrap();
        for (p, n) in [("A", a), ("Y", y)] {
            let pin = x.add_pin(i, p).unwrap();
            x.connect(pin, Some(nets[n])).unwrap();
        }
    }
    let _ = x.commit("chain");
    r.sync().unwrap();
    let s = r.t.incr_stats();
    assert_eq!((s.rebuilds, s.renumbers), (0, 1), "{s:?}");
    assert_ne!(way(&r.t), before, "no pin on the way changed its vertex");
    r.resize("u_i1", "INV2");
    r.sync().unwrap();
    assert_eq!(r.t.incr_stats().clock_refreshes, 1);
    let mut f = r.fresh();
    assert_eq!(pin_bits(&mut r.t, "mon"), pin_bits(&mut f, "mon"));
}

/// The clock network timer has no wire for an ideal clock, also on the way to a start, and gives
/// the latencies of the full timer.
#[test]
fn the_clock_network_timer_has_no_wire_of_an_ideal_clock() {
    let (full, only, c) = both_latencies(DATA_INSTS, DATA_PORTS, &format!("{HEAD}{CLK_SLEW}"));
    assert_eq!(latency_bits(&full), latency_bits(&only));
    let c = c.timer_for_tests();
    assert!(c.wire.as_ref().unwrap().nets.iter().all(Option::is_none));
}

/// A clock defined on a gate input is data at the output of the gate when no clock pin is behind
/// it, and the load of the net of that output delays it: a change of that load is refreshed, for
/// an ideal and for a propagated clock.
#[test]
fn a_start_at_a_gate_output_follows_the_load_of_its_own_net() {
    const GATE: Insts<'static> = &[
        ("u_m", "OR2", &[("A", "n_clk"), ("B", "n_d"), ("Y", "n_m")]),
        (
            "u_ff2",
            "DFF",
            &[("CK", "n_clk"), ("D", "n_m"), ("Q", "n_o")],
        ),
    ];
    for prop in ["", "set_propagated_clock [get_clocks c2]\n"] {
        let sdc = format!("create_clock -name c2 -period 1000 [get_pins u_m/A]\n{prop}");
        // The net of the start is data: with wires it has its wire, also for an ideal clock.
        let mut r = Rig::build(libs_data(), GATE, PORTS, &sdc, true, "steiner");
        let wired = pin_bits(&mut r.t, "u_m/Y");
        r.place("u_ff2", 180_000);
        r.sync().unwrap();
        assert_eq!(r.t.incr_stats().clock_refreshes, 1, "{prop}");
        r.assert_fresh();
        assert_ne!(pin_bits(&mut r.t, "u_m/Y"), wired, "{prop}");

        let mut r = Rig::build(libs_data(), GATE, PORTS, &sdc, true, "none");
        let y = at(&mut r.t, "u_m/Y");
        assert_ne!(pin_bits(&mut r.t, "u_m/Y"), wired, "{prop}");
        let starts = r.t.clock_net().starts_at(y);
        assert_eq!(starts, [(y, crate::types::ClockId(1), Rf::Rise)]);
        let before = pin_bits(&mut r.t, "u_m/Y");
        r.resize("u_ff2", "DFF2");
        r.sync().unwrap();
        assert_eq!(r.t.incr_stats().clock_refreshes, 1, "{prop}");
        r.assert_fresh();
        assert_ne!(pin_bits(&mut r.t, "u_m/Y"), before, "{prop}");
    }
}

/// The setup slack by edge of every timed endpoint, by name.
fn slacks_of(t: &mut Timer) -> std::collections::BTreeMap<String, [f64; 2]> {
    let eps: Vec<crate::types::VertexId> = (t.endpoints().iter().enumerate())
        .filter(|&(i, _)| t.is_constrained(i))
        .map(|(_, e)| e.vertex)
        .collect();
    (eps.into_iter())
        .filter_map(|v| {
            let s = t.slack(v, SC, El::Late).unwrap()?;
            Some((t.name(v), s))
        })
        .collect()
}

/// Per endpoint the change of its setup slack by edge: what the cone says and what the commit does.
type Changes = std::collections::BTreeMap<String, ([f64; 2], [f64; 2])>;

/// The resize of `inst` to `cell` in `r`, evaluated and then committed: the answer, and per
/// endpoint whose slack the cone or the commit changes the two changes (cone, commit).
fn judged(r: &mut Rig, inst: &str, cell: &str) -> (crate::incr::cone::Delta, Changes) {
    let job = craft_kernel::Job::new(None);
    let to = {
        let snap = r.db.snapshot();
        snap.design.libs.as_ref().unwrap().cell(cell).unwrap()
    };
    let mv = crate::incr::cone::Move::Resize {
        inst: inst_named(&r.db, inst),
        to,
    };
    let before = slacks_of(&mut r.t);
    let d = r.t.evaluate_here(&mv, 1000, &job).unwrap();
    assert_eq!(slacks_of(&mut r.t), before, "the cone changed the timer");
    let mut out: Changes = (d.endpoints.iter())
        .map(|&(v, x)| (r.t.name(v), (x, [0.0; 2])))
        .collect();
    r.resize(inst, cell);
    r.sync().unwrap();
    r.t.update(&job).unwrap();
    for (n, s) in slacks_of(&mut r.t) {
        let old = before[&n];
        let real = [0, 1].map(|k| {
            if s[k].is_finite() {
                s[k] - old[k] + 0.0
            } else {
                0.0
            }
        });
        if real != [0.0; 2] || out.contains_key(&n) {
            out.entry(n).or_insert(([0.0; 2], [0.0; 2])).1 = real;
        }
    }
    (d, out)
}

/// [`DATA_INSTS`] behind an inverter `u_r`, so the load of the net of the registers has a driver
/// that it slows.
const ROOT_INSTS: Insts<'static> = &[
    ("u_r", "INV", &[("A", "n_clk"), ("Y", "n_r")]),
    ("u_i1", "INV", &[("A", "n_r"), ("Y", "n1")]),
    ("u_i3", "INV", &[("A", "n_r"), ("Y", "n3")]),
    ("u_ff1", "DFF", &[("CK", "n_r"), ("D", "n_d"), ("Q", "n_q")]),
    ("u_ff2", "DFF", &[("CK", "n_r"), ("D", "n1"), ("Q", "n_o")]),
    ("u_ff3", "DFF", &[("CK", "n3"), ("D", "n_q"), ("Q", "n_q3")]),
];

const DATA_OUT: &str = "set_output_delay 0 -clock clk [get_ports {mon dout}]\n\
                        set_input_delay 0 -clock clk [get_ports din]\n";

/// A register on the net that also leads to a pin where its clock is data, resized to a cell that
/// puts the same load on that net: the cone gives the commit bit for bit, with and without wires.
#[test]
fn a_register_on_the_way_with_the_same_clock_pin_is_evaluated_exactly() {
    for wire in ["none", "steiner"] {
        let mut r = Rig::build(libs_data(), ROOT_INSTS, DATA_PORTS, DATA_OUT, true, wire);
        let (d, got) = judged(&mut r, "u_ff1", "DFF3");
        assert!(!d.clock_held && !d.truncated, "{wire}: {d:?}");
        assert!(got.contains_key("u_ff3/D"), "{wire}: {got:?}");
        for (n, (cone, real)) in &got {
            assert_eq!(
                cone.map(f64::to_bits),
                real.map(f64::to_bits),
                "{wire}: {n}"
            );
        }
        let s = r.t.cone_stats();
        assert_eq!(
            (s.evaluated, s.disagreed, s.clock_held),
            (1, 0, 0),
            "{wire}: {s:?}"
        );
    }
}

/// The same with a cell that loads the net more: the answer says that the clock as data is held.
/// Every endpoint but those behind a start has the change of the commit bit for bit; the driver of
/// the net is slower in the commit, so the starts move there and the cone does not show it. The
/// sample is counted apart and is no disagreement.
#[test]
fn a_register_on_the_way_with_another_clock_pin_holds_the_clock_as_data() {
    let mut r = Rig::new(libs_data(), ROOT_INSTS, DATA_PORTS, DATA_OUT);
    let (d, got) = judged(&mut r, "u_ff1", "DFF2");
    assert!(d.clock_held && !d.truncated, "{d:?}");
    let starts = ["mon", "u_ff2/D"];
    let mut moved = 0;
    for (n, (cone, real)) in &got {
        if starts.contains(&n.as_str()) {
            assert_eq!(*cone, [0.0; 2], "{n} is behind a start and is held");
            moved += usize::from(*real != [0.0; 2]);
        } else {
            assert_eq!(cone.map(f64::to_bits), real.map(f64::to_bits), "{n}");
        }
    }
    assert_eq!(moved, 2, "the commit moves no start: {got:?}");
    assert!(got.keys().any(|n| !starts.contains(&n.as_str())), "{got:?}");
    let s = r.t.cone_stats();
    assert_eq!((s.evaluated, s.disagreed, s.clock_held), (1, 0, 1), "{s:?}");
}

/// `u_ff1` and the clock as data behind `u_i1` meet in the gate `u_g`, ahead of `u_ff2`.
const JOIN: Insts<'static> = &[
    ("u_r", "INV", &[("A", "n_clk"), ("Y", "n_r")]),
    ("u_i1", "INV", &[("A", "n_r"), ("Y", "n1")]),
    ("u_ff1", "DFF", &[("CK", "n_r"), ("D", "n_d"), ("Q", "n_q")]),
    ("u_g", "OR2", &[("A", "n_q"), ("B", "n1"), ("Y", "n_g")]),
    ("u_ff2", "DFF", &[("CK", "n_r"), ("D", "n_g"), ("Q", "n_o")]),
];

/// A commit that differs from a held answer at an endpoint the cone reached is no disagreement:
/// `u_g` joins the register with the clock as data, so the endpoint behind it has both.
#[test]
fn a_held_answer_is_never_a_disagreement() {
    let mut r = Rig::new(
        libs_data(),
        JOIN,
        PORTS,
        "set_input_delay 0 -clock clk [get_ports din]\n",
    );
    // The clock rises at `n1` half a period before the registers are clocked, so the start sets
    // the slack of the rise.
    let (d, got) = judged(&mut r, "u_ff1", "DFF2");
    assert!(d.clock_held, "{d:?}");
    assert!(
        got.get("u_ff2/D").is_some_and(|(cone, real)| cone != real),
        "{got:?}"
    );
    let s = r.t.cone_stats();
    assert_eq!((s.evaluated, s.disagreed, s.clock_held), (1, 0, 1), "{s:?}");
}

/// A cell of the way itself stays refused: the inverter the clock passes, the register whose data
/// pin it is data at, and the divider that drives a generated clock.
#[test]
fn a_cell_of_the_way_is_refused() {
    let job = craft_kernel::Job::new(None);
    for (insts, ports, sdc, inst, cell) in [
        (DATA_INSTS, DATA_PORTS, "", "u_i1", "INV2"),
        (DATA_INSTS, DATA_PORTS, "", "u_ff2", "DFF2"),
        (GEN_INSTS, GEN_PORTS, DIV_SDC, "u_div", "DFF2"),
    ] {
        let mut r = Rig::new(libs_data(), insts, ports, sdc);
        let to = {
            let snap = r.db.snapshot();
            snap.design.libs.as_ref().unwrap().cell(cell).unwrap()
        };
        let mv = crate::incr::cone::Move::Resize {
            inst: inst_named(&r.db, inst),
            to,
        };
        let e = r.t.evaluate_here(&mv, 1000, &job).unwrap_err();
        assert_eq!(e.code().as_str(), "TIM0615", "{inst}: {}", e.message);
        assert!(
            e.message.contains(&format!("instance `{inst}`")),
            "{}",
            e.message
        );
    }
}

/// An instance of [`Insts`]: its name, its cell and its pins with their nets.
type Inst = (
    &'static str,
    &'static str,
    &'static [(&'static str, &'static str)],
);

/// `n` registers on the net of the clock port, each on data nets of its own, and with `way` an
/// inverter from that net to an output port. Every check is off.
fn star(n: usize, way: bool, wire: &str) -> Rig {
    let text = |s: String| -> &'static str { Box::leak(s.into_boxed_str()) };
    let mut insts: Vec<Inst> = (0..n)
        .map(|i| {
            let pins: &'static [(&str, &str)] = Box::leak(Box::new([
                ("CK", "n_clk"),
                ("D", text(format!("d{i}"))),
                ("Q", text(format!("q{i}"))),
            ]));
            (text(format!("f{i}")), "DFF", pins)
        })
        .collect();
    let mut ports = vec![
        ("clk", PortDir::Input, "n_clk"),
        ("din", PortDir::Input, "d0"),
        ("dout", PortDir::Output, "q0"),
    ];
    if way {
        insts.push(("u_i1", "INV", &[("A", "n_clk"), ("Y", "n1")]));
        ports.push(("mon", PortDir::Output, "n1"));
    }
    Rig::build(libs_data(), &insts, &ports, "", false, wire)
}

/// What the sync of a resize of register `f0` of [`star`] and the update after it did: the
/// statistics of the timer, and the wire models the estimator built and gave from its entries.
fn work_of_a_resize(r: &mut Rig) -> (crate::incr::IncrStats, (u64, u64)) {
    let p0 = r.t.para_stats();
    r.resize("f0", "DFF2");
    r.sync().unwrap();
    r.t.update(&craft_kernel::Job::new(None)).unwrap();
    let p = r.t.para_stats();
    let wires = (
        p.nets_rebuilt - p0.nets_rebuilt,
        p.nets_reused - p0.nets_reused,
    );
    (r.t.incr_stats(), wires)
}

/// The sync of a resize of one register on the net of an ideal clock that is data nowhere does the
/// same work whatever the number of registers on the net: no pre-pass, no wire model of the
/// net, the vertices and endpoints of the one register. With an inverter from the net to a port
/// it runs the pre-pass once, over the way to that port, and asks for no wire model more.
#[test]
fn a_resize_on_an_ideal_clock_net_without_a_start_costs_no_clock_work() {
    let (few, wires) = work_of_a_resize(&mut star(20, false, "steiner"));
    assert_eq!(
        (
            few.rebuilds,
            few.clock_updates,
            few.clock_refreshes,
            few.clock_marks
        ),
        (0, 0, 0, 0),
        "{few:?}"
    );
    // The net of its data pin has another load; the net of its output is as it was.
    assert_eq!(wires.0, 1, "{wires:?}");
    assert!(few.forward > 0 && few.forward < 10, "{few:?}");
    assert_eq!(
        work_of_a_resize(&mut star(200, false, "steiner")),
        (few, wires)
    );
    let way = work_of_a_resize(&mut star(20, true, "steiner"));
    assert_eq!(
        (way.0.clock_updates, way.0.clock_refreshes),
        (1, 1),
        "{way:?}"
    );
    assert_eq!(way.1, wires, "the clock net has a wire model");
    assert_eq!(work_of_a_resize(&mut star(200, true, "steiner")), way);
}

/// With Steiner wires the nets of an ideal clock have none, also on the way to a start: the clock
/// starts as data with the bits it has without wires, and the data behind it has its wires.
/// Moving a register that loads the root net changes no clock time.
#[test]
fn the_way_of_an_ideal_clock_has_no_wires() {
    let build = |wire| Rig::build(libs_data(), JOIN, PORTS, "", true, wire);
    let (mut bare, mut wired) = (build("none"), build("steiner"));
    let start = pin_bits(&mut bare.t, "u_g/B");
    assert_eq!(pin_bits(&mut wired.t, "u_g/B"), start);
    for data in ["u_g/Y", "u_ff2/D"] {
        assert_ne!(
            pin_bits(&mut wired.t, data),
            pin_bits(&mut bare.t, data),
            "{data}"
        );
    }
    let nets = &wired.t.wire.as_ref().unwrap().nets;
    let modelled: Vec<String> = (nets.iter().enumerate())
        .filter(|(_, m)| m.is_some())
        .map(|(n, _)| wired.t.src.names().net(wired.t.graph.nets.name_id[n]))
        .collect();
    for clock in ["n_clk", "n_r", "n1"] {
        assert!(!modelled.contains(&clock.to_owned()), "{modelled:?}");
    }
    assert!(modelled.contains(&"n_g".to_owned()), "{modelled:?}");
    let times = |t: &Timer| format!("{:?}", t.sv[0].ct);
    let before = times(&wired.t);
    wired.place("u_ff1", 190_000);
    wired.sync().unwrap();
    assert_eq!(times(&wired.t), before);
    let s = wired.t.incr_stats();
    assert_eq!((s.rebuilds, s.clock_marks), (0, 0), "{s:?}");
    assert_eq!(pin_bits(&mut wired.t, "u_g/B"), start);
    wired.assert_fresh();
}
