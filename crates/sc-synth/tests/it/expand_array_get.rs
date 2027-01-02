//! The pass `expand_array_get`: the sweeps that text cannot say (the mechanical form against the
//! reference evaluator for every size and index value, the exact record lists, the fixpoint of
//! `canonicalize{undef=false}` for every size, the thread count), the messages of its codes
//! and the knobs. The one-rule cases are in `tests/passes/expand_array_get/`.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::cast_possible_truncation,
    clippy::many_single_char_names,
    reason = "tests; n entries of w bits, i the index"
)]

use std::fmt::Write as _;

use craft_api::knob::{KnobValue, KnobValues};
use craft_pass::run_pass;
use craft_pass::{Check as _, Pass as _};
use craft_word::select_form::decoded_is_smaller;
use craft_word::{
    Anchor, Bits, Evaluator, Leaf, OpKind, OpSpec, TermBuilder, UndefValue, ValueId, WordIr,
};
use sc_synth::expand_array_get::fold_opts;
use sc_synth::host::{Mutation, WordText, host_env, run_word};
use sc_synth::rewrite::read_item;
use sc_synth::{ExpandArrayGet, ExpandRefinement, MechOpts, MechShape, WordSubject, mech};

/// `ceil(log2 n)`.
fn ceil_log2(n: u32) -> u32 {
    32 - (n - 1).leading_zeros()
}

/// The text of a module that reads an array of `n` entries of `w` bits with an index of `iw`
/// bits, anchor 0.
fn read_text(n: u32, w: u32, iw: u32) -> String {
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

fn run(text: &str, pipeline: &str) -> WordText {
    let mut t = WordText::read(text, "case").unwrap();
    run_word(&mut t, pipeline, None).unwrap();
    t
}

// ---- I1: the mechanical form against the evaluator ---------------------------------------------

#[test]
fn the_mechanical_form_is_the_array_get_for_every_size_and_index_value() {
    let w = 3;
    for n in 2..=24u32 {
        let l = ceil_log2(n);
        for iw in [l, l + 3] {
            let mut ir = WordIr::new();
            let m = ir.add_module("top").unwrap();
            let mut entries = Vec::new();
            for k in 0..n {
                let op = ir
                    .add_op(
                        m,
                        OpSpec::Input {
                            name: &format!("e{k}"),
                            width: w,
                        },
                        None,
                        None,
                    )
                    .unwrap();
                entries.push(ValueId::new(ir.op_results(op).start));
            }
            let arr = ir
                .add_op(m, OpSpec::ArrayCreate { args: &entries }, None, None)
                .unwrap();
            let idx_op = ir
                .add_op(
                    m,
                    OpSpec::Input {
                        name: "i",
                        width: iw,
                    },
                    None,
                    None,
                )
                .unwrap();
            let idx = ValueId::new(ir.op_results(idx_op).start);
            let get = ir
                .add_op(
                    m,
                    OpSpec::ArrayGet {
                        a: ValueId::new(ir.op_results(arr).start),
                        i: idx,
                    },
                    None,
                    None,
                )
                .unwrap();
            let reference = ValueId::new(ir.op_results(get).start);
            let mut b = TermBuilder::new(fold_opts());
            let elems: Vec<_> = entries.iter().map(|e| b.leaf(*e, w)).collect();
            let i = b.leaf(idx, iw);
            let shape = MechShape {
                iw,
                w,
                anchor: Anchor::source(0),
            };
            let (root, _) = mech(
                &mut b,
                &elems,
                i,
                &shape,
                MechOpts {
                    high: true,
                    swap: false,
                },
            );
            let built = b.finish(&[root]);
            let leaves: Vec<ValueId> = built.leaves().iter().map(|(v, _)| *v).collect();
            let got = built.splice(&mut ir, m, None, &leaves, None).unwrap()[0];
            let eval = Evaluator::new(&ir, m).unwrap();
            let mut state = u64::from(n) * 7 + u64::from(iw);
            for v in 0..1u64 << iw {
                let mut free = vec![(idx, Bits::from_u64(iw, v).unwrap())];
                for e in &entries {
                    state = state
                        .wrapping_mul(6_364_136_223_846_793_005)
                        .wrapping_add(1_442_695_040_888_963_407);
                    free.push((*e, Bits::from_u64(w, state >> 33).unwrap_or(Bits::zero(w))));
                }
                let vals = eval.eval(&free).unwrap();
                let find = |x: ValueId| vals.iter().find(|(id, _)| *id == x).unwrap().1.clone();
                let (want, have) = (find(reference), find(got));
                assert_eq!(have.care, want.care, "n {n} iw {iw} index {v}: care");
                assert_eq!(have.bits, want.bits, "n {n} iw {iw} index {v}: bits");
            }
        }
    }
}

/// The padding ops of the tree over `n` entries, counted by the layers.
fn pads(n: u32) -> u32 {
    let (mut len, mut p) = (n, 0);
    while len > 1 {
        p += len % 2;
        len = len.div_ceil(2);
    }
    p
}

#[test]
fn the_records_of_every_size_and_form_are_exactly_the_refined_free_values() {
    let w = 4;
    for n in 2..=24u32 {
        let l = ceil_log2(n);
        for iw in [l, l + 3] {
            for (pipeline, decoded) in [
                (
                    "word(expand_array_get)",
                    decoded_is_smaller(u64::from(n), w),
                ),
                ("word(expand_array_get{decoded=false})", false),
            ] {
                let t = run(&read_text(n, w, iw), pipeline);
                let mut want: Vec<(Option<Leaf>, UndefValue)> = Vec::new();
                if iw > l {
                    want.push((Some(Leaf::High), UndefValue::OtherArm));
                }
                if decoded {
                    for d in 0..pads(n) {
                        want.push((Some(Leaf::Pad(d)), UndefValue::Const(Bits::zero(w))));
                    }
                }
                let got: Vec<(Option<Leaf>, UndefValue)> = t
                    .undef
                    .rows()
                    .into_iter()
                    .map(|r| {
                        assert_eq!(r.module, "top");
                        assert_eq!(r.anchor.base, 0);
                        (r.anchor.leaf, r.value)
                    })
                    .collect();
                assert_eq!(got.len(), want.len(), "n {n} iw {iw} {pipeline}: {got:?}");
                for (g, e) in got.iter().zip(&want) {
                    assert_eq!(g.1, e.1, "n {n} iw {iw} {pipeline}");
                    assert_eq!(
                        format!("{:?}", g.0),
                        format!("{:?}", e.0),
                        "n {n} iw {iw} {pipeline}"
                    );
                }
            }
        }
    }
}

// ---- I3: the fixpoint of canonicalize without the undef arm -------------------------------------

#[test]
fn the_output_is_a_fixpoint_of_canonicalize_without_undef_arm_for_every_size() {
    for w in [1, 4] {
        for n in 2..=24u32 {
            let l = ceil_log2(n);
            for iw in [l, l + 3] {
                for pipeline in [
                    "word(expand_array_get)",
                    "word(expand_array_get{decoded=false})",
                ] {
                    let mut t = run(&read_text(n, w, iw), pipeline);
                    let before = t.print();
                    run_word(&mut t, "word(canonicalize{undef=false})", None).unwrap();
                    assert_eq!(t.print(), before, "n {n} w {w} iw {iw} {pipeline}");
                }
            }
        }
    }
}

#[test]
fn a_term_the_module_already_holds_is_shared_not_made_again() {
    // `extract %i, 0, 1` is already there and read by the output: the tree reuses it.
    let text = "sc.word 1\nmodule \"top\" {\n  %0 = input \"a\" : i2\n  %1 = input \"b\" : i2\n  %2 = input \"c\" : i2\n  %3 = input \"d\" : i2\n  %4 = array_create %0, %1, %2, %3 : !array<4 x i2>\n  %5 = input \"i\" : i2\n  %6 = array_get %4, %5 : i2 anchor 0\n  %7 = extract %5, 0 : i1\n  output \"o\" %6\n  output \"p\" %7\n}\n";
    let t = run(text, "word(expand_array_get)");
    let out = t.print();
    assert_eq!(out.matches("= extract %4, 0 : i1").count(), 1, "{out}");
}

// ---- I4: identical at any thread count ----------------------------------------------------------

fn many_reads(count: u32) -> String {
    let mut t = String::from("sc.word 1\nmodule \"top\" {\n");
    let mut at = 0u32;
    let mut outs = Vec::new();
    let shapes = [
        (2u32, 3u32, 1u32),
        (3, 2, 2),
        (5, 4, 3),
        (8, 4, 6),
        (16, 2, 4),
        (24, 1, 5),
    ];
    for r in 0..count {
        let (n, w, iw) = shapes[r as usize % shapes.len()];
        let first = at;
        for k in 0..n {
            let _ = writeln!(t, "  %{at} = input \"e{r}_{k}\" : i{w}");
            at += 1;
        }
        let list: Vec<String> = (first..at).map(|v| format!("%{v}")).collect();
        let _ = writeln!(
            t,
            "  %{at} = array_create {} : !array<{n} x i{w}>",
            list.join(", ")
        );
        let arr = at;
        at += 1;
        let _ = writeln!(t, "  %{at} = input \"i{r}\" : i{iw}");
        let idx = at;
        at += 1;
        let _ = writeln!(t, "  %{at} = array_get %{arr}, %{idx} : i{w} anchor {r}");
        outs.push(at);
        at += 1;
    }
    for (r, v) in outs.iter().enumerate() {
        let _ = writeln!(t, "  output \"o{r}\" %{v}");
    }
    t.push_str("}\n");
    t
}

/// The text of the module of `many_reads(count)` through the pass with chunks of `chunk` entry
/// bits at `threads`, with the number of chunks, the reads and the records.
fn expand_at(text: &str, chunk: u64, threads: usize) -> (String, u32, u32, u32) {
    craft_kernel::run_at(threads, || {
        let t = WordText::read(text, "case").unwrap();
        let mut env = host_env("test");
        let mut cfg = ExpandArrayGet::from_knobs(&env.knobs).unwrap().cfg;
        cfg.chunk = chunk;
        let mut pass = ExpandArrayGet::with(cfg);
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
            pass.counts.records,
        )
    })
    .unwrap()
}

#[test]
fn two_hundred_reads_give_the_same_text_and_records_in_many_chunks_at_one_and_four_threads() {
    let text = many_reads(200);
    // About 4000 entry bits in all: chunks of 64 bits make dozens of splices in each module.
    let (one, chunks, expanded, records) = expand_at(&text, 64, 1);
    assert_eq!(expanded, 200);
    assert!(chunks >= 40, "{chunks} chunks");
    assert!(records > 0);
    assert!(
        one.contains("// top 2 pad 0 Const"),
        "{}",
        &one[one.len() - 400..]
    );
    for threads in [2, 4] {
        let (many, c, e, r) = expand_at(&text, 64, threads);
        assert_eq!((c, e, r), (chunks, expanded, records));
        assert_eq!(many, one, "{threads} threads");
    }
    // The cut does not change the result either.
    let (whole, one_chunk, ..) = expand_at(&text, u64::MAX, 4);
    assert_eq!(one_chunk, 1);
    assert_eq!(whole, one);
}

// ---- I7: the messages -----------------------------------------------------------------------------

#[test]
fn a_source_op_without_an_anchor_is_syn1707() {
    let text = read_text(4, 2, 2).replace(" anchor 0", "");
    let mut t = WordText::read(&text, "case").unwrap();
    let d = run_word(&mut t, "word(expand_array_get)", None).unwrap_err();
    assert_eq!(d.code().as_str(), "SYN1707");
    assert!(
        d.message.contains("module top")
            && d.message.contains("(array_get) has no anchor")
            && d.message.contains("padding cannot be named"),
        "{}",
        d.message
    );
}

#[test]
fn an_array_made_by_a_stage_illegal_op_is_wrd0140_before_any_read() {
    let text = "sc.word 1\nmodule \"top\" {\n  %0 = input \"a\" : i2\n  %1 = input \"b\" : i2\n  %2 = array_create %0, %1 : !array<2 x i2>\n  %3 = freeze %2 : !array<2 x i2>\n  %4 = input \"i\" : i1\n  %5 = array_get %3, %4 : i2 anchor 0\n  output \"o\" %5\n}\n";
    let mut t = WordText::read(text, "case").unwrap();
    let d = run_word(&mut t, "word(expand_array_get)", None).unwrap_err();
    assert_eq!(d.code().as_str(), "WRD0140");
    assert!(d.message.contains("after sroa"), "{}", d.message);
}

#[test]
fn a_legal_source_the_pass_cannot_read_is_syn1708() {
    // `read_item` is what the pass runs after the stage check; a bitcast of an array value is
    // not a source it reads (the stage check refuses its operand, so this is the function alone).
    let text = "sc.word 1\nmodule \"top\" {\n  %0 = input \"a\" : i2\n  %1 = input \"b\" : i2\n  %2 = array_create %0, %1 : !array<2 x i2>\n  %3 = bitcast %2 : !array<2 x i2>\n  %4 = input \"i\" : i1\n  %5 = array_get %3, %4 : i2 anchor 0\n  output \"o\" %5\n}\n";
    let t = WordText::read(text, "case").unwrap();
    let m = t.ir.modules()[0];
    let op =
        t.ir.ops_of(m)
            .into_iter()
            .find(|o| t.ir.op_kind(*o) == OpKind::ArrayGet)
            .unwrap();
    let d = read_item(&t.ir, m, op).unwrap_err();
    assert_eq!(d.code().as_str(), "SYN1708");
    assert!(
        d.message.contains("module top")
            && d.message.contains("bitcast of an array")
            && d.message.contains("does not read"),
        "{}",
        d.message
    );
}

#[test]
fn a_dropped_record_is_r4_syn1704_with_the_anchor() {
    let mut t = WordText::read(&read_text(5, 4, 3), "case").unwrap();
    let m = Mutation::parse("expand_array_get.drop_record").unwrap();
    let d = run_word(&mut t, "word(expand_array_get)", Some(m)).unwrap_err();
    assert_eq!(d.code().as_str(), "SYN1704");
    assert!(
        d.message.contains("module top anchor 0:")
            && d.message
                .contains("the mechanical form with its records and the output differ")
            && d.message.contains("a counterexample over"),
        "{}",
        d.message
    );
}

/// The sizes the lead asked for: an index of 32 bits over entries of one size, caught by the
/// check, which is SAT through `sc-check` (32 bits is far past what could be enumerated).
#[test]
fn a_wide_index_is_checked_and_a_swapped_tree_or_a_dropped_pad_record_is_caught() {
    // 4 entries, index i32: the tree, the high bits free. Swapped leaves differ.
    let mut t = WordText::read(&read_text(4, 2, 32), "case").unwrap();
    let swap = Mutation::parse("expand_array_get.swap_leaves").unwrap();
    let d = run_word(&mut t, "word(expand_array_get)", Some(swap)).unwrap_err();
    assert_eq!(d.code().as_str(), "SYN1704", "{d:?}");
    // The right result is proved, no warning.
    let mut t = WordText::read(&read_text(4, 2, 32), "case").unwrap();
    run_word(&mut t, "word(expand_array_get)", None).unwrap();
    // 5 entries of 4 bits take the decoded form: its padding is a record, and without it the
    // mechanical form (padding filled from the other arm) differs from the output.
    let mut t = WordText::read(&read_text(5, 4, 32), "case").unwrap();
    let drop = Mutation::parse("expand_array_get.drop_record").unwrap();
    let d = run_word(&mut t, "word(expand_array_get)", Some(drop)).unwrap_err();
    assert_eq!(d.code().as_str(), "SYN1704", "{d:?}");
}

/// The check reads a constant index too (n = 3, `const 0x3`: the index reaches the padding), and
/// a wrong output for it is found.
#[test]
fn a_constant_index_is_checked_too() {
    let text = read_text(3, 2, 2).replace("%4 = input \"i\" : i2", "%4 = const 0x3 : i2");
    let t = WordText::read(&text, "case").unwrap();
    let mut env = host_env("test");
    let mut pass = ExpandArrayGet::from_knobs(&env.knobs).unwrap();
    let before = subject(&t);
    let mut after = subject(&t);
    let mut ev = pass.run(&mut after, &mut env).unwrap();
    assert_eq!(ev.items.len(), 1, "a constant index is a check item");
    assert!(pass.records.is_empty(), "{:?}", pass.records);
    let check = ExpandRefinement::default();
    check.check(&before, &after, &ev, &env, 0).unwrap();
    // The padding of the tree is the output (a free value, anchored), not an element.
    assert!(
        craft_word::text::print(&after.ir, &t.db().snapshot().design)
            .contains("undef : i2 anchor 0 pad 0")
    );
    let item = &mut ev.items[0];
    let ids: Vec<ValueId> = item.mech.leaves().iter().map(|(v, _)| *v).collect();
    let mut b = TermBuilder::new(fold_opts());
    let wrong = b.leaf(ids[0], 2);
    item.out = b.finish(&[wrong]);
    let d = check.check(&before, &after, &ev, &env, 0).unwrap_err();
    assert_eq!(d.code().as_str(), "SYN1704");
}

/// A wrong element at one index only (n = 3, w = 1: the entry 2 is read as the entry 1) is found
/// by the proof, which does not sample.
#[test]
fn a_wrong_element_at_one_index_is_caught() {
    let t = WordText::read(&read_text(3, 1, 2), "case").unwrap();
    let mut env = host_env("test");
    let mut pass = ExpandArrayGet::from_knobs(&env.knobs).unwrap();
    let mut after = subject(&t);
    let before = subject(&t);
    let mut ev = pass.run(&mut after, &mut env).unwrap();
    assert_eq!(ev.items.len(), 1);
    let item = &mut ev.items[0];
    let ids: Vec<ValueId> = item.mech.leaves().iter().map(|(v, _)| *v).collect();
    let mut b = TermBuilder::new(fold_opts());
    let e: Vec<_> = ids[..3].iter().map(|v| b.leaf(*v, 1)).collect();
    let i = b.leaf(item.idx, item.iw);
    let shape = MechShape {
        iw: item.iw,
        w: 1,
        anchor: item.anchor,
    };
    let opts = MechOpts {
        high: false,
        swap: false,
    };
    // Right: entries 0, 1, 2. Wrong at index 2 only: entries 0, 1, 1.
    let (right, _) = mech(&mut b, &e, i, &shape, opts);
    item.out = b.finish(&[right]);
    let check = ExpandRefinement::default();
    let env = host_env("test");
    check
        .check(&before, &after, &ev, &env, 0)
        .unwrap_or_else(|d| panic!("the right tree is refused: {d:?}"));
    let item = &mut ev.items[0];
    let mut b = TermBuilder::new(fold_opts());
    let e: Vec<_> = [ids[0], ids[1], ids[1]]
        .iter()
        .map(|v| b.leaf(*v, 1))
        .collect();
    let i = b.leaf(item.idx, item.iw);
    let (wrong, _) = mech(&mut b, &e, i, &shape, opts);
    item.out = b.finish(&[wrong]);
    let d = check.check(&before, &after, &ev, &env, 0).unwrap_err();
    assert_eq!(d.code().as_str(), "SYN1704");
}

/// One anchor is one free value of both forms: an output that has it with another width is
/// refused by name, not read as the fill.
#[test]
fn a_free_value_of_two_widths_is_refused() {
    let text = read_text(3, 2, 2).replace("%4 = input \"i\" : i2", "%4 = const 0x3 : i2");
    let t = WordText::read(&text, "case").unwrap();
    let mut env = host_env("test");
    let mut pass = ExpandArrayGet::from_knobs(&env.knobs).unwrap();
    let before = subject(&t);
    let mut after = subject(&t);
    let mut ev = pass.run(&mut after, &mut env).unwrap();
    let item = &mut ev.items[0];
    // The mechanical form is its padding, a free value of 2 bits. The output is 0 for the fill
    // of the lowering, from a free value of 1 bit with the same anchor.
    let mut b = TermBuilder::new(fold_opts());
    let narrow = b.undef(1, Some(item.anchor.with_leaf(Leaf::Pad(0))));
    let out = b.ext(OpKind::Zext, narrow, 2);
    item.out = b.finish(&[out]);
    let d = ExpandRefinement::default()
        .check(&before, &after, &ev, &env, 0)
        .unwrap_err();
    assert_eq!(d.code().as_str(), "SYN1730", "{d:?}");
    assert!(
        d.message
            .contains("the free value `0 pad 0` has 2 bits and 1 bits"),
        "{}",
        d.message
    );
}

fn subject(text: &WordText) -> WordSubject {
    WordSubject {
        ir: text.ir.clone(),
        regions: craft_db::DpRegionTable::default(),
        onehot_conflicts: 1000,
    }
}

#[test]
fn a_comparison_the_solver_does_not_decide_is_syn1706_and_the_result_stays() {
    // 24 entries of 4 bits take the decoded form; with one conflict, no escalation and no local match the solver stops.
    let t = WordText::read(&read_text(24, 4, 5), "case").unwrap();
    let mut env = host_env("test");
    env.knobs
        .insert("sat.inproc_conflicts".to_owned(), KnobValue::Int(1));
    env.knobs
        .insert("check.sim_words".to_owned(), KnobValue::Int(1));
    env.knobs
        .insert("check.escalation_conflicts".to_owned(), KnobValue::Int(0));
    env.knobs
        .insert("check.local_match".to_owned(), KnobValue::Bool(false));
    let mut pass = ExpandArrayGet::from_knobs(&env.knobs).unwrap();
    let check = ExpandRefinement::default();
    let mut s = subject(&t);
    run_pass(&mut env, &mut pass, &mut s, &check).unwrap();
    let rest = check.take_rest();
    assert_eq!(rest.len(), 1, "{rest:?}");
    assert_eq!(rest[0].code().as_str(), "SYN1706");
    assert!(
        rest[0]
            .message
            .contains("1 array reads were not proved equal")
            && rest[0].message.contains("the first top anchor 0"),
        "{}",
        rest[0].message
    );
    assert!(
        s.ir.ops_of(s.ir.modules()[0])
            .iter()
            .all(|o| s.ir.op_kind(*o) != OpKind::ArrayGet)
    );
}

// ---- the knobs ------------------------------------------------------------------------------------

fn knobs(set: &[(&str, KnobValue)]) -> KnobValues {
    let mut k = host_env("test").knobs;
    for (n, v) in set {
        k.insert((*n).to_owned(), v.clone());
    }
    k
}

fn expand_with(text: &str, set: &[(&str, KnobValue)]) -> String {
    let t = WordText::read(text, "case").unwrap();
    let mut env = host_env("test");
    env.knobs = knobs(set);
    let mut pass = ExpandArrayGet::from_knobs(&env.knobs).unwrap();
    let check = ExpandRefinement::default();
    let mut s = subject(&t);
    run_pass(&mut env, &mut pass, &mut s, &check).unwrap();
    craft_word::text::print(&s.ir, &t.db().snapshot().design)
}

#[test]
fn the_decoded_knob_off_makes_every_read_the_tree() {
    let text = read_text(8, 4, 3);
    let on = expand_with(&text, &[]);
    let off = expand_with(
        &text,
        &[(
            "synth.word.expand_array_get.decoded",
            KnobValue::Bool(false),
        )],
    );
    assert!(on.contains("sext") && !on.contains("mux"), "{on}");
    assert!(off.contains("mux") && !off.contains("sext"), "{off}");
}

#[test]
fn a_decoded_read_of_16_rows_is_marked_and_one_of_15_is_not() {
    assert!(expand_with(&read_text(16, 2, 4), &[]).contains("onehot_mux array"));
    let small = expand_with(&read_text(15, 2, 4), &[]);
    assert!(!small.contains("onehot_mux"), "{small}");
}

#[test]
fn the_marked_read_has_no_one_hot_assumption_note() {
    let t = run(&read_text(16, 2, 4), "word(expand_array_get)");
    let report = craft_word::verify(
        &t.ir,
        &craft_db::DpRegionTable::default(),
        &craft_word::VerifyOptions::structural(1000),
    );
    assert!(
        report.diags.iter().all(|d| d.code().as_str() != "WRD0110"),
        "{:?}",
        report.diags
    );
}

/// A module of two reads of `n` entries of the widths `ws` that carry one anchor, built through
/// the IR (the verifier refuses two ops of one module with one anchor, `WRD0157`: this is the pass
/// alone, as a producer that broke the rule would give it).
fn two_reads_one_anchor(n: u32, ws: [u32; 2]) -> WordSubject {
    let mut ir = WordIr::new();
    let m = ir.add_module("top").unwrap();
    for (r, w) in ws.iter().enumerate() {
        let mut entries = Vec::new();
        for k in 0..n {
            let op = ir
                .add_op(
                    m,
                    OpSpec::Input {
                        name: &format!("e{r}_{k}"),
                        width: *w,
                    },
                    None,
                    None,
                )
                .unwrap();
            entries.push(ValueId::new(ir.op_results(op).start));
        }
        let arr = ir
            .add_op(m, OpSpec::ArrayCreate { args: &entries }, None, None)
            .unwrap();
        let idx = ir
            .add_op(
                m,
                OpSpec::Input {
                    name: &format!("i{r}"),
                    width: 3,
                },
                None,
                None,
            )
            .unwrap();
        let get = ir
            .add_op(
                m,
                OpSpec::ArrayGet {
                    a: ValueId::new(ir.op_results(arr).start),
                    i: ValueId::new(ir.op_results(idx).start),
                },
                None,
                None,
            )
            .unwrap();
        ir.set_op_anchor(get, Some(Anchor::source(0))).unwrap();
        ir.add_op(
            m,
            OpSpec::Output {
                name: &format!("o{r}"),
                value: ValueId::new(ir.op_results(get).start),
            },
            None,
            None,
        )
        .unwrap();
    }
    WordSubject {
        ir,
        regions: craft_db::DpRegionTable::default(),
        onehot_conflicts: 1000,
    }
}

#[test]
fn one_record_for_a_key_that_two_ops_refine_alike() {
    let mut env = host_env("test");
    let mut pass = ExpandArrayGet::from_knobs(&env.knobs).unwrap();
    let mut s = two_reads_one_anchor(5, [4, 4]);
    pass.run(&mut s, &mut env).unwrap();
    // Two decoded reads of 5 entries: the two padding ops of the tree, each once (the index has
    // 3 bits for 5 entries: no high bits).
    let keys: Vec<String> = pass
        .records
        .iter()
        .map(|r| format!("{} {}", r.module, r.anchor))
        .collect();
    assert_eq!(keys, ["top 0 pad 0", "top 0 pad 1"], "{keys:?}");
    assert_eq!(pass.counts.records, 2);
}

#[test]
fn two_refinements_of_one_key_that_differ_are_syn1709() {
    let mut env = host_env("test");
    let mut pass = ExpandArrayGet::from_knobs(&env.knobs).unwrap();
    let mut s = two_reads_one_anchor(5, [4, 8]);
    let d = pass.run(&mut s, &mut env).unwrap_err();
    assert_eq!(d.code().as_str(), "SYN1709", "{d:?}");
    assert!(
        d.message.contains("module top")
            && d.message.contains("is refined to")
            && d.message.contains("and to"),
        "{}",
        d.message
    );
}

#[test]
fn unread_array_ops_are_removed_without_an_array_get() {
    let text = "sc.word 1
module \"top\" {
  %0 = input \"a\" : i4
  %1 = undef : i4
  %2 = concat %0, %1 : i8
  %3 = bitcast %2 : !array<2 x i4>
  %4 = undef : i4
  %5 = array_create %0, %4 : !array<2 x i4>
  %6 = const 0x21 : !array<2 x i4>
  output \"o\" %0
}
";
    let t = WordText::read(text, "case").unwrap();
    let mut env = host_env("test");
    let mut pass = ExpandArrayGet::from_knobs(&env.knobs).unwrap();
    let check = ExpandRefinement::default();
    let mut s = subject(&t);
    let ran = run_pass(&mut env, &mut pass, &mut s, &check).unwrap();
    assert!(!ran.skipped, "pass must run on unread array values");
    assert_eq!(
        craft_word::check_stage(&s.ir, craft_word::Stage::Expand),
        vec![]
    );
    assert_eq!(craft_word::check_undef_single_use(&s.ir), vec![]);
    let printed = craft_word::text::print(&s.ir, &t.db().snapshot().design);
    assert!(!printed.contains("!array"), "{printed}");
    assert!(!printed.contains("bitcast"), "{printed}");
    assert!(!printed.contains("array_create"), "{printed}");
}

#[test]
fn unread_array_ops_beside_a_real_array_get_are_removed() {
    let text = "sc.word 1
module \"top\" {
  %0 = input \"a\" : i4
  %1 = input \"b\" : i4
  %2 = input \"i\" : i1
  %3 = array_create %0, %1 : !array<2 x i4>
  %4 = array_get %3, %2 : i4 anchor 0
  %5 = concat %1, %0 : i8
  %6 = bitcast %5 : !array<2 x i4>
  %7 = array_create %0, %1 : !array<2 x i4>
  %8 = const 0x21 : !array<2 x i4>
  output \"o\" %4
}
";
    let mut t = WordText::read(text, "case").unwrap();
    run_word(&mut t, "word(expand_array_get, expand_shiftx)", None).unwrap();
    assert_eq!(
        craft_word::check_stage(&t.ir, craft_word::Stage::ExpandShiftx),
        vec![]
    );
    let printed = t.print();
    assert!(!printed.contains("!array"), "{printed}");
    assert!(!printed.contains("bitcast"), "{printed}");
    assert!(!printed.contains("array_create"), "{printed}");
}

#[test]
fn canonicalize_and_expand_leave_no_array_when_inject_folds_over_cast() {
    let text = "sc.word 1
module \"top\" {
  %0 = input \"a\" : i4
  %1 = input \"b\" : i4
  %2 = input \"v\" : i4
  %3 = input \"s\" : i1
  %4 = not %3 : i1
  %5 = and %3, %4 : i1
  %6 = concat %1, %0 : i8
  %7 = bitcast %6 : !array<2 x i4>
  %8 = array_inject %7, %5, %2 : !array<2 x i4>
  %9 = array_get %8, %5 : i4 anchor 0
  output \"o\" %9
}
";
    let mut t = WordText::read(text, "case").unwrap();
    run_word(
        &mut t,
        "word(canonicalize, sroa, expand_array_get, expand_shiftx)",
        None,
    )
    .unwrap();
    assert_eq!(
        craft_word::check_stage(&t.ir, craft_word::Stage::ExpandShiftx),
        vec![]
    );
}

#[test]
fn unread_array_scan_does_not_probe_scalar_operands() {
    let mut ir = WordIr::new();
    let m = ir.add_module("top").unwrap();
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
        .unwrap();
    let mut cur = ValueId::new(ir.op_results(a).start);
    let arr0 = ir
        .add_op(
            m,
            OpSpec::Bitcast {
                a: cur,
                to: craft_word::Ty::array(2, 4).unwrap(),
            },
            None,
            None,
        )
        .unwrap();
    for _ in 0..200 {
        let next = ir
            .add_op(
                m,
                OpSpec::Nary {
                    kind: OpKind::Xor,
                    args: &[cur, cur],
                },
                None,
                None,
            )
            .unwrap();
        cur = ValueId::new(ir.op_results(next).start);
    }
    let arr1 = ir
        .add_op(
            m,
            OpSpec::Bitcast {
                a: cur,
                to: craft_word::Ty::array(2, 4).unwrap(),
            },
            None,
            None,
        )
        .unwrap();
    ir.add_op(
        m,
        OpSpec::Output {
            name: "o",
            value: cur,
        },
        None,
        None,
    )
    .unwrap();

    let mut env = host_env("test");
    let mut pass = ExpandArrayGet::from_knobs(&env.knobs).unwrap();
    let check = ExpandRefinement::default();
    let mut s = WordSubject {
        ir,
        regions: craft_db::DpRegionTable::default(),
        onehot_conflicts: 1000,
    };
    let ran = run_pass(&mut env, &mut pass, &mut s, &check).unwrap();
    assert!(!ran.skipped);
    assert!(!s.ir.is_alive(arr0) && !s.ir.is_alive(arr1));
    assert!(
        s.ir.probes().sparse.get() < 20,
        "scalar operands must not trigger sparse ValueRank probes: {}",
        s.ir.probes().sparse.get()
    );
}

#[test]
fn a_large_decoded_array_read_is_checked_in_units_with_the_same_answer_at_any_thread_count() {
    let text = read_text(2047, 10, 12);
    let run_one = |threads: usize, drop_record: bool| {
        craft_kernel::run_at(threads, || {
            let t = WordText::read(&text, "case").unwrap();
            let mut env = host_env("test");
            let mut pass = ExpandArrayGet::from_knobs(&env.knobs).unwrap();
            if drop_record {
                pass.cfg.fault = Some(sc_synth::ExpandFault::DropRecord);
            }
            let check = ExpandRefinement::default();
            let mut s = subject(&t);
            let res = run_pass(&mut env, &mut pass, &mut s, &check);
            (res.map(|_| check.take_rest()), pass.counts)
        })
        .unwrap()
    };
    let (res1, counts1) = run_one(1, false);
    let notes1 = res1.unwrap();
    assert_eq!(counts1.expanded, 1);
    assert_eq!(counts1.decoded, 1);
    assert_eq!(notes1.len(), 1, "{notes1:?}");
    assert_eq!(notes1[0].code().as_str(), "SYN1706");
    assert!(notes1[0].message.contains("1 array reads"), "{notes1:?}");
    let (res4, counts4) = run_one(4, false);
    assert_eq!(counts4, counts1);
    assert_eq!(res4.unwrap()[0].message, notes1[0].message);
    // A fault on the large unit-split item is still caught as SYN1704.
    let err = run_one(4, true).0.unwrap_err();
    assert_eq!(err.code().as_str(), "SYN1704");
    assert!(err.message.contains("anchor 0:"), "{}", err.message);
}
