//! The local check of the resolved constraints after a topology edit (`cons::log`, needs
//! `SC_SKY130_HD`). Every sync runs with `timing.check_full`, which resolves the constraints
//! again on the patched graph (`TIM0609`).

#![allow(
    clippy::many_single_char_names,
    reason = "d is a design, f a flop, n a net, x a transaction"
)]

use craft_db::Db;
use craft_kernel::Job;

use super::edit::tests::{add_sdc_rows, assert_fresh, insert_buffer, knobs, remove_buf, timer};
use super::tests::{chain, chain_with, common, hits};
use crate::cons::fault::{Fault, set};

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

/// A buffer whose name a `-through` pattern matches is a hit: the resolution is resolved again
/// and the two pins of the buffer are patched into the lists, with no rebuild; one that no
/// pattern matches keeps the resolution with no second resolution.
#[test]
fn a_buffer_name_matching_a_through_pattern_is_patched() {
    let sdc = "set_false_path -through [get_cells g*]\n";
    let s = after_buffer(sdc, "g9", ("g3", "A"));
    assert_eq!(
        (s.rebuilds, s.rebuilds_resolution, s.resolution_patched),
        (0, 0, 1),
        "{s:?}"
    );
    assert!(s.hit_diff_fresh > 0 && s.hit_existing_slotted == 0, "{s:?}");
    let s = after_buffer(sdc, "b1", ("g3", "A"));
    assert_eq!(
        (s.rebuilds, s.topology, s.resolution_kept),
        (0, 1, 1),
        "{s:?}"
    );
}

/// A touched net in `-through [get_nets]` is a hit that is patched; an edit on another net
/// keeps the resolution.
#[test]
fn a_touched_net_in_a_through_list_is_patched() {
    let sdc = "set_false_path -through [get_nets n2]\n";
    // `n2` is the net of `f1/D`: the input of the buffer is on it.
    let s = after_buffer(sdc, "b1", ("f1", "D"));
    assert_eq!(
        (s.rebuilds, s.rebuilds_resolution, s.resolution_patched),
        (0, 0, 1),
        "{s:?}"
    );
    // `g3/A` is on `n1`.
    let s = after_buffer(sdc, "b1", ("g3", "A"));
    assert_eq!(
        (s.rebuilds, s.topology, s.resolution_kept),
        (0, 1, 1),
        "{s:?}"
    );
}

/// A net of `set_ideal_network` that an edit touches changes the clock network, and the timer
/// is built again for that (the rule of the clock network comes before the resolution is
/// resolved again).
#[test]
fn a_touched_ideal_network_net_rebuilds() {
    let sdc = "set_ideal_network -no_propagate [get_nets n1]\n";
    let s = after_buffer(sdc, "b1", ("g3", "A"));
    assert_eq!(
        (s.rebuilds, s.rebuilds_clock_network, s.resolution_hits),
        (1, 1, 0),
        "{s:?}"
    );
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

/// The cells of `set_dont_touch` are part of the resolution: a kept one that lacks a cell the
/// global resolution marks is `TIM0609`, naming the table.
#[test]
fn a_kept_dont_touch_that_differs_is_tim0609() {
    let (mut db, _) = chain();
    add_sdc(&mut db, "set_dont_touch [get_cells g*]\n");
    let mut t = timer(&db, &knobs(0.125, 1.0));
    t.force_keep = true;
    insert_buffer(&mut db, "g9", &[("g3", "A")]);
    let e = t.sync_db(&db, &Job::new(None)).unwrap_err();
    assert_eq!(e.code().as_str(), "TIM0609", "{e:?}");
    assert!(e.message.contains("dont_touch"), "{e:?}");
}

/// The derived tables of a timer (the flags of the endpoints that are timed, the ranges of the
/// I/O delays, the notes the resolution made) are checked against the resolution: a stale one
/// is `TIM0613`, naming the table.
fn derived_check(damage: impl FnOnce(&mut crate::timer::Timer)) -> Result<(), String> {
    let (mut db, _) = chain();
    add_sdc(&mut db, "set_false_path -through [get_cells g*]\n");
    let mut t = timer(&db, &knobs(0.125, 1.0));
    t.check_resolution(&db.snapshot(), &Job::new(None))
        .expect("a fresh timer is consistent");
    damage(&mut t);
    t.check_resolution(&db.snapshot(), &Job::new(None))
        .map_err(|e| format!("{} {}", e.code().as_str(), e.message))
}

#[test]
fn a_stale_constrained_flag_is_tim0613() {
    let e = derived_check(|t| t.constrained[0] = !t.constrained[0]).unwrap_err();
    assert!(e.starts_with("TIM0613") && e.contains("constrained"), "{e}");
}

#[test]
fn a_stale_io_delay_range_is_tim0613() {
    let e = derived_check(|t| {
        let r = t.in_delays.values_mut().next().expect("an input delay");
        r.end += 1;
    })
    .unwrap_err();
    assert!(e.starts_with("TIM0613") && e.contains("input delay"), "{e}");
}

#[test]
fn a_stale_resolution_note_is_tim0613() {
    let e = derived_check(|t| {
        let at = t.notes_res.start;
        t.build_notes[at] = craft_api::diag::Diagnostic::new(crate::codes::UNCONSTRAINED, "x");
    })
    .unwrap_err();
    assert!(e.starts_with("TIM0613") && e.contains("notes"), "{e}");
}

/// A fixed-seed run of random buffer insertions and removals, flops and connections under
/// constraints of every form (patterns, patterns with a filter, a pattern that finds nothing
/// and rows of the flow that declare it missing, `-of_objects` from a net, a pin and a cell,
/// nets, an ideal network): every sync equals a fresh timer, and a fault of any rule of the
/// read sets (`cons::fault`) makes it fail or changes its result.
#[test]
fn random_buffer_edits_keep_or_rebuild_the_resolution_soundly() {
    let (s, _) = random_run().unwrap();
    assert!(
        s.resolution_kept > 0 && s.resolution_patched > 0 && s.rebuilds_resolution > 0,
        "{s:?}"
    );
    // The same with lists of `-from`, `-to` and `-through` by `-of_objects`.
    let (s, _) = lists_run().unwrap();
    assert!(
        s.resolution_kept > 0 && s.resolution_patched > 0 && s.rebuilds_resolution > 0,
        "{s:?}"
    );
}

/// Each fault of a rule of the read sets that the flat run reaches fails the run with `TIM0609`
/// (the check of the edit against a global resolution), or, for the one that only widens what
/// the log holds, changes what the run kept.
#[test]
fn every_fault_of_the_flat_run_is_seen() {
    let base = random_run().unwrap();
    for f in [
        Fault::GuardFalse,
        Fault::GuardOnAnchor,
        Fault::EmptyGuarded,
        Fault::AnchorsDropped,
        Fault::ShiftedDropped,
        Fault::TouchedDropped,
        Fault::NetReadsUnlogged,
        Fault::FilteredAllDropped,
    ] {
        let _on = set(f);
        match random_run() {
            Err(e) => assert!(e.starts_with("TIM0609"), "{f:?} failed with {e}"),
            Ok(r) => panic!("{f:?} left the run as it was: {:?}", r == base),
        }
    }
}

/// The run is the same at 1, 8 and 16 threads: the statistics and the resolved constraints.
#[test]
fn the_local_check_is_identical_at_any_thread_count() {
    let one = craft_kernel::run_at(1, || random_run().unwrap()).unwrap();
    for threads in [8, 16] {
        let again = craft_kernel::run_at(threads, || random_run().unwrap()).unwrap();
        assert!(again == one, "{threads} threads differ from 1 thread");
    }
}

/// Adds the inverter `name` with its input on no net and its output on a new net (on no net
/// with `bare`). One commit.
fn add_loose_inverter(db: &mut Db, name: &str, bare: bool) {
    let inv = common::sky130().cell("sky130_fd_sc_hd__inv_1").unwrap();
    let mut x = db.begin();
    let top = x.design().top.unwrap();
    let i = x
        .add_inst(
            craft_db::ROOT_SCOPE,
            name,
            top,
            craft_db::MasterRef::LibCell(inv),
        )
        .unwrap();
    x.add_pin(i, "A").unwrap();
    let y = x.add_pin(i, "Y").unwrap();
    if !bare {
        let out = x
            .add_net(craft_db::ROOT_SCOPE, &format!("{name}_y"), top)
            .unwrap();
        x.connect(y, Some(out)).unwrap();
    }
    x.place(
        i,
        craft_core::geom::Point { x: 2760, y: 0 },
        craft_core::geom::Orient::N,
        craft_db::PlaceStatus::Placed,
    )
    .unwrap();
    let _ = x.commit("loose inverter");
}

/// Connects pin `pin` of instance `inst` to the net `net` (or to none). One commit.
fn connect_pin(db: &mut Db, inst: &str, pin: &str, net: Option<&str>) {
    let p = super::edit::tests::pin(db, inst, pin);
    let n = net.map(|n| {
        let snap = db.snapshot();
        let d = &snap.design;
        (0..d.nets.len())
            .map(craft_core::id::NetId::new)
            .find(|&i| d.nets.is_alive(i) && d.net_name(i) == n)
            .unwrap()
    });
    let mut x = db.begin();
    x.connect(p, n).unwrap();
    let _ = x.commit("connect");
}

/// 32 random edits from a fixed seed, two connections of a pin that was on no net and two
/// flops; the statistics and the resolved constraints at the end. An error is the error of a
/// sync.
fn random_run() -> Result<(super::IncrStats, String), String> {
    random_run_with("")
}

/// The constraints of the run with lists made by `-of_objects` from `-from`, `-to` and
/// `-through`, for the patch of the resolution: the registers and cells of the net `n4` (the
/// net of `f1/Q`, which the edits of the run reach through `g6`), a `-hold` exception and
/// `set_dont_touch` on the cells of `n1`, which the buffers of the run join.
const LISTS: &str = "set_false_path -from [get_cells -of_objects [get_nets n4]]\n\
     set_false_path -to [get_cells -of_objects [get_nets n4]]\n\
     set_false_path -hold -from [get_ports in0] -to [get_cells -of_objects [get_nets n4]]\n\
     set_multicycle_path 2 -setup -through [get_pins -leaf -filter {@pin_direction == out} \
         -of_objects [get_cells -of_objects [get_nets n4]]]\n\
     set_dont_touch [get_cells -of_objects [get_nets n1]]\n";

/// [`random_run`] with the lists of [`LISTS`] added to the constraints.
fn lists_run() -> Result<(super::IncrStats, String), String> {
    random_run_with(LISTS)
}

fn random_run_with(extra: &str) -> Result<(super::IncrStats, String), String> {
    let (mut db, _) = chain();
    add_loose_inverter(&mut db, "g5", false);
    add_loose_inverter(&mut db, "g6", true);
    let mut sdc = String::from(
        "set_false_path -through [get_cells g?]\n\
         set_multicycle_path 2 -through [get_nets n3]\n\
         set_false_path -hold -through [get_pins {g3*/A g1/Y}]\n\
         set_ideal_network -no_propagate [get_nets n3]\n\
         set_false_path -through [get_cells -filter \"full_name =~ y*\" *]\n\
         set_false_path -through [get_pins -leaf -filter {@pin_direction == in} \
             -of_objects [get_nets -segments -of_objects [get_pins g2/X]]]\n\
         set_false_path -through [get_pins -leaf -filter {full_name =~ */A} \
             -of_objects [get_cells g1*]]\n\
         set_false_path -through [get_pins -leaf -of_objects [get_pins g5/A]]\n\
         set_false_path -through [get_cells -filter \"@is_sequential\" zq*]\n\
         set_false_path -through [get_nets -of_objects [get_cells g6]]\n\
         set_false_path -through [get_cells -of_objects \
             [get_nets -of_objects [get_pins g1/Y]]]\n",
    );
    sdc.push_str(extra);
    add_sdc_rows(
        &mut db,
        &sdc,
        &["zq*", "get_cells*", "get_pins*", "get_nets*"],
    );
    let mut t = timer(&db, &knobs(0.125, 1.0));
    let mut state = 0x9e37_79b9_7f4a_7c15_u64;
    let mut next = move || {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        state
    };
    let names = ["b", "w", "g9_", "y", "g1b"];
    let mut live: Vec<String> = Vec::new();
    let mut sinks: Vec<(String, &str)> = vec![
        ("g2".to_owned(), "A"),
        ("g3".to_owned(), "A"),
        ("f1".to_owned(), "D"),
    ];
    let sync = |t: &mut super::Timer, db: &Db| {
        t.sync_db(db, &Job::new(None))
            .map_err(|e| format!("{}: {}", e.code().as_str(), e.message))
    };
    for step in 0..32_usize {
        match step {
            1 => insert_buffer(&mut db, "w1", &[("f1", "D")]),
            2 => insert_buffer(&mut db, "zq2", &[("f1", "D")]),
            7 => connect_pin(&mut db, "g5", "A", Some("n_in0")),
            9 => connect_pin(&mut db, "g6", "A", Some("n4")),
            13 => connect_pin(&mut db, "g5", "A", None),
            15 => connect_pin(&mut db, "g6", "A", None),
            26 => remove_buf(&mut db, "zq2"),
            19 => add_flop(&mut db, "x19"),
            23 => add_flop(&mut db, "f23"),
            _ => {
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
            }
        }
        sync(&mut t, &db)?;
    }
    assert_fresh(&mut t, &db);
    Ok((t.incr_stats(), format!("{:?}", t.resolved())))
}

/// Whether the resolution was judged to hold after the edit `edit` of a checked timer of
/// `chain` with the constraints `text` (and the rows `missing`): `Ok(true)` when it was kept,
/// or when another reason built the timer again (a new register has check arcs); `Ok(false)`
/// when the edit hit the log of the queries (the resolution was resolved again, and patched or
/// built again); the code of the error of a sync.
fn kept_after(text: &str, missing: &[&str], edit: impl FnOnce(&mut Db)) -> Result<bool, String> {
    let (mut db, _) = chain();
    add_sdc_rows(&mut db, text, missing);
    let mut t = timer(&db, &knobs(0.125, 1.0));
    edit(&mut db);
    t.sync_db(&db, &Job::new(None))
        .map_err(|e| e.code().as_str().to_owned())?;
    Ok(hits(&t.incr_stats()) == 0)
}

/// Adds the flop `name` (`dfxtp_1`) with its clock on `n_clk`, its data on net `n1` and its
/// output on a new net. One commit.
fn add_flop(db: &mut Db, name: &str) {
    let dff = common::sky130().cell("sky130_fd_sc_hd__dfxtp_1").unwrap();
    let net = |db: &Db, n: &str| {
        let snap = db.snapshot();
        let d = &snap.design;
        (0..d.nets.len())
            .map(craft_core::id::NetId::new)
            .find(|&i| d.nets.is_alive(i) && d.net_name(i) == n)
            .unwrap()
    };
    let (clk, d) = (net(db, "n_clk"), net(db, "n1"));
    let mut x = db.begin();
    let top = x.design().top.unwrap();
    let f = x
        .add_inst(
            craft_db::ROOT_SCOPE,
            name,
            top,
            craft_db::MasterRef::LibCell(dff),
        )
        .unwrap();
    let q = x
        .add_net(craft_db::ROOT_SCOPE, &format!("{name}_q"), top)
        .unwrap();
    for (pin, n) in [("CLK", clk), ("D", d), ("Q", q)] {
        let p = x.add_pin(f, pin).unwrap();
        x.connect(p, Some(n)).unwrap();
    }
    x.place(
        f,
        craft_core::geom::Point { x: 1840, y: 0 },
        craft_core::geom::Orient::N,
        craft_db::PlaceStatus::Placed,
    )
    .unwrap();
    let _ = x.commit("add flop");
}

/// The filter of a query guards the lookups of its own patterns: a new name that matches the
/// pattern but not the filter keeps the resolution, one the filter keeps builds it again.
#[test]
fn a_filter_guards_the_new_names_of_its_own_lookup() {
    let sdc = "set_false_path -through [get_cells -filter \"full_name =~ g1*\" *]\n";
    let buf = |name: &'static str| move |db: &mut Db| insert_buffer(db, name, &[("g3", "A")]);
    assert_eq!(kept_after(sdc, &[], buf("b1")), Ok(true));
    assert_eq!(kept_after(sdc, &[], buf("g1x")), Ok(false));
}

/// The nets a `-of_objects` query read decide: an edit of another net keeps the resolution.
#[test]
fn an_of_objects_query_depends_on_the_nets_it_read() {
    let sdc = "set_false_path -through [get_pins -leaf -filter {@pin_direction == in} \
               -of_objects [get_nets n1]]\n";
    // `f1/D` is on `n2`, `g3/A` on `n1`.
    let edit =
        |sink: (&'static str, &'static str)| move |db: &mut Db| insert_buffer(db, "b1", &[sink]);
    assert_eq!(kept_after(sdc, &[], edit(("f1", "D"))), Ok(true));
    assert_eq!(kept_after(sdc, &[], edit(("g3", "A"))), Ok(false));
}

/// An anchor pin of `-segments -of_objects` is read through its net.
#[test]
fn an_anchor_pin_depends_on_its_net() {
    let sdc = "set_false_path -through [get_pins -leaf -filter {@pin_direction == in} \
               -of_objects [get_nets -segments -of_objects [get_pins g2/X]]]\n";
    let edit =
        |sink: (&'static str, &'static str)| move |db: &mut Db| insert_buffer(db, "b1", &[sink]);
    // `g2/X` and `f1/D` are on `n2`.
    assert_eq!(kept_after(sdc, &[], edit(("g3", "A"))), Ok(true));
    assert_eq!(kept_after(sdc, &[], edit(("f1", "D"))), Ok(false));
}

/// A cell anchor: a buffer that the pattern matches but the register filter drops does not hit.
#[test]
fn a_sequential_filter_is_read_on_the_new_cell() {
    let sdc = "set_false_path -through [get_pins -leaf -filter {@pin_direction == out} \
               -of_objects [get_cells -filter \"@is_sequential\" f*]]\n";
    let buf = |db: &mut Db| insert_buffer(db, "f9", &[("g3", "A")]);
    assert_eq!(kept_after(sdc, &[], buf), Ok(true));
    // The pin of the register is an anchor through its cell: a buffer in front of `f1/D`
    // connects the cell otherwise.
    let near = |db: &mut Db| insert_buffer(db, "b1", &[("f1", "D")]);
    assert_eq!(kept_after(sdc, &[], near), Ok(false));
}

/// A pattern that found nothing (a row of the flow declares it missing) is logged without its
/// filter: a new name it matches changes the notes of the command, even when the filter drops
/// the object.
#[test]
fn an_empty_lookup_is_logged_without_its_filter() {
    let sdc = "set_false_path -through [get_cells -filter \"@is_sequential\" zz*]\n\
               set_false_path -through [get_cells g1]\n";
    let rows = ["zz*", "get_cells*"];
    let edit = |db: &mut Db| insert_buffer(db, "zz1", &[("g3", "A")]);
    assert_eq!(kept_after(sdc, &rows, edit), Ok(false));
    // The same edit with the lookup logged under its filter keeps the resolution, which a
    // global resolution contradicts.
    let _on = set(Fault::EmptyGuarded);
    assert_eq!(kept_after(sdc, &rows, edit), Err("TIM0609".to_owned()));
}

/// A new cell named like a bare name of a command is a hit of the exact lookup.
#[test]
fn a_new_cell_named_like_a_bare_name_rebuilds() {
    let sdc = "set_false_path -through n3\n";
    assert_eq!(
        kept_after(sdc, &[], |db| insert_buffer(db, "n3", &[("f1", "D")])),
        Ok(false)
    );
    assert_eq!(
        kept_after(sdc, &[], |db| insert_buffer(db, "n7", &[("f1", "D")])),
        Ok(true)
    );
}

/// The nets of the pins of a cell that `-of_objects` leads from are read: a buffer in front of
/// a pin of the cell builds the resolution again.
#[test]
fn a_cell_anchor_reads_the_nets_of_its_pins() {
    let sdc = "set_false_path -through [get_nets -of_objects [get_cells g2]]\n";
    let edit = |db: &mut Db| insert_buffer(db, "b1", &[("g2", "A")]);
    assert_eq!(kept_after(sdc, &[], edit), Ok(false));
}

/// The cells on the net of a pin: the net is read, so a buffer that takes a pin off the net
/// builds the resolution again, and one on another net keeps it.
#[test]
fn a_net_anchor_reads_the_pins_on_the_net() {
    let sdc = "set_false_path -through [get_cells -of_objects \
               [get_nets -of_objects [get_pins g1/Y]]]\n";
    // `g1/Y` drives `n1`, which `g3/A` is on; `f1/D` is on `n2`.
    let near = |db: &mut Db| insert_buffer(db, "b1", &[("g3", "A")]);
    let far = |db: &mut Db| insert_buffer(db, "b1", &[("f1", "D")]);
    assert_eq!(kept_after(sdc, &[], near), Ok(false));
    assert_eq!(kept_after(sdc, &[], far), Ok(true));
    let _on = set(Fault::NetReadsUnlogged);
    assert_eq!(kept_after(sdc, &[], near), Err("TIM0609".to_owned()));
}

/// An object the filter of a lookup dropped is not an object of the log: it goes without
/// building the resolution again, as the cell that the filter kept would.
#[test]
fn an_object_a_filter_dropped_goes_without_a_rebuild() {
    let (mut db, _) = chain();
    add_sdc_rows(
        &mut db,
        "set_false_path -through [get_cells -filter \"full_name =~ g1*\" *]\n",
        &[],
    );
    let mut t = timer(&db, &knobs(0.125, 1.0));
    insert_buffer(&mut db, "b1", &[("g3", "A")]);
    t.sync_db(&db, &Job::new(None)).unwrap();
    remove_buf(&mut db, "b1");
    t.sync_db(&db, &Job::new(None)).unwrap();
    let s = t.incr_stats();
    assert_eq!((s.rebuilds_resolution, s.resolution_kept), (0, 2), "{s:?}");
}

/// The register flag of an object an edit adds is read on the object: the objects of a
/// register, as an edit that added it would report them, are found by the filter of a lookup
/// that names registers. (A topology edit adds plain cells only, so no sync reaches this; the
/// source and the log are what this reads.)
#[test]
fn a_register_an_edit_adds_is_found_by_the_register_filter() {
    let (mut db, _) = chain();
    add_sdc_rows(
        &mut db,
        "set_false_path -through [get_cells -filter \"@is_sequential\" f*]\n",
        &[],
    );
    let t = timer(&db, &knobs(0.125, 1.0));
    let i = super::edit::tests::inst(&db, "f1");
    let objs = t.src.as_netlist().unwrap().edit_objects_full(i);
    assert!(objs.iter().any(|o| o.register), "{objs:?}");
    // The cell is what the pattern and the filter of the lookup find (the pins are looked up by
    // the command for the cell, with no filter).
    let hit = |objs: &[crate::cons::log::EditObject]| {
        objs.iter()
            .filter(|o| o.kind == crate::source::QueryKind::Cell)
            .any(|o| t.qlog.names_hit(o, &mut 0))
    };
    assert!(hit(&objs));
    let _on = set(Fault::RegisterAlwaysFalse);
    let objs = t.src.as_netlist().unwrap().edit_objects_full(i);
    assert!(!hit(&objs));
}

/// A query that fails before its filter (`x` is declared missing) leaves no group of its
/// lookups waiting for the filter of a later query: the cells of `*` are logged in full, so
/// the removal of one of them builds the resolution again, though the later filter dropped it.
#[test]
fn a_failed_query_does_not_hand_its_lookups_to_a_later_filter() {
    let sdc = "set_false_path -through [get_cells -filter \"@is_sequential\" * [get_cells x]]\n\
               set_false_path -through [get_cells -filter \"@is_sequential\" -of_objects [get_cells f1]]\n";
    let rebuilds = || {
        let (mut db, _) = chain();
        insert_buffer(&mut db, "b1", &[("g3", "A")]);
        add_sdc_rows(&mut db, sdc, &["x"]);
        let mut t = timer(&db, &knobs(0.125, 1.0));
        remove_buf(&mut db, "b1");
        t.sync_db(&db, &Job::new(None)).unwrap();
        assert_fresh(&mut t, &db);
        hits(&t.incr_stats())
    };
    assert_eq!(rebuilds(), 1);
    let _on = set(Fault::PendingLeftOnReturn);
    assert_eq!(rebuilds(), 0);
}

/// The hooks of the patch that the random run reaches change its result or fail it: the marks
/// of a `-through` list, the notes the resolution makes, the records of `set_dont_touch` and the
/// shape of the exceptions. The others are not reached by it and have their tests in
/// `patch_tests`: its `-from` and `-to` lists change only by cells that are not registers and
/// it has no latch, no maximum delay on a port (the flags of the endpoints and the port tables
/// do not change), no case value that an edit changes and no net that a lookup of a name makes.
#[test]
fn the_patch_hooks_the_flat_run_reaches_are_seen() {
    let base = lists_run().unwrap();
    for f in [
        Fault::PatchThroughUnmarked,
        Fault::PatchNotesKept,
        Fault::PatchDontTouchKept,
        Fault::PatchShapeIgnored,
    ] {
        let _on = set(f);
        match lists_run() {
            Err(e) => assert!(e.starts_with("TIM06"), "{f:?} failed with {e}"),
            Ok(r) => assert!(r != base, "{f:?} left the run as it was"),
        }
    }
}

/// A hook that depends on the number of threads makes the run differ between them: the
/// comparison of `the_local_check_is_identical_at_any_thread_count` can fail.
#[test]
fn the_thread_count_comparison_can_fail() {
    let one = craft_kernel::run_at(1, || random_run().unwrap()).unwrap();
    let _on = set(Fault::PatchMarksLostAtManyThreads);
    let many = craft_kernel::run_at(8, || random_run().unwrap()).unwrap();
    assert!(many != one, "the run did not change with the threads");
}
