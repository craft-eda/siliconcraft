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

use std::sync::Arc;

use sc_bit::{BitIr, name_key};
use sc_check::{CheckOpts, check_comb, comb_cut, pair};
use sc_db::{Db, Design, LibSet};
use sc_kernel::Job;
use sc_sat::{BatSolver, Budget};
use sc_synth::expand_array_get::ExpandFault;
use sc_synth::golden_word::{GoldenFaults, Undef, golden_word, golden_word_with};
use sc_synth::host::{WordText, run_word};
use sc_synth::memory_map::MemoryMapFault;
use sc_synth::{LowerOpts, MatchLib, lower};
use sc_word::{Anchor, Bits, Leaf, OpId, OpKind, UndefRecord, UndefRecords, UndefValue, WordIr};
use std::collections::BTreeMap;

const PASSES: &str = "word(memory_map,sroa,expand_array_get,expand_shiftx)";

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

fn frozen(text: &str) -> WordIr {
    WordText::read(text, "case").unwrap().ir.golden()
}

fn lowered(ir: &WordIr, consts: Arc<BTreeMap<OpId, Bits>>) -> BitIr {
    let libs = LibSet {
        corner: String::new(),
        libs: Vec::new(),
    };
    let opts = LowerOpts {
        undef_consts: consts,
        ..LowerOpts::default()
    };
    lower(ir, &libs, &MatchLib::cellless(), &opts)
        .unwrap_or_else(|d| panic!("{d:#?}"))
        .bit
}

/// The working text through the passes: its Bit IR and the records the passes wrote.
fn working(text: &str) -> (BitIr, Vec<UndefRecord>) {
    let mut t = WordText::read(text, "case").unwrap();
    run_word(&mut t, PASSES, None).unwrap_or_else(|d| panic!("{d:?}"));
    let rows = t.undef.rows();
    (lowered(&t.ir, Arc::default()), rows)
}

/// The golden side of `text` under `rows`, lowered.
fn golden_bit(text: &str, rows: &[UndefRecord], undef: Undef) -> Result<BitIr, String> {
    let ir = frozen(text);
    match golden_word(&ir, &design(rows), undef, &Job::default()) {
        Ok(Some(g)) => Ok(lowered(&g.ir, g.consts)),
        Ok(None) => Ok(lowered(&ir, Arc::default())),
        Err(d) => Err(format!("{}: {}", d[0].code().as_str(), d[0].message)),
    }
}

fn top(bit: &BitIr) -> sc_bit::BModuleId {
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
fn matches(golden: &str, work: &str, undef: Undef) -> bool {
    let (w, rows) = working(work);
    same(&golden_bit(golden, &rows, undef).unwrap(), &w)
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
    lowered(&WordText::read(text, "case").unwrap().ir, Arc::default())
}

#[test]
fn a_design_with_none_of_the_new_ops_and_no_record_is_read_as_it_is() {
    let golden = frozen(TWO_UNDEFS);
    let out = golden_word(&golden, &design(&[]), Undef::Fill, &Job::default()).unwrap();
    assert!(out.is_none());
}

#[test]
fn a_constant_and_the_other_arm_refine_two_free_values_as_the_netlist_has_them() {
    let rows = [
        row(src(0), UndefValue::Const(bits(4, 9))),
        row(src(1), UndefValue::OtherArm),
    ];
    let g = golden_bit(TWO_UNDEFS, &rows, Undef::Strict).unwrap();
    assert!(same(&g, &lower_text(REFINED_9)));
    // The frozen copy is not edited.
    let frozen_ir = frozen(TWO_UNDEFS);
    let out = golden_word(&frozen_ir, &design(&rows), Undef::Strict, &Job::default())
        .unwrap()
        .unwrap();
    assert_eq!(out.consts.len(), 1);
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
    let g = golden_bit(TWO_UNDEFS, &rows, Undef::Strict).unwrap();
    assert!(!same(&g, &lower_text(REFINED_9)));
}

#[test]
fn a_dropped_record_is_the_fill_or_syn1715() {
    // Without the record of anchor 0 the fill gives the other arm, which is not the 9.
    let rows = [row(src(1), UndefValue::OtherArm)];
    let g = golden_bit(TWO_UNDEFS, &rows, Undef::Fill).unwrap();
    assert!(!same(&g, &lower_text(REFINED_9)));
    let e = golden_bit(TWO_UNDEFS, &rows, Undef::Strict).unwrap_err();
    assert_eq!(
        e,
        "SYN1715: module top: the free value of anchor 0 has no record of its refinement"
    );
    let e = golden_bit(TWO_UNDEFS, &[], Undef::Strict).unwrap_err();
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
    let g = golden_bit(TWO_UNDEFS, &rows, Undef::Strict).unwrap();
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
    let g = golden_bit(TWO_UNDEFS, &chain, Undef::Strict).unwrap();
    assert!(same(&g, &lower_text(both_nine)));
}

#[test]
fn an_alias_loop_is_no_record() {
    let rows = [
        row(src(0), UndefValue::Alias(src(1))),
        row(src(1), UndefValue::Alias(src(0))),
    ];
    let e = golden_bit(TWO_UNDEFS, &rows, Undef::Strict).unwrap_err();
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
    let e = golden_bit(TWO_UNDEFS, &rows, Undef::Fill).unwrap_err();
    assert_eq!(
        e,
        "SYN1717: module top: the record of anchor 7 names no free value of the golden side"
    );
    let other = UndefRecord {
        module: "other".into(),
        ..row(src(0), UndefValue::OtherArm)
    };
    let e = golden_bit(
        TWO_UNDEFS,
        &[row(src(0), UndefValue::OtherArm), other],
        Undef::Fill,
    )
    .unwrap_err();
    assert!(
        e.starts_with("SYN1717: module other: the record of anchor 0"),
        "{e}"
    );
}

#[test]
fn a_record_of_another_width_or_for_a_value_that_is_no_arm_is_syn1716() {
    let e = golden_bit(
        TWO_UNDEFS,
        &[row(src(0), UndefValue::Const(bits(2, 0)))],
        Undef::Fill,
    )
    .unwrap_err();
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
    let e = golden_bit(text, &[row(src(0), UndefValue::OtherArm)], Undef::Fill).unwrap_err();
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
    assert!(same(&golden_bit(READ5, &rows, Undef::Strict).unwrap(), &w));
    // Dropped, the padding is the fill, which is not the 0.
    assert!(!same(&golden_bit(READ5, &[], Undef::Fill).unwrap(), &w));
    // Wrong.
    let mut wrong = rows.clone();
    wrong[0].value = UndefValue::Const(bits(4, 1));
    assert!(!same(
        &golden_bit(READ5, &wrong, Undef::Strict).unwrap(),
        &w
    ));
}

#[test]
fn a_read_of_another_order_or_a_constant_index_of_another_entry_is_a_difference() {
    let swapped = replace(
        READ5,
        "%6 = array_create %0, %1, %2, %3, %4",
        "%6 = array_create %1, %0, %2, %3, %4",
    );
    assert!(!matches(&swapped, READ5, Undef::Fill));
    let at = |i: &str| {
        replace(
            READ5,
            "%5 = input \"i\" : i3",
            &format!("%5 = const {i} : i3"),
        )
    };
    assert!(!matches(&at("0x1"), &at("0x2"), Undef::Fill));
}

#[test]
fn a_constant_index_is_the_element_or_the_padding() {
    for idx in ["0x0", "0x4", "0x6", "0x7"] {
        let text = replace(
            READ5,
            "%5 = input \"i\" : i3",
            &format!("%5 = const {idx} : i3"),
        );
        assert!(matches(&text, &text, Undef::Fill), "{idx}");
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
    let e = golden_bit(READ_WIDE, &[], Undef::Strict).unwrap_err();
    assert_eq!(
        e,
        "SYN1715: module top: the free value of anchor 5 high has no record of its refinement"
    );
    // The netlist keeps the tree and records the other arm.
    let (w, rows) = working(READ_WIDE);
    let lines: Vec<String> = rows.iter().map(ToString::to_string).collect();
    assert_eq!(lines, ["// undef: top anchor 5 high = other_arm"]);
    assert!(same(
        &golden_bit(READ_WIDE, &rows, Undef::Strict).unwrap(),
        &w
    ));
}

#[test]
fn a_netlist_that_reads_zero_past_the_end_needs_the_constant_record_of_the_high_value() {
    let high = Anchor::source(5).with_leaf(Leaf::High);
    let (w, _) = working(READ_WIDE_ZERO);
    let zero = [row(high, UndefValue::Const(bits(2, 0)))];
    assert!(same(
        &golden_bit(READ_WIDE, &zero, Undef::Strict).unwrap(),
        &w
    ));
    // The other arm is the tree, which is not 0 past the end.
    let arm = [row(high, UndefValue::OtherArm)];
    assert!(!same(
        &golden_bit(READ_WIDE, &arm, Undef::Strict).unwrap(),
        &w
    ));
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
    assert!(matches(MEMORY, MEMORY, Undef::Fill));
    let other = replace(MEMORY, "const 0x3", "const 0x1");
    assert!(!matches(&other, MEMORY, Undef::Fill));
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
    assert!(matches(ARRAY_REG, ARRAY_REG, Undef::Fill));
    let other = replace(
        ARRAY_REG,
        "array_inject %4, %2, %3",
        "array_inject %4, %5, %3",
    );
    assert!(!matches(&other, ARRAY_REG, Undef::Fill));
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
    assert!(matches(SHIFTX, SHIFTX, Undef::Fill));
    for s in ["0x3", "0xa"] {
        let text = replace(
            SHIFTX,
            "%1 = input \"s\" : i4",
            &format!("%1 = const {s} : i4"),
        );
        assert!(matches(&text, &text, Undef::Fill), "{s}");
    }
    let at = |s: &str| {
        replace(
            SHIFTX,
            "%1 = input \"s\" : i4",
            &format!("%1 = const {s} : i4"),
        )
    };
    assert!(!matches(&at("0x3"), &at("0x2"), Undef::Fill));
}

// ---- the checks of the passes on the golden side ---------------------------------------------

#[test]
fn a_fault_in_the_shared_mech_is_syn1718() {
    let ir = frozen(READ5);
    let faults = GoldenFaults {
        expand: Some(ExpandFault::SwapLeaves),
        ..GoldenFaults::default()
    };
    let e = golden_word_with(&ir, &design(&[]), Undef::Fill, &Job::default(), faults).unwrap_err();
    assert_eq!(e[0].code().as_str(), "SYN1718", "{e:?}");
    assert!(
        e[0].message.starts_with(
            "module top anchor 3: the mechanical form differs from the op for the inputs "
        ),
        "{}",
        e[0].message
    );
    // The same read without the fault passes its check.
    assert!(golden_word(&ir, &design(&[]), Undef::Fill, &Job::default()).is_ok());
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
    assert!(golden_word(&ir, &design(&[]), Undef::Fill, &Job::default()).is_ok());
    let faults = GoldenFaults {
        memory_map: Some(MemoryMapFault::SwapPriority),
        ..GoldenFaults::default()
    };
    let e = golden_word_with(&ir, &design(&[]), Undef::Fill, &Job::default(), faults).unwrap_err();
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
        let full = golden_word(&ir, &design(&[]), Undef::Fill, &Job::default())
            .unwrap()
            .unwrap();
        assert_eq!(full.open, 0, "{name}");
        assert!(full.notes.is_empty(), "{name}: {:?}", full.notes);
        let low = golden_word_with(&ir, &design(&[]), Undef::Fill, &Job::default(), starved())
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
            (sc_synth::GoldMode::Held, Undef::Fill),
            &Job::default(),
            Some(&opts),
        )
        .unwrap()
        .open
    };
    assert_eq!(run(1_000_000), 0);
    assert!(run(0) > 0);
}
