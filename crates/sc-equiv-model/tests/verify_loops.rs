//! The loop check of the verifier: word cycles through instances, bit cycles, library cell
//! dependencies, bounds and the work of the check.

#![allow(clippy::unwrap_used, reason = "test helpers")]

use sc_api::diag::Diagnostic;
use sc_equiv_model::codes::{EQV0303, EQV0314};
use sc_equiv_model::ir::{
    Bit4, Bits4, CellTarget, ClockGate, Conn, DeclName, Dir, Inst, InstTarget, Latch, Level, Model,
    Module, ModuleId, Node, Op, Port, RegName, SelectForm, Sig, SigId,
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
fn past_the_node_bound_the_check_gives_up_with_eqv0314() {
    let m = model(vec![feedback(1), two_bit("up", false)]);
    let limits = Limits {
        nodes: 1,
        ..Limits::default()
    };
    let d = verify_with(&m, limits).0.unwrap_err();
    assert_eq!(d.len(), 1, "{d:#?}");
    assert_eq!(d[0].code(), &EQV0314);
    assert_eq!(
        d[0].message,
        "module `top`: the loop check passed its bound (a bit graph of more than 1 nodes) and \
         gave up on the cycle through sig 0"
    );
}

#[test]
fn past_the_summary_bound_the_check_gives_up_with_eqv0314() {
    let m = model(vec![feedback(1), two_bit("up", false)]);
    let limits = Limits {
        summary_words: 0,
        ..Limits::default()
    };
    let d = verify_with(&m, limits).0.unwrap_err();
    assert_eq!(d.len(), 1, "{d:#?}");
    assert_eq!(d[0].code(), &EQV0314);
    assert_eq!(
        d[0].message,
        "module `top`: the loop check passed its bound (the summary of module `up` needs more \
         than 0 words) and gave up on the cycle through sig 0"
    );
}

#[test]
fn a_nested_callee_that_overflowed_stops_the_check_of_every_caller() {
    // top -> w1 -> up: the summary of `up` is past its bound, so the one of `w1` is too, and
    // the cycle of `top` is undecided, with the cause named.
    let m = model(vec![feedback(1), wrapper("w1", 2), two_bit("up", false)]);
    let limits = Limits {
        summary_words: 0,
        ..Limits::default()
    };
    let d = verify_with(&m, limits).0.unwrap_err();
    assert_eq!(d.len(), 1, "{d:#?}");
    assert_eq!(d[0].code(), &EQV0314);
    assert_eq!(
        d[0].message,
        "module `top`: the loop check passed its bound (the summary of module `up` needs more \
         than 0 words) and gave up on the cycle through sig 0"
    );
    // Within the bound the same model is accepted.
    assert_eq!(verify(&m), Ok(()));
}

#[test]
fn eqv0314_is_an_error_with_its_one_meaning() {
    let info = sc_equiv_model::codes::CODES
        .iter()
        .find(|c| c.code == EQV0314)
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
        summary_words: u64::MAX,
    };
    assert_eq!(verify_with(&m, limits).0, Ok(()));
    let d = verify_with(&model(vec![feedback(1), two_bit("rot", true)]), limits)
        .0
        .unwrap_err();
    assert_eq!(d[0].code(), &EQV0303);
}

// ---- the cost of a summary ---------------------------------------------------------------

/// A callee with pin wide path `i -> o` (`o = not i`) and pin one-bit pair `pin`, `b` where `b` is pin
/// constant, so that pin top that feeds `b` back into `pin` has pin word cycle without pin bit cycle.
fn wide_callee(width: u32) -> Module {
    let mut b = B::new("wide");
    let i = b.input("i", width);
    let o = b.sig(width);
    b.node(Op::Not, &[i], o);
    b.port("o", Dir::Out, o);
    let pin = b.input("pin", 1);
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
            ("pin", Dir::In, loopback),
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
        work.summary_words >= u64::from(n) && work.summary_words <= 3 * u64::from(n),
        "{work:?}"
    );
}

#[test]
fn sets_of_inner_nodes_are_dropped_when_their_readers_are_done() {
    // `layers` layers of x = x ^ rotate(x) over `width` bits. Near the outputs the nodes reach
    // windows of outputs of different sizes, pin distinct set for every node and layer; only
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
        let pin = b.input("pin", 1);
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
                ("pin", Dir::In, loopback),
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

#[test]
fn a_summary_past_its_word_bound_is_refused_while_it_is_built() {
    // The constant adder has no input bits, so it never makes a class; only the sets that it
    // holds while it is built are large.
    let width = 3000;
    let konst = {
        let mut b = B::new("konst");
        let loopback = b.sig(width);
        b.node(Op::Const(Bits4::from_u64(width, 5)), &[], loopback);
        let sum = b.sig(width);
        b.node(Op::Add, &[loopback, loopback], sum);
        b.port("o", Dir::Out, sum);
        let pin = b.input("a", 1);
        let _ = pin;
        let out = b.sig(1);
        b.node(Op::Const(Bits4::repeat(Bit4::Zero, 1)), &[], out);
        b.port("b", Dir::Out, out);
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
                ("o", Dir::Out, o),
                ("a", Dir::In, loopback),
                ("b", Dir::Out, loopback),
            ],
        );
        b.port("o", Dir::Out, o);
        model(vec![b.0, konst])
    };
    assert_eq!(verify(&top), Ok(()));
    let limits = Limits {
        summary_words: 10_000,
        ..Limits::default()
    };
    let d = verify_with(&top, limits).0.unwrap_err();
    assert_eq!(d.len(), 1, "{d:#?}");
    assert_eq!(d[0].code(), &EQV0314);
    assert_eq!(
        d[0].message,
        "module `top`: the loop check passed its bound (the summary of module `konst` needs \
         more than 10000 words) and gave up on the cycle through sig 0"
    );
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

/// The model must have a loop (`true`, with EQV0303 only) or none.
fn check(m: &Model, loops: bool, what: &str) {
    match verify(m) {
        Ok(()) => assert!(!loops, "{what}: expected a loop, got none"),
        Err(d) => {
            assert!(loops, "{what}: expected no loop, got {d:#?}");
            assert!(d.iter().all(|x| *x.code() == EQV0303), "{what}: {d:#?}");
        }
    }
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
            check(&m, loops, &format!("{name} hi {hi:?} lo {lo:?}"));
        }
    }
}

#[test]
fn variable_shifts_read_the_bits_on_their_side_and_the_amount() {
    // Shl: result bit j reads bits 0 to j. Shr and AShr: bits j up.
    for (name, op, loop_wire, free_wire) in [
        ("shl", Op::Shl, (None, Some(1)), (Some(0), None)),
        ("shr", Op::Shr, (Some(0), None), (None, Some(1))),
        ("ashr", Op::AShr, (Some(0), None), (None, Some(1))),
    ] {
        for ((hi, lo), loops) in [(loop_wire, true), (free_wire, false)] {
            let m = fed_back(2, |b, o| {
                let x = wire(b, o, hi, lo);
                let amt = b.input("amt", 1);
                let fb = b.sig(2);
                b.node(op.clone(), &[x, amt], fb);
                fb
            });
            check(&m, loops, &format!("{name} variable hi {hi:?} lo {lo:?}"));
        }
        // The amount is read: o[1] is the amount of a shift of a constant.
        let m = fed_back(2, |b, o| {
            let x = konst(b, 2, 1);
            let amt = bit(b, o, 1);
            let fb = b.sig(2);
            b.node(op.clone(), &[x, amt], fb);
            fb
        });
        check(&m, true, &format!("{name} amount"));
    }
}

#[test]
fn constant_shifts_read_one_bit() {
    // (op, wire that loops, wire that does not): a shift by the constant 1.
    type Wire = (Option<u32>, Option<u32>);
    let cases: [(&str, Op, Vec<Wire>, Vec<Wire>); 3] = [
        (
            "shl",
            Op::Shl,
            vec![(None, Some(1))],
            vec![(Some(0), None), (Some(1), None)],
        ),
        (
            "shr",
            Op::Shr,
            vec![(Some(0), None)],
            vec![(None, Some(0)), (None, Some(1))],
        ),
        (
            "ashr",
            Op::AShr,
            vec![(Some(1), None)],
            vec![(None, Some(1)), (None, Some(0))],
        ),
    ];
    for (name, op, looping, free) in cases {
        for (wires, loops) in [(looping, true), (free, false)] {
            for (hi, lo) in wires {
                let m = fed_back(2, |b, o| {
                    let x = wire(b, o, hi, lo);
                    let amt = konst(b, 2, 1);
                    let fb = b.sig(2);
                    b.node(op.clone(), &[x, amt], fb);
                    fb
                });
                check(&m, loops, &format!("{name} const hi {hi:?} lo {lo:?}"));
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
        check(&m, loops, &format!("ext signed {signed}"));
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
    check(
        &fed_back(2, |b, o| {
            let (sel, x, y) = sel_o(b, o);
            mux(b, sel, x, y)
        }),
        true,
        "mux select",
    );
    // Each data operand, bit for bit.
    check(
        &fed_back(2, |b, o| {
            let (sel, y) = (konst(b, 1, 1), konst(b, 2, 2));
            mux(b, sel, o, y)
        }),
        true,
        "mux then",
    );
    check(
        &fed_back(2, |b, o| {
            let (sel, x) = (konst(b, 1, 1), konst(b, 2, 2));
            mux(b, sel, x, o)
        }),
        true,
        "mux else",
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
        check(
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
    check(
        &fed_back(2, |b, o| {
            let en = bit(b, o, 1);
            let d = konst(b, 2, 1);
            tri(b, en, d)
        }),
        true,
        "tristate enable",
    );
    check(
        &fed_back(2, |b, o| {
            let en = konst(b, 1, 1);
            tri(b, en, o)
        }),
        true,
        "tristate data",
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
    check(&m(None, Some(2)), true, "repl loop");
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
    check(
        &fed_back(1, |b, o| {
            let (en, te) = (konst(b, 1, 1), konst(b, 1, 0));
            gate(b, o, en, te)
        }),
        true,
        "clock gate clock",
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
