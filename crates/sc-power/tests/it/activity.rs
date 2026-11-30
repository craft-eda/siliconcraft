//! The activity of nets: hand cases of the method, the clock, registers, clock gates, user
//! values and the diagnostics.
#![allow(clippy::unwrap_used, reason = "test code")]

use std::collections::BTreeMap;
use std::fmt::Write as _;

use sc_core::id::NetId;
use sc_db::library::{Aig, FnVar, Function};
use sc_kernel::{Job, run_at};
use sc_power::codes::{
    ASYNC_DEFAULT, BAD_ACTIVITY, BAD_UNIFORM, CLOCK_SHARED, DEFAULTED, LOOP, NO_CLOCK, NO_FUNCTION,
    NOT_SETTLED, TEST_DEFAULT, UNCONNECTED, UNKNOWN_NET,
};
use sc_power::{
    Activities, Activity, ActivitySource, PowerKnobs, Table, propagate, propagate_with,
    signal_prob, transition_density,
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
    // ns at duty 0.5, so a and b change with the probability 0.1 per period (h = 0.05), y has
    // the probability 0.25 and differs between two periods with 2 * 0.25 - 2 * 0.45^2 = 0.095,
    // that is 0.0095 per ns.
    let snap = design(AND2, SDC);
    let (a, diags) = run(&snap, &[]);
    let y = act(&snap, &a, "y");
    close(y.prob, 0.25);
    close(y.density, 0.0095);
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
    // The inputs change with the probability 0.2 and 0.05 per period of 10 ns; the output
    // changes when exactly one does: (0.2 * 0.95 + 0.05 * 0.8) / 10 per ns.
    let (a, _) = run(&snap, &[("a", 0.02, 0.3), ("b", 0.005, 0.8)]);
    let y = act(&snap, &a, "y");
    close(y.density, 0.023);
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

/// A flop is not a buffer for the activity: its output holds the probability of the data and
/// changes at a capture when the data differs from the one of the capture before, so its
/// density is the change density of the data (at most `2 min(p, 1 - p)` per capture).
#[test]
fn register_output_uses_the_sequential_rule() {
    let snap = design(CLK_TREE, SDC);
    // Capture rate: half the 0.2 toggles per ns of the clock, 0.1 per ns; a period of 10 ns.
    let (a, _) = run(&snap, &[("d", 0.5, 0.3)]);
    let q = act(&snap, &a, "q");
    close(q.prob, 0.3);
    // The data toggles 0.5 per ns, more than a signal of probability 0.3 can change per
    // capture (at most 2 * 0.3): 0.6 per capture, 0.06 per ns.
    close(q.density, 0.06);
    assert_eq!(q.source, ActivitySource::Propagated);
    // Slow data passes at its own rate: the plain flop has the density of its data.
    let (a, _) = run(&snap, &[("d", 0.01, 0.3)]);
    close(act(&snap, &a, "q").density, 0.01);
    // A buffer passes the data density up to the same bound.
    let snap2 = design(
        "module top(input clk, input d, output q);\n\
         sky130_fd_sc_hd__buf_1 b (.A(d), .X(q));\nendmodule\n",
        SDC,
    );
    let (a2, _) = run(&snap2, &[("d", 0.5, 0.3)]);
    close(act(&snap2, &a2, "q").density, 0.06);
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
    // The register on the gated clock captures at the gated rate 0.025 per ns; data of
    // probability 0.5 at the largest rate changes at every capture.
    close(act(&snap, &a, "q").density, 0.025);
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
    // captures 0.1 per ns; data of probability 0.5 at the largest rate changes at every
    // capture, so 0.1 per ns, and the flops behind pass what the first one gives.
    let (a, _) = run_at(1, || {
        propagate_with(&t, &snap, &PowerKnobs::default(), &user, &Job::new(None), 6).unwrap()
    })
    .unwrap();
    for i in [0, 17, 63] {
        close(act(&snap, &a, &format!("g{i}")).density, 0.2);
        for q in ["a", "b", "c"] {
            let x = act(&snap, &a, &format!("q{i}{q}"));
            close(x.density, 0.1);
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
    // Several nets in one component, solved over more than one sweep, a wave in several chunks.
    assert!(one.1.largest > 1000 && one.1.sweeps > 1, "{:?}", one.1);
    assert!(one.1.widest_comp_chunks >= 4, "{:?}", one.1);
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
    // The 600 flops are one wave of the component: it is cut into chunks of cost 512.
    assert!(st.widest_comp_chunks >= 4, "{st:?}");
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

/// An enable flop with an enable that holds from one capture to the next changes when the
/// enable is 1 and the data changed: `P(en)` times the change probability of the data.
#[test]
fn an_enable_flop_changes_with_its_enable() {
    let v = "module top(input clk, input d, input de, output q);\n\
        sky130_fd_sc_hd__edfxtp_1 f (.CLK(clk), .D(d), .DE(de), .Q(q));\nendmodule\n";
    let snap = design(v, SDC);
    // Capture rate 0.1 per ns, a period of 10 ns. The data changes with the probability 0.1
    // per capture (0.01 per ns, p = 0.3), the enable is 1 with the probability 0.1 and holds:
    // 0.1 * 0.1 per capture, 0.001 per ns.
    let (a, _) = run(&snap, &[("d", 0.01, 0.3), ("de", 0.0, 0.1)]);
    let q = act(&snap, &a, "q");
    close(q.prob, 0.3);
    close(q.density, 0.1 * 0.1 * 0.1);
    // An enable that is always 0 keeps the state: no stationary probability, so the default,
    // counted as such, and density 0.
    let (a, _) = run(&snap, &[("d", 0.5, 0.3), ("de", 0.0, 0.0)]);
    let q = act(&snap, &a, "q");
    close(q.density, 0.0);
    close(q.prob, 0.5);
    assert_eq!(q.source, ActivitySource::Default);
    // An enable that is always 1 is a plain flop: 0.6 per capture for fast data.
    let (a, _) = run(&snap, &[("d", 0.5, 0.3), ("de", 0.0, 1.0)]);
    close(act(&snap, &a, "q").density, 0.06);
}

/// A hold multiplexer in front of a flop is the same register: the select is the enable.
#[test]
fn a_hold_loop_through_a_multiplexer_is_an_enable_flop() {
    let v = "module top(input clk, input sel, input din, input rst, output q);\n\
        wire d;\n\
        sky130_fd_sc_hd__mux2_1 m (.A0(q), .A1(din), .S(sel), .X(d));\n\
        sky130_fd_sc_hd__dfrtp_1 f (.CLK(clk), .D(d), .RESET_B(rst), .Q(q));\nendmodule\n";
    let snap = design(v, SDC);
    // The select changes with the probability 0.01 per capture (h = 0.005): the joint
    // probabilities of (sel, sel at the next capture) are 0.895, 0.005, 0.005, 0.095. The data
    // (p = 0.3) changes with the probability 0.6. The state changes when the select is 1 at
    // both captures and the data differs from the state: 0.095 * 0.6 = 0.057; or when it is 0
    // then 1 and the data differs from the held state: 0.005 * (0.7 * 0.3 + 0.3 * 0.7) =
    // 0.0021; 0.0591 per capture, 0.00591 per ns.
    let (a, _) = run(&snap, &[("din", 0.5, 0.3), ("sel", 0.001, 0.1)]);
    let q = act(&snap, &a, "q");
    close(q.prob, 0.3);
    close(q.density, 0.00591);
    let st = a.solve();
    assert_eq!((st.components, st.largest), (1, 2), "{st:?}");
}

/// A flop that inverts its own output toggles at every capture without any input changing: the
/// density of the inputs does not bound it (1 per capture, 0.1 per ns).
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
    // Data at the largest rate a period of 10 ns allows at p = 0.5 (a change every period):
    // the output has at most that density.
    let (a, _) = run(&snap, &[("d", 0.1, 0.5)]);
    close(act(&snap, &a, "q").density, 0.1);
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
    let (a, diags) = run(&snap, &[("a", 0.02, 0.5)]);
    let n = diags.iter().find(|d| d.code() == UNCONNECTED).unwrap();
    assert!(n.message.starts_with("1 function inputs"), "{}", n.message);
    let y = act(&snap, &a, "y");
    close(y.prob, 0.25);
    // a changes with the probability 0.2 per period (h = 0.1), the open input does not
    // change: 2 * 0.25 - 2 * 0.4 * 0.5 = 0.1 per period of 10 ns.
    close(y.density, 0.5 * 0.02);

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

/// Two registers in a loop: `R1.D = x AND R2.Q`, `R2.D = y OR R1.Q`, with a rarely true `x`.
const SLOW_AND: &str = "module top(input clk, input x, input y);\n\
    wire q1, q2, d1, d2;\n\
    sky130_fd_sc_hd__and2_1 a (.A(q2), .B(x), .X(d1));\n\
    sky130_fd_sc_hd__or2_1 o (.A(q1), .B(y), .X(d2));\n\
    sky130_fd_sc_hd__dfxtp_1 f1 (.CLK(clk), .D(d1), .Q(q1));\n\
    sky130_fd_sc_hd__dfxtp_1 f2 (.CLK(clk), .D(d2), .Q(q2));\nendmodule\n";

/// The fixed point of the loop of [`SLOW_AND`] by a long plain substitution of the rule of a
/// register (`p = a / (a + b)`, changes `2ab / (a + b)` per capture of 0.1 per ns, bounded by
/// the density of the inputs because no register toggles by itself), as `(p1, d1, p2, d2)`.
fn slow_and_fixed_point(px: f64, dx: f64, py: f64, dy: f64) -> (f64, f64, f64, f64) {
    let capture = 0.1;
    let (mut p1, mut p2, mut d1, mut d2) = (0.5, 0.5, 0.0, 0.0);
    for _ in 0..5000 {
        let a1 = p2 * px;
        let a2 = 1.0 - (1.0 - p1) * (1.0 - py);
        let n1 = (2.0 * a1 * (1.0 - a1) * capture).min(px * d2 + p2 * dx);
        let n2 = (2.0 * a2 * (1.0 - a2) * capture).min((1.0 - py) * d1 + (1.0 - p1) * dy);
        (p1, p2, d1, d2) = (a1, a2, n1, n2);
    }
    (p1, d1, p2, d2)
}

/// A damped register is evaluated again until its own step is small: a loop whose rarely true
/// AND input stops the changes of the leaves after four sweeps must not stop half way to its
/// fixed point (the probability 0.0005 and the density 0.00006 per ns of `q1`).
#[test]
fn a_register_loop_settles_on_its_fixed_point() {
    let snap = design(SLOW_AND, SDC);
    let user = [("x", 1e-4, 0.001), ("y", 0.01, 0.5)];
    let (a, diags) = run(&snap, &user);
    let st = a.solve();
    // The values of the rule are substituted as they are until a register is seen to swing,
    // which this loop does not: four sweeps of changes, not the many of half steps.
    assert!(st.sweeps <= 6 && st.unsettled == 0, "{st:?}");
    let (p1, d1, p2, d2) = slow_and_fixed_point(0.001, 1e-4, 0.5, 0.01);
    assert!((p1 - 0.0005).abs() < 1e-5, "{p1}");
    assert!(diags.iter().all(|d| d.code() != NOT_SETTLED));
    // The default input density is 0.01 per ns, the scale of the relative change of a density.
    let off = |got: f64, want: f64| (got - want).abs() / (got + want + 0.01);
    for (name, p, d) in [("q1", p1, d1), ("q2", p2, d2)] {
        let q = act(&snap, &a, name);
        assert!((q.prob - p).abs() <= 0.01, "{name} p {} != {p}", q.prob);
        assert!(off(q.density, d) <= 0.01, "{name} d {} != {d}", q.density);
    }
}

/// A slow loop with a stage behind it in the same component: `S = w XOR q1` follows `q1` with
/// the gain `1 - 2 P(w)` (0.02), `T` is a buffer of `S`, and `c = T AND kk` brings `T` back to
/// the loop with a negligible gain.
const STAGE: &str = "module top(input clk, input x, input y, input w, input kk);\n\
    wire q1, q2, d1, d2, s, t, c;\n\
    sky130_fd_sc_hd__and2_1 a (.A(q2), .B(x), .X(d1));\n\
    sky130_fd_sc_hd__or3_1 o (.A(q1), .B(y), .C(c), .X(d2));\n\
    sky130_fd_sc_hd__xor2_1 g (.A(q1), .B(w), .X(s));\n\
    sky130_fd_sc_hd__buf_1 b (.A(s), .X(t));\n\
    sky130_fd_sc_hd__and2_1 k (.A(t), .B(kk), .X(c));\n\
    sky130_fd_sc_hd__dfxtp_1 f1 (.CLK(clk), .D(d1), .Q(q1));\n\
    sky130_fd_sc_hd__dfxtp_1 f2 (.CLK(clk), .D(d2), .Q(q2));\nendmodule\n";

/// The changes of a net that stay under the event tolerance add up: they signal the readers
/// once their sum passes it, so a reader is never further than the tolerance behind its input.
/// The loop moves `q1` by 0.02 per sweep at first, so `S` moves by 0.0004 per sweep, under the
/// event tolerance (0.000625), and by 0.002 in all. No density moves (the default input
/// activity is 0), so only the probabilities signal.
#[test]
fn small_changes_add_up_until_they_signal() {
    let snap = design(STAGE, SDC);
    let t = timer(&snap);
    let user: BTreeMap<NetId, Activity> = [("x", 0.96), ("y", 0.06), ("w", 0.49), ("kk", 0.001)]
        .iter()
        .map(|&(n, prob)| {
            (
                net(&snap, n),
                Activity {
                    density: 0.0,
                    prob,
                    source: ActivitySource::User,
                },
            )
        })
        .collect();
    let knobs = PowerKnobs {
        input_activity: 0.0,
        ..PowerKnobs::default()
    };
    let (a, _) = propagate(&t, &snap, &knobs, &user, &Job::new(None)).unwrap();
    let s = act(&snap, &a, "s");
    let t = act(&snap, &a, "t");
    let q1 = act(&snap, &a, "q1");
    // The loop has moved by more than the sum the stage drifts by, and the buffer follows the
    // stage to within the event tolerance.
    assert!((q1.prob - 0.5).abs() > 0.05, "{q1:?}");
    assert!((s.prob - (0.49 + 0.02 * q1.prob)).abs() <= 0.001, "{s:?}");
    assert!((t.prob - s.prob).abs() <= 0.000_625, "{t:?} {s:?}");
}

/// A fast loop and a slow loop in one component (a coupling of probability 1e-6 joins them):
/// the fast loop is done after a few sweeps and the slow one still moves by 0.004 per sweep, so
/// the largest changes of two sweeps come from two loops. The estimate of the distance to the
/// fixed point takes each net against its own last change, so it stays far above the tolerance.
const TWO_LOOPS: &str = "module top(input clk, input x, input y, input x3, input y3, input k);\n\
    wire q1, q2, q3, q4, d1, d2, d3, d4, c1, c2;\n\
    sky130_fd_sc_hd__and2_1 a1 (.A(q2), .B(x), .X(d1));\n\
    sky130_fd_sc_hd__or3_1 o2 (.A(q1), .B(y), .C(c1), .X(d2));\n\
    sky130_fd_sc_hd__and2_1 k1 (.A(q3), .B(k), .X(c1));\n\
    sky130_fd_sc_hd__and2_1 a3 (.A(q4), .B(x3), .X(d3));\n\
    sky130_fd_sc_hd__or3_1 o4 (.A(q3), .B(y3), .C(c2), .X(d4));\n\
    sky130_fd_sc_hd__and2_1 k2 (.A(q1), .B(k), .X(c2));\n\
    sky130_fd_sc_hd__dfxtp_1 f1 (.CLK(clk), .D(d1), .Q(q1));\n\
    sky130_fd_sc_hd__dfxtp_1 f2 (.CLK(clk), .D(d2), .Q(q2));\n\
    sky130_fd_sc_hd__dfxtp_1 f3 (.CLK(clk), .D(d3), .Q(q3));\n\
    sky130_fd_sc_hd__dfxtp_1 f4 (.CLK(clk), .D(d4), .Q(q4));\nendmodule\n";

#[test]
fn a_slow_loop_next_to_a_fast_one_is_not_reported_settled() {
    let snap = design(TWO_LOOPS, SDC);
    let user = [
        ("x", 0.995),
        ("y", 0.01),
        ("x3", 0.01),
        ("y3", 0.5),
        ("k", 1e-6),
    ];
    let t = timer(&snap);
    let user: BTreeMap<NetId, Activity> = user
        .iter()
        .map(|&(n, prob)| {
            (
                net(&snap, n),
                Activity {
                    density: 0.0,
                    prob,
                    source: ActivitySource::User,
                },
            )
        })
        .collect();
    let knobs = PowerKnobs {
        max_passes: 50,
        ..PowerKnobs::default()
    };
    let (a, diags) = propagate(&t, &snap, &knobs, &user, &Job::new(None)).unwrap();
    let st = a.solve();
    assert_eq!((st.components, st.largest), (1, 10), "{st:?}");
    let w = diags.iter().find(|d| d.code() == NOT_SETTLED);
    assert!(
        w.is_some() && st.unsettled == 1 && st.sweeps == 50,
        "{st:?} {diags:?}"
    );
}

/// A loop whose rule swings (the steps of `q1` change sign) takes half steps from then on and
/// reaches the fixed point `0.0576 / 0.0976` of `q1`.
#[test]
fn an_oscillating_loop_reaches_its_fixed_point() {
    let snap = design(STAGE, SDC);
    let t = timer(&snap);
    let user: BTreeMap<NetId, Activity> = [("x", 0.96), ("y", 0.06), ("w", 0.49), ("kk", 0.001)]
        .iter()
        .map(|&(n, prob)| {
            (
                net(&snap, n),
                Activity {
                    density: 0.0,
                    prob,
                    source: ActivitySource::User,
                },
            )
        })
        .collect();
    let knobs = PowerKnobs {
        input_activity: 0.0,
        max_passes: 1000,
        ..PowerKnobs::default()
    };
    let (a, _) = propagate(&t, &snap, &knobs, &user, &Job::new(None)).unwrap();
    let st = a.solve();
    assert!(st.unsettled == 0 && st.sweeps > 50, "{st:?}");
    let q1 = act(&snap, &a, "q1");
    assert!((q1.prob - 0.0576 / 0.0976).abs() <= 0.01, "{q1:?}");
}

/// An input pin that the output function of a register reads is a same-cycle read: the net on
/// it is evaluated first. `Q = IQ & RESET_B` (an edited cell), with `RESET_B` three buffers
/// behind an input of probability 0.4 and the state at 0.5, gives 0.2.
#[test]
fn an_output_function_that_reads_an_input_pin_has_an_arc() {
    let libs = common::sky130_edited(&|t| {
        let at = t.find("cell (\"sky130_fd_sc_hd__dfrtp_1\")").unwrap();
        let q = at + t[at..].find("pin (\"Q\")").unwrap();
        let f = q + t[q..].find("function : \"IQ\";").unwrap();
        let mut s = t.clone();
        s.replace_range(
            f..f + "function : \"IQ\";".len(),
            "function : \"IQ&RESET_B\";",
        );
        s
    });
    let v = "module top(input clk, input d, input rst, output q);\n\
        wire r1, r2, r3;\n\
        sky130_fd_sc_hd__buf_1 b1 (.A(rst), .X(r1));\n\
        sky130_fd_sc_hd__buf_1 b2 (.A(r1), .X(r2));\n\
        sky130_fd_sc_hd__buf_1 b3 (.A(r2), .X(r3));\n\
        sky130_fd_sc_hd__dfrtp_1 f (.CLK(clk), .D(d), .RESET_B(r3), .Q(q));\nendmodule\n";
    let snap = design_on(&libs, v, SDC);
    let (a, _) = run(&snap, &[("rst", 0.0, 0.4), ("d", 0.0, 0.5)]);
    close(act(&snap, &a, "r3").prob, 0.4);
    close(act(&snap, &a, "q").prob, 0.5 * 0.4);
}

/// A latch-free clock gate whose enable depends on registers on its own output is no
/// combinational loop: the enable is a register-like read, as for a gate that latches it.
#[test]
fn a_latch_free_gate_with_an_enable_from_its_own_registers_is_no_loop() {
    let libs = common::sky130_edited(&|t| {
        let at = t.find("cell (\"sky130_fd_sc_hd__dlclkp_1\")").unwrap();
        let f = at + t[at..].find("\"latch_posedge\"").unwrap();
        let mut s = t.clone();
        s.replace_range(f..f + "\"latch_posedge\"".len(), "\"none_posedge\"");
        s
    });
    let v = "module top(input clk, input d);\n\
        wire g, q, en;\n\
        sky130_fd_sc_hd__dlclkp_1 icg (.CLK(clk), .GATE(en), .GCLK(g));\n\
        sky130_fd_sc_hd__dfxtp_1 f (.CLK(g), .D(d), .Q(q));\n\
        sky130_fd_sc_hd__buf_1 b (.A(q), .X(en));\nendmodule\n";
    let snap = design_on(&libs, v, SDC);
    let (a, diags) = run(&snap, &[("d", 0.0, 0.5)]);
    assert!(diags.iter().all(|d| d.code() != LOOP), "{diags:?}");
    // The data never changes, so `q` is bounded by it and has density 0; the gate passes the
    // clock while `q` is 1: probability 0.5 * 0.5, density 0.5 * 0.2 (0.5 of 0.2 per ns).
    let g = act(&snap, &a, "g");
    assert_ne!(g.source, ActivitySource::Default);
    close(g.prob, 0.25);
    close(g.density, 0.1);
    close(act(&snap, &a, "q").density, 0.0);
}

/// A register that holds, or toggles when a static input `t` is 1: `D = s ? din : (q xor t)`
/// with `s` and `din` at 0.001 per ns and probability 0.5 (a change with the probability 0.01
/// per capture, h = 0.005; a capture every 10 ns). With `t = 0` the register holds, and
/// changes per capture with `0.495 * 0.01` (the select 1 twice, the data changed) plus
/// `0.005 * 0.5` (the select 0 then 1, the data differs from the held value): 0.00745. With
/// `t = 1` it toggles when the select is 0 (0.5), and when the select is 1 twice the data
/// changed (`0.495 * 0.01`), or the select was 0 and the state is the inverse of its
/// predecessor (`0.005 * 0.5`): 0.50745. A static `t` with probability `pt` mixes the two
/// linearly, so the density is continuous in `pt`.
#[test]
fn the_bound_of_a_register_is_continuous_in_its_self_toggling() {
    let v = "module top(input clk, input s, input din, input t, output q);\n\
        wire n, d;\n\
        sky130_fd_sc_hd__xor2_1 x (.A(q), .B(t), .X(n));\n\
        sky130_fd_sc_hd__mux2_1 m (.A0(n), .A1(din), .S(s), .X(d));\n\
        sky130_fd_sc_hd__dfxtp_1 f (.CLK(clk), .D(d), .Q(q));\nendmodule\n";
    let snap = design(v, SDC);
    for pt in [0.0, 1e-6, 0.1, 1.0] {
        let (a, _) = run(
            &snap,
            &[("s", 0.001, 0.5), ("din", 0.001, 0.5), ("t", 0.0, pt)],
        );
        let per_capture = 0.00745 + pt * (0.50745 - 0.00745);
        let q = act(&snap, &a, "q");
        close(q.prob, 0.5);
        assert!(
            (q.density - per_capture * 0.1).abs() < 1e-12,
            "pt {pt}: {q:?}"
        );
    }
}

/// A register whose asynchronous clear is an input without a value says so; a value or a
/// constant makes the note go.
#[test]
fn a_default_asynchronous_control_is_a_note() {
    let v = "module top(input clk, input d, input rst, output q);\n\
        sky130_fd_sc_hd__dfrtp_1 f (.CLK(clk), .D(d), .RESET_B(rst), .Q(q));\nendmodule\n";
    let snap = design(v, SDC);
    let (_, diags) = run(&snap, &[("d", 0.1, 0.5)]);
    let n = diags.iter().find(|d| d.code() == ASYNC_DEFAULT).unwrap();
    assert!(
        n.message.starts_with("1 registers") && n.message.contains("sky130_fd_sc_hd__dfrtp_1"),
        "{}",
        n.message
    );
    let (_, diags) = run(&snap, &[("d", 0.1, 0.5), ("rst", 0.0, 1.0)]);
    assert!(diags.iter().all(|d| d.code() != ASYNC_DEFAULT));
}

/// An output function that reads an input pin is not looked through as the state: the hold
/// multiplexer behind such a register is read through the net, and the register is the enable
/// flop it would be without the pin (`P(din) = 0.3`), not a register stuck at 0.
#[test]
fn an_output_function_with_a_pin_is_a_leaf_of_the_hold_loop() {
    let libs = common::sky130_edited(&|t| {
        let at = t.find("cell (\"sky130_fd_sc_hd__dfrtp_1\")").unwrap();
        let q = at + t[at..].find("pin (\"Q\")").unwrap();
        let f = q + t[q..].find("function : \"IQ\";").unwrap();
        let mut s = t.clone();
        s.replace_range(
            f..f + "function : \"IQ\";".len(),
            "function : \"IQ&RESET_B\";",
        );
        s
    });
    let v = "module top(input clk, input sel, input din, input rst, output q);\n\
        wire d;\n\
        sky130_fd_sc_hd__mux2_1 m (.A0(q), .A1(din), .S(sel), .X(d));\n\
        sky130_fd_sc_hd__dfrtp_1 f (.CLK(clk), .D(d), .RESET_B(rst), .Q(q));\nendmodule\n";
    let snap = design_on(&libs, v, SDC);
    let (a, _) = run(
        &snap,
        &[("sel", 0.001, 0.5), ("din", 0.5, 0.3), ("rst", 0.0, 1.0)],
    );
    let q = act(&snap, &a, "q");
    assert!((q.prob - 0.3).abs() <= 0.01, "{q:?}");
}

// ----- uniform activity -----

/// The activities with a uniform activity `(density, prob)` and the user values `user`.
fn run_uniform(
    snap: &sc_db::Snapshot,
    user: &[(&str, f64, f64)],
    uniform: (f64, f64),
) -> Result<(Activities, Vec<sc_api::diag::Diagnostic>), sc_api::diag::Diagnostic> {
    let t = timer(snap);
    let user: BTreeMap<NetId, Activity> = user
        .iter()
        .map(|&(n, density, prob)| {
            (
                net(snap, n),
                Activity {
                    density,
                    prob,
                    source: ActivitySource::User,
                },
            )
        })
        .collect();
    sc_power::propagate_uniform(
        &t,
        snap,
        &PowerKnobs::default(),
        &user,
        Some(uniform),
        &Job::new(None),
    )
}

const CHAIN: &str = "module top(input clk, input a, output y);\n\
    wire n1, n2, clkb;\n\
    sky130_fd_sc_hd__inv_1 i1 (.A(a), .Y(n1));\n\
    sky130_fd_sc_hd__inv_1 i2 (.A(n1), .Y(n2));\n\
    sky130_fd_sc_hd__inv_1 i3 (.A(n2), .Y(y));\n\
    sky130_fd_sc_hd__clkbuf_1 cb (.A(clk), .X(clkb));\n\
    sky130_fd_sc_hd__clkinv_2 u_clk (.A(clkb));\n\
    sky130_fd_sc_hd__inv_1 u_dat (.A(n1));\nendmodule\n";

/// The activity of the output pin `Y` of instance `name` that no net carries.
fn net_pin(snap: &sc_db::Snapshot, acts: &Activities, name: &str) -> Activity {
    let design = &snap.design;
    let inst = (0..design.insts.name.len())
        .find(|&k| &**design.names.get(design.insts.name.get(k).raw()) == name)
        .unwrap();
    let cell = if name == "u_clk" {
        "sky130_fd_sc_hd__clkinv_2"
    } else {
        "sky130_fd_sc_hd__inv_1"
    };
    let lib = &common::sky130().libs[0].library;
    let m = lib.masters.iter().find(|m| m.name == cell).unwrap();
    let y = u16::try_from(m.pins.iter().position(|p| p.name == "Y").unwrap()).unwrap();
    *acts.pin(sc_core::id::InstId::new(inst), y).unwrap()
}

/// With a uniform activity every net of an inverter chain takes the value: no propagation, so the
/// density does not follow the first input, and a note says the mode is in use.
#[test]
fn a_uniform_activity_is_every_net_of_a_chain() {
    let snap = design(CHAIN, SDC);
    let (a, diags) = run_uniform(&snap, &[], (0.02, 0.3)).unwrap();
    for n in ["a", "n1", "n2", "y"] {
        let x = act(&snap, &a, n);
        assert_eq!(x.density.to_bits(), 0.02_f64.to_bits(), "{n}");
        assert_eq!(x.prob.to_bits(), 0.3_f64.to_bits(), "{n}");
        assert_eq!(x.source, ActivitySource::Uniform, "{n}");
    }
    // The unconnected output of a cell on a data net takes the value too.
    let u = net_pin(&snap, &a, "u_dat");
    assert_eq!(u.density.to_bits(), 0.02_f64.to_bits());
    let note = diags
        .iter()
        .find(|d| d.code().as_str() == "PWR0029")
        .unwrap();
    assert!(
        note.message
            .starts_with("uniform activity: density 0.02 toggles per ns, probability 0.3"),
        "{}",
        note.message
    );
    // Without the mode the chain propagates.
    let (p, _) = run(&snap, &[]);
    assert_eq!(act(&snap, &p, "n1").source, ActivitySource::Propagated);
}

/// A net of the clock network keeps the activity of its clock (the reference tool's global
/// activity leaves the clock network alone), also the unconnected output of a cell on it; the
/// data nets take the uniform value.
#[test]
fn a_uniform_activity_leaves_the_clock_network_alone() {
    let snap = design(CHAIN, SDC);
    let (a, _) = run_uniform(&snap, &[], (0.02, 0.3)).unwrap();
    let clk = act(&snap, &a, "clk");
    assert_eq!(act(&snap, &a, "clkb"), clk);
    assert_eq!(clk.source, ActivitySource::Clock);
    close(clk.density, 0.2);
    close(clk.prob, 0.5);
    assert_eq!(net_pin(&snap, &a, "u_clk"), clk);
}

/// A user activity wins over the uniform one (our rule: the more specific value), and the
/// nets after it do not follow it.
#[test]
fn a_user_net_beats_the_uniform_activity() {
    let snap = design(CHAIN, SDC);
    let (a, _) = run_uniform(&snap, &[("n1", 0.5, 0.9)], (0.02, 0.3)).unwrap();
    let n1 = act(&snap, &a, "n1");
    assert_eq!(
        (n1.density, n1.prob, n1.source),
        (0.5, 0.9, ActivitySource::User)
    );
    let n2 = act(&snap, &a, "n2");
    assert_eq!((n2.density, n2.prob), (0.02, 0.3));
}

/// A constant from case analysis stays a constant (our rule): it does not toggle.
#[test]
fn a_constant_stays_constant_under_a_uniform_activity() {
    let sdc = format!("{SDC}set_case_analysis 1 [get_ports a]\n");
    let snap = design(CHAIN, &sdc);
    let (a, _) = run_uniform(&snap, &[], (0.02, 0.3)).unwrap();
    let x = act(&snap, &a, "a");
    assert_eq!((x.density, x.prob), (0.0, 1.0));
    assert_eq!(x.source, ActivitySource::Constant);
    // The constant goes through the inverters, as the timer's constants do.
    let n1 = act(&snap, &a, "n1");
    assert_eq!((n1.density, n1.prob), (0.0, 0.0));
    assert_eq!(n1.source, ActivitySource::Constant);
    // `count` is by source: default, clock, propagated, user, uniform, constant. The nets are
    // clk, clkb, a, n1, n2 and y: the clock takes two and the constants the four others.
    assert_eq!(a.count(), [0, 2, 0, 0, 0, 4, 0, 0]);
}

/// A uniform value that is not valid is `PWR0030` and names the uniform activity; a bad value of
/// one net stays `PWR0009`.
#[test]
fn a_bad_uniform_value_is_pwr0030() {
    let snap = design(CHAIN, SDC);
    for bad in [(-1.0, 0.5), (0.1, 1.5), (f64::NAN, 0.5)] {
        let e = run_uniform(&snap, &[], bad).unwrap_err();
        assert_eq!(e.code(), BAD_UNIFORM);
        assert!(
            e.message.starts_with("uniform activity: density"),
            "{}",
            e.message
        );
    }
}

/// The note counts the nets by their source: a user value that equals the uniform value is a
/// user net, not a uniform one, and the shares have a slot for the uniform source.
#[test]
fn the_uniform_note_counts_by_source_and_not_by_value() {
    let snap = design(CHAIN, SDC);
    let (a, diags) = run_uniform(&snap, &[("n1", 0.02, 0.3)], (0.02, 0.3)).unwrap();
    let note = diags
        .iter()
        .find(|d| d.code().as_str() == "PWR0029")
        .unwrap();
    assert!(
        note.message.contains("probability 0.3 on 3 of 6 nets"),
        "{}",
        note.message
    );
    assert_eq!(act(&snap, &a, "n1").source, ActivitySource::User);
    // clk and clkb are clock nets, n1 is the user's, a, n2 and y are uniform.
    assert_eq!(a.count(), [0, 2, 0, 1, 3, 0, 0, 0]);
    let share = a.share();
    close(share[4], 0.5);
    close(share[3], 1.0 / 6.0);
    let pwr1 = diags
        .iter()
        .find(|d| d.code().as_str() == "PWR0001")
        .unwrap();
    assert!(
        pwr1.message
            .contains("by source: default 0, clock 2, propagated 0, user 1, uniform 3, constant 0"),
        "{}",
        pwr1.message
    );
}

/// Two clocks of different period: the nets of each clock tree take the activity of their own
/// clock under a uniform activity, the one of the propagated mode.
#[test]
fn a_uniform_activity_gives_each_clock_tree_its_own_clock() {
    const TWO: &str = "module top(input clka, input clkb, input a, output qa, output qb);\n\
        wire ca, cb, ca2;\n\
        sky130_fd_sc_hd__clkbuf_1 ba (.A(clka), .X(ca));\n\
        sky130_fd_sc_hd__clkbuf_1 ba2 (.A(ca), .X(ca2));\n\
        sky130_fd_sc_hd__clkbuf_1 bb (.A(clkb), .X(cb));\n\
        sky130_fd_sc_hd__dfxtp_1 fa (.CLK(ca2), .D(a), .Q(qa));\n\
        sky130_fd_sc_hd__dfxtp_1 fb (.CLK(cb), .D(a), .Q(qb));\n\
        sky130_fd_sc_hd__nand2_1 un (.A(cb), .B(a));\n\
        sky130_fd_sc_hd__clkbuf_1 ub (.A(cb));\nendmodule\n";
    let sdc = "create_clock -name ca -period 10 [get_ports clka]\n\
               create_clock -name cb -period 2 [get_ports clkb]\n";
    let snap = design(TWO, sdc);
    let (uni, _) = run_uniform(&snap, &[], (0.02, 0.3)).unwrap();
    let (prop, _) = run(&snap, &[]);
    for (n, density) in [
        ("clka", 0.2),
        ("ca", 0.2),
        ("ca2", 0.2),
        ("clkb", 1.0),
        ("cb", 1.0),
    ] {
        let x = act(&snap, &uni, n);
        assert_eq!(
            x.density.to_bits(),
            f64::to_bits(density),
            "{n} uniform: {x:?}"
        );
        assert_eq!(x.source, ActivitySource::Clock, "{n}");
        close(act(&snap, &prop, n).density, density);
    }
    // The data net takes the uniform value.
    assert_eq!(act(&snap, &uni, "a").density.to_bits(), 0.02_f64.to_bits());
    // An output no net carries: a buffer on the clock of `cb` is on that clock, a gate with
    // two inputs is data (the timer cuts a gate that leads to no clock pin).
    let pin_of = |inst: &str, cell: &str, pin: &str| {
        let design = &snap.design;
        let at = (0..design.insts.name.len())
            .find(|&k| &**design.names.get(design.insts.name.get(k).raw()) == inst)
            .unwrap();
        let lib = &common::sky130().libs[0].library;
        let master = lib.masters.iter().find(|m| m.name == cell).unwrap();
        let out = u16::try_from(master.pins.iter().position(|p| p.name == pin).unwrap()).unwrap();
        *uni.pin(sc_core::id::InstId::new(at), out).unwrap()
    };
    let ub = pin_of("ub", "sky130_fd_sc_hd__clkbuf_1", "X");
    assert_eq!(ub.density.to_bits(), 1.0_f64.to_bits(), "{ub:?}");
    let un = pin_of("un", "sky130_fd_sc_hd__nand2_1", "Y");
    assert_eq!(un.density.to_bits(), 0.02_f64.to_bits(), "{un:?}");
}

/// A generated clock: the buffers after its source net take the density of the generated clock
/// (half of the master), the buffers of the master keep the master's.
#[test]
fn a_uniform_activity_gives_a_generated_clock_its_own_density() {
    const DIV: &str = "module top(input clk, output q);\n\
        wire g, gb, gq, nq, mb;\n\
        sky130_fd_sc_hd__clkbuf_1 bm (.A(clk), .X(mb));\n\
        sky130_fd_sc_hd__dfxtp_1 ff (.CLK(mb), .D(nq), .Q(g));\n\
        sky130_fd_sc_hd__inv_1 iv (.A(g), .Y(nq));\n\
        sky130_fd_sc_hd__clkbuf_1 bg (.A(g), .X(gb));\n\
        sky130_fd_sc_hd__dfxtp_1 fg (.CLK(gb), .D(nq), .Q(q));\nendmodule\n";
    let sdc = "create_clock -name clk -period 10 [get_ports clk]\n\
               create_generated_clock -name gdiv -source [get_ports clk] -divide_by 2 \
               [get_pins ff/Q]\n";
    let snap = design(DIV, sdc);
    let (uni, _) = run_uniform(&snap, &[], (0.02, 0.3)).unwrap();
    let (prop, _) = run(&snap, &[]);
    for (n, density) in [("clk", 0.2), ("mb", 0.2), ("g", 0.1), ("gb", 0.1)] {
        let x = act(&snap, &uni, n);
        assert_eq!(x.density.to_bits(), f64::to_bits(density), "{n}: {x:?}");
        close(act(&snap, &prop, n).density, density);
    }
}

fn change(f: &Function, p: &[f64], d: &[f64], period: f64) -> f64 {
    Table::of(f).unwrap().change_density(p, d, period)
}

const SDC_1NS: &str = "create_clock -name clk -period 1 [get_ports clk]\n";
const SDC_QUARTER: &str = "create_clock -name clk -period 0.25 [get_ports clk]\n";

/// Hand cases of the change density: each input is a two-state process with the joint
/// probabilities `1 - p - h`, `h`, `h`, `p - h` of its value in two periods, `h = d T / 2`.
#[test]
fn change_density_of_single_gates() {
    // p = 0.5, d = 0.5 per period: h = 0.25, every joint probability 0.25.
    let (p, d) = ([0.5, 0.5], [0.5, 0.5]);
    // AND: 2 * 0.25 - 2 * 0.25^2.
    close(change(&and2(), &p, &d, 1.0), 0.375);
    // OR: 2 * 0.75 - 2 * (1 - 2 * 0.5 + 0.25^2) = 1.5 - 1.125.
    let or2 = Function::TruthTable {
        vars: vec![FnVar::Pin(0), FnVar::Pin(1)],
        bits: 0b1110,
    };
    close(change(&or2, &p, &d, 1.0), 0.375);
    // XOR changes when exactly one input changes: 2 * 0.5 * 0.5.
    close(change(&xor2(), &p, &d, 1.0), 0.5);
    // INV: the density of its input, up to 2 min(p, 1 - p) per period.
    let inv = Function::TruthTable {
        vars: vec![FnVar::Pin(0)],
        bits: 0b01,
    };
    close(change(&inv, &[0.3], &[0.4], 1.0), 0.4);
    close(change(&inv, &[0.3], &[1.5], 1.0), 0.6);
    // The period scales the density: the same input per 0.25 ns.
    close(change(&inv, &[0.3], &[0.8], 0.25), 0.8);
    // The AND of the contest netlist: densities 1.062 and 1.071 per ns, probability 0.25, a
    // period of 0.25 ns: h = 0.13275 and 0.133875, P(both 1 twice) = 0.11725 * 0.116125.
    let v = change(&and2(), &[0.25, 0.25], &[1.062, 1.071], 0.25);
    close(v, (0.125 - 2.0 * 0.11725 * 0.116_125) / 0.25);
    assert!((v - 0.391).abs() < 1e-3, "{v}");
}

/// A multiplexer `S ? A1 : A0` with fixed data (density 0, probability 0.5): the output
/// differs when S changes (0.5) and the data differ (0.5), 0.25.
#[test]
fn change_density_of_a_mux() {
    let mux = Function::TruthTable {
        vars: vec![FnVar::Pin(0), FnVar::Pin(1), FnVar::Pin(2)],
        bits: 0b1110_0100,
    };
    close(change(&mux, &[0.5; 3], &[0.5, 0.0, 0.0], 1.0), 0.25);
}

/// A chain AND, OR, INV of inputs with probability 0.5 and density 0.5 per period 1 ns: the
/// AND is (0.25, 0.375) (see above); the OR with a third input has the probability 0.625 and,
/// with the joint probabilities 0.5625, 0.1875, 0.1875, 0.0625 of the AND and 0.25 of the
/// input, `2 * 0.625 - 2 * (1 - 2 * 0.375 + 0.5625 * 0.25)` = 0.46875; the inverter keeps it.
#[test]
fn a_chain_of_three_gates() {
    let v = "module top(input clk, input a, input b, input c, output y);\n\
        wire g1, g2;\n\
        sky130_fd_sc_hd__and2_1 u1 (.A(a), .B(b), .X(g1));\n\
        sky130_fd_sc_hd__or2_1 u2 (.A(g1), .B(c), .X(g2));\n\
        sky130_fd_sc_hd__inv_1 u3 (.A(g2), .Y(y));\nendmodule\n";
    let snap = design(v, SDC_1NS);
    let (a, _) = run(&snap, &[("a", 0.5, 0.5), ("b", 0.5, 0.5), ("c", 0.5, 0.5)]);
    let g1 = act(&snap, &a, "g1");
    close(g1.prob, 0.25);
    close(g1.density, 0.375);
    let g2 = act(&snap, &a, "g2");
    close(g2.prob, 0.625);
    close(g2.density, 0.46875);
    let y = act(&snap, &a, "y");
    close(y.prob, 0.375);
    close(y.density, 0.46875);
}

/// The AND of the contest netlist in a design: the value of the reference.
#[test]
fn an_and_gate_in_a_design_follows_the_change_density() {
    let snap = design(AND2, SDC_QUARTER);
    let (a, _) = run(&snap, &[("a", 1.062, 0.25), ("b", 1.071, 0.25)]);
    let y = act(&snap, &a, "y");
    close(y.prob, 0.0625);
    assert!((y.density - 0.391).abs() < 1e-3, "{}", y.density);
}

/// Reconvergent fan-out: `a AND NOT a` is constant 0, but the two inputs of the gate are
/// taken as independent, so the output has the value of an AND of two independent inputs. The
/// assumption is stated on the design page.
#[test]
fn reconvergent_fan_out_is_taken_as_independent() {
    let v = "module top(input clk, input a, output y);\n\
        wire n;\n\
        sky130_fd_sc_hd__inv_1 u1 (.A(a), .Y(n));\n\
        sky130_fd_sc_hd__and2_1 u2 (.A(a), .B(n), .X(y));\nendmodule\n";
    let snap = design(v, SDC_1NS);
    let (a, _) = run(&snap, &[("a", 0.5, 0.5)]);
    let y = act(&snap, &a, "y");
    close(y.prob, 0.25);
    close(y.density, 0.375);
}

/// The change probability of a register per capture, by hand.
#[test]
fn register_change_of_a_plain_toggle_enable_and_counter_flop() {
    let reg = |bits: u64, vars: usize| {
        let vars = (0..vars)
            .map(|i| {
                if i == 0 {
                    FnVar::State(0)
                } else {
                    FnVar::Pin(u16::try_from(i - 1).unwrap())
                }
            })
            .collect();
        Table::of(&Function::TruthTable { vars, bits }).unwrap()
    };
    let change = |t: &Table, p: &[f64], d: &[f64]| t.register_change(p, d, 1.0);
    // Plain flop, next = D (variable 1): the change density of D, here 2h = 0.5.
    let plain = reg(0b1100, 2);
    close(change(&plain, &[0.5, 0.5], &[0.0, 0.5]), 0.5);
    // Toggle flop, next = !q: 1 whatever the state probability.
    let toggle = reg(0b01, 1);
    close(change(&toggle, &[0.3], &[0.0]), 1.0);
    // Enable flop, next = en ? D : q (variables q, en, D), with a static enable of
    // probability 0.4 and data of probability 0.5 that changes with the probability 0.5:
    // 0.4 * 0.5.
    let enable = reg(0b1110_0010, 3);
    close(change(&enable, &[0.5, 0.4, 0.5], &[0.0, 0.0, 0.5]), 0.2);
    // Bit 1 of a counter, next = q1 xor q0 (variables q1, q0): q0 alternates every capture
    // (p = 0.5, one change per capture), so the bit changes when q0 = 1: 0.5.
    let bit1 = reg(0b0110, 2);
    close(change(&bit1, &[0.5, 0.5], &[0.0, 1.0]), 0.5);
}
