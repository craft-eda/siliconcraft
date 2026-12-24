//! `timing.drc` and `timing.summary` on a design with a block that several instances use
//! (`design.block`, no `uniquify`): the top and the block are read as units, and the commands that
//! need one instance of each module refuse a shared module with `DB0225` and leave the design as it
//! was (needs `SC_SKY130_HD`).
#![allow(
    clippy::unwrap_used,
    clippy::many_single_char_names,
    reason = "test code: the fixtures name their values by one letter"
)]

use sc_api::diag::Diagnostic;
use sc_api::knob::{KnobValue, Knobs as _};
use sc_app::Registry;
use sc_kernel::Ctx;
use sc_word::{OpKind, OpSpec, ValueId, WModuleId, WordIr};
use serde_json::{Value, json};

use super::synth_blocks::{call, ctx_of_libs, input, nary, read_sdc, registry, steps};

/// The constraints of the flow: a clock, equal input delays on `a` and `b`, output delays.
pub(crate) fn sdc_equal(extra: &str) -> String {
    format!(
        "create_clock -name clk -period 1 [get_ports clk]\n\
         set_input_delay 0.1 -clock clk [get_ports {{a[*] b[*]}}]\n\
         set_output_delay 0.1 -clock clk [all_outputs]\n{extra}"
    )
}

/// `adder(clk, a, b)`: a register on `a + b` as `y`; `top` has `uses` instances of it, `u0` to
/// `u{uses-1}` (`u1` has `a` and `b` swapped), and `loads` gates of its own on each `y`.
pub(crate) fn design(uses: usize, loads: usize) -> (WordIr, WModuleId) {
    design_with(uses, loads, 0, false)
}

/// [`design`] with `extra` more gates of the top on `y` of the first instance, or of every
/// instance with `all`: another context of the block (more sinks behind its output).
fn design_with(uses: usize, loads: usize, extra: usize, all: bool) -> (WordIr, WModuleId) {
    let mut ir = WordIr::new();
    let m = ir.add_module("adder").unwrap();
    let clk = input(&mut ir, m, "clk", 1);
    let a = input(&mut ir, m, "a", 16);
    let b = input(&mut ir, m, "b", 16);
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
    let top = ir.add_module("top").unwrap();
    let clk = input(&mut ir, top, "clk", 1);
    let a = input(&mut ir, top, "a", 16);
    let b = input(&mut ir, top, "b", 16);
    let others: Vec<ValueId> = (0..loads)
        .map(|l| input(&mut ir, top, &format!("c{l}"), 16))
        .collect();
    for k in 0..uses {
        let name = format!("u{k}");
        let args = if k == 1 { [clk, b, a] } else { [clk, a, b] };
        let u = ir
            .add_op(
                top,
                OpSpec::Inst {
                    callee: m,
                    name: &name,
                    args: &args,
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
        // The loads: `y` XORed with an input of its own, each read by an output.
        let n = loads + if all || k == 0 { extra } else { 0 };
        for l in 0..n {
            let other = others[l % loads];
            let kind = [OpKind::Xor, OpKind::And, OpKind::Or][(l / loads) % 3];
            let g = nary(&mut ir, top, kind, &[y, other]);
            let out = format!("z{k}_{l}");
            ir.add_op(
                top,
                OpSpec::Output {
                    name: &out,
                    value: g,
                },
                None,
                None,
            )
            .unwrap();
        }
    }
    (ir, top)
}

/// The flow up to the map with the block `adder` marked, with the constraints `sdc`, and with the
/// stage `uniquify` after it when `uniquified` is set.
pub(crate) fn flow(reg: &Registry, d: (WordIr, WModuleId), sdc: &str, uniquified: bool) -> Ctx {
    flow_libs(
        reg,
        d,
        sdc,
        uniquified,
        crate::synth_lower::sky130().clone(),
    )
}

fn flow_libs(
    reg: &Registry,
    d: (WordIr, WModuleId),
    sdc: &str,
    uniquified: bool,
    libs: sc_db::LibSet,
) -> Ctx {
    let mut c = ctx_of_libs(reg, &[], d, libs);
    read_sdc(reg, &mut c, sdc);
    call(reg, &mut c, "design.block", json!({"module": "adder"})).unwrap();
    steps(reg, &mut c, &["lower", "map"]);
    if uniquified {
        // `buffering = logical` has no unit mode: the stage makes the copies.
        call(reg, &mut c, "uniquify", json!({"buffering": "logical"})).unwrap();
    }
    c
}

fn run(reg: &Registry, c: &mut Ctx, id: &str) -> Value {
    call(reg, c, id, json!({}))
        .unwrap_or_else(|e| panic!("{id}: {} {}", e.code().as_str(), e.message))
}

fn fail(reg: &Registry, c: &mut Ctx, id: &str, p: Value) -> Diagnostic {
    match call(reg, c, id, p) {
        Ok(v) => panic!("{id} ran: {v}"),
        Err(e) => e,
    }
}

/// The summary and the design-rule check of the design as it is.
fn both(reg: &Registry, c: &mut Ctx) -> (Value, Value) {
    (run(reg, c, "timing.summary"), run(reg, c, "timing.drc"))
}

/// The design-rule counts that the units and the copies share: the counts of the classes and
/// the skipped nets.
fn counts(drc: &Value) -> Value {
    let mut v = drc.clone();
    let o = v.as_object_mut().unwrap();
    for k in ["units", "upper_bound", "violations"] {
        o.remove(k);
    }
    // The list of the units holds each violation of a block once, so what it leaves out differs.
    for class in ["transition", "capacitance", "fanout"] {
        o[class].as_object_mut().unwrap().remove("left_out");
    }
    v
}

/// A load that the design rules check: the limit is tighter than a flop with one load gives and
/// looser than the driver of the loaded `y` (`loads`) is.
const CAP: &str = "set_max_capacitance 0.012 [current_design]\n";

#[test]
fn equal_contexts_give_the_figures_of_the_uniquified_run() {
    let reg = registry();
    let sdc = sdc_equal(CAP);
    let mut shared = flow(&reg, design(3, 4), &sdc, false);
    let mut copies = flow(&reg, design(3, 4), &sdc, true);
    let (s_sum, s_drc) = both(&reg, &mut shared);
    let (c_sum, c_drc) = both(&reg, &mut copies);
    // The summary: every figure, the histogram and the clock rows, bit for bit.
    assert_eq!(s_sum, c_sum);
    assert!(
        s_sum["checks"][0]["total"]["failing"].as_u64().unwrap() > 0,
        "{s_sum}"
    );
    // The design-rule counts, with a violation in the block.
    assert_eq!(counts(&s_drc), counts(&c_drc), "{s_drc} {c_drc}");
    assert!(
        s_drc["capacitance"]["violations"].as_u64().unwrap() > 0,
        "{s_drc}"
    );
    // The units: the top once and the block with its three instances, the totals their sum.
    let units = s_drc["units"].as_array().unwrap();
    let names: Vec<(&str, u64)> = units
        .iter()
        .map(|u| {
            (
                u["module"].as_str().unwrap(),
                u["instances"].as_u64().unwrap(),
            )
        })
        .collect();
    assert_eq!(names, [("top", 1), ("adder", 3)]);
    assert_eq!(s_drc["upper_bound"], true);
    for class in ["transition", "capacitance", "fanout"] {
        let total: u64 = units
            .iter()
            .map(|u| u[class]["violations"].as_u64().unwrap() * u["instances"].as_u64().unwrap())
            .sum();
        assert_eq!(s_drc[class]["violations"], total, "{class}: {s_drc}");
    }
    // The copies have no units and no bound.
    assert!(c_drc.get("units").is_none() && c_drc.get("upper_bound").is_none());
}

/// A copy of a block (made by `uniquify`) is a block: the top timer cuts it, so it is a unit of
/// its own. Units named by the definition alone leave the copy in no unit, and a read of its
/// nets fails on the top (`TIM0824`).
#[test]
fn a_copy_of_a_block_is_a_unit_of_its_own() {
    let reg = registry();
    let c = flow(&reg, design(3, 0), &sdc_equal(""), true);
    let snap = c.db.snapshot();
    let d = &snap.design;
    let defs = sc_synth::block_units(d).unwrap();
    let mut names: Vec<String> = defs
        .iter()
        .map(|m| sc_core::names::NameLookup::name(d, *d.modules.name.get(m.raw())).to_owned())
        .collect();
    names.sort();
    assert_eq!(names, ["adder", "adder_1", "adder_2"]);
}

/// A path that crosses the block counts where it ends. The rows that end at the boundary of the
/// other side stay in the timers (the mutation that keeps them counts the paths twice), so the
/// total negative slack with them is larger than the one of the command.
#[test]
fn the_boundary_rows_are_left_out_of_the_sums() {
    use sc_timing::path::TNS_SCALE;
    let reg = registry();
    let sdc = sdc_equal("");
    let mut c = flow(&reg, design(3, 0), &sdc, false);
    let out = run(&reg, &mut c, "timing.summary");
    let tns = out["checks"][0]["total"]["tns"].as_f64().unwrap();
    assert!(tns < 0.0, "{out}");
    // The same sum over the units with the rows kept or left out.
    let snap = c.db.snapshot();
    let defs = sc_synth::block_units(&snap.design).unwrap();
    let tk = sc_timing::TimingKnobs::from_values(&c.env.knobs).unwrap();
    let units = sc_opt::units::Units::build_with(&c.env, &c.db, &defs, false, tk).unwrap();
    let x = units.exchanged(&c.env, &snap).unwrap();
    let mut timers = vec![(x.top, 1_i128)];
    timers.extend(x.blocks.into_iter().map(|t| (t, 3)));
    let mut total = |boundary: bool| -> f64 {
        let mut sum = 0_i128;
        for (t, w) in &mut timers {
            let rows = t
                .summary_with(sc_timing::Scenario::WORST, boundary)
                .unwrap();
            for r in rows.iter().filter(|r| {
                r.class == sc_timing::path::PathClass::All
                    && r.group == sc_timing::path::PathGroup::Total
                    && r.check == sc_timing::path::Check::Setup
            }) {
                sum += r.tns_fixed * *w;
            }
        }
        TNS_SCALE.to_f64_wide(sum)
    };
    let (without, with) = (total(false), total(true));
    assert_eq!(without, tns);
    assert!(with < tns, "{with} {tns}");
}

/// The block is read in the worst context of its instances: with the inputs `a` and `b` at other
/// times and `u1` swapped, each port of the block sees the later of the two, which is the
/// context of a design where every instance has both at the later time. The figures are those of
/// that design with a copy per instance.
#[test]
fn unequal_contexts_give_the_worst_context_of_the_block() {
    let reg = registry();
    let unequal = "create_clock -name clk -period 1 [get_ports clk]\n\
         set_input_delay 0.1 -clock clk [get_ports {a[*]}]\n\
         set_input_delay 0.5 -clock clk [get_ports {b[*]}]\n\
         set_output_delay 0.1 -clock clk [all_outputs]\n";
    let late = "create_clock -name clk -period 1 [get_ports clk]\n\
         set_input_delay 0.5 -clock clk [get_ports {a[*] b[*]}]\n\
         set_output_delay 0.1 -clock clk [all_outputs]\n";
    let mut shared = flow(&reg, design(3, 4), &format!("{unequal}{CAP}"), false);
    let mut worst = flow(&reg, design(3, 4), &format!("{late}{CAP}"), true);
    let mut exact = flow(&reg, design(3, 4), &format!("{unequal}{CAP}"), true);
    let (s_sum, s_drc) = both(&reg, &mut shared);
    let (w_sum, w_drc) = both(&reg, &mut worst);
    let (e_sum, e_drc) = both(&reg, &mut exact);
    // The setup side: the later input of each port is the worst context. (The hold side reads
    // the earliest input of each port, so it is a worse hold context than any copy has.)
    assert_eq!(s_sum["checks"][0], w_sum["checks"][0]);
    assert_eq!(s_sum["clocks"][0]["setup"], w_sum["clocks"][0]["setup"]);
    assert_eq!(counts(&s_drc), counts(&w_drc));
    // The copies of the unequal design are better off: the block's worst context is an upper
    // bound of the sums, and its worst slack can be worse than that of any instance.
    let f = |v: &Value, k: &str| v["checks"][0]["total"][k].as_f64().unwrap();
    assert!(f(&s_sum, "wns") <= f(&e_sum, "wns"), "{s_sum} {e_sum}");
    assert!(f(&s_sum, "tns") < f(&e_sum, "tns"), "{s_sum} {e_sum}");
    assert!(
        f(&s_sum, "failing") >= f(&e_sum, "failing"),
        "{s_sum} {e_sum}"
    );
    assert!(
        s_drc["transition"]["violations"].as_u64() >= e_drc["transition"]["violations"].as_u64()
    );
}

/// The load of the top on the output of a block is a load of the block: a net that the block's
/// driver drives, with the gates of the top behind it, breaks the capacitance limit inside the
/// block, and the check names the block.
#[test]
fn a_heavy_top_load_on_a_block_output_is_a_violation_in_the_block() {
    let reg = registry();
    let sdc = sdc_equal(CAP);
    let mut light = flow(&reg, design(2, 0), &sdc, false);
    let mut heavy = flow(&reg, design(2, 12), &sdc, false);
    let l = run(&reg, &mut light, "timing.drc");
    let h = run(&reg, &mut heavy, "timing.drc");
    let in_block = |v: &Value| -> u64 {
        v["units"]
            .as_array()
            .unwrap()
            .iter()
            .find(|u| u["module"] == "adder")
            .unwrap()["capacitance"]["violations"]
            .as_u64()
            .unwrap()
    };
    assert_eq!(in_block(&l), 0, "{l}");
    assert_eq!(in_block(&h), 16, "{h}");
    let listed = h["violations"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|v| v["class"] == "capacitance")
        .collect::<Vec<_>>();
    let in_adder: Vec<_> = listed.iter().filter(|v| v["unit"] == "adder").collect();
    assert_eq!(in_adder.len(), 16, "{h}");
    assert!(
        in_adder
            .iter()
            .all(|v| v["pin"].as_str().unwrap().starts_with("q_reg[")),
        "{h}"
    );
    // Two instances: the totals count the block twice, an upper bound.
    let top_part = h["units"][0]["capacitance"]["violations"].as_u64().unwrap();
    assert_eq!(h["capacitance"]["violations"], top_part + 32, "{h}");
    // The copies agree.
    let mut copies = flow(&reg, design(2, 12), &sdc, true);
    let c = run(&reg, &mut copies, "timing.drc");
    assert_eq!(counts(&h), counts(&c));
}

/// The messages of the diagnostics that the command `id` emits.
fn messages(reg: &Registry, c: &mut Ctx, id: &str, p: Value) -> (Value, Vec<String>) {
    let _ = c.env.events.take_sorted();
    let out = call(reg, c, id, p).unwrap_or_else(|e| panic!("{id}: {}", e.message));
    let (events, _) = c.env.events.take_sorted();
    (out, events.into_iter().map(|(_, _, d)| d.message).collect())
}

/// One warning per class, built from the merged records: the count is the weighted one of
/// `violations` and the worst violation names its unit.
#[test]
fn a_class_has_one_warning_with_the_merged_count_and_the_unit() {
    let reg = registry();
    let mut c = flow(&reg, design(3, 4), &sdc_equal(CAP), false);
    let (out, msgs) = messages(&reg, &mut c, "timing.drc", json!({}));
    let of: Vec<&String> = msgs
        .iter()
        .filter(|m| m.contains("above their capacitance limit"))
        .collect();
    assert_eq!(of.len(), 1, "{msgs:?}");
    let n = out["capacitance"]["violations"].as_u64().unwrap();
    assert!(of[0].starts_with(&format!("{n} nets above")), "{}", of[0]);
    assert!(of[0].contains("` in `"), "{}", of[0]);
    // Even with an empty list.
    let (_, msgs) = messages(&reg, &mut c, "timing.drc", json!({"max_violations": 0}));
    assert_eq!(
        msgs.iter()
            .filter(|m| m.contains("above their capacitance limit"))
            .count(),
        1,
        "{msgs:?}"
    );
}

/// `left_out` counts the records of the units that the list lacks, each once; the totals are
/// weighted.
#[test]
fn left_out_is_not_weighted() {
    let reg = registry();
    let mut c = flow(&reg, design(3, 4), &sdc_equal(CAP), false);
    let out = call(&reg, &mut c, "timing.drc", json!({"max_violations": 2})).unwrap();
    let units: u64 = out["units"]
        .as_array()
        .unwrap()
        .iter()
        .map(|u| u["capacitance"]["violations"].as_u64().unwrap())
        .sum();
    assert!(units > 2, "{out}");
    assert_eq!(out["capacitance"]["left_out"], units - 2, "{out}");
    assert!(
        out["capacitance"]["violations"].as_u64().unwrap() > units,
        "{out}"
    );
}

/// The input pins of a cut cell are no sinks of the top: with a limit on every pin
/// (`set_max_transition [current_design]`) no violation of the top is on `u0/a[i]`, and the counts
/// are those of the design with a copy per instance.
#[test]
fn the_pins_of_a_cut_cell_are_checked_in_the_block_only() {
    let reg = registry();
    let sdc = sdc_equal(
        "set_driving_cell -lib_cell sky130_fd_sc_hd__buf_1 [get_ports {a[*] b[*]}]\n\
         set_max_transition 0.0001 [current_design]\n",
    );
    let mut shared = flow(&reg, design(3, 4), &sdc, false);
    let mut copies = flow(&reg, design(3, 4), &sdc, true);
    let p = json!({"max_violations": 100_000});
    let s = call(&reg, &mut shared, "timing.drc", p.clone()).unwrap();
    let c = call(&reg, &mut copies, "timing.drc", p).unwrap();
    assert!(s["transition"]["violations"].as_u64().unwrap() > 0, "{s}");
    assert_eq!(counts(&s), counts(&c), "{s} {c}");
    let on_cut_pin = |v: &&Value| {
        v["unit"] == "top"
            && ["u0/", "u1/", "u2/"]
                .iter()
                .any(|p| v["pin"].as_str().unwrap().starts_with(p))
    };
    let flagged: Vec<&Value> = s["violations"]
        .as_array()
        .unwrap()
        .iter()
        .filter(on_cut_pin)
        .collect();
    assert!(flagged.is_empty(), "{flagged:?}");
}

/// The fanout limit of the fanout tests: a net of the block, with its sinks on both sides of the
/// cut, breaks it only when the top puts extra gates behind it.
const FANOUT: &str = "set_max_fanout 3 [current_design]\n";

/// The units of the shared design, the one named `module`.
fn unit<'a>(drc: &'a Value, module: &str) -> &'a Value {
    drc["units"]
        .as_array()
        .unwrap()
        .iter()
        .find(|u| u["module"] == module)
        .unwrap()
}

/// The fanout of a net that crosses a block has sinks on both sides: the units carry it through the
/// exchange and check it in the unit of the driver, so the counts are those of the copies.
#[test]
fn a_fanout_limit_gives_the_counts_of_the_uniquified_run() {
    let reg = registry();
    let sdc = sdc_equal(FANOUT);
    let mut shared = flow(&reg, design(3, 4), &sdc, false);
    let mut copies = flow(&reg, design(3, 4), &sdc, true);
    let s = run(&reg, &mut shared, "timing.drc");
    let c = run(&reg, &mut copies, "timing.drc");
    assert!(c["fanout"]["checked"].as_u64().unwrap() > 0, "{c}");
    assert!(c["fanout"]["violations"].as_u64().unwrap() > 0, "{c}");
    assert_eq!(counts(&s), counts(&c), "{s} {c}");
}

/// The worst over the instances: the block with one instance that has more sinks behind its output
/// has the violations of the block with more sinks behind every instance, and more than the one
/// where none has them.
#[test]
fn unequal_contexts_give_the_worst_fanout_of_the_block() {
    let reg = registry();
    let sdc = sdc_equal(FANOUT);
    let run_of = |d| {
        let mut c = flow(&reg, d, &sdc, false);
        run(&reg, &mut c, "timing.drc")
    };
    let light = run_of(design(3, 2));
    let one = run_of(design_with(3, 2, 4, false));
    let all = run_of(design_with(3, 2, 4, true));
    let v = |d: &Value| unit(d, "adder")["fanout"]["violations"].as_u64().unwrap();
    assert!(v(&all) > v(&light), "{light} {all}");
    assert!(v(&all) > 0, "{all}");
    assert_eq!(v(&one), v(&all), "{one} {all}");
}

/// A limit of the library (`default_max_fanout`) is read as the one of the constraints is.
#[test]
fn a_library_fanout_limit_gives_the_counts_of_the_uniquified_run() {
    use sc_db::{LibSet, LoadedLib};
    let reg = registry();
    let sdc = sdc_equal("");
    let mut lib = (*crate::synth_lower::sky130().libs[0].library).clone();
    lib.design_rules.max_fanout = Some(3.0);
    let set = LibSet::from_libraries(
        "tt",
        vec![LoadedLib {
            path: "sky130".to_owned(),
            digest: [0; 32],
            library: std::sync::Arc::new(lib),
        }],
    )
    .unwrap();
    let with_limit = |uniquified: bool| {
        let mut c = flow_libs(&reg, design(3, 4), &sdc, uniquified, set.clone());
        run(&reg, &mut c, "timing.drc")
    };
    let s = with_limit(false);
    let c = with_limit(true);
    assert!(c["fanout"]["violations"].as_u64().unwrap() > 0, "{c}");
    assert_eq!(counts(&s), counts(&c), "{s} {c}");
}

/// The clock net across a block carries its fanout too: the net of the clock port of the top has
/// the register pins of every block behind it, and the check of the clock nets gives the counts of
/// the uniquified run.
#[test]
fn a_fanout_limit_on_the_clock_nets_gives_the_counts_of_the_uniquified_run() {
    let reg = registry();
    let sdc = sdc_equal(FANOUT);
    let drc = |uniquified: bool| {
        let mut c = flow(&reg, design(3, 2), &sdc, uniquified);
        call(&reg, &mut c, "timing.drc", json!({"nets": "clock"})).unwrap()
    };
    let (s, c) = (drc(false), drc(true));
    // The clock net of the top drives 3 instances of 16 registers: over the limit only when the
    // block side counts.
    assert!(c["fanout"]["violations"].as_u64().unwrap() > 0, "{c}");
    assert_eq!(counts(&s), counts(&c), "{s} {c}");
    let top = unit(&s, "top")["fanout"]["violations"].as_u64().unwrap();
    assert!(top > 0, "{s}");
}

/// `adder(i)` with the output `z` the input `i` itself, and a chain of two instances in the top,
/// each net read by a gate of the top: a net that loops back through blocks.
fn feedthrough() -> (WordIr, WModuleId) {
    let mut ir = WordIr::new();
    let m = ir.add_module("adder").unwrap();
    let i = input(&mut ir, m, "a", 1);
    ir.add_op(
        m,
        OpSpec::Output {
            name: "z",
            value: i,
        },
        None,
        None,
    )
    .unwrap();
    let top = ir.add_module("top").unwrap();
    let clk = input(&mut ir, top, "clk", 1);
    let a = input(&mut ir, top, "a", 1);
    let mut x = a;
    for k in 0..2 {
        let name = format!("u{k}");
        let u = ir
            .add_op(
                top,
                OpSpec::Inst {
                    callee: m,
                    name: &name,
                    args: &[x],
                },
                None,
                None,
            )
            .unwrap();
        x = ValueId::new(ir.op_results(u).start);
        for l in 0..3 {
            let g = nary(&mut ir, top, OpKind::And, &[x, clk]);
            let out = format!("z{k}_{l}");
            ir.add_op(
                top,
                OpSpec::Output {
                    name: &out,
                    value: g,
                },
                None,
                None,
            )
            .unwrap();
        }
    }
    ir.add_op(
        top,
        OpSpec::Output {
            name: "y",
            value: x,
        },
        None,
        None,
    )
    .unwrap();
    (ir, top)
}

/// A net that goes through a block (its output is its input) and into the next one settles in
/// the exchange, and the fanout checks of the shared design are those of the uniquified one.
#[test]
fn a_net_through_blocks_settles_and_gives_the_counts_of_the_uniquified_run() {
    let reg = registry();
    let sdc = format!(
        "create_clock -name clk -period 1 [get_ports clk]\n\
         set_input_delay 0.1 -clock clk [get_ports a]\n\
         set_output_delay 0.1 -clock clk [all_outputs]\n{FANOUT}"
    );
    let mut shared = flow(&reg, feedthrough(), &sdc, false);
    let mut copies = flow(&reg, feedthrough(), &sdc, true);
    let s = run(&reg, &mut shared, "timing.drc");
    let c = run(&reg, &mut copies, "timing.drc");
    assert!(c["fanout"]["checked"].as_u64().unwrap() > 0, "{c}");
    assert_eq!(counts(&s), counts(&c), "{s} {c}");
    run(&reg, &mut shared, "timing.summary");
}

#[test]
fn one_and_eight_threads_give_the_same_output() {
    let reg = registry();
    let sdc = sdc_equal(CAP);
    let at = |n: usize| {
        sc_kernel::run_at(n, || {
            let mut c = flow(&reg, design(3, 4), &sdc, false);
            both(&reg, &mut c)
        })
        .unwrap()
    };
    assert_eq!(at(1), at(8));
}

/// A design with no shared module has no `units` and no bound: the output is that of every
/// design before the units.
#[test]
fn a_design_without_a_shared_module_has_no_units() {
    let reg = registry();
    let sdc = sdc_equal(CAP);
    let mut c = flow(&reg, design(1, 4), &sdc, false);
    let (sum, drc) = both(&reg, &mut c);
    assert!(
        drc.get("units").is_none() && drc.get("upper_bound").is_none(),
        "{drc}"
    );
    assert!(sum.get("scenarios").is_none(), "{sum}");
    assert!(drc["capacitance"]["checked"].as_u64().unwrap() > 0, "{drc}");
}

/// A design the exchange cannot carry is refused with the code of the exchange and the way out.
#[test]
fn a_buffered_net_model_refuses_the_units_with_the_hint() {
    let reg = registry();
    let mut c = flow(&reg, design(2, 0), &sdc_equal(""), false);
    c.env
        .knobs
        .insert("timing.buffered".into(), KnobValue::Str("on".into()));
    let e = fail(&reg, &mut c, "timing.summary", json!({}));
    assert_eq!(e.code().as_str(), "TIM0832", "{}", e.message);
    assert!(
        e.message
            .contains("run `synthesize -from uniquify -to uniquify` first"),
        "{}",
        e.message
    );
}

// The refusals of a shared module: the lease of the timer fails and the step is undone.

const SHARED: &str = "module leaf (input a, output y);\n  \
    sky130_fd_sc_hd__buf_1 b (.A(a), .X(y));\nendmodule\n\
    module top (input clk, input a, output z0, output z1);\n  \
    leaf u0 (.a(a), .y(z0));\n  leaf u1 (.a(a), .y(z1));\nendmodule\n";

/// A netlist with the module `leaf` used twice, as read, with a clock.
fn shared_netlist() -> (std::sync::Arc<Registry>, Ctx, tempfile::TempDir) {
    let dir = tempfile::tempdir().unwrap();
    let reg = registry();
    let mut c = crate::synth_check::ctx(&reg, None, true);
    let (v, s) = (dir.path().join("d.v"), dir.path().join("d.sdc"));
    std::fs::write(&v, SHARED).unwrap();
    std::fs::write(&s, "create_clock -name clk -period 10 [get_ports clk]\n").unwrap();
    crate::synth_check::call(&reg, &mut c, "io.read_verilog", json!({"files": [v]})).unwrap();
    crate::synth_check::call(&reg, &mut c, "io.read_sdc", json!({"files": [s]})).unwrap();
    (reg, c, dir)
}

/// The command ends with `DB0225` that names the shared module, leaves the
/// design at the epoch it had.
fn refused(reg: &Registry, c: &mut Ctx, id: &str, p: Value, module: &str) {
    let before = c.db.snapshot().epoch;
    let e = fail(reg, c, id, p);
    assert_eq!(e.code().as_str(), "DB0225", "{id}: {}", e.message);
    assert!(e.message.contains(module), "{id}: {}", e.message);
    assert_eq!(c.db.snapshot().epoch, before, "{id}");
}

fn phase(phase: &str) -> Value {
    json!({"phases": [phase]})
}

#[test]
fn the_design_rule_repair_refuses_a_shared_module_first() {
    let (reg, mut c, _d) = shared_netlist();
    refused(&reg, &mut c, "optimize", phase("design_rules"), "leaf");
}

#[test]
fn the_setup_repair_refuses_a_shared_module_first() {
    let (reg, mut c, _d) = shared_netlist();
    refused(&reg, &mut c, "optimize", phase("setup"), "leaf");
}

#[test]
fn the_restructure_refuses_a_shared_module_first() {
    let (reg, mut c, _d) = shared_netlist();
    refused(&reg, &mut c, "optimize", phase("restructure"), "leaf");
}

#[test]
fn the_rebuffer_refuses_a_shared_module_first() {
    let (reg, mut c, _d) = shared_netlist();
    refused(&reg, &mut c, "optimize", phase("rebuffer"), "leaf");
}

#[test]
fn the_buffer_removal_refuses_a_shared_module_first() {
    let (reg, mut c, _d) = shared_netlist();
    refused(&reg, &mut c, "optimize", phase("unbuffer"), "leaf");
}

#[test]
fn the_hold_repair_refuses_a_shared_module_first() {
    let (reg, mut c, _d) = shared_netlist();
    refused(&reg, &mut c, "optimize", phase("hold"), "leaf");
}

#[test]
fn the_area_recovery_refuses_a_shared_module_first() {
    let (reg, mut c, _d) = shared_netlist();
    refused(&reg, &mut c, "optimize", phase("recovery"), "leaf");
}

/// The scoped map leases the timer of a netlist with a shared module: it ends with the code of the
/// module and the design as it was.
#[test]
fn a_scoped_map_refuses_a_shared_module_first() {
    let reg = registry();
    let mut c = flow(&reg, design(2, 0), &sdc_equal(""), false);
    c.env
        .knobs
        .insert("map.scope".into(), KnobValue::Str("critical".into()));
    refused(&reg, &mut c, "map", json!({}), "adder");
}
