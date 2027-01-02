//! Tests of the timing-driven weights on the small sky130 design of `sc-timing`, floorplanned,
//! and on the generated sky130 design of `tests/it/common/generated.rs`.

#![allow(
    clippy::unwrap_used,
    clippy::too_many_lines,
    clippy::float_cmp,
    clippy::many_single_char_names,
    reason = "test code"
)]

use std::cell::OnceCell;

use craft_api::diag::Diagnostic;
use craft_api::knob::{KnobValue, Knobs};
use craft_db::Db;
use craft_kernel::{Ctx, Job, run_at};
use sc_libbuild::{LibFitKnobs, LibSyntheticKnobs};
use sc_place::knobs::{PlaceGlobalKnobs, PlaceMlgKnobs, PlaceTimingKnobs};
use sc_place::{Init, NetWeigher, PlaceModel, global};
use sc_timing::source::netlist::NetlistSource;
use sc_timing::source::{SrcPin, TimingSource as _};
use sc_timing::{TimingKnobs, WireKnobs};
use serde_json::{Value, json};

use super::{StepWeights, TimerWeigher, UpdateStat, step_weights, unconstrained};
use crate::Registry;
use craft_cmd_base::BuildId;

#[path = "../../../tests/it/common/generated.rs"]
mod generated;

fn standard() -> Registry {
    Registry::standard(&BuildId::from_parts("0.0.0", None, false)).unwrap()
}

fn new_ctx() -> Ctx {
    let mut ctx = Ctx::new(Db::new());
    for d in LibFitKnobs::defs()
        .into_iter()
        .chain(LibSyntheticKnobs::defs())
        .chain(PlaceGlobalKnobs::defs())
        .chain(PlaceMlgKnobs::defs())
        .chain(sc_place::knobs::PlaceRoutabilityKnobs::defs())
        .chain(PlaceTimingKnobs::defs())
        .chain(sc_place::knobs::DpKnobs::defs())
        .chain(sc_place::knobs::LgKnobs::defs())
        .chain(TimingKnobs::defs())
        .chain(WireKnobs::defs())
        .chain(sc_timing::HfnKnobs::defs())
        .chain([
            craft_kernel::backend_knob("place"),
            craft_kernel::backend_knob("sta"),
        ])
    {
        ctx.env.knobs.insert(d.name, d.default);
    }
    // The cases are pinned at the packed placement of the density 1.
    ctx.env.knobs.insert(
        "place.global.target_density".to_owned(),
        KnobValue::Float(1.0),
    );
    // Each test turns timing-driven placement on itself, which is the default.
    ctx.env
        .knobs
        .insert("place.timing.enabled".to_owned(), KnobValue::Bool(false));
    ctx.env.step = "global".into();
    ctx
}

fn run(reg: &Registry, id: &str, ctx: &mut Ctx, p: Value) -> Result<Value, Diagnostic> {
    reg.command(id).unwrap().run_json(ctx, p)
}

fn testdata(name: &str) -> String {
    std::path::Path::new(crate::manifest_dir())
        .join("../sc-timing/testdata")
        .join(name)
        .display()
        .to_string()
}

/// The sky130 `.sclib` built from the cell LEFs, where `edit` changes the text of each.
fn build_sclib(edit: impl Fn(&str, String) -> String) -> (tempfile::TempDir, &'static str) {
    let dir = tempfile::tempdir().unwrap();
    let hd = craft_testdata::sky130_hd();
    let mut cells: Vec<std::path::PathBuf> = std::fs::read_dir(hd.join("cells"))
        .unwrap()
        .map(|e| e.unwrap().path())
        .filter(|p| p.extension().is_some_and(|e| e == "lef"))
        .collect();
    cells.sort();
    let cells: Vec<String> = cells
        .iter()
        .map(|p| {
            let name = p.file_stem().unwrap().to_str().unwrap();
            let out = dir.path().join(format!("{name}.lef"));
            std::fs::write(&out, edit(name, std::fs::read_to_string(p).unwrap())).unwrap();
            out.display().to_string()
        })
        .collect();
    let out = dir.path().join("hd.sclib").display().to_string();
    let p = json!({
        "liberty": hd.join("sky130_fd_sc_hd__tt_025C_1v80.lib"),
        "tech_lef": hd.join("sky130_fd_sc_hd__nom.tlef"),
        "cell_lefs": cells,
        "out": out,
    });
    run(&standard(), "lib.build", &mut new_ctx(), p).unwrap();
    (dir, out.leak())
}

/// The sky130 `.sclib`, built once for each test. Its folder is removed when the thread of the
/// test ends.
fn sclib() -> &'static str {
    thread_local! {
        static LIB: OnceCell<(tempfile::TempDir, &'static str)> = const { OnceCell::new() };
    }
    LIB.with(|l| l.get_or_init(|| build_sclib(|_, text| text)).1)
}

/// The sky130 `.sclib` where `and2_1` is two rows high: a macro for the placer.
fn sclib_with_macro() -> &'static str {
    thread_local! {
        static LIB: OnceCell<(tempfile::TempDir, &'static str)> = const { OnceCell::new() };
    }
    LIB.with(|l| {
        l.get_or_init(|| {
            build_sclib(|name, text| {
                if name == "sky130_fd_sc_hd__and2_1" {
                    let tall =
                        text.replace("SIZE  2.300000 BY  2.720000", "SIZE  2.300000 BY  5.440000");
                    assert_ne!(tall, text);
                    tall
                } else {
                    text
                }
            })
        })
        .1
    })
}

/// A floorplanned session on `small.v`. `sdc` is the text of the constraints, if any.
fn session(reg: &Registry, dir: &std::path::Path, sdc: Option<&str>) -> Ctx {
    session_with(reg, dir, sdc, sclib())
}

/// [`session`] on the library `lib`.
fn session_with(reg: &Registry, dir: &std::path::Path, sdc: Option<&str>, lib: &str) -> Ctx {
    session_on(reg, dir, &testdata("small.v"), sdc, lib)
}

/// A floorplanned session on the netlist `netlist` and the library `lib`.
fn session_on(
    reg: &Registry,
    dir: &std::path::Path,
    netlist: &str,
    sdc: Option<&str>,
    lib: &str,
) -> Ctx {
    let mut ctx = new_ctx();
    run(
        reg,
        "lib.load",
        &mut ctx,
        json!({"corner": "tt", "sclib": [lib]}),
    )
    .unwrap();
    run(
        reg,
        "io.read_verilog",
        &mut ctx,
        json!({"files": [netlist]}),
    )
    .unwrap();
    if let Some(text) = sdc {
        let f = dir.join("t.sdc");
        std::fs::write(&f, text).unwrap();
        run(reg, "io.read_sdc", &mut ctx, json!({"files": [f]})).unwrap();
    }
    run(
        reg,
        "floorplan.init",
        &mut ctx,
        json!({
            "utilisation": 0.4,
            "aspect_ratio": 1.0,
            "core_margin_um": 2.0,
            "site": "unithd",
            "io_layers_horizontal": ["met3"], "io_layers_vertical": ["met2"],
        }),
    )
    .unwrap();
    let _ = ctx.env.events.take_sorted();
    ctx
}

/// `small.sdc` with the output delay of `y` replaced by `y_delay` ps.
fn sdc(y_delay: u32) -> String {
    let text = std::fs::read_to_string(testdata("small.sdc")).unwrap();
    text.replace(
        "set_output_delay 200 -clock clk [get_ports {y z}]",
        &format!(
            "set_output_delay 200 -clock clk [get_ports z]\nset_output_delay {y_delay} -clock clk [get_ports y]"
        ),
    )
}

fn knob(ctx: &mut Ctx, name: &'static str, v: KnobValue) {
    ctx.env.knobs.insert(name.to_owned(), v);
}

/// Timing on, from iteration `start` (whatever the overflow: `start_overflow` 1), every
/// `interval` iterations.
fn timing_on(ctx: &mut Ctx, start: i64, interval: i64) {
    knob(ctx, "place.timing.enabled", KnobValue::Bool(true));
    knob(ctx, "place.timing.start_iter", KnobValue::Int(start));
    knob(ctx, "place.timing.start_overflow", KnobValue::Float(1.0));
    knob(ctx, "place.timing.interval", KnobValue::Int(interval));
}

fn events(ctx: &mut Ctx) -> (Vec<Diagnostic>, Vec<craft_api::event::Metric>) {
    let (d, m) = ctx.env.events.take_sorted();
    (d.into_iter().map(|(_, _, d)| d).collect(), m)
}

/// The committed positions of the instances, in instance order.
fn positions(ctx: &Ctx) -> Vec<(i32, i32)> {
    let snap = ctx.db.snapshot();
    let d = &snap.design;
    (0..d.insts.len())
        .map(|i| (*d.insts.x.get(i), *d.insts.y.get(i)))
        .collect()
}

#[test]
fn weigher_schedule_hand_values() {
    let reg = standard();
    let dir = tempfile::tempdir().unwrap();
    let ctx = session(&reg, dir.path(), Some(&sdc(200)));
    let snap = ctx.db.snapshot();
    let job = Job::new(None);
    let (m, _) = PlaceModel::build(&snap, &job).unwrap();
    // The iterations from 1 to 60 at which `due` accepts, asked in order with the overflow
    // `tau(iter)`.
    let make = |start: i64, start_overflow: f64, interval: i64| {
        let knobs = PlaceTimingKnobs {
            enabled: true,
            start_iter: start,
            start_overflow,
            interval,
            alpha: 0.5,
            weight_max: 1000.0,
            net_share: 1.0,
        };
        TimerWeigher::new(
            &snap,
            &m,
            &knobs,
            &TimingKnobs::default(),
            &WireKnobs::default(),
            &job,
        )
        .unwrap()
    };
    let due = |start: i64, start_overflow: f64, interval: i64, tau: &dyn Fn(usize) -> f64| {
        let mut w = make(start, start_overflow, interval);
        (1..=60)
            .filter(|&i| w.due(i, tau(i)))
            .collect::<Vec<usize>>()
    };
    let d = PlaceTimingKnobs::default();
    assert_eq!(
        (
            d.start_iter,
            d.start_overflow,
            d.interval,
            d.alpha,
            d.enabled,
            d.weight_max
        ),
        (1, 0.5, 15, 0.5, true, 3.0)
    );
    let any = |_: usize| 0.9;
    // The iteration form alone (`start_overflow` 1 accepts every overflow).
    assert_eq!(due(20, 1.0, 15, &any), [20, 35, 50]);
    assert_eq!(due(1, 1.0, 20, &any), [1, 21, 41]);
    assert_eq!(due(58, 1.0, 1, &any), [58, 59, 60]);
    assert_eq!(due(61, 1.0, 5, &any), Vec::<usize>::new());
    // The overflow falls by 1/128 per iteration from 0.75: 0.5 at iteration 32, 0.3125 at 56.
    let falls = |i: usize| 0.75 - f64::from(u32::try_from(i).unwrap()) / 128.0;
    assert_eq!(due(1, 0.5, 15, &falls), [32, 47]);
    assert_eq!(due(1, 0.3125, 15, &falls), [56]);
    assert_eq!(due(1, 0.25, 15, &falls), Vec::<usize>::new());
    // Both: the first iteration at or after `start_iter` with the overflow at most
    // `start_overflow`.
    assert_eq!(due(45, 0.5, 15, &falls), [45, 60]);
    assert_eq!(due(10, 0.5, 15, &falls), [32, 47]);
    // The start is kept once found: an overflow that rises again does not stop the updates.
    let bump = |i: usize| {
        if i < 20 || (25..30).contains(&i) {
            0.9
        } else {
            0.2
        }
    };
    assert_eq!(due(1, 0.5, 5, &bump), [20, 25, 30, 35, 40, 45, 50, 55, 60]);
    // A new phase looks for its own start.
    let mut w = make(1, 0.5, 10);
    let mgp: Vec<usize> = (1..=30).filter(|&i| w.due(i, falls(i + 22))).collect();
    assert_eq!(mgp, [10, 20, 30]);
    w.phase("place.global.cgp");
    let cgp: Vec<usize> = (1..=30)
        .filter(|&i| w.due(i, if i < 7 { 0.6 } else { 0.4 }))
        .collect();
    assert_eq!(cgp, [7, 17, 27]);
    // The first iteration of an inflation pass updates and the interval counts from there; a
    // pass before the start is found changes nothing.
    let mut w = make(1, 0.5, 15);
    let mut got = Vec::new();
    for i in 1..=40 {
        if i == 4 || i == 9 {
            w.pass();
        }
        if w.due(i, 0.3) {
            got.push(i);
        }
    }
    // First update at 1 (the start); the pass at 4 updates and goes on every 3 iterations
    // (4, 7), the pass at 9 does the same (9, 12, ..., 39).
    assert_eq!(got, [1, 4, 7, 9, 12, 15, 18, 21, 24, 27, 30, 33, 36, 39]);
    let mut w = make(1, 0.5, 15);
    w.pass();
    assert!(w.due(1, 0.3), "the start itself");
    let mut w = make(1, 0.5, 15);
    w.pass();
    assert!(!w.due(1, 0.9), "no start yet, so the pass changes nothing");
}

#[test]
fn start_overflow_out_of_range_is_api0004() {
    let d = PlaceTimingKnobs::defs()
        .into_iter()
        .find(|d| d.name == "place.timing.start_overflow")
        .unwrap();
    for bad in [-0.1, 1.5, f64::NAN] {
        let e = d.check(&KnobValue::Float(bad)).unwrap_err();
        assert_eq!(e.code().as_str(), "API0004", "{bad}");
        assert!(
            e.message.contains("`place.timing.start_overflow` expects"),
            "{}",
            e.message
        );
    }
    for good in [0.0, 0.5, 1.0] {
        assert!(d.check(&KnobValue::Float(good)).is_ok(), "{good}");
    }
}

#[test]
fn missing_constraints_is_the_note_plc0807_and_an_untimed_run() {
    let reg = standard();
    let dir = tempfile::tempdir().unwrap();
    // Timing on with no constraints in the design.
    let mut on = session(&reg, dir.path(), None);
    timing_on(&mut on, 1, 1);
    let a = run(&reg, "place.global", &mut on, json!({"init": "center"})).unwrap();
    let (diags, met) = events(&mut on);
    let notes: Vec<_> = diags
        .iter()
        .filter(|d| d.code().as_str() == "PLC0807")
        .collect();
    assert_eq!(notes.len(), 1, "{diags:?}");
    assert!(
        notes[0].message.contains("has no constraints"),
        "{}",
        notes[0].message
    );
    assert!(
        notes[0].message.contains("io.read_sdc"),
        "{}",
        notes[0].message
    );
    // No timer ran: no timing metric and none of the other timing codes.
    assert!(met.iter().all(|m| !m.name.starts_with("place.timing")));
    assert!(
        diags
            .iter()
            .all(|d| !d.code().as_str().starts_with("PLC080") || d.code().as_str() == "PLC0807"),
        "{diags:?}"
    );
    assert!(unconstrained(&on.db.snapshot()).is_some());
    // The same design with the knob off places the same and gives no note.
    let mut off = session(&reg, dir.path(), None);
    knob(&mut off, "place.timing.enabled", KnobValue::Bool(false));
    let b = run(&reg, "place.global", &mut off, json!({"init": "center"})).unwrap();
    let (diags_off, _) = events(&mut off);
    assert!(diags_off.iter().all(|d| d.code().as_str() != "PLC0807"));
    assert_eq!(a["iters"], b["iters"]);
    assert_eq!(
        a["hpwl_dbu"].as_f64().unwrap().to_bits(),
        b["hpwl_dbu"].as_f64().unwrap().to_bits()
    );
    assert_eq!(positions(&on), positions(&off));
}

/// Places `small.v` (no timing), then the weights of one timing update on that placement.
fn one_update(sdc_text: &str, weight_max: f64) -> (Vec<(String, f64)>, Vec<super::UpdateStat>) {
    updates_share(sdc_text, weight_max, 1, 1.0)
}

/// As [`one_update`] with `count` updates at the same placement.
fn updates(
    sdc_text: &str,
    weight_max: f64,
    count: usize,
) -> (Vec<(String, f64)>, Vec<super::UpdateStat>) {
    updates_share(sdc_text, weight_max, count, 1.0)
}

/// [`one_update`] with `place.timing.net_share` at `net_share`.
fn one_update_share(
    sdc_text: &str,
    weight_max: f64,
    net_share: f64,
) -> (Vec<(String, f64)>, Vec<super::UpdateStat>) {
    updates_share(sdc_text, weight_max, 1, net_share)
}

/// `count` updates at the same placement with `place.timing.net_share` at `net_share`.
fn updates_share(
    sdc_text: &str,
    weight_max: f64,
    count: usize,
    net_share: f64,
) -> (Vec<(String, f64)>, Vec<super::UpdateStat>) {
    let reg = standard();
    let dir = tempfile::tempdir().unwrap();
    let mut ctx = session(&reg, dir.path(), Some(sdc_text));
    run(&reg, "place.global", &mut ctx, json!({"init": "center"})).unwrap();
    let snap = ctx.db.snapshot();
    let job = Job::new(None);
    let (m, _) = PlaceModel::build(&snap, &job).unwrap();
    let knobs = PlaceTimingKnobs {
        enabled: true,
        start_iter: 1,
        start_overflow: 1.0,
        interval: 1,
        alpha: 0.5,
        weight_max,
        net_share,
    };
    let mut w = TimerWeigher::new(
        &snap,
        &m,
        &knobs,
        &TimingKnobs::default(),
        &WireKnobs::default(),
        &job,
    )
    .unwrap();
    let x: Vec<f64> = m.objs.at.iter().map(|p| f64::from(p.x)).collect();
    let y: Vec<f64> = m.objs.at.iter().map(|p| f64::from(p.y)).collect();
    let mut weights = Vec::new();
    for k in 1..=count {
        weights = w.weights(k, &x, &y, &m, &job).unwrap();
    }
    let d = &snap.design;
    let named = (0..m.net_count())
        .filter(|&n| !m.nets.row(n).is_empty())
        .map(|n| {
            let name = d.net_name(u32::try_from(n).unwrap()).to_string();
            (name, weights[n])
        })
        .collect();
    (named, w.stats().to_vec())
}

#[test]
fn updates_are_numbered_with_the_iterations_before_the_descent() {
    // The descents of inflation rounds restart their count at 1; the metrics carry
    // `iter_base + iter`, as `place.global.*` does.
    let reg = standard();
    let dir = tempfile::tempdir().unwrap();
    let mut ctx = session(&reg, dir.path(), Some(&loose_sdc()));
    run(&reg, "place.global", &mut ctx, json!({"init": "center"})).unwrap();
    let snap = ctx.db.snapshot();
    let job = Job::new(None);
    let (m, _) = PlaceModel::build(&snap, &job).unwrap();
    let knobs = PlaceTimingKnobs {
        enabled: true,
        start_iter: 1,
        start_overflow: 1.0,
        interval: 1,
        alpha: 0.5,
        weight_max: 3.0,
        net_share: 1.0,
    };
    let mut w = TimerWeigher::new(
        &snap,
        &m,
        &knobs,
        &TimingKnobs::default(),
        &WireKnobs::default(),
        &job,
    )
    .unwrap();
    let x: Vec<f64> = m.objs.at.iter().map(|p| f64::from(p.x)).collect();
    let y: Vec<f64> = m.objs.at.iter().map(|p| f64::from(p.y)).collect();
    w.weights(1, &x, &y, &m, &job).unwrap();
    w.iter_base(100);
    w.weights(1, &x, &y, &m, &job).unwrap();
    let iters: Vec<usize> = w.stats().iter().map(|u| u.iter).collect();
    assert_eq!(iters, [1, 101]);
}

/// The constraints of `small.sdc` with a clock of 10 ns: no path violates.
fn loose_sdc() -> String {
    std::fs::read_to_string(testdata("small.sdc"))
        .unwrap()
        .replace(
            "-period 1000 -waveform {0 500}",
            "-period 10000 -waveform {0 5000}",
        )
}

fn close(a: f64, b: f64) -> bool {
    (a - b).abs() <= 1e-9 * b.abs().max(1.0)
}

#[test]
fn critical_net_weight_above_one() {
    // `small.sdc` as it is: one path violates, from input c through x1 and x2 to the flop f2
    // (setup slack -144.4070 ps in the timer; the same value is the worst slack of the design).
    // The criticality of every net on it is slack / wns = 1, so after one update its weight is
    // exp(ln(1 + 1)) = 2; every other net has a positive slack, criticality 0, weight 1.
    let text = std::fs::read_to_string(testdata("small.sdc")).unwrap();
    let (named, stats) = one_update(&text, 1000.0);
    assert_eq!(stats.len(), 1);
    assert_eq!((stats[0].iter, stats[0].weighted), (1, 3));
    assert!(
        close(stats[0].wns, -144.406_964_954_584_74),
        "{}",
        stats[0].wns
    );
    // One endpoint violates: TNS is that slack, summed in fixed point of 2^-20 ps.
    assert!(
        (stats[0].tns - stats[0].wns).abs() <= 1.0 / f64::from(1 << 20),
        "{} {}",
        stats[0].tns,
        stats[0].wns
    );
    for (name, w) in &named {
        if ["c", "x1", "x2"].contains(&name.as_str()) {
            assert!(close(*w, 2.0), "{name} {w}");
        } else {
            assert_eq!(*w, 1.0, "{name}");
        }
    }
    assert_eq!(named.len(), 16);
}

#[test]
fn weights_follow_the_slack_ratio() {
    // Output delay 600 ps on y adds a second violating path, now the worst (-174.0855 ps).
    // The path of c has the ratio 144.4070 / 174.0855 = 0.8295 to the worst, so the weight
    // 1.8295; the nets on the worst path have the weight 2; q3, m2 and the others stay 1.
    let (named, stats) = one_update(&sdc(600), 1000.0);
    assert!(
        close(stats[0].wns, -174.085_480_574_410_67),
        "{}",
        stats[0].wns
    );
    let w = |n: &str| named.iter().find(|(m, _)| m == n).unwrap().1;
    let ratio = 144.406_964_954_584_74 / 174.085_480_574_410_67;
    for n in ["c", "x1", "x2"] {
        assert!(close(w(n), 1.0 + ratio), "{n} {}", w(n));
    }
    for n in ["y", "m1", "q1"] {
        assert!(close(w(n), 2.0), "{n} {}", w(n));
    }
    for n in ["na", "nb", "nab", "q3", "m2", "z", "a", "b", "clk"] {
        assert_eq!(w(n), 1.0, "{n}");
    }
    assert!(named.iter().all(|(_, w)| *w >= 1.0));
    assert_eq!(stats[0].weighted, 7);
}

#[test]
fn a_share_measures_the_criticality_from_the_best_net_outside_it() {
    // `sdc(600)` as in `weights_follow_the_slack_ratio`: y, m1 and q1 at the worst slack
    // (-174.0855 ps), c, x1 and x2 at -144.4070 ps, one more net (q2) late by less, the others
    // positive. The design has at most 16 constrained nets, so the share 0.25 is 3 or 4 nets: the
    // threshold is the slack of the 4th or 5th worst net, -144.4070 ps, and only the three nets
    // below it are critical, each with (t - s) / (t - wns) = 1 and the weight 2. With the whole
    // share the path of c has the weight 1.8295 (`weights_follow_the_slack_ratio`).
    let (named, stats) = one_update_share(&sdc(600), 1000.0, 0.25);
    assert!(
        close(stats[0].threshold, -144.406_964_954_584_74),
        "{}",
        stats[0].threshold
    );
    // The three nets of the path of c have the slack of the threshold up to the rounding of
    // their own sums: one of them lies below it by a last bit and counts as critical, with a
    // criticality of 0 up to that rounding and the weight 1.
    assert_eq!((stats[0].critical, stats[0].weighted), (4, 4));
    let w = |n: &str| named.iter().find(|(m, _)| m == n).unwrap().1;
    for n in ["y", "m1", "q1"] {
        assert!(close(w(n), 2.0), "{n} {}", w(n));
    }
    for n in ["c", "x1", "x2"] {
        assert!(close(w(n), 1.0), "{n} {}", w(n));
    }
    for n in ["na", "nb", "nab", "q3", "m2", "z", "a", "b", "clk"] {
        assert_eq!(w(n), 1.0, "{n}");
    }
    // The whole share measures from 0: the threshold is 0 and the seven nets of
    // `weights_follow_the_slack_ratio` are critical.
    let (_, all) = one_update_share(&sdc(600), 1000.0, 1.0);
    assert_eq!((all[0].threshold, all[0].critical), (0.0, 7));
}

/// `small.sdc` with a clock of `period` ps.
fn sdc_period(period: u32) -> String {
    std::fs::read_to_string(testdata("small.sdc"))
        .unwrap()
        .replace(
            "-period 1000 -waveform {0 500}",
            &format!("-period {period} -waveform {{0 {}}}", period / 2),
        )
}

/// A metric per update: the iteration and the value.
type Series = Vec<(u32, f64)>;

/// `place.global` on `small.v` with a clock of 100 ps, which no placement meets, a timing update
/// at every iteration from the first and the share `net_share`: the critical and the weighted
/// nets of each update.
fn unmeetable(net_share: f64) -> (Series, Series, Series) {
    let reg = standard();
    let dir = tempfile::tempdir().unwrap();
    let mut ctx = session(&reg, dir.path(), Some(&sdc_period(100)));
    timing_on(&mut ctx, 1, 1);
    knob(
        &mut ctx,
        "place.timing.net_share",
        KnobValue::Float(net_share),
    );
    run(&reg, "place.global", &mut ctx, json!({"init": "center"})).unwrap();
    let (_, met) = events(&mut ctx);
    (
        series(&met, "place.timing.critical"),
        series(&met, "place.timing.weighted"),
        series(&met, "place.timing.wns"),
    )
}

#[test]
fn the_share_bounds_the_critical_nets_when_the_target_is_out_of_reach() {
    // At 100 ps every update sees a negative worst slack. With the whole share every late net
    // is critical at some update (more than 8); with the share 0.5 of at most 16 constrained
    // nets no update makes more than 8 nets critical (the nets tied at the worst slack, which
    // are always critical, are the nets of one path, fewer than 8), and fewer nets end up
    // weighted.
    let (crit_all, weighted_all, wns_all) = unmeetable(1.0);
    let (crit, weighted, wns) = unmeetable(0.5);
    assert!(wns.len() > 5 && wns_all.len() > 5, "{wns:?}");
    assert!(wns.iter().chain(&wns_all).all(|w| w.1 < 0.0), "{wns:?}");
    assert!(crit_all.iter().any(|c| c.1 > 8.0), "{crit_all:?}");
    assert!(crit.iter().all(|c| c.1 >= 1.0 && c.1 <= 8.0), "{crit:?}");
    let last = |v: &[(u32, f64)]| v.last().unwrap().1;
    assert!(
        last(&weighted) < last(&weighted_all),
        "{weighted:?} {weighted_all:?}"
    );
}

#[test]
fn enabled_with_no_violations_matches_off() {
    let reg = standard();
    let dir = tempfile::tempdir().unwrap();
    let mut off = session(&reg, dir.path(), Some(&loose_sdc()));
    let a = run(&reg, "place.global", &mut off, json!({"init": "center"})).unwrap();
    let mut on = session(&reg, dir.path(), Some(&loose_sdc()));
    timing_on(&mut on, 1, 1);
    let b = run(&reg, "place.global", &mut on, json!({"init": "center"})).unwrap();
    assert_eq!(a["iters"], b["iters"]);
    assert_eq!(
        a["hpwl_dbu"].as_f64().unwrap().to_bits(),
        b["hpwl_dbu"].as_f64().unwrap().to_bits()
    );
    assert_eq!(positions(&off), positions(&on));
    // The timing updates did run, once per iteration, and found nothing to weight.
    let (diags, met) = events(&mut on);
    let wns: Vec<_> = met
        .iter()
        .filter(|m| m.name == "place.timing.wns")
        .collect();
    assert_eq!(wns.len() as u64, b["iters"].as_u64().unwrap());
    assert!(wns.iter().all(|m| m.value > 0.0));
    assert!(
        met.iter()
            .filter(|m| m.name == "place.timing.weighted")
            .all(|m| m.value == 0.0)
    );
    assert!(
        diags
            .iter()
            .all(|d| d.code().as_str() != "PLC0802" && d.code().as_str() != "PLC0803"),
        "{diags:?}"
    );
    // A run that found no negative slack says so: no weight can change.
    let none: Vec<_> = diags
        .iter()
        .filter(|d| d.code().as_str() == "PLC0806")
        .collect();
    assert_eq!(none.len(), 1, "{diags:?}");
    assert!(
        none[0]
            .message
            .starts_with(&format!("{} timing updates", b["iters"])),
        "{}",
        none[0].message
    );
    // The knob changed the step: the weights are in the objective only when it is on.
    let (_, met_off) = events(&mut off);
    assert!(met_off.iter().all(|m| !m.name.starts_with("place.timing")));
}

#[test]
fn ports_without_an_io_pin_place_untimed_with_plc0808() {
    // The timer needs a place for every pin; a port with no I/O pin has none, so the run is
    // untimed (as with the knob off) until the pin steps (`floorplan.place_pins`) have run.
    let reg = standard();
    let dir = tempfile::tempdir().unwrap();
    let text = std::fs::read_to_string(testdata("small.sdc")).unwrap();
    let mut on = session(&reg, dir.path(), Some(&text));
    run(
        &reg,
        "floorplan.remove_pins",
        &mut on,
        json!({"status": "all"}),
    )
    .unwrap();
    let mut off = session(&reg, dir.path(), Some(&text));
    run(
        &reg,
        "floorplan.remove_pins",
        &mut off,
        json!({"status": "all"}),
    )
    .unwrap();
    timing_on(&mut on, 1, 5);
    let a = run(&reg, "place.global", &mut on, json!({"init": "center"})).unwrap();
    let (diags, met) = events(&mut on);
    let notes: Vec<_> = diags
        .iter()
        .filter(|d| d.code().as_str() == "PLC0808")
        .collect();
    assert_eq!(notes.len(), 1, "{diags:?}");
    assert!(
        notes[0]
            .message
            .contains("connected ports have no placed I/O pin"),
        "{}",
        notes[0].message
    );
    // No timer ran: no timing metric, no error, and none of the other timing codes.
    assert!(met.iter().all(|m| !m.name.starts_with("place.timing")));
    assert!(
        diags
            .iter()
            .all(|d| !d.code().as_str().starts_with("PLC080") || d.code().as_str() == "PLC0808"),
        "{diags:?}"
    );
    // The same design with the knob off places the same and gives no note.
    knob(&mut off, "place.timing.enabled", KnobValue::Bool(false));
    let b = run(&reg, "place.global", &mut off, json!({"init": "center"})).unwrap();
    let (diags_off, _) = events(&mut off);
    assert!(diags_off.iter().all(|d| d.code().as_str() != "PLC0808"));
    assert_eq!(a["iters"], b["iters"]);
    assert_eq!(
        a["hpwl_dbu"].as_f64().unwrap().to_bits(),
        b["hpwl_dbu"].as_f64().unwrap().to_bits()
    );
}

#[test]
fn violations_change_the_placement() {
    let reg = standard();
    let dir = tempfile::tempdir().unwrap();
    let text = std::fs::read_to_string(testdata("small.sdc")).unwrap();
    let mut off = session(&reg, dir.path(), Some(&text));
    run(&reg, "place.global", &mut off, json!({"init": "center"})).unwrap();
    let mut on = session(&reg, dir.path(), Some(&text));
    timing_on(&mut on, 20, 15);
    run(&reg, "place.global", &mut on, json!({"init": "center"})).unwrap();
    assert_ne!(positions(&off), positions(&on));
    let (diags, met) = events(&mut on);
    // The worst slack was negative, so weights changed and `PLC0806` stays quiet.
    assert!(
        diags.iter().all(|d| d.code().as_str() != "PLC0806"),
        "{diags:?}"
    );
    assert!(
        met.iter()
            .filter(|m| m.name == "place.timing.weighted")
            .all(|m| m.value == 3.0)
    );
}

#[test]
fn no_endpoint_is_plc0802() {
    let reg = standard();
    let dir = tempfile::tempdir().unwrap();
    // A load and no clock: no endpoint has a check.
    let mut ctx = session(
        &reg,
        dir.path(),
        Some("set_units -time ps -capacitance fF\nset_load 12 [get_ports {y z}]\n"),
    );
    timing_on(&mut ctx, 1, 1);
    let out = run(&reg, "place.global", &mut ctx, json!({"init": "center"})).unwrap();
    let (diags, met) = events(&mut ctx);
    let w: Vec<_> = diags
        .iter()
        .filter(|d| d.code().as_str() == "PLC0802")
        .collect();
    assert_eq!(w.len(), 1, "{diags:?}");
    assert!(
        w[0].message
            .contains("no constrained endpoint among 5 endpoints"),
        "{}",
        w[0].message
    );
    assert!(
        met.iter()
            .all(|m| !m.name.starts_with("place.timing") || m.name == "place.timing.work")
    );
    assert!(out["iters"].as_u64().unwrap() > 1);
    // The run equals one with the knob off.
    let mut off = session(
        &reg,
        dir.path(),
        Some("set_units -time ps -capacitance fF\nset_load 12 [get_ports {y z}]\n"),
    );
    run(&reg, "place.global", &mut off, json!({"init": "center"})).unwrap();
    assert_eq!(positions(&off), positions(&ctx));
}

#[test]
fn start_after_the_last_iteration_is_plc0803() {
    let reg = standard();
    let dir = tempfile::tempdir().unwrap();
    let text = std::fs::read_to_string(testdata("small.sdc")).unwrap();
    let mut ctx = session(&reg, dir.path(), Some(&text));
    timing_on(&mut ctx, 500, 15);
    // The overflow alone would start the updates within the run; the iteration is not
    // reached, so it is PLC0803 and not PLC0805.
    knob(
        &mut ctx,
        "place.timing.start_overflow",
        KnobValue::Float(PlaceTimingKnobs::default().start_overflow),
    );
    let out = run(&reg, "place.global", &mut ctx, json!({"init": "center"})).unwrap();
    let iters = out["iters"].as_u64().unwrap();
    assert!(iters < 500);
    let (diags, met) = events(&mut ctx);
    let w: Vec<_> = diags
        .iter()
        .filter(|d| d.code().as_str() == "PLC0803")
        .collect();
    assert_eq!(w.len(), 1, "{diags:?}");
    assert_eq!(
        w[0].message,
        format!(
            "global placement ran {iters} iterations and place.timing.start_iter is 500, so no net was weighted"
        )
    );
    assert!(
        diags.iter().all(|d| d.code().as_str() != "PLC0805"),
        "{diags:?}"
    );
    assert!(
        met.iter()
            .all(|m| !m.name.starts_with("place.timing") || m.name == "place.timing.work")
    );
}

#[test]
fn the_first_update_follows_the_overflow() {
    // The first update is at the first iteration that starts at an overflow of at most
    // `start_overflow` (the overflow the iteration before ended with), then every `interval`
    // iterations. The small design is below the default 0.5 after its first iteration, so the
    // test takes 0.3, which it reaches later.
    let reg = standard();
    let dir = tempfile::tempdir().unwrap();
    let text = std::fs::read_to_string(testdata("small.sdc")).unwrap();
    let mut ctx = session(&reg, dir.path(), Some(&text));
    knob(&mut ctx, "place.timing.enabled", KnobValue::Bool(true));
    knob(
        &mut ctx,
        "place.timing.start_overflow",
        KnobValue::Float(0.3),
    );
    run(&reg, "place.global", &mut ctx, json!({"init": "center"})).unwrap();
    let (diags, met) = events(&mut ctx);
    assert!(
        diags
            .iter()
            .all(|d| !["PLC0803", "PLC0805"].contains(&d.code().as_str())),
        "{diags:?}"
    );
    let tau = series(&met, "place.global.overflow");
    let first = tau.iter().find(|t| t.1 <= 0.3).unwrap().0 + 1;
    assert!(first > 2, "{first}");
    let last = u32::try_from(tau.len()).unwrap();
    let at: Vec<u32> = series(&met, "place.timing.wns")
        .iter()
        .map(|s| s.0)
        .collect();
    assert_eq!(at, (first..=last).step_by(15).collect::<Vec<_>>());
}

#[test]
fn overflow_never_at_the_start_is_plc0805() {
    // The run stops at overflow 0.1 and `due` sees the overflow of the iteration before, so a
    // start overflow of 0.05 is never reached.
    let reg = standard();
    let dir = tempfile::tempdir().unwrap();
    let text = std::fs::read_to_string(testdata("small.sdc")).unwrap();
    let mut ctx = session(&reg, dir.path(), Some(&text));
    timing_on(&mut ctx, 1, 15);
    knob(
        &mut ctx,
        "place.timing.start_overflow",
        KnobValue::Float(0.05),
    );
    let out = run(&reg, "place.global", &mut ctx, json!({"init": "center"})).unwrap();
    let iters = out["iters"].as_u64().unwrap();
    let (diags, met) = events(&mut ctx);
    let w: Vec<_> = diags
        .iter()
        .filter(|d| d.code().as_str() == "PLC0805")
        .collect();
    assert_eq!(w.len(), 1, "{diags:?}");
    // The lowest overflow an iteration started at: the one the last but one ended with.
    let tau = series(&met, "place.global.overflow");
    let lowest = tau[..tau.len() - 1]
        .iter()
        .map(|t| t.1)
        .fold(f64::INFINITY, f64::min);
    assert!(lowest > 0.1 && lowest < 0.2, "{lowest}");
    assert_eq!(
        w[0].message,
        format!(
            "global placement ran {iters} iterations and none from place.timing.start_iter 1 on started at an overflow of at most place.timing.start_overflow 0.05 (the lowest was {lowest}), so no net was weighted"
        )
    );
    assert!(
        diags.iter().all(|d| d.code().as_str() != "PLC0803"),
        "{diags:?}"
    );
    assert!(
        met.iter()
            .all(|m| !m.name.starts_with("place.timing") || m.name == "place.timing.work")
    );
}

/// Every pin the weigher's buffer holds is where the netlist source puts it; the number of
/// such pins.
fn assert_pin_locations(ctx: &Ctx) -> usize {
    let snap = ctx.db.snapshot();
    let job = Job::new(None);
    let (m, _) = PlaceModel::build(&snap, &job).unwrap();
    let knobs = PlaceTimingKnobs::default();
    let w = TimerWeigher::new(
        &snap,
        &m,
        &knobs,
        &TimingKnobs::default(),
        &WireKnobs::default(),
        &job,
    )
    .unwrap();
    let src = NetlistSource::new(&snap).unwrap();
    let mut seen = 0;
    for p in 0..w.pins {
        let pin = SrcPin(u32::try_from(p).unwrap());
        // A pin on no net is not in the model and has no location in the buffer.
        if let Some(at) = w.buf.get(pin) {
            let placed = craft_db::DesignPlacement::new(&snap);
            assert_eq!(
                Some(at),
                src.location(pin, &sc_timing::para::Placed::of(&placed)),
                "pin {p}"
            );
            seen += 1;
        }
    }
    seen
}

#[test]
fn pin_locations_equal_the_netlist_source() {
    let reg = standard();
    let dir = tempfile::tempdir().unwrap();
    let text = std::fs::read_to_string(testdata("small.sdc")).unwrap();
    let mut ctx = session(&reg, dir.path(), Some(&text));
    run(&reg, "place.global", &mut ctx, json!({"init": "center"})).unwrap();
    // 12 cells with 2 to 3 pins each, a clock, 3 inputs and 2 outputs.
    let seen = assert_pin_locations(&ctx);
    assert!(seen > 30, "{seen}");
    // After legalisation the cells on flipped rows are flipped: the pin offsets follow the
    // orientation, in the model and in the source.
    run(&reg, "place.legalize", &mut ctx, json!({"scope": "all"})).unwrap();
    let snap = ctx.db.snapshot();
    let d = &snap.design;
    let flipped = (0..d.insts.len())
        .filter(|&i| *d.insts.orient.get(i) != craft_core::geom::Orient::N)
        .count();
    assert!(flipped > 0, "no cell is on a flipped row");
    assert_eq!(assert_pin_locations(&ctx), seen);
}

#[test]
fn weights_stop_at_weight_max() {
    // The three nets of the violating path would have the weight 2; with the bound 1.5 they sit
    // at it and are counted as capped.
    let text = std::fs::read_to_string(testdata("small.sdc")).unwrap();
    let (named, stats) = one_update(&text, 1.5);
    assert_eq!((stats[0].weighted, stats[0].capped), (3, 3));
    for (name, w) in &named {
        if ["c", "x1", "x2"].contains(&name.as_str()) {
            assert!(close(*w, 1.5), "{name} {w}");
        } else {
            assert_eq!(*w, 1.0, "{name}");
        }
    }
}

#[test]
fn an_update_after_a_move_equals_a_fresh_timer() {
    // The cells spread to ten times their distance from the origin: the wires get longer and
    // the worst slack falls. A weigher that was built before the move and told of it gives the
    // bits of one that was built on the moved cells, and moving back gives the first value.
    let reg = standard();
    let dir = tempfile::tempdir().unwrap();
    let text = std::fs::read_to_string(testdata("small.sdc")).unwrap();
    let mut ctx = session(&reg, dir.path(), Some(&text));
    run(&reg, "place.global", &mut ctx, json!({"init": "center"})).unwrap();
    let snap = ctx.db.snapshot();
    let job = Job::new(None);
    let (m, _) = PlaceModel::build(&snap, &job).unwrap();
    let knobs = PlaceTimingKnobs {
        enabled: true,
        start_iter: 1,
        start_overflow: 1.0,
        interval: 1,
        alpha: 0.5,
        weight_max: 1000.0,
        net_share: 1.0,
    };
    let make = |m: &PlaceModel| {
        TimerWeigher::new(
            &snap,
            m,
            &knobs,
            &TimingKnobs::default(),
            &WireKnobs::default(),
            &job,
        )
        .unwrap()
    };
    let at = |k: i32| -> (Vec<f64>, Vec<f64>) {
        (
            m.objs.at.iter().map(|p| f64::from(k * p.x)).collect(),
            m.objs.at.iter().map(|p| f64::from(k * p.y)).collect(),
        )
    };
    let wns_after = |w: &mut TimerWeigher, k: i32| {
        let (x, y) = at(k);
        w.weights(1, &x, &y, &m, &job).unwrap();
        w.stats().last().unwrap().wns.to_bits()
    };
    let mut moved = make(&m);
    let near = wns_after(&mut moved, 1);
    let far = wns_after(&mut moved, 10);
    assert!(f64::from_bits(far) < f64::from_bits(near));
    // A weigher built on the moved cells.
    let mut m10 = m.clone();
    for p in &mut m10.objs.at {
        *p = craft_core::geom::Point {
            x: 10 * p.x,
            y: 10 * p.y,
        };
    }
    let mut fresh = make(&m10);
    assert_eq!(wns_after(&mut fresh, 10), far);
    assert_eq!(wns_after(&mut moved, 1), near);
}

/// The updates of a metric as `(iteration, value)`.
fn series(met: &[craft_api::event::Metric], name: &str) -> Vec<(u32, f64)> {
    met.iter()
        .filter(|m| m.name == name)
        .map(|m| (m.iter.unwrap(), m.value))
        .collect()
}

/// A floorplanned `small.v` whose `and2_1` is two rows high, so `place.global` runs in mixed
/// size: mGP, mLG, the fillers and cGP.
fn macro_session(reg: &Registry, dir: &std::path::Path, start: i64, interval: i64) -> Ctx {
    let text = std::fs::read_to_string(testdata("small.sdc")).unwrap();
    let mut ctx = session_with(reg, dir, Some(&text), sclib_with_macro());
    timing_on(&mut ctx, start, interval);
    ctx
}

/// The iteration (from 1) of the first entry of the overflow series `tau` (one entry per
/// iteration, the overflow it ended with) after which an iteration starts at an overflow of at
/// most `limit`: iteration `i` starts at the overflow iteration `i - 1` ended with.
fn first_start_at(tau: &[(u32, f64)], limit: f64) -> u32 {
    tau.iter().find(|t| t.1 <= limit).unwrap().0 + 1
}

#[test]
fn mixed_size_each_phase_finds_its_overflow_start() {
    // With an overflow start, mGP and cGP each look for their own first update and then update
    // every `interval` iterations of the phase. mGP starts above 0.3 and reaches it after a
    // few iterations; cGP starts below it (mLG and the fillers leave the cells spread), so its
    // first update is its iteration 1, not the next step of the mGP schedule.
    let reg = standard();
    let dir = tempfile::tempdir().unwrap();
    let mut ctx = macro_session(&reg, dir.path(), 1, 4);
    knob(
        &mut ctx,
        "place.timing.start_overflow",
        KnobValue::Float(0.3),
    );
    run(&reg, "place.global", &mut ctx, json!({"init": "center"})).unwrap();
    let (diags, met) = events(&mut ctx);
    let mgp = series(&met, "place.global.overflow");
    let cgp = series(&met, "place.global.cgp.overflow");
    let at = |n| -> Vec<u32> { series(&met, n).iter().map(|s| s.0).collect() };
    let first = first_start_at(&mgp, 0.3);
    assert!(first > 2, "{first}");
    let last = u32::try_from(mgp.len()).unwrap();
    assert_eq!(
        at("place.timing.wns"),
        (first..=last).step_by(4).collect::<Vec<_>>()
    );
    let last = u32::try_from(cgp.len()).unwrap();
    assert_eq!(
        at("place.timing.cgp.wns"),
        (1..=last).step_by(4).collect::<Vec<_>>()
    );
    assert!(
        diags
            .iter()
            .all(|d| !["PLC0803", "PLC0805"].contains(&d.code().as_str())),
        "{diags:?}"
    );
}

#[test]
fn mixed_size_updates_per_phase() {
    let reg = standard();
    let dir = tempfile::tempdir().unwrap();
    let mut ctx = macro_session(&reg, dir.path(), 3, 2);
    knob(&mut ctx, "place.timing.weight_max", KnobValue::Float(5.0));
    let out = run(&reg, "place.global", &mut ctx, json!({"init": "center"})).unwrap();
    assert_eq!(out["macros"], 1);
    let (diags, met) = events(&mut ctx);
    // Each phase counts its own iterations from 1: mGP ran 135, cGP 20 (the overflow metrics
    // carry one entry per iteration), and each updates at 3, 5, 7, ... within its range.
    let mgp = series(&met, "place.global.overflow").len();
    let cgp = series(&met, "place.global.cgp.overflow").len();
    assert_eq!((mgp, cgp), (135, 20));
    let at = |n| -> Vec<u32> { series(&met, n).iter().map(|s| s.0).collect() };
    let want =
        |last: usize| -> Vec<u32> { (3..=u32::try_from(last).unwrap()).step_by(2).collect() };
    assert_eq!(at("place.timing.wns"), want(mgp));
    assert_eq!(at("place.timing.cgp.wns"), want(cgp));
    // The two phases have their own names for every metric, and nothing else is named
    // `place.timing.*` but the work.
    let mut names: Vec<&str> = met
        .iter()
        .map(|m| m.name.as_str())
        .filter(|n| n.starts_with("place.timing"))
        .collect();
    names.sort_unstable();
    names.dedup();
    assert_eq!(
        names,
        [
            "place.timing.capped",
            "place.timing.cgp.capped",
            "place.timing.cgp.critical",
            "place.timing.cgp.threshold",
            "place.timing.cgp.tns",
            "place.timing.cgp.weighted",
            "place.timing.cgp.wns",
            "place.timing.critical",
            "place.timing.threshold",
            "place.timing.tns",
            "place.timing.weighted",
            "place.timing.wns",
            "place.timing.work",
        ]
    );
    // The weights carry over from mGP into cGP: the three nets of the violating path are
    // already at the bound of 5 at the first cGP update.
    assert_eq!(series(&met, "place.timing.cgp.capped")[0], (3, 3.0));
    assert!(
        diags.iter().all(|d| d.code().as_str() != "PLC0803"),
        "{diags:?}"
    );
}

#[test]
fn mixed_size_start_reached_in_mgp_only() {
    // 90 is within the 94 iterations of mGP (95 without weights; the weights from iteration
    // 90 end it earlier) and past the iterations of cGP: updates at 90, 92 and 94 in mGP, none
    // in cGP, and no PLC0803.
    let reg = standard();
    let dir = tempfile::tempdir().unwrap();
    let mut ctx = macro_session(&reg, dir.path(), 90, 2);
    run(&reg, "place.global", &mut ctx, json!({"init": "center"})).unwrap();
    let (diags, met) = events(&mut ctx);
    assert_eq!(series(&met, "place.global.overflow").len(), 94);
    let cgp = series(&met, "place.global.cgp.overflow").len();
    assert!(cgp < 90, "{cgp}");
    let at: Vec<u32> = series(&met, "place.timing.wns")
        .iter()
        .map(|s| s.0)
        .collect();
    assert_eq!(at, [90, 92, 94]);
    assert_eq!(series(&met, "place.timing.cgp.wns"), []);
    assert!(
        diags.iter().all(|d| d.code().as_str() != "PLC0803"),
        "{diags:?}"
    );
}

#[test]
fn mixed_size_start_never_reached_is_plc0803_per_phase() {
    let reg = standard();
    let dir = tempfile::tempdir().unwrap();
    let mut ctx = macro_session(&reg, dir.path(), 110, 15);
    run(&reg, "place.global", &mut ctx, json!({"init": "center"})).unwrap();
    let (diags, met) = events(&mut ctx);
    let w: Vec<_> = diags
        .iter()
        .filter(|d| d.code().as_str() == "PLC0803")
        .collect();
    assert_eq!(w.len(), 1, "{diags:?}");
    assert_eq!(
        w[0].message,
        "global placement ran 106 iterations in place.global and 9 iterations in place.global.cgp and place.timing.start_iter is 110, so no net was weighted"
    );
    assert_eq!(series(&met, "place.timing.cgp.wns"), []);
}

#[test]
fn timing_wire_is_overridden_with_a_note() {
    let reg = standard();
    let dir = tempfile::tempdir().unwrap();
    let text = std::fs::read_to_string(testdata("small.sdc")).unwrap();
    let mut ctx = session(&reg, dir.path(), Some(&text));
    timing_on(&mut ctx, 20, 15);
    knob(&mut ctx, "timing.wire", KnobValue::Str("none".into()));
    run(&reg, "place.global", &mut ctx, json!({"init": "center"})).unwrap();
    let (diags, _) = events(&mut ctx);
    let n: Vec<_> = diags
        .iter()
        .filter(|d| d.code().as_str() == "PLC0804")
        .collect();
    assert_eq!(n.len(), 1, "{diags:?}");
    assert_eq!(
        n[0].message,
        "place.timing.enabled times the placement with the steiner wire model; timing.wire is none and is not used here"
    );
    // The knob unset or set to `steiner` is the one the timer uses: no note.
    for wire in ["auto", "steiner"] {
        let mut ctx = session(&reg, dir.path(), Some(&text));
        timing_on(&mut ctx, 20, 15);
        knob(&mut ctx, "timing.wire", KnobValue::Str(wire.into()));
        run(&reg, "place.global", &mut ctx, json!({"init": "center"})).unwrap();
        let (diags, _) = events(&mut ctx);
        assert!(
            diags.iter().all(|d| d.code().as_str() != "PLC0804"),
            "{diags:?}"
        );
    }
}

#[test]
fn timer_work_is_reported_and_included() {
    // No violation: the bits equal a run with the knob off, so the whole difference in
    // `place.global.work` is the work of the timer: the build and one update per iteration.
    let reg = standard();
    let dir = tempfile::tempdir().unwrap();
    let mut off = session(&reg, dir.path(), Some(&loose_sdc()));
    run(&reg, "place.global", &mut off, json!({"init": "center"})).unwrap();
    let mut on = session(&reg, dir.path(), Some(&loose_sdc()));
    timing_on(&mut on, 1, 1);
    let out = run(&reg, "place.global", &mut on, json!({"init": "center"})).unwrap();
    let (_, met_off) = events(&mut off);
    let (_, met_on) = events(&mut on);
    let one = |met: &[craft_api::event::Metric], n: &str| -> f64 {
        let v: Vec<_> = met.iter().filter(|m| m.name == n).collect();
        assert_eq!(v.len(), 1, "{n}");
        assert!(v[0].iter.is_none());
        v[0].value
    };
    let solver = one(&met_off, "place.global.work");
    let timer = one(&met_on, "place.timing.work");
    assert!(timer > 0.0);
    assert_eq!(one(&met_on, "place.global.work"), solver + timer);
    assert!(out["iters"].as_u64().unwrap() > 1);
    assert!(met_off.iter().all(|m| m.name != "place.timing.work"));
}

/// A [`NetWeigher`] that passes every call on to a [`TimerWeigher`] and keeps the bits of the
/// weights each call returned.
struct Recording<'a> {
    inner: &'a mut TimerWeigher,
    seen: Vec<Vec<u64>>,
}

impl NetWeigher for Recording<'_> {
    fn phase(&mut self, prefix: &str) {
        self.inner.phase(prefix);
    }

    fn due(&mut self, iter: usize, overflow: f64) -> bool {
        self.inner.due(iter, overflow)
    }

    fn weights(
        &mut self,
        iter: usize,
        x: &[f64],
        y: &[f64],
        m: &PlaceModel,
        job: &Job,
    ) -> Result<Vec<f64>, Diagnostic> {
        let w = self.inner.weights(iter, x, y, m, job)?;
        self.seen.push(w.iter().map(|v| v.to_bits()).collect());
        Ok(w)
    }
}

/// What a timing-driven global placement gave: the weights of every call, the updates and the
/// bits of the positions.
type Placed = (Vec<Vec<u64>>, Vec<UpdateStat>, Vec<u64>);

#[test]
fn full_update_equals_the_incremental_update() {
    // The weigher runs a full update after the locations change, here at `timing.grain` 4.
    // The reference is the incremental update (`Timer::update`, every net marked) at the grain
    // 1024. On the generated 1500-cell design with a clock tight enough that nets get
    // weighted, both give the same weights at every call, the same updates and the same
    // placement, bit for bit. Both run at one thread: `timing_driven_bits_1_8_16` covers the
    // thread count. A defect of `locations_changed` itself (a net it misses) hits both paths
    // alike; `an_update_after_a_move_equals_a_fresh_timer` covers it.
    let reg = standard();
    let dir = tempfile::tempdir().unwrap();
    let v = dir.path().join("g.v");
    std::fs::write(&v, generated::verilog(1500, 20_261_027)).unwrap();
    let mut ctx = session_on(
        &reg,
        dir.path(),
        &v.display().to_string(),
        Some(&generated::sdc(3500)),
        sclib(),
    );
    let snap = ctx.db.snapshot();
    let job = Job::new(None);
    let (m, _) = PlaceModel::build(&snap, &job).unwrap();
    let mut gp = PlaceGlobalKnobs::from_values(&ctx.env.knobs)
        .unwrap()
        .global_knobs();
    gp.mlg = PlaceMlgKnobs::from_values(&ctx.env.knobs)
        .unwrap()
        .mlg_knobs();
    let knobs = PlaceTimingKnobs {
        enabled: true,
        start_iter: 20,
        start_overflow: 1.0,
        interval: 15,
        alpha: 0.5,
        weight_max: 3.0,
        net_share: 1.0,
    };
    let mut place = |incremental: bool, grain: i64| -> Placed {
        let timing = TimingKnobs {
            grain,
            ..TimingKnobs::default()
        };
        let mut w =
            TimerWeigher::new(&snap, &m, &knobs, &timing, &WireKnobs::default(), &job).unwrap();
        w.incremental = incremental;
        let mut rec = Recording {
            inner: &mut w,
            seen: Vec::new(),
        };
        let r = global(&m, Init::Center, &gp, Some(&mut rec), &mut ctx.env).unwrap();
        let seen = rec.seen;
        let bits = r.x.iter().chain(&r.y).map(|v| v.to_bits()).collect();
        (seen, w.stats().to_vec(), bits)
    };
    let (full, incr) = run_at(1, || (place(false, 4), place(true, 1024))).unwrap();
    // The updates ran and weighted nets.
    assert!(full.1.len() >= 3, "{} timing updates", full.1.len());
    assert!(full.1[0].wns < 0.0, "no violation to weight");
    assert!(full.1.iter().all(|u| u.weighted > 0), "{:?}", full.1);
    assert_eq!(full.0.len(), full.1.len() + 1, "one call at iteration 0");
    assert!(full.0 == incr.0, "the weights differ");
    assert_eq!(full.1, incr.1, "the updates differ");
    assert!(full.2 == incr.2, "the positions differ");
}

/// The weights of a placement step at the committed positions of `ctx`, with its notes.
fn weights_now(ctx: &Ctx) -> (Option<StepWeights>, Vec<Diagnostic>) {
    let snap = ctx.db.snapshot();
    let job = Job::new(None);
    let (m, notes) = PlaceModel::build(&snap, &job).unwrap();
    step_weights(&snap, &m, &notes, &ctx.env.knobs, "place.dp.timing", &job).unwrap()
}

/// The names of the nets of the model, in net order.
fn net_names(ctx: &Ctx) -> Vec<String> {
    let snap = ctx.db.snapshot();
    let (m, _) = PlaceModel::build(&snap, &Job::new(None)).unwrap();
    let d = &snap.design;
    (0..m.net_count())
        .map(|n| d.net_name(u32::try_from(n).unwrap()).to_string())
        .collect()
}

#[test]
fn step_weights_are_one_plus_the_slack_ratio() {
    // `small.sdc` with 600 ps on y: the worst path (-174.0855 ps) through y, m1 and q1 gives
    // those nets 2; the path of c at -144.4070 ps gives c, x1 and x2 1 + 0.8295, in units of
    // 1024 rounded: 1875. Every other net is 1 (1024). The same numbers as the first update of
    // global placement (`weights_follow_the_slack_ratio`).
    let reg = standard();
    let dir = tempfile::tempdir().unwrap();
    let mut ctx = session(&reg, dir.path(), Some(&sdc(600)));
    run(&reg, "place.global", &mut ctx, json!({"init": "center"})).unwrap();
    let (w, notes) = weights_now(&ctx);
    let w = w.unwrap();
    assert!(
        notes.iter().all(|n| n.code().as_str() != "PLC0804"),
        "{notes:?}"
    );
    assert!(close(w.wns_ps, -174.085_480_574_410_67), "{}", w.wns_ps);
    let names = net_names(&ctx);
    let of = |n: &str| w.net[names.iter().position(|m| m == n).unwrap()];
    let ratio = 144.406_964_954_584_74 / 174.085_480_574_410_67;
    assert_eq!(f64::from(of("c")), (1024.0_f64 * (1.0 + ratio)).round());
    assert_eq!(of("c"), 1873);
    for n in ["x1", "x2"] {
        assert_eq!(of(n), 1873, "{n}");
    }
    for n in ["y", "m1", "q1"] {
        assert_eq!(of(n), 2048, "{n}");
    }
    for n in ["na", "nb", "nab", "q3", "m2", "z", "a", "b", "clk"] {
        assert_eq!(of(n), 1024, "{n}");
    }
    // Seven nets above 1, as the first update of global placement counts them.
    assert_eq!(w.weighted_nets, 7);
    // A cell takes the worst slack of its own pins: every cell on a violating path is above 1,
    // and none above 2.
    assert!(w.weighted_objs > 0);
    assert!(w.obj.iter().all(|&e| (1024..=2048).contains(&e)));
    assert!(w.obj.contains(&2048));
}

#[test]
fn step_weights_without_constraints_ports_or_violations_say_why() {
    let reg = standard();
    let dir = tempfile::tempdir().unwrap();
    // No constraints: PLC0809, no timer.
    let mut none = session(&reg, dir.path(), None);
    run(&reg, "place.global", &mut none, json!({"init": "center"})).unwrap();
    let (w, notes) = weights_now(&none);
    assert!(w.is_none());
    assert_eq!(notes.len(), 1, "{notes:?}");
    assert_eq!(notes[0].code().as_str(), "PLC0809");
    assert!(
        notes[0]
            .message
            .starts_with("`place.dp.timing` is on and the design has no constraints"),
        "{}",
        notes[0].message
    );
    // No violation: PLC0811 with the worst slack.
    let mut loose = session(&reg, dir.path(), Some(&loose_sdc()));
    run(&reg, "place.global", &mut loose, json!({"init": "center"})).unwrap();
    let (w, notes) = weights_now(&loose);
    assert!(w.is_none());
    let warn: Vec<_> = notes
        .iter()
        .filter(|n| n.code().as_str() == "PLC0811")
        .collect();
    assert_eq!(warn.len(), 1, "{notes:?}");
    assert!(
        warn[0].message.contains("the worst slack is ")
            && warn[0].message.ends_with("every timing weight is 1"),
        "{}",
        warn[0].message
    );
    // No endpoint: PLC0813 naming the count.
    let mut open = session(
        &reg,
        dir.path(),
        Some("set_units -time ps -capacitance fF\nset_load 12 [get_ports {y z}]\n"),
    );
    run(&reg, "place.global", &mut open, json!({"init": "center"})).unwrap();
    let (w, notes) = weights_now(&open);
    assert!(w.is_none());
    assert!(
        notes.iter().any(|n| n.code().as_str() == "PLC0813"
            && n.message
                .contains("no constrained endpoint among 5 endpoints")),
        "{notes:?}"
    );
    assert!(
        notes.iter().all(|n| n.code().as_str() != "PLC0811"),
        "{notes:?}"
    );
    // Ports without an I/O pin: PLC0810.
    let text = std::fs::read_to_string(testdata("small.sdc")).unwrap();
    let mut bare = session(&reg, dir.path(), Some(&text));
    run(&reg, "place.global", &mut bare, json!({"init": "center"})).unwrap();
    run(
        &reg,
        "floorplan.remove_pins",
        &mut bare,
        json!({"status": "all"}),
    )
    .unwrap();
    let (w, notes) = weights_now(&bare);
    assert!(w.is_none());
    assert!(
        notes.iter().any(|n| n.code().as_str() == "PLC0810"
            && n.message.contains("connected ports have no placed I/O pin")),
        "{notes:?}"
    );
}

/// `small.sdc` placed, legalised and detailed with the two step knobs at `on`; the outputs of
/// the two steps, the diagnostics and the positions.
fn place_steps(sdc_text: &str, on: bool) -> (Value, Value, Vec<Diagnostic>, Vec<(i32, i32)>) {
    let reg = standard();
    let dir = tempfile::tempdir().unwrap();
    let mut ctx = session(&reg, dir.path(), Some(sdc_text));
    run(&reg, "place.global", &mut ctx, json!({"init": "center"})).unwrap();
    let _ = events(&mut ctx);
    knob(&mut ctx, "place.lg.timing", KnobValue::Bool(on));
    knob(&mut ctx, "place.dp.timing", KnobValue::Bool(on));
    let lg = run(&reg, "place.legalize", &mut ctx, json!({"scope": "all"})).unwrap();
    let dp = run(&reg, "place.detailed", &mut ctx, json!({})).unwrap();
    let (d, _) = events(&mut ctx);
    (lg, dp, d, positions(&ctx))
}

#[test]
fn timing_weights_of_the_steps_change_the_placement_and_report_their_timer() {
    // The violating paths of `sdc(600)` run through 7 nets of 16. The weights reach the
    // engines (the placement differs from the run without them), the steps report what their
    // timer saw, detailed placement never ends with a longer weighted length than it started
    // with, and the result is the same at 1 and 8 threads.
    let text = sdc(600);
    let (lg_off, dp_off, _, pos_off) = place_steps(&text, false);
    let (lg_on, dp_on, diags, pos_on) = place_steps(&text, true);
    assert!(lg_off["timing"].is_null() && dp_off["timing"].is_null());
    assert!(
        dp_on["weighted_gain_dbu"].as_f64().unwrap() >= 0.0,
        "{dp_on}"
    );
    assert_eq!(
        dp_off["weighted_gain_dbu"].as_f64(),
        dp_off["gain_dbu"].as_f64(),
        "without weights the two gains are one"
    );
    assert!(lg_on["timing"]["wns_ps"].as_f64().unwrap() < 0.0, "{lg_on}");
    assert_eq!(lg_on["timing"]["weighted_nets"].as_u64(), Some(7));
    assert!(dp_on["timing"]["weighted_cells"].as_u64().unwrap() > 0);
    assert!(
        diags
            .iter()
            .all(|d| !d.code().as_str().starts_with("PLC08")),
        "{diags:?}"
    );
    assert_ne!(pos_on, pos_off, "the weights changed nothing");
    let (_, _, _, again) = run_at(8, || place_steps(&text, true)).unwrap();
    assert_eq!(again, pos_on);
    let (_, _, _, one) = run_at(1, || place_steps(&text, true)).unwrap();
    assert_eq!(one, pos_on);
}

#[test]
fn the_weights_of_legalisation_alone_change_the_legal_placement() {
    // `place.lg.timing` with no detailed placement after it: the legal positions differ with
    // the weights, from one global placement.
    let legal = |on: bool| {
        let reg = standard();
        let dir = tempfile::tempdir().unwrap();
        let mut ctx = session(&reg, dir.path(), Some(&sdc(600)));
        run(&reg, "place.global", &mut ctx, json!({"init": "center"})).unwrap();
        let global = positions(&ctx);
        knob(&mut ctx, "place.lg.timing", KnobValue::Bool(on));
        let out = run(&reg, "place.legalize", &mut ctx, json!({"scope": "all"})).unwrap();
        (global, positions(&ctx), out)
    };
    let (global_off, off, out_off) = legal(false);
    let (global_on, on, out_on) = legal(true);
    assert_eq!(global_on, global_off, "one start for both");
    assert!(out_off["timing"].is_null(), "{out_off}");
    assert!(
        out_on["timing"]["weighted_cells"].as_u64().unwrap() > 0,
        "{out_on}"
    );
    assert_ne!(on, off, "the weights changed no legal position");
}

#[test]
fn the_step_knobs_without_a_violation_change_nothing_and_say_so() {
    let (lg_off, dp_off, _, pos_off) = place_steps(&loose_sdc(), false);
    let (lg_on, dp_on, diags, pos_on) = place_steps(&loose_sdc(), true);
    assert_eq!(pos_on, pos_off);
    assert_eq!(lg_on["hpwl_dbu"], lg_off["hpwl_dbu"]);
    assert_eq!(dp_on["hpwl_dbu"], dp_off["hpwl_dbu"]);
    let warn: Vec<_> = diags
        .iter()
        .filter(|d| d.code().as_str() == "PLC0811")
        .collect();
    assert_eq!(warn.len(), 2, "{diags:?}");
    assert!(
        warn[0]
            .message
            .starts_with("`place.lg.timing` is on and the worst slack is ")
    );
    assert!(
        warn[1]
            .message
            .starts_with("`place.dp.timing` is on and the worst slack is ")
    );
}

#[test]
fn legalisation_with_another_scope_does_not_read_the_knob() {
    let reg = standard();
    let dir = tempfile::tempdir().unwrap();
    let text = std::fs::read_to_string(testdata("small.sdc")).unwrap();
    let mut ctx = session(&reg, dir.path(), Some(&text));
    run(&reg, "place.global", &mut ctx, json!({"init": "center"})).unwrap();
    let _ = events(&mut ctx);
    knob(&mut ctx, "place.lg.timing", KnobValue::Bool(true));
    let out = run(
        &reg,
        "place.legalize",
        &mut ctx,
        json!({"scope": "illegal"}),
    )
    .unwrap();
    assert!(out["timing"].is_null());
    let (diags, _) = events(&mut ctx);
    let notes: Vec<_> = diags
        .iter()
        .filter(|d| d.code().as_str() == "PLC0812")
        .collect();
    assert_eq!(notes.len(), 1, "{diags:?}");
    assert_eq!(
        notes[0].message,
        "`place.lg.timing` is on and the scope is not `all`: the cells are not weighted by timing"
    );
    // With the knob off there is no note.
    knob(&mut ctx, "place.lg.timing", KnobValue::Bool(false));
    run(
        &reg,
        "place.legalize",
        &mut ctx,
        json!({"scope": "illegal"}),
    )
    .unwrap();
    let (diags, _) = events(&mut ctx);
    assert!(diags.iter().all(|d| d.code().as_str() != "PLC0812"));
}

#[test]
fn detailed_placement_reports_the_figures_of_its_timer_before_and_after() {
    // The figures after the step are those of a timer built on the placement the step left,
    // and the figures before are those of the timer on the legal placement it started from.
    let reg = standard();
    let dir = tempfile::tempdir().unwrap();
    let mut ctx = session(&reg, dir.path(), Some(&sdc(600)));
    run(&reg, "place.global", &mut ctx, json!({"init": "center"})).unwrap();
    run(&reg, "place.legalize", &mut ctx, json!({"scope": "all"})).unwrap();
    let (start, _) = weights_now(&ctx);
    let start = start.unwrap();
    let dp = run(&reg, "place.detailed", &mut ctx, json!({})).unwrap();
    let (end, _) = weights_now(&ctx);
    let end = end.unwrap();
    assert!(dp["moves"].as_u64().unwrap() > 0, "{dp}");
    let f = |k: &str, v: &str| dp[k][v].as_f64().unwrap();
    assert!(close(f("timing", "wns_ps"), start.wns_ps), "{dp}");
    assert!(close(f("timing", "tns_ps"), start.tns_ps), "{dp}");
    assert!(close(f("timing_after", "wns_ps"), end.wns_ps), "{dp}");
    assert!(close(f("timing_after", "tns_ps"), end.tns_ps), "{dp}");
    assert!(f("timing", "tns_ps") <= f("timing", "wns_ps"), "{dp}");
    assert_ne!(
        f("timing_after", "wns_ps"),
        f("timing", "wns_ps"),
        "the step moved cells and the figure did not follow: {dp}"
    );
}

#[test]
fn rank_metric_per_update() {
    // Output delay 714 ps on y: the worst path (y, m1, q1) has criticality 1 and the path of c
    // (c, x1, x2) has 144.41 / 288.1 = 0.5. With the bound 1.5 both sets sit at it after the
    // first update, so the rank is 1; with a bound of 1000 the second update separates them.
    let (_, capped) = updates(&sdc(714), 1.5, 2);
    assert_eq!(capped.len(), 2);
    for s in &capped {
        let r = s.rank.expect("both sets are populated");
        assert!(close(r, 1.0), "{r}");
    }
    let (_, free) = updates(&sdc(714), 1000.0, 2);
    let (r1, r2) = (free[0].rank.unwrap(), free[1].rank.unwrap());
    assert!(r1 > 1.3 && r2 > r1, "{r1} {r2}");
}
