//! Topology edits on the small sky130 design of `incr::tests` (needs `SC_SKY130_HD`): every
//! sync runs with `timing.check_full`, so it equals a fresh timer bit for bit or fails with
//! `TIM0601`, `TIM0602` or `TIM0603`.

#![allow(
    clippy::many_single_char_names,
    reason = "t is a timer, f a fresh one, g a graph, v a vertex"
)]

use craft_core::geom::{Orient, Point};
use craft_core::id::{InstId, NetId, PinId};
use craft_db::{Db, MasterRef, PlaceStatus};
use craft_kernel::Job;

use crate::incr::tests::{chain, common};
use crate::{El, Scenario, Timer, TimingKnobs, WireKnobs};

/// `timing.check_full` on, with the spare fraction and the overflow bound given.
pub(crate) fn knobs(spare: f64, rebuild: f64) -> TimingKnobs {
    TimingKnobs {
        check_full: true,
        level_spare: spare,
        overflow_rebuild: rebuild,
        ..crate::timer::tests::knobs()
    }
}

/// Adds the SDC `text` as a second file, with the rows of the flow that declare the patterns
/// `missing` missing.
pub(crate) fn add_sdc_rows(db: &mut Db, text: &str, missing: &[&str]) {
    add_sdc_rows_as(db, text, missing, false);
}

/// [`add_sdc_rows`]; with `ports` every `get_pins -of_objects` that is the whole list of an
/// object of a `set_max_delay -to` or a `set_load` asks for the ports instead: the resolver
/// takes `get_ports -of_objects` (`cons::rel`), which the SDC reader does not parse.
pub(crate) fn add_sdc_rows_as(db: &mut Db, text: &str, missing: &[&str], ports: bool) {
    use craft_db::constraints::{Cmd, ObjSpec, QueryKind};
    let mut x = db.begin();
    let text = format!("set_units -time ps -capacitance fF\n{text}");
    let mut cmds = common::sdc(&text, "x.sdc");
    if ports {
        let to_ports = |specs: &mut Vec<ObjSpec>| {
            for spec in specs {
                if let ObjSpec::Query(q) = spec
                    && q.kind == QueryKind::Pins
                    && !q.of_objects.is_empty()
                {
                    q.kind = QueryKind::Ports;
                }
            }
        };
        for c in &mut cmds {
            match &mut c.cmd {
                Cmd::SetMaxDelay { path, .. } => to_ports(&mut path.to),
                Cmd::SetLoad { objects, .. } => to_ports(objects),
                _ => {}
            }
        }
    }
    for m in missing {
        cmds.push(craft_db::constraints::Constraint {
            file: 0,
            at: craft_db::constraints::SrcSpan { start: 0, end: 0 },
            cmd: craft_db::constraints::Cmd::KnownMissing {
                pattern: (*m).to_owned(),
                reason: "declared by the test".to_owned(),
            },
        });
    }
    x.add_constraints("x.sdc", "default", cmds).unwrap();
    let _ = x.commit("constraints");
}

/// A timer of `db`, up to date.
pub(crate) fn timer(db: &Db, k: &TimingKnobs) -> Timer {
    let (mut t, _) =
        Timer::from_db_committed(db, k, &WireKnobs::default(), &Job::new(None)).unwrap();
    t.update(&Job::new(None)).unwrap();
    t
}

/// The instance named `name`.
pub(crate) fn inst(db: &Db, name: &str) -> InstId {
    let snap = db.snapshot();
    let d = &snap.design;
    (0..d.insts.len())
        .map(InstId::new)
        .find(|&i| d.insts.is_alive(i) && d.inst_name(i) == name)
        .unwrap()
}

/// Pin `pin` of instance `name`.
pub(crate) fn pin(db: &Db, name: &str, pin: &str) -> PinId {
    let snap = db.snapshot();
    let d = &snap.design;
    d.pins_of(inst(db, name))
        .into_iter()
        .find(|p| db.name(*d.pins.port.get(p.raw())) == pin)
        .unwrap()
}

/// The net of a pin.
pub(crate) fn net(db: &Db, p: PinId) -> NetId {
    (*db.snapshot().design.pins.net.get(p.raw())).unwrap()
}

/// Inserts the buffer `name` in front of the pins `sinks` (instance, pin): its input on their
/// net, its output on a new net that they move to. One commit.
pub(crate) fn insert_buffer(db: &mut Db, name: &str, sinks: &[(&str, &str)]) {
    insert_buffer_in(db, name, sinks, false);
}

/// `insert_buffer`, in a bulk transaction when `bulk` is true.
pub(crate) fn insert_buffer_in(db: &mut Db, name: &str, sinks: &[(&str, &str)], bulk: bool) {
    let buf = common::sky130().cell("sky130_fd_sc_hd__buf_1").unwrap();
    let pins: Vec<PinId> = sinks.iter().map(|&(i, p)| pin(db, i, p)).collect();
    let n = net(db, pins[0]);
    let mut x = db.begin();
    if bulk {
        x.bulk();
    }
    let top = x.design().top.unwrap();
    let b = x
        .add_inst(craft_db::ROOT_SCOPE, name, top, MasterRef::LibCell(buf))
        .unwrap();
    let out = x
        .add_net(craft_db::ROOT_SCOPE, &format!("{name}_x"), top)
        .unwrap();
    let a = x.add_pin(b, "A").unwrap();
    x.connect(a, Some(n)).unwrap();
    let y = x.add_pin(b, "X").unwrap();
    x.connect(y, Some(out)).unwrap();
    for p in pins {
        x.connect(p, Some(out)).unwrap();
    }
    x.place(b, Point { x: 920, y: 0 }, Orient::N, PlaceStatus::Placed)
        .unwrap();
    let _ = x.commit("insert buffer");
}

/// Removes the buffer `name`: the pins on its output net move to the net of its input. One
/// commit.
pub(crate) fn remove_buf(db: &mut Db, name: &str) {
    remove_buf_commit(db, name, None);
}

/// The setup and hold slacks of the named pins, as bits, and the worst slacks.
pub(crate) fn slacks(t: &mut Timer, names: &[&str]) -> Vec<u64> {
    let mut out = Vec::new();
    for n in names {
        let v = t.vertex(n).unwrap();
        for el in El::ALL {
            let s = t.slack(v, Scenario(0), el).unwrap();
            out.extend(s.into_iter().flatten().map(f64::to_bits));
        }
    }
    for el in El::ALL {
        let (w, tns) = t.wns_tns(Scenario(0), el).unwrap();
        out.extend([w.map_or(u64::MAX, f64::to_bits), tns.to_bits()]);
    }
    out
}

pub(crate) const PINS: [&str; 4] = ["out0", "out1", "f1/D", "g3/A"];

/// A fresh timer of `db` reads what `t` reads.
pub(crate) fn assert_fresh(t: &mut Timer, db: &Db) {
    let mut f = timer(db, &crate::timer::tests::knobs());
    assert_eq!(slacks(t, &PINS), slacks(&mut f, &PINS));
}

/// A bulk transaction lists no instance or net, so the sync builds again: the same buffer
/// that `buffer_insert_uses_spare_slot` patches in.
#[test]
fn a_bulk_transaction_rebuilds_the_topology() {
    let (mut db, _) = chain();
    let mut t = timer(&db, &knobs(0.125, 1.0));
    insert_buffer_in(&mut db, "b1", &[("g3", "A")], true);
    t.sync_db(&db, &Job::new(None)).unwrap();
    let s = t.incr_stats();
    assert_eq!(
        (s.rebuilds, s.rebuilds_topology, s.topology),
        (1, 1, 0),
        "{s:?}"
    );
    assert_fresh(&mut t, &db);
}

/// The pins of a new buffer take the spare slots of their levels; the pins behind it, whose
/// level moves up by two, go to the overflow lists of their new levels and keep their IDs.
#[test]
fn buffer_insert_uses_spare_slot() {
    let (mut db, _) = chain();
    let mut t = timer(&db, &knobs(0.125, 1.0));
    let y = t.vertex("g3/Y").unwrap();
    let before = t.graph().vlevel[y.0 as usize];
    insert_buffer(&mut db, "b1", &[("g3", "A")]);
    t.sync_db(&db, &Job::new(None)).unwrap();
    let s = t.incr_stats();
    assert_eq!((s.rebuilds, s.topology), (0, 1), "{s:?}");
    let g = t.graph();
    for name in ["b1/A", "b1/X"] {
        let v = t.vertex(name).unwrap().0;
        let l = g.vlevel[v as usize] as usize;
        assert!(
            g.level_range(l).contains(&v),
            "{name} is vertex {v}, outside the range of its level {l}: {:?}",
            g.level_start
        );
    }
    assert_eq!(t.vertex("g3/Y"), Some(y));
    let l = g.vlevel[y.0 as usize];
    assert_eq!(l, before + 2);
    assert!(g.overflow[l as usize].contains(&y.0));
    assert_fresh(&mut t, &db);
}

/// Without spare slots the pins of a new buffer go to the overflow lists past the last level
/// range, and the values are those of a fresh timer.
#[test]
fn buffer_insert_without_spare_goes_to_overflow() {
    let (mut db, _) = chain();
    let mut t = timer(&db, &knobs(0.0, 1.0));
    let end = *t.graph().level_start.last().unwrap();
    insert_buffer(&mut db, "b1", &[("g3", "A")]);
    t.sync_db(&db, &Job::new(None)).unwrap();
    let s = t.incr_stats();
    assert_eq!((s.rebuilds, s.topology), (0, 1), "{s:?}");
    let g = t.graph();
    for name in ["b1/A", "b1/X"] {
        let v = t.vertex(name).unwrap().0;
        assert!(
            v >= end,
            "{name} is vertex {v}, inside the ranges ending at {end}"
        );
        assert!(g.overflow[g.vlevel[v as usize] as usize].contains(&v));
    }
    assert!(g.overflow_len() >= 2, "{}", g.overflow_len());
    assert_fresh(&mut t, &db);
}

/// The spare slots that no vertex holds, over all level ranges.
fn free_slots(t: &Timer) -> usize {
    t.graph()
        .free
        .iter()
        .map(std::collections::BTreeSet::len)
        .sum()
}

/// The live vertices in vertex order.
fn live_in_order(t: &Timer) -> Vec<u32> {
    let g = t.graph();
    (0..u32::try_from(g.vertices()).unwrap())
        .filter(|&v| g.is_live(v))
        .collect()
}

/// An overflow past `timing.overflow_rebuild` of the vertices renumbers the graph in place at
/// the sync: no rebuild and no full update of the values, the vertices in the order of a
/// fresh build, and each level grows by its new vertices that found no spare slot. The work
/// is the slots of the layout it renumbers. A buffer inserted next on the same levels takes
/// the grown slots. `update_full`
/// renumbers a graph with any overflow in the same way.
#[test]
fn overflow_past_the_bound_renumbers_in_place() {
    let (mut db, _) = chain();
    let mut t = timer(&db, &knobs(0.0, 0.01));
    let mut u = timer(&db, &knobs(0.0, 1.0));
    let (slots, full) = (t.graph().vertices(), t.full_runs);
    assert_eq!(free_slots(&t), 0);
    insert_buffer(&mut db, "b1", &[("g3", "A")]);
    t.sync_db(&db, &Job::new(None)).unwrap();
    let s = t.incr_stats();
    assert_eq!((s.rebuilds, s.topology, s.renumbers), (0, 1, 1), "{s:?}");
    assert_eq!(t.full_runs, full, "no full update of the values");
    assert_eq!(t.graph().overflow_len(), 0);
    // The two new pins came past the last range; the renumbering passed every slot once.
    assert_eq!(
        s.slots_renumbered,
        u64::try_from(slots + 2).unwrap(),
        "{s:?}"
    );
    // Without `timing.level_spare` every spare slot is growth: one per new pin; the pins
    // behind the buffer only changed level and grow nothing.
    assert_eq!(s.slots_grown, 2, "{s:?}");
    assert_eq!(free_slots(&t), usize::try_from(s.slots_grown).unwrap());
    assert_eq!(t.graph().canonical(), live_in_order(&t));
    assert_fresh(&mut t, &db);
    // The endpoints in the order of a fresh build, and the paths through a pin to them.
    let mut f = timer(&db, &crate::timer::tests::knobs());
    let ends =
        |t: &Timer| -> Vec<String> { t.endpoints().iter().map(|e| t.name(e.vertex)).collect() };
    assert_eq!(ends(&t), ends(&f));
    for (through, end) in [("in0", "out0"), ("b1/X", "out0"), ("in0", "f1/D")] {
        assert_eq!(
            through_text(&mut t, through, end),
            through_text(&mut f, through, end),
            "{through} to {end}"
        );
    }
    // The next buffer, in front of `g2/A` on the net of `b1/A`, lands on the levels of `b1`,
    // which grew: its pins take the grown slots.
    insert_buffer(&mut db, "b2", &[("g2", "A")]);
    t.sync_db(&db, &Job::new(None)).unwrap();
    let s = t.incr_stats();
    assert_eq!((s.rebuilds, s.topology), (0, 2), "{s:?}");
    let g = t.graph();
    for name in ["b2/A", "b2/X"] {
        let v = t.vertex(name).unwrap().0;
        let l = g.vlevel[v as usize] as usize;
        assert!(
            g.level_range(l).contains(&v),
            "{name} is vertex {v}, outside level {l}"
        );
    }
    assert_fresh(&mut t, &db);
    // Under the bound the sync patches, and a full update renumbers in place.
    u.sync_db(&db, &Job::new(None)).unwrap();
    assert!(u.graph().overflow_len() > 0);
    assert_eq!(u.incr_stats().renumbers, 0);
    let full = u.full_runs;
    u.update_full(&Job::new(None)).unwrap();
    assert_eq!(u.graph().overflow_len(), 0);
    let s = u.incr_stats();
    assert_eq!((s.rebuilds, s.renumbers), (0, 1), "{s:?}");
    assert_eq!(u.full_runs, full + 1);
    assert_fresh(&mut u, &db);
}

/// The endpoints are sorted by their new vertex at a renumbering, as a build sorts them:
/// removing `g2` moves `f1/D` two levels down past `out0`, and two buffers in front of it
/// move it four levels up past it again; each sync renumbers, and the endpoints and the
/// paths to them are those of a fresh timer.
#[test]
fn renumbered_endpoints_follow_the_levels() {
    let (mut db, _) = chain();
    let mut t = timer(&db, &knobs(0.0, 0.01));
    let ends =
        |t: &Timer| -> Vec<String> { t.endpoints().iter().map(|e| t.name(e.vertex)).collect() };
    let mut seen = Vec::new();
    for step in 0..2 {
        if step == 0 {
            remove_buf(&mut db, "g2");
        } else {
            insert_buffer(&mut db, "b1", &[("f1", "D")]);
            insert_buffer(&mut db, "b2", &[("f1", "D")]);
        }
        t.sync_db(&db, &Job::new(None)).unwrap();
        let s = t.incr_stats();
        assert_eq!((s.rebuilds, s.renumbers), (0, step + 1), "{s:?}");
        let mut f = timer(&db, &crate::timer::tests::knobs());
        assert_eq!(ends(&t), ends(&f));
        seen.push(ends(&t));
        for (through, end) in [("in0", "f1/D"), ("in0", "out0")] {
            assert_eq!(
                through_text(&mut t, through, end),
                through_text(&mut f, through, end),
                "{through} to {end}"
            );
        }
        assert_fresh(&mut t, &db);
    }
    assert_ne!(seen[0], seen[1], "the order of the endpoints changed");
}

/// A renumbering gives the pins other vertex IDs: the ID a caller held names another pin (or
/// none) afterwards, and the key of `Timer::vertex_key` finds the pin again through
/// `Timer::key_vertex`, for a pin of a cell and for a port.
#[test]
fn a_vertex_key_finds_its_pin_after_a_renumbering() {
    let (mut db, _) = chain();
    let mut t = timer(&db, &knobs(0.0, 0.01));
    let held: Vec<(&str, crate::VertexId, u32)> = ["f1/D", "g3/A", "out0", "in0"]
        .into_iter()
        .map(|n| {
            let v = t.vertex(n).unwrap();
            (n, v, t.vertex_key(v).unwrap())
        })
        .collect();
    remove_buf(&mut db, "g2");
    t.sync_db(&db, &Job::new(None)).unwrap();
    assert_eq!(t.incr_stats().renumbers, 1);
    let mut moved = 0;
    for (name, old, key) in held {
        let now = t.key_vertex(key).unwrap();
        assert_eq!(t.name(now), name, "the key of {name}");
        assert_eq!(Some(now), t.vertex(name));
        // The held ID is no longer the pin.
        let stale = (old.0 as usize) >= t.graph().vertices() || t.name(old) != name;
        moved += usize::from(stale);
    }
    assert!(moved > 0, "the renumbering moved none of the pins");
    // A key that names nothing.
    assert_eq!(t.key_vertex(0x7fff_fff0), None);
    assert_eq!(t.key_vertex(0x8000_fff0), None);
}

/// A renumbering puts the I/O delays in the order of a resolution, inputs first: the
/// bidirectional port `io` (with an input and an output delay) and the input `in1` after it
/// are on level 0, so an order by port alone would put the output delay of `io` before the
/// input delay of `in1`, which `timing.check_full` finds (`TIM0609`).
#[test]
fn renumbered_io_delays_keep_inputs_first() {
    let (mut db, _) = chain();
    let mut x = db.begin();
    let top = x.design().top.unwrap();
    for (name, dir) in [
        ("io", craft_db::PortDir::Inout),
        ("in1", craft_db::PortDir::Input),
    ] {
        let n = x
            .add_net(craft_db::ROOT_SCOPE, &format!("n_{name}"), top)
            .unwrap();
        let p = x.add_port(top, name, None, dir).unwrap();
        x.connect_port(p, Some(n)).unwrap();
    }
    let sdc = "set_units -time ps -capacitance fF\n\
               set_input_delay 50 -clock clk [get_ports {io in1}]\n\
               set_output_delay 60 -clock clk [get_ports io]\n";
    x.add_constraints("io.sdc", "default", common::sdc(sdc, "io.sdc"))
        .unwrap();
    let _ = x.commit("ports");
    let mut t = timer(&db, &knobs(0.0, 0.01));
    insert_buffer(&mut db, "b1", &[("g3", "A")]);
    t.sync_db(&db, &Job::new(None)).unwrap();
    let s = t.incr_stats();
    assert_eq!((s.rebuilds, s.renumbers), (0, 1), "{s:?}");
    assert_fresh(&mut t, &db);
}

/// A repair round: buffers in front of four pins, committed one by one and synced once.
fn round(db: &mut Db, t: &mut Timer) {
    for (name, at) in [
        ("b1", ("g3", "A")),
        ("b2", ("f1", "D")),
        ("b3", ("g1", "A")),
        ("b4", ("g2", "A")),
    ] {
        insert_buffer(db, name, &[at]);
    }
    t.sync_db(db, &Job::new(None)).unwrap();
}

/// The new pins of a repair round outnumber the spare slots of the layout and its overflow
/// passes the bound, so the sync renumbers in place instead of building again, and the graph
/// and every value are those of a fresh timer (`timing.check_full`).
#[test]
fn a_round_past_the_spare_slots_patches_without_a_rebuild() {
    let (mut db, _) = chain();
    let mut t = timer(&db, &knobs(0.125, 0.01));
    let spare = free_slots(&t);
    assert!(spare < 8, "{spare} spare slots hold the eight new pins");
    round(&mut db, &mut t);
    let s = t.incr_stats();
    assert_eq!((s.rebuilds, s.topology, s.renumbers), (0, 1, 1), "{s:?}");
    assert_eq!(t.graph().overflow_len(), 0);
    assert_fresh(&mut t, &db);
}

/// Removing the buffer `g2` in front of the flop: its vertices become spare slots, `f1/D`
/// moves down two levels, and the values are those of a fresh timer. Inserting a buffer then
/// takes the freed slots.
#[test]
fn remove_buffer() {
    let (mut db, _) = chain();
    let mut t = timer(&db, &knobs(0.125, 1.0));
    let d = t.vertex("f1/D").unwrap();
    let before = t.graph().vlevel[d.0 as usize];
    let (a, x) = (t.vertex("g2/A").unwrap(), t.vertex("g2/X").unwrap());
    remove_buf(&mut db, "g2");
    t.sync_db(&db, &Job::new(None)).unwrap();
    let s = t.incr_stats();
    assert_eq!((s.rebuilds, s.topology), (0, 1), "{s:?}");
    let g = t.graph();
    assert_eq!(g.vlevel[d.0 as usize], before - 2);
    assert!(!g.is_live(a.0) && !g.is_live(x.0));
    assert!(t.vertex("g2/A").is_none());
    assert_fresh(&mut t, &db);
    insert_buffer(&mut db, "b1", &[("f1", "D")]);
    t.sync_db(&db, &Job::new(None)).unwrap();
    let s = t.incr_stats();
    assert_eq!((s.rebuilds, s.topology), (0, 2), "{s:?}");
    assert_eq!(t.vertex("b1/A"), Some(a));
    assert_eq!(t.vertex("b1/X"), Some(x));
    assert_fresh(&mut t, &db);
}

/// A buffer on the clock net changes the clock network: the timer builds again.
#[test]
fn buffer_on_a_clock_net_rebuilds() {
    let (mut db, _) = chain();
    let mut t = timer(&db, &knobs(0.125, 1.0));
    insert_buffer(&mut db, "cb", &[("f1", "CLK")]);
    t.sync_db(&db, &Job::new(None)).unwrap();
    let s = t.incr_stats();
    assert_eq!((s.rebuilds, s.rebuilds_clock_network), (1, 1), "{s:?}");
    assert!(t.clock_net().is_member(t.vertex("cb/X").unwrap()));
    assert_fresh(&mut t, &db);
}

/// A new pin that a `-through` list matches changes the points of the exception: the timer
/// builds again.
#[test]
fn a_new_pin_in_a_through_list_is_patched() {
    let (mut db, _) = chain();
    let mut x = db.begin();
    let sdc = "set_units -time ps -capacitance fF\n\
               set_false_path -through [get_pins */X]\n";
    x.add_constraints("x.sdc", "default", common::sdc(sdc, "x.sdc"))
        .unwrap();
    let _ = x.commit("exception");
    let mut t = timer(&db, &knobs(0.125, 1.0));
    insert_buffer(&mut db, "b1", &[("g3", "A")]);
    t.sync_db(&db, &Job::new(None)).unwrap();
    let s = t.incr_stats();
    assert_eq!(
        (s.rebuilds, s.rebuilds_resolution, s.resolution_patched),
        (0, 0, 1),
        "{s:?}"
    );
    assert_fresh(&mut t, &db);
}

/// Exception states get their IDs by the level they first appear at. Two buffers in front of
/// `g3/A` move the state of the false path through it past the level of the state of the one
/// through `g2/X`, so a full update numbers them the other way round: the incremental update
/// sees it and runs a full update of the values.
#[test]
fn tag_ids_follow_the_levels_a_topology_edit_moves() {
    let (mut db, _) = chain();
    let mut x = db.begin();
    let sdc = "set_units -time ps -capacitance fF\n\
               set_false_path -through [get_pins g2/X]\n\
               set_false_path -through [get_pins g3/A]\n";
    x.add_constraints("x.sdc", "default", common::sdc(sdc, "x.sdc"))
        .unwrap();
    let _ = x.commit("exceptions");
    let mut t = timer(&db, &knobs(0.125, 1.0));
    assert!(t.tags(crate::types::Scenario(0)).unwrap().states().len() >= 3);
    insert_buffer(&mut db, "b1", &[("g3", "A")]);
    t.sync_db(&db, &Job::new(None)).unwrap();
    insert_buffer(&mut db, "b2", &[("g3", "A")]);
    t.sync_db(&db, &Job::new(None)).unwrap();
    let s = t.incr_stats();
    assert_eq!((s.rebuilds, s.topology), (0, 2), "{s:?}");
    assert!(s.tag_changes >= 1, "{s:?}");
    assert_fresh(&mut t, &db);
}

/// The text of the worst paths through pin `through` to endpoint `end`, both checks.
fn through_text(t: &mut Timer, through: &str, end: &str) -> String {
    let mut text = String::new();
    for el in El::ALL {
        let f = crate::PathFilter {
            clock: None,
            endpoint: Some(t.vertex(end).unwrap()),
            through: Some(t.vertex(through).unwrap()),
            tag: None,
            el,
        };
        let paths = t.critical_paths(crate::types::Scenario(0), 5, &f).unwrap();
        text += &crate::report::text::paths_text(
            &paths,
            &crate::report::ReportOpts {
                digits: 6,
                fanout: true,
                cap: true,
                nets: true,
            },
        );
    }
    text
}

/// The search from a pin to an endpoint runs over the cone in the order of the levels: after a
/// buffer takes spare slots, vertex order is no longer that order, and the paths are those of
/// a fresh timer all the same.
#[test]
fn paths_through_an_inserted_buffer_equal_a_fresh_timer() {
    let (mut db, _) = chain();
    let mut t = timer(&db, &knobs(0.125, 1.0));
    insert_buffer(&mut db, "b1", &[("g3", "A")]);
    t.sync_db(&db, &Job::new(None)).unwrap();
    let mut f = timer(&db, &crate::timer::tests::knobs());
    for (through, end) in [("in0", "out0"), ("g1/Y", "out0"), ("b1/X", "out0")] {
        let a = through_text(&mut t, through, end);
        assert!(a.contains("b1/X"), "{a}");
        assert_eq!(a, through_text(&mut f, through, end), "{through} to {end}");
    }
}

/// A sync that patches a topology edit charges the job for the vertices it walks (the checks
/// of the kept tables and the levels it counts), not only for what it marks.
#[test]
fn a_topology_sync_charges_the_job() {
    let (mut db, _) = chain();
    // Without `timing.check_full`, whose fresh timer would charge the job too.
    let k = TimingKnobs {
        check_full: false,
        ..knobs(0.125, 1.0)
    };
    let mut t = timer(&db, &k);
    let live = u64::try_from(t.graph().live()).unwrap();
    insert_buffer(&mut db, "b1", &[("g3", "A")]);
    let job = Job::new(None);
    t.sync_db(&db, &job).unwrap();
    assert_eq!(t.incr_stats().topology, 1);
    assert!(
        job.progress().done >= live,
        "{} < {live}",
        job.progress().done
    );
    // A budget too small for it stops the sync; the next one builds again.
    insert_buffer(&mut db, "b2", &[("g2", "A")]);
    let e = t.sync_db(&db, &Job::new(Some(3))).unwrap_err();
    assert_eq!(e.code().as_str(), "KRN0002");
    t.sync_db(&db, &Job::new(None)).unwrap();
    assert_eq!(t.incr_stats().rebuilds_no_log, 1);
    assert_fresh(&mut t, &db);
}

/// A connection that closes a loop is found by counting the levels, which stops after a
/// bounded number of steps; the timer builds again and its build notes have the `TIM0103`
/// of the loop broken.
#[test]
fn a_loop_made_by_a_topology_edit_rebuilds_with_tim0103() {
    let (mut db, _) = chain();
    let mut t = timer(&db, &knobs(0.125, 1.0));
    // `g1/A` on the output of `g3`, which `g1` drives through `n1`.
    let (a, y) = (pin(&db, "g1", "A"), pin(&db, "g3", "Y"));
    let n = net(&db, y);
    let mut x = db.begin();
    x.connect(a, Some(n)).unwrap();
    let _ = x.commit("loop");
    t.sync_db(&db, &Job::new(None)).unwrap();
    let s = t.incr_stats();
    assert_eq!((s.rebuilds, s.rebuilds_topology), (1, 1), "{s:?}");
    let notes: Vec<&str> = t.build_notes().iter().map(|d| d.code().as_str()).collect();
    assert!(notes.contains(&"TIM0103"), "{notes:?}");
    assert_fresh(&mut t, &db);
}

/// A fan-out out of source order is a graph that differs from a fresh build: `TIM0603`
/// names the vertex and both orders.
#[test]
fn check_full_reports_tim0603_on_a_corrupted_graph() {
    let (mut db, _) = chain();
    let mut t = timer(&db, &knobs(0.125, 1.0));
    let v = t.vertex("g1/Y").unwrap();
    t.corrupt_fanout_order(v);
    let flop = inst(&db, "f1");
    let mut x = db.begin();
    x.place(flop, Point { x: 460, y: 0 }, Orient::N, PlaceStatus::Placed)
        .unwrap();
    let _ = x.commit("move");
    let e = t.sync_db(&db, &Job::new(None)).unwrap_err();
    assert_eq!(*e.code(), crate::codes::GRAPH_MISMATCH);
    let m = &e.message;
    assert!(m.starts_with("the fan-out of vertex `g1/Y` is "), "{m}");
    assert!(
        m.contains(" in the patched graph and ") && m.ends_with(" in a fresh build"),
        "{m}"
    );
}

/// Undoing a buffer insertion takes its rows away: the instance, its pins and its net are
/// gone, not dead. The timer patches it like a removal.
#[test]
fn undo_of_a_buffer_insert_is_patched() {
    let (mut db, _) = chain();
    let mut t = timer(&db, &knobs(0.125, 1.0));
    insert_buffer(&mut db, "b1", &[("g3", "A")]);
    t.sync_db(&db, &Job::new(None)).unwrap();
    db.undo().unwrap();
    t.sync_db(&db, &Job::new(None)).unwrap();
    let s = t.incr_stats();
    assert_eq!((s.rebuilds, s.topology), (0, 2), "{s:?}");
    assert!(t.vertex("b1/A").is_none());
    assert_fresh(&mut t, &db);
    db.redo().unwrap();
    t.sync_db(&db, &Job::new(None)).unwrap();
    let s = t.incr_stats();
    assert_eq!((s.rebuilds, s.topology), (0, 3), "{s:?}");
    assert_fresh(&mut t, &db);
}

/// Undoing a buffer removal brings the instance and its pins back to life: the timer patches
/// it like an insertion.
#[test]
fn undo_of_a_buffer_removal_is_patched() {
    let (mut db, _) = chain();
    let mut t = timer(&db, &knobs(0.125, 1.0));
    remove_buf(&mut db, "g2");
    t.sync_db(&db, &Job::new(None)).unwrap();
    db.undo().unwrap();
    t.sync_db(&db, &Job::new(None)).unwrap();
    let s = t.incr_stats();
    assert_eq!((s.rebuilds, s.topology), (0, 2), "{s:?}");
    // The output net of the buffer stays (with no pin), so no flat net is numbered again.
    assert_eq!((s.renumbers, s.nets_renumbered), (0, 0), "{s:?}");
    assert!(t.vertex("g2/X").is_some());
    assert_fresh(&mut t, &db);
}

/// Removes the buffer `name` as the removal of a buffer does
/// (`sc_opt::remove::apply`): the pins on its output net move to the net of its input, the
/// buffer is deleted and its output net too. One commit.
fn remove_buf_and_net(db: &mut Db, name: &str) {
    let y = pin(db, name, "X");
    let nout = net(db, y);
    remove_buf_commit(db, name, Some(nout));
}

/// `remove_buf`, deleting `dead` in the same commit.
fn remove_buf_commit(db: &mut Db, name: &str, dead: Option<NetId>) {
    let (a, y) = (pin(db, name, "A"), pin(db, name, "X"));
    let (nin, nout) = (net(db, a), net(db, y));
    let snap = db.snapshot();
    let sinks: Vec<PinId> = snap
        .design
        .net_pins()
        .row(nout.index())
        .iter()
        .copied()
        .filter(|&p| p != y)
        .collect();
    let b = inst(db, name);
    let mut x = db.begin();
    for p in sinks {
        x.connect(p, Some(nin)).unwrap();
    }
    x.delete_inst(b).unwrap();
    if let Some(n) = dead {
        x.delete_nets(&[n]).unwrap();
    }
    let _ = x.commit("remove buffer");
}

/// A buffer removal that deletes the output net of the buffer, and its undo, which brings
/// the net back to life, are patched: no rebuild, and every value is that of a fresh timer
/// (`timing.check_full` is on).
#[test]
fn a_buffer_removal_that_deletes_its_net_and_its_undo_are_patched() {
    let (mut db, _) = chain();
    let mut t = timer(&db, &knobs(0.125, 1.0));
    remove_buf_and_net(&mut db, "g2");
    t.sync_db(&db, &Job::new(None)).unwrap();
    let s = t.incr_stats();
    assert_eq!((s.rebuilds, s.topology), (0, 1), "{s:?}");
    assert!(t.vertex("g2/X").is_none());
    assert_fresh(&mut t, &db);
    db.undo().unwrap();
    t.sync_db(&db, &Job::new(None)).unwrap();
    let s = t.incr_stats();
    assert_eq!((s.rebuilds, s.topology), (0, 2), "{s:?}");
    assert!(t.vertex("g2/X").is_some());
    assert_fresh(&mut t, &db);
    db.redo().unwrap();
    t.sync_db(&db, &Job::new(None)).unwrap();
    let s = t.incr_stats();
    assert_eq!((s.rebuilds, s.topology), (0, 3), "{s:?}");
    assert_fresh(&mut t, &db);
}

/// A bidirectional sink with an arc into it has a level of its own, so a buffer in front of
/// that arc moves it behind the other sink of its net: the sinks of the net are sorted again
/// (`Graph::key`) though the net did not change, as `timing.check_full` checks.
#[test]
fn an_inout_sink_behind_an_inserted_buffer_is_sorted_again() {
    use crate::testdb::{Fixture, leaf};
    let mut fx = Fixture::new();
    let (buf, zio) = (fx.cell("BUF"), fx.cell("ZIO"));
    let top = fx.top;
    fx.edit(|t| {
        let (n0, n1, n2) = (
            t.add_net(craft_db::ROOT_SCOPE, "n0", top).unwrap(),
            t.add_net(craft_db::ROOT_SCOPE, "n1", top).unwrap(),
            t.add_net(craft_db::ROOT_SCOPE, "n2", top).unwrap(),
        );
        let p = t
            .add_port(top, "in", None, craft_db::PortDir::Input)
            .unwrap();
        t.connect_port(p, Some(n0)).unwrap();
        leaf(t, top, "g0", buf, &[("A", n0), ("Y", n1)]);
        // `z/IO` has a lower source ID than `s/A`, and both are at the level of `n1`.
        leaf(t, top, "z", zio, &[("A", n0), ("IO", n1)]);
        leaf(t, top, "s", buf, &[("A", n1), ("Y", n2)]);
    });
    // One vertex for the pin, as the patch of such a sink is about (a graph that split the pin
    // is built again on a sync).
    let k = crate::TimingKnobs {
        bidirect_inst_paths: true,
        ..knobs(0.125, 1.0)
    };
    let mut t = timer(&fx.db, &k);
    let (io, a) = (t.vertex("z/IO").unwrap(), t.vertex("s/A").unwrap());
    let level = |t: &Timer, v: crate::VertexId| t.graph().vlevel[v.0 as usize];
    assert_eq!(level(&t, io), level(&t, a));
    let za = pin(&fx.db, "z", "A");
    let n0 = net(&fx.db, za);
    fx.edit(|t| {
        let b = t
            .add_inst(craft_db::ROOT_SCOPE, "b1", top, MasterRef::LibCell(buf))
            .unwrap();
        let out = t.add_net(craft_db::ROOT_SCOPE, "b1_y", top).unwrap();
        let pa = t.add_pin(b, "A").unwrap();
        t.connect(pa, Some(n0)).unwrap();
        let py = t.add_pin(b, "Y").unwrap();
        t.connect(py, Some(out)).unwrap();
        t.connect(za, Some(out)).unwrap();
    });
    t.sync_db(&fx.db, &Job::new(None)).unwrap();
    let s = t.incr_stats();
    assert_eq!((s.rebuilds, s.topology), (0, 1), "{s:?}");
    assert!(level(&t, io) > level(&t, a));
}

/// Undoing a commit that inserted two buffers takes two nets away: the last two of the source,
/// which the patch takes off from the end.
#[test]
fn undo_of_two_buffer_inserts_is_patched() {
    let (mut db, _) = chain();
    let mut t = timer(&db, &knobs(0.125, 1.0));
    let buf = common::sky130().cell("sky130_fd_sc_hd__buf_1").unwrap();
    let sinks = [pin(&db, "g3", "A"), pin(&db, "g2", "A")];
    let mut x = db.begin();
    let top = x.design().top.unwrap();
    for (k, &p) in sinks.iter().enumerate() {
        let n = (*x.design().pins.net.get(p.raw())).unwrap();
        let b = x
            .add_inst(
                craft_db::ROOT_SCOPE,
                &format!("b{k}"),
                top,
                MasterRef::LibCell(buf),
            )
            .unwrap();
        let out = x
            .add_net(craft_db::ROOT_SCOPE, &format!("b{k}_x"), top)
            .unwrap();
        let a = x.add_pin(b, "A").unwrap();
        x.connect(a, Some(n)).unwrap();
        let y = x.add_pin(b, "X").unwrap();
        x.connect(y, Some(out)).unwrap();
        x.connect(p, Some(out)).unwrap();
        x.place(b, Point { x: 920, y: 0 }, Orient::N, PlaceStatus::Placed)
            .unwrap();
    }
    let _ = x.commit("two buffers");
    t.sync_db(&db, &Job::new(None)).unwrap();
    db.undo().unwrap();
    t.sync_db(&db, &Job::new(None)).unwrap();
    let s = t.incr_stats();
    assert_eq!((s.rebuilds, s.topology), (0, 2), "{s:?}");
    assert_fresh(&mut t, &db);
}

/// A net that only bidirectional pins drive: the one with the lowest source ID drives it and
/// the other is a sink (`TimingSource::input`). A buffer in front of its other sink changes
/// the net, and the patch picks the same driver as a fresh build.
#[test]
fn a_net_driven_by_a_bidirectional_pin_keeps_the_lowest_as_driver() {
    use crate::testdb::{Fixture, leaf};
    let mut fx = Fixture::new();
    let (buf, pad) = (fx.cell("BUF"), fx.cell("PAD"));
    let top = fx.top;
    fx.edit(|t| {
        let (n1, n2) = (
            t.add_net(craft_db::ROOT_SCOPE, "n1", top).unwrap(),
            t.add_net(craft_db::ROOT_SCOPE, "n2", top).unwrap(),
        );
        leaf(t, top, "p1", pad, &[("IO", n1)]);
        leaf(t, top, "p2", pad, &[("IO", n1)]);
        leaf(t, top, "s", buf, &[("A", n1), ("Y", n2)]);
        let p = t
            .add_port(top, "out", None, craft_db::PortDir::Output)
            .unwrap();
        t.connect_port(p, Some(n2)).unwrap();
    });
    let mut t = timer(&fx.db, &knobs(0.125, 1.0));
    let driver = |t: &Timer| {
        let g = t.graph();
        let s = t.vertex("s/A").unwrap();
        let a = g.fanin.row(s.0 as usize)[0];
        t.name(crate::VertexId(g.arcs.from[a.0 as usize]))
    };
    assert_eq!(driver(&t), "p1/IO");
    let sa = pin(&fx.db, "s", "A");
    let n1 = net(&fx.db, sa);
    fx.edit(|t| {
        let b = t
            .add_inst(craft_db::ROOT_SCOPE, "b1", top, MasterRef::LibCell(buf))
            .unwrap();
        let out = t.add_net(craft_db::ROOT_SCOPE, "b1_y", top).unwrap();
        let pa = t.add_pin(b, "A").unwrap();
        t.connect(pa, Some(n1)).unwrap();
        let py = t.add_pin(b, "Y").unwrap();
        t.connect(py, Some(out)).unwrap();
        t.connect(sa, Some(out)).unwrap();
    });
    t.sync_db(&fx.db, &Job::new(None)).unwrap();
    let s = t.incr_stats();
    assert_eq!((s.rebuilds, s.topology), (0, 1), "{s:?}");
    let g = t.graph();
    let b = t.vertex("b1/A").unwrap();
    let a = g.fanin.row(b.0 as usize)[0];
    assert_eq!(t.name(crate::VertexId(g.arcs.from[a.0 as usize])), "p1/IO");
}

/// A net with a bidirectional port and two bidirectional pins: the port drives it, though its
/// source ID is the highest. A buffer in front of another sink changes the net, and the patch
/// picks the port, as a fresh build does (`TimingSource::input`).
#[test]
fn a_bidirectional_port_drives_its_net_before_a_lower_pin_in_a_patch() {
    use crate::testdb::{Fixture, leaf};
    let mut fx = Fixture::new();
    let (buf, pad) = (fx.cell("BUF"), fx.cell("PAD"));
    let top = fx.top;
    fx.edit(|t| {
        let (n1, n2) = (
            t.add_net(craft_db::ROOT_SCOPE, "n1", top).unwrap(),
            t.add_net(craft_db::ROOT_SCOPE, "n2", top).unwrap(),
        );
        leaf(t, top, "p1", pad, &[("IO", n1)]);
        leaf(t, top, "p2", pad, &[("IO", n1)]);
        leaf(t, top, "s", buf, &[("A", n1), ("Y", n2)]);
        let io = t
            .add_port(top, "io", None, craft_db::PortDir::Inout)
            .unwrap();
        t.connect_port(io, Some(n1)).unwrap();
        let p = t
            .add_port(top, "out", None, craft_db::PortDir::Output)
            .unwrap();
        t.connect_port(p, Some(n2)).unwrap();
    });
    let mut t = timer(&fx.db, &knobs(0.125, 1.0));
    let driver = |t: &Timer, sink: &str| {
        let g = t.graph();
        let s = t.vertex(sink).unwrap();
        let a = g.fanin.row(s.0 as usize)[0];
        t.name(crate::VertexId(g.arcs.from[a.0 as usize]))
    };
    // The port is after both pins, and still the driver.
    assert_eq!(driver(&t, "s/A"), "io");
    let sa = pin(&fx.db, "s", "A");
    let n1 = net(&fx.db, sa);
    fx.edit(|t| {
        let b = t
            .add_inst(craft_db::ROOT_SCOPE, "b1", top, MasterRef::LibCell(buf))
            .unwrap();
        let out = t.add_net(craft_db::ROOT_SCOPE, "b1_y", top).unwrap();
        let pa = t.add_pin(b, "A").unwrap();
        t.connect(pa, Some(n1)).unwrap();
        let py = t.add_pin(b, "Y").unwrap();
        t.connect(py, Some(out)).unwrap();
        t.connect(sa, Some(out)).unwrap();
    });
    t.sync_db(&fx.db, &Job::new(None)).unwrap();
    let s = t.incr_stats();
    assert_eq!((s.rebuilds, s.topology), (0, 1), "{s:?}");
    assert_eq!(driver(&t, "b1/A"), "io");
    // The same net in a fresh build.
    let fresh = timer(&fx.db, &knobs(0.125, 1.0));
    assert_eq!(driver(&fresh, "b1/A"), "io");
}

/// `set_false_path -rise_through` splits the tags by the edge at the pin. A topology edit and a
/// move leave the timer equal to a fresh one (`timing.check_full` is on), and the exception
/// still frees the rising edge of `f1/D` only: `g2` does not invert, so a rise at `g2/X` is a
/// rise at the endpoint.
#[test]
fn rise_through_equals_a_fresh_timer_after_edits() {
    let (mut db, flop) = chain();
    let late = |t: &mut Timer| {
        let v = t.vertex("f1/D").unwrap();
        t.slack(v, Scenario(0), El::Late).unwrap().unwrap()
    };
    let mut plain = timer(&db, &knobs(0.125, 1.0));
    let before = late(&mut plain);
    assert!(before[0].is_finite() && before[1].is_finite(), "{before:?}");
    let mut x = db.begin();
    let text = "set_units -time ps -capacitance fF\nset_false_path -rise_through [get_pins g2/X]\n";
    x.add_constraints("rt.sdc", "default", common::sdc(text, "rt.sdc"))
        .unwrap();
    let _ = x.commit("exception");
    let mut t = timer(&db, &knobs(0.125, 1.0));
    let with = late(&mut t);
    assert!(with[0].is_infinite() && with[1].is_finite(), "{with:?}");
    insert_buffer(&mut db, "b1", &[("g2", "A")]);
    t.sync_db(&db, &Job::new(None)).unwrap();
    let s = t.incr_stats();
    assert_eq!((s.rebuilds, s.topology), (0, 1), "{s:?}");
    assert_fresh(&mut t, &db);
    let after = late(&mut t);
    assert!(after[0].is_infinite() && after[1].is_finite(), "{after:?}");
    let mut x = db.begin();
    x.place(flop, Point { x: 460, y: 0 }, Orient::N, PlaceStatus::Placed)
        .unwrap();
    let _ = x.commit("move");
    t.sync_db(&db, &Job::new(None)).unwrap();
    assert_fresh(&mut t, &db);
    let moved = late(&mut t);
    assert!(moved[0].is_infinite() && moved[1].is_finite(), "{moved:?}");
}

/// The overlay of the placed `db`: every live instance at one place.
fn overlay_of(db: &Db) -> craft_db::PlacementOverlay {
    let snap = db.snapshot();
    let d = &snap.design;
    let die = craft_core::geom::Rect {
        lo: Point { x: 0, y: 0 },
        hi: Point { x: 1, y: 1 },
    };
    let mut ov = craft_db::PlacementOverlay::new(
        die,
        die,
        Vec::new(),
        Vec::new(),
        d.insts.len() as usize,
        d.generation,
    );
    for i in (0..d.insts.len()).map(InstId::new) {
        if d.insts.is_alive(i) {
            ov.place(i, Point { x: 10, y: 10 }, Orient::N);
        }
    }
    ov
}

/// A buffer is inserted, the overlay places it, the insertion is undone: the overlay has a
/// slot beyond the design, and a timer on it is still made (no `TIM0411`) and reads what a
/// timer of the design reads.
#[test]
fn an_undo_of_a_buffer_insert_leaves_slots_beyond_the_design_and_the_overlay_timer_passes() {
    let (mut db, _) = chain();
    let slots = db.snapshot().design.insts.len();
    let mut ov = overlay_of(&db);
    insert_buffer(&mut db, "b1", &[("g3", "A")]);
    let b = inst(&db, "b1");
    ov.place(b, Point { x: 920, y: 0 }, Orient::N);
    db.undo().unwrap();
    let snap = db.snapshot();
    assert_eq!(snap.design.insts.len(), slots, "the undo removed the rows");
    assert!(ov.slots() > slots as usize, "the overlay keeps the slot");
    let k = knobs(0.125, 1.0);
    let (mut t, _) = Timer::new_placed(
        &snap,
        &ov,
        &mut crate::para::Estimator::new(),
        &k,
        &WireKnobs::default(),
        None,
        &Job::new(None),
    )
    .unwrap();
    t.update(&Job::new(None)).unwrap();
    assert_fresh(&mut t, &db);
}

/// The net arcs of one driver that a net edit drops go in one pass over the fan-out row of the
/// driver: the graph is the one the arcs dropped one by one leave.
#[test]
fn dropping_the_arcs_of_a_net_at_once_equals_dropping_them_one_by_one() {
    use crate::graph::ArcKind;
    let (db, _) = chain();
    let t = timer(&db, &knobs(0.125, 1.0));
    let g = t.graph();
    // `g1/Y` drives `g2/A` and `g3/A`.
    let d = t.vertex("g1/Y").unwrap().0;
    let arcs: Vec<crate::types::ArcId> = g
        .fanout
        .row(d as usize)
        .iter()
        .copied()
        .filter(|a| matches!(g.arcs.kind[a.0 as usize], ArcKind::Net(_)))
        .collect();
    assert_eq!(arcs.len(), 2, "two net arcs leave g1/Y");
    let (mut one, mut all) = (g.clone(), g.clone());
    for &a in &arcs {
        one.drop_arc(a);
    }
    all.drop_net_arcs(&arcs);
    assert_eq!(one, all);
    assert_eq!(all.fanout.row(d as usize), &[] as &[crate::types::ArcId]);
    // One of the two: the other stays.
    let (mut one, mut all) = (g.clone(), g.clone());
    one.drop_arc(arcs[1]);
    all.drop_net_arcs(&arcs[1..]);
    assert_eq!(one, all);
    assert_eq!(all.fanout.row(d as usize), &arcs[..1]);
}

/// A patch adds room for what it adds, exactly: the arrays of the graph are not doubled by
/// the push of the first new pin and arc.
#[test]
fn a_topology_patch_grows_the_arrays_by_what_it_adds() {
    let (mut db, _) = chain();
    let mut t = timer(&db, &knobs(0.0, 1.0));
    let before = t.graph().vertices();
    insert_buffer(&mut db, "b1", &[("g3", "A")]);
    t.sync_db(&db, &Job::new(None)).unwrap();
    let s = t.incr_stats();
    assert_eq!((s.rebuilds, s.topology, s.renumbers), (0, 1, 0), "{s:?}");
    let g = t.graph();
    let (nv, na) = (g.vertices(), g.arcs.len());
    assert!(nv > before);
    for (what, cap, len) in [
        ("vertex_src", g.vertex_src.capacity(), nv),
        ("vlevel", g.vlevel.capacity(), nv),
        ("arcs.from", g.arcs.from.capacity(), na),
        ("arcs.to", g.arcs.to.capacity(), na),
        ("models", g.models.capacity(), g.models.len()),
    ] {
        assert!(
            cap < len + len / 2,
            "{what}: capacity {cap} for {len} items"
        );
    }
}

#[test]
fn forward_partial_until_defers_overflow_renumber_until_end_partial() {
    let (mut db, _) = chain();
    let mut t = timer(&db, &knobs(0.0, 0.01));
    assert!(!t.has_latches());
    let g3_a = t.vertex("g3/A").unwrap();
    let end_lvl = t.graph().vlevel[g3_a.0 as usize] + 1;
    t.forward_partial_until(end_lvl, &Job::new(None)).unwrap();
    assert!(t.is_partial());

    insert_buffer(&mut db, "b1", &[("g3", "A")]);
    t.sync_db(&db, &Job::new(None)).unwrap();
    assert_eq!(
        t.incr_stats().renumbers,
        0,
        "renumber deferred while partial"
    );
    assert!(t.graph().overflow_len() > 0);
    t.forward_partial_until(end_lvl, &Job::new(None)).unwrap();
    assert!(t.is_partial());

    t.end_partial(&Job::new(None)).unwrap();
    assert!(!t.is_partial());
    assert_eq!(t.incr_stats().renumbers, 1);
    assert_eq!(t.graph().overflow_len(), 0);
    assert_fresh(&mut t, &db);

    // Calling `forward_partial_until(u32::MAX, ...)` from partial mode also exits partial mode
    // and runs any deferred overflow renumber.
    let g3_a2 = t.vertex("g3/A").unwrap();
    let end_lvl2 = t.graph().vlevel[g3_a2.0 as usize] + 1;
    t.forward_partial_until(end_lvl2, &Job::new(None)).unwrap();
    assert!(t.is_partial());
    insert_buffer(&mut db, "b2", &[("g3", "A")]);
    t.sync_db(&db, &Job::new(None)).unwrap();
    assert_eq!(t.incr_stats().renumbers, 1);
    t.forward_partial_until(u32::MAX, &Job::new(None)).unwrap();
    assert!(!t.is_partial());
    assert_eq!(t.incr_stats().renumbers, 2);
    assert_eq!(t.graph().overflow_len(), 0);
    assert_fresh(&mut t, &db);
}

/// `chain` with the cell `b1`, which a test adds later, recorded as the boundary buffer of the pin
/// `u/y` of a dissolved scope, and a constraint that makes the resolution look up pins.
fn chain_with_boundary_buffer() -> Db {
    let (mut db, _) = chain();
    let rec = craft_db::HierRecord::default()
        .with_rooted(true)
        .with_buffers(&[craft_db::hierarchy::NewBuffer {
            scope: 1,
            port: "y",
            bit: None,
            output: true,
            cell: "b1",
        }]);
    let mut x = db.begin();
    let top = x.design().top.unwrap();
    x.add_scope(
        craft_core::id::ScopeId::ROOT,
        top,
        "u",
        &craft_db::ScopeInfo {
            module: "sub",
            def: "sub",
            state: craft_core::scope::ScopeState::Dissolved,
            before_cells: 0,
            seq: 0,
        },
    )
    .unwrap();
    x.set_extension(std::sync::Arc::new(rec)).unwrap();
    x.add_constraints(
        "t.sdc",
        "default",
        common::sdc("set_false_path -through [get_pins g1/Y]\n", "t.sdc"),
    )
    .unwrap();
    let _ = x.commit("record");
    db
}

/// The second name of a boundary buffer (`u/y`, the pin of the dissolved scope) follows the
/// patches of the source: the buffer of the record comes in with an insertion, goes with its
/// removal and comes back with the undo, and the exact names of the pins are those of a fresh
/// source each time (`timing.check_full` compares them).
#[test]
fn a_boundary_buffer_keeps_its_pin_name_through_patches() {
    let mut db = chain_with_boundary_buffer();
    let mut t = timer(&db, &knobs(0.125, 1.0));
    assert_fresh(&mut t, &db);
    insert_buffer(&mut db, "b1", &[("f1", "D")]);
    t.sync_db(&db, &Job::new(None)).unwrap();
    let s = t.incr_stats();
    assert_eq!((s.rebuilds, s.topology), (0, 1), "{s:?}");
    assert_fresh(&mut t, &db);
    remove_buf(&mut db, "b1");
    t.sync_db(&db, &Job::new(None)).unwrap();
    db.undo().unwrap();
    t.sync_db(&db, &Job::new(None)).unwrap();
    let s = t.incr_stats();
    assert_eq!((s.rebuilds, s.topology), (0, 3), "{s:?}");
    assert_fresh(&mut t, &db);
}

/// `chain` with its first inverter inside a module: `u` of `sub` holds `c`, between the input
/// `in0` and the net `n1`. The database is flattened, so the pin `u/o` is a row of the record
/// with the sinks `g2/A` and `g3/A`, and a constraint reads it.
fn chain_flattened() -> Db {
    let libs = common::sky130().clone();
    let cell = |n: &str| MasterRef::LibCell(libs.cell(n).unwrap());
    let (inv, buf, dff) = (
        cell("sky130_fd_sc_hd__inv_1"),
        cell("sky130_fd_sc_hd__buf_1"),
        cell("sky130_fd_sc_hd__dfxtp_1"),
    );
    let mut db = Db::new();
    let mut t = db.begin();
    t.set_libs(libs).unwrap();
    let sub = t.add_module("sub");
    let (si, so) = (
        t.add_net(craft_db::ROOT_SCOPE, "si", sub).unwrap(),
        t.add_net(craft_db::ROOT_SCOPE, "so", sub).unwrap(),
    );
    for (name, dir, n) in [
        ("i", craft_db::PortDir::Input, si),
        ("o", craft_db::PortDir::Output, so),
    ] {
        let p = t.add_port(sub, name, None, dir).unwrap();
        t.connect_port(p, Some(n)).unwrap();
    }
    let c = t.add_inst(craft_db::ROOT_SCOPE, "c", sub, inv).unwrap();
    for (p, n) in [("A", si), ("Y", so)] {
        let pin = t.add_pin(c, p).unwrap();
        t.connect(pin, Some(n)).unwrap();
    }
    t.place(c, Point { x: 0, y: 0 }, Orient::N, PlaceStatus::Placed)
        .unwrap();
    let top = t.add_module("top");
    t.set_top(Some(top)).unwrap();
    let nets: Vec<_> = ["n_clk", "n_in0", "n1", "n3", "n4", "n5"]
        .iter()
        .map(|n| t.add_net(craft_db::ROOT_SCOPE, n, top).unwrap())
        .collect();
    for (name, dir, n) in [
        ("clk", craft_db::PortDir::Input, 0),
        ("in0", craft_db::PortDir::Input, 1),
        ("out0", craft_db::PortDir::Output, 4),
        ("out1", craft_db::PortDir::Output, 5),
    ] {
        let p = t.add_port(top, name, None, dir).unwrap();
        t.connect_port(p, Some(nets[n])).unwrap();
    }
    let u = t
        .add_inst(craft_db::ROOT_SCOPE, "u", top, MasterRef::Module(sub))
        .unwrap();
    for (p, n) in [("i", 1), ("o", 2)] {
        let pin = t.add_pin(u, p).unwrap();
        t.connect(pin, Some(nets[n])).unwrap();
    }
    for (name, master, pins) in [
        ("g2", buf, &[("A", 2), ("X", 3)][..]),
        ("g3", inv, &[("A", 2), ("Y", 4)][..]),
        ("f1", dff, &[("CLK", 0), ("D", 3), ("Q", 5)][..]),
    ] {
        let i = t.add_inst(craft_db::ROOT_SCOPE, name, top, master).unwrap();
        for &(p, n) in pins {
            let pin = t.add_pin(i, p).unwrap();
            t.connect(pin, Some(nets[n])).unwrap();
        }
        t.place(i, Point { x: 0, y: 0 }, Orient::N, PlaceStatus::Placed)
            .unwrap();
    }
    let sdc = "set_units -time ps -capacitance fF\n\
               create_clock -name clk -period 2000 -waveform {0 1000} [get_ports clk]\n\
               set_input_delay 100 -clock clk [get_ports in0]\n\
               set_input_transition 30 [get_ports in0]\n\
               set_output_delay 150 -clock clk [get_ports out*]\n\
               set_load 10 [get_ports out*]\n\
               set_false_path -through [get_pins u/o]\n";
    t.add_constraints("t.sdc", "default", common::sdc(sdc, "t.sdc"))
        .unwrap();
    let _ = t.commit("hierarchical chain");
    let mut t = db.begin();
    craft_db::flatten(&mut t).unwrap();
    let _ = t.commit("flatten");
    db
}

/// A sink that a pass moves behind a buffer: the far side of the recorded pin `u/o` is then the
/// input of the buffer, which a fresh timer reads too. The net the buffer drives is a net the
/// resolution read, so the incremental sync resolves again and patches the resolution, and the
/// removal of the buffer (an undo) takes the sink back.
#[test]
fn a_sink_that_moves_behind_a_buffer_is_followed_by_the_incremental_sync() {
    let mut db = chain_flattened();
    let mut t = timer(&db, &knobs(0.125, 1.0));
    assert_fresh(&mut t, &db);
    insert_buffer(&mut db, "b1", &[("g3", "A")]);
    t.sync_db(&db, &Job::new(None)).unwrap();
    let s = t.incr_stats();
    assert_eq!(
        (s.rebuilds, s.rebuilds_resolution, s.resolution_patched),
        (0, 0, 1),
        "{s:?}"
    );
    assert_fresh(&mut t, &db);
    db.undo().unwrap();
    t.sync_db(&db, &Job::new(None)).unwrap();
    assert_fresh(&mut t, &db);
    // The sink gone: the pin is stale, an error of the resolution that the sync reports.
    let g3 = inst(&db, "g3");
    let mut x = db.begin();
    x.delete_inst(g3).unwrap();
    let _ = x.commit("remove a sink");
    let err = t.sync_db(&db, &Job::new(None)).err();
    assert!(
        err.is_some_and(|e| format!("{e:?}").contains("TIM0245")),
        "a stale pin is TIM0245"
    );
}

/// A cell added on the net a listed sink moved to touches only that net, not the net of the
/// pin: the buffer now serves a sink that was not behind the pin, so the pin is stale. The
/// sync must build the resolution again for it, which it does for the nets the far side read
/// (the log of the resolution holds them).
#[test]
fn a_cell_added_behind_a_buffer_of_a_recorded_pin_makes_it_stale_in_the_sync() {
    let mut db = chain_flattened();
    let mut t = timer(&db, &knobs(0.125, 1.0));
    insert_buffer(&mut db, "b1", &[("g3", "A")]);
    t.sync_db(&db, &Job::new(None)).unwrap();
    assert_fresh(&mut t, &db);
    let inv = common::sky130().cell("sky130_fd_sc_hd__inv_1").unwrap();
    let w = {
        let snap = db.snapshot();
        let d = &snap.design;
        (0..d.nets.len())
            .map(NetId::new)
            .find(|&n| d.net_name(n) == "b1_x")
            .unwrap()
    };
    let mut x = db.begin();
    let top = x.design().top.unwrap();
    let gz = x
        .add_inst(craft_db::ROOT_SCOPE, "gz", top, MasterRef::LibCell(inv))
        .unwrap();
    let a = x.add_pin(gz, "A").unwrap();
    x.connect(a, Some(w)).unwrap();
    x.place(gz, Point { x: 0, y: 0 }, Orient::N, PlaceStatus::Placed)
        .unwrap();
    let _ = x.commit("a cell behind the buffer");
    let err = t.sync_db(&db, &Job::new(None)).err();
    assert!(
        err.is_some_and(|e| format!("{e:?}").contains("TIM0245")),
        "the pin is stale"
    );
}

/// A supply pin of a new cell that an edit connects to a signal net is neither a driver nor
/// a load of the net (`PinRole::Unknown`): the patch leaves the net as it is, and
/// `timing.check_full` compares the timer with a fresh build at the sync. The pin is then
/// taken off the net again.
#[test]
fn a_supply_pin_on_a_signal_net_is_patched_as_no_load() {
    let (mut db, _) = chain();
    let mut t = timer(&db, &knobs(0.125, 1.0));
    let n = net(&db, pin(&db, "g3", "A"));
    let buf = common::sky130().cell("sky130_fd_sc_hd__buf_1").unwrap();
    let mut x = db.begin();
    let top = x.design().top.unwrap();
    let b = x
        .add_inst(craft_db::ROOT_SCOPE, "b1", top, MasterRef::LibCell(buf))
        .unwrap();
    let out = x.add_net(craft_db::ROOT_SCOPE, "b1_x", top).unwrap();
    let a = x.add_pin(b, "A").unwrap();
    x.connect(a, Some(n)).unwrap();
    let y = x.add_pin(b, "X").unwrap();
    x.connect(y, Some(out)).unwrap();
    let supply = x.add_pin(b, "VPWR").unwrap();
    x.connect(supply, Some(n)).unwrap();
    x.place(b, Point { x: 920, y: 0 }, Orient::N, PlaceStatus::Placed)
        .unwrap();
    let _ = x.commit("buffer with a supply pin on a signal net");
    t.sync_db(&db, &Job::new(None)).unwrap();
    let s = t.incr_stats();
    assert_eq!((s.rebuilds, s.topology), (0, 1), "{s:?}");
    assert_fresh(&mut t, &db);
}

/// An update costs its edit: it makes no notes, which walk every endpoint and sort every vertex
/// of an edited graph. The next reader makes them, once, and they are those of a fresh timer.
#[test]
fn an_update_makes_no_notes_and_the_reader_gets_those_of_a_fresh_timer() {
    let (mut db, _) = chain();
    let k = TimingKnobs {
        check_full: false,
        ..knobs(0.5, 0.5)
    };
    let mut t = timer(&db, &k);
    assert!(t.sv[0].notes_stale && t.sv[0].notes.is_empty());
    let before = t.notes().unwrap().to_vec();
    assert!(!t.sv[0].notes_stale);
    // A mark in the stored notes shows whether an update makes them again.
    t.sv[0].notes.clear();
    insert_buffer(&mut db, "b1", &[("g3", "A")]);
    t.sync_db(&db, &Job::new(None)).unwrap();
    t.update(&Job::new(None)).unwrap();
    assert!(t.sv[0].notes_stale && t.sv[0].notes.is_empty());
    assert!(!t.values_pending());
    let after = t.notes().unwrap().to_vec();
    let fresh = timer(&db, &k).notes().unwrap().to_vec();
    assert_eq!(format!("{after:?}"), format!("{fresh:?}"));
    assert!(
        !before.is_empty() || !fresh.is_empty(),
        "no note to compare"
    );
}
