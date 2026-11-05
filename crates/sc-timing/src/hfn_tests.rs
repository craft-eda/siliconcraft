//! Tests of the capped load of high-fanout nets on the hand library of `timer_tests`: an
//! inverter has an input capacitance of 2 fF, and `inv_d` is exact for any load.

use sc_api::diag::Diagnostic;
use sc_db::{PortDir, Snapshot};
use sc_kernel::Job;

use crate::codes::{HFN_CAPPED, HFN_EFFORT, HFN_NO_BUFFER};
use crate::knobs::{HfnKnobs, WireKnobs};
use crate::source::netlist::NetlistSource;
use crate::timer::Timer;
use crate::timer::tests::{HEAD, close2, design, inv_d, knobs, late, parse};

const SDC: &str = "set_input_delay 100 -clock clk [get_ports din]\n\
                   set_input_transition 20 [get_ports din]\n";

fn sdc() -> String {
    format!("{HEAD}{SDC}")
}

type Inst = (String, &'static str, Vec<(String, String)>);

fn inv(name: &str, a: &str, y: &str) -> Inst {
    (
        name.to_owned(),
        "INV",
        vec![
            ("A".to_owned(), a.to_owned()),
            ("Y".to_owned(), y.to_owned()),
        ],
    )
}

fn snap_of(insts: &[Inst]) -> Snapshot {
    let pins: Vec<Vec<(&str, &str)>> = insts
        .iter()
        .map(|(_, _, p)| p.iter().map(|(a, b)| (a.as_str(), b.as_str())).collect())
        .collect();
    let list: Vec<_> = insts
        .iter()
        .zip(&pins)
        .map(|((n, c, _), p)| (n.as_str(), *c, p.as_slice()))
        .collect();
    design(
        &list,
        &[
            ("clk", PortDir::Input, "n_clk"),
            ("din", PortDir::Input, "n0"),
        ],
    )
}

/// `din -> g0 -> n1 -> k sinks (inverters)`.
fn fanout(k: usize) -> Snapshot {
    let mut v = vec![inv("g0", "n0", "n1")];
    for i in 0..k {
        v.push(inv(&format!("s{i}"), "n1", &format!("o{i}")));
    }
    snap_of(&v)
}

fn hfn(mode: &str, threshold: i64, pin_cap: f64) -> HfnKnobs {
    HfnKnobs {
        threshold,
        pin_cap,
        mode: mode.to_owned(),
    }
}

fn build(snap: &Snapshot, h: &HfnKnobs) -> Result<(Timer, Vec<Diagnostic>), Diagnostic> {
    build_with(snap, h, "")
}

fn build_with(
    snap: &Snapshot,
    h: &HfnKnobs,
    extra: &str,
) -> Result<(Timer, Vec<Diagnostic>), Diagnostic> {
    Timer::with_source(
        Box::new(NetlistSource::new(snap).unwrap()),
        &sc_db::DesignPlacement::new(snap),
        &mut crate::para::Estimator::new(),
        snap.design.libs.as_deref().unwrap(),
        &parse(&format!("{}{extra}", sdc())),
        &knobs(),
        &WireKnobs::default(),
        h,
        &Job::new(None),
    )
}

fn capped(d: &[Diagnostic]) -> Vec<&Diagnostic> {
    d.iter()
        .filter(|d| d.code().as_str() == HFN_CAPPED.as_str())
        .collect()
}

fn g0(t: &mut Timer) -> [f64; 2] {
    late(t, "g0/Y")
}

fn at_load(c: f64) -> [f64; 2] {
    [100.0 + inv_d(true, 20.0, c), 100.0 + inv_d(false, 20.0, c)]
}

#[test]
fn a_net_below_the_threshold_is_not_capped() {
    let (mut t, d) = build(&fanout(3), &hfn("cap", 4, 1.0)).unwrap();
    assert!(capped(&d).is_empty(), "{d:?}");
    close2(g0(&mut t), at_load(6.0));
}

#[test]
fn a_net_at_the_threshold_gets_the_capped_load_and_one_note() {
    let (mut t, d) = build(&fanout(4), &hfn("cap", 4, 1.0)).unwrap();
    // 4 sinks of 2 fF are 8 fF; the cap is 4 * 1 fF.
    close2(g0(&mut t), at_load(4.0));
    let n = capped(&d);
    assert_eq!(n.len(), 1, "{d:?}");
    let m = &n[0].message;
    assert!(m.contains("`n1`") && m.contains("4 load terminals"), "{m}");
    assert!(
        m.contains("capped load 4 fF") && m.contains("real load 8 fF"),
        "{m}"
    );
}

#[test]
fn the_cap_only_lowers_a_load() {
    // 4 sinks of 2 fF are 8 fF: a cap of 12 fF leaves the real load, and no wire is added.
    let (mut t, d) = build(&fanout(4), &hfn("cap", 4, 3.0)).unwrap();
    close2(g0(&mut t), at_load(8.0));
    assert_eq!(capped(&d).len(), 1);
}

#[test]
fn mode_off_is_bit_identical_to_the_plain_timer() {
    let snap = fanout(6);
    let (mut a, da) = build(&snap, &HfnKnobs::default()).unwrap();
    let (mut b, db) = build(&snap, &hfn("off", 2, 1.0)).unwrap();
    assert!(capped(&da).is_empty() && capped(&db).is_empty());
    assert_eq!(da.len(), db.len());
    let (x, y) = (g0(&mut a), g0(&mut b));
    assert_eq!(x.map(f64::to_bits), y.map(f64::to_bits));
    close2(x, at_load(12.0));
}

#[test]
fn clock_nets_are_not_capped() {
    // Four flops on one clock net: the clock net has four sinks and is not capped.
    let snap = design(
        &[
            ("f0", "DFF", &[("CK", "n_clk"), ("D", "d0"), ("Q", "q0")]),
            ("f1", "DFF", &[("CK", "n_clk"), ("D", "d1"), ("Q", "q1")]),
            ("f2", "DFF", &[("CK", "n_clk"), ("D", "d2"), ("Q", "q2")]),
            ("f3", "DFF", &[("CK", "n_clk"), ("D", "d3"), ("Q", "q3")]),
        ],
        &[
            ("clk", PortDir::Input, "n_clk"),
            ("din", PortDir::Input, "d0"),
            ("p1", PortDir::Input, "d1"),
            ("p2", PortDir::Input, "d2"),
            ("p3", PortDir::Input, "d3"),
        ],
    );
    let (_, d) = build(&snap, &hfn("cap", 4, 1.0)).unwrap();
    assert!(capped(&d).is_empty(), "{d:?}");
    // The same threshold caps a data net of the same width.
    let (_, d) = build(&fanout(4), &hfn("cap", 4, 1.0)).unwrap();
    assert_eq!(capped(&d).len(), 1);
}

#[test]
fn ideal_nets_are_never_capped() {
    // The net `n1` is at the threshold; marked ideal it keeps its real load and gets no note.
    let h = hfn("cap", 4, 1.0);
    let (_, d) = build(&fanout(4), &h).unwrap();
    assert_eq!(capped(&d).len(), 1, "{d:?}");
    let (mut t, d) = build_with(
        &fanout(4),
        &h,
        "set_ideal_network -no_propagate [get_nets n1]\n",
    )
    .unwrap();
    assert!(capped(&d).is_empty(), "{d:?}");
    close2(g0(&mut t), at_load(8.0));
}

#[test]
fn notes_come_once_per_net_in_net_order() {
    // Two wide nets, `n1` and `m1`, created in this order.
    let mut v = vec![inv("g0", "n0", "n1"), inv("h0", "n0", "m1")];
    for i in 0..3 {
        v.push(inv(&format!("a{i}"), "n1", &format!("oa{i}")));
    }
    for i in 0..3 {
        v.push(inv(&format!("b{i}"), "m1", &format!("ob{i}")));
    }
    let (mut t, d) = build(&snap_of(&v), &hfn("cap", 3, 1.0)).unwrap();
    let n = capped(&d);
    assert_eq!(n.len(), 2, "{d:?}");
    assert!(n[0].message.contains("`n1`"), "{}", n[0].message);
    assert!(n[1].message.contains("`m1`"), "{}", n[1].message);
    // Updates add no note.
    t.update_full(&Job::new(None)).unwrap();
    assert_eq!(capped(t.build_notes()).len(), 2);
    assert_eq!(capped(t.notes().unwrap()).len(), 0);
}

#[test]
fn mode_effort_is_refused() {
    let e = build(&fanout(4), &hfn("effort", 4, 1.0)).err().unwrap();
    assert_eq!(e.code().as_str(), HFN_EFFORT.as_str());
}

#[test]
fn pin_cap_zero_needs_a_buffer_in_the_library() {
    // The hand library has no buffer: no silent default, a diagnostic.
    let e = build(&fanout(4), &hfn("cap", 4, 0.0)).err().unwrap();
    assert_eq!(e.code().as_str(), HFN_NO_BUFFER.as_str());
}
