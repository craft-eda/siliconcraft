//! The classes of the nets, the codes of the diagnostics and the errors of a replay, each on a
//! netlist built to have it.

#![allow(
    clippy::unwrap_used,
    clippy::many_single_char_names,
    clippy::too_many_lines,
    reason = "test code"
)]

use sc_replay::{NetClass, Netlist};

use crate::common::{design, design_on, diags, edited_lib, message, net, run, run_with, vcd};

fn class_of(snap: &craft_db::Snapshot, r: &sc_replay::Replay, name: &str) -> NetClass {
    let nl = Netlist::new(&snap.design).unwrap();
    let p = (0..nl.nets.len())
        .find(|&p| nl.net_name(p) == name)
        .unwrap_or_else(|| panic!("no net {name}"));
    r.plan.class[p]
}

const MANY: &str = "module top(input clk, input a, input unk, input g);\n\
    wire n_unk, n_open, n1, n2, n_after, n_tri, floating, n_und, n_multi, n_lat;\n\
    sky130_fd_sc_hd__buf_1 bu (.A(unk), .X(n_unk));\n\
    sky130_fd_sc_hd__and2_1 op (.A(a), .X(n_open));\n\
    sky130_fd_sc_hd__inv_1 l1 (.A(n2), .Y(n1));\n\
    sky130_fd_sc_hd__inv_1 l2 (.A(n1), .Y(n2));\n\
    sky130_fd_sc_hd__buf_1 lb (.A(n1), .X(n_after));\n\
    sky130_fd_sc_hd__ebufn_1 tr (.A(a), .TE_B(a), .Z(n_tri));\n\
    sky130_fd_sc_hd__buf_1 un (.A(floating), .X(n_und));\n\
    sky130_fd_sc_hd__buf_1 m1 (.A(a), .X(n_multi));\n\
    sky130_fd_sc_hd__buf_1 m2 (.A(a), .X(n_multi));\n\
    sky130_fd_sc_hd__dlxtp_1 lat (.D(a), .GATE(g), .Q(n_lat));\n\
    endmodule\n";

#[test]
fn every_class_of_net_has_its_code_with_the_count_and_the_first_names() {
    let snap = design(MANY);
    let r = run(&snap, &vcd(&[("a", &[0, 1, 0, 1])]), None);
    for (n, c) in [
        ("clk", NetClass::Clock),
        ("a", NetClass::Simulated),
        ("unk", NetClass::UnmatchedPort),
        ("n_unk", NetClass::Propagated),
        ("n_open", NetClass::OpenInput),
        ("n1", NetClass::Loop),
        ("n2", NetClass::Loop),
        ("n_after", NetClass::Loop),
        ("n_tri", NetClass::ThreeState),
        ("floating", NetClass::Undriven),
        ("n_und", NetClass::Propagated),
        ("n_multi", NetClass::MultiDriver),
        ("n_lat", NetClass::OtherSequential),
    ] {
        assert_eq!(class_of(&snap, &r, n), c, "{n}");
    }
    let d = diags(&snap, &r);
    let m = |c| message(&d, c);
    assert_eq!(
        m("RPL0039"),
        "1 nets are in the class `clock` (net of the sampling clock network), which is not simulated; the first: clk"
    );
    assert!(
        m("RPL0040").starts_with("1 nets are in the class `unmatched_port`"),
        "{}",
        m("RPL0040")
    );
    assert!(m("RPL0040").ends_with("the first: unk"));
    assert!(
        m("RPL0042").ends_with("the first: n_lat"),
        "{}",
        m("RPL0042")
    );
    assert!(
        m("RPL0043").ends_with("the first: n_open"),
        "{}",
        m("RPL0043")
    );
    assert!(
        m("RPL0044").starts_with("2 nets are in the class `propagated`"),
        "{}",
        m("RPL0044")
    );
    assert!(
        m("RPL0044").ends_with("the first: n_unk, n_und"),
        "{}",
        m("RPL0044")
    );
    assert!(m("RPL0045").starts_with("3 nets"), "{}", m("RPL0045"));
    assert!(
        m("RPL0045").contains("n1, n2, n_after") || m("RPL0045").contains("n_after"),
        "{}",
        m("RPL0045")
    );
    assert!(
        m("RPL0047").ends_with("the first: n_tri"),
        "{}",
        m("RPL0047")
    );
    assert!(
        m("RPL0048").ends_with("the first: floating"),
        "{}",
        m("RPL0048")
    );
    assert!(
        m("RPL0049").ends_with("the first: n_multi"),
        "{}",
        m("RPL0049")
    );
    // The classes add up to the nets.
    let total: u64 = r.plan.folds.iter().map(|f| f.count).sum();
    assert_eq!(total, r.plan.class.len() as u64);
    // The diagnostics come in the order of the codes within the nets.
    let nets: Vec<&str> = d
        .iter()
        .map(|x| x.0.as_str())
        .filter(|c| ("RPL0039"..="RPL0049").contains(c))
        .collect();
    let mut sorted = nets.clone();
    sorted.sort_unstable();
    assert_eq!(nets, sorted);
}

/// A cell with no function on an output pin is `no_function`, and its fanout reads a net that is
/// not simulated.
#[test]
fn an_output_with_no_function_is_a_class_of_its_own() {
    let libs = edited_lib(|l| {
        let m = l
            .masters
            .iter_mut()
            .find(|m| m.name == "sky130_fd_sc_hd__inv_1")
            .unwrap();
        for p in &mut m.pins {
            if p.name == "Y" {
                p.function = None;
            }
        }
    });
    let snap = design_on(
        "module top(input clk, input a, output y);\nwire n, z;\n\
         sky130_fd_sc_hd__inv_1 i (.A(a), .Y(n));\n\
         sky130_fd_sc_hd__buf_1 b (.A(n), .X(z));\nendmodule\n",
        &libs,
    );
    let r = run(&snap, &vcd(&[("a", &[0, 1, 0])]), None);
    assert_eq!(class_of(&snap, &r, "n"), NetClass::NoFunction);
    assert_eq!(class_of(&snap, &r, "z"), NetClass::Propagated);
    let d = diags(&snap, &r);
    assert!(
        message(&d, "RPL0046").ends_with("the first: n"),
        "{}",
        message(&d, "RPL0046")
    );
}

/// A function over more inputs than a table takes is an and-inverter graph: here the AND of the
/// library is given as one, and the counts equal those of the table.
#[test]
fn a_function_given_as_an_and_inverter_graph_gives_the_same_counts() {
    use craft_db::library::{Aig, FnVar, Function};
    let libs = edited_lib(|l| {
        let m = l
            .masters
            .iter_mut()
            .find(|m| m.name == "sky130_fd_sc_hd__and2_1")
            .unwrap();
        let (a, b) = (
            u16::try_from(m.pins.iter().position(|p| p.name == "A").unwrap()).unwrap(),
            u16::try_from(m.pins.iter().position(|p| p.name == "B").unwrap()).unwrap(),
        );
        for p in &mut m.pins {
            if p.name == "X" {
                // Nodes: 0 zero, 1 A, 2 B, 3 = A & B; the output is node 3, not inverted.
                p.function = Some(Function::Aig(Aig {
                    vars: vec![FnVar::Pin(a), FnVar::Pin(b)],
                    ands: vec![[2, 4]],
                    output: 6,
                }));
            }
        }
    });
    let v = "module top(input clk, input a, input b, output y);\n\
             sky130_fd_sc_hd__and2_1 u (.A(a), .B(b), .X(y));\nendmodule\n";
    let sig = [
        ("a", &[0u8, 1, 1, 0, 1, 1][..]),
        ("b", &[1u8, 1, 0, 0, 1, 1][..]),
    ];
    let plain = design(v);
    let aig = design_on(v, &libs);
    let (rp, ra) = (run(&plain, &vcd(&sig), None), run(&aig, &vcd(&sig), None));
    let (yp, ya) = (net(&plain, &rp, "y").unwrap(), net(&aig, &ra, "y").unwrap());
    // a & b = 0 1 0 0 1 1.
    assert_eq!((yp.toggles, yp.ones, yp.last), (3, 3, true));
    assert_eq!(ya, yp);
}

#[test]
fn a_flop_with_both_outputs_gives_the_state_and_its_complement() {
    let snap = design(
        "module top(input clk, input d, output q, output qn);\n\
         sky130_fd_sc_hd__dfxbp_1 r_reg (.CLK(clk), .D(d), .Q(q), .Q_N(qn));\nendmodule\n",
    );
    let r = run(&snap, &vcd(&[("r", &[0, 1, 1, 0, 0])]), None);
    let (q, qn) = (net(&snap, &r, "q").unwrap(), net(&snap, &r, "qn").unwrap());
    assert_eq!((q.toggles, q.ones, q.last), (2, 2, false));
    assert_eq!((qn.toggles, qn.ones, qn.last), (2, 3, true));
}

/// A clock gate on the clock path: the gated clock is a clock net, its enable is data.
#[test]
fn the_clock_network_passes_a_clock_gate_and_its_enable_stays_data() {
    let snap = design(
        "module top(input clk, input en, input d, output q);\nwire gclk;\n\
         sky130_fd_sc_hd__dlclkp_1 g (.CLK(clk), .GATE(en), .GCLK(gclk));\n\
         sky130_fd_sc_hd__dfxtp_1 r_reg (.CLK(gclk), .D(d), .Q(q));\nendmodule\n",
    );
    let r = run(&snap, &vcd(&[("en", &[1, 0, 1]), ("r", &[0, 1, 1])]), None);
    assert_eq!(class_of(&snap, &r, "gclk"), NetClass::Clock);
    assert_eq!(class_of(&snap, &r, "en"), NetClass::Simulated);
    assert_eq!(class_of(&snap, &r, "q"), NetClass::Simulated);
    // Every matched flop is clocked from the sampling clock: no warning.
    assert_eq!(r.plan.flop_clock_miss.count, 0);
    assert!(
        diags(&snap, &r)
            .iter()
            .all(|d| d.0 != "RPL0016" && d.0 != "RPL0015")
    );
}

/// Logic on the clock path: the enable of an AND with the clock is not simulated, and a second
/// clock port is a tree of its own.
#[test]
fn nets_of_another_clock_are_a_class_and_flops_on_it_are_named() {
    let snap = design(
        "module top(input clk, input clk2, input en, input d, output q, output q2);\nwire gclk;\n\
         sky130_fd_sc_hd__and2_1 g (.A(clk), .B(en), .X(gclk));\n\
         sky130_fd_sc_hd__dfxtp_1 a_reg (.CLK(gclk), .D(d), .Q(q));\n\
         sky130_fd_sc_hd__dfxtp_1 b_reg (.CLK(clk2), .D(d), .Q(q2));\nendmodule\n",
    );
    let r = run(
        &snap,
        &vcd(&[
            ("en", &[1, 1, 1]),
            ("d", &[0, 1, 0]),
            ("a", &[0, 1, 0]),
            ("b", &[1, 1, 0]),
        ]),
        None,
    );
    assert_eq!(class_of(&snap, &r, "gclk"), NetClass::Clock);
    assert_eq!(class_of(&snap, &r, "en"), NetClass::OtherClock);
    assert_eq!(class_of(&snap, &r, "clk2"), NetClass::OtherClock);
    let d = diags(&snap, &r);
    let m = message(&d, "RPL0015");
    assert!(
        m.starts_with("2 nets are in the class `other_clock`"),
        "{m}"
    );
    assert!(
        m.ends_with("the first: en, clk2") || m.ends_with("the first: clk2, en"),
        "{m}"
    );
    // `b_reg` is matched, and its clock pin is not reached by `clk`.
    let m = message(&d, "RPL0016");
    assert!(
        m.starts_with("1 matched flops are not clocked by the sampling clock"),
        "{m}"
    );
    assert!(m.ends_with("the first: b_reg"), "{m}");
}

#[test]
fn a_clock_that_is_no_input_port_is_an_error_not_a_silent_miss() {
    let snap = design(
        "module top(input clk_i, input a, output y);\n\
         sky130_fd_sc_hd__buf_1 b (.A(a), .X(y));\nendmodule\n",
    );
    // `clk` is a signal of the trace, but the port is `clk_i`.
    let e = run_with(&snap, &vcd(&[("a", &[0, 1])]), |_| {})
        .err()
        .unwrap();
    assert_eq!(e.code().as_str(), "RPL0014");
    assert!(
        e.message
            .starts_with("`clk` is no input port of the top module"),
        "{}",
        e.message
    );
}

#[test]
fn a_trace_that_gives_no_input_is_an_error() {
    let snap = design(
        "module top(input clk, input a, output y);\n\
         sky130_fd_sc_hd__buf_1 b (.A(a), .X(y));\nendmodule\n",
    );
    let e = run_with(&snap, &vcd(&[("zzz", &[0, 1, 0])]), |_| {})
        .err()
        .unwrap();
    assert_eq!(e.code().as_str(), "RPL0017");
    assert!(
        e.message.contains("2 bits under the scope `tb/dut`"),
        "{}",
        e.message
    );
}

#[test]
fn x_and_z_samples_take_the_value_before_and_are_counted_with_names() {
    let snap = design(
        "module top(input clk, input a, output y);\n\
         sky130_fd_sc_hd__buf_1 b (.A(a), .X(y));\nendmodule\n",
    );
    // 1 x 0 x x 1: the x cycles hold 1, 0, 0 (the value before), so y is 1 1 0 0 0 1.
    let r = run(&snap, &vcd(&[("a", &[1, 2, 0, 2, 2, 1])]), None);
    let y = net(&snap, &r, "y").unwrap();
    assert_eq!((y.toggles, y.ones, y.last), (2, 3, true));
    let m = message(&diags(&snap, &r), "RPL0010");
    assert_eq!(
        m,
        "1 sampled bits had 3 samples at X, Z or with no value; each took the value of the \
         cycle before, and 0 in the first cycle, which has none, took 0; the first bits: a"
    );
    // An unknown first cycle has no value before and is 0, and is counted as such.
    let r = run(&snap, &vcd(&[("a", &[2, 1, 1])]), None);
    let y = net(&snap, &r, "y").unwrap();
    assert_eq!((y.toggles, y.ones), (1, 2));
    assert!(message(&diags(&snap, &r), "RPL0010").contains("and 1 in the first cycle"));
    // An unknown sample on the first cycle of the second block takes the last value of the first
    // block (W = 1: 64 cycles per block): 1 at cycle 63, x at 64, 0 after.
    let mut a = vec![0u8; 70];
    a[63] = 1;
    a[64] = 2;
    let r = run(&snap, &vcd(&[("a", &a)]), Some(1));
    let y = net(&snap, &r, "y").unwrap();
    assert_eq!((y.toggles, y.ones), (2, 2), "63 and 64 are 1, then 0");
    // No unknown sample, no diagnostic.
    let r = run(&snap, &vcd(&[("a", &[1, 0, 1])]), None);
    assert!(diags(&snap, &r).iter().all(|d| d.0 != "RPL0010"));
}

#[test]
fn the_end_of_the_window_cuts_the_cycles() {
    let snap = design(
        "module top(input clk, input a, output y);\n\
         sky130_fd_sc_hd__buf_1 b (.A(a), .X(y));\nendmodule\n",
    );
    let alt: Vec<u8> = (0..20).map(|k| u8::try_from(k % 2).unwrap()).collect();
    // Edges at 10 k + 5: the window to 95 holds cycles 0 to 9.
    let r = run_with(&snap, &vcd(&[("a", &alt)]), |p| p.end = Some(95)).unwrap();
    assert_eq!(r.cycles, 10);
    let y = net(&snap, &r, "y").unwrap();
    assert_eq!((y.toggles, y.ones), (9, 5));
    // From the edge of cycle 5.
    let r = run_with(&snap, &vcd(&[("a", &alt)]), |p| {
        p.begin = Some(55);
        p.end = Some(95);
    })
    .unwrap();
    assert_eq!(r.cycles, 5);
    assert_eq!(net(&snap, &r, "y").unwrap().toggles, 4);
}

#[test]
fn the_memory_limit_and_the_allocator_have_their_errors() {
    let snap = design(
        "module top(input clk, input a, output y);\n\
         sky130_fd_sc_hd__buf_1 b (.A(a), .X(y));\nendmodule\n",
    );
    let text = vcd(&[("a", &[0, 1, 0])]);
    // The bound with the smallest budget of the sampler's groups (16 MiB) is above 1 MiB.
    let e = run_with(&snap, &text, |p| p.memory = 1 << 20)
        .err()
        .unwrap();
    assert_eq!(e.code().as_str(), "RPL0009");
    assert!(
        e.message.contains("limit of 1048576 bytes"),
        "{}",
        e.message
    );
    // A limit that holds 4 words per net but not 8 lowers the budget of the sampler's groups to
    // its floor and W to 4 instead of failing: 3 nets,
    // the nodes of the graph (the nets and the counts of the cell), 2 trace bits, 1 sampled bit.
    let first = run_with(&snap, &text, |_| {}).unwrap();
    let sizing = sc_replay::Sizing {
        nets: 3,
        nodes: first.plan.graph.len() as u64,
        count_bytes: first.plan.sizes.count_bytes,
        max_ops: first.plan.sizes.max_ops,
        trace_bits: 2,
        sampled: 1,
        threads: craft_kernel::threads() as u64,
    };
    let four = run_with(&snap, &text, |p| {
        p.memory = usize::try_from(sc_replay::memory_bound(
            &sizing,
            4,
            sc_replay::MIN_GROUP_BYTES,
        ))
        .unwrap();
    })
    .unwrap();
    assert_eq!(four.words, 4);
    assert_eq!(four.group_bytes, sc_replay::MIN_GROUP_BYTES);
    assert_eq!(
        four.bound,
        sc_replay::memory_bound(&sizing, 4, sc_replay::MIN_GROUP_BYTES)
    );
    // An explicit number of words over the limit is the same error.
    let e = run_with(&snap, &text, |p| {
        p.words = Some(1 << 30);
        p.memory = 1 << 30;
    })
    .err()
    .unwrap();
    assert_eq!(e.code().as_str(), "RPL0009");
    // Within the limit but more than the machine has: the allocator refuses, with its own code.
    let e = run_with(&snap, &text, |p| {
        p.words = Some(1 << 38);
        p.memory = usize::MAX;
    })
    .err()
    .unwrap();
    assert_eq!(e.code().as_str(), "RPL0013");
    assert!(
        e.message.starts_with("the allocator refused"),
        "{}",
        e.message
    );
}

#[test]
fn a_small_replay_fits_the_default_memory_on_a_pool_of_64_threads() {
    // The sampler's budget of 16 MiB per thread alone is the default limit of 1 GiB at 64
    // threads: the bound lowers the budget instead of failing with `RPL0009`, and keeps the
    // default words.
    let snap = design(
        "module top(input clk, input a, output y);\n\
         sky130_fd_sc_hd__buf_1 b (.A(a), .X(y));\nendmodule\n",
    );
    let text = vcd(&[("a", &[0, 1, 0, 0, 1, 1, 0])]);
    let one = craft_kernel::run_at(1, || run_with(&snap, &text, |_| {}))
        .unwrap()
        .unwrap();
    for threads in [64, 96] {
        let r = craft_kernel::run_at(threads, || run_with(&snap, &text, |_| {}))
            .unwrap()
            .unwrap_or_else(|e| panic!("{threads} threads: {e:?}"));
        assert_eq!(r.words, sc_replay::run::DEFAULT_WORDS, "{threads} threads");
        assert!(
            r.bound <= sc_replay::run::DEFAULT_MEMORY as u64,
            "{threads} threads: {}",
            r.bound
        );
        assert!(
            r.group_bytes >= sc_replay::MIN_GROUP_BYTES
                && r.group_bytes < threads as u64 * sc_replay::MIN_GROUP_BYTES,
            "{threads} threads: {}",
            r.group_bytes
        );
        // The counts do not depend on the pool.
        assert_eq!(r.cycles, one.cycles, "{threads} threads");
        assert_eq!(
            net(&snap, &r, "y").unwrap(),
            net(&snap, &one, "y").unwrap(),
            "{threads} threads"
        );
    }
}

#[test]
fn a_trace_without_a_clock_signal_one_cycle_and_no_edge_have_their_errors() {
    let snap = design(
        "module top(input clk, input a, output y);\n\
         sky130_fd_sc_hd__buf_1 b (.A(a), .X(y));\nendmodule\n",
    );
    let text = vcd(&[("a", &[0, 1, 0])]);
    let e = run_with(&snap, &text.replace(" clk ", " ck "), |_| {})
        .err()
        .unwrap();
    assert_eq!(e.code().as_str(), "RPL0006");
    let e = run_with(&snap, &text, |p| p.begin = Some(1000))
        .err()
        .unwrap();
    assert_eq!(e.code().as_str(), "RPL0007");
    let e = run_with(&snap, &text, |p| {
        p.begin = Some(5);
        p.end = Some(5);
    })
    .err()
    .unwrap();
    assert_eq!(e.code().as_str(), "RPL0018");
    assert!(e.message.contains("one rising edge"), "{}", e.message);
    let e = run_with(&snap, &text.replace("$timescale 1ns $end\n", ""), |_| {})
        .err()
        .unwrap();
    assert_eq!(e.code().as_str(), "RPL0008", "{}", e.message);
}

#[test]
fn a_design_without_libraries_or_a_hierarchy_cannot_be_replayed() {
    let e = Netlist::new(&craft_db::Design::default()).err().unwrap();
    assert_eq!(e.code().as_str(), "RPL0002");
    assert!(e.message.contains("no top module"), "{}", e.message);
    let snap = design(
        "module sub(input a, output y);\nsky130_fd_sc_hd__buf_1 b (.A(a), .X(y));\nendmodule\n\
         module top(input clk, input a, output y);\nsub s (.a(a), .y(y));\nendmodule\n",
    );
    let e = Netlist::new(&snap.design).err().unwrap();
    assert_eq!(e.code().as_str(), "RPL0004");
    assert!(
        e.message
            .contains("instantiates 1 modules (the first is `s`)"),
        "{}",
        e.message
    );
}

#[test]
fn the_activity_pass_of_a_bit_that_is_not_in_the_trace_is_a_fault_with_the_name() {
    let w = craft_wave::Wave::from_vcd_bytes(vcd(&[("a", &[0, 1])]).as_bytes()).unwrap();
    let mut t = sc_replay::read_trace(&w, "tb/dut").unwrap();
    let at = t.bits.iter().position(|b| b.name == "a").unwrap();
    t.bits[at].position = 9;
    let e = sc_replay::bit_toggles(&w, &t.bits, &[at], None, None).unwrap_err();
    assert_eq!(e.code().as_str(), "RPL0003");
    assert!(
        e.message.contains("no entry for the bit `a`"),
        "{}",
        e.message
    );
}

/// Pins of the design that the library cell does not have (a netlist read against a library of
/// another version) are counted with their names, not skipped.
#[test]
fn a_pin_the_library_cell_does_not_have_is_counted_with_its_name() {
    let with_zz = edited_lib(|l| {
        let m = l
            .masters
            .iter_mut()
            .find(|m| m.name == "sky130_fd_sc_hd__buf_1")
            .unwrap();
        let mut p = m.pins.iter().find(|p| p.name == "A").unwrap().clone();
        p.name = "ZZ".to_owned();
        m.pins.push(p);
    });
    let snap = design_on(
        "module top(input clk, input a, output y);\n\
         sky130_fd_sc_hd__buf_1 b (.A(a), .X(y), .ZZ(a));\nendmodule\n",
        &with_zz,
    );
    // The same design against the library without the pin.
    let nl = Netlist::new(&snap.design).unwrap();
    assert_eq!(nl.unknown_pins.n, 0);
    let swapped = swap_libs(&snap, crate::common::sky130());
    let nl = Netlist::new(&swapped.design).unwrap();
    assert_eq!(nl.unknown_pins.n, 1);
    assert_eq!(nl.unknown_pins.first, vec!["b/ZZ"]);
    let r = run(&swapped, &vcd(&[("a", &[0, 1])]), None);
    let m = message(&diags(&swapped, &r), "RPL0024");
    assert_eq!(
        m,
        "1 pins of instances are no pin of their library cell and are not read; the first: b/ZZ"
    );
}

fn swap_libs(snap: &craft_db::Snapshot, libs: &craft_db::LibSet) -> craft_db::Snapshot {
    let mut d = snap.design.clone();
    d.libs = Some(std::sync::Arc::new(libs.clone()));
    craft_db::Snapshot {
        design: d,
        epoch: snap.epoch,
    }
}

#[test]
fn the_share_of_simulated_nets_is_checked_against_the_minimum() {
    let snap = design(MANY);
    let r = run(&snap, &vcd(&[("a", &[0, 1, 0, 1])]), None);
    // 1 of 14 nets is simulated.
    assert!(r.simulated_share() < 0.1);
    let w = r.check_share(None).unwrap().unwrap();
    assert_eq!(w.code().as_str(), "RPL0020");
    assert!(
        w.message.contains("no `min_simulated_share` was given"),
        "{}",
        w.message
    );
    let e = r.check_share(Some(0.5)).unwrap_err();
    assert_eq!(e.code().as_str(), "RPL0019");
    assert!(
        e.message.contains("below the minimum of 50.0 percent"),
        "{}",
        e.message
    );
    assert!(r.check_share(Some(0.01)).unwrap().is_none());
}

/// A cell function is one table node: the graph of `a21o` has the zero row, the clock tick row,
/// the three inputs and one node.
#[test]
fn a_cell_function_of_up_to_six_inputs_is_one_node() {
    let snap = design(
        "module top(input clk, input a, input b, input c, output y);\n\
         sky130_fd_sc_hd__a21o_1 u (.A1(a), .A2(b), .B1(c), .X(y));\nendmodule\n",
    );
    let r = run(
        &snap,
        &vcd(&[("a", &[0, 1, 1]), ("b", &[0, 1, 0]), ("c", &[1, 0, 0])]),
        None,
    );
    assert_eq!(r.plan.graph.len(), 2 + 3 + 1);
    let y = net(&snap, &r, "y").unwrap();
    // (a and b) or c: 1 1 0 over the cycles.
    assert_eq!((y.toggles, y.ones), (1, 2));
}

fn one_group() -> craft_db::library::InternalPowerArc {
    craft_db::library::InternalPowerArc {
        related: vec![],
        when: None,
        pg_pin: None,
        rise: Some(craft_db::library::Table {
            var_1: None,
            index_1: vec![],
            var_2: None,
            index_2: vec![],
            values: vec![1.0],
        }),
        fall: None,
    }
}

const NAND_ONLY: &str = "module top(input clk, input a, input b, output y);\n\
    sky130_fd_sc_hd__nand2_1 u (.A(a), .B(b), .Y(y));\nendmodule\n";

#[test]
fn a_part_larger_than_the_counts_read_and_an_inout_pin_have_their_codes() {
    use craft_db::library::{Aig, FnVar, Function, LeakageState, PinDirection};
    let cell = "sky130_fd_sc_hd__nand2_1";
    let libs = edited_lib(|l| {
        let m = l.masters.iter_mut().find(|m| m.name == cell).unwrap();
        let a = u16::try_from(m.pins.iter().position(|p| p.name == "A").unwrap()).unwrap();
        // A leakage condition over 13 variables: more than the counts read.
        m.leakage_states = vec![LeakageState {
            when: Function::Aig(Aig {
                vars: (0..13).map(|_| FnVar::Pin(a)).collect(),
                ands: vec![],
                output: 2,
            }),
            value_nw: 1.0,
            pg_pin: None,
        }];
        // And the input pin B is an inout pin with a group.
        let b = m.pins.iter().position(|p| p.name == "B").unwrap();
        m.pins[b].direction = PinDirection::Inout;
        m.pins[b].internal = vec![one_group()];
        for p in m.pins.iter_mut().filter(|p| p.name != "B") {
            p.internal.clear();
        }
    });
    let snap = design_on(NAND_ONLY, &libs);
    let r = run_with(&snap, &vcd(&[("a", &[0, 1, 0]), ("b", &[1, 1, 0])]), |_| {}).unwrap();
    let d = diags(&snap, &r);
    assert_eq!(
        message(&d, "RPL0053"),
        "1 parts of cells (the leakage states or the internal power of a pin) are not counted: \
         each is larger than the counts read; they take the probability model; the first \
         instances: u"
    );
    assert_eq!(
        message(&d, "RPL0054"),
        "1 parts of cells (the leakage states or the internal power of a pin) are not counted: \
         each is an inout pin; they take the probability model; the first instances: u"
    );
}

#[test]
fn an_output_change_no_group_applies_to_is_counted_and_warned() {
    use craft_db::library::{FnVar, Function};
    let cell = "sky130_fd_sc_hd__nand2_1";
    let libs = edited_lib(|l| {
        let m = l.masters.iter_mut().find(|m| m.name == cell).unwrap();
        let pin =
            |n: &str| u16::try_from(m.pins.iter().position(|p| p.name == n).unwrap()).unwrap();
        let (a, b, y) = (pin("A"), pin("B"), pin("Y"));
        m.leakage_states.clear();
        for p in &mut m.pins {
            p.internal.clear();
        }
        // The only group: A as the related pin, when B is 0.
        m.pins[usize::from(y)].internal = vec![craft_db::library::InternalPowerArc {
            related: vec![a],
            when: Some(Function::TruthTable {
                vars: vec![FnVar::Pin(b)],
                bits: 0b01,
            }),
            ..one_group()
        }];
    });
    let snap = design_on(NAND_ONLY, &libs);
    // Y: 0 1 0 1 1. Cycle 1 rises with A and B both falling (A's group holds, B at 0); cycle 2
    // falls with both rising (B is 1: A's group does not hold); cycle 3 rises with B alone
    // decisive (B has no group).
    let r = run_with(
        &snap,
        &vcd(&[("a", &[1, 0, 1, 1, 0]), ("b", &[1, 0, 1, 0, 1])]),
        |_| {},
    )
    .unwrap();
    assert_eq!(
        r.counted_report(&Netlist::new(&snap.design).unwrap())
            .unmatched,
        2
    );
    let m = message(&diags(&snap, &r), "RPL0056");
    assert_eq!(
        m,
        "2 output changes had no internal power group that applies (no group with a decisive pin \
         as related pin whose condition holds, and no default group): they give no internal \
         power; the first cells: u"
    );
}
