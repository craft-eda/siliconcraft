//! The local check of the resolved constraints after a topology edit (`cons::log`, needs
//! `SC_SKY130_HD`). Every sync runs with `timing.check_full`, which resolves the constraints
//! again on the patched graph (`TIM0609`).

use sc_db::Db;
use sc_kernel::Job;

use super::edit::tests::{assert_fresh, insert_buffer, knobs, remove_buf, timer};
use super::tests::{chain, chain_with, common};

/// Adds the SDC `text` as a second file.
fn add_sdc(db: &mut Db, text: &str) {
    let mut x = db.begin();
    let text = format!("set_units -time ps -capacitance fF\n{text}");
    x.add_constraints("x.sdc", "default", common::sdc(&text, "x.sdc"))
        .unwrap();
    let _ = x.commit("constraints");
}

/// The statistics of a checked timer of `chain` with the extra constraints `text`, after the
/// buffer `name` was inserted in front of `sink`.
fn after_buffer(text: &str, name: &str, sink: (&str, &str)) -> super::IncrStats {
    let (mut db, _) = chain();
    add_sdc(&mut db, text);
    let mut t = timer(&db, &knobs(0.125, 1.0));
    insert_buffer(&mut db, name, &[sink]);
    t.sync_db(&db, &Job::new(None)).unwrap();
    assert_fresh(&mut t, &db);
    t.incr_stats()
}

/// A buffer whose name a `-through` pattern matches builds the resolution again; one that no
/// pattern matches keeps it.
#[test]
fn a_buffer_name_matching_a_through_pattern_rebuilds() {
    let sdc = "set_false_path -through [get_cells g*]\n";
    let s = after_buffer(sdc, "g9", ("g3", "A"));
    assert_eq!((s.rebuilds, s.rebuilds_resolution), (1, 1), "{s:?}");
    let s = after_buffer(sdc, "b1", ("g3", "A"));
    assert_eq!(
        (s.rebuilds, s.topology, s.resolution_kept),
        (0, 1, 1),
        "{s:?}"
    );
}

/// A touched net in `-through [get_nets]` builds the resolution again; an edit on another net
/// keeps it.
#[test]
fn a_touched_net_in_a_through_list_rebuilds() {
    let sdc = "set_false_path -through [get_nets n2]\n";
    // `n2` is the net of `f1/D`: the input of the buffer is on it.
    let s = after_buffer(sdc, "b1", ("f1", "D"));
    assert_eq!((s.rebuilds, s.rebuilds_resolution), (1, 1), "{s:?}");
    // `g3/A` is on `n1`.
    let s = after_buffer(sdc, "b1", ("g3", "A"));
    assert_eq!(
        (s.rebuilds, s.topology, s.resolution_kept),
        (0, 1, 1),
        "{s:?}"
    );
}

/// A net of `set_ideal_network` that an edit touches builds the resolution again.
#[test]
fn a_touched_ideal_network_net_rebuilds() {
    let sdc = "set_ideal_network -no_propagate [get_nets n1]\n";
    let s = after_buffer(sdc, "b1", ("g3", "A"));
    assert_eq!((s.rebuilds, s.rebuilds_resolution), (1, 1), "{s:?}");
    let s = after_buffer(sdc, "b1", ("f1", "D"));
    assert_eq!(
        (s.rebuilds, s.topology, s.resolution_kept),
        (0, 1, 1),
        "{s:?}"
    );
}

/// The work of a kept resolution is the names of the edit: the cell, its two pins and its
/// net, whatever the size of the design.
#[test]
fn a_non_matching_edit_visits_only_its_names() {
    let sdc = "set_false_path -through [get_cells g*]\n\
               set_false_path -through [get_pins {g1/* g2/X}]\n";
    let s = after_buffer(sdc, "b1", ("g3", "A"));
    assert_eq!((s.resolution_kept, s.resolution_names), (1, 4), "{s:?}");
    // A design with one more cell and two more nets does the same work.
    let ((mut db, _), _) = chain_with(true);
    add_sdc(&mut db, sdc);
    let mut t = timer(&db, &knobs(0.125, 1.0));
    insert_buffer(&mut db, "b1", &[("g3", "A")]);
    t.sync_db(&db, &Job::new(None)).unwrap();
    let s = t.incr_stats();
    assert_eq!((s.resolution_kept, s.resolution_names), (1, 4), "{s:?}");
    // The removal of the buffer looks up the cell and its two pins.
    remove_buf(&mut db, "b1");
    t.sync_db(&db, &Job::new(None)).unwrap();
    let s = t.incr_stats();
    assert_eq!((s.resolution_kept, s.resolution_names), (2, 7), "{s:?}");
}

/// A keep that the global resolution contradicts is `TIM0609`, naming the table.
#[test]
fn a_forced_keep_raises_tim0609() {
    let (mut db, _) = chain();
    add_sdc(&mut db, "set_false_path -through [get_cells g*]\n");
    let mut t = timer(&db, &knobs(0.125, 1.0));
    t.force_keep = true;
    insert_buffer(&mut db, "g9", &[("g3", "A")]);
    let e = t.sync_db(&db, &Job::new(None)).unwrap_err();
    assert_eq!(e.code().as_str(), "TIM0609", "{e:?}");
    assert!(e.message.contains("exceptions"), "{e:?}");
}

/// A fixed-seed run of random buffer insertions and removals under constraints with
/// patterns, nets and an ideal network: every sync equals a fresh timer.
#[test]
fn random_buffer_edits_keep_or_rebuild_the_resolution_soundly() {
    let (s, _) = random_run();
    assert!(s.resolution_kept > 0 && s.rebuilds_resolution > 0, "{s:?}");
}

/// The run of the property test is the same at 1, 8 and 16 threads: the statistics and the
/// resolved constraints.
#[test]
fn the_local_check_is_identical_at_any_thread_count() {
    let one = sc_kernel::run_at(1, random_run).unwrap();
    for threads in [8, 16] {
        let again = sc_kernel::run_at(threads, random_run).unwrap();
        assert!(again == one, "{threads} threads differ from 1 thread");
    }
}

/// 24 random edits from a fixed seed; the statistics and the resolved constraints at the end.
fn random_run() -> (super::IncrStats, String) {
    let (mut db, _) = chain();
    add_sdc(
        &mut db,
        "set_false_path -through [get_cells g*]\n\
         set_multicycle_path 2 -through [get_nets n2]\n\
         set_false_path -hold -through [get_pins {g3*/A g1/Y}]\n\
         set_ideal_network -no_propagate [get_nets n1]\n",
    );
    let mut t = timer(&db, &knobs(0.125, 1.0));
    let mut state = 0x9e37_79b9_7f4a_7c15_u64;
    let mut next = move || {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        state
    };
    let names = ["b", "g9_", "g3q", "y"];
    let mut live: Vec<String> = Vec::new();
    let mut sinks: Vec<(String, &str)> = vec![
        ("g2".to_owned(), "A"),
        ("g3".to_owned(), "A"),
        ("f1".to_owned(), "D"),
    ];
    for step in 0..24_usize {
        let r = next();
        if r % 3 == 0 && !live.is_empty() {
            let name = live.remove(usize::try_from(r >> 8).unwrap() % live.len());
            remove_buf(&mut db, &name);
            sinks.retain(|(i, _)| *i != name);
        } else {
            let base = names[usize::try_from(r >> 8).unwrap() % names.len()];
            let name = format!("{base}{step}");
            let (i, p) = sinks[usize::try_from(r >> 16).unwrap() % sinks.len()].clone();
            insert_buffer(&mut db, &name, &[(i.as_str(), p)]);
            sinks.push((name.clone(), "A"));
            live.push(name);
        }
        t.sync_db(&db, &Job::new(None)).unwrap();
    }
    assert_fresh(&mut t, &db);
    (t.incr_stats(), format!("{:?}", t.resolved()))
}
