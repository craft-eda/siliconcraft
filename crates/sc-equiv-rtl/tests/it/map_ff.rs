#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::pedantic,
    reason = "tests"
)]

//! The mapping of clocked blocks, resets and the clock gate latch on the recorded worker output
//! (`tests/ast/ff_*.json`, written by `cargo xtask equiv record` from `tests/rtl/ff_*.sv`).
//! Structure is checked on the mapped model; behaviour is checked by encoding the model with the
//! one-clock rules and evaluating it step by step. Values are strings of `0`, `1` and `x`, most
//! significant bit first.

use std::collections::BTreeMap;
use std::path::PathBuf;

use sc_api::diag::Diagnostic;
use sc_equiv_model::aig::{AigBuilder, Init, Trace, eval};
use sc_equiv_model::blast::Encoding;
use sc_equiv_model::ir::{Bit4, Bits4, Dir, Edge, Level, Model, Module, Op, SigId};
use sc_equiv_model::rules::{Mutation, Rules};
use sc_equiv_model::seq::{ClockSpec, clock_nets_with, one_clock};
use sc_equiv_model::verify::verify;
use sc_equiv_rtl::codes::{
    EQV0101, EQV0112, EQV0121, EQV0122, EQV0126, EQV0154, EQV0155, EQV0156, EQV0191,
};
use sc_equiv_rtl::json::read;
use sc_equiv_rtl::map::proc_ff::SUPPORTED;

fn bytes(name: &str) -> Vec<u8> {
    let p = PathBuf::from(crate::manifest_dir())
        .join("tests/ast")
        .join(format!("{name}.json"));
    std::fs::read(&p).unwrap_or_else(|e| panic!("{}: {e}", p.display()))
}

fn map_name(name: &str) -> Result<Model, Vec<Diagnostic>> {
    let (ast, _) = read(&bytes(name)).unwrap();
    sc_equiv_rtl::map::map(&ast, name, None, &Rules::exact())
}

fn ok(name: &str) -> Model {
    let m = map_name(name).unwrap_or_else(|d| panic!("{name}: {d:?}"));
    verify(&m).unwrap_or_else(|d| panic!("{name}: {d:?}"));
    m
}

fn err(name: &str) -> Vec<Diagnostic> {
    map_name(name).expect_err(name)
}

fn top(m: &Model) -> &Module {
    &m.modules[m.top.index()]
}

fn port(m: &Module, name: &str, dir: Dir) -> SigId {
    m.ports
        .iter()
        .find(|p| p.dir == dir && p.name.pieces[0].prefix == name)
        .unwrap_or_else(|| panic!("no port {name}"))
        .sig
}

/// The constant that an `Op::Const` node of `m` drives the signal `s` with: `Reg::async_rst`
/// holds its value as a signal (a library flip-flop with both `clear` and `preset` computes
/// it from the two controls), and every value this crate's mapper builds
/// is a plain constant wrapped in one such node.
fn const_of(m: &Module, s: SigId) -> Bits4 {
    m.nodes
        .iter()
        .find(|n| n.out == s)
        .and_then(|n| match &n.op {
            Op::Const(b) => Some(b.clone()),
            _ => None,
        })
        .unwrap_or_else(|| panic!("sig {s:?} is not driven by a constant"))
}

fn bits(s: &str) -> Vec<Bit4> {
    s.chars()
        .rev()
        .map(|c| match c {
            '0' => Bit4::Zero,
            '1' => Bit4::One,
            _ => Bit4::X,
        })
        .collect()
}

/// The registers of the variable `name`, found by the output port it drives: the register whose
/// output feeds nothing else is not searched; the tests pick registers by position instead.
fn word(width: usize, v: u64) -> String {
    (0..width)
        .rev()
        .map(|i| if v >> i & 1 == 1 { '1' } else { '0' })
        .collect()
}

/// Runs the model for the steps given as `(input, value)` lists (a missing input is all 0) and
/// returns the outputs of each step (values before the edge of the step).
fn run(m: &Model, clock: &str, steps: &[&[(&str, &str)]]) -> Vec<BTreeMap<String, String>> {
    run_with(m, clock, steps, &Rules::exact())
}

/// As [`run`], with the given rules for the blasters.
pub(crate) fn run_with(
    m: &Model,
    clock: &str,
    steps: &[&[(&str, &str)]],
    rules: &Rules,
) -> Vec<BTreeMap<String, String>> {
    let spec = ClockSpec::One {
        port: clock.to_owned(),
        edge: Edge::Pos,
    };
    let nets = clock_nets_with(m, &spec, rules).unwrap_or_else(|d| panic!("clock: {d:?}"));
    let mut b = AigBuilder::new();
    let blasted = one_clock(m, &nets, Encoding::Dual, rules, &mut b)
        .unwrap_or_else(|d| panic!("encode: {d:?}"));
    let module = top(m);
    let outs: Vec<(String, SigId)> = module
        .ports
        .iter()
        .filter(|p| p.dir == Dir::Out)
        .map(|p| (p.name.key(), p.sig))
        .collect();
    let aig = b.finish().unwrap();
    let ins: Vec<_> = module
        .ports
        .iter()
        .filter(|p| p.dir == Dir::In && p.name.key() != clock)
        .collect();
    let values: Vec<Vec<bool>> = steps
        .iter()
        .map(|st| {
            let mut v = Vec::new();
            for p in &ins {
                let name = p.name.key();
                let w = module.sigs[p.sig.index()].width as usize;
                let text = st
                    .iter()
                    .find(|(n, _)| *n == name)
                    .map_or("0".repeat(w), |(_, t)| (*t).to_owned());
                assert_eq!(text.len(), w, "{name}");
                v.extend(text.chars().rev().map(|c| c == '1'));
            }
            // The bits of a clock beside data are inputs that nothing reads.
            let names = aig.inputs().map(|i| i.0).skip(v.len());
            v.extend(names.filter(|n| n.starts_with("unread_")).map(|_| true));
            v
        })
        .collect();
    // A free latch (the free start of a register without a reset) starts at 1 in this trace, so
    // a bit that shows its start is told apart from a bit the design sets to 0.
    let init: Vec<bool> = aig
        .latches()
        .iter()
        .map(|l| !matches!(l.init, Init::Zero))
        .collect();
    let trace = Trace {
        init,
        steps: values,
    };
    trace.check_shape(&aig).unwrap();
    let ev = eval(&aig, &trace);
    (0..steps.len())
        .map(|t| {
            outs.iter()
                .map(|(n, s)| {
                    let text: String = blasted.sigs[s]
                        .iter()
                        .rev()
                        .map(|l| {
                            if ev.value(t, l.x) {
                                'x'
                            } else if ev.value(t, l.v) {
                                '1'
                            } else {
                                '0'
                            }
                        })
                        .collect();
                    (n.clone(), text)
                })
                .collect()
        })
        .collect()
}

fn col(got: &[BTreeMap<String, String>], out: &str) -> Vec<String> {
    got.iter().map(|s| s[out].clone()).collect()
}

#[test]
fn default_setter_resets_an_unpacked_array_of_packed_structs() {
    // IEEE 1800-2023 10.9.2: every member of every element takes the default 0.
    let m = ok("ff_default_struct");
    let got = run(
        &m,
        "clk",
        &[
            &[("rst_n", "0")],
            &[("rst_n", "1"), ("d", "1011010011")],
            &[("rst_n", "1"), ("d", "1011010011")],
            &[("rst_n", "1")],
        ],
    );
    assert_eq!(
        col(&got, "q"),
        ["0000000000", "0000000000", "0000000000", "1011010011"]
    );
}

#[test]
fn default_setter_reaches_the_members_of_a_nested_packed_struct() {
    let m = ok("ff_default_nested");
    let got = run(
        &m,
        "clk",
        &[
            &[("rst_n", "0")],
            &[("rst_n", "1"), ("d", "11111111111")],
            &[("rst_n", "1"), ("d", "11111111111")],
            &[("rst_n", "1")],
        ],
    );
    assert_eq!(
        col(&got, "q"),
        ["00000000000", "00000000000", "00000000000", "11111111111"]
    );
}

/// A default setter as the reset value of unpacked structs, one of them with members of its own
/// width (10.9.2).
#[test]
fn a_default_setter_resets_the_registers_of_an_unpacked_struct() {
    let m = ok("ff_default_unpacked");
    let step = |rst: &'static str, d: &'static str| [("rst_n", rst), ("d", d)];
    let steps = [
        step("1", "0"),
        step("0", "1"),
        step("1", "1"),
        step("1", "0"),
        step("1", "0"),
        step("1", "0"),
    ];
    let steps: Vec<&[(&str, &str)]> = steps.iter().map(|s| &s[..]).collect();
    let q: Vec<String> = run(&m, "clk", &steps)
        .iter()
        .map(|r| r["q"].clone())
        .collect();
    // The registers start at 1 in this trace, the reset clears both stages, and the 1 of step 2
    // passes them.
    assert_eq!(q, ["1", "0", "0", "0", "1", "0"]);
}

fn msgs(d: &[Diagnostic]) -> String {
    d.iter()
        .map(|d| format!("{}: {}", d.code().as_str(), d.message))
        .collect::<Vec<_>>()
        .join("; ")
}

// ---- nonblocking and blocking ----

#[test]
fn nonblocking_swap() {
    let m = ok("ff_swap");
    assert_eq!(top(&m).regs.len(), 2);
    let got = run(
        &m,
        "clk",
        &[
            &[("ld", "1"), ("a_in", "0011"), ("b_in", "0101")],
            &[("ld", "0")],
            &[("ld", "0")],
            &[("ld", "0")],
        ],
    );
    // Without a reset the registers start at a free value; after the load they swap on every edge.
    assert_eq!(col(&got, "a"), ["1111", "0011", "0101", "0011"]);
    assert_eq!(col(&got, "b"), ["1111", "0101", "0011", "0101"]);
}

#[test]
fn blocking_assignments_run_in_order() {
    let m = ok("ff_blocking");
    let got = run(
        &m,
        "clk",
        &[&[("d", "0011")], &[("d", "0111")], &[("d", "0000")]],
    );
    assert_eq!(col(&got, "s"), ["1111", "0101", "1001"]);
    assert_eq!(col(&got, "p"), ["1111", "0011", "0111"]);
}

#[test]
fn blocking_temporary_index_of_a_nonblocking_write() {
    let m = ok("ff_mixed_index");
    let got = run(
        &m,
        "clk",
        &[&[("ptr", "00"), ("d", "1010")], &[("ptr", "00")]],
    );
    // `idx = ptr + 1` is read at its new value by the index of `mem[idx*4+:4] <= d`.
    assert_eq!(col(&got, "mem")[1], "1111111110101111");
}

#[test]
fn blocking_and_nonblocking_write_to_one_variable_is_eqv0156() {
    for name in ["ff_mixed_conflict", "ff_mixed_conflict_if"] {
        let d = err(name);
        assert_eq!(d[0].code(), EQV0156, "{name}: {}", msgs(&d));
        assert!(d[0].message.contains("`q`"), "{}", msgs(&d));
        // One position: the one the mapping appends, not a second one in the text.
        assert!(
            d[0].message.matches(".sv:").count() == 1 && !d[0].message.contains("line "),
            "{}",
            d[0].message
        );
    }
}

/// A static local is initialised once, not on each pass (6.21).
#[test]
fn a_static_local_with_an_initial_value_before_the_reset_if_is_refused() {
    crate::map_stream::refused("ff_init_local", &EQV0101, "a static block-local variable");
}

/// Automatic locals in front of the reset `if` start each pass of the block (6.21), and are no
/// registers.
#[test]
fn automatic_locals_before_the_reset_if_match_the_simulator() {
    let rows = crate::map_stream::table("ff_async_local", &Rules::exact());
    assert_eq!(rows, Ok(24));
    let m = ok("ff_async_local");
    let mut names: Vec<String> = top(&m).regs.iter().map(|r| r.name.to_string()).collect();
    names.sort();
    assert_eq!(names, ["h[3:0]", "p[3:0]", "q[3:0]"]);
    let d = err("ff_async_local_sig");
    assert_eq!(*d[0].code(), EQV0126, "{}", msgs(&d));
}

#[test]
fn an_automatic_local_with_an_initial_value_in_a_clocked_block() {
    // The initial value is a blocking assignment at block entry (6.21); the nonblocking write
    // reads it at its current value.
    let m = ok("ff_auto_init");
    let got = run(
        &m,
        "clk",
        &[&[("d", "0011")], &[("d", "1111")], &[("d", "0000")]],
    );
    assert_eq!(got[1]["q"], "0100");
    assert_eq!(got[2]["q"], "0000");
}

#[test]
fn an_automatic_initial_value_that_reads_its_variable_in_a_clocked_block_is_x() {
    // The variable is fresh on each entry (6.21): no accumulator through a register.
    let m = ok("ff_auto_self");
    assert_eq!(top(&m).regs.len(), 1);
    let got = run(&m, "clk", &[&[("d", "0011")], &[("d", "0001")]]);
    assert_eq!(got[1]["q"], "xxxx");
}

/// A register that its clocked block reads and writes with blocking assignments (10.4.1).
#[test]
fn registers_written_with_blocking_assignments_match_the_simulator() {
    let rows = crate::map_stream::table("ff_blocking_state", &Rules::exact());
    assert_eq!(rows, Ok(48));
}

#[test]
fn reset_values_written_as_constant_expressions() {
    let m = ok("ff_rst_fold");
    let t = top(&m);
    assert!(t.regs.iter().all(|r| r.async_rst.is_some()));
    let got = run(&m, "clk", &[&[("rst_n", "0"), ("d", "11111111")]]);
    let g = &got[0];
    assert_eq!(g["n_q"], "1010");
    assert_eq!(g["w_q"], "00000101");
    assert_eq!(g["a_q"], "0111");
    assert_eq!(g["z_q"], "00000000");
}

#[test]
fn blocking_temporary_with_nonblocking_registers() {
    let m = ok("ff_mixed");
    let got = run(
        &m,
        "clk",
        &[&[("d", "0011")], &[("d", "0111")], &[("d", "0000")]],
    );
    // `q` takes the temporary `d + 1`; `r` reads `q` as it was before the block.
    assert_eq!(col(&got, "q"), ["1111", "0100", "1000"]);
    assert_eq!(col(&got, "r"), ["1111", "1111", "0100"]);
}

// ---- asynchronous reset ----

#[test]
fn async_reset_pattern_is_async_rst() {
    let m = ok("ff_async");
    let t = top(&m);
    assert_eq!(t.regs.len(), 1);
    let r = &t.regs[0];
    assert_eq!(r.edge, Edge::Pos);
    assert_eq!(r.clk, port(t, "clk_i", Dir::In));
    let (sig, level, value) = r.async_rst.expect("async reset");
    assert_eq!(sig, port(t, "rst_ni", Dir::In));
    assert_eq!(level, Level::Low);
    assert_eq!(const_of(t, value), Bits4::new(bits("0101")));
    assert!(r.en.is_none() && r.sync_rst.is_none());
    // The reset shows in its own step (9.2.2.4); before the first reset the register is x.
    let got = run(
        &m,
        "clk_i",
        &[
            &[("rst_ni", "1"), ("en_i", "1"), ("d_i", "1001")],
            &[("rst_ni", "0"), ("en_i", "1"), ("d_i", "1001")],
            &[("rst_ni", "1"), ("en_i", "1"), ("d_i", "1001")],
            &[("rst_ni", "1"), ("en_i", "1"), ("d_i", "0010")],
            &[("rst_ni", "1"), ("en_i", "0"), ("d_i", "1111")],
            &[("rst_ni", "1"), ("en_i", "0"), ("d_i", "1111")],
        ],
    );
    assert_eq!(
        col(&got, "q_o"),
        ["1111", "0101", "0101", "1001", "0010", "0010"]
    );
}

#[test]
fn async_reset_forms() {
    let m = ok("ff_async_forms");
    let t = top(&m);
    assert_eq!(t.regs.len(), 3);
    let want = [
        (Edge::Neg, "rst_n", Level::Low, "0011"),
        (Edge::Pos, "rst", Level::High, "0100"),
        (Edge::Pos, "rst_n", Level::Low, "0010"),
    ];
    for (r, (edge, rst, level, v)) in t.regs.iter().zip(want) {
        assert_eq!(r.edge, edge);
        let (s, l, value) = r.async_rst.expect("async reset");
        assert_eq!((s, l), (port(t, rst, Dir::In), level));
        assert_eq!(const_of(t, value), Bits4::new(bits(v)));
    }
}

#[test]
fn reset_branch_equal_arms_is_constant() {
    let m = ok("ff_async_high");
    let t = top(&m);
    assert_eq!(t.regs.len(), 2);
    let vals: Vec<_> = t
        .regs
        .iter()
        .map(|r| {
            let (s, l, v) = r.async_rst.expect("async reset");
            assert_eq!((s, l), (port(t, "rst", Dir::In), Level::High));
            const_of(t, v)
        })
        .collect();
    assert_eq!(vals, [Bits4::new(bits("1001")), Bits4::new(bits("0110"))]);
    let got = run(
        &m,
        "clk",
        &[
            &[("rst", "1"), ("sel", "11"), ("mode", "1")],
            &[("rst", "0"), ("d", "0001")],
            &[],
        ],
    );
    assert_eq!(col(&got, "a_q"), ["1001", "1001", "0001"]);
    assert_eq!(col(&got, "b_q"), ["0110", "0110", "0001"]);
}

#[test]
fn reset_branch_unique_no_match_is_dont_care() {
    let m = ok("ff_rst_unique");
    let t = top(&m);
    let vals: Vec<_> = t
        .regs
        .iter()
        .map(|r| const_of(t, r.async_rst.expect("async reset").2))
        .collect();
    assert_eq!(vals, [Bits4::new(bits("0101")), Bits4::new(bits("0111"))]);
}

#[test]
fn reset_branch_unassigned_bit_holds() {
    let m = ok("ff_rst_hold");
    let t = top(&m);
    // w_q: bits 3:0 reset to 6, bits 7:4 hold; k_q: the last assignment wins.
    let resets: Vec<_> = t.regs.iter().filter_map(|r| r.async_rst).collect();
    assert_eq!(resets.len(), 2);
    assert_eq!(const_of(t, resets[0].2), Bits4::new(bits("0110")));
    assert_eq!(const_of(t, resets[1].2), Bits4::new(bits("0010")));
    let held: Vec<_> = t.regs.iter().filter(|r| r.async_rst.is_none()).collect();
    assert_eq!(held.len(), 1);
    // The held bits are enabled while the reset is inactive: the enable is the active-low reset.
    assert_eq!(held[0].en, Some(port(t, "rst_n", Dir::In)));
    let got = run(
        &m,
        "clk",
        &[
            &[("rst_n", "1"), ("d", "10101011")],
            &[("rst_n", "1"), ("d", "11110001")],
            &[("rst_n", "0"), ("d", "00000000")],
            &[("rst_n", "0"), ("d", "00000000")],
        ],
    );
    assert_eq!(
        col(&got, "w_q"),
        ["11111111", "10101011", "11110110", "11110110"]
    );
    assert_eq!(col(&got, "k_q"), ["1111", "1011", "0010", "0010"]);
}

#[test]
fn reset_branch_partial_paths_is_eqv0126() {
    let d = err("ff_rst_partial");
    assert_eq!(d[0].code(), EQV0126, "{}", msgs(&d));
    assert!(
        d[0].message.contains("bit 0 of `q`") && d[0].message.contains("some paths only"),
        "{}",
        msgs(&d)
    );
}

#[test]
fn async_reset_non_constant_value_is_eqv0126() {
    let d = err("ff_rst_nonconst");
    assert_eq!(d[0].code(), EQV0126, "{}", msgs(&d));
    assert!(d[0].message.contains("`q`") && d[0].message.contains("not a constant"));
    // The register, what the value follows, and the line of the block.
    assert!(
        d[0].message
            .contains("(it follows `r` of module `ff_rst_nonconst`)")
            && d[0].message.ends_with("ff_rst_nonconst.sv:9:3"),
        "{}",
        msgs(&d)
    );
}

/// A reset value that an input port brings is a constant when every instance connects one. Each instance has
/// its own.
#[test]
fn a_reset_value_from_a_tied_input_port_is_a_constant() {
    let rows = crate::map_stream::table("ff_rst_port", &Rules::exact());
    assert_eq!(rows, Ok(24));
}

fn map_with_mutation(name: &str, mutation: Mutation) -> Result<Model, Vec<Diagnostic>> {
    let (ast, _) = read(&bytes(name)).unwrap();
    sc_equiv_rtl::map::map(&ast, name, None, &Rules::mutated(mutation))
}

/// One instance ties the port and another one does not. A simulator loads the value at the edges only, a
/// flip-flop with an asynchronous load follows it as long as the reset is active.
#[test]
fn a_reset_value_from_an_input_port_that_varies_is_eqv0126() {
    let d = err("ff_rst_port_varies");
    assert_eq!(d.len(), 1, "{}", msgs(&d));
    assert_eq!(d[0].code(), EQV0126, "{}", msgs(&d));
    assert!(
        d[0].message.starts_with(
            "the reset branch assigns bit 2 of `q` a value that is not a constant (it follows \
             `start` of module `ff_rst_port_varies`) at "
        ) && d[0].message.ends_with("ff_rst_port_varies.sv:9:3"),
        "{}",
        msgs(&d)
    );
}

#[test]
fn mutation_reset_follows_input_is_caught() {
    for name in ["ff_rst_port_varies", "ff_rst_nonconst"] {
        assert!(map_with_mutation(name, Mutation::ResetFollowsInput).is_ok());
    }
}

#[test]
fn mutation_reset_reads_one_instance_is_caught() {
    assert!(map_with_mutation("ff_rst_port_varies", Mutation::ResetReadsOneInstance).is_ok());
    assert!(map_with_mutation("ff_rst_nonconst", Mutation::ResetReadsOneInstance).is_err());
}

/// A reset branch reads what it loads: a variable that only it reads is no unread variable. Dropped it would be a
/// reset value of x, which every reset value of the netlist agrees with.
#[test]
fn a_variable_that_only_a_reset_branch_reads_is_read() {
    let d = err("ff_rst_init");
    assert_eq!(d[0].code(), EQV0191, "{}", msgs(&d));
    let d = err("ff_rst_latch");
    assert_eq!(d[0].code(), EQV0122, "{}", msgs(&d));
}

/// A variable that a constant drives has one value (10.3.2), so it is a constant reset value.
#[test]
fn a_reset_value_that_a_constant_drives_is_a_constant() {
    let rows = crate::map_stream::table("ff_rst_driven", &Rules::exact());
    assert_eq!(rows, Ok(24));
    let m = ok("ff_rst_driven");
    let t = top(&m);
    let mut got: Vec<Bits4> = t
        .regs
        .iter()
        .map(|r| const_of(t, r.async_rst.expect("async reset").2))
        .collect();
    got.sort_by_key(|b| b.to_string());
    assert_eq!(got, ["0110", "1111"].map(|v| Bits4::new(bits(v))));
}

#[test]
fn mutation_reset_reads_undriven_is_caught() {
    let rules = Rules::mutated(Mutation::ResetReadsUndriven);
    let e = crate::map_stream::table("ff_rst_driven", &rules).unwrap_err();
    assert!(e.contains(" is 0000, not "), "{e}");
}

#[test]
fn reset_branch_different_arms_is_eqv0126() {
    let d = err("ff_rst_diff");
    assert_eq!(d[0].code(), EQV0126, "{}", msgs(&d));
    assert!(d[0].message.contains("not a constant"), "{}", msgs(&d));
}

#[test]
fn reset_branch_with_loop() {
    let m = ok("ff_rst_loop");
    let t = top(&m);
    let (_, _, v) = t.regs[0].async_rst.expect("async reset");
    assert_eq!(t.sigs[v.index()].width, 8);
    let got = run(
        &m,
        "clk",
        &[
            &[("rst_n", "0")],
            &[("rst_n", "1"), ("d", "0001")],
            &[("rst_n", "1")],
        ],
    );
    assert_eq!(col(&got, "q"), ["01000011", "01000011", "00100001"]);
}

#[test]
fn two_edges_besides_reset_is_eqv0121() {
    let d = err("ff_two_edges");
    assert_eq!(d[0].code(), EQV0121, "{}", msgs(&d));
    assert!(
        d[0].message.contains("more than a clock edge"),
        "{}",
        msgs(&d)
    );
    // The line is 8 and the column that of `always_ff`.
    assert!(
        d[0].message.ends_with("ff_two_edges.sv:8:3"),
        "{}",
        msgs(&d)
    );
}

#[test]
fn an_edge_mixed_with_a_level_event_is_eqv0121() {
    let d = err("ff_mixed_level");
    assert_eq!(d[0].code(), EQV0121, "{}", msgs(&d));
    assert!(
        d[0].message.ends_with("ff_mixed_level.sv:8:3"),
        "{}",
        msgs(&d)
    );
}

#[test]
fn reset_edge_and_level_must_agree() {
    let d = err("ff_rst_polarity");
    assert_eq!(d[0].code(), EQV0154, "{}", msgs(&d));
    assert!(d[0].message.contains("do not agree"), "{}", msgs(&d));
}

/// The width of the literal does not matter; the values are those of the simulators.
#[test]
fn a_reset_compared_with_a_wide_literal_is_an_async_reset() {
    let m = ok("ff_async_cmp");
    let t = top(&m);
    let got: Vec<(SigId, Level)> = t
        .regs
        .iter()
        .map(|r| r.async_rst.map(|(s, l, _)| (s, l)).expect("async reset"))
        .collect();
    let low = (port(t, "rst_n", Dir::In), Level::Low);
    let high = (port(t, "rst", Dir::In), Level::High);
    assert_eq!(got, [low, low, low, high, high]);
    let rows = crate::map_stream::table("ff_async_cmp", &Rules::exact());
    assert_eq!(rows, Ok(24));
}

#[test]
fn a_compare_that_is_no_reset_test_is_eqv0154() {
    for name in ["ff_async_cmp_two", "ff_async_cmp_sext", "ff_async_cmp_not"] {
        crate::map_stream::refused(name, &EQV0154, "does not test a signal of the event list");
    }
}

/// An edge of a constant member or bit is an edge of that bit (9.4.2); the values are those of the
/// simulator.
#[test]
fn a_reset_that_is_a_member_or_a_bit_is_that_bit() {
    let rows = crate::map_stream::table("ff_async_member", &Rules::exact());
    assert_eq!(rows, Ok(24));
    let m = ok("ff_async_member");
    let got: Vec<(Level, Bits4)> = top(&m)
        .regs
        .iter()
        .map(|r| {
            r.async_rst
                .map(|(_, l, v)| (l, const_of(top(&m), v)))
                .expect("async reset")
        })
        .collect();
    let want = [
        (Level::Low, "0001"),
        (Level::High, "0010"),
        (Level::Low, "0011"),
        (Level::High, "0100"),
        (Level::Low, "0101"),
    ];
    assert_eq!(got, want.map(|(l, v)| (l, Bits4::new(bits(v)))));
}

/// The clock of the register is the slice of that bit. Whether such a clock is a clock of the run is
/// a question of the model.
#[test]
fn a_clock_that_is_a_member_or_a_bit_is_that_bit() {
    let m = ok("ff_clock_member");
    let t = top(&m);
    let bit_of = |s: SigId| {
        let n = t.nodes.iter().find(|n| n.out == s).expect("a slice");
        match n.op {
            Op::Slice { lo, width: 1 } => (n.args[0], lo),
            _ => panic!("{n:?}"),
        }
    };
    let (ctl, clks) = (port(t, "ctl", Dir::In), port(t, "clks", Dir::In));
    let [a, b] = t.regs.as_slice() else {
        panic!("{:?}", t.regs)
    };
    assert_eq!((bit_of(a.clk), a.edge), ((ctl, 1), Edge::Pos));
    let (rst, level, value) = a.async_rst.expect("async reset");
    assert_eq!((bit_of(rst), level), ((ctl, 0), Level::Low));
    assert_eq!(const_of(t, value), Bits4::new(bits("1")));
    assert_eq!((bit_of(b.clk), b.edge), ((clks, 1), Edge::Neg));
    assert!(b.async_rst.is_none());
}

/// The `if` has to test the bit of the event list: not another member, not the whole vector, and
/// not a bit that a run-time index chooses.
#[test]
fn a_test_of_other_bits_than_those_of_the_edge_is_eqv0154() {
    for name in [
        "ff_async_member_two",
        "ff_async_member_dyn",
        "ff_async_member_wide",
    ] {
        crate::map_stream::refused(name, &EQV0154, "does not test a signal of the event list");
    }
}

/// The seeded fault compares the variables only and takes the edge of the other member.
#[test]
fn mutation_edge_ignores_member_is_caught() {
    let rules = Rules::mutated(Mutation::EdgeIgnoresMember);
    assert!(crate::map_stream::map_with("ff_async_member_two", &rules).is_ok());
}

// ---- synchronous reset ----

#[test]
fn sync_reset_pattern() {
    let m = ok("ff_sync_rst");
    let t = top(&m);
    assert!(t.regs.iter().all(|r| r.async_rst.is_none()));
    let got = run(
        &m,
        "clk",
        &[
            &[("rst", "1"), ("mode", "1"), ("d", "1111")],
            &[("rst", "0"), ("d", "1010")],
            &[("rst", "1"), ("mode", "0"), ("d", "0001")],
            &[("rst", "0"), ("d", "0001")],
        ],
    );
    // The reset loads at the next step; `r` is assigned in the reset branch only when `mode`.
    assert_eq!(col(&got, "q"), ["1111", "0111", "1010", "0111"]);
    assert_eq!(col(&got, "r"), ["1111", "0010", "1010", "1010"]);
}

// ---- latches and the clock gate ----

#[test]
fn prim_clock_gating_latch_is_accepted() {
    for name in ["ff_gate", "ff_gate_star", "ff_gate_level"] {
        let m = ok(name);
        let t = top(&m);
        assert_eq!(t.latches.len(), 1, "{name}");
        assert_eq!(t.latches[0].en_level, Level::Low);
        assert_eq!(t.latches[0].en, port(t, "clk_i", Dir::In));
        assert_eq!(t.regs.len(), 1);
    }
    let m = ok("ff_gate");
    let got = run(
        &m,
        "clk_i",
        &[
            &[("en_i", "1"), ("d", "0101")],
            &[("en_i", "0"), ("d", "1001")],
            &[("en_i", "0"), ("test_en_i", "1"), ("d", "0011")],
            &[("en_i", "0"), ("d", "1111")],
        ],
    );
    // The enable of a step gates the edge of that step: step 1 and 3 are closed.
    assert_eq!(col(&got, "q"), ["1111", "0101", "0101", "0011"]);
}

/// Clocks in an array, in a vector beside data and behind inverters, against the values of a simulator.
#[test]
fn a_vector_of_clocks_matches_the_simulator() {
    assert_eq!(
        crate::map_stream::table("ff_clock_vector", &Rules::exact()),
        Ok(48)
    );
}

#[test]
fn equal_spellings_of_clock_low_are_accepted() {
    let forms = [
        "eq_b0",
        "b0_eq",
        "eq_0",
        "ne_b1",
        "not_eq_b1",
        "ceq",
        "cne",
        "not_ceq",
        "not_ne_b0",
        "ne_w1",
        "star_eq",
        // `clk && en_latch` is `clk & en_latch` for single bits (11.4.7).
        "logical",
    ];
    let steps: &[&[(&str, &str)]] = &[
        &[("en_i", "1"), ("d", "0101")],
        &[("en_i", "0"), ("d", "1001")],
        &[("en_i", "1"), ("d", "0011")],
        &[("en_i", "0"), ("d", "1111")],
    ];
    let reference = col(&run(&ok("ff_gate"), "clk_i", steps), "q");
    for f in forms {
        let name = format!("ff_gate_{f}");
        let m = ok(&name);
        let t = top(&m);
        assert_eq!(t.latches.len(), 1, "{name}");
        assert_eq!(t.latches[0].en_level, Level::Low, "{name}");
        assert_eq!(t.latches[0].en, port(t, "clk_i", Dir::In), "{name}");
        assert_eq!(col(&run(&m, "clk_i", steps), "q"), reference, "{name}");
    }
}

#[test]
fn clock_compare_other_than_exactly_zero_is_eqv0155() {
    const NOT_ZERO: &str = "true exactly when `c` is 0";
    for (f, why) in [
        ("bad_high", "enable is high"),
        ("bad_ne0", "enable is high"),
        ("bad_x", NOT_ZERO),
        ("bad_x2", NOT_ZERO),
        ("bad_two", NOT_ZERO),
        ("bad_var", NOT_ZERO),
        ("bad_notvar", NOT_ZERO),
        ("bad_notx", NOT_ZERO),
        // A sign extension or a cast changes the value of `c` as a 1, or its x.
        ("bad_signed", NOT_ZERO),
        ("bad_sext", NOT_ZERO),
        ("bad_cast", NOT_ZERO),
        ("bad_wide", "wider than one bit"),
    ] {
        let name = format!("ff_gate_{f}");
        let d = err(&name);
        assert_eq!(d[0].code(), EQV0155, "{name}: {}", msgs(&d));
        assert!(
            d[0].message.contains("clock gate form"),
            "{name}: {}",
            msgs(&d)
        );
        assert!(d[0].message.contains(why), "{name}: {}", msgs(&d));
    }
}

#[test]
fn other_latch_is_eqv0154() {
    let d = err("ff_latch_other");
    assert_eq!(d[0].code(), EQV0155, "{}", msgs(&d));
    assert!(d[0].message.contains("clock gate form"), "{}", msgs(&d));
    assert!(d[0].message.contains("enable is high"), "{}", msgs(&d));
    let d = err("ff_latch_partial");
    assert_eq!(d[0].code(), EQV0155, "{}", msgs(&d));
    assert!(d[0].message.contains("some paths only"), "{}", msgs(&d));
}

// ---- negative control ----

#[test]
fn reset_value_bit_flipped_differs() {
    let m = ok("ff_async");
    let mut bad = m.clone();
    let top_id = bad.top.index();
    let v = bad.modules[top_id].regs[0].async_rst.unwrap().2;
    let node = bad.modules[top_id]
        .nodes
        .iter_mut()
        .find(|n| n.out == v)
        .expect("the reset value is driven by a node");
    let Op::Const(bits) = &mut node.op else {
        panic!("the reset value is not a constant");
    };
    let mut b = bits.bits().to_vec();
    b[1] = Bit4::One;
    *bits = Bits4::new(b);
    let steps: &[&[(&str, &str)]] = &[&[("rst_ni", "0")], &[("rst_ni", "0")]];
    let good = col(&run(&m, "clk_i", steps), "q_o");
    let flipped = col(&run(&bad, "clk_i", steps), "q_o");
    assert_eq!(good[1], "0101");
    assert_eq!(flipped[1], word(4, 7));
    assert_ne!(good, flipped);
}

#[test]
fn supported_rows_are_the_event_kinds() {
    let names: Vec<_> = SUPPORTED.iter().map(|c| c.name).collect();
    assert_eq!(names, ["SignalEvent", "EventList", "PosEdge", "NegEdge"]);
}

/// The loop runs to the old value of `n` (10.4.2), not to the 2 the block assigns before it, and a
/// write past the end of `q` writes nothing (11.5.1).
#[test]
fn loop_bound_read_of_a_nonblocking_variable_is_its_value_before_the_block() {
    let m = ok("ff_loop_nb_bound");
    let got = run_with(
        &m,
        "clk",
        &[
            &[("d", "1111")],
            &[("d", "1010")],
            &[("d", "0101")],
            &[("d", "0101")],
        ],
        &Rules::exact(),
    );
    let q: Vec<&str> = got.iter().map(|r| r["q"].as_str()).collect();
    // `n` starts at 15 in this trace, so the first edge writes every bit.
    assert_eq!(q, ["1111", "1111", "1110", "1101"]);
}

/// A register that holds a part of a variable is named bit by bit after the declared bits it
/// holds, so the register pairs of the netlist run reach it: an element of a packed array
/// written in a generate block, and the low half of a vector.
#[test]
fn a_register_of_part_of_a_variable_is_named_by_its_bits() {
    let m = ok("ff_elem_names");
    let t = top(&m);
    let mut names: Vec<String> = t.regs.iter().map(|r| r.name.to_string()).collect();
    names.sort();
    assert_eq!(names, ["h[1:0]", "q[0][3:0]", "q[1][3:0]",]);
    for r in &t.regs {
        assert_eq!(r.name.width(), Some(u64::from(t.sigs[r.q.index()].width)));
    }
}

// ---- two blocks on one variable ----

/// The next value of a bit that two blocks can write: `None` for a block that does not write it.
fn either(old: char, a: Option<char>, b: Option<char>) -> char {
    match (a, b) {
        (None, None) => old,
        (Some(v), None) | (None, Some(v)) => v,
        (Some(a), Some(b)) if a == b => a,
        _ => 'x',
    }
}

/// Runs `ff_two_writers` on random writes and compares it with the rule of either order. `Err` is
/// the first difference; `Ok` counts the bits that were x and those that both blocks wrote alike.
fn two_writers(rules: &Rules) -> Result<(usize, usize), String> {
    const STEPS: usize = 400;
    let m = map_name_with("ff_two_writers", rules).unwrap_or_else(|d| panic!("{}", msgs(&d)));
    verify(&m).unwrap_or_else(|d| panic!("{d:?}"));
    let mut state = 0x9e37_79b9_7f4a_7c15_u64;
    let mut below = |n: u64| {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        (state >> 33) % n
    };
    // The first writes give each bit a value: block `a` writes the memory, `b` the high bits.
    let mut inputs: Vec<[u64; 6]> = (0..4).map(|k| [1, 1, k, k, 0, 0]).collect();
    for _ in inputs.len()..STEPS {
        inputs.push([below(2), below(2), below(4), below(4), below(4), below(4)]);
    }
    let names = ["we_a", "we_b", "at_a", "at_b", "d_a", "d_b"];
    let width = [1, 1, 2, 2, 2, 2];
    let text: Vec<Vec<String>> = (inputs.iter())
        .map(|s| (0..6).map(|k| word(width[k], s[k])).collect())
        .collect();
    let steps: Vec<Vec<(&str, &str)>> = (text.iter())
        .map(|s| names.iter().zip(s).map(|(n, v)| (*n, &**v)).collect())
        .collect();
    let steps: Vec<&[(&str, &str)]> = steps.iter().map(|s| &s[..]).collect();
    let got = run_with(&m, "clk", &steps, rules);
    let at = |v: u64, b: u64| if v >> b & 1 == 1 { '1' } else { '0' };
    // Bit 0 first.
    let (mut mem, mut vec) = (['?'; 8], ['?'; 6]);
    let (mut unknown, mut equal) = (0, 0);
    for (t, [we_a, we_b, at_a, at_b, d_a, d_b]) in inputs.iter().copied().enumerate() {
        let row = &got[t];
        let text = |bits: &[char]| bits.iter().rev().collect::<String>();
        if t >= 4 && (row["m"] != text(&mem) || row["v"] != text(&vec)) {
            let want = (text(&mem), text(&vec));
            return Err(format!("step {t}: {row:?}, want {want:?}"));
        }
        unknown += row["m"].matches('x').count() + row["v"].matches('x').count();
        for b in 0..8u64 {
            let a = (we_a == 1 && at_a == b / 2).then(|| at(d_a, b % 2));
            let other = (we_b == 1 && at_b == b / 2).then(|| at(d_b, b % 2));
            equal += usize::from(a.is_some() && a == other);
            mem[b as usize] = either(mem[b as usize], a, other);
        }
        for b in 0..6u64 {
            let a = (we_a == 1 && b < 4).then(|| at(d_a, b % 2));
            let other = (we_b == 1 && b >= 2).then(|| at(d_b, b % 2));
            vec[b as usize] = either(vec[b as usize], a, other);
        }
    }
    Ok((unknown, equal))
}

fn map_name_with(name: &str, rules: &Rules) -> Result<Model, Vec<Diagnostic>> {
    let (ast, _) = read(&bytes(name)).unwrap();
    sc_equiv_rtl::map::map(&ast, name, None, rules)
}

/// IEEE 1800-2023 does not say which of two updates of one time slot from two blocks comes last
/// (4.7, 10.4.2 example 5): a bit that both write is defined only where the values agree. A bit that
/// one block writes in the step has its value, also of a variable that both can write, and
/// the later of two assignments of one block wins (4.6).
#[test]
fn a_bit_that_two_blocks_write_has_the_value_of_either_order() {
    let (unknown, equal) = two_writers(&Rules::exact()).unwrap();
    assert!(unknown > 100 && equal > 10, "{unknown} {equal}");
    let (ast, _) = read(&bytes("ff_two_writers")).unwrap();
    let (m, notes) = sc_equiv_rtl::map::map_noted(
        &ast,
        "ff_two_writers",
        None,
        &Rules::exact(),
        &sc_equiv_rtl::map::MapOptions::default(),
    )
    .unwrap_or_else(|d| panic!("{}", msgs(&d)));
    let mut names: Vec<String> = top(&m).regs.iter().map(|r| r.name.to_string()).collect();
    names.sort();
    assert_eq!(
        names,
        [
            "last[1:0]",
            "mem[0][1:0]",
            "mem[1][1:0]",
            "mem[2][1:0]",
            "mem[3][1:0]",
            "own[1:0]",
            "own[3:2]",
            "vec[5:0]",
        ]
    );
    // `own` has no bit of both blocks, so the order says nothing about it.
    let notes: Vec<&str> = (notes.iter())
        .filter(|d| d.code().as_str() == "EQV0199")
        .map(|d| d.message.as_str())
        .collect();
    assert_eq!(notes.len(), 2, "{notes:?}");
    assert!(notes.iter().any(|n| n.contains("write bits 7..0 of `mem`")));
    assert!(notes.iter().any(|n| n.contains("write bits 3..2 of `vec`")));
}

#[test]
fn mutation_last_block_wins_is_caught() {
    let e = two_writers(&Rules::mutated(Mutation::LastBlockWins)).unwrap_err();
    assert!(e.contains("want"), "{e}");
}

/// The order of the two updates is open only when they belong to one clock edge. Anything else stays a
/// second driver.
#[test]
fn two_blocks_on_other_events_are_refused() {
    let edge = "two `always` blocks write it, and not on the same edge of the same clock";
    for (name, why) in [
        ("ff_two_writers_edges", edge),
        ("ff_two_writers_clocks", edge),
        ("ff_two_writers_blocking", ""),
        ("ff_two_writers_reset", ""),
        (
            "ff_three_writers",
            "more than two `always` blocks write bits of it together",
        ),
    ] {
        let d = err(name);
        assert_eq!(d.len(), 1, "{name}: {}", msgs(&d));
        assert_eq!(d[0].code(), EQV0112, "{name}: {}", msgs(&d));
        let want = format!("module `{name}`: bits 0..0 of `q` has more than one driver");
        assert!(d[0].message.starts_with(&want), "{}", d[0].message);
        assert!(d[0].message.contains(why), "{name}: {}", d[0].message);
    }
}
