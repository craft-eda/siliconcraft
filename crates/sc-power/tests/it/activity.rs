//! The activity of nets: hand cases of the method, the clock, registers, clock gates, user
//! values and the diagnostics.
#![allow(clippy::unwrap_used, reason = "test code")]

use std::collections::BTreeMap;
use std::fmt::Write as _;

use sc_core::id::NetId;
use sc_db::library::{Aig, FnVar, Function};
use sc_kernel::{Job, run_at};
use sc_power::codes::{
    BAD_ACTIVITY, DEFAULTED, LOOP, NO_CLOCK, NO_FUNCTION, NOT_SETTLED, TOO_MANY_VARS, UNKNOWN_NET,
};
use sc_power::{Activity, ActivitySource, PowerKnobs, propagate, signal_prob, transition_density};

use crate::common::{self, SDC, act, design, design_on, net, run, timer};

fn close(a: f64, b: f64) {
    assert!((a - b).abs() < 1e-12, "{a} != {b}");
}

fn and2() -> Function {
    Function::TruthTable {
        vars: vec![FnVar::Pin(0), FnVar::Pin(1)],
        bits: 0b1000,
    }
}

fn xor2() -> Function {
    Function::TruthTable {
        vars: vec![FnVar::Pin(0), FnVar::Pin(1)],
        bits: 0b0110,
    }
}

const AND2: &str = "module top(input clk, input a, input b, output y);\n\
    sky130_fd_sc_hd__and2_1 u (.A(a), .B(b), .X(y));\nendmodule\n";

/// AND2 of two independent inputs: the probability is the product, the density the sum of the
/// other input's probability times the density of each input.
#[test]
fn and2_probability_and_density() {
    close(signal_prob(&and2(), &[0.5, 0.5]).unwrap(), 0.25);
    close(signal_prob(&and2(), &[0.3, 0.8]).unwrap(), 0.24);
    // D(y) = P(b) D(a) + P(a) D(b).
    close(
        transition_density(&and2(), &[0.3, 0.8], &[1.5, 0.25]).unwrap(),
        0.8 * 1.5 + 0.3 * 0.25,
    );
    // In a design: the default input activity 0.1 per cycle of a 10 ns clock is 0.01 toggles per
    // ns at duty 0.5, so y has the probability 0.25 and the density 0.5 * 0.01 * 2.
    let snap = design(AND2, SDC);
    let (a, diags) = run(&snap, &[]);
    let y = act(&snap, &a, "y");
    close(y.prob, 0.25);
    close(y.density, 0.01);
    assert_eq!(y.source, ActivitySource::Propagated);
    let x = act(&snap, &a, "a");
    close(x.density, 0.01);
    close(x.prob, 0.5);
    assert_eq!(x.source, ActivitySource::Default);
    // The note says how many nets took the default.
    let note = diags.iter().find(|d| d.code() == DEFAULTED).unwrap();
    assert!(
        note.message.contains("2 of 4 nets (50.0 percent)"),
        "{}",
        note.message
    );
    assert!(
        note.message.contains("clock 1, propagated 1"),
        "{}",
        note.message
    );
}

/// XOR2: the Boolean difference is 1 for each input, so the densities add whatever the
/// probabilities are.
#[test]
fn xor2_density() {
    close(
        signal_prob(&xor2(), &[0.3, 0.8]).unwrap(),
        0.3 * 0.2 + 0.8 * 0.7,
    );
    close(
        transition_density(&xor2(), &[0.3, 0.8], &[1.5, 0.25]).unwrap(),
        1.75,
    );
    let v = "module top(input clk, input a, input b, output y);\n\
        sky130_fd_sc_hd__xor2_1 u (.A(a), .B(b), .X(y));\nendmodule\n";
    let snap = design(v, SDC);
    let (a, _) = run(&snap, &[("a", 0.2, 0.3), ("b", 0.05, 0.8)]);
    let y = act(&snap, &a, "y");
    close(y.density, 0.25);
    close(y.prob, 0.3 * 0.2 + 0.8 * 0.7);
    assert_eq!(act(&snap, &a, "a").source, ActivitySource::User);
}

const CLK_TREE: &str = "module top(input clk, input d, output q);\n\
    wire c1;\n\
    sky130_fd_sc_hd__clkbuf_1 cb (.A(clk), .X(c1));\n\
    sky130_fd_sc_hd__dfxtp_1 f (.CLK(c1), .D(d), .Q(q));\nendmodule\n";

/// A clock net toggles twice per period, through the buffer too; a 10 ns period is 0.2 per ns.
#[test]
fn clock_net_toggles_twice_per_period() {
    let snap = design(CLK_TREE, SDC);
    let (a, _) = run(&snap, &[]);
    for n in ["clk", "c1"] {
        let c = act(&snap, &a, n);
        close(c.density, 0.2);
        close(c.prob, 0.5);
        assert_eq!(c.source, ActivitySource::Clock, "{n}");
    }
    // A clock of 4 ns with a duty of 25 percent.
    let sdc = "create_clock -name clk -period 4 -waveform {0 1} [get_ports clk]\n";
    let snap = design(CLK_TREE, sdc);
    let (a, _) = run(&snap, &[]);
    let c = act(&snap, &a, "clk");
    close(c.density, 0.5);
    close(c.prob, 0.25);
}

/// A flop is not a buffer for the activity: its output holds the probability of the data, and
/// toggles at most once per capture, with the probability 2 p (1 - p) under temporal
/// independence, or as often as the data when that is less.
#[test]
fn register_output_uses_the_sequential_rule() {
    let snap = design(CLK_TREE, SDC);
    // Capture rate: half the 0.2 toggles per ns of the clock, 0.1 per ns.
    let capture = 0.1;
    let (a, _) = run(&snap, &[("d", 0.5, 0.3)]);
    let q = act(&snap, &a, "q");
    close(q.prob, 0.3);
    // The data toggles 0.5 per ns, more than temporal independence allows: 2 * 0.3 * 0.7 * 0.1.
    close(q.density, 2.0 * 0.3 * 0.7 * capture);
    assert!(q.density < 0.5);
    assert_eq!(q.source, ActivitySource::Propagated);
    // Slow data passes at its own rate.
    let (a, _) = run(&snap, &[("d", 0.01, 0.3)]);
    close(act(&snap, &a, "q").density, 0.01);
    // Through the flop the density does not follow the combinational rule even for a buffer
    // value: a data density of 0.5 would give 0.5.
    let snap2 = design(
        "module top(input clk, input d, output q);\n\
         sky130_fd_sc_hd__buf_1 b (.A(d), .X(q));\nendmodule\n",
        SDC,
    );
    let (a2, _) = run(&snap2, &[("d", 0.5, 0.3)]);
    close(act(&snap2, &a2, "q").density, 0.5);
}

const GATED: &str = "module top(input clk, input en, input d, output q);\n\
    wire g;\n\
    sky130_fd_sc_hd__dlclkp_1 icg (.CLK(clk), .GATE(en), .GCLK(g));\n\
    sky130_fd_sc_hd__dfxtp_1 f (.CLK(g), .D(d), .Q(q));\nendmodule\n";

/// The output of a clock gate toggles with the clock while the enable is 1: its density is the
/// clock density times the probability of the enable, whatever the toggle rate of the enable.
#[test]
fn gated_clock_follows_enable() {
    let snap = design(GATED, SDC);
    let (a, _) = run(&snap, &[("en", 0.3, 0.25), ("d", 0.5, 0.5)]);
    let g = act(&snap, &a, "g");
    close(g.density, 0.2 * 0.25);
    close(g.prob, 0.5 * 0.25);
    assert_eq!(g.source, ActivitySource::Clock);
    // The register on the gated clock captures at the gated rate: 2 * 0.5 * 0.5 * 0.025.
    close(act(&snap, &a, "q").density, 2.0 * 0.25 * 0.025);
    // An always-enabled gate passes the clock.
    let (a, _) = run(&snap, &[("en", 0.0, 1.0)]);
    close(act(&snap, &a, "g").density, 0.2);
}

/// A cell output without a function takes the default and says so (the library has it changed
/// for one cell: the only cells of the library without a function are clock gates).
#[test]
fn an_output_without_a_function_takes_the_default_and_a_warning() {
    let libs = common::sky130_edited(&|t| {
        let at = t.find("cell (\"sky130_fd_sc_hd__buf_1\")").unwrap();
        let f = at + t[at..].find("function : \"(A)\";").unwrap();
        let mut s = t.clone();
        s.replace_range(f..f + "function : \"(A)\";".len(), "");
        s
    });
    let v = "module top(input clk, input a, output y);\n\
        sky130_fd_sc_hd__buf_1 b (.A(a), .X(y));\nendmodule\n";
    let snap = design_on(&libs, v, SDC);
    let (a, diags) = run(&snap, &[("a", 0.5, 0.9)]);
    let y = act(&snap, &a, "y");
    assert_eq!(y.source, ActivitySource::Default);
    close(y.density, 0.01);
    close(y.prob, 0.5);
    let w = diags.iter().find(|d| d.code() == NO_FUNCTION).unwrap();
    assert!(
        w.message.contains("1 output nets") && w.message.contains("sky130_fd_sc_hd__buf_1"),
        "{}",
        w.message
    );
}

/// A function of more variables than the truth table of the method holds is `PWR0003`, with
/// the count of its variables.
#[test]
fn a_function_with_too_many_variables_is_a_diagnostic() {
    let n: u16 = 13;
    let aig = Function::Aig(Aig {
        vars: (0..n).map(FnVar::Pin).collect(),
        ands: vec![[2, 4]],
        output: 2 * (u32::from(n) + 1),
    });
    let e = signal_prob(&aig, &[0.5; 13]).unwrap_err();
    assert_eq!(e.code(), TOO_MANY_VARS);
    assert!(
        e.message.contains("13 variables") && e.message.contains("12"),
        "{}",
        e.message
    );
    let e = transition_density(&aig, &[0.5; 13], &[0.1; 13]).unwrap_err();
    assert_eq!(e.code(), TOO_MANY_VARS);
    // Twelve variables are evaluated: the AND of all of them.
    let n: u16 = 12;
    let ands: Vec<[u32; 2]> = (0..u32::from(n) - 1)
        .map(|i| {
            let left = if i == 0 { 2 } else { 2 * (u32::from(n) + i) };
            [left, 2 * (i + 2)]
        })
        .collect();
    let f = Function::Aig(Aig {
        vars: (0..n).map(FnVar::Pin).collect(),
        output: 2 * (u32::from(n) + u32::try_from(ands.len()).unwrap()),
        ands,
    });
    close(signal_prob(&f, &[0.5; 12]).unwrap(), 0.5_f64.powi(12));
}

/// User values must be valid and name a net of the design.
#[test]
fn bad_user_activities_are_errors() {
    let snap = design(AND2, SDC);
    let t = timer(&snap);
    let a = net(&snap, "a");
    let user = |density: f64, prob: f64, net: NetId| {
        BTreeMap::from([(
            net,
            Activity {
                density,
                prob,
                source: ActivitySource::User,
            },
        )])
    };
    let go = |u: &BTreeMap<NetId, Activity>| {
        propagate(&t, &snap, &PowerKnobs::default(), u, &Job::new(None)).unwrap_err()
    };
    let e = go(&user(-1.0, 0.5, a));
    assert_eq!(e.code(), BAD_ACTIVITY);
    assert!(e.message.contains("density -1"), "{}", e.message);
    let e = go(&user(1.0, 1.5, a));
    assert_eq!(e.code(), BAD_ACTIVITY);
    assert!(e.message.contains("probability 1.5"), "{}", e.message);
    let e = go(&user(1.0, 0.5, NetId::new(9999)));
    assert_eq!(e.code(), UNKNOWN_NET);
    assert!(e.message.contains("net 9999"), "{}", e.message);
}

/// The design of the thread test: `n` AND gates from inputs and register outputs, `n` XOR
/// gates behind them, and `n` flops that feed the AND gates back.
pub(crate) fn wide(n: usize) -> String {
    let mut v = String::from("module top(input clk");
    for i in 0..n {
        write!(v, ", input a{i}, input b{i}").unwrap();
    }
    v.push_str(");\n");
    for i in 0..n {
        let j = (i * 7 + 3) % n;
        writeln!(
            v,
            "wire g{i}, h{i}, q{i};\n\
             sky130_fd_sc_hd__and2_1 ga{i} (.A(a{i}), .B(q{j}), .X(g{i}));\n\
             sky130_fd_sc_hd__xor2_1 gx{i} (.A(g{i}), .B(b{i}), .X(h{i}));\n\
             sky130_fd_sc_hd__dfxtp_1 f{i} (.CLK(clk), .D(h{i}), .Q(q{i}));"
        )
        .unwrap();
    }
    v.push_str("endmodule\n");
    v
}

/// The same bits at 1 and 8 threads, on levels wider than a task, with register feedback.
#[test]
fn identical_at_1_and_8_threads() {
    let snap = design(&wide(12000), SDC);
    let t = timer(&snap);
    let go = || {
        let (a, d) = propagate(
            &t,
            &snap,
            &PowerKnobs::default(),
            &BTreeMap::new(),
            &Job::new(None),
        )
        .unwrap();
        let bits: Vec<(u64, u64, usize)> = a
            .flat()
            .iter()
            .map(|x| (x.density.to_bits(), x.prob.to_bits(), x.source.index()))
            .collect();
        let msgs: Vec<String> = d.iter().map(|x| x.message.clone()).collect();
        (bits, msgs)
    };
    let one = run_at(1, go).unwrap();
    let eight = run_at(8, go).unwrap();
    assert!(one == eight, "1 and 8 threads differ");
    // The run did something: the feedback settled in more than one pass.
    assert!(
        one.1
            .iter()
            .any(|m| m.contains("pass(es)") && !m.contains(" 1 pass(es)")),
        "{:?}",
        one.1
    );
    assert!(
        one.0
            .iter()
            .any(|b| b.2 == ActivitySource::Propagated.index())
    );
}

/// Without a clock the default input activity has no period: density 0, and a note says so.
#[test]
fn no_clock_means_a_default_density_of_zero() {
    let snap = design(AND2, "");
    let (a, diags) = run(&snap, &[]);
    close(act(&snap, &a, "a").density, 0.0);
    close(act(&snap, &a, "a").prob, 0.5);
    let n = diags.iter().find(|d| d.code() == NO_CLOCK).unwrap();
    assert!(
        n.message.contains("default input density is 0"),
        "{}",
        n.message
    );
}

/// Two inverters in a ring have no order: their nets take the default and `PWR0005` counts them.
#[test]
fn nets_on_a_loop_take_the_default_and_a_warning() {
    let v = "module top(input clk, output y);\n\
        wire n1, n2;\n\
        sky130_fd_sc_hd__inv_1 a (.A(n2), .Y(n1));\n\
        sky130_fd_sc_hd__inv_1 b (.A(n1), .Y(n2));\n\
        sky130_fd_sc_hd__buf_1 c (.A(n1), .X(y));\nendmodule\n";
    let snap = design(v, SDC);
    let (a, diags) = run(&snap, &[]);
    assert_eq!(act(&snap, &a, "n1").source, ActivitySource::Default);
    let w = diags.iter().find(|d| d.code() == LOOP).unwrap();
    assert!(w.message.starts_with("3 nets"), "{}", w.message);
}

/// A feedback design that does not settle in the passes it is given says so, with the count.
#[test]
fn unsettled_registers_are_a_warning() {
    let snap = design(&wide(20), SDC);
    let t = timer(&snap);
    let knobs = PowerKnobs {
        max_passes: 1,
        ..PowerKnobs::default()
    };
    let (_, diags) = propagate(&t, &snap, &knobs, &BTreeMap::new(), &Job::new(None)).unwrap();
    let w = diags.iter().find(|d| d.code() == NOT_SETTLED).unwrap();
    assert!(w.message.contains("after 1 passes"), "{}", w.message);
}
