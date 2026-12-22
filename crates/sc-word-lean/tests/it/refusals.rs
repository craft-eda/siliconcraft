//! The refusals of the export: one case for each code, with the message that names the module and
//! the construct, and the cases that must not be refused.

use sc_api::diag::Diagnostic;
use sc_word::{OpKind, OpSpec, WordIr};
use sc_word_lean::{export, export_text};

use super::cases::two_clocks;

/// The diagnostics of an export that must fail: (code, message) of each.
fn refused(text: &str, top: &str) -> Vec<(String, String)> {
    match export_text(text, "case.sw", top) {
        Ok((lean, _)) => panic!("the export of {top} did not fail:\n{lean}"),
        Err(ds) => ds
            .iter()
            .map(|d| (d.code().as_str().to_owned(), d.message.clone()))
            .collect(),
    }
}

/// The only diagnostic of a refusal, with its code checked.
fn one(text: &str, top: &str, code: &str) -> String {
    let ds = refused(text, top);
    assert_eq!(ds.len(), 1, "{ds:#?}");
    assert_eq!(ds[0].0, code, "{ds:#?}");
    ds[0].1.clone()
}

fn must_have(msg: &str, parts: &[&str]) {
    for p in parts {
        assert!(msg.contains(p), "{msg:?} lacks {p:?}");
    }
}

const LIB: &str = "sc.word 1\nlibrary \"cell\" {\n  %0 = input \"a\" : i1\n  %1 = output \"y\" : i1\n}\nmodule \"t\" {\n  %0 = input \"a\" : i1\n  %1 = inst \"cell\" \"u\" (%0) : i1\n  output \"y\" %1\n}\n";

#[test]
fn a_top_that_is_no_module_with_a_body_is_wln0001() {
    must_have(&one(LIB, "nope", "WLN0001"), &["\"nope\"", "top"]);
    must_have(&one(LIB, "cell", "WLN0001"), &["\"cell\""]);
}

#[test]
fn a_clock_gate_is_wln0002() {
    let gate = "sc.word 1\nmodule \"g\" {\n  %0 = input \"clk\" : i1\n  %1 = input \"en\" : i1\n  %2 = const 0x0 : i1\n  %3 = clock_gate \"cg\" %0, %1, %2 : i1\n  %4 = reg \"q\" %3, %1 : i1\n  output \"y\" %4\n}\n";
    must_have(
        &one(gate, "g", "WLN0002"),
        &["module \"g\"", "clock_gate", "wval#3"],
    );
}

/// The callee `y` is `a` shifted left by 4, and the parent feeds `y` into `a`: a loop through the
/// instance at the level of the ports (`y` reads `a`) that no bit takes part in.
const PORT_LOOP: &str = "sc.word 1\n\
    module \"lp_sub\" {\n  %0 = input \"a\" : i8\n  %1 = const 0x4 : i8\n  %2 = shl %0, %1 : i8\n  output \"y\" %2\n}\n\
    module \"lp_top\" {\n  %0 = input \"x\" : i8\n  %1 = inst \"lp_sub\" \"u\" (%3) : i8\n  %2 = const 0x4 : i8\n  \
    %4 = shl %1, %2 : i8\n  %3 = or %0, %4 : i8\n  output \"o\" %1\n}\n";

#[test]
fn a_loop_through_an_instance_that_no_split_breaks_is_wln0003_and_a_bit_cycle_is_the_readers() {
    let msg = one(PORT_LOOP, "lp_top", "WLN0003");
    must_have(&msg, &["module \"lp_top\"", "combinational cycle", "inst"]);
    // A cycle of bits never reaches the export: the reader (the verifier) refuses the text.
    let bits = "sc.word 1\nmodule \"bc\" {\n  %0 = input \"x\" : i8\n  %1 = add %0, %2 : i8\n  %2 = not %1 : i8\n  output \"o\" %2\n}\n";
    let ds = refused(bits, "bc");
    assert_eq!(ds[0].0, "WRD0104", "{ds:#?}");
}

#[test]
fn an_inout_port_is_wln0004() {
    let text = "sc.word 1\nmodule \"io_top\" {\n  %0 = input \"a\" : i1\n  output \"y\" %0\n  inout \"p\" : i1\n  attach \"p\" port \"p\" 0..1\n}\n";
    must_have(
        &one(text, "io_top", "WLN0004"),
        &["module \"io_top\"", "inout"],
    );
}

#[test]
fn an_instance_of_a_library_module_is_wln0005() {
    must_have(
        &one(LIB, "t", "WLN0005"),
        &["module \"t\"", "instance \"u\"", "library module \"cell\""],
    );
}

#[test]
fn more_than_one_clock_is_wln0006_also_for_the_two_edges_of_one_port() {
    let msg = one(two_clocks(), "tc_top", "WLN0006");
    must_have(
        &msg,
        &[
            "module \"tc_top\"",
            "2 clocks",
            "input \"ck0\"",
            "input \"ck1\"",
        ],
    );
    // The inverse of a port is its other edge.
    let edges = "sc.word 1\nmodule \"ed\" {\n  %0 = input \"ck\" : i1\n  %1 = input \"d\" : i8\n  \
        %2 = reg \"p[7:0]\" %0, %1 : i8\n  %3 = not %0 : i1\n  %4 = reg \"n[7:0]\" %3, %2 : i8\n  output \"y\" %4\n}\n";
    let msg = one(edges, "ed", "WLN0006");
    must_have(
        &msg,
        &["2 clocks", "input \"ck\"", "the inverse of input \"ck\""],
    );
    // Two inverses are the port; the inverse used by every register is one clock.
    let twice = "sc.word 1\nmodule \"nn\" {\n  %0 = input \"ck\" : i1\n  %1 = input \"d\" : i8\n  \
        %2 = reg \"p[7:0]\" %0, %1 : i8\n  %3 = not %0 : i1\n  %4 = not %3 : i1\n  %5 = reg \"n[7:0]\" %4, %2 : i8\n  output \"y\" %5\n}\n";
    export_text(twice, "nn.sw", "nn").unwrap_or_else(|d| panic!("{d:#?}"));
    let falling = "sc.word 1\nmodule \"fl\" {\n  %0 = input \"ck\" : i1\n  %1 = input \"d\" : i8\n  \
        %2 = not %0 : i1\n  %3 = reg \"p[7:0]\" %2, %1 : i8\n  %4 = reg \"n[7:0]\" %2, %3 : i8\n  output \"y\" %4\n}\n";
    export_text(falling, "fl.sw", "fl").unwrap_or_else(|d| panic!("{d:#?}"));
}

#[test]
fn two_clocks_are_found_where_instance_names_are_alike() {
    // `a` holds `b`, and the top has an instance `a/b` too: the registers of the two leaves are on
    // two ports, not on one clock because their joined names agree.
    let text = "sc.word 1\n\
        module \"leaf\" {\n  %0 = input \"c\" : i1\n  %1 = input \"d\" : i8\n  %2 = reg \"q[7:0]\" %0, %1 : i8\n  output \"y\" %2\n}\n\
        module \"mid\" {\n  %0 = input \"c\" : i1\n  %1 = input \"d\" : i8\n  %2 = inst \"leaf\" \"b\" (%0, %1) : i8\n  output \"y\" %2\n}\n\
        module \"top\" {\n  %0 = input \"ck0\" : i1\n  %1 = input \"ck1\" : i1\n  %2 = input \"d\" : i8\n  \
        %3 = inst \"mid\" \"a\" (%0, %2) : i8\n  %4 = inst \"leaf\" \"a/b\" (%1, %2) : i8\n  %5 = xor %3, %4 : i8\n  output \"y\" %5\n}\n";
    must_have(
        &one(text, "top", "WLN0006"),
        &["2 clocks", "\"ck0\"", "\"ck1\""],
    );
}

#[test]
fn every_latch_is_wln0007_also_one_on_a_loop() {
    let text = "sc.word 1\nmodule \"lt\" {\n  %0 = input \"en\" : i1\n  %1 = input \"d\" : i8\n  \
        %2 = latch \"l[7:0]\" %0, %1 : i8\n  output \"y\" %2\n}\n";
    must_have(
        &one(text, "lt", "WLN0007"),
        &["module \"lt\"", "latch \"l[7:0]\""],
    );
    // A latch that feeds itself is a loop of the word graph only if a latch had an edge: it is
    // a latch, not a cycle.
    let looped = "sc.word 1\nmodule \"ll\" {\n  %0 = input \"en\" : i1\n  %1 = latch \"l[7:0]\" %0, %2 : i8\n  \
        %2 = not %1 : i8\n  output \"y\" %2\n}\n";
    must_have(
        &one(looped, "ll", "WLN0007"),
        &["module \"ll\"", "latch \"l[7:0]\""],
    );
}

fn reg_clocked_by(clock_ops: &str) -> String {
    format!(
        "sc.word 1\nmodule \"k\" {{\n  %0 = input \"d\" : i8\n  %1 = input \"a\" : i1\n  %2 = input \"b\" : i1\n{clock_ops}  \
         %9 = reg \"q[7:0]\" %3, %0 : i8\n  output \"y\" %9\n}}\n"
    )
}

#[test]
fn a_clock_that_is_no_top_input_is_wln0008_and_the_message_names_register_and_root() {
    for (ops, root) in [
        ("  %3 = const 0x1 : i1\n", "const"),
        ("  %3 = undef : i1\n", "undef"),
        ("  %3 = and %1, %2 : i1\n", "and"),
    ] {
        let msg = one(&reg_clocked_by(ops), "k", "WLN0008");
        must_have(
            &msg,
            &["module \"k\"", "register \"q[7:0]\"", "wval#3", root],
        );
    }
}

#[test]
fn a_clock_made_inside_a_callee_or_tied_off_by_the_parent_is_wln0008() {
    let divided = "sc.word 1\n\
        module \"dv\" {\n  %0 = input \"c\" : i1\n  %1 = input \"d\" : i8\n  %2 = reg \"s\" %0, %3 : i1\n  %3 = not %2 : i1\n  \
        %4 = reg \"q[7:0]\" %2, %1 : i8\n  output \"y\" %4\n}\n\
        module \"dv_top\" {\n  %0 = input \"ck\" : i1\n  %1 = input \"d\" : i8\n  %2 = inst \"dv\" \"u\" (%0, %1) : i8\n  output \"y\" %2\n}\n";
    let msg = one(divided, "dv_top", "WLN0008");
    must_have(
        &msg,
        &["module \"dv\"", "register \"q[7:0]\"", "(a word.reg)"],
    );
    let tied = "sc.word 1\n\
        module \"tc\" {\n  %0 = input \"c\" : i1\n  %1 = input \"d\" : i8\n  %2 = reg \"q[7:0]\" %0, %1 : i8\n  output \"y\" %2\n}\n\
        module \"tc_top\" {\n  %0 = input \"d\" : i8\n  %1 = const 0x0 : i1\n  %2 = inst \"tc\" \"u\" (%1, %0) : i8\n  output \"y\" %2\n}\n";
    let msg = one(tied, "tc_top", "WLN0008");
    must_have(
        &msg,
        &["module \"tc_top\"", "instance \"u\"", "\"tc\"", "const"],
    );
}

#[test]
fn an_undef_read_twice_is_wln0009() {
    let text = "sc.word 1\nmodule \"ud\" {\n  %0 = input \"a\" : i8\n  %1 = undef : i8\n  %2 = add %1, %0 : i8\n  \
        %3 = xor %1, %0 : i8\n  output \"y\" %2\n  output \"z\" %3\n}\n";
    must_have(
        &one(text, "ud", "WLN0009"),
        &["word.undef", "2 uses, not 1"],
    );
}

#[test]
#[allow(
    clippy::many_single_char_names,
    reason = "module m, ops a and u, values y and z"
)]
fn an_ir_that_the_verifier_would_not_accept_is_wln0010() {
    // A module that instantiates itself: the text reader refuses it, so the IR is built by hand.
    let mut ir = WordIr::new();
    let m = ir.add_module("rec").unwrap_or_else(|d| panic!("{d:?}"));
    let a = ir
        .add_op(
            m,
            OpSpec::Input {
                name: "a",
                width: 8,
            },
            None,
            None,
        )
        .unwrap_or_else(|d| panic!("{d:?}"));
    let av = sc_word::ValueId::new(ir.op_results(a).start);
    ir.add_op(
        m,
        OpSpec::Output {
            name: "y",
            value: av,
        },
        None,
        None,
    )
    .unwrap_or_else(|d| panic!("{d:?}"));
    let u = ir
        .add_op(
            m,
            OpSpec::Inst {
                callee: m,
                name: "u",
                args: &[av],
            },
            None,
            None,
        )
        .unwrap_or_else(|d| panic!("{d:?}"));
    assert_eq!(ir.op_kind(u), OpKind::Inst);
    let y = sc_word::ValueId::new(ir.op_results(u).start);
    ir.add_op(
        m,
        OpSpec::Output {
            name: "z",
            value: y,
        },
        None,
        None,
    )
    .unwrap_or_else(|d| panic!("{d:?}"));
    let ds: Vec<Diagnostic> = export(&ir, "rec").unwrap_err();
    assert!(ds.iter().any(|d| d.code().as_str() == "WLN0010"), "{ds:#?}");
    let d = ds.iter().find(|d| d.code().as_str() == "WLN0010");
    must_have(
        &d.map(|d| d.message.clone()).unwrap_or_default(),
        &["module \"rec\"", "instantiates \"rec\"", "recursive"],
    );
}

#[test]
fn the_warnings_of_the_verifier_come_back_with_the_text() {
    let text = "sc.word 1\nmodule \"oh\" {\n  %0 = input \"a\" : i8\n  %1 = const 0x3 : i2\n  \
        %2 = onehot_mux %1, %0, %0 : i8\n  output \"y\" %2\n}\n";
    let (lean, notes) = export_text(text, "oh.sw", "oh").unwrap_or_else(|d| panic!("{d:#?}"));
    assert!(lean.contains("namespace «oh»"), "{lean}");
    let w: Vec<_> = notes
        .iter()
        .filter(|d| d.code().as_str() == "WRD0111")
        .collect();
    assert_eq!(w.len(), 1, "{notes:#?}");
    assert!(w[0].message.contains("one-hot"), "{}", w[0].message);
}
