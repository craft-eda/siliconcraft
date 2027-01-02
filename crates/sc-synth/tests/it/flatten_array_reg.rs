//! `flatten_array_reg` and `split_hold_runs` beyond the IR-text cases: the names of the slots by
//! the index of the RTL, the cost of a write of a whole row, the refusals that need a generated
//! text, and the registers that `split_hold_runs` leaves alone.

#![allow(clippy::unwrap_used, clippy::expect_used, reason = "test code")]

use std::collections::BTreeSet;
use std::sync::Arc;

use craft_pass::run_pass;
use craft_word::{Bits, Evaluator, OpKind, StrId, ValueId, reg_next};
use sc_synth::host::{WordText, host_env, run_word};
use sc_synth::{SplitHoldRuns, SplitRefinement, WordSubject};

/// `logic [3:0] m [0:3][1:0]`, written as `m[wr][ws] <= d` under `we`, read by `(rr, rs)`.
const SLOT: &str = r#"sc.word 1
module "slot" {
  %0 = input "clk" : i1
  %1 = input "rst_n" : i1
  %2 = input "we" : i1
  %3 = input "wr" : i2
  %4 = input "ws" : i1
  %5 = input "d" : i4
  %6 = input "rr" : i2
  %7 = input "rs" : i1
  %8 = zext %6 : i34
  %9 = array_get %25, %8 : i8 anchor 0
  %10 = bitcast %9 : !array<2 x i4>
  %11 = const 0x1 : i1
  %12 = sub %11, %7 : i1
  %13 = zext %12 : i34
  %14 = array_get %10, %13 : i4 anchor 1
  %15 = zext %3 : i34
  %16 = array_get %25, %15 : i8 anchor 2
  %17 = bitcast %16 : !array<2 x i4>
  %18 = sub %11, %4 : i1
  %19 = zext %18 : i34
  %20 = array_inject %17, %19, %5 : !array<2 x i4>
  %21 = bitcast %20 : i8
  %22 = array_inject %25, %15, %21 : !array<4 x i8>
  %23 = not %1 : i1
  %24 = const 0x0 : !array<4 x i8>
  %25 = reg "m[0:3][0:1][3:0]" %0, %22 en %2 rst async %23, %24 : !array<4 x i8>
  output "q" %14
}
"#;

/// The names of the bits of the module that take 1 at the next edge when the table is written
/// at `(wr, ws)` with `d = 0xf` from the state 0.
fn written(t: &WordText, wr: u64, ws: u64) -> Vec<String> {
    let ir = &t.ir;
    let m = ir.modules()[0];
    let ops = ir.ops_of(m);
    let mut free: Vec<(ValueId, Bits)> = Vec::new();
    let inputs: Vec<_> = ops
        .iter()
        .filter(|o| ir.op_kind(**o) == OpKind::Input)
        .copied()
        .collect();
    // clk, rst_n, we, wr, ws, d, rr, rs
    let values = [0, 1, 1, wr, ws, 0xf, 0, 0];
    for (o, v) in inputs.iter().zip(values) {
        let id = ValueId::new(ir.op_results(*o).start);
        free.push((id, Bits::from_u64(ir.value_width(id), v).unwrap()));
    }
    let regs: Vec<_> = ops
        .iter()
        .filter(|o| ir.op_kind(**o) == OpKind::Reg)
        .copied()
        .collect();
    for r in &regs {
        let id = ValueId::new(ir.op_results(*r).start);
        free.push((id, Bits::zero(ir.value_width(id))));
    }
    let vals = Evaluator::new(ir, m).unwrap().eval(&free).unwrap();
    let mut out = Vec::new();
    for r in regs {
        let next = reg_next(ir, r, &vals).unwrap();
        let name = ir.str(StrId::new(ir.op_attr(r)[1]));
        let width = ir.value_width(ValueId::new(ir.op_results(r).start));
        let bits = craft_word::bit_names(name, width).unwrap();
        for (i, b) in bits.iter().enumerate() {
            if next.bits.bit(u32::try_from(i).unwrap()) {
                out.push(b.clone());
            }
        }
    }
    out.sort();
    out
}

#[test]
fn a_slot_written_at_an_index_of_the_rtl_is_the_flop_of_that_name() {
    // The flop that `m[wr][ws] <= d` reaches is named `m[wr][ws]`: the slot keeps the name it had
    // in its row, whatever the order in which the names list the slots.
    let mut t = WordText::read(SLOT, "slot").unwrap();
    run_word(&mut t, "word(flatten_array_reg,sroa)", None).unwrap();
    for wr in 0..4u64 {
        for ws in 0..2u64 {
            let want: Vec<String> = (0..4).map(|b| format!("m[{wr}][{ws}][{b}]")).collect();
            assert_eq!(written(&t, wr, ws), want, "write at row {wr}, slot {ws}");
        }
    }
}

/// A table of 4 rows of `slots` slots of 4 bits, one nested write at `(r, s)` and one write of
/// the whole row `r`.
fn table(slots: u32) -> String {
    let w = 4 * slots;
    let sb = slots.trailing_zeros();
    format!(
        r#"sc.word 1
module "t" {{
  %0 = input "clk" : i1
  %1 = input "r" : i2
  %2 = input "s" : i{sb}
  %3 = input "d" : i4
  %4 = input "x" : i{w}
  %5 = reg "m[0:3][0:{last}][3:0]" %0, %11 : !array<4 x i{w}>
  %6 = array_get %5, %1 : i{w} anchor 0
  %7 = bitcast %6 : !array<{slots} x i4>
  %8 = array_inject %7, %2, %3 : !array<{slots} x i4>
  %9 = bitcast %8 : i{w}
  %10 = array_inject %5, %1, %9 : !array<4 x i{w}>
  %11 = array_inject %10, %1, %4 : !array<4 x i{w}>
  %12 = array_get %5, %1 : i{w} anchor 1
  output "o" %12
}}
"#,
        last = slots - 1
    )
}

/// The ops of the module after `pipeline`.
fn ops_after(text: &str, pipeline: &str) -> usize {
    let mut t = WordText::read(text, "t").unwrap();
    run_word(&mut t, pipeline, None).unwrap();
    t.ir.ops_of(t.ir.modules()[0]).len()
}

#[test]
fn a_write_of_a_whole_row_costs_the_elements_not_their_square() {
    // After the pass and the split of the elements, the ops grow with rows times slots. The
    // write of the whole row made one write for each slot before, each expanded over every
    // element: the square of the slots.
    let n: Vec<usize> = [2, 4, 8]
        .iter()
        .map(|s| ops_after(&table(*s), "word(flatten_array_reg,sroa)"))
        .collect();
    assert!(n[1] * 10 <= n[0] * 27, "2 to 4 slots: {n:?}");
    assert!(n[2] * 10 <= n[1] * 27, "4 to 8 slots: {n:?}");
}

#[test]
fn a_table_of_eight_slots_is_flattened() {
    let mut t = WordText::read(&table(8), "t").unwrap();
    run_word(&mut t, "word(flatten_array_reg)", None).unwrap();
    let text = t.print();
    assert!(text.contains("!array<32 x i4>"), "{text}");
}

/// The register `r[7:0]` of module `top` and its two runs of different holds.
const RUNS: &str = r#"sc.word 1
module "top" {
  %0 = input "clk" : i1
  %1 = input "h" : i1
  %2 = input "flush" : i1
  %3 = input "xlo" : i4
  %4 = input "xhi" : i4
  %5 = reg "r[7:0]" %0, %12 : i8
  %6 = extract %5, 0 : i4
  %7 = extract %5, 4 : i4
  %8 = mux %1, %3, %6 : i4
  %9 = mux %1, %4, %7 : i4
  %10 = const 0x0 : i4
  %11 = mux %2, %10, %9 : i4
  %12 = concat %11, %8 : i8
  output "o" %5
}
"#;

fn split(known: Option<BTreeSet<(String, String)>>) -> u32 {
    let t = WordText::read(RUNS, "runs").unwrap();
    let mut subject = WordSubject {
        ir: t.ir.clone(),
        regions: craft_db::DpRegionTable::default(),
        onehot_conflicts: 1000,
    };
    let mut pass = SplitHoldRuns {
        known: known.map(Arc::new),
        ..SplitHoldRuns::default()
    };
    let mut env = host_env("test");
    run_pass(&mut env, &mut pass, &mut subject, &SplitRefinement).unwrap();
    pass.counts.regs
}

#[test]
fn a_register_that_ff_extract_has_seen_is_not_split() {
    assert_eq!(split(None), 1);
    assert_eq!(
        split(Some(BTreeSet::from([(
            "top".to_owned(),
            "r[7:0]".to_owned()
        )]))),
        0
    );
    // Another register of the same module, or the same name in another module, is no match.
    assert_eq!(
        split(Some(BTreeSet::from([(
            "top".to_owned(),
            "q[7:0]".to_owned()
        )]))),
        1
    );
    assert_eq!(
        split(Some(BTreeSet::from([(
            "other".to_owned(),
            "r[7:0]".to_owned()
        )]))),
        1
    );
}

/// A whole-row write of a bare free value: the row value would get one reader for each slot.
const FREE_ROW: &str = r#"sc.word 1
module "top" {
  %0 = input "clk" : i1
  %1 = input "we" : i1
  %2 = input "r" : i1
  %3 = input "s" : i1
  %4 = input "d" : i2
  %5 = undef : i4
  %6 = reg "m[1:0][0:1][1:0]" %0, %13 en %1 : !array<2 x i4>
  %7 = array_get %6, %2 : i4 anchor 0
  %8 = bitcast %7 : !array<2 x i2>
  %9 = array_inject %8, %3, %4 : !array<2 x i2>
  %10 = bitcast %9 : i4
  %11 = array_inject %6, %2, %10 : !array<2 x i4>
  %12 = array_inject %11, %2, %5 : !array<2 x i4>
  %13 = mux %1, %12, %6 : !array<2 x i4>
  %14 = array_get %6, %2 : i4 anchor 1
  output "o" %14
}
"#;

/// `logic [3:0][1:0][3:0] mem_q`, one flat register read and written as rows of slots.
const PACKED: &str = r#"sc.word 1
module "slot" {
  %0 = input "clk" : i1
  %1 = input "rst_n" : i1
  %2 = input "we" : i1
  %3 = input "wr" : i2
  %4 = input "ws" : i1
  %5 = input "d" : i4
  %6 = input "rr" : i2
  %7 = input "rs" : i1
  %8 = not %1 : i1
  %9 = const 0x0 : i32
  %10 = reg "mem_q[3:0][1:0][3:0]" %0, %20 en %2 rst async %8, %9 : i32
  %11 = bitcast %10 : !array<4 x i8>
  %12 = array_get %11, %6 : i8 anchor 0
  %13 = bitcast %12 : !array<2 x i4>
  %14 = array_get %13, %7 : i4 anchor 1
  %15 = array_get %11, %3 : i8 anchor 2
  %16 = bitcast %15 : !array<2 x i4>
  %17 = array_inject %16, %4, %5 : !array<2 x i4>
  %18 = bitcast %17 : i8
  %19 = array_inject %11, %3, %18 : !array<4 x i8>
  %20 = bitcast %19 : i32
  output "q" %14
}
"#;

#[test]
fn a_packed_table_keeps_the_flop_of_each_rtl_index() {
    // The flop that `mem_q[wr][ws] <= d` reaches is the same with `flatten_array_reg` as with
    // `retype_array_reg` and `sroa` alone, and it is one flop.
    let mut base = WordText::read(PACKED, "packed").unwrap();
    run_word(&mut base, "word(retype_array_reg,sroa)", None).unwrap();
    let mut flat = WordText::read(PACKED, "packed").unwrap();
    run_word(
        &mut flat,
        "word(retype_array_reg,flatten_array_reg,sroa)",
        None,
    )
    .unwrap();
    for wr in 0..4u64 {
        for ws in 0..2u64 {
            let want = written(&base, wr, ws);
            assert_eq!(want.len(), 4, "{wr} {ws}: {want:?}");
            assert_eq!(written(&flat, wr, ws), want, "write at row {wr}, slot {ws}");
        }
    }
}

/// The slot table with 32-bit slots, as the case `a_slot_tag_of_32_bits_is_written_whole`.
fn tag_case() -> String {
    let dir = format!("{}/tests/passes/flatten_array_reg", crate::manifest_dir());
    std::fs::read_to_string(format!("{dir}/a_slot_tag_of_32_bits_is_written_whole.sw"))
        .unwrap()
        .lines()
        .filter(|l| !l.starts_with("# "))
        .collect::<Vec<_>>()
        .join("\n")
        + "\n"
}

#[test]
fn a_slot_that_is_wrong_for_one_value_in_four_billion_is_found_by_the_proof_not_the_patterns() {
    use sc_synth::host::Mutation;
    let mut t = WordText::read(&tag_case(), "tag").unwrap();
    run_word(&mut t, "word(flatten_array_reg)", None).unwrap();
    let mut t = WordText::read(&tag_case(), "tag").unwrap();
    let m = Mutation::parse("flatten_array_reg.rare_value").unwrap();
    let d = run_word(&mut t, "word(flatten_array_reg)", Some(m)).unwrap_err();
    // The 64 patterns of the simulation do not reach the value (that would be SYN0002): the
    // row check finds it and replays it on the evaluator.
    assert_eq!(d.code().as_str(), "SYN1701", "{}", d.message);
}

#[test]
fn a_whole_row_write_of_a_free_value_keeps_the_table() {
    let mut t = WordText::read(FREE_ROW, "free").unwrap();
    let before = t.print();
    run_word(&mut t, "word(flatten_array_reg)", None).unwrap();
    assert_eq!(t.print(), before);
}
