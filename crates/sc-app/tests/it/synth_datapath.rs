//! The stage `datapath`: the architecture of an adder region chosen from the times of a trial map
//! (needs `SC_SKY130_HD`).
#![allow(
    clippy::unwrap_used,
    clippy::many_single_char_names,
    reason = "test code; short names"
)]

use std::sync::Arc;

use craft_api::knob::KnobValue;
use craft_bit::{BitIr, Lit};
use craft_core::id::DpRegionId;
use craft_db::Role;
use craft_kernel::Ctx;
use serde_json::{Value, json};

use super::synth_map::{ctx, emitted, knob, registry, ripple_design, sky130};

fn sdc(period: u32) -> String {
    format!(
        "set_units -time ps -capacitance fF\ncreate_clock -name clk -period {period}\nset_input_delay 0 -clock clk [get_ports {{ci a* b*}}]\nset_output_delay 0 -clock clk [get_ports {{s* c16}}]\nset_load 2 [get_ports {{s* c16}}]\n"
    )
}

/// The 16-bit ripple adder as one marked adder region, with the constraints `sdc`.
fn marked(sdc: &str, tag: bool) -> Ctx {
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
            craft_db::ArithRecord {
                kind: craft_db::ArithKind::Add,
                width: 16,
                parent: None,
                // The ripple adder it is.
                arch: sc_synth::prefix::AdderArch::Ripple.code(),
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
    craft_kernel::run_at(threads, || {
        crate::synth_check::stage(&reg, c, "datapath", json!({}))
    })
    .unwrap()
    .unwrap_or_else(|e| panic!("{}: {}", e.code().as_str(), e.message))
}

fn bit(c: &Ctx) -> Arc<BitIr> {
    let snap = c.db.snapshot();
    Arc::new(snap.design.ext::<BitIr>(&craft_bit::BIT).unwrap().clone())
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
    let (ka, kb) = (craft_bit::name_key(a, ma), craft_bit::name_key(b, mb));
    let pairs = pair(&comb_cut(a, ma), &comb_cut(b, mb), &ka, &kb).unwrap();
    let opts = CheckOpts {
        sim_words: 4,
        budget: craft_sat::Budget::conflicts(2_000_000),
        escalation: 0,
        members: 1,
        local: false,
        seed: 5,
    };
    let mut solver = craft_sat::BatSolver::new();
    check_comb(
        (a, ma),
        (b, mb),
        &pairs,
        &opts,
        &mut solver,
        &craft_kernel::Job::default(),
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
    assert_eq!(out["trials"], 1, "{out}");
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

/// A stored serial adder with slack to spare stays: the serial adder is a candidate, and the
/// region keeps the margin with it.
#[test]
fn a_loose_period_keeps_a_stored_serial_adder() {
    let mut c = marked(&sdc(100_000), true);
    let out = datapath(&mut c, 1);
    assert_eq!(
        (out["chosen"].as_u64(), out["kept"].as_u64()),
        (Some(0), Some(1)),
        "{out}"
    );
    let r = &out["report"][0];
    assert_eq!(r["base"], "ripple", "{out}");
    assert_eq!(r["chosen"], "ripple", "{out}");
    assert_eq!(r["status"], "kept", "{out}");
    assert_eq!(out["serial_sites"], 1, "{out}");
    assert_eq!(out["serial_held"], 0, "{out}");
    assert_eq!(out["serial_margin_ps"], 20_000.0, "{out}");
    let cands = r["candidates"].as_array().unwrap();
    assert_eq!(cands.last().unwrap()["arch"], "ripple", "{out}");
}

#[test]
fn with_the_serial_adder_off_a_loose_period_rebuilds_a_stored_ripple_adder_to_the_smallest_prefix_adder()
 {
    let mut c = marked(&sdc(100_000), true);
    knob(&mut c, "datapath.serial", KnobValue::Bool(false));
    let out = datapath(&mut c, 1);
    assert_eq!(out["sites"], 1, "{out}");
    assert_eq!(
        (out["chosen"].as_u64(), out["kept"].as_u64()),
        (Some(1), Some(0)),
        "{out}"
    );
    assert_eq!(chosen(&out, "ripple"), 0, "{out}");
    assert_eq!(chosen(&out, "brent_kung"), 1, "{out}");
    let r = &out["report"][0];
    assert_eq!(r["base"], "ripple", "{out}");
    assert_eq!(r["chosen"], "brent_kung", "{out}");
    assert_eq!(out["undone"], 0, "{out}");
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
        let mut ir = snap.design.ext::<BitIr>(&craft_bit::BIT).unwrap().clone();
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

fn list(c: &mut Ctx, k: &str, v: &[&str]) {
    knob(
        c,
        k,
        KnobValue::List(v.iter().map(|s| (*s).to_owned()).collect()),
    );
}

fn datapath_error(c: &mut Ctx) -> (String, String) {
    let reg = registry();
    let epoch = c.db.history_state().applied;
    let e = crate::synth_check::stage(&reg, c, "datapath", json!({})).unwrap_err();
    assert_eq!(
        c.db.history_state().applied,
        epoch,
        "the design is as it was"
    );
    (e.code().as_str().to_owned(), e.message)
}

/// A port reads a carry gate of the region: its boundary is no longer intact.
fn leak(c: &mut Ctx) {
    let snap = c.db.snapshot();
    let mut ir = snap.design.ext::<BitIr>(&craft_bit::BIT).unwrap().clone();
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

#[test]
fn the_report_gives_each_region_its_times_candidates_and_choice() {
    let mut c = marked(&sdc(400), true);
    let out = datapath(&mut c, 1);
    let r = &out["report"];
    assert_eq!(r.as_array().unwrap().len(), 1, "{out}");
    let r = &r[0];
    assert_eq!(r["region"], "top.add0", "{out}");
    assert_eq!(r["width"], 16, "{out}");
    assert_eq!(r["status"], "chosen", "{out}");
    assert_eq!(r["base"], "ripple", "{out}");
    assert_ne!(r["chosen"], "ripple", "{out}");
    assert!(r["skip"].is_null(), "{out}");
    let cands = r["candidates"].as_array().unwrap();
    assert_eq!(cands.len() as u64, out["timed"].as_u64().unwrap(), "{out}");
    for x in cands {
        assert!(x["area_um2"].as_f64().unwrap() > 0.0, "{x}");
        assert!(x["slack_ps"].as_f64().is_some(), "{x}");
    }
    for key in ["operand_arrival", "result_required"] {
        let p = &r[key];
        let (lo, hi, sp) = (
            p["min"].as_f64().unwrap(),
            p["max"].as_f64().unwrap(),
            p["spread"].as_f64().unwrap(),
        );
        assert!(lo <= hi && (hi - lo - sp).abs() < 1e-9, "{key}: {p}");
    }
    // The inputs arrive at 0, the results are required within the period (400 ps).
    assert_eq!(r["operand_arrival"]["max"], 0.0, "{out}");
    let req = r["result_required"]["max"].as_f64().unwrap();
    assert!(req > 0.0 && req <= 400.0, "{out}");
}

#[test]
fn a_region_that_is_left_as_lowered_is_reported_with_its_reason() {
    let mut c = marked(&sdc(400), true);
    leak(&mut c);
    let out = datapath(&mut c, 1);
    let r = &out["report"][0];
    assert_eq!(r["region"], "top.add0", "{out}");
    assert_eq!(r["status"], "skipped", "{out}");
    assert_eq!(r["skip"], "read_from_outside", "{out}");
    assert_eq!(r["width"], 16, "{out}");
    assert!(r["candidates"].as_array().unwrap().is_empty(), "{out}");
}

#[test]
fn force_takes_an_architecture_the_ranking_would_not_and_keeps_the_function() {
    let mut c = marked(&sdc(100_000), true);
    let before = bit(&c);
    list(&mut c, "datapath.force", &["top.add0=kogge_stone"]);
    let out = datapath(&mut c, 1);
    assert_eq!(
        (out["chosen"].as_u64(), out["undone"].as_u64()),
        (Some(1), Some(0)),
        "{out}"
    );
    let r = &out["report"][0];
    assert_eq!(r["status"], "forced", "{out}");
    assert_eq!(r["chosen"], "kogge_stone", "{out}");
    assert_eq!(r["base"], "ripple", "{out}");
    assert_eq!(
        arch_of(&c),
        sc_synth::prefix::AdderArch::KoggeStone.code(),
        "{out}"
    );
    assert!(same_function(&before, &bit(&c)));
    // The same period with no force and no serial adder takes the smallest prefix adder.
    let mut d = marked(&sdc(100_000), true);
    knob(&mut d, "datapath.serial", KnobValue::Bool(false));
    let free = datapath(&mut d, 1);
    assert_eq!(free["report"][0]["chosen"], "brent_kung", "{free}");
}

#[test]
fn a_forced_slower_adder_is_not_put_back_by_the_judgement() {
    // A forced architecture stays as forced at a tight period (the ripple adder of the region
    // is the architecture it has; the judgement of deeper picks is tested on its own in
    // `sc-opt`).
    let mut c = marked(&sdc(400), true);
    list(&mut c, "datapath.force", &["top.add0=brent_kung"]);
    let out = datapath(&mut c, 1);
    assert_eq!(out["undone"], 0, "{out}");
    assert_eq!(out["report"][0]["chosen"], "brent_kung", "{out}");
    assert_eq!(arch_of(&c), sc_synth::prefix::AdderArch::BrentKung.code());
}

#[test]
fn exclude_keeps_the_region_as_it_is_and_still_reports_its_times() {
    let mut c = marked(&sdc(400), true);
    list(&mut c, "datapath.exclude", &["top.add0"]);
    let epoch = c.db.history_state().applied;
    let out = datapath(&mut c, 1);
    assert_eq!(
        (out["sites"].as_u64(), out["chosen"].as_u64()),
        (Some(1), Some(0)),
        "{out}"
    );
    assert_eq!(out["timed"], 0, "{out}");
    assert_eq!(
        arch_of(&c),
        sc_synth::prefix::AdderArch::Ripple.code(),
        "{out}"
    );
    assert_eq!(c.db.history_state().applied, epoch);
    let r = &out["report"][0];
    assert_eq!(r["status"], "excluded", "{out}");
    assert_eq!(r["chosen"], "ripple", "{out}");
    assert!(r["candidates"].as_array().unwrap().is_empty(), "{out}");
    assert!(r["operand_arrival"]["max"].is_number(), "{out}");
    assert!(r["result_required"]["max"].is_number(), "{out}");
}

#[test]
fn a_bad_entry_names_its_code_and_the_design_is_as_it_was() {
    let cases: [(&str, &[&str], &str, &str); 7] = [
        (
            "datapath.force",
            &["top.add0"],
            "SYN1408",
            "not `<region>=<architecture>`",
        ),
        ("datapath.force", &["=ripple"], "SYN1408", "=ripple"),
        (
            "datapath.exclude",
            &["top.add0=ripple"],
            "SYN1408",
            "not a region name",
        ),
        (
            "datapath.force",
            &["top.nope=ripple"],
            "SYN1409",
            "top.add0",
        ),
        ("datapath.exclude", &["top.nope"], "SYN1409", "top.nope"),
        (
            "datapath.force",
            &["top.add0=wallace"],
            "SYN1410",
            "kogge_stone",
        ),
        (
            "datapath.force",
            &["top.add0=ripple", "top.add0=sklansky"],
            "SYN1412",
            "twice",
        ),
    ];
    for (knob_name, v, code, text) in cases {
        let mut c = marked(&sdc(400), true);
        list(&mut c, knob_name, v);
        let (got, msg) = datapath_error(&mut c);
        assert_eq!(got, code, "{v:?}: {msg}");
        assert!(msg.contains(text), "{v:?}: {msg}");
    }
    let mut c = marked(&sdc(400), true);
    list(&mut c, "datapath.force", &["top.add0=ripple"]);
    list(&mut c, "datapath.exclude", &["top.add0"]);
    assert_eq!(datapath_error(&mut c).0, "SYN1412");
    let mut c = marked(&sdc(400), true);
    leak(&mut c);
    list(&mut c, "datapath.exclude", &["top.add0"]);
    let (code, msg) = datapath_error(&mut c);
    assert_eq!(code, "SYN1411", "{msg}");
    assert!(msg.contains("read_from_outside"), "{msg}");
}

/// The marked adder mapped, floorplanned and placed with the flow's own commands.
fn placed(period: u32) -> Ctx {
    let mut c = marked(&sdc(period), true);
    knob(&mut c, "run.self_check", KnobValue::Bool(false));
    knob(&mut c, "place.timing.enabled", KnobValue::Bool(false));
    let reg = registry();
    crate::synth_check::stage(&reg, &mut c, "map", json!({}))
        .unwrap_or_else(|e| panic!("map: {}: {}", e.code().as_str(), e.message));
    let steps = [
        (
            "floorplan.init",
            json!({
                "utilisation": 0.5, "aspect_ratio": 1.0, "core_margin_um": 2.0,
                "site": "unithd", "io_layers_horizontal": ["met3"],
                "io_layers_vertical": ["met2"],
            }),
        ),
        ("place.global", json!({"init": "center"})),
        ("place.legalize", json!({"scope": "all"})),
    ];
    for (cmd, params) in steps {
        crate::synth_check::call(&reg, &mut c, cmd, params)
            .unwrap_or_else(|e| panic!("{cmd}: {}: {}", e.code().as_str(), e.message));
    }
    c
}

fn region_rows(c: &mut Ctx) -> Vec<sc_cmd_timing::regions::RegionRow> {
    let snap = c.db.snapshot();
    sc_cmd_timing::regions::read_snapshot(c, &snap).unwrap()
}

#[test]
fn the_placed_readout_gives_a_region_its_cells_area_and_result_slack() {
    let mut tight = placed(400);
    let rows = region_rows(&mut tight);
    assert_eq!(rows.len(), 1, "{rows:?}");
    let r = &rows[0];
    assert_eq!(
        (r.region.as_str(), r.kind.as_str(), r.width),
        ("top.add0", "add", 16)
    );
    assert_eq!(r.unread, 0, "{r:?}");
    // The cells and the area are those of the instances that carry the tag.
    let snap = tight.db.snapshot();
    let d = &snap.design;
    let libs = d.libs.as_deref().unwrap();
    let (mut n, mut area) = (0u64, 0.0f64);
    for i in 0..d.insts.len() {
        if *d.insts.alive.get(i)
            && d.insts.dp_region_of(craft_core::id::InstId::new(i)) == Some(DpRegionId::new(0))
            && let craft_db::MasterRef::LibCell(m) = *d.insts.master.get(i)
        {
            n += 1;
            area += libs.master(m).area_um2.unwrap();
        }
    }
    assert!(n >= 16, "{n}");
    assert_eq!(r.cells, n);
    assert!((r.area_um2 - area).abs() < 1e-9 && area > 0.0);
    let (op, sl) = (
        r.operand_arrival.as_ref().unwrap(),
        r.result_slack.as_ref().unwrap(),
    );
    assert!(op.min <= op.max && sl.min <= sl.max, "{r:?}");
    // The slack follows the period: 99.6 ns more required time is 99.6 ns more slack.
    let mut loose = placed(100_000);
    let l = region_rows(&mut loose);
    let ls = l[0].result_slack.as_ref().unwrap();
    assert!(
        ls.min - sl.min > 90_000.0 && ls.min - sl.min < 100_000.0,
        "tight {sl:?} loose {ls:?}"
    );
}

#[test]
fn with_the_serial_adder_off_no_candidate_of_the_ranking_is_the_ripple_adder() {
    let mut c = marked(&sdc(100_000), true);
    knob(&mut c, "datapath.serial", KnobValue::Bool(false));
    let out = datapath(&mut c, 1);
    let cands = out["report"][0]["candidates"].as_array().unwrap();
    assert!(!cands.is_empty(), "{out}");
    assert!(cands.iter().all(|x| x["arch"] != "ripple"), "{out}");
}

/// What the analysis manager did with `name`, zero for a type it never saw.
fn stats(c: &Ctx, name: &str) -> craft_kernel::Stats {
    c.env
        .analyses
        .stats()
        .into_iter()
        .find(|(n, _)| *n == name)
        .map(|(_, s)| s)
        .unwrap_or_default()
}

/// The trial map leases its timer view from the manager and drops it once its times are read,
/// so the step holds none after it.
#[test]
fn the_trial_map_leases_its_timer_view_and_drops_it_after_its_times_are_read() {
    let mut c = marked(&sdc(400), true);
    let out = datapath(&mut c, 1);
    assert_eq!(out["trials"], 1, "{out}");
    let s = stats(&c, "timing");
    assert_eq!(s.builds, 1, "{s:?}");
    assert!(
        !c.env.analyses.held().contains(&"timing"),
        "{:?}",
        c.env.analyses.held()
    );
}

/// The trial maps are timed in the gain regime, which fixes `timing.buffered`: a value given for
/// it is the note `APP1439` once for the trial map (the rounds of the timing remap of the trial
/// raise the notes of its timer view).
#[test]
fn a_given_timing_buffered_is_app1439_for_the_trial_map() {
    let mut c = marked(&sdc(400), true);
    knob(&mut c, "timing.buffered", KnobValue::Str("on".into()));
    c.env.knobs.mark_given("timing.buffered");
    let _ = emitted(&mut c);
    let out = datapath(&mut c, 1);
    assert_eq!(out["trials"], 1, "{out}");
    let notes: Vec<String> = emitted(&mut c)
        .into_iter()
        .filter(|d| d.code().as_str() == "APP1439")
        .map(|d| d.message)
        .collect();
    let one = "the step times with the model `m1`, which fixes `timing.buffered` at \"off\"; the value `on` given for the step is not used";
    assert_eq!(notes, [one]);
}

/// A step that fails after it leased a timer view leaves none behind.
#[test]
fn a_failed_step_drops_the_timer_view_of_its_trial() {
    let mut c = marked(&sdc(400), true);
    let mut budget = 2_000_u64;
    let reg = registry();
    loop {
        c.env.job = craft_kernel::Job::new(Some(budget));
        let r = crate::synth_check::stage(&reg, &mut c, "datapath", json!({}));
        match r {
            Ok(_) => break,
            Err(_) => {
                assert!(
                    !c.env.analyses.held().contains(&"timing"),
                    "budget {budget}: {:?}",
                    c.env.analyses.held()
                );
            }
        }
        budget += budget / 2;
        assert!(budget < 1 << 40, "the step never finished");
    }
}
