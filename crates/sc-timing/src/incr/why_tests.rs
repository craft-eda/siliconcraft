//! The counters of `incr::why` (needs `SC_SKY130_HD`): the cause of each full run of the values,
//! the site of each topology rebuild, what a resolution hit differs in and the rebuilds that
//! follow each other with no read between.

#![allow(
    clippy::many_single_char_names,
    reason = "d is a design, t a timer, x a transaction, s the statistics"
)]

use craft_core::geom::{Orient, Point};
use craft_db::{Db, PlaceStatus};
use craft_kernel::Job;

use super::IncrStats;
use super::edit::tests::{add_sdc_rows, insert_buffer, insert_buffer_in, inst, knobs, pin, timer};
use super::tests::{chain, common};
use super::why::{FullCause, TopoSite};
use crate::Timer;

fn add_sdc(db: &mut Db, text: &str) {
    let mut x = db.begin();
    let text = format!("set_units -time ps -capacitance fF\n{text}");
    x.add_constraints("x.sdc", "default", common::sdc(&text, "x.sdc"))
        .unwrap();
    let _ = x.commit("constraints");
}

fn full(s: &IncrStats, c: FullCause) -> u64 {
    s.full_by_cause[c as usize]
}

fn site(s: &IncrStats, c: TopoSite) -> u64 {
    s.topology_sites[c as usize]
}

/// The names are one per counter, in the order of the discriminants, and a name that starts
/// with `full_after_` is one of the causes that a rebuild leaves.
#[test]
fn the_counter_names_are_unique_and_follow_the_discriminants() {
    for (i, c) in FullCause::ALL.iter().enumerate() {
        assert_eq!(*c as usize, i, "{c:?}");
    }
    for (i, c) in TopoSite::ALL.iter().enumerate() {
        assert_eq!(*c as usize, i, "{c:?}");
    }
    let mut names: Vec<&str> = FullCause::ALL.iter().map(|c| c.name()).collect();
    names.extend(TopoSite::ALL.iter().map(|c| c.name()));
    let n = names.len();
    names.sort_unstable();
    names.dedup();
    assert_eq!(names.len(), n);
    assert!(
        FullCause::ALL
            .iter()
            .all(|c| c.is_rebuild() == c.name().starts_with("full_after_"))
    );
}

/// The first read of a built timer, a full update the caller asks for, and the full update
/// of the fresh timer of `check_full` each count once under their own cause.
#[test]
fn a_full_run_is_counted_under_its_cause() {
    let (mut db, _) = chain();
    let mut t = timer(&db, &knobs(0.125, 1.0));
    let s = t.incr_stats();
    assert_eq!(full(&s, FullCause::FirstBuild), 1, "{s:?}");
    assert_eq!(s.full_by_cause.iter().sum::<u64>(), 1, "{s:?}");
    t.update_full(&Job::new(None)).unwrap();
    let s = t.incr_stats();
    assert_eq!(full(&s, FullCause::UpdateFull), 1, "{s:?}");
    assert_eq!(s.full_by_cause.iter().sum::<u64>(), 2, "{s:?}");
    // A local patch under `check_full` compares with a fresh timer's full run.
    insert_buffer(&mut db, "b1", &[("g3", "A")]);
    t.sync_db(&db, &Job::new(None)).unwrap();
    let s = t.incr_stats();
    assert_eq!((s.rebuilds, s.topology), (0, 1), "{s:?}");
    assert_eq!(full(&s, FullCause::CheckFull), 1, "{s:?}");
    assert_eq!(s.full_by_cause.iter().sum::<u64>(), 3, "{s:?}");
}

/// A vertex that finds other tags than its slots hold makes the update run in full, counted
/// as a slot mismatch and in `tag_changes`.
#[test]
fn a_tag_slot_mismatch_is_counted() {
    let (mut db, _) = chain();
    let k = crate::timer::tests::knobs();
    let job = Job::new(None);
    let (mut t, _) = Timer::from_db_committed(&db, &k, &crate::WireKnobs::default(), &job).unwrap();
    t.update(&job).unwrap();
    let g1 = inst(&db, "g1");
    let mut x = db.begin();
    x.place(g1, Point { x: 460, y: 0 }, Orient::N, PlaceStatus::Placed)
        .unwrap();
    let _ = x.commit("move");
    t.sync_db(&db, &job).unwrap();
    let in0 = t.vertex("in0").unwrap();
    t.corrupt_tag_slot(in0);
    t.update(&job).unwrap();
    let s = t.incr_stats();
    assert_eq!(s.tag_changes, 1, "{s:?}");
    assert_eq!(full(&s, FullCause::TagSlot), 1, "{s:?}");
    assert_eq!(full(&s, FullCause::TagOrder), 0, "{s:?}");
}

/// The caller of a full run names its cause: the tag order check does so for its fallback (no
/// natural edit of the chain gives out-of-order tag IDs, so the plumbing is run directly).
#[test]
fn a_named_cause_is_counted_once_and_taken() {
    let (db, _) = chain();
    let mut t = timer(&db, &knobs(0.125, 1.0));
    t.run_cause = Some(FullCause::TagOrder);
    t.update_values(&Job::new(None)).unwrap();
    let s = t.incr_stats();
    assert_eq!(full(&s, FullCause::TagOrder), 1, "{s:?}");
    assert!(t.run_cause.is_none());
    // The next run on current values names none: a caller's full update.
    t.update_values(&Job::new(None)).unwrap();
    assert_eq!(full(&t.incr_stats(), FullCause::UpdateFull), 1);
}

/// A rebuild leaves the values stale and the next read runs one full update, counted under
/// the reason of the rebuild; a second rebuild before that read is counted too.
#[test]
fn a_full_run_after_a_rebuild_names_the_rebuild() {
    let (mut db, _) = chain();
    let mut t = timer(&db, &knobs(0.125, 1.0));
    insert_buffer_in(&mut db, "b1", &[("g3", "A")], true);
    t.sync_db(&db, &Job::new(None)).unwrap();
    let s = t.incr_stats();
    assert_eq!((s.rebuilds, s.rebuilds_before_read), (1, 0), "{s:?}");
    assert_eq!(site(&s, TopoSite::NetlistBulk), 1, "{s:?}");
    // No read yet: a second rebuild finds the values stale from the first.
    insert_buffer_in(&mut db, "b2", &[("g3", "A")], true);
    t.sync_db(&db, &Job::new(None)).unwrap();
    let s = t.incr_stats();
    assert_eq!((s.rebuilds, s.rebuilds_before_read), (2, 1), "{s:?}");
    assert_eq!(s.full_by_cause.iter().sum::<u64>(), 1, "{s:?}");
    t.update(&Job::new(None)).unwrap();
    let s = t.incr_stats();
    assert_eq!(full(&s, FullCause::AfterTopology), 1, "{s:?}");
    assert_eq!(s.full_by_cause.iter().sum::<u64>(), 2, "{s:?}");
    // The read cleared it: a rebuild after it is not one before a read.
    insert_buffer_in(&mut db, "b3", &[("g3", "A")], true);
    t.sync_db(&db, &Job::new(None)).unwrap();
    assert_eq!(t.incr_stats().rebuilds_before_read, 1);
}

/// The synced timer after a hit of a `-through` pattern by a new cell: the old and the new
/// resolution differ in the two pins of the new cell only, and the patch counts it.
#[test]
fn a_resolution_hit_counts_what_the_two_resolutions_differ_in() {
    let (mut db, _) = chain();
    add_sdc(&mut db, "set_false_path -through [get_cells g*]\n");
    let mut t = timer(&db, &knobs(0.125, 1.0));
    insert_buffer(&mut db, "g9", &[("g3", "A")]);
    t.sync_db(&db, &Job::new(None)).unwrap();
    let s = t.incr_stats();
    assert_eq!(
        (s.rebuilds, s.rebuilds_resolution, s.resolution_patched),
        (0, 0, 1),
        "{s:?}"
    );
    assert_eq!(
        (
            s.resolution_hits,
            s.hit_shape_equal,
            s.hit_clocks_equal,
            s.hit_ports_equal,
            s.hit_case_equal
        ),
        (1, 1, 1, 1, 1),
        "{s:?}"
    );
    // The setup and the hold exception each hold the input and the output pin of the new cell,
    // which the edit made and no value reached.
    assert_eq!(
        (
            s.hit_diff_fresh,
            s.hit_diff_existing,
            s.hit_existing_slotted
        ),
        (4, 0, 0),
        "{s:?}"
    );
    // No rebuild: no full run follows one.
    t.update(&Job::new(None)).unwrap();
    assert_eq!(full(&t.incr_stats(), FullCause::AfterResolution), 0);
}

/// An exception whose list found nothing is dropped; a cell that its pattern then matches
/// makes it appear, so the counts of the exceptions differ.
#[test]
fn an_exception_that_appears_is_a_shape_change() {
    let (mut db, _) = chain();
    add_sdc_rows(&mut db, "set_false_path -through [get_cells h*]\n", &["h*"]);
    let mut t = timer(&db, &knobs(0.125, 1.0));
    assert_eq!(t.resolved().exceptions.len(), 0);
    insert_buffer(&mut db, "h1", &[("g3", "A")]);
    t.sync_db(&db, &Job::new(None)).unwrap();
    let s = t.incr_stats();
    assert_eq!(
        (s.rebuilds_resolution, s.resolution_hits, s.hit_shape_equal),
        (1, 1, 0),
        "{s:?}"
    );
    assert_eq!(s.hit_clocks_equal, 1, "{s:?}");
}

/// A case analysis value that a new cell's name brings in makes the seeds differ.
#[test]
fn a_new_case_value_makes_the_seeds_differ() {
    let (mut db, _) = chain();
    add_sdc_rows(&mut db, "set_case_analysis 0 [get_pins g9/A]\n", &["g9/A"]);
    let mut t = timer(&db, &knobs(0.125, 1.0));
    insert_buffer(&mut db, "g9", &[("g3", "A")]);
    t.sync_db(&db, &Job::new(None)).unwrap();
    let s = t.incr_stats();
    assert_eq!(
        (s.rebuilds, s.resolution_hits, s.hit_case_equal),
        (1, 1, 0),
        "{s:?}"
    );
}

/// The sites of the rebuilds the chain reaches, each counted under its own name.
#[test]
fn topology_rebuilds_are_counted_by_site() {
    // A loop is found by the levels of the patched graph.
    let (mut db, _) = chain();
    let mut t = timer(&db, &knobs(0.125, 1.0));
    let (a, y) = (pin(&db, "g1", "A"), pin(&db, "g3", "Y"));
    let n = super::edit::tests::net(&db, y);
    let mut x = db.begin();
    x.connect(a, Some(n)).unwrap();
    let _ = x.commit("loop");
    t.sync_db(&db, &Job::new(None)).unwrap();
    let s = t.incr_stats();
    assert_eq!(site(&s, TopoSite::RelevelLoop), 1, "{s:?}");
    assert_eq!(s.topology_sites.iter().sum::<u64>(), s.rebuilds_topology);

    // The driver of an output port deleted.
    let (mut db, _) = chain();
    let mut t = timer(&db, &knobs(0.125, 1.0));
    let g3 = inst(&db, "g3");
    let mut x = db.begin();
    x.delete_inst(g3).unwrap();
    let _ = x.commit("delete driver");
    t.sync_db(&db, &Job::new(None)).unwrap();
    let s = t.incr_stats();
    assert_eq!(s.rebuilds_topology, 1, "{s:?}");
    assert_eq!(s.topology_sites.iter().sum::<u64>(), 1, "{s:?}");
    assert_eq!(site(&s, TopoSite::PortEndpointFlip), 1, "{s:?}");
}

/// The statistics of a timer of `chain` after `edit`, one sync.
fn after(edit: impl FnOnce(&mut Db)) -> IncrStats {
    let (mut db, _) = chain();
    let mut t = timer(&db, &knobs(0.125, 1.0));
    edit(&mut db);
    t.sync_db(&db, &Job::new(None)).unwrap();
    t.incr_stats()
}

/// One rebuild at exactly the site `which`, and no other.
fn only_site(s: &IncrStats, which: TopoSite) {
    assert_eq!(site(s, which), 1, "{which:?}: {s:?}");
    assert_eq!(s.topology_sites.iter().sum::<u64>(), 1, "{which:?}: {s:?}");
    assert_eq!(s.rebuilds, 1, "{which:?}: {s:?}");
}

/// More sites that the chain reaches: a register that comes and a port of
/// the top module. (A net with two drivers is an error of the build, and a cell of another shape
/// has other pins in the chain: neither is counted.)
#[test]
fn more_topology_rebuilds_are_counted_by_site() {
    use craft_db::{MasterRef, PortDir};
    let cell = |n: &str| MasterRef::LibCell(common::sky130().cell(n).unwrap());
    // A register is not a plain cell.
    only_site(
        &after(|db| {
            let mut t = db.begin();
            let top = t.design().top.unwrap();
            let f = t
                .add_inst(
                    craft_db::ROOT_SCOPE,
                    "f9",
                    top,
                    cell("sky130_fd_sc_hd__dfxtp_1"),
                )
                .unwrap();
            let _ = t.add_pin(f, "CLK").unwrap();
            let _ = t.commit("register");
        }),
        TopoSite::InstNotPlain,
    );
    // A port of the top module.
    only_site(
        &after(|db| {
            let mut t = db.begin();
            let top = t.design().top.unwrap();
            let _ = t.add_port(top, "extra", None, PortDir::Input).unwrap();
            let _ = t.commit("port");
        }),
        TopoSite::TopPort,
    );
}
