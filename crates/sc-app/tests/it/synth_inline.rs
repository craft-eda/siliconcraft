//! `synth.inline`: the switch `hier.mode`, the copy and the refusals, on hand-built Bit IR.
#![allow(clippy::unwrap_used, reason = "test code")]

use std::sync::Arc;

use sc_api::diag::Diagnostic;
use sc_api::knob::{KnobValue, KnobValues};
use sc_app::{BuildId, Registry};
use sc_bit::{BIT, BitIr, DffSpec, Lit};
use sc_core::id::LibCellId;
use sc_db::Db;
use sc_kernel::Ctx;
use sc_synth::{TOPS, Tops};
use sc_word::WordIr;
use serde_json::{Value, json};

fn registry() -> Arc<Registry> {
    let build = BuildId::from_parts("0.0.0", Some("0123456789abcdef"), false);
    Arc::new(Registry::standard(&build).unwrap())
}

/// `leaf(clk, a)`: a flop `q` on `a`; `top(clk, a)`: two of them in series, `u1` and `u2`.
fn two_level(tri: bool) -> BitIr {
    let mut ir = BitIr::new();
    let leaf = ir.add_module("leaf");
    let clk = ir.add_input(leaf, "clk", 0).unwrap();
    let a = ir.add_input(leaf, "a", 0).unwrap();
    let spec = DffSpec {
        clk,
        d: a,
        en: None,
        async_ctrl: None,
        sync_ctrl: None,
    };
    let (_, q) = ir.dff(leaf, spec, "q", None).unwrap();
    ir.add_output(leaf, "y", 0, q).unwrap();
    let top = ir.add_module("top");
    let clk = ir.add_input(top, "clk", 0).unwrap();
    let a = ir.add_input(top, "a", 0).unwrap();
    let (_, o1) = ir.inst(top, leaf, "u1", &[clk, a]).unwrap();
    let (_, o2) = ir.inst(top, leaf, "u2", &[clk, o1[0]]).unwrap();
    ir.add_output(top, "y", 0, o2[0]).unwrap();
    if tri {
        // A module with an instance cannot get a tri-state port: use a second top.
        let t = ir.add_module("tri");
        let d = ir.add_input(t, "d", 0).unwrap();
        ir.add_tri_output(t, "t", 0, Lit::TRUE, d, LibCellId::new(0))
            .unwrap();
    }
    ir
}

/// A design with the Bit IR, a Word IR of the same module names and the tops `tops`.
fn ctx(bit: Option<BitIr>, tops: &[&str], flat: bool, windows: bool) -> Ctx {
    let reg = registry();
    let mut c = Ctx::new(Db::new());
    let mut knobs = KnobValues::new();
    for k in reg.knobs() {
        knobs.insert(k.name.clone(), k.default.clone());
    }
    // These tests build the Bit IR by hand: the register correspondence needs the frozen Word IR
    // that `synth.elaborate` makes (`SYN1116`), and has its own tests.
    knobs.insert("synth.seq_sweep".into(), KnobValue::Bool(false));
    let mode = if flat { "flat" } else { "shared" };
    knobs.insert("hier.mode".into(), KnobValue::Str(mode.into()));
    knobs.insert("logic_opt.windows".into(), KnobValue::Bool(windows));
    c.env.knobs = knobs;
    let mut word = WordIr::new();
    let mut ids = Vec::new();
    for name in ["leaf", "top", "tri"] {
        let id = word.add_module(name).unwrap();
        if tops.contains(&name) {
            ids.push(id.raw());
        }
    }
    let mut t = c.db.begin();
    // The region 0 of the hand-built tags.
    t.add_dp_region("dp");
    t.set_extension(Arc::new(word)).unwrap();
    t.set_extension(Arc::new(Tops::new(&ids))).unwrap();
    if let Some(b) = bit {
        t.set_extension(Arc::new(b)).unwrap();
    }
    let _ = t.commit("setup");
    c
}

fn inline(c: &mut Ctx) -> Result<Value, Diagnostic> {
    registry()
        .command("synth.inline")
        .unwrap()
        .run_json(c, json!({}))
}

fn bit_of(c: &Ctx) -> BitIr {
    c.db.snapshot().design.ext::<BitIr>(&BIT).unwrap().clone()
}

#[test]
fn shared_with_no_boundary_copies_like_flat() {
    let mut c = ctx(Some(two_level(false)), &["top"], false, false);
    let out = inline(&mut c).unwrap();
    assert_eq!(out["inlined"], true);
    assert_eq!(out["occurrences"], 3);
    assert_eq!(out["modules_before"], 2);
    assert_eq!(out["modules_after"], 1);
    let bit = bit_of(&c);
    let m = bit.modules()[0];
    assert_eq!(bit.module_name(m), "top");
    assert!(bit.insts_of(m).is_empty());
}

#[test]
fn shared_with_a_boundary_leaf_copies_nothing_and_says_so() {
    let mut c = ctx(Some(two_level(false)), &["top"], false, false);
    // `leaf` (Word IR id 0) is the boundary: the instances of it stay.
    let mut t = c.db.begin();
    t.set_extension(Arc::new(Tops::new(&[1]).with_applied(&[0])))
        .unwrap();
    let _ = t.commit("boundary");
    let before = bit_of(&c);
    let out = inline(&mut c).unwrap();
    assert_eq!(out["inlined"], false);
    assert_eq!(out["occurrences"], 0);
    assert_eq!(out["modules_before"], 2);
    assert_eq!(out["modules_after"], 2);
    // The Bit IR is as it was; only the record of the copy is new.
    assert!(bit_of(&c).content_eq(&before));
    let snap = c.db.snapshot();
    assert_eq!(
        snap.design.ext::<Tops>(&TOPS).unwrap().copied(),
        Some(sc_synth::CopyMode::Shared)
    );
}

#[test]
fn flat_makes_one_module_with_the_paths_in_the_names() {
    let mut c = ctx(Some(two_level(false)), &["top"], true, true);
    let out = inline(&mut c).unwrap();
    assert_eq!(out["inlined"], true);
    assert_eq!(out["occurrences"], 3);
    assert_eq!(out["modules_before"], 2);
    assert_eq!(out["modules_after"], 1);
    let bit = bit_of(&c);
    let m = bit.modules()[0];
    assert_eq!(bit.module_name(m), "top");
    assert_eq!(bit.insts_of(m).len(), 0);
    let mut names: Vec<String> = bit
        .nodes_of(m)
        .into_iter()
        .filter_map(|n| bit.seq_of(n))
        .map(|s| bit.str(bit.seq_name(s)).to_owned())
        .collect();
    names.sort();
    assert_eq!(names, ["u1/q", "u2/q"]);
}

#[test]
fn flat_inlines_with_the_windows_knob_off() {
    // The window planner follows the mode: `logic_opt.windows` is not needed for `flat`.
    let mut c = ctx(Some(two_level(false)), &["top"], true, false);
    let out = inline(&mut c).unwrap();
    assert_eq!(out["inlined"], true);
    assert_eq!(bit_of(&c).modules().len(), 1);
}

#[test]
fn no_bit_ir_is_refused() {
    let mut c = ctx(None, &["top"], true, true);
    assert_eq!(inline(&mut c).unwrap_err().code().as_str(), "SYN1001");
}

#[test]
fn zero_or_several_tops_are_refused() {
    for tops in [&[][..], &["top", "leaf"][..]] {
        let mut c = ctx(Some(two_level(false)), tops, true, true);
        let epoch = c.db.snapshot().epoch;
        let e = inline(&mut c).unwrap_err();
        assert_eq!(e.code().as_str(), "SYN1002");
        assert!(
            e.message.contains(&format!("{} top modules", tops.len())),
            "{}",
            e.message
        );
        assert_eq!(c.db.snapshot().epoch, epoch);
    }
}

#[test]
fn a_kept_module_below_the_top_is_refused() {
    let mut c = ctx(Some(two_level(false)), &["top"], true, true);
    // `synth.lower` records the applied boundaries; the Word IR ids follow the names.
    let mut t = c.db.begin();
    let tops = Tops::new(&[1]).with_applied(&[0]);
    t.set_extension(Arc::new(tops)).unwrap();
    let _ = t.commit("keep");
    let epoch = c.db.snapshot().epoch;
    let e = inline(&mut c).unwrap_err();
    assert_eq!(e.code().as_str(), "SYN1003");
    assert!(e.message.contains("module leaf"), "{}", e.message);
    assert_eq!(c.db.snapshot().epoch, epoch);
    let snap = c.db.snapshot();
    assert_eq!(snap.design.ext::<Tops>(&TOPS).unwrap().applied(), [0]);
}

const FLOW: [&str; 5] = [
    "synth.lower",
    "synth.remove_unread",
    "synth.inline",
    "synth.logic_opt",
    "synth.map",
];

fn flat_knobs() -> [(&'static str, KnobValue); 2] {
    [
        ("hier.mode", KnobValue::Str("flat".into())),
        ("logic_opt.windows", KnobValue::Bool(true)),
    ]
}

/// The registers and modules of the netlist after the flow, and what `synth.check` says.
fn flow_check(top: &str, set: &[(&str, KnobValue)]) -> (u32, Result<Value, Diagnostic>, Ctx) {
    let reg = registry();
    let rig = crate::synth_check::rig();
    let mut c = crate::synth_check::flow_with(&reg, &rig, top, &FLOW, set, None);
    let modules = c.db.snapshot().design.modules.len();
    let checked = reg
        .command("synth.check")
        .unwrap()
        .run_json(&mut c, json!({}));
    (modules, crate::synth_check::proved_result(checked), c)
}

#[test]
fn the_flat_flow_maps_one_module_and_the_check_compares_with_the_inlined_golden() {
    let (keep_modules, keep, _) = flow_check(
        "hier_uniquify",
        &[
            ("hier.mode", KnobValue::Str("shared".into())),
            ("hier.share_min_gates", KnobValue::Int(0)),
        ],
    );
    let keep = keep.unwrap();
    assert!(keep_modules > 1, "{keep_modules}");
    let (flat_modules, flat, _) = flow_check("hier_uniquify", &flat_knobs());
    let flat = flat.unwrap();
    assert_eq!(flat_modules, 1);
    assert_eq!(flat["modules"], 1);
    // The registers pair by flat name (this design has none; the outputs are compared).
    assert_eq!(flat["registers"], keep["registers"]);
    assert!(flat["outputs"].as_u64().unwrap() > 0);
}

#[test]
fn the_flat_check_does_not_accept_the_copy_of_a_shared_inline() {
    // A netlist that kept its modules (`hier.mode = shared` with a boundary), checked with
    // `hier.mode = flat`: the check really reads the knob, it does not pass by accident.
    let (_, _, mut c) = flow_check(
        "hier_uniquify",
        &[
            ("hier.mode", KnobValue::Str("shared".into())),
            ("hier.share_min_gates", KnobValue::Int(0)),
        ],
    );
    c.env
        .knobs
        .insert("hier.mode".into(), KnobValue::Str("flat".into()));
    let reg = registry();
    let e = reg
        .command("synth.check")
        .unwrap()
        .run_json(&mut c, json!({}));
    let e = e.unwrap_err();
    // The record of `synth.inline` says `shared`, so the flat check refuses before it counts
    // the modules of the netlist.
    assert_eq!(e.code().as_str(), "SYN1118", "{}", e.message);
}

/// The knobs of a run with a reset and a clock, so that `synth.hold_constants` (on by default)
/// has its facts.
fn reset_knobs() -> [(&'static str, KnobValue); 2] {
    [
        (
            "equiv.resets",
            KnobValue::Map([("rst_n".to_owned(), "low".to_owned())].into()),
        ),
        (
            "equiv.clock",
            KnobValue::List(vec!["clk".to_owned(), "posedge".to_owned()]),
        ),
    ]
}

#[test]
fn a_flat_flow_with_registers_pairs_them_by_flat_name() {
    // `ff_reset_if_param` has two instances of one leaf with asynchronous resets to non-zero
    // values, and `synth.hold_constants` runs with its default (on).
    let top = "ff_reset_if_param";
    let mut keep_set = reset_knobs().to_vec();
    let mut flat_set = reset_knobs().to_vec();
    flat_set.extend(flat_knobs());
    let (_, keep, _) = flow_check(top, &keep_set);
    let keep = keep.unwrap();
    keep_set.clear();
    let (flat_modules, flat, _) = flow_check(top, &flat_set);
    let flat = flat.unwrap();
    assert_eq!(flat_modules, 1);
    assert_eq!(flat["modules"], 1);
    assert!(flat["registers"].as_u64().unwrap() > 0, "{flat}");
    assert_eq!(flat["registers"], keep["registers"]);
}

#[test]
fn a_flat_flow_with_the_register_correspondence_on_passes_the_check() {
    // The two instances of the leaf specialise differently: in one, `c_q` is merged into `b_q`
    // where the reset value of `b_q` is 0. The check proves the relations that the pass applied
    // (and does not search for its own), so the representatives are the pass's.
    let mut set = reset_knobs().to_vec();
    set.extend(flat_knobs());
    set.push(("synth.seq_sweep", KnobValue::Bool(true)));
    let (flat_modules, flat, _) = flow_check("ff_reset_if_param", &set);
    assert_eq!(flat_modules, 1);
    let flat = flat.unwrap_or_else(|e| panic!("{}: {}", e.code().as_str(), e.message));
    assert_eq!(flat["modules"], 1);
}

/// `two_level` with the data gate of the leaf (`a & !clk`) in the region 0.
fn tagged_two_level() -> BitIr {
    let mut ir = BitIr::new();
    let leaf = ir.add_module("leaf");
    let clk = ir.add_input(leaf, "clk", 0).unwrap();
    let a = ir.add_input(leaf, "a", 0).unwrap();
    let d = ir
        .and(leaf, a, clk.not(), Some(sc_core::id::DpRegionId::new(0)))
        .unwrap();
    let spec = DffSpec {
        clk,
        d,
        en: None,
        async_ctrl: None,
        sync_ctrl: None,
    };
    let (_, q) = ir.dff(leaf, spec, "q", None).unwrap();
    ir.add_output(leaf, "y", 0, q).unwrap();
    let top = ir.add_module("top");
    let clk = ir.add_input(top, "clk", 0).unwrap();
    let a = ir.add_input(top, "a", 0).unwrap();
    let (_, o1) = ir.inst(top, leaf, "u1", &[clk, a]).unwrap();
    let (_, o2) = ir.inst(top, leaf, "u2", &[clk, o1[0]]).unwrap();
    ir.add_output(top, "y", 0, o2[0]).unwrap();
    ir
}

#[test]
fn flat_carries_the_origin_and_one_region_for_each_occurrence_and_tag() {
    let mut c = ctx(Some(tagged_two_level()), &["top"], true, true);
    let out = inline(&mut c).unwrap();
    assert_eq!(out["regions"], 2);
    let snap = c.db.snapshot();
    let design = &snap.design;
    let bit = design.ext::<BitIr>(&BIT).unwrap();
    let m = bit.modules()[0];
    assert_eq!(bit.module_scopes(m), 3);
    let mut seen = Vec::new();
    for n in bit.nodes_of(m) {
        if let Some(r) = bit.node_dp_region(n) {
            let name = c.db.name(*design.dp_regions.name.get(r.raw())).to_owned();
            // The region of an occurrence is named by its path; the origin is that occurrence.
            assert_eq!(name, format!("u{}/dp", bit.node_origin(n)), "{n}");
            seen.push(name);
        }
        if let Some(s) = bit.seq_of(n) {
            let flat = bit.str(bit.seq_name(s));
            assert_eq!(flat, format!("u{}/q", bit.node_origin(n)));
        }
    }
    seen.sort();
    assert_eq!(seen, ["u1/dp", "u2/dp"]);
}

#[test]
#[allow(
    clippy::many_single_char_names,
    reason = "literals read best as a, c, d, o, q, r, x"
)]
fn an_error_after_the_regions_were_made_leaves_the_design_as_it_was() {
    // The leaf has a tagged gate and a flop `q`; the top has the instance `u` and a flop `u/q`:
    // the name collision is found after the step made its regions.
    let mut ir = BitIr::new();
    let leaf = ir.add_module("leaf");
    let clk = ir.add_input(leaf, "clk", 0).unwrap();
    let a = ir.add_input(leaf, "a", 0).unwrap();
    let d = ir
        .and(leaf, a, clk.not(), Some(sc_core::id::DpRegionId::new(0)))
        .unwrap();
    let spec = |clk, d| DffSpec {
        clk,
        d,
        en: None,
        async_ctrl: None,
        sync_ctrl: None,
    };
    let (_, q) = ir.dff(leaf, spec(clk, d), "q", None).unwrap();
    ir.add_output(leaf, "y", 0, q).unwrap();
    let top = ir.add_module("top");
    let c = ir.add_input(top, "clk", 0).unwrap();
    let x = ir.add_input(top, "a", 0).unwrap();
    let (_, o) = ir.inst(top, leaf, "u", &[c, x]).unwrap();
    let (_, r) = ir.dff(top, spec(c, o[0]), "u/q", None).unwrap();
    ir.add_output(top, "y", 0, r).unwrap();
    let mut cx = ctx(Some(ir), &["top"], true, true);
    let before = cx.db.snapshot();
    let regions = before.design.dp_regions.len();
    let e = inline(&mut cx).unwrap_err();
    assert_eq!(e.code().as_str(), "SYN1007");
    let after = cx.db.snapshot();
    assert_eq!(after.epoch, before.epoch);
    assert_eq!(after.design.dp_regions.len(), regions);
    assert_eq!(bit_of(&cx).modules().len(), 2);
}

#[test]
fn a_tri_state_port_is_refused_with_its_own_code() {
    let mut c = ctx(Some(two_level(true)), &["tri"], true, true);
    let epoch = c.db.snapshot().epoch;
    let e = inline(&mut c).unwrap_err();
    assert_eq!(e.code().as_str(), "SYN1004");
    assert!(e.message.contains("tri-state port t[0]"), "{}", e.message);
    assert_eq!(c.db.snapshot().epoch, epoch);
}

/// `leaf(clk, a)` with one flop `q` driving `y`; `top` has `u1` and `u2` of it and reads only
/// `u1.y`: the flop is read in one instance and not in the other.
fn one_instance_unread() -> BitIr {
    let mut ir = BitIr::new();
    let leaf = ir.add_module("leaf");
    let clk = ir.add_input(leaf, "clk", 0).unwrap();
    let a = ir.add_input(leaf, "a", 0).unwrap();
    let spec = DffSpec {
        clk,
        d: a,
        en: None,
        async_ctrl: None,
        sync_ctrl: None,
    };
    let (_, q) = ir.dff(leaf, spec, "q", None).unwrap();
    ir.add_output(leaf, "y", 0, q).unwrap();
    let top = ir.add_module("top");
    let clk = ir.add_input(top, "clk", 0).unwrap();
    let a = ir.add_input(top, "a", 0).unwrap();
    let (_, o1) = ir.inst(top, leaf, "u1", &[clk, a]).unwrap();
    ir.inst(top, leaf, "u2", &[clk, a]).unwrap();
    ir.add_output(top, "y", 0, o1[0]).unwrap();
    ir
}

#[test]
fn the_flat_sweep_removes_what_one_instance_does_not_read_and_the_sweep_before_the_inline_cannot() {
    let sweep = |c: &mut Ctx, flat_only: bool| {
        registry()
            .command("synth.remove_unread")
            .unwrap()
            .run_json(c, json!({ "flat_only": flat_only }))
            .unwrap()
    };
    let mut c = ctx(Some(one_instance_unread()), &["top"], true, true);
    // Per module the flop is read by `u1`, so it stays.
    let before = sweep(&mut c, false);
    assert_eq!(before["registers_removed"], 0, "{before}");
    inline(&mut c).unwrap();
    let flat = sweep(&mut c, true);
    assert_eq!(flat["registers_removed"], 1, "{flat}");
    assert_eq!(flat["registers_unread"], 1);
    assert_eq!(flat["registers_before"], 2);
    assert_eq!(flat["registers_after"], 1);
    let bit = bit_of(&c);
    let names: Vec<String> = bit
        .nodes_of(bit.modules()[0])
        .into_iter()
        .filter(|&n| bit.is_alive(n))
        .filter_map(|n| bit.seq_of(n))
        .map(|s| bit.str(bit.seq_name(s)).to_owned())
        .collect();
    assert_eq!(names, ["u1/q"]);
}

/// `leaf` has a fixed cell (library cell 0, master pin 0 to 1) that the top feeds back to its own
/// input through an AND gate: the loop runs across the ports of the instance.
fn loop_through_a_cell() -> BitIr {
    let mut ir = BitIr::new();
    let leaf = ir.add_module("leaf");
    let din = ir.add_input(leaf, "i", 0).unwrap();
    let (_, q) = ir
        .fixed_cell(leaf, LibCellId::new(0), "ram", &[(0, din)], &[1], None)
        .unwrap();
    ir.add_output(leaf, "o", 0, q[0]).unwrap();
    let top = ir.add_module("top");
    let port = ir.add_input(top, "a", 0).unwrap();
    let (u1, outs) = ir.inst(top, leaf, "u1", &[Lit::TRUE]).unwrap();
    let gate = ir.and(top, port, outs[0], None).unwrap();
    ir.set_inst_input(u1, 0, gate).unwrap();
    ir.add_output(top, "y", 0, outs[0]).unwrap();
    ir
}

#[test]
fn a_loop_through_a_cell_with_no_timing_data_comes_with_the_note_of_that_cell() {
    let mut c = ctx(Some(loop_through_a_cell()), &["top"], true, true);
    let e = inline(&mut c).unwrap_err();
    assert_eq!(e.code().as_str(), "SYN1009");
    assert!(
        e.message.contains("through the cell u1/ram"),
        "{}",
        e.message
    );
    let (diags, _) = c.env.events.take_sorted();
    let notes: Vec<&str> = diags
        .iter()
        .map(|d| &d.2)
        .filter(|d| d.code().as_str() == "SYN1012")
        .map(|d| d.message.as_str())
        .collect();
    assert_eq!(notes, [NOTE_0]);
}

/// The top has a fixed cell (library cell 0) that reads an AND gate of its own output: the loop
/// is inside one module, found by the plan.
fn loop_in_a_module() -> BitIr {
    let mut ir = BitIr::new();
    let top = ir.add_module("top");
    let a = ir.add_input(top, "a", 0).unwrap();
    let holder = ir.and(top, Lit::TRUE, Lit::TRUE, None).unwrap();
    let (_, q) = ir
        .fixed_cell(top, LibCellId::new(0), "ram", &[(0, holder)], &[1], None)
        .unwrap();
    let g = ir.and(top, a, q[0], None).unwrap();
    ir.resolve_placeholders(&[(holder.node(), g)]).unwrap();
    ir.add_output(top, "y", 0, q[0]).unwrap();
    ir
}

#[test]
fn a_loop_in_a_module_through_a_cell_with_no_timing_data_comes_with_the_note_of_that_cell() {
    let mut c = ctx(Some(loop_in_a_module()), &["top"], true, true);
    let e = inline(&mut c).unwrap_err();
    assert_eq!(e.code().as_str(), "SYN1009");
    assert!(
        e.message.contains("output 0 of the fixed cell ram"),
        "{}",
        e.message
    );
    let (diags, _) = c.env.events.take_sorted();
    let notes: Vec<&str> = diags
        .iter()
        .map(|d| &d.2)
        .filter(|d| d.code().as_str() == "SYN1012")
        .map(|d| d.message.as_str())
        .collect();
    assert_eq!(notes, [NOTE_0]);
}

const NOTE_0: &str = "the library cell #0 of a fixed cell has outputs that read every input \
in the loop checks: the library set has no data for the cell (fixed cells of it in the modules \
of the tree: 1)";

/// A leaf with the adder-like gates `g = a & b`, `y = g ^ a` in a region with a record and the
/// roles `A(0)`, `B(0)` and `Sum(0)`, and a top with two instances of it.
#[allow(clippy::many_single_char_names)]
fn marked_leaf_pair() -> Ctx {
    use sc_db::{ArithKind, ArithRecord, Role};
    let mut c = ctx(None, &["top"], true, true);
    let mut t = c.db.begin();
    let rec = ArithRecord {
        kind: ArithKind::Add,
        width: 1,
        parent: None,
    };
    // The region 0 of `ctx` is plain: the adder is the region 1.
    let r1 = t.add_dp_region_with("leaf.add0", rec);
    let mut ir = BitIr::new();
    let leaf = ir.add_module("leaf");
    let a = ir.add_input(leaf, "a", 0).unwrap();
    let b = ir.add_input(leaf, "b", 0).unwrap();
    let g = ir.and(leaf, a, b, Some(r1)).unwrap();
    let y = ir.xor(leaf, g, a, Some(r1)).unwrap();
    ir.add_output(leaf, "y", 0, y).unwrap();
    ir.set_arith_ports(
        leaf,
        r1,
        vec![(Role::A(0), a), (Role::B(0), b), (Role::Sum(0), y)],
    );
    let top = ir.add_module("top");
    let ta = ir.add_input(top, "a", 0).unwrap();
    let tb = ir.add_input(top, "b", 0).unwrap();
    let (_, o1) = ir.inst(top, leaf, "u1", &[ta, tb]).unwrap();
    let (_, o2) = ir.inst(top, leaf, "u2", &[ta, tb.not()]).unwrap();
    ir.add_output(top, "y", 0, o1[0]).unwrap();
    ir.add_output(top, "z", 0, o2[0]).unwrap();
    t.set_extension(Arc::new(ir)).unwrap();
    let _ = t.commit("bit");
    c
}

#[test]
fn inline_maps_adder_roles_into_the_flat_module() {
    use sc_db::Role;
    let mut c = marked_leaf_pair();
    inline(&mut c).unwrap();
    let bit = bit_of(&c);
    let m = bit.modules()[0];
    let regions: Vec<_> = bit.arith_regions().collect();
    // One region for each occurrence of the leaf, each with its record in the design.
    assert_eq!(regions.len(), 2);
    let d = c.db.snapshot().design;
    let mut seen = std::collections::BTreeSet::new();
    for (rm, r, ports) in regions {
        assert_eq!(rm, m);
        assert!(seen.insert(r));
        assert!(d.dp_regions.is_alive(r));
        let rec = d.dp_regions.record(r).expect("the copy has the record");
        assert_eq!(rec.width, 1);
        let sum = ports.iter().find(|p| p.0 == Role::Sum(0)).unwrap().1;
        // The sum of each copy is a gate tagged with the copy.
        assert_eq!(bit.node_dp_region(sum.node()), Some(r));
        let a = ports.iter().find(|p| p.0 == Role::A(0)).unwrap().1;
        assert!(bit.is_alive(a.node()));
    }
}

#[test]
fn remove_unread_keeps_adder_roles() {
    use sc_db::Role;
    let mut c = marked_leaf_pair();
    inline(&mut c).unwrap();
    let n_before = bit_of(&c).arith_regions().count();
    registry()
        .command("synth.remove_unread")
        .unwrap()
        .run_json(&mut c, json!({}))
        .unwrap();
    let after = bit_of(&c);
    // Both outputs are read, so no role is lost and no region is dissolved.
    assert_eq!(after.arith_regions().count(), n_before);
    for (_, _, ports) in after.arith_regions() {
        assert!(ports.iter().any(|p| p.0 == Role::Sum(0)));
        assert!(ports.iter().all(|(_, l)| after.is_alive(l.node())));
    }
}
