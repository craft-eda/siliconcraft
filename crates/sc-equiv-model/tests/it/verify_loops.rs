//! The loop check of the verifier: word cycles through instances, bit cycles, library cell
//! dependencies, bounds and the work of the check.

#![allow(clippy::unwrap_used, reason = "test helpers")]

use sc_api::diag::Diagnostic;
use sc_equiv_model::codes::{EQV0303, EQV0321, EQV0341};
use sc_equiv_model::ir::net_inst_name;
use sc_equiv_model::ir::{
    Bit4, Bits4, CellTarget, ClockGate, Conn, DeclName, Dir, Edge, Inst, InstTarget, Latch, Level,
    Model, Module, ModuleId, Node, Op, Port, Reg, RegName, SelectForm, Sig, SigId,
};
use sc_equiv_model::verify::{Limits, verify, verify_with};

struct B(Module);

impl B {
    fn new(name: &str) -> B {
        B(Module {
            name: name.to_owned(),
            ports: vec![],
            sigs: vec![],
            nodes: vec![],
            regs: vec![],
            latches: vec![],
            clock_gates: vec![],
            insts: vec![],
        })
    }
    fn sig(&mut self, width: u32) -> SigId {
        self.0.sigs.push(Sig { width, name: None });
        SigId(u32::try_from(self.0.sigs.len() - 1).unwrap())
    }
    fn port(&mut self, name: &str, dir: Dir, sig: SigId) {
        self.0.ports.push(Port {
            name: DeclName::parse(name).unwrap(),
            dir,
            sig,
        });
    }
    fn input(&mut self, name: &str, width: u32) -> SigId {
        let s = self.sig(width);
        self.port(name, Dir::In, s);
        s
    }
    fn node(&mut self, op: Op, args: &[SigId], out: SigId) {
        self.0.nodes.push(Node {
            op,
            args: args.to_vec(),
            out,
        });
    }
    fn inst(&mut self, name: &str, target: InstTarget, conns: &[(&str, Dir, SigId)]) {
        self.0.insts.push(Inst {
            name: net_inst_name(name).unwrap(),
            target,
            conns: conns
                .iter()
                .map(|(p, d, s)| Conn {
                    port: (*p).to_owned(),
                    dir: *d,
                    sig: *s,
                })
                .collect(),
        });
    }
}

fn model(modules: Vec<Module>) -> Model {
    Model {
        modules,
        top: ModuleId(0),
        side_conditions: Vec::new(),
        wires: std::collections::BTreeMap::new(),
    }
}

/// A module with a 2-bit input `i` and a 2-bit output `o`. With `swap`, `o = {i[0], i[1]}`
/// (bit 1 reads bit 0 and bit 0 reads bit 1); without it, `o = {i[0], 0}` (bit 1 reads bit 0
/// and bit 0 reads nothing).
fn two_bit(name: &str, swap: bool) -> Module {
    let mut b = B::new(name);
    let i = b.input("i", 2);
    let hi = b.sig(1);
    b.node(Op::Slice { lo: 0, width: 1 }, &[i], hi);
    let lo = b.sig(1);
    if swap {
        b.node(Op::Slice { lo: 1, width: 1 }, &[i], lo);
    } else {
        b.node(Op::Const(Bits4::repeat(Bit4::Zero, 1)), &[], lo);
    }
    let o = b.sig(2);
    b.node(Op::Concat, &[hi, lo], o);
    b.port("o", Dir::Out, o);
    b.0
}

/// A module that wraps `callee` (a module with `i` and `o`) in one instance.
fn wrapper(name: &str, callee: u32) -> Module {
    let mut b = B::new(name);
    let i = b.input("i", 2);
    let o = b.sig(2);
    b.inst(
        "u",
        InstTarget::Module(ModuleId(callee)),
        &[("i", Dir::In, i), ("o", Dir::Out, o)],
    );
    b.port("o", Dir::Out, o);
    b.0
}

/// A top module whose only instance feeds its own output back to its input.
fn feedback(callee: u32) -> Module {
    let mut b = B::new("top");
    let fb = b.sig(2);
    b.inst(
        "u",
        InstTarget::Module(ModuleId(callee)),
        &[("i", Dir::In, fb), ("o", Dir::Out, fb)],
    );
    b.port("fb", Dir::Out, fb);
    b.0
}

fn err(m: &Model) -> Vec<Diagnostic> {
    verify(m).unwrap_err()
}

#[test]
fn a_word_cycle_through_an_instance_without_a_bit_cycle_is_accepted() {
    // fb[1] reads fb[0] and fb[0] reads nothing: the signal reads itself, no bit does.
    assert_eq!(
        verify(&model(vec![feedback(1), two_bit("up", false)])),
        Ok(())
    );
}

#[test]
fn a_bit_cycle_through_an_instance_is_eqv0303_and_names_the_bits() {
    let d = err(&model(vec![feedback(1), two_bit("rot", true)]));
    assert_eq!(d.len(), 1, "{d:#?}");
    assert_eq!(d[0].code(), &EQV0303);
    assert_eq!(
        d[0].message,
        "module `top`: combinational loop through bits sig 0[0], sig 0[1]"
    );
}

#[test]
fn a_cycle_without_instances_is_decided_at_bit_level() {
    // low = extract word, 0 : i1 and word = concat low, zero : i2 is a cycle of the word graph,
    // and of bits: the low bit of `word` is `low` (the last operand of a concatenation is its
    // low part).
    let mut b = B::new("top");
    let zero = b.sig(1);
    let low = b.sig(1);
    let word = b.sig(2);
    b.node(Op::Slice { lo: 0, width: 1 }, &[word], low);
    b.node(Op::Concat, &[zero, low], word);
    b.node(Op::Const(Bits4::repeat(Bit4::Zero, 1)), &[], zero);
    b.port("word", Dir::Out, word);
    let d = err(&model(vec![b.0]));
    assert_eq!(d.len(), 1, "{d:#?}");
    assert_eq!(d[0].code(), &EQV0303);
    assert_eq!(
        d[0].message,
        "module `top`: combinational loop through bits sig 1[0], sig 2[0]"
    );
    // The same cycle of words where the slice reads the other bit: `low` is the constant.
    let mut b = B::new("top");
    let zero = b.sig(1);
    let low = b.sig(1);
    let word = b.sig(2);
    b.node(Op::Slice { lo: 1, width: 1 }, &[word], low);
    b.node(Op::Concat, &[zero, low], word);
    b.node(Op::Const(Bits4::repeat(Bit4::Zero, 1)), &[], zero);
    b.port("word", Dir::Out, word);
    verify(&model(vec![b.0])).unwrap();
}

/// A struct whose field reads another field (`s.uf = u & s.nx; s.nx = n`) is a cycle of
/// words and not of bits: it verifies and blasts to the function of its inputs.
#[test]
#[allow(clippy::many_single_char_names, reason = "the signals of the struct")]
fn a_field_that_reads_another_field_blasts() {
    use sc_equiv_model::aig::{AigBuilder, Trace, eval};
    use sc_equiv_model::blast::Encoding;
    use sc_equiv_model::rules::Rules;
    use sc_equiv_model::seq::{ClockSpec, clock_nets_with, one_clock};
    let mut b = B::new("top");
    let u = b.input("u", 1);
    let n = b.input("n", 1);
    let s = b.sig(2);
    let nx = b.sig(1);
    let uf = b.sig(1);
    b.node(Op::Slice { lo: 0, width: 1 }, &[s], nx);
    b.node(Op::And, &[u, nx], uf);
    b.node(Op::Concat, &[uf, n], s);
    b.port("s", Dir::Out, s);
    let m = model(vec![b.0]);
    verify(&m).unwrap();
    let rules = Rules::exact();
    let nets = clock_nets_with(&m, &ClockSpec::None, &rules).unwrap();
    let mut ab = AigBuilder::new();
    let blasted = one_clock(&m, &nets, Encoding::Dual, &rules, &mut ab).unwrap();
    let bits = blasted.sigs[&s].clone();
    let aig = ab.finish().unwrap();
    for (uv, nv) in [(false, false), (false, true), (true, false), (true, true)] {
        let ev = eval(
            &aig,
            &Trace {
                init: vec![false; aig.latches().len()],
                steps: vec![vec![uv, nv]],
            },
        );
        let got: Vec<Option<bool>> = bits
            .iter()
            .map(|x| (!ev.value(0, x.x)).then(|| ev.value(0, x.v)))
            .collect();
        assert_eq!(got, [Some(nv), Some(uv && nv)], "u {uv} n {nv}");
    }
}

#[test]
fn the_bit_rules_of_the_ops_decide_a_cycle() {
    // The callee is the identity; the top inverts, shifts and slices in the loop.
    let id = {
        let mut b = B::new("id");
        let i = b.input("i", 2);
        b.port("o", Dir::Out, i);
        b.0
    };
    // fb = {fb_out[0], 0} through a concat of a slice: bit 1 <- out bit 0, bit 0 <- const.
    let acyclic = {
        let mut b = B::new("top");
        let o = b.sig(2);
        let s = b.sig(1);
        let z = b.sig(1);
        let fb = b.sig(2);
        b.inst(
            "u",
            InstTarget::Module(ModuleId(1)),
            &[("i", Dir::In, fb), ("o", Dir::Out, o)],
        );
        b.node(Op::Slice { lo: 0, width: 1 }, &[o], s);
        b.node(Op::Const(Bits4::repeat(Bit4::Zero, 1)), &[], z);
        b.node(Op::Concat, &[s, z], fb);
        b.port("fb", Dir::Out, fb);
        b.0
    };
    assert_eq!(verify(&model(vec![acyclic, id.clone()])), Ok(()));
    // A constant left shift by one is the same wiring; a left shift by an input amount reads
    // every lower bit and the amount, so the loop closes through the amount.
    let shifted = |amount_const: bool| {
        let mut b = B::new("top");
        let o = b.sig(2);
        let amt = if amount_const {
            let a = b.sig(2);
            b.node(Op::Const(Bits4::from_u64(2, 1)), &[], a);
            a
        } else {
            b.input("amt", 2)
        };
        let fb = b.sig(2);
        b.inst(
            "u",
            InstTarget::Module(ModuleId(1)),
            &[("i", Dir::In, fb), ("o", Dir::Out, o)],
        );
        b.node(Op::Shl, &[o, amt], fb);
        b.port("fb", Dir::Out, fb);
        b.0
    };
    assert_eq!(verify(&model(vec![shifted(true), id.clone()])), Ok(()));
    let d = err(&model(vec![shifted(false), id]));
    // Bit 0 of the result reads bit 0 and bit 1 reads bits 0 and 1: two loops, one per bit.
    assert_eq!(d.len(), 2, "{d:#?}");
    assert!(d.iter().all(|x| *x.code() == EQV0303));
    assert_eq!(
        d[0].message,
        "module `top`: combinational loop through bits sig 0[0], sig 2[0]"
    );
    assert_eq!(
        d[1].message,
        "module `top`: combinational loop through bits sig 0[1], sig 2[1]"
    );
}

/// `depth` wrappers around `leaf`, and a top that feeds the outermost one back.
fn deep(depth: u32, leaf: Module) -> Model {
    // Module 0 is the top, module 1 the outermost wrapper, module `depth + 1` the leaf.
    let mut modules = vec![feedback(1)];
    for k in 1..=depth {
        modules.push(wrapper(&format!("w{k}"), k + 1));
    }
    modules.push(leaf);
    model(modules)
}

#[test]
fn a_deep_hierarchy_is_checked_bit_by_bit_without_recursion() {
    let depth = 2000;
    let (r, work) = verify_with(&deep(depth, two_bit("up", false)), Limits::default());
    assert_eq!(r, Ok(()));
    // One summary per module below the top, none for the top.
    assert_eq!(work.summaries, u64::from(depth) + 1);
    let (r, _) = verify_with(&deep(depth, two_bit("rot", true)), Limits::default());
    let d = r.unwrap_err();
    assert_eq!(d.len(), 1, "{d:#?}");
    assert_eq!(
        d[0].message,
        "module `top`: combinational loop through bits sig 0[0], sig 0[1]"
    );
}

/// `n` instances of one module in a ring: instance `k` reads signal `k` and drives `k + 1`.
fn ring(n: u32, callee: Module) -> Model {
    let mut b = B::new("top");
    let sigs: Vec<SigId> = (0..n).map(|_| b.sig(2)).collect();
    for k in 0..n as usize {
        b.inst(
            &format!("u{k}"),
            InstTarget::Module(ModuleId(1)),
            &[
                ("i", Dir::In, sigs[k]),
                ("o", Dir::Out, sigs[(k + 1) % n as usize]),
            ],
        );
    }
    b.port("o", Dir::Out, sigs[0]);
    model(vec![b.0, callee])
}

#[test]
fn many_instances_of_one_module_cost_work_linear_in_the_instances() {
    let (r1, w1) = verify_with(&ring(500, two_bit("up", false)), Limits::default());
    let (r2, w2) = verify_with(&ring(1000, two_bit("up", false)), Limits::default());
    assert_eq!(r1, Ok(()));
    assert_eq!(r2, Ok(()));
    // One summary of the module serves every instance.
    assert_eq!(w1.summaries, 1);
    assert_eq!(w2.summaries, 1);
    // Twice the instances give twice the graph, up to the constant summary graph.
    let callee_nodes = w1.bit_nodes - (w2.bit_nodes - w1.bit_nodes);
    assert!(callee_nodes < 40, "{w1:?} {w2:?}");
    assert_eq!(
        (w2.bit_nodes - callee_nodes),
        2 * (w1.bit_nodes - callee_nodes)
    );
    let callee_edges = 2 * w1.bit_edges - w2.bit_edges;
    assert!(callee_edges < 40, "{w1:?} {w2:?}");
    assert_eq!(
        w2.bit_edges - callee_edges,
        2 * (w1.bit_edges - callee_edges)
    );
}

#[test]
fn a_ring_of_swaps_names_the_first_bits_and_counts_the_rest() {
    let d = err(&ring(100, two_bit("rot", true)));
    // Bit 0 of a signal reads bit 1 of the one before, so the ring holds two cycles of 100 bits.
    assert_eq!(d.len(), 2, "{d:#?}");
    assert_eq!(
        d[0].message,
        "module `top`: combinational loop through bits sig 0[0], sig 1[1], sig 2[0], sig 3[1], \
         sig 4[0], sig 5[1], sig 6[0], sig 7[1], and 92 more"
    );
    assert_eq!(
        d[1].message,
        "module `top`: combinational loop through bits sig 0[1], sig 1[0], sig 2[1], sig 3[0], \
         sig 4[1], sig 5[0], sig 6[1], sig 7[0], and 92 more"
    );
}

// ---- library cells -----------------------------------------------------------------------

/// A top with a cell whose output feeds its own input through an inverter.
fn cell_feedback(cell: CellTarget) -> Model {
    let mut b = B::new("top");
    let clk = b.input("clk", 1);
    let fb = b.sig(1);
    let out = b.sig(1);
    b.inst(
        "u0",
        InstTarget::Cell(cell),
        &[
            ("clk", Dir::In, clk),
            ("in", Dir::In, fb),
            ("out", Dir::Out, out),
        ],
    );
    b.node(Op::Not, &[out], fb);
    b.port("fb", Dir::Out, fb);
    model(vec![b.0])
}

#[test]
fn a_cell_without_dependencies_reads_every_input() {
    let d = err(&cell_feedback(CellTarget::new("dff")));
    assert_eq!(d.len(), 1, "{d:#?}");
    assert_eq!(d[0].code(), &EQV0303);
    assert_eq!(
        d[0].message,
        "module `top`: combinational loop through bits sig 1[0], sig 2[0]"
    );
}

#[test]
fn a_registered_cell_output_closes_no_loop() {
    assert_eq!(
        verify(&cell_feedback(CellTarget::new("dff").with_dep("out", &[]))),
        Ok(())
    );
    // The list is what counts: an output that reads only the clock, or a name that the
    // instance does not bind, leaves the loop open.
    assert_eq!(
        verify(&cell_feedback(
            CellTarget::new("dff").with_dep("out", &["clk"])
        )),
        Ok(())
    );
}

#[test]
fn a_cell_list_that_names_an_unbound_input_reads_every_input() {
    // `D` and `d` do not match: the list cannot be trusted, so the loop is not hidden.
    let d = err(&cell_feedback(
        CellTarget::new("dff").with_dep("out", &["nope"]),
    ));
    assert_eq!(d.len(), 1, "{d:#?}");
    assert_eq!(d[0].code(), &EQV0303);
    assert_eq!(
        d[0].message,
        "module `top`: combinational loop through bits sig 1[0], sig 2[0]"
    );
}

#[test]
fn a_cell_output_that_lists_its_loop_input_closes_the_loop() {
    let d = err(&cell_feedback(
        CellTarget::new("buf").with_dep("out", &["in"]),
    ));
    assert_eq!(d.len(), 1, "{d:#?}");
    assert_eq!(d[0].code(), &EQV0303);
    assert_eq!(
        d[0].message,
        "module `top`: combinational loop through bits sig 1[0], sig 2[0]"
    );
}

#[test]
fn a_cell_output_the_library_does_not_list_stays_conservative() {
    let d = err(&cell_feedback(
        CellTarget::new("dff").with_dep("other", &[]),
    ));
    assert_eq!(d.len(), 1, "{d:#?}");
    assert_eq!(d[0].code(), &EQV0303);
}

// ---- bounds ------------------------------------------------------------------------------

#[test]
fn past_the_node_bound_the_check_gives_up_with_eqv0321() {
    let m = model(vec![feedback(1), two_bit("up", false)]);
    let limits = Limits {
        nodes: 1,
        ..Limits::default()
    };
    let d = verify_with(&m, limits).0.unwrap_err();
    assert_eq!(d.len(), 1, "{d:#?}");
    assert_eq!(d[0].code(), &EQV0321);
    assert_eq!(
        d[0].message,
        "module `top`: the loop check passed its bound (a bit graph of more than 1 nodes) and \
         gave up on the cycle through sig 0"
    );
}

#[test]
fn a_cycle_without_instances_past_the_node_bound_is_eqv0341() {
    // The word cycle of `a_cycle_without_instances_is_decided_at_bit_level`, with no instance
    // on it: past the bound it is undecided with its own code, not the one of an instance.
    let mut b = B::new("top");
    let zero = b.sig(1);
    let low = b.sig(1);
    let word = b.sig(2);
    b.node(Op::Slice { lo: 1, width: 1 }, &[word], low);
    b.node(Op::Concat, &[zero, low], word);
    b.node(Op::Const(Bits4::repeat(Bit4::Zero, 1)), &[], zero);
    b.port("word", Dir::Out, word);
    let limits = Limits {
        nodes: 1,
        ..Limits::default()
    };
    let d = verify_with(&model(vec![b.0]), limits).0.unwrap_err();
    assert_eq!(d.len(), 1, "{d:#?}");
    assert_eq!(d[0].code(), &EQV0341);
    assert_eq!(
        d[0].message,
        "module `top`: the loop check passed its bound (a bit graph of more than 1 nodes) and \
         gave up on the cycle through sig 1, sig 2"
    );
}

#[test]
fn past_the_summary_bound_the_check_gives_up_with_eqv0321() {
    let m = model(vec![feedback(1), two_bit("up", false)]);
    let limits = Limits {
        summary_words: 0,
        ..Limits::default()
    };
    let d = verify_with(&m, limits).0.unwrap_err();
    assert_eq!(d.len(), 1, "{d:#?}");
    assert_eq!(d[0].code(), &EQV0321);
    assert_eq!(
        d[0].message,
        "module `top`: the loop check passed its bound (the summary of module `up` needs more \
         than 0 words) and gave up on the cycle through bits sig 0[0], sig 0[1]"
    );
}

#[test]
fn a_cycle_through_a_nested_overflowed_callee_is_undecided_and_names_the_cause() {
    // top -> w1 -> up: the summary of `up` is past its bound, so the one of `w1` is too, and
    // the cycle of `top` is undecided, with the cause named.
    let m = model(vec![feedback(1), wrapper("w1", 2), two_bit("up", false)]);
    let limits = Limits {
        summary_words: 0,
        ..Limits::default()
    };
    let d = verify_with(&m, limits).0.unwrap_err();
    assert_eq!(d.len(), 1, "{d:#?}");
    assert_eq!(d[0].code(), &EQV0321);
    assert_eq!(
        d[0].message,
        "module `top`: the loop check passed its bound (the summary of module `w1` needs more \
         than 0 words) and gave up on the cycle through bits sig 0[0], sig 0[1]"
    );
    // Within the bound the same model is accepted.
    assert_eq!(verify(&m), Ok(()));
}

#[test]
fn eqv0321_is_an_error_with_its_one_meaning() {
    let info = sc_equiv_model::codes::CODES
        .iter()
        .find(|c| c.code == EQV0321)
        .unwrap();
    assert!(info.explanation.ends_with("Severity: error."));
    assert_eq!(info.explanation.matches("Severity:").count(), 1);
    assert_eq!(info.summary, "loop check bound exceeded");
}

#[test]
fn a_huge_node_limit_is_clamped_and_changes_nothing() {
    let m = model(vec![feedback(1), two_bit("up", false)]);
    let limits = Limits {
        nodes: u64::MAX,
        edges: u64::MAX,
        summary_words: u64::MAX,
    };
    let (r, work) = verify_with(&m, limits);
    assert_eq!(r, Ok(()));
    assert_eq!(work.limits.nodes, u64::from(u32::MAX) - 2);
    assert_eq!(work.limits.edges, u64::MAX);
    let d = verify_with(&model(vec![feedback(1), two_bit("rot", true)]), limits)
        .0
        .unwrap_err();
    assert_eq!(d[0].code(), &EQV0303);
}

// ---- the cost of a summary ---------------------------------------------------------------

/// A callee with a wide path `i -> o` (`o = not i`) and a one-bit pair `a`, `b` where `b` is a
/// constant, so that a top that feeds `b` back into `a` has a word cycle without a bit cycle.
fn wide_callee(width: u32) -> Module {
    let mut b = B::new("wide");
    let i = b.input("i", width);
    let o = b.sig(width);
    b.node(Op::Not, &[i], o);
    b.port("o", Dir::Out, o);
    let pin = b.input("a", 1);
    let _ = pin;
    let out = b.sig(1);
    b.node(Op::Const(Bits4::repeat(Bit4::Zero, 1)), &[], out);
    b.port("b", Dir::Out, out);
    b.0
}

fn wide_top(width: u32, callee: Module) -> Model {
    let mut b = B::new("top");
    let i = b.input("i", width);
    let o = b.sig(width);
    let loopback = b.sig(1);
    b.inst(
        "u",
        InstTarget::Module(ModuleId(1)),
        &[
            ("i", Dir::In, i),
            ("o", Dir::Out, o),
            ("a", Dir::In, loopback),
            ("b", Dir::Out, loopback),
        ],
    );
    b.port("o", Dir::Out, o);
    model(vec![b.0, callee])
}

#[test]
fn a_wide_pass_through_summary_holds_words_in_proportion_to_its_bits() {
    let n = 20_000;
    let (r, work) = verify_with(&wide_top(n, wide_callee(n)), Limits::default());
    assert_eq!(r, Ok(()));
    assert_eq!(work.summaries, 1);
    // One sparse set per input bit and one class list: a few words per bit. A dense set per
    // bit would take n * n / 64 words, 6 million for this n.
    assert!(
        work.summary_words >= 5 * u64::from(n) && work.summary_words <= 8 * u64::from(n),
        "{work:?}"
    );
}

#[test]
fn sets_of_inner_nodes_are_dropped_when_their_readers_are_done() {
    // `layers` layers of x = x ^ rotate(x) over `width` bits. Near the outputs the nodes reach
    // windows of outputs of different sizes, a distinct set for every node and layer; only
    // the sets of the input bits are the result. If every set stayed alive the summary would
    // hold several times more words than it does.
    let (width, layers) = (64u32, 64u32);
    let net = {
        let mut b = B::new("net");
        let mut x = b.input("i", width);
        for _ in 0..layers {
            let head = b.sig(width - 1);
            b.node(
                Op::Slice {
                    lo: 1,
                    width: width - 1,
                },
                &[x],
                head,
            );
            let tail = bit(&mut b, x, 0);
            let rot = cat(&mut b, tail, head);
            let next = b.sig(width);
            b.node(Op::Xor, &[x, rot], next);
            x = next;
        }
        b.port("o", Dir::Out, x);
        let pin = b.input("a", 1);
        let _ = pin;
        let out = konst(&mut b, 1, 0);
        b.port("b", Dir::Out, out);
        b.0
    };
    let top = {
        let mut b = B::new("top");
        let i = b.input("i", width);
        let o = b.sig(width);
        let loopback = b.sig(1);
        b.inst(
            "u",
            InstTarget::Module(ModuleId(1)),
            &[
                ("i", Dir::In, i),
                ("o", Dir::Out, o),
                ("a", Dir::In, loopback),
                ("b", Dir::Out, loopback),
            ],
        );
        b.port("o", Dir::Out, o);
        model(vec![b.0, net])
    };
    let (r, work) = verify_with(&top, Limits::default());
    assert_eq!(r, Ok(()));
    assert!(work.summary_words < 1_000, "{work:?}");
}

// ---- one feedback test per op rule -------------------------------------------------------

fn ident(w: u32) -> Module {
    let mut b = B::new("id");
    let i = b.input("i", w);
    b.port("o", Dir::Out, i);
    b.0
}

/// A top whose signal `fb`, built by `make` from the output `o` of an identity instance that
/// reads `fb`, closes a word cycle through the instance.
fn fed_back(w: u32, make: impl FnOnce(&mut B, SigId) -> SigId) -> Model {
    let mut b = B::new("top");
    let o = b.sig(w);
    let fb = make(&mut b, o);
    b.inst(
        "u",
        InstTarget::Module(ModuleId(1)),
        &[("i", Dir::In, fb), ("o", Dir::Out, o)],
    );
    b.port("fb", Dir::Out, fb);
    model(vec![b.0, ident(w)])
}

fn bit(b: &mut B, x: SigId, j: u32) -> SigId {
    let r = b.sig(1);
    b.node(Op::Slice { lo: j, width: 1 }, &[x], r);
    r
}

fn konst(b: &mut B, width: u32, value: u64) -> SigId {
    let r = b.sig(width);
    b.node(Op::Const(Bits4::from_u64(width, value)), &[], r);
    r
}

/// `{hi, lo}` of two signals.
fn cat(b: &mut B, hi: SigId, lo: SigId) -> SigId {
    let w = b.0.sigs[hi.index()].width + b.0.sigs[lo.index()].width;
    let r = b.sig(w);
    b.node(Op::Concat, &[hi, lo], r);
    r
}

/// The model must have a loop (`true`, with EQV0303 only) or none. With `bit`, a message names
/// that bit of the output `o` of the instance (sig 0) and of `fb`.
fn check_with(m: &Model, loops: bool, what: &str, bit: Option<u32>) {
    match verify(m) {
        Ok(()) => assert!(!loops, "{what}: expected a loop, got none"),
        Err(d) => {
            assert!(loops, "{what}: expected no loop, got {d:#?}");
            assert!(d.iter().all(|x| *x.code() == EQV0303), "{what}: {d:#?}");
            if let Some(j) = bit {
                let fb = m.modules[0]
                    .ports
                    .iter()
                    .find(|p| p.name.to_string() == "fb")
                    .map(|p| p.sig.0)
                    .unwrap();
                let (low, high) = (format!("sig 0[{j}]"), format!("sig {fb}[{j}]"));
                assert!(
                    d.iter()
                        .any(|x| x.message.contains(&low) && x.message.contains(&high)),
                    "{what}: {d:#?}"
                );
            }
        }
    }
}

fn check(m: &Model, loops: bool, what: &str) {
    check_with(m, loops, what, None);
}

/// `x = {hi, lo}` with each part a constant 0 (`None`) or a bit of `o`.
fn wire(b: &mut B, o: SigId, hi: Option<u32>, lo: Option<u32>) -> SigId {
    let part = |b: &mut B, p: Option<u32>| match p {
        Some(j) => bit(b, o, j),
        None => konst(b, 1, 0),
    };
    let h = part(b, hi);
    let l = part(b, lo);
    cat(b, h, l)
}

#[test]
fn prefix_ops_read_the_lower_bits_of_their_operands() {
    // x[0] = o[1]: bit 1 of the result reads bit 0 of x through the carry, a loop that only
    // the prefix rule has. x[1] = o[0]: bit 0 never reads bit 1, no loop.
    for (name, op, two) in [
        ("add", Op::Add, true),
        ("sub", Op::Sub, true),
        ("mul", Op::Mul, true),
        ("neg", Op::Neg, false),
    ] {
        for (hi, lo, loops) in [(None, Some(1), true), (Some(0), None, false)] {
            let m = fed_back(2, |b, o| {
                let x = wire(b, o, hi, lo);
                let k = konst(b, 2, 3);
                let fb = b.sig(2);
                let args: Vec<SigId> = if two { vec![x, k] } else { vec![x] };
                b.node(op.clone(), &args, fb);
                fb
            });
            check_with(
                &m,
                loops,
                &format!("{name} hi {hi:?} lo {lo:?}"),
                loops.then_some(1),
            );
        }
    }
}

#[test]
fn variable_shifts_read_the_bits_on_their_side_and_the_amount() {
    // Shl: result bit j reads bits 0 to j. Shr and AShr: bits j up.
    for (name, op, loop_wire, free_wire, loop_bit) in [
        ("shl", Op::Shl, (None, Some(1)), (Some(0), None), 1),
        ("shr", Op::Shr, (Some(0), None), (None, Some(1)), 0),
        ("ashr", Op::AShr, (Some(0), None), (None, Some(1)), 0),
    ] {
        for ((hi, lo), loops) in [(loop_wire, true), (free_wire, false)] {
            let m = fed_back(2, |b, o| {
                let x = wire(b, o, hi, lo);
                let amt = b.input("amt", 1);
                let fb = b.sig(2);
                b.node(op.clone(), &[x, amt], fb);
                fb
            });
            check_with(
                &m,
                loops,
                &format!("{name} variable hi {hi:?} lo {lo:?}"),
                loops.then_some(loop_bit),
            );
        }
        // The amount is read: o[1] is the amount of a shift of a constant.
        let m = fed_back(2, |b, o| {
            let x = konst(b, 2, 1);
            let amt = bit(b, o, 1);
            let fb = b.sig(2);
            b.node(op.clone(), &[x, amt], fb);
            fb
        });
        check_with(&m, true, &format!("{name} amount"), Some(1));
    }
}

/// A wire: the parts of `x = {hi, lo}`, each a bit of `o` or a constant 0.
type Wire = (Option<u32>, Option<u32>);
/// An op, the wires that loop and the wires that do not, and the bit of the loop.
type ShiftCase = (&'static str, Op, Vec<Wire>, Vec<Wire>, u32);

#[test]
fn constant_shifts_read_one_bit() {
    // (op, wire that loops, wire that does not): a shift by the constant 1.
    let cases: [ShiftCase; 3] = [
        (
            "shl",
            Op::Shl,
            vec![(None, Some(1))],
            vec![(Some(0), None), (Some(1), None)],
            1,
        ),
        (
            "shr",
            Op::Shr,
            vec![(Some(0), None)],
            vec![(None, Some(0)), (None, Some(1))],
            0,
        ),
        (
            "ashr",
            Op::AShr,
            vec![(Some(1), None)],
            vec![(None, Some(1)), (None, Some(0))],
            1,
        ),
    ];
    for (name, op, looping, free, loop_bit) in cases {
        for (wires, loops) in [(looping, true), (free, false)] {
            for (hi, lo) in wires {
                let m = fed_back(2, |b, o| {
                    let x = wire(b, o, hi, lo);
                    let amt = konst(b, 2, 1);
                    let fb = b.sig(2);
                    b.node(op.clone(), &[x, amt], fb);
                    fb
                });
                check_with(
                    &m,
                    loops,
                    &format!("{name} const hi {hi:?} lo {lo:?}"),
                    loops.then_some(loop_bit),
                );
            }
        }
    }
}

#[test]
fn a_sign_extension_reads_the_sign_bit_and_a_zero_extension_does_not() {
    for (signed, loops) in [(true, true), (false, false)] {
        let m = fed_back(2, |b, o| {
            let x = bit(b, o, 1);
            let fb = b.sig(2);
            b.node(Op::Ext { signed, width: 2 }, &[x], fb);
            fb
        });
        check_with(
            &m,
            loops,
            &format!("ext signed {signed}"),
            loops.then_some(1),
        );
    }
}

#[test]
fn a_mux_reads_its_select_and_the_same_bit_of_both_data_operands() {
    let sel_o = |b: &mut B, o| {
        let sel = bit(b, o, 1);
        let (x, y) = (konst(b, 2, 1), konst(b, 2, 2));
        (sel, x, y)
    };
    let mux = |b: &mut B, sel, x, y| {
        let fb = b.sig(2);
        b.node(
            Op::Mux {
                form: SelectForm::Cond,
            },
            &[sel, x, y],
            fb,
        );
        fb
    };
    // The select.
    check_with(
        &fed_back(2, |b, o| {
            let (sel, x, y) = sel_o(b, o);
            mux(b, sel, x, y)
        }),
        true,
        "mux select",
        Some(1),
    );
    // Each data operand, bit for bit.
    check_with(
        &fed_back(2, |b, o| {
            let (sel, y) = (konst(b, 1, 1), konst(b, 2, 2));
            mux(b, sel, o, y)
        }),
        true,
        "mux then",
        Some(0),
    );
    check_with(
        &fed_back(2, |b, o| {
            let (sel, x) = (konst(b, 1, 1), konst(b, 2, 2));
            mux(b, sel, x, o)
        }),
        true,
        "mux else",
        Some(0),
    );
    // Bit 1 of the data reads bit 0 of o, which reads nothing: no loop, and a mux that read
    // every bit of its data would see one.
    for which in [0, 1] {
        check(
            &fed_back(2, |b, o| {
                let sel = konst(b, 1, 1);
                let shifted = wire(b, o, Some(0), None);
                let other = konst(b, 2, 2);
                let (x, y) = if which == 0 {
                    (shifted, other)
                } else {
                    (other, shifted)
                };
                mux(b, sel, x, y)
            }),
            false,
            &format!("mux data operand {which} bit for bit"),
        );
    }
}

#[test]
fn a_select_reads_its_selector_labels_values_and_default() {
    let select = |b: &mut B, sel: SigId, label: SigId, value: SigId, default: SigId| {
        let fb = b.sig(2);
        b.node(
            Op::Select {
                form: SelectForm::Case,
                wild: vec![],
            },
            &[sel, label, value, default],
            fb,
        );
        fb
    };
    let cases: [&str; 4] = ["selector", "label", "value", "default"];
    for (k, name) in cases.iter().enumerate() {
        check_with(
            &fed_back(2, |b, o| {
                let c1 = konst(b, 1, 1);
                let v = konst(b, 2, 1);
                let d = konst(b, 2, 2);
                let from_o = bit(b, o, 1);
                match k {
                    0 => select(b, from_o, c1, v, d),
                    1 => select(b, c1, from_o, v, d),
                    2 => select(b, c1, c1, o, d),
                    _ => select(b, c1, c1, v, o),
                }
            }),
            true,
            &format!("select {name}"),
            Some([1, 1, 0, 0][k]),
        );
    }
    // Values and default are read bit for bit.
    for k in [2, 3] {
        check(
            &fed_back(2, |b, o| {
                let c1 = konst(b, 1, 1);
                let shifted = wire(b, o, Some(0), None);
                let other = konst(b, 2, 2);
                if k == 2 {
                    select(b, c1, c1, shifted, other)
                } else {
                    select(b, c1, c1, other, shifted)
                }
            }),
            false,
            &format!("select operand {k} bit for bit"),
        );
    }
}

#[test]
fn a_tristate_reads_its_enable_and_the_same_bit_of_its_data() {
    let tri = |b: &mut B, en: SigId, d: SigId| {
        let fb = b.sig(2);
        b.node(Op::Tristate { en, d }, &[], fb);
        fb
    };
    check_with(
        &fed_back(2, |b, o| {
            let en = bit(b, o, 1);
            let d = konst(b, 2, 1);
            tri(b, en, d)
        }),
        true,
        "tristate enable",
        Some(1),
    );
    check_with(
        &fed_back(2, |b, o| {
            let en = konst(b, 1, 1);
            tri(b, en, o)
        }),
        true,
        "tristate data",
        Some(0),
    );
    check(
        &fed_back(2, |b, o| {
            let en = konst(b, 1, 1);
            let d = wire(b, o, Some(0), None);
            tri(b, en, d)
        }),
        false,
        "tristate data bit for bit",
    );
}

#[test]
fn a_replication_reads_bit_j_modulo_the_width() {
    // fb = {x, x} with x = {0, o[2]}: bit 2 of fb is bit 0 of x, which is o[2].
    let m = |hi: Option<u32>, lo: Option<u32>| {
        fed_back(4, move |b, o| {
            let x = wire(b, o, hi, lo);
            let fb = b.sig(4);
            b.node(Op::Repl(2), &[x], fb);
            fb
        })
    };
    check_with(&m(None, Some(2)), true, "repl loop", Some(2));
    // x[0] = o[1]: bit 1 of fb reads x[1], which is 0: no loop.
    check(&m(None, Some(1)), false, "repl no loop");
}

#[test]
fn a_clock_gate_follows_its_clock_and_cuts_enable_and_test_enable() {
    let gate = |b: &mut B, clk: SigId, en: SigId, te: SigId| {
        let gclk = b.sig(1);
        b.0.clock_gates.push(ClockGate { clk, en, te, gclk });
        gclk
    };
    check_with(
        &fed_back(1, |b, o| {
            let (en, te) = (konst(b, 1, 1), konst(b, 1, 0));
            gate(b, o, en, te)
        }),
        true,
        "clock gate clock",
        Some(0),
    );
    for which in ["enable", "test enable"] {
        check(
            &fed_back(1, |b, o| {
                let clk = b.input("clk", 1);
                let other = konst(b, 1, 0);
                if which == "enable" {
                    gate(b, clk, o, other)
                } else {
                    gate(b, clk, other, o)
                }
            }),
            false,
            &format!("clock gate {which}"),
        );
    }
}

#[test]
fn a_latch_cuts_a_loop_like_a_register() {
    for through_enable in [false, true] {
        check(
            &fed_back(1, |b, o| {
                let q = b.sig(1);
                let other = b.input("x", 1);
                let (en, d) = if through_enable {
                    (o, other)
                } else {
                    (other, o)
                };
                b.0.latches.push(Latch {
                    name: RegName(vec![]),
                    en,
                    en_level: Level::High,
                    d,
                    q,
                });
                q
            }),
            false,
            "latch",
        );
    }
}

#[test]
fn a_loop_through_two_instances_of_one_module_is_found() {
    // `pass0` passes bit 0 and drops bit 1. Instance u0 takes s to t and u1 takes t to s:
    // bit 0 of s reaches bit 0 of t and back. Neither instance alone has a loop.
    let pass0 = {
        let mut b = B::new("pass0");
        let i = b.input("i", 2);
        let low = bit(&mut b, i, 0);
        let zero = konst(&mut b, 1, 0);
        let o = cat(&mut b, zero, low);
        b.port("o", Dir::Out, o);
        b.0
    };
    let top = {
        let mut b = B::new("top");
        let s = b.sig(2);
        let t = b.sig(2);
        b.inst(
            "u0",
            InstTarget::Module(ModuleId(1)),
            &[("i", Dir::In, s), ("o", Dir::Out, t)],
        );
        b.inst(
            "u1",
            InstTarget::Module(ModuleId(1)),
            &[("i", Dir::In, t), ("o", Dir::Out, s)],
        );
        b.port("s", Dir::Out, s);
        model(vec![b.0, pass0])
    };
    let d = err(&top);
    assert_eq!(d.len(), 1, "{d:#?}");
    assert_eq!(d[0].code(), &EQV0303);
    assert_eq!(
        d[0].message,
        "module `top`: combinational loop through bits sig 0[0], sig 1[0]"
    );
}

// ---- cones, approximate instances, edges and unions --------------------------------------

/// A callee with a large internal summary: `o = z' + z'` over `width` bits where `z'` repeats
/// the input `z`. The input reaches every output bit through a carry chain whose nodes all
/// hold different sets, so a summary holds about `width * width / 4` words while it is built
/// and one small class at the end. It has the pair `a`, `b` of `wide_callee` too.
fn zrep_callee(width: u32) -> Module {
    let mut b = B::new("zrep");
    let z = b.input("z", 1);
    let rep = b.sig(width);
    b.node(Op::Repl(width), &[z], rep);
    let sum = b.sig(width);
    b.node(Op::Add, &[rep, rep], sum);
    b.port("o", Dir::Out, sum);
    let pin = b.input("a", 1);
    let _ = pin;
    let out = konst(&mut b, 1, 0);
    b.port("b", Dir::Out, out);
    b.0
}

/// The signals and connections of an instance `name` of `zrep` in `b`: `z` and `a` come from
/// new inputs, `o` goes to a new signal. Returns `(o, b_out)` where `b_out` is the signal that
/// the pair `b` drives; `a` reads `a_in`.
fn zrep_inst(b: &mut B, name: &str, width: u32, callee: u32, a_in: SigId, b_out: SigId) -> SigId {
    let z = b.input(&format!("z_{name}"), 1);
    let o = b.sig(width);
    b.inst(
        name,
        InstTarget::Module(ModuleId(callee)),
        &[
            ("z", Dir::In, z),
            ("o", Dir::Out, o),
            ("a", Dir::In, a_in),
            ("b", Dir::Out, b_out),
        ],
    );
    o
}

#[test]
fn a_summary_past_its_word_bound_is_refused_while_it_is_built() {
    // The sets that the carry chain holds while the summary is built are large and the one
    // class is small: only the count of the live sets can stop it. The cycle through the pair
    // `a`, `b` is undecided and the message names the bound.
    let width = 3000;
    let top = {
        let mut b = B::new("top");
        let loopback = b.sig(1);
        let o = zrep_inst(&mut b, "u", width, 1, loopback, loopback);
        b.port("o", Dir::Out, o);
        model(vec![b.0, zrep_callee(width)])
    };
    assert_eq!(verify(&top), Ok(()));
    let limits = Limits {
        summary_words: 10_000,
        ..Limits::default()
    };
    let d = verify_with(&top, limits).0.unwrap_err();
    assert_eq!(d.len(), 1, "{d:#?}");
    assert_eq!(d[0].code(), &EQV0321);
    assert_eq!(
        d[0].message,
        "module `top`: the loop check passed its bound (the summary of module `zrep` needs \
         more than 10000 words) and gave up on the cycle through bits sig 0[0]"
    );
}

#[test]
fn an_instance_off_every_cycle_is_never_summarised() {
    // fb loops through u1. u2 reads nothing from a cycle and drives nothing into one: its
    // callee would pass the word bound, but no summary of it is built, so the loop through u1
    // is decided exactly.
    let width = 3000;
    let top = {
        let mut b = B::new("top");
        let fb = b.sig(2);
        b.inst(
            "u1",
            InstTarget::Module(ModuleId(1)),
            &[("i", Dir::In, fb), ("o", Dir::Out, fb)],
        );
        let a_in = b.input("a_in", 1);
        let b_out = b.sig(1);
        let o = zrep_inst(&mut b, "u2", width, 2, a_in, b_out);
        b.port("o", Dir::Out, o);
        b.port("b_out", Dir::Out, b_out);
        model(vec![b.0, two_bit("rot", true), zrep_callee(width)])
    };
    let limits = Limits {
        summary_words: 5_000,
        ..Limits::default()
    };
    let (r, work) = verify_with(&top, limits);
    let d = r.unwrap_err();
    assert_eq!(d.len(), 1, "{d:#?}");
    assert_eq!(d[0].code(), &EQV0303);
    assert_eq!(
        d[0].message,
        "module `top`: combinational loop through bits sig 0[0], sig 0[1]"
    );
    assert_eq!(work.summaries, 1);
}

#[test]
fn an_overflowed_callee_leaves_other_cycles_exact() {
    // Two cycles in one module: fb through `rot` (a bit loop) and the pair of `zrep` (no bit
    // loop, but the summary of `zrep` is past its bound, so its cycle is undecided).
    let width = 3000;
    let top = {
        let mut b = B::new("top");
        let fb = b.sig(2);
        b.inst(
            "u1",
            InstTarget::Module(ModuleId(1)),
            &[("i", Dir::In, fb), ("o", Dir::Out, fb)],
        );
        let loopback = b.sig(1);
        let o = zrep_inst(&mut b, "u3", width, 2, loopback, loopback);
        b.port("o", Dir::Out, o);
        model(vec![b.0, two_bit("rot", true), zrep_callee(width)])
    };
    let limits = Limits {
        summary_words: 5_000,
        ..Limits::default()
    };
    let d = verify_with(&top, limits).0.unwrap_err();
    assert_eq!(d.len(), 2, "{d:#?}");
    assert_eq!(d[0].code(), &EQV0303);
    assert_eq!(
        d[0].message,
        "module `top`: combinational loop through bits sig 0[0], sig 0[1]"
    );
    assert_eq!(d[1].code(), &EQV0321);
    assert_eq!(
        d[1].message,
        "module `top`: the loop check passed its bound (the summary of module `zrep` needs \
         more than 5000 words) and gave up on the cycle through bits sig 1[0]"
    );
}

/// A callee with a big behavioural memory (a register of `words` bits that an output reads)
/// and a one-bit pair `a`, `b` like `wide_callee`.
fn memory_callee(words: u32) -> Module {
    let mut b = B::new("mem");
    let clk = b.input("clk", 1);
    let wd = b.input("wd", words);
    let q = b.sig(words);
    b.0.regs.push(Reg {
        name: RegName(vec![]),
        clk,
        edge: Edge::Pos,
        d: wd,
        en: None,
        sync_rst: None,
        async_rst: None,
        init: None,
        q,
    });
    let r = b.sig(1);
    b.node(Op::RedXor, &[q], r);
    b.port("r", Dir::Out, r);
    let pin = b.input("a", 1);
    let _ = pin;
    let out = konst(&mut b, 1, 0);
    b.port("b", Dir::Out, out);
    b.0
}

#[test]
fn a_memory_behind_registers_is_summarised_over_an_empty_cone() {
    // The register cuts every path through it: nothing in the memory lies between an input
    // and an output, so the summary is made over an empty cone and fits a tiny node bound.
    let words = 100_000;
    let top = {
        let mut b = B::new("top");
        let clk = b.input("clk", 1);
        let wd = b.input("wd", words);
        let r = b.sig(1);
        let loopback = b.sig(1);
        b.inst(
            "u",
            InstTarget::Module(ModuleId(1)),
            &[
                ("clk", Dir::In, clk),
                ("wd", Dir::In, wd),
                ("r", Dir::Out, r),
                ("a", Dir::In, loopback),
                ("b", Dir::Out, loopback),
            ],
        );
        b.port("r", Dir::Out, r);
        model(vec![b.0, memory_callee(words)])
    };
    let limits = Limits {
        nodes: 1_000,
        ..Limits::default()
    };
    let (r, work) = verify_with(&top, limits);
    assert_eq!(r, Ok(()));
    assert!(work.bit_nodes < 100, "{work:?}");
}

#[test]
fn many_instances_of_a_wide_callee_reach_the_edge_bound_not_the_memory() {
    // `add300` passes input bit j to output bits j and up: 45150 edges for each instance. 50
    // instances in a ring pass a million edges long before the bit graph is complete.
    let width = 300;
    let add = {
        let mut b = B::new("add");
        let i = b.input("i", width);
        let o = b.sig(width);
        b.node(Op::Add, &[i, i], o);
        b.port("o", Dir::Out, o);
        b.0
    };
    let ring = {
        let mut b = B::new("top");
        let sigs: Vec<SigId> = (0..50).map(|_| b.sig(width)).collect();
        for k in 0..50 {
            b.inst(
                &format!("u{k}"),
                InstTarget::Module(ModuleId(1)),
                &[("i", Dir::In, sigs[k]), ("o", Dir::Out, sigs[(k + 1) % 50])],
            );
        }
        b.port("o", Dir::Out, sigs[0]);
        model(vec![b.0, add])
    };
    let limits = Limits {
        edges: 1_000_000,
        ..Limits::default()
    };
    let d = verify_with(&ring, limits).0.unwrap_err();
    assert_eq!(d.len(), 1, "{d:#?}");
    assert_eq!(d[0].code(), &EQV0321);
    assert!(
        d[0].message
            .starts_with("module `top`: the loop check passed its bound (a bit graph of more than 1000000 edges) and gave up"),
        "{}",
        d[0].message
    );
}

/// A callee whose fan makes a node read many different large sets that overlap: `y[k] = z ^ 0`
/// feeds both its own bit of `o2` and, through `or`, all `w` bits of `o1`. The input `z` reaches
/// `k` different sets of `w + 1` outputs and their union is `w + k`.
fn fan_callee(copies: u32, outs: u32) -> Module {
    let mut b = B::new("fan");
    let zin = b.input("z", 1);
    let zeros = konst(&mut b, copies, 0);
    let rep = b.sig(copies);
    b.node(Op::Repl(copies), &[zin], rep);
    let ys = b.sig(copies);
    b.node(Op::Xor, &[rep, zeros], ys);
    let any = b.sig(1);
    b.node(Op::RedOr, &[ys], any);
    let wide = b.sig(outs);
    b.node(Op::Repl(outs), &[any], wide);
    b.port("o1", Dir::Out, wide);
    b.port("o2", Dir::Out, ys);
    let pin = b.input("a", 1);
    let _ = pin;
    let out = konst(&mut b, 1, 0);
    b.port("b", Dir::Out, out);
    b.0
}

#[test]
fn a_union_of_overlapping_large_sets_counts_its_result_not_its_operands() {
    let (copies, outs) = (64, 4096);
    let top = {
        let mut b = B::new("top");
        let zin = b.input("z", 1);
        let o1 = b.sig(outs);
        let o2 = b.sig(copies);
        let loopback = b.sig(1);
        b.inst(
            "u",
            InstTarget::Module(ModuleId(1)),
            &[
                ("z", Dir::In, zin),
                ("o1", Dir::Out, o1),
                ("o2", Dir::Out, o2),
                ("a", Dir::In, loopback),
                ("b", Dir::Out, loopback),
            ],
        );
        b.port("o1", Dir::Out, o1);
        b.port("o2", Dir::Out, o2);
        model(vec![b.0, fan_callee(copies, outs)])
    };
    // The node zin reads 64 sets of 4097 outputs: 262144 entries before the union, 4160 after it.
    // The limit (40000 words) is below half of the first and above the live sets (the 4096 sets of `o1` alone take about 20000).
    let limits = Limits {
        summary_words: 40_000,
        ..Limits::default()
    };
    let (r, work) = verify_with(&top, limits);
    assert_eq!(r, Ok(()));
    assert_eq!(work.summaries, 1);
    assert!(work.summary_words < 40_000, "{work:?}");
}

#[test]
fn a_summary_counts_each_set_with_its_overhead_and_each_pair_of_a_class_as_a_word() {
    // 100 input bits each reach their own output bit. Each of the 100 sets holds one entry
    // (one word) and four words of overhead; each class holds two pairs of a port and a bit,
    // one word each: 100 * 5 + 100 * 2.
    let width = 100;
    let (r, work) = verify_with(&wide_top(width, wide_callee(width)), Limits::default());
    assert_eq!(r, Ok(()));
    assert_eq!(work.summary_words, 700);
}

#[test]
fn an_edge_limit_of_zero_stops_the_first_edge() {
    let m = model(vec![feedback(1), two_bit("up", false)]);
    let limits = Limits {
        edges: 0,
        ..Limits::default()
    };
    let d = verify_with(&m, limits).0.unwrap_err();
    assert_eq!(d[0].code(), &EQV0321);
    assert!(
        d[0].message.contains("a bit graph of more than 0 edges"),
        "{}",
        d[0].message
    );
}

#[test]
fn a_callee_with_an_approximate_summary_marks_its_hubs() {
    // top -> w -> zrep. The summary of `zrep` is past its bound; the one of `w` fits but holds
    // the approximation, so a cycle through `w` is undecided too, with the cause named.
    let width = 3000;
    let wrapper = {
        let mut b = B::new("w");
        let zin = b.input("z", 1);
        let pin = b.input("a", 1);
        let o = b.sig(width);
        let bout = b.sig(1);
        b.inst(
            "inner",
            InstTarget::Module(ModuleId(2)),
            &[
                ("z", Dir::In, zin),
                ("o", Dir::Out, o),
                ("a", Dir::In, pin),
                ("b", Dir::Out, bout),
            ],
        );
        b.port("o", Dir::Out, o);
        b.port("b", Dir::Out, bout);
        b.0
    };
    let top = {
        let mut b = B::new("top");
        let loopback = b.sig(1);
        let o = zrep_inst(&mut b, "u", width, 1, loopback, loopback);
        b.port("o", Dir::Out, o);
        model(vec![b.0, wrapper, zrep_callee(width)])
    };
    let limits = Limits {
        summary_words: 100_000,
        ..Limits::default()
    };
    let d = verify_with(&top, limits).0.unwrap_err();
    assert_eq!(d.len(), 1, "{d:#?}");
    assert_eq!(d[0].code(), &EQV0321);
    assert_eq!(
        d[0].message,
        "module `top`: the loop check passed its bound (the summary of module `zrep` needs more \
         than 100000 words) and gave up on the cycle through bits sig 0[0]"
    );
    assert_eq!(verify(&top), Ok(()));
}

/// A callee with the single input `a` and the outputs `o` and `b`: `a` repeats `width` times
/// into a carry chain that makes `o`, and `b` is the reduction of `o`. Its summary holds large
/// sets while it is built, and the input reaches all of `o` and `b`.
fn chain_callee(width: u32) -> Module {
    let mut b = B::new("chain");
    let pin = b.input("a", 1);
    let rep = b.sig(width);
    b.node(Op::Repl(width), &[pin], rep);
    let sum = b.sig(width);
    b.node(Op::Add, &[rep, rep], sum);
    b.port("o", Dir::Out, sum);
    let red = b.sig(1);
    b.node(Op::RedXor, &[sum], red);
    b.port("b", Dir::Out, red);
    b.0
}

#[test]
fn an_approximate_class_with_one_input_bit_is_still_approximate() {
    // top -> w -> chain. The summary of `chain` is past its bound. The one of `w` fits and has a
    // class with exactly one input bit (`a`), which reaches `o` and `b`: the loop from `b` back
    // to `a` through `w` is real in the approximation, so it is undecided, not a loop.
    let width = 3000;
    let wrapper = {
        let mut b = B::new("w");
        let pin = b.input("a", 1);
        let o = b.sig(width);
        let bout = b.sig(1);
        b.inst(
            "inner",
            InstTarget::Module(ModuleId(2)),
            &[
                ("a", Dir::In, pin),
                ("o", Dir::Out, o),
                ("b", Dir::Out, bout),
            ],
        );
        b.port("o", Dir::Out, o);
        b.port("b", Dir::Out, bout);
        b.0
    };
    let top = {
        let mut b = B::new("top");
        let loopback = b.sig(1);
        let o = b.sig(width);
        b.inst(
            "u",
            InstTarget::Module(ModuleId(1)),
            &[
                ("a", Dir::In, loopback),
                ("o", Dir::Out, o),
                ("b", Dir::Out, loopback),
            ],
        );
        b.port("o", Dir::Out, o);
        model(vec![b.0, wrapper, chain_callee(width)])
    };
    let limits = Limits {
        summary_words: 100_000,
        ..Limits::default()
    };
    let d = verify_with(&top, limits).0.unwrap_err();
    assert_eq!(d.len(), 1, "{d:#?}");
    assert_eq!(d[0].code(), &EQV0321);
    assert_eq!(
        d[0].message,
        "module `top`: the loop check passed its bound (the summary of module `chain` needs \
         more than 100000 words) and gave up on the cycle through bits sig 0[0]"
    );
}

/// `x = k & y; y = ~x` is a cycle of words. With `k = 0` it is no cycle of bits and blasts to
/// `x = 0, y = 1`; with `k = 1` it is a loop and `verify` says so.
#[test]
fn a_gating_constant_makes_a_word_cycle_that_blasts() {
    use sc_equiv_model::aig::{AigBuilder, Trace, eval};
    use sc_equiv_model::blast::Encoding;
    use sc_equiv_model::rules::Rules;
    use sc_equiv_model::seq::{ClockSpec, clock_nets_with, one_clock};
    for (k, op) in [(0u64, Op::And), (1, Op::Or)] {
        let mut b = B::new("top");
        let kk = konst(&mut b, 1, k);
        let x = b.sig(1);
        let y = b.sig(1);
        b.node(op, &[kk, y], x);
        b.node(Op::Not, &[x], y);
        b.port("y", Dir::Out, y);
        let m = model(vec![b.0]);
        verify(&m).unwrap();
        let rules = Rules::exact();
        let nets = clock_nets_with(&m, &ClockSpec::None, &rules).unwrap();
        let mut ab = AigBuilder::new();
        let blasted = one_clock(&m, &nets, Encoding::Dual, &rules, &mut ab).unwrap();
        let (xb, yb) = (blasted.sigs[&x][0], blasted.sigs[&y][0]);
        let aig = ab.finish().unwrap();
        let ev = eval(
            &aig,
            &Trace {
                init: vec![false; aig.latches().len()],
                steps: vec![vec![]],
            },
        );
        assert!(!ev.value(0, xb.x) && !ev.value(0, yb.x));
        assert_eq!(
            (ev.value(0, xb.v), ev.value(0, yb.v)),
            (k == 1, k == 0),
            "k {k}"
        );
    }
    // The negative control: the identity constants make a loop of bits.
    for (k, op) in [(1u64, Op::And), (0, Op::Or)] {
        let mut b = B::new("top");
        let kk = konst(&mut b, 1, k);
        let x = b.sig(1);
        let y = b.sig(1);
        b.node(op, &[kk, y], x);
        b.node(Op::Not, &[x], y);
        b.port("y", Dir::Out, y);
        let d = err(&model(vec![b.0]));
        assert_eq!(d.len(), 1, "{d:#?}");
        assert_eq!(*d[0].code(), EQV0303);
        assert_eq!(
            d[0].message,
            "module `top`: combinational loop through bits sig 1[0], sig 2[0]"
        );
    }
}

/// A callee `c` with a 2-bit input `i` and the output `o = op(i, k)`, and a top that feeds the
/// output back to the input through an instance.
fn gated_feedback(op: Op, k: u64) -> Model {
    let mut callee = B::new("callee");
    let inp = callee.input("inp", 2);
    let konst_sig = konst(&mut callee, 2, k);
    let outp = callee.sig(2);
    callee.node(op, &[inp, konst_sig], outp);
    callee.port("outp", Dir::Out, outp);
    let mut top = B::new("top");
    let fb = top.sig(2);
    top.inst(
        "u",
        InstTarget::Module(ModuleId(1)),
        &[("inp", Dir::In, fb), ("outp", Dir::Out, fb)],
    );
    top.port("fb", Dir::Out, fb);
    model(vec![top.0, callee.0])
}

#[test]
fn a_constant_that_decides_every_bit_of_and_or_cuts_the_loop() {
    // `and` with 0b00 and `or` with 0b11: the result is the constant, no loop.
    assert_eq!(verify(&gated_feedback(Op::And, 0)), Ok(()));
    assert_eq!(verify(&gated_feedback(Op::Or, 3)), Ok(()));
    // Anything else keeps both bit loops: the constant does not decide every bit (the encoder
    // folds only the full-width case, so the verifier must not accept more).
    for (op, k) in [(Op::And, 3), (Op::And, 1), (Op::Or, 0), (Op::Or, 2)] {
        let d = err(&gated_feedback(op.clone(), k));
        assert_eq!(d.len(), 2, "{op:?} {k}: {d:#?}");
        for (j, x) in d.iter().enumerate() {
            assert_eq!(*x.code(), EQV0303);
            assert_eq!(
                x.message,
                format!("module `top`: combinational loop through bits sig 0[{j}]")
            );
        }
    }
}

/// The loop goes through an instance: the flattened design has the callee's constant.
#[test]
fn a_deciding_constant_in_a_callee_lets_the_flat_design_blast() {
    use sc_equiv_model::aig::{AigBuilder, Trace, eval};
    use sc_equiv_model::blast::Encoding;
    use sc_equiv_model::rules::Rules;
    use sc_equiv_model::seq::{ClockSpec, clock_nets_with, one_clock};
    for (op, k, want) in [(Op::And, 0u64, [false, false]), (Op::Or, 3, [true, true])] {
        let m = gated_feedback(op, k);
        verify(&m).unwrap();
        let rules = Rules::exact();
        let nets = clock_nets_with(&m, &ClockSpec::None, &rules).unwrap();
        let mut ab = AigBuilder::new();
        let blasted = one_clock(&m, &nets, Encoding::Dual, &rules, &mut ab).unwrap();
        let fb = m.modules[0]
            .ports
            .iter()
            .find(|p| p.name.to_string() == "fb")
            .map(|p| p.sig)
            .unwrap();
        let bits = blasted.sigs[&fb].clone();
        let aig = ab.finish().unwrap();
        let ev = eval(
            &aig,
            &Trace {
                init: vec![false; aig.latches().len()],
                steps: vec![vec![]],
            },
        );
        let got: Vec<bool> = bits.iter().map(|x| ev.value(0, x.v)).collect();
        assert_eq!(got, want, "k {k}");
        assert!(bits.iter().all(|x| !ev.value(0, x.x)));
    }
}

/// `x = 0 & w` with `w = {tri, x[0]}` (a constant z in the high half, a word cycle through the low half
/// that `verify` accepts) or `w = {tri, lo}` (no cycle). Both must refuse the z the same way.
fn z_into_gated_and(cycle: bool) -> Model {
    let mut b = B::new("top");
    let tri = b.sig(1);
    b.node(Op::Const(Bits4::repeat(Bit4::Z, 1)), &[], tri);
    let zero = konst(&mut b, 2, 0);
    let x = b.sig(2);
    let low = if cycle {
        bit(&mut b, x, 0)
    } else {
        b.input("lo", 1)
    };
    let w = cat(&mut b, tri, low);
    b.node(Op::And, &[zero, w], x);
    b.port("x", Dir::Out, x);
    model(vec![b.0])
}

#[test]
fn a_z_into_a_gating_and_is_refused_on_a_word_cycle_like_off_it() {
    use sc_equiv_model::aig::AigBuilder;
    use sc_equiv_model::blast::Encoding;
    use sc_equiv_model::codes::EQV0311;
    use sc_equiv_model::rules::Rules;
    use sc_equiv_model::seq::{ClockSpec, clock_nets_with, one_clock};
    let mut got = Vec::new();
    for cycle in [false, true] {
        let m = z_into_gated_and(cycle);
        verify(&m).unwrap();
        let rules = Rules::exact();
        let nets = clock_nets_with(&m, &ClockSpec::None, &rules).unwrap();
        let mut ab = AigBuilder::new();
        let d = one_clock(&m, &nets, Encoding::Dual, &rules, &mut ab).unwrap_err();
        assert_eq!(d.len(), 1, "{d:#?}");
        assert_eq!(*d[0].code(), EQV0311, "cycle {cycle}");
        got.push(d[0].message.clone());
    }
    // The same message; the cycle fixture has one more node (the slice) before the `And`.
    assert_eq!(
        got,
        [
            "node 3 (And) in the top module has an operand 1 that may be z at bit 0",
            "node 4 (And) in the top module has an operand 1 that may be z at bit 0",
        ]
    );
}

// The encoder orders the cycles of words that are no cycles of bits (`seq::unroll_cycles`).

/// The value of every bit of `out` for every assignment of the `n` one-bit inputs (the first
/// input is bit 0 of the assignment), `None` for an x.
fn truth(m: &Model, out: SigId, n: usize) -> Vec<Vec<Option<bool>>> {
    use sc_equiv_model::aig::{AigBuilder, Trace, eval};
    use sc_equiv_model::blast::Encoding;
    use sc_equiv_model::rules::Rules;
    use sc_equiv_model::seq::{ClockSpec, clock_nets_with, one_clock};
    let rules = Rules::exact();
    let nets = clock_nets_with(m, &ClockSpec::None, &rules).unwrap();
    let mut ab = AigBuilder::new();
    let blasted = one_clock(m, &nets, Encoding::Dual, &rules, &mut ab).unwrap();
    let bits = blasted.sigs[&out].clone();
    let aig = ab.finish().unwrap();
    (0..1usize << n)
        .map(|a| {
            let ev = eval(
                &aig,
                &Trace {
                    init: vec![false; aig.latches().len()],
                    steps: vec![(0..n).map(|k| a >> k & 1 == 1).collect()],
                },
            );
            bits.iter()
                .map(|x| (!ev.value(0, x.x)).then(|| ev.value(0, x.v)))
                .collect()
        })
        .collect()
}

fn cond() -> Op {
    Op::Mux {
        form: SelectForm::Cond,
    }
}

/// `s = c ? {u & s[bits-2], ..., u & s[0], n} : {n, ..., n}`: the variable `s` is joined
/// through a `Mux` and each field reads the field below. `reverse` lists the nodes backwards,
/// which puts every read of `s` behind the join.
fn join_module(reverse: bool, bits: u32) -> (Module, SigId) {
    join_module_with(reverse, bits, false)
}

/// As `join_module`; with `select` the join is a one-item `Select` instead of a `Mux`.
#[allow(
    clippy::many_single_char_names,
    reason = "the signals of a small circuit"
)]
fn join_module_with(reverse: bool, bits: u32, select: bool) -> (Module, SigId) {
    let mut b = B::new("top");
    let c = b.input("c", 1);
    let u = b.input("u", 1);
    let n = b.input("n", 1);
    let s = b.sig(bits);
    let low = b.sig(bits);
    let alt = b.sig(bits);
    let ands: Vec<SigId> = (1..bits).map(|_| b.sig(1)).collect();
    let slices: Vec<SigId> = (1..bits).map(|_| b.sig(1)).collect();
    let mut nodes: Vec<(Op, Vec<SigId>, SigId)> = Vec::new();
    for k in 1..bits as usize {
        nodes.push((
            Op::Slice {
                lo: u32::try_from(k - 1).unwrap(),
                width: 1,
            },
            vec![s],
            slices[k - 1],
        ));
        nodes.push((Op::And, vec![u, slices[k - 1]], ands[k - 1]));
    }
    let mut parts: Vec<SigId> = ands.iter().rev().copied().collect();
    parts.push(n);
    nodes.push((Op::Concat, parts, low));
    nodes.push((Op::Repl(bits), vec![n], alt));
    if select {
        let label = b.sig(1);
        nodes.push((Op::Const(Bits4::repeat(Bit4::One, 1)), vec![], label));
        nodes.push((
            Op::Select {
                form: SelectForm::Case,
                wild: Vec::new(),
            },
            vec![c, label, low, alt],
            s,
        ));
    } else {
        nodes.push((cond(), vec![c, low, alt], s));
    }
    if reverse {
        nodes.reverse();
    }
    for (op, args, out) in nodes {
        b.node(op, &args, out);
    }
    b.port("s", Dir::Out, s);
    (b.0, s)
}

#[allow(
    clippy::many_single_char_names,
    reason = "the signals of a small circuit"
)]
#[test]
fn a_struct_joined_through_a_mux_is_ordered_by_bit() {
    // s[0] = n and s[1] = c ? u & n : n: acyclic at bit level, cyclic at word level through
    // a node (the `Mux`) that is not wiring.
    let (m, s) = join_module(false, 2);
    let m = model(vec![m]);
    verify(&m).unwrap();
    let t = truth(&m, s, 3);
    for (a, got) in t.iter().enumerate() {
        let (c, u, n) = (a & 1 == 1, a >> 1 & 1 == 1, a >> 2 & 1 == 1);
        assert_eq!(got, &[Some(n), Some(if c { u && n } else { n })], "{a:03b}");
    }
}

#[allow(
    clippy::many_single_char_names,
    reason = "the signals of a small circuit"
)]
#[test]
fn a_chain_of_reads_against_the_node_order_takes_one_copy_per_backward_step() {
    // s[k] = c ? u & s[k - 1] : n, s[0] = n; the nodes in reverse put every read of `s`
    // behind the join, so each field needs its own copy.
    for reverse in [false, true] {
        let (m, s) = join_module(reverse, 4);
        let m = model(vec![m]);
        verify(&m).unwrap();
        let t = truth(&m, s, 3);
        for (a, got) in t.iter().enumerate() {
            let (c, u, n) = (a & 1 == 1, a >> 1 & 1 == 1, a >> 2 & 1 == 1);
            let mut want = vec![Some(n)];
            let mut prev = n;
            for _ in 1..4 {
                prev = if c { u && prev } else { n };
                want.push(Some(prev));
            }
            assert_eq!(got, &want, "reverse {reverse} {a:03b}");
        }
    }
}

#[allow(
    clippy::many_single_char_names,
    reason = "the signals of a small circuit"
)]
#[test]
fn a_bit_loop_through_a_join_is_eqv0303() {
    // s = c ? {u & s[1], n} : {n, n}: bit 1 reads itself. The encoder never sees it; its
    // refusal of a loop of bits is the unit test `unroll_tests` of `seq`.
    let mut b = B::new("top");
    let c = b.input("c", 1);
    let u = b.input("u", 1);
    let n = b.input("n", 1);
    let s = b.sig(2);
    let hi = b.sig(1);
    let g = b.sig(1);
    let low = b.sig(2);
    let alt = b.sig(2);
    b.node(Op::Slice { lo: 1, width: 1 }, &[s], hi);
    b.node(Op::And, &[u, hi], g);
    b.node(Op::Concat, &[g, n], low);
    b.node(Op::Repl(2), &[n], alt);
    b.node(cond(), &[c, low, alt], s);
    b.port("s", Dir::Out, s);
    let d = err(&model(vec![b.0]));
    assert_eq!(d.len(), 1, "{d:#?}");
    assert_eq!(d[0].code(), &EQV0303);
}

#[allow(
    clippy::many_single_char_names,
    reason = "the signals of a small circuit"
)]
#[test]
fn a_struct_joined_through_a_select_is_ordered_by_bit() {
    for reverse in [false, true] {
        let (m, s) = join_module_with(reverse, 3, true);
        let m = model(vec![m]);
        verify(&m).unwrap();
        let t = truth(&m, s, 3);
        for (a, got) in t.iter().enumerate() {
            let (c, u, n) = (a & 1 == 1, a >> 1 & 1 == 1, a >> 2 & 1 == 1);
            let b1 = if c { u && n } else { n };
            let b2 = if c { u && b1 } else { n };
            assert_eq!(
                got,
                &[Some(n), Some(b1), Some(b2)],
                "reverse {reverse} {a:03b}"
            );
        }
    }
}

#[allow(
    clippy::many_single_char_names,
    reason = "the signals of a small circuit"
)]
#[test]
fn a_cycle_through_the_x_rail_of_a_sum_is_still_refused_by_the_encoder() {
    use sc_equiv_model::aig::AigBuilder;
    use sc_equiv_model::blast::Encoding;
    use sc_equiv_model::rules::Rules;
    use sc_equiv_model::seq::{ClockSpec, clock_nets_with, one_clock};
    // sum = {hs, k} + b, l = sum[0], h = !l, s = {h, l}, hs = s[1]: the value of sum[0] reads
    // no high bit, but one x bit makes the whole sum x, so sum.x reads hs.x = h.x = sum.x.
    // `verify` decides on the carry chain of the value and accepts; the encoder must not seed
    // the x rail with a placeholder.
    let mut b = B::new("top");
    let k = b.input("k", 1);
    let addend = b.input("b", 2);
    let hs = b.sig(1);
    let a = b.sig(2);
    let sum = b.sig(2);
    let l = b.sig(1);
    let h = b.sig(1);
    let s = b.sig(2);
    b.node(Op::Slice { lo: 1, width: 1 }, &[s], hs);
    b.node(Op::Concat, &[hs, k], a);
    b.node(Op::Add, &[a, addend], sum);
    b.node(Op::Slice { lo: 0, width: 1 }, &[sum], l);
    b.node(Op::Not, &[l], h);
    b.node(Op::Concat, &[h, l], s);
    b.port("s", Dir::Out, s);
    let m = model(vec![b.0]);
    verify(&m).unwrap();
    let rules = Rules::exact();
    let nets = clock_nets_with(&m, &ClockSpec::None, &rules).unwrap();
    let mut ab = AigBuilder::new();
    let d = one_clock(&m, &nets, Encoding::Dual, &rules, &mut ab).unwrap_err();
    assert_eq!(d.len(), 1, "{d:#?}");
    assert_eq!(d[0].code().as_str(), "EQV0320");
    assert!(
        d[0].message.contains("nodes are in a combinational loop"),
        "{d:#?}"
    );
}
