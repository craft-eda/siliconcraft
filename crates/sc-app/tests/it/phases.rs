//! The phase recording layer: keys, counts, times, order and the file. The layer is tested
//! with `with_default`, so no test here installs the global subscriber.
#![allow(
    clippy::disallowed_methods,
    reason = "the tests spin on a clock: the recorded times are measurements, not results"
)]

use std::sync::Arc;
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

fn spin(d: Duration) {
    let t = Instant::now();
    while t.elapsed() < d {
        std::hint::black_box(0_u64);
    }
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
    let rec = Recorder::new(Some(Box::new(|| Some(1))));
    let r = record(&rec, || {
        let _s = info_span!("step", path = "s1").entered();
        let _a = info_span!("phase", name = "a").entered();
        std::thread::sleep(Duration::from_millis(100));
    });
    let a = row(&r, "s1", "a");
    let share = a.one_thread_s.unwrap() / a.wall_s;
    assert!((0.3..=1.0).contains(&share), "{share}");
}

#[cfg(target_os = "linux")]
#[test]
fn a_serial_phase_has_one_thread_share_near_one() {
    // On a machine under heavy load another thread of the process can be runnable at a sample
    // (the share is then too low, never too high), so the best of up to six spins counts. A sampler
    // that adds nothing fails all of them.
    let mut best = Vec::new();
    for _ in 0..6 {
        let rec = Recorder::new(Some(Box::new(sc_app::phases::proc_running_tasks)));
        let r = record(&rec, || {
            let _s = info_span!("step", path = "s1").entered();
            let _a = info_span!("phase", name = "spin").entered();
            spin(Duration::from_millis(200));
        });
        let a = row(&r, "s1", "spin");
        assert!(a.wall_s >= 0.2, "{}", a.wall_s);
        // A spin that got little CPU was starved by other jobs: it says nothing.
        if a.cpu_s < 0.1 {
            best.push(-1.0);
            continue;
        }
        let share = a.one_thread_s.unwrap() / a.wall_s;
        assert!(share <= 1.0, "share {share}, wall {}", a.wall_s);
        if share >= 0.8 {
            return;
        }
        best.push(share);
    }
    panic!("no spin reached a one-thread share of 0.8: {best:?}");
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
    assert_eq!(v["threads"], 3);
    let p = &v["phases"][0];
    assert_eq!(p["step"], "s1");
    assert_eq!(p["path"], "a");
    assert_eq!(p["calls"], 1);
    assert!(p["wall_s"].is_f64() && p["cpu_s"].is_f64());
    assert!(p.get("one_thread_s").is_none(), "{p}");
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
/// small routed fixture of the route tests ends clean, so no repair round runs.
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
    "windows",
    "pieces",
    "route",
    "picks",
    "swap_access",
    "repair_build",
    "check",
    "tidy",
];

#[test]
fn detailed_route_records_its_phases() {
    let reg = crate::timing_driven::standard();
    let mut ctx = crate::route_detailed::placed();
    let meta = reg.command("route.detailed").unwrap().meta();
    ctx.env.live = sc_api::live::Live::unlistened("droute".into(), meta.phases)
        .with_optional(meta.optional_phases);
    crate::timing_driven::run(
        &reg,
        "route.global",
        &mut ctx,
        serde_json::json!({"tile_um": 6.9, "min_layer": "met1", "max_layer": "met5"}),
    )
    .unwrap();
    let rec = Recorder::new(None);
    let r = record(&rec, || {
        let _s = info_span!("step", path = "droute").entered();
        crate::timing_driven::run(&reg, "route.detailed", &mut ctx, serde_json::json!({})).unwrap();
    });
    let paths: Vec<&str> = r.phases.iter().map(|p| p.path.as_str()).collect();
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
    ctx.env.live = sc_api::live::Live::unlistened("access".into(), meta.phases);
    let rec = Recorder::new(None);
    let r = record(&rec, || {
        let _s = info_span!("step", path = "access").entered();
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
