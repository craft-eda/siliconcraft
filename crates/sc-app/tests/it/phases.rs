//! The phase recording layer: keys, counts, times, order and the file. The layer is tested
//! with `with_default`, so no test here installs the global subscriber.
#![allow(
    clippy::disallowed_methods,
    reason = "the tests spin on a clock: the recorded times are measurements, not results"
)]
#![allow(clippy::unwrap_used, reason = "test code")]

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use sc_app::phases::{PhaseLayer, Recorder, Report, set_enabled, write_run};
use tracing::info_span;
use tracing_subscriber::layer::SubscriberExt as _;

/// Runs `f` under a registry with only the phase layer, and returns what it recorded.
fn record(rec: &Arc<Recorder>, f: impl FnOnce()) -> Report {
    rec.start();
    let sub = tracing_subscriber::registry().with(PhaseLayer::new(Arc::clone(rec)));
    tracing::subscriber::with_default(sub, f);
    rec.finish()
}

fn row<'a>(r: &'a Report, step: &str, path: &str) -> &'a sc_app::phases::PhaseRow {
    r.phases
        .iter()
        .find(|p| p.step == step && p.path == path)
        .unwrap_or_else(|| panic!("no row {step} {path}: {:?}", r.phases))
}

#[test]
fn nested_phases_get_their_own_paths() {
    let rec = Recorder::new(None);
    let r = record(&rec, || {
        let _s = info_span!("step", path = "s1").entered();
        let _a = info_span!("phase", name = "a").entered();
        for _ in 0..2 {
            let _b = info_span!("phase", name = "b").entered();
        }
    });
    assert_eq!(r.phases.len(), 2, "{:?}", r.phases);
    assert_eq!(row(&r, "s1", "a").calls, 1);
    assert_eq!(row(&r, "s1", "a/b").calls, 2);
}

#[test]
fn the_fields_of_the_live_spans_do_not_change_the_names() {
    let rec = Recorder::new(None);
    let r = record(&rec, || {
        let _s = info_span!("step", run = 7u64, path = %"s1", command = %"c").entered();
        let _a = info_span!("phase", name = "a", unit = "", total = 5u64).entered();
    });
    assert_eq!(row(&r, "s1", "a").calls, 1);
}

#[test]
fn wall_covers_the_children() {
    let rec = Recorder::new(None);
    let r = record(&rec, || {
        let _s = info_span!("step", path = "s1").entered();
        let _a = info_span!("phase", name = "a").entered();
        std::thread::sleep(Duration::from_millis(100));
        let _b = info_span!("phase", name = "b").entered();
        std::thread::sleep(Duration::from_millis(50));
    });
    let (a, b) = (row(&r, "s1", "a"), row(&r, "s1", "a/b"));
    // Sleeps last at least their time; a loaded machine only makes them longer.
    assert!(b.wall_s >= 0.050 && b.wall_s < 1.0, "{}", b.wall_s);
    assert!(a.wall_s >= 0.150 && a.wall_s < 2.0, "{}", a.wall_s);
    assert!(a.wall_s >= b.wall_s + 0.100, "{} {}", a.wall_s, b.wall_s);
}

#[test]
fn a_waited_for_child_counts_in_the_cpu_of_the_phase() {
    let rec = Recorder::new(None);
    let r = record(&rec, || {
        let _s = info_span!("step", path = "s1").entered();
        let _a = info_span!("phase", name = "child").entered();
        let status = std::process::Command::new("sh")
            .args(["-c", "i=0; while [ $i -lt 1500000 ]; do i=$((i+1)); done"])
            .status()
            .expect("sh runs");
        assert!(status.success());
    });
    let a = row(&r, "s1", "child");
    // The child burns well over 0.2 s of CPU; this thread only waits.
    assert!(a.cpu_s >= 0.2, "cpu_s {} wall_s {}", a.cpu_s, a.wall_s);
}

#[test]
fn first_open_order_is_kept() {
    let rec = Recorder::new(None);
    let r = record(&rec, || {
        for step in ["s2", "s1"] {
            let _s = info_span!("step", path = step).entered();
            for name in ["z", "m", "a"] {
                let _p = info_span!("phase", name).entered();
            }
        }
        let _s = info_span!("step", path = "s2").entered();
        let _p = info_span!("phase", name = "late").entered();
    });
    let keys: Vec<(&str, &str)> = r
        .phases
        .iter()
        .map(|p| (p.step.as_str(), p.path.as_str()))
        .collect();
    assert_eq!(
        keys,
        [
            ("s2", "z"),
            ("s2", "m"),
            ("s2", "a"),
            ("s1", "z"),
            ("s1", "m"),
            ("s1", "a"),
            ("s2", "late"),
        ]
    );
}

#[test]
fn a_nested_instance_of_the_same_key_counts_once() {
    let rec = Recorder::new(None);
    let r = record(&rec, || {
        let _s = info_span!("step", path = "s1").entered();
        let outer = info_span!("phase", name = "a").entered();
        std::thread::sleep(Duration::from_millis(100));
        // A second instance of the same key, opened by a thread without the parent.
        let inner = info_span!(parent: None, "phase", name = "a").entered();
        std::thread::sleep(Duration::from_millis(200));
        drop(inner);
        drop(outer);
    });
    let a = row(&r, "s1", "a");
    assert_eq!(a.calls, 2);
    // Counted once: 100 + 200 ms. Counted twice it would be 500 ms.
    assert!(a.wall_s >= 0.300 && a.wall_s < 0.450, "{}", a.wall_s);
}

#[test]
fn worker_threads_key_by_their_parents() {
    let rec = Recorder::new(None);
    let r = record(&rec, || {
        let step = info_span!("step", path = "s1");
        let _s = step.enter();
        let outer = info_span!("phase", name = "a").entered();
        let outer_id = outer.clone();
        // The default dispatcher is per thread: a worker needs the one of the test.
        let dispatch = tracing::dispatcher::get_default(Clone::clone);
        std::thread::scope(|sc| {
            sc.spawn(|| {
                tracing::dispatcher::with_default(&dispatch, || {
                    let _w = info_span!(parent: &outer_id, "phase", name = "w").entered();
                });
            });
            // No parent at all: the step that is open takes it.
            sc.spawn(|| {
                tracing::dispatcher::with_default(&dispatch, || {
                    let _w = info_span!(parent: None, "phase", name = "orphan").entered();
                });
            });
        });
    });
    assert_eq!(row(&r, "s1", "a/w").calls, 1);
    assert_eq!(row(&r, "s1", "orphan").calls, 1);
}

#[test]
fn without_proc_the_one_thread_time_is_absent() {
    let rec = Recorder::new(None);
    let r = record(&rec, || {
        let _s = info_span!("step", path = "s1").entered();
        let _a = info_span!("phase", name = "a").entered();
        std::thread::sleep(Duration::from_millis(30));
    });
    assert_eq!(row(&r, "s1", "a").one_thread_s, None);
}

#[test]
fn an_injected_source_with_many_running_tasks_adds_nothing() {
    let rec = Recorder::new(Some(Box::new(|| Some(4))));
    let r = record(&rec, || {
        let _s = info_span!("step", path = "s1").entered();
        let _a = info_span!("phase", name = "a").entered();
        std::thread::sleep(Duration::from_millis(60));
    });
    assert_eq!(row(&r, "s1", "a").one_thread_s, Some(0.0));
}

#[test]
fn an_injected_source_with_one_running_task_adds_the_interval() {
    // The phase stays open until the sampler has looked a few times, not for a fixed time: a
    // loaded host may not schedule the sampler within any window chosen here.
    let calls = Arc::new(AtomicUsize::new(0));
    let seen = Arc::clone(&calls);
    let rec = Recorder::new(Some(Box::new(move || {
        seen.fetch_add(1, Ordering::SeqCst);
        Some(1)
    })));
    let r = record(&rec, || {
        let _s = info_span!("step", path = "s1").entered();
        let _a = info_span!("phase", name = "a").entered();
        let before = calls.load(Ordering::SeqCst);
        while calls.load(Ordering::SeqCst) < before + 6 {
            std::thread::sleep(Duration::from_millis(1));
        }
    });
    let a = row(&r, "s1", "a");
    let one = a.one_thread_s.unwrap();
    assert!(one > 0.0 && one <= a.wall_s, "{one} of {}", a.wall_s);
}

#[cfg(target_os = "linux")]
#[test]
fn a_phase_has_the_memory_that_was_resident_in_it() {
    const SIZE: usize = 256 << 20;
    let calls = Arc::new(AtomicUsize::new(0));
    let seen = Arc::clone(&calls);
    let rec = Recorder::new(Some(Box::new(move || {
        seen.fetch_add(1, Ordering::SeqCst);
        Some(4)
    })));
    // The sampler notes the memory after it asked the source, so the second call says that it did.
    let looked = || {
        let before = calls.load(Ordering::SeqCst);
        while calls.load(Ordering::SeqCst) < before + 2 {
            std::thread::sleep(Duration::from_millis(1));
        }
    };
    let r = record(&rec, || {
        let _s = info_span!("step", path = "s1").entered();
        let small = info_span!("phase", name = "small").entered();
        looked();
        drop(small);
        let _large = info_span!("phase", name = "large").entered();
        let block = std::hint::black_box(vec![1u8; SIZE]);
        looked();
        drop(block);
    });
    let of = |name| row(&r, "s1", name).peak_rss_bytes.unwrap();
    let more = of("large").saturating_sub(of("small"));
    assert!(
        more > SIZE as u64 / 2,
        "{} and {}",
        of("small"),
        of("large")
    );
}

#[test]
fn a_serial_phase_counts_every_interval_between_its_samples() {
    // The sampler is a fake that sees one running task and notes when it was called. The loop
    // takes the time of an interval end just before the call and sleeps after it, so call k-1
    // comes before the end of interval k. The sampler also calls while only the step is open,
    // before the phase opens and after it closes, so the bound uses only the calls made while
    // the phase is open: from the first call after the phase opened (`first`) to the calls seen
    // before it closes (`seen`). The counted intervals are contiguous, the phase opened before
    // call `first`, and interval seen-2 is counted before call seen-1, so before the phase
    // closes. Their sum is at least the span from call `first` to call seen-3, however loaded
    // the machine is, and never more than the wall time.
    let calls: Arc<Mutex<Vec<Instant>>> = Arc::default();
    let pushed = Arc::clone(&calls);
    let rec = Recorder::new(Some(Box::new(move || {
        pushed.lock().unwrap().push(Instant::now());
        Some(1)
    })));
    let mut window = None;
    let r = record(&rec, || {
        let _s = info_span!("step", path = "s1").entered();
        let a = info_span!("phase", name = "serial").entered();
        let opened = Instant::now();
        let before = calls.lock().unwrap().len();
        // Stay open until the sampler has looked a dozen times since the phase opened.
        let seen = loop {
            let n = calls.lock().unwrap().len();
            if n >= before + 12 {
                break n;
            }
            std::thread::sleep(Duration::from_millis(1));
        };
        drop(a);
        window = Some((opened, seen));
    });
    let (opened, seen) = window.unwrap();
    let a = row(&r, "s1", "serial");
    let calls = calls.lock().unwrap();
    // A call counted in `before` may still have been made after `opened`; the bound needs the
    // first call made after it.
    let first = (0..seen).find(|&i| calls[i] >= opened).unwrap();
    assert!(seen >= first + 3, "calls {seen}, first {first}");
    let span = calls[seen - 3].duration_since(calls[first]).as_secs_f64();
    let one = a.one_thread_s.unwrap();
    assert!(one >= span, "one thread {one}, counted span {span}");
    assert!(one <= a.wall_s, "one thread {one}, wall {}", a.wall_s);
}

#[cfg(target_os = "linux")]
#[test]
fn the_proc_sampler_counts_a_running_thread_of_the_process() {
    // Smoke test of the real source: it answers, and a spinning thread is a running task (the
    // caller itself is not counted). A runnable thread is in state R even when it is starved.
    use std::sync::atomic::AtomicBool;
    let stop = AtomicBool::new(false);
    std::thread::scope(|sc| {
        sc.spawn(|| {
            while !stop.load(Ordering::Relaxed) {
                std::hint::black_box(0_u64);
            }
        });
        let n = loop {
            let n = sc_app::phases::proc_running_tasks();
            assert!(n.is_some(), "no /proc task listing");
            if n >= Some(1) {
                break n;
            }
            std::thread::yield_now();
        };
        stop.store(true, Ordering::Relaxed);
        assert!(n >= Some(1));
    });
}

#[test]
fn the_file_has_the_published_shape() {
    let rec = Recorder::new(None);
    let r = record(&rec, || {
        let _s = info_span!("step", path = "s1").entered();
        let _a = info_span!("phase", name = "a").entered();
    });
    let dir = tempfile::tempdir().unwrap();
    r.write(dir.path(), 3).unwrap();
    let text = std::fs::read_to_string(dir.path().join("phases.json")).unwrap();
    let v: serde_json::Value = serde_json::from_str(&text).unwrap();
    assert_eq!(v["schema_version"], 1);
    assert!(v.get("partial").is_none(), "the final file is not partial");
    assert_eq!(v["threads"], 3);
    let p = &v["phases"][0];
    assert_eq!(p["step"], "s1");
    assert_eq!(p["path"], "a");
    assert_eq!(p["calls"], 1);
    assert!(p["wall_s"].is_f64() && p["cpu_s"].is_f64());
    assert!(p.get("one_thread_s").is_none(), "{p}");
    assert!(p.get("peak_rss_bytes").is_none(), "{p}");
    assert_eq!(v["phases"].as_array().unwrap().len(), 1);
}

#[test]
fn no_phases_writes_no_file() {
    let dir = tempfile::tempdir().unwrap();
    set_enabled(false);
    write_run(Some(dir.path())).unwrap();
    assert!(!dir.path().join("phases.json").exists());
    set_enabled(true);
    write_run(Some(dir.path())).unwrap();
    assert!(dir.path().join("phases.json").is_file());
}

#[test]
fn a_span_from_before_a_restart_is_ignored() {
    let rec = Recorder::new(None);
    rec.start();
    let sub = tracing_subscriber::registry().with(PhaseLayer::new(Arc::clone(&rec)));
    let report = tracing::subscriber::with_default(sub, || {
        let _s = info_span!("step", path = "s1").entered();
        // Two entries in the old table, so the old slot is out of range in the new one.
        let _x = info_span!("phase", name = "x").entered();
        let old = info_span!("phase", name = "old");
        rec.start();
        // Enter and exit the span of the old table: no panic, no entry.
        drop(old.entered());
        {
            let _n = info_span!(parent: None, "phase", name = "new").entered();
        }
        rec.finish()
    });
    assert_eq!(report.phases.len(), 1, "{:?}", report.phases);
    assert_eq!(report.phases[0].path, "new");
    assert_eq!(report.phases[0].calls, 1);
}

#[test]
fn a_foreign_step_span_does_not_set_the_step() {
    let rec = Recorder::new(None);
    let r = record(&rec, || {
        let _s = info_span!("step", path = "s1").entered();
        // A span of another crate with the same name and no `path` field.
        let _f = info_span!(target: "other", "step", n = 3).entered();
        let _p = info_span!(parent: None, "phase", name = "orphan").entered();
    });
    assert_eq!(row(&r, "s1", "orphan").calls, 1);
}

/// The phases of `route.detailed` (with the pin access it runs) opens, in first-open order. The
/// clips of row 0 open the phases of every row.
const DROUTE_PHASES: &[&str] = &[
    "unique",
    "group",
    "points",
    "clusters",
    "pairs",
    "pair keys",
    "tables",
    "select",
    "result",
    "guides",
    "track_assignment",
    "swap_access",
    "repair_build",
    "check",
    "clips",
    "rip",
    "edit",
    "repair",
    "loops",
    "best",
    "claim",
    "cut",
    "tidy",
];

#[test]
fn detailed_route_records_its_phases() {
    let reg = crate::timing_driven::standard();
    let mut ctx = crate::route_detailed::placed();
    let meta = reg.command("route.detailed").unwrap().meta();
    let live = || {
        craft_api::live::Live::for_step(
            0,
            "droute".into(),
            "route.detailed",
            meta.phases,
            meta.optional_phases,
            meta.progress,
        )
    };
    ctx.env.live = live();
    crate::timing_driven::run(
        &reg,
        "route.global",
        &mut ctx,
        serde_json::json!({"tile_um": 6.9, "min_layer": "met1", "max_layer": "met3"}),
    )
    .unwrap();
    // The end game runs only when the repair leaves violations; free shorts and spacings without
    // wrong-way steps leave some.
    ctx.env.knobs.insert(
        "route.detailed.wrong_way_factor".to_owned(),
        craft_api::knob::KnobValue::Int(0),
    );
    let rec = Recorder::new(None);
    let r = record(&rec, || {
        // The handle is made under the recording subscriber: its spans belong to it.
        ctx.env.live = live();
        let _s = ctx.env.live.step_span().entered();
        crate::timing_driven::run(&reg, "route.detailed", &mut ctx, serde_json::json!({})).unwrap();
    });
    // `compact` and `rebuild` open when the edits of the repair leave enough dead shapes, and
    // `congest` opens from iteration 7 on; whether they do depends on the routes, so they are not
    // compared.
    let paths: Vec<&str> = r
        .phases
        .iter()
        .map(|p| p.path.as_str())
        .filter(|p| !["compact", "rebuild", "congest"].contains(p))
        .collect();
    assert_eq!(paths, DROUTE_PHASES, "{:?}", r.phases);
    for p in &r.phases {
        assert_eq!(p.step, "droute");
        assert!(p.calls >= 1 && p.wall_s >= 0.0, "{p:?}");
    }
}

#[test]
fn pin_access_records_its_phases() {
    let reg = crate::timing_driven::standard();
    let mut ctx = crate::route_detailed::placed();
    let meta = reg.command("route.pin_access").unwrap().meta();
    let rec = Recorder::new(None);
    let r = record(&rec, || {
        // The handle is made under the recording subscriber: its spans belong to it.
        ctx.env.live = craft_api::live::Live::for_step(
            0,
            "access".into(),
            "route.pin_access",
            meta.phases,
            &[],
            &[],
        );
        let _s = ctx.env.live.step_span().entered();
        crate::timing_driven::run(
            &reg,
            "route.pin_access",
            &mut ctx,
            serde_json::json!({"min_layer": "met1", "max_layer": "met5"}),
        )
        .unwrap();
    });
    let paths: Vec<&str> = r.phases.iter().map(|p| p.path.as_str()).collect();
    assert_eq!(paths, &DROUTE_PHASES[..9], "{:?}", r.phases);
}

/// A placed, legal design with its clock tree built and its global route, one command at a time
/// like a flow. The phases of each command, as `(path, calls)` in first-open order.
struct Pnr {
    reg: sc_app::Registry,
    ctx: craft_kernel::Ctx,
    dir: tempfile::TempDir,
}

impl Pnr {
    fn new() -> Self {
        let reg = crate::timing_driven::standard();
        let mut ctx = crate::timing_driven::new_ctx();
        for d in reg.knobs() {
            ctx.env.knobs.insert(d.name.clone(), d.default.clone());
        }
        // The phases of `place.global` below are those without the timer, which is on by default.
        ctx.env.knobs.insert(
            "place.timing.enabled".to_owned(),
            craft_api::knob::KnobValue::Bool(false),
        );
        let dir = tempfile::tempdir().unwrap();
        let (v, c) = (dir.path().join("d.v"), dir.path().join("d.sdc"));
        std::fs::write(&v, crate::timing_driven::generated::verilog(1500, 742)).unwrap();
        std::fs::write(&c, crate::timing_driven::generated::sdc(2000)).unwrap();
        let mut p = Self { reg, ctx, dir };
        let sclib = crate::timing_driven::sclib(&p.reg);
        p.plain(
            "lib.load",
            serde_json::json!({"corner": "tt", "sclib": [sclib]}),
        );
        p.plain("io.read_verilog", serde_json::json!({"files": [v]}));
        p.plain("io.read_sdc", serde_json::json!({"files": [c]}));
        p.plain(
            "floorplan.init",
            serde_json::json!({
                "utilisation": 0.5, "aspect_ratio": 1.0, "core_margin_um": 2.0,
                "site": "unithd", "io_layers_horizontal": ["met3"], "io_layers_vertical": ["met2"],
            }),
        );
        p.plain(
            "floorplan.supply_nets",
            serde_json::json!({"nets": [
                {"name": "VPWR", "use": "power", "pins": ["VPWR", "VPB"]},
                {"name": "VGND", "use": "ground", "pins": ["VGND", "VNB"]},
            ]}),
        );
        p.plain("floorplan.pdn_plan", serde_json::json!({}));
        p
    }

    fn plain(&mut self, id: &str, params: serde_json::Value) {
        crate::timing_driven::run(&self.reg, id, &mut self.ctx, params).unwrap();
    }

    /// Runs `id` as step `step` and returns the `(path, calls)` of its phases.
    fn phases(&mut self, step: &str, id: &str, params: serde_json::Value) -> Vec<(String, u64)> {
        let meta = self.reg.command(id).unwrap().meta();
        self.ctx.env.step = step.into();
        let rec = Recorder::new(None);
        let r = record(&rec, || {
            // The handle is made under the recording subscriber: its spans belong to it.
            self.ctx.env.live = craft_api::live::Live::for_step(
                0,
                step.into(),
                id,
                meta.phases,
                meta.optional_phases,
                meta.progress,
            );
            let _s = self.ctx.env.live.step_span().entered();
            crate::timing_driven::run(&self.reg, id, &mut self.ctx, params).unwrap();
        });
        let _ = &self.dir;
        r.phases
            .iter()
            .inspect(|p| assert_eq!(p.step, step))
            .map(|p| (p.path.clone(), p.calls))
            .collect()
    }
}

fn paths(rows: &[(String, u64)]) -> Vec<&str> {
    rows.iter().map(|(p, _)| p.as_str()).collect()
}

/// The `nthu` engine opens the phases of an iteration too: the reroute of the segments is the
/// `maze` phase, the rebuild of the two-pin sets `merge`.
fn nthu_phases(s: &mut Pnr) {
    s.ctx.env.knobs.insert(
        "route.global.engine".into(),
        craft_api::knob::KnobValue::Str("nthu".into()),
    );
    s.ctx.env.knobs.insert(
        "route.global.nthu_switch".into(),
        craft_api::knob::KnobValue::Float(0.0),
    );
    let nthu = s.phases(
        "groute_nthu",
        "route.global",
        serde_json::json!({"tile_um": 6.9, "min_layer": "met1", "max_layer": "met3"}),
    );
    let p = paths(&nthu);
    assert_eq!(
        p,
        [
            "iteration",
            "iteration/maze",
            "iteration/merge",
            "iteration/scan"
        ],
        "{nthu:?}"
    );
}

#[test]
fn place_route_cts_and_pdn_steps_record_their_phases() {
    let mut s = Pnr::new();
    let pdn = s.phases("pdn", "floorplan.pdn", serde_json::json!({}));
    // The default plan has a rail strategy and strap strategies: one `straps` and one `vias`
    // phase per strategy.
    let strategies = pdn.iter().find(|(p, _)| p == "straps").unwrap().1;
    assert!(strategies >= 2, "{pdn:?}");
    assert_eq!(paths(&pdn), ["plan", "straps", "vias", "commit"], "{pdn:?}");
    assert_eq!(pdn[2].1, strategies, "{pdn:?}");

    let global = s.phases(
        "global",
        "place.global",
        serde_json::json!({"init": "center"}),
    );
    assert_eq!(
        paths(&global),
        ["model", "density", "global", "commit"],
        "{global:?}"
    );

    let legal = s.phases(
        "legalize",
        "place.legalize",
        serde_json::json!({"scope": "all"}),
    );
    assert_eq!(paths(&legal), ["model", "legalize", "commit"], "{legal:?}");

    // `place.dp.timing` is on by default: the timer of the weights is a phase.
    let detailed = s.phases("detailed", "place.detailed", serde_json::json!({}));
    assert_eq!(
        paths(&detailed),
        ["model", "timer", "detailed", "commit"],
        "{detailed:?}"
    );

    // The passes of the repair are phases inside the one phase of the step: the paths of each
    // pass, and for each pass that makes an edit the edit and the sync.
    let timing = s.phases(
        "timing_legal",
        "optimize",
        serde_json::json!({"phases": ["setup"]}),
    );
    let at = |p: &str| timing.iter().find(|(q, _)| q == p).map(|r| r.1);
    assert_eq!(at("setup"), Some(1), "{timing:?}");
    // The search runs once, and once more after each stall step (at most
    // `opt.repair_timing.stall_rounds`, 2), whose rebuffer opens its own phases: at most 3
    // searches. The band sizing (`opt.sizing.band`, on by default) runs once before the
    // search, with its own phases.
    assert_eq!(at("setup/size_band"), Some(1), "{timing:?}");
    for p in ["size_read", "size_cones"] {
        let path = format!("setup/size_band/{p}");
        assert!(at(&path).is_some(), "{path}: {timing:?}");
    }
    let repairs = at("setup/repair").unwrap();
    assert!((1..=3).contains(&repairs), "{timing:?}");
    assert_eq!(at("setup/strip").is_some(), repairs > 1, "{timing:?}");
    let syncs = at("setup/repair/sync").unwrap();
    assert!(syncs >= 1, "{timing:?}");
    assert_eq!(at("setup/repair/edit"), Some(syncs), "{timing:?}");
    assert!(at("setup/repair/paths").unwrap() >= syncs, "{timing:?}");

    let report = s.phases("summary", "timing.summary", serde_json::json!({}));
    assert_eq!(
        report,
        [("build".into(), 1), ("update".into(), 1)],
        "{report:?}"
    );

    s.ctx.env.knobs.insert(
        "cts.cells".into(),
        craft_api::knob::KnobValue::List(
            ["clkbuf_4", "clkbuf_8", "clkbuf_16"]
                .map(|c| format!("sky130_fd_sc_hd__{c}"))
                .to_vec(),
        ),
    );
    s.ctx.env.knobs.insert(
        "cts.max_slew_ps".into(),
        craft_api::knob::KnobValue::Float(400.0),
    );
    let cts = s.phases("cts", "cts.build", serde_json::json!({}));
    assert_eq!(
        paths(&cts),
        ["check", "build", "build/level", "commit", "legalize"],
        "{cts:?}"
    );

    let groute = s.phases(
        "groute",
        "route.global",
        serde_json::json!({"tile_um": 6.9, "min_layer": "met1", "max_layer": "met3"}),
    );
    let p = paths(&groute);
    assert_eq!(
        &p[..3],
        ["iteration", "iteration/rip_up", "iteration/maze"],
        "{groute:?}"
    );
    // The parts of the maze and the serial steps between its phases nest inside the iteration;
    // the paths are the same whatever the number of iterations.
    assert!(
        p.iter().all(|x| x.starts_with("iteration")) && p.len() <= 18,
        "{groute:?}"
    );
    for part in [
        "iteration/maze/cost_cache",
        "iteration/maze/plan",
        "iteration/merge",
        "iteration/scan",
    ] {
        assert!(p.contains(&part), "{part} in {groute:?}");
    }
    assert!(groute[0].1 >= 1 && groute[1].1 == groute[0].1 && groute[2].1 == groute[0].1);

    nthu_phases(&mut s);
}

#[test]
fn the_sampler_sleeps_longer_when_a_look_is_slow() {
    // A look that takes 40 ms is followed by a sleep of 19 times that, so in one second the
    // sampler looks once or twice. With a fixed 10 ms pause it would look about twenty times.
    let calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let c = Arc::clone(&calls);
    let rec = Recorder::new(Some(Box::new(move || {
        c.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        std::thread::sleep(Duration::from_millis(40));
        Some(4)
    })));
    record(&rec, || {
        let _s = info_span!("step", path = "s1").entered();
        let _a = info_span!("phase", name = "a").entered();
        std::thread::sleep(Duration::from_millis(1500));
    });
    let n = calls.load(std::sync::atomic::Ordering::Relaxed);
    assert!((1..=4).contains(&n), "{n} looks in 1.5 s");
}

#[test]
fn the_table_so_far_is_written_while_the_run_goes_on() {
    // A killed run leaves the last periodic write: the open phase counts its time up to it.
    let dir = tempfile::tempdir().unwrap();
    let rec = Recorder::new(Some(Box::new(|| Some(4))));
    rec.set_snapshot_every(Duration::from_millis(50));
    rec.set_snapshot_dir(Some(dir.path()));
    rec.start();
    let sub = tracing_subscriber::registry().with(PhaseLayer::new(Arc::clone(&rec)));
    tracing::subscriber::with_default(sub, || {
        let _s = info_span!("step", path = "s1").entered();
        let _a = info_span!("phase", name = "a").entered();
        let end = Instant::now() + Duration::from_secs(10);
        while Instant::now() < end && !dir.path().join("phases.json").is_file() {
            std::thread::sleep(Duration::from_millis(20));
        }
        std::thread::sleep(Duration::from_millis(150));
        let text = std::fs::read_to_string(dir.path().join("phases.json")).unwrap();
        let v: serde_json::Value = serde_json::from_str(&text).unwrap();
        assert_eq!(v["partial"], true, "{text}");
        assert_eq!(v["phases"][0]["path"], "a", "{text}");
        assert!(v["phases"][0]["wall_s"].as_f64().unwrap() > 0.0, "{text}");
    });
    rec.finish();
}
