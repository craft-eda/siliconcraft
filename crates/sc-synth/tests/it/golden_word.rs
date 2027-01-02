//! The frozen Word IR of the golden side of `synth.check` (`golden_word`): the mechanical forms
//! of the new ops, the records of the netlist side, the errors, and the checks of the passes that
//! run on the golden side. No library and no flow: the golden side lowered with
//! `MatchLib::cellless()` is compared with the working text run through the passes
//! `memory_map`, `sroa`, `expand_array_get` and `expand_shiftx` and lowered the same way, by
//! `sc_check::check_comb`. The end-to-end cases through `synth.check` are in `sc-app`
//! `tests/it/synth_golden_new_ops.rs`.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    reason = "tests build valid designs"
)]

use std::fmt::Write as _;
use std::sync::Arc;

use craft_bit::{BitIr, name_key};
use craft_db::{Db, Design, LibSet};
use craft_kernel::Job;
use craft_sat::{BatSolver, Budget};
use craft_word::{Anchor, Bits, Leaf, OpKind, UndefRecord, UndefRecords, UndefValue, WordIr};
use sc_check::{CheckOpts, check_comb, comb_cut, pair};
use sc_synth::expand_array_get::ExpandFault;
use sc_synth::golden_word::{GoldenFaults, golden_word, golden_word_with};
use sc_synth::host::{WordText, run_word};
use sc_synth::memory_map::MemoryMapFault;
use sc_synth::{LowerOpts, MatchLib, lower};

const PASSES: &str = "word(memory_map,sroa,expand_array_get,expand_shiftx,refine_undef)";

fn design(rows: &[UndefRecord]) -> Design {
    let mut db = Db::new();
    if !rows.is_empty() {
        let mut t = db.begin();
        t.set_extension(Arc::new(UndefRecords::default().appended(rows)))
            .unwrap();
        let _ = t.commit("records");
    }
    db.snapshot().design.clone()
}

fn row(anchor: Anchor, value: UndefValue) -> UndefRecord {
    UndefRecord {
        run: 0,
        module: "top".into(),
        anchor,
        value,
    }
}

fn src(n: u32) -> Anchor {
    Anchor::source(n)
}

fn bits(width: u32, v: u64) -> Bits {
    Bits::from_u64(width, v).unwrap()
}

fn free(f: GoldenFaults) -> GoldenFaults {
    GoldenFaults { free_ok: true, ..f }
}

fn frozen(text: &str) -> WordIr {
    WordText::read(text, "case").unwrap().ir.golden()
}

fn lowered(ir: &WordIr) -> BitIr {
    let libs = LibSet {
        corner: String::new(),
        libs: Vec::new(),
    };
    let opts = LowerOpts::default();
    lower(ir, &libs, &MatchLib::cellless(), &opts)
        .unwrap_or_else(|d| panic!("{d:#?}"))
        .bit
}

/// The working text through the passes: its Bit IR and the records the passes wrote.
fn working(text: &str) -> (BitIr, Vec<UndefRecord>) {
    let mut t = WordText::read(text, "case").unwrap();
    run_word(&mut t, PASSES, None).unwrap_or_else(|d| panic!("{d:?}"));
    let rows = t.undef.rows();
    (lowered(&t.ir), rows)
}

/// The golden side of `text` under `rows`, lowered.
fn golden_bit(text: &str, rows: &[UndefRecord]) -> Result<BitIr, String> {
    let ir = frozen(text);
    match golden_word(&ir, &design(rows), &Job::default()) {
        Ok(Some(g)) => Ok(lowered(&g.ir)),
        Ok(None) => Ok(lowered(&ir)),
        Err(d) => Err(format!("{}: {}", d[0].code().as_str(), d[0].message)),
    }
}

fn top(bit: &BitIr) -> craft_bit::BModuleId {
    bit.modules()
        .into_iter()
        .find(|m| bit.module_name(*m) == "top")
        .unwrap()
}

/// Whether the two Bit IRs give the same outputs and register inputs.
fn same(a: &BitIr, b: &BitIr) -> bool {
    let (ma, mb) = (top(a), top(b));
    let (ka, kb) = (name_key(a, ma), name_key(b, mb));
    let pairs = pair(&comb_cut(a, ma), &comb_cut(b, mb), &ka, &kb).unwrap();
    let opts = CheckOpts {
        sim_words: 4,
        budget: Budget::conflicts(1_000_000),
        escalation: 0,
        members: 1,
        local: false,
        seed: 5,
    };
    check_comb(
        (a, ma),
        (b, mb),
        &pairs,
        &opts,
        &mut BatSolver::new(),
        &Job::default(),
    )
    .unwrap()
    .all_equal()
}

/// The golden side of `golden` with the records of the passes on `work`, against `work`.
fn matches(golden: &str, work: &str) -> bool {
    let (w, rows) = working(work);
    same(&golden_bit(golden, &rows).unwrap(), &w)
}

// ---- the records ----------------------------------------------------------------------------

const TWO_UNDEFS: &str = "sc.word 1
module \"top\" {
  %0 = input \"s\" : i1
  %1 = input \"a\" : i4
  %2 = input \"b\" : i4
  %3 = undef : i4 anchor 0
  %4 = mux %0, %1, %3 : i4
  %5 = undef : i4 anchor 1
  %6 = mux %0, %2, %5 : i4
  output \"y1\" %4
  output \"y2\" %6
}
";

/// `y1 = mux(s, a, 9)`, `y2 = b`.
const REFINED_9: &str = "sc.word 1
module \"top\" {
  %0 = input \"s\" : i1
  %1 = input \"a\" : i4
  %2 = input \"b\" : i4
  %3 = const 0x9 : i4
  %4 = mux %0, %1, %3 : i4
  output \"y1\" %4
  output \"y2\" %2
}
";

fn lower_text(text: &str) -> BitIr {
    lowered(&WordText::read(text, "case").unwrap().ir)
}

#[test]
fn a_design_with_none_of_the_new_ops_and_no_record_is_read_as_it_is() {
    let golden = frozen(TWO_UNDEFS);
    let out = golden_word_with(
        &golden,
        &design(&[]),
        &Job::default(),
        free(GoldenFaults::default()),
    )
    .unwrap();
    assert!(out.is_none());
}

#[test]
fn a_constant_and_the_other_arm_refine_two_free_values_as_the_netlist_has_them() {
    let rows = [
        row(src(0), UndefValue::Const(bits(4, 9))),
        row(src(1), UndefValue::OtherArm),
    ];
    let g = golden_bit(TWO_UNDEFS, &rows).unwrap();
    assert!(same(&g, &lower_text(REFINED_9)));
    // The frozen copy is not edited.
    let frozen_ir = frozen(TWO_UNDEFS);
    let _out = golden_word(&frozen_ir, &design(&rows), &Job::default())
        .unwrap()
        .unwrap();
    assert_eq!(
        frozen_ir
            .ops_of(frozen_ir.modules()[0])
            .into_iter()
            .filter(|o| frozen_ir.op_kind(*o) == OpKind::Undef)
            .count(),
        2
    );
}

#[test]
fn a_constant_the_netlist_does_not_have_is_a_difference() {
    let rows = [
        row(src(0), UndefValue::Const(bits(4, 3))),
        row(src(1), UndefValue::OtherArm),
    ];
    let g = golden_bit(TWO_UNDEFS, &rows).unwrap();
    assert!(!same(&g, &lower_text(REFINED_9)));
}

#[test]
fn a_dropped_record_is_syn1715() {
    // Without the record of anchor 0 no value is left.
    let rows = [row(src(1), UndefValue::OtherArm)];
    let e = golden_bit(TWO_UNDEFS, &rows).unwrap_err();
    assert_eq!(
        e,
        "SYN1715: module top: the free value of anchor 0 has no record of its refinement"
    );
    let e = golden_bit(TWO_UNDEFS, &[]).unwrap_err();
    assert_eq!(
        e,
        "SYN1715: module top: the free value of anchor 0 has no record of its refinement (1 more)"
    );
}

#[test]
fn an_alias_takes_the_record_of_its_representative() {
    // Anchor 1 was merged into anchor 0, whose free value became 9: both are 9.
    let rows = [
        row(src(0), UndefValue::Const(bits(4, 9))),
        row(src(1), UndefValue::Alias(src(0))),
    ];
    let g = golden_bit(TWO_UNDEFS, &rows).unwrap();
    let both_nine = "sc.word 1
module \"top\" {
  %0 = input \"s\" : i1
  %1 = input \"a\" : i4
  %2 = input \"b\" : i4
  %3 = const 0x9 : i4
  %4 = mux %0, %1, %3 : i4
  %5 = mux %0, %2, %3 : i4
  output \"y1\" %4
  output \"y2\" %5
}
";
    assert!(same(&g, &lower_text(both_nine)));
    // A chain of two aliases ends at the same record; a loop of aliases ends at none.
    let chain = [
        row(src(0), UndefValue::Const(bits(4, 9))),
        row(src(1), UndefValue::Alias(src(2))),
        row(src(2), UndefValue::Alias(src(0))),
    ];
    let g = golden_bit(TWO_UNDEFS, &chain).unwrap();
    assert!(same(&g, &lower_text(both_nine)));
}

#[test]
fn an_alias_loop_is_no_record() {
    let rows = [
        row(src(0), UndefValue::Alias(src(1))),
        row(src(1), UndefValue::Alias(src(0))),
    ];
    let e = golden_bit(TWO_UNDEFS, &rows).unwrap_err();
    assert_eq!(
        e,
        "SYN1715: module top: the free value of anchor 0 has no record of its refinement (1 more)"
    );
}

#[test]
fn a_record_that_no_free_value_reaches_is_syn1717() {
    let rows = [
        row(src(0), UndefValue::OtherArm),
        row(src(1), UndefValue::OtherArm),
        row(src(7), UndefValue::OtherArm),
    ];
    let e = golden_bit(TWO_UNDEFS, &rows).unwrap_err();
    assert_eq!(
        e,
        "SYN1717: module top: the record of anchor 7 names no free value of the golden side"
    );
    let other = UndefRecord {
        module: "other".into(),
        ..row(src(0), UndefValue::OtherArm)
    };
    let e = golden_bit(TWO_UNDEFS, &[row(src(0), UndefValue::OtherArm), other]).unwrap_err();
    assert!(
        e.starts_with("SYN1717: module other: the record of anchor 0"),
        "{e}"
    );
}

#[test]
fn a_record_of_another_width_or_for_a_value_that_is_no_arm_is_syn1716() {
    let e = golden_bit(TWO_UNDEFS, &[row(src(0), UndefValue::Const(bits(2, 0)))]).unwrap_err();
    assert_eq!(
        e,
        "SYN1716: module top: the record of anchor 0 has another width than the free value"
    );
    let text = "sc.word 1
module \"top\" {
  %0 = input \"a\" : i4
  %1 = undef : i4 anchor 0
  %2 = or %0, %1 : i4
  output \"o\" %2
}
";
    let e = golden_bit(text, &[row(src(0), UndefValue::OtherArm)]).unwrap_err();
    assert_eq!(
        e,
        "SYN1716: module top: the record of anchor 0 says the other arm, and the free value is not an arm of a `mux`"
    );
}

// ---- the mechanical forms -------------------------------------------------------------------

const READ5: &str = "sc.word 1
module \"top\" {
  %0 = input \"e0\" : i4
  %1 = input \"e1\" : i4
  %2 = input \"e2\" : i4
  %3 = input \"e3\" : i4
  %4 = input \"e4\" : i4
  %5 = input \"i\" : i3
  %6 = array_create %0, %1, %2, %3, %4 : !array<5 x i4>
  %7 = array_get %6, %5 : i4 anchor 3
  output \"o\" %7
}
";

fn replace(text: &str, from: &str, to: &str) -> String {
    assert!(text.contains(from), "{from}");
    text.replacen(from, to, 1)
}

#[test]
fn a_read_with_padding_matches_the_decoded_netlist_by_its_records() {
    // The netlist reads 0 at the padding (the decoded form) and writes the records.
    let (w, rows) = working(READ5);
    let lines: Vec<String> = rows.iter().map(ToString::to_string).collect();
    assert_eq!(
        lines,
        [
            "// undef: top anchor 3 pad 0 = const 0x0 : i4",
            "// undef: top anchor 3 pad 1 = const 0x0 : i4",
        ]
    );
    assert!(same(&golden_bit(READ5, &rows).unwrap(), &w));
    // Dropped, the padding has no value.
    assert!(golden_bit(READ5, &[]).unwrap_err().starts_with("SYN1715"));
    // Wrong.
    let mut wrong = rows.clone();
    wrong[0].value = UndefValue::Const(bits(4, 1));
    assert!(!same(&golden_bit(READ5, &wrong).unwrap(), &w));
}

#[test]
fn a_read_of_another_order_or_a_constant_index_of_another_entry_is_a_difference() {
    let swapped = replace(
        READ5,
        "%6 = array_create %0, %1, %2, %3, %4",
        "%6 = array_create %1, %0, %2, %3, %4",
    );
    assert!(!matches(&swapped, READ5));
    let at = |i: &str| {
        replace(
            READ5,
            "%5 = input \"i\" : i3",
            &format!("%5 = const {i} : i3"),
        )
    };
    assert!(!matches(&at("0x1"), &at("0x2")));
}

#[test]
fn a_constant_index_is_the_element_or_the_padding() {
    for idx in ["0x0", "0x4", "0x6", "0x7"] {
        let text = replace(
            READ5,
            "%5 = input \"i\" : i3",
            &format!("%5 = const {idx} : i3"),
        );
        assert!(matches(&text, &text), "{idx}");
    }
}

const READ_WIDE: &str = "sc.word 1
module \"top\" {
  %0 = input \"e0\" : i2
  %1 = input \"e1\" : i2
  %2 = input \"e2\" : i2
  %3 = input \"e3\" : i2
  %4 = input \"i\" : i4
  %5 = array_create %0, %1, %2, %3 : !array<4 x i2>
  %6 = array_get %5, %4 : i2 anchor 5
  output \"o\" %6
}
";

/// The same read, and an index of 4 or more gives 0.
const READ_WIDE_ZERO: &str = "sc.word 1
module \"top\" {
  %0 = input \"e0\" : i2
  %1 = input \"e1\" : i2
  %2 = input \"e2\" : i2
  %3 = input \"e3\" : i2
  %4 = input \"i\" : i4
  %5 = array_create %0, %1, %2, %3 : !array<4 x i2>
  %6 = array_get %5, %4 : i2 anchor 5
  %7 = const 0x4 : i4
  %8 = icmp ult %4, %7 : i1
  %9 = const 0x0 : i2
  %10 = mux %8, %6, %9 : i2
  output \"o\" %10
}
";

#[test]
fn the_free_value_of_the_high_index_bits_is_in_the_golden_side_and_needs_its_record() {
    // No padding, one free value for the index above the tree: with no record it is SYN1715
    // naming `anchor 5 high`.
    let e = golden_bit(READ_WIDE, &[]).unwrap_err();
    assert_eq!(
        e,
        "SYN1715: module top: the free value of anchor 5 high has no record of its refinement"
    );
    // The netlist keeps the tree and records the other arm.
    let (w, rows) = working(READ_WIDE);
    let lines: Vec<String> = rows.iter().map(ToString::to_string).collect();
    assert_eq!(lines, ["// undef: top anchor 5 high = other_arm"]);
    assert!(same(&golden_bit(READ_WIDE, &rows).unwrap(), &w));
}

#[test]
fn a_netlist_that_reads_zero_past_the_end_needs_the_constant_record_of_the_high_value() {
    let high = Anchor::source(5).with_leaf(Leaf::High);
    let (w, _) = working(READ_WIDE_ZERO);
    let zero = [row(high, UndefValue::Const(bits(2, 0)))];
    assert!(same(&golden_bit(READ_WIDE, &zero).unwrap(), &w));
    // The other arm is the tree, which is not 0 past the end.
    let arm = [row(high, UndefValue::OtherArm)];
    assert!(!same(&golden_bit(READ_WIDE, &arm).unwrap(), &w));
}

const MEMORY: &str = "sc.word 1
module \"top\" {
  %0 = input \"clk\" : i1
  %1 = input \"we\" : i1
  %2 = input \"a\" : i2
  %3 = input \"d\" : i2
  %4 = memory \"m[0:3][1:0]\" : !array<4 x i2>
  %5 = const 0x3 : i2
  write_port %4, %0, %2, %1, %3, %5 prio 0
  %6 = input \"ra\" : i2
  %7 = read_port %4, %6 : i2 anchor 0
  output \"o\" %7
}
";

#[test]
fn a_memory_with_ports_matches_and_another_mask_does_not() {
    assert!(matches(MEMORY, MEMORY));
    let other = replace(MEMORY, "const 0x3", "const 0x1");
    assert!(!matches(&other, MEMORY));
}

const ARRAY_REG: &str = "sc.word 1
module \"top\" {
  %0 = input \"clk\" : i1
  %1 = input \"we\" : i1
  %2 = input \"a\" : i2
  %3 = input \"d\" : i2
  %4 = reg \"m[0:3][1:0]\" %0, %6 en %1 : !array<4 x i2>
  %5 = input \"ra\" : i2
  %6 = array_inject %4, %2, %3 : !array<4 x i2>
  %7 = array_get %4, %5 : i2 anchor 0
  output \"o\" %7
}
";

#[test]
fn an_array_register_with_an_inject_matches_and_another_row_does_not() {
    assert!(matches(ARRAY_REG, ARRAY_REG));
    let other = replace(
        ARRAY_REG,
        "array_inject %4, %2, %3",
        "array_inject %4, %5, %3",
    );
    assert!(!matches(&other, ARRAY_REG));
}

const SHIFTX: &str = "sc.word 1
module \"top\" {
  %0 = input \"a\" : i8
  %1 = input \"s\" : i4
  %2 = shiftx %0, %1 : i4 anchor 0
  output \"o\" %2
}
";

#[test]
fn an_extract_at_a_computed_or_constant_start_matches() {
    assert!(matches(SHIFTX, SHIFTX));
    for s in ["0x3", "0xa"] {
        let text = replace(
            SHIFTX,
            "%1 = input \"s\" : i4",
            &format!("%1 = const {s} : i4"),
        );
        assert!(matches(&text, &text), "{s}");
    }
    let at = |s: &str| {
        replace(
            SHIFTX,
            "%1 = input \"s\" : i4",
            &format!("%1 = const {s} : i4"),
        )
    };
    assert!(!matches(&at("0x3"), &at("0x2")));
}

/// The part select `v[j +: 4]` of a four-state `v` as the frontend gives it: the operand has a
/// free pad of three bits on each side and the start is `j + 3`, an affine form that the tree
/// reads. The tree is chosen over the shift (`2^3 * 4 < 14 * 4`).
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
fn a_tree_over_an_operand_with_free_bits_reads_zero_where_the_shift_reads_the_fill() {
    // `lower` lets a `mux` take the other arm of a free value, so a tree that read the free pad
    // bits would differ from the shift of the golden side, which has no `mux` there; the tree
    // reads 0 as the fill does, so the forms agree for every start.
    let (w, rows) = working(PADDED_SELECT);
    assert!(
        same(&golden_bit(PADDED_SELECT, &rows).unwrap(), &w),
        "the netlist side and the golden side differ"
    );
}

/// The pads of the select reach the operand through a `mux` that has the free bits on both arms:
/// `lower` keeps such a bit free (`dc::mask_of`), so the tree must read 0 there as well.
const PADDED_SELECT_THROUGH_MUX: &str = "sc.word 1
module \"top\" {
  %0 = input \"v\" : i8
  %1 = input \"j\" : i3
  %2 = input \"s\" : i1
  %3 = input \"x\" : i1
  %4 = input \"y\" : i1
  %5 = undef : i2 anchor 1
  %6 = undef : i2 anchor 2
  %7 = concat %5, %3 : i3
  %8 = concat %6, %4 : i3
  %9 = mux %2, %7, %8 : i3
  %10 = concat %9, %0, %9 : i14
  %11 = zext %1 : i5
  %12 = const 0x3 : i5
  %13 = add %11, %12 : i5
  %14 = shiftx %10, %13 : i4 anchor 0
  output \"z\" %14
}
";

/// The pads reach the operand through `bitcast`, which keeps the free bits of its operand.
const PADDED_SELECT_THROUGH_BITCAST: &str = "sc.word 1
module \"top\" {
  %0 = input \"v\" : i8
  %1 = input \"j\" : i3
  %2 = undef : i3 anchor 1
  %3 = undef : i3 anchor 2
  %4 = bitcast %2 : i3
  %5 = bitcast %3 : i3
  %6 = concat %4, %0, %5 : i14
  %7 = zext %1 : i5
  %8 = const 0x3 : i5
  %9 = add %7, %8 : i5
  %10 = shiftx %6, %9 : i4 anchor 0
  output \"z\" %10
}
";

#[test]
fn a_tree_over_an_operand_whose_free_bits_come_through_a_mux_reads_zero_there() {
    let (w, rows) = working(PADDED_SELECT_THROUGH_MUX);
    assert!(
        same(&golden_bit(PADDED_SELECT_THROUGH_MUX, &rows).unwrap(), &w),
        "the netlist side and the golden side differ"
    );
}

#[test]
fn a_tree_over_an_operand_whose_free_bits_come_through_a_bitcast_reads_zero_there() {
    let (w, rows) = working(PADDED_SELECT_THROUGH_BITCAST);
    assert!(
        same(
            &golden_bit(PADDED_SELECT_THROUGH_BITCAST, &rows).unwrap(),
            &w
        ),
        "the netlist side and the golden side differ"
    );
}

/// A read of `n` entries of `w` bits at an index of `iw` bits; entry `k` is a free value
/// (`k` is the free one).
fn read_with_free_entry(n: u32, w: u32, iw: u32, k: u32) -> String {
    let mut t = String::from("sc.word 1\nmodule \"top\" {\n");
    let mut id = 0u32;
    let mut entries = Vec::new();
    for e in 0..n {
        if e == k {
            writeln!(t, "  %{id} = undef : i{w} anchor 1").unwrap();
        } else {
            writeln!(t, "  %{id} = input \"e{e}\" : i{w}").unwrap();
        }
        entries.push(format!("%{id}"));
        id += 1;
    }
    writeln!(t, "  %{id} = input \"i\" : i{iw}").unwrap();
    let idx = id;
    id += 1;
    writeln!(
        t,
        "  %{id} = array_create {} : !array<{n} x i{w}>",
        entries.join(", ")
    )
    .unwrap();
    writeln!(t, "  %{} = array_get %{id}, %{idx} : i{w} anchor 5", id + 1).unwrap();
    writeln!(t, "  output \"o\" %{}\n}}", id + 1).unwrap();
    t
}

#[test]
fn a_read_with_a_free_entry_matches_in_both_forms() {
    // The decoded form (an AND-OR of the selects) is the choice of the netlist side for wide
    // reads; the golden side is the tree of selects, where `lower` lets a select take the other
    // arm of a free entry. A read with a free entry is the tree on the netlist side too, so the
    // two agree for every size.
    let mut decoded = 0;
    for (n, w) in [(3, 8), (5, 8), (8, 8), (13, 4), (24, 8), (33, 2)] {
        let text = read_with_free_entry(n, w, 7, n / 2);
        let (work, rows) = working(&text);
        assert!(
            same(&golden_bit(&text, &rows).unwrap(), &work),
            "n={n} w={w}: the netlist side and the golden side differ"
        );
        // The same read with every entry defined takes the decoded form (its records name the
        // pads), which is what the free entry keeps it from.
        let (_, rows) = working(&read_with_free_entry(n, w, 7, n));
        decoded += usize::from(rows.iter().any(|r| r.to_string().contains("pad")));
    }
    assert!(
        decoded > 0,
        "no read with defined entries took the decoded form"
    );
}

/// The read of a register file: 32 entries of 32 bits at an index of 5 bits that the frontend
/// widens to 34.
const WIDE_FILE_READ: &str = "sc.word 1
module \"top\" {
  %0 = input \"x\" : i1024
  %1 = input \"i\" : i5
  %2 = zext %1 : i34
  %3 = bitcast %0 : !array<32 x i32>
  %4 = array_get %3, %2 : i32 anchor 0
  output \"o\" %4
}
";

#[test]
fn the_proof_of_a_read_of_a_register_file_is_decided_within_the_default_budget() {
    // The model of an op holds every gate that was asked for, so the two sides of the miter hold
    // two copies of the tree over the same inputs. The clauses of the solver hash the gates, so
    // the copies are one and the solver proves only what differs; without it the 32 bits of the
    // read use the whole budget and the proof stays open.
    let ir = frozen(WIDE_FILE_READ);
    let g = golden_word_with(
        &ir,
        &design(&[]),
        &Job::default(),
        free(GoldenFaults::default()),
    )
    .unwrap()
    .unwrap();
    assert_eq!(g.open, 0, "{:?}", g.notes);
    assert!(g.notes.is_empty(), "{:?}", g.notes);
}

// ---- the checks of the passes on the golden side ---------------------------------------------

#[test]
fn a_fault_in_the_shared_mech_is_syn1718() {
    let ir = frozen(READ5);
    let faults = GoldenFaults {
        expand: Some(ExpandFault::SwapLeaves),
        ..GoldenFaults::default()
    };
    let e = golden_word_with(&ir, &design(&[]), &Job::default(), free(faults)).unwrap_err();
    assert_eq!(e[0].code().as_str(), "SYN1718", "{e:?}");
    assert!(
        e[0].message.starts_with(
            "module top anchor 3: the mechanical form differs from the op for the inputs "
        ),
        "{}",
        e[0].message
    );
    // The same read without the fault passes its check.
    assert!(
        golden_word_with(
            &ir,
            &design(&[]),
            &Job::default(),
            free(GoldenFaults::default())
        )
        .is_ok()
    );
}

const MEMORY_TWO_PORTS: &str = "sc.word 1
module \"top\" {
  %0 = input \"clk\" : i1
  %1 = input \"we\" : i1
  %2 = input \"a\" : i2
  %3 = input \"d\" : i2
  %4 = memory \"m[0:3][1:0]\" : !array<4 x i2>
  %5 = const 0x3 : i2
  %8 = input \"d2\" : i2
  write_port %4, %0, %2, %1, %3, %5 prio 0
  write_port %4, %0, %2, %1, %8, %5 prio 1
  %6 = input \"ra\" : i2
  %7 = read_port %4, %6 : i2 anchor 0
  output \"o\" %7
}
";

#[test]
fn a_fault_in_memory_map_is_found_by_its_row_check() {
    let ir = frozen(MEMORY_TWO_PORTS);
    assert!(
        golden_word_with(
            &ir,
            &design(&[]),
            &Job::default(),
            free(GoldenFaults::default())
        )
        .is_ok()
    );
    let faults = GoldenFaults {
        memory_map: Some(MemoryMapFault::SwapPriority),
        ..GoldenFaults::default()
    };
    let e = golden_word_with(&ir, &design(&[]), &Job::default(), free(faults)).unwrap_err();
    assert_eq!(e[0].code().as_str(), "SYN1701", "{e:?}");
}

// ---- a proof the budget does not decide -------------------------------------------------------

fn starved() -> GoldenFaults {
    GoldenFaults {
        conflicts: Some(0),
        ..GoldenFaults::default()
    }
}

#[test]
fn a_proof_of_a_golden_form_that_the_budget_does_not_decide_is_counted_open() {
    let mut seen = Vec::new();
    for (name, text) in [
        ("read", READ5),
        ("wide read", READ_WIDE),
        ("shiftx", SHIFTX),
        ("memory", MEMORY),
        ("array register", ARRAY_REG),
    ] {
        let ir = frozen(text);
        let full = golden_word_with(
            &ir,
            &design(&[]),
            &Job::default(),
            free(GoldenFaults::default()),
        )
        .unwrap()
        .unwrap();
        assert_eq!(full.open, 0, "{name}");
        assert!(full.notes.is_empty(), "{name}: {:?}", full.notes);
        let low = golden_word_with(&ir, &design(&[]), &Job::default(), free(starved()))
            .unwrap()
            .unwrap();
        seen.push((name, low.open));
        let codes: Vec<&str> = low.notes.iter().map(|d| d.code().as_str()).collect();
        assert_eq!(low.open > 0, !codes.is_empty(), "{name}: {codes:?}");
        // The warnings are the two codes of the golden checks, never the stage's `SYN1702`.
        assert!(
            codes.iter().all(|c| matches!(*c, "SYN1719" | "SYN1720")),
            "{name}: {codes:?}"
        );
    }
    println!("open proofs at no conflicts: {seen:?}");
    assert!(seen.iter().any(|(_, n)| *n > 0), "{seen:?}");
}

#[test]
fn the_budget_of_the_check_is_the_budget_of_the_golden_proofs() {
    // `golden_bit` hands the conflict budget of its `CheckOpts` to the golden passes and gives
    // the count back, which `synth.check` adds to the outputs reported as not proved.
    let libs = LibSet {
        corner: String::new(),
        libs: Vec::new(),
    };
    let lib = MatchLib::cellless();
    let ir = frozen(MEMORY);
    let run = |budget: u64| {
        let opts = CheckOpts {
            sim_words: 4,
            budget: Budget::conflicts(budget),
            escalation: 0,
            members: 1,
            local: false,
            seed: 5,
        };
        sc_synth::golden_bit(
            &ir,
            &design(&[]),
            (&libs, &lib),
            &LowerOpts::default(),
            sc_synth::GoldMode::Held,
            &Job::default(),
            Some(&opts),
        )
        .unwrap()
        .open
    };
    assert_eq!(run(1_000_000), 0);
    assert!(run(0) > 0);
}

#[test]
fn wide_array_get_with_wide_index_proves_and_catches_fault() {
    use std::fmt::Write as _;

    let mut elems = String::new();
    for k in 0..4 {
        let _ = writeln!(elems, "  %{k} = input \"e{k}\" : i64");
    }
    let text = format!(
        "sc.word 1\nmodule \"top\" {{\n{elems}  %4 = input \"i\" : i6\n  %5 = array_create %0, %1, %2, %3 : !array<4 x i64>\n  %6 = array_get %5, %4 : i64 anchor 9\n  output \"o\" %6\n}}\n"
    );
    let ir = frozen(&text);
    let full = golden_word_with(
        &ir,
        &design(&[]),
        &Job::default(),
        free(GoldenFaults::default()),
    )
    .unwrap()
    .unwrap();
    assert_eq!(full.open, 0);
    assert_eq!(full.notes, []);

    let bad = golden_word_with(
        &ir,
        &design(&[]),
        &Job::default(),
        GoldenFaults {
            expand: Some(sc_synth::ExpandFault::SwapLeaves),
            ..GoldenFaults::default()
        },
    )
    .unwrap_err();
    assert_eq!(bad[0].code().as_str(), "SYN1718", "{bad:?}");

    let low = golden_word_with(&ir, &design(&[]), &Job::default(), free(starved()))
        .unwrap()
        .unwrap();
    assert!(low.open > 0);
    assert!(low.notes.iter().any(|d| d.code().as_str() == "SYN1719"));
}

#[test]
fn the_other_arm_of_a_record_is_never_a_free_value() {
    // `y = s ? u0 : u1`: anchor 0 cannot take the other arm, which is a free value, whether that
    // one is refined to a constant or not (the arm would dangle once it is removed).
    let text = "sc.word 1
module \"top\" {
  %0 = input \"s\" : i1
  %1 = undef : i2 anchor 0
  %2 = undef : i2 anchor 1
  %3 = mux %0, %1, %2 : i2
  output \"y\" %3
}
";
    let rows = [
        row(src(0), UndefValue::OtherArm),
        row(src(1), UndefValue::Const(bits(2, 1))),
    ];
    let e = golden_bit(text, &rows).unwrap_err();
    assert_eq!(
        e,
        "SYN1716: module top: the record of anchor 0 says the other arm of a `mux` whose other arm is a free value (refined or not)"
    );
    // Both constants is a record the golden side applies.
    let rows = [
        row(src(0), UndefValue::Const(bits(2, 1))),
        row(src(1), UndefValue::Const(bits(2, 2))),
    ];
    assert!(golden_bit(text, &rows).is_ok());
}

#[test]
fn a_freeze_is_its_operand_and_a_chain_of_them_is_followed() {
    // `freeze(freeze(u))` with the free value refined to 5: the output is 5, no free value or
    // `freeze` is left for the lowering.
    let text = "sc.word 1
module \"top\" {
  %0 = undef : i4 anchor 0
  %1 = freeze %0 : i4
  %2 = freeze %1 : i4
  output \"y\" %2
}
";
    let rows = [row(src(0), UndefValue::Const(bits(4, 5)))];
    let g = golden_bit(text, &rows).unwrap();
    let want = "sc.word 1
module \"top\" {
  %0 = const 0x5 : i4
  output \"y\" %0
}
";
    assert!(same(&g, &lower_text(want)));
    // No record: the free value is read (by the first `freeze`), so it is SYN1715.
    let e = golden_bit(text, &[]).unwrap_err();
    assert!(e.starts_with("SYN1715"), "{e}");
}

#[test]
fn a_free_value_that_nothing_reads_needs_no_record() {
    let text = "sc.word 1
module \"top\" {
  %0 = input \"a\" : i2
  %1 = undef : i2 anchor 0
  output \"y\" %0
}
";
    let g = golden_bit(text, &[]).unwrap();
    assert!(same(
        &g,
        &lower_text(&text.replace("  %1 = undef : i2 anchor 0\n", ""))
    ));
}

/// A design that records which passes on the array registers the stage `lower` ran.
fn design_arrays(rec: Option<sc_synth::ArrayRecord>) -> Design {
    let mut db = Db::new();
    if let Some(rec) = rec {
        let mut t = db.begin();
        t.set_extension(Arc::new(sc_synth::Tops::new(&[]).with_arrays(rec)))
            .unwrap();
        let _ = t.commit("arrays");
    }
    db.snapshot().design.clone()
}

/// A table of 4 rows of 2 slots of 4 bits, one nested write.
const TABLE: &str = "sc.word 1
module \"top\" {
  %0 = input \"clk\" : i1
  %1 = input \"r\" : i2
  %2 = input \"s\" : i1
  %3 = input \"d\" : i4
  %4 = reg \"m[3:0][0:1][3:0]\" %0, %9 : !array<4 x i8>
  %5 = array_get %4, %1 : i8 anchor 0
  %6 = bitcast %5 : !array<2 x i4>
  %7 = array_inject %6, %2, %3 : !array<2 x i4>
  %8 = bitcast %7 : i8
  %9 = array_inject %4, %1, %8 : !array<4 x i8>
  %10 = array_get %4, %1 : i8 anchor 1
  output \"o\" %10
}
";

/// The registers of the golden Word IR of `TABLE` under the record `rec` and the faults.
fn table_regs(
    rec: Option<sc_synth::ArrayRecord>,
    faults: GoldenFaults,
) -> Result<Vec<String>, String> {
    let ir = frozen(TABLE);
    match golden_word_with(&ir, &design_arrays(rec), &Job::default(), faults) {
        Ok(Some(g)) => Ok(g
            .ir
            .modules()
            .into_iter()
            .flat_map(|m| g.ir.ops_of(m))
            .filter(|o| g.ir.op_kind(*o) == OpKind::Reg)
            .map(|o| {
                g.ir.str(craft_word::StrId::new(g.ir.op_attr(o)[1]))
                    .to_owned()
            })
            .collect()),
        Ok(None) => Ok(Vec::new()),
        Err(d) => Err(format!("{}: {}", d[0].code().as_str(), d[0].message)),
    }
}

#[test]
fn the_golden_side_runs_the_passes_on_array_registers_that_the_stage_ran() {
    let none = table_regs(None, GoldenFaults::default()).unwrap();
    let retype_only = table_regs(
        Some(sc_synth::ArrayRecord {
            retype: true,
            flatten: false,
        }),
        GoldenFaults::default(),
    )
    .unwrap();
    let both = table_regs(
        Some(sc_synth::ArrayRecord {
            retype: true,
            flatten: true,
        }),
        GoldenFaults::default(),
    )
    .unwrap();
    // Four rows, and eight slots. The names of the rows and of the slots are the bits of the
    // register, so the slot keeps the name of its index.
    assert_eq!(none.len(), 4, "{none:?}");
    assert_eq!(retype_only, none);
    assert_eq!(both.len(), 8, "{both:?}");
    assert!(both.contains(&"m[3][0][3:0]".to_owned()), "{both:?}");
}

#[test]
fn a_fault_of_flatten_array_reg_is_caught_on_the_golden_side() {
    let rec = Some(sc_synth::ArrayRecord {
        retype: false,
        flatten: true,
    });
    let faults = GoldenFaults {
        flatten: Some(sc_synth::FlattenFault::SlotMajor),
        ..GoldenFaults::default()
    };
    let err = table_regs(rec, faults).unwrap_err();
    assert!(err.starts_with("SYN0002"), "{err}");
}

#[test]
fn a_fault_of_retype_array_reg_is_caught_on_the_golden_side() {
    let dir = format!("{}/tests/passes/retype_array_reg", crate::manifest_dir());
    let text: String = std::fs::read_to_string(format!(
        "{dir}/a_packed_array_read_by_a_computed_select_and_written_by_elements.sw"
    ))
    .unwrap()
    .lines()
    .filter(|l| !l.starts_with("# "))
    .collect::<Vec<_>>()
    .join("\n");
    let ir = frozen(&(text + "\n"));
    let rec = Some(sc_synth::ArrayRecord {
        retype: true,
        flatten: false,
    });
    let clean = golden_word_with(
        &ir,
        &design_arrays(rec),
        &Job::default(),
        GoldenFaults::default(),
    );
    assert!(clean.is_ok(), "{clean:?}");
    let faults = GoldenFaults {
        retype: Some(sc_synth::RetypeFault::ConcatOrder),
        ..GoldenFaults::default()
    };
    let err = golden_word_with(&ir, &design_arrays(rec), &Job::default(), faults).unwrap_err();
    assert_eq!(err[0].code().as_str(), "SYN0002", "{}", err[0].message);
}

#[test]
fn the_row_check_of_flatten_array_reg_runs_on_the_golden_side() {
    // With no conflicts to spend every unit stays open: the check asked them all.
    let ir = frozen(TABLE);
    let rec = Some(sc_synth::ArrayRecord {
        retype: false,
        flatten: true,
    });
    let faults = GoldenFaults {
        conflicts: Some(0),
        ..GoldenFaults::default()
    };
    let g = golden_word_with(&ir, &design_arrays(rec), &Job::default(), faults)
        .unwrap()
        .unwrap();
    assert!(g.open > 0, "{}", g.open);
}
