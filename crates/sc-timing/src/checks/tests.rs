//! Tests of the clock side of the checks: edge times, the setup and hold relation, latency and
//! uncertainty lookups.

#![allow(clippy::float_cmp, reason = "hand values are exact in femtoseconds")]

use craft_db::constraints::{RiseFall, SetupHold};

use super::{
    Relations, edge_times, first_edge, network_latency, relation, setup_edge, source_latency,
    uncertainty,
};
use crate::cons::{
    Clock, Latency, Resolved, Target, Uncertainty, UncertaintyPair, UncertaintySimple,
};
use crate::types::{ClockId, El, Rf, VertexId};

fn clock(name: &str, period: f64, edges: &[f64]) -> Clock {
    Clock {
        name: name.to_owned(),
        period,
        edges: edges.to_vec(),
        sources: vec![VertexId(7)],
        generated: None,
        exact: None,
    }
}

#[test]
fn edge_times_split_the_waveform_into_rising_and_falling_edges() {
    let c = clock("c", 10.0, &[1.0, 3.0, 7.0, 9.0]);
    assert_eq!(edge_times(&c, Rf::Rise), [1.0, 7.0]);
    assert_eq!(edge_times(&c, Rf::Fall), [3.0, 9.0]);
    assert_eq!(first_edge(&c, Rf::Fall), 3.0);
}

/// Over periods 10 and 4: the first launch of the 10 ps clock at 0 is captured at 4, and a
/// launch of the 4 ps clock at 8 is captured by the 10 ps clock at 10.
#[test]
fn the_setup_edge_is_the_nearest_capture_edge_strictly_after_the_launch() {
    let slow = clock("slow", 10.0, &[0.0, 5.0]);
    let fast = clock("fast", 4.0, &[0.0, 2.0]);
    assert_eq!(setup_edge(&fast, Rf::Rise, 0.0), 4.0);
    assert_eq!(setup_edge(&slow, Rf::Rise, 8.0), 10.0);
    // Strictly after: a launch on a capture edge waits a whole period.
    assert_eq!(setup_edge(&slow, Rf::Rise, 10.0), 20.0);
    assert_eq!(setup_edge(&slow, Rf::Rise, 0.0), 10.0);
    // A falling-edge capture uses the falling edges.
    assert_eq!(setup_edge(&slow, Rf::Fall, 0.0), 5.0);
    assert_eq!(setup_edge(&slow, Rf::Fall, 5.0), 15.0);
}

#[test]
fn one_clock_has_a_full_period_for_setup_and_a_zero_hold_gap() {
    let c = clock("c", 10.0, &[0.0, 5.0]);
    let r = relation(&c, Rf::Rise, &c, Rf::Rise).unwrap();
    assert_eq!((r.setup, r.hold), (10.0, 0.0));
    // Rising launch, falling capture: half a period to setup, and the hold edge is the falling
    // edge before the launch, 5 ps earlier.
    let r = relation(&c, Rf::Rise, &c, Rf::Fall).unwrap();
    assert_eq!((r.setup, r.hold), (5.0, 5.0));
    // Falling launch, rising capture: the next rising edge is 5 ps later.
    let r = relation(&c, Rf::Fall, &c, Rf::Rise).unwrap();
    assert_eq!((r.setup, r.hold), (5.0, 5.0));
}

/// The 10 ps clock launches at 0 and 10 over the common period of 20 ps; the 4 ps clock
/// captures at 4 (gap 4) and at 12 (gap 2). The tightest setup gap is 2. Hold takes the
/// widest gap: 4 - 4 = 0.
#[test]
fn the_relation_takes_the_tightest_launch_over_the_common_period() {
    let slow = clock("slow", 10.0, &[0.0, 5.0]);
    let fast = clock("fast", 4.0, &[0.0, 2.0]);
    let r = relation(&slow, Rf::Rise, &fast, Rf::Rise).unwrap();
    assert_eq!((r.setup, r.hold), (2.0, 0.0));
    // The 4 ps clock launches at 0, 4, 8, 12, 16 and the 10 ps clock captures at 10 and 20:
    // gaps 10, 6, 2, 8, 4. Setup 2 (the launch at 8). Hold: 10 - 10 = 0.
    let r = relation(&fast, Rf::Rise, &slow, Rf::Rise).unwrap();
    assert_eq!((r.setup, r.hold), (2.0, 0.0));
}

#[test]
fn a_waveform_with_a_late_edge_shifts_the_relation() {
    // Launch rises at 3, capture rises at 1 (period 10 both): the capture edge after 3 is 11.
    let l = clock("l", 10.0, &[3.0, 8.0]);
    let c = clock("c", 10.0, &[1.0, 6.0]);
    let r = relation(&l, Rf::Rise, &c, Rf::Rise).unwrap();
    assert_eq!((r.setup, r.hold), (8.0, 2.0));
}

/// The least common period of 1 ps and 5000.001 ps is 5 000 001 ps and holds five million launch
/// edges. The relation is exact, not cut: the capture edge is 0.001 ps after some launch edge.
#[test]
fn a_long_common_period_is_exact() {
    let a = clock("a", 1.0, &[0.0, 0.5]);
    let b = clock("b", 5000.001, &[0.0, 2500.0]);
    let r = relation(&a, Rf::Rise, &b, Rf::Rise).unwrap();
    assert_eq!((r.setup, r.hold), (0.001, 0.0));
    // The falling edge of `b` at 2500 ps: (2500 - 0) mod 0.001 ps is 0 again.
    let r = relation(&a, Rf::Rise, &b, Rf::Fall).unwrap();
    assert_eq!(r.setup, 0.001);
    let res = Resolved {
        clocks: vec![a, b],
        ..Resolved::default()
    };
    let (rel, notes) = Relations::build(&res);
    // The common period is exactly 1000 times the larger period: not more, so no note.
    assert_eq!(notes.len(), 0, "{notes:?}");
    assert_eq!(
        rel.get(ClockId(0), Rf::Rise, ClockId(1), Rf::Rise).setup,
        0.001
    );
}

/// 3333 ps against 10 000 ps meet only every 33 330 000 ps, and 1 ps apart at the closest: the
/// pair is reported with the common period and the spacing; a pair with a short common period
/// is not.
#[test]
fn a_very_long_common_period_is_a_note() {
    use crate::codes::COMMON_PERIOD_LONG;
    let res = Resolved {
        clocks: vec![
            clock("a", 3333.0, &[0.0, 1666.0]),
            clock("b", 10_000.0, &[0.0, 5000.0]),
            clock("c", 4.0, &[0.0, 2.0]),
        ],
        ..Resolved::default()
    };
    let (_, notes) = Relations::build(&res);
    // `b` and `c` meet every 20 000 ps, 2 times the larger period: not reported.
    assert_eq!(notes.len(), 1, "{notes:?}");
    assert_eq!(*notes[0].code(), COMMON_PERIOD_LONG);
    assert_eq!(
        notes[0].message,
        "clocks `a` and `b` have a common period of 33330000 ps, more than 1000 times the \
         larger period; their closest edges are 1 ps apart"
    );
}

/// 3000 ps against 3333.3 ps: the periods are 3 000 000 and 3 333 300 fs, g is 300 fs, so the
/// closest launch and capture edges are 0.3 ps apart; with the capture rising 0.1 ps late the
/// setup gap is 0.1 ps and the hold gap 0.2 ps.
#[test]
fn clocks_that_are_not_commensurate_in_picoseconds() {
    let a = clock("a", 3000.0, &[0.0, 1500.0]);
    let b = clock("b", 3333.3, &[0.0, 1666.65]);
    let r = relation(&a, Rf::Rise, &b, Rf::Rise).unwrap();
    assert_eq!((r.setup, r.hold), (0.3, 0.0));
    let late = clock("late", 3333.3, &[0.1, 1666.65]);
    let r = relation(&a, Rf::Rise, &late, Rf::Rise).unwrap();
    assert_eq!((r.setup, r.hold), (0.1, 0.2));
}

mod brute {
    use proptest::prelude::*;

    use super::{clock, relation};
    use crate::types::Rf;

    /// The relation by the definition: every launch edge of the least common period, its
    /// nearest capture edge strictly after it, and one capture period back for hold.
    fn by_definition(pl: i64, el: i64, pc: i64, ec: i64) -> (i64, i64) {
        let lcm = pl / gcd(pl, pc) * pc;
        let (mut setup, mut widest) = (i64::MAX, 0);
        for k in 0..lcm / pl {
            let t = el + k * pl;
            // The first capture edge strictly after t.
            let m = (t - ec).div_euclid(pc) + 1;
            let gap = ec + m * pc - t;
            setup = setup.min(gap);
            widest = widest.max(gap);
        }
        (setup, pc - widest)
    }

    fn gcd(a: i64, b: i64) -> i64 {
        if b == 0 { a } else { gcd(b, a % b) }
    }

    proptest! {
        /// The closed form gives the relation by the definition for small whole periods, any
        /// first edges and either edge kind.
        #[test]
        fn the_closed_form_equals_the_definition(
            pl in 2_i32..14, pc in 2_i32..14, rl in 0_i32..14, rc in 0_i32..14,
            wl in 1_i32..14, wc in 1_i32..14, lf in any::<bool>(), cf in any::<bool>(),
        ) {
            let l = clock("l", f64::from(pl), &[f64::from(rl), f64::from(rl + wl)]);
            let c = clock("c", f64::from(pc), &[f64::from(rc), f64::from(rc + wc)]);
            let (le, ce) = (if lf { Rf::Fall } else { Rf::Rise }, if cf { Rf::Fall } else { Rf::Rise });
            let first = |edge: Rf, r: i32, w: i32| if edge == Rf::Fall { r + w } else { r };
            let (want_setup, want_hold) = by_definition(
                i64::from(pl), i64::from(first(le, rl, wl)), i64::from(pc), i64::from(first(ce, rc, wc)),
            );
            let got = relation(&l, le, &c, ce).unwrap();
            let exact = |x: i64| f64::from(i32::try_from(x).unwrap());
            prop_assert_eq!((got.setup, got.hold), (exact(want_setup), exact(want_hold)));
        }
    }
}

fn latency(
    target: Target,
    clock: Option<ClockId>,
    source: bool,
    rf: Rf,
    el: El,
    v: f64,
) -> Latency {
    Latency {
        target,
        clock,
        source,
        rf,
        el,
        value: v,
    }
}

#[test]
fn latency_on_a_pin_wins_over_the_clock_and_the_last_command_wins() {
    let mut res = Resolved {
        clocks: vec![clock("c", 10.0, &[0.0, 5.0])],
        latency: vec![
            latency(
                Target::Clock(ClockId(0)),
                None,
                false,
                Rf::Rise,
                El::Late,
                3.0,
            ),
            latency(
                Target::Pin(VertexId(4)),
                None,
                false,
                Rf::Rise,
                El::Late,
                7.0,
            ),
            latency(
                Target::Clock(ClockId(0)),
                None,
                false,
                Rf::Rise,
                El::Late,
                4.0,
            ),
            latency(
                Target::Clock(ClockId(0)),
                None,
                true,
                Rf::Rise,
                El::Late,
                11.0,
            ),
        ],
        ..Resolved::default()
    };
    res.reindex_latency();
    let c = ClockId(0);
    assert_eq!(
        network_latency(&res, Some(VertexId(4)), c, Rf::Rise, El::Late),
        7.0
    );
    // Another pin has the clock's latency, from the later command.
    assert_eq!(
        network_latency(&res, Some(VertexId(5)), c, Rf::Rise, El::Late),
        4.0
    );
    assert_eq!(network_latency(&res, None, c, Rf::Rise, El::Late), 4.0);
    // Early, fall: none set, so the ideal clock's 0.
    assert_eq!(network_latency(&res, None, c, Rf::Rise, El::Early), 0.0);
    assert_eq!(network_latency(&res, None, c, Rf::Fall, El::Late), 0.0);
    // The source latency is its own value, found through the source vertex too.
    assert_eq!(source_latency(&res, c, Rf::Rise, El::Late), 11.0);
    assert_eq!(source_latency(&res, c, Rf::Fall, El::Late), 0.0);
}

#[test]
fn an_inter_clock_uncertainty_overrides_the_simple_ones() {
    let res = Resolved {
        clocks: vec![clock("a", 10.0, &[0.0, 5.0]), clock("b", 10.0, &[0.0, 5.0])],
        uncertainty: Uncertainty {
            simple: vec![
                UncertaintySimple {
                    target: Target::Clock(ClockId(1)),
                    sh: SetupHold::Both,
                    value: 2.0,
                },
                UncertaintySimple {
                    target: Target::Pin(VertexId(9)),
                    sh: SetupHold::Setup,
                    value: 3.0,
                },
            ],
            pairs: vec![UncertaintyPair {
                from: ClockId(0),
                from_edge: RiseFall::Both,
                to: ClockId(1),
                to_edge: RiseFall::Rise,
                sh: SetupHold::Setup,
                value: 9.0,
            }],
        },
        ..Resolved::default()
    };
    let (a, b) = (ClockId(0), ClockId(1));
    let u = |l: ClockId, c: ClockId, ce: Rf, pin: Option<u32>, sh| {
        uncertainty(&res, (l, Rf::Rise), (c, ce), pin.map(VertexId), sh)
    };
    // The pair wins for setup from a to the rising edge of b.
    assert_eq!(u(a, b, Rf::Rise, Some(9), SetupHold::Setup), 9.0);
    // Not for the falling capture edge, nor for hold, nor from b to b: the pin value, then the
    // clock value.
    assert_eq!(u(a, b, Rf::Fall, Some(9), SetupHold::Setup), 3.0);
    assert_eq!(u(a, b, Rf::Rise, Some(9), SetupHold::Hold), 2.0);
    assert_eq!(u(b, b, Rf::Rise, None, SetupHold::Setup), 2.0);
    // A clock with nothing set has 0.
    assert_eq!(u(a, a, Rf::Rise, None, SetupHold::Setup), 0.0);
}
