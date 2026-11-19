//! The activity of nets: hand cases of the method, the clock, registers, clock gates, user
//! values and the diagnostics.
#![allow(clippy::unwrap_used, reason = "test code")]

use std::collections::BTreeMap;
use std::fmt::Write as _;

use sc_core::id::NetId;
use sc_db::library::{Aig, FnVar, Function};
use sc_kernel::{Job, run_at};
use sc_power::codes::{
    BAD_ACTIVITY, CLOCK_SHARED, DEFAULTED, LOOP, NO_CLOCK, NO_FUNCTION, NOT_SETTLED, TEST_DEFAULT,
    UNCONNECTED, UNKNOWN_NET,
};
use sc_power::{
    Activities, Activity, ActivitySource, PowerKnobs, propagate, propagate_with, signal_prob,
    transition_density,
};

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

/// A function of more variables than the truth table of the method holds has no value from the
/// public functions (`propagate` raises `PWR0003` with the cell), twelve variables are evaluated.
#[test]
fn a_function_with_too_many_variables_has_no_value() {
    let n: u16 = 13;
    let aig = Function::Aig(Aig {
        vars: (0..n).map(FnVar::Pin).collect(),
        ands: vec![[2, 4]],
        output: 2 * (u32::from(n) + 1),
    });
    assert_eq!(signal_prob(&aig, &[0.5; 13]), None);
    assert_eq!(transition_density(&aig, &[0.5; 13], &[0.1; 13]), None);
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
    assert!(transition_density(&f, &[0.5; 12], &[0.1; 12]).is_some());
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

/// The bits of a run: every net, and the diagnostics.
fn bits(a: &Activities, d: &[sc_api::diag::Diagnostic]) -> (Vec<(u64, u64, usize)>, Vec<String>) {
    let nets = a
        .flat()
        .iter()
        .map(|x| (x.density.to_bits(), x.prob.to_bits(), x.source.index()))
        .collect();
    (nets, d.iter().map(|x| x.message.clone()).collect())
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
        (bits(&a, &d), *a.solve())
    };
    let one = run_at(1, go).unwrap();
    let eight = run_at(8, go).unwrap();
    assert!(one == eight, "1 and 8 threads differ");
    // The run did something: the register feedback was solved by sweeps.
    assert!(one.1.components > 0 && one.1.sweeps > 1, "{:?}", one.1);
    assert!(
        one.0
            .0
            .iter()
            .any(|b| b.2 == ActivitySource::Propagated.index())
    );
}

/// `groups` shift registers of three flops on the gated clock of their own gate, with fast data
/// on the first flop: a wave 0 of many gates, and flops that read the clock a gate makes and
/// the output of the flop before.
fn shift_groups(groups: usize) -> String {
    let mut v = String::from("module top(input clk");
    for i in 0..groups {
        write!(v, ", input en{i}, input d{i}").unwrap();
    }
    v.push_str(");\n");
    for i in 0..groups {
        writeln!(
            v,
            "wire g{i}, q{i}a, q{i}b, q{i}c;\n\
             sky130_fd_sc_hd__dlclkp_1 icg{i} (.CLK(clk), .GATE(en{i}), .GCLK(g{i}));\n\
             sky130_fd_sc_hd__dfxtp_1 fa{i} (.CLK(g{i}), .D(d{i}), .Q(q{i}a));\n\
             sky130_fd_sc_hd__dfxtp_1 fb{i} (.CLK(g{i}), .D(q{i}a), .Q(q{i}b));\n\
             sky130_fd_sc_hd__dfxtp_1 fc{i} (.CLK(g{i}), .D(q{i}b), .Q(q{i}c));"
        )
        .unwrap();
    }
    v.push_str("endmodule\n");
    v
}

/// A wave of several chunks reads only what earlier waves made, so the chunks of a wave that
/// are run together (one batch at 8 threads, two at 1) cannot change a result: the gate
/// outputs come before the flops that read them as clocks, and a flop after the flop before.
/// Wave 0 is cut into more than four chunks by a small chunk cost.
#[test]
fn a_wave_of_many_chunks_is_identical_at_1_and_8_threads() {
    let groups = 64;
    let snap = design(&shift_groups(groups), SDC);
    let t = timer(&snap);
    let user: BTreeMap<NetId, Activity> = (0..groups)
        .flat_map(|i| [(format!("d{i}"), 1.0, 0.5), (format!("en{i}"), 0.0, 1.0)])
        .map(|(n, density, prob)| {
            (
                net(&snap, &n),
                Activity {
                    density,
                    prob,
                    source: ActivitySource::User,
                },
            )
        })
        .collect();
    let go = || {
        let (a, d) =
            propagate_with(&t, &snap, &PowerKnobs::default(), &user, &Job::new(None), 6).unwrap();
        (bits(&a, &d), *a.solve())
    };
    let one = run_at(1, go).unwrap();
    let eight = run_at(8, go).unwrap();
    assert!(one == eight, "1 and 8 threads differ");
    let st = one.1;
    assert!(st.widest_wave_chunks > 4, "{st:?}");
    // The values are those of the order: the gate passes the clock (0.2 per ns), a flop on it
    // captures 0.1 per ns, changes with the probability 2 * 0.5 * 0.5 = 0.5, so 0.05 per ns;
    // the fast data does not bound it, and the flops behind pass what the first one gives.
    let (a, _) = run_at(1, || {
        propagate_with(&t, &snap, &PowerKnobs::default(), &user, &Job::new(None), 6).unwrap()
    })
    .unwrap();
    for i in [0, 17, 63] {
        close(act(&snap, &a, &format!("g{i}")).density, 0.2);
        for q in ["a", "b", "c"] {
            let x = act(&snap, &a, &format!("q{i}{q}"));
            close(x.density, 0.05);
            close(x.prob, 0.5);
        }
    }
}

/// A giant component run as waves over its forward levels, in chunks of a small cost: the same
/// bits at 1 and 8 threads, because a back read is of the last sweep and never of a value
/// written in the same sweep by another chunk.
#[test]
fn a_component_in_waves_is_identical_at_1_and_8_threads() {
    let snap = design(&wide(683), SDC);
    let t = timer(&snap);
    let go = || {
        let (a, d) = propagate_with(
            &t,
            &snap,
            &PowerKnobs::default(),
            &BTreeMap::new(),
            &Job::new(None),
            16,
        )
        .unwrap();
        (bits(&a, &d), *a.solve())
    };
    let one = run_at(1, go).unwrap();
    let eight = run_at(8, go).unwrap();
    assert!(one == eight, "1 and 8 threads differ");
    // Several nets in one component, solved over more than one sweep.
    assert!(one.1.largest > 1000 && one.1.sweeps > 1, "{:?}", one.1);
}

/// A ring of `n` flops on one clock, each reading the one before it: directly, through an AND
/// with an input, or through an OR with an input, so the values differ along the ring. All
/// flops are in one wave and one component, and a flop that reads the one before it directly
/// reads a net of its own wave.
fn ring(n: usize) -> String {
    let mut v = String::from("module top(input clk, input x, input y);\n");
    for i in 0..n {
        let prev = (i + n - 1) % n;
        let (gate, d) = match i % 3 {
            0 => (
                format!("sky130_fd_sc_hd__and2_1 g{i} (.A(q{prev}), .B(x), .X(d{i}));"),
                format!("d{i}"),
            ),
            1 => (String::new(), format!("q{prev}")),
            _ => (
                format!("sky130_fd_sc_hd__or2_1 g{i} (.A(q{prev}), .B(y), .X(d{i}));"),
                format!("d{i}"),
            ),
        };
        writeln!(
            v,
            "wire q{i}, d{i};\n{gate}\n\
             sky130_fd_sc_hd__dfxtp_1 f{i} (.CLK(clk), .D({d}), .Q(q{i}));"
        )
        .unwrap();
    }
    v.push_str("endmodule\n");
    v
}

/// A back read is of the value of the last sweep, never of one written in the same sweep, even
/// when the flop that is read is in the same wave as the one that reads it: the same bits at 1
/// and 8 threads for a ring of flops in chunks of a small cost (the chunks of a wave run in
/// batches of a different size at 1 and 8 threads).
#[test]
fn a_ring_of_registers_reads_the_last_sweep() {
    let snap = design(&ring(600), SDC);
    let t = timer(&snap);
    let user = [("x", 0.02, 0.8), ("y", 0.02, 0.3)];
    let user: BTreeMap<NetId, Activity> = user
        .iter()
        .map(|&(n, density, prob)| {
            (
                net(&snap, n),
                Activity {
                    density,
                    prob,
                    source: ActivitySource::User,
                },
            )
        })
        .collect();
    let go = || {
        let (a, d) =
            propagate_with(&t, &snap, &PowerKnobs::default(), &user, &Job::new(None), 8).unwrap();
        (bits(&a, &d), *a.solve())
    };
    let one = run_at(1, go).unwrap();
    let eight = run_at(8, go).unwrap();
    assert!(one == eight, "1 and 8 threads differ");
    let st = one.1;
    assert_eq!((st.components, st.largest), (1, 600 + 400), "{st:?}");
    assert!(st.sweeps > 2 && st.unsettled == 0, "{st:?}");
}

/// An N-bit counter: bit 0 toggles, bit k toggles when the lower bits are all 1.
fn counter(bits: usize) -> String {
    let mut v = String::from("module top(input clk);\n");
    for k in 0..bits {
        writeln!(v, "wire q{k}, d{k}, c{k};").unwrap();
    }
    v.push_str("sky130_fd_sc_hd__inv_1 i0 (.A(q0), .Y(d0));\n");
    v.push_str("sky130_fd_sc_hd__buf_1 b1 (.A(q0), .X(c1));\n");
    for k in 2..bits {
        writeln!(
            v,
            "sky130_fd_sc_hd__and2_1 a{k} (.A(c{}), .B(q{}), .X(c{k}));",
            k - 1,
            k - 1
        )
        .unwrap();
    }
    for k in 1..bits {
        writeln!(
            v,
            "sky130_fd_sc_hd__xor2_1 x{k} (.A(q{k}), .B(c{k}), .X(d{k}));"
        )
        .unwrap();
    }
    for k in 0..bits {
        writeln!(
            v,
            "sky130_fd_sc_hd__dfxtp_1 f{k} (.CLK(clk), .D(d{k}), .Q(q{k}));"
        )
        .unwrap();
    }
    v.push_str("endmodule\n");
    v
}

/// A counter has a component per bit (the bit and its next-state logic), each settled in one
/// sweep, and the carry chain between them is evaluated once: 8 * 2 nets for the components and
/// 7 for the carries. The old whole-design passes needed one pass per bit.
#[test]
fn a_counter_settles_in_one_sweep_per_bit() {
    let snap = design(&counter(8), SDC);
    let (a, diags) = run(&snap, &[]);
    let st = a.solve();
    assert_eq!(st.components, 8, "{st:?}");
    assert_eq!(st.largest, 2, "{st:?}");
    assert_eq!(st.sweeps, 1, "{st:?}");
    assert_eq!(st.unsettled, 0, "{st:?}");
    assert_eq!(st.evaluations, 8 * 2 + 7, "{st:?}");
    assert!(diags.iter().all(|d| d.code() != NOT_SETTLED));
    // A toggle flop changes at each capture (0.1 per ns); bit k when the k lower bits are 1.
    for k in 0..8 {
        let q = act(&snap, &a, &format!("q{k}"));
        close(q.prob, 0.5);
        close(q.density, 0.1 / f64::from(1_u32 << k));
    }
}

/// An enable flop changes only when its enable is 1 and the data differs: `e * 2p(1-p)` per
/// capture, whatever the density of the data. The state is not a data input.
#[test]
fn an_enable_flop_changes_with_its_enable() {
    let v = "module top(input clk, input d, input de, output q);\n\
        sky130_fd_sc_hd__edfxtp_1 f (.CLK(clk), .D(d), .DE(de), .Q(q));\nendmodule\n";
    let snap = design(v, SDC);
    // Capture rate 0.1 per ns; e = 0.1, p = 0.3: 0.1 * 2 * 0.3 * 0.7 * 0.1.
    let (a, _) = run(&snap, &[("d", 0.5, 0.3), ("de", 0.001, 0.1)]);
    let q = act(&snap, &a, "q");
    close(q.prob, 0.3);
    close(q.density, 0.1 * 2.0 * 0.3 * 0.7 * 0.1);
    // An enable that is always 0 keeps the state: no stationary probability, so the default,
    // counted as such, and density 0.
    let (a, _) = run(&snap, &[("d", 0.5, 0.3), ("de", 0.0, 0.0)]);
    let q = act(&snap, &a, "q");
    close(q.density, 0.0);
    close(q.prob, 0.5);
    assert_eq!(q.source, ActivitySource::Default);
    // An enable that is always 1 is a plain flop.
    let (a, _) = run(&snap, &[("d", 0.5, 0.3), ("de", 0.0, 1.0)]);
    close(act(&snap, &a, "q").density, 2.0 * 0.3 * 0.7 * 0.1);
}

/// A hold multiplexer in front of a flop is the same register: the select is the enable.
#[test]
fn a_hold_loop_through_a_multiplexer_is_an_enable_flop() {
    let v = "module top(input clk, input sel, input din, input rst, output q);\n\
        wire d;\n\
        sky130_fd_sc_hd__mux2_1 m (.A0(q), .A1(din), .S(sel), .X(d));\n\
        sky130_fd_sc_hd__dfrtp_1 f (.CLK(clk), .D(d), .RESET_B(rst), .Q(q));\nendmodule\n";
    let snap = design(v, SDC);
    let (a, _) = run(&snap, &[("din", 0.5, 0.3), ("sel", 0.001, 0.1)]);
    let q = act(&snap, &a, "q");
    close(q.prob, 0.3);
    close(q.density, 0.1 * 2.0 * 0.3 * 0.7 * 0.1);
    let st = a.solve();
    assert_eq!((st.components, st.largest), (1, 2), "{st:?}");
}

/// A flop that inverts its own output toggles at every capture without any input changing: the
/// bound by the density of the inputs does not apply.
#[test]
fn a_toggle_flop_is_not_bounded_by_its_inputs() {
    let v = "module top(input clk, output q);\n\
        wire d;\n\
        sky130_fd_sc_hd__inv_1 i (.A(q), .Y(d));\n\
        sky130_fd_sc_hd__dfxtp_1 f (.CLK(clk), .D(d), .Q(q));\nendmodule\n";
    let snap = design(v, SDC);
    let (a, _) = run(&snap, &[]);
    let q = act(&snap, &a, "q");
    close(q.prob, 0.5);
    close(q.density, 0.1);
}

/// A latch passes slow data at its own rate (the closed phase catches up at each opening) and
/// fast data at the rate the opening allows.
#[test]
fn a_latch_catches_up_with_the_data_of_its_closed_phase() {
    let v = "module top(input clk, input d, output q);\n\
        sky130_fd_sc_hd__dlxtp_1 l (.D(d), .GATE(clk), .Q(q));\nendmodule\n";
    let snap = design(v, SDC);
    // Enable clk: probability 0.5, 0.2 toggles per ns, so 0.1 openings per ns; p = 0.5 gives
    // 0.5 changes per opening.
    let (a, _) = run(&snap, &[("d", 0.01, 0.5)]);
    close(act(&snap, &a, "q").density, 0.01);
    let (a, _) = run(&snap, &[("d", 1.0, 0.5)]);
    close(act(&snap, &a, "q").density, 1.0 * 0.5 + 0.5 * 0.1);
    close(act(&snap, &a, "q").prob, 0.5);
}

fn gate_design(kind: &str) -> (sc_db::Snapshot, Activities) {
    let libs = common::sky130_edited(&|t| {
        let at = t.find("cell (\"sky130_fd_sc_hd__dlclkp_1\")").unwrap();
        let f = at + t[at..].find("\"latch_posedge\"").unwrap();
        let mut s = t.clone();
        s.replace_range(f..f + "\"latch_posedge\"".len(), &format!("\"{kind}\""));
        s
    });
    let snap = design_on(&libs, GATED, SDC);
    let (a, _) = run_with(&snap, &[("en", 0.3, 0.25)]);
    (snap, a)
}

fn run_with(
    snap: &sc_db::Snapshot,
    user: &[(&str, f64, f64)],
) -> (Activities, Vec<sc_api::diag::Diagnostic>) {
    run(snap, user)
}

/// The clock gate kinds: a falling-edge gate idles high, and a latch-free gate passes the
/// changes of its enable too. Clock: 0.5, 0.2 per ns; enable: 0.25, 0.3 per ns.
#[test]
fn clock_gate_kinds_follow_their_edge_and_latch() {
    let (snap, a) = gate_design("latch_posedge");
    let g = act(&snap, &a, "g");
    close(g.prob, 0.5 * 0.25);
    close(g.density, 0.2 * 0.25);
    let (snap, a) = gate_design("latch_negedge");
    let g = act(&snap, &a, "g");
    close(g.prob, 1.0 - 0.5 * 0.25);
    close(g.density, 0.2 * 0.25);
    let (snap, a) = gate_design("none_posedge");
    let g = act(&snap, &a, "g");
    close(g.prob, 0.5 * 0.25);
    close(g.density, 0.25 * 0.2 + 0.5 * 0.3);
    let (snap, a) = gate_design("none_negedge");
    let g = act(&snap, &a, "g");
    close(g.prob, 1.0 - 0.5 * 0.25);
    close(g.density, 0.25 * 0.2 + 0.5 * 0.3);
}

const TEST_GATE: &str = "module top(input clk, input en, input te, input d, output q);\n\
    wire g;\n\
    sky130_fd_sc_hd__sdlclkp_1 icg (.CLK(clk), .GATE(en), .SCE(te), .GCLK(g));\n\
    sky130_fd_sc_hd__dfxtp_1 f (.CLK(g), .D(d), .Q(q));\nendmodule\n";

/// The test enable counts as an enable: `P(en or te)`. One that takes the input default says so.
#[test]
fn the_test_enable_counts_and_a_default_one_is_noted() {
    let snap = design(TEST_GATE, SDC);
    let (a, diags) = run(&snap, &[("en", 0.0, 0.25), ("te", 0.0, 0.5)]);
    let g = act(&snap, &a, "g");
    let on = 1.0 - 0.75 * 0.5;
    close(g.density, 0.2 * on);
    close(g.prob, 0.5 * on);
    assert!(diags.iter().all(|d| d.code() != TEST_DEFAULT));
    // The test enable is an input without a value: the default 0.5.
    let (a, diags) = run(&snap, &[("en", 0.0, 0.25)]);
    close(act(&snap, &a, "g").density, 0.2 * on);
    let n = diags.iter().find(|d| d.code() == TEST_DEFAULT).unwrap();
    assert!(
        n.message.starts_with("1 clock gates") && n.message.contains("sky130_fd_sc_hd__sdlclkp_1"),
        "{}",
        n.message
    );
}

/// Inputs that are not connected, a clock waveform without a
/// duty and two clocks on one net.
#[test]
fn clock_and_input_notes() {
    let v = "module top(input clk, input a, output y);\n\
        sky130_fd_sc_hd__and2_1 u (.A(a), .X(y));\nendmodule\n";
    let snap = design(v, SDC);
    let (a, diags) = run(&snap, &[("a", 0.2, 0.5)]);
    let n = diags.iter().find(|d| d.code() == UNCONNECTED).unwrap();
    assert!(n.message.starts_with("1 function inputs"), "{}", n.message);
    let y = act(&snap, &a, "y");
    close(y.prob, 0.25);
    close(y.density, 0.5 * 0.2);

    let sdc = "create_clock -name c1 -period 10 [get_ports clk]\n\
               create_clock -name c2 -period 4 -add [get_ports clk]\n";
    let snap = design(CLK_TREE, sdc);
    let (a, diags) = run(&snap, &[]);
    let n = diags.iter().find(|d| d.code() == CLOCK_SHARED).unwrap();
    assert!(
        n.message.contains("clocks c1 and c2") && n.message.contains("of c1 is used"),
        "{}",
        n.message
    );
    close(act(&snap, &a, "clk").density, 0.2);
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

/// A feedback design that does not settle in the sweeps it is given says so, with the number
/// of components, the size of the worst and its error estimate.
#[test]
fn unsettled_components_are_a_warning() {
    let snap = design(&wide(20), SDC);
    let t = timer(&snap);
    let knobs = PowerKnobs {
        max_passes: 1,
        ..PowerKnobs::default()
    };
    let (a, diags) = propagate(&t, &snap, &knobs, &BTreeMap::new(), &Job::new(None)).unwrap();
    let w = diags.iter().find(|d| d.code() == NOT_SETTLED).unwrap();
    let st = a.solve();
    assert!(st.unsettled > 0 && st.sweeps == 1, "{st:?}");
    assert!(
        w.message
            .starts_with(&format!("{} of {} components", st.unsettled, st.components))
            && w.message.contains("did not settle in 1 sweeps")
            && w.message
                .contains(&format!("the worst has {} nets", st.largest))
            && w.message.contains("estimated error of")
            && w.message.contains("after 1 sweeps"),
        "{}",
        w.message
    );
    // With the default knob it settles.
    let (a, diags) = run(&snap, &[]);
    assert_eq!(a.solve().unsettled, 0);
    assert!(diags.iter().all(|d| d.code() != NOT_SETTLED));
}
