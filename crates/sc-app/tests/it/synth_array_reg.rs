//! A register of array type that the frontend makes from `SystemVerilog`, through the stage
//! `lower`: `sroa` splits it into one register per row, the pass `ff_extract` takes the hold of
//! each row as its enable, and the Bit IR has one flop per bit with the write enable of its row
//! (needs `SC_SKY130_HD`). The frontend part starts from the exchange that the worker recorded
//! for the `SystemVerilog` case, so the lowering of the frontend runs.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    reason = "test code: the fixtures are valid"
)]

use craft_bit::{BIT, BitIr, NodeKind};
use craft_db::Design;
use craft_frontend::exchange::read;
use craft_frontend::lower::{LowerOptions, anchor_undefs, lower};
use craft_word::WordIr;
use serde_json::json;

/// The Word IR that `elaborate` makes of the recorded case: the lowering of the frontend, the
/// anchors, and the first run of `ff_extract`.
fn elaborated(case: &str) -> WordIr {
    let path = format!(
        "{}/../craft-frontend/tests/exchange/{case}.json",
        crate::manifest_dir()
    );
    let ex = read(&std::fs::read(&path).unwrap()).unwrap();
    let mut ir = lower(&ex, &LowerOptions::defaults(), None).unwrap().ir;
    anchor_undefs(&mut ir);
    sc_synth::ff_extract(&ir).unwrap().0
}

/// The stage `lower` on the case: the design after it.
fn lowered(case: &str) -> Design {
    let reg = crate::synth_check::registry();
    let mut c = crate::synth_expand_array_get::ctx(&reg, elaborated(case));
    crate::synth_check::stage(&reg, &mut c, "lower", json!({})).unwrap();
    c.db.snapshot().design
}

/// The flops of the top: the number, the number of different enables, whether every flop has an
/// enable, and how many have an asynchronous reset.
fn flops(d: &Design) -> (usize, usize, bool, usize) {
    let bit = d.ext::<BitIr>(&BIT).unwrap();
    let top = bit.modules()[0];
    let mut enables = Vec::new();
    let (mut n, mut all, mut asyncs) = (0, true, 0);
    for node in bit.nodes_of(top) {
        if bit.node_kind(node) != NodeKind::Dff {
            continue;
        }
        let info = bit.seq_info(bit.seq_of(node).unwrap());
        n += 1;
        all &= info.en.is_some();
        asyncs += usize::from(info.async_ctrl.is_some());
        enables.extend(info.en);
    }
    enables.sort();
    enables.dedup();
    (n, enables.len(), all, asyncs)
}

/// A register file of four rows of eight bits: every flop carries the write enable of its row
/// (`we` and the row address), the eight bits of a row share it, and no hold stays in the data.
#[test]
fn the_rows_of_a_register_file_carry_their_write_enable() {
    let d = lowered("array_reg_file");
    assert_eq!(flops(&d), (32, 4, true, 0));
}

/// With an asynchronous reset the rows carry the enable and the reset.
#[test]
fn the_rows_of_a_register_file_with_an_async_reset_carry_enable_and_reset() {
    let d = lowered("array_reg_async");
    assert_eq!(flops(&d), (32, 4, true, 32));
}

/// A `case` with two write arms and a default that holds: no row keeps a hold multiplexer in
/// its data, and every row carries the enable of its own write (the hit of the `case` and no path
/// that writes another row), so the four rows are four different enables. The rows read the paths
/// of the `case` through one wide `onehot_mux`, and `ff_extract` takes the hold of the row inside
/// each entry (`mux(addr == k, data, q_k)`), not only the hold that the register itself makes.
#[test]
fn the_rows_written_by_a_case_carry_the_enable_of_their_write() {
    let d = lowered("array_reg_case");
    assert_eq!(flops(&d), (32, 4, true, 0));
}

/// The second `ff_extract` of the stage takes the registers that `sroa` made and leaves the
/// registers of the Word IR of the design alone (`elaborate` has seen them): a flat register
/// that holds through a multiplexer keeps its hold in the data, and every row of the array gets
/// the enable of its write.
#[test]
fn the_stage_lower_takes_the_controls_of_the_rows_only() {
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
  %8 = reg \"f[1:0]\" %0, %9 : i2
  %9 = mux %1, %3, %8 : i2
  output \"o\" %7
  output \"f\" %8
}
";
    let word = sc_synth::host::WordText::read(text, "case").unwrap().ir;
    let reg = crate::synth_check::registry();
    let mut c = crate::synth_expand_array_get::ctx(&reg, word);
    crate::synth_check::stage(&reg, &mut c, "lower", json!({})).unwrap();
    let d = c.db.snapshot().design;
    let bit = d.ext::<BitIr>(&BIT).unwrap();
    let top = bit.modules()[0];
    let mut with = 0;
    let mut without = 0;
    for n in bit.nodes_of(top) {
        if bit.node_kind(n) == NodeKind::Dff {
            if bit.seq_info(bit.seq_of(n).unwrap()).en.is_some() {
                with += 1;
            } else {
                without += 1;
            }
        }
    }
    // The eight bits of the four rows carry their enable; the two bits of `f` do not.
    assert_eq!((with, without), (8, 2));
}

const PACKED_FIFO: &str = "sc.word 1
module \"top\" {
  %0 = input \"clk\" : i1
  %1 = input \"rst_n\" : i1
  %2 = input \"push\" : i1
  %3 = input \"wa\" : i2
  %4 = input \"wd\" : i4
  %5 = input \"ra\" : i2
  %6 = not %1 : i1
  %7 = const 0x0 : i16
  %8 = reg \"mem_q[15:0]\" %0, %13 en %2 rst async %6, %7 : i16
  %9 = bitcast %8 : !array<4 x i4>
  %10 = array_get %9, %5 : i4 anchor 0
  %11 = array_inject %9, %3, %4 : !array<4 x i4>
  %12 = mux %2, %11, %9 : !array<4 x i4>
  %13 = bitcast %12 : i16
  output \"rd\" %10
}
";

/// A packed FIFO as `fifo_v3` makes it (`logic [DEPTH-1:0][W-1:0] mem_q`): one flat register with
/// an enable and an asynchronous reset, read as an array and written through `array_inject` under
/// the enable. The pass `retype_array_reg` gives it the array type before `sroa`, so each of the
/// four rows holds through its own write, and every flop has an enable that is its row's (four
/// different ones; the flat register had the one of the register).
#[test]
fn a_packed_fifo_gets_one_enable_for_each_row() {
    let word = sc_synth::host::WordText::read(PACKED_FIFO, "case")
        .unwrap()
        .ir;
    let reg = crate::synth_check::registry();
    let mut c = crate::synth_expand_array_get::ctx(&reg, word);
    crate::synth_check::stage(&reg, &mut c, "lower", json!({})).unwrap();
    let d = c.db.snapshot().design;
    assert_eq!(flops(&d), (16, 4, true, 16));
}

/// The packed FIFO of [`PACKED_FIFO`] through `synth.check`: the flops keep the names of the bits
/// of the flat register (`mem_q[0]` to `mem_q[15]`), so the netlist pairs with the frozen Word
/// IR flop by flop, and every output is proved equal.
#[test]
fn a_packed_fifo_passes_synth_check() {
    use craft_api::knob::{KnobValue, KnobValues};
    let reg = crate::synth_check::registry();
    let word = sc_synth::host::WordText::read(PACKED_FIFO, "case")
        .unwrap()
        .ir;
    let mut c = craft_kernel::Ctx::new(craft_db::Db::new());
    let mut knobs = KnobValues::new();
    for k in reg.knobs() {
        knobs.insert(k.name.clone(), k.default.clone());
    }
    knobs.insert("run.self_check".into(), KnobValue::Bool(true));
    c.env.knobs = knobs;
    let top = word.modules()[0];
    let mut t = c.db.begin();
    t.set_libs(crate::synth_check::sky130().clone()).unwrap();
    t.set_extension(std::sync::Arc::new(word.golden())).unwrap();
    t.set_extension(std::sync::Arc::new(word)).unwrap();
    t.set_extension(std::sync::Arc::new(sc_synth::Tops::new(&[top.raw()])))
        .unwrap();
    let _ = t.commit("setup");
    crate::synth_check::call(
        &reg,
        &mut c,
        "synthesize",
        json!({"from": "lower", "to": "map"}),
    )
    .unwrap();
    let out = crate::synth_check::call(&reg, &mut c, "synth.check", json!({})).unwrap();
    assert_eq!(out["registers"], 16, "{out}");
    crate::synth_check::proved(out);
}

/// The name of the flop that drives bit `bit` of the output `port` directly, in the Bit IR that
/// the stage `lower` makes of the recorded case.
fn flop_of_output(case: &str, port: &str, bit: u32) -> String {
    let d = lowered(case);
    let ir = d.ext::<BitIr>(&BIT).unwrap();
    let top = ir.modules()[0];
    for p in ir.ports_of(top) {
        let info = ir.port_info(p);
        if info.dir != craft_bit::BitPortDir::Out || ir.str(info.name) != port || info.bit != bit {
            continue;
        }
        let n = craft_bit::Lit::from_raw(info.driver).node();
        let s = ir
            .seq_of(n)
            .unwrap_or_else(|| panic!("{case}: {port}[{bit}] is not driven by a flop"));
        return ir.str(ir.seq_name(s)).to_owned();
    }
    panic!("{case}: no output {port}[{bit}]");
}

/// The flop of an element that the RTL reads by a constant index is named by that index, for
/// every direction and offset of the unpacked range (#1927): `first` reads the left bound and
/// `last` the right bound, and the name carries the index and the bit of the element.
#[test]
fn the_flop_of_an_unpacked_array_element_is_named_by_the_index_of_the_element() {
    for (case, first, last) in [
        ("array_names_desc", 3, 0),
        ("array_names_asc", 0, 3),
        ("array_names_offset", 6, 1),
    ] {
        for bit in 0..2 {
            assert_eq!(
                flop_of_output(case, "first", bit),
                format!("mem[{first}][{bit}]"),
                "{case}"
            );
            assert_eq!(
                flop_of_output(case, "last", bit),
                format!("mem[{last}][{bit}]"),
                "{case}"
            );
        }
    }
}

/// Two unpacked dimensions of mixed direction: both indexes are those of the declaration.
#[test]
fn the_flop_of_an_element_of_two_unpacked_dimensions_is_named_by_both_indexes() {
    for (port, name) in [
        ("e30", "mem[3][0]"),
        ("e01", "mem[0][1]"),
        ("e12", "mem[1][2]"),
    ] {
        for bit in 0..2 {
            assert_eq!(
                flop_of_output("array_names_2d", port, bit),
                format!("{name}[{bit}]"),
                "{port}"
            );
        }
    }
}

/// A packed array keeps the names of its bits: `mem[3]` is the top element, `mem[0]` the bottom.
#[test]
fn the_flop_of_a_packed_array_element_keeps_the_name_of_its_bits() {
    for bit in 0..2 {
        assert_eq!(
            flop_of_output("array_names_packed", "first", bit),
            format!("mem[3][{bit}]")
        );
        assert_eq!(
            flop_of_output("array_names_packed", "last", bit),
            format!("mem[0][{bit}]")
        );
    }
}

/// A packed table of 4 rows of 2 slots of 4 bits (`logic [3:0][1:0][3:0] mem_q`).
const PACKED_TABLE: &str = "sc.word 1
module \"top\" {
  %0 = input \"clk\" : i1
  %1 = input \"rst_n\" : i1
  %2 = input \"we\" : i1
  %3 = input \"wr\" : i2
  %4 = input \"ws\" : i1
  %5 = input \"d\" : i4
  %6 = input \"rr\" : i2
  %7 = input \"rs\" : i1
  %8 = not %1 : i1
  %9 = const 0x0 : i32
  %10 = reg \"mem_q[3:0][1:0][3:0]\" %0, %20 en %2 rst async %8, %9 : i32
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
  output \"o\" %14
}
";

/// The packed table through `lower` under `knob` (a switch) and a plan without the pass `skip`,
/// then the rest of the flow and `synth.check`: the golden side runs the passes the stage ran
/// and no others, so no record is left over (`SYN1717`) and no free value lacks one.
fn packed_table_checked(knob: Option<(&str, bool)>, skip: Option<&str>) {
    use craft_api::knob::{KnobValue, KnobValues};
    let word = sc_synth::host::WordText::read(PACKED_TABLE, "case")
        .unwrap()
        .ir;
    let reg = crate::synth_check::registry();
    let mut c = craft_kernel::Ctx::new(craft_db::Db::new());
    let mut knobs = KnobValues::new();
    for k in reg.knobs() {
        knobs.insert(k.name.clone(), k.default.clone());
    }
    knobs.insert("run.self_check".into(), KnobValue::Bool(true));
    if let Some((name, on)) = knob {
        knobs.insert(name.into(), KnobValue::Bool(on));
    }
    c.env.knobs = knobs;
    let top = word.modules()[0];
    let mut t = c.db.begin();
    t.set_libs(crate::synth_check::sky130().clone()).unwrap();
    t.set_extension(std::sync::Arc::new(word.golden())).unwrap();
    t.set_extension(std::sync::Arc::new(word)).unwrap();
    t.set_extension(std::sync::Arc::new(sc_synth::Tops::new(&[top.raw()])))
        .unwrap();
    let _ = t.commit("setup");
    if let Some(skip) = skip {
        let mut plan = sc_cmd_synth::PIPELINES
            .iter()
            .find(|p| p.command == "synthesize" && p.stage == "lower")
            .unwrap()
            .default_plan();
        plan.passes.retain(|p| p.name != skip);
        c.env.pipeline = Some(std::sync::Arc::new(plan));
        crate::synth_check::stage(&reg, &mut c, "lower", json!({})).unwrap();
        c.env.pipeline = None;
        crate::synth_check::call(
            &reg,
            &mut c,
            "synthesize",
            json!({"from": "dce", "to": "map"}),
        )
        .unwrap();
    } else {
        crate::synth_check::call(
            &reg,
            &mut c,
            "synthesize",
            json!({"from": "lower", "to": "map"}),
        )
        .unwrap();
    }
    let out = crate::synth_check::call(&reg, &mut c, "synth.check", json!({})).unwrap();
    crate::synth_check::proved(out);
}

#[test]
fn a_packed_table_passes_synth_check_in_every_form_of_the_stage() {
    packed_table_checked(None, None);
    packed_table_checked(Some(("synth.word.retype_array_reg", false)), None);
    packed_table_checked(None, Some("flatten_array_reg"));
}
