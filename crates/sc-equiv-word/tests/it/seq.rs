//! The one-clock encoding of designs that come from the Word IR text: the forms the mapping
//! produces for a falling edge (`not clk` as the clock of a register) and for a clock gate
//! (`not clk` as the enable of a latch, `and clk, latch`).

#![allow(
    clippy::unwrap_used,
    reason = "test code: a failed unwrap is the failure"
)]

use sc_equiv_model::aig::{AigBuilder, Init, Trace, eval};
use sc_equiv_model::blast::Encoding;
use sc_equiv_model::ir::Edge;
use sc_equiv_model::rules::Rules;
use sc_equiv_model::seq::{ClockSpec, clock_nets, one_clock};
use sc_equiv_word::{read_text, to_model};

/// Maps the text, encodes it and returns the value of port `q` in each step plus the number of
/// AIG latches. `steps` holds the values of the inputs `en` and `d` (`en` is absent when the
/// design has none, the clock is never an input). Free latches start at `start`.
fn run(
    text: &str,
    clock: &ClockSpec,
    enc: Encoding,
    steps: &[&[bool]],
    start: bool,
) -> (Vec<Option<bool>>, usize) {
    let ir = read_text(text, "t.wir")
        .unwrap_or_else(|d| panic!("{d:#?}"))
        .0;
    let v = to_model(&ir, "top").unwrap_or_else(|d| panic!("{d:#?}"));
    let m = v.model();
    let nets = clock_nets(m, clock).unwrap_or_else(|d| panic!("{d:#?}"));
    let mut b = AigBuilder::new();
    let blasted =
        one_clock(m, &nets, enc, &Rules::exact(), &mut b).unwrap_or_else(|d| panic!("{d:#?}"));
    let top = &m.modules[m.top.index()];
    let q = top
        .ports
        .iter()
        .find(|p| p.name.to_string() == "q")
        .unwrap()
        .sig;
    let lit = blasted.sigs[&q][0];
    let aig = b.finish().unwrap();
    let trace = Trace {
        init: aig
            .latches()
            .iter()
            .map(|l| match l.init {
                Init::Zero => false,
                Init::One => true,
                Init::Free => start,
            })
            .collect(),
        steps: steps.iter().map(|s| s.to_vec()).collect(),
    };
    let ev = eval(&aig, &trace);
    let out = (0..steps.len())
        .map(|t| (!ev.value(t, lit.x)).then(|| ev.value(t, lit.v)))
        .collect();
    (out, aig.latches().len())
}

const GATE: &str = "sc.word 1\nmodule \"top\" {\n  %0 = input \"clk\" : i1\n  \
    %1 = input \"en\" : i1\n  %2 = input \"d\" : i1\n  %3 = not %0 : i1\n  \
    %4 = latch \"l\" %3, %1 : i1\n  %5 = and %0, %4 : i1\n  \
    %6 = reg \"r\" %5, %2 : i1\n  output \"q\" %6\n}\n";

fn pos() -> ClockSpec {
    ClockSpec::One {
        port: "clk".to_owned(),
        edge: Edge::Pos,
    }
}

#[test]
fn impl_latch_and_form_is_recognised() {
    // The Word IR holds the gate as `not clk` into a latch enable and `and clk, q`. The register
    // loads `d` at the edge of a step whose enable is 1. Inputs per step: en, d.
    let steps: [&[bool]; 4] = [
        &[true, true],
        &[false, false],
        &[true, false],
        &[false, true],
    ];
    for start in [false, true] {
        let (two, n_two) = run(GATE, &pos(), Encoding::Two, &steps, start);
        // The free start (the trace), then 1 (loaded), 1 (held), 0 (loaded).
        assert_eq!(two, [Some(start), Some(true), Some(true), Some(false)]);
        // The latch of the gate holds no state: only the register has AIG latches.
        assert_eq!(n_two, 1);
        let (dual, n_dual) = run(GATE, &pos(), Encoding::Dual, &steps, start);
        assert_eq!(n_dual, 2);
        // Gold has the free start too (x rail 0); the loads are definite.
        assert_eq!(dual, [Some(start), Some(true), Some(true), Some(false)]);
    }
}

#[test]
fn impl_negedge_register_is_a_falling_edge_register() {
    // A falling edge register is written `not clk` as its clock.
    let text = "sc.word 1\nmodule \"top\" {\n  %0 = input \"clk\" : i1\n  %1 = input \"d\" : i1\n  \
                %2 = not %0 : i1\n  %3 = reg \"r\" %2, %1 : i1\n  output \"q\" %3\n}\n";
    let neg = ClockSpec::One {
        port: "clk".to_owned(),
        edge: Edge::Neg,
    };
    let steps: [&[bool]; 3] = [&[true], &[false], &[true]];
    let (got, _) = run(text, &neg, Encoding::Two, &steps, false);
    assert_eq!(got, [Some(false), Some(true), Some(false)]);
    // On a positive edge run it is a register on the other edge.
    let ir = read_text(text, "t.wir").unwrap().0;
    let v = to_model(&ir, "top").unwrap();
    let e = clock_nets(v.model(), &pos()).unwrap_err();
    assert_eq!(e.len(), 1, "{e:#?}");
    assert_eq!(e[0].code().as_str(), "EQV0317");
    assert!(
        e[0].message
            .contains("clocked on the Neg edge, but the run uses the Pos edge"),
        "{}",
        e[0].message
    );
}

/// The compares of `clk` with a constant that say `not clk`, in the place of the `not` of [`GATE`].
#[test]
fn a_compare_that_inverts_the_clock_enables_the_latch_of_a_gate() {
    let with = |bit: &str, cmp: &str| {
        let c = format!("%9 = const {bit} : i1\n  %3 = {cmp} : i1");
        GATE.replace("%3 = not %0 : i1", &c)
    };
    let steps: [&[bool]; 3] = [&[true, true], &[false, false], &[true, false]];
    for (bit, cmp) in [
        ("0x0", "icmp eq %0, %9"),
        ("0x0", "icmp eq %9, %0"),
        ("0x1", "icmp ne %0, %9"),
        ("0x1", "icmp ne %9, %0"),
    ] {
        let (got, n) = run(&with(bit, cmp), &pos(), Encoding::Two, &steps, false);
        assert_eq!(got, [Some(false), Some(true), Some(true)], "{cmp} {bit}");
        assert_eq!(n, 1);
    }
    // These give the clock itself: the latch is open while the clock is high, and no gate.
    for (bit, cmp) in [
        ("0x1", "icmp eq %0, %9"),
        ("0x0", "icmp ne %0, %9"),
        ("0x0", "icmp ule %0, %9"),
    ] {
        let ir = read_text(&with(bit, cmp), "t.wir").unwrap().0;
        let v = to_model(&ir, "top").unwrap();
        let e = clock_nets(v.model(), &pos()).unwrap_err();
        assert!(e.iter().any(|d| d.code().as_str() == "EQV0318"), "{e:#?}");
    }
}
