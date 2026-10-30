//! The loop check of the verifier: word cycles through instances, bit cycles, library cell
//! dependencies, bounds and the work of the check.

#![allow(clippy::unwrap_used, reason = "test helpers")]

use sc_api::diag::Diagnostic;
use sc_equiv_model::codes::EQV0303;
use sc_equiv_model::ir::{
    Bit4, Bits4, CellTarget, Conn, DeclName, Dir, Inst, InstTarget, Model, Module, ModuleId, Node,
    Op, Port, Sig, SigId,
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
            name: name.to_owned(),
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
fn a_cycle_without_instances_stays_a_word_loop_even_when_no_bit_depends_on_itself() {
    // low = slice word, 0 : i1 and word = concat low, zero : i2 is a cycle of the word graph.
    let mut b = B::new("top");
    let zero = b.sig(1);
    let low = b.sig(1);
    let word = b.sig(2);
    b.node(Op::Slice { lo: 0, width: 1 }, &[word], low);
    b.node(Op::Concat, &[low, zero], word);
    b.node(Op::Const(Bits4::repeat(Bit4::Zero, 1)), &[], zero);
    b.port("word", Dir::Out, word);
    let d = err(&model(vec![b.0]));
    assert_eq!(d.len(), 1, "{d:#?}");
    assert_eq!(d[0].code(), &EQV0303);
    assert_eq!(
        d[0].message,
        "module `top`: combinational loop through sig 1, sig 2"
    );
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
    assert_eq!(
        verify(&cell_feedback(
            CellTarget::new("dff").with_dep("out", &["nope"])
        )),
        Ok(())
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
fn past_the_node_bound_the_word_cycle_is_reported() {
    let m = model(vec![feedback(1), two_bit("up", false)]);
    let limits = Limits {
        nodes: 1,
        ..Limits::default()
    };
    let d = verify_with(&m, limits).0.unwrap_err();
    assert_eq!(d.len(), 1, "{d:#?}");
    assert_eq!(d[0].code(), &EQV0303);
    assert_eq!(
        d[0].message,
        "module `top`: combinational loop through sig 0 (the bit graph is past its bound, so \
         the loop is refused at word level)"
    );
}

#[test]
fn past_the_summary_bound_a_callee_reads_every_input_in_every_output() {
    let m = model(vec![feedback(1), two_bit("up", false)]);
    let limits = Limits {
        summary_words: 0,
        ..Limits::default()
    };
    let d = verify_with(&m, limits).0.unwrap_err();
    assert_eq!(d.len(), 1, "{d:#?}");
    assert_eq!(d[0].code(), &EQV0303);
    assert!(d[0].message.contains("bits sig 0[0]"), "{}", d[0].message);
}
