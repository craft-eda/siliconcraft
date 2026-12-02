//! Tests of the cycle search by bit: a struct-like port that carries two fields, an instance
//! that maps one field to the other, and a parent that feeds the output field back to the
//! input of another field.

#![allow(
    clippy::many_single_char_names,
    reason = "literals and ids read best as a, b, c, m, n"
)]

use super::{Ctx, Graph, Sink, run};
use crate::{Bits, OpId, OpKind, OpSpec, ValueId, WModuleId, WordIr};

pub(super) fn val(ir: &WordIr, op: OpId) -> ValueId {
    ValueId::new(ir.op_results(op).start)
}

pub(super) fn add(ir: &mut WordIr, m: WModuleId, spec: OpSpec<'_>) -> ValueId {
    let op = ir.add_op(m, spec, None, None).unwrap();
    val(ir, op)
}

pub(super) fn nary(ir: &mut WordIr, m: WModuleId, kind: OpKind, args: &[ValueId]) -> ValueId {
    add(ir, m, OpSpec::Nary { kind, args })
}

pub(super) fn extract(ir: &mut WordIr, m: WModuleId, a: ValueId, low: u32) -> ValueId {
    add(ir, m, OpSpec::Extract { a, low, width: 1 })
}

/// A module with input `x` (2 bits, field `hi` is bit 1, field `lo` is bit 0) and output `y`
/// (2 bits) whose field `hi` is `x.lo` (or `x.lo ^ x.hi` with `real`) and whose `lo` is 0.
pub(super) fn callee(ir: &mut WordIr, name: &str, real: bool) -> WModuleId {
    let c = ir.add_module(name).unwrap();
    let x = add(
        ir,
        c,
        OpSpec::Input {
            name: "x",
            width: 2,
        },
    );
    let lo = extract(ir, c, x, 0);
    let hi = if real {
        let h = extract(ir, c, x, 1);
        nary(ir, c, OpKind::Xor, &[lo, h])
    } else {
        lo
    };
    let zero = Bits::from_u64(1, 0).unwrap();
    let z = add(ir, c, OpSpec::Const(&zero));
    let y = nary(ir, c, OpKind::Concat, &[hi, z]);
    add(
        ir,
        c,
        OpSpec::Output {
            name: "y",
            value: y,
        },
    );
    c
}

/// A parent with input `a` and a ring through `n` instances of `c`: the `hi` field of the
/// output of each is the `hi` field of the input of the next, and `a` is the `lo` field.
pub(super) fn ring(ir: &mut WordIr, c: WModuleId, n: usize) -> WModuleId {
    let m = ir.add_module("top").unwrap();
    let a = add(
        ir,
        m,
        OpSpec::Input {
            name: "a",
            width: 1,
        },
    );
    let first = nary(ir, m, OpKind::Concat, &[a, a]);
    let mut x = first;
    let mut feed = Vec::new();
    for _ in 0..n {
        let spec = OpSpec::Inst {
            callee: c,
            name: "u",
            args: &[x],
        };
        let inst = ir.add_op(m, spec, None, None).unwrap();
        let y = val(ir, inst);
        let hi = extract(ir, m, y, 1);
        x = nary(ir, m, OpKind::Concat, &[hi, a]);
        feed.push(x);
    }
    // The first instance reads the last field.
    let cat = ir.value_op(first);
    let back = extract_of_last(ir, m, &feed);
    ir.set_arg(cat, 0, back).unwrap();
    add(
        ir,
        m,
        OpSpec::Output {
            name: "o",
            value: x,
        },
    );
    m
}

fn extract_of_last(ir: &mut WordIr, m: WModuleId, feed: &[ValueId]) -> ValueId {
    let last = *feed.last().unwrap();
    extract(ir, m, last, 1)
}

/// The cycle diagnostics of the whole IR, and whether the word graph of any module has a cycle.
pub(super) fn run_cycles(ir: &WordIr) -> (Vec<String>, bool) {
    let ctx = Ctx::new(ir);
    let mut sink = Sink::default();
    run(&ctx, &mut sink, true, Graph::summary);
    let msgs = sink
        .finish()
        .iter()
        .filter(|d| d.code().as_str() == "WRD0104")
        .map(|d| d.message.clone())
        .collect();
    let (order, _) = super::hierarchy(&ctx, &mut Sink::default());
    let mut word = false;
    let mut summaries = vec![None; ctx.mods as usize];
    for m in order {
        let g = Graph::build(&ctx, m, &summaries);
        word |= g.find_cycle().is_some();
        summaries[m as usize] = Some(g.summary(&ctx, m));
    }
    (msgs, word)
}

#[test]
fn fields_of_a_port_that_do_not_loop_are_not_a_cycle() {
    let mut ir = WordIr::new();
    let c = callee(&mut ir, "c", false);
    ring(&mut ir, c, 1);
    let (msgs, word) = run_cycles(&ir);
    assert!(word, "the word graph merges the fields and has a cycle");
    assert!(msgs.is_empty(), "{msgs:?}");
}

#[test]
fn two_instances_in_a_ring_of_fields_are_not_a_cycle() {
    let mut ir = WordIr::new();
    let c = callee(&mut ir, "c", false);
    ring(&mut ir, c, 2);
    let (msgs, word) = run_cycles(&ir);
    assert!(word);
    assert!(msgs.is_empty(), "{msgs:?}");
}

#[test]
fn a_field_that_reaches_itself_through_an_instance_is_a_cycle() {
    let mut ir = WordIr::new();
    let c = callee(&mut ir, "c", true);
    ring(&mut ir, c, 1);
    let (msgs, _) = run_cycles(&ir);
    assert_eq!(msgs.len(), 1, "{msgs:?}");
    assert!(
        msgs[0].starts_with("combinational cycle in top: "),
        "{msgs:?}"
    );
    // The cycle passes the instance, the extract of its output and the concatenation.
    let ops = msgs[0].split(": ").nth(1).unwrap().split(", ").count();
    assert!(ops >= 3, "{msgs:?}");
}

#[test]
fn a_cycle_through_a_nested_instance_is_found() {
    for (real, expect) in [(false, 0), (true, 1)] {
        let mut ir = WordIr::new();
        let c = callee(&mut ir, "c", real);
        // A wrapper that only instantiates the callee.
        let w = ir.add_module("w").unwrap();
        let x = add(
            &mut ir,
            w,
            OpSpec::Input {
                name: "x",
                width: 2,
            },
        );
        let spec = OpSpec::Inst {
            callee: c,
            name: "u",
            args: &[x],
        };
        let inst = ir.add_op(w, spec, None, None).unwrap();
        let y = val(&ir, inst);
        add(
            &mut ir,
            w,
            OpSpec::Output {
                name: "y",
                value: y,
            },
        );
        ring(&mut ir, w, 1);
        let (msgs, _) = run_cycles(&ir);
        assert_eq!(msgs.len(), expect, "real={real}: {msgs:?}");
    }
}

#[test]
fn an_op_that_mixes_bits_keeps_the_cycle() {
    // y.hi = x.lo + x.lo is arithmetic, so every bit of the result reads every bit of the
    // operands, but the loop through `x.hi` is still absent: the ring must stay acyclic.
    let mut ir = WordIr::new();
    let c = ir.add_module("c").unwrap();
    let x = add(
        &mut ir,
        c,
        OpSpec::Input {
            name: "x",
            width: 2,
        },
    );
    let lo = extract(&mut ir, c, x, 0);
    let sum = nary(&mut ir, c, OpKind::Add, &[lo, lo]);
    let zero = Bits::from_u64(1, 0).unwrap();
    let z = add(&mut ir, c, OpSpec::Const(&zero));
    let y = nary(&mut ir, c, OpKind::Concat, &[sum, z]);
    add(
        &mut ir,
        c,
        OpSpec::Output {
            name: "y",
            value: y,
        },
    );
    ring(&mut ir, c, 1);
    let (msgs, _) = run_cycles(&ir);
    assert!(msgs.is_empty(), "{msgs:?}");

    // An add of both fields closes the loop.
    let mut ir = WordIr::new();
    let c = ir.add_module("c").unwrap();
    let x = add(
        &mut ir,
        c,
        OpSpec::Input {
            name: "x",
            width: 2,
        },
    );
    let sum = nary(&mut ir, c, OpKind::Add, &[x, x]);
    let hi = extract(&mut ir, c, sum, 1);
    let z = add(&mut ir, c, OpSpec::Const(&zero));
    let y = nary(&mut ir, c, OpKind::Concat, &[hi, z]);
    add(
        &mut ir,
        c,
        OpSpec::Output {
            name: "y",
            value: y,
        },
    );
    ring(&mut ir, c, 1);
    let (msgs, _) = run_cycles(&ir);
    assert_eq!(msgs.len(), 1, "{msgs:?}");
}

/// Two modules with a struct port each, in a ring through the parent and combinational in
/// both directions: the buffer reads `z_in` bit `z_reads` into `z_out.empty` (bit 1), the
/// scheduler drives `s_out` bit `s_drives` from `s_in.empty`. The ring is a cycle of bits
/// exactly when the field that the scheduler drives is the one that the buffer reads.
fn two_way(z_reads: u32, s_drives: u32) -> usize {
    let mut ir = WordIr::new();
    let zero = Bits::from_u64(1, 0).unwrap();
    let z = ir.add_module("buffer").unwrap();
    let z_in = add(
        &mut ir,
        z,
        OpSpec::Input {
            name: "z_in",
            width: 2,
        },
    );
    let r = extract(&mut ir, z, z_in, z_reads);
    let empty = nary(&mut ir, z, OpKind::Not, &[r]);
    let c0 = add(&mut ir, z, OpSpec::Const(&zero));
    let z_out = nary(&mut ir, z, OpKind::Concat, &[empty, c0]);
    add(
        &mut ir,
        z,
        OpSpec::Output {
            name: "z_out",
            value: z_out,
        },
    );

    let s = ir.add_module("scheduler").unwrap();
    let s_in = add(
        &mut ir,
        s,
        OpSpec::Input {
            name: "s_in",
            width: 2,
        },
    );
    let e = extract(&mut ir, s, s_in, 1);
    let c0 = add(&mut ir, s, OpSpec::Const(&zero));
    let parts = if s_drives == 1 { [e, c0] } else { [c0, e] };
    let s_out = nary(&mut ir, s, OpKind::Concat, &parts);
    add(
        &mut ir,
        s,
        OpSpec::Output {
            name: "s_out",
            value: s_out,
        },
    );

    let t = ir.add_module("top").unwrap();
    let a = add(
        &mut ir,
        t,
        OpSpec::Input {
            name: "a",
            width: 1,
        },
    );
    let hold = nary(&mut ir, t, OpKind::Concat, &[a, a]);
    let zi = ir
        .add_op(
            t,
            OpSpec::Inst {
                callee: z,
                name: "z",
                args: &[hold],
            },
            None,
            None,
        )
        .unwrap();
    let fl = val(&ir, zi);
    let si = ir
        .add_op(
            t,
            OpSpec::Inst {
                callee: s,
                name: "s",
                args: &[fl],
            },
            None,
            None,
        )
        .unwrap();
    let cn = val(&ir, si);
    ir.set_arg(zi, 0, cn).unwrap();
    add(
        &mut ir,
        t,
        OpSpec::Output {
            name: "o",
            value: fl,
        },
    );
    let (msgs, word) = run_cycles(&ir);
    assert!(word, "the word graph merges the fields");
    msgs.len()
}

#[test]
fn struct_ports_in_both_directions_decide_by_field() {
    assert_eq!(two_way(0, 1), 0, "different fields");
    assert_eq!(two_way(1, 0), 0, "different fields");
    assert_eq!(two_way(1, 1), 1, "the same field is a real loop");
    assert_eq!(two_way(0, 0), 1, "the same field is a real loop");
}

#[test]
fn an_arbiter_like_port_where_every_output_reads_every_input_stays_a_loop() {
    // y[1] = y[0] = x[0] | x[1], as the grant vector of an arbiter reads all requests. The
    // parent feeds y[1] to x[1], so x[1] reads itself through the instance.
    let mut ir = WordIr::new();
    let c = ir.add_module("arb").unwrap();
    let x = add(
        &mut ir,
        c,
        OpSpec::Input {
            name: "x",
            width: 2,
        },
    );
    let (x0, x1) = (extract(&mut ir, c, x, 0), extract(&mut ir, c, x, 1));
    let any = nary(&mut ir, c, OpKind::Or, &[x0, x1]);
    let y = nary(&mut ir, c, OpKind::Concat, &[any, any]);
    add(
        &mut ir,
        c,
        OpSpec::Output {
            name: "y",
            value: y,
        },
    );
    ring(&mut ir, c, 1);
    let (msgs, word) = run_cycles(&ir);
    assert!(word);
    assert_eq!(msgs.len(), 1, "{msgs:?}");
}
