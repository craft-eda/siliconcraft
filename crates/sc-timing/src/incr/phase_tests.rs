//! The phases of a timer build and of a sync that builds again (needs `SC_SKY130_HD`): each is
//! a row under the phase of the command that is open, on the live handle of the job.

use craft_api::live::Live;
use craft_api::live::testing::PhaseLog;
use craft_kernel::Job;

use super::edit::tests::{insert_buffer, insert_buffer_in, knobs};
use super::tests::chain;
use crate::{Timer, WireKnobs};

fn job_in(command: &'static str, phases: &'static [&'static str]) -> (Job, Live) {
    let live = Live::for_step(1, "s".into(), command, phases, &[], &[]);
    let job = Job::new(None);
    job.set_live(&live);
    (job, live)
}

/// A build opens the phases of the timer under the open phase of the command, in order.
#[test]
fn a_timer_build_records_its_phases_under_the_open_phase() {
    let (db, _) = chain();
    let log = PhaseLog::default();
    log.record(|| {
        let (job, live) = job_in("c", &["open"]);
        let _open = live.phase("open");
        let k = knobs(0.125, 1.0);
        let (_t, _) = Timer::from_db_committed(&db, &k, &WireKnobs::default(), &job).unwrap();
    });
    let paths = log.paths();
    assert_eq!(paths[0], "open");
    for p in ["pack", "graph", "constants", "resolve", "tables", "wires"] {
        assert!(
            paths.contains(&format!("open/{p}")),
            "no phase open/{p} in {paths:?}"
        );
    }
    let at = |p: &str| {
        paths
            .iter()
            .position(|x| x == &format!("open/{p}"))
            .unwrap()
    };
    assert!(
        at("pack") < at("graph") && at("graph") < at("resolve"),
        "{paths:?}"
    );
    assert!(
        !paths.iter().any(|p| p.contains("specs")),
        "no phase per specification: {paths:?}"
    );
}

/// A sync that cannot patch the timer builds it again under a `rebuild` phase, which holds the
/// phases of that build; a sync that patches records none.
#[test]
fn a_sync_that_rebuilds_records_a_rebuild_phase_and_a_patch_does_not() {
    let (mut db, _) = chain();
    let k = knobs(0.125, 1.0);
    let (mut t, _) =
        Timer::from_db_committed(&db, &k, &WireKnobs::default(), &Job::new(None)).unwrap();
    t.update(&Job::new(None)).unwrap();
    let log = PhaseLog::default();
    log.record(|| {
        let (job, live) = job_in("c", &["open"]);
        let _open = live.phase("open");
        insert_buffer(&mut db, "b1", &[("g3", "A")]);
        t.sync_db(&db, &job).unwrap();
    });
    let paths = log.paths();
    assert!(!paths.iter().any(|p| p.contains("rebuild")), "{paths:?}");
    // A bulk transaction lists no instance or net: the sync builds again.
    let log = PhaseLog::default();
    log.record(|| {
        let (job, live) = job_in("c", &["open"]);
        let _open = live.phase("open");
        insert_buffer_in(&mut db, "b2", &[("g2", "A")], true);
        t.sync_db(&db, &job).unwrap();
    });
    let paths = log.paths();
    assert!(paths.contains(&"open/rebuild".to_owned()), "{paths:?}");
    assert!(paths.contains(&"open/rebuild/pack".to_owned()), "{paths:?}");
    assert!(
        paths.contains(&"open/rebuild/graph".to_owned()),
        "{paths:?}"
    );
}

/// A hit of the log that is patched records the phases of the second resolution and of the
/// marks under `patch_res`, in order, and no `rebuild`.
#[test]
fn a_patched_hit_records_the_patch_res_phases() {
    let (mut db, _) = chain();
    super::edit::tests::add_sdc_rows(&mut db, "set_false_path -through [get_cells g*]\n", &[]);
    let mut t = super::edit::tests::timer(&db, &knobs(0.125, 1.0));
    let log = PhaseLog::default();
    log.record(|| {
        let (job, live) = job_in("c", &["open"]);
        let _open = live.phase("open");
        insert_buffer(&mut db, "g9", &[("g3", "A")]);
        t.sync_db(&db, &job).unwrap();
    });
    let paths = log.paths();
    assert!(!paths.iter().any(|p| p.contains("rebuild")), "{paths:?}");
    let at = |p: &str| {
        paths
            .iter()
            .position(|x| x == &format!("open/patch_res/{p}"))
            .unwrap_or_else(|| panic!("no phase open/patch_res/{p} in {paths:?}"))
    };
    let order: Vec<usize> = ["input", "case", "resolve", "trace", "diff", "mark"]
        .iter()
        .map(|p| at(p))
        .collect();
    assert!(order.windows(2).all(|w| w[0] < w[1]), "{paths:?}");
}
