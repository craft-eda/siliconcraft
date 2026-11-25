//! `synth.datapath`: the architecture of an adder region chosen from the times of a trial map
//! (needs `SC_SKY130_HD`).
#![allow(
    clippy::unwrap_used,
    clippy::many_single_char_names,
    reason = "test code; short names"
)]

use std::sync::Arc;

use sc_api::knob::KnobValue;
use sc_bit::{BitIr, Lit};
use sc_core::id::DpRegionId;
use sc_db::Role;
use sc_kernel::Ctx;
use serde_json::{Value, json};

use super::synth_map::{ctx, emitted, knob, registry, ripple_design, sky130};

fn sdc(period: u32) -> String {
    format!(
        "set_units -time ps -capacitance fF\ncreate_clock -name clk -period {period}\nset_input_delay 0 -clock clk [get_ports {{ci a* b*}}]\nset_output_delay 0 -clock clk [get_ports {{s* c16}}]\nset_load 2 [get_ports {{s* c16}}]\n"
    )
}

/// The 16-bit ripple adder as one marked adder region, with the constraints `sdc`.
fn marked(sdc: &str, tag: bool) -> Ctx {
    marked_as(sdc, tag, sc_synth::prefix::AdderArch::Ripple)
}

/// `marked` with the architecture `arch` stored in the record (the gates stay the ripple adder:
/// the step starts from the record).
fn marked_as(sdc: &str, tag: bool, arch: sc_synth::prefix::AdderArch) -> Ctx {
    let r0 = DpRegionId::new(0);
    let mut ir = BitIr::new();
    let m = ir.add_module("top");
    let ci = ir.add_input(m, "ci", 0).unwrap();
    let mut carry = ci;
    let mut roles: Vec<(Role, Lit)> = vec![(Role::Cin, ci)];
    let mut sums = Vec::new();
    let region = tag.then_some(r0);
    for i in 0..16u32 {
        let a = ir.add_input(m, &format!("a{i}"), 0).unwrap();
        let b = ir.add_input(m, &format!("b{i}"), 0).unwrap();
        roles.push((Role::A(i), a));
        roles.push((Role::B(i), b));
        let p = ir.xor(m, a, b, region).unwrap();
        let s = ir.xor(m, p, carry, region).unwrap();
        roles.push((Role::Sum(i), s));
        sums.push(s);
        let g = ir.and(m, a, b, region).unwrap();
        let t = ir.and(m, p, carry, region).unwrap();
        carry = ir.and(m, g.not(), t.not(), region).unwrap().not();
    }
    for (i, s) in sums.into_iter().enumerate() {
        ir.add_output(m, &format!("s{i}"), 0, s).unwrap();
    }
    ir.add_output(m, "c16", 0, carry).unwrap();
    roles.push((Role::Cout, carry));
    if tag {
        ir.set_arith_ports(m, r0, roles);
    }
    let reg = registry();
    let mut c = ctx(&reg, true, None);
    let mut t = c.db.begin();
    if tag {
        t.add_dp_region_with(
            "top.add0",
            sc_db::ArithRecord {
                kind: sc_db::ArithKind::Add,
                width: 16,
                parent: None,
                arch: arch.code(),
            },
        );
    }
    t.set_extension(Arc::new(ir)).unwrap();
    let (cmds, _) = sc_io::sdc::read(sdc.as_bytes(), "t.sdc").unwrap();
    t.add_constraints("t.sdc", "default", cmds).unwrap();
    let _ = t.commit("setup");
    c
}

fn datapath(c: &mut Ctx, threads: usize) -> Value {
    let reg = registry();
    sc_kernel::run_at(threads, || {
        reg.command("synth.datapath")
            .unwrap()
            .run_json(c, json!({}))
    })
    .unwrap()
    .unwrap_or_else(|e| panic!("{}: {}", e.code().as_str(), e.message))
}

fn bit(c: &Ctx) -> Arc<BitIr> {
    let snap = c.db.snapshot();
    Arc::new(snap.design.ext::<BitIr>(&sc_bit::BIT).unwrap().clone())
}

fn same_function(a: &BitIr, b: &BitIr) -> bool {
    use sc_check::{CheckOpts, check_comb, comb_cut, pair};
    let top = |x: &BitIr| {
        x.modules()
            .into_iter()
            .find(|m| x.module_name(*m) == "top")
            .unwrap()
    };
    let (ma, mb) = (top(a), top(b));
    let (ka, kb) = (sc_bit::name_key(a, ma), sc_bit::name_key(b, mb));
    let pairs = pair(&comb_cut(a, ma), &comb_cut(b, mb), &ka, &kb).unwrap();
    let opts = CheckOpts {
        sim_words: 4,
        budget: sc_sat::Budget::conflicts(2_000_000),
        escalation: 0,
        members: 1,
        local: false,
        seed: 5,
    };
    let mut solver = sc_sat::BatSolver::new();
    check_comb(
        (a, ma),
        (b, mb),
        &pairs,
        &opts,
        &mut solver,
        &sc_kernel::Job::default(),
    )
    .unwrap()
    .all_equal()
}

fn chosen(v: &Value, family: &str) -> u64 {
    v["by_family"][family].as_u64().unwrap_or(0)
}

#[test]
fn a_tight_period_rebuilds_the_ripple_adder_as_a_prefix_adder_with_the_same_function() {
    let mut c = marked(&sdc(400), true);
    let before = bit(&c);
    let out = datapath(&mut c, 1);
    assert_eq!(out["sites"], 1, "{out}");
    assert_eq!(out["chosen"], 1, "{out}");
    assert_eq!(chosen(&out, "ripple"), 0, "{out}");
    assert_eq!(out["trials"], 2, "{out}");
    assert!(out["timed"].as_u64().unwrap() > 1, "{out}");
    let after = bit(&c);
    assert!(same_function(&before, &after));
    assert!(!before.content_eq(&after));
    // The record carries the choice, and a second run starts from it.
    assert_ne!(
        arch_of(&c),
        sc_synth::prefix::AdderArch::Ripple.code(),
        "{out}"
    );
    let epoch = c.db.history_state().applied;
    let again = datapath(&mut c, 1);
    assert_eq!(again["chosen"], 0, "{again}");
    assert_eq!(again["undone"], 0, "{again}");
    assert_eq!(c.db.history_state().applied, epoch);
}

fn arch_of(c: &Ctx) -> u32 {
    let snap = c.db.snapshot();
    snap.design
        .dp_regions
        .record(DpRegionId::new(0))
        .unwrap()
        .arch
}

#[test]
fn a_loose_period_keeps_the_smallest_adder_it_has_and_changes_nothing() {
    let mut c = marked(&sdc(100_000), true);
    let epoch = c.db.history_state().applied;
    let out = datapath(&mut c, 1);
    assert_eq!(out["sites"], 1, "{out}");
    assert_eq!(
        (out["chosen"].as_u64(), out["kept"].as_u64()),
        (Some(0), Some(1)),
        "{out}"
    );
    assert_eq!(chosen(&out, "ripple"), 1, "{out}");
    assert_eq!(out["undone"], 0, "{out}");
    assert_eq!(c.db.history_state().applied, epoch);
}

#[test]
fn the_choice_and_the_bit_ir_are_the_same_at_any_thread_count() {
    let mut one = marked(&sdc(400), true);
    let mut four = marked(&sdc(400), true);
    let o1 = datapath(&mut one, 1);
    let o4 = datapath(&mut four, 4);
    assert_eq!(o1, o4);
    assert!(bit(&one).content_eq(&bit(&four)));
}

#[test]
fn no_adder_region_leaves_the_design_and_the_epoch_as_they_were() {
    let reg = registry();
    let mut c = super::synth_map::sdc_ctx(&reg, ripple_design(), &sdc(400));
    let epoch = c.db.history_state().applied;
    let out = datapath(&mut c, 1);
    assert_eq!(out["regions"], 0, "{out}");
    assert_eq!(out["chosen"], 0, "{out}");
    assert_eq!(c.db.history_state().applied, epoch);
}

#[test]
fn with_the_knob_off_the_step_changes_nothing() {
    let mut c = marked(&sdc(400), true);
    knob(&mut c, "datapath.select", KnobValue::Bool(false));
    let epoch = c.db.history_state().applied;
    let out = datapath(&mut c, 1);
    assert_eq!(out["enabled"], false, "{out}");
    assert_eq!(c.db.history_state().applied, epoch);
}

#[test]
fn a_region_whose_inner_gate_is_read_by_a_port_is_left_and_noted() {
    let mut c = marked(&sdc(400), true);
    // A port that reads a carry gate of the region breaks its boundary.
    {
        let snap = c.db.snapshot();
        let mut ir = snap.design.ext::<BitIr>(&sc_bit::BIT).unwrap().clone();
        let m = ir.modules()[0];
        let inner = ir
            .nodes_of(m)
            .into_iter()
            .find(|n| {
                ir.node_dp_region(*n).is_some()
                    && !ir
                        .arith_ports(m, DpRegionId::new(0))
                        .iter()
                        .any(|p| p.1.node() == *n)
            })
            .unwrap();
        ir.add_output(m, "leak", 0, Lit::new(inner, false)).unwrap();
        let mut t = c.db.begin();
        t.set_extension(Arc::new(ir)).unwrap();
        let _ = t.commit("leak");
    }
    let out = datapath(&mut c, 1);
    assert_eq!(out["sites"], 0, "{out}");
    assert_eq!(out["skipped"]["read_from_outside"], 1, "{out}");
    let seen: Vec<String> = emitted(&mut c)
        .iter()
        .map(|d| d.code().as_str().to_owned())
        .collect();
    assert!(seen.iter().any(|x| x == "SYN1402"), "{seen:?}");
    let _ = sky130();
}

#[test]
fn a_region_keeps_its_architecture_when_the_gain_is_below_the_error_of_the_estimate() {
    use sc_synth::prefix::AdderArch;
    // The error of the estimate is 2.2 ns (`ESTIMATE_ERROR_FS`).
    // Area recovery: Kogge-Stone is stored and the ripple adder would meet 7 ns, but by well
    // under the error, so the region keeps Kogge-Stone; at a loose period it moves to ripple.
    let mut c = marked_as(&sdc(7000), true, AdderArch::KoggeStone);
    let out = datapath(&mut c, 1);
    assert_eq!(out["chosen"], 0, "{out}");
    assert_eq!(arch_of(&c), AdderArch::KoggeStone.code(), "{out}");
    let mut c = marked_as(&sdc(100_000), true, AdderArch::KoggeStone);
    let out = datapath(&mut c, 1);
    assert_eq!(out["chosen"], 1, "{out}");
    assert_eq!(arch_of(&c), AdderArch::Ripple.code(), "{out}");
    // Speed-up: every candidate misses 300 ps and the best of them beats Brent-Kung by far less
    // than the error, so Brent-Kung stays.
    let mut c = marked_as(&sdc(300), true, AdderArch::BrentKung);
    let out = datapath(&mut c, 1);
    assert_eq!(out["chosen"], 0, "{out}");
    assert_eq!(arch_of(&c), AdderArch::BrentKung.code(), "{out}");
}
