//! The stage `buffer` on a design with blocks that several instances use (`design.block`), with
//! no `uniquify`: each block is buffered once and the top with its blocks as footprints
//! (needs `SC_SKY130_HD`).
#![allow(
    clippy::unwrap_used,
    clippy::many_single_char_names,
    reason = "test code: the fixtures name their values by one letter"
)]

use craft_api::knob::KnobValue;
use craft_core::names::NameLookup as _;
use craft_db::view::{ViewOpts, view};
use craft_kernel::{Ctx, run_at};
use craft_word::{OpKind, OpSpec, ValueId, WModuleId, WordIr};
use serde_json::{Value, json};

use super::synth_blocks::{call, ctx_of, input, nary, read_sdc, registry, steps};
use super::timing_blocks::{design, flow, sdc_equal};
use super::timing_driven::set;
use super::trial_blocks::trial_knobs;

/// The flow up to the map with the block `adder` used `uses` times, with the knobs of the
/// trial and every net with `threshold` loads or more asked for a tree.
fn buffered_ctx(uses: usize, threshold: i64) -> Ctx {
    let reg = registry();
    let mut c = flow(&reg, design(uses, 0), &sdc_equal(""), false);
    trial_knobs(&mut c);
    set(&mut c, "timing.hfn.threshold", KnobValue::Int(threshold));
    c
}

fn text(c: &Ctx) -> std::collections::BTreeMap<String, Vec<String>> {
    view(
        &c.db.snapshot().design,
        ViewOpts {
            sorted: true,
            connected_only: true,
        },
    )
}

fn module_names(c: &Ctx) -> Vec<String> {
    let snap = c.db.snapshot();
    let d = &snap.design;
    (0..d.modules.len())
        .filter(|&m| *d.modules.alive.get(m))
        .map(|m| d.name(*d.modules.name.get(m)).to_owned())
        .collect()
}

/// The stage on `c` at `threads` threads.
fn buffer(c: &mut Ctx, threads: usize) -> Value {
    let reg = registry();
    run_at(threads, || {
        call(&reg, c, "buffer", json!({}))
            .unwrap_or_else(|e| panic!("buffer: {} {}", e.code().as_str(), e.message))
    })
    .unwrap()
}

fn unit<'a>(out: &'a Value, module: &str) -> &'a Value {
    out["units"]
        .as_array()
        .unwrap()
        .iter()
        .find(|u| u["module"] == module)
        .unwrap_or_else(|| panic!("no unit {module} in {out}"))
}

#[test]
fn a_block_used_three_times_is_buffered_once_without_a_copy_at_any_thread_count() {
    let reg = registry();
    let mut c1 = buffered_ctx(3, 2);
    let mut c8 = buffered_ctx(3, 2);
    let o1 = buffer(&mut c1, 1);
    let o8 = buffer(&mut c8, 8);
    assert_eq!(o1, o8, "the output depends on the thread count");
    assert_eq!(
        text(&c1),
        text(&c8),
        "the netlist depends on the thread count"
    );
    // No copy was made: the block is one module, used three times, beside the top.
    let mut names = module_names(&c1);
    names.sort();
    assert_eq!(names, ["adder", "top"]);
    // The units: the block once with its three instances, then the top.
    let units = o1["units"].as_array().unwrap();
    assert_eq!(units.len(), 2, "{o1}");
    let (blk, top) = (unit(&o1, "adder"), unit(&o1, "top"));
    assert_eq!(blk["instances"], 3);
    assert_eq!(top["instances"], 1);
    assert_eq!(o1["upper_bound"], true);
    // The seeded timers built again on their syncs: the count is part of the output.
    assert!(o1["seeded_rebuilds"].as_u64().unwrap() > 0, "{o1}");
    // The figures are the top plus the block once for each instance.
    let n = |u: &Value, k: &str| u["out"][k].as_u64().unwrap();
    assert_eq!(
        o1["buffers"].as_u64().unwrap(),
        n(top, "buffers") + 3 * n(blk, "buffers"),
        "{o1}"
    );
    assert!(
        n(blk, "nets_selected") > 0 && n(top, "nets_selected") > 0,
        "both units have a net at the threshold: {o1}"
    );
    // The top put no tree into the block: a new buffer of the top is in the top.
    let t = text(&c1);
    let top_lines = &t["top"];
    assert!(
        top_lines
            .iter()
            .any(|l| l.contains("buf") || l.contains("sc_hfn")),
        "no buffer in the top: {top_lines:?}"
    );
    // The check proves the design with the block as it is.
    let check = call(&reg, &mut c1, "synth.check", json!({}))
        .unwrap_or_else(|e| panic!("{} {}", e.code().as_str(), e.message));
    assert_eq!(check["outputs_different"], 0, "{check}");
}

#[test]
fn a_block_used_once_takes_the_path_of_a_design_without_units() {
    let mut c = buffered_ctx(1, 2);
    let out = buffer(&mut c, 1);
    assert!(out.get("units").is_none(), "{out}");
    assert!(out.get("upper_bound").is_none(), "{out}");
}

/// `adder` and `sub` (a register on `a - b`), each used twice by `top`.
fn two_blocks() -> (WordIr, WModuleId) {
    let mut ir = WordIr::new();
    let mut leaf = |name: &str, kind: OpKind| {
        let m = ir.add_module(name).unwrap();
        let clk = input(&mut ir, m, "clk", 1);
        let a = input(&mut ir, m, "a", 16);
        let b = input(&mut ir, m, "b", 16);
        let s = nary(&mut ir, m, kind, &[a, b]);
        let op = ir
            .add_op(
                m,
                OpSpec::Reg {
                    name: "q[15:0]",
                    clk,
                    d: s,
                    en: None,
                    reset: None,
                },
                None,
                None,
            )
            .unwrap();
        let q = ValueId::new(ir.op_results(op).start);
        ir.add_op(
            m,
            OpSpec::Output {
                name: "y",
                value: q,
            },
            None,
            None,
        )
        .unwrap();
        m
    };
    let adder = leaf("adder", OpKind::Add);
    let sub = leaf("sub", OpKind::Sub);
    let top = ir.add_module("top").unwrap();
    let clk = input(&mut ir, top, "clk", 1);
    let a = input(&mut ir, top, "a", 16);
    let b = input(&mut ir, top, "b", 16);
    for (callee, tag) in [(adder, "p"), (sub, "s")] {
        for k in 0..2 {
            let name = format!("{tag}{k}");
            let args = if k == 1 { [clk, b, a] } else { [clk, a, b] };
            let u = ir
                .add_op(
                    top,
                    OpSpec::Inst {
                        callee,
                        name: &name,
                        args: &args,
                    },
                    None,
                    None,
                )
                .unwrap();
            let y = ValueId::new(ir.op_results(u).start);
            let out = format!("y_{name}");
            ir.add_op(
                top,
                OpSpec::Output {
                    name: &out,
                    value: y,
                },
                None,
                None,
            )
            .unwrap();
        }
    }
    (ir, top)
}

#[test]
fn two_distinct_blocks_are_buffered_once_each_at_any_thread_count() {
    let reg = registry();
    let make = || {
        let mut c = ctx_of(&reg, &[], two_blocks());
        read_sdc(&reg, &mut c, &sdc_equal(""));
        call(&reg, &mut c, "design.block", json!({"module": "adder"})).unwrap();
        call(&reg, &mut c, "design.block", json!({"module": "sub"})).unwrap();
        steps(&reg, &mut c, &["lower", "map"]);
        trial_knobs(&mut c);
        set(&mut c, "timing.hfn.threshold", KnobValue::Int(2));
        c
    };
    let (mut c1, mut c8) = (make(), make());
    let (o1, o8) = (buffer(&mut c1, 1), buffer(&mut c8, 8));
    assert_eq!(o1, o8);
    assert_eq!(text(&c1), text(&c8));
    let mut names = module_names(&c1);
    names.sort();
    assert_eq!(names, ["adder", "sub", "top"]);
    let units: Vec<&str> = o1["units"]
        .as_array()
        .unwrap()
        .iter()
        .map(|u| u["module"].as_str().unwrap())
        .collect();
    // The blocks in module order, then the top.
    assert_eq!(units, ["adder", "sub", "top"], "{o1}");
    assert_eq!(unit(&o1, "adder")["instances"], 2);
    assert_eq!(unit(&o1, "sub")["instances"], 2);
}

#[test]
fn a_def_out_with_blocks_is_refused_with_the_hint() {
    let reg = registry();
    let mut c = buffered_ctx(3, 2);
    let dir = tempfile::tempdir().unwrap();
    let e = call(
        &reg,
        &mut c,
        "buffer",
        json!({"def_out": dir.path().join("t.def")}),
    )
    .unwrap_err();
    assert_eq!(e.code().as_str(), "OPT0239", "{}", e.message);
    assert!(
        e.message.contains("synthesize -from uniquify -to uniquify"),
        "{}",
        e.message
    );
}

#[test]
fn a_logical_topology_with_blocks_is_refused_with_the_hint() {
    let reg = registry();
    let mut c = buffered_ctx(3, 2);
    set(
        &mut c,
        "opt.buffer.topology",
        KnobValue::Str("logical".into()),
    );
    let e = call(&reg, &mut c, "buffer", json!({})).unwrap_err();
    assert_eq!(e.code().as_str(), "OPT0239", "{}", e.message);
    assert!(e.message.contains("opt.buffer.topology"), "{}", e.message);
    assert!(
        e.message.contains("synthesize -from uniquify -to uniquify"),
        "{}",
        e.message
    );
}

/// The seeds the top reads again after the blocks were buffered come from copies of the blocks
/// with their plain constraints. A copy that also kept the `set_load` of the top at its output
/// ports counts the load twice (once as the command, once as the seeded load of the exchange),
/// so its output slews are larger: the two are different values, and the reread is the single
/// count.
#[test]
fn the_reread_seeds_count_the_load_of_the_top_once() {
    use craft_api::knob::Knobs as _;
    use sc_timing::{Scenario, Seeding, Timer, TimingKnobs, WireKnobs};

    let reg = registry();
    let mut c = flow(&reg, design(2, 6), &sdc_equal(""), false);
    trial_knobs(&mut c);
    set(&mut c, "timing.hfn.threshold", KnobValue::Int(2));
    buffer(&mut c, 1);
    let snap = c.db.snapshot();
    let defs = sc_synth::block_units(&snap.design).unwrap();
    let tk = TimingKnobs::from_values(&c.env.knobs).unwrap();
    let wk = WireKnobs::from_values(&c.env.knobs).unwrap();
    let gain = sc_timing::Regime::Gain.knobs(&tk);

    // The single count: what the stage reads, and a plain exchange made here.
    let reread = sc_opt::buffering::units::reread_seeds(&c.env, &c.db, &defs).unwrap();
    let plain = sc_opt::units::Units::build(&c.env, &c.db, &defs, false)
        .unwrap()
        .top_seed;
    let boundary = |s: &Seeding| match s {
        Seeding::Blocks(b) => b.clone(),
        Seeding::Ports(_) => panic!("the seeds of the top are for a top with cut blocks"),
    };
    assert_eq!(boundary(&reread).changed(&boundary(&plain)), 0);

    // The double count: the same blocks with the rule commands of the top at their ports.
    let (mut cut, _) = Timer::new_cut_blocks(&snap, &gain, &wk, &c.env.job).unwrap();
    cut.update(&c.env.job).unwrap();
    let (at_pins, _) = cut.cut_boundary(Scenario(0)).unwrap();
    let copies: Vec<_> = defs
        .iter()
        .map(|&m| {
            let k = sc_timing::block_rule_constraints(&cut, &snap.design, m, &at_pins).unwrap();
            craft_db::block::BlockCopy::new_with_constraints(&c.db, m, &k.file, &k.mode, k.cmds)
                .unwrap()
        })
        .collect();
    let snaps: Vec<_> = copies.iter().map(|k| k.db().snapshot()).collect();
    let refs: Vec<_> = snaps.iter().collect();
    let x = sc_timing::exchange(&snap, &refs, (&gain, &wk), Scenario(0), &c.env.job).unwrap();
    let doubled = x.block_seeding();
    assert!(
        boundary(&reread).changed(&boundary(&doubled)) > 0,
        "the rule commands make no difference to the seeds: the test cannot tell a double count"
    );
}

/// A limit that names an object inside a block cannot be carried to the block: the stage
/// refuses with the code of the reason and the advice to give each instance a copy first.
#[test]
fn a_command_naming_an_object_inside_a_block_is_refused_with_the_hint() {
    let reg = registry();
    let sdc = sdc_equal("set_false_path -through [get_pins u0/*/*]\n");
    let mut c = flow(&reg, design(3, 2), &sdc, false);
    trial_knobs(&mut c);
    set(&mut c, "timing.hfn.threshold", KnobValue::Int(2));
    let e = call(&reg, &mut c, "buffer", json!({})).unwrap_err();
    assert_eq!(e.code().as_str(), "TIM0838", "{}", e.message);
    assert!(
        e.message.contains("synthesize -from uniquify -to uniquify"),
        "{}",
        e.message
    );
}

/// `adder(clk, a, b, e1, e2, d)`: a register on `a + b` as `y` and `z = replicate(e1 & e2) & d`,
/// so `e1` and `e2` each drive `fan` gates inside the block. `top` has `uses` instances of it, fed
/// at `e1` and `e2` by gates of its own (`f1` and `f2` are other top inputs), so the slews at those
/// pins come from the top and no pin of the design has a launch.
fn fan_design(uses: usize, fan: u32) -> (WordIr, WModuleId) {
    let mut ir = WordIr::new();
    let m = ir.add_module("adder").unwrap();
    let clk = input(&mut ir, m, "clk", 1);
    let a = input(&mut ir, m, "a", 16);
    let b = input(&mut ir, m, "b", 16);
    let e1 = input(&mut ir, m, "e1", 1);
    let e2 = input(&mut ir, m, "e2", 1);
    let d = input(&mut ir, m, "d", fan);
    let sum = nary(&mut ir, m, OpKind::Add, &[a, b]);
    let op = ir
        .add_op(
            m,
            OpSpec::Reg {
                name: "q[15:0]",
                clk,
                d: sum,
                en: None,
                reset: None,
            },
            None,
            None,
        )
        .unwrap();
    let q = ValueId::new(ir.op_results(op).start);
    ir.add_op(
        m,
        OpSpec::Output {
            name: "y",
            value: q,
        },
        None,
        None,
    )
    .unwrap();
    let s = nary(&mut ir, m, OpKind::And, &[e1, e2]);
    let r = ir
        .add_op(m, OpSpec::Replicate { a: s, count: fan }, None, None)
        .unwrap();
    let r = ValueId::new(ir.op_results(r).start);
    let z = nary(&mut ir, m, OpKind::And, &[r, d]);
    ir.add_op(
        m,
        OpSpec::Output {
            name: "z",
            value: z,
        },
        None,
        None,
    )
    .unwrap();
    let top = ir.add_module("top").unwrap();
    let clk = input(&mut ir, top, "clk", 1);
    let a = input(&mut ir, top, "a", 16);
    let b = input(&mut ir, top, "b", 16);
    let e1 = input(&mut ir, top, "e1", 1);
    let e2 = input(&mut ir, top, "e2", 1);
    let f1 = input(&mut ir, top, "f1", 1);
    let f2 = input(&mut ir, top, "f2", 1);
    let d = input(&mut ir, top, "d", fan);
    let g1 = nary(&mut ir, top, OpKind::Xor, &[e1, f1]);
    let g2 = nary(&mut ir, top, OpKind::Xor, &[e2, f2]);
    for k in 0..uses {
        let name = format!("u{k}");
        let u = ir
            .add_op(
                top,
                OpSpec::Inst {
                    callee: m,
                    name: &name,
                    args: &[clk, a, b, g1, g2, d],
                },
                None,
                None,
            )
            .unwrap();
        let r = ir.op_results(u);
        for (i, port) in ["y", "z"].iter().enumerate() {
            let out = format!("{port}{k}");
            ir.add_op(
                top,
                OpSpec::Output {
                    name: &out,
                    value: ValueId::new(r.start + u32::try_from(i).unwrap()),
                },
                None,
                None,
            )
            .unwrap();
        }
    }
    (ir, top)
}

/// With no clock and no input delay no pin has a timer slew, and the slews of the design-rule check
/// come from sources no launch reaches. The slew that the top gives a block input is one of them:
/// the block reads it from the exchange, so the sinks behind it are checked against the slew of
/// the gate of the top, as in the design with a copy per instance.
#[test]
fn the_slew_of_the_top_at_a_block_input_reaches_the_rule_check_without_a_launch() {
    let reg = registry();
    let sdc = "set_max_transition 0.15 [current_design]\n";
    let drc = |copies: bool| {
        let mut c = flow(&reg, fan_design(2, 40), sdc, copies);
        call(&reg, &mut c, "timing.drc", json!({})).unwrap()
    };
    let (units, copies) = (drc(false), drc(true));
    let count = |d: &Value| d["transition"]["violations"].as_u64().unwrap();
    assert!(count(&copies) > 0, "the design has no violation to compare");
    // The gate `g1` of the top drives the block pins `e1` of both instances, so the slew
    // there is not 0: the sinks behind `e1` and `e2` inside the block break the limit with it,
    // each in the one unit of the block and in each of its instances.
    let in_block = |d: &Value, net: &str| {
        d["violations"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|v| v["unit"] == "adder" && v["net"] == net && v["class"] == "transition")
            .count()
    };
    assert_eq!(in_block(&units, "e1"), 40, "{units}");
    assert_eq!(in_block(&units, "e2"), 40, "{units}");
    let worst = |d: &Value, net: &str| {
        d["violations"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|v| v["net"] == net && v["class"] == "transition")
            .map(|v| v["value"].as_f64().unwrap())
            .fold(0.0, f64::max)
    };
    assert!(worst(&units, "e1") > 150.0, "{units}");
    assert_eq!(count(&units), count(&copies), "{units} {copies}");
}

/// `adder(clk, a, e1)`: a register on `a & e1` (every bit of `a` with `e1`). `top` has `uses`
/// instances of it on the same ports.
fn gate_design(uses: usize) -> (WordIr, WModuleId) {
    let mut ir = WordIr::new();
    let m = ir.add_module("adder").unwrap();
    let clk = input(&mut ir, m, "clk", 1);
    let a = input(&mut ir, m, "a", 16);
    let e1 = input(&mut ir, m, "e1", 1);
    let r = ir
        .add_op(m, OpSpec::Replicate { a: e1, count: 16 }, None, None)
        .unwrap();
    let r = ValueId::new(ir.op_results(r).start);
    let z = nary(&mut ir, m, OpKind::And, &[a, r]);
    let op = ir
        .add_op(
            m,
            OpSpec::Reg {
                name: "q[15:0]",
                clk,
                d: z,
                en: None,
                reset: None,
            },
            None,
            None,
        )
        .unwrap();
    let q = ValueId::new(ir.op_results(op).start);
    ir.add_op(
        m,
        OpSpec::Output {
            name: "y",
            value: q,
        },
        None,
        None,
    )
    .unwrap();
    let top = ir.add_module("top").unwrap();
    let clk = input(&mut ir, top, "clk", 1);
    let a = input(&mut ir, top, "a", 16);
    let e1 = input(&mut ir, top, "e1", 1);
    for k in 0..uses {
        let name = format!("u{k}");
        let u = ir
            .add_op(
                top,
                OpSpec::Inst {
                    callee: m,
                    name: &name,
                    args: &[clk, a, e1],
                },
                None,
                None,
            )
            .unwrap();
        let y = ValueId::new(ir.op_results(u).start);
        let out = format!("y{k}");
        ir.add_op(
            top,
            OpSpec::Output {
                name: &out,
                value: y,
            },
            None,
            None,
        )
        .unwrap();
    }
    (ir, top)
}

/// A launched input `a` and an input `e1` that no launch reaches, with a large transition, meet
/// at the gates of the block. The slew of `e1` is for the design rules only: the slacks of the
/// block, and so the summary, are those of the copies, and the sinks of `e1` are named in the
/// check.
#[test]
fn an_unlaunched_input_with_a_large_slew_leaves_the_times_of_the_block_as_they_are() {
    let reg = registry();
    let sdc = "create_clock -name clk -period 1 [get_ports clk]\n\
               set_input_delay 0.1 -clock clk [get_ports {a[*]}]\n\
               set_input_transition 1.2 [get_ports e1]\n\
               set_max_transition 0.5 [current_design]\n";
    let run = |copies: bool| {
        let mut c = flow(&reg, gate_design(2), sdc, copies);
        let sum = call(&reg, &mut c, "timing.summary", json!({})).unwrap();
        let drc = call(&reg, &mut c, "timing.drc", json!({})).unwrap();
        (sum, drc)
    };
    let ((u_sum, u_drc), (c_sum, c_drc)) = (run(false), run(true));
    assert_eq!(u_sum, c_sum);
    let n = |d: &Value| d["transition"]["violations"].as_u64().unwrap();
    assert!(n(&c_drc) >= 32, "e1 breaks the limit at its sinks: {c_drc}");
    assert_eq!(n(&u_drc), n(&c_drc), "{u_drc} {c_drc}");
    let sinks = u_drc["violations"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|v| v["unit"] == "adder" && v["net"] == "e1" && v["class"] == "transition")
        .count();
    assert_eq!(sinks, 16, "{u_drc}");
}

/// The gate `g1 = e1 ^ f1` of the top drives the block input `e1`: `e1` has an input delay, so
/// the block input has a launch and a timer slew, and `f1` has none and a large transition. The
/// check slew at the block input is the larger one, so the sinks behind it are checked against it
/// as in the design with a copy per instance, net by net.
#[test]
fn a_launched_block_input_is_checked_against_the_larger_check_slew() {
    let reg = registry();
    let sdc = "create_clock -name clk -period 1 [get_ports clk]\n\
               set_input_delay 0.1 -clock clk [get_ports {e1 e2}]\n\
               set_input_transition 3.0 [get_ports f1]\n\
               set_input_transition 3.0 [get_ports f2]\n\
               set_max_transition 0.2 [current_design]\n";
    let run = |copies: bool| {
        let mut c = flow(&reg, fan_design(2, 4), sdc, copies);
        call(&reg, &mut c, "timing.drc", json!({"max_violations": 1000})).unwrap()
    };
    let (units, copies) = (run(false), run(true));
    let nets = |d: &Value, unit: Option<&str>| {
        let mut v: Vec<(String, u64)> = Vec::new();
        for r in d["violations"].as_array().unwrap() {
            if r["class"] != "transition" || unit.is_some_and(|u| r["unit"] != u) {
                continue;
            }
            let n = r["net"].as_str().unwrap().to_owned();
            match v.iter_mut().find(|(k, _)| *k == n) {
                Some(e) => e.1 += 1,
                None => v.push((n, 1)),
            }
        }
        v.sort();
        v
    };
    let in_adder = nets(&units, Some("adder"));
    assert!(
        in_adder.iter().any(|(n, k)| n == "e1" && *k == 4),
        "the 4 sinks behind e1: {in_adder:?}"
    );
    assert!(
        in_adder.iter().any(|(n, k)| n == "e2" && *k == 4),
        "the 4 sinks behind e2: {in_adder:?}"
    );
    let n = |d: &Value| d["transition"]["violations"].as_u64().unwrap();
    assert_eq!(n(&units), n(&copies), "{units} {copies}");
    // The slew at the sinks behind `e1` is the one that the gate `g0` of the top gives, which
    // `f1` makes larger than the timer's slew of the launched `e1` alone: the value of the
    // sinks in the block is that of the net `n0` in the top, in the units and in the copies.
    let value = |d: &Value, unit: Option<&str>, net: &str, pin: &str| -> f64 {
        d["violations"]
            .as_array()
            .unwrap()
            .iter()
            .find(|v| {
                v["net"] == net
                    && v["class"] == "transition"
                    && v["unit"].as_str() == unit
                    && v["pin"].as_str().unwrap().ends_with(pin)
            })
            .unwrap_or_else(|| panic!("no record of {net} {pin} in {d}"))["value"]
            .as_f64()
            .unwrap()
    };
    let driver = value(&units, Some("top"), "n0", "g0/X");
    let sink = value(&units, Some("adder"), "e1", "g59/A");
    let flat = value(&copies, None, "n0", "u0/g59/A");
    assert!(
        (driver - sink).abs() < 1e-6,
        "driver {driver} ps, block sink {sink} ps"
    );
    assert!(
        (flat - sink).abs() < 1e-6,
        "copies {flat} ps, block sink {sink} ps"
    );
}
