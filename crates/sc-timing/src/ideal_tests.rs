//! Tests of `set_ideal_network` through the timer, on the hand library of `timer_tests`: a reset
//! through a buffer tree and an AND to the reset pins of registers.

use craft_api::diag::{Diagnostic, Severity};
use craft_db::PortDir;

use crate::codes::{IDEAL_NET_NO_DRIVER, IDEAL_NET_PROPAGATE, IDEAL_STOPS};
use crate::timer::Timer;
use crate::timer::tests::{HEAD, SC, at, close2, design, knobs, late, timer, timer_with};
use crate::types::El;

/// `rst -> inv u_i1 -> inv u_i2 -> and u_and <- inv u_i3 <- u_i1`, then the AND drives the
/// reset pin of the register `u_f1` and the data pin of the register `u_f2`, whose output goes
/// through the inverter `u_i4` to `dout`. `u_a2` takes a data input `din` and `n_r2`: a gate
/// with a timed input, so it is not in the network.
fn reset_tree() -> craft_db::Snapshot {
    design(
        &[
            ("u_i1", "INV", &[("A", "n_rst"), ("Y", "n_r1")]),
            ("u_i2", "INV", &[("A", "n_r1"), ("Y", "n_r2")]),
            ("u_i3", "INV", &[("A", "n_r1"), ("Y", "n_r3")]),
            (
                "u_and",
                "AND2",
                &[("A", "n_r2"), ("B", "n_r3"), ("Y", "n_rg")],
            ),
            (
                "u_f1",
                "DFFR",
                &[
                    ("CK", "n_clk"),
                    ("D", "n_din"),
                    ("RB", "n_rg"),
                    ("Q", "n_q1"),
                ],
            ),
            (
                "u_f2",
                "DFF",
                &[("CK", "n_clk"), ("D", "n_rg"), ("Q", "n_q2")],
            ),
            ("u_i4", "INV", &[("A", "n_q2"), ("Y", "n_o")]),
            (
                "u_l",
                "LAT",
                &[("G", "n_clk"), ("D", "n_rg"), ("Q", "n_ql")],
            ),
            ("u_i5", "INV", &[("A", "n_ql"), ("Y", "n_o2")]),
            (
                "u_a2",
                "AND2",
                &[("A", "n_r2"), ("B", "n_din"), ("Y", "n_mix")],
            ),
            (
                "u_f3",
                "DFF",
                &[("CK", "n_clk"), ("D", "n_mix"), ("Q", "n_q3")],
            ),
        ],
        &[
            ("clk", PortDir::Input, "n_clk"),
            ("din", PortDir::Input, "n_din"),
            ("rst", PortDir::Input, "n_rst"),
            ("dout", PortDir::Output, "n_o"),
            ("q1", PortDir::Output, "n_q1"),
            ("q3", PortDir::Output, "n_q3"),
            ("o2", PortDir::Output, "n_o2"),
        ],
    )
}

const DELAYS: &str = "set_input_delay 100 -clock clk [get_ports rst]\n\
                      set_input_delay 0 -clock clk [get_ports din]\n";

fn run(extra: &str) -> (Timer, Vec<Diagnostic>) {
    timer(&reset_tree(), &format!("{HEAD}{DELAYS}{extra}"))
}

fn ideal(t: &mut Timer, pin: &str) -> bool {
    let v = at(t, pin);
    t.clock_net().in_ideal_net(v)
}

fn slew_late(t: &mut Timer, pin: &str) -> [f64; 2] {
    let v = at(t, pin);
    let s = t.slew(v, SC).unwrap();
    s[El::Late.idx()]
}

/// A reset the SDC marks ideal reaches the register pins with the arrival of the port and slew 0,
/// through the buffers and the AND.
#[test]
fn an_ideal_reset_times_its_register_pins_with_zero_delay() {
    let (mut t, d) = run("set_ideal_network [get_ports rst]\n");
    for pin in ["u_i1/Y", "u_i2/Y", "u_and/Y", "u_f1/RB", "u_f2/D"] {
        close2(late(&mut t, pin), [100.0, 100.0]);
        close2(slew_late(&mut t, pin), [0.0, 0.0]);
    }
    // A gate with a timed input is not in the network: it is timed.
    assert!(late(&mut t, "u_a2/Y")[0] > 100.0);
    assert!(slew_late(&mut t, "u_a2/Y")[0] > 0.0);
    // The network stops at the registers: behind them the paths are timed normally.
    assert!(late(&mut t, "u_i4/Y")[0] > late(&mut t, "u_f2/Q")[0]);
    assert!(!ideal(&mut t, "u_f2/Q"));
    assert!(!ideal(&mut t, "u_a2/Y"));
    // Nor does it go through the data to output arc of a latch.
    assert!(ideal(&mut t, "u_l/D"));
    assert!(!ideal(&mut t, "u_l/Q"));
    let stop = d
        .iter()
        .find(|d| d.code().as_str() == IDEAL_STOPS.as_str())
        .expect("the stop note");
    assert_eq!(stop.severity(), Severity::Note);
    assert!(stop.message.contains("u_f2/D"), "{}", stop.message);
}

/// A reset that the SDC does not mark is timed: the cells add delay and slew.
#[test]
fn an_unmarked_reset_is_timed_normally() {
    let (mut t, d) = run("");
    assert!(late(&mut t, "u_i1/Y")[0] > 100.0);
    assert!(late(&mut t, "u_f1/RB")[0] > late(&mut t, "u_i1/Y")[0]);
    assert!(slew_late(&mut t, "u_f1/RB")[0] > 0.0);
    assert!(!ideal(&mut t, "u_f1/RB"));
    assert!(d.iter().all(|d| d.code().as_str() != IDEAL_STOPS.as_str()));
}

/// `-no_propagate` makes the net of the port ideal and goes no further.
#[test]
fn no_propagate_stops_after_the_first_net() {
    // The slew of the port is not seen at the load pin of its ideal net.
    let (mut t, _) = run("set_input_transition 50 [get_ports rst]\n\
         set_ideal_network -no_propagate [get_ports rst]\n");
    close2(slew_late(&mut t, "rst"), [50.0, 50.0]);
    let a = at(&mut t, "u_i1/A");
    assert!(t.clock_net().in_ideal_net(a));
    close2(late(&mut t, "u_i1/A"), [100.0, 100.0]);
    close2(slew_late(&mut t, "u_i1/A"), [0.0, 0.0]);
    assert!(!ideal(&mut t, "u_i1/Y"));
    assert!(late(&mut t, "u_i1/Y")[0] > 100.0);
    assert!(slew_late(&mut t, "u_i1/Y")[0] > 0.0);
}

/// A `-no_propagate` source inside the walk of a propagating one does not cut it.
#[test]
fn a_no_propagate_net_does_not_stop_another_source() {
    let (mut t, _) = run("set_ideal_network -no_propagate [get_nets n_r1]\n\
         set_ideal_network [get_ports rst]\n");
    for pin in ["u_i2/Y", "u_and/Y", "u_f1/RB"] {
        assert!(ideal(&mut t, pin), "{pin}");
    }
}

/// A net without `-no_propagate` is taken with it and warned; a net is named by its driver.
#[test]
fn a_net_is_taken_as_no_propagate_with_a_warning() {
    let (mut t, d) = run("set_ideal_network [get_nets n_r1]\n");
    let w = d
        .iter()
        .find(|d| d.code().as_str() == IDEAL_NET_PROPAGATE.as_str())
        .expect("the warning");
    assert_eq!(w.severity(), Severity::Warning);
    assert!(w.message.contains("n_r1"), "{}", w.message);
    assert!(ideal(&mut t, "u_i2/A"));
    assert!(!ideal(&mut t, "u_i2/Y"));
    // With the option there is no warning.
    let (_, d) = run("set_ideal_network -no_propagate [get_nets n_r1]\n");
    assert!(
        d.iter()
            .all(|d| d.code().as_str() != IDEAL_NET_PROPAGATE.as_str())
    );
}

/// A net with no driver makes nothing ideal and is warned.
#[test]
fn a_net_without_a_driver_is_warned() {
    let snap = design(
        &[("u_i1", "INV", &[("A", "n_float"), ("Y", "n_o")])],
        &[
            ("clk", PortDir::Input, "n_clk"),
            ("dout", PortDir::Output, "n_o"),
        ],
    );
    let (t, d) = timer_with(
        &snap,
        &format!("{HEAD}set_ideal_network -no_propagate [get_nets n_float]\n"),
        &knobs(),
    )
    .unwrap();
    let w = d
        .iter()
        .find(|d| d.code().as_str() == IDEAL_NET_NO_DRIVER.as_str())
        .expect("the warning");
    assert!(w.message.contains("n_float"), "{}", w.message);
    assert_eq!(t.clock_net().ideal_net.count(), 0);
}
