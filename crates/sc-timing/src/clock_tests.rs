//! Tests of generated clocks, clock groups, clock gates, tie constants and the checks the
//! timer does not do, on the hand library of `timer_tests` (linear tables, so every expected
//! value is computed here from the formulas).

#![allow(
    clippy::float_cmp,
    clippy::many_single_char_names,
    reason = "hand values and short names in numeric tests"
)]

use sc_api::diag::{Diagnostic, Location, Severity};
use sc_db::PortDir;

use crate::checks::EndKind;
use crate::codes::{
    CHECK_NOT_DONE, CLOCK_AT_DATA, CLOCK_NON_UNATE, COMMON_PERIOD_LONG, GEN_MASTER_UNCLEAR,
    GEN_SOURCE_BOTH, GEN_SOURCE_OPPOSITE, GEN_SOURCE_UNREACHED, GEN_TOO_FINE, GROUPS_ONLY,
    INVARIANT, NO_LAUNCH, PRESET_CLEAR_OFF, RELATION_TOO_FINE, TIED_ONLY, UNCONSTRAINED,
};
use crate::graph::ArcKind;
use crate::knobs::TimingKnobs;
use crate::prop::tags::Origin;
use crate::timer::Timer;
use crate::timer::tests::{
    HEAD, SC, at, ckq_d, ckq_s, close, close2, design, design_db, hold, inv_d, inv_s, knobs, late,
    only, setup, timer, timer_with,
};
use crate::types::{ClockId, El, Rf};

fn codes(d: &[Diagnostic]) -> Vec<&str> {
    d.iter().map(|d| d.code().as_str()).collect()
}

/// The arrival of the clock at clock pin `name` for the edge `pin_edge` at the pin, late.
fn clock_at(t: &mut Timer, name: &str, pin_edge: Rf) -> f64 {
    let v = at(t, name);
    let arr = t.arrival(v, SC).unwrap();
    let hits: Vec<f64> = arr
        .iter()
        .map(|(_, a)| a[El::Late.idx()][pin_edge.idx()])
        .filter(|x| !x.is_nan())
        .collect();
    assert_eq!(hits.len(), 1, "{name}: {arr:?}");
    hits[0]
}

/// `clk` clocks the divider `u_div` and the launching flop `u_src`; the clock `div` of the
/// generated clock under test is on `u_div/Q` and clocks `u_ff`, which captures `u_src`.
fn divider() -> sc_db::Snapshot {
    design(
        &[
            (
                "u_div",
                "DFF",
                &[("CK", "n_clk"), ("D", "n_din"), ("Q", "n_div")],
            ),
            (
                "u_src",
                "DFF",
                &[("CK", "n_clk"), ("D", "n_din"), ("Q", "n_q")],
            ),
            (
                "u_ff",
                "DFF",
                &[("CK", "n_div"), ("D", "n_q"), ("Q", "n_o")],
            ),
        ],
        &[
            ("clk", PortDir::Input, "n_clk"),
            ("din", PortDir::Input, "n_din"),
            ("dout", PortDir::Output, "n_o"),
        ],
    )
}

/// The clock `div` of `gen`, a `create_generated_clock` on `u_div/Q` after `HEAD` (`clk`:
/// period 1000, rising at 0 and falling at 500).
fn generated(how: &str, extra: &str) -> (Timer, Vec<Diagnostic>) {
    timer(
        &divider(),
        &format!(
            "{HEAD}create_generated_clock -name div -source [get_ports clk] {how} \
             [get_pins u_div/Q]\n{extra}"
        ),
    )
}

fn waveform(t: &Timer) -> (f64, Vec<f64>) {
    let c = &t.resolved().clocks[1];
    assert_eq!(c.name, "div");
    (c.period, c.edges.clone())
}

/// `-divide_by 2`: the edges 1, 3 and 5 of the master, so the period is 2000 and the clock
/// rises at 0 and falls at 1000. `u_ff` sees it, and captures `u_src` at the first edge of
/// `div` strictly after the launch at 0 that both clocks share: 1000 apart, the closest rising
/// edges of the two clocks (gcd of 1000 and 2000).
#[test]
fn divide_by_2_edges() {
    let (mut t, _) = generated("-divide_by 2", "");
    assert_eq!(waveform(&t), (2000.0, vec![0.0, 1000.0]));
    let spec = t.resolved().clocks[1].generated.clone().unwrap();
    assert_eq!(spec.master, Some(ClockId(0)));
    assert_eq!(spec.master_edge, [Rf::Rise, Rf::Rise]);
    close(clock_at(&mut t, "u_ff/CK", Rf::Rise), 0.0);
    close(clock_at(&mut t, "u_ff/CK", Rf::Fall), 1000.0);
    // The divider output is a pin of the clock network: no data arrival is timed from it.
    let q = at(&mut t, "u_div/Q");
    assert!(t.clock_net().is_member(q));
    let d = at(&mut t, "u_ff/D");
    let (ar, af) = (ckq_d(true, 0.0, 1.5), ckq_d(false, 0.0, 1.5));
    let (sr, sf) = (ckq_s(true, 1.5), ckq_s(false, 1.5));
    let slack = t.slack(d, SC, El::Late).unwrap().unwrap();
    close2(
        slack,
        [
            1000.0 - setup(true, sr, 0.0) - ar,
            1000.0 - setup(false, sf, 0.0) - af,
        ],
    );
}

/// `-multiply_by 2`: the period and every edge time of the master divided by 2 (BC09 Figure
/// 7-13).
#[test]
fn multiply_by_2_edges() {
    let (mut t, _) = generated("-multiply_by 2", "");
    assert_eq!(waveform(&t), (500.0, vec![0.0, 250.0]));
    close(clock_at(&mut t, "u_ff/CK", Rf::Fall), 250.0);
}

/// `-edges {1 3 5}` is the divide-by-2 clock; `-edges {2 4 6}` starts at the falling edge of
/// the master (BC09 Figure 7-15, `DCLKDIV2`), and `{2 3 4}` is the master inverted.
#[test]
fn edges_1_3_5() {
    let (t, _) = generated("-edges {1 3 5}", "");
    assert_eq!(waveform(&t), (2000.0, vec![0.0, 1000.0]));
    let (t, _) = generated("-edges {2 4 6}", "");
    assert_eq!(waveform(&t), (2000.0, vec![500.0, 1500.0]));
    assert_eq!(
        t.resolved().clocks[1]
            .generated
            .as_ref()
            .unwrap()
            .master_edge,
        [Rf::Fall, Rf::Fall]
    );
    let (t, _) = generated("-edges {2 3 4}", "");
    assert_eq!(waveform(&t), (1000.0, vec![500.0, 1000.0]));
    assert_eq!(
        t.resolved().clocks[1]
            .generated
            .as_ref()
            .unwrap()
            .master_edge,
        [Rf::Fall, Rf::Rise]
    );
}

/// `-invert` comes after the rest (BC09 p. 199): the divide-by-2 clock rises at 1000 and falls
/// at 2000, and the master edges behind its edges swap.
#[test]
fn invert_flips() {
    let (mut t, _) = generated("-divide_by 2 -invert", "");
    assert_eq!(waveform(&t), (2000.0, vec![1000.0, 2000.0]));
    close(clock_at(&mut t, "u_ff/CK", Rf::Rise), 1000.0);
    close(clock_at(&mut t, "u_ff/CK", Rf::Fall), 2000.0);
    let (t, _) = generated("-multiply_by 2 -invert", "");
    assert_eq!(waveform(&t), (500.0, vec![250.0, 500.0]));
    assert_eq!(
        t.resolved().clocks[1]
            .generated
            .as_ref()
            .unwrap()
            .master_edge,
        [Rf::Fall, Rf::Rise]
    );
}

/// BC09 p. 200: at a register of a generated clock the latency is the source latency of the
/// master, the source latency of the generated clock and its network latency. The network
/// latency of the master is not part of it. The master latency is that of the master edge
/// behind the edge: with `-edges {2 4 6}` both edges of `div` come from falling edges of
/// `clk`.
#[test]
fn generated_adds_master_latency() {
    let lat = "set_clock_latency -source 30 [get_clocks clk]\n\
               set_clock_latency 100 [get_clocks clk]\n\
               set_clock_latency -source 7 [get_clocks div]\n\
               set_clock_latency 5 [get_clocks div]\n";
    let (mut t, _) = generated("-divide_by 2", lat);
    close(clock_at(&mut t, "u_ff/CK", Rf::Rise), 30.0 + 7.0 + 5.0);
    close(
        clock_at(&mut t, "u_ff/CK", Rf::Fall),
        1000.0 + 30.0 + 7.0 + 5.0,
    );
    // The master clock pins keep their own latency.
    close(clock_at(&mut t, "u_src/CK", Rf::Rise), 130.0);
    let lat = "set_clock_latency -source -rise 30 [get_clocks clk]\n\
               set_clock_latency -source -fall 40 [get_clocks clk]\n";
    let (mut t, _) = generated("-edges {2 4 6}", lat);
    close(clock_at(&mut t, "u_ff/CK", Rf::Rise), 500.0 + 40.0);
    close(clock_at(&mut t, "u_ff/CK", Rf::Fall), 1500.0 + 40.0);
    // A generated clock of a generated clock adds the source latency of both masters.
    let snap = design(
        &[
            (
                "u_div",
                "DFF",
                &[("CK", "n_clk"), ("D", "n_din"), ("Q", "n_div")],
            ),
            (
                "u_div2",
                "DFF",
                &[("CK", "n_div"), ("D", "n_din"), ("Q", "n_div2")],
            ),
            (
                "u_ff",
                "DFF",
                &[("CK", "n_div2"), ("D", "n_din"), ("Q", "n_o")],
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
        &format!(
            "{HEAD}create_generated_clock -name div -source [get_ports clk] -divide_by 2 \
             [get_pins u_div/Q]\n\
             create_generated_clock -name div4 -source [get_pins u_div2/CK] -divide_by 2 \
             [get_pins u_div2/Q]\n\
             set_clock_latency -source 30 [get_clocks clk]\n\
             set_clock_latency -source 7 [get_clocks div]\n\
             set_clock_latency -source 2 [get_clocks div4]\n"
        ),
    );
    assert_eq!(t.resolved().clocks[2].period, 4000.0);
    assert_eq!(t.resolved().clocks[2].edges, [0.0, 2000.0]);
    close(clock_at(&mut t, "u_ff/CK", Rf::Rise), 30.0 + 7.0 + 2.0);
}

/// A source pin that no clock reaches, or that the named master does not reach, is `TIM0271`
/// with the span of the command; two clocks that both reach it without `-master_clock` are
/// `TIM0270`.
#[test]
fn unreachable_source_is_tim0271() {
    let text = format!(
        "{HEAD}create_generated_clock -name div -source [get_ports din] -divide_by 2 \
         [get_pins u_div/Q]\n"
    );
    let e = timer_with(&divider(), &text, &knobs()).err().unwrap();
    assert_eq!(*e.code(), GEN_SOURCE_UNREACHED);
    assert_eq!(
        e.message,
        "generated clock `div`: no clock defined before it reaches its source pin `din` through \
         the clock network"
    );
    let [Location::Span { start, end, .. }] = &e.locations[..] else {
        panic!("{e:?}")
    };
    assert!(
        text[sc_api::diag::text_index(*start)..sc_api::diag::text_index(*end)]
            .starts_with("create_generated_clock -name div")
    );
    // The named master does not reach the source pin, though another clock does.
    let text = format!(
        "{HEAD}create_clock -name other -period 300 -waveform {{0 150}} [get_ports din]\n\
         create_generated_clock -name div -source [get_ports clk] -master_clock other \
         -divide_by 2 [get_pins u_div/Q]\n"
    );
    let e = timer_with(&divider(), &text, &knobs()).err().unwrap();
    assert_eq!(*e.code(), GEN_SOURCE_UNREACHED);
    assert_eq!(
        e.message,
        "generated clock `div`: none of its master clocks `other` reaches its source pin `clk` \
         through the clock network"
    );
    // Two clocks on the source and no master named.
    let text = format!(
        "{HEAD}create_clock -name fast -period 250 -waveform {{0 125}} -add [get_ports clk]\n\
         create_generated_clock -name div -source [get_ports clk] -divide_by 2 \
         [get_pins u_div/Q]\n"
    );
    let e = timer_with(&divider(), &text, &knobs()).err().unwrap();
    assert_eq!(*e.code(), GEN_MASTER_UNCLEAR);
    assert_eq!(
        e.message,
        "generated clock `div`: the clocks `clk`, `fast` all reach its source pins; name one \
         with `-master_clock`"
    );
    // With the master named it is made from that one.
    let text = format!(
        "{HEAD}create_clock -name fast -period 250 -waveform {{0 125}} -add [get_ports clk]\n\
         create_generated_clock -name div -source [get_ports clk] -master_clock fast \
         -divide_by 2 [get_pins u_div/Q]\n"
    );
    let (t, _) = timer(&divider(), &text);
    assert_eq!(t.resolved().clocks[2].period, 500.0);
    // A derivation the reader would refuse, built in memory: `TIM0277`.
    let mut cons = crate::timer::tests::parse(&format!(
        "{HEAD}create_generated_clock -name div -source [get_ports clk] -divide_by 2 \
         [get_pins u_div/Q]\n"
    ));
    if let sc_db::constraints::Cmd::CreateGeneratedClock { divide_by, .. } = &mut cons.cmds[2].cmd {
        *divide_by = Some(0);
    }
    let snap = divider();
    let src = crate::source::netlist::NetlistSource::new(&snap).unwrap();
    let e = Timer::with_source(
        Box::new(src),
        &sc_db::DesignPlacement::new(&snap),
        &mut crate::para::Estimator::new(),
        snap.design.libs.as_deref().unwrap(),
        &cons,
        &knobs(),
        &crate::knobs::WireKnobs::default(),
        None,
        &sc_kernel::Job::new(None),
    )
    .err()
    .unwrap();
    assert_eq!(*e.code(), INVARIANT);
    assert_eq!(
        e.message,
        "generated clock `div`: its `-divide_by` factor is 0, which the SDC reader refuses"
    );
}

/// A clock stops at a pin that another clock is defined on: behind the generated clock on the
/// buffer output only that clock is seen, and the buffer input stays in the master network.
#[test]
fn a_clock_stops_at_the_pin_of_a_generated_clock() {
    let snap = design(
        &[
            ("u_b", "INV", &[("A", "n_clk"), ("Y", "n_b")]),
            (
                "u_ff",
                "DFF",
                &[("CK", "n_b"), ("D", "n_din"), ("Q", "n_o")],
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
        &format!(
            "{HEAD}create_generated_clock -name g -source [get_ports clk] -edges {{1 3 5}} \
             [get_pins u_b/Y]\n"
        ),
    );
    let ck = at(&mut t, "u_ff/CK");
    let pins: Vec<_> = t.clock_net().pins_at(ck).to_vec();
    assert_eq!(pins, [(ck, ClockId(1), Rf::Rise)]);
    let a = at(&mut t, "u_b/A");
    assert!(t.clock_net().is_member(a));
    assert_eq!(
        t.clock_net()
            .reach_at(a)
            .iter()
            .map(|r| r.1)
            .collect::<Vec<_>>(),
        [ClockId(0)]
    );
}

/// `src_*` on `ca`, `dst_*` on `cb`, in asynchronous groups. `u_s1 -> u_d1` crosses (no path
/// is timed), `u_d1 -> u_d2` does not, and `u_and` joins a crossing and a local path into
/// `u_d3`, which keeps the local one. `dout` is captured by `cb` from `u_s1`.
fn crossing() -> sc_db::Snapshot {
    design(
        &[
            (
                "u_s1",
                "DFF",
                &[("CK", "n_ca"), ("D", "n_din"), ("Q", "n_s1")],
            ),
            (
                "u_d1",
                "DFF",
                &[("CK", "n_cb"), ("D", "n_s1"), ("Q", "n_d1")],
            ),
            (
                "u_d2",
                "DFF",
                &[("CK", "n_cb"), ("D", "n_d1"), ("Q", "n_d2")],
            ),
            (
                "u_and",
                "AND2",
                &[("A", "n_s1"), ("B", "n_d2"), ("Y", "n_y")],
            ),
            (
                "u_d3",
                "DFF",
                &[("CK", "n_cb"), ("D", "n_y"), ("Q", "n_d3")],
            ),
            ("u_buf", "INV", &[("A", "n_s1"), ("Y", "n_o")]),
        ],
        &[
            ("ca", PortDir::Input, "n_ca"),
            ("cb", PortDir::Input, "n_cb"),
            ("din", PortDir::Input, "n_din"),
            ("dout", PortDir::Output, "n_o"),
        ],
    )
}

const CLOCKS: &str = "set_units -time ps -capacitance fF\n\
                      create_clock -name ca -period 1000 -waveform {0 500} [get_ports ca]\n\
                      create_clock -name cb -period 700 -waveform {0 350} [get_ports cb]\n\
                      set_input_delay 100 -clock ca [get_ports din]\n\
                      set_output_delay 50 -clock cb [get_ports dout]\n";

#[test]
fn async_groups_no_paths() {
    let groups = "set_clock_groups -asynchronous -group ca -group cb\n";
    let (mut t, _) = timer(&crossing(), &format!("{CLOCKS}{groups}"));
    let (mut f, _) = timer(&crossing(), CLOCKS);
    // The crossing endpoints have a slack without the groups and none with them.
    for name in ["u_d1/D", "dout"] {
        let v = at(&mut t, name);
        for el in El::ALL {
            assert!(t.slack(v, SC, el).unwrap().is_none(), "{name}");
            let v = at(&mut f, name);
            assert!(f.slack(v, SC, el).unwrap().is_some(), "{name}");
        }
    }
    let notes = t.notes().unwrap().to_vec();
    let n = only(&notes, GROUPS_ONLY.as_str());
    assert_eq!(n.severity(), Severity::Note);
    assert_eq!(
        n.message,
        "2 endpoints are reached only by clocks in other clock groups than their capture \
         clocks and are not timed; first: `u_d1/D`, `dout`"
    );
    assert!(!codes(&notes).contains(&NO_LAUNCH.as_str()), "{notes:?}");
    // A path inside one clock is timed as before.
    let v = at(&mut t, "u_d2/D");
    let w = at(&mut f, "u_d2/D");
    assert_eq!(
        t.slack(v, SC, El::Late).unwrap(),
        f.slack(w, SC, El::Late).unwrap()
    );
    // `u_d3` keeps the path from `u_d2` and drops the one from `u_s1`: one launch tag of
    // `cb`, with the slack of the path through `B`.
    let v = at(&mut t, "u_d3/D");
    let req = t.required(v, SC).unwrap();
    let tags: Vec<_> = req
        .iter()
        .filter(|(_, r)| !r[El::Late.idx()][0].is_nan())
        .map(|(id, _)| {
            t.tags(crate::types::Scenario(0))
                .unwrap()
                .get(*id)
                .unwrap()
                .clock
        })
        .collect();
    assert_eq!(tags, [ClockId(1)]);
    let s = t.slack(v, SC, El::Late).unwrap().unwrap();
    let w = at(&mut f, "u_d3/D");
    let s_all = f.slack(w, SC, El::Late).unwrap().unwrap();
    assert!(s[0] >= s_all[0] && s[1] >= s_all[1], "{s:?} {s_all:?}");
    // The worst slack leaves the crossings out.
    let (wns, _) = t.wns_tns(SC, El::Late).unwrap();
    let (wns_all, _) = f.wns_tns(SC, El::Late).unwrap();
    assert!(wns.unwrap() > wns_all.unwrap());
    // Every kind of group gives no paths.
    for kind in ["-logically_exclusive", "-physically_exclusive"] {
        let (mut t, _) = timer(
            &crossing(),
            &format!("{CLOCKS}set_clock_groups {kind} -group ca -group cb\n"),
        );
        let v = at(&mut t, "u_d1/D");
        assert!(t.slack(v, SC, El::Late).unwrap().is_none(), "{kind}");
    }
}

/// `clk` reaches `u_ff/CK` through the clock to gated clock arc of the clock gate: the gate
/// output is a pin of the clock network and the flop captures on `clk`.
#[test]
fn clock_through_icg_is_clock_network() {
    let snap = design(
        &[
            (
                "u_g",
                "ICG",
                &[("CLK", "n_clk"), ("GATE", "n_en"), ("GCLK", "n_gclk")],
            ),
            (
                "u_ff",
                "DFF",
                &[("CK", "n_gclk"), ("D", "n_din"), ("Q", "n_o")],
            ),
        ],
        &[
            ("clk", PortDir::Input, "n_clk"),
            ("en", PortDir::Input, "n_en"),
            ("din", PortDir::Input, "n_din"),
            ("dout", PortDir::Output, "n_o"),
        ],
    );
    let (mut t, diags) = timer(
        &snap,
        &format!("{HEAD}set_input_delay 100 -clock clk [get_ports din]\n"),
    );
    assert!(!codes(&diags).contains(&"TIM0274"), "{diags:?}");
    let gclk = at(&mut t, "u_g/GCLK");
    assert!(t.clock_net().is_member(gclk));
    let ck = at(&mut t, "u_ff/CK");
    assert_eq!(t.clock_net().pins_at(ck), [(ck, ClockId(0), Rf::Rise)]);
    // No data arrival on the gated clock; the flop captures `din` at 1000.
    assert!(
        t.values(crate::types::Scenario(0))
            .unwrap()
            .slots(gclk.0 as usize)
            .is_empty()
    );
    let d = at(&mut t, "u_ff/D");
    let s = t.slack(d, SC, El::Late).unwrap().unwrap();
    close2(
        s,
        [
            1000.0 - setup(true, 0.0, 0.0) - 100.0,
            1000.0 - setup(false, 0.0, 0.0) - 100.0,
        ],
    );
}

/// The enable of a clock gate is checked by the setup and hold arcs of the gate against its
/// clock pin: `u_src/Q` drives `GATE` (1.5 fF), launched at 0 and captured at 1000 (setup)
/// and 0 (hold).
#[test]
fn icg_enable_setup_hold_hand_values() {
    let snap = design(
        &[
            (
                "u_src",
                "DFF",
                &[("CK", "n_clk"), ("D", "n_din"), ("Q", "n_en")],
            ),
            (
                "u_g",
                "ICG",
                &[("CLK", "n_clk"), ("GATE", "n_en"), ("GCLK", "n_gclk")],
            ),
        ],
        &[
            ("clk", PortDir::Input, "n_clk"),
            ("din", PortDir::Input, "n_din"),
        ],
    );
    let (mut t, _) = timer(&snap, HEAD);
    let g = at(&mut t, "u_g/GATE");
    let ep = t.endpoints().iter().find(|e| e.vertex == g).unwrap();
    assert_eq!(ep.kind, EndKind::IcgEnable);
    assert_eq!(ep.check.len(), 2);
    let (ar, af) = (ckq_d(true, 0.0, 1.5), ckq_d(false, 0.0, 1.5));
    let (sr, sf) = (ckq_s(true, 1.5), ckq_s(false, 1.5));
    let s = t.slack(g, SC, El::Late).unwrap().unwrap();
    close2(
        s,
        [
            1000.0 - setup(true, sr, 0.0) - ar,
            1000.0 - setup(false, sf, 0.0) - af,
        ],
    );
    let h = t.slack(g, SC, El::Early).unwrap().unwrap();
    close2(h, [ar - hold(true, sr), af - hold(false, sf)]);
}

/// `TIEHI` drives `u_ff/D` alone, `u_ff4/D` through an inverter and `u_and/A` next to a timed
/// input: `u_ff/D` and `u_ff4/D` have no arrival and are not timed (`TIM0275`, not
/// `TIM0505`), and `u_and` is timed through `B` only.
fn tied() -> sc_db::Db {
    design_db(
        &[
            ("u_t", "TIEHI", &[("HI", "n_hi")]),
            (
                "u_ff",
                "DFF",
                &[("CK", "n_clk"), ("D", "n_hi"), ("Q", "n_o")],
            ),
            (
                "u_and",
                "AND2",
                &[("A", "n_hi"), ("B", "n_din"), ("Y", "n_y")],
            ),
            (
                "u_ff2",
                "DFF",
                &[("CK", "n_clk"), ("D", "n_y"), ("Q", "n_o2")],
            ),
            ("u_inv", "INV", &[("A", "n_c"), ("Y", "n_cy")]),
            ("u_tinv", "INV", &[("A", "n_hi"), ("Y", "n_thi")]),
            (
                "u_ff4",
                "DFF",
                &[("CK", "n_clk"), ("D", "n_thi"), ("Q", "n_o4")],
            ),
            (
                "u_ff3",
                "DFF",
                &[("CK", "n_clk"), ("D", "n_cy"), ("Q", "n_o3")],
            ),
        ],
        &[
            ("clk", PortDir::Input, "n_clk"),
            ("din", PortDir::Input, "n_din"),
        ],
    )
}

#[test]
fn tie_only_endpoint_unconstrained() {
    let db = tied();
    let (mut t, diags) = timer(
        &db.snapshot(),
        &format!("{HEAD}set_input_delay 100 -clock clk [get_ports din]\n"),
    );
    let n = only(&diags, TIED_ONLY.as_str());
    assert_eq!(n.severity(), Severity::Note);
    assert_eq!(
        n.message,
        "2 endpoints are reached only from constant nets and are not timed; first: `u_ff/D`, \
         `u_ff4/D`"
    );
    let d = at(&mut t, "u_ff/D");
    let i = t.endpoints().iter().position(|e| e.vertex == d).unwrap();
    assert!(!t.is_constrained(i));
    assert_eq!(t.arrival(d, SC).unwrap(), Vec::new());
    assert!(t.slack(d, SC, El::Late).unwrap().is_none());
    let notes = t.notes().unwrap().to_vec();
    // `u_ff3/D` is behind a floating net, not a constant: it is `TIM0505`, not `TIM0275`.
    let n = only(&notes, NO_LAUNCH.as_str());
    assert!(n.message.ends_with("first: `u_ff3/D`"), "{}", n.message);
    // The gate is timed from `din` alone: 100 plus the delay of B to Y.
    let y = at(&mut t, "u_and/Y");
    let arr = t.arrival(y, SC).unwrap();
    assert_eq!(arr.len(), 1);
    let ff2 = at(&mut t, "u_ff2/D");
    assert!(t.slack(ff2, SC, El::Late).unwrap().is_some());
    assert!(
        !codes(&diags).contains(&UNCONSTRAINED.as_str()),
        "{diags:?}"
    );
}

/// The net arcs of a constant net are disabled: the net of a tie cell, and a net tied to a
/// value in the database (`NetTable::constant`) that has a driver.
#[test]
fn const_net_disables_arcs() {
    let mut db = tied();
    let (t, _) = timer(&db.snapshot(), HEAD);
    let net_arcs = |t: &Timer, sink: &str| {
        let v = t.vertex(sink).unwrap();
        t.graph()
            .fanin
            .row(v.0 as usize)
            .iter()
            .filter(|a| matches!(t.graph().arcs.kind[a.0 as usize], ArcKind::Net(_)))
            .map(|a| t.graph().arcs.disabled[a.0 as usize])
            .collect::<Vec<_>>()
    };
    assert_eq!(net_arcs(&t, "u_ff/D"), [true]);
    assert_eq!(net_arcs(&t, "u_and/A"), [true]);
    assert_eq!(net_arcs(&t, "u_and/B"), [false]);
    assert_eq!(net_arcs(&t, "u_ff2/D"), [false]);
    // Tie `n_y`, which `u_and` drives, to 0: its arc to `u_ff2/D` is disabled too, and
    // `u_ff2/D` is reached only from constants.
    let snap = db.snapshot();
    let d = &snap.design;
    let n_y = (0..d.nets.len())
        .map(sc_core::id::NetId::new)
        .find(|&n| d.net_name(n) == "n_y")
        .unwrap();
    let mut x = db.begin();
    x.set_net_constant(n_y, Some(false)).unwrap();
    let _ = x.commit("tie");
    let (t, diags) = timer(&db.snapshot(), HEAD);
    assert_eq!(net_arcs(&t, "u_ff2/D"), [true]);
    let n = only(&diags, TIED_ONLY.as_str());
    assert!(n.message.starts_with("3 endpoints"), "{}", n.message);
}

/// `rb -> u_r/RB -> (clear arc) -> u_r/Q -> dout`: the clear arc is not in the graph by
/// default (`TIM0110`), so `Q` has only the clock launch; with `timing.preset_clear_arcs` the
/// reset path from the port is timed through it.
fn reset_flop() -> sc_db::Snapshot {
    design(
        &[(
            "u_r",
            "DFFR",
            &[
                ("CK", "n_clk"),
                ("D", "n_din"),
                ("RB", "n_rb"),
                ("Q", "n_o"),
            ],
        )],
        &[
            ("clk", PortDir::Input, "n_clk"),
            ("din", PortDir::Input, "n_din"),
            ("rb", PortDir::Input, "n_rb"),
            ("dout", PortDir::Output, "n_o"),
        ],
    )
}

const RESET_SDC: &str = "set_input_delay 100 -clock clk [get_ports {din rb}]\n\
                         set_output_delay 50 -clock clk [get_ports dout]\n";

#[test]
fn preset_clear_arcs_are_off_by_default_tim0110() {
    let snap = reset_flop();
    let (mut t, diags) = timer(&snap, &format!("{HEAD}{RESET_SDC}"));
    let d = only(&diags, PRESET_CLEAR_OFF.as_str());
    assert_eq!(d.severity(), Severity::Note);
    assert_eq!(
        d.message,
        "1 asynchronous preset and clear arcs are not timed because `timing.preset_clear_arcs` \
         is false; first: `u_r/RB` to `u_r/Q`"
    );
    let (rb, q) = (at(&mut t, "u_r/RB"), at(&mut t, "u_r/Q"));
    assert_eq!(t.graph().fanout.row(rb.0 as usize), &[]);
    // Only the clock launch reaches `Q`.
    let arr = t.arrival(q, SC).unwrap();
    assert_eq!(arr.len(), 1, "{arr:?}");
    let tag = t
        .tags(crate::types::Scenario(0))
        .unwrap()
        .get(arr[0].0)
        .unwrap();
    assert_eq!(tag.from, Origin::Internal);
    close2(
        arr[0].1[El::Late.idx()],
        [ckq_d(true, 0.0, 0.0), ckq_d(false, 0.0, 0.0)],
    );
}

#[test]
fn preset_clear_arcs_knob_times_the_reset_path() {
    let snap = reset_flop();
    let k = TimingKnobs {
        preset_clear_arcs: true,
        ..knobs()
    };
    let (mut t, diags) = timer_with(&snap, &format!("{HEAD}{RESET_SDC}"), &k).unwrap();
    assert!(!codes(&diags).contains(&"TIM0110"), "{diags:?}");
    let q = at(&mut t, "u_r/Q");
    let arr = t.arrival(q, SC).unwrap();
    assert_eq!(arr.len(), 2, "{arr:?}");
    let port = arr
        .iter()
        .find(|(id, _)| {
            t.tags(crate::types::Scenario(0))
                .unwrap()
                .get(*id)
                .unwrap()
                .from
                == Origin::Port
        })
        .unwrap();
    // The clear arc is positive unate with the clock-to-output tables, from the port at 100
    // with slew 0 into no load.
    close2(
        port.1[El::Late.idx()],
        [
            100.0 + ckq_d(true, 0.0, 0.0),
            100.0 + ckq_d(false, 0.0, 0.0),
        ],
    );
}

/// A clear pin with recovery and removal checks is an endpoint of its own kind and has slacks;
/// a pin with a minimum pulse width check is listed as not checked, and never passes.
#[test]
fn recovery_endpoint_is_timed_and_pulse_width_is_unchecked_tim0509() {
    let snap = design(
        &[(
            "u_r",
            "DFFR",
            &[
                ("CK", "n_clk"),
                ("D", "n_din"),
                ("RB", "n_rb"),
                ("Q", "n_o"),
            ],
        )],
        &[
            ("clk", PortDir::Input, "n_clk"),
            ("din", PortDir::Input, "n_din"),
            ("rb", PortDir::Input, "n_rb"),
            ("dout", PortDir::Output, "n_o"),
        ],
    );
    let (mut t, diags) = timer(
        &snap,
        &format!("{HEAD}set_input_delay 100 -clock clk [get_ports {{din rb}}]\n"),
    );
    let msgs: Vec<&str> = diags
        .iter()
        .filter(|d| d.code() == CHECK_NOT_DONE)
        .map(|d| {
            assert_eq!(d.severity(), Severity::Note);
            d.message.as_str()
        })
        .collect();
    assert_eq!(
        msgs,
        [
            "1 pins have minimum pulse width checks, which the timer does not do; they \
             are not checked; first: `u_r/CK`",
        ]
    );
    let rb = at(&mut t, "u_r/RB");
    let ep = t.endpoints().iter().find(|e| e.vertex == rb).unwrap();
    assert_eq!(ep.kind, crate::checks::EndKind::AsyncPin);
    assert!(t.slack(rb, SC, El::Late).unwrap().is_some());
    assert!(t.slack(rb, SC, El::Early).unwrap().is_some());
}

/// `-multiply_by 3` of 1000 ps is 1000/3 ps, held exactly: the closest edges of the master and
/// the generated clock are a third of the master period apart, not 1 fs.
#[test]
fn multiply_by_3_and_7_are_exact() {
    for (master, n) in [(1000.0_f64, 3_u32), (10_000.0, 7)] {
        let text = format!(
            "set_units -time ps -capacitance fF\n\
             create_clock -name clk -period {master} -waveform {{0 {}}} [get_ports clk]\n\
             create_generated_clock -name div -source [get_ports clk] -multiply_by {n} \
             [get_pins u_div/Q]\n",
            master / 2.0
        );
        let (t, diags) = timer(&divider(), &text);
        assert!(
            !codes(&diags).contains(&COMMON_PERIOD_LONG.as_str()),
            "{diags:?}"
        );
        let step = master / f64::from(n);
        close(t.resolved().clocks[1].period, step);
        let r = t.rel.get(ClockId(0), Rf::Rise, ClockId(1), Rf::Rise);
        close(r.setup, step);
        close(r.hold, 0.0);
        let r = t.rel.get(ClockId(1), Rf::Rise, ClockId(0), Rf::Rise);
        close(r.setup, step);
        // The falling edge of the generated clock is half a step after its rising edge.
        let r = t.rel.get(ClockId(0), Rf::Rise, ClockId(1), Rf::Fall);
        close(r.setup, step / 2.0);
    }
}

/// `-edges {5 7 10}` (BC09 Figure 7-16): edges beyond the first period of the master. With the
/// master of 1000 ps the clock rises at 2000 and falls at 3000 with a period of 2500, so its
/// falling edge one period earlier is at 500.
#[test]
fn edges_beyond_one_period() {
    let (mut t, _) = generated("-edges {5 7 10}", "");
    assert_eq!(waveform(&t), (2500.0, vec![2000.0, 3000.0]));
    close(clock_at(&mut t, "u_ff/CK", Rf::Rise), 2000.0);
    // The edges of the two clocks meet on a grid of 500 (gcd of 1000 and 2500), and the
    // falling edge of `div` at 3000 is on it, so the closest falling edge after a rising edge
    // of the master is 500 later.
    let r = t.rel.get(ClockId(0), Rf::Rise, ClockId(1), Rf::Fall);
    close(r.setup, 500.0);
}

/// A divider clocked by the inverted master counts the edges of the master as its clock pin
/// sees them: it rises at the falling edge of `clk` (500) and falls one master period later.
#[test]
fn an_inverted_source_counts_the_inverted_master() {
    let snap = design(
        &[
            ("u_ci", "INV", &[("A", "n_clk"), ("Y", "n_clkb")]),
            (
                "u_div",
                "DFF",
                &[("CK", "n_clkb"), ("D", "n_din"), ("Q", "n_div")],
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
    );
    let (mut t, _) = timer(
        &snap,
        &format!(
            "{HEAD}create_generated_clock -name div -source [get_pins u_div/CK] -divide_by 2 \
             [get_pins u_div/Q]\n"
        ),
    );
    assert_eq!(waveform(&t), (2000.0, vec![500.0, 1500.0]));
    assert_eq!(
        t.resolved().clocks[1]
            .generated
            .as_ref()
            .unwrap()
            .master_edge,
        [Rf::Fall, Rf::Fall]
    );
    close(clock_at(&mut t, "u_ff/CK", Rf::Rise), 500.0);
    // Through a non-unate arc the source pin sees both polarities: `TIM0279`.
    let snap = design(
        &[
            ("u_ci", "NU", &[("A", "n_clk"), ("Y", "n_clkb")]),
            (
                "u_div",
                "DFF",
                &[("CK", "n_clkb"), ("D", "n_din"), ("Q", "n_div")],
            ),
        ],
        &[
            ("clk", PortDir::Input, "n_clk"),
            ("din", PortDir::Input, "n_din"),
        ],
    );
    let e = timer_with(
        &snap,
        &format!(
            "{HEAD}create_generated_clock -name div -source [get_pins u_div/CK] -divide_by 2 \
             [get_pins u_div/Q]\n"
        ),
        &knobs(),
    )
    .err()
    .unwrap();
    assert_eq!(*e.code(), GEN_SOURCE_BOTH);
    assert_eq!(
        e.message,
        "generated clock `div`: its master clock `clk` reaches its source pin `u_div/CK` as both \
         a rising and a falling clock"
    );
}

/// A source pin that the master reaches only as data (the data pin of a flop) is not reached
/// through the clock network: `TIM0271`.
#[test]
fn a_source_the_master_reaches_as_data_is_tim0271() {
    let snap = design(
        &[
            (
                "u_x",
                "DFF",
                &[("CK", "n_clk"), ("D", "n_clk"), ("Q", "n_q")],
            ),
            (
                "u_div",
                "DFF",
                &[("CK", "n_clk"), ("D", "n_din"), ("Q", "n_div")],
            ),
        ],
        &[
            ("clk", PortDir::Input, "n_clk"),
            ("din", PortDir::Input, "n_din"),
        ],
    );
    let e = timer_with(
        &snap,
        &format!(
            "{HEAD}create_generated_clock -name div -source [get_pins u_x/D] -divide_by 2 \
             [get_pins u_div/Q]\n"
        ),
        &knobs(),
    )
    .err()
    .unwrap();
    assert_eq!(*e.code(), GEN_SOURCE_UNREACHED);
    assert_eq!(
        e.message,
        "generated clock `div`: no clock defined before it reaches its source pin `u_x/D` \
         through the clock network"
    );
}

/// A toggle divider: `u_div/Q` is the generated clock and feeds its own `D` through an
/// inverter. The feedback is data that the master launches at `u_div/CK` through the clock to
/// output arc; the generated clock does not start as data at `D` and gives no `TIM0274`.
#[test]
fn a_toggle_divider_feedback_is_master_data() {
    let snap = design(
        &[
            (
                "u_div",
                "DFF",
                &[("CK", "n_clk"), ("D", "n_db"), ("Q", "n_div")],
            ),
            ("u_dinv", "INV", &[("A", "n_div"), ("Y", "n_db")]),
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
    );
    let (mut t, diags) = timer(
        &snap,
        &format!(
            "{HEAD}create_generated_clock -name div -source [get_ports clk] -divide_by 2 \
             [get_pins u_div/Q]\n"
        ),
    );
    assert!(
        !codes(&diags).contains(&CLOCK_AT_DATA.as_str()),
        "{diags:?}"
    );
    let a = at(&mut t, "u_dinv/A");
    assert!(!t.clock_net().is_member(a));
    let ck = at(&mut t, "u_ff/CK");
    assert_eq!(t.clock_net().pins_at(ck), [(ck, ClockId(1), Rf::Rise)]);
    // `u_div/Q` drives `u_dinv/A` (2 fF) and `u_ff/CK` (1 fF); the inverter drives `D` (1.5).
    let (qr, qf) = (ckq_d(true, 0.0, 3.0), ckq_d(false, 0.0, 3.0));
    let (sr, sf) = (ckq_s(true, 3.0), ckq_s(false, 3.0));
    let (dr, df) = (qf + inv_d(true, sf, 1.5), qr + inv_d(false, sr, 1.5));
    let (dsr, dsf) = (inv_s(true, sf, 1.5), inv_s(false, sr, 1.5));
    let d = at(&mut t, "u_div/D");
    let arr = t.arrival(d, SC).unwrap();
    assert_eq!(arr.len(), 1);
    assert_eq!(
        t.tags(crate::types::Scenario(0))
            .unwrap()
            .get(arr[0].0)
            .unwrap()
            .clock,
        ClockId(0)
    );
    let s = t.slack(d, SC, El::Late).unwrap().unwrap();
    close2(
        s,
        [
            1000.0 - setup(true, dsr, 0.0) - dr,
            1000.0 - setup(false, dsf, 0.0) - df,
        ],
    );
}

/// A divider whose output is only a port (no clock pin behind it) is where its generated clock
/// is defined, so another generated clock may read it there, with the first as its master: the
/// clock of the pad that an output of the divider drives. The master reaches its own pin.
#[test]
fn a_generated_clock_on_a_divider_without_clock_pins_is_the_master_of_one_on_its_output() {
    let snap = design(
        &[
            (
                "u_div",
                "DFF",
                &[("CK", "n_clk"), ("D", "n_db"), ("Q", "n_div")],
            ),
            ("u_dinv", "INV", &[("A", "n_div"), ("Y", "n_db")]),
        ],
        &[
            ("clk", PortDir::Input, "n_clk"),
            ("sck", PortDir::Output, "n_div"),
        ],
    );
    let (t, diags) = timer(
        &snap,
        &format!(
            "{HEAD}create_generated_clock -name div2 -source [get_ports clk] -divide_by 2 \
             [get_pins u_div/Q]\n\
             create_generated_clock -name sckc -divide_by 1 -source [get_pins u_div/Q] \
             -master_clock [get_clocks div2] [get_ports sck]\n"
        ),
    );
    assert!(
        !codes(&diags).contains(&GEN_SOURCE_UNREACHED.as_str()),
        "{diags:?}"
    );
    let names: Vec<(&str, f64)> = t
        .resolved()
        .clocks
        .iter()
        .map(|c| (c.name.as_str(), c.period))
        .collect();
    assert_eq!(names, [("clk", 1000.0), ("div2", 2000.0), ("sckc", 2000.0)]);
}

/// `TOGGLE_SDC` on [`buffered_toggle`].
const TOGGLE_SDC: &str = "set_units -time ps -capacitance fF\n\
    create_clock -name clk -period 1000 -waveform {0 500} [get_ports clk]\n\
    create_generated_clock -name div -source [get_ports clk] -divide_by 2 [get_pins u_div/Q]\n";

/// A toggle divider behind a buffer (two inverters): `u_div/Q -> u_b1 -> u_b2 -> {u_ff/CK,
/// u_fb -> u_div/D}`.
fn buffered_toggle() -> sc_db::Db {
    design_db(
        &[
            (
                "u_div",
                "DFF",
                &[("CK", "n_clk"), ("D", "n_db"), ("Q", "n_div")],
            ),
            ("u_b1", "INV", &[("A", "n_div"), ("Y", "n_b1")]),
            ("u_b2", "INV", &[("A", "n_b1"), ("Y", "n_b2")]),
            ("u_fb", "INV", &[("A", "n_b2"), ("Y", "n_db")]),
            ("u_ff", "DFF", &[("CK", "n_b2"), ("D", "n_o"), ("Q", "n_o")]),
        ],
        &[("clk", PortDir::Input, "n_clk")],
    )
}

/// Every kept pin of a generated clock on a register output carries the data the register
/// launches: through the buffer the feedback still reaches `u_div/D`, from the formulas.
#[test]
fn a_buffered_toggle_divider_keeps_its_feedback() {
    let db = buffered_toggle();
    let (mut t, diags) = timer(&db.snapshot(), TOGGLE_SDC);
    assert!(
        !codes(&diags).contains(&CLOCK_AT_DATA.as_str()),
        "{diags:?}"
    );
    let ck = at(&mut t, "u_ff/CK");
    assert_eq!(t.clock_net().pins_at(ck), [(ck, ClockId(1), Rf::Rise)]);
    // u_div/Q drives u_b1/A (2 fF); u_b1 drives u_b2/A (2); u_b2 drives u_ff/CK (1) and u_fb/A
    // (2); u_fb drives u_div/D (1.5).
    let (q, qs) = (
        [ckq_d(true, 0.0, 2.0), ckq_d(false, 0.0, 2.0)],
        [ckq_s(true, 2.0), ckq_s(false, 2.0)],
    );
    let inv = |a: [f64; 2], s: [f64; 2], c: f64| {
        (
            [a[1] + inv_d(true, s[1], c), a[0] + inv_d(false, s[0], c)],
            [inv_s(true, s[1], c), inv_s(false, s[0], c)],
        )
    };
    let (a1, s1) = inv(q, qs, 2.0);
    let (a2, s2) = inv(a1, s1, 3.0);
    let (a3, s3) = inv(a2, s2, 1.5);
    let d = at(&mut t, "u_div/D");
    let s = t.slack(d, SC, El::Late).unwrap().unwrap();
    close2(
        s,
        [
            1000.0 - setup(true, s3[0], 0.0) - a3[0],
            1000.0 - setup(false, s3[1], 0.0) - a3[1],
        ],
    );
    // The buffer output is in the network and carries the data too; the clock pin does not.
    let y = at(&mut t, "u_b2/Y");
    assert!(t.clock_net().is_member(y) && !t.clock_net().is_ideal(y));
    assert!(t.clock_net().is_ideal(ck));
    close2(late(&mut t, "u_b2/Y"), a2);
}

/// A local edit of the buffered divider: a sync with `timing.check_full` agrees with a fresh
/// timer, and after a netlist edit that builds again the feedback is still timed.
#[test]
fn a_buffered_toggle_divider_syncs_like_a_fresh_timer() {
    use sc_core::geom::{Orient, Point};
    let mut db = buffered_toggle();
    let k = crate::knobs::TimingKnobs {
        wire: "steiner".to_owned(),
        check_full: true,
        ..knobs()
    };
    let mut cons = db.begin();
    cons.add_constraints(
        "t.sdc",
        "default",
        crate::timer::tests::parse(TOGGLE_SDC).cmds,
    )
    .unwrap();
    let _ = cons.commit("sdc");
    let (mut t, _) = Timer::from_db_committed(
        &db,
        &k,
        &crate::knobs::WireKnobs::default(),
        &sc_kernel::Job::new(None),
    )
    .unwrap();
    t.update(&sc_kernel::Job::new(None)).unwrap();
    let snap = db.snapshot();
    let d = &snap.design;
    let inst = |name: &str| {
        (0..d.insts.len())
            .map(sc_core::id::InstId::new)
            .find(|&i| d.inst_name(i) == name)
            .unwrap()
    };
    let (fb, ff) = (inst("u_fb"), inst("u_ff"));
    let mut x = db.begin();
    x.place(
        fb,
        Point { x: 90_000, y: 0 },
        Orient::N,
        sc_db::PlaceStatus::Placed,
    )
    .unwrap();
    let _ = x.commit("move");
    t.sync_db(&db, &sc_kernel::Job::new(None)).unwrap();
    assert_eq!(t.incr_stats().rebuilds, 0);
    let fresh = |db: &sc_db::Db| {
        let (mut f, _) = Timer::from_db_committed(
            db,
            &k,
            &crate::knobs::WireKnobs::default(),
            &sc_kernel::Job::new(None),
        )
        .unwrap();
        let v = at(&mut f, "u_div/D");
        f.slack(v, SC, El::Late).unwrap()
    };
    let v = at(&mut t, "u_div/D");
    let got = t.slack(v, SC, El::Late).unwrap();
    assert!(got.is_some());
    assert_eq!(got, fresh(&db));
    // A netlist edit that changes the kept network: `u_ff/CK` reads `u_b1`, so `u_b2` leaves
    // the clock network and is only a data path to the feedback. The timer builds again, and
    // `u_b2/Y` now carries data and no clock.
    let snap = db.snapshot();
    let d = &snap.design;
    let pin_ck = (0..d.pins.len())
        .map(sc_core::id::PinId::new)
        .find(|&p| *d.pins.inst.get(p.raw()) == ff && db.name(*d.pins.port.get(p.raw())) == "CK")
        .unwrap();
    let n_b1 = (0..d.nets.len())
        .map(sc_core::id::NetId::new)
        .find(|&n| d.net_name(n) == "n_b1")
        .unwrap();
    let before = t.incr_stats().rebuilds;
    let mut x = db.begin();
    x.connect(pin_ck, Some(n_b1)).unwrap();
    let _ = x.commit("rewire");
    t.sync_db(&db, &sc_kernel::Job::new(None)).unwrap();
    assert!(t.incr_stats().rebuilds > before);
    let y = at(&mut t, "u_b2/Y");
    assert!(!t.clock_net().is_member(y));
    let v = at(&mut t, "u_div/D");
    let got = t.slack(v, SC, El::Late).unwrap();
    assert!(got.is_some());
    assert_eq!(got, fresh(&db));
}

/// Two `-source` pins that the master reaches with opposite polarities, each through unate
/// arcs: `TIM0281` names the pair. A non-unate arc stays `TIM0279`.
#[test]
fn source_pins_of_opposite_polarity_are_tim0281() {
    let snap = design(
        &[
            ("u_ci", "INV", &[("A", "n_clk"), ("Y", "n_clkb")]),
            (
                "u_a",
                "DFF",
                &[("CK", "n_clk"), ("D", "n_din"), ("Q", "n_qa")],
            ),
            (
                "u_b",
                "DFF",
                &[("CK", "n_clkb"), ("D", "n_din"), ("Q", "n_div")],
            ),
        ],
        &[
            ("clk", PortDir::Input, "n_clk"),
            ("din", PortDir::Input, "n_din"),
        ],
    );
    let e = timer_with(
        &snap,
        &format!(
            "{HEAD}create_generated_clock -name div -source [get_pins {{u_a/CK u_b/CK}}] \
             -divide_by 2 [get_pins u_b/Q]\n"
        ),
        &knobs(),
    )
    .err()
    .unwrap();
    assert_eq!(*e.code(), GEN_SOURCE_OPPOSITE);
    assert_eq!(
        e.message,
        "generated clock `div`: its master clock `clk` reaches its source pins `u_a/CK` and \
         `u_b/CK` with opposite polarities"
    );
}

/// A chain of `-multiply_by` factors whose product is finer than 2^-40 fs: `TIM0280`.
#[test]
fn a_too_fine_multiply_chain_is_tim0280() {
    let e = timer_with(
        &divider(),
        &format!(
            "{HEAD}create_generated_clock -name m1 -source [get_ports clk] -multiply_by 2097152 \
             [get_pins u_div/Q]\n\
             create_generated_clock -name m2 -source [get_pins u_ff/CK] -multiply_by 1048576 \
             [get_pins u_ff/Q]\n"
        ),
        &knobs(),
    )
    .err()
    .unwrap();
    assert_eq!(*e.code(), GEN_TOO_FINE);
    assert_eq!(
        e.message,
        "generated clock `m2`: its edges cannot be held exactly in 2^-40 fs and 128 bits"
    );
}

/// Two clocks that each fit but whose times on their common fraction of a femtosecond do not
/// fit 128 bits: `TIM0282` names the pair, never a saturated relation.
#[test]
fn a_relation_that_cannot_be_exact_is_tim0282() {
    let snap = design(
        &[
            (
                "u_g1",
                "DFF",
                &[("CK", "n_clk"), ("D", "n_din"), ("Q", "n_g1")],
            ),
            (
                "u_g2",
                "DFF",
                &[("CK", "n_g1"), ("D", "n_din"), ("Q", "n_g2")],
            ),
            (
                "u_g3",
                "DFF",
                &[("CK", "n_clk"), ("D", "n_din"), ("Q", "n_g3")],
            ),
        ],
        &[
            ("clk", PortDir::Input, "n_clk"),
            ("din", PortDir::Input, "n_din"),
        ],
    );
    let e = timer_with(
        &snap,
        "set_units -time ps -capacitance fF\n\
         create_clock -name clk -period 1000000000000000 [get_ports clk]\n\
         create_generated_clock -name a -source [get_ports clk] -multiply_by 1048576 \
         [get_pins u_g1/Q]\n\
         create_generated_clock -name b -source [get_pins u_g2/CK] -multiply_by 1048576 \
         [get_pins u_g2/Q]\n\
         create_generated_clock -name c -source [get_ports clk] -edges {1 2 4000000001} \
         [get_pins u_g3/Q]\n",
        &knobs(),
    )
    .err()
    .unwrap();
    assert_eq!(*e.code(), RELATION_TOO_FINE);
    assert_eq!(
        e.message,
        "clocks `b` and `c`: their edges on a common fraction of a femtosecond do not fit 128 \
         bits, so their setup and hold relation cannot be exact"
    );
}

/// `TIM0276` names non-unate arcs of the final clock network only: a non-unate arc on the
/// feedback of a divider, which the trace drops, is not reported.
#[test]
fn a_dropped_non_unate_arc_is_not_tim0276() {
    let snap = design(
        &[
            (
                "u_div",
                "DFF",
                &[("CK", "n_clk"), ("D", "n_db"), ("Q", "n_div")],
            ),
            ("u_fb", "NU", &[("A", "n_div"), ("Y", "n_db")]),
            (
                "u_ff",
                "DFF",
                &[("CK", "n_div"), ("D", "n_din"), ("Q", "n_o")],
            ),
        ],
        &[
            ("clk", PortDir::Input, "n_clk"),
            ("din", PortDir::Input, "n_din"),
        ],
    );
    let (_, diags) = timer(&snap, TOGGLE_SDC);
    assert!(
        !codes(&diags).contains(&CLOCK_NON_UNATE.as_str()),
        "{diags:?}"
    );
}

/// A generated clock on a register output behind a clock gate: the gate output is in the
/// network of the clock, not between its source and a clock pin, so it carries no data of the
/// register, and a clock that reaches a gate input there that leads to no clock pin starts as
/// data (`TIM0274`), as it would from a clock defined on a port.
#[test]
fn a_clock_gate_behind_a_divider_is_an_ordinary_clock_network() {
    let snap = design(
        &[
            (
                "u_div",
                "DFF",
                &[("CK", "n_clk"), ("D", "n_din"), ("Q", "n_div")],
            ),
            (
                "u_g",
                "ICG",
                &[("CLK", "n_div"), ("GATE", "n_din"), ("GCLK", "n_gclk")],
            ),
            (
                "u_ff",
                "DFF",
                &[("CK", "n_gclk"), ("D", "n_din"), ("Q", "n_o")],
            ),
            (
                "u_and",
                "AND2",
                &[("A", "n_gclk"), ("B", "n_din"), ("Y", "n_y")],
            ),
            (
                "u_x",
                "DFF",
                &[("CK", "n_clk"), ("D", "n_y"), ("Q", "n_ox")],
            ),
        ],
        &[
            ("clk", PortDir::Input, "n_clk"),
            ("din", PortDir::Input, "n_din"),
        ],
    );
    let (mut t, diags) = timer(
        &snap,
        &format!(
            "{HEAD}create_generated_clock -name div -source [get_ports clk] -divide_by 2 \
             [get_pins u_div/Q]\n"
        ),
    );
    let n = only(&diags, CLOCK_AT_DATA.as_str());
    assert_eq!(
        n.message,
        "clock `div` stops at pin `u_and/A`, which is not a clock pin and leads to no clock \
         pin; the clock is timed as data from there"
    );
    let gclk = at(&mut t, "u_g/GCLK");
    assert!(t.clock_net().is_ideal(gclk));
    let q = at(&mut t, "u_div/Q");
    assert!(t.clock_net().is_member(q) && !t.clock_net().is_ideal(q));
    // The clock reaches `u_x/D` as data from `u_and/A`.
    let d = at(&mut t, "u_x/D");
    let arr = t.arrival(d, SC).unwrap();
    assert!(
        arr.iter().any(|(id, _)| t
            .tags(crate::types::Scenario(0))
            .unwrap()
            .get(*id)
            .unwrap()
            .clock
            == ClockId(1)),
        "{arr:?}"
    );
}

/// Chains of `-multiply_by` to 2^40 and to 3^24 fit one by one, and their common fraction of a
/// femtosecond (above 2^64) is no reason for `TIM0282`: the relation is exact.
#[test]
fn a_common_fraction_above_64_bits_is_exact() {
    let snap = design(
        &[
            (
                "u_a1",
                "DFF",
                &[("CK", "n_clk"), ("D", "n_din"), ("Q", "n_a1")],
            ),
            (
                "u_a2",
                "DFF",
                &[("CK", "n_a1"), ("D", "n_din"), ("Q", "n_a2")],
            ),
            (
                "u_b1",
                "DFF",
                &[("CK", "n_clk"), ("D", "n_din"), ("Q", "n_b1")],
            ),
            (
                "u_b2",
                "DFF",
                &[("CK", "n_b1"), ("D", "n_din"), ("Q", "n_b2")],
            ),
        ],
        &[
            ("clk", PortDir::Input, "n_clk"),
            ("din", PortDir::Input, "n_din"),
        ],
    );
    let (t, _) = timer(
        &snap,
        &format!(
            "{HEAD}create_generated_clock -name a1 -source [get_ports clk] -multiply_by 1048576 \
             [get_pins u_a1/Q]\n\
             create_generated_clock -name a2 -source [get_pins u_a2/CK] -multiply_by 1048576 \
             [get_pins u_a2/Q]\n\
             create_generated_clock -name b1 -source [get_ports clk] -multiply_by 531441 \
             [get_pins u_b1/Q]\n\
             create_generated_clock -name b2 -source [get_pins u_b2/CK] -multiply_by 531441 \
             [get_pins u_b2/Q]\n"
        ),
    );
    // Both rise at 0 and their periods are 1000 ps over 2^40 and over 3^24, so the closest
    // rising edges are 1000 ps over 2^40 * 3^24 apart.
    let r = t.rel.get(ClockId(2), Rf::Rise, ClockId(4), Rf::Rise);
    close(r.setup * 2_f64.powi(40) * 3_f64.powi(24) / 1000.0, 1.0);
    close(r.hold, 0.0);
}

// Constants through logic and case analysis. The hand library gives `AND2`, `OR2` and `INV`
// their Liberty function; `TIEHI` and `TIELO` are the tie cells.

const CONST_PORTS: &[(&str, PortDir, &str)] = &[
    ("clk", PortDir::Input, "n_clk"),
    ("din", PortDir::Input, "n_din"),
    ("en", PortDir::Input, "n_en"),
    ("dout", PortDir::Output, "n_o"),
];

/// Whether the cell arc from pin `from` to pin `to` is disabled.
fn cell_arc_off(t: &Timer, from: &str, to: &str) -> bool {
    let (f, v) = (t.vertex(from).unwrap(), t.vertex(to).unwrap());
    let g = t.graph();
    let arcs: Vec<bool> = g
        .fanin
        .row(v.0 as usize)
        .iter()
        .filter(|a| {
            g.arcs.from[a.0 as usize] == f.0
                && matches!(g.arcs.kind[a.0 as usize], ArcKind::Cell(_))
        })
        .map(|a| g.arcs.disabled[a.0 as usize])
        .collect();
    assert_eq!(arcs.len(), 1, "{from} to {to}");
    arcs[0]
}

type Inst<'a> = (&'a str, &'a str, &'a [(&'a str, &'a str)]);

/// `AND2(n_a, din) -> u_ff/D` and the instances `extra` (which drive or use `n_a`).
fn and_into_flop(extra: &[Inst<'_>]) -> sc_db::Snapshot {
    let mut insts: Vec<Inst<'_>> = vec![
        (
            "u_and",
            "AND2",
            &[("A", "n_a"), ("B", "n_din"), ("Y", "n_y")],
        ),
        (
            "u_ff",
            "DFF",
            &[("CK", "n_clk"), ("D", "n_y"), ("Q", "n_o")],
        ),
    ];
    insts.extend_from_slice(extra);
    design(&insts, CONST_PORTS)
}

const TIE_LO_A: Inst<'static> = ("u_t", "TIELO", &[("LO", "n_a")]);
const TIE_HI_A: Inst<'static> = ("u_t", "TIEHI", &[("HI", "n_a")]);
const DIN_DELAY: &str = "set_input_delay 100 -clock clk [get_ports din]\n";

#[test]
fn constant_zero_into_and_disables_both_arcs_and_the_flop_check() {
    let snap = and_into_flop(&[TIE_LO_A]);
    let (mut t, diags) = timer(&snap, &format!("{HEAD}{DIN_DELAY}"));
    // A 0 on an AND input forces 0: the other input cannot change the output.
    assert!(cell_arc_off(&t, "u_and/A", "u_and/Y"));
    assert!(cell_arc_off(&t, "u_and/B", "u_and/Y"));
    let n = only(&diags, "TIM0111");
    assert_eq!(n.severity(), Severity::Note);
    assert_eq!(
        n.message,
        "constants disable 2 cell arcs and 1 net arcs: 1 nets became constant through logic or \
         case analysis and 0 sink pins took a case analysis value"
    );
    // The flop data pin is behind a constant net: it is not timed, like a tied pin.
    let tied = only(&diags, TIED_ONLY.as_str());
    assert!(
        tied.message.ends_with("first: `u_ff/D`"),
        "{}",
        tied.message
    );
    let d = at(&mut t, "u_ff/D");
    assert_eq!(t.arrival(d, SC).unwrap(), Vec::new());
    assert!(t.slack(d, SC, El::Late).unwrap().is_none());
    assert!(t.slack(d, SC, El::Early).unwrap().is_none());
}

#[test]
fn constant_one_into_and_disables_only_its_own_arc() {
    let snap = and_into_flop(&[TIE_HI_A]);
    let (mut t, diags) = timer(&snap, &format!("{HEAD}{DIN_DELAY}"));
    assert!(cell_arc_off(&t, "u_and/A", "u_and/Y"));
    assert!(!cell_arc_off(&t, "u_and/B", "u_and/Y"));
    let n = only(&diags, "TIM0111");
    assert!(
        n.message
            .starts_with("constants disable 1 cell arcs and 0 net arcs: 0 nets"),
        "{}",
        n.message
    );
    let d = at(&mut t, "u_ff/D");
    assert!(t.slack(d, SC, El::Late).unwrap().is_some());
}

/// `TIELO -> AND2.A` makes `n_y` 0, the inverter makes `n_i` 1, and a 1 on an OR input forces
/// 1: the arc from `din` through the second gate is disabled two levels from the tie.
#[test]
fn constant_through_two_levels() {
    let snap = design(
        &[
            TIE_LO_A,
            (
                "u_and",
                "AND2",
                &[("A", "n_a"), ("B", "n_din"), ("Y", "n_y")],
            ),
            ("u_inv", "INV", &[("A", "n_y"), ("Y", "n_i")]),
            ("u_or", "OR2", &[("A", "n_i"), ("B", "n_din"), ("Y", "n_z")]),
            (
                "u_ff",
                "DFF",
                &[("CK", "n_clk"), ("D", "n_z"), ("Q", "n_o")],
            ),
        ],
        CONST_PORTS,
    );
    let (mut t, diags) = timer(&snap, &format!("{HEAD}{DIN_DELAY}"));
    for (f, to) in [
        ("u_and/A", "u_and/Y"),
        ("u_and/B", "u_and/Y"),
        ("u_inv/A", "u_inv/Y"),
        ("u_or/A", "u_or/Y"),
        ("u_or/B", "u_or/Y"),
    ] {
        assert!(cell_arc_off(&t, f, to), "{f}");
    }
    let n = only(&diags, "TIM0111");
    assert!(
        n.message
            .starts_with("constants disable 5 cell arcs and 3 net arcs: 3 nets became"),
        "{}",
        n.message
    );
    let d = at(&mut t, "u_ff/D");
    assert!(t.slack(d, SC, El::Late).unwrap().is_none());
}

/// Two tie instances at different values: the gate is constant whichever the order.
#[test]
fn ties_at_different_values_make_the_gate_constant() {
    let snap = design(
        &[
            ("u_t1", "TIEHI", &[("HI", "n_a")]),
            ("u_t2", "TIELO", &[("LO", "n_din")]),
            (
                "u_and",
                "AND2",
                &[("A", "n_a"), ("B", "n_din"), ("Y", "n_y")],
            ),
            (
                "u_ff",
                "DFF",
                &[("CK", "n_clk"), ("D", "n_y"), ("Q", "n_o")],
            ),
        ],
        &[
            ("clk", PortDir::Input, "n_clk"),
            ("dout", PortDir::Output, "n_o"),
        ],
    );
    let (t, diags) = timer(&snap, HEAD);
    assert!(cell_arc_off(&t, "u_and/A", "u_and/Y"));
    assert!(cell_arc_off(&t, "u_and/B", "u_and/Y"));
    let tied = only(&diags, TIED_ONLY.as_str());
    assert!(
        tied.message.ends_with("first: `u_ff/D`"),
        "{}",
        tied.message
    );
}

#[test]
fn case_analysis_on_a_port() {
    let snap = design(
        &[
            (
                "u_and",
                "AND2",
                &[("A", "n_en"), ("B", "n_din"), ("Y", "n_y")],
            ),
            (
                "u_ff",
                "DFF",
                &[("CK", "n_clk"), ("D", "n_y"), ("Q", "n_o")],
            ),
        ],
        CONST_PORTS,
    );
    let sdc = |v: u8| format!("{HEAD}{DIN_DELAY}set_case_analysis {v} [get_ports en]\n");
    let (mut t, diags) = timer(&snap, &sdc(0));
    assert!(cell_arc_off(&t, "u_and/A", "u_and/Y"));
    assert!(cell_arc_off(&t, "u_and/B", "u_and/Y"));
    let n = only(&diags, "TIM0111");
    assert!(
        n.message
            .starts_with("constants disable 2 cell arcs and 2 net arcs: 2 nets became"),
        "{}",
        n.message
    );
    let d = at(&mut t, "u_ff/D");
    assert!(t.slack(d, SC, El::Late).unwrap().is_none());
    // A 1 is the non-controlling value of AND: the data input stays timed.
    let (mut t, _) = timer(&snap, &sdc(1));
    assert!(cell_arc_off(&t, "u_and/A", "u_and/Y"));
    assert!(!cell_arc_off(&t, "u_and/B", "u_and/Y"));
    let d = at(&mut t, "u_ff/D");
    assert!(t.slack(d, SC, El::Late).unwrap().is_some());
}

#[test]
fn case_analysis_on_an_input_pin() {
    let snap = and_into_flop(&[("u_b", "INV", &[("A", "n_din"), ("Y", "n_a")])]);
    let sdc = format!("{HEAD}{DIN_DELAY}set_case_analysis 1 [get_pins u_and/A]\n");
    let (mut t, diags) = timer(&snap, &sdc);
    // Only that sink takes the value: the inverter's output net stays a net.
    assert!(cell_arc_off(&t, "u_and/A", "u_and/Y"));
    assert!(!cell_arc_off(&t, "u_and/B", "u_and/Y"));
    assert!(!cell_arc_off(&t, "u_b/A", "u_b/Y"));
    let n = only(&diags, "TIM0111");
    assert!(n.message.contains("1 sink pins took"), "{}", n.message);
    assert_eq!(t.graph().sink_const.len(), 1);
    let d = at(&mut t, "u_ff/D");
    assert!(t.slack(d, SC, El::Late).unwrap().is_some());
}

#[test]
fn case_analysis_against_a_tie_is_tim0112() {
    let snap = and_into_flop(&[TIE_HI_A]);
    let sdc = format!("{HEAD}set_case_analysis 0 [get_pins u_and/A]\n");
    let (t, diags) = timer(&snap, &sdc);
    let c = only(&diags, "TIM0112");
    assert_eq!(c.severity(), Severity::Warning);
    assert_eq!(
        c.message,
        "1 `set_case_analysis` values on a pin that is held at the other value; the value of \
         the command is used; first: `u_and/A`"
    );
    // The command's 0 wins: the AND is constant 0.
    assert!(cell_arc_off(&t, "u_and/B", "u_and/Y"));
}

#[test]
fn no_constants_no_change() {
    let snap = and_into_flop(&[("u_b", "INV", &[("A", "n_din"), ("Y", "n_a")])]);
    let (t, diags) = timer(&snap, &format!("{HEAD}{DIN_DELAY}"));
    assert!(!codes(&diags).contains(&"TIM0111"), "{diags:?}");
    assert!(t.graph().arcs.disabled.iter().all(|&d| !d));
    assert_eq!(t.graph().sink_const.len(), 0);
}

/// A flop whose D pin is a constant: the endpoint is not timed (`TIM0275`), so there is no
/// setup or hold slack and it does not enter WNS or TNS. `OpenSTA` disables the clock to D
/// check arcs of a constant D pin as `constant` and reports no check for it.
#[test]
fn constant_flop_d_has_no_check() {
    let snap = design(
        &[
            ("u_t", "TIEHI", &[("HI", "n_a")]),
            (
                "u_ff",
                "DFF",
                &[("CK", "n_clk"), ("D", "n_a"), ("Q", "n_o")],
            ),
        ],
        CONST_PORTS,
    );
    let (mut t, diags) = timer(&snap, HEAD);
    let d = at(&mut t, "u_ff/D");
    assert!(t.slack(d, SC, El::Late).unwrap().is_none());
    assert!(t.slack(d, SC, El::Early).unwrap().is_none());
    only(&diags, TIED_ONLY.as_str());
}

/// Of two values on one port the later command wins, whatever their values.
#[test]
fn the_last_case_analysis_on_a_pin_wins() {
    let snap = design(
        &[
            (
                "u_and",
                "AND2",
                &[("A", "n_en"), ("B", "n_din"), ("Y", "n_y")],
            ),
            (
                "u_ff",
                "DFF",
                &[("CK", "n_clk"), ("D", "n_y"), ("Q", "n_o")],
            ),
        ],
        CONST_PORTS,
    );
    for (first, second, b_off) in [(1, 0, true), (0, 1, false)] {
        let sdc = format!(
            "{HEAD}{DIN_DELAY}set_case_analysis {first} [get_ports en]\n\
             set_case_analysis {second} [get_ports en]\n"
        );
        let (t, _) = timer(&snap, &sdc);
        assert_eq!(
            cell_arc_off(&t, "u_and/B", "u_and/Y"),
            b_off,
            "{first}{second}"
        );
    }
}

/// A pad: the port `io` and the bidirectional pin of the pad cell `u_pad` (`BIO`) are on one
/// net. The chip logic reads `Y` and drives `A` through an AND gate, a loopback through the
/// pad. The flop `u_q1` also drives the gate, and the flop `u_cap` reads `Y`.
fn pad_loopback() -> sc_db::Snapshot {
    design(
        &[
            (
                "u_q1",
                "DFF",
                &[("CK", "n_clk"), ("D", "n_d"), ("Q", "n_q1")],
            ),
            (
                "u_and",
                "AND2",
                &[("A", "n_y"), ("B", "n_q1"), ("Y", "n_a")],
            ),
            (
                "u_pad",
                "BIO",
                &[("A", "n_a"), ("IO", "n_io"), ("Y", "n_y")],
            ),
            (
                "u_cap",
                "DFF",
                &[("CK", "n_clk"), ("D", "n_y"), ("Q", "n_o")],
            ),
        ],
        &[
            ("clk", PortDir::Input, "n_clk"),
            ("d", PortDir::Input, "n_d"),
            ("io", PortDir::Inout, "n_io"),
            ("out", PortDir::Output, "n_o"),
        ],
    )
}

const PAD_SDC: &str = "set_input_delay 100 -clock clk [get_ports d]\n\
     set_input_delay 50 -clock clk [get_ports io]\n\
     set_output_delay 200 -clock clk [get_ports io]\n\
     set_output_delay 10 -clock clk [get_ports out]\n";

fn all_paths(t: &mut Timer) -> Vec<crate::path::Path> {
    let f = crate::path::PathFilter {
        clock: None,
        endpoint: None,
        through: None,
        tag: None,
        el: El::Late,
    };
    t.critical_paths(crate::types::Scenario(0), 100, &f)
        .unwrap()
}

/// A pad with a loopback through the chip logic has no loop: what the cell drives into the
/// pin ends at the port, an endpoint of its output delay, and what the port feeds starts at
/// the port, with its input delay, and goes through the pin into the cell (`OpenSTA` does not
/// time a path from a bidirectional pin back into its instance).
#[test]
fn a_pad_with_a_loopback_has_no_loop_and_its_port_is_an_endpoint_and_a_startpoint() {
    let snap = pad_loopback();
    let (mut t, diags) = timer(&snap, &format!("{HEAD}{PAD_SDC}"));
    assert!(!codes(&diags).contains(&"TIM0103"), "{diags:?}");
    let note = only(&diags, "TIM0114");
    assert!(
        note.message.starts_with("1 bidirectional pins of pads")
            && note.message.contains("`u_pad/IO`"),
        "{}",
        note.message
    );
    let paths = all_paths(&mut t);
    let names = |p: &crate::path::Path| -> Vec<String> {
        p.points.iter().map(|x| x.name.clone()).collect()
    };
    // The output endpoint: the flop `u_q1` through the gate and the cell into the port, which
    // is timed against its output delay of 200 ps in the period of 1000 ps.
    let through = crate::path::PathFilter {
        clock: None,
        endpoint: None,
        through: Some(at(&mut t, "u_and/B")),
        tag: None,
        el: El::Late,
    };
    let from_flop = t
        .critical_paths(crate::types::Scenario(0), 10, &through)
        .unwrap();
    assert_eq!(from_flop.len(), 1, "{from_flop:?}");
    let out = &from_flop[0];
    assert_eq!(out.endpoint_name, "io");
    assert_eq!(names(out).first().map(String::as_str), Some("u_q1/CK"));
    let n = names(out);
    assert!(
        n.iter().any(|x| x == "u_pad/A") && n.iter().any(|x| x == "u_pad/IO"),
        "{n:?}"
    );
    assert_eq!(n.last().map(String::as_str), Some("io"), "{n:?}");
    // The input of the port goes through the pad and the logic and back to the port as an
    // output: the path starts and ends at the port, whose ends are two vertices.
    assert!(
        paths.iter().any(|p| p.endpoint_name == "io"
            && names(p).first().map(String::as_str) == Some("io")
            && names(p).iter().any(|x| x == "u_and/A")),
        "no path from the port through the loopback to the port"
    );
    close(out.required, 800.0);
    // The paths into `u_cap` start at the port, with the input delay, and none starts at the
    // flop: the cell does not feed its own pin back.
    let into: Vec<_> = paths
        .iter()
        .filter(|p| p.endpoint_name == "u_cap/D")
        .collect();
    assert_ne!(into.len(), 0);
    for p in &into {
        let n = names(p);
        assert_eq!(n.first().map(String::as_str), Some("io"), "{n:?}");
        assert!(
            n.iter().any(|x| x == "u_pad/IO") && n.iter().any(|x| x == "u_pad/Y"),
            "{n:?}"
        );
        assert!(p.arrival >= 50.0, "{}", p.arrival);
    }
}

/// With `timing.bidirect_inst_paths` the pin is one vertex again, and the loop is broken.
#[test]
fn bidirect_inst_paths_bring_back_the_loop_of_the_pad() {
    let snap = pad_loopback();
    let k = TimingKnobs {
        bidirect_inst_paths: true,
        ..knobs()
    };
    let (_, diags) = timer_with(&snap, &format!("{HEAD}{PAD_SDC}"), &k).unwrap();
    assert!(codes(&diags).contains(&"TIM0103"), "{diags:?}");
    assert!(!codes(&diags).contains(&"TIM0114"), "{diags:?}");
}

/// An exception `-to` the port of a pad frees the paths that end at the port, which is its
/// end vertex, and leaves the paths that the port feeds.
#[test]
fn a_false_path_to_the_port_of_a_pad_frees_the_output_paths_only() {
    let snap = pad_loopback();
    let sdc = format!("{HEAD}{PAD_SDC}set_false_path -to [get_ports io]\n");
    let (mut t, _) = timer(&snap, &sdc);
    let paths = all_paths(&mut t);
    // The paths into the port are false: the worst of them has no check.
    let into_port: Vec<_> = paths.iter().filter(|p| p.endpoint_name == "io").collect();
    assert!(
        into_port.is_empty(),
        "{:?}",
        into_port.iter().map(|p| p.slack).collect::<Vec<_>>()
    );
    assert!(paths.iter().any(|p| p.endpoint_name == "u_cap/D"));
}

/// A `-through` of a pin, a port, a net or a cell of a split pad covers the driver side of the pin
/// and the end of the port: the path that the pad drives into the port is through it.
#[test]
fn a_through_list_of_a_split_pad_covers_the_driver_side_and_the_end_of_the_port() {
    let snap = pad_loopback();
    let ends_at_io = |through: &str| {
        let sdc = format!("{HEAD}{PAD_SDC}{through}");
        let (mut t, _) = timer(&snap, &sdc);
        all_paths(&mut t)
            .iter()
            .filter(|p| p.endpoint_name == "io")
            .count()
    };
    // Without the exception the output paths into the port are there.
    assert_ne!(ends_at_io(""), 0);
    for through in [
        "[get_pins u_pad/IO]",
        "[get_ports io]",
        "[get_nets n_io]",
        "[get_cells u_pad]",
    ] {
        assert_eq!(
            ends_at_io(&format!("set_false_path -through {through}\n")),
            0,
            "{through}"
        );
    }
    // A pin that the path does not pass leaves it: `u_and/B` is on the output path of the
    // flop, and the path through `u_cap/D` is not.
    assert_ne!(
        ends_at_io("set_false_path -through [get_pins u_cap/D]\n"),
        0
    );
    // `-from` the pad cell starts no path on a combinational pad: a false path leaves the
    // cell out (`TIM0253`) and a maximum delay is refused (`TIM0251`), as for any such cell.
    let sdc = format!("{HEAD}{PAD_SDC}set_false_path -from [get_cells u_pad]\n");
    let (_, diags) = timer(&snap, &sdc);
    assert!(codes(&diags).contains(&"TIM0253"), "{diags:?}");
    let sdc = format!("{HEAD}{PAD_SDC}set_max_delay 100 -from [get_cells u_pad]\n");
    let e = crate::timer::tests::timer_with(&snap, &sdc, &knobs())
        .err()
        .unwrap();
    assert_eq!(e.code().as_str(), "TIM0251", "{e:?}");
}

/// The core drives a pad of the module `ring` through `a`; the pad pin `IO` is on the inout port
/// `pad` of `ring`, which is on the net of the inout port `io` of the top.
fn ringed_pad() -> sc_db::Db {
    use sc_db::MasterRef;
    let libs = crate::timer::tests::libs();
    let bio = libs.cell("BIO").unwrap();
    let mut db = sc_db::Db::new();
    let mut t = db.begin();
    t.set_libs(libs).unwrap();
    let top = t.add_module("top");
    t.set_top(Some(top)).unwrap();
    let ring = t.add_module("ring");
    let (ra, rp, ry) = (
        t.add_net(sc_db::ROOT_SCOPE, "ra", ring).unwrap(),
        t.add_net(sc_db::ROOT_SCOPE, "rp", ring).unwrap(),
        t.add_net(sc_db::ROOT_SCOPE, "ry", ring).unwrap(),
    );
    for (name, dir, net) in [("a", PortDir::Input, ra), ("pad", PortDir::Inout, rp)] {
        let p = t.add_port(ring, name, None, dir).unwrap();
        t.connect_port(p, Some(net)).unwrap();
    }
    let u_pad = t
        .add_inst(sc_db::ROOT_SCOPE, "u_pad", ring, MasterRef::LibCell(bio))
        .unwrap();
    for (pin, net) in [("A", ra), ("IO", rp), ("Y", ry)] {
        let q = t.add_pin(u_pad, pin).unwrap();
        t.connect(q, Some(net)).unwrap();
    }
    let (nd, nio) = (
        t.add_net(sc_db::ROOT_SCOPE, "n_d", top).unwrap(),
        t.add_net(sc_db::ROOT_SCOPE, "n_io", top).unwrap(),
    );
    for (name, dir, net) in [("d", PortDir::Input, nd), ("io", PortDir::Inout, nio)] {
        let p = t.add_port(top, name, None, dir).unwrap();
        t.connect_port(p, Some(net)).unwrap();
    }
    let ur = t
        .add_inst(sc_db::ROOT_SCOPE, "u_ring", top, MasterRef::Module(ring))
        .unwrap();
    for (port, net) in [("a", nd), ("pad", nio)] {
        let q = t.add_pin(ur, port).unwrap();
        t.connect(q, Some(net)).unwrap();
    }
    t.add_constraints(
        "t.sdc", "default",
        crate::timer::tests::parse(
            "set_units -time ps -capacitance fF\ncreate_clock -name v -period 1000\n\
             set_input_delay 10 -clock v [get_ports d]\nset_output_delay 20 -clock v [get_ports io]\n",
        )
        .cmds,
    )
    .unwrap();
    let _ = t.commit("design");
    db
}

/// A `-through` of an inout hierarchy pin of a pad covers both sides of the border and the
/// port end of the split port: the path core, pad, port is through it.
#[test]
fn a_through_inout_hierarchy_pin_covers_the_path_into_the_port_of_a_split_pad() {
    let ends_at_io = |through: &str| {
        let mut db = ringed_pad();
        if !through.is_empty() {
            let mut t = db.begin();
            t.add_constraints("x.sdc", "default", crate::timer::tests::parse(through).cmds)
                .unwrap();
            let _ = t.commit("through");
        }
        let mut t = pad_timer(&db, false, "none");
        assert_ne!(t.graph().shadows.len(), 0);
        all_paths(&mut t)
            .iter()
            .filter(|p| p.endpoint_name == "io")
            .count()
    };
    assert_ne!(ends_at_io(""), 0);
    assert_eq!(
        ends_at_io("set_false_path -through [get_pins u_ring/pad]\n"),
        0
    );
}

fn pad_db() -> sc_db::Db {
    pad_db_with(&[], "n_io")
}

/// The design of `pad_db` with more ports and the pad on the net `pad_net`.
fn pad_db_with(extra: &[(&str, PortDir, &str)], pad_net: &str) -> sc_db::Db {
    let mut ports = vec![
        ("clk", PortDir::Input, "n_clk"),
        ("d", PortDir::Input, "n_d"),
        ("io", PortDir::Inout, "n_io"),
        ("out", PortDir::Output, "n_o"),
    ];
    ports.extend_from_slice(extra);
    let mut db = crate::timer::tests::design_db(
        &[
            (
                "u_q1",
                "DFF",
                &[("CK", "n_clk"), ("D", "n_d"), ("Q", "n_q1")],
            ),
            (
                "u_and",
                "AND2",
                &[("A", "n_y"), ("B", "n_q1"), ("Y", "n_a")],
            ),
            (
                "u_pad",
                "BIO",
                &[("A", "n_a"), ("IO", pad_net), ("Y", "n_y")],
            ),
            (
                "u_cap",
                "DFF",
                &[("CK", "n_clk"), ("D", "n_y"), ("Q", "n_o")],
            ),
        ],
        &ports,
    );
    let mut cons = db.begin();
    // The ports at the left edge, for Steiner wires.
    for k in 0..i32::try_from(ports.len()).unwrap() {
        let pin = cons
            .add_io_pin(sc_core::id::PortId::new(k.unsigned_abs()))
            .unwrap();
        cons.set_io_pin_shape(
            pin,
            None,
            sc_core::geom::Rect::new(
                sc_core::geom::Point { x: 0, y: 0 },
                sc_core::geom::Point { x: 10, y: 10 },
            ),
        )
        .unwrap();
        cons.place_io_pin(
            pin,
            sc_core::geom::Point { x: 0, y: 3_000 * k },
            sc_core::geom::Orient::N,
            sc_db::PlaceStatus::Placed,
        )
        .unwrap();
    }
    cons.add_constraints(
        "t.sdc",
        "default",
        crate::timer::tests::parse(&format!("{HEAD}{PAD_SDC}")).cmds,
    )
    .unwrap();
    let _ = cons.commit("sdc");
    db
}

fn pad_timer(db: &sc_db::Db, bidirect_inst_paths: bool, wire: &str) -> Timer {
    pad_timer_with(db, bidirect_inst_paths, wire, knobs().overflow_rebuild)
}

fn pad_timer_with(
    db: &sc_db::Db,
    bidirect_inst_paths: bool,
    wire: &str,
    overflow_rebuild: f64,
) -> Timer {
    let k = TimingKnobs {
        check_full: true,
        bidirect_inst_paths,
        wire: wire.to_owned(),
        overflow_rebuild,
        ..knobs()
    };
    let (mut t, _) = Timer::from_db_committed(
        db,
        &k,
        &crate::knobs::WireKnobs::default(),
        &sc_kernel::Job::new(None),
    )
    .unwrap();
    t.update(&sc_kernel::Job::new(None)).unwrap();
    t
}

fn named_inst(db: &sc_db::Db, name: &str) -> sc_core::id::InstId {
    let snap = db.snapshot();
    let d = &snap.design;
    (0..d.insts.len())
        .map(sc_core::id::InstId::new)
        .find(|&i| d.inst_name(i) == name)
        .unwrap()
}

fn move_inst(db: &mut sc_db::Db, name: &str, x: i32) {
    use sc_core::geom::{Orient, Point};
    let i = named_inst(db, name);
    let mut t = db.begin();
    t.place(i, Point { x, y: 0 }, Orient::N, sc_db::PlaceStatus::Placed)
        .unwrap();
    let _ = t.commit("move");
}

/// The slacks the tests compare: the endpoint of the pad and the pins around it.
fn pad_slacks(t: &mut Timer) -> Vec<Option<[f64; 2]>> {
    ["u_cap/D", "u_q1/D", "u_pad/IO", "u_pad/A", "u_and/A"]
        .iter()
        .map(|p| {
            let v = at(t, p);
            t.slack(v, SC, El::Late).unwrap()
        })
        .collect()
}

/// A move in a design with a pad is patched, whether it moves the pad or the logic, and the
/// timer equals a fresh one (`timing.check_full` is on too). With `bidirect_inst_paths` the
/// graph has one vertex for each pin and a move is patched as before.
#[test]
fn a_move_in_a_design_with_a_pad_is_patched_and_equals_a_fresh_timer() {
    for (knob, wire) in [
        (false, "none"),
        (true, "none"),
        (false, "steiner"),
        (true, "steiner"),
    ] {
        let mut db = pad_db();
        let mut t = pad_timer(&db, knob, wire);
        assert_eq!(t.graph().shadows.is_empty(), knob);
        for (inst, x) in [("u_and", 92_000), ("u_pad", 184_000), ("u_cap", 276_000)] {
            move_inst(&mut db, inst, x);
            t.sync_db(&db, &sc_kernel::Job::new(None)).unwrap();
            assert_eq!(t.incr_stats().rebuilds, 0, "{inst} {knob} {wire}");
            let mut f = pad_timer(&db, knob, wire);
            assert_eq!(
                pad_slacks(&mut t),
                pad_slacks(&mut f),
                "{inst} {knob} {wire}"
            );
        }
    }
}

/// `timing.check_full` compares the arcs and the nets of a graph that split pins of pads with a
/// fresh one, through `Graph::counterpart`, and finds a stale cache entry on a split vertex.
#[test]
fn check_full_catches_a_stale_cache_entry_on_a_split_vertex() {
    let mut db = pad_db();
    let mut t = pad_timer(&db, false, "none");
    // The driver side of the pin of the pad drives the end of the port: a net arc.
    let drive = t.graph().shadows.iter().find(|s| !s.end).unwrap().vertex;
    let a = t.graph().fanout.row(drive as usize)[0].0 as usize;
    // A stale delay that nothing reads: every value agrees, the cache does not.
    t.corrupt_arc_delay(a, false);
    move_inst(&mut db, "u_and", 92_000);
    let e = t.sync_db(&db, &sc_kernel::Job::new(None)).unwrap_err();
    assert_eq!(*e.code(), crate::codes::CACHE_MISMATCH, "{e:?}");
    assert!(
        e.message.contains("from `u_pad/IO` to `io` is ")
            && e.message.starts_with("the delay of arc "),
        "{}",
        e.message
    );
}

fn pin_of(db: &sc_db::Db, inst: &str, pin: &str) -> sc_core::id::PinId {
    let i = named_inst(db, inst);
    let snap = db.snapshot();
    let d = &snap.design;
    d.pins_of(i)
        .into_iter()
        .find(|&p| db.name(*d.pins.port.get(p.raw())) == pin)
        .unwrap()
}

fn net_named(db: &sc_db::Db, name: &str) -> sc_core::id::NetId {
    let snap = db.snapshot();
    let d = &snap.design;
    (0..d.nets.len())
        .map(sc_core::id::NetId::new)
        .find(|&n| d.net_name(n) == name)
        .unwrap()
}

/// A reconnect away from the nets of a pad is patched: the nets that a split added follow the
/// source nets in the numbering of the graph, and the timer equals a fresh one
/// (`timing.check_full` compares the graphs, `Graph::pad_nets` with them). With
/// `bidirect_inst_paths` the graph has a loop at the pad, and a topology edit builds again.
#[test]
fn a_reconnect_in_a_design_with_a_pad_is_patched_and_equals_a_fresh_timer() {
    for (knob, rebuilds) in [(false, 0), (true, 1)] {
        let mut db = pad_db();
        let mut t = pad_timer(&db, knob, "none");
        // `u_q1/D` moves to the net of `u_q1/Q`.
        let (d_pin, n_q1) = (pin_of(&db, "u_q1", "D"), net_named(&db, "n_q1"));
        let mut x = db.begin();
        x.connect(d_pin, Some(n_q1)).unwrap();
        let _ = x.commit("reconnect");
        t.sync_db(&db, &sc_kernel::Job::new(None)).unwrap();
        assert_eq!(t.incr_stats().rebuilds, rebuilds, "{knob}");
        let mut f = pad_timer(&db, knob, "none");
        assert_eq!(pad_slacks(&mut t), pad_slacks(&mut f), "{knob}");
    }
}

/// An inverter on `net` that drives the new net `out` and takes over the sink `sink`.
fn insert_inverter(db: &mut sc_db::Db, name: &str, net: &str, sink: (&str, &str), out: &str) {
    let inv = db
        .snapshot()
        .design
        .libs
        .clone()
        .unwrap()
        .cell("INV")
        .unwrap();
    let (sink, n) = (pin_of(db, sink.0, sink.1), net_named(db, net));
    let top = db.snapshot().design.top.unwrap();
    let mut x = db.begin();
    let b = x
        .add_inst(sc_db::ROOT_SCOPE, name, top, sc_db::MasterRef::LibCell(inv))
        .unwrap();
    let o = x.add_net(sc_db::ROOT_SCOPE, out, top).unwrap();
    let a = x.add_pin(b, "A").unwrap();
    x.connect(a, Some(n)).unwrap();
    let y = x.add_pin(b, "Y").unwrap();
    x.connect(y, Some(o)).unwrap();
    x.connect(sink, Some(o)).unwrap();
    x.place(
        b,
        sc_core::geom::Point {
            x: 55_000,
            y: 3_000,
        },
        sc_core::geom::Orient::N,
        sc_db::PlaceStatus::Placed,
    )
    .unwrap();
    let _ = x.commit("insert");
}

/// An inverter inserted away from the nets of a pad is patched, a second one too, and the
/// timer equals a fresh one each time: the new nets come before the nets that the split added
/// (`Graph::pad_nets`), with and without wires.
#[test]
fn an_insertion_away_from_a_pad_is_patched_and_equals_a_fresh_timer() {
    let knob = false;
    for wire in ["none", "steiner"] {
        let mut db = pad_db();
        let mut t = pad_timer(&db, knob, wire);
        let before = t.graph().pad_nets.clone();
        insert_inverter(&mut db, "u_i1", "n_q1", ("u_and", "B"), "n_i1");
        t.sync_db(&db, &sc_kernel::Job::new(None)).unwrap();
        assert_eq!(t.incr_stats().rebuilds, 0, "{knob} {wire}");
        assert_eq!(t.incr_stats().topology, 1, "{knob} {wire}");
        // One net was added: the nets of the split moved up by one.
        let up: Vec<(u32, u32)> = before.iter().map(|&(n, a)| (n, a + 1)).collect();
        assert_eq!(t.graph().pad_nets, up);
        let mut f = pad_timer(&db, knob, wire);
        assert_eq!(pad_slacks(&mut t), pad_slacks(&mut f), "{knob} {wire}");
        // The net of the pad drives two sinks: one of them behind the second inverter.
        insert_inverter(&mut db, "u_i2", "n_y", ("u_cap", "D"), "n_i2");
        t.sync_db(&db, &sc_kernel::Job::new(None)).unwrap();
        assert_eq!(t.incr_stats().rebuilds, 0, "{knob} {wire}");
        assert_eq!(t.incr_stats().topology, 2, "{knob} {wire}");
        let mut f = pad_timer(&db, knob, wire);
        assert_eq!(pad_slacks(&mut t), pad_slacks(&mut f), "{knob} {wire}");
        // A move after the patches is patched as well.
        move_inst(&mut db, "u_and", 92_000);
        t.sync_db(&db, &sc_kernel::Job::new(None)).unwrap();
        assert_eq!(t.incr_stats().rebuilds, 0, "{knob} {wire}");
        let mut f = pad_timer(&db, knob, wire);
        assert_eq!(pad_slacks(&mut t), pad_slacks(&mut f), "{knob} {wire}");
    }
}

/// With every new vertex in the overflow lists renumbered at once (`timing.overflow_rebuild` 0), the
/// split vertices follow the renumbering: the timer equals a fresh one after each patch.
#[test]
fn a_renumbering_after_an_insertion_keeps_the_split_vertices() {
    let mut db = pad_db();
    let mut t = pad_timer_with(&db, false, "none", 0.0);
    insert_inverter(&mut db, "u_i1", "n_q1", ("u_and", "B"), "n_i1");
    t.sync_db(&db, &sc_kernel::Job::new(None)).unwrap();
    insert_inverter(&mut db, "u_i2", "n_y", ("u_cap", "D"), "n_i2");
    t.sync_db(&db, &sc_kernel::Job::new(None)).unwrap();
    let s = t.incr_stats();
    assert_eq!((s.rebuilds, s.topology), (0, 2), "{s:?}");
    assert!(s.renumbers > 0, "{s:?}");
    let mut f = pad_timer(&db, false, "none");
    assert_eq!(pad_slacks(&mut t), pad_slacks(&mut f));
    move_inst(&mut db, "u_pad", 184_000);
    t.sync_db(&db, &sc_kernel::Job::new(None)).unwrap();
    let mut f = pad_timer(&db, false, "none");
    assert_eq!(pad_slacks(&mut t), pad_slacks(&mut f));
}

/// An edit on the net of a pad builds the timer again: the net that the split added for the pad
/// has the sinks of the net. The timer equals a fresh one.
#[test]
fn an_insertion_on_the_net_of_a_pad_builds_again_and_equals_a_fresh_timer() {
    let mut db = pad_db();
    let mut t = pad_timer(&db, false, "none");
    // A second reader of the net of the pad: `u_cap/D` reads the port side of it.
    insert_inverter(&mut db, "u_i1", "n_io", ("u_cap", "D"), "n_i1");
    t.sync_db(&db, &sc_kernel::Job::new(None)).unwrap();
    assert_eq!(t.incr_stats().rebuilds, 1);
    let mut f = pad_timer(&db, false, "none");
    assert_eq!(pad_slacks(&mut t), pad_slacks(&mut f));
}

/// An inverter inserted before the input of a pad cell reconnects the cell, and its net, which
/// the pad keeps, is not edited: the edit is patched, a second one too, undone and patched
/// again, and the timer equals a fresh one (`timing.check_full` compares the graphs).
#[test]
fn an_insertion_before_the_input_of_a_pad_is_patched_and_equals_a_fresh_timer() {
    let mut db = pad_db();
    let mut t = pad_timer(&db, false, "none");
    insert_inverter(&mut db, "u_i1", "n_a", ("u_pad", "A"), "n_i1");
    t.sync_db(&db, &sc_kernel::Job::new(None)).unwrap();
    let s = t.incr_stats();
    assert_eq!((s.rebuilds, s.topology), (0, 1), "{s:?}");
    let mut f = pad_timer(&db, false, "none");
    assert_eq!(graph_order(t.graph()), graph_order(f.graph()));
    assert_eq!(pad_slacks(&mut t), pad_slacks(&mut f));
    db.undo().unwrap();
    t.sync_db(&db, &sc_kernel::Job::new(None)).unwrap();
    assert_eq!(t.incr_stats().rebuilds, 0);
    let mut f = pad_timer(&db, false, "none");
    assert_eq!(graph_order(t.graph()), graph_order(f.graph()));
    assert_eq!(pad_slacks(&mut t), pad_slacks(&mut f));
    insert_inverter(&mut db, "u_i2", "n_a", ("u_pad", "A"), "n_i2");
    t.sync_db(&db, &sc_kernel::Job::new(None)).unwrap();
    assert_eq!(t.incr_stats().rebuilds, 0);
    let mut f = pad_timer(&db, false, "none");
    assert_eq!(graph_order(t.graph()), graph_order(f.graph()));
    assert_eq!(pad_slacks(&mut t), pad_slacks(&mut f));
}

/// The design of `pad_db` with a second reader of the net of the pad, and the pin of the pad
/// moved to a net of its own: the net of the pad loses a pin of the pad.
fn move_pad_pin_off_its_net(db: &mut sc_db::Db, t: &mut Timer) -> Result<(), String> {
    let io = pin_of(db, "u_pad", "IO");
    let top = db.snapshot().design.top.unwrap();
    let mut x = db.begin();
    let n = x.add_net(sc_db::ROOT_SCOPE, "n_alone", top).unwrap();
    x.connect(io, Some(n)).unwrap();
    let _ = x.commit("move the pin");
    t.sync_db(db, &sc_kernel::Job::new(None))
        .map_err(|e| format!("{e:?}"))
}

/// A pin of the pad cell that leaves the net of the pad builds the timer again: the split of
/// the net has the pin. The timer equals a fresh one.
#[test]
fn a_pad_pin_that_leaves_its_net_builds_again_and_equals_a_fresh_timer() {
    let mut db = pad_db_with(&[("io2", PortDir::Output, "n_io")], "n_io");
    let mut t = pad_timer(&db, false, "none");
    move_pad_pin_off_its_net(&mut db, &mut t).unwrap();
    assert_eq!(t.incr_stats().rebuilds, 1);
    let mut f = pad_timer(&db, false, "none");
    assert_eq!(graph_order(t.graph()), graph_order(f.graph()));
    assert_eq!(pad_slacks(&mut t), pad_slacks(&mut f));
}

/// The same with the rule for the pins that moved off a net dropped: the timer keeps the split
/// of the net and `timing.check_full` finds it.
#[test]
fn a_pad_pin_that_leaves_its_net_is_a_hit_of_the_moved_pins() {
    let mut db = pad_db_with(&[("io2", PortDir::Output, "n_io")], "n_io");
    let mut t = pad_timer(&db, false, "none");
    let _on = crate::cons::fault::set(crate::cons::fault::Fault::PadNetMovedDropped);
    let e = move_pad_pin_off_its_net(&mut db, &mut t).unwrap_err();
    assert!(e.contains("TIM0603"), "{e}");
}

/// A plain cell that drives the net of a pad (`u_i1`, with the pad on its output) is removed.
fn remove_the_driver_of_a_pad_net(t: &mut Timer, db: &mut sc_db::Db) -> Result<(), String> {
    let and = named_inst(db, "u_i1");
    let mut x = db.begin();
    x.delete_inst(and).unwrap();
    let _ = x.commit("remove the driver");
    t.sync_db(db, &sc_kernel::Job::new(None))
        .map_err(|e| format!("{e:?}"))
}

/// The timer of `pad_db` with an inverter in front of `u_cap/D` and the pad cell moved onto its output.
fn pad_on_the_net_of_a_cell() -> (sc_db::Db, Timer) {
    let mut db = pad_db();
    insert_inverter(&mut db, "u_i1", "n_q1", ("u_cap", "D"), "n_i1");
    let (io, n_i1) = (pin_of(&db, "u_pad", "IO"), net_named(&db, "n_i1"));
    let mut x = db.begin();
    x.connect(io, Some(n_i1)).unwrap();
    let _ = x.commit("reconnect");
    let t = pad_timer(&db, false, "none");
    assert_ne!(t.graph().shadows.len(), 0);
    (db, t)
}

/// The cell that drives the net of a pad is removed: the net has no pad pin as a sink any more,
/// so only the pins of the removed cell show the split. The timer builds again and equals a
/// fresh one.
#[test]
fn removing_the_driver_of_a_pad_net_builds_again_and_equals_a_fresh_timer() {
    let (mut db, mut t) = pad_on_the_net_of_a_cell();
    remove_the_driver_of_a_pad_net(&mut t, &mut db).unwrap();
    assert_eq!(t.incr_stats().rebuilds, 1);
    let site = crate::incr::why::TopoSite::PadNetChangedOld;
    let at = crate::incr::why::TopoSite::ALL
        .iter()
        .position(|&x| x == site)
        .unwrap();
    assert_eq!(t.incr_stats().topology_sites[at], 1);
    let f = pad_timer(&db, false, "none");
    assert_eq!(graph_order(t.graph()), graph_order(f.graph()));
}

/// The same with the rule for the pins of removed cells dropped: `timing.check_full` finds the
/// split that stayed.
#[test]
fn removing_the_driver_of_a_pad_net_is_a_hit_of_the_removed_pins() {
    let (mut db, mut t) = pad_on_the_net_of_a_cell();
    let _on = crate::cons::fault::set(crate::cons::fault::Fault::PadNetRemovedDropped);
    let r = remove_the_driver_of_a_pad_net(&mut t, &mut db);
    let e = r.unwrap_err();
    assert!(e.contains("TIM0603"), "{e}");
}

/// With the fault `PadNetsAllPins`, every net of every pin of a reconnected cell, it builds the timer again at an
/// insertion before the input of a pad: the edit is no longer patched.
#[test]
fn a_pad_cell_reconnected_is_a_hit_of_all_its_pins_with_the_fault() {
    let mut db = pad_db();
    let mut t = pad_timer(&db, false, "none");
    let _on = crate::cons::fault::set(crate::cons::fault::Fault::PadNetsAllPins);
    insert_inverter(&mut db, "u_i1", "n_a", ("u_pad", "A"), "n_i1");
    t.sync_db(&db, &sc_kernel::Job::new(None)).unwrap();
    assert_eq!(t.incr_stats().rebuilds, 1);
}

type GraphOrder = (Vec<(u32, u32, bool)>, Vec<Vec<(u32, u32, bool)>>);

/// The vertices of a graph in the order of a pass, each as its source pin, whether it stands for
/// a split pin, and its level; and the sinks of every net the same way.
fn graph_order(g: &crate::graph::Graph) -> GraphOrder {
    let name = |v: u32| {
        (
            g.vlevel[v as usize],
            g.vertex_src[v as usize].0,
            g.is_shadow(v),
        )
    };
    let verts = g.canonical().into_iter().map(name).collect();
    let sinks = (0..g.nets.driver.len())
        .map(|n| g.nets.sinks.row(n).iter().map(|&v| name(v)).collect())
        .collect();
    (verts, sinks)
}

/// A load of the net of a pad that shares a level with the end of the port, with a pin number
/// above the port: the vertices and the sinks of the nets are in the order of a fresh build
/// after a patch and after a renumbering, and the timer has no `TIM0603`.
#[test]
fn a_load_beside_the_end_of_a_port_has_the_order_of_a_fresh_build() {
    for overflow in [knobs().overflow_rebuild, 0.0] {
        let mut db = pad_db_with(&[("io2", PortDir::Output, "n_io")], "n_io");
        let mut t = pad_timer_with(&db, false, "none", overflow);
        let f = pad_timer_with(&db, false, "none", overflow);
        assert_eq!(graph_order(t.graph()), graph_order(f.graph()));
        insert_inverter(&mut db, "u_i1", "n_q1", ("u_and", "B"), "n_i1");
        insert_inverter(&mut db, "u_i2", "n_y", ("u_cap", "D"), "n_i2");
        t.sync_db(&db, &sc_kernel::Job::new(None)).unwrap();
        let s = t.incr_stats();
        assert_eq!(s.rebuilds, 0, "{s:?}");
        let f = pad_timer_with(&db, false, "none", overflow);
        assert_eq!(graph_order(t.graph()), graph_order(f.graph()), "{overflow}");
        assert_eq!(pad_slacks(&mut t), pad_slacks(&mut { f }), "{overflow}");
        // The vertex of the end of the port follows the port, before the load of the port.
        let g = t.graph();
        let end = g.shadows.iter().find(|s| s.end).unwrap().vertex;
        let sinks = g.nets.sinks.row(g.pad_nets[0].1 as usize);
        assert_eq!(sinks.len(), 2, "{sinks:?}");
        assert_eq!(sinks.first(), Some(&end));
    }
}

/// A net that becomes the net of a pad in a graph that split no pin builds the timer again: the
/// split of a fresh build has the pin. The timer equals a fresh one.
#[test]
fn a_net_that_becomes_the_net_of_a_pad_builds_again_with_no_split_before() {
    let mut db = pad_db_with(&[], "n_open");
    // `u_cap/D` reads the net of the pin, so that the net stays when the pin leaves it.
    let (b, n_open) = (pin_of(&db, "u_cap", "D"), net_named(&db, "n_open"));
    // No loop through the pad before it is split: `u_and/A` reads another net.
    let (a, n_d) = (pin_of(&db, "u_and", "A"), net_named(&db, "n_d"));
    let mut x = db.begin();
    x.connect(b, Some(n_open)).unwrap();
    x.connect(a, Some(n_d)).unwrap();
    let _ = x.commit("read");
    let mut t = pad_timer(&db, false, "none");
    assert_eq!(t.graph().shadows.len(), 0);
    let (io, n_io) = (pin_of(&db, "u_pad", "IO"), net_named(&db, "n_io"));
    let mut x = db.begin();
    x.connect(io, Some(n_io)).unwrap();
    let _ = x.commit("reconnect");
    t.sync_db(&db, &sc_kernel::Job::new(None)).unwrap();
    assert_eq!(t.incr_stats().rebuilds, 1);
    assert_ne!(t.graph().shadows.len(), 0);
    let mut f = pad_timer(&db, false, "none");
    assert_eq!(graph_order(t.graph()), graph_order(f.graph()));
    assert_eq!(pad_slacks(&mut t), pad_slacks(&mut f));
}

/// The patch of an insertion is undone with the edit: the timer is the one of the design before
/// it, and a second insertion is patched again.
#[test]
fn an_insertion_with_a_pad_is_undone_and_patched_again() {
    let mut db = pad_db();
    let mut t = pad_timer(&db, false, "none");
    let before = graph_order(t.graph()).1.len();
    insert_inverter(&mut db, "u_i1", "n_q1", ("u_and", "B"), "n_i1");
    t.sync_db(&db, &sc_kernel::Job::new(None)).unwrap();
    assert_eq!(graph_order(t.graph()).1.len(), before + 1);
    db.undo().unwrap();
    t.sync_db(&db, &sc_kernel::Job::new(None)).unwrap();
    let mut f = pad_timer(&db, false, "none");
    assert_eq!(pad_slacks(&mut t), pad_slacks(&mut f));
    assert_eq!(t.graph().pad_nets, f.graph().pad_nets);
    assert_eq!(graph_order(t.graph()).1, graph_order(f.graph()).1);
    insert_inverter(&mut db, "u_i2", "n_y", ("u_cap", "D"), "n_i2");
    t.sync_db(&db, &sc_kernel::Job::new(None)).unwrap();
    let mut f = pad_timer(&db, false, "none");
    assert_eq!(graph_order(t.graph()), graph_order(f.graph()));
    assert_eq!(pad_slacks(&mut t), pad_slacks(&mut f));
}
