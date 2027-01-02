//! The stage `remap` of `synthesize`: the round loop of the critical remap, the gain sizing and the area remap
//! (needs `SC_SKY130_HD`).
#![allow(
    clippy::unwrap_used,
    clippy::many_single_char_names,
    reason = "test code; short names"
)]

use std::sync::Arc;

use craft_api::knob::KnobValue;
use craft_core::id::{InstId, NetId};
use craft_db::{MasterRef, Txn};
use craft_kernel::Ctx;
use sc_synth::rewrite::{Armed, Hooks};
use serde_json::{Value, json};

use super::synth_map::{
    call, ctx, emitted, insts, knob, registry, ripple_and_ha, ripple_design, sdc_ctx,
    shared_design, sky130,
};
use crate::common::{StreamLog, live_to};

fn ripple_sdc(period: u32) -> String {
    format!(
        "set_units -time ps -capacitance fF\ncreate_clock -name clk -period {period}\nset_input_delay 0 -clock clk [get_ports {{ci a* b*}}]\nset_output_delay 0 -clock clk [get_ports {{s* c16}}]\nset_load 2 [get_ports {{s* c16}}]\n"
    )
}

/// The 16-bit ripple adder mapped by the area map.
fn mapped(period: u32) -> Ctx {
    let reg = registry();
    let mut c = sdc_ctx(&reg, ripple_design(), &ripple_sdc(period));
    call(&reg, &mut c).unwrap();
    knob(&mut c, "opt.remap_timing.enabled", KnobValue::Bool(true));
    c
}

fn remap(c: &mut Ctx) -> Value {
    remap_with(c, 1)
}

fn remap_with(c: &mut Ctx, threads: usize) -> Value {
    remap_hooked(c, threads, || None)
}

/// The command at `threads` threads, with `hooks` run first on the thread that runs the command
/// (the faults of `Hooks` belong to a thread); the guard it returns lives for the run.
fn remap_hooked(
    c: &mut Ctx,
    threads: usize,
    hooks: impl FnOnce() -> Option<Armed> + Send,
) -> Value {
    let reg = registry();
    craft_kernel::run_at(threads, || {
        let _fault = hooks();
        crate::synth_check::stage(&reg, c, "remap", json!({}))
    })
    .unwrap()
    .unwrap_or_else(|e| panic!("{}: {}", e.code().as_str(), e.message))
}

fn codes(c: &mut Ctx) -> Vec<String> {
    emitted(c)
        .iter()
        .map(|d| d.code().as_str().to_owned())
        .collect()
}

fn applied(c: &Ctx) -> usize {
    c.db.history_state().applied
}

fn wns(v: &Value) -> f64 {
    v.as_f64().unwrap()
}

#[test]
fn a_round_that_improves_the_worst_slack_is_kept() {
    let mut c = mapped(300);
    let out = remap(&mut c);
    assert!(out["kept_rounds"].as_u64().unwrap() >= 1, "{out}");
    assert!(
        wns(&out["end"]["wns_ps"]) > wns(&out["start"]["wns_ps"]),
        "{out}"
    );
}

/// The 16-bit ripple adder under `period` with its carry-in held at 0 by case analysis: the
/// timer has the net of `ci` as a constant, and the first stage reads it.
fn mapped_with_constant(period: u32) -> Ctx {
    let reg = registry();
    let sdc = format!("{}set_case_analysis 0 [get_ports ci]\n", ripple_sdc(period));
    let mut c = sdc_ctx(&reg, ripple_design(), &sdc);
    call(&reg, &mut c).unwrap();
    knob(&mut c, "opt.remap_timing.enabled", KnobValue::Bool(true));
    c
}

/// The cells that read the net `net` of `c` on an input pin, with their masters, by instance.
fn readers_of(c: &Ctx, net: &str) -> Vec<(InstId, String)> {
    let snap = c.db.snapshot();
    let d = &snap.design;
    let libs = d.libs.as_deref().unwrap();
    let mut out = Vec::new();
    for i in 0..d.insts.len() {
        let id = InstId::new(i);
        if !d.insts.is_alive(id) {
            continue;
        }
        let reads = d.pins_of(id).into_iter().any(|p| {
            c.db.name(*d.pins.port.get(p.raw())) != "Y"
                && d.pins
                    .net
                    .get(p.raw())
                    .is_some_and(|n| d.net_name(n) == net)
        });
        if let (true, MasterRef::LibCell(m)) = (reads, *d.insts.master.get(i)) {
            out.push((id, libs.master(m).name.clone()));
        }
    }
    out
}

#[test]
fn the_gates_around_a_constant_net_stay_and_the_rest_is_remapped_without_a_rebuild() {
    // `ci` is held at 0 by case analysis. The net is never folded and an edit on it would build
    // the timer again, so the gates that read it are out of every round; the regions grow from
    // the other gates, and the remap is not stopped (it was, at once, with `OPT0085`).
    let mut c = mapped_with_constant(300);
    let before = readers_of(&c, "ci");
    assert_ne!(before.len(), 0);
    let out = remap(&mut c);
    assert!(out["constant_gates"].as_u64().unwrap() >= 1, "{out}");
    assert!(out["kept_rounds"].as_u64().unwrap() >= 1, "{out}");
    assert_ne!(out["stop"], "no_gate", "{out}");
    assert!(
        wns(&out["end"]["wns_ps"]) > wns(&out["start"]["wns_ps"]),
        "{out}"
    );
    // The timer was never built again.
    assert_eq!(out["timer_rebuilds"], json!({}), "{out}");
    // The readers of the case-analysis net are the cells they were (the net is a free leaf,
    // no logic is folded by it); they may only have grown.
    let after = readers_of(&c, "ci");
    let ids = |v: &[(InstId, String)]| v.iter().map(|x| x.0).collect::<Vec<_>>();
    assert_eq!(ids(&before), ids(&after), "{out}");
    // The region checks of the rounds passed (`SYN0429` fails the command).
}

#[test]
fn a_region_whose_cover_reads_a_constant_is_cut_smaller_and_the_round_goes_on() {
    // The cover of a large region of `ibex.minimal` at a tight target ties a pin of a cell (an
    // `o2bb2ai` with a constant pin, an `a21o` with a pin at 1), which the splice leaves to the
    // tie insertion: the region is left as it is. Here the hook makes every region of more than
    // 8 gates read a constant: the one region of the adder is left, the round has no region, the
    // regions are cut smaller and the round goes on with the small ones.
    let mut c = mapped(300);
    let out = remap_hooked(&mut c, 1, || Some(Hooks::constant_cover_above(8)));
    assert_ne!(out["stop"], "no_gate", "{out}");
    assert!(out["kept_rounds"].as_u64().unwrap() >= 1, "{out}");
    assert!(
        wns(&out["end"]["wns_ps"]) > wns(&out["start"]["wns_ps"]),
        "{out}"
    );
    assert!(out["rounds"][0]["found"].as_u64().unwrap() > 1, "{out}");
}

#[test]
fn the_default_relax_spends_less_area_than_per_output_for_the_same_slack_goal() {
    // `map.relax = slack` relaxes every output of a region with a miss by the worst slack of the
    // best arrivals of the region, so the outputs that the delay cover could do faster give area
    // back up to that slack; `per_output` delay-maps each of them to its own best arrival.
    let area_and_wns = |relax: Option<&str>| {
        let mut c = mapped(300);
        if let Some(r) = relax {
            knob(&mut c, "map.relax", KnobValue::Str(r.to_owned()));
        }
        let out = remap(&mut c);
        (
            wns(&out["end"]["area_um2"]),
            wns(&out["end"]["wns_ps"]),
            out,
        )
    };
    let (area_default, wns_default, out) = area_and_wns(None);
    let (area_slack, _, _) = area_and_wns(Some("slack"));
    let (area_per_output, _, _) = area_and_wns(Some("per_output"));
    assert!(out["kept_rounds"].as_u64().unwrap() >= 1, "{out}");
    assert!(wns_default > wns(&out["start"]["wns_ps"]), "{out}");
    assert_eq!(
        area_default.to_bits(),
        area_slack.to_bits(),
        "slack is the default"
    );
    assert!(
        area_default < area_per_output,
        "slack {area_default} per_output {area_per_output}"
    );
}

#[test]
fn a_round_that_does_not_improve_is_undone_with_opt0080() {
    let mut c = mapped(300);
    knob(&mut c, "opt.remap_timing.rounds", KnobValue::Int(8));
    knob(
        &mut c,
        "opt.remap_timing.area_remap",
        KnobValue::Bool(false),
    );
    let start = c.db.snapshot().design;
    let out = remap(&mut c);
    assert_eq!(out["stop"], "no_gain", "{out}");
    // The round with no gain is undone and so is the one round on twice the band that follows
    // it (`opt.remap_timing.widen` is 1), which gains nothing either.
    assert_eq!(out["undone_rounds"], 2, "{out}");
    let kept = out["kept_rounds"].as_i64().unwrap();
    let rounds = out["rounds"].as_array().unwrap();
    assert_eq!(rounds.len(), usize::try_from(kept).unwrap() + 2, "{out}");
    for r in &rounds[rounds.len() - 2..] {
        assert_eq!(r["kept"], false, "{out}");
    }
    let notes = emitted(&mut c);
    let of = |code: &str| -> Vec<&str> {
        notes
            .iter()
            .filter(|d| d.code().as_str() == code)
            .map(|d| d.message.as_str())
            .collect()
    };
    // Each undone round has its `OPT0080`, and the first is followed by the wider round.
    assert_eq!(of("OPT0080").len(), 2, "{:?}", of("OPT0080"));
    let wider = of("OPT0241");
    assert_eq!(wider.len(), 1, "{wider:?}");
    assert!(
        wider[0].starts_with(&format!("round {} of the remap was undone; ", kept + 1))
            && wider[0].ends_with("the next round reads 2 times the critical band"),
        "{}",
        wider[0]
    );
    // The design is the one after the last kept round: the same command stopped there by its
    // round limit gives the same netlist and the same number of applied groups.
    let mut d = mapped(300);
    knob(&mut d, "opt.remap_timing.rounds", KnobValue::Int(kept));
    knob(
        &mut d,
        "opt.remap_timing.area_remap",
        KnobValue::Bool(false),
    );
    remap(&mut d);
    assert!(c.db.snapshot().design.content_eq(&d.db.snapshot().design));
    assert_eq!(applied(&c), applied(&d));
    assert!(!c.db.snapshot().design.content_eq(&start));
}

#[test]
fn a_met_design_is_unchanged_with_opt0081() {
    let mut c = mapped(1_000_000);
    let before = c.db.snapshot();
    let n = applied(&c);
    let out = remap(&mut c);
    assert_eq!(out["stop"], "met", "{out}");
    assert_eq!(out["kept_rounds"], 0, "{out}");
    assert!(before.design.content_eq(&c.db.snapshot().design));
    assert_eq!(applied(&c), n);
    assert!(codes(&mut c).contains(&"OPT0081".to_owned()));
}

#[test]
fn the_round_limit_ends_the_loop_with_opt0082() {
    let mut c = mapped(300);
    knob(&mut c, "opt.remap_timing.rounds", KnobValue::Int(1));
    let out = remap(&mut c);
    assert_eq!(out["kept_rounds"], 1, "{out}");
    assert_eq!(out["stop"], "limit", "{out}");
    assert!(codes(&mut c).contains(&"OPT0082".to_owned()));
}

/// The half adder on the inputs `ha_a` and `ha_b`: instance, name and master.
fn slack_ha(c: &Ctx) -> Option<(u32, String, String)> {
    let snap = c.db.snapshot();
    let d = &snap.design;
    insts(c).into_iter().find(|i| {
        i.2.ends_with("__ha_1")
            && d.pins_of(InstId::new(i.0)).iter().any(|p| {
                d.pins
                    .net
                    .get(p.raw())
                    .is_some_and(|n| d.net_name(n) == "ha_a")
            })
    })
}

#[test]
fn the_area_remap_never_touches_a_half_adder_and_never_worsens_the_worst_slack() {
    let reg = registry();
    let sdc = format!(
        "{}set_input_delay 0 -clock clk [get_ports {{ha_a ha_b}}]\nset_output_delay -2000 -clock clk [get_ports {{hc hs}}]\nset_load 2 [get_ports {{hc hs}}]\n",
        ripple_sdc(300)
    );
    let mut c = sdc_ctx(&reg, ripple_and_ha(), &sdc);
    call(&reg, &mut c).unwrap();
    knob(&mut c, "opt.remap_timing.enabled", KnobValue::Bool(true));
    let slack_chain = slack_ha(&c);
    assert!(slack_chain.is_some(), "{:?}", insts(&c));
    let out = remap(&mut c);
    assert!(out["kept_rounds"].as_u64().unwrap() >= 1, "{out}");
    assert!(out["area_remap"].is_object(), "{out}");
    assert_eq!(slack_ha(&c), slack_chain);
    let rounds = out["rounds"].as_array().unwrap();
    let last = wns(&rounds.last().unwrap()["after"]["wns_ps"]);
    assert!(wns(&out["end"]["wns_ps"]) >= last, "{out}");
}

#[test]
fn no_constrained_endpoint_is_opt0086() {
    let reg = registry();
    let mut c = ctx(&reg, true, Some(ripple_design()));
    call(&reg, &mut c).unwrap();
    knob(&mut c, "opt.remap_timing.enabled", KnobValue::Bool(true));
    let before = c.db.snapshot();
    let log = Arc::new(StreamLog::default());
    c.env.live = live_to(&reg, "s", "synthesize", &log);
    let _s = c.env.live.step_span().entered();
    let out = remap(&mut c);
    assert_eq!(out["stop"], "no_slack", "{out}");
    assert!(before.design.content_eq(&c.db.snapshot().design));
    assert!(codes(&mut c).contains(&"OPT0086".to_owned()));
    let (rows, stops, _) = log.loop_events("remap_timing.iter");
    assert!(rows.is_empty() && stops.is_empty());
}

#[test]
fn a_shared_module_stops_with_db0225() {
    let reg = registry();
    let sdc = "set_units -time ps -capacitance fF\ncreate_clock -name clk -period 300 [get_ports clk]\nset_input_delay 0 -clock clk [get_ports {a* b*}]\nset_output_delay 0 -clock clk [get_ports y*]\n";
    let mut c = sdc_ctx(&reg, shared_design(), sdc);
    call(&reg, &mut c).unwrap();
    knob(&mut c, "opt.remap_timing.enabled", KnobValue::Bool(true));
    let err = crate::synth_check::stage(&reg, &mut c, "remap", json!({})).unwrap_err();
    assert_eq!(err.code().as_str(), "DB0225", "{}", err.message);
    assert!(
        err.message.contains("is instantiated more than once")
            && err.message.ends_with(
                "run `design.flatten`, or `synthesize -from uniquify -to uniquify`, first"
            ),
        "{}",
        err.message
    );
}

#[test]
fn a_failing_region_check_in_round_2_undoes_every_round() {
    let mut c = mapped(300);
    knob(&mut c, "opt.remap_timing.rounds", KnobValue::Int(8));
    let start = c.db.snapshot();
    let n = applied(&c);
    let reg = registry();
    let log = Arc::new(StreamLog::default());
    c.env.live = live_to(&reg, "s", "synthesize", &log);
    let _s = c.env.live.step_span().entered();
    let fault = Hooks::corrupt_from_round(2);
    let err = crate::synth_check::stage(&reg, &mut c, "remap", json!({})).unwrap_err();
    drop(fault);
    assert_eq!(err.code().as_str(), "SYN0429", "{}", err.message);
    assert!(start.design.content_eq(&c.db.snapshot().design));
    assert_eq!(applied(&c), n);
    // The baseline and the kept round 1 were sent; the failure stops the loop with `failed`.
    let (rows, stops, _) = log.loop_events("remap_timing.iter");
    assert_eq!(rows.iter().map(|r| r.0).collect::<Vec<_>>(), [0, 1]);
    assert_eq!(stops, ["failed"]);
}

#[test]
fn a_failure_in_round_1_stops_after_the_baseline_row() {
    let mut c = mapped(300);
    knob(&mut c, "opt.remap_timing.rounds", KnobValue::Int(8));
    let reg = registry();
    let log = Arc::new(StreamLog::default());
    c.env.live = live_to(&reg, "s", "synthesize", &log);
    let _s = c.env.live.step_span().entered();
    let fault = Hooks::corrupt_from_round(1);
    let err = crate::synth_check::stage(&reg, &mut c, "remap", json!({})).unwrap_err();
    drop(fault);
    assert_eq!(err.code().as_str(), "SYN0429", "{}", err.message);
    let (rows, stops, _) = log.loop_events("remap_timing.iter");
    assert_eq!(rows.len(), 1);
    assert_eq!(stops, ["failed"]);
}

#[test]
fn disabled_does_nothing() {
    let mut c = mapped(300);
    knob(&mut c, "opt.remap_timing.enabled", KnobValue::Bool(false));
    let before = c.db.snapshot();
    let n = applied(&c);
    let reg = registry();
    let log = Arc::new(StreamLog::default());
    c.env.live = live_to(&reg, "s", "synthesize", &log);
    let _s = c.env.live.step_span().entered();
    let out = remap(&mut c);
    assert_eq!(out["enabled"], false, "{out}");
    assert!(before.design.content_eq(&c.db.snapshot().design));
    assert_eq!(applied(&c), n);
    assert_eq!(
        log.loop_events("remap_timing.iter").0,
        Vec::<(u32, Vec<f64>)>::new()
    );
}

#[test]
fn the_rows_have_a_baseline_a_row_per_round_an_area_row_and_one_stop() {
    let mut c = mapped(300);
    let reg = registry();
    let log = Arc::new(StreamLog::default());
    c.env.live = live_to(&reg, "s", "synthesize", &log);
    let _s = c.env.live.step_span().entered();
    let out = remap(&mut c);
    let kind = craft_api::progress::remap_timing_iter();
    let (rows, stops, _) = log.loop_events(kind.name);
    assert_eq!(rows[0].0, 0, "the first row is the start");
    for (_, v) in &rows {
        assert!(craft_api::progress::check_row(kind, v), "{v:?}");
    }
    let rounds = out["rounds"].as_array().unwrap().len();
    // The area remap has a row when it spliced a region; one whose covers are all no smaller
    // than their cells makes no edit and has none.
    let area = usize::from(
        out["area_remap"]["regions_kept"]
            .as_u64()
            .is_some_and(|k| k > 0),
    );
    // The baseline, a row per round and the area row; an end row repeats the last iteration
    // when the figures at the end are not those of the last row.
    assert!(rows.len() >= 1 + rounds + area, "{rows:?}");
    assert!(rows.len() <= 2 + rounds + area, "{rows:?}");
    for w in rows.windows(2) {
        assert!(w[1].0 == w[0].0 + 1 || w[1].0 == w[0].0, "{rows:?}");
    }
    assert_eq!(stops.len(), 1, "{stops:?}");
    assert_eq!(stops[0], out["stop"].as_str().unwrap());
}

#[test]
fn the_loop_is_the_same_at_any_thread_count() {
    let run = |threads: usize| {
        let mut c = mapped(300);
        let out = remap_with(&mut c, threads);
        (out.to_string(), insts(&c))
    };
    let one = run(1);
    assert_eq!(run(8), one);
}

#[test]
fn rounds_rebuild_nothing() {
    let mut c = mapped(300);
    let out = remap(&mut c);
    assert!(out["kept_rounds"].as_u64().unwrap() >= 1, "{out}");
    assert_eq!(out["table_rebuilds"], 0, "{out}");
    assert_eq!(out["timer_rebuilds"], json!({}), "{out}");
}

/// `g0 = nand2_1(a, b)` drives `n` inverters `s<k>` (not gates: they are the sinks of the
/// region) that drive the outputs `y<k>`, with the output delay `delay`.
fn fanout_ctx(n: usize, nand: &str, period: f64) -> Ctx {
    fanout_named(n, nand, period, "s")
}

/// As [`fanout_ctx`] with the sink inverters named `<sink>0`, `<sink>1` and so on: a name of
/// the form `g<k>` makes them gates of the regions.
fn fanout_named(n: usize, nand: &str, period: f64, sink: &str) -> Ctx {
    let reg = registry();
    let mut c = ctx(&reg, true, None);
    let libs = sky130();
    let cell = |name: &str| libs.cell(&format!("sky130_fd_sc_hd__{name}")).unwrap();
    let mut t = c.db.begin();
    let top = t.add_module("top");
    t.set_top(Some(top)).unwrap();
    let net = |t: &mut Txn<'_>, name: &str, port: Option<craft_db::PortDir>| -> NetId {
        let x = t.add_net(craft_db::ROOT_SCOPE, name, top).unwrap();
        if let Some(d) = port {
            let p = t.add_port(top, name, None, d).unwrap();
            t.connect_port(p, Some(x)).unwrap();
        }
        x
    };
    let a = net(&mut t, "a", Some(craft_db::PortDir::Input));
    let b = net(&mut t, "b", Some(craft_db::PortDir::Input));
    let m = net(&mut t, "m", None);
    let put = |t: &mut Txn<'_>, name: &str, c: &str, pins: &[(&str, NetId)]| {
        let i = t
            .add_inst(craft_db::ROOT_SCOPE, name, top, MasterRef::LibCell(cell(c)))
            .unwrap();
        for &(p, x) in pins {
            let pin = t.add_pin(i, p).unwrap();
            t.connect(pin, Some(x)).unwrap();
        }
        i
    };
    put(&mut t, "g0", nand, &[("A", a), ("B", b), ("Y", m)]);
    for k in 0..n {
        let y = net(&mut t, &format!("y{k}"), Some(craft_db::PortDir::Output));
        put(
            &mut t,
            &format!("{sink}{k}"),
            "inv_4",
            &[("A", m), ("Y", y)],
        );
    }
    let sdc = format!(
        "set_units -time ps -capacitance fF\ncreate_clock -name v -period {period}\nset_input_delay 0 -clock v [get_ports {{a b}}]\nset_output_delay 0 -clock v [get_ports y*]\nset_load 1 [get_ports y*]\n"
    );
    let (cmds, _) = sc_io::sdc::read(sdc.as_bytes(), "t.sdc").unwrap();
    t.add_constraints("t.sdc", "default", cmds).unwrap();
    let _ = t.commit("fanout");
    knob(&mut c, "opt.remap_timing.enabled", KnobValue::Bool(true));
    knob(
        &mut c,
        "opt.remap_timing.area_remap",
        KnobValue::Bool(false),
    );
    c
}

/// The worst slack of the M1 timer view, in ps.
fn m1_wns(c: &Ctx) -> f64 {
    let mut p_t = sc_timing::Timing::new(&c.db, &c.env).unwrap();
    let p = p_t.gain(&c.db, &c.env).unwrap();
    p.figures().unwrap().wns_ps.unwrap()
}

#[test]
fn only_the_larger_drive_meets_the_required_time() {
    let libs = sky130();
    let cap = |name: &str| {
        libs.master(libs.cell(&format!("sky130_fd_sc_hd__{name}")).unwrap())
            .pins
            .iter()
            .filter(|p| p.direction == craft_db::library::PinDirection::Input && p.cap_ff > 0.0)
            .map(|p| p.cap_ff)
            .fold(f64::INFINITY, f64::min)
    };
    // By hand from the Liberty capacitances: 4 sinks load the net, and the first member of the
    // family (in area order) whose gain on that load is at most the target 4 is the pick.
    let load = 4.0 * cap("inv_4");
    let family = ["nand2_1", "nand2_2", "nand2_4", "nand2_8"];
    let want = family
        .iter()
        .find(|n| load / cap(n) <= 4.0)
        .unwrap_or(&"nand2_8");
    assert_ne!(*want, "nand2_1", "the fixture needs a larger drive");
    // The required time: between the worst slack of the weak driver and of the pick, both at a
    // period of 1000 ps (the same netlist with the master made by hand).
    let small = m1_wns(&fanout_ctx(4, "nand2_1", 1000.0));
    let big = m1_wns(&fanout_ctx(4, want, 1000.0));
    assert!(small < big, "small {small}, big {big}");
    let period = 1000.0 - f64::midpoint(small, big);
    assert!(m1_wns(&fanout_ctx(4, "nand2_1", period)) < 0.0);
    assert!(m1_wns(&fanout_ctx(4, want, period)) > 0.0);
    let mut c = fanout_ctx(4, "nand2_1", period);
    let out = remap(&mut c);
    let g0 = c.db.snapshot().design.insts.master.get(0).to_owned();
    let MasterRef::LibCell(m) = g0 else {
        panic!("a cell")
    };
    // The sizing takes the pick; the recovery may give back a size where the slack allows. The
    // gate is larger than the weak driver, no larger than the pick, and the design is met.
    let area = |n: &str| {
        libs.master(libs.cell(&format!("sky130_fd_sc_hd__{n}")).unwrap())
            .area_um2
            .unwrap()
    };
    assert!(libs.master(m).area_um2.unwrap() > area("nand2_1"), "{out}");
    assert!(libs.master(m).area_um2.unwrap() <= area(want), "{out}");
    assert!(wns(&out["end"]["wns_ps"]) > 0.0, "{out}");
    assert!(out["kept_rounds"].as_u64().unwrap() >= 1, "{out}");
    assert!(out["rounds"][0]["resized"].as_u64().unwrap() >= 1, "{out}");
}

/// The master name of instance `g0` of `c`.
fn master_of_g0(c: &Ctx) -> String {
    let snap = c.db.snapshot();
    let MasterRef::LibCell(m) = *snap.design.insts.master.get(0) else {
        panic!("a cell")
    };
    snap.design.libs.as_deref().unwrap().master(m).name.clone()
}

/// The remap family: the gate `g0` with the keep flag (no constraint at all) is not resized or
/// remapped by the stage `remap` of `synthesize`, with its note; the same design without the flag resizes it.
#[test]
fn a_kept_gate_is_left_as_it_is_by_the_remap() {
    let big = m1_wns(&fanout_ctx(4, "nand2_8", 1000.0));
    let period = 1000.0 - big - 20.0;
    let mut free = fanout_ctx(4, "nand2_1", period);
    remap(&mut free);
    assert_ne!(master_of_g0(&free), "sky130_fd_sc_hd__nand2_1");
    let mut c = fanout_ctx(4, "nand2_1", period);
    let mut t = c.db.begin();
    t.set_inst_keep(InstId::new(0), true).unwrap();
    let _ = t.commit("keep g0");
    let _ = emitted(&mut c);
    let out = remap(&mut c);
    assert_eq!(master_of_g0(&c), "sky130_fd_sc_hd__nand2_1", "{out}");
    assert_eq!(out["rounds"][0]["resized"], 0, "{out}");
}

#[test]
fn a_sized_region_is_not_spliced_again_and_keeps_its_instances() {
    // 4 sinks need the larger drive of the gate; the period leaves the worst slack at -20 ps
    // with it, so a second round is made.
    let big = m1_wns(&fanout_ctx(4, "nand2_8", 1000.0));
    let period = 1000.0 - big - 20.0;
    let run = |rounds: i64| {
        let mut c = fanout_ctx(4, "nand2_1", period);
        knob(&mut c, "opt.remap_timing.rounds", KnobValue::Int(rounds));
        let out = remap(&mut c);
        let notes: Vec<(String, String)> = emitted(&mut c)
            .iter()
            .map(|d| (d.code().as_str().to_owned(), d.message.clone()))
            .collect();
        (out, insts(&c), master_of_g0(&c), notes)
    };
    let (one, insts_one, master, _) = run(1);
    assert_eq!(one["kept_rounds"], 1, "{one}");
    assert_ne!(master, "sky130_fd_sc_hd__nand2_1", "{one}");
    let (many, insts_many, _, notes) = run(8);
    // The second round finds the cells it would make already there: no splice, nothing to
    // size. The third round reads twice the band (`OPT0241`), finds the same, and the rounds
    // end with `OPT0085` instead of making and undoing a copy.
    assert_eq!(many["stop"], "no_gate", "{many}");
    // Each round that made no edit is stored, not kept, with what the scope found.
    let rounds = many["rounds"].as_array().unwrap();
    assert_eq!(rounds.len(), 3, "{many}");
    for r in &rounds[1..] {
        assert_eq!(r["kept"], false, "{many}");
        assert_eq!(r["found"], 1, "{many}");
        assert_eq!(r["unchanged"], 1, "{many}");
        assert_eq!(r["created"], 0, "{many}");
        assert_eq!(r["resized"], 0, "{many}");
    }
    assert_eq!(many["kept_rounds"], 1, "{many}");
    assert_eq!(many["undone_rounds"], 0, "{many}");
    assert_eq!(insts_many, insts_one);
    let of = |code: &str| -> Vec<&str> {
        notes
            .iter()
            .filter(|n| n.0 == code)
            .map(|n| n.1.as_str())
            .collect()
    };
    let no_edit = "made no edit: every one of 1 regions has the cells its cover gives and no cell needs another size";
    assert_eq!(
        of("OPT0241"),
        [format!(
            "round 2 of the remap {no_edit}; the worst slack is -20.000 ps and the next round reads 2 times the critical band"
        )]
    );
    assert_eq!(
        of("OPT0085"),
        [format!("round 3 of the remap {no_edit}; the rounds end")]
    );
    // With `opt.remap_timing.widen = 0` the rounds end on the second round.
    let mut c = fanout_ctx(4, "nand2_1", period);
    knob(&mut c, "opt.remap_timing.rounds", KnobValue::Int(8));
    knob(&mut c, "opt.remap_timing.widen", KnobValue::Int(0));
    let narrow = remap(&mut c);
    assert_eq!(narrow["stop"], "no_gate", "{narrow}");
    assert_eq!(narrow["rounds"].as_array().unwrap().len(), 2, "{narrow}");
    assert!(!codes(&mut c).contains(&"OPT0241".to_owned()));
    assert_eq!(insts(&c), insts_one);
}

#[test]
fn a_region_left_as_it_is_only_grows() {
    // `g0` is a `nand2_4` that drives one small pin: its pick is a smaller drive, which the
    // regions that are left as they are never take.
    let mut c = fanout_ctx(1, "nand2_4", 40.0);
    assert!(m1_wns(&c) < 0.0);
    let out = remap(&mut c);
    assert_eq!(out["stop"], "no_gate", "{out}");
    assert_eq!(out["kept_rounds"], 0, "{out}");
    // The first round and the round on twice the band that follows it.
    let rounds = out["rounds"].as_array().unwrap();
    assert_eq!(rounds.len(), 2, "{out}");
    for r in rounds {
        assert_eq!(r["kept"], false, "{out}");
        assert_eq!(r["found"], 1, "{out}");
        assert_eq!(r["resized"], 0, "{out}");
    }
    assert_eq!(master_of_g0(&c), "sky130_fd_sc_hd__nand2_4", "{out}");
    // The note says the last round made no edit.
    let notes = emitted(&mut c);
    let n = notes
        .iter()
        .find(|d| d.code().as_str() == "OPT0085")
        .expect("OPT0085");
    assert!(
        n.message
            .starts_with("round 2 of the remap made no edit: every one of 1 regions"),
        "{}",
        n.message
    );
}

#[test]
fn the_stops_of_the_loop_say_what_they_mean() {
    let kind = craft_api::progress::remap_timing_iter();
    let text = |code: &str| kind.stops.iter().find(|s| s.code == code).unwrap().text;
    assert_eq!(text("met"), "the worst slack is met");
    assert_eq!(text("no_gate"), "a round made no edit");
}

#[test]
fn a_round_reports_the_figures_after_the_remap_alone() {
    let mut c = mapped(300);
    knob(&mut c, "opt.remap_timing.rounds", KnobValue::Int(1));
    knob(
        &mut c,
        "opt.remap_timing.area_remap",
        KnobValue::Bool(false),
    );
    let before = applied(&c);
    let out = remap(&mut c);
    let round = &out["rounds"][0];
    assert_eq!(round["kept"], true, "{out}");
    assert!(round["replaced"].as_u64().unwrap() > 0, "{out}");
    assert!(round["resized"].as_u64().unwrap() > 0, "{out}");
    // The remap alone changes the worst slack and the area, and the sizing changes them again.
    let (start, remap_only, after) = (&out["start"], &round["after_remap"], &round["after"]);
    assert_ne!(remap_only["wns_ps"], start["wns_ps"], "{out}");
    assert_ne!(remap_only["wns_ps"], after["wns_ps"], "{out}");
    assert_ne!(remap_only["area_um2"], start["area_um2"], "{out}");
    assert_ne!(remap_only["area_um2"], after["area_um2"], "{out}");
    // The round is the remap, the sizing and the passes of the recovery: with the commits after
    // the remap taken back, the design is the one the figures describe, by a fresh timer and by
    // its cells.
    for _ in 0..applied(&c) - before - 1 {
        c.db.undo().unwrap();
    }
    assert_eq!(
        wns(&remap_only["wns_ps"]).to_bits(),
        m1_wns(&c).to_bits(),
        "{out}"
    );
    assert!(
        (wns(&remap_only["area_um2"]) - area_of(&c)).abs() < 1e-6,
        "{out}"
    );
}

/// The cell area of the live leaf cells of `c` in um^2.
fn area_of(c: &Ctx) -> f64 {
    let snap = c.db.snapshot();
    let d = &snap.design;
    let libs = d.libs.as_deref().unwrap();
    (0..d.insts.len())
        .map(InstId::new)
        .filter(|&i| d.insts.is_alive(i))
        .map(|i| match *d.insts.master.get(i.raw()) {
            MasterRef::LibCell(m) => libs.master(m).area_um2.unwrap_or(0.0),
            MasterRef::Module(_) => 0.0,
        })
        .sum()
}

#[test]
fn the_area_of_the_figures_is_the_area_of_the_design_after_every_round() {
    let full = {
        let mut c = mapped(300);
        knob(&mut c, "opt.remap_timing.rounds", KnobValue::Int(8));
        knob(
            &mut c,
            "opt.remap_timing.area_remap",
            KnobValue::Bool(false),
        );
        remap(&mut c)
    };
    let kept = full["kept_rounds"].as_u64().unwrap();
    assert!(kept >= 1, "{full}");
    assert!(
        full["rounds"]
            .as_array()
            .unwrap()
            .iter()
            .any(|r| r["resized"].as_u64().unwrap() > 0),
        "the fixture sizes cells: {full}"
    );
    for k in 1..=kept {
        let mut c = mapped(300);
        knob(
            &mut c,
            "opt.remap_timing.rounds",
            KnobValue::Int(i64::try_from(k).unwrap()),
        );
        knob(
            &mut c,
            "opt.remap_timing.area_remap",
            KnobValue::Bool(false),
        );
        let out = remap(&mut c);
        let want = area_of(&c);
        let round = wns(&out["rounds"][usize::try_from(k - 1).unwrap()]["after"]["area_um2"]);
        assert!((round - want).abs() < 1e-6, "round {k}: {round} vs {want}");
        assert!((wns(&out["end"]["area_um2"]) - want).abs() < 1e-6, "{out}");
    }
    // With the area remap the end is the area of the design as well.
    let mut c = mapped(300);
    let out = remap(&mut c);
    let want = area_of(&c);
    assert!((wns(&out["end"]["area_um2"]) - want).abs() < 1e-6, "{out}");
}

#[test]
fn an_area_remap_of_a_met_design_that_stays_met_is_kept() {
    // The rounds make the design met; the area remap saves area and the design stays met. (The
    // rule that a met design may spend slack is the unit test of `area_kept`: on this design
    // the area remap gives slack back.)
    let mut c = mapped(3500);
    let out = remap(&mut c);
    assert_eq!(out["stop"], "met", "{out}");
    let area = &out["area_remap"];
    assert_eq!(area["kept"], true, "{out}");
    assert!(area["area_delta_um2"].as_f64().unwrap() < 0.0, "{out}");
    let rounds = out["rounds"].as_array().unwrap();
    let round = &rounds.last().unwrap()["after"];
    assert!(wns(&out["end"]["wns_ps"]) >= 0.0, "{out}");
    assert!(
        wns(&out["end"]["area_um2"]) < wns(&round["area_um2"]),
        "{out}"
    );
    assert!((wns(&out["end"]["area_um2"]) - area_of(&c)).abs() < 1e-6);
    assert!(!codes(&mut c).contains(&"OPT0083".to_owned()));
}

/// `g1 = nand2_1(a, c)` drives `g0` and 12 sinks `r<k>` (outputs `z<k>`, plenty of slack);
/// `g0 = nand2_1(n1, b)` drives 12 sinks `s<k>` (outputs `y<k>`); `b` arrives at 900 ps, so the
/// path through `g0` is critical and the one through `g1` is not.
fn two_drivers_ctx(period: f64, leaf: Option<&str>, r_sinks: usize, s_sinks: usize) -> Ctx {
    two_drivers_ctx_with(period, leaf, r_sinks, s_sinks, "")
}

/// [`two_drivers_ctx`] with `extra` lines added to the constraint file.
fn two_drivers_ctx_with(
    period: f64,
    leaf: Option<&str>,
    r_sinks: usize,
    s_sinks: usize,
    extra: &str,
) -> Ctx {
    let reg = registry();
    let mut c = ctx(&reg, true, None);
    let libs = sky130();
    let cell = |name: &str| libs.cell(&format!("sky130_fd_sc_hd__{name}")).unwrap();
    let mut t = c.db.begin();
    let top = t.add_module("top");
    t.set_top(Some(top)).unwrap();
    let net = |t: &mut Txn<'_>, name: &str, port: Option<craft_db::PortDir>| -> NetId {
        let x = t.add_net(craft_db::ROOT_SCOPE, name, top).unwrap();
        if let Some(d) = port {
            let p = t.add_port(top, name, None, d).unwrap();
            t.connect_port(p, Some(x)).unwrap();
        }
        x
    };
    let a = net(&mut t, "a", Some(craft_db::PortDir::Input));
    let b = net(&mut t, "b", Some(craft_db::PortDir::Input));
    let cc = net(&mut t, "c", Some(craft_db::PortDir::Input));
    let n1 = net(&mut t, "n1", None);
    let m = net(&mut t, "m", None);
    let put = |t: &mut Txn<'_>, name: &str, c: &str, pins: &[(&str, NetId)]| {
        let i = t
            .add_inst(craft_db::ROOT_SCOPE, name, top, MasterRef::LibCell(cell(c)))
            .unwrap();
        for &(p, x) in pins {
            let pin = t.add_pin(i, p).unwrap();
            t.connect(pin, Some(x)).unwrap();
        }
        i
    };
    put(&mut t, "g0", "nand2_1", &[("A", n1), ("B", b), ("Y", m)]);
    // With `leaf`, a gate of that cell outside the region of `g0` (one level of fan-in) drives
    // `g1`: the driver of a leaf net, which only grows.
    let a1 = if let Some(cell) = leaf {
        let n9 = net(&mut t, "n9", None);
        put(&mut t, "g9", cell, &[("A", a), ("B", cc), ("Y", n9)]);
        // Sinks of the leaf net outside the regions: its driver has to grow to carry them.
        for k in 0..4 {
            let o = net(&mut t, &format!("l{k}"), Some(craft_db::PortDir::Output));
            put(&mut t, &format!("q{k}"), "inv_4", &[("A", n9), ("Y", o)]);
        }
        n9
    } else {
        a
    };
    put(&mut t, "g1", "nand2_1", &[("A", a1), ("B", cc), ("Y", n1)]);
    for k in 0..s_sinks {
        let y = net(&mut t, &format!("y{k}"), Some(craft_db::PortDir::Output));
        put(&mut t, &format!("s{k}"), "inv_4", &[("A", m), ("Y", y)]);
    }
    for k in 0..r_sinks {
        let z = net(&mut t, &format!("z{k}"), Some(craft_db::PortDir::Output));
        put(&mut t, &format!("r{k}"), "inv_4", &[("A", n1), ("Y", z)]);
    }
    let sdc = format!(
        "set_units -time ps -capacitance fF\ncreate_clock -name v -period {period}\nset_input_delay 0 -clock v [get_ports {{a c}}]\nset_input_delay 900 -clock v [get_ports b]\nset_output_delay 0 -clock v [get_ports {{y* z*}}]\nset_load 1 [get_ports {{y* z*}}]\n{extra}"
    );
    let (cmds, _) = sc_io::sdc::read(sdc.as_bytes(), "t.sdc").unwrap();
    t.add_constraints("t.sdc", "default", cmds).unwrap();
    let _ = t.commit("two drivers");
    knob(&mut c, "opt.remap_timing.enabled", KnobValue::Bool(true));
    knob(
        &mut c,
        "opt.remap_timing.area_remap",
        KnobValue::Bool(false),
    );
    c
}

/// The cell that drives the net `net` of `c` (by its `Y` pin).
fn driver_id(c: &Ctx, net: &str) -> InstId {
    let snap = c.db.snapshot();
    let d = &snap.design;
    for i in 0..d.insts.len() {
        let id = InstId::new(i);
        if !d.insts.is_alive(id) {
            continue;
        }
        for p in d.pins_of(id) {
            if c.db.name(*d.pins.port.get(p.raw())) == "Y"
                && d.pins
                    .net
                    .get(p.raw())
                    .is_some_and(|n| d.net_name(n) == net)
            {
                return id;
            }
        }
    }
    panic!("no driver of {net}");
}

/// The master name of the cell that drives the net `net` of `c`.
fn driver_of(c: &Ctx, net: &str) -> String {
    let snap = c.db.snapshot();
    let MasterRef::LibCell(m) = *snap.design.insts.master.get(driver_id(c, net).raw()) else {
        panic!("a cell")
    };
    snap.design.libs.as_deref().unwrap().master(m).name.clone()
}

#[test]
fn the_recovery_refuses_a_smaller_cell_that_slows_the_critical_path_through_the_merged_slew() {
    let mut c = two_drivers_ctx(1000.0, None, 4, 6);
    assert!(m1_wns(&c) < 0.0);
    knob(&mut c, "opt.remap_timing.rounds", KnobValue::Int(1));
    let out = remap(&mut c);
    let round = &out["rounds"][0];
    assert_eq!(round["kept"], true, "{out}");
    // The sizing makes both drivers larger. `g1` has slack and its net is no tree, but a
    // smaller `g1` has a slower output, and the slew of `g0` is the worse of its two inputs
    // (the plane has the input slew in it), so the critical path through `g0` would get
    // slower: the recovery refuses and `g1` keeps the size of the sizing.
    assert!(round["resized"].as_u64().unwrap() >= 2, "{out}");
    assert_eq!(round["recovered"], 0, "{out}");
    assert_eq!(driver_of(&c, "n1"), "sky130_fd_sc_hd__nand2_8", "{out}");
    assert_eq!(driver_of(&c, "m"), "sky130_fd_sc_hd__nand2_8", "{out}");
    // The figures are the design's: the area of the cells and the worst slack of a fresh timer.
    let end_wns = m1_wns(&c);
    assert!(
        (wns(&out["end"]["area_um2"]) - area_of(&c)).abs() < 1e-6,
        "{out}"
    );
    assert_eq!(
        wns(&out["end"]["wns_ps"]).to_bits(),
        end_wns.to_bits(),
        "{out}"
    );
    // The worst slack is that of the design with the larger `g1` the sizing made: put it back
    // by hand and read a fresh timer.
    let g1 = driver_id(&c, "n1");
    let big = {
        let snap = c.db.snapshot();
        snap.design
            .libs
            .as_deref()
            .unwrap()
            .cell("sky130_fd_sc_hd__nand2_8")
            .unwrap()
    };
    let mut t = c.db.begin();
    t.set_master(g1, MasterRef::LibCell(big)).unwrap();
    let _ = t.commit("bigger g1");
    assert_eq!(end_wns.to_bits(), m1_wns(&c).to_bits(), "{out}");
}

/// The control of the refusal above: `b` arrives with a slew of 400 ps, so the merged slew of
/// `g0` is set by `b` and a smaller `g1` (a slower output, but still faster than that input)
/// does not change it. `g1` has slack and its net is no tree, so the recovery takes its size
/// back, down to the cell it had.
#[test]
fn the_recovery_takes_back_the_size_of_a_cell_that_has_slack() {
    let mut c = two_drivers_ctx_with(
        1000.0,
        None,
        4,
        6,
        "set_input_transition 400 [get_ports b]\n",
    );
    assert!(m1_wns(&c) < 0.0);
    knob(&mut c, "opt.remap_timing.rounds", KnobValue::Int(1));
    let out = remap(&mut c);
    let round = &out["rounds"][0];
    assert_eq!(round["kept"], true, "{out}");
    assert!(round["resized"].as_u64().unwrap() >= 2, "{out}");
    assert!(round["recovered"].as_u64().unwrap() >= 1, "{out}");
    assert!(round["recovered_area_um2"].as_f64().unwrap() < 0.0, "{out}");
    assert_eq!(driver_of(&c, "n1"), "sky130_fd_sc_hd__nand2_1", "{out}");
    assert_eq!(driver_of(&c, "m"), "sky130_fd_sc_hd__nand2_8", "{out}");
}

#[test]
fn a_driver_in_the_tree_regime_does_not_shrink() {
    // 40 sinks load `n1` above 4 times the input capacitance of the largest `nand2`: sizing
    // cannot reach the target, the timer prices the net as an ideal tree, and a smaller drive
    // would save area that buffering spends again. `g1` has slack and keeps its size.
    let mut c = two_drivers_ctx(1000.0, None, 40, 6);
    assert!(m1_wns(&c) < 0.0);
    knob(&mut c, "opt.remap_timing.rounds", KnobValue::Int(1));
    let out = remap(&mut c);
    let round = &out["rounds"][0];
    assert_eq!(round["kept"], true, "{out}");
    assert!(round["resized"].as_u64().unwrap() >= 2, "{out}");
    assert_eq!(round["recovered"], 0, "{out}");
    assert_eq!(round["recovered_area_um2"], 0.0, "{out}");
    assert_eq!(driver_of(&c, "n1"), "sky130_fd_sc_hd__nand2_8", "{out}");
    assert!(
        (wns(&round["after"]["area_um2"]) - area_of(&c)).abs() < 1e-6,
        "{out}"
    );
}

/// `copies` copies of a half adder (`c`, `s`), `y` the AND of `c` with four more inputs and a
/// side path `z`, the AND of three inputs, with its own slack. The ports of copy `k` carry the
/// suffix `k` (none for the first).
fn split_side_design(copies: usize) -> craft_bit::BitIr {
    let mut ir = craft_bit::BitIr::new();
    let m = ir.add_module("top");
    let sfx = |k: usize| if k == 0 { String::new() } else { k.to_string() };
    // The inputs first, as the netlist lists its ports.
    let mut ins = Vec::new();
    for k in 0..copies {
        let name = |n: &str| format!("{n}{}", sfx(k));
        let a = ir.add_input(m, &name("a"), 0).unwrap();
        let b = ir.add_input(m, &name("b"), 0).unwrap();
        let d: Vec<_> = (0..4)
            .map(|i| ir.add_input(m, &name("d"), i).unwrap())
            .collect();
        let w: Vec<_> = (0..3)
            .map(|i| ir.add_input(m, &name("w"), i).unwrap())
            .collect();
        ins.push((a, b, d, w));
    }
    for (k, (a, b, d, w)) in ins.into_iter().enumerate() {
        let name = |n: &str| format!("{n}{}", sfx(k));
        let carry = ir.and(m, a, b, None).unwrap();
        let sum = ir.xor(m, a, b, None).unwrap();
        let mut y = carry;
        for x in d {
            y = ir.and(m, y, x, None).unwrap();
        }
        let mut z = w[0];
        for x in &w[1..] {
            z = ir.and(m, z, *x, None).unwrap();
        }
        ir.add_output(m, &name("y"), 0, y).unwrap();
        ir.add_output(m, &name("s"), 0, sum).unwrap();
        ir.add_output(m, &name("c"), 0, carry).unwrap();
        ir.add_output(m, &name("z"), 0, z).unwrap();
    }
    ir
}

fn side_sdc(copies: usize, period: u32, z_delay: u32) -> String {
    use std::fmt::Write as _;
    let mut s = format!(
        "set_units -time ps -capacitance fF\ncreate_clock -name clk -period {period} -waveform {{0 {}}} [get_ports d*]\n",
        period / 2
    );
    for k in 0..copies {
        let x = if k == 0 { String::new() } else { k.to_string() };
        write!(
            s,
            "set_input_delay 0 -clock clk [get_ports {{a{x} b{x} d{x}* w{x}*}}]\nset_output_delay 0 -clock clk [get_ports {{y{x} s{x} c{x}}}]\nset_output_delay {z_delay} -clock clk [get_ports z{x}]\nset_load 2 [get_ports {{y{x} s{x} c{x} z{x}}}]\nset_load 40 [get_ports c{x}]\n"
        )
        .unwrap();
    }
    s
}

/// The period that makes the carry path of the area map of `split_side_design` miss by 70 ps:
/// its delay, read from a run at a loose clock, less the margin (see `split_critical_period` in
/// `synth_map.rs`). The side path `z` has no output delay, so it keeps slack at that period.
#[allow(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    reason = "a period of a few hundred ps, checked above the margin"
)]
fn split_period() -> u32 {
    const LOOSE: u32 = 350;
    let reg = registry();
    let mut c = sdc_ctx(&reg, split_side_design(1), &side_sdc(1, LOOSE, 0));
    call(&reg, &mut c).unwrap();
    let delay = f64::from(LOOSE) - m1_wns(&c);
    assert!(delay > 70.0, "the path delay {delay} ps");
    (delay - 70.0).round() as u32
}

fn num(v: &Value) -> f64 {
    v.as_f64().unwrap()
}

fn ha_count(c: &Ctx) -> usize {
    insts(c)
        .into_iter()
        .filter(|i| i.2.ends_with("__ha_1"))
        .count()
}

/// The carry path misses and the delay remap recovers it by covering the logic behind the
/// half adder again, which leaves slack. The area remap, with groups, two-output seeds and the
/// regions of cells that read the same nets joined, takes area back and keeps the half adder:
/// less area, still met.
#[test]
fn the_area_remap_takes_area_back_where_the_delay_remap_left_slack() {
    let reg = registry();
    let mut c = sdc_ctx(&reg, split_side_design(1), &side_sdc(1, split_period(), 0));
    call(&reg, &mut c).unwrap();
    knob(&mut c, "opt.remap_timing.enabled", KnobValue::Bool(true));
    assert_eq!(ha_count(&c), 1, "the area map made a half adder");
    let out = remap(&mut c);
    assert!(
        wns(&out["start"]["wns_ps"]) < 0.0,
        "the carry path misses: {out}"
    );
    let round = &out["rounds"][0];
    assert!(round["replaced"].as_u64().unwrap() >= 1, "{out}");
    assert_eq!(
        round["multi_output_replaced"], 0,
        "the half adder stays: {out}"
    );
    assert!(
        wns(&round["after"]["wns_ps"]) > 0.0,
        "slack to spare: {out}"
    );
    let area = &out["area_remap"];
    assert_eq!(area["kept"], true, "{out}");
    assert_eq!(area["regions_kept"], 1, "{out}");
    assert_eq!(area["regions_skipped"], 0, "{out}");
    assert!(num(&area["area_delta_um2"]) < 0.0, "{out}");
    assert_eq!(ha_count(&c), 1, "a half adder is back: {out}");
    assert!(wns(&out["end"]["wns_ps"]) >= 0.0, "{out}");
    assert!(
        num(&out["end"]["area_um2"]) < num(&round["after"]["area_um2"]),
        "{out}"
    );
    assert_eq!(out["end"]["two_output_cells"], 1, "{out}");
    assert!((num(&out["end"]["area_um2"]) - area_of(&c)).abs() < 1e-6);
}

/// Two independent half adders on missed carry paths, so two regions. The cover of one is made
/// to look larger than its cells (the test hook of the scoped map): that region is left as it is
/// and counted, the other is spliced and takes its area back.
#[test]
fn a_region_whose_cover_is_larger_is_left_while_a_smaller_one_is_spliced() {
    let reg = registry();
    let mut c = sdc_ctx(&reg, split_side_design(2), &side_sdc(2, split_period(), 0));
    call(&reg, &mut c).unwrap();
    knob(&mut c, "opt.remap_timing.enabled", KnobValue::Bool(true));
    assert_eq!(ha_count(&c), 2);
    let out = remap_hooked(&mut c, 1, || Some(Hooks::inflate_cover_of_region(0)));
    let area = &out["area_remap"];
    assert_eq!(area["regions"], 2, "{out}");
    assert_eq!(area["regions_kept"], 1, "{out}");
    assert_eq!(area["regions_skipped"], 1, "{out}");
    assert_eq!(area["kept"], true, "{out}");
    assert_eq!(
        ha_count(&c),
        1,
        "one region is spliced, the other is left: {out}"
    );
    assert!(num(&area["area_delta_um2"]) < 0.0, "{out}");
}

#[test]
fn a_region_with_two_nets_of_one_function_is_remapped_not_left() {
    // Two inverters on the net `m` drive `y0` and `y1`: one function on two nets, as a cover
    // leaves duplicate logic. The region is read and remapped, and no region is reported as
    // unreadable (`SYN0432`).
    let slack = m1_wns(&fanout_named(2, "nand2_1", 1000.0, "g1"));
    let tight = 1000.0 - slack - 5.0;
    let mut c = fanout_named(2, "nand2_1", tight, "g1");
    assert!(m1_wns(&c) < 0.0);
    let out = remap(&mut c);
    let seen = codes(&mut c);
    assert!(!seen.iter().any(|x| x == "SYN0432"), "{seen:?}");
    // The region of the gate and both inverters is covered and spliced (whether the round
    // gains is not the point), instead of the rounds ending with `OPT0085`.
    assert!(!seen.iter().any(|x| x == "OPT0085"), "{seen:?}");
    let first = &out["rounds"][0];
    assert_eq!(first["regions"], 1, "{out}");
    assert_eq!(first["replaced"], 3, "{out}");
}
