//! The pass `expand_shiftx`: the sweeps that text cannot say (the mechanical form and the output
//! against the reference evaluator for every start, the exact record lists, the fixpoint of
//! `canonicalize{undef=false}`, the thread count), the messages of its codes and the knob. The
//! one-rule cases are in `tests/passes/expand_shiftx/`.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::cast_possible_truncation,
    clippy::many_single_char_names,
    reason = "tests; a is the operand, s the start, n the result width"
)]

use std::fmt::Write as _;

use craft_pass::Pass as _;
use craft_word::select_form::tree_is_smaller;
use craft_word::{
    Anchor, Bits, Evaluator, Leaf, OpKind, OpSpec, TermBuilder, UndefValue, ValueId, WordIr,
    refines,
};
use sc_synth::expand_array_get::fold_opts;
use sc_synth::expand_shiftx::{MAX_CHAIN, MechShape, mech};
use sc_synth::host::{Mutation, WordText, host_env, run_word};
use sc_synth::{ExpandShiftx, ShiftxFault, WordSubject};

/// The text of a module with an operand of `wa` bits, a start of `ws` bits and the extract of
/// `n` bits, anchor 0.
fn text(wa: u32, ws: u32, n: u32) -> String {
    format!(
        "sc.word 1\nmodule \"top\" {{\n  %0 = input \"a\" : i{wa}\n  %1 = input \"s\" : i{ws}\n  %2 = shiftx %0, %1 : i{n} anchor 0\n  output \"o\" %2\n}}\n"
    )
}

fn run(text: &str, pipeline: &str) -> WordText {
    let mut t = WordText::read(text, "case").unwrap();
    run_word(&mut t, pipeline, None).unwrap();
    t
}

fn rand(state: &mut u64) -> u64 {
    *state = state
        .wrapping_mul(6_364_136_223_846_793_005)
        .wrapping_add(1_442_695_040_888_963_407);
    *state >> 33
}

/// The first output and the op's value of `ir` for the input values `free`, by the evaluator.
fn value_of(ir: &WordIr, free: &[(ValueId, Bits)], v: ValueId) -> craft_word::Val {
    let m = ir.modules()[0];
    let eval = Evaluator::new(ir, m).unwrap();
    let vals = eval.eval(free).unwrap();
    vals.iter().find(|(id, _)| *id == v).unwrap().1.clone()
}

// ---- I1: the mechanical form against the evaluator ---------------------------------------------

#[test]
fn the_mechanical_form_refines_the_op_for_every_start() {
    let mut state = 5;
    for wa in 1..=10u32 {
        for ws in [1u32, 2, 3, 4, 5, 6, 40] {
            for n in [1u32, 2, 3, 6] {
                let mut ir = WordIr::new();
                let m = ir.add_module("top").unwrap();
                let a_op = ir
                    .add_op(
                        m,
                        OpSpec::Input {
                            name: "a",
                            width: wa,
                        },
                        None,
                        None,
                    )
                    .unwrap();
                let s_op = ir
                    .add_op(
                        m,
                        OpSpec::Input {
                            name: "s",
                            width: ws,
                        },
                        None,
                        None,
                    )
                    .unwrap();
                let (a, s) = (
                    ValueId::new(ir.op_results(a_op).start),
                    ValueId::new(ir.op_results(s_op).start),
                );
                let e = ir
                    .add_op(
                        m,
                        OpSpec::Shiftx {
                            a,
                            start: s,
                            width: n,
                        },
                        None,
                        None,
                    )
                    .unwrap();
                let reference = ValueId::new(ir.op_results(e).start);
                let mut b = TermBuilder::new(fold_opts());
                let (an, sn) = (b.leaf(a, wa), b.leaf(s, ws));
                let shape = MechShape {
                    wa,
                    ws,
                    n,
                    anchor: Anchor::source(0),
                };
                let root = mech(&mut b, an, sn, &shape);
                let built = b.finish(&[root]);
                let leaves: Vec<ValueId> = built.leaves().iter().map(|(v, _)| *v).collect();
                let got = built.splice(&mut ir, m, None, &leaves, None).unwrap()[0];
                // Every start of up to 6 bits, and the starts around the operand width and a few
                // wide ones for a start of 40 bits.
                let starts: Vec<u64> = if ws <= 6 {
                    (0..1u64 << ws).collect()
                } else {
                    vec![
                        0,
                        1,
                        u64::from(wa) - 1,
                        u64::from(wa),
                        u64::from(wa) + 1,
                        255,
                        1 << 33,
                        (1 << 40) - 1,
                    ]
                };
                for sv in starts {
                    for _ in 0..if wa <= 4 { 1 << wa } else { 12 } {
                        let av = rand(&mut state) & ((1u64 << wa) - 1);
                        let free = [
                            (a, Bits::from_u64(wa, av).unwrap()),
                            (s, Bits::from_u64(ws, sv).unwrap()),
                        ];
                        let (want, have) =
                            (value_of(&ir, &free, reference), value_of(&ir, &free, got));
                        assert!(
                            refines(&want, &have),
                            "wa {wa} ws {ws} n {n} a {av:#x} s {sv}: {want:?} {have:?}"
                        );
                        // Every bit the op cares about is a bit of the operand.
                        for j in 0..n {
                            let cared = u64::from(want.care.words()[0] >> j) & 1 == 1;
                            assert_eq!(cared, sv + u64::from(j) < u64::from(wa));
                        }
                    }
                }
            }
        }
    }
}

// ---- I1: the output with its records ----------------------------------------------------------

/// The leaves a tree reads for a start that is an input: a leaf with bits above the operand and
/// a leaf at or past the operand.
fn expected_records(wa: u32, ws: u32) -> Vec<Leaf> {
    let reach = if ws >= 32 { u64::MAX } else { (1u64 << ws) - 1 };
    let mut v = Vec::new();
    if reach >= u64::from(wa) {
        v.push(Leaf::High);
    }
    v.push(Leaf::Pad(0));
    v
}

#[test]
fn the_output_refines_the_op_and_the_records_are_exactly_the_refined_free_values() {
    for wa in 1..=7u32 {
        for ws in 1..=5u32 {
            for n in 1..=5u32 {
                for pipeline in ["word(expand_shiftx)", "word(expand_shiftx{tree=false})"] {
                    let before = WordText::read(&text(wa, ws, n), "case").unwrap();
                    let t = run(&text(wa, ws, n), pipeline);
                    let tree = pipeline == "word(expand_shiftx)" && tree_is_smaller(ws, n, wa + n);
                    let got: Vec<(Option<Leaf>, UndefValue)> = t
                        .undef
                        .rows()
                        .into_iter()
                        .map(|r| (r.anchor.leaf, r.value))
                        .collect();
                    let want: Vec<Leaf> = if tree {
                        expected_records(wa, ws)
                    } else {
                        Vec::new()
                    };
                    assert_eq!(got.len(), want.len(), "wa {wa} ws {ws} n {n} {pipeline}");
                    for (g, e) in got.iter().zip(&want) {
                        assert_eq!(
                            format!("{:?}", g.0),
                            format!("{:?}", Some(*e)),
                            "wa {wa} ws {ws} n {n} {pipeline}"
                        );
                        assert_eq!(g.1, UndefValue::Const(Bits::zero(n)));
                    }
                    // Both forms refine the op for every input.
                    let (bi, ai) = (&before.ir, &t.ir);
                    let ins = |ir: &WordIr| -> Vec<ValueId> {
                        let m = ir.modules()[0];
                        ir.ops_of(m)
                            .into_iter()
                            .filter(|o| ir.op_kind(*o) == OpKind::Input)
                            .map(|o| ValueId::new(ir.op_results(o).start))
                            .collect()
                    };
                    let outs = |ir: &WordIr| -> ValueId {
                        let m = ir.modules()[0];
                        let o = ir
                            .ops_of(m)
                            .into_iter()
                            .find(|o| ir.op_kind(*o) == OpKind::Output)
                            .unwrap();
                        ir.op_args(o)[0]
                    };
                    let (ib, ia) = (ins(bi), ins(ai));
                    for av in 0..1u64 << wa {
                        for sv in 0..1u64 << ws {
                            let vals = [
                                Bits::from_u64(wa, av).unwrap(),
                                Bits::from_u64(ws, sv).unwrap(),
                            ];
                            let fb: Vec<_> = ib.iter().copied().zip(vals.iter().cloned()).collect();
                            let fa: Vec<_> = ia.iter().copied().zip(vals.iter().cloned()).collect();
                            let (want, have) =
                                (value_of(bi, &fb, outs(bi)), value_of(ai, &fa, outs(ai)));
                            assert!(
                                refines(&want, &have),
                                "wa {wa} ws {ws} n {n} {pipeline} a {av:#x} s {sv}"
                            );
                        }
                    }
                    assert_eq!(
                        t.ir.ops_of(t.ir.modules()[0])
                            .iter()
                            .filter(|o| t.ir.op_kind(**o) == OpKind::Shiftx)
                            .count(),
                        0
                    );
                }
            }
        }
    }
}

// ---- I3: the fixpoint of canonicalize without the undef arm -------------------------------------

#[test]
fn the_output_is_a_fixpoint_of_canonicalize_without_undef_arm_for_every_shape() {
    for wa in [1u32, 2, 3, 5, 8, 13] {
        for ws in [1u32, 2, 3, 4, 6] {
            for n in [1u32, 2, 4, 9] {
                for pipeline in ["word(expand_shiftx)", "word(expand_shiftx{tree=false})"] {
                    let mut t = run(&text(wa, ws, n), pipeline);
                    let before = t.print();
                    run_word(&mut t, "word(canonicalize{undef=false})", None).unwrap();
                    assert_eq!(t.print(), before, "wa {wa} ws {ws} n {n} {pipeline}");
                }
            }
        }
    }
}

// ---- I1: the check sees a dropped record --------------------------------------------------------

#[test]
fn a_dropped_record_is_r4_syn1704_with_the_anchor_and_the_right_result_is_proved() {
    // A start of 9 bits over 8 bits: a tree is not made (the shift is smaller), so use a 4-bit
    // start over 8 bits, where the tree reads `0` for the starts past the operand and the
    // mechanical form shifts by the low bits of the start there.
    let src = text(8, 4, 1);
    let mut t = WordText::read(&src, "case").unwrap();
    run_word(&mut t, "word(expand_shiftx)", None).unwrap();
    let mut t = WordText::read(&src, "case").unwrap();
    let m = Mutation::parse("expand_shiftx.drop_record").unwrap();
    let d = run_word(&mut t, "word(expand_shiftx)", Some(m)).unwrap_err();
    assert_eq!(d.code().as_str(), "SYN1704");
    assert!(
        d.message.contains("module top anchor 0:")
            && d.message
                .contains("the mechanical form with its records and the output differ")
            && d.message.contains("a counterexample over"),
        "{}",
        d.message
    );
    // A tree over a start that is an affine form of a narrower value is checked over that value.
    let affine = "sc.word 1\nmodule \"top\" {\n  %0 = input \"a\" : i16\n  %1 = input \"x\" : i2\n  %2 = zext %1 : i6\n  %3 = const 0x4 : i6\n  %4 = mul %2, %3 : i6\n  %5 = const 0x2 : i6\n  %6 = add %4, %5 : i6\n  %7 = shiftx %0, %6 : i2 anchor 0\n  output \"o\" %7\n}\n";
    let mut t = WordText::read(affine, "case").unwrap();
    run_word(&mut t, "word(expand_shiftx)", None).unwrap();
}

#[test]
fn a_wide_start_is_checked_and_a_flipped_form_is_still_proved() {
    // 40 start bits: the shift, with the high bits of the start past the operand.
    let mut t = WordText::read(&text(8, 40, 3), "case").unwrap();
    run_word(&mut t, "word(expand_shiftx)", None).unwrap();
    // The other form is as correct as the first: only the `CHECK` lines of the cases tell.
    let flip = Mutation::parse("expand_shiftx.flip_form").unwrap();
    let mut t = WordText::read(&text(8, 3, 2), "case").unwrap();
    run_word(&mut t, "word(expand_shiftx)", Some(flip)).unwrap();
    let mut t = WordText::read(&text(8, 5, 3), "case").unwrap();
    run_word(&mut t, "word(expand_shiftx)", Some(flip)).unwrap();
}

/// The extract of 2 bits at the start `x + 2`, where the sum has `consts` constant operands, all
/// but the first of them 0. The chain below the start has `consts + 2` ops.
fn long_sum(consts: usize) -> String {
    let mut t = String::from(
        "sc.word 1\nmodule \"top\" {\n  %0 = input \"a\" : i16\n  %1 = input \"x\" : i2\n  %2 = zext %1 : i6\n",
    );
    let mut args = String::from("%2");
    for k in 0..consts {
        let at = k + 3;
        let _ = writeln!(t, "  %{at} = const 0x{} : i6", if k == 0 { 2 } else { 0 });
        let _ = write!(args, ", %{at}");
    }
    let sum = consts + 3;
    let _ = writeln!(t, "  %{sum} = add {args} : i6");
    let _ = writeln!(t, "  %{} = shiftx %0, %{sum} : i2 anchor 0", sum + 1);
    let _ = writeln!(t, "  output \"o\" %{}\n}}", sum + 1);
    t
}

#[test]
fn a_start_over_a_chain_longer_than_the_limit_is_the_shift_and_is_proved() {
    // `run` checks the output against the mechanical form (R4), so both forms are proved.
    let shifts = |consts: usize| {
        let t = run(&long_sum(consts), "word(expand_shiftx)");
        let m = t.ir.modules()[0];
        t.ir.ops_of(m)
            .into_iter()
            .filter(|o| t.ir.op_kind(*o) == OpKind::ShrU)
            .count()
    };
    // The longest chain that is kept gives the tree, one op more the shift.
    assert_eq!(shifts(MAX_CHAIN - 2), 0);
    assert_eq!(shifts(MAX_CHAIN - 1), 1);
}

// ---- I4: identical at any thread count ----------------------------------------------------------

fn many(count: u32) -> String {
    let mut t = String::from("sc.word 1\nmodule \"top\" {\n");
    let shapes = [
        (8u32, 3u32, 2u32),
        (16, 4, 1),
        (24, 5, 3),
        (64, 6, 8),
        (9, 2, 4),
        (40, 40, 5),
    ];
    let mut at = 0u32;
    let mut outs = Vec::new();
    for r in 0..count {
        let (wa, ws, n) = shapes[r as usize % shapes.len()];
        let _ = writeln!(t, "  %{at} = input \"a{r}\" : i{wa}");
        let _ = writeln!(t, "  %{} = input \"s{r}\" : i{ws}", at + 1);
        let _ = writeln!(
            t,
            "  %{} = shiftx %{at}, %{} : i{n} anchor {r}",
            at + 2,
            at + 1
        );
        outs.push(at + 2);
        at += 3;
    }
    for (r, v) in outs.iter().enumerate() {
        let _ = writeln!(t, "  output \"o{r}\" %{v}");
    }
    t.push_str("}\n");
    t
}

fn subject(t: &WordText) -> WordSubject {
    WordSubject {
        ir: t.ir.clone(),
        regions: craft_db::DpRegionTable::default(),
        onehot_conflicts: 1000,
    }
}

/// The text, records and counts of the module of `many(count)` through the pass with chunks of
/// `chunk` cost units at `threads`.
fn expand_at(text: &str, chunk: u64, threads: usize) -> (String, u32, u32, u32, u32) {
    craft_kernel::run_at(threads, || {
        let t = WordText::read(text, "case").unwrap();
        let mut env = host_env("test");
        let mut cfg = ExpandShiftx::from_knobs(&env.knobs).unwrap().cfg;
        cfg.chunk = chunk;
        let mut pass = ExpandShiftx::with(cfg);
        let mut s = subject(&t);
        pass.run(&mut s, &mut env).unwrap();
        let mut out = craft_word::text::print(&s.ir, &t.db().snapshot().design);
        for r in &pass.records {
            let _ = writeln!(out, "// {} {} {:?}", r.module, r.anchor, r.value);
        }
        (
            out,
            pass.counts.chunks,
            pass.counts.expanded,
            pass.counts.trees,
            pass.counts.records,
        )
    })
    .unwrap()
}

#[test]
fn two_hundred_extracts_give_the_same_text_and_records_in_many_chunks_at_one_and_four_threads() {
    let text = many(200);
    let (one, chunks, expanded, trees, records) = expand_at(&text, 200, 1);
    assert_eq!(expanded, 200);
    assert!(chunks >= 40, "{chunks} chunks");
    assert!(trees > 0 && trees < 200, "{trees} trees");
    assert!(records > 0);
    assert!(
        one.contains("// top 0 pad 0 Const") || one.contains("// top 0 pad 1 Const"),
        "{}",
        &one[one.len() - 300..]
    );
    for threads in [2, 4] {
        let (many, c, e, t, r) = expand_at(&text, 200, threads);
        assert_eq!((c, e, t, r), (chunks, expanded, trees, records));
        assert_eq!(many, one, "{threads} threads");
    }
    // The cut does not change the result either.
    let (whole, one_chunk, ..) = expand_at(&text, u64::MAX, 4);
    assert_eq!(one_chunk, 1);
    assert_eq!(whole, one);
}

// ---- I7: the messages and the knob --------------------------------------------------------------

#[test]
fn a_source_op_without_an_anchor_is_syn1707() {
    let src = text(8, 3, 2).replace(" anchor 0", "");
    let mut t = WordText::read(&src, "case").unwrap();
    let d = run_word(&mut t, "word(expand_shiftx)", None).unwrap_err();
    assert_eq!(d.code().as_str(), "SYN1707");
    assert!(
        d.message.contains("module top")
            && d.message.contains("(shiftx) has no anchor")
            && d.message.contains("padding cannot be named"),
        "{}",
        d.message
    );
}

#[test]
fn an_array_op_before_the_pass_is_wrd0140_and_the_pass_leaves_none_of_its_own() {
    let src = "sc.word 1\nmodule \"top\" {\n  %0 = input \"a\" : i2\n  %1 = input \"b\" : i2\n  %2 = array_create %0, %1 : !array<2 x i2>\n  %3 = input \"i\" : i1\n  %4 = array_get %2, %3 : i2 anchor 0\n  %5 = input \"s\" : i2\n  %6 = shiftx %0, %5 : i1 anchor 1\n  output \"o\" %4\n  output \"p\" %6\n}\n";
    let mut t = WordText::read(src, "case").unwrap();
    let d = run_word(&mut t, "word(expand_shiftx)", None).unwrap_err();
    assert_eq!(d.code().as_str(), "WRD0140");
    assert!(d.message.contains("after expand:"), "{}", d.message);
}

/// `v[j +: 4]` of a four-state `v` as the frontend gives it: free pads of three bits on both sides
/// of the operand and the start `j + 3`.
const PADDED_SELECT: &str = "sc.word 1
module \"top\" {
  %0 = input \"v\" : i8
  %1 = input \"j\" : i3
  %2 = undef : i3 anchor 1
  %3 = undef : i3 anchor 2
  %4 = concat %2, %0, %3 : i14
  %5 = zext %1 : i5
  %6 = const 0x3 : i5
  %7 = add %5, %6 : i5
  %8 = shiftx %4, %7 : i4 anchor 0
  output \"z\" %8
}
";

#[test]
fn a_tree_over_an_operand_with_free_bits_reads_zero_there_and_stays_a_tree() {
    // `lower` lets a `mux` take the other arm of a free value, a refinement that the shift of the
    // golden side cannot make, so the tree reads 0 where the operand is free (the fill of
    // `lower`). It is still the tree: selects on the bits of `j`, no shift, no read of a pad.
    let t = run(PADDED_SELECT, "word(expand_shiftx)");
    let out = craft_word::text::print(&t.ir, &craft_db::Design::default());
    assert!(!out.contains("shru"), "{out}");
    assert!(out.contains("mux"), "{out}");
    // No leaf reads a bit of the pads (the bits 0 to 2 and 11 to 13 of the operand): every
    // extract of the operand reads inside `v` (the bits 3 to 10), zeros stand at the pads.
    let operand = out
        .lines()
        .find(|l| l.contains("= concat") && l.ends_with(": i14"))
        .and_then(|l| l.trim().split(' ').next())
        .unwrap()
        .to_owned();
    let reads: Vec<(u32, u32)> = out
        .lines()
        .filter_map(|l| {
            let l = l.trim();
            let rest = l.split_once(&format!("= extract {operand}, "))?.1;
            let (low, width) = rest.split_once(" : i")?;
            Some((low.parse().unwrap(), width.parse().unwrap()))
        })
        .collect();
    assert!(!reads.is_empty(), "{out}");
    for (low, width) in &reads {
        assert!(
            *low >= 3 && low + width <= 11,
            "a leaf reads the pad bits {low}..{}:\n{out}",
            low + width
        );
    }
    assert!(out.contains("const 0x0"), "{out}");
    // The tree reads no pad of the shiftx; the records name the pads of the shift form that the
    // golden side holds: both are 0.
    let leaves: Vec<_> = t.undef.rows().into_iter().map(|r| r.anchor.leaf).collect();
    assert_eq!(leaves, [Some(Leaf::High), Some(Leaf::Pad(0))]);
    // With the knob off the form is the shift.
    let shift = run(PADDED_SELECT, "word(expand_shiftx{tree=false})");
    assert!(
        craft_word::text::print(&shift.ir, &craft_db::Design::default()).contains("shru"),
        "the shift is the form with the knob off"
    );
}

#[test]
fn a_search_for_the_free_bits_over_its_budget_is_the_shift_and_a_metric() {
    // The operand holds free bits, so the tree needs to know where; with no budget to find them
    // the op is the shift (the form of the golden side), counted and reported as a metric.
    let run_with = |budget: u64| {
        let t = WordText::read(PADDED_SELECT, "case").unwrap();
        let mut env = host_env("test");
        let mut cfg = ExpandShiftx::from_knobs(&env.knobs).unwrap().cfg;
        cfg.free_budget = budget;
        let mut pass = ExpandShiftx::with(cfg);
        let mut s = subject(&t);
        pass.run(&mut s, &mut env).unwrap();
        let out = craft_word::text::print(&s.ir, &t.db().snapshot().design);
        let metrics = env.events.take_sorted().1;
        let seen = metrics
            .iter()
            .find(|m| m.name == "synth.expand_shiftx.free_search_over_budget")
            .map(|m| m.value);
        (out, pass.counts.free_over_budget, seen)
    };
    let (out, over, metric) = run_with(3);
    assert_eq!(over, 1);
    assert_eq!(metric, Some(1.0));
    assert!(out.contains("shru"), "{out}");
    let (out, over, metric) = run_with(sc_synth::expand_shiftx::FREE_BUDGET);
    assert_eq!(over, 0);
    assert_eq!(metric, Some(0.0));
    assert!(!out.contains("shru"), "{out}");
}

#[test]
fn the_tree_knob_off_makes_the_shift_and_an_unknown_option_is_refused() {
    let mut t = WordText::read(&text(8, 3, 2), "case").unwrap();
    run_word(&mut t, "word(expand_shiftx{tree=false})", None).unwrap();
    assert_eq!(t.undef.rows(), vec![]);
    let mut t = WordText::read(&text(8, 3, 2), "case").unwrap();
    let d = run_word(&mut t, "word(expand_shiftx{decoded=false})", None).unwrap_err();
    assert_eq!(d.code().as_str(), "SYN1504");
    assert!(
        d.message.contains("has no option `decoded`"),
        "{}",
        d.message
    );
    assert!(
        ExpandShiftx::from_knobs(&host_env("test").knobs)
            .unwrap()
            .cfg
            .tree
    );
}

#[test]
fn the_form_is_chosen_by_the_count_of_selects_at_any_start_width() {
    // No width bound: a start of 17 bits over an operand of a million bits is a tree, and one
    // of 64 or more bits never overflows the count.
    assert!(tree_is_smaller(17, 1, 1 << 20));
    assert!(tree_is_smaller(30, 1, u32::MAX));
    assert!(!tree_is_smaller(17, 1, 64));
    assert!(!tree_is_smaller(64, 1, u32::MAX));
    assert!(!tree_is_smaller(120, 32, u32::MAX));
    // The one rule of the frontend: `2^xw * n < pw * bit_len(pw)`.
    assert!(!tree_is_smaller(4, 3, 11));
    // The rule: `2^xw - 1` selects of `n` bits against `(wa + n)` bits by `ceil(log2 wa)` stages.
    assert!(tree_is_smaller(3, 2, 10)); // 16 against 40
    assert!(!tree_is_smaller(5, 3, 11)); // 96 against 44
    assert!(tree_is_smaller(4, 1, 9)); // 16 against 36
    assert!(!tree_is_smaller(3, 9, 10)); // 72 against 40
}

#[test]
fn a_start_of_seventeen_bits_over_a_wide_operand_is_a_tree() {
    let t = run(&text(1 << 16, 17, 1), "word(expand_shiftx)");
    // The tree reads 0 for a leaf at or past the operand, by record; the golden side holds both free
    // values of the shift form, so the padding and the start past the operand are both records.
    assert_eq!(t.undef.rows().len(), 2);
}

/// Faults of the pass are each named and parse back.
#[test]
fn the_fault_names_round_trip() {
    for f in ShiftxFault::ALL {
        assert_eq!(ShiftxFault::parse(f.name()), Some(*f));
    }
    assert_eq!(ShiftxFault::parse("nothing"), None);
}

// ---- the check proves the whole op --------------------------------------------------------------

/// A tree over the three bits of `s` has one leaf that reads bits above the operand, `Pad(0)`, and
/// no leaf past it: without the record the mechanical form has a free input there, which the
/// output does not read as 0. The lowering would fill it with 0 and hide the difference.
#[test]
fn a_dropped_pad_record_is_r4_syn1704_where_the_fill_would_hide_it() {
    let src = text(8, 3, 2);
    let mut t = WordText::read(&src, "case").unwrap();
    run_word(&mut t, "word(expand_shiftx)", None).unwrap();
    assert_eq!(t.undef.rows().len(), 1);
    let mut t = WordText::read(&src, "case").unwrap();
    let m = Mutation::parse("expand_shiftx.drop_record").unwrap();
    let d = run_word(&mut t, "word(expand_shiftx)", Some(m)).unwrap_err();
    assert_eq!(d.code().as_str(), "SYN1704", "{}", d.message);
}

#[test]
fn a_wrong_affine_offset_is_r4_syn1704() {
    // The start is `4 * x + 2` over a 2-bit `x`; the fault reads the offset one too high, so the
    // leaves differ from the start the module makes.
    let affine = "sc.word 1\nmodule \"top\" {\n  %0 = input \"a\" : i16\n  %1 = input \"x\" : i2\n  %2 = zext %1 : i6\n  %3 = const 0x4 : i6\n  %4 = mul %2, %3 : i6\n  %5 = const 0x2 : i6\n  %6 = add %4, %5 : i6\n  %7 = shiftx %0, %6 : i2 anchor 0\n  output \"o\" %7\n}\n";
    let mut t = WordText::read(affine, "case").unwrap();
    run_word(&mut t, "word(expand_shiftx)", None).unwrap();
    let mut t = WordText::read(affine, "case").unwrap();
    let m = Mutation::parse("expand_shiftx.wrong_offset").unwrap();
    let d = run_word(&mut t, "word(expand_shiftx)", Some(m)).unwrap_err();
    assert_eq!(d.code().as_str(), "SYN1704", "{}", d.message);
}

/// The text of a module that reads `n` entries of `w` bits with an index of `iw` bits.
fn array_text(n: u32, w: u32, iw: u32) -> String {
    let mut t = String::from("sc.word 1\nmodule \"top\" {\n");
    for k in 0..n {
        let _ = writeln!(t, "  %{k} = input \"e{k}\" : i{w}");
    }
    let list: Vec<String> = (0..n).map(|k| format!("%{k}")).collect();
    let _ = writeln!(
        t,
        "  %{n} = array_create {} : !array<{n} x i{w}>",
        list.join(", ")
    );
    let _ = writeln!(t, "  %{} = input \"i\" : i{iw}", n + 1);
    let _ = writeln!(
        t,
        "  %{} = array_get %{n}, %{} : i{w} anchor 0",
        n + 2,
        n + 1
    );
    let _ = writeln!(t, "  output \"o\" %{}\n}}", n + 2);
    t
}

/// The same for `expand_array_get`: the padding of a decoded read is 0 by record, and the check
/// sees a dropped `(Pad(d), 0)` whatever the fill of the lowering is.
#[test]
fn a_dropped_pad_record_of_a_decoded_array_read_is_r4_syn1704() {
    for (n, w) in [(5u32, 4u32), (6, 4), (7, 3), (9, 2), (11, 1), (13, 4)] {
        let src = array_text(n, w, 5);
        let mut t = WordText::read(&src, "case").unwrap();
        run_word(&mut t, "word(expand_array_get)", None).unwrap();
        let mut t = WordText::read(&src, "case").unwrap();
        let m = Mutation::parse("expand_array_get.drop_record").unwrap();
        let d = run_word(&mut t, "word(expand_array_get)", Some(m)).unwrap_err();
        assert_eq!(d.code().as_str(), "SYN1704", "n {n} w {w}: {}", d.message);
    }
}

/// Parses `/proc/self/stat` for the user and system time of the process, in ticks of 10 ms.
fn cpu_ticks() -> u64 {
    let stat = std::fs::read_to_string("/proc/self/stat").unwrap_or_default();
    let after = stat.rsplit(')').next().unwrap_or("");
    let f: Vec<&str> = after.split_whitespace().collect();
    let at = |i: usize| f.get(i).and_then(|x| x.parse::<u64>().ok()).unwrap_or(0);
    at(11) + at(12)
}

/// The peak resident set of the process, in KiB.
fn peak_rss_kib() -> u64 {
    std::fs::read_to_string("/proc/self/status")
        .unwrap_or_default()
        .lines()
        .find_map(|l| l.strip_prefix("VmHWM:"))
        .and_then(|v| v.split_whitespace().next()?.parse().ok())
        .unwrap_or(0)
}

/// The number of threads of the process that run now, outside the thread `skip` (its id).
fn running_threads(skip: &str) -> u32 {
    let Ok(dir) = std::fs::read_dir("/proc/self/task") else {
        return 0;
    };
    dir.flatten()
        .filter(|e| e.file_name().to_string_lossy() != skip)
        .filter(|e| {
            std::fs::read_to_string(e.path().join("stat"))
                .ok()
                .and_then(|s| s.rsplit(')').next().map(str::to_owned))
                .is_some_and(|r| r.split_whitespace().next() == Some("R"))
        })
        .count()
        .try_into()
        .unwrap_or(u32::MAX)
}

/// What one timed run of the pass measured.
struct Timed {
    wall: std::time::Duration,
    cpu_ms: u64,
    samples: u32,
    one_thread: u32,
    counts: (u32, u32, u32, u32),
}

/// The pass alone at `threads` (the text is read before the clock starts and nothing is printed):
/// wall time, CPU time of the process, and the samples (every millisecond) in which at most one
/// thread was running.
#[allow(
    clippy::disallowed_methods,
    reason = "a measurement reads the wall clock"
)]
fn timed(text: &str, chunk: u64, threads: usize) -> Timed {
    craft_kernel::run_at(threads, || {
        let t = WordText::read(text, "case").unwrap();
        let mut env = host_env("test");
        let mut cfg = ExpandShiftx::from_knobs(&env.knobs).unwrap().cfg;
        cfg.chunk = chunk;
        let mut pass = ExpandShiftx::with(cfg);
        let mut s = subject(&t);
        let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let watcher = {
            let stop = std::sync::Arc::clone(&stop);
            std::thread::spawn(move || {
                let me = std::fs::read_link("/proc/thread-self")
                    .ok()
                    .and_then(|p| p.file_name().map(|n| n.to_string_lossy().into_owned()))
                    .unwrap_or_default();
                let (mut total, mut one) = (0u32, 0u32);
                while !stop.load(std::sync::atomic::Ordering::Relaxed) {
                    total += 1;
                    one += u32::from(running_threads(&me) <= 1);
                    std::thread::sleep(std::time::Duration::from_millis(1));
                }
                (total, one)
            })
        };
        let (cpu0, start) = (cpu_ticks(), std::time::Instant::now());
        pass.run(&mut s, &mut env).unwrap();
        let (wall, cpu) = (start.elapsed(), cpu_ticks() - cpu0);
        stop.store(true, std::sync::atomic::Ordering::Relaxed);
        let (samples, one_thread) = watcher.join().unwrap();
        Timed {
            wall,
            cpu_ms: cpu * 10,
            samples,
            one_thread,
            counts: (
                pass.counts.chunks,
                pass.counts.expanded,
                pass.counts.trees,
                pass.counts.records,
            ),
        }
    })
    .unwrap()
}

/// The pass on 6000 extracts at the default chunk, at 1 and at 4 threads: wall time, CPU time, the
/// share of the wall time in which at most one thread was running and the peak resident set (the
/// numbers of the design page). Run it by itself:
/// `nix develop -c cargo nextest run -p sc-synth --run-ignored ignored-only --no-capture
/// extracts_at_one_and_four_threads`.
#[test]
#[ignore = "a measurement, not a check"]
fn extracts_at_one_and_four_threads() {
    let text = many(6000);
    let load = std::fs::read_to_string("/proc/loadavg").unwrap_or_default();
    let mut rows = Vec::new();
    for threads in [1usize, 4] {
        let t = timed(&text, sc_synth::expand_shiftx::CHUNK, threads);
        rows.push(format!(
            "threads {threads}: wall {:?}, cpu {} ms, at most one thread running in {:.0}% of {} samples, {:?} (chunks, ops, trees, records), peak rss {} KiB",
            t.wall,
            t.cpu_ms,
            100.0 * f64::from(t.one_thread) / f64::from(t.samples.max(1)),
            t.samples,
            t.counts,
            peak_rss_kib()
        ));
    }
    println!("{}\nload {load}", rows.join("\n"));
    let (one, four) = (
        expand_at(&text, sc_synth::expand_shiftx::CHUNK, 1).0,
        expand_at(&text, sc_synth::expand_shiftx::CHUNK, 4).0,
    );
    assert_eq!(one, four);
}
