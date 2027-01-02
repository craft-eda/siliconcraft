//! The pass `sroa` and its row check: what text cannot say (the codes with their messages, the
//! budget of the row check, the replay of a model, the thread count over many webs, the skip of
//! a design with no array). The one-rule cases are in `tests/passes/sroa/`.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::many_single_char_names,
    reason = "tests; n rows of w bits, i the index"
)]

use std::fmt::Write as _;

use craft_api::diag::Diagnostic;
use craft_kernel::run_at;
use craft_pass::{Check as _, Pass as _, Subject as _, run_pass};
use craft_word::{OpKind, StrId};
use sc_synth::host::{Mutation, WordText, host_env, run_word};
use sc_synth::{RowHooks, Sroa, SroaCfg, SroaFault, SroaRefinement, WordSubject};

/// A memory of `n` rows of `w` bits with one write port and one read port, as the pass gets it
/// from `memory_map`, with the rows named from the top.
fn memory(n: u32, w: u32, aw: u32) -> String {
    format!(
        "sc.word 1
module \"top\" {{
  %0 = input \"clk\" : i1
  %1 = input \"we\" : i1
  %2 = input \"a\" : i{aw}
  %3 = input \"d\" : i{w}
  %4 = input \"ra\" : i{aw}
  %5 = reg \"m[0:{}][{}:0]\" %0, %6 en %1 keep : !array<{n} x i{w}>
  %6 = array_inject %5, %2, %3 : !array<{n} x i{w}>
  %7 = array_get %5, %4 : i{w} anchor 0
  output \"o\" %7
}}
",
        n - 1,
        w - 1
    )
}

fn subject(t: &WordText) -> WordSubject {
    WordSubject {
        ir: t.ir.clone(),
        regions: t.regions(),
        onehot_conflicts: 1000,
    }
}

/// The pass with `fault` through the runner, with the row check `check`.
fn run_with(
    text: &str,
    fault: Option<SroaFault>,
    check: &SroaRefinement,
) -> Result<WordSubject, Diagnostic> {
    let t = WordText::read(text, "case").unwrap();
    let mut env = host_env("test");
    let mut pass = Sroa::with(SroaCfg {
        fault,
        evidence: true,
    });
    let mut s = subject(&t);
    run_pass(&mut env, &mut pass, &mut s, check)?;
    Ok(s)
}

fn fails(text: &str, fault: SroaFault) -> Diagnostic {
    run_with(text, Some(fault), &SroaRefinement::default()).unwrap_err()
}

// ---- I1, I2: no record, and what the pass carries --------------------------------------------

#[test]
fn a_swapped_row_is_syn1701_from_the_row_check_and_names_the_unit() {
    let d = fails(&memory(4, 2, 2), SroaFault::SwapRows);
    assert_eq!(d.code().as_str(), "SYN1701");
    assert!(
        d.message.starts_with("module top: data of element ")
            && d.message.contains("of register \"m[0:3][1:0]\"")
            && d.message.contains("the evaluator confirms it")
            && d.message.contains("inputs "),
        "{}",
        d.message
    );
}

#[test]
fn a_dropped_keep_flag_tag_or_anchor_is_syn1705_and_says_which() {
    let text = "sc.word 1
dp_region #0 \"p\"
module \"top\" {
  %0 = input \"clk\" : i1
  %1 = input \"a\" : i1
  %2 = input \"d\" : i2
  %3 = reg \"m[0:1][1:0]\" %0, %4 keep : !array<2 x i2> #0
  %4 = array_inject %3, %1, %2 : !array<2 x i2>
  %5 = array_get %3, %1 : i2 #0 anchor 0
  output \"o\" %5
}
";
    for (fault, what) in [
        (
            SroaFault::DropKeep,
            "element 0 of register \"m[0:1][1:0]\" has another keep flag than the register",
        ),
        (
            SroaFault::DropTag,
            "element 0 of register \"m[0:1][1:0]\" has another region tag than the register",
        ),
    ] {
        let d = fails(text, fault);
        assert_eq!(d.code().as_str(), "SYN1705", "{fault:?}");
        assert_eq!(d.message, format!("module top: {what}"), "{fault:?}");
    }
    let d = fails(text, SroaFault::DropAnchor);
    assert_eq!(d.code().as_str(), "SYN1705");
    assert!(
        d.message.starts_with("module top: the read ")
            && d.message.contains("was rebuilt as")
            && d.message.ends_with("with another anchor"),
        "{}",
        d.message
    );
}

#[test]
fn the_pass_refines_nothing_so_it_writes_no_record() {
    // A read past the end and a free value in the write data: the pass is a mechanical form with
    // no refinement, and its row check proves the rows with one free input for each pair of reads.
    let text = "sc.word 1
module \"top\" {
  %0 = input \"clk\" : i1
  %1 = input \"a\" : i2
  %2 = input \"ra\" : i2
  %3 = undef : i2 anchor 0
  %4 = reg \"m[0:1][1:0]\" %0, %5 : !array<2 x i2>
  %5 = array_inject %4, %1, %3 : !array<2 x i2>
  %6 = array_get %4, %2 : i2 anchor 1
  output \"o\" %6
}
";
    let check = SroaRefinement::default();
    let s = run_with(text, None, &check).unwrap();
    assert_eq!(check.take_rest().len(), 0);
    assert_eq!(check.take_undecided(), 0);
    assert!(check.take_units() > 0);
    assert_eq!(craft_word::check_undef_single_use(&s.ir), vec![]);
}

/// The `undef` ops of the only module of `s`, with their anchors.
fn undefs(s: &WordSubject) -> Vec<Option<craft_word::Anchor>> {
    let m = s.ir.modules()[0];
    s.ir.ops_of(m)
        .into_iter()
        .filter(|o| s.ir.op_kind(*o) == OpKind::Undef)
        .map(|o| s.ir.op_anchor(o))
        .collect()
}

#[test]
fn an_undef_in_the_write_data_of_a_four_row_array_is_one_undef_for_each_row() {
    // The write data is free and the index is not constant: each row reads its own copy of the
    // free value, with the anchor of the source op and the leaf of the copy, so each has one use.
    let text = "sc.word 1
module \"top\" {
  %0 = input \"clk\" : i1
  %1 = input \"a\" : i2
  %2 = input \"ra\" : i2
  %3 = undef : i2 anchor 7
  %4 = reg \"m[0:3][1:0]\" %0, %5 : !array<4 x i2>
  %5 = array_inject %4, %1, %3 : !array<4 x i2>
  %6 = array_get %4, %2 : i2 anchor 1
  output \"o\" %6
}
";
    let check = SroaRefinement::default();
    let s = run_with(text, None, &check).unwrap();
    assert_eq!(check.take_rest().len(), 0);
    assert_eq!(craft_word::check_undef_single_use(&s.ir), vec![]);
    let pads: Vec<_> = (0..4)
        .map(|d| Some(craft_word::Anchor::source(7).with_leaf(craft_word::Leaf::Pad(d))))
        .collect();
    assert_eq!(undefs(&s), pads);
}

#[test]
fn an_undef_in_the_cone_of_the_write_data_is_one_undef_for_each_row() {
    // The write data reads the element at the index and a free value: the cone is cloned for each
    // row, and each clone reads its own copy of the free value.
    let text = "sc.word 1
module \"top\" {
  %0 = input \"clk\" : i1
  %1 = input \"a\" : i2
  %2 = input \"ra\" : i2
  %3 = undef : i2 anchor 0
  %4 = reg \"m[0:3][1:0]\" %0, %7 : !array<4 x i2>
  %5 = array_get %4, %1 : i2 anchor 1
  %6 = or %5, %3 : i2
  %7 = array_inject %4, %1, %6 : !array<4 x i2>
  %8 = array_get %4, %2 : i2 anchor 2
  output \"o\" %8
}
";
    let check = SroaRefinement::default();
    let s = run_with(text, None, &check).unwrap();
    assert_eq!(check.take_rest().len(), 0);
    assert_eq!(craft_word::check_undef_single_use(&s.ir), vec![]);
    let pads: Vec<_> = (0..4)
        .map(|d| Some(craft_word::Anchor::source(0).with_leaf(craft_word::Leaf::Pad(d))))
        .collect();
    assert_eq!(undefs(&s), pads);
}

#[test]
fn an_undef_index_or_select_is_one_frozen_choice_for_all_rows() {
    // A free index of a write and a free select of an array mux are one choice for every row:
    // the rows read one `freeze` of the free value, so it keeps one use and no row picks alone.
    let text = "sc.word 1
module \"top\" {
  %0 = input \"clk\" : i1
  %1 = input \"d\" : i2
  %2 = input \"ra\" : i2
  %3 = undef : i2 anchor 0
  %4 = undef : i1 anchor 1
  %5 = reg \"m[0:3][1:0]\" %0, %7 : !array<4 x i2>
  %6 = array_inject %5, %3, %1 : !array<4 x i2>
  %7 = mux %4, %6, %5 : !array<4 x i2>
  %8 = array_get %5, %2 : i2 anchor 2
  output \"o\" %8
}
";
    let check = SroaRefinement::default();
    let s = run_with(text, None, &check).unwrap();
    assert_eq!(check.take_rest().len(), 0);
    assert_eq!(craft_word::check_undef_single_use(&s.ir), vec![]);
    assert_eq!(
        undefs(&s),
        vec![
            Some(craft_word::Anchor::source(0)),
            Some(craft_word::Anchor::source(1))
        ]
    );
    let m = s.ir.modules()[0];
    let freezes =
        s.ir.ops_of(m)
            .into_iter()
            .filter(|o| s.ir.op_kind(*o) == OpKind::Freeze)
            .count();
    assert_eq!(freezes, 2);
}

#[test]
fn element_zero_is_row_zero_of_the_name_and_the_last_element_is_the_last_row() {
    let text = "sc.word 1
module \"top\" {
  %0 = input \"clk\" : i1
  %1 = input \"d\" : i8
  %2 = reg \"m[0:3][1:0]\" %0, %6 : !array<4 x i2>
  %3 = const 0x0 : i2
  %4 = const 0x3 : i2
  %5 = array_get %2, %3 : i2 anchor 0
  %6 = bitcast %1 : !array<4 x i2>
  %7 = array_get %2, %4 : i2 anchor 1
  output \"first\" %5
  output \"last\" %7
}
";
    let s = run_with(text, None, &SroaRefinement::default()).unwrap();
    let ir = &s.ir;
    let m = ir.modules()[0];
    let driver = |name: &str| {
        let out = ir
            .ops_of(m)
            .into_iter()
            .find(|o| {
                ir.op_kind(*o) == OpKind::Output && ir.str(StrId::new(ir.op_attr(*o)[0])) == name
            })
            .unwrap();
        ir.value_op(ir.op_args(out)[0])
    };
    let reg_name = |op| ir.str(StrId::new(ir.op_attr(op)[1])).to_owned();
    assert_eq!(ir.op_kind(driver("first")), OpKind::Reg);
    assert_eq!(reg_name(driver("first")), "m[0][1:0]");
    assert_eq!(reg_name(driver("last")), "m[3][1:0]");
    // Row 0 takes the lowest bits of the array that the `bitcast` makes.
    let d0 = ir.op_args(driver("first"))[1];
    assert_eq!(ir.op_kind(ir.value_op(d0)), OpKind::Extract);
    assert_eq!(ir.op_attr(ir.value_op(d0))[0], 0);
}

#[test]
fn a_read_of_another_array_taken_for_the_element_of_the_inject_is_syn1701() {
    // `m[a] <= n[a]`: the read is of `n`, not of the array the write changes, so the element of
    // `m` is no substitute for it. `subst_any_array` takes it for one.
    let text = "sc.word 1
module \"top\" {
  %0 = input \"clk\" : i1
  %1 = input \"a\" : i2
  %2 = reg \"m[0:3][1:0]\" %0, %5 : !array<4 x i2>
  %3 = reg \"n[0:3][1:0]\" %0, %3 : !array<4 x i2>
  %4 = array_get %3, %1 : i2 anchor 0
  %5 = array_inject %2, %1, %4 : !array<4 x i2>
  %6 = input \"ra\" : i2
  %7 = array_get %2, %6 : i2 anchor 1
  output \"o\" %7
}
";
    assert!(run_with(text, None, &SroaRefinement::default()).is_ok());
    let d = fails(text, SroaFault::SubstAnyArray);
    assert_eq!(d.code().as_str(), "SYN1701");
    assert!(
        d.message.starts_with("module top: data of element ")
            && d.message.contains("of register \"m[0:3][1:0]\""),
        "{}",
        d.message
    );
}

#[test]
fn a_read_in_a_merge_that_is_not_substituted_is_the_same_function_with_a_shared_read() {
    // `skip_subst` leaves one shared read for every row: it is correct, so only the text of the
    // result shows it (the case `a_masked_write_reads_the_element_of_each_row`).
    let text = "sc.word 1
module \"top\" {
  %0 = input \"clk\" : i1
  %1 = input \"a\" : i2
  %2 = input \"d\" : i2
  %3 = reg \"m[0:3][1:0]\" %0, %7 : !array<4 x i2>
  %4 = array_get %3, %1 : i2 anchor 0
  %5 = const 0x1 : i2
  %6 = or %2, %4 : i2
  %7 = array_inject %3, %1, %6 : !array<4 x i2>
  output \"o\" %6
}
";
    let reads = |fault| {
        let s = run_with(text, fault, &SroaRefinement::default()).unwrap();
        let m = s.ir.modules()[0];
        s.ir.ops_of(m)
            .into_iter()
            .filter(|o| s.ir.op_kind(*o) == OpKind::ArrayGet)
            .count()
    };
    assert_eq!(reads(None), 1, "the output reads the read, so one stays");
    let text2 = text.replace("output \"o\" %6", "output \"o\" %2");
    let n = |fault| {
        let s = run_with(&text2, fault, &SroaRefinement::default()).unwrap();
        let m = s.ir.modules()[0];
        s.ir.ops_of(m)
            .into_iter()
            .filter(|o| s.ir.op_kind(*o) == OpKind::ArrayGet)
            .count()
    };
    assert_eq!(n(None), 0, "substituted in every row, no read is left");
    assert_eq!(n(Some(SroaFault::SkipSubst)), 1);
}

// ---- the row check: budget, replay ---------------------------------------------------------------

#[test]
fn a_starved_budget_is_syn1702_and_the_result_stays() {
    // Without the hash of the clauses: with it the two sides of these units are the same gates
    // and need no conflict (`tests/it/golden_word.rs`, the register file read).
    let check = SroaRefinement::with_hooks(RowHooks {
        conflicts: Some(0),
        no_hash: true,
        no_sweep: true,
        ..RowHooks::default()
    });
    let s = run_with(&memory(4, 2, 2), None, &check).unwrap();
    assert_ne!(s.ir.ops_of(s.ir.modules()[0]).len(), 0);
    let rest = check.take_rest();
    assert_eq!(rest.len(), 1, "{rest:?}");
    assert_eq!(rest[0].code().as_str(), "SYN1702");
    assert!(
        rest[0]
            .message
            .contains("units of the row check were not decided")
            && rest[0].message.contains("the first top "),
        "{}",
        rest[0].message
    );
    assert!(check.take_undecided() > 0);
    // The sweep merges what the two sides compute alike, so the same budget leaves nothing open.
    let check = SroaRefinement::with_hooks(RowHooks {
        conflicts: Some(0),
        no_hash: true,
        ..RowHooks::default()
    });
    run_with(&memory(4, 2, 2), None, &check).unwrap();
    assert_eq!(check.take_undecided(), 0);
    assert_eq!(check.take_rest().len(), 0);
}

#[test]
fn a_model_that_the_evaluator_does_not_confirm_is_syn1703() {
    let check = SroaRefinement::with_hooks(RowHooks {
        blind_replay: true,
        ..RowHooks::default()
    });
    let d = run_with(&memory(4, 2, 2), Some(SroaFault::SwapRows), &check).unwrap_err();
    assert_eq!(d.code().as_str(), "SYN1703");
    assert!(
        d.message
            .contains("differs by the equivalence checker but not by the evaluator"),
        "{}",
        d.message
    );
}

#[test]
fn a_cone_with_an_array_that_no_web_made_is_syn1712() {
    // Two array registers in two webs; the evidence of the first is dropped, so the cone of the
    // second reads an array register that the check does not know.
    let text = "sc.word 1
module \"top\" {
  %0 = input \"clk\" : i1
  %1 = input \"i\" : i1
  %2 = reg \"p[0:1][1:0]\" %0, %6 : !array<2 x i2>
  %3 = reg \"q[0:1][1:0]\" %0, %5 : !array<2 x i2>
  %4 = array_get %2, %1 : i2 anchor 0
  %5 = array_inject %3, %1, %4 : !array<2 x i2>
  %6 = array_inject %2, %1, %4 : !array<2 x i2>
  output \"o\" %4
}
";
    let t = WordText::read(text, "case").unwrap();
    let before = subject(&t);
    let mut after = subject(&t);
    let mut env = host_env("test");
    let mut pass = Sroa::with(SroaCfg {
        fault: None,
        evidence: true,
    });
    let mut evidence = pass.run(&mut after, &mut env).unwrap();
    assert_eq!(evidence.webs.len(), 2);
    evidence.webs.remove(0);
    let d = SroaRefinement::default()
        .check(&before, &after, &evidence, &env, 1)
        .unwrap_err();
    assert_eq!(d.code().as_str(), "SYN1712");
    assert!(d.message.starts_with("module top: "), "{}", d.message);
}

/// Runs `sroa` on `text`, replaces operand `slot` of the single `kind` op (which must read
/// element 0 of the split register) with element 1, and checks that the row check rejects it
/// with `SYN1701` (proving `kind` is traced through `Side::is_logic`, not bypassed as a leaf).
fn corrupt_elem_arg_is_syn1701(text: &str, kind: OpKind, slot: u32) {
    let t = WordText::read(text, "case").unwrap();
    let before = subject(&t);
    let mut after = subject(&t);
    let mut env = host_env("test");
    let mut pass = Sroa::with(SroaCfg {
        fault: None,
        evidence: true,
    });
    let evidence = pass.run(&mut after, &mut env).unwrap();
    let m = after.ir.modules()[0];
    let regs: Vec<_> = after
        .ir
        .ops_of(m)
        .into_iter()
        .filter(|o| after.ir.op_kind(*o) == OpKind::Reg)
        .collect();
    let r0 = craft_word::ValueId::new(after.ir.op_results(regs[0]).start);
    let r1 = craft_word::ValueId::new(after.ir.op_results(regs[1]).start);
    let op = after
        .ir
        .ops_of(m)
        .into_iter()
        .find(|o| after.ir.op_kind(*o) == kind)
        .unwrap();
    assert_eq!(after.ir.op_args(op)[slot as usize], r0);
    after.ir.set_arg(op, slot, r1).unwrap();
    let d = SroaRefinement::default()
        .check(&before, &after, &evidence, &env, 1)
        .unwrap_err();
    assert_eq!(
        d.code().as_str(),
        "SYN1701",
        "{}: {}",
        kind.name(),
        d.message
    );
}

fn no_sweep_check() -> SroaRefinement {
    SroaRefinement::with_hooks(RowHooks {
        no_sweep: true,
        ..RowHooks::default()
    })
}

#[test]
fn a_cone_with_a_non_onehot_select_is_proved_without_syn1703() {
    // A `onehot_mux` whose select can be 0 or multi-bit 1 in the write cone of an array
    // register (`gold_ticket_q` in `ara_sequencer`), reading both an input and an element of
    // the split register: the check gives both sides one input for the non-one-hot result
    // instead of independent `Op::Free` nodes.
    let text = "sc.word 1
module \"top\" {
  %0 = input \"clk\" : i1
  %1 = input \"sel\" : i3
  %2 = input \"b\" : i2
  %3 = input \"c\" : i2
  %4 = input \"i\" : i1
  %5 = reg \"m[0:1][1:0]\" %0, %9 : !array<2 x i2>
  %6 = const 0x0 : i1
  %7 = array_get %5, %6 : i2 anchor 0
  %8 = onehot_mux %1, %7, %2, %3 : i2
  %9 = array_inject %5, %4, %8 : !array<2 x i2>
  %10 = array_get %5, %6 : i2 anchor 1
  output \"o\" %10
}
";
    run_with(text, None, &SroaRefinement::default()).unwrap();
    // Both the swept path and per-unit SAT path must prove without SYN1703.
    run_with(text, None, &no_sweep_check()).unwrap();
    let d = fails(text, SroaFault::SwapRows);
    assert_eq!(d.code().as_str(), "SYN1701", "{}", d.message);
    corrupt_elem_arg_is_syn1701(text, OpKind::OnehotMux, 1);

    // Also when the register data is `array_create` (as `retype_array_reg` builds `gold_ticket_q`)
    // and when the select is always non-one-hot (constant 0).
    let created = "sc.word 1
module \"top\" {
  %0 = input \"clk\" : i1
  %1 = input \"sel\" : i3
  %2 = input \"a\" : i1
  %3 = input \"b\" : i1
  %4 = input \"c\" : i1
  %5 = input \"d\" : i1
  %6 = onehot_mux %1, %2, %3, %4 : i1
  %7 = reg \"g[0:1][0:0]\" %0, %8 : !array<2 x i1>
  %8 = array_create %6, %5 : !array<2 x i1>
  %9 = const 0x0 : i1
  %10 = array_get %7, %9 : i1 anchor 0
  output \"o\" %10
}
";
    run_with(created, None, &SroaRefinement::default()).unwrap();
    let d = fails(created, SroaFault::SwapRows);
    assert_eq!(d.code().as_str(), "SYN1701", "{}", d.message);

    let always_zero = text.replace("%1 = input \"sel\" : i3", "%1 = const 0x0 : i3");
    run_with(&always_zero, None, &SroaRefinement::default()).unwrap();
}

#[test]
fn a_cone_with_a_shiftx_past_the_end_is_proved_without_syn1703() {
    // A `shiftx` whose start can reach or pass the operand width, reading both an input and an
    // element of the split register (`read_by_structure` leaves the read out of the pair units).
    let text = "sc.word 1
module \"top\" {
  %0 = input \"clk\" : i1
  %1 = input \"v\" : i4
  %2 = input \"s\" : i3
  %3 = input \"i\" : i1
  %4 = reg \"m[0:1][2:0]\" %0, %9 : !array<2 x i3>
  %5 = const 0x0 : i1
  %6 = array_get %4, %5 : i3 anchor 0
  %7 = shiftx %6, %2 : i4 anchor 1
  %8 = extract %7, 0 : i3
  %9 = array_inject %4, %3, %8 : !array<2 x i3>
  %10 = array_get %4, %5 : i3 anchor 2
  output \"o\" %10
}
";
    run_with(text, None, &SroaRefinement::default()).unwrap();
    run_with(text, None, &no_sweep_check()).unwrap();
    let d = fails(text, SroaFault::SwapRows);
    assert_eq!(d.code().as_str(), "SYN1701", "{}", d.message);

    // A narrow start (`ws < aw`) that still pushes the window past the top of `v`.
    let narrow_start = "sc.word 1
module \"top\" {
  %0 = input \"clk\" : i1
  %1 = input \"v\" : i5
  %2 = input \"s\" : i2
  %3 = input \"i\" : i1
  %4 = reg \"m[0:1][3:0]\" %0, %6 : !array<2 x i4>
  %5 = shiftx %1, %2 : i4 anchor 0
  %6 = array_inject %4, %3, %5 : !array<2 x i4>
  %7 = const 0x0 : i1
  %8 = array_get %4, %7 : i4 anchor 1
  output \"o\" %8
}
";
    run_with(narrow_start, None, &SroaRefinement::default()).unwrap();
    corrupt_elem_arg_is_syn1701(text, OpKind::Shiftx, 0);
}

#[test]
fn a_cone_with_a_division_by_zero_is_proved_without_syn1703() {
    for (op, kind) in [
        ("divu", OpKind::DivU),
        ("divs", OpKind::DivS),
        ("modu", OpKind::ModU),
        ("mods", OpKind::ModS),
    ] {
        let text = format!(
            "sc.word 1
module \"top\" {{
  %0 = input \"clk\" : i1
  %1 = input \"b\" : i4
  %2 = input \"i\" : i1
  %3 = reg \"m[0:1][3:0]\" %0, %7 : !array<2 x i4>
  %4 = const 0x0 : i1
  %5 = array_get %3, %4 : i4 anchor 0
  %6 = {op} %5, %1 : i4
  %7 = array_inject %3, %2, %6 : !array<2 x i4>
  %8 = array_get %3, %4 : i4 anchor 1
  output \"o\" %8
}}
"
        );
        run_with(&text, None, &SroaRefinement::default()).unwrap();
        run_with(&text, None, &no_sweep_check()).unwrap();
        let d = fails(&text, SroaFault::SwapRows);
        assert_eq!(d.code().as_str(), "SYN1701", "{op}: {}", d.message);
        corrupt_elem_arg_is_syn1701(&text, kind, 0);

        let const_zero = text.replace("%1 = input \"b\" : i4", "%1 = const 0x0 : i4");
        run_with(&const_zero, None, &SroaRefinement::default()).unwrap();
    }
}

// ---- the sweep of the miter of a web -------------------------------------------------------------

/// A register of `rows` rows of 4 bits written by a chain of `chain` writes at inputs, and read
/// whole as an integer.
fn chain(rows: u32, chain: u32) -> String {
    let mut t = String::from(
        "sc.word 1\nmodule \"top\" {\n  %0 = input \"clk\" : i1\n  %1 = input \"d\" : i4\n",
    );
    let iw = 32 - (rows - 1).leading_zeros();
    for j in 0..chain {
        let _ = writeln!(t, "  %{} = input \"i{j}\" : i{iw}", 2 + j);
    }
    let reg = 2 + chain;
    let first = reg + 1;
    let _ = writeln!(
        t,
        "  %{reg} = reg \"p[0:{}][3:0]\" %0, %{} : !array<{rows} x i4>",
        rows - 1,
        first + chain - 1
    );
    for j in 0..chain {
        let prev = if j == 0 { reg } else { first + j - 1 };
        let _ = writeln!(
            t,
            "  %{} = array_inject %{prev}, %{}, %1 : !array<{rows} x i4>",
            first + j,
            2 + j
        );
    }
    let _ = writeln!(
        t,
        "  %{} = bitcast %{} : i{}\n  output \"o\" %{}\n}}",
        first + chain,
        first + chain - 1,
        rows * 4,
        first + chain
    );
    t
}

#[test]
fn the_bits_behind_a_chain_of_writes_are_proved_by_the_sweep_and_need_no_call() {
    let text = chain(8, 12);
    let check = SroaRefinement::default();
    run_with(&text, None, &check).unwrap();
    assert_eq!(check.take_solves(), 0, "every bit merged in the sweep");
    // Fault: with no sweep every bit of every unit has a call of its own.
    let check = SroaRefinement::with_hooks(RowHooks {
        no_sweep: true,
        ..RowHooks::default()
    });
    run_with(&text, None, &check).unwrap();
    assert!(check.take_solves() >= 32, "one call per bit");
}

/// The check of the text `before` against the pass run on the text `after`.
fn checked(before: &str, after: &str, hooks: RowHooks) -> (Result<(), Diagnostic>, SroaRefinement) {
    let (tb, ta) = (
        WordText::read(before, "case").unwrap(),
        WordText::read(after, "case").unwrap(),
    );
    let before = subject(&tb);
    let mut after = subject(&ta);
    let mut env = host_env("test");
    let mut pass = Sroa::with(SroaCfg {
        fault: None,
        evidence: true,
    });
    let evidence = pass.run(&mut after, &mut env).unwrap();
    let check = SroaRefinement::with_hooks(hooks);
    let r = check.check(&before, &after, &evidence, &env, 1).map(|_| ());
    (r, check)
}

/// A two-row register written at an index that is `a * b` before the pass and `b * a` after it
/// (`i6` operands): one function in two shapes of gates that need a proof, and no cheap merge.
fn product_index(write: &str) -> String {
    format!(
        "sc.word 1
module \"top\" {{
  %0 = input \"clk\" : i1
  %1 = input \"a\" : i6
  %2 = input \"b\" : i6
  %3 = input \"d\" : i2
  %4 = reg \"p[0:1][1:0]\" %0, %8 : !array<2 x i2>
  %5 = mul %1, %2 : i6
  %6 = mul %2, %1 : i6
  %7 = extract %{write}, 5 : i1
  %8 = array_inject %4, %7, %3 : !array<2 x i2>
  output \"o\" %5
  output \"q\" %6
}}
"
    )
}

#[test]
fn a_hard_equality_is_syn1702_with_the_sweep_on() {
    let (before, after) = (product_index("5"), product_index("6"));
    // The budget of one conflict: the sweep and the calls of the bits are starved alike.
    let hooks = |no_sweep| RowHooks {
        conflicts: Some(1),
        no_sweep,
        ..RowHooks::default()
    };
    let (r, check) = checked(&before, &after, hooks(false));
    r.unwrap();
    let rest = check.take_rest();
    assert_eq!(rest.len(), 1, "{rest:?}");
    assert_eq!(rest[0].code().as_str(), "SYN1702");
    assert!(check.take_undecided() > 0);
}

// ---- I7: the codes of the plan -------------------------------------------------------------------

#[test]
fn a_name_that_names_no_element_is_syn1710() {
    // `m` names one bit, not the eight bits of four elements of two.
    let text = memory(4, 2, 2).replace("m[0:3][1:0]", "m");
    let mut t = WordText::read(&text, "case");
    if let Ok(t) = t.as_mut() {
        let d = run_word(t, "word(sroa)", None).unwrap_err();
        assert_eq!(d.code().as_str(), "SYN1710");
        assert!(
            d.message.contains("module top")
                && d.message.contains("reg \"m\"")
                && d.message.contains("must name all 8 bits"),
            "{}",
            d.message
        );
    } else {
        // The reader refuses a name that is no name of the bits of its register first.
        assert!(t.is_err());
    }
}

#[test]
fn a_loop_through_array_values_is_syn1711() {
    // `mux` of arrays that read each other: the verifier refuses it, the pass is built to refuse
    // it too, because the order of its producers does not exist.
    let text = "sc.word 1
module \"top\" {
  %0 = input \"clk\" : i1
  %1 = input \"s\" : i1
  %2 = reg \"q[0:1][1:0]\" %0, %3 : !array<2 x i2>
  %3 = mux %1, %2, %4 : !array<2 x i2>
  %4 = mux %1, %3, %2 : !array<2 x i2>
  %5 = input \"i\" : i1
  %6 = array_get %3, %5 : i2 anchor 0
  output \"o\" %6
}
";
    let t = WordText::read(text, "case");
    // The reader's verifier may refuse the loop already; if not, the pass does.
    if let Ok(t) = t {
        let mut s = subject(&t);
        let mut env = host_env("test");
        let d = Sroa::with(SroaCfg::default())
            .run(&mut s, &mut env)
            .unwrap_err();
        assert_eq!(d.code().as_str(), "SYN1711");
        assert!(
            d.message.contains("the array values form a loop"),
            "{}",
            d.message
        );
    }
}

// ---- the skip, and a design that is in the stage ---------------------------------------------------

#[test]
fn a_design_with_no_array_value_skips_the_pass_and_one_with_an_array_register_runs_it() {
    let plain = WordText::read(
        "sc.word 1\nmodule \"top\" {\n  %0 = input \"a\" : i2\n  output \"o\" %0\n}\n",
        "case",
    )
    .unwrap();
    let s = subject(&plain);
    assert!(!s.holds_kinds(&["!array"]));
    let t = WordText::read(&memory(2, 2, 1), "case").unwrap();
    assert!(subject(&t).holds_kinds(&["!array"]));
    // An array register that only a `bitcast` reads holds no `array_*` op, and still runs.
    let only_cast = "sc.word 1
module \"top\" {
  %0 = input \"clk\" : i1
  %1 = input \"d\" : i4
  %2 = reg \"q[0:1][1:0]\" %0, %3 : !array<2 x i2>
  %3 = bitcast %1 : !array<2 x i2>
  %4 = bitcast %2 : i4
  output \"o\" %4
}
";
    let t = WordText::read(only_cast, "case").unwrap();
    assert!(subject(&t).holds_kinds(&["!array"]));
    let mut env = host_env("test");
    let mut s = subject(&t);
    let mut pass = Sroa::with(SroaCfg::default());
    let report = run_pass(&mut env, &mut pass, &mut s, &SroaRefinement::default()).unwrap();
    assert!(!report.skipped);
    assert_eq!(pass.counts.rows, 2);
    // The one on a design with no array is skipped: no run, no work.
    let mut s = subject(&plain);
    let mut pass = Sroa::with(SroaCfg::default());
    let report = run_pass(&mut env, &mut pass, &mut s, &SroaRefinement::default()).unwrap();
    assert!(report.skipped);
}

#[test]
fn an_array_that_is_in_the_stage_already_is_the_same_ir() {
    let text = "sc.word 1
module \"top\" {
  %0 = input \"x\" : i2
  %1 = input \"y\" : i2
  %2 = array_create %0, %1 : !array<2 x i2>
  %3 = input \"i\" : i1
  %4 = array_get %2, %3 : i2 anchor 0
  output \"o\" %4
}
";
    let t = WordText::read(text, "case").unwrap();
    let mut s = subject(&t);
    let mut env = host_env("test");
    let mut pass = Sroa::with(SroaCfg::default());
    pass.run(&mut s, &mut env).unwrap();
    assert!(s.ir.content_eq(&t.ir));
    assert_eq!(pass.counts, sc_synth::SroaCounts::default());
}

// ---- I4: the thread count --------------------------------------------------------------------------

/// `count` array registers of different shapes (one with a masked write, one with a write that
/// reads another array) and one large register of 512 rows of 16 bits.
fn many_webs(count: u32) -> String {
    let mut t = String::from(
        "sc.word 1\nmodule \"top\" {\n  %0 = input \"clk\" : i1\n  %1 = input \"we\" : i1\n",
    );
    let mut at = 2u32;
    let mut outs = Vec::new();
    for r in 0..count {
        let n = [2u32, 4, 8, 16][(r % 4) as usize];
        let w = [2u32, 3, 4][(r % 3) as usize];
        let aw = 32 - (n - 1).leading_zeros();
        let (a, d, ra) = (at, at + 1, at + 2);
        let _ = writeln!(t, "  %{a} = input \"a{r}\" : i{aw}");
        let _ = writeln!(t, "  %{d} = input \"d{r}\" : i{w}");
        let _ = writeln!(t, "  %{ra} = input \"ra{r}\" : i{aw}");
        let (q, k, get, and, or, inj, rd) =
            (at + 3, at + 4, at + 5, at + 6, at + 7, at + 8, at + 9);
        let _ = writeln!(
            t,
            "  %{q} = reg \"m{r}[0:{}][{}:0]\" %0, %{inj} en %1 : !array<{n} x i{w}>",
            n - 1,
            w - 1
        );
        let _ = writeln!(t, "  %{k} = const 0x1 : i{w}");
        let _ = writeln!(t, "  %{get} = array_get %{q}, %{a} : i{w} anchor {}", 2 * r);
        let _ = writeln!(t, "  %{and} = and %{d}, %{k} : i{w}");
        let _ = writeln!(t, "  %{or} = or %{and}, %{get} : i{w}");
        let _ = writeln!(
            t,
            "  %{inj} = array_inject %{q}, %{a}, %{or} : !array<{n} x i{w}>"
        );
        let _ = writeln!(
            t,
            "  %{rd} = array_get %{q}, %{ra} : i{w} anchor {}",
            2 * r + 1
        );
        outs.push((r, rd));
        at += 10;
    }
    for (r, v) in outs {
        let _ = writeln!(t, "  output \"o{r}\" %{v}");
    }
    t.push_str("}\n");
    t
}

fn sroa_at(text: &str, threads: usize) -> (String, sc_synth::SroaCounts, u32) {
    run_at(threads, || {
        let t = WordText::read(text, "case").unwrap();
        let mut env = host_env("test");
        let mut pass = Sroa::with(SroaCfg {
            fault: None,
            evidence: true,
        });
        let check = SroaRefinement::default();
        let mut s = subject(&t);
        run_pass(&mut env, &mut pass, &mut s, &check).unwrap();
        let rest = check.take_rest();
        assert!(rest.is_empty(), "{rest:?}");
        let units = check.take_units();
        (
            craft_word::text::print(&s.ir, &t.db().snapshot().design),
            pass.counts,
            units,
        )
    })
    .unwrap()
}

#[test]
fn sixty_four_webs_give_the_same_text_counts_and_units_at_one_two_and_four_threads() {
    let text = many_webs(64);
    let (one, counts, units) = sroa_at(&text, 1);
    assert_eq!(counts.webs, 64);
    assert!(counts.rows > 300, "{counts:?}");
    assert!(units > 300, "{units}");
    for threads in [2, 4] {
        let (many, c, u) = sroa_at(&text, threads);
        assert_eq!((c, u), (counts, units), "{threads} threads");
        assert_eq!(many, one, "{threads} threads");
    }
}

#[test]
fn one_large_register_gives_the_same_text_at_one_and_four_threads() {
    let text = memory(512, 16, 9);
    let (one, counts, _) = sroa_at(&text, 1);
    assert_eq!((counts.webs, counts.rows), (1, 512));
    let (four, ..) = sroa_at(&text, 4);
    assert_eq!(four, one);
}

// ---- the single use of a free value in the places that read it more than once ----------------------

/// Runs the pass and requires that the check passes and every `undef` has one reader.
fn single_use_after(text: &str) -> WordSubject {
    let check = SroaRefinement::default();
    let s = run_with(text, None, &check).unwrap();
    assert_eq!(check.take_rest().len(), 0);
    assert_eq!(craft_word::check_undef_single_use(&s.ir), vec![]);
    s
}

#[test]
fn a_free_write_at_a_constant_index_that_several_ops_read_is_one_frozen_choice() {
    // Row 1 of the register is the write data. The inject result feeds the next state of the
    // register, a read and a bitcast: the row value has three readers, so a bare `undef` there
    // would be read three times (WRD0141) and three choices.
    let text = "sc.word 1
module \"top\" {
  %0 = input \"clk\" : i1
  %1 = input \"ra\" : i2
  %2 = undef : i2 anchor 0
  %3 = const 0x1 : i2
  %4 = reg \"m[0:3][1:0]\" %0, %5 : !array<4 x i2>
  %5 = array_inject %4, %3, %2 : !array<4 x i2>
  %6 = array_get %5, %1 : i2 anchor 1
  %7 = bitcast %5 : i8
  output \"o\" %6
  output \"w\" %7
}
";
    let s = single_use_after(text);
    let m = s.ir.modules()[0];
    let freezes =
        s.ir.ops_of(m)
            .into_iter()
            .filter(|o| s.ir.op_kind(*o) == OpKind::Freeze)
            .count();
    assert_eq!(freezes, 1);
}

#[test]
fn a_free_enable_and_a_free_reset_are_one_frozen_choice_for_all_element_registers() {
    // Four element registers read the enable and the reset signal.
    let text = "sc.word 1
module \"top\" {
  %0 = input \"clk\" : i1
  %1 = input \"d\" : i8
  %2 = undef : i1 anchor 0
  %3 = undef : i1 anchor 1
  %4 = const 0x1b : !array<4 x i2>
  %5 = bitcast %1 : !array<4 x i2>
  %6 = reg \"m[0:3][1:0]\" %0, %5 en %2 rst sync %3, %4 : !array<4 x i2>
  %7 = bitcast %6 : i8
  output \"o\" %7
}
";
    let s = single_use_after(text);
    let m = s.ir.modules()[0];
    let regs: Vec<_> =
        s.ir.ops_of(m)
            .into_iter()
            .filter(|o| s.ir.op_kind(*o) == OpKind::Reg)
            .collect();
    assert_eq!(regs.len(), 4);
    let en = s.ir.op_args(regs[0])[2];
    let rst = s.ir.op_args(regs[0])[3];
    for r in &regs {
        assert_eq!(s.ir.op_args(*r)[2], en);
        assert_eq!(s.ir.op_args(*r)[3], rst);
    }
    for v in [en, rst] {
        assert_eq!(s.ir.op_kind(s.ir.value_op(v)), OpKind::Freeze);
    }
}

/// Two array registers whose write data is one shared cone that reads both of them: each web
/// clones the cone, and both read the one free value of it.
const TWO_WEBS_ONE_CONE: &str = "sc.word 1
module \"top\" {
  %0 = input \"clk\" : i1
  %1 = input \"a\" : i2
  %2 = input \"b\" : i2
  %3 = input \"ra\" : i2
  %4 = undef : i2 anchor 5
  %5 = reg \"m[0:3][1:0]\" %0, %11 : !array<4 x i2>
  %6 = reg \"n[0:3][1:0]\" %0, %12 : !array<4 x i2>
  %7 = array_get %5, %1 : i2 anchor 1
  %8 = array_get %6, %2 : i2 anchor 2
  %9 = or %7, %8 : i2
  %10 = or %9, %4 : i2
  %11 = array_inject %5, %1, %10 : !array<4 x i2>
  %12 = array_inject %6, %2, %10 : !array<4 x i2>
  %13 = array_get %5, %3 : i2 anchor 3
  %14 = array_get %6, %3 : i2 anchor 4
  output \"o\" %13
  output \"p\" %14
}
";

#[test]
fn two_webs_that_clone_one_cone_make_no_two_copies_of_its_free_value() {
    // The cone is written to two arrays in one step, so its free value is one choice for both:
    // it is one frozen value, and no copy is made (a copy for each web is a choice for each).
    let s = single_use_after(TWO_WEBS_ONE_CONE);
    assert_eq!(undefs(&s), vec![Some(craft_word::Anchor::source(5))]);
    let m = s.ir.modules()[0];
    let mut keys: Vec<_> =
        s.ir.ops_of(m)
            .into_iter()
            .filter_map(|o| s.ir.op_anchor(o))
            .map(|a| (a.base, a.leaf.map(|l| format!("{l:?}"))))
            .collect();
    let n = keys.len();
    keys.sort();
    keys.dedup();
    assert_eq!(keys.len(), n, "an anchor key is used twice");
}

// ---- the copies of a free value: what the row check reads by structure ----------------------------

/// The write data is a free value that the output reads too: the source of a copy stays.
const FREE_DATA_READ_TWICE: &str = "sc.word 1
module \"top\" {
  %0 = input \"clk\" : i1
  %1 = input \"a\" : i1
  %2 = undef : i2 anchor 0
  %3 = reg \"m[0:1][1:0]\" %0, %6 : !array<2 x i2>
  %4 = array_get %3, %1 : i2 anchor 1
  %5 = or %4, %2 : i2
  %6 = array_inject %3, %1, %5 : !array<2 x i2>
  output \"o\" %5
}
";

#[test]
fn a_copy_whose_source_stays_is_syn1713() {
    // A pass that copies the free value for each row while the op that reads it stays has two
    // choices in one step. The proof cannot see it (it gives the copies the free value of their
    // source), so the structure must.
    let d = fails(FREE_DATA_READ_TWICE, SroaFault::CopySurvivor);
    assert_eq!(d.code().as_str(), "SYN1713");
    assert!(d.message.contains("source is still live"), "{}", d.message);
}

/// A free index: every row compares with it, so the copies must not be made for each row.
const FREE_INDEX: &str = "sc.word 1
module \"top\" {
  %0 = input \"clk\" : i1
  %1 = input \"d\" : i2
  %2 = input \"ra\" : i2
  %3 = undef : i2 anchor 0
  %4 = reg \"m[0:3][1:0]\" %0, %5 : !array<4 x i2>
  %5 = array_inject %4, %3, %1 : !array<4 x i2>
  %6 = array_get %4, %2 : i2 anchor 1
  output \"o\" %6
}
";

#[test]
fn a_copy_read_by_a_compare_and_not_by_the_then_arm_of_its_row_is_syn1713() {
    let d = fails(FREE_INDEX, SroaFault::MisplacedCopy);
    assert_eq!(d.code().as_str(), "SYN1713");
    assert!(d.message.contains("then-arm"), "{}", d.message);
    // Without the fault the index is one `freeze` and the check passes.
    run_with(FREE_INDEX, None, &SroaRefinement::default()).unwrap();
}

// ---- the memory of the row check ----------------------------------------------------------------

/// `count` small array registers that each write one shared chain of `chain` adds (it reads no
/// array, so no web clones it, and each web's cones copy it).
fn small_arrays_on_one_cone(count: u32, chain: u32) -> String {
    let mut t = String::from(
        "sc.word 1\nmodule \"top\" {\n  %0 = input \"clk\" : i1\n  %1 = input \"a\" : i1\n  %2 = input \"d\" : i2\n",
    );
    let mut at = 3u32;
    let mut prev = 2u32;
    for _ in 0..chain {
        let _ = writeln!(t, "  %{at} = add %{prev}, %2 : i2");
        prev = at;
        at += 1;
    }
    let mut outs = Vec::new();
    for r in 0..count {
        let (q, inj, rd) = (at, at + 1, at + 2);
        let _ = writeln!(
            t,
            "  %{q} = reg \"m{r}[0:1][1:0]\" %0, %{inj} : !array<2 x i2>"
        );
        let _ = writeln!(
            t,
            "  %{inj} = array_inject %{q}, %1, %{prev} : !array<2 x i2>"
        );
        let _ = writeln!(t, "  %{rd} = array_get %{q}, %1 : i2 anchor {r}");
        outs.push((r, rd));
        at += 3;
    }
    for (r, v) in outs {
        let _ = writeln!(t, "  output \"o{r}\" %{v}");
    }
    t.push_str("}\n");
    t
}

#[test]
fn many_small_arrays_on_one_cone_copy_the_cone_once_for_each_piece() {
    // 32 webs of 2 bits each, and each web's cones reach the same 100 ops. Costed by register bits
    // alone, one copy would hold the chain of all 32 webs; each piece copies the chain once for
    // itself, so the largest copy is that of one piece, not of the 32.
    let text = small_arrays_on_one_cone(32, 100);
    let check = SroaRefinement::default();
    run_with(&text, None, &check).unwrap();
    assert_eq!(check.take_rest().len(), 0);
    assert!(check.take_units() > 32);
    let peak = check.take_peak_copy();
    assert!(peak > 200, "the chain is copied: {peak}");
    assert!(
        peak <= 3000,
        "a piece copied {peak} ops, its cone is about 200"
    );
}

/// Models Xiangshan's `buffer_7x514` write pattern: chained single-bit nonblocking writes via
/// `bitcast` <-> `i(N*W)` + `mux` + `array_get` + `array_inject`.
fn chained_bit_bitcast_writes(n: u32, w: u32) -> String {
    let total = n * w;
    let iw = (n - 1).bit_width().max(1);
    let mut t = format!(
        "sc.word 1\nmodule \"top\" {{\n  %0 = input \"clk\" : i1\n  %1 = input \"en\" : i1\n  %2 = input \"addr\" : i{iw}\n  %3 = input \"wdata\" : i{w}\n  %4 = input \"wmask\" : i{w}\n  %5 = input \"raddr\" : i{iw}\n"
    );
    let reg = 6u32;
    let init_cast = 7u32;
    let mut at = 8u32;
    let mut cur_flat = init_cast;
    let mut body = String::new();
    let _ = writeln!(body, "  %{init_cast} = bitcast %{reg} : i{total}");
    for j in 0..w {
        let arr = at;
        let get = at + 1;
        let bit_d = at + 2;
        let merged = if w == 1 {
            bit_d
        } else if j == 0 {
            let hi = at + 3;
            let cat = at + 4;
            let _ = writeln!(body, "  %{arr} = bitcast %{cur_flat} : !array<{n} x i{w}>");
            let _ = writeln!(body, "  %{get} = array_get %{arr}, %2 : i{w} anchor {j}");
            let _ = writeln!(body, "  %{bit_d} = extract %3, {j} : i1");
            let _ = writeln!(body, "  %{hi} = extract %{get}, 1 : i{}", w - 1);
            let _ = writeln!(body, "  %{cat} = concat %{hi}, %{bit_d} : i{w}");
            at += 5;
            cat
        } else if j + 1 == w {
            let lo = at + 3;
            let cat = at + 4;
            let _ = writeln!(body, "  %{arr} = bitcast %{cur_flat} : !array<{n} x i{w}>");
            let _ = writeln!(body, "  %{get} = array_get %{arr}, %2 : i{w} anchor {j}");
            let _ = writeln!(body, "  %{bit_d} = extract %3, {j} : i1");
            let _ = writeln!(body, "  %{lo} = extract %{get}, 0 : i{j}");
            let _ = writeln!(body, "  %{cat} = concat %{bit_d}, %{lo} : i{w}");
            at += 5;
            cat
        } else {
            let lo = at + 3;
            let hi = at + 4;
            let cat = at + 5;
            let _ = writeln!(body, "  %{arr} = bitcast %{cur_flat} : !array<{n} x i{w}>");
            let _ = writeln!(body, "  %{get} = array_get %{arr}, %2 : i{w} anchor {j}");
            let _ = writeln!(body, "  %{bit_d} = extract %3, {j} : i1");
            let _ = writeln!(body, "  %{lo} = extract %{get}, 0 : i{j}");
            let _ = writeln!(body, "  %{hi} = extract %{get}, {} : i{}", j + 1, w - j - 1);
            let _ = writeln!(body, "  %{cat} = concat %{hi}, %{bit_d}, %{lo} : i{w}");
            at += 6;
            cat
        };
        if w == 1 {
            let _ = writeln!(body, "  %{arr} = bitcast %{cur_flat} : !array<{n} x i{w}>");
            let _ = writeln!(body, "  %{get} = array_get %{arr}, %2 : i{w} anchor {j}");
            let _ = writeln!(body, "  %{bit_d} = extract %3, {j} : i1");
            at += 3;
        }
        let inj = at;
        let cast = at + 1;
        let mbit = at + 2;
        let cond = at + 3;
        let mux = at + 4;
        at += 5;
        let _ = writeln!(
            body,
            "  %{inj} = array_inject %{arr}, %2, %{merged} : !array<{n} x i{w}>"
        );
        let _ = writeln!(body, "  %{cast} = bitcast %{inj} : i{total}");
        let _ = writeln!(body, "  %{mbit} = extract %4, {j} : i1");
        let _ = writeln!(body, "  %{cond} = and %1, %{mbit} : i1");
        let _ = writeln!(
            body,
            "  %{mux} = mux %{cond}, %{cast}, %{cur_flat} : i{total}"
        );
        cur_flat = mux;
    }
    let reg_arr = at;
    let rd = at + 1;
    let _ = writeln!(
        t,
        "  %{reg} = reg \"m[0:{}][{}:0]\" %0, %{reg_arr} : !array<{n} x i{w}>",
        n - 1,
        w - 1
    );
    t.push_str(&body);
    let _ = writeln!(t, "  %{reg_arr} = bitcast %{cur_flat} : !array<{n} x i{w}>");
    let _ = writeln!(t, "  %{rd} = array_get %{reg}, %5 : i{w} anchor 9999");
    let _ = writeln!(t, "  output \"o\" %{rd}\n}}");
    t
}

#[test]
fn a_chained_masked_bitcast_write_is_checked_without_whole_array_aig() {
    let text = chained_bit_bitcast_writes(7, 64);
    let check = SroaRefinement::default();
    run_with(&text, None, &check).unwrap();
    assert_eq!(check.take_rest().len(), 0);
    assert_eq!(check.take_undecided(), 0);
    assert_eq!(check.take_solves(), 0);
    assert!(check.take_units() >= 7);
    // The largest copy of one piece (its cost is above 16384 ops, the copy is not the whole array).
    let peak = check.take_peak_copy();
    assert!(peak > 0 && peak <= 16_384, "peak_copy={peak}");
    let d = fails(&text, SroaFault::SwapRows);
    assert_eq!(d.code().as_str(), "SYN1701");
}

/// The error of `text` under `fault` at `threads` threads, as code and message.
fn error_at(text: &str, fault: SroaFault, threads: usize) -> (String, String) {
    run_at(threads, || {
        let d = fails(text, fault);
        (d.code().as_str().to_owned(), d.message)
    })
    .unwrap()
}

#[test]
fn the_first_error_of_many_pieces_is_the_one_of_the_lowest_piece_at_any_thread_count() {
    // 32 webs, each its own piece, each wrong: the error names the first web whatever the order
    // in which the threads finish the pieces (the dearest piece starts first).
    let text = small_arrays_on_one_cone(32, 100);
    let one = error_at(&text, SroaFault::SwapRows, 1);
    assert_eq!(one.0, "SYN1701");
    assert!(one.1.contains("register \"m0[0:1][1:0]\""), "{}", one.1);
    for threads in [2, 4, 8] {
        assert_eq!(
            error_at(&text, SroaFault::SwapRows, threads),
            one,
            "{threads} threads"
        );
    }
}

#[test]
fn pieces_of_one_large_web_give_the_same_error_at_one_and_four_threads() {
    // One register cut into several heavy pieces: the verdicts come back in unit order.
    let text = chained_bit_bitcast_writes(7, 64);
    let one = error_at(&text, SroaFault::SwapRows, 1);
    assert_eq!(one.0, "SYN1701");
    assert_eq!(error_at(&text, SroaFault::SwapRows, 4), one);
}

#[test]
fn a_large_array_register_is_checked_in_bounded_row_chunks() {
    let text = memory(2048, 8, 11);
    let check = SroaRefinement::default();
    run_with(&text, None, &check).unwrap();
    assert_eq!(check.take_rest().len(), 0);
    assert_eq!(check.take_undecided(), 0);
    assert_eq!(check.take_units(), 2048);
    // Each chunk copies only a bounded slice of rows, never all 2048 rows in one scratch IR.
    let peak = check.take_peak_copy();
    assert!(peak > 0 && peak <= 12_000, "peak_copy={peak}");
    let d = fails(&text, SroaFault::SwapRows);
    assert_eq!(d.code().as_str(), "SYN1701");
}

#[test]
fn row_of_before_covers_reshaped_bitcast_and_mux_and_freeze() {
    let text = "sc.word 1
module \"top\" {
  %0 = input \"clk\" : i1
  %1 = input \"sel\" : i1
  %2 = input \"d\" : i8
  %3 = reg \"p[0:3][1:0]\" %0, %8 : !array<4 x i2>
  %4 = reg \"q[0:1][3:0]\" %0, %9 : !array<2 x i4>
  %5 = bitcast %3 : !array<2 x i4>
  %6 = bitcast %2 : !array<2 x i4>
  %7 = mux %1, %5, %6 : !array<2 x i4>
  %8 = bitcast %4 : !array<4 x i2>
  %9 = freeze %7 : !array<2 x i4>
  %10 = array_get %4, %1 : i4 anchor 0
  output \"o\" %10
}
";
    let check = SroaRefinement::default();
    run_with(text, None, &check).unwrap();
    assert_eq!(check.take_rest().len(), 0);
    assert_eq!(check.take_undecided(), 0);
    let d = fails(text, SroaFault::SwapRows);
    assert_eq!(d.code().as_str(), "SYN1701");
}

/// A register of 4 rows of 8 bits and `steps` writes in a row, each of the form
/// `a = array_inject(a, i, array_get(a, g) + d)`. `g` is the index of the write itself (`same`)
/// or a second value, equal to it but not the same value (`!same`), so the read is not the row
/// that the write replaces. With `konst` the writes go to the constant row 2 and read it by the
/// same constant.
fn inject_chain(steps: u32, same: bool, konst: bool) -> String {
    let mut t = String::from(
        "sc.word 1
module \"top\" {
  %0 = input \"clk\" : i1
  %1 = input \"i\" : i2
  %2 = input \"d\" : i8
  %3 = const 0x0 : i2
  %4 = reg \"m[0:3][7:0]\" %0, %LAST : !array<4 x i8>
  %5 = const 0x2 : i2
  %6 = input \"ra\" : i2
",
    );
    let mut cur = 4u32;
    let mut at = 7u32;
    for j in 0..steps {
        let idx = if konst { 5 } else { 1 };
        let g = if konst || same {
            idx
        } else {
            let g = at;
            at += 1;
            let _ = writeln!(t, "  %{g} = or %1, %3 : i2");
            g
        };
        let (get, sum, inj) = (at, at + 1, at + 2);
        at += 3;
        let _ = writeln!(t, "  %{get} = array_get %{cur}, %{g} : i8 anchor {j}");
        let _ = writeln!(t, "  %{sum} = add %{get}, %2 : i8");
        let _ = writeln!(
            t,
            "  %{inj} = array_inject %{cur}, %{idx}, %{sum} : !array<4 x i8>"
        );
        cur = inj;
    }
    let rd = at;
    let _ = writeln!(t, "  %{rd} = array_get %4, %6 : i8 anchor 9999");
    let _ = writeln!(t, "  output \"o\" %{rd}\n}}");
    t.replace("%LAST", &format!("%{cur}"))
}

#[test]
fn a_chain_of_writes_that_read_another_index_value_is_checked() {
    // Each write reads the array that the write before it made at an index value that is not
    // its own: the read is built from the rows of that array, one demand after the other on
    // the one stack of `Side::resolve`.
    let text = inject_chain(300, false, false);
    let check = SroaRefinement::default();
    run_with(&text, None, &check).unwrap();
    assert_eq!(check.take_rest().len(), 0);
    assert_eq!(check.take_undecided(), 0);
}

#[test]
fn a_chain_of_writes_that_read_the_row_they_write_is_checked_by_row() {
    for (same, konst) in [(true, false), (true, true), (false, false)] {
        let text = inject_chain(6, same, konst);
        let check = SroaRefinement::default();
        run_with(&text, None, &check).unwrap();
        assert_eq!(check.take_rest().len(), 0, "{same} {konst}");
        assert_eq!(check.take_undecided(), 0, "{same} {konst}");
        let d = fails(&text, SroaFault::SwapRows);
        assert_eq!(
            d.code().as_str(),
            "SYN1701",
            "{same} {konst}: {}",
            d.message
        );
    }
}

// ---- the host and the mutation names ---------------------------------------------------------------

#[test]
fn every_fault_has_a_mutation_name_that_parses_back() {
    for f in SroaFault::ALL {
        let name = format!("sroa.{}", f.name());
        assert_eq!(Mutation::parse(&name).unwrap().name(), name);
        assert_eq!(SroaFault::parse(f.name()), Some(*f));
    }
    assert!(Mutation::parse("sroa.nothing").is_err());
}
