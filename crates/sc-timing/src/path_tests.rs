//! Tests of paths, summaries and cones on the hand-computed designs of `timer_tests`.
//!
//! The expected numbers come from the linear formulas of that library, never from the timer.

#![allow(
    clippy::float_cmp,
    clippy::many_single_char_names,
    clippy::assert_is_empty,
    clippy::items_after_statements,
    reason = "hand values and short names in numeric tests"
)]

use sc_api::diag::Severity;
use sc_db::PortDir;
use sc_kernel::run_at;

use super::*;
use crate::knobs::TimingKnobs;
use crate::timer::tests::{
    HEAD, IO, SC, at, ckq_d, ckq_s, close, design, hold, inv_d, inv_s, knobs, only, reg_to_reg,
    setup, timer, timer_with,
};

const LATE: PathFilter = PathFilter {
    clock: None,
    endpoint: None,
    through: None,
    tag: None,
    el: El::Late,
};

const EARLY: PathFilter = PathFilter {
    el: El::Early,
    ..LATE
};

fn names(p: &Path) -> Vec<String> {
    p.points.iter().map(|x| x.name.clone()).collect()
}

/// The hand values of `reg_to_reg`: arrival and slew at `u_ff2/D` by endpoint edge, and the
/// arrival and slew at `u_ff1/Q` by edge (the opposite edge of the endpoint's).
struct Hand {
    q_at: [f64; 2],
    q_slew: [f64; 2],
    d_at: [f64; 2],
    d_slew: [f64; 2],
}

fn hand() -> Hand {
    let q_at = [ckq_d(true, 0.0, 2.0), ckq_d(false, 0.0, 2.0)];
    let q_slew = [ckq_s(true, 2.0), ckq_s(false, 2.0)];
    // The inverter drives the D pin of ff2 (1.5 fF); the output edge is the opposite of the input.
    Hand {
        q_at,
        q_slew,
        d_at: [
            q_at[1] + inv_d(true, q_slew[1], 1.5),
            q_at[0] + inv_d(false, q_slew[0], 1.5),
        ],
        d_slew: [inv_s(true, q_slew[1], 1.5), inv_s(false, q_slew[0], 1.5)],
    }
}

#[test]
fn a_setup_path_has_the_hand_values_at_every_point() {
    let snap = reg_to_reg("DFF");
    let (mut t, _) = timer(&snap, &format!("{HEAD}{IO}"));
    let h = hand();
    let d2 = at(&mut t, "u_ff2/D");
    let paths = t
        .critical_paths(
            crate::types::Scenario(0),
            1,
            &PathFilter {
                endpoint: Some(d2),
                ..LATE
            },
        )
        .unwrap();
    assert_eq!(paths.len(), 1);
    let p = &paths[0];
    // The worst edge at the endpoint.
    let slack = [
        1000.0 - setup(true, h.d_slew[0], 0.0) - h.d_at[0],
        1000.0 - setup(false, h.d_slew[1], 0.0) - h.d_at[1],
    ];
    let rf = usize::from(slack[1] < slack[0]);
    assert_eq!(p.rf, Rf::ALL[rf]);
    close(p.slack, slack[rf]);
    close(p.arrival, h.d_at[rf]);
    close(p.required, 1000.0 - setup(rf == 0, h.d_slew[rf], 0.0));
    assert_eq!(
        names(p),
        [
            "u_ff1/CK", "u_ff1/Q", "n_q1", "u_inv/A", "u_inv/Y", "n_q1b", "u_ff2/D"
        ]
    );
    let kinds: Vec<_> = p.points.iter().map(|x| x.kind).collect();
    use PointKind::{Net, Pin};
    assert_eq!(kinds, [Pin, Pin, Net, Pin, Pin, Net, Pin]);
    // The edge at the inverter output is the endpoint's; everything before it is the opposite.
    let (out_rf, in_rf) = (Rf::ALL[rf], Rf::ALL[1 - rf]);
    let rfs: Vec<_> = p.points.iter().map(|x| x.rf).collect();
    assert_eq!(rfs, [Rf::Rise, in_rf, in_rf, in_rf, out_rf, out_rf, out_rf]);
    let at_ = [
        0.0,
        h.q_at[1 - rf],
        h.q_at[1 - rf],
        h.q_at[1 - rf],
        h.d_at[rf],
        h.d_at[rf],
        h.d_at[rf],
    ];
    let incr = [
        0.0,
        h.q_at[1 - rf],
        0.0,
        0.0,
        h.d_at[rf] - h.q_at[1 - rf],
        0.0,
        0.0,
    ];
    for (i, pt) in p.points.iter().enumerate() {
        close(pt.at, at_[i]);
        close(pt.incr, incr[i]);
    }
    close(p.points[0].slew, 0.0);
    close(p.points[1].slew, h.q_slew[1 - rf]);
    close(p.points[4].slew, h.d_slew[rf]);
    // Fanout and load sit on the pins that drive a net.
    assert_eq!(p.points[1].fanout, Some(1));
    close(p.points[1].cap.unwrap(), 2.0);
    assert_eq!(p.points[4].fanout, Some(1));
    close(p.points[4].cap.unwrap(), 1.5);
    for i in [0, 2, 3, 5, 6] {
        assert_eq!((p.points[i].fanout, p.points[i].cap), (None, None), "{i}");
    }
    assert_eq!(p.points[0].cell.as_deref(), Some("DFF"));
    assert_eq!(p.points[2].cell, None);
    // The launch side.
    let l = &p.launch;
    assert_eq!(l.kind, StartKind::Register(Rf::Rise));
    assert_eq!((l.name.as_str(), l.clock_name.as_str()), ("u_ff1", "clk"));
    assert_eq!((l.edge, l.clock_time, l.latency), (Rf::Rise, 0.0, 0.0));
    assert_eq!(l.ext_delay, None);
    assert_eq!(l.start, p.points[0].vertex);
    // The capture side: the next rising edge, no latency, no uncertainty.
    let c = p.capture.as_ref().unwrap();
    assert_eq!(c.kind, EndKind::FlopD);
    assert_eq!((c.name.as_str(), c.clock_name.as_str()), ("u_ff2", "clk"));
    let cap = &c.capture;
    assert_eq!(cap.edge, Rf::Rise);
    assert_eq!(cap.label, crate::checks::flop::CheckLabel::LibSetup);
    close(cap.edge_time, 1000.0);
    close(cap.latency, 0.0);
    close(cap.unc_delta, 0.0);
    close(cap.check_delta, -setup(rf == 0, h.d_slew[rf], 0.0));
    close(cap.required, p.required);
}

#[test]
fn a_hold_path_is_the_early_one_and_its_slack_is_arrival_minus_required() {
    let snap = reg_to_reg("DFF");
    let (mut t, _) = timer(&snap, &format!("{HEAD}{IO}"));
    let h = hand();
    let d2 = at(&mut t, "u_ff2/D");
    let p = t
        .critical_paths(
            crate::types::Scenario(0),
            1,
            &PathFilter {
                endpoint: Some(d2),
                ..EARLY
            },
        )
        .unwrap()
        .remove(0);
    let slack = [
        h.d_at[0] - hold(true, h.d_slew[0]),
        h.d_at[1] - hold(false, h.d_slew[1]),
    ];
    let rf = usize::from(slack[1] < slack[0]);
    assert_eq!(p.el, El::Early);
    assert_eq!(p.rf, Rf::ALL[rf]);
    close(p.slack, slack[rf]);
    close(p.required, hold(rf == 0, h.d_slew[rf]));
    assert_eq!(
        p.capture.as_ref().unwrap().capture.label,
        crate::checks::flop::CheckLabel::LibHold
    );
    close(
        p.capture.as_ref().unwrap().capture.check_delta,
        hold(rf == 0, h.d_slew[rf]),
    );
    // The slack is the one the timer reads at the pin.
    let s = t.slack(d2, SC, El::Early).unwrap().unwrap();
    close(p.slack, s[0].min(s[1]));
}

#[test]
fn a_path_from_an_input_port_starts_at_the_port_with_its_input_delay() {
    let snap = reg_to_reg("DFF");
    let (mut t, _) = timer(&snap, &format!("{HEAD}{IO}"));
    let d1 = at(&mut t, "u_ff1/D");
    let p = t
        .critical_paths(
            crate::types::Scenario(0),
            1,
            &PathFilter {
                endpoint: Some(d1),
                ..LATE
            },
        )
        .unwrap()
        .remove(0);
    assert_eq!(names(&p), ["din", "n_d", "u_ff1/D"]);
    let l = &p.launch;
    assert_eq!(l.kind, StartKind::InputPort);
    assert_eq!((l.name.as_str(), l.ext_delay), ("din", Some(100.0)));
    assert_eq!(l.cell, None);
    close(l.clock_time, 0.0);
    close(p.points[0].at, 100.0);
    close(p.points[0].slew, 20.0);
    close(p.points[0].incr, 0.0);
    close(p.points[2].at, 100.0);
    let want = 1000.0 - setup(p.rf == Rf::Rise, 20.0, 0.0) - 100.0;
    close(p.slack, want);
}

#[test]
fn a_path_to_an_output_port_is_captured_by_its_output_delay() {
    let snap = reg_to_reg("DFF");
    let (mut t, _) = timer(&snap, &format!("{HEAD}{IO}"));
    let dout = at(&mut t, "dout");
    let p = t
        .critical_paths(
            crate::types::Scenario(0),
            1,
            &PathFilter {
                endpoint: Some(dout),
                ..LATE
            },
        )
        .unwrap()
        .remove(0);
    assert_eq!(names(&p), ["u_ff2/CK", "u_ff2/Q", "n_o", "dout"]);
    assert_eq!(p.capture.as_ref().unwrap().kind, EndKind::Output);
    assert_eq!(p.capture.as_ref().unwrap().name, "dout");
    let cap = &p.capture.as_ref().unwrap().capture;
    assert_eq!(cap.label, crate::checks::flop::CheckLabel::OutputDelay);
    close(cap.check_delta, -50.0);
    close(p.required, 950.0);
    assert!(p.capture.as_ref().unwrap().cell.is_none());
}

#[test]
fn path_order_is_total() {
    let c = |slack: f64, src: u32, rf: Rf, tag: u32| Cand {
        slack,
        src,
        rf,
        tag: TagId(tag),
        ei: 0,
        slot: 0,
    };
    let mut v = [
        c(5.0, 1, Rf::Rise, 0),
        c(1.0, 9, Rf::Fall, 3),
        c(1.0, 9, Rf::Fall, 2),
        c(1.0, 9, Rf::Rise, 7),
        c(1.0, 4, Rf::Fall, 0),
        // A negative zero is a zero: only the tag orders these two.
        c(-0.0, 2, Rf::Rise, 5),
        c(0.0, 2, Rf::Rise, 4),
    ];
    v.sort_by(cmp_cand);
    let got: Vec<(f64, u32, Rf, u32)> = v
        .iter()
        .map(|x| (x.slack + 0.0, x.src, x.rf, x.tag.0))
        .collect();
    assert_eq!(
        got,
        [
            (0.0, 2, Rf::Rise, 4),
            (0.0, 2, Rf::Rise, 5),
            (1.0, 4, Rf::Fall, 0),
            (1.0, 9, Rf::Rise, 7),
            (1.0, 9, Rf::Fall, 2),
            (1.0, 9, Rf::Fall, 3),
            (5.0, 1, Rf::Rise, 0),
        ]
    );
}

/// Two flops fed by one input in the same way: their slacks are equal bit for bit.
#[test]
fn equal_slacks_are_ordered_by_endpoint_then_edge() {
    let snap = design(
        &[
            (
                "u_a",
                "DFF",
                &[("CK", "n_clk"), ("D", "n_d"), ("Q", "n_qa")],
            ),
            (
                "u_b",
                "DFF",
                &[("CK", "n_clk"), ("D", "n_d"), ("Q", "n_qb")],
            ),
        ],
        &[
            ("clk", PortDir::Input, "n_clk"),
            ("din", PortDir::Input, "n_d"),
        ],
    );
    let sdc = format!(
        "{HEAD}set_input_delay 100 -clock clk [get_ports din]\n\
         set_input_transition 20 [get_ports din]\n"
    );
    let k = TimingKnobs {
        paths_per_endpoint: 2,
        ..knobs()
    };
    let (mut t, _) = timer_with(&snap, &sdc, &k).unwrap();
    let paths = t
        .critical_paths(crate::types::Scenario(0), 10, &LATE)
        .unwrap();
    let got: Vec<(String, Rf)> = paths.iter().map(|p| (t.name(p.endpoint), p.rf)).collect();
    let worst = if setup(false, 20.0, 0.0) > setup(true, 20.0, 0.0) {
        Rf::Fall
    } else {
        Rf::Rise
    };
    let other = worst.flip();
    let s = |n: &str, rf| (n.to_owned(), rf);
    assert_eq!(
        got,
        [
            s("u_a/D", worst),
            s("u_b/D", worst),
            s("u_a/D", other),
            s("u_b/D", other),
        ]
    );
    assert_eq!(paths[0].slack.to_bits(), paths[1].slack.to_bits());
    assert!(paths[1].slack < paths[2].slack);
}

#[test]
fn paths_per_endpoint_limits() {
    let snap = reg_to_reg("DFF");
    let sdc = format!("{HEAD}{IO}");
    // One per endpoint: ff1/D, ff2/D and dout.
    let (mut t, _) = timer(&snap, &sdc);
    let one = t
        .critical_paths(crate::types::Scenario(0), 100, &LATE)
        .unwrap();
    let eps: Vec<String> = one.iter().map(|p| t.name(p.endpoint)).collect();
    let mut sorted = eps.clone();
    sorted.sort();
    assert_eq!(sorted, ["dout", "u_ff1/D", "u_ff2/D"]);
    assert!(one.windows(2).all(|w| w[0].slack <= w[1].slack));
    // Two per endpoint: the rising and the falling edge of each, so six in all.
    let k = TimingKnobs {
        paths_per_endpoint: 2,
        ..knobs()
    };
    let (mut t, _) = timer_with(&snap, &sdc, &k).unwrap();
    let two = t
        .critical_paths(crate::types::Scenario(0), 100, &LATE)
        .unwrap();
    assert_eq!(two.len(), 6);
    for e in ["dout", "u_ff1/D", "u_ff2/D"] {
        let rfs: Vec<Rf> = two
            .iter()
            .filter(|p| t.name(p.endpoint) == e)
            .map(|p| p.rf)
            .collect();
        assert_eq!(rfs.len(), 2, "{e}");
        assert_ne!(rfs[0], rfs[1], "{e}");
    }
    // A bound of `n` counts paths.
    assert_eq!(
        t.critical_paths(crate::types::Scenario(0), 4, &LATE)
            .unwrap()
            .len(),
        4
    );
    assert_eq!(
        t.critical_paths(crate::types::Scenario(0), 0, &LATE)
            .unwrap()
            .len(),
        0
    );
    // And the first four are the first four of the six.
    let four = t
        .critical_paths(crate::types::Scenario(0), 4, &LATE)
        .unwrap();
    assert_eq!(four, two[..4]);
}

/// `din -> u1 -> n1 -> u_a (flop) ; n1 -> u2 -> u_b (flop)`.
fn fork() -> sc_db::Snapshot {
    design(
        &[
            ("u1", "INV", &[("A", "n_d"), ("Y", "n1")]),
            ("u_a", "DFF", &[("CK", "n_clk"), ("D", "n1"), ("Q", "n_qa")]),
            ("u2", "INV", &[("A", "n1"), ("Y", "n2")]),
            ("u_b", "DFF", &[("CK", "n_clk"), ("D", "n2"), ("Q", "n_qb")]),
        ],
        &[
            ("clk", PortDir::Input, "n_clk"),
            ("din", PortDir::Input, "n_d"),
        ],
    )
}

#[test]
fn critical_paths_each_gives_the_same_paths_and_stops_at_a_sink_error() {
    let snap = fork();
    let sdc = format!(
        "{HEAD}set_input_delay 100 -clock clk [get_ports din]\n\
         set_input_transition 20 [get_ports din]\n"
    );
    let (mut t, _) = timer(&snap, &sdc);
    let whole = t
        .critical_paths(crate::types::Scenario(0), 10, &LATE)
        .unwrap();
    assert_eq!(whole.len(), 2);
    let mut got = Vec::new();
    let n = t
        .critical_paths_each(crate::types::Scenario(0), 10, &LATE, &mut |_, p| {
            got.push(p);
            Ok(())
        })
        .unwrap();
    assert_eq!(n, 2);
    assert_eq!(got, whole);
    // `n` limits the paths given, the same as for the whole list.
    let mut first = 0;
    let n = t
        .critical_paths_each(crate::types::Scenario(0), 1, &LATE, &mut |_, _| {
            first += 1;
            Ok(())
        })
        .unwrap();
    assert_eq!((n, first), (1, 1));
    // The first error of the sink stops the walk and is the error of the query; the notes of
    // the query before are gone.
    t.critical_paths(crate::types::Scenario(0), 10, &LATE)
        .unwrap();
    assert!(!t.path_notes().is_empty(), "TIM0706: 10 asked for, 2 found");
    let mut calls = 0;
    let e = t
        .critical_paths_each(crate::types::Scenario(0), 10, &LATE, &mut |_, _| {
            calls += 1;
            Err(Diagnostic::new(crate::codes::INVARIANT, "stop"))
        })
        .unwrap_err();
    assert_eq!(calls, 1);
    assert_eq!(e.message, "stop");
    assert!(t.path_notes().is_empty());
}

#[test]
fn through_filter() {
    let snap = fork();
    let sdc = format!(
        "{HEAD}set_input_delay 100 -clock clk [get_ports din]\n\
         set_input_transition 20 [get_ports din]\n"
    );
    let (mut t, _) = timer(&snap, &sdc);
    let all = t
        .critical_paths(crate::types::Scenario(0), 10, &LATE)
        .unwrap();
    assert_eq!(all.len(), 2);
    // Through the inverter in front of u_b only: just the path to u_b.
    let u2a = at(&mut t, "u2/A");
    let f = PathFilter {
        through: Some(u2a),
        ..LATE
    };
    let got = t.critical_paths(crate::types::Scenario(0), 10, &f).unwrap();
    assert_eq!(got.len(), 1);
    assert_eq!(t.name(got[0].endpoint), "u_b/D");
    assert!(got[0].points.iter().any(|x| x.vertex == u2a));
    // Through the first inverter: the worst path through it is the worst path of u_b, the
    // longer branch. With one path per endpoint there is that one; with two per endpoint, the
    // worst path of each edge at the pin.
    let u1y = at(&mut t, "u1/Y");
    let f = PathFilter {
        through: Some(u1y),
        ..LATE
    };
    let got = t.critical_paths(crate::types::Scenario(0), 10, &f).unwrap();
    assert_eq!(got.len(), 1);
    assert_eq!(got[0], all[0]);
    let k = TimingKnobs {
        paths_per_endpoint: 2,
        ..knobs()
    };
    let (mut t2, _) = timer_with(&snap, &sdc, &k).unwrap();
    let got = t2
        .critical_paths(crate::types::Scenario(0), 10, &f)
        .unwrap();
    assert_eq!(got.len(), 2);
    for p in &got {
        assert!(p.points.iter().any(|x| x.vertex == u1y));
    }
    assert!(got[0].slack <= got[1].slack);
    // Through a pin no path reaches: no path, not an error.
    let qa = at(&mut t, "u_a/Q");
    let f = PathFilter {
        through: Some(qa),
        ..LATE
    };
    assert!(
        t.critical_paths(crate::types::Scenario(0), 10, &f)
            .unwrap()
            .is_empty()
    );
}

#[test]
fn endpoint_clock_and_tag_filters() {
    let snap = fork();
    let sdc = format!(
        "{HEAD}set_input_delay 100 -clock clk [get_ports din]\n\
         set_input_transition 20 [get_ports din]\n"
    );
    let (mut t, _) = timer(&snap, &sdc);
    let ub = at(&mut t, "u_b/D");
    let only_b = t
        .critical_paths(
            crate::types::Scenario(0),
            10,
            &PathFilter {
                endpoint: Some(ub),
                ..LATE
            },
        )
        .unwrap();
    assert_eq!(only_b.len(), 1);
    assert_eq!(only_b[0].endpoint, ub);
    let clk = ClockId(0);
    let by_clock = t
        .critical_paths(
            crate::types::Scenario(0),
            10,
            &PathFilter {
                clock: Some(clk),
                ..LATE
            },
        )
        .unwrap();
    assert_eq!(by_clock.len(), 2);
    let missing = t
        .critical_paths(
            crate::types::Scenario(0),
            10,
            &PathFilter {
                clock: Some(ClockId(7)),
                ..LATE
            },
        )
        .unwrap();
    assert!(missing.is_empty());
    let tag = only_b[0].tag;
    let by_tag = t
        .critical_paths(
            crate::types::Scenario(0),
            10,
            &PathFilter {
                tag: Some(tag),
                ..LATE
            },
        )
        .unwrap();
    assert_eq!(by_tag.len(), 2);
    let none = t
        .critical_paths(
            crate::types::Scenario(0),
            10,
            &PathFilter {
                tag: Some(TagId(99)),
                ..LATE
            },
        )
        .unwrap();
    assert!(none.is_empty());
}

/// `ff2`'s clock is a stray port, and `dout` has no launch: the design of
/// `unclocked_register_is_unconstrained_note`.
fn unclocked() -> sc_db::Snapshot {
    design(
        &[
            (
                "u_ff1",
                "DFF",
                &[("CK", "n_clk"), ("D", "n_d"), ("Q", "n_q1")],
            ),
            (
                "u_ff2",
                "DFF",
                &[("CK", "n_stray"), ("D", "n_q1"), ("Q", "n_o")],
            ),
        ],
        &[
            ("clk", PortDir::Input, "n_clk"),
            ("stray", PortDir::Input, "n_stray"),
            ("din", PortDir::Input, "n_d"),
            ("dout", PortDir::Output, "n_o"),
        ],
    )
}

#[test]
fn unconstrained_endpoints_not_in_wns() {
    let snap = unclocked();
    let (mut t, _) = timer(&snap, &format!("{HEAD}{IO}"));
    let d1 = at(&mut t, "u_ff1/D");
    let s1 = t.slack(d1, SC, El::Late).unwrap().unwrap();
    let want = s1[0].min(s1[1]);
    // Only ff1/D has a slack.
    let slacks = t.endpoint_slacks(SC, El::Late).unwrap();
    assert_eq!(slacks.len(), 1);
    assert_eq!(t.endpoints()[slacks[0].0].vertex, d1);
    close(slacks[0].1, want);
    let paths = t
        .critical_paths(crate::types::Scenario(0), 10, &LATE)
        .unwrap();
    assert_eq!(paths.len(), 1);
    assert_eq!(paths[0].endpoint, d1);
    // The summary counts that one endpoint and no other.
    let rows = t.summary(SC).unwrap();
    let setup_rows: Vec<_> = rows
        .iter()
        .filter(|r| r.check == Check::Setup && r.group != PathGroup::Total)
        .collect();
    assert_eq!(setup_rows.len(), 2);
    assert_eq!(setup_rows[0].class, PathClass::InToReg);
    assert_eq!(setup_rows[1].class, PathClass::All);
    for r in &setup_rows {
        close(r.wns, want);
        assert_eq!((r.violators, r.tns), (0, 0.0));
    }
    // The endpoints without a slack have no slack at the pin either: infinity, never NaN.
    let all = t.pin_slack_all(SC, El::Late).unwrap();
    let d2 = at(&mut t, "u_ff2/D");
    let dout = at(&mut t, "dout");
    assert_eq!(all[d2.0 as usize], f64::INFINITY);
    assert_eq!(all[dout.0 as usize], f64::INFINITY);
    assert!(all.iter().all(|x| !x.is_nan()));
    close(all[d1.0 as usize], want);
}

/// Every class: `din -> ff1 -> inv -> ff2 -> dout` and `din -> inv -> dio`.
fn classes() -> sc_db::Snapshot {
    design(
        &[
            (
                "u_ff1",
                "DFF",
                &[("CK", "n_clk"), ("D", "n_d"), ("Q", "n_q1")],
            ),
            ("u_inv", "INV", &[("A", "n_q1"), ("Y", "n_q1b")]),
            (
                "u_ff2",
                "DFF",
                &[("CK", "n_clk"), ("D", "n_q1b"), ("Q", "n_o")],
            ),
            ("u_thru", "INV", &[("A", "n_d"), ("Y", "n_dio")]),
        ],
        &[
            ("clk", PortDir::Input, "n_clk"),
            ("din", PortDir::Input, "n_d"),
            ("dout", PortDir::Output, "n_o"),
            ("dio", PortDir::Output, "n_dio"),
        ],
    )
}

const CLASS_IO: &str = "set_input_delay 100 -clock clk [get_ports din]\n\
                        set_input_transition 20 [get_ports din]\n\
                        set_output_delay 50 -clock clk [get_ports {dout dio}]\n\
                        set_load 4 [get_ports {dout dio}]\n";

fn clock_with_period(p: u32) -> String {
    format!(
        "set_units -time ps -capacitance fF\n\
         create_clock -name clk -period {p} -waveform {{0 {}}} [get_ports clk]\n",
        p / 2
    )
}

#[test]
fn summary_classes_split() {
    let snap = classes();
    // A period at which ff1/D and dio fail setup and the two others pass.
    let sdc = format!("{}{CLASS_IO}", clock_with_period(140));
    let (mut t, _) = timer(&snap, &sdc);
    let slack_of = |t: &mut Timer, n: &str, el| {
        let v = at(t, n);
        let s = t.slack(v, SC, el).unwrap().unwrap();
        s[0].min(s[1])
    };
    for (check, el) in [(Check::Setup, El::Late), (Check::Hold, El::Early)] {
        let rows = t.summary(SC).unwrap();
        let total = rows
            .iter()
            .find(|r| r.check == check && r.group == PathGroup::Total)
            .unwrap();
        let rows: Vec<&SummaryRow> = rows
            .iter()
            .filter(|r| r.check == check && r.group != PathGroup::Total)
            .collect();
        let classes: Vec<PathClass> = rows.iter().map(|r| r.class).collect();
        assert_eq!(
            classes,
            [
                PathClass::RegToReg,
                PathClass::InToReg,
                PathClass::RegToOut,
                PathClass::InToOut,
                PathClass::All
            ],
            "{check:?}"
        );
        let want = [
            slack_of(&mut t, "u_ff2/D", el),
            slack_of(&mut t, "u_ff1/D", el),
            slack_of(&mut t, "dout", el),
            slack_of(&mut t, "dio", el),
        ];
        let mut violators = 0;
        let mut tns = 0.0;
        for (r, w) in rows.iter().zip(want) {
            assert_eq!(r.group, PathGroup::Clock(ClockId(0)));
            close(r.wns, w);
            assert_eq!(r.violators, u32::from(w < 0.0), "{check:?} {:?}", r.class);
            // The quantum of the fixed-point sum is far below 1e-5 ps.
            assert!((r.tns - w.min(0.0)).abs() < 1e-5, "{check:?} {:?}", r.class);
            violators += r.violators;
            tns += r.tns;
        }
        let all = rows[4];
        close(all.wns, want.iter().copied().fold(f64::INFINITY, f64::min));
        assert_eq!(all.violators, violators);
        close(all.tns, tns);
        // One clock: the row of the design is the same figures.
        assert_eq!(total.wns.to_bits(), all.wns.to_bits());
        assert_eq!(total.tns.to_bits(), all.tns.to_bits());
        assert_eq!(total.violators, all.violators);
        if check == Check::Setup {
            // The period is chosen so that the table has both signs.
            assert!(want.iter().any(|w| *w < 0.0) && want.iter().any(|w| *w > 0.0));
        }
    }
}

#[test]
fn tns_bit_identical_1_8_16() {
    let snap = classes();
    let sdc = format!("{}{CLASS_IO}", clock_with_period(60));
    let run = |threads: usize, grain: i64| {
        let k = TimingKnobs { grain, ..knobs() };
        run_at(threads, || {
            let (mut t, _) = timer_with(&snap, &sdc, &k).unwrap();
            let mut bits = Vec::new();
            for r in t.summary(SC).unwrap() {
                bits.extend([r.wns.to_bits(), r.tns.to_bits(), u64::from(r.violators)]);
            }
            let (w, tns) = t.wns_tns(SC, El::Late).unwrap();
            bits.extend([w.unwrap().to_bits(), tns.to_bits()]);
            bits
        })
        .unwrap()
    };
    let one = run(1, 1);
    assert!(one.len() > 10);
    // The period is short, so the sums are not empty.
    assert!(f64::from_bits(one[1]) < 0.0 || f64::from_bits(one[4]) < 0.0);
    for threads in [8, 16] {
        assert_eq!(run(threads, 1), one, "{threads} threads");
        assert_eq!(run(threads, 1024), one, "{threads} threads, wide grain");
    }
}

#[test]
fn tns_scale_cannot_overflow() {
    assert_eq!(TNS_SCALE.frac_bits(), 20);
    // 1 000 000 endpoints of 1e6 ps each through the accumulator of the summary: no overflow,
    // and the sum is exact.
    let mut acc = Acc::new(TNS_SCALE);
    for _ in 0..1_000_000 {
        acc.add(-1.0e6).unwrap();
    }
    assert_eq!(acc.tns_ps(), -1.0e12);
    assert_eq!(acc.violators, 1_000_000);
    assert_eq!(acc.wns, -1.0e6);
    // The scale holds 8.7e12 ps, eight times that fit more than 1e12.
    for _ in 0..7_000_000 {
        acc.add(-1.0e6).unwrap();
    }
    assert_eq!(acc.tns_ps(), -8.0e12);
}

#[test]
fn the_sum_of_slacks_reports_an_overflow_instead_of_wrapping() {
    // 40 fractional bits: 1e6 ps is 1.1e18, and the ninth of them passes 2^63.
    let scale = sc_kernel::FixedScale::new(40).unwrap();
    let mut acc = Acc::new(scale);
    for _ in 0..8 {
        acc.add(-1.0e6).unwrap();
    }
    let e = acc.add(-1.0e6).unwrap_err();
    assert_eq!(e.code().as_str(), "TIM0001");
    assert_eq!(e.message, "the total negative slack does not fit the sum");
    // A slack outside the scale is an error too.
    let wide = sc_kernel::FixedScale::new(62).unwrap();
    let e = Acc::new(wide).add(-1.0e6).unwrap_err();
    assert_eq!(e.code().as_str(), "TIM0001");
    assert_eq!(e.message, "a slack of -1000000 ps does not fit the sum");
}

#[test]
fn cones_follow_timed_arcs_and_not_checks() {
    let snap = reg_to_reg("DFF");
    let (mut t, _) = timer(&snap, &format!("{HEAD}{IO}"));
    let name_set = |t: &Timer, v: &[VertexId]| -> Vec<String> {
        let mut n: Vec<String> = v.iter().map(|&x| t.name(x)).collect();
        n.sort();
        n
    };
    let sorted = |a: &[&str]| -> Vec<String> {
        let mut n: Vec<String> = a.iter().map(|s| (*s).to_owned()).collect();
        n.sort();
        n
    };
    let d2 = at(&mut t, "u_ff2/D");
    let fin = t.fanin_cone(d2);
    assert!(fin.windows(2).all(|w| w[0] < w[1]));
    // The clock pin of ff2 is not in it: the check arc into D is not followed. The clock pin
    // of ff1 is: it launches the data.
    assert_eq!(
        name_set(&t, &fin),
        sorted(&[
            "clk", "u_ff1/CK", "u_ff1/Q", "u_inv/A", "u_inv/Y", "u_ff2/D"
        ])
    );
    let q1 = at(&mut t, "u_ff1/Q");
    let fout = t.fanout_cone(q1);
    assert_eq!(
        name_set(&t, &fout),
        sorted(&["u_ff1/Q", "u_inv/A", "u_inv/Y", "u_ff2/D"])
    );
}

#[test]
fn pin_slack_all_is_the_minimum_over_tags_and_edges() {
    let snap = reg_to_reg("DFF");
    let (mut t, _) = timer(&snap, &format!("{HEAD}{IO}"));
    for el in El::ALL {
        let all = t.pin_slack_all(SC, el).unwrap();
        assert_eq!(all.len(), t.graph().vertices());
        assert!(all.iter().all(|x| !x.is_nan()));
        for (i, got) in all.iter().enumerate() {
            let v = VertexId(u32::try_from(i).unwrap());
            let want = t
                .slack(v, SC, el)
                .unwrap()
                .map_or(f64::INFINITY, |s| s[0].min(s[1]));
            assert_eq!(got.to_bits(), want.to_bits(), "{}", t.name(v));
        }
        // The clock port is not constrained.
        let clk = at(&mut t, "clk");
        assert_eq!(all[clk.0 as usize], f64::INFINITY);
        // The worst pin slack is the worst endpoint slack.
        let worst = all.iter().copied().fold(f64::INFINITY, f64::min);
        let (w, _) = t.wns_tns(SC, el).unwrap();
        close(worst, w.unwrap());
    }
}

#[test]
fn a_scenario_other_than_zero_is_refused_by_the_readers() {
    let snap = reg_to_reg("DFF");
    let (mut t, _) = timer(&snap, &format!("{HEAD}{IO}"));
    let e = t.summary(Scenario(1)).unwrap_err();
    assert_eq!(e.code().as_str(), "TIM0001");
    assert!(e.message.contains("scenario 1 does not exist"), "{e:?}");
    assert!(t.endpoint_slacks(Scenario(1), El::Late).is_err());
    assert!(t.pin_slack_all(Scenario(1), El::Late).is_err());
}

/// Two branches of different length meet at a gate: `din -> u_a -> and.A` and
/// `din -> u_b1 -> u_b2 -> u_b3 -> and.B`.
fn branches() -> sc_db::Snapshot {
    design(
        &[
            ("u_a", "INV", &[("A", "n_d"), ("Y", "n_a")]),
            ("u_b1", "INV", &[("A", "n_d"), ("Y", "n_b1")]),
            ("u_b2", "INV", &[("A", "n_b1"), ("Y", "n_b2")]),
            ("u_b3", "INV", &[("A", "n_b2"), ("Y", "n_b3")]),
            (
                "u_and",
                "AND2",
                &[("A", "n_a"), ("B", "n_b3"), ("Y", "n_y")],
            ),
            (
                "u_ff",
                "DFF",
                &[("CK", "n_clk"), ("D", "n_y"), ("Q", "n_q")],
            ),
        ],
        &[
            ("clk", PortDir::Input, "n_clk"),
            ("din", PortDir::Input, "n_d"),
        ],
    )
}

#[test]
fn through_gives_the_worst_path_through_the_pin() {
    let snap = branches();
    let sdc = format!(
        "{HEAD}set_input_delay 100 -clock clk [get_ports din]\n\
         set_input_transition 20 [get_ports din]\n"
    );
    let k = TimingKnobs {
        paths_per_endpoint: 2,
        ..knobs()
    };
    let (mut t, _) = timer_with(&snap, &sdc, &k).unwrap();
    let through = |t: &mut Timer, pin: &str| {
        let v = at(t, pin);
        t.critical_paths(
            crate::types::Scenario(0),
            10,
            &PathFilter {
                through: Some(v),
                ..LATE
            },
        )
        .unwrap()
    };
    let all = t
        .critical_paths(crate::types::Scenario(0), 10, &LATE)
        .unwrap();
    // The slow branch carries the worst path.
    let slow = through(&mut t, "u_b2/Y");
    assert_eq!(slow[0], all[0]);
    assert!(slow[0].points.iter().any(|x| x.name == "u_b2/Y"));
    // The fast branch is not on the worst path, but the worst path through it is a path.
    let fast = through(&mut t, "u_a/Y");
    assert_eq!(fast.len(), 2);
    for p in &fast {
        let names: Vec<&str> = p.points.iter().map(|x| x.name.as_str()).collect();
        assert!(names.contains(&"u_a/Y"), "{names:?}");
        assert!(names.contains(&"u_and/A"), "{names:?}");
        assert!(!names.contains(&"u_b2/Y"), "{names:?}");
        assert_eq!(names.last(), Some(&"u_ff/D"));
        assert_eq!(p.endpoint, all[0].endpoint);
    }
    // Its numbers are hand values: the arrival at u_a/Y plus the gate, its slack the required
    // time of the endpoint less that arrival, and less critical than the worst path.
    for p in &fast {
        let pin = p.points.iter().find(|x| x.name == "u_a/Y").unwrap();
        let s_in = 20.0;
        let y_rise = p.rf == Rf::Rise;
        // The inverter drives the gate input (2 fF), and the gate drives the flop (1.5 fF).
        let a_y = 100.0 + inv_d(y_rise, s_in, 2.0);
        let s_y = inv_s(y_rise, s_in, 2.0);
        close(pin.at, a_y);
        let d_at = a_y + inv_d(y_rise, s_y, 1.5);
        close(p.arrival, d_at);
        close(p.slack, p.required - d_at);
        assert!(p.slack > all[0].slack);
        // The point arrivals add up exactly as the forward pass does: each is the one before
        // plus its increment.
        let pts: Vec<&PathPoint> = p.points.iter().collect();
        for w in pts.windows(2) {
            assert_eq!(
                w[1].at.to_bits(),
                (w[0].at + w[1].incr).to_bits(),
                "{}",
                w[1].name
            );
        }
    }
    // The ordering is by slack.
    assert!(fast[0].slack <= fast[1].slack);
}

/// `din -> and.A`, `din -> ff1 -> and.B`, `and -> ff2`: an input path and a register path
/// meet at one flop.
fn meeting() -> sc_db::Snapshot {
    design(
        &[
            (
                "u_ff1",
                "DFF",
                &[("CK", "n_clk"), ("D", "n_d"), ("Q", "n_q1")],
            ),
            (
                "u_and",
                "AND2",
                &[("A", "n_d"), ("B", "n_q1"), ("Y", "n_y")],
            ),
            (
                "u_ff2",
                "DFF",
                &[("CK", "n_clk"), ("D", "n_y"), ("Q", "n_q2")],
            ),
        ],
        &[
            ("clk", PortDir::Input, "n_clk"),
            ("din", PortDir::Input, "n_d"),
        ],
    )
}

/// The setup slack of the worst path of the launch kind `kind` to `u_ff2/D`.
fn slack_from(t: &mut Timer, kind: fn(&StartKind) -> bool) -> f64 {
    let d2 = at(t, "u_ff2/D");
    let k = PathFilter {
        endpoint: Some(d2),
        ..LATE
    };
    let paths = t.critical_paths(crate::types::Scenario(0), 10, &k).unwrap();
    paths
        .iter()
        .filter(|p| kind(&p.launch.kind))
        .map(|p| p.slack)
        .fold(f64::INFINITY, f64::min)
}

/// The total negative slack of one slack, as the summary computes it.
fn quantised(slack: f64) -> f64 {
    TNS_SCALE.to_f64(TNS_SCALE.to_fixed(slack).unwrap())
}

#[test]
fn an_endpoint_has_a_slack_in_each_class_that_reaches_it() {
    let snap = meeting();
    let is_in = |k: &StartKind| *k == StartKind::InputPort;
    let is_reg = |k: &StartKind| matches!(k, StartKind::Register(_));
    // An input delay on the same clock edge as the launching register and one on the other edge:
    // the input path and the register path are two candidates at the flop either way. Calibrate
    // the period, the uncertainty and the delay so that the register path has a slack of -1 ps
    // and the input path of -5 ps. Edge times are whole femtoseconds, so the period is a whole
    // number of ps and the uncertainty takes up the rest.
    for fall in [false, true] {
        let sdc = |period: f64, delay: f64, unc: f64| {
            format!(
                "set_units -time ps -capacitance fF\n\
                 create_clock -name clk -period {period} -waveform {{0 {}}} [get_ports clk]\n\
                 set_input_delay {delay} -clock clk {} [get_ports din]\n\
                 set_clock_uncertainty -setup {unc} [get_clocks clk]\n\
                 set_input_transition 20 [get_ports din]\n",
                period / 2.0,
                if fall { "-clock_fall" } else { "" }
            )
        };
        let k = TimingKnobs {
            paths_per_endpoint: 4,
            ..knobs()
        };
        let (mut t, _) = timer_with(&snap, &sdc(1000.0, 0.0, 0.0), &k).unwrap();
        let (r0, i0) = (slack_from(&mut t, is_reg), slack_from(&mut t, is_in));
        let period = (1000.0 - r0).round();
        let unc = r0 + (period - 1000.0) + 1.0;
        // The launch edge and the capture edge are a period apart for a rising launch and half
        // a period for a falling one.
        let shift = if fall {
            period / 2.0 - 500.0
        } else {
            period - 1000.0
        };
        let delay = i0 + shift - unc + 5.0;
        let (mut t, _) = timer_with(&snap, &sdc(period, delay, unc), &k).unwrap();
        let (reg_slack, in_slack) = (slack_from(&mut t, is_reg), slack_from(&mut t, is_in));
        close(reg_slack, -1.0);
        close(in_slack, -5.0);
        let rows = t.summary(SC).unwrap();
        let row = |check, class| {
            rows.iter()
                .find(|r| r.check == check && r.class == class && r.group != PathGroup::Total)
                .copied()
                .unwrap_or_else(|| panic!("no row {check:?} {class:?}"))
        };
        // Setup: the flop is in the register row with its register path and in the input row
        // with its input path; the other flop has an input path only.
        let reg = row(Check::Setup, PathClass::RegToReg);
        assert_eq!(reg.wns.to_bits(), reg_slack.to_bits(), "fall {fall}");
        assert_eq!(reg.violators, 1, "fall {fall}");
        assert_eq!(reg.tns.to_bits(), quantised(reg_slack).to_bits());
        let inp = row(Check::Setup, PathClass::InToReg);
        assert_eq!(inp.wns.to_bits(), in_slack.to_bits(), "fall {fall}");
        assert_eq!(inp.violators, 1, "fall {fall}");
        assert_eq!(inp.tns.to_bits(), quantised(in_slack).to_bits());
        // The total row counts the flop once, with its worst slack.
        let all = row(Check::Setup, PathClass::All);
        assert_eq!(all.wns.to_bits(), in_slack.to_bits(), "fall {fall}");
        assert_eq!(all.violators, 1, "fall {fall}");
        assert_eq!(all.tns.to_bits(), quantised(in_slack).to_bits());
        // `wns_tns` is the same sum.
        let (w, tns) = t.wns_tns(SC, El::Late).unwrap();
        assert_eq!(w.unwrap().to_bits(), all.wns.to_bits());
        assert_eq!(tns.to_bits(), all.tns.to_bits());
    }
}

#[test]
fn an_input_port_start_with_latency_has_no_delay_of_its_own() {
    // The nominal edge is 500 ps; a source latency of 0.1 and a network latency of 0.3 do not
    // add as `500 + (0.1 + 0.3)` does, so a sum built in another order than the forward
    // pass's is a different number.
    let snap = reg_to_reg("DFF");
    let sdc = format!(
        "{HEAD}set_clock_latency -source 0.1 [get_clocks clk]\n\
         set_clock_latency 0.3 [get_clocks clk]\n\
         set_input_delay 100 -clock clk -clock_fall [get_ports din]\n\
         set_input_transition 20 [get_ports din]\n"
    );
    let (mut t, _) = timer(&snap, &sdc);
    let d1 = at(&mut t, "u_ff1/D");
    let p = t
        .critical_paths(
            crate::types::Scenario(0),
            1,
            &PathFilter {
                endpoint: Some(d1),
                ..LATE
            },
        )
        .unwrap()
        .remove(0);
    assert_eq!(p.launch.kind, StartKind::InputPort);
    let want: f64 = (((500.0 + 0.1) + 0.3) + 100.0) + 0.0;
    let other: f64 = 500.0 + (0.1 + 0.3) + 100.0;
    assert_ne!(want.to_bits(), other.to_bits());
    assert_eq!(p.points[0].at.to_bits(), want.to_bits());
    assert_eq!(p.points[0].incr.to_bits(), 0.0_f64.to_bits());
    assert!((p.launch.latency - 0.4).abs() < 1e-12);
    assert_eq!(p.launch.ext_delay, Some(100.0));
}

#[test]
fn a_required_time_that_no_check_gives_leaves_the_capture_out_and_is_noted() {
    let snap = reg_to_reg("DFF");
    // Two paths per endpoint: both edges at the pin have no check of their own.
    let k = TimingKnobs {
        paths_per_endpoint: 2,
        ..knobs()
    };
    let (mut t, _) = timer_with(&snap, &format!("{HEAD}{IO}"), &k).unwrap();
    let d1 = at(&mut t, "u_ff1/D");
    t.critical_paths(crate::types::Scenario(0), 1, &LATE)
        .unwrap();
    // The logic behind the pin sets a tighter time: here, by hand.
    let slot = t.slots(d1).start;
    for rf in Rf::ALL {
        t.sv[0].vals.required[Values::time_ix(slot, El::Late, rf)] -= 3.0;
    }
    let paths = t
        .critical_paths(crate::types::Scenario(0), 10, &LATE)
        .unwrap();
    assert_eq!(paths.len(), 6);
    let own_all: Vec<&Path> = paths.iter().filter(|p| p.endpoint == d1).collect();
    assert_eq!(own_all.len(), 2);
    assert!(own_all.iter().all(|p| p.capture.is_none()));
    let own = own_all[0];
    assert_eq!(own.endpoint_name, "u_ff1/D");
    for p in paths.iter().filter(|p| p.endpoint != d1) {
        assert!(p.capture.is_some());
    }
    let n = only(t.path_notes(), "TIM0705");
    assert_eq!(
        n.message,
        "2 paths end at 1 pin where the required time is set by the logic behind the pin, not \
         by a check of its own; the paths have no capture; first: `u_ff1/D`"
    );
    assert_eq!(n.severity(), Severity::Note);
    // The report shows the path without capture rows, and the summary still counts it.
    let text = crate::report::text::path_text(own, &crate::report::ReportOpts::default());
    assert!(
        text.contains("Endpoint: u_ff1/D (no check of its own)"),
        "{text}"
    );
    assert!(text.contains("Path Group: none"), "{text}");
    assert!(!text.contains("library setup time"), "{text}");
    let rows = t.summary(SC).unwrap();
    assert!(rows.iter().any(|r| r.class == PathClass::InToReg));
}

#[test]
fn fewer_paths_than_asked_for_are_noted_with_both_numbers() {
    let snap = reg_to_reg("DFF");
    let (mut t, _) = timer(&snap, &format!("{HEAD}{IO}"));
    assert_eq!(
        t.critical_paths(crate::types::Scenario(0), 3, &LATE)
            .unwrap()
            .len(),
        3
    );
    assert!(t.path_notes().is_empty());
    assert_eq!(
        t.critical_paths(crate::types::Scenario(0), 10, &LATE)
            .unwrap()
            .len(),
        3
    );
    let n = only(t.path_notes(), "TIM0706");
    assert_eq!(
        n.message,
        "10 paths were asked for and 3 found; the filters and the limit of 1 per endpoint \
         leave no more"
    );
    assert_eq!(n.severity(), Severity::Note);
    // The notes are those of the last call.
    t.critical_paths(crate::types::Scenario(0), 2, &LATE)
        .unwrap();
    assert!(t.path_notes().is_empty());
}

#[test]
fn only_as_many_walks_are_made_as_paths_are_returned() {
    let snap = reg_to_reg("DFF");
    let k = TimingKnobs {
        paths_per_endpoint: 2,
        ..knobs()
    };
    let (mut t, _) = timer_with(&snap, &format!("{HEAD}{IO}"), &k).unwrap();
    // Three endpoints with two edges each: six candidates.
    let mut last = t.walks();
    for n in [0, 1, 2, 4, 6] {
        let paths = t
            .critical_paths(crate::types::Scenario(0), n, &LATE)
            .unwrap();
        assert_eq!(paths.len(), n);
        assert_eq!(t.walks() - last, n as u64, "n = {n}");
        last = t.walks();
    }
    // Asking for more walks all six, and no more.
    assert_eq!(
        t.critical_paths(crate::types::Scenario(0), 100, &LATE)
            .unwrap()
            .len(),
        6
    );
    assert_eq!(t.walks() - last, 6);
    // A path that the limit per endpoint refuses is not walked.
    let (mut t, _) = timer(&snap, &format!("{HEAD}{IO}"));
    let before = t.walks();
    assert_eq!(
        t.critical_paths(crate::types::Scenario(0), 100, &LATE)
            .unwrap()
            .len(),
        3
    );
    assert_eq!(t.walks() - before, 3);
}

#[test]
fn through_and_endpoint_give_the_worst_path_through_the_pin_to_that_endpoint() {
    let snap = fork();
    let sdc = format!(
        "{HEAD}set_input_delay 100 -clock clk [get_ports din]\n\
         set_input_transition 20 [get_ports din]\n"
    );
    let (mut t, _) = timer(&snap, &sdc);
    let u1y = at(&mut t, "u1/Y");
    let ua = at(&mut t, "u_a/D");
    let ub = at(&mut t, "u_b/D");
    // The worst path through u1/Y ends at u_b, the longer branch.
    let any = t
        .critical_paths(
            crate::types::Scenario(0),
            10,
            &PathFilter {
                through: Some(u1y),
                ..LATE
            },
        )
        .unwrap();
    assert_eq!(any[0].endpoint, ub);
    // Asked for u_a, the worst path through u1/Y that ends there.
    let to_a = t
        .critical_paths(
            crate::types::Scenario(0),
            10,
            &PathFilter {
                through: Some(u1y),
                endpoint: Some(ua),
                ..LATE
            },
        )
        .unwrap();
    assert_eq!(to_a.len(), 1);
    let p = &to_a[0];
    assert_eq!(p.endpoint, ua);
    let names: Vec<&str> = p.points.iter().map(|x| x.name.as_str()).collect();
    assert_eq!(names, ["din", "n_d", "u1/A", "u1/Y", "n1", "u_a/D"]);
    // Hand values: u1 drives u_a/D (1.5 fF) and u2/A (2 fF).
    let y_rise = p.points[3].rf == Rf::Rise;
    close(p.points[3].at, 100.0 + inv_d(y_rise, 20.0, 3.5));
    close(p.arrival, p.points[3].at);
    close(p.slack, p.required - p.arrival);
    // The same path as the plain query of that endpoint gives.
    let plain = t
        .critical_paths(
            crate::types::Scenario(0),
            10,
            &PathFilter {
                endpoint: Some(ua),
                ..LATE
            },
        )
        .unwrap();
    assert_eq!(*p, plain[0]);
}

#[test]
fn through_a_pin_before_a_reconvergence_takes_the_longest_or_the_shortest_branch() {
    let snap = branches();
    let sdc = format!(
        "{HEAD}set_input_delay 100 -clock clk [get_ports din]\n\
         set_input_transition 20 [get_ports din]\n"
    );
    let (mut t, _) = timer(&snap, &sdc);
    let din = at(&mut t, "din");
    let u_ff = at(&mut t, "u_ff/D");
    for el in El::ALL {
        let through = t
            .critical_paths(
                crate::types::Scenario(0),
                10,
                &PathFilter {
                    through: Some(din),
                    endpoint: Some(u_ff),
                    el,
                    ..LATE
                },
            )
            .unwrap();
        let plain = t
            .critical_paths(
                crate::types::Scenario(0),
                10,
                &PathFilter {
                    endpoint: Some(u_ff),
                    el,
                    ..LATE
                },
            )
            .unwrap();
        // The pin is the start of the worst path, so it is that path, the longest branch for
        // setup and the shortest for hold.
        assert_eq!(through[0], plain[0], "{el:?}");
        let names: Vec<&str> = through[0].points.iter().map(|x| x.name.as_str()).collect();
        let (taken, other) = if el == El::Late {
            ("u_b2/Y", "u_a/Y")
        } else {
            ("u_a/Y", "u_b2/Y")
        };
        assert!(names.contains(&taken), "{el:?} {names:?}");
        assert!(!names.contains(&other), "{el:?} {names:?}");
    }
    // A pin on the branch that is not critical for the check: the worst path through it.
    let u_b2 = at(&mut t, "u_b2/Y");
    let hold = t
        .critical_paths(
            crate::types::Scenario(0),
            10,
            &PathFilter {
                through: Some(u_b2),
                endpoint: Some(u_ff),
                el: El::Early,
                ..LATE
            },
        )
        .unwrap();
    let any = t
        .critical_paths(
            crate::types::Scenario(0),
            10,
            &PathFilter {
                through: Some(u_b2),
                el: El::Early,
                ..LATE
            },
        )
        .unwrap();
    assert_eq!(hold, any);
    let plain = t
        .critical_paths(
            crate::types::Scenario(0),
            10,
            &PathFilter {
                endpoint: Some(u_ff),
                el: El::Early,
                ..LATE
            },
        )
        .unwrap();
    assert!(hold[0].slack > plain[0].slack);
    // And through the fast pin for setup, to the endpoint: the u_a path, with hand values.
    let u_a = at(&mut t, "u_a/Y");
    let p = t
        .critical_paths(
            crate::types::Scenario(0),
            10,
            &PathFilter {
                through: Some(u_a),
                endpoint: Some(u_ff),
                ..LATE
            },
        )
        .unwrap();
    assert_eq!(p.len(), 1);
    let rf_y = p[0].points.iter().find(|x| x.name == "u_a/Y").unwrap().rf;
    let a_y = 100.0 + inv_d(rf_y == Rf::Rise, 20.0, 2.0);
    close(
        p[0].arrival,
        a_y + inv_d(rf_y == Rf::Rise, inv_s(rf_y == Rf::Rise, 20.0, 2.0), 1.5),
    );
}

/// `din -> and.B`, `ff1 -> and.A`, `and -> dout`, with clocks `a` and `b` and two output delays
/// on `dout`.
fn two_clocks() -> sc_db::Snapshot {
    design(
        &[
            ("u_ff1", "DFF", &[("CK", "n_a"), ("D", "n_d"), ("Q", "n_q")]),
            ("u_and", "AND2", &[("A", "n_q"), ("B", "n_d"), ("Y", "n_o")]),
        ],
        &[
            ("clka", PortDir::Input, "n_a"),
            ("clkb", PortDir::Input, "n_b"),
            ("din", PortDir::Input, "n_d"),
            ("dout", PortDir::Output, "n_o"),
        ],
    )
}

#[test]
fn the_total_row_counts_an_endpoint_once_across_capture_clocks() {
    let snap = two_clocks();
    // The path of `a` is captured at `dout` by the output delay of `b` (a closer edge), and the
    // path of `b` by that of `a` (a relation of 10 ps): `dout` is in the group of each clock.
    let sdc = "set_units -time ps -capacitance fF\n\
               create_clock -name a -period 100 -waveform {0 50} [get_ports clka]\n\
               create_clock -name b -period 70 -waveform {0 35} [get_ports clkb]\n\
               set_input_delay 10 -clock b [get_ports din]\n\
               set_input_transition 20 [get_ports din]\n\
               set_output_delay 60 -clock a [get_ports dout]\n\
               set_output_delay 40 -clock b -add_delay [get_ports dout]\n\
               set_load 4 [get_ports dout]\n";
    let (mut t, _) = timer(&snap, sdc);
    let rows = t.summary(SC).unwrap();
    let all = |check, group| {
        rows.iter()
            .find(|r| r.check == check && r.group == group && r.class == PathClass::All)
            .copied()
    };
    let groups: Vec<SummaryRow> = [0, 1]
        .into_iter()
        .filter_map(|c| all(Check::Setup, PathGroup::Clock(ClockId(c))))
        .collect();
    assert_eq!(groups.len(), 2, "{rows:?}");
    let total = all(Check::Setup, PathGroup::Total).unwrap();
    // `dout` fails in both groups, and the total counts it once.
    let in_groups: u32 = groups.iter().map(|g| g.violators).sum();
    assert!(groups.iter().all(|g| g.violators >= 1), "{groups:?}");
    assert!(total.violators < in_groups, "{total:?} {groups:?}");
    close(
        total.wns,
        groups.iter().map(|g| g.wns).fold(f64::INFINITY, f64::min),
    );
    // Every endpoint once with its worst slack: the figures of `wns_tns`, bit for bit.
    let (w, tns) = t.wns_tns(SC, El::Late).unwrap();
    assert_eq!(w.unwrap().to_bits(), total.wns.to_bits());
    assert_eq!(tns.to_bits(), total.tns.to_bits());
    let (w, tns) = t.wns_tns(SC, El::Early).unwrap();
    let hold = all(Check::Hold, PathGroup::Total).unwrap();
    assert_eq!(w.unwrap().to_bits(), hold.wns.to_bits());
    assert_eq!(tns.to_bits(), hold.tns.to_bits());
    // The total row is the last of its check.
    let last = rows.iter().rfind(|r| r.check == Check::Setup).unwrap();
    assert_eq!(last.group, PathGroup::Total);
}

fn est_design(estimated: &[&str]) -> sc_db::Snapshot {
    crate::timer::tests::design_estimated(
        &[
            (
                "u_ff1",
                "DFF",
                &[("CK", "n_clk"), ("D", "n_d"), ("Q", "n_q1")],
            ),
            ("u_inv", "INV", &[("A", "n_q1"), ("Y", "n_q1b")]),
            (
                "u_ff2",
                "DFF",
                &[("CK", "n_clk"), ("D", "n_q1b"), ("Q", "n_o")],
            ),
        ],
        &[
            ("clk", PortDir::Input, "n_clk"),
            ("din", PortDir::Input, "n_d"),
            ("dout", PortDir::Output, "n_o"),
        ],
        estimated,
    )
}

#[test]
fn a_path_through_an_estimated_cell_lists_it_and_the_timer_notes_it() {
    let snap = est_design(&["INV"]);
    let (_, notes) = crate::timer::Timer::new(
        &snap,
        &knobs(),
        &crate::knobs::WireKnobs::default(),
        &sc_kernel::Job::new(None),
    )
    .unwrap();
    assert_eq!(
        only(&notes, "TIM0707").message,
        "timing through estimated macro views: 1 instances of INV; their timing is a model estimate"
    );
    let (mut t, _) = timer(&snap, &format!("{HEAD}{IO}"));
    let paths = t
        .critical_paths(crate::types::Scenario(0), 10, &LATE)
        .unwrap();
    let through: Vec<&Path> = paths
        .iter()
        .filter(|p| p.points.iter().any(|x| x.cell.as_deref() == Some("INV")))
        .collect();
    assert!(!through.is_empty());
    for p in &through {
        assert_eq!(p.estimated, ["INV"]);
    }
    let text = crate::report::text::paths_text(&paths, &crate::report::ReportOpts::default());
    assert!(
        text.contains("Estimated macro views: INV (timing through them is a model estimate)"),
        "{text}"
    );
    for p in paths
        .iter()
        .filter(|p| !p.points.iter().any(|x| x.cell.as_deref() == Some("INV")))
    {
        assert_eq!(p.estimated, Vec::<String>::new());
    }
}

#[test]
fn without_an_estimated_cell_there_is_no_note_and_no_line() {
    let snap = est_design(&[]);
    let (_, notes) = crate::timer::Timer::new(
        &snap,
        &knobs(),
        &crate::knobs::WireKnobs::default(),
        &sc_kernel::Job::new(None),
    )
    .unwrap();
    assert!(notes.iter().all(|d| d.code().as_str() != "TIM0707"));
    let (mut t, _) = timer(&snap, &format!("{HEAD}{IO}"));
    let paths = t
        .critical_paths(crate::types::Scenario(0), 10, &LATE)
        .unwrap();
    assert!(paths.iter().all(|p| p.estimated.is_empty()));
    let text = crate::report::text::paths_text(&paths, &crate::report::ReportOpts::default());
    assert!(!text.contains("Estimated macro views"), "{text}");
}
