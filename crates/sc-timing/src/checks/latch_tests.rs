//! Time borrowing at latches, on hand-computed designs.
//!
//! The library of `timer::tests` has linear tables, so every expected value is computed here
//! from its formulas. The latch `LAT` is open while its enable `G` is high: `G` to `Q` is a
//! rising-edge arc (the formulas `ckq_d` and `ckq_s`), `D` to `Q` a positive-unate arc (the
//! inverter formulas `inv_d` and `inv_s`), and the setup and hold checks are on the falling
//! edge of `G`, the closing edge.

#![allow(
    clippy::float_cmp,
    clippy::many_single_char_names,
    reason = "hand values and short names in numeric tests"
)]

use std::fmt::Write as _;

use craft_api::diag::{Diagnostic, Severity};
use craft_core::geom::{Orient, Point};
use craft_db::{Db, PlaceStatus, PortDir, Snapshot};
use craft_kernel::{Job, run_at};

use crate::checks::flop::CheckLabel;
use crate::codes::{LATCH_LOOP_CLIPPED, LATCH_UNSETTLED, NO_LAUNCH};
use crate::knobs::{TimingKnobs, WireKnobs};
use crate::path::{PathFilter, StartKind};
use crate::timer::Timer;
use crate::timer::tests::{
    Insts, Ports, SC, at, ckq_d, ckq_s, close, close2, design, design_db, hold, inv_d, inv_s,
    knobs, late, latf_d, parse, setup, timer, timer_with,
};
use crate::types::El;

/// One instance of a design: name, cell and pins.
type Inst<'a> = (&'a str, &'a str, &'a [(&'a str, &'a str)]);

/// Two clocks of period 1000: `p1` high from 0 to 500, `p2` high from 500 to 1000.
const CLOCKS: &str = "set_units -time ps -capacitance fF\n\
                      create_clock -name p1 -period 1000 -waveform {0 500} [get_ports ck1]\n\
                      create_clock -name p2 -period 1000 -waveform {500 1000} [get_ports ck2]\n";

/// The pipeline `din -> l1 (p1) -> i1 -> l2 (p2) -> i2 -> l3 (p1) -> dout`. The port `tap`
/// on the net after `i1` makes that stage slow.
pub(crate) const PIPELINE: Insts<'static> = &[
    (
        "u_l1",
        "LAT",
        &[("D", "n_d"), ("G", "n_ck1"), ("Q", "n_q1")],
    ),
    ("u_i1", "INV", &[("A", "n_q1"), ("Y", "n_a")]),
    (
        "u_l2",
        "LAT",
        &[("D", "n_a"), ("G", "n_ck2"), ("Q", "n_q2")],
    ),
    ("u_i2", "INV", &[("A", "n_q2"), ("Y", "n_b")]),
    (
        "u_l3",
        "LAT",
        &[("D", "n_b"), ("G", "n_ck1"), ("Q", "n_q3")],
    ),
];

pub(crate) const PIPELINE_PORTS: Ports<'static> = &[
    ("ck1", PortDir::Input, "n_ck1"),
    ("ck2", PortDir::Input, "n_ck2"),
    ("din", PortDir::Input, "n_d"),
    ("tap", PortDir::Output, "n_a"),
    ("dout", PortDir::Output, "n_q3"),
];

/// The two-phase pipeline with borrowing latches, up to date.
pub(crate) fn pipeline() -> Timer {
    timer(&design(PIPELINE, PIPELINE_PORTS), &pipeline_sdc()).0
}

pub(crate) fn pipeline_sdc() -> String {
    format!(
        "{CLOCKS}set_input_delay 800 -clock p2 [get_ports din]\n\
         set_input_transition 20 [get_ports din]\n\
         set_load 100 [get_ports tap]\n\
         set_output_delay 100 -clock p1 [get_ports dout]\n\
         set_load 4 [get_ports dout]\n"
    )
}

/// One latch on clock `p` (high from 0 to 500) between `din` and `dout`.
fn one_latch() -> Snapshot {
    design(
        &[("u_l", "LAT", &[("D", "n_d"), ("G", "n_ck"), ("Q", "n_q")])],
        &[
            ("ck", PortDir::Input, "n_ck"),
            ("din", PortDir::Input, "n_d"),
            ("dout", PortDir::Output, "n_q"),
        ],
    )
}

fn one_latch_sdc(input_delay: &str) -> String {
    format!(
        "set_units -time ps -capacitance fF\n\
         create_clock -name p -period 1000 -waveform {{0 500}} [get_ports ck]\n\
         set_input_delay {input_delay} [get_ports din]\n\
         set_input_transition 20 [get_ports din]\n\
         set_output_delay 100 -clock p [get_ports dout]\n\
         set_load 4 [get_ports dout]\n"
    )
}

/// The worst setup path to pin `end`.
fn worst_path(t: &mut Timer, end: &str) -> crate::path::Path {
    let v = at(t, end);
    let f = PathFilter {
        clock: None,
        endpoint: Some(v),
        through: None,
        tag: None,
        el: El::Late,
    };
    t.critical_paths(crate::types::Scenario(0), 1, &f)
        .unwrap()
        .remove(0)
}

/// The slew of `name` by analysis kind.
fn slew(t: &mut Timer, name: &str) -> [[f64; 2]; 2] {
    let v = at(t, name);
    t.slew(v, SC).unwrap()
}

/// The pipeline by hand. `l1` borrows the input delay: launched by `p2` at 500 its data
/// arrives at 1300, for the pulse of `p1` that opens at 1000 (SS92: the next start of the
/// phase), which is 300 after the opening in the frame of the output. `i1` drives the tap, so `l2` gets its data after it opens at 500 and borrows
/// too, and its output leaves at the data arrival plus the data-to-output delay. `l3` gets the
/// data long before it opens at 1000 and borrows nothing. Four rounds: the first finds the
/// borrow of `l1`, the second that of `l2`, the third the end of the window of `l3`, whose data
/// slew the borrow of `l2` changes, and the fourth changes nothing.
#[test]
fn two_phase_pipeline_borrow_hand_value() {
    let (mut t, _) = timer(&design(PIPELINE, PIPELINE_PORTS), &pipeline_sdc());
    // l1: data at 300 (slew 20) leaves at 300 plus the data-to-output delay; the enable path
    // (0 plus clock-to-output) is earlier.
    let c_q = 2.0;
    let q1 = [
        300.0 + inv_d(true, 20.0, c_q),
        300.0 + inv_d(false, 20.0, c_q),
    ];
    assert!(q1[0] > ckq_d(true, 0.0, c_q) && q1[1] > ckq_d(false, 0.0, c_q));
    close2(late(&mut t, "u_l1/Q"), q1);
    let s1 = [
        ckq_s(true, c_q).max(inv_s(true, 20.0, c_q)),
        ckq_s(false, c_q).max(inv_s(false, 20.0, c_q)),
    ];
    close2(slew(&mut t, "u_l1/Q")[El::Late.idx()], s1);
    // i1 inverts into l2/D with the tap load.
    let c_a = 1.5 + 100.0;
    let a2 = [
        q1[1] + inv_d(true, s1[1], c_a),
        q1[0] + inv_d(false, s1[0], c_a),
    ];
    let s2 = [inv_s(true, s1[1], c_a), inv_s(false, s1[0], c_a)];
    close2(late(&mut t, "u_l2/D"), a2);
    assert!(a2[0] > 500.0 && a2[1] > 500.0, "l2 must borrow: {a2:?}");
    // The setup check of l2 passes while the data is in the window (closing edge 1000 less
    // setup); its slack is reported as BC09 does, against the opening edge plus the time
    // borrowed, so a latch that borrows has slack 0.
    let d2 = at(&mut t, "u_l2/D");
    assert!(a2[0] < 1000.0 - setup(true, s2[0], 0.0));
    assert!(a2[1] < 1000.0 - setup(false, s2[1], 0.0));
    close2(t.slack(d2, SC, El::Late).unwrap().unwrap(), [0.0, 0.0]);
    let p2 = worst_path(&mut t, "u_l2/D");
    let cap = p2.capture.as_ref().unwrap().capture;
    assert_eq!(cap.label, CheckLabel::TimeBorrowed);
    close(cap.edge_time, 500.0);
    close(cap.check_delta, a2[p2.rf.idx()] - 500.0);
    close(p2.slack, 0.0);
    // l2/Q has one tag, p2 rising, and leaves at the borrowed data time.
    let q2 = [
        (500.0 + ckq_d(true, 0.0, c_q)).max(a2[0] + inv_d(true, s2[0], c_q)),
        (500.0 + ckq_d(false, 0.0, c_q)).max(a2[1] + inv_d(false, s2[1], c_q)),
    ];
    close2(late(&mut t, "u_l2/Q"), q2);
    let s3 = [
        ckq_s(true, c_q).max(inv_s(true, s2[0], c_q)),
        ckq_s(false, c_q).max(inv_s(false, s2[1], c_q)),
    ];
    let a3 = [
        q2[1] + inv_d(true, s3[1], 1.5),
        q2[0] + inv_d(false, s3[0], 1.5),
    ];
    close2(late(&mut t, "u_l3/D"), a3);
    // l3 opens at 1000 for data launched by p2 at 500; the data is early, so the slack is
    // the time to the opening edge (BC09: no time borrowed).
    let d3 = at(&mut t, "u_l3/D");
    close2(
        t.slack(d3, SC, El::Late).unwrap().unwrap(),
        [1000.0 - a3[0], 1000.0 - a3[1]],
    );
    // l3 borrows nothing: its output leaves at its opening edge.
    close2(
        late(&mut t, "u_l3/Q"),
        [ckq_d(true, 0.0, 4.0), ckq_d(false, 0.0, 4.0)],
    );
    assert_eq!(t.latch_rounds(crate::types::Scenario(0)).unwrap(), 4);
    assert!(
        t.notes()
            .unwrap()
            .iter()
            .all(|d| *d.code() != LATCH_UNSETTLED),
        "{:?}",
        t.notes()
    );
    // The worst path to l3/D (rising there, so falling at l2) starts at the data pin of l2,
    // with the time it borrowed after the opening edge of p2.
    let p = worst_path(&mut t, "u_l3/D");
    assert_eq!(p.launch.kind, StartKind::LatchBorrow);
    assert_eq!(p.launch.clock_name, "p2");
    assert_eq!(p.launch.start, at(&mut t, "u_l2/D"));
    close(p.launch.clock_time, 500.0);
    close(p.launch.latency, 0.0);
    close(p.launch.borrow.unwrap(), a2[1] - 500.0);
    assert_eq!(p.points[0].vertex, at(&mut t, "u_l2/D"));
    close(p.points[0].at, a2[1]);
    close(p.points[1].incr, inv_d(false, s2[1], c_q));
    close(p.arrival, a3[0]);
    // The text report names the start and has a row for the borrowed time.
    let text = crate::report::text::paths_text(
        std::slice::from_ref(&p),
        &crate::report::ReportOpts {
            digits: 2,
            fanout: false,
            cap: false,
            nets: false,
        },
    );
    assert!(
        text.contains("level-sensitive latch clocked by p2, time borrowed"),
        "{text}"
    );
    let row = text
        .lines()
        .find(|l| l.contains("time borrowed") && !l.contains("clocked"))
        .unwrap_or_else(|| panic!("{text}"));
    assert!(row.contains(&format!("{:.2}", a2[1] - 500.0)), "{row}");
}

/// Data after the end of the window: the setup check fails, and the output leaves at the end of
/// the window (the closing edge less setup), not at the arrival.
#[test]
fn borrow_capped_at_max() {
    // Launched at 500 by the falling edge, the data arrives at 1600 for the pulse that opens
    // at 1000 and closes at 1500: 600 after the opening in the frame of the output.
    let (mut t, _) = timer(&one_latch(), &one_latch_sdc("1100 -clock p -clock_fall"));
    let end = [
        500.0 - setup(true, 20.0, 0.0),
        500.0 - setup(false, 20.0, 0.0),
    ];
    let d = at(&mut t, "u_l/D");
    close2(
        t.slack(d, SC, El::Late).unwrap().unwrap(),
        [end[0] - 600.0, end[1] - 600.0],
    );
    close2(
        late(&mut t, "u_l/Q"),
        [
            end[0] + inv_d(true, 20.0, 4.0),
            end[1] + inv_d(false, 20.0, 4.0),
        ],
    );
    let p = worst_path(&mut t, "dout");
    assert_eq!(p.launch.kind, StartKind::LatchBorrow);
    let rf = p.points[0].rf;
    close(p.launch.borrow.unwrap(), end[rf.idx()]);
}

/// Data before the opening edge: nothing is borrowed, the late output leaves at the opening
/// edge and the data-to-output arc has no late delay. The input is launched by the falling
/// edge at 500, so it arrives at 600 for the pulse that opens at 1000 and closes at 1500. On
/// the early side the data leaves at the opening edge through the data-to-output arc, which
/// is faster than the enable-to-output arc, so the early output takes it.
#[test]
fn no_borrow_when_early() {
    let (mut t, _) = timer(&one_latch(), &one_latch_sdc("100 -clock p -clock_fall"));
    let d = at(&mut t, "u_l/D");
    close2(t.slack(d, SC, El::Late).unwrap().unwrap(), [400.0, 400.0]);
    let q = at(&mut t, "u_l/Q");
    let arr = t.arrival(q, SC).unwrap();
    assert_eq!(arr.len(), 1);
    close2(
        arr[0].1[El::Late.idx()],
        [ckq_d(true, 0.0, 4.0), ckq_d(false, 0.0, 4.0)],
    );
    let g = t.graph();
    let dq = (0..g.arcs.len())
        .find(|&a| g.arcs.from[a] == d.0 && g.arcs.to[a] == q.0)
        .unwrap();
    assert!(
        t.sv[0].arc_delay.get(dq)[El::Late.idx()]
            .iter()
            .flatten()
            .all(|x| x.is_nan()),
        "{:?}",
        t.sv[0].arc_delay.get(dq)
    );
    // The early data-to-output delay is the smallest over the slews from 0 to 20; the
    // inverter formulas rise with the slew, so it is at 0.
    let early = [inv_d(true, 0.0, 4.0), inv_d(false, 0.0, 4.0)];
    assert!(early[0] < ckq_d(true, 0.0, 4.0) && early[1] < ckq_d(false, 0.0, 4.0));
    close2(arr[0].1[El::Early.idx()], early);
    // The first round starts from the early departure at the opening edge and finds the end
    // of the window; the second keeps both.
    assert_eq!(t.latch_rounds(crate::types::Scenario(0)).unwrap(), 2);
    assert_eq!(
        worst_path(&mut t, "dout").launch.kind,
        StartKind::Register(crate::types::Rf::Rise)
    );
}

/// The hold check of a latch is at the closing edge of the pulse before the one the setup
/// check is at: the setup closing edge less one period.
#[test]
fn latch_hold_edge() {
    // Launched at 500 by p2 rising, arriving at 1300, set up for the close of p1 at 1500:
    // hold at 500.
    let (mut t, _) = timer(&design(PIPELINE, PIPELINE_PORTS), &pipeline_sdc());
    let d = at(&mut t, "u_l1/D");
    close2(
        t.slack(d, SC, El::Early).unwrap().unwrap(),
        [
            1300.0 - (500.0 + hold(true, 20.0)),
            1300.0 - (500.0 + hold(false, 20.0)),
        ],
    );
    // Launched at 500 by p falling, set up for the close at 1500: hold at 500.
    let (mut t, _) = timer(&one_latch(), &one_latch_sdc("100 -clock p -clock_fall"));
    let d = at(&mut t, "u_l/D");
    close2(
        t.slack(d, SC, El::Early).unwrap().unwrap(),
        [
            600.0 - (500.0 + hold(true, 20.0)),
            600.0 - (500.0 + hold(false, 20.0)),
        ],
    );
}

/// A loop of two latches through slow stages: each round makes the other latch borrow more.
const LOOP: Insts<'static> = &[
    (
        "u_l1",
        "LAT",
        &[("D", "n_b"), ("G", "n_ck1"), ("Q", "n_q1")],
    ),
    ("u_i1", "INV", &[("A", "n_q1"), ("Y", "n_a")]),
    (
        "u_l2",
        "LAT",
        &[("D", "n_a"), ("G", "n_ck2"), ("Q", "n_q2")],
    ),
    ("u_i2", "INV", &[("A", "n_q2"), ("Y", "n_b")]),
];

const LOOP_PORTS: Ports<'static> = &[
    ("ck1", PortDir::Input, "n_ck1"),
    ("ck2", PortDir::Input, "n_ck2"),
    ("ta", PortDir::Output, "n_a"),
    ("tb", PortDir::Output, "n_b"),
];

fn loop_sdc() -> String {
    format!("{CLOCKS}set_load 200 [get_ports ta]\nset_load 200 [get_ports tb]\n")
}

/// With a cap of one round beyond the two latches, the loop does not settle: `TIM0507` names
/// both latches and the four endpoints behind them (the data pins and the two taps) are not
/// timed. They have no slack and are not reported as unreached.
#[test]
fn latch_iterations_exhausted_is_tim0507() {
    let k = TimingKnobs {
        latch_iterations: 1,
        ..knobs()
    };
    let (mut t, _) = timer_with(&design(LOOP, LOOP_PORTS), &loop_sdc(), &k).unwrap();
    let notes: Vec<Diagnostic> = t.notes().unwrap().to_vec();
    let w: Vec<&Diagnostic> = notes
        .iter()
        .filter(|d| *d.code() == LATCH_UNSETTLED)
        .collect();
    assert_eq!(w.len(), 1, "{notes:?}");
    assert_eq!(w[0].severity(), Severity::Warning);
    assert_eq!(
        w[0].message,
        "latch time borrowing did not settle in 3 rounds: the borrow of 2 latches still \
         changed, so the 4 endpoints behind them are not timed; first: `u_l1`, `u_l2`"
    );
    assert_eq!(t.latch_rounds(crate::types::Scenario(0)).unwrap(), 3);
    for d in ["u_l1/D", "u_l2/D", "ta", "tb"] {
        let v = at(&mut t, d);
        for el in El::ALL {
            assert_eq!(t.slack(v, SC, el).unwrap(), None, "{d} {el:?}");
        }
    }
    assert!(notes.iter().all(|d| *d.code() != NO_LAUNCH), "{notes:?}");
    for el in El::ALL {
        assert_eq!(t.wns_tns(SC, el).unwrap().0, None);
    }
    // With the default the loop has no fixed point: past one round per latch both borrows are
    // clipped at the ends of their windows (TIM0508), and both setup checks fail.
    let (mut t, _) = timer(&design(LOOP, LOOP_PORTS), &loop_sdc());
    let notes = t.notes().unwrap().to_vec();
    assert!(
        notes.iter().all(|d| *d.code() != LATCH_UNSETTLED),
        "{notes:?}"
    );
    let c: Vec<&Diagnostic> = notes
        .iter()
        .filter(|d| *d.code() == LATCH_LOOP_CLIPPED)
        .collect();
    assert_eq!(c.len(), 1, "{notes:?}");
    assert!(
        c[0].message.ends_with("first: `u_l1`, `u_l2`"),
        "{}",
        c[0].message
    );
    for d in ["u_l1/D", "u_l2/D"] {
        let v = at(&mut t, d);
        let s = t.slack(v, SC, El::Late).unwrap().unwrap();
        assert!(s[0] < 0.0 && s[1] < 0.0, "{d}: {s:?}");
    }
}

/// A pipeline of 20 latches, each on its own clock (period 2000, open for 1900, each opening
/// 50 after the one before), output to data pin with no logic between. The enable-to-output
/// delay (under 40) is shorter than the 50 to the next opening, so a latch borrows only when
/// the latch before it borrowed: the input borrows 1500 at the first latch and the borrow moves
/// on by one latch in each round, about 41 less at each. That takes 21 rounds, more than
/// `timing.latch_iterations` alone allows, and settles because the cap is the number of
/// latches plus the knob (SS92 Theorem 2.9, p. 126: one round per latch).
#[test]
fn a_long_latch_pipeline_settles_within_its_latch_count() {
    let n = 20;
    let nets: Vec<String> = (0..=n).map(|k| format!("n_{k}")).collect();
    let cks: Vec<String> = (0..n).map(|k| format!("n_ck{k}")).collect();
    let names: Vec<String> = (0..n).map(|k| format!("u_l{k}")).collect();
    let pins: Vec<[(&str, &str); 3]> = (0..n)
        .map(|k| {
            [
                ("D", nets[k].as_str()),
                ("G", cks[k].as_str()),
                ("Q", nets[k + 1].as_str()),
            ]
        })
        .collect();
    let insts: Vec<Inst<'_>> = (0..n)
        .map(|k| (names[k].as_str(), "LAT", &pins[k][..]))
        .collect();
    let ports_names: Vec<String> = (0..n).map(|k| format!("ck{k}")).collect();
    let mut ports: Vec<(&str, PortDir, &str)> = (0..n)
        .map(|k| (ports_names[k].as_str(), PortDir::Input, cks[k].as_str()))
        .collect();
    ports.push(("din", PortDir::Input, nets[0].as_str()));
    let mut sdc = "set_units -time ps -capacitance fF\n".to_owned();
    for k in 0..n {
        let open = 50 * k;
        let _ = writeln!(
            sdc,
            "create_clock -name c{k} -period 2000 -waveform {{{open} {}}} [get_ports ck{k}]",
            open + 1900
        );
    }
    // Launched by the fall of c0 at 1900, at 3500 for the pulse that opens at 2000.
    sdc += "set_input_delay 1600 -clock c0 -clock_fall [get_ports din]\n\
            set_input_transition 20 [get_ports din]\n";
    let (mut t, _) = timer(&design(&insts, &ports), &sdc);
    assert_eq!(t.latch_rounds(crate::types::Scenario(0)).unwrap(), 21);
    assert!(
        t.notes()
            .unwrap()
            .iter()
            .all(|d| *d.code() != LATCH_UNSETTLED),
        "{:?}",
        t.notes()
    );
    // The last latch borrows: its output leaves after its opening edge at 950.
    let q = late(&mut t, &format!("u_l{}/Q", n - 1));
    assert!(q[0] > 950.0 + ckq_d(true, 0.0, 0.0), "{q:?}");
}

/// SS92 (Figure 2, p. 125): a latch captures on the next start of its phase strictly after
/// the launch, so data from a latch on the same phase is for the next pulse. Latch `a` and
/// latch `b` are open together from 0 to 500; the short path between them races through in
/// the same pulse, which the hold check at `b` (the closing edge at 500, one period before
/// the setup close at 1500) reports.
#[test]
fn a_same_phase_latch_pair_races_on_hold() {
    let snap = design(
        &[
            ("u_a", "LAT", &[("D", "n_d"), ("G", "n_ck"), ("Q", "n_qa")]),
            ("u_i", "INV", &[("A", "n_qa"), ("Y", "n_x")]),
            ("u_b", "LAT", &[("D", "n_x"), ("G", "n_ck"), ("Q", "n_qb")]),
        ],
        &[("ck", PortDir::Input, "n_ck")],
    );
    let sdc = "set_units -time ps -capacitance fF\n\
               create_clock -name p -period 1000 -waveform {0 500} [get_ports ck]\n";
    let (mut t, _) = timer(&snap, sdc);
    // a has no data, so its early output is the enable at 0 plus clock-to-output.
    let qa = [ckq_d(true, 0.0, 2.0), ckq_d(false, 0.0, 2.0)];
    let x = [
        qa[1] + inv_d(true, ckq_s(false, 2.0), 1.5),
        qa[0] + inv_d(false, ckq_s(true, 2.0), 1.5),
    ];
    let xs = [
        inv_s(true, ckq_s(false, 2.0), 1.5),
        inv_s(false, ckq_s(true, 2.0), 1.5),
    ];
    let b = at(&mut t, "u_b/D");
    let hold_slack = t.slack(b, SC, El::Early).unwrap().unwrap();
    close2(
        hold_slack,
        [
            x[0] - (500.0 + hold(true, xs[0])),
            x[1] - (500.0 + hold(false, xs[1])),
        ],
    );
    assert!(hold_slack[0] < 0.0 && hold_slack[1] < 0.0);
    // Setup in the next pulse, which opens at 1000.
    close2(
        t.slack(b, SC, El::Late).unwrap().unwrap(),
        [1000.0 - x[0], 1000.0 - x[1]],
    );
}

/// A rising-edge flop drives a latch open while the same clock is high: the latch captures
/// the pulse that opens one period after the launch (opening at 1000, closing at 1500, hold
/// at 500).
#[test]
fn a_rising_flop_feeds_a_positive_latch_one_period_later() {
    let snap = design(
        &[
            ("u_f", "DFF", &[("CK", "n_ck"), ("D", "n_d"), ("Q", "n_q")]),
            ("u_i", "INV", &[("A", "n_q"), ("Y", "n_x")]),
            ("u_l", "LAT", &[("D", "n_x"), ("G", "n_ck"), ("Q", "n_ql")]),
        ],
        &[("ck", PortDir::Input, "n_ck")],
    );
    let sdc = "set_units -time ps -capacitance fF\n\
               create_clock -name p -period 1000 -waveform {0 500} [get_ports ck]\n";
    let (mut t, _) = timer(&snap, sdc);
    let q = [ckq_d(true, 0.0, 2.0), ckq_d(false, 0.0, 2.0)];
    let x = [
        q[1] + inv_d(true, ckq_s(false, 2.0), 1.5),
        q[0] + inv_d(false, ckq_s(true, 2.0), 1.5),
    ];
    let xs = [
        inv_s(true, ckq_s(false, 2.0), 1.5),
        inv_s(false, ckq_s(true, 2.0), 1.5),
    ];
    let l = at(&mut t, "u_l/D");
    close2(
        t.slack(l, SC, El::Late).unwrap().unwrap(),
        [1000.0 - x[0], 1000.0 - x[1]],
    );
    close2(
        t.slack(l, SC, El::Early).unwrap().unwrap(),
        [
            x[0] - (500.0 + hold(true, xs[0])),
            x[1] - (500.0 + hold(false, xs[1])),
        ],
    );
}

/// A job that stops in the first round of the latch iteration after a sync loses nothing:
/// the next update runs the iteration from no borrow and reads what a fresh timer reads.
#[test]
fn a_stopped_latch_iteration_resumes_from_no_borrow() {
    let mut db = wired_db();
    let job = Job::new(None);
    let (mut t, _) =
        Timer::from_db_committed(&db, &wired_knobs(false), &WireKnobs::default(), &job).unwrap();
    t.update(&job).unwrap();
    move_to(&mut db, 1, 200);
    t.sync_db(&db, &job).unwrap();
    let e = t.update(&Job::new(Some(1))).unwrap_err();
    assert_eq!(e.code().as_str(), "KRN0002");
    t.update(&job).unwrap();
    let (mut fresh, _) = Timer::new(
        &db.snapshot(),
        &wired_knobs(false),
        &WireKnobs::default(),
        &job,
    )
    .unwrap();
    assert_eq!(late_bits(&mut t, "u_l2/Q"), late_bits(&mut fresh, "u_l2/Q"));
    assert_eq!(
        t.latch_rounds(crate::types::Scenario(0)).unwrap(),
        fresh.latch_rounds(crate::types::Scenario(0)).unwrap()
    );
}

/// A latch whose output comes back to its data pin through four inverters, the first of
/// which drives a tap with the load `load`: the loop delay is set by the load.
fn feedback(load: f64) -> (Timer, Vec<Diagnostic>) {
    let insts: Insts<'static> = &[
        ("u_l", "LAT", &[("D", "n_d"), ("G", "n_ck"), ("Q", "n_q")]),
        ("u_h", "INV", &[("A", "n_q"), ("Y", "n_h")]),
        ("u_a", "INV", &[("A", "n_h"), ("Y", "n_a1")]),
        ("u_b", "INV", &[("A", "n_a1"), ("Y", "n_a2")]),
        ("u_c", "INV", &[("A", "n_a2"), ("Y", "n_d")]),
    ];
    let ports: Ports<'static> = &[
        ("ck", PortDir::Input, "n_ck"),
        ("th", PortDir::Output, "n_h"),
    ];
    let sdc = format!(
        "set_units -time ps -capacitance fF\n\
         create_clock -name p -period 1000 -waveform {{0 500}} [get_ports ck]\n\
         set_load {load} [get_ports th]\n"
    );
    let (mut t, d) = timer(&design(insts, ports), &sdc);
    let _ = t.latch_rounds(crate::types::Scenario(0)).unwrap();
    (t, d)
}

fn codes_of(t: &mut Timer) -> Vec<String> {
    t.notes()
        .unwrap()
        .iter()
        .map(|d| d.code().as_str().to_owned())
        .collect()
}

/// At this load the late slew around the feedback loop alternated between two values for
/// ever. With the departures and slews monotone across rounds it settles, and the data pin
/// keeps its setup and hold check.
#[test]
fn a_feedback_latch_with_slew_feedback_settles() {
    let (mut t, _) = feedback(300.119_999_999_999_9);
    assert!(
        !codes_of(&mut t).contains(&"TIM0507".to_owned()),
        "{:?}",
        t.notes()
    );
    assert!(t.latch_rounds(crate::types::Scenario(0)).unwrap() <= 17);
    let d = at(&mut t, "u_l/D");
    assert!(t.slack(d, SC, El::Late).unwrap().is_some());
    assert!(t.slack(d, SC, El::Early).unwrap().is_some());
}

/// At this load the early side used to come down from above and stop at the greatest fixed
/// point. Starting from the opening edge (SS92 `d^0 = B`) both sides rise and settle within
/// one round per latch plus `timing.latch_iterations`.
#[test]
fn the_early_side_rises_from_the_opening_edge() {
    let (mut t, _) = feedback(319.3);
    assert!(
        !codes_of(&mut t).contains(&"TIM0507".to_owned()),
        "{:?}",
        t.notes()
    );
    assert!(t.latch_rounds(crate::types::Scenario(0)).unwrap() <= 17);
    let d = at(&mut t, "u_l/D");
    assert!(t.slack(d, SC, El::Early).unwrap().is_some());
}

/// At this load the loop is longer than the period: the late equations have no solution
/// (SS92 Lemma 2.7, p. 126), a real setup failure. The borrow is clipped at the end of the
/// window (Section 5, p. 131), `TIM0508` names the latch, and the setup check fails and
/// counts in the worst slack; nothing is left not timed.
#[test]
fn a_latch_loop_without_fixed_point_is_clipped() {
    let (mut t, _) = feedback(343.9);
    let notes = t.notes().unwrap().to_vec();
    assert!(
        notes.iter().all(|d| *d.code() != LATCH_UNSETTLED),
        "{notes:?}"
    );
    let c: Vec<&Diagnostic> = notes
        .iter()
        .filter(|d| *d.code() == LATCH_LOOP_CLIPPED)
        .collect();
    assert_eq!(c.len(), 1, "{notes:?}");
    assert_eq!(c[0].severity(), Severity::Warning);
    assert_eq!(
        c[0].message,
        "1 latches are on a loop of latches with no fixed point: their borrow is clipped at \
         the end of the window and their setup check fails; first: `u_l`"
    );
    let d = at(&mut t, "u_l/D");
    let s = t.slack(d, SC, El::Late).unwrap().unwrap();
    let worst = s[0].min(s[1]);
    assert!(worst < 0.0, "{s:?}");
    assert_eq!(t.wns_tns(SC, El::Late).unwrap().0, Some(worst));
}

/// Every value as bits: the arrays, the rounds and the notes.
fn all_bits(t: &mut Timer) -> (Vec<u64>, u32, String) {
    t.update(&Job::new(None)).unwrap();
    let v = t.values(crate::types::Scenario(0)).unwrap();
    let mut bits: Vec<u64> = v
        .tag_lo
        .iter()
        .chain(&v.tag_hi)
        .map(|&x| u64::from(x))
        .collect();
    bits.extend(v.tag_slots.iter().map(|x| u64::from(x.0)));
    for a in [&v.arrival, &v.required, &v.slew] {
        bits.extend(a.iter().map(|x| x.to_bits()));
    }
    let rounds = t.latch_rounds(crate::types::Scenario(0)).unwrap();
    (bits, rounds, format!("{:?}", t.notes().unwrap()))
}

/// The pipeline and the loop give the same bits at 1, 8 and 16 threads, at a grain of 1 and
/// of 1024, with and without a cap that stops the loop.
#[test]
fn latch_bit_identical_1_8_16() {
    for (insts, ports, sdc) in [
        (PIPELINE, PIPELINE_PORTS, pipeline_sdc()),
        (LOOP, LOOP_PORTS, loop_sdc()),
    ] {
        let snap = design(insts, ports);
        for (grain, cap) in [(1, 16), (1024, 16), (1, 2)] {
            let k = TimingKnobs {
                grain,
                latch_iterations: cap,
                ..knobs()
            };
            let run = |threads| {
                run_at(threads, || {
                    let (mut t, _) = timer_with(&snap, &sdc, &k).unwrap();
                    all_bits(&mut t)
                })
                .unwrap()
            };
            let one = run(1);
            assert_eq!(run(8), one);
            assert_eq!(run(16), one);
        }
    }
}

/// A pipeline for the incremental tests: no data ports, so every net with data has a wire
/// model. `l1` has no data; `p2` opens at 30, so `l2` borrows the delay after the launch of
/// `l1` and `l3` the delay after the opening of `l2`.
const WIRED: Insts<'static> = &[
    (
        "u_l1",
        "LAT",
        &[("D", "n_d"), ("G", "n_ck1"), ("Q", "n_q1")],
    ),
    ("u_i1", "INV", &[("A", "n_q1"), ("Y", "n_a")]),
    (
        "u_l2",
        "LAT",
        &[("D", "n_a"), ("G", "n_ck2"), ("Q", "n_q2")],
    ),
    ("u_i2", "INV", &[("A", "n_q2"), ("Y", "n_b")]),
    (
        "u_l3",
        "LAT",
        &[("D", "n_b"), ("G", "n_ck1"), ("Q", "n_q3")],
    ),
];

const WIRED_SDC: &str = "set_units -time ps -capacitance fF\n\
                         create_clock -name p1 -period 1000 -waveform {0 500} [get_ports ck1]\n\
                         create_clock -name p2 -period 1000 -waveform {30 530} [get_ports ck2]\n";

fn wired_db() -> Db {
    let mut db = design_db(
        WIRED,
        &[
            ("ck1", PortDir::Input, "n_ck1"),
            ("ck2", PortDir::Input, "n_ck2"),
        ],
    );
    let mut t = db.begin();
    t.add_constraints("t.sdc", "default", parse(WIRED_SDC).cmds)
        .unwrap();
    let _ = t.commit("constraints");
    db
}

fn wired_knobs(check_full: bool) -> TimingKnobs {
    TimingKnobs {
        wire: "steiner".to_owned(),
        check_full,
        ..knobs()
    }
}

/// Moves the instance made `index`th to `x` um in one commit.
fn move_to(db: &mut Db, index: usize, x: i32) {
    let inst = craft_core::id::InstId::new(u32::try_from(index).unwrap());
    let mut t = db.begin();
    t.place(
        inst,
        Point { x: x * 1000, y: 0 },
        Orient::N,
        PlaceStatus::Placed,
    )
    .unwrap();
    let _ = t.commit("move");
}

/// The late arrival bits of `name`.
fn late_bits(t: &mut Timer, name: &str) -> Vec<u64> {
    let v = at(t, name);
    t.arrival(v, SC)
        .unwrap()
        .iter()
        .flat_map(|(id, a)| {
            std::iter::once(u64::from(id.0)).chain(a[El::Late.idx()].map(f64::to_bits))
        })
        .collect()
}

/// Moves that change the borrow of `l2` and `l3`: after each sync the incremental values equal
/// a full recompute (`timing.check_full`), and a lazy read of the output of `l2`, a vertex of
/// level 0 that the borrow sets, reads what a fresh timer reads.
#[test]
fn incremental_with_latches_equals_full() {
    let mut db = wired_db();
    let job = Job::new(None);
    let (mut checked, _) =
        Timer::from_db_committed(&db, &wired_knobs(true), &WireKnobs::default(), &job).unwrap();
    checked.update(&job).unwrap();
    let (mut lazy, _) =
        Timer::from_db_committed(&db, &wired_knobs(false), &WireKnobs::default(), &job).unwrap();
    let before = late_bits(&mut lazy, "u_l2/Q");
    let mut seen = vec![before];
    for x in [200, 120, 400, 60] {
        move_to(&mut db, 1, x);
        checked.sync_db(&db, &job).unwrap();
        lazy.sync_db(&db, &job).unwrap();
        let got = late_bits(&mut lazy, "u_l2/Q");
        let (mut fresh, _) = Timer::new(
            &db.snapshot(),
            &wired_knobs(false),
            &WireKnobs::default(),
            &job,
        )
        .unwrap();
        assert_eq!(
            got,
            late_bits(&mut fresh, "u_l2/Q"),
            "after the move to {x} um"
        );
        assert_eq!(
            lazy.latch_rounds(crate::types::Scenario(0)).unwrap(),
            fresh.latch_rounds(crate::types::Scenario(0)).unwrap()
        );
        seen.push(got);
    }
    // The moves changed the borrow, so the test can fail.
    seen.sort();
    seen.dedup();
    assert_eq!(seen.len(), 5, "{seen:?}");
}

use crate::incr::tests::common;

/// sky130 `dlxtp_1` has separate `GATE` to `Q` and `D` to `Q` arcs, and its data-to-output
/// delay is the shorter. Data that is at `D` before the latch opens leaves when it opens,
/// through `D` to `Q`, so the early output is the opening edge plus the data-to-output delay,
/// earlier than the enable-to-output launch. A hold check behind the latch reads that time.
#[test]
fn early_output_of_a_sky130_latch_takes_the_data_path() {
    use craft_db::MasterRef;
    let libs = common::sky130().clone();
    let latch = libs.cell("sky130_fd_sc_hd__dlxtp_1").unwrap();
    let mut db = Db::new();
    let mut t = db.begin();
    t.set_libs(libs).unwrap();
    let top = t.add_module("top");
    t.set_top(Some(top)).unwrap();
    let ck = t.add_net(craft_db::ROOT_SCOPE, "n_ck", top).unwrap();
    let d = t.add_net(craft_db::ROOT_SCOPE, "n_d", top).unwrap();
    let q = t.add_net(craft_db::ROOT_SCOPE, "n_q", top).unwrap();
    for (name, dir, n) in [
        ("ck", PortDir::Input, ck),
        ("din", PortDir::Input, d),
        ("dout", PortDir::Output, q),
    ] {
        let p = t.add_port(top, name, None, dir).unwrap();
        t.connect_port(p, Some(n)).unwrap();
    }
    let i = t
        .add_inst(craft_db::ROOT_SCOPE, "u_l", top, MasterRef::LibCell(latch))
        .unwrap();
    for (p, n) in [("GATE", ck), ("D", d), ("Q", q)] {
        let pin = t.add_pin(i, p).unwrap();
        t.connect(pin, Some(n)).unwrap();
    }
    t.add_constraints(
        "t.sdc",
        "default",
        common::sdc(
            "set_units -time ps -capacitance fF\n\
             create_clock -name clk -period 2000 -waveform {0 1000} [get_ports ck]\n\
             set_input_delay 100 -clock clk -clock_fall [get_ports din]\n\
             set_input_transition 30 [get_ports din]\n\
             set_load 10 [get_ports dout]\n",
            "t.sdc",
        ),
    )
    .unwrap();
    let _ = t.commit("latch");
    let k = TimingKnobs {
        delay_calc: "correlate".to_owned(),
        ..TimingKnobs::default()
    };
    let (mut t, _) =
        Timer::new(&db.snapshot(), &k, &WireKnobs::default(), &Job::new(None)).unwrap();
    let (vd, vq, vg) = (
        at(&mut t, "u_l/D"),
        at(&mut t, "u_l/Q"),
        at(&mut t, "u_l/GATE"),
    );
    let arr = t.arrival(vq, SC).unwrap();
    assert_eq!(arr.len(), 1);
    let g = t.graph();
    let find = |u: crate::types::VertexId| {
        (0..g.arcs.len())
            .find(|&a| g.arcs.from[a] == u.0 && g.arcs.to[a] == vq.0)
            .unwrap()
    };
    let (dq, gq) = (find(vd), find(vg));
    let (e, rise) = (El::Early.idx(), crate::types::Rf::Rise.idx());
    // Data at 1100, launched at the fall, is for the pulse that opens at 2000: it is there
    // before the opening, so it leaves at the opening, 0 in the frame of the output, by both
    // arcs, and the early output is the earlier of the two.
    for rf in crate::types::Rf::ALL {
        let r = rf.idx();
        let (via_d, via_g) = (
            t.sv[0].arc_delay.get(dq)[e][r][r],
            t.sv[0].arc_delay.get(gq)[e][rise][r],
        );
        assert!(via_d.is_finite() && via_g.is_finite(), "{rf:?}");
        assert_eq!(
            arr[0].1[e][r].to_bits(),
            via_d.min(via_g).to_bits(),
            "{rf:?}: {via_d} against {via_g}"
        );
    }
    // The falling output by the data path is earlier by more than 30 ps at this load (245.4
    // against 279.3 ps), the time an opening-edge launch alone would have made hold
    // optimistic by.
    let fall = crate::types::Rf::Fall.idx();
    assert!(
        t.sv[0].arc_delay.get(gq)[e][rise][fall] - t.sv[0].arc_delay.get(dq)[e][fall][fall] > 30.0
    );
}

/// `LATF` has a data-to-output delay that falls with the input slew. Its data waits at the
/// data pin (slew 20) for the opening edge, so the early output by the data path is the
/// smallest delay over the slews from 0 to 20: at 20 here, not at 0. With the delay at slew 0
/// the early output would be later than the real one and hold optimistic.
#[test]
fn early_data_path_delay_is_the_smallest_over_the_slew_range() {
    let snap = design(
        &[("u_l", "LATF", &[("D", "n_d"), ("G", "n_ck"), ("Q", "n_q")])],
        &[
            ("ck", PortDir::Input, "n_ck"),
            ("din", PortDir::Input, "n_d"),
            ("dout", PortDir::Output, "n_q"),
        ],
    );
    let (mut t, _) = timer(&snap, &one_latch_sdc("100 -clock p -clock_fall"));
    let q = at(&mut t, "u_l/Q");
    let arr = t.arrival(q, SC).unwrap();
    assert_eq!(arr.len(), 1);
    let via_d = [latf_d(true, 20.0, 4.0), latf_d(false, 20.0, 4.0)];
    assert!(via_d[0] < latf_d(true, 0.0, 4.0) && via_d[1] < latf_d(false, 0.0, 4.0));
    assert!(via_d[0] < ckq_d(true, 0.0, 4.0) && via_d[1] < ckq_d(false, 0.0, 4.0));
    close2(arr[0].1[El::Early.idx()], via_d);
}

/// The feedback latch at a load where the early arrival at its data pin, with the output
/// launched by the enable alone, comes after the opening edge. Starting from the opening edge
/// (SS92 `d^0 = B_i`) the early output leaves at the opening edge by the data path and stays
/// there, the least fixed point; a first round without that start would leave later and stay
/// later.
#[test]
fn the_early_side_starts_at_the_opening_edge() {
    let (mut t, _) = feedback(316.0);
    let q = at(&mut t, "u_l/Q");
    let arr = t.arrival(q, SC).unwrap();
    assert_eq!(arr.len(), 1);
    close2(
        arr[0].1[El::Early.idx()],
        [inv_d(true, 0.0, 2.0), inv_d(false, 0.0, 2.0)],
    );
}

/// The stage of a latch output (`Timer::driver_in_slews`, which the stage calculation reads)
/// takes the input slew of the data-to-output arc as the timer does: the slew held for the
/// round, not the stored slew of the data pin. The held slews are set apart from the stored ones.
#[test]
fn the_stage_of_a_latch_output_reads_the_held_data_slew() {
    let mut t = pipeline();
    t.update(&Job::new(None)).unwrap();
    let l = t
        .latches
        .iter()
        .find(|l| t.sv[0].seeds.contains_key(&l.d.0))
        .expect("a latch has a seed")
        .clone();
    let (d, q) = (l.d, l.outs[0]);
    let cell = t.info[q.0 as usize].cell.unwrap();
    let (from, out) = (t.info[d.0 as usize].pin, t.info[q.0 as usize].pin);
    let seed = t.sv[0].seeds.get_mut(&d.0).unwrap();
    seed.slew = [[111.0, 112.0], [221.0, 222.0]];
    let ix = t.drc_index();
    for el in crate::types::El::ALL {
        let got = t.driver_in_slews(&ix, q, cell, from, out, el).unwrap();
        assert_eq!(got, t.sv[0].seeds[&d.0].slew[el.idx()], "{el:?}");
    }
}

/// A flop that feeds a latch no latch feeds, `u_la`, and a latch behind it, `u_lb`, which
/// `u_la` feeds; a second flop that feeds a second latch no latch feeds, `u_lc`. The
/// instances are numbered in this order.
const MIXED: Insts<'static> = &[
    (
        "u_f",
        "DFF",
        &[("CK", "n_ck1"), ("D", "n_fd"), ("Q", "n_fq")],
    ),
    ("u_ia", "INV", &[("A", "n_fq"), ("Y", "n_da")]),
    (
        "u_la",
        "LAT",
        &[("D", "n_da"), ("G", "n_ck2"), ("Q", "n_qa")],
    ),
    ("u_ib", "INV", &[("A", "n_qa"), ("Y", "n_db")]),
    (
        "u_lb",
        "LAT",
        &[("D", "n_db"), ("G", "n_ck1"), ("Q", "n_qb")],
    ),
    (
        "u_g",
        "DFF",
        &[("CK", "n_ck1"), ("D", "n_gd"), ("Q", "n_gq")],
    ),
    ("u_ic", "INV", &[("A", "n_gq"), ("Y", "n_dc")]),
    (
        "u_lc",
        "LAT",
        &[("D", "n_dc"), ("G", "n_ck2"), ("Q", "n_qc")],
    ),
];

fn mixed_db() -> Db {
    let mut db = design_db(
        MIXED,
        &[
            ("ck1", PortDir::Input, "n_ck1"),
            ("ck2", PortDir::Input, "n_ck2"),
        ],
    );
    let mut t = db.begin();
    t.add_constraints("t.sdc", "default", parse(WIRED_SDC).cmds)
        .unwrap();
    let _ = t.commit("constraints");
    db
}

/// The timer of `mixed_db` with `timing.check_full`, up to date.
fn mixed_timer(db: &Db) -> Timer {
    let job = Job::new(None);
    let (mut t, _) =
        Timer::from_db_committed(db, &wired_knobs(true), &WireKnobs::default(), &job).unwrap();
    t.update(&job).unwrap();
    t
}

/// The values of a fresh timer of the design, as bits.
fn fresh_bits(db: &Db) -> (Vec<u64>, u32, String) {
    let (mut f, _) = Timer::new(
        &db.snapshot(),
        &wired_knobs(false),
        &WireKnobs::default(),
        &Job::new(None),
    )
    .unwrap();
    all_bits(&mut f)
}

/// Moves `index` to `x` um, syncs (with `timing.check_full`, which compares with a full
/// recompute) and returns the counts of the fast and the full settles it took.
fn sync_move(
    db: &mut Db,
    t: &mut Timer,
    index: usize,
    x: i32,
) -> Result<(u64, u64), craft_api::diag::Diagnostic> {
    let job = Job::new(None);
    let before = t.incr_stats();
    move_to(db, index, x);
    t.sync_db(db, &job)?;
    t.update(&job)?;
    let after = t.incr_stats();
    Ok((
        after.latch_fast - before.latch_fast,
        after.latch_fallback - before.latch_fallback,
    ))
}

/// Edits that touch only latches no latch feeds settle by the fast path; an edit in front of a
/// fed latch, or one that moves a latch whose outputs reach a data pin, runs the iteration in
/// full. Every value, the rounds and the notes are a fresh timer's.
#[test]
fn an_edit_in_front_of_an_unfed_latch_settles_incrementally() {
    let mut db = mixed_db();
    let mut t = mixed_timer(&db);
    assert_eq!(fresh_bits(&db), all_bits(&mut t));
    // u_ic (6): in front of u_lc only. u_ib: in front of the fed u_lb. u_ia: in front of u_la,
    // whose output reaches the data pin of u_lb.
    for (index, x, want) in [
        (6, 150, (1, 0)),
        (6, 60, (1, 0)),
        (3, 200, (0, 1)),
        (1, 100, (0, 1)),
        (6, 400, (1, 0)),
        (6, 0, (1, 0)),
    ] {
        let got = sync_move(&mut db, &mut t, index, x).unwrap();
        assert_eq!(got, want, "move of {index} to {x}");
        assert_eq!(fresh_bits(&db), all_bits(&mut t), "move of {index} to {x}");
    }
}

/// The faults the fast path could have, each of which a full recompute finds.
#[test]
fn each_rule_of_the_fast_settle_is_needed() {
    use crate::incr::latch_fast::{MUTATE, Mutation};
    // A move that lowers the borrow of `u_lc`: a warm start keeps the higher one.
    let mut db = mixed_db();
    let mut t = mixed_timer(&db);
    sync_move(&mut db, &mut t, 6, 400).unwrap();
    MUTATE.with(|m| m.set(Some(Mutation::WarmStart)));
    let r = sync_move(&mut db, &mut t, 6, 0);
    MUTATE.with(|m| m.set(None));
    let e = r.unwrap_err();
    assert!(format!("{e:?}").contains("TIM0601"), "{e:?}");
    // A move behind which a latch is fed: without the test of the outputs the fed latch keeps
    // its borrow.
    let mut db = mixed_db();
    let mut t = mixed_timer(&db);
    MUTATE.with(|m| m.set(Some(Mutation::NoQReach)));
    let r = sync_move(&mut db, &mut t, 1, 100);
    MUTATE.with(|m| m.set(None));
    let e = r.unwrap_err();
    assert!(format!("{e:?}").contains("TIM0601"), "{e:?}");
}

/// A job that stops at any point of the fast settle loses nothing: the next update reads what
/// a fresh timer reads, whether it takes the fast path again (the job stopped before the
/// first pass) or runs the iteration in full (a pass was cut, so no trace is left).
#[test]
fn a_stopped_fast_settle_loses_nothing() {
    let job = Job::new(None);
    let (mut stopped, mut resumed_fast, mut resumed_full) = (0, 0, 0);
    for budget in 1..40 {
        let mut db = mixed_db();
        let (mut t, _) =
            Timer::from_db_committed(&db, &wired_knobs(false), &WireKnobs::default(), &job)
                .unwrap();
        t.update(&job).unwrap();
        move_to(&mut db, 6, 150);
        t.sync_db(&db, &job).unwrap();
        if t.update(&Job::new(Some(budget))).is_err() {
            stopped += 1;
        }
        let before = t.incr_stats();
        t.update(&job).unwrap();
        let after = t.incr_stats();
        resumed_fast += after.latch_fast - before.latch_fast;
        resumed_full += after.latch_fallback - before.latch_fallback;
        assert_eq!(fresh_bits(&db), all_bits(&mut t), "budget {budget}");
    }
    assert!(
        stopped > 5 && resumed_fast > 0 && resumed_full > 0,
        "{stopped} {resumed_fast} {resumed_full}"
    );
}

/// The two paths give the same bits and the same counts at 1, 8 and 16 threads.
#[test]
fn the_fast_settle_is_bit_identical_1_8_16() {
    let run = |threads| {
        run_at(threads, || {
            let mut db = mixed_db();
            let mut t = mixed_timer(&db);
            let mut counts = Vec::new();
            for (index, x) in [(6, 150), (3, 200), (1, 100), (6, 0)] {
                counts.push(sync_move(&mut db, &mut t, index, x).unwrap());
            }
            (all_bits(&mut t), counts)
        })
        .unwrap()
    };
    let one = run(1);
    assert_eq!(run(8), one);
    assert_eq!(run(16), one);
    assert_eq!(one.1, vec![(1, 0), (0, 1), (0, 1), (1, 0)]);
}

/// An edit in front of a latch moves its borrow, and with it the slew at its output and behind it,
/// with no change of a net at the output: the reader of the design rules takes the output pins of
/// the latches that moved after each sync, once (`DrcReady::take_latch_moves`). A move of
/// `u_ic`, in front of `u_lc` only, names `u_lc/Q` and no other latch output.
#[test]
fn the_outputs_of_the_latches_that_moved_are_taken_once() {
    use crate::types::Scenario;
    let mut db = mixed_db();
    let mut t = mixed_timer(&db);
    let q_lc = at(&mut t, "u_lc/Q").0;
    // The state after the first update is not an edit of the reader: it takes what is there.
    let _ = t.drc_ready(Scenario(0)).unwrap().ready().take_latch_moves();
    assert_eq!(sync_move(&mut db, &mut t, 6, 150).unwrap(), (1, 0));
    let got = t.drc_ready(Scenario(0)).unwrap().ready().take_latch_moves();
    assert_eq!(got, vec![q_lc]);
    let again = t.drc_ready(Scenario(0)).unwrap().ready().take_latch_moves();
    assert!(again.is_empty(), "taken once: {again:?}");
}

/// The flags of the flow of latch data: `u_lb` is fed by `u_la` and the others are not; a
/// vertex reaches a fed data pin only in front of `u_lb`, and a data pin of any latch in front
/// of `u_la`, `u_lb` and `u_lc`.
#[test]
fn the_flags_of_latch_data_name_the_fed_latches() {
    let db = mixed_db();
    let mut t = mixed_timer(&db);
    let mut flags = |name: &str| {
        let v = at(&mut t, name).0;
        (
            t.reach.reached_by_latch(v),
            t.reach.reaches_any(v),
            t.reach.reaches_fed(v),
        )
    };
    assert_eq!(flags("u_la/Q"), (true, true, true));
    assert_eq!(flags("u_ib/Y"), (true, true, true));
    assert_eq!(flags("u_lb/D"), (true, true, true));
    assert_eq!(flags("u_ia/Y"), (false, true, false));
    assert_eq!(flags("u_la/D"), (false, true, false));
    assert_eq!(flags("u_ic/Y"), (false, true, false));
    assert_eq!(flags("u_lc/Q"), (true, false, false));
    assert_eq!(flags("u_f/Q"), (false, true, false));
}
