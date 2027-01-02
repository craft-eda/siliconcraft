//! `synth.check` through the golden side of the ops of the lowering without hidden choices
//! (needs `SC_SKY130_HD`): a few smoke tests of the whole path. The netlist side is the flow of
//! `synthesize` from `lower` to `map` on a working Word IR; the golden side is the frozen copy.
//! The cases of each op, the records, the errors and the checks of the passes of the golden side
//! are in `sc-synth` `tests/it/golden_word.rs`, with no library and no flow.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    reason = "test code: the fixtures build valid designs"
)]

use std::sync::Arc;

use craft_api::diag::Diagnostic;
use craft_api::knob::{KnobValue, KnobValues};
use craft_db::Db;
use craft_kernel::Ctx;
use craft_word::{
    Anchor, Bits, Leaf, UNDEF_RECORDS, UndefRecord, UndefRecords, UndefValue, WordIr,
};
use sc_app::Registry;
use sc_synth::Tops;
use serde_json::json;

use crate::synth_check::{call, registry, sky130};

fn word(text: &str) -> WordIr {
    sc_synth::host::WordText::read(text, "case").unwrap().ir
}

/// A design whose frozen copy is `golden` and whose working Word IR is `working`.
fn design(reg: &Registry, golden: &str, working: &str) -> Ctx {
    let (golden, working) = (word(golden), word(working));
    let mut c = Ctx::new(Db::new());
    let mut knobs = KnobValues::new();
    for k in reg.knobs() {
        knobs.insert(k.name.clone(), k.default.clone());
    }
    knobs.insert("run.self_check".into(), KnobValue::Bool(true));
    c.env.knobs = knobs;
    let top = working.modules()[0];
    let mut t = c.db.begin();
    t.set_libs(sky130().clone()).unwrap();
    t.set_extension(Arc::new(golden.golden())).unwrap();
    t.set_extension(Arc::new(working)).unwrap();
    t.set_extension(Arc::new(Tops::new(&[top.raw()]))).unwrap();
    let _ = t.commit("setup");
    c
}

/// The flow from `lower` to `map`.
fn flow(reg: &Registry, c: &mut Ctx) {
    call(reg, c, "synthesize", json!({"from": "lower", "to": "map"})).unwrap();
}

fn records(c: &Ctx) -> Vec<UndefRecord> {
    c.db.snapshot()
        .design
        .ext::<UndefRecords>(&UNDEF_RECORDS)
        .map(UndefRecords::rows)
        .unwrap_or_default()
}

/// Replaces the records of the design by `rows` (none: the extension goes).
fn set_records(c: &mut Ctx, rows: &[UndefRecord]) {
    let mut t = c.db.begin();
    if rows.is_empty() {
        t.remove_extension(&UNDEF_RECORDS);
    } else {
        t.set_extension(Arc::new(UndefRecords::default().appended(rows)))
            .unwrap();
    }
    let _ = t.commit("records");
}

fn check(reg: &Registry, c: &mut Ctx) -> Result<serde_json::Value, Diagnostic> {
    call(reg, c, "synth.check", json!({}))
}

fn differs(e: &Diagnostic) {
    assert_eq!(e.code().as_str(), "CHK0001", "{e:?}");
    assert!(
        e.message.starts_with("synth.check: module top: output `"),
        "{}",
        e.message
    );
}

fn row(anchor: Anchor, value: UndefValue) -> UndefRecord {
    UndefRecord {
        run: 0,
        module: "top".into(),
        anchor,
        value,
    }
}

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

#[test]
fn a_decoded_read_with_padding_passes_by_its_records() {
    let reg = registry();
    let mut c = design(&reg, READ5, READ5);
    flow(&reg, &mut c);
    let out = check(&reg, &mut c).unwrap_or_else(|e| panic!("{e:?}"));
    assert!(out["outputs"].as_u64().unwrap() > 0, "{out}");
    let lines: Vec<String> = records(&c).iter().map(ToString::to_string).collect();
    assert_eq!(
        lines,
        [
            "// undef: top anchor 3 pad 0 = const 0x0 : i4",
            "// undef: top anchor 3 pad 1 = const 0x0 : i4",
        ]
    );
}

#[test]
fn dropping_the_records_of_a_decoded_read_is_syn1715() {
    // The netlist reads 0 where the tree has padding; without the records the golden side
    // has no value for the padding: `SYN1715`.
    let reg = registry();
    let mut c = design(&reg, READ5, READ5);
    flow(&reg, &mut c);
    check(&reg, &mut c).unwrap();
    set_records(&mut c, &[]);
    let e = check(&reg, &mut c).unwrap_err();
    assert_eq!(e.code().as_str(), "SYN1715", "{e:?}");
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
fn a_memory_with_a_write_port_and_a_read_port_passes_and_another_mask_fails() {
    let reg = registry();
    let mut c = design(&reg, MEMORY, MEMORY);
    flow(&reg, &mut c);
    check(&reg, &mut c).unwrap_or_else(|e| panic!("{e:?}"));
    let other = MEMORY.replacen("const 0x3", "const 0x1", 1);
    let mut c = design(&reg, &other, MEMORY);
    flow(&reg, &mut c);
    differs(&check(&reg, &mut c).unwrap_err());
}

#[test]
fn a_golden_proof_that_the_budget_leaves_open_is_never_an_equal_verdict() {
    // The netlist side is built by the same code as the golden forms, so a proof of a golden
    // form that the budget does not decide leaves the verdict open: the warnings name it and the
    // outputs reported as proved are fewer than the outputs, never all of them.
    let reg = registry();
    let mut c = design(&reg, READ5, READ5);
    flow(&reg, &mut c);
    let whole = check(&reg, &mut c).unwrap();
    assert_eq!(whole["outputs_unproved"], 0, "{whole}");
    let mut knobs = c.env.knobs.clone();
    knobs.insert("sat.inproc_conflicts".into(), KnobValue::Int(0));
    knobs.insert("check.local_match".into(), KnobValue::Bool(true));
    c.env.knobs = knobs;
    let out = check(&reg, &mut c).unwrap();
    let diags = crate::synth_check::emitted(&mut c);
    assert!(
        diags
            .iter()
            .any(|d| d.code().as_str() == "SYN1719" || d.code().as_str() == "SYN1720"),
        "{diags:?}"
    );
    // The one read is the one golden proof that the budget left open; the netlist side is decided
    // by its stored literal table and local matching.
    assert_eq!(out["outputs_unproved"], 1, "{out}");
}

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

#[test]
fn two_free_values_refined_by_records_pass_and_a_dropped_or_wrong_record_fails() {
    let reg = registry();
    let mut c = design(&reg, TWO_UNDEFS, TWO_UNDEFS);
    flow(&reg, &mut c);
    let a = Anchor::source;
    let nine = UndefValue::Const(Bits::from_u64(4, 9).unwrap());
    // `refine_undef` took the other arm of each, and wrote the records.
    let lines: Vec<String> = records(&c).iter().map(ToString::to_string).collect();
    assert_eq!(
        lines,
        [
            "// undef: top anchor 0 = other_arm",
            "// undef: top anchor 1 = other_arm"
        ]
    );
    check(&reg, &mut c).unwrap_or_else(|e| panic!("{e:?}"));
    // The record of the first free value dropped: the golden side has no value for it.
    set_records(&mut c, &[row(a(1), UndefValue::OtherArm)]);
    let e = check(&reg, &mut c).unwrap_err();
    assert_eq!(e.code().as_str(), "SYN1715", "{e:?}");
    assert_eq!(
        e.message,
        "module top: the free value of anchor 0 has no record of its refinement"
    );
    // A record that says another constant.
    set_records(
        &mut c,
        &[
            row(a(0), UndefValue::Const(Bits::from_u64(4, 3).unwrap())),
            row(a(1), UndefValue::OtherArm),
        ],
    );
    differs(&check(&reg, &mut c).unwrap_err());
    // A record that no free value of the golden side reaches is refused, not dropped.
    set_records(
        &mut c,
        &[
            row(a(0), nine),
            row(a(1), UndefValue::OtherArm),
            row(a(7), UndefValue::OtherArm),
        ],
    );
    let e = check(&reg, &mut c).unwrap_err();
    assert_eq!(e.code().as_str(), "SYN1717", "{e:?}");
    assert_eq!(
        e.message,
        "module top: the record of anchor 7 names no free value of the golden side"
    );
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

/// The same read where an index of 4 or more gives 0.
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
fn a_read_that_gives_zero_past_the_end_needs_the_record_of_the_high_free_value() {
    let reg = registry();
    let mut c = design(&reg, READ_WIDE, READ_WIDE_ZERO);
    flow(&reg, &mut c);
    let high = Anchor::source(5).with_leaf(Leaf::High);
    // The netlist is 0 past the end; the record says so.
    set_records(
        &mut c,
        &[row(high, UndefValue::Const(Bits::from_u64(2, 0).unwrap()))],
    );
    check(&reg, &mut c).unwrap_or_else(|e| panic!("{e:?}"));
    // The other arm is the tree, which is not 0 past the end.
    set_records(&mut c, &[row(high, UndefValue::OtherArm)]);
    differs(&check(&reg, &mut c).unwrap_err());
}

const SUM3: &str = "sc.word 1
module \"top\" {
  %0 = input \"a\" : i8
  %1 = input \"b\" : i8
  %2 = input \"c\" : i8
  %3 = add %0, %1 : i8
  %4 = add %3, %2 : i8
  output \"o\" %4
}
";

/// The golden side reads what the stage `lower` did with `csa_merge` (`Tops::csa`), not the
/// default plan: after a run with the pattern set `trees` off, or with the pass left out of the
/// pipeline, `synth.check` merges nothing (`macc_proved_walk` is 0) and still proves the netlist;
/// after the default run it proves one merged root.
#[test]
fn the_golden_side_reads_what_the_stage_lower_did_with_csa_merge() {
    let reg = registry();
    let walked = |c: &mut Ctx| {
        check(&reg, c).unwrap_or_else(|e| panic!("{e:?}"));
        let (_, metrics) = c.env.events.take_sorted();
        metrics
            .iter()
            .find(|m| m.name == "synth.check.macc_proved_walk")
            .map(|m| m.value)
            .unwrap()
    };
    let record = |c: &Ctx| {
        c.db.snapshot()
            .design
            .ext::<Tops>(&sc_synth::TOPS)
            .unwrap()
            .csa()
    };
    let mut c = design(&reg, SUM3, SUM3);
    flow(&reg, &mut c);
    assert_eq!(
        record(&c),
        Some(sc_synth::CsaRecord {
            ran: true,
            trees: true,
            exact_extensions: true
        })
    );
    assert!((walked(&mut c) - 1.0).abs() < f64::EPSILON);

    let mut c = design(&reg, SUM3, SUM3);
    c.env
        .knobs
        .insert("synth.word.csa_merge.trees".into(), KnobValue::Bool(false));
    flow(&reg, &mut c);
    assert_eq!(
        record(&c),
        Some(sc_synth::CsaRecord {
            ran: true,
            trees: false,
            exact_extensions: true
        })
    );
    assert!(walked(&mut c).abs() < f64::EPSILON);

    let mut c = design(&reg, SUM3, SUM3);
    c.env.pipeline = Some(Arc::new(craft_api::pipeline::PipelinePlan::of_names(&[
        "memory_map",
        "sroa",
        "expand_array_get",
        "expand_shiftx",
        "lower",
        "seq_constprop",
        "scorr",
        "dce",
        "expand_xor",
        "clock_gating",
        "datapath",
        "techmap",
    ])));
    flow(&reg, &mut c);
    assert_eq!(record(&c), Some(sc_synth::CsaRecord::NOT_RUN));
    assert!(walked(&mut c).abs() < f64::EPSILON);
}

const TRISTATE_CONFLICT: &str = "sc.word 1
module \"top\" {
  %0 = input \"e0\" : i1
  %1 = input \"d0\" : i4
  %2 = input \"e1\" : i1
  %3 = input \"d1\" : i4
  %4 = mux %0, %1, %3 : i4
  %5 = icmp ne %3, %4 : i1
  %6 = and %2, %5 : i1
  %7 = undef : i4 anchor 0
  %8 = mux %6, %7, %4 : i4
  output \"y\" %8
}
";

#[test]
fn a_tristate_conflict_is_refined_by_a_record_and_a_dropped_record_is_syn1715() {
    let reg = registry();
    let mut c = design(&reg, TRISTATE_CONFLICT, TRISTATE_CONFLICT);
    flow(&reg, &mut c);
    let lines: Vec<String> = records(&c).iter().map(ToString::to_string).collect();
    assert_eq!(lines, ["// undef: top anchor 0 = other_arm"]);
    check(&reg, &mut c).unwrap_or_else(|e| panic!("{e:?}"));
    set_records(&mut c, &[]);
    let e = check(&reg, &mut c).unwrap_err();
    assert_eq!(e.code().as_str(), "SYN1715", "{e:?}");
    assert_eq!(
        e.message,
        "module top: the free value of anchor 0 has no record of its refinement"
    );
}

/// A table of 4 rows of 2 slots with a nested write and a write of a whole row, read by the row
/// and by the slot.
const SLOTS: &str = "sc.word 1
module \"top\" {
  %0 = input \"clk\" : i1
  %1 = input \"we\" : i1
  %2 = input \"r\" : i2
  %3 = input \"s\" : i1
  %4 = input \"d\" : i4
  %5 = input \"x\" : i8
  %6 = input \"ra\" : i2
  %7 = input \"sa\" : i1
  %8 = reg \"m[0:3][0:1][3:0]\" %0, %17 en %1 : !array<4 x i8>
  %9 = array_get %8, %2 : i8 anchor 0
  %10 = bitcast %9 : !array<2 x i4>
  %11 = array_inject %10, %3, %4 : !array<2 x i4>
  %12 = bitcast %11 : i8
  %13 = array_inject %8, %2, %12 : !array<4 x i8>
  %14 = array_get %8, %6 : i8 anchor 1
  %15 = bitcast %14 : !array<2 x i4>
  %16 = array_get %15, %7 : i4 anchor 2
  %17 = array_inject %13, %6, %5 : !array<4 x i8>
  output \"o\" %16
}
";

/// A table of slots that the stage `lower` flattened is proved equal to its frozen copy, which
/// runs the same passes under the record of the stage.
#[test]
fn a_flattened_table_is_proved_equal_through_synth_check() {
    let reg = registry();
    let mut c = design(&reg, SLOTS, SLOTS);
    flow(&reg, &mut c);
    check(&reg, &mut c).unwrap_or_else(|e| panic!("{e:?}"));
}

const MAC16: &str = "sc.word 1
module \"top\" {
  %0 = input \"a\" : i16
  %1 = input \"b\" : i16
  %2 = input \"c\" : i32
  %3 = sext %0 : i32
  %4 = sext %1 : i32
  %5 = mul %3, %4 : i32
  %6 = add %5, %2 : i32
  output \"y\" %6
}
";

/// A signed 16 x 16 multiply-accumulate with `legalize_booth` on every product (`mode =
/// always`): the stage records what it did (`Tops::booth`), the golden side makes the same Booth
/// rows, proves the product, and `synth.check` proves every output.
#[test]
fn a_booth_multiply_accumulate_is_proved_by_synth_check() {
    let reg = registry();
    let mut c = design(&reg, MAC16, MAC16);
    c.env.knobs.insert(
        "synth.word.legalize_booth.rows".into(),
        KnobValue::Bool(true),
    );
    c.env.knobs.insert(
        "synth.word.legalize_booth.mode".into(),
        KnobValue::Str("always".into()),
    );
    flow(&reg, &mut c);
    let rec =
        c.db.snapshot()
            .design
            .ext::<Tops>(&sc_synth::TOPS)
            .unwrap()
            .booth()
            .unwrap();
    assert!(
        rec.ran && rec.rows && rec.mode == sc_synth::BoothMode::Always,
        "{rec:?}"
    );
    let (_, metrics) = c.env.events.take_sorted();
    let rewritten = metrics
        .iter()
        .find(|m| m.name == "synth.legalize_booth.rewritten")
        .map(|m| m.value);
    assert_eq!(rewritten, Some(1.0));
    let out = check(&reg, &mut c).unwrap_or_else(|e| panic!("{e:?}"));
    assert_eq!(out["outputs_unproved"], 0, "{out}");
    assert_eq!(out["outputs_different"], 0, "{out}");
    let (_, metrics) = c.env.events.take_sorted();
    let metric = |n: &str| metrics.iter().find(|m| m.name == n).map(|m| m.value);
    assert_eq!(metric("synth.check.booth_proved"), Some(1.0));
    assert_eq!(metric("synth.check.booth_excluded"), Some(0.0));
}

/// The multiply-accumulate of `MAC16` with its addend `c` 2 ns later than the factors.
const MAC16_LATE_C: &str = "set_units -time ps\n\
    create_clock -name clk -period 10000\n\
    set_input_delay 0 -clock clk [get_ports {a[*]}]\n\
    set_input_delay 0 -clock clk [get_ports {b[*]}]\n\
    set_input_delay 2000 -clock clk [get_ports {c[*]}]\n\
    set_output_delay 0 -clock clk [get_ports {y[*]}]\n";

/// The Booth multiply-accumulate with the pass `tree_arrival` (`datapath.tree`) and a late
/// addend: the stage `datapath` builds the counter tree again and records its plan, the golden
/// side builds the tree of the plan (`plan_replayed`) and proves it, so `synth.check` proves
/// every output; with the knob off nothing is recorded and every output is proved as before.
/// Mutation: a golden side that reads no plan leaves outputs behind the tree unproved.
#[test]
fn a_rebuilt_counter_tree_is_replayed_and_proved_by_synth_check() {
    let reg = registry();
    for tree in [true, false] {
        let mut c = design(&reg, MAC16, MAC16);
        c.env.knobs.insert(
            "synth.word.legalize_booth.rows".into(),
            KnobValue::Bool(true),
        );
        c.env.knobs.insert(
            "synth.word.legalize_booth.mode".into(),
            KnobValue::Str("always".into()),
        );
        c.env
            .knobs
            .insert("datapath.tree".into(), KnobValue::Bool(tree));
        let (cmds, _) = sc_io::sdc::read(MAC16_LATE_C.as_bytes(), "late.sdc").unwrap();
        let mut t = c.db.begin();
        t.add_constraints("late.sdc", "default", cmds).unwrap();
        let _ = t.commit("constraints");
        flow(&reg, &mut c);
        let plans =
            c.db.snapshot()
                .design
                .ext::<sc_synth::TreeRecord>(&sc_synth::TREE_ARRIVAL)
                .map_or(0, |r| r.plans().len());
        if tree {
            assert!(plans >= 1, "the late addend makes a plan");
        } else {
            assert_eq!(plans, 0);
        }
        let _ = c.env.events.take_sorted();
        let out = check(&reg, &mut c).unwrap_or_else(|e| panic!("{e:?}"));
        assert_eq!(out["outputs_unproved"], 0, "tree {tree}: {out}");
        assert_eq!(out["outputs_different"], 0, "tree {tree}: {out}");
        let (diags, metrics) = c.env.events.take_sorted();
        let metric = |n: &str| metrics.iter().find(|m| m.name == n).map(|m| m.value);
        assert_eq!(metric("synth.check.booth_proved"), Some(1.0));
        let replayed = metric("synth.check.plan_replayed").unwrap();
        if tree {
            assert!(replayed >= 1.0, "{replayed}");
        } else {
            assert_eq!(replayed, 0.0);
        }
        assert_eq!(metric("synth.check.plan_refused"), Some(0.0), "{diags:?}");
        assert_eq!(metric("synth.check.plan_unproved"), Some(0.0), "{diags:?}");
    }
}

/// The Booth multiply-accumulate of `MAC16` in a module whose factors the top ties to eight
/// bits: their top bits become constants in the module only after it is lowered (the
/// constants of the instance pins), so the Booth rows of the top digits, whose windows read them,
/// are constants on the netlist side and signals on the golden side, which lowers the module
/// before the propagation.
const MAC16_TIED: &str = "sc.word 1
module \"mac\" {
  %0 = input \"a\" : i16
  %1 = input \"b\" : i16
  %2 = input \"c\" : i32
  %3 = sext %0 : i32
  %4 = sext %1 : i32
  %5 = mul %3, %4 : i32
  %6 = add %5, %2 : i32
  output \"y\" %6
}
module \"top\" {
  %0 = input \"a\" : i8
  %1 = input \"b\" : i8
  %2 = input \"c\" : i32
  %3 = zext %0 : i16
  %4 = zext %1 : i16
  %5 = inst \"mac\" \"u\" (%3, %4, %2) : i32
  output \"y\" %5
}
";

/// A rebuilt counter tree over Booth rows whose bits logic folded to constants on the netlist
/// side only: the plan numbers the structural matrix, so the golden side builds and proves it
/// (`plan_replayed`, no `plan_refused`) and `synth.check` proves every output.
#[test]
fn a_rebuilt_tree_over_booth_rows_with_constant_bits_is_replayed() {
    let reg = registry();
    let mut c = design(&reg, MAC16_TIED, MAC16_TIED);
    let w = word(MAC16_TIED);
    let top = w
        .modules()
        .into_iter()
        .find(|m| w.module_name(*m) == "top")
        .unwrap();
    c.env.knobs.insert(
        "synth.word.legalize_booth.rows".into(),
        KnobValue::Bool(true),
    );
    c.env.knobs.insert(
        "synth.word.legalize_booth.mode".into(),
        KnobValue::Str("always".into()),
    );
    c.env
        .knobs
        .insert("datapath.tree".into(), KnobValue::Bool(true));
    let (cmds, _) = sc_io::sdc::read(MAC16_LATE_C.as_bytes(), "late.sdc").unwrap();
    let mut t = c.db.begin();
    t.set_extension(Arc::new(Tops::new(&[top.raw()]))).unwrap();
    t.add_constraints("late.sdc", "default", cmds).unwrap();
    let _ = t.commit("constraints");
    flow(&reg, &mut c);
    let plans =
        c.db.snapshot()
            .design
            .ext::<sc_synth::TreeRecord>(&sc_synth::TREE_ARRIVAL)
            .map_or(0, |r| r.plans().len());
    assert!(plans >= 1, "the late addend makes a plan");
    let _ = c.env.events.take_sorted();
    let out = check(&reg, &mut c).unwrap_or_else(|e| panic!("{e:?}"));
    assert_eq!(out["outputs_unproved"], 0, "{out}");
    assert_eq!(out["outputs_different"], 0, "{out}");
    let (diags, metrics) = c.env.events.take_sorted();
    let metric = |n: &str| metrics.iter().find(|m| m.name == n).map(|m| m.value);
    assert!(
        metric("synth.check.plan_replayed").unwrap() >= 1.0,
        "{diags:?}"
    );
    assert_eq!(metric("synth.check.plan_refused"), Some(0.0), "{diags:?}");
    assert_eq!(metric("synth.check.plan_unproved"), Some(0.0), "{diags:?}");
}

/// Two reads of one memory at one address with two anchors: the second `gvn` of the stage
/// `lower` (after `sroa`, when the frozen copy exists) merges them, and the merge is a record
/// (`Alias`) that the golden side needs for the free value of the read past the last row.
const TWO_READS: &str = "sc.word 1
module \"top\" {
  %0 = input \"clk\" : i1
  %1 = input \"we\" : i1
  %2 = input \"a\" : i2
  %3 = input \"d\" : i2
  %4 = memory \"m[0:2][1:0]\" : !array<3 x i2>
  %5 = const 0x3 : i2
  write_port %4, %0, %2, %1, %3, %5 prio 0
  %6 = input \"ra\" : i2
  %7 = read_port %4, %6 : i2 anchor 0
  %8 = read_port %4, %6 : i2 anchor 1
  output \"o0\" %7
  output \"o1\" %8
}
";

#[test]
fn two_anchored_reads_that_the_second_gvn_merges_are_an_alias_record_and_proved() {
    let reg = registry();
    let mut c = design(&reg, TWO_READS, TWO_READS);
    flow(&reg, &mut c);
    check(&reg, &mut c).unwrap_or_else(|e| panic!("{e:?}"));
    let rows = records(&c);
    assert!(
        rows.iter().any(|r| r.anchor == Anchor::source(1)
            && matches!(r.value, UndefValue::Alias(a) if a == Anchor::source(0))),
        "{rows:?}"
    );
    // Without the alias the golden side has a free value with no record.
    let rest: Vec<UndefRecord> = rows
        .into_iter()
        .filter(|r| !matches!(r.value, UndefValue::Alias(_)))
        .collect();
    set_records(&mut c, &rest);
    let e = check(&reg, &mut c).unwrap_err();
    assert_eq!(e.code().as_str(), "SYN1715", "{e:?}");
    assert!(e.message.contains("anchor 1 pad 0"), "{}", e.message);
}
