//! The local rules of a topology edit (needs `SC_SKY130_HD`): the clock network, the flags of
//! constant reach, the order of the tags, the caches of the netlist source and the ports of a
//! sync. Every sync runs with `timing.check_full` unless the test says otherwise, which also
//! compares the flags the edit keeps with those of a fresh build (`TIM0603`).

#![allow(
    clippy::many_single_char_names,
    clippy::similar_names,
    reason = "t is a timer, x a transaction, p a port, n a net"
)]

use craft_core::geom::{Orient, Point};
use craft_core::id::NetId;
use craft_db::{Db, MasterRef, PlaceStatus, PortDir};
use craft_kernel::Job;
use proptest::prelude::*;

use super::IncrStats;
use super::edit::tests::{assert_fresh, insert_buffer, knobs, net, pin, remove_buf, timer};
use super::tests::{chain, common};
use crate::{El, Scenario, Timer};

/// `chain` with an AND gate `g5` (`A` on the clock net, `B` on the net of `g3/A`, `X` on `n6`
/// that nothing reads) and a flop `f2` whose clock pin is on `ck2`, a net with no driver.
fn with_gate_and_flop() -> (Db, NetId, NetId) {
    let (mut db, _) = chain();
    let libs = common::sky130();
    let and2 = MasterRef::LibCell(libs.cell("sky130_fd_sc_hd__and2_1").unwrap());
    let dff = MasterRef::LibCell(libs.cell("sky130_fd_sc_hd__dfxtp_1").unwrap());
    let nclk = net(&db, pin(&db, "f1", "CLK"));
    let nb = net(&db, pin(&db, "g3", "A"));
    let nd = net(&db, pin(&db, "f1", "D"));
    let mut x = db.begin();
    let top = x.design().top.unwrap();
    let ck2 = x.add_net(craft_db::ROOT_SCOPE, "ck2", top).unwrap();
    let n6 = x.add_net(craft_db::ROOT_SCOPE, "n6", top).unwrap();
    let q2 = x.add_net(craft_db::ROOT_SCOPE, "q2", top).unwrap();
    for (name, master, pins) in [
        ("g5", and2, [("A", nclk), ("B", nb), ("X", n6)].as_slice()),
        ("f2", dff, [("CLK", ck2), ("D", nd), ("Q", q2)].as_slice()),
    ] {
        let i = x.add_inst(craft_db::ROOT_SCOPE, name, top, master).unwrap();
        for &(p, n) in pins {
            let pin = x.add_pin(i, p).unwrap();
            x.connect(pin, Some(n)).unwrap();
        }
        x.place(i, Point { x: 0, y: 0 }, Orient::N, PlaceStatus::Placed)
            .unwrap();
    }
    let _ = x.commit("gate and flop");
    (db, ck2, n6)
}

/// Moves pin `p` of instance `i` onto net `n`. One commit.
fn move_pin(db: &mut Db, i: &str, p: &str, n: NetId) {
    let pin = pin(db, i, p);
    let mut x = db.begin();
    x.connect(pin, Some(n)).unwrap();
    let _ = x.commit("reconnect");
}

fn synced(db: &mut Db, t: &mut Timer) -> IncrStats {
    t.sync_db(db, &Job::new(None)).unwrap();
    t.incr_stats()
}

/// A gate output moved onto an undriven net that leads to a flop clock pin: the gate output
/// joins the clock network, so the timer builds it again.
#[test]
fn a_gate_output_moved_onto_a_net_that_leads_to_a_clock_pin_rebuilds() {
    let (mut db, ck2, _) = with_gate_and_flop();
    let mut t = timer(&db, &knobs(0.125, 1.0));
    move_pin(&mut db, "g5", "X", ck2);
    let s = synced(&mut db, &mut t);
    assert_eq!((s.rebuilds, s.rebuilds_clock_network), (1, 1), "{s:?}");
    assert!(t.clock_net().is_member(t.vertex("f2/CLK").unwrap()));
    assert_fresh(&mut t, &db);
}

/// A flop clock pin moved onto the net of a gate output that is no member: no pin of the net
/// is a member, but the clock pin is one that reaches a clock pin (itself), so the timer
/// builds again. Only this flag shows it, since the other nets of the edit have no member
/// either.
#[test]
fn a_clock_pin_moved_onto_a_non_member_net_rebuilds() {
    let (mut db, _, n6) = with_gate_and_flop();
    let mut t = timer(&db, &knobs(0.125, 1.0));
    move_pin(&mut db, "f2", "CLK", n6);
    let s = synced(&mut db, &mut t);
    assert_eq!((s.rebuilds, s.rebuilds_clock_network), (1, 1), "{s:?}");
    assert!(t.clock_net().is_member(t.vertex("f2/CLK").unwrap()));
    assert_fresh(&mut t, &db);
}

/// The clock pin of a flop that is a member moved off its net: the member rule.
#[test]
fn a_member_clock_pin_moved_to_a_data_net_rebuilds() {
    let (mut db, _) = chain();
    let n1 = net(&db, pin(&db, "g2", "A"));
    let mut t = timer(&db, &knobs(0.125, 1.0));
    move_pin(&mut db, "f1", "CLK", n1);
    let s = synced(&mut db, &mut t);
    assert_eq!((s.rebuilds, s.rebuilds_clock_network), (1, 1), "{s:?}");
    assert_fresh(&mut t, &db);
}

/// A data edit keeps the clock network without a trace, and counts the pins it looked at.
#[test]
fn a_data_edit_keeps_the_clock_network() {
    let (mut db, _) = chain();
    let mut t = timer(&db, &knobs(0.125, 1.0));
    insert_buffer(&mut db, "b1", &[("g3", "A")]);
    let s = synced(&mut db, &mut t);
    assert_eq!((s.rebuilds, s.topology, s.clock_kept), (0, 1, 1), "{s:?}");
    // Six pins: `g3/A`, which moved, then the pins of the two nets whose pins changed: `n1`
    // (`g1/Y`, `g2/A`, `b1/A`) and the new net (`b1/X`, `g3/A`). The net of the other pin of
    // the reconnected `g3` did not change and is not looked at.
    assert_eq!(s.clock_pins_checked, 6, "{s:?}");
    assert_fresh(&mut t, &db);
}

/// A pin of a net that is a member of the clock network but leads to no clock pin (a clock
/// used as data): the member rule alone rebuilds, the flag that a pin reaches a clock pin is
/// not set on it.
#[test]
fn an_edit_on_a_member_net_that_leads_to_no_clock_pin_rebuilds() {
    let (mut db, _) = chain();
    let mut x = db.begin();
    let sdc = "set_units -time ps -capacitance fF\n\
               create_clock -name c2 -period 1000 [get_pins g1/Y]\n";
    x.add_constraints("x.sdc", "default", common::sdc(sdc, "x.sdc"))
        .unwrap();
    let _ = x.commit("clock on data");
    let mut t = timer(&db, &knobs(0.125, 1.0));
    insert_buffer(&mut db, "b1", &[("g3", "A")]);
    let s = synced(&mut db, &mut t);
    assert_eq!((s.rebuilds, s.rebuilds_clock_network), (1, 1), "{s:?}");
    assert_fresh(&mut t, &db);
}

/// The driver of an output port deleted: the port loses its net arc and stops being an
/// endpoint, so the timer builds again.
#[test]
fn deleting_the_driver_of_an_output_port_rebuilds() {
    let (mut db, _) = chain();
    let g3 = super::edit::tests::inst(&db, "g3");
    let mut t = timer(&db, &knobs(0.125, 1.0));
    let mut x = db.begin();
    x.delete_inst(g3).unwrap();
    let _ = x.commit("delete driver");
    let s = synced(&mut db, &mut t);
    assert_eq!((s.rebuilds, s.rebuilds_topology), (1, 1), "{s:?}");
    let mut f = timer(&db, &crate::timer::tests::knobs());
    assert_eq!(out_slack(&mut t), out_slack(&mut f));
    assert_eq!(t.endpoints().len(), f.endpoints().len());
}

/// A tie cell drives a gate: the cone below it is constant. A reconnect of a data pin onto the
/// net of that cone builds the timer again.
#[test]
fn a_reconnect_into_a_constant_cone_rebuilds() {
    let (mut db, _) = chain();
    let libs = common::sky130();
    let conb = MasterRef::LibCell(libs.cell("sky130_fd_sc_hd__conb_1").unwrap());
    let inv = MasterRef::LibCell(libs.cell("sky130_fd_sc_hd__inv_1").unwrap());
    let mut x = db.begin();
    let top = x.design().top.unwrap();
    let hi = x.add_net(craft_db::ROOT_SCOPE, "n_hi", top).unwrap();
    let cone = x.add_net(craft_db::ROOT_SCOPE, "n_cone", top).unwrap();
    for (name, master, pins) in [
        ("t1", conb, [("HI", hi)].as_slice()),
        ("g6", inv, [("A", hi), ("Y", cone)].as_slice()),
    ] {
        let i = x.add_inst(craft_db::ROOT_SCOPE, name, top, master).unwrap();
        for &(p, n) in pins {
            let pin = x.add_pin(i, p).unwrap();
            x.connect(pin, Some(n)).unwrap();
        }
        x.place(i, Point { x: 0, y: 0 }, Orient::N, PlaceStatus::Placed)
            .unwrap();
    }
    let _ = x.commit("constant cone");
    let mut t = timer(&db, &knobs(0.125, 1.0));
    move_pin(&mut db, "f1", "D", cone);
    let s = synced(&mut db, &mut t);
    assert_eq!((s.rebuilds, s.rebuilds_constants), (1, 1), "{s:?}");
    assert_fresh(&mut t, &db);
}

/// The rule of `tied_at` for one vertex equals the full function on every vertex of a design
/// with a constant cone.
#[test]
fn the_tied_rule_of_one_vertex_equals_the_full_function() {
    let (mut db, _) = chain();
    let libs = common::sky130();
    let conb = MasterRef::LibCell(libs.cell("sky130_fd_sc_hd__conb_1").unwrap());
    let inv = MasterRef::LibCell(libs.cell("sky130_fd_sc_hd__inv_1").unwrap());
    let mut x = db.begin();
    let top = x.design().top.unwrap();
    let hi = x.add_net(craft_db::ROOT_SCOPE, "n_hi", top).unwrap();
    let cone = x.add_net(craft_db::ROOT_SCOPE, "n_cone", top).unwrap();
    for (name, master, pins) in [
        ("t1", conb, [("HI", hi)].as_slice()),
        ("g6", inv, [("A", hi), ("Y", cone)].as_slice()),
    ] {
        let i = x.add_inst(craft_db::ROOT_SCOPE, name, top, master).unwrap();
        for &(p, n) in pins {
            let pin = x.add_pin(i, p).unwrap();
            x.connect(pin, Some(n)).unwrap();
        }
    }
    let _ = x.commit("constant cone");
    let t = timer(&db, &knobs(0.125, 1.0));
    let full = crate::constants::tied_vertices(t.graph(), t.clock_net());
    assert!(full.iter().any(|&b| b), "the design has a tied vertex");
    let g = t.graph();
    let mut bits = crate::cons::clocks::BitSet::new(g.vertices());
    for l in 0..g.levels() {
        for v in g.level_verts(l) {
            let base = t
                .src
                .as_netlist()
                .and_then(|nl| nl.net_of(g.vertex_src[v as usize]))
                .is_some_and(|n| g.nets.tie[n as usize] && g.nets.driver[n as usize] != v);
            if crate::constants::tied_at(g, t.clock_net(), &bits, v, base) {
                bits.insert(crate::types::VertexId(v));
            }
        }
    }
    for (v, &want) in full.iter().enumerate() {
        let id = crate::types::VertexId(u32::try_from(v).unwrap());
        assert_eq!(bits.contains(id), want, "vertex {v}");
        assert_eq!(t.tied.contains(id), want, "stored flag of vertex {v}");
    }
}

/// Lanes of a flop and two inverters in a ring, `n` of them, on one clock: `3 n` cells.
fn lanes(n: usize) -> Db {
    let libs = common::sky130().clone();
    let cell = |c: &str| MasterRef::LibCell(libs.cell(c).unwrap());
    let (inv, dff) = (
        cell("sky130_fd_sc_hd__inv_1"),
        cell("sky130_fd_sc_hd__dfxtp_1"),
    );
    let mut db = Db::new();
    let mut x = db.begin();
    x.set_libs(libs).unwrap();
    let top = x.add_module("top");
    x.set_top(Some(top)).unwrap();
    let nclk = x.add_net(craft_db::ROOT_SCOPE, "n_clk", top).unwrap();
    let p = x.add_port(top, "clk", None, PortDir::Input).unwrap();
    x.connect_port(p, Some(nclk)).unwrap();
    for i in 0..n {
        let nets: Vec<NetId> = ["q", "m", "d"]
            .iter()
            .map(|s| {
                x.add_net(craft_db::ROOT_SCOPE, &format!("{s}_{i}"), top)
                    .unwrap()
            })
            .collect();
        for (name, master, pins) in [
            (
                "f",
                dff,
                [("CLK", nclk), ("D", nets[2]), ("Q", nets[0])].as_slice(),
            ),
            ("a", inv, [("A", nets[0]), ("Y", nets[1])].as_slice()),
            ("b", inv, [("A", nets[1]), ("Y", nets[2])].as_slice()),
        ] {
            let inst = x
                .add_inst(craft_db::ROOT_SCOPE, &format!("{name}_{i}"), top, master)
                .unwrap();
            for &(port, net) in pins {
                let pin = x.add_pin(inst, port).unwrap();
                x.connect(pin, Some(net)).unwrap();
            }
            x.place(inst, Point { x: 0, y: 0 }, Orient::N, PlaceStatus::Placed)
                .unwrap();
        }
    }
    x.add_constraints(
        "t.sdc",
        "default",
        common::sdc(
            "set_units -time ps -capacitance fF\n\
             create_clock -name clk -period 2000 -waveform {0 1000} [get_ports clk]\n",
            "t.sdc",
        ),
    )
    .unwrap();
    let _ = x.commit("lanes");
    db
}

/// The work of an edit does not grow with the design: a buffer in front of one inverter looks
/// at the same pins and recomputes the same flags on 2000 cells and on 20000.
#[test]
fn the_work_of_an_edit_is_the_same_on_a_2k_and_a_20k_design() {
    let run = |lanes_n: usize| {
        let mut db = lanes(lanes_n);
        let mut t = timer(&db, &crate::timer::tests::knobs());
        insert_buffer(&mut db, "bx", &[("b_0", "A")]);
        let s = synced(&mut db, &mut t);
        assert_eq!((s.rebuilds, s.topology, s.clock_kept), (0, 1, 1), "{s:?}");
        remove_buf(&mut db, "bx");
        let s = synced(&mut db, &mut t);
        assert_eq!((s.rebuilds, s.topology, s.clock_kept), (0, 2, 2), "{s:?}");
        t.update(&Job::new(None)).unwrap();
        assert!(t.tag_counts_match_scan());
        (s.clock_pins_checked, s.flags_recomputed, s.resolution_names)
    };
    let small = run(700);
    let large = run(7000);
    assert_eq!(small, large);
    assert!(
        small.0 > 0 && small.0 < 20 && small.1 > 0 && small.1 < 20,
        "{small:?}"
    );
}

/// The counts of holding vertices per level give the first level of each tag, as a scan.
#[test]
fn tag_counts_follow_the_slots_through_a_sequence_of_edits() {
    let (mut db, _) = chain();
    let mut x = db.begin();
    let sdc = "set_units -time ps -capacitance fF\n\
               set_false_path -through [get_pins g2/X]\n\
               set_false_path -through [get_pins g3/A]\n";
    x.add_constraints("x.sdc", "default", common::sdc(sdc, "x.sdc"))
        .unwrap();
    let _ = x.commit("exceptions");
    let mut t = timer(&db, &knobs(0.125, 1.0));
    assert!(t.tag_counts_match_scan());
    let mut live = Vec::new();
    for step in 0..6 {
        if step % 3 == 2 {
            let name: String = live.pop().unwrap();
            remove_buf(&mut db, &name);
        } else {
            let name = format!("b{step}");
            insert_buffer(&mut db, &name, &[("g3", "A")]);
            live.push(name);
        }
        t.sync_db(&db, &Job::new(None)).unwrap();
        t.update(&Job::new(None)).unwrap();
        assert!(t.tag_counts_match_scan(), "step {step}");
        assert!(t.sv[0].tag_levels.entries() > 0);
    }
}

proptest! {
    #![proptest_config(ProptestConfig { cases: 12, ..ProptestConfig::default() })]

    /// Random buffer insertions and removals: after each sync and update the counts equal a
    /// scan, and the tags follow the order of a full update (`check_full`).
    #[test]
    fn tag_counts_equal_a_scan(ops in prop::collection::vec((any::<bool>(), any::<u8>()), 1..14)) {
        let (mut db, _) = chain();
        let mut x = db.begin();
        let sdc = "set_units -time ps -capacitance fF\n\
                   set_false_path -through [get_pins g2/X]\n\
                   set_false_path -through [get_pins g3/A]\n";
        x.add_constraints("x.sdc", "default", common::sdc(sdc, "x.sdc")).unwrap();
        let _ = x.commit("exceptions");
        let mut t = timer(&db, &knobs(0.125, 1.0));
        let mut live: Vec<String> = Vec::new();
        let mut sinks: Vec<(String, &str)> = vec![
            ("g2".to_owned(), "A"),
            ("g3".to_owned(), "A"),
            ("f1".to_owned(), "D"),
        ];
        for (k, (insert, pick)) in ops.into_iter().enumerate() {
            if !insert && !live.is_empty() {
                let name = live.remove(usize::from(pick) % live.len());
                remove_buf(&mut db, &name);
                sinks.retain(|(i, _)| *i != name);
            } else {
                let name = format!("p{k}");
                let (i, p) = sinks[usize::from(pick) % sinks.len()].clone();
                insert_buffer(&mut db, &name, &[(i.as_str(), p)]);
                sinks.push((name.clone(), "A"));
                live.push(name);
            }
            t.sync_db(&db, &Job::new(None)).unwrap();
            t.update(&Job::new(None)).unwrap();
            prop_assert!(t.tag_counts_match_scan(), "after op {}", k);
        }
    }
}

/// The hierarchy of `sub` with the inverter `g` from the port `p` to the port `q`; with
/// `loose` also a port `r` on no net. Returns the database, the net `n` of `p` and a spare
/// net `n2`.
fn submodule(loose: bool) -> (Db, craft_core::id::PortId, NetId, NetId) {
    let libs = common::sky130().clone();
    let inv = MasterRef::LibCell(libs.cell("sky130_fd_sc_hd__inv_1").unwrap());
    let mut db = Db::new();
    let mut x = db.begin();
    x.set_libs(libs).unwrap();
    let top = x.add_module("top");
    x.set_top(Some(top)).unwrap();
    let sub = x.add_module("sub");
    let n = x.add_net(craft_db::ROOT_SCOPE, "n", sub).unwrap();
    let m = x.add_net(craft_db::ROOT_SCOPE, "m", sub).unwrap();
    let n2 = x.add_net(craft_db::ROOT_SCOPE, "n2", sub).unwrap();
    let p = x.add_port(sub, "p", None, PortDir::Input).unwrap();
    let q = x.add_port(sub, "q", None, PortDir::Output).unwrap();
    x.connect_port(p, Some(n)).unwrap();
    x.connect_port(q, Some(m)).unwrap();
    if loose {
        x.add_port(sub, "r", None, PortDir::Input).unwrap();
    }
    let g = x.add_inst(craft_db::ROOT_SCOPE, "g", sub, inv).unwrap();
    for (port, net) in [("A", n), ("Y", m)] {
        let pin = x.add_pin(g, port).unwrap();
        x.connect(pin, Some(net)).unwrap();
    }
    let a = x.add_net(craft_db::ROOT_SCOPE, "a", top).unwrap();
    let b = x.add_net(craft_db::ROOT_SCOPE, "b", top).unwrap();
    let i = x.add_port(top, "in0", None, PortDir::Input).unwrap();
    let o = x.add_port(top, "out0", None, PortDir::Output).unwrap();
    x.connect_port(i, Some(a)).unwrap();
    x.connect_port(o, Some(b)).unwrap();
    let u1 = x
        .add_inst(craft_db::ROOT_SCOPE, "u1", top, MasterRef::Module(sub))
        .unwrap();
    for (port, net) in [("p", a), ("q", b)] {
        let pin = x.add_pin(u1, port).unwrap();
        x.connect(pin, Some(net)).unwrap();
    }
    if loose {
        let pin = x.add_pin(u1, "r").unwrap();
        x.connect(pin, None).unwrap();
    }
    x.add_constraints(
        "t.sdc",
        "default",
        common::sdc(
            "set_units -time ps -capacitance fF\n\
             create_clock -name clk -period 2000\n\
             set_input_delay 100 -clock clk [get_ports in0]\n\
             set_output_delay 100 -clock clk [get_ports out0]\n",
            "t.sdc",
        ),
    )
    .ok();
    let _ = x.commit("sub");
    (db, p, n, n2)
}

fn out_slack(t: &mut Timer) -> Vec<u64> {
    let v = t.vertex("out0").unwrap();
    let mut out = Vec::new();
    for el in El::ALL {
        let s = t.slack(v, Scenario(0), el).unwrap();
        out.extend(s.into_iter().flatten().map(f64::to_bits));
    }
    out.push(t.arrival(v, Scenario(0)).unwrap().len() as u64);
    out
}

/// A submodule port reconnected to another net, an existing port: the ports on the nets the
/// change marks are compared, the port differs, the timer patches the join and equals a fresh one.
#[test]
fn reconnecting_a_submodule_port_equals_a_fresh_timer() {
    let (mut db, p, _, n2) = submodule(false);
    let mut t = timer(&db, &knobs(0.125, 1.0));
    let mut x = db.begin();
    x.connect_port(p, Some(n2)).unwrap();
    let _ = x.commit("reconnect port");
    let s = synced(&mut db, &mut t);
    assert_eq!((s.rebuilds, s.topology), (0, 1), "{s:?}");
    let mut f = timer(&db, &crate::timer::tests::knobs());
    assert_eq!(out_slack(&mut t), out_slack(&mut f));
    assert_eq!(t.graph().live(), f.graph().live());
}

/// A port on no net that gets one: it is in the list of loose ports, so it is compared, and
/// the timer patches the join.
#[test]
fn connecting_a_loose_submodule_port_equals_a_fresh_timer() {
    let (mut db, _, n, _) = submodule(true);
    let r = craft_core::id::PortId::new(2);
    let mut t = timer(&db, &knobs(0.125, 1.0));
    let mut x = db.begin();
    x.connect_port(r, Some(n)).unwrap();
    let _ = x.commit("connect port");
    let s = synced(&mut db, &mut t);
    assert_eq!((s.rebuilds, s.topology), (0, 1), "{s:?}");
    let mut f = timer(&db, &crate::timer::tests::knobs());
    assert_eq!(out_slack(&mut t), out_slack(&mut f));
}

/// The caches of the netlist source follow an edit: after a buffer goes, a lookup of its name
/// finds nothing, and after it comes, its cell and pins are found; a cache made before and one
/// made after agree.
#[test]
fn the_name_caches_of_the_source_follow_the_edit() {
    use crate::source::QueryKind;
    use craft_text::glob::Pattern;
    let (mut db, _) = chain();
    let mut t = timer(&db, &knobs(0.125, 1.0));
    let find = |t: &Timer, kind: QueryKind, name: &str| {
        let mut budget = 1 << 20;
        t.src
            .objects()
            .find(kind, &Pattern::parse(name), &mut budget)
            .unwrap()
            .len()
    };
    // Make the cache of each kind before the edit.
    for k in [QueryKind::Cell, QueryKind::Pin, QueryKind::Net] {
        assert_eq!(find(&t, k, "g1"), usize::from(k == QueryKind::Cell));
    }
    insert_buffer(&mut db, "bq", &[("g3", "A")]);
    synced(&mut db, &mut t);
    assert_eq!(find(&t, QueryKind::Cell, "bq"), 1);
    assert_eq!(find(&t, QueryKind::Pin, "bq/A"), 1);
    assert_eq!(find(&t, QueryKind::Net, "bq_x"), 1);
    remove_buf(&mut db, "bq");
    synced(&mut db, &mut t);
    assert_eq!(find(&t, QueryKind::Cell, "bq"), 0);
    assert_eq!(find(&t, QueryKind::Pin, "bq/A"), 0);
    insert_buffer(&mut db, "bq", &[("g3", "A")]);
    synced(&mut db, &mut t);
    assert_eq!(find(&t, QueryKind::Cell, "bq"), 1);
    assert_eq!(find(&t, QueryKind::Pin, "bq/X"), 1);
    assert_fresh(&mut t, &db);
}

/// 24 random edits on lanes; the statistics and the slacks at the end.
fn random_run() -> (IncrStats, Vec<u64>) {
    let mut db = lanes(40);
    let mut t = timer(&db, &knobs(0.125, 1.0));
    let mut state = 0x2545_f491_4f6c_dd1d_u64;
    let mut next = move || {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        state
    };
    let mut live: Vec<String> = Vec::new();
    for step in 0..24_usize {
        let r = next();
        if r % 3 == 0 && !live.is_empty() {
            let name = live.remove(usize::try_from(r >> 8).unwrap() % live.len());
            remove_buf(&mut db, &name);
        } else {
            let lane = usize::try_from(r >> 8).unwrap() % 40;
            let target = format!("{}_{lane}", if r & 1 == 0 { "a" } else { "b" });
            let name = format!("rb{step}");
            insert_buffer(&mut db, &name, &[(target.as_str(), "A")]);
            live.push(name);
        }
        t.sync_db(&db, &Job::new(None)).unwrap();
    }
    t.update(&Job::new(None)).unwrap();
    let mut bits = Vec::new();
    for e in t.endpoints().to_vec() {
        for el in El::ALL {
            if let Some(s) = t.slack(e.vertex, Scenario(0), el).unwrap() {
                bits.extend(s.into_iter().map(f64::to_bits));
            }
        }
    }
    (t.incr_stats(), bits)
}

#[test]
fn the_local_rules_are_identical_at_any_thread_count() {
    let one = craft_kernel::run_at(1, random_run).unwrap();
    assert!(one.0.clock_kept > 0, "{:?}", one.0);
    for threads in [8, 16] {
        let again = craft_kernel::run_at(threads, random_run).unwrap();
        assert!(again == one, "{threads} threads differ from 1 thread");
    }
}

/// The instance `name` of library cell `cell`, its pins on the nets `pins` (an existing net,
/// or a new net by name).
fn add_cell(db: &mut Db, name: &str, cell: &str, pins: &[(&str, Result<NetId, &str>)]) {
    let master = MasterRef::LibCell(common::sky130().cell(cell).unwrap());
    let mut x = db.begin();
    let top = x.design().top.unwrap();
    let i = x.add_inst(craft_db::ROOT_SCOPE, name, top, master).unwrap();
    for (port, net) in pins {
        let n = match net {
            Ok(n) => *n,
            Err(new) => x.add_net(craft_db::ROOT_SCOPE, new, top).unwrap(),
        };
        let pin = x.add_pin(i, port).unwrap();
        x.connect(pin, Some(n)).unwrap();
    }
    x.place(i, Point { x: 0, y: 0 }, Orient::N, PlaceStatus::Placed)
        .unwrap();
    let _ = x.commit("add cell");
}

/// A pin of a cell next to an ideal pin that leaves its net becomes unconnected, which can
/// make the output of its cell ideal: the cell has an ideal input (`in0` is ideal) and the
/// other input is on the net of a flop, so its output is no ideal pin until that input goes.
/// No pin of a net the edit changes is ideal, so only the pin that moved shows it.
#[test]
fn a_pin_that_leaves_its_net_can_make_its_cell_ideal() {
    let (mut db, _) = chain();
    let n_in = net(&db, pin(&db, "g1", "A"));
    let n_q = net(&db, pin(&db, "f1", "Q"));
    add_cell(
        &mut db,
        "g5",
        "sky130_fd_sc_hd__and2_1",
        &[("A", Ok(n_in)), ("B", Ok(n_q)), ("X", Err("n6"))],
    );
    let mut x = db.begin();
    let sdc = "set_units -time ps -capacitance fF\n\
               set_ideal_network [get_ports in0]\n";
    x.add_constraints("x.sdc", "default", common::sdc(sdc, "x.sdc"))
        .unwrap();
    let _ = x.commit("ideal");
    let mut t = timer(&db, &knobs(0.125, 1.0));
    let ideal = |t: &Timer, p: &str| t.clock_net().in_ideal_net(t.vertex(p).unwrap());
    assert!(ideal(&t, "g5/A") && !ideal(&t, "g5/X"));
    let b = pin(&db, "g5", "B");
    let mut x = db.begin();
    x.connect(b, None).unwrap();
    let _ = x.commit("unconnect");
    let s = synced(&mut db, &mut t);
    assert_eq!((s.rebuilds, s.rebuilds_clock_network), (1, 1), "{s:?}");
    assert!(ideal(&t, "g5/X"));
}

/// A three-state buffer has no function over its pins, so the constants do not pass it: with
/// its inputs on a tie cell its output is tied by structure (`tied_vertices`) and the graph
/// has no propagated constant (`Graph::derived` is false). A flop `D` on that output moved to
/// a data net is the case only the flag of constant reach shows: the endpoint stops being tied.
#[test]
fn an_endpoint_that_stops_being_tied_rebuilds() {
    let (mut db, _) = chain();
    let nclk = net(&db, pin(&db, "f1", "CLK"));
    let n2 = net(&db, pin(&db, "g2", "A"));
    add_cell(
        &mut db,
        "t1",
        "sky130_fd_sc_hd__conb_1",
        &[("HI", Err("n_hi")), ("LO", Err("n_lo"))],
    );
    let (hi, lo) = (
        net(&db, pin(&db, "t1", "HI")),
        net(&db, pin(&db, "t1", "LO")),
    );
    add_cell(
        &mut db,
        "e1",
        "sky130_fd_sc_hd__ebufn_1",
        &[("A", Ok(hi)), ("TE_B", Ok(lo)), ("Z", Err("n_z"))],
    );
    let nz = net(&db, pin(&db, "e1", "Z"));
    add_cell(
        &mut db,
        "f3",
        "sky130_fd_sc_hd__dfxtp_1",
        &[("CLK", Ok(nclk)), ("D", Ok(nz)), ("Q", Err("q3"))],
    );
    let mut t = timer(&db, &knobs(0.125, 1.0));
    assert!(!t.graph().derived, "no constant is propagated");
    assert!(t.tied.contains(t.vertex("f3/D").unwrap()));
    move_pin(&mut db, "f3", "D", n2);
    let s = synced(&mut db, &mut t);
    assert_eq!((s.rebuilds, s.rebuilds_topology), (1, 1), "{s:?}");
    let i = t
        .endpoints()
        .iter()
        .position(|e| e.vertex == t.vertex("f3/D").unwrap())
        .unwrap();
    assert!(t.is_constrained(i));
}

/// The cache of the port objects is made before an edit that adds pin rows and read after:
/// a port is numbered after the pin rows, so the cache must be made again.
#[test]
fn the_port_cache_follows_a_change_of_the_pin_rows() {
    use crate::source::QueryKind;
    use craft_text::glob::Pattern;
    let (mut db, _) = chain();
    let mut t = timer(&db, &knobs(0.125, 1.0));
    let named = |t: &Timer| {
        let mut budget = 1 << 20;
        let objs = t
            .src
            .objects()
            .find(QueryKind::Port, &Pattern::parse("clk"), &mut budget)
            .unwrap();
        objs.iter()
            .map(|&o| t.src.objects().name(o))
            .collect::<Vec<_>>()
    };
    assert_eq!(named(&t), ["clk"]);
    insert_buffer(&mut db, "bp", &[("g3", "A")]);
    let s = synced(&mut db, &mut t);
    assert_eq!((s.rebuilds, s.topology), (0, 1), "{s:?}");
    assert_eq!(named(&t), ["clk"]);
}
