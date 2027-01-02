//! The ground truth of the adder selection against the flow's own commands: each candidate built
//! alone, mapped by the stage `map` and timed by `timing.summary` (`timing.delay_calc = correlate`,
//! no wire) with its operands at a profile of arrival times, the netlist timer, against the
//! direct mapper and timer calls of `BenchTruth`. The choice of the selection rule among the
//! pruned candidates must be the same, and so must each delay and area.
//! Needs `SC_SKY130_HD`.
#![allow(
    clippy::unwrap_used,
    clippy::cast_precision_loss,
    clippy::cast_possible_truncation,
    clippy::items_after_statements,
    reason = "test code; ps values"
)]

use std::fmt::Write as _;

use craft_api::knob::KnobValue;
use craft_db::Db;
use craft_kernel::Ctx;
use sc_opt::datapath::truth::BenchTruth;
use sc_synth::adders::{adder_module, pick};
use sc_synth::prefix::AdderArch;
use serde_json::json;

use super::synth_map::{registry, sky130};

/// The arrival of bit `i` of the operands in ps: a ramp of `span` stages of 55 ps.
fn arrival(profile: &str, i: usize, w: usize) -> (f64, f64) {
    let (fi, fw) = (i as f64, w as f64);
    let span = 55.0 * fw.log2().ceil();
    let ramp = fi / (fw - 1.0);
    match profile {
        "late_msb" => (span * ramp, span * ramp),
        "late_lsb" => (span * (1.0 - ramp), span * (1.0 - ramp)),
        "late_b" => (0.0, span),
        _ => (0.0, 0.0),
    }
}

/// The delay in ps of the latest output and the area of the candidate by the commands.
fn by_commands(arch: AdderArch, w: usize, arrive: &[(f64, f64)]) -> (f64, f64) {
    static REG: std::sync::OnceLock<std::sync::Arc<sc_app::Registry>> = std::sync::OnceLock::new();
    let reg = REG.get_or_init(registry);
    let libs = sky130();
    let (ir, ..) = adder_module(arch, w, false).unwrap();
    let mut c = Ctx::new(Db::new());
    let mut knobs = craft_api::knob::KnobValues::new();
    for k in reg.knobs() {
        knobs.insert(k.name.clone(), k.default.clone());
    }
    // The tests run the self-checks (`run.self_check` is off by default).
    knobs.insert(
        "run.self_check".into(),
        craft_api::knob::KnobValue::Bool(true),
    );
    knobs.insert(
        "timing.delay_calc".to_owned(),
        KnobValue::Str("correlate".to_owned()),
    );
    knobs.insert("timing.wire".to_owned(), KnobValue::Str("none".to_owned()));
    c.env.knobs = knobs;
    let inv = libs.cell("sky130_fd_sc_hd__inv_1").unwrap();
    let cap = libs
        .master(inv)
        .pins
        .iter()
        .find(|p| p.name == "A")
        .unwrap()
        .cap_ff;
    const PERIOD: f64 = 1.0e6;
    let mut sdc = format!(
        "set_units -time ps -capacitance fF\ncreate_clock -name clk -period {PERIOD}\nset_driving_cell -lib_cell sky130_fd_sc_hd__inv_1 -pin Y [all_inputs]\nset_load {} [all_outputs]\nset_output_delay 0 -clock clk [all_outputs]\n",
        4.0 * cap
    );
    for (i, (x, y)) in arrive.iter().enumerate() {
        let _ = writeln!(sdc, "set_input_delay {x} -clock clk [get_ports {{a[{i}]}}]");
        let _ = writeln!(sdc, "set_input_delay {y} -clock clk [get_ports {{b[{i}]}}]");
    }
    let (cmds, _) = sc_io::sdc::read(sdc.as_bytes(), "a.sdc").unwrap();
    let mut t = c.db.begin();
    t.set_libs(libs.clone()).unwrap();
    t.set_extension(std::sync::Arc::new(ir)).unwrap();
    t.add_constraints("a.sdc", "default", cmds).unwrap();
    let _ = t.commit("setup");
    let map = reg
        .command("synthesize")
        .unwrap()
        .run_json(&mut c, json!({"from": "map", "to": "map"}))
        .unwrap()["map"]
        .clone();
    let sum = reg
        .command("timing.summary")
        .unwrap()
        .run_json(&mut c, json!({}))
        .unwrap();
    let wns = sum["checks"][0]["total"]["wns"].as_f64().unwrap();
    (PERIOD - wns, map["area_um2"].as_f64().unwrap())
}

#[test]
fn the_selection_by_the_ground_truth_equals_the_commands_on_the_bench_cases() {
    let truth = BenchTruth::new(
        sky130(),
        &sc_synth::DontUse::default(),
        "sky130_fd_sc_hd__inv_1",
    )
    .unwrap();
    for w in [8usize, 16, 24] {
        for profile in ["flat", "late_msb", "late_lsb", "late_b"] {
            let arrive: Vec<(f64, f64)> = (0..w).map(|i| arrival(profile, i, w)).collect();
            let archs = AdderArch::pruned(w, 8);
            let mut theirs: Vec<(f64, f64)> = Vec::new();
            let mut ours: Vec<(f64, f64)> = Vec::new();
            for &a in &archs {
                theirs.push(by_commands(a, w, &arrive));
                // A required time far above every delay: the slack is the required time less
                // the latest arrival.
                let (slack, area) = truth.slack(a, w, &arrive, 1.0e6).unwrap();
                ours.push((1.0e6 - slack, area));
            }
            for (k, (t, o)) in theirs.iter().zip(&ours).enumerate() {
                assert!(
                    (t.0 - o.0).abs() < 0.5 && (t.1 - o.1).abs() < 1e-6,
                    "w {w} {profile} {}: commands {t:?}, truth {o:?}",
                    archs[k].name()
                );
            }
            // The pick of the selection rule at required times of the best delay and above.
            let best = theirs.iter().map(|t| t.0).fold(f64::INFINITY, f64::min);
            for factor in [1.0, 1.25, 1.6] {
                let req = best * factor;
                let ranks = |v: &[(f64, f64)]| -> Vec<(i64, f64)> {
                    v.iter()
                        .map(|&(d, a)| (((req - d) * 1000.0).round() as i64, a))
                        .collect()
                };
                assert_eq!(
                    pick(&ranks(&theirs)),
                    pick(&ranks(&ours)),
                    "w {w} {profile} at {factor}: commands {theirs:?}, truth {ours:?}"
                );
            }
        }
    }
}

#[test]
fn the_ground_truth_depends_on_the_arrivals_and_the_required_time() {
    let truth = BenchTruth::new(
        sky130(),
        &sc_synth::DontUse::default(),
        "sky130_fd_sc_hd__inv_1",
    )
    .unwrap();
    let w = 16;
    let flat: Vec<(f64, f64)> = vec![(0.0, 0.0); w];
    let late: Vec<(f64, f64)> = (0..w).map(|i| arrival("late_lsb", i, w)).collect();
    let a = AdderArch::KoggeStone;
    let (s0, _) = truth.slack(a, w, &flat, 5000.0).unwrap();
    let (s1, _) = truth.slack(a, w, &late, 5000.0).unwrap();
    let (s2, _) = truth.slack(a, w, &flat, 4000.0).unwrap();
    assert!(s1 < s0 - 20.0, "late operands cost slack: {s0} {s1}");
    assert!(
        (s0 - s2 - 1000.0).abs() < 0.01,
        "required time shifts the slack: {s0} {s2}"
    );
}

#[test]
fn a_region_with_one_output_is_timed() {
    // One output port of one bit: the constraints name it `o[0]`.
    let truth = BenchTruth::new(
        sky130(),
        &sc_synth::DontUse::default(),
        "sky130_fd_sc_hd__inv_1",
    )
    .unwrap();
    let w = 8;
    let flat: Vec<(f64, f64)> = vec![(0.0, 0.0); w];
    for want in [Some(7u32), None] {
        let (s, area) = truth
            .slack_of(AdderArch::BrentKung, w, &flat, 5000.0, &[want])
            .unwrap();
        assert!(s < 5000.0 && area > 0.0, "{want:?}: slack {s} area {area}");
    }
}

#[test]
fn a_candidate_mapped_once_ranks_as_one_mapped_for_each_profile() {
    let truth = BenchTruth::new(
        sky130(),
        &sc_synth::DontUse::default(),
        "sky130_fd_sc_hd__inv_1",
    )
    .unwrap();
    let w = 16;
    let profiles: Vec<Vec<(f64, f64)>> = ["flat", "late_msb", "late_lsb", "late_b"]
        .iter()
        .map(|p| (0..w).map(|i| arrival(p, i, w)).collect())
        .collect();
    for arch in AdderArch::pruned(w, 8) {
        let once = truth
            .slacks_mapped_once(arch, w, &profiles, 3000.0)
            .unwrap();
        assert_eq!(once.len(), profiles.len());
        // The fork path (map, fork, constraints, shared pack) against the first version: the
        // map, the constraints and the timer in one transaction.
        let single = truth
            .slacks_one_transaction(arch, w, &profiles, 3000.0)
            .unwrap();
        let bits = |v: &[(f64, f64)]| -> Vec<(u64, u64)> {
            v.iter().map(|x| (x.0.to_bits(), x.1.to_bits())).collect()
        };
        assert_eq!(bits(&once), bits(&single), "{}", arch.name());
        for (p, got) in profiles.iter().zip(&once) {
            let (s, a) = truth.slack(arch, w, p, 3000.0).unwrap();
            assert_eq!(
                (s.to_bits(), a.to_bits()),
                (got.0.to_bits(), got.1.to_bits()),
                "{}",
                arch.name()
            );
        }
        // The profiles differ, so the sharing does not give one answer to all of them.
        assert!(once.iter().any(|x| x.0.to_bits() != once[0].0.to_bits()));
    }
}
