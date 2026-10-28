//! Tests of the timing-driven weights on the small sky130 design of `sc-timing`, floorplanned.

#![allow(
    clippy::unwrap_used,
    clippy::too_many_lines,
    clippy::float_cmp,
    clippy::many_single_char_names,
    reason = "test code"
)]

use std::sync::OnceLock;

use sc_api::diag::Diagnostic;
use sc_api::knob::{KnobValue, Knobs};
use sc_db::Db;
use sc_kernel::{Ctx, Job};
use sc_libbuild::{LibFitKnobs, LibSyntheticKnobs};
use sc_place::knobs::{PlaceGlobalKnobs, PlaceMlgKnobs, PlaceTimingKnobs};
use sc_place::{NetWeigher, PlaceModel};
use sc_timing::source::netlist::NetlistSource;
use sc_timing::source::{SrcPin, TimingSource as _};
use sc_timing::{TimingKnobs, WireKnobs};
use serde_json::{Value, json};

use super::{TimerWeigher, require_constraints};
use crate::{BuildId, Registry};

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
        .chain(PlaceTimingKnobs::defs())
        .chain(TimingKnobs::defs())
        .chain(WireKnobs::defs())
        .chain([
            sc_kernel::backend_knob("place"),
            sc_kernel::backend_knob("sta"),
        ])
    {
        ctx.env.knobs.insert(d.name, d.default);
    }
    ctx.env.step = "global".into();
    ctx
}

fn run(reg: &Registry, id: &str, ctx: &mut Ctx, p: Value) -> Result<Value, Diagnostic> {
    reg.command(id).unwrap().run_json(ctx, p)
}

fn testdata(name: &str) -> String {
    std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../sc-timing/testdata")
        .join(name)
        .display()
        .to_string()
}

/// The sky130 `.sclib` built from the cell LEFs, where `edit` changes the text of each.
fn build_sclib(edit: impl Fn(&str, String) -> String) -> (tempfile::TempDir, String) {
    let dir = tempfile::tempdir().unwrap();
    let hd = sc_io::testdata::sky130_hd();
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
    (dir, out)
}

/// The sky130 `.sclib`, built once.
fn sclib() -> &'static str {
    static LIB: OnceLock<(tempfile::TempDir, String)> = OnceLock::new();
    &LIB.get_or_init(|| build_sclib(|_, text| text)).1
}

/// The sky130 `.sclib` where `and2_1` is two rows high: a macro for the placer.
fn sclib_with_macro() -> &'static str {
    static LIB: OnceLock<(tempfile::TempDir, String)> = OnceLock::new();
    &LIB.get_or_init(|| {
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
}

/// A floorplanned session on `small.v`. `sdc` is the text of the constraints, if any.
fn session(reg: &Registry, dir: &std::path::Path, sdc: Option<&str>) -> Ctx {
    session_with(reg, dir, sdc, sclib())
}

/// [`session`] on the library `lib`.
fn session_with(reg: &Registry, dir: &std::path::Path, sdc: Option<&str>, lib: &str) -> Ctx {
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
        json!({"files": [testdata("small.v")]}),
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
            "io_layer": "met2",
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

fn timing_on(ctx: &mut Ctx, start: i64, interval: i64) {
    knob(ctx, "place.timing.enabled", KnobValue::Bool(true));
    knob(ctx, "place.timing.start_iter", KnobValue::Int(start));
    knob(ctx, "place.timing.interval", KnobValue::Int(interval));
}

fn events(ctx: &mut Ctx) -> (Vec<Diagnostic>, Vec<sc_api::event::Metric>) {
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
    let due = |start: i64, interval: i64| {
        let knobs = PlaceTimingKnobs {
            enabled: true,
            start_iter: start,
            interval,
            alpha: 0.5,
            weight_max: 1000.0,
        };
        let w = TimerWeigher::new(
            &snap,
            &m,
            &knobs,
            &TimingKnobs::default(),
            &WireKnobs::default(),
            &job,
        )
        .unwrap();
        (0..=60).filter(|&i| w.due(i)).collect::<Vec<usize>>()
    };
    // The defaults of DP4-22 section IV-B: from iteration 500, every 15.
    let d = PlaceTimingKnobs::default();
    assert_eq!(
        (d.start_iter, d.interval, d.alpha, d.enabled, d.weight_max),
        (500, 15, 0.5, false, 5.0)
    );
    assert_eq!(due(20, 15), [20, 35, 50]);
    // Iteration 0 is the call before the first gradient, never a timing iteration.
    assert_eq!(due(1, 20), [1, 21, 41]);
    assert_eq!(due(58, 1), [58, 59, 60]);
    assert_eq!(due(61, 5), Vec::<usize>::new());
}

#[test]
fn missing_constraints_is_plc0801() {
    let reg = standard();
    let dir = tempfile::tempdir().unwrap();
    let mut ctx = session(&reg, dir.path(), None);
    timing_on(&mut ctx, 1, 1);
    let before = ctx.db.snapshot();
    let e = run(&reg, "place.global", &mut ctx, json!({"init": "center"})).unwrap_err();
    assert_eq!(e.code().as_str(), "PLC0801", "{e:?}");
    assert!(e.message.contains("has no constraints"), "{}", e.message);
    assert!(e.message.contains("io.read_sdc"), "{}", e.message);
    let after = ctx.db.snapshot();
    assert_eq!(before.epoch, after.epoch);
    assert!(require_constraints(&after).is_err());
    // With the knob off the same design places.
    knob(&mut ctx, "place.timing.enabled", KnobValue::Bool(false));
    run(&reg, "place.global", &mut ctx, json!({"init": "center"})).unwrap();
}

/// Places `small.v` (no timing), then the weights of one timing update on that placement.
fn one_update(sdc_text: &str, weight_max: f64) -> (Vec<(String, f64)>, Vec<super::UpdateStat>) {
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
        interval: 1,
        alpha: 0.5,
        weight_max,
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
    let weights = w.weights(1, &x, &y, &m, &job).unwrap();
    let d = &snap.design;
    let named = (0..m.net_count())
        .filter(|&n| !m.nets.row(n).is_empty())
        .map(|n| {
            let name = d
                .names
                .get(d.nets.name.get(u32::try_from(n).unwrap()).raw())
                .to_string();
            (name, weights[n])
        })
        .collect();
    (named, w.stats().to_vec())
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
    // (setup slack -137.0992 ps in the timer; the same value is the worst slack of the design).
    // The criticality of every net on it is slack / wns = 1, so after one update its weight is
    // exp(ln(1 + 1)) = 2; every other net has a positive slack, criticality 0, weight 1.
    let text = std::fs::read_to_string(testdata("small.sdc")).unwrap();
    let (named, stats) = one_update(&text, 1000.0);
    assert_eq!(stats.len(), 1);
    assert_eq!((stats[0].iter, stats[0].weighted), (1, 3));
    assert!(
        close(stats[0].wns, -137.099_164_556_197_37),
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
    // Output delay 600 ps on y adds a second violating path, now the worst (-165.0316 ps).
    // The path of c has the ratio 137.0992 / 165.0316 = 0.8307, so the weight 1.8307; the nets
    // on the worst path have the weight 2; q3, m2 and the others stay 1.
    let (named, stats) = one_update(&sdc(600), 1000.0);
    assert!(
        close(stats[0].wns, -165.031_570_601_756_93),
        "{}",
        stats[0].wns
    );
    let w = |n: &str| named.iter().find(|(m, _)| m == n).unwrap().1;
    let ratio = 137.099_164_556_197_37 / 165.031_570_601_756_93;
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
    // The knob changed the step: the weights are in the objective only when it is on.
    let (_, met_off) = events(&mut off);
    assert!(met_off.iter().all(|m| !m.name.starts_with("place.timing")));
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
    let (_, met) = events(&mut on);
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
    knob(&mut ctx, "place.timing.enabled", KnobValue::Bool(true));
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
            assert_eq!(Some(at), src.location(pin), "pin {p}");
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
        .filter(|&i| *d.insts.orient.get(i) != sc_core::geom::Orient::N)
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
        interval: 1,
        alpha: 0.5,
        weight_max: 1000.0,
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
        *p = sc_core::geom::Point {
            x: 10 * p.x,
            y: 10 * p.y,
        };
    }
    let mut fresh = make(&m10);
    assert_eq!(wns_after(&mut fresh, 10), far);
    assert_eq!(wns_after(&mut moved, 1), near);
}

/// The updates of a metric as `(iteration, value)`.
fn series(met: &[sc_api::event::Metric], name: &str) -> Vec<(u32, f64)> {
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

#[test]
fn mixed_size_updates_per_phase() {
    let reg = standard();
    let dir = tempfile::tempdir().unwrap();
    let mut ctx = macro_session(&reg, dir.path(), 3, 2);
    let out = run(&reg, "place.global", &mut ctx, json!({"init": "center"})).unwrap();
    assert_eq!(out["macros"], 1);
    let (diags, met) = events(&mut ctx);
    // Each phase counts its own iterations from 1: mGP ran 78, cGP 79 (the overflow metrics
    // carry one entry per iteration), and each updates at 3, 5, 7, ... within its range.
    let mgp = series(&met, "place.global.overflow").len();
    let cgp = series(&met, "place.global.cgp.overflow").len();
    assert_eq!((mgp, cgp), (78, 79));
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
            "place.timing.cgp.tns",
            "place.timing.cgp.weighted",
            "place.timing.cgp.wns",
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
    // 100 is within the 102 iterations of mGP (106 without weights; the weights from iteration
    // 100 end it earlier) and past the iterations of cGP: updates at 100 and 102 in mGP, none
    // in cGP, and no PLC0803.
    let reg = standard();
    let dir = tempfile::tempdir().unwrap();
    let mut ctx = macro_session(&reg, dir.path(), 100, 2);
    run(&reg, "place.global", &mut ctx, json!({"init": "center"})).unwrap();
    let (diags, met) = events(&mut ctx);
    assert_eq!(series(&met, "place.global.overflow").len(), 102);
    let cgp = series(&met, "place.global.cgp.overflow").len();
    assert!(cgp < 100, "{cgp}");
    let at: Vec<u32> = series(&met, "place.timing.wns")
        .iter()
        .map(|s| s.0)
        .collect();
    assert_eq!(at, [100, 102]);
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
        "global placement ran 106 iterations in place.global and 12 iterations in place.global.cgp and place.timing.start_iter is 110, so no net was weighted"
    );
    assert_eq!(series(&met, "place.timing.cgp.wns"), []);
}

#[test]
fn timing_wire_is_overridden_with_a_note() {
    let reg = standard();
    let dir = tempfile::tempdir().unwrap();
    let text = std::fs::read_to_string(testdata("small.sdc")).unwrap();
    // `timing.wire` is `none` by default.
    let mut ctx = session(&reg, dir.path(), Some(&text));
    timing_on(&mut ctx, 20, 15);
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
    // The knob the user set is the one the timer uses: no note.
    let mut ctx = session(&reg, dir.path(), Some(&text));
    timing_on(&mut ctx, 20, 15);
    knob(&mut ctx, "timing.wire", KnobValue::Str("steiner".into()));
    run(&reg, "place.global", &mut ctx, json!({"init": "center"})).unwrap();
    let (diags, _) = events(&mut ctx);
    assert!(
        diags.iter().all(|d| d.code().as_str() != "PLC0804"),
        "{diags:?}"
    );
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
    let one = |met: &[sc_api::event::Metric], n: &str| -> f64 {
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
