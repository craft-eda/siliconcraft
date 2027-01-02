//! The patch of the resolution on a hit of the log (`incr::patch_res`, needs `SC_SKY130_HD`).
//! Every sync runs with `timing.check_full`, so a patched timer equals a fresh one bit for bit or
//! fails with `TIM0601`, `TIM0602`, `TIM0603`, `TIM0609` or `TIM0613`. Each marking rule has a
//! fault hook (`cons::fault`, one flag for the process: a test that sets it runs alone, under
//! nextest) and a test that fails with it.

#![allow(
    clippy::many_single_char_names,
    reason = "d is a design, t a timer, x a transaction, s the statistics"
)]

use std::collections::BTreeMap;

use craft_core::geom::{Orient, Point};
use craft_db::{Db, MasterRef, PlaceStatus, PortDir};
use craft_kernel::Job;

use super::IncrStats;
use super::edit::tests::{add_sdc_rows, add_sdc_rows_as, insert_buffer, knobs, timer};
use super::tests::common;
use super::why::FullCause;
use crate::Timer;
use crate::cons::fault::{Fault, set};

/// The constraints of the fixture: `outx` and `outy` have no output delay.
const SDC: &str = "set_units -time ps -capacitance fF\n\
                   create_clock -name clk -period 2000 -waveform {0 1000} [get_ports clk]\n\
                   set_input_delay 100 -clock clk [get_ports {in0 in1}]\n\
                   set_input_transition 30 [get_ports {in0 in1}]\n\
                   set_output_delay 150 -clock clk [get_ports {out0 out1}]\n\
                   set_load 10 [get_ports out*]\n";

type Inst<'a> = (&'a str, MasterRef, &'a [(&'a str, &'a str)]);

/// `in0 -> g1 (inv) -> n1`; `n1 -> g2 (buf) -> n2 -> f1/D, l1/D`; `n1 -> g3 (inv) -> n3 = out0`;
/// `f1/Q = n4 = out1`; `n1 -> u1/A` (and2, `n_in0 -> u1/B`) `-> n5 -> f2/D`; `f2/Q = n6 = outx`;
/// `n1 -> f3/D`, `f3/Q = n9 = outy`; `u2` (and2) reads `n6` and `n9`; `f4/D` and `l2/D` are on
/// `n_in0`; `f5/D` and the inverter `g5` are on `n_in1`, driven by the input port `in1`; nothing is on `n_dummy`.
pub(crate) fn fixture() -> Db {
    let libs = common::sky130().clone();
    let cell = |n: &str| MasterRef::LibCell(libs.cell(n).unwrap());
    let mut db = Db::new();
    let mut t = db.begin();
    t.set_libs(libs.clone()).unwrap();
    let top = t.add_module("top");
    t.set_top(Some(top)).unwrap();
    let mut nets = BTreeMap::new();
    for n in [
        "n_clk", "n_in0", "n1", "n2", "n3", "n4", "n5", "n6", "n9", "n10", "n_l", "n_q2", "n_q3",
        "n_g5", "n_g6", "n_dummy", "n_in1", "n_q5", "n_q6",
    ] {
        nets.insert(n, t.add_net(craft_db::ROOT_SCOPE, n, top).unwrap());
    }
    for (name, dir, n) in [
        ("clk", PortDir::Input, "n_clk"),
        ("in0", PortDir::Input, "n_in0"),
        ("in1", PortDir::Input, "n_in1"),
        ("out0", PortDir::Output, "n3"),
        ("out1", PortDir::Output, "n4"),
        ("outx", PortDir::Output, "n6"),
        ("outy", PortDir::Output, "n9"),
        ("outz", PortDir::Output, "n_in1"),
    ] {
        let p = t.add_port(top, name, None, dir).unwrap();
        t.connect_port(p, Some(nets[n])).unwrap();
    }
    let (inv, buf, dff) = (
        cell("sky130_fd_sc_hd__inv_1"),
        cell("sky130_fd_sc_hd__buf_1"),
        cell("sky130_fd_sc_hd__dfxtp_1"),
    );
    let (and2, latch) = (
        cell("sky130_fd_sc_hd__and2_1"),
        cell("sky130_fd_sc_hd__dlxtp_1"),
    );
    let insts: [Inst; 15] = [
        ("g1", inv, &[("A", "n_in0"), ("Y", "n1")]),
        ("g2", buf, &[("A", "n1"), ("X", "n2")]),
        ("g3", inv, &[("A", "n1"), ("Y", "n3")]),
        ("f1", dff, &[("CLK", "n_clk"), ("D", "n2"), ("Q", "n4")]),
        ("u1", and2, &[("A", "n1"), ("B", "n_in0"), ("X", "n5")]),
        ("f2", dff, &[("CLK", "n_clk"), ("D", "n5"), ("Q", "n6")]),
        ("f3", dff, &[("CLK", "n_clk"), ("D", "n1"), ("Q", "n9")]),
        ("u2", and2, &[("A", "n6"), ("B", "n9"), ("X", "n10")]),
        ("l1", latch, &[("D", "n2"), ("GATE", "n_clk"), ("Q", "n_l")]),
        (
            "f4",
            dff,
            &[("CLK", "n_clk"), ("D", "n_in0"), ("Q", "n_q2")],
        ),
        (
            "l2",
            latch,
            &[("D", "n_in0"), ("GATE", "n_clk"), ("Q", "n_q3")],
        ),
        ("g5", inv, &[("A", "n_in1"), ("Y", "n_g5")]),
        (
            "f5",
            dff,
            &[("CLK", "n_clk"), ("D", "n_in1"), ("Q", "n_q5")],
        ),
        (
            "l3",
            latch,
            &[("D", "n2"), ("GATE", "n_clk"), ("Q", "n_q6")],
        ),
        ("g6", buf, &[("A", "n10"), ("X", "n_g6")]),
    ];
    for (name, master, pins) in insts {
        let i = t.add_inst(craft_db::ROOT_SCOPE, name, top, master).unwrap();
        for &(p, n) in pins {
            let pin = t.add_pin(i, p).unwrap();
            t.connect(pin, Some(nets[n])).unwrap();
        }
        t.place(i, Point { x: 0, y: 0 }, Orient::N, PlaceStatus::Placed)
            .unwrap();
    }
    t.add_constraints("t.sdc", "default", common::sdc(SDC, "t.sdc"))
        .unwrap();
    let _ = t.commit("fixture");
    db
}

/// Connects pin `pin` of instance `inst` to the net `net`. One commit.
pub(crate) fn connect(db: &mut Db, inst: &str, pin: &str, net: &str) {
    let p = super::edit::tests::pin(db, inst, pin);
    let snap = db.snapshot();
    let d = &snap.design;
    let n = (0..d.nets.len())
        .map(craft_core::id::NetId::new)
        .find(|&i| d.nets.is_alive(i) && d.net_name(i) == net)
        .unwrap();
    let mut x = db.begin();
    x.connect(p, Some(n)).unwrap();
    let _ = x.commit("connect");
}

/// The error of a sync as `code message`.
fn text(e: &craft_api::diag::Diagnostic) -> String {
    format!("{} {}", e.code().as_str(), e.message)
}

/// The kept figures of the timer and the figures of a scan of every endpoint, both sides, as
/// bits: they are equal when every endpoint whose slack changed was marked.
fn figures(t: &mut Timer) -> (Vec<u64>, Vec<u64>) {
    let (mut kept, mut full) = (Vec::new(), Vec::new());
    for el in crate::El::ALL {
        let sc = crate::Scenario(0);
        let (w, n) = t.wns_tns(sc, el).unwrap();
        kept.extend([w.map_or(u64::MAX, f64::to_bits), n.to_bits()]);
        kept.extend(
            t.violating_endpoints(sc, el)
                .unwrap()
                .iter()
                .flat_map(|&(e, v)| [e as u64, v.to_bits()]),
        );
        let (w, n) = t.wns_tns_full(sc, el).unwrap();
        full.extend([w.map_or(u64::MAX, f64::to_bits), n.to_bits()]);
        full.extend(
            t.violating_endpoints_full(sc, el)
                .unwrap()
                .iter()
                .flat_map(|&(e, v)| [e as u64, v.to_bits()]),
        );
    }
    (kept, full)
}

/// A checked timer of the fixture with the constraints `sdc`, the edit applied and synced: the
/// statistics, and the timer for the caller to read; or the error of the sync.
fn run(
    sdc: &str,
    rows: &[&str],
    prep: impl FnOnce(&mut Db),
    edit: impl FnOnce(&mut Db),
    fault: Option<Fault>,
) -> Result<(IncrStats, Timer, Db), String> {
    let mut db = fixture();
    prep(&mut db);
    let (sdc, ports) = sdc.strip_prefix(PORTS).map_or((sdc, false), |s| (s, true));
    add_sdc_rows_as(&mut db, sdc, rows, ports);
    let mut t = timer(&db, &knobs(0.125, 1.0));
    edit(&mut db);
    let _on = fault.map(set);
    t.sync_db(&db, &Job::new(None)).map_err(|e| text(&e))?;
    let s = t.incr_stats();
    Ok((s, t, db))
}

/// The edit is patched, with no rebuild, and the timer is a fresh one's.
fn patched(sdc: &str, rows: &[&str], edit: impl FnOnce(&mut Db)) -> IncrStats {
    patched_from(sdc, rows, |_| {}, edit)
}

/// [`patched`] after `prep` changed the fixture, before the timer is built.
fn patched_from(
    sdc: &str,
    rows: &[&str],
    prep: impl FnOnce(&mut Db),
    edit: impl FnOnce(&mut Db),
) -> IncrStats {
    let (s, mut t, db) = run(sdc, rows, prep, edit, None).unwrap();
    assert_eq!(
        (s.rebuilds, s.rebuilds_resolution, s.resolution_patched),
        (0, 0, 1),
        "{s:?}"
    );
    super::edit::tests::assert_fresh(&mut t, &db);
    let (kept, full) = figures(&mut t);
    assert_eq!(kept, full);
    s
}

/// With the hook on, the same edit fails the check of the sync with one of the codes of the
/// check.
fn fails_with(sdc: &str, rows: &[&str], edit: impl FnOnce(&mut Db), fault: Fault, codes: &[&str]) {
    fails_with_from(sdc, rows, |_| {}, edit, fault, codes);
}

/// [`fails_with`] after `prep` changed the fixture, before the timer is built.
fn fails_with_from(
    sdc: &str,
    rows: &[&str],
    prep: impl FnOnce(&mut Db),
    edit: impl FnOnce(&mut Db),
    fault: Fault,
    codes: &[&str],
) {
    match run(sdc, rows, prep, edit, Some(fault)) {
        Err(e) => assert!(
            codes.iter().any(|c| e.starts_with(c)),
            "{fault:?} failed with {e}"
        ),
        Ok((s, mut t, _)) => {
            eprintln!("{fault:?}: {s:?}");
            let (kept, full) = figures(&mut t);
            assert_ne!(kept, full, "{fault:?} left the figures as they were");
        }
    }
}

/// The list of the cells on the net of `g5/A`: the cells of `n_in1` (a register and `g5`), then
/// those of `n_in0` after [`join_input_net`].
pub(crate) const CELLS_OF_G5: &str =
    "[get_cells -of_objects [get_nets -of_objects [get_pins g5/A]]]";

/// `g5/A` moves to the net of the input port `in0`, whose arrivals the edit does not change
/// (the port is ideal and the wires have no length): the registers and the cells of `n_in0`
/// join the cells of the net of `g5/A`, those of `n_in1` but `g5` leave, and no pin they have
/// is touched.
pub(crate) fn join_input_net(db: &mut Db) {
    connect(db, "g5", "A", "n_in0");
}

pub(crate) fn false_path(list: &str, kind: &str) -> String {
    format!("set_false_path {kind} {list}\n")
}

/// The output pins of the cells of the net of `g5/A`: pins no edit of the nets touches.
pub(crate) const OUTPUTS_OF_G5: &str = "[get_pins -leaf -filter {@pin_direction == out} \
     -of_objects [get_cells -of_objects [get_nets -of_objects [get_pins g5/A]]]]";

/// The clock pins of the registers of the net of `g5/A`.
const CLOCKS_OF_G5: &str = "[get_pins -leaf -filter {full_name =~ */CLK} \
     -of_objects [get_cells -of_objects [get_nets -of_objects [get_pins g5/A]]]]";

/// The output pins of cells that join or leave a `-through` list while no pin of an edited net
/// does are computed again: the edit marks the pins of its nets only, and their tags do not
/// change.
#[test]
fn an_untouched_pin_that_leaves_a_through_list_is_computed_again() {
    let sdc = false_path(OUTPUTS_OF_G5, "-through");
    let s = patched(&sdc, &[], join_input_net);
    assert!(
        s.hit_diff_existing > 0 && s.hit_existing_slotted == 1,
        "{s:?}"
    );
    fails_with(
        &sdc,
        &[],
        join_input_net,
        Fault::PatchThroughUnmarked,
        &["TIM0601", "TIM0602"],
    );
}

/// A register whose clock pin leaves a `-from` list launches again: the clock pin is ideal, so
/// the output behind its cut arc is marked as well.
#[test]
fn a_register_that_leaves_a_from_list_launches_again() {
    let sdc = false_path(CLOCKS_OF_G5, "-from");
    patched(&sdc, &[], join_input_net);
    fails_with(
        &sdc,
        &[],
        join_input_net,
        Fault::PatchFromPinOnly,
        &["TIM0601", "TIM0602"],
    );
}

/// A register that joins a `-to` list with no change of its arrival is checked again.
#[test]
fn a_register_that_joins_a_to_list_is_checked_again() {
    let sdc = false_path(CELLS_OF_G5, "-to");
    patched(&sdc, &[], join_input_net);
    fails_with(
        &sdc,
        &[],
        join_input_net,
        Fault::PatchToUnmarked,
        &["TIM0601", "TIM0602"],
    );
}

/// A latch joins the cells of the net of `g5/A` by its output, and another leaves them: the
/// data pins of both are on no net the edit touches, and `g5` sees the same tags before and
/// after. The latch settles again from the data pin the patch names.
#[test]
fn a_latch_that_joins_a_to_list_settles_again() {
    let sdc = false_path(CELLS_OF_G5, "-to");
    let prep = |db: &mut Db| connect(db, "g5", "A", "n_q6");
    let edit = |db: &mut Db| connect(db, "g5", "A", "n_q3");
    patched_from(&sdc, &[], prep, edit);
    fails_with_from(
        &sdc,
        &[],
        prep,
        edit,
        Fault::PatchLatchUnsettled,
        &["TIM0601", "TIM0602"],
    );
}

/// The note of the endpoints with no capture clock is made again by the function the build
/// uses, at the place the build puts it: a flag that flips changes its count and its names, and
/// the last one that flips off removes it.
#[test]
fn the_note_of_the_endpoints_with_no_capture_clock_follows_the_flags() {
    let db = fixture();
    let mut t = timer(&db, &knobs(0.125, 1.0));
    let held = |t: &Timer| {
        t.build_notes()
            .iter()
            .filter(|d| d.code() == crate::codes::UNCONSTRAINED)
            .map(|d| d.message.clone())
            .collect::<Vec<_>>()
    };
    let all = |t: &Timer| {
        t.build_notes()
            .iter()
            .map(|d| d.message.clone())
            .collect::<Vec<_>>()
    };
    let first = held(&t);
    let notes = all(&t);
    assert_eq!(
        first,
        ["3 endpoints have no capture clock and are not timed; first: `outx`, `outy`, `outz`"]
    );
    let eps: Vec<usize> = ["outx", "outy", "outz"]
        .map(|p| t.ep_of[t.vertex(p).unwrap().0 as usize] as usize)
        .to_vec();
    t.constrained[eps[1]] = true;
    t.refresh_loose_note();
    assert_eq!(
        held(&t),
        ["2 endpoints have no capture clock and are not timed; first: `outx`, `outz`"]
    );
    for &e in &eps {
        t.constrained[e] = true;
    }
    t.refresh_loose_note();
    assert!(held(&t).is_empty() && !t.loose_noted);
    assert_eq!(all(&t).len() + 1, notes.len());
    for &e in &eps {
        t.constrained[e] = false;
    }
    t.refresh_loose_note();
    assert_eq!(held(&t), first);
    assert_eq!(all(&t), notes);
}

/// The pins of the cells of the net of `g5/A`: a list of pins that are not all endpoints, so the
/// resolution notes the ones it leaves out (`TIM0253`), and their number changes with the edit.
const PINS_OF_G5: &str = "[get_pins -of_objects [get_cells -of_objects \
     [get_nets -of_objects [get_pins g5/A]]]]";

/// The notes the resolution makes (the count of pins a `-to` list leaves out) are made again by
/// the patch and take the place of the old ones in the notes of the build.
#[test]
fn a_resolution_note_whose_count_changes_is_spliced_in() {
    let sdc = false_path(PINS_OF_G5, "-to");
    let (s, t, _) = run(&sdc, &[], |_| {}, join_input_net, None).unwrap();
    assert_eq!(s.resolution_patched, 1, "{s:?}");
    let note = |t: &Timer| {
        t.build_notes()
            .iter()
            .filter(|d| d.code().as_str() == "TIM0253")
            .map(|d| d.message.clone())
            .collect::<Vec<_>>()
    };
    let fresh = timer(&fixture_with(&sdc, join_input_net), &knobs(0.125, 1.0));
    assert_eq!(note(&t), note(&fresh));
    let before = timer(&fixture_with(&sdc, |_| {}), &knobs(0.125, 1.0));
    assert_ne!(note(&t), note(&before), "the edit changes the note");
    fails_with(
        &sdc,
        &[],
        join_input_net,
        Fault::PatchNotesKept,
        &["TIM0613"],
    );
}

/// The fixture after `edit`, with the false path `sdc`.
fn fixture_with(sdc: &str, edit: impl FnOnce(&mut Db)) -> Db {
    let mut db = fixture();
    add_sdc_rows(&mut db, sdc, &[]);
    edit(&mut db);
    db
}

/// An edit that hits the log and changes more than the pins of the lists builds the timer again
/// (counted as a rebuild of the resolution); with the hook of the rule that refuses it the edit
/// is patched in.
fn rebuilt(sdc: &str, rows: &[&str], edit: impl Fn(&mut Db), fault: Fault) {
    let (s, mut t, db) = run(sdc, rows, |_| {}, &edit, None).unwrap();
    assert_eq!(
        (s.rebuilds, s.rebuilds_resolution, s.resolution_patched),
        (1, 1, 0),
        "{s:?}"
    );
    super::edit::tests::assert_fresh(&mut t, &db);
    // With the hook the edit is patched: the check of the sync fails, or, when a full update
    // that the new tags cause happens to recompute what the patch did not mark, the decision is
    // what differs.
    match run(sdc, rows, |_| {}, &edit, Some(fault)) {
        Err(e) => assert!(e.starts_with("TIM06"), "{fault:?} failed with {e}"),
        Ok((s, _, _)) => assert_eq!(
            (s.rebuilds, s.resolution_patched),
            (0, 1),
            "{fault:?} left the decision as it was: {s:?}"
        ),
    }
}

/// An exception that appears (its list found nothing before) changes the shape: the register
/// on the new net is in its `-from` list, and no edit touches its clock pin or its output.
#[test]
fn an_exception_that_changes_shape_rebuilds() {
    rebuilt(
        "set_false_path -from [get_cells -of_objects [get_nets b*_x]]\n",
        &["b*_x", "get_nets*"],
        |db| insert_buffer(db, "b1", &[("f1", "D")]),
        Fault::PatchShapeIgnored,
    );
}

/// A pin that joins the list of `set_propagated_clock` changes a clock table: the timer is
/// built again (the tables are read by position, so a table that differs is not patched).
#[test]
fn a_pin_that_joins_set_propagated_clock_rebuilds() {
    let sdc = "set_propagated_clock [get_pins {g3/A b*/A}]\n";
    let (s, mut t, db) = run(
        sdc,
        &["b*/A"],
        |_| {},
        |db| insert_buffer(db, "b1", &[("g3", "A")]),
        None,
    )
    .unwrap();
    assert_eq!(
        (
            s.rebuilds,
            s.rebuilds_resolution,
            s.resolution_patched,
            s.hit_clocks_equal
        ),
        (1, 1, 0, 0),
        "{s:?}"
    );
    super::edit::tests::assert_fresh(&mut t, &db);
}

/// A new pin that has a case value changes the constants.
#[test]
fn a_new_pin_with_a_case_value_rebuilds() {
    rebuilt(
        "set_case_analysis 0 [get_pins g9/A]\n",
        &["g9/A", "get_pins*"],
        |db| insert_buffer(db, "g9", &[("g3", "A")]),
        Fault::PatchCaseIgnored,
    );
}

/// The log of the new resolution replaces the old one: it lists the net that the edit made
/// and the lookup of its name found, which a fresh build lists too.
#[test]
fn the_new_log_is_the_one_a_fresh_build_makes() {
    let sdc = "set_false_path -through [get_cells -of_objects [get_nets {n3 b*_x}]]\n";
    let edit = |db: &mut Db| insert_buffer(db, "b1", &[("g3", "A")]);
    patched(sdc, &["b*_x", "get_nets*"], edit);
    fails_with(
        sdc,
        &["b*_x", "get_nets*"],
        edit,
        Fault::PatchLogKept,
        &["TIM06"],
    );
}

/// A port is numbered after the pin rows, so an edit that adds cells moves every port: the
/// ports of the kept log (found by `get_ports`) take the numbers a fresh build gives them,
/// after one edit and after a second one that is no hit either.
#[test]
fn an_edit_that_moves_the_ports_renumbers_those_of_the_log() {
    let sdc = "set_false_path -through [get_ports in1]\n\
               set_max_delay 900 -from [get_ports in0] -to [get_ports out1]\n";
    let check = |fault: Option<Fault>| {
        let mut db = fixture();
        add_sdc_rows_as(&mut db, sdc, &[], false);
        let mut t = timer(&db, &knobs(0.125, 1.0));
        let before = t.qlog.port_numbers();
        assert_ne!(before.len(), 0);
        let _on = fault.map(set);
        for (name, at) in [("b1", "g3"), ("b2", "g2")] {
            insert_buffer(&mut db, name, &[(at, "A")]);
            t.sync_db(&db, &Job::new(None)).map_err(|e| text(&e))?;
            let s = t.incr_stats();
            assert_eq!((s.rebuilds, s.resolution_patched), (0, 0), "{s:?}");
        }
        let fresh = timer(&db, &knobs(0.125, 1.0));
        let (kept, fresh) = (t.qlog.port_numbers(), fresh.qlog.port_numbers());
        if kept == fresh {
            Ok(())
        } else {
            Err(format!("{kept:?} against {fresh:?}"))
        }
    };
    check(None).unwrap();
    // With the hook on, `check_full` of the sync is the first to see it (`TIM0609`).
    let e = check(Some(Fault::PortsNotRenumbered)).unwrap_err();
    assert!(
        e.starts_with("TIM0609") && e.contains("the ports the lookups returned"),
        "{e}"
    );
}

/// A hit counts what made it one: a name the edit adds that a lookup finds (a pattern), or a
/// net it touches that a lookup returned. Each hit is tried against every rule, and the
/// specifications of its resolution are counted by how they were answered.
#[test]
fn a_hit_counts_the_rules_that_made_it_one_and_the_specs_of_its_resolution() {
    let edit = |db: &mut Db| insert_buffer(db, "b1", &[("g3", "A")]);
    // A new net named `b1_x` matches `b*_x`; no net that a lookup returned is touched, but the
    // net `n3` is returned by `get_nets {n3 b*_x}` and the buffer sits on the net of `g3/A`.
    let sdc = "set_false_path -through [get_cells -of_objects [get_nets {n3 b*_x}]]\n";
    let s = patched(sdc, &["b*_x", "get_nets*"], edit);
    assert_eq!(
        (
            s.resolution_hits,
            s.hit_by_names,
            s.hit_by_gone,
            s.hit_by_anchor
        ),
        (1, 1, 0, 0),
        "{s:?}"
    );
    // The net `n1` is returned by an exact lookup: the edit touches it, and no name it adds
    // matches `n1`.
    let s = patched("set_false_path -through [get_nets n1]\n", &[], edit);
    assert_eq!(
        (
            s.resolution_hits,
            s.hit_by_names,
            s.hit_by_net_found,
            s.hit_by_net_read
        ),
        (1, 0, 1, 0),
        "{s:?}"
    );
    // The same specification twice in one walk is evaluated once and replayed after.
    let s = patched(
        "set_false_path -through [get_cells g*]\nset_false_path -from [get_cells g*]\n",
        &["g*"],
        |db| insert_buffer(db, "g9", &[("g3", "A")]),
    );
    assert!(
        s.specs_keyed_evaluated >= 1 && s.specs_replayed >= 1,
        "{s:?}"
    );
    assert_eq!(s.specs_hier, 0, "{s:?}");
}

/// The `set_dont_touch` objects of the new resolution are the ones the timer holds.
#[test]
fn a_patched_resolution_takes_the_new_dont_touch() {
    let sdc = "set_dont_touch [get_cells g*]\n";
    let edit = |db: &mut Db| insert_buffer(db, "g9", &[("g3", "A")]);
    patched(sdc, &[], edit);
    let Err(e) = run(sdc, &[], |_| {}, edit, Some(Fault::PatchDontTouchKept)) else {
        panic!("the hook left the sync as it was");
    };
    assert!(e.starts_with("TIM0609") && e.contains("dont_touch"), "{e}");
}

/// An existing vertex with tag slots that joins a `-through` list changes its tags: the update
/// that follows runs in full under its cause, and the hit counts the vertices exactly (the
/// exceptions of the false path are one for the setup and one for the hold check: 11 pins of
/// cells join or leave the list of each, none of them made by the edit).
#[test]
fn an_existing_slotted_vertex_that_joins_a_through_list_runs_in_full() {
    let sdc = false_path(CELLS_OF_G5, "-through");
    let s = patched(&sdc, &[], join_input_net);
    assert_eq!(
        (
            s.hit_diff_fresh,
            s.hit_diff_existing,
            s.hit_existing_slotted
        ),
        (0, 28, 1),
        "{s:?}"
    );
    let full = |c: FullCause| s.full_by_cause[c as usize];
    assert_eq!(
        (full(FullCause::TagSlot), full(FullCause::AfterResolution)),
        (1, 0)
    );
}

/// A tracked exception (it has a `-from`) reads its `-to` list at the check of the endpoint,
/// not through the index of `-to` pins (which holds the other exceptions): a latch that joins
/// its list, with its data pin on no net the edit touches, is checked again.
#[test]
fn a_register_that_joins_the_to_list_of_a_tracked_exception_is_checked_again() {
    let sdc = format!("set_false_path -from [get_ports in0] -to {CELLS_OF_G5}\n");
    let prep = |db: &mut Db| connect(db, "g5", "A", "n_q6");
    let edit = |db: &mut Db| connect(db, "g5", "A", "n_q3");
    patched_from(&sdc, &[], prep, edit);
    fails_with_from(
        &sdc,
        &[],
        prep,
        edit,
        Fault::PatchToTrackedDropped,
        &["TIM0601", "TIM0602"],
    );
}

/// The same for the hold check: an exception with `-hold` marks the same endpoints.
#[test]
fn a_register_that_joins_a_hold_exception_is_checked_again() {
    let sdc = format!("set_false_path -hold -to {CELLS_OF_G5}\n");
    patched(&sdc, &[], join_input_net);
    fails_with(
        &sdc,
        &[],
        join_input_net,
        Fault::PatchToUnmarked,
        &["TIM0601", "TIM0602"],
    );
}

/// A case value on an input port is compared on the graph of the timer: the seeds hold the
/// vertex of the port, whose source pin moves when the edit adds pin rows, so a comparison by
/// source pin would refuse every patch.
#[test]
fn a_case_value_on_a_port_does_not_stop_a_patch() {
    let sdc = "set_case_analysis 1 [get_pins g3/Y]\n\
               set_false_path -through [get_cells g*]\n";
    let s = patched(sdc, &[], |db| insert_buffer(db, "g9", &[("g3", "A")]));
    assert_eq!(s.hit_case_equal, 1, "{s:?}");
}

/// Marks that a patch leaves pending are renumbered with the rest when the graph is
/// renumbered in place, and the patch of the next edit goes on: with no spare slots and an
/// overflow bound that every edit passes, each patched edit renumbers.
#[test]
fn a_patch_followed_by_a_renumbering_equals_a_fresh_timer() {
    let mut db = fixture();
    add_sdc_rows(&mut db, &false_path(OUTPUTS_OF_G5, "-through"), &[]);
    let mut t = timer(&db, &knobs(0.0, 0.0));
    join_input_net(&mut db);
    t.sync_db(&db, &Job::new(None)).unwrap();
    insert_buffer(&mut db, "b1", &[("g3", "A")]);
    t.sync_db(&db, &Job::new(None)).unwrap();
    let s = t.incr_stats();
    assert!(s.resolution_patched >= 1 && s.renumbers >= 1, "{s:?}");
    super::edit::tests::assert_fresh(&mut t, &db);
    let (kept, full) = figures(&mut t);
    assert_eq!(kept, full);
}

/// A patch in the partial mode of the repair commands marks like any topology edit: when the
/// partial mode ends the timer equals a fresh one (and the marks of the rule that the hook
/// drops are the ones that make it so).
#[test]
fn a_patch_in_the_partial_mode_ends_equal_to_a_fresh_timer() {
    let sdc = false_path(OUTPUTS_OF_G5, "-through");
    let go = |fault: Option<Fault>| -> Result<(IncrStats, Timer, Db), String> {
        let mut db = fixture();
        add_sdc_rows(&mut db, &sdc, &[]);
        let mut t = timer(
            &db,
            &crate::TimingKnobs {
                check_full: false,
                ..knobs(0.125, 1.0)
            },
        );
        let job = Job::new(None);
        t.bring_partial(&[], &[], 0, 0, &job)
            .map_err(|e| text(&e))?;
        assert!(t.is_partial());
        join_input_net(&mut db);
        let _on = fault.map(set);
        t.sync_db(&db, &job).map_err(|e| text(&e))?;
        t.end_partial(&job).map_err(|e| text(&e))?;
        t.update(&job).map_err(|e| text(&e))?;
        Ok((t.incr_stats(), t, db))
    };
    let (s, mut t, db) = go(None).unwrap();
    assert_eq!((s.resolution_patched, s.rebuilds), (1, 0), "{s:?}");
    super::edit::tests::assert_fresh(&mut t, &db);
    let (kept, full) = figures(&mut t);
    assert_eq!(kept, full);
    // A fresh timer's values are compared with every value of the patched one.
    let mut fresh_db = fixture();
    add_sdc_rows(&mut fresh_db, &sdc, &[]);
    join_input_net(&mut fresh_db);
    let mut fresh = timer(&fresh_db, &knobs(0.125, 1.0));
    let names = ["g1/Y", "u1/X", "f4/Q", "l2/Q", "f5/Q", "g5/Y"];
    assert_eq!(
        super::edit::tests::slacks(&mut t, &names),
        super::edit::tests::slacks(&mut fresh, &names)
    );
    let (_, mut hooked, _) = go(Some(Fault::PatchThroughUnmarked)).unwrap();
    assert_ne!(
        super::edit::tests::slacks(&mut hooked, &names),
        super::edit::tests::slacks(&mut fresh, &names),
        "the hook leaves the timer as a fresh one's"
    );
}

/// The readers of the resolved exceptions: name of the table, file, number of reads, rule.
const READERS: &[(&str, &str, usize, &str)] = &[
    // The index of the exceptions.
    (
        "exc_index",
        "boundary.rs",
        1,
        "the state a launch at a seeded port starts, read at an exchange; a timer with seeds builds again on a sync",
    ),
    (
        "exc_index",
        "checks/flop.rs",
        1,
        "the winner at an endpoint: `-to` marks the endpoint",
    ),
    (
        "exc_index",
        "cons/mod.rs",
        4,
        "makes the index and compares it (`first_difference`)",
    ),
    (
        "exc_index",
        "incr/edit.rs",
        1,
        "`fit` to the vertices of the patched graph",
    ),
    ("exc_index", "incr/renumber.rs", 1, "follows a renumbering"),
    (
        "exc_index",
        "path.rs",
        1,
        "the winner at an endpoint in a path walk: as `checks/flop.rs`",
    ),
    (
        "exc_index",
        "prop/exc.rs",
        3,
        "starts and steps of tags: `-from` and `-through` mark the vertices",
    ),
    (
        "exc_index",
        "prop/fwd.rs",
        2,
        "launches and through vertices: as `prop/exc.rs`",
    ),
    (
        "exc_index",
        "timer.rs",
        1,
        "the flag of the endpoints that are timed (`max_may_end`): recomputed for `-to` of maximum delays",
    ),
    // The exceptions.
    (
        ".exceptions",
        "boundary/cons.rs",
        1,
        "read once from a built timer to make the constraints of a block",
    ),
    (
        ".exceptions",
        "checks/flop.rs",
        2,
        "the winner of a check and the hold filter: `-to` marks the endpoint",
    ),
    (".exceptions", "cons/mod.rs", 1, "builds the index"),
    (
        ".exceptions",
        "cons/paths.rs",
        4,
        "the index and the notes of the exceptions",
    ),
    (".exceptions", "incr/patch_res.rs", 7, "the patch itself"),
    (
        ".exceptions",
        "incr/renumber.rs",
        1,
        "follows a renumbering",
    ),
    (
        ".exceptions",
        "prop/exc.rs",
        2,
        "the states of tags: `-from` and `-through` mark the vertices",
    ),
    (".exceptions", "timer.rs", 1, "the build"),
    // The records of `set_dont_touch` and the limits of the design-rule check: read per call.
    (
        ".dont_touch",
        "cons/mod.rs",
        1,
        "compared by `first_difference`",
    ),
    (".dont_touch", "cons/touch.rs", 1, "the records themselves"),
    (
        ".dont_touch",
        "ctx.rs",
        1,
        "read per call from the resolution of a timer",
    ),
    (
        ".dont_touch",
        "incr/patch_res.rs",
        2,
        "replaced with the resolution",
    ),
    (".dont_touch", "timer.rs", 1, "read per call"),
    (".dont_touch", "view.rs", 1, "read per call"),
    (
        "res.drc",
        "boundary/cons.rs",
        1,
        "read once from a built timer to make the constraints of a block; no timer keeps the result",
    ),
    ("res.drc", "drc.rs", 1, "read per query (`DrcIndex::new`)"),
    (
        "exc_index",
        "drc.rs",
        1,
        "read per call (`Timer::is_through`); nothing keeps the result",
    ),
    ("res.drc", "incr/renumber.rs", 1, "follows a renumbering"),
];

/// Every file that reads the resolved exceptions, their index, the `set_dont_touch` records or
/// the design-rule limits of the resolution, with the number of its reads and the rule that
/// keeps a patch sound for it. A new reader (a new file, or one more read in a file) fails this
/// test until it is added here with its rule: a patch of the resolution (`incr::patch_res`)
/// marks by the role of a list, and a reader that needs another mark must get it.
#[test]
fn every_reader_of_the_exception_tables_has_a_patch_rule() {
    fn walk(dir: &std::path::Path, out: &mut Vec<std::path::PathBuf>) {
        for e in std::fs::read_dir(dir).unwrap() {
            let p = e.unwrap().path();
            if p.is_dir() {
                walk(&p, out);
            } else if p.extension().is_some_and(|x| x == "rs") {
                out.push(p);
            }
        }
    }
    let src = std::path::PathBuf::from(std::env::var("CARGO_MANIFEST_DIR").unwrap()).join("src");
    let mut files = Vec::new();
    walk(&src, &mut files);
    let mut found: Vec<(String, String, usize)> = Vec::new();
    for f in files {
        let rel = f
            .strip_prefix(&src)
            .unwrap()
            .to_string_lossy()
            .replace('\\', "/");
        if rel.ends_with("_tests.rs") || rel.ends_with("tests.rs") {
            continue;
        }
        let text = std::fs::read_to_string(&f).unwrap();
        for pat in ["exc_index", ".exceptions", ".dont_touch", "res.drc"] {
            let n: usize = text
                .lines()
                .filter(|l| !l.trim_start().starts_with("//"))
                .map(|l| l.matches(pat).count())
                .sum();
            if n > 0 {
                found.push((pat.to_owned(), rel.clone(), n));
            }
        }
    }
    found.sort();
    let mut want: Vec<(String, String, usize)> = READERS
        .iter()
        .map(|&(p, f, n, _)| (p.to_owned(), f.to_owned(), n))
        .collect();
    want.sort();
    assert_eq!(
        found, want,
        "a reader of the exception tables is new: give it a patch rule (`incr::patch_res`) and list it"
    );
}

/// The output ports on the net of `g5/A`: with `g5/A` on `n_in1` the port `outz`, with it on
/// `n9` the port `outy` (the input port `in1` is dropped by the filter, as the commands take
/// output ports only).
const PORTS_OF_G5: &str =
    "[get_pins -filter {full_name =~ out*} -of_objects [get_nets -of_objects [get_pins g5/A]]]";

/// The text of a constraint that starts with this has its `get_pins -of_objects` lists made
/// `get_ports -of_objects` (see `add_sdc_rows_as`).
const PORTS: &str = "#PORTS\n";

/// `g5/A` joins the net of `outy`, which `f3` drives.
fn join_outy_net(db: &mut Db) {
    connect(db, "g5", "A", "n9");
}

/// An output port with no output delay that leaves the `-to` list of a maximum delay is not
/// timed any more, and the one that joins it is: their flags, the note of those that are not
/// timed and their figures follow. The mark of the figures of an endpoint whose flag flips has
/// no hook: the required times of the endpoint change with its `-to` list, and the backward
/// pass marks the endpoint then.
#[test]
fn an_output_port_that_leaves_a_max_delay_is_unconstrained() {
    let sdc = format!("{PORTS}set_max_delay 500 -to {PORTS_OF_G5}\n");
    let s = patched(&sdc, &[], join_outy_net);
    assert_eq!(s.hit_diff_fresh, 0, "{s:?}");
    fails_with(
        &sdc,
        &[],
        join_outy_net,
        Fault::PatchConstrainedKept,
        &["TIM0613"],
    );
}

/// A port that leaves the list of `set_load` changes a port table: the timer is built again.
#[test]
fn a_port_that_leaves_a_load_list_rebuilds() {
    rebuilt(
        &format!("{PORTS}set_load 5 {PORTS_OF_G5}\n"),
        &[],
        join_outy_net,
        Fault::PatchPortsIgnored,
    );
}

/// The seeds of the case analysis are vertices, and an in-place renumbering of the graph
/// renames them: a later hit still finds the case analysis equal and is patched (with the
/// seeds left as they were, the vertices differ and every hit would build the timer again).
#[test]
fn a_case_value_a_renumbering_and_a_later_hit_still_patch() {
    let mut db = fixture();
    add_sdc_rows(
        &mut db,
        "set_case_analysis 1 [get_pins g3/Y]\nset_false_path -through [get_cells g*]\n",
        &[],
    );
    // No spare slots and an overflow bound that every edit passes: each edit renumbers.
    let mut t = timer(&db, &knobs(0.0, 0.0));
    insert_buffer(&mut db, "g9", &[("g3", "A")]);
    t.sync_db(&db, &Job::new(None)).unwrap();
    insert_buffer(&mut db, "g8", &[("g2", "A")]);
    t.sync_db(&db, &Job::new(None)).unwrap();
    let s = t.incr_stats();
    assert!(s.renumbers >= 1, "{s:?}");
    assert_eq!(
        (
            s.rebuilds,
            s.rebuilds_resolution,
            s.resolution_patched,
            s.hit_case_equal
        ),
        (0, 0, 2, 2),
        "{s:?}"
    );
    super::edit::tests::assert_fresh(&mut t, &db);
}

/// A resize and a topology edit that hits the log in one commit: the resolution is resolved
/// again before the resize of `apply` updates the cell of the vertices (`info.cell`). That is
/// sound because the resolution reads neither `info.cell` nor an attribute of the master but
/// `is_sequential`, which a resize keeps (the filters read `pin_direction`, `is_sequential`,
/// `full_name` and `name`; no attribute names the master), and the netlist source holds the new
/// master already: it is patched from the snapshot before the resolution, and a resolution made
/// with the old cell in `info` is the same.
#[test]
fn a_resize_and_a_hit_in_one_commit_patch_like_a_fresh_timer() {
    let sdc = "set_false_path -through [get_cells -filter \"@is_sequential\" f*]\n\
               set_false_path -through [get_cells -filter \"name =~ g*\" *]\n\
               set_false_path -through [get_cells g*]\n";
    let lib = common::sky130();
    let (inv, inv2, buf) = (
        lib.cell("sky130_fd_sc_hd__inv_1").unwrap(),
        lib.cell("sky130_fd_sc_hd__inv_2").unwrap(),
        MasterRef::LibCell(lib.cell("sky130_fd_sc_hd__buf_1").unwrap()),
    );
    let edit = |db: &mut Db| {
        let g1 = super::edit::tests::inst(db, "g1");
        let a = super::edit::tests::pin(db, "g3", "A");
        let n = super::edit::tests::net(db, a);
        let mut x = db.begin();
        x.set_master(g1, MasterRef::LibCell(inv2)).unwrap();
        let top = x.design().top.unwrap();
        let b = x.add_inst(craft_db::ROOT_SCOPE, "g9", top, buf).unwrap();
        let out = x.add_net(craft_db::ROOT_SCOPE, "g9_x", top).unwrap();
        let pa = x.add_pin(b, "A").unwrap();
        x.connect(pa, Some(n)).unwrap();
        let py = x.add_pin(b, "X").unwrap();
        x.connect(py, Some(out)).unwrap();
        x.connect(a, Some(out)).unwrap();
        x.place(b, Point { x: 920, y: 0 }, Orient::N, PlaceStatus::Placed)
            .unwrap();
        let _ = x.commit("resize and buffer");
    };
    let (s, mut t, db) = run(sdc, &[], |_| {}, edit, None).unwrap();
    assert_eq!(
        (s.rebuilds, s.rebuilds_resolution, s.resolution_patched),
        (0, 0, 1),
        "{s:?}"
    );
    super::edit::tests::assert_fresh(&mut t, &db);
    // The source holds the new master of `g1`.
    let g1 = super::edit::tests::inst(&db, "g1");
    let held = *t
        .src
        .as_netlist()
        .unwrap()
        .design()
        .insts
        .master
        .get(g1.raw());
    assert_eq!(held, MasterRef::LibCell(inv2));
    // With the old cell in `info` (as before the resize loop of `apply`) the resolution is the
    // same.
    let v = t.vertex("g1/A").unwrap().0 as usize;
    let had = t.info[v].cell;
    t.info[v].cell = Some(inv);
    let again = t
        .resolve_again(&db.snapshot(), &Job::new(None))
        .unwrap()
        .ok()
        .unwrap();
    t.info[v].cell = had;
    assert!(again.res.first_difference(&t.res).is_none());
}

/// Every name of `PORT_TABLES` is the name of a table that `table_differences` compares.
#[test]
fn the_port_table_names_are_names_of_compared_tables() {
    assert!(
        crate::cons::PORT_TABLES
            .iter()
            .all(|n| crate::cons::TABLES.contains(n))
    );
}

/// The latency annotations of the clock pins `pins` (instance, pin, ps) for both edges and both
/// kinds of the clock `clk`, set in one commit.
fn annotate(db: &mut Db, pins: &[(&str, &str, f64)]) {
    use crate::{ClockSinkKey, El, Entry, LatencyAnnotations, Rf, Writer};
    let entries = pins
        .iter()
        .flat_map(|&(i, p, v)| {
            Rf::ALL.into_iter().flat_map(move |rf| {
                El::ALL.into_iter().map(move |el| {
                    Entry::absolute(ClockSinkKey::new(i, p), "clk", rf, el, Writer::Estimate, v)
                })
            })
        })
        .collect();
    let mut x = db.begin();
    x.set_extension(std::sync::Arc::new(
        LatencyAnnotations::from_entries(entries).unwrap(),
    ))
    .unwrap();
    let _ = x.commit("annotations");
}

/// The rows of the latency annotations a timer resolved, by pin name, edge, kind and value.
fn annotation_rows(t: &Timer) -> Vec<(String, u8, u8, u64)> {
    let mut v: Vec<_> = t
        .res
        .lat_index
        .annotations()
        .iter()
        .map(|r| (t.name(r.vertex), r.rf as u8, r.el as u8, r.value.to_bits()))
        .collect();
    v.sort();
    v
}

/// A patched resolution replaces the resolution of the timer and keeps the rows of the latency
/// annotations: the graph and the clocks are the ones the rows were resolved on, as a patch
/// needs equal clock tables. The rows are the ones of a fresh timer (the check of the sync),
/// the capture clock of `f1/D` has its annotation, and the timing differs from the one with
/// no table.
#[test]
fn a_patched_resolution_keeps_the_latency_annotations() {
    let sdc = false_path(CELLS_OF_G5, "-to");
    let table = [
        ("f1", "CLK", 40.0),
        ("f3", "CLK", -25.0),
        ("f5", "CLK", 15.0),
    ];
    let prep = |db: &mut Db| annotate(db, &table);
    let (s, mut t, db) = run(&sdc, &[], prep, join_input_net, None).unwrap();
    assert_eq!(
        (s.rebuilds, s.rebuilds_resolution, s.resolution_patched),
        (0, 0, 1),
        "{s:?}"
    );
    let rows = annotation_rows(&t);
    assert_eq!(rows.len(), 12);
    assert!(
        rows.iter()
            .any(|r| r.0 == "f1/CLK" && r.3 == 40.0f64.to_bits())
    );
    super::edit::tests::assert_fresh(&mut t, &db);
    let (kept, full) = figures(&mut t);
    assert_eq!(kept, full);
    // The annotation counts: the same edit without the table reads other slacks at `f1/D`.
    let (_, mut plain, _) = run(&sdc, &[], |_| {}, join_input_net, None).unwrap();
    let slack = |t: &mut Timer| {
        let v = t.vertex("f1/D").unwrap();
        t.slack(v, crate::Scenario(0), crate::El::Late).unwrap()
    };
    assert_ne!(slack(&mut t), slack(&mut plain));
    assert_eq!(annotation_rows(&plain), Vec::new());
}

/// A patch of the resolution and the removal of a cell with entries in one commit: the patch
/// keeps the rows, then the sync resolves them again on the graph the edit made, so the entries
/// of the removed cell are left out and counted.
#[test]
fn a_patch_and_a_removed_annotated_cell_in_one_commit_equal_a_fresh_timer() {
    let sdc = false_path("[get_pins {g2/X g3/Y}]", "-through");
    let prep = |db: &mut Db| annotate(db, &[("f1", "CLK", 40.0), ("g2", "A", 9.0)]);
    let edit = |db: &mut Db| super::edit::tests::remove_buf(db, "g2");
    let (s, mut t, db) = run(&sdc, &["g2/X"], prep, edit, None).unwrap();
    assert_eq!(
        (s.rebuilds, s.rebuilds_resolution, s.resolution_patched),
        (0, 0, 1),
        "{s:?}"
    );
    let rows = annotation_rows(&t);
    assert!(rows.iter().all(|r| r.0 == "f1/CLK"), "{rows:?}");
    assert_eq!(rows.len(), 4);
    let note = t
        .build_notes()
        .iter()
        .find(|d| d.code().as_str() == "TIM0289")
        .unwrap()
        .message
        .clone();
    assert!(note.starts_with("4 latency annotations"), "{note}");
    assert!(note.ends_with("first: g2/A"), "{note}");
    super::edit::tests::assert_fresh(&mut t, &db);
}
