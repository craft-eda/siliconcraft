//! The stage `lower` runs the pass `expand_array_get` first and writes its records (needs
//! `SC_SKY130_HD`): a read that refines free values leaves rows in `undef_records`, a design
//! whose reads leave none (or that has no read) leaves no extension.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    reason = "test code: the fixtures build valid designs"
)]

use std::sync::Arc;

use sc_api::knob::KnobValues;
use sc_app::Registry;
use sc_bit::{BIT, BitIr, NodeKind};
use sc_cmd_base::BuildId;
use sc_db::Db;
use sc_kernel::Ctx;
use sc_synth::Tops;
use sc_word::{Anchor, OpKind, OpSpec, UNDEF_RECORDS, UndefRecords, UndefValue, ValueId, WordIr};
use serde_json::json;

fn registry() -> Arc<Registry> {
    let build = BuildId::from_parts("0.0.0", Some("0123456789abcdef"), false);
    Arc::new(Registry::standard(&build).unwrap())
}

/// A top that reads an array of `n` entries of `w` bits with an index of `iw` bits, anchor 3.
fn reader(n: u32, w: u32, iw: u32) -> WordIr {
    let mut ir = WordIr::new();
    let m = ir.add_module("top").unwrap();
    let input = |ir: &mut WordIr, name: &str, width: u32| {
        let op = ir
            .add_op(m, OpSpec::Input { name, width }, None, None)
            .unwrap();
        ValueId::new(ir.op_results(op).start)
    };
    let entries: Vec<ValueId> = (0..n)
        .map(|k| input(&mut ir, &format!("e{k}"), w))
        .collect();
    let idx = input(&mut ir, "i", iw);
    let arr = ir
        .add_op(m, OpSpec::ArrayCreate { args: &entries }, None, None)
        .unwrap();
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
    ir.set_op_anchor(get, Some(Anchor::source(3))).unwrap();
    let value = ValueId::new(ir.op_results(get).start);
    ir.add_op(m, OpSpec::Output { name: "o", value }, None, None)
        .unwrap();
    ir
}

pub(crate) fn ctx(reg: &Registry, word: WordIr) -> Ctx {
    let mut c = Ctx::new(Db::new());
    let mut knobs = KnobValues::new();
    for k in reg.knobs() {
        knobs.insert(k.name.clone(), k.default.clone());
    }
    knobs.insert("run.self_check".into(), sc_api::knob::KnobValue::Bool(true));
    c.env.knobs = knobs;
    let top = word.modules()[0];
    let mut t = c.db.begin();
    t.set_libs(crate::synth_lower::sky130().clone()).unwrap();
    t.set_extension(Arc::new(word.golden())).unwrap();
    t.set_extension(Arc::new(word)).unwrap();
    t.set_extension(Arc::new(Tops::new(&[top.raw()]))).unwrap();
    let _ = t.commit("setup");
    c
}

#[test]
fn the_records_of_a_decoded_read_are_stored_with_the_bit_ir() {
    let reg = registry();
    let mut c = ctx(&reg, reader(5, 4, 3));
    crate::synth_check::stage(&reg, &mut c, "lower", json!({})).unwrap();
    let d = c.db.snapshot().design;
    let rows = d
        .ext::<UndefRecords>(&UNDEF_RECORDS)
        .expect("the extension of the records")
        .rows();
    let lines: Vec<String> = rows.iter().map(ToString::to_string).collect();
    assert_eq!(
        lines,
        [
            "// undef: top anchor 3 pad 0 = const 0x0 : i4",
            "// undef: top anchor 3 pad 1 = const 0x0 : i4",
        ]
    );
    assert!(rows.iter().all(|r| matches!(r.value, UndefValue::Const(_))));
    assert!(rows.iter().all(|r| r.run == 0));
    // The Word IR of the design keeps its array read: the expansion works on a copy.
    let word = d.ext::<WordIr>(&sc_word::WORD).unwrap();
    assert!(
        word.ops_of(word.modules()[0])
            .iter()
            .any(|o| word.op_kind(*o) == OpKind::ArrayGet)
    );
}

#[test]
fn a_read_that_refines_nothing_leaves_no_extension() {
    let reg = registry();
    let mut c = ctx(&reg, reader(4, 2, 2));
    crate::synth_check::stage(&reg, &mut c, "lower", json!({})).unwrap();
    let d = c.db.snapshot().design;
    assert!(d.ext::<UndefRecords>(&UNDEF_RECORDS).is_none());
}

#[test]
fn a_lowering_again_replaces_the_records_instead_of_adding_to_them() {
    let reg = registry();
    let mut c = ctx(&reg, reader(5, 4, 3));
    crate::synth_check::stage(&reg, &mut c, "lower", json!({})).unwrap();
    crate::synth_check::stage(&reg, &mut c, "lower", json!({})).unwrap();
    let d = c.db.snapshot().design;
    let r = d.ext::<UndefRecords>(&UNDEF_RECORDS).unwrap();
    assert_eq!(r.len(), 2);
}

/// A memory of four rows of two bits: one write port, one read port, as `memory_map` makes it.
fn array_register() -> WordIr {
    let text = "sc.word 1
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
    sc_synth::host::WordText::read(text, "case").unwrap().ir
}

#[test]
fn the_stage_lower_splits_an_array_register_before_it_expands_the_read() {
    let reg = registry();
    let mut c = ctx(&reg, array_register());
    let out = crate::synth_check::stage(&reg, &mut c, "lower", json!({})).unwrap();
    // Four registers of two bits, no record: the split and the expansion refine nothing here.
    assert_eq!(out["flops"], 8);
    let d = c.db.snapshot().design;
    assert!(d.ext::<UndefRecords>(&UNDEF_RECORDS).is_none());
    // The Word IR of the design keeps the register of array type: the passes work on a copy.
    let word = d.ext::<WordIr>(&sc_word::WORD).unwrap();
    assert!(word.ops_of(word.modules()[0]).iter().any(|o| {
        word.op_kind(*o) == OpKind::Reg
            && word
                .value_ty(ValueId::new(word.op_results(*o).start))
                .is_array()
    }));
}

/// After the split each row is a register of its own that holds unless its row is written: the
/// stage takes the enable of each row (`ff_extract` after `sroa`), so every flop of the Bit IR
/// carries an enable and the two bits of a row share it. With the pass left out of the
/// pipeline the enables stay in the data (the hold multiplexers of the rows).
#[test]
fn the_stage_lower_gives_each_row_after_the_split_the_enable_of_its_write() {
    let reg = registry();
    let mut c = ctx(&reg, array_register());
    crate::synth_check::stage(&reg, &mut c, "lower", json!({})).unwrap();
    let d = c.db.snapshot().design;
    let bit = d.ext::<BitIr>(&BIT).unwrap();
    let top = bit.modules()[0];
    let mut enables = Vec::new();
    for n in bit.nodes_of(top) {
        if bit.node_kind(n) != NodeKind::Dff {
            continue;
        }
        let info = bit.seq_info(bit.seq_of(n).unwrap());
        enables.push(info.en.expect("every row register has an enable"));
    }
    assert_eq!(enables.len(), 8);
    enables.sort();
    enables.dedup();
    assert_eq!(enables.len(), 4, "one enable for each row: {enables:?}");
}

#[test]
fn the_stage_lower_maps_a_memory_to_registers_before_it_splits_them() {
    let text = "sc.word 1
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
    let ir = sc_synth::host::WordText::read(text, "case").unwrap().ir;
    let reg = registry();
    let mut c = ctx(&reg, ir);
    let out = crate::synth_check::stage(&reg, &mut c, "lower", json!({})).unwrap();
    // Four registers of two bits, no record.
    assert_eq!(out["flops"], 8);
    let d = c.db.snapshot().design;
    assert!(d.ext::<UndefRecords>(&UNDEF_RECORDS).is_none());
    // The Word IR of the design keeps the memory: the passes work on a copy.
    let word = d.ext::<WordIr>(&sc_word::WORD).unwrap();
    assert!(
        word.ops_of(word.modules()[0])
            .iter()
            .any(|o| word.op_kind(*o) == OpKind::Memory)
    );
}

/// Runs the stage `lower` on `text` with a live step whose phases are the ones that the meta of
/// `synthesize` lists and the self-check on: in a debug build `Live::phase` panics (KRN0004) on
/// a phase that the meta does not list, which is the check of this test. Gives the phases opened.
fn lower_phases(text: &str) -> Vec<String> {
    let ir = sc_synth::host::WordText::read(text, "case").unwrap().ir;
    let reg = registry();
    let mut c = ctx(&reg, ir);
    let log = Arc::new(crate::common::StreamLog::default());
    c.env.live = crate::common::live_to(&reg, "lower", "synthesize", &log);
    crate::synth_check::stage(&reg, &mut c, "lower", json!({})).unwrap();
    log.events()
        .into_iter()
        .filter_map(|e| match e {
            sc_app::stream::StreamEvent::Open {
                span: sc_app::stream::SpanKind::Phase { name, .. },
                ..
            } => Some(name),
            _ => None,
        })
        .collect()
}

/// The row check of `sroa` opens `structure`, `specs`, `build_web`, `sweep` and `units`, and the
/// pass opens `scan`, `plan` and `apply`: all of them are listed by the command.
#[test]
fn the_phases_of_sroa_and_its_row_check_are_listed_by_the_command() {
    let text = "sc.word 1
module \"top\" {
  %0 = input \"clk\" : i1
  %1 = input \"we\" : i1
  %2 = input \"a\" : i2
  %3 = input \"d\" : i2
  %4 = reg \"m[0:3][1:0]\" %0, %6 : !array<4 x i2>
  %5 = input \"ra\" : i2
  %6 = array_inject %4, %2, %3 : !array<4 x i2>
  %7 = array_get %4, %5 : i2 anchor 0
  output \"o\" %7
}
";
    let phases = lower_phases(text);
    for p in ["scan", "plan", "apply", "structure", "specs"] {
        assert!(phases.iter().any(|x| x.ends_with(p)), "{p} in {phases:?}");
    }
}

/// The row check of `memory_map` is the same check: its phases are listed by the command too.
#[test]
fn the_phases_of_the_row_check_of_memory_map_are_listed_by_the_command() {
    let text = "sc.word 1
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
    let phases = lower_phases(text);
    assert!(
        phases.iter().any(|x| x.ends_with("structure")),
        "{phases:?}"
    );
}
