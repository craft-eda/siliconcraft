//! The transaction hook: edits it absorbs and edits that drop the trees.

use std::sync::Arc;

use craft_core::geom::{Orient, Point};
use craft_db::{MasterRef, PlaceStatus};
use sc_ctree::{ClockTreeRecord, Obj, Role, State, UserData};

use crate::common::{cell, pin_of};
use crate::sample::{adopted, record, sources};

/// The record adopted again from the design as it is: what the hook must give.
fn fresh(db: &craft_db::Db, s: &crate::sample::Sample) -> ClockTreeRecord {
    let d = db.snapshot().design;
    sc_ctree::adopt(&d, &sources(s), Arc::new(UserData::default()))
        .unwrap()
        .record
}

#[test]
fn a_commit_that_does_not_touch_a_tree_keeps_the_value() {
    let (mut s, _) = adopted();
    let before = Arc::clone(&s.db.snapshot().design.extensions["ctree"]);
    let mut t = s.db.begin();
    let top = t.design().top.unwrap();
    let x = t.add_net(craft_db::ROOT_SCOPE, "x", top).unwrap();
    cell(
        &mut t,
        top,
        "u",
        "AND2",
        &[("A", Some(s.d)), ("B", Some(x)), ("X", Some(x))],
        (5, 5),
    );
    let ch = t.commit("data");
    assert_eq!(ch.notes.len(), 0);
    let after = Arc::clone(&s.db.snapshot().design.extensions["ctree"]);
    assert!(Arc::ptr_eq(&before, &after));
}

#[test]
fn resize_move_insert_and_remove_of_repeaters_are_absorbed() {
    let (mut s, _) = adopted();
    let lib = s.db.snapshot().design.libs.clone().unwrap();
    // Resize the buffer, move a sink.
    let mut t = s.db.begin();
    t.set_master(s.b0, MasterRef::LibCell(lib.cell("BUF2").unwrap()))
        .unwrap();
    t.place(
        s.r[0],
        Point { x: 400, y: 20 },
        Orient::N,
        PlaceStatus::Placed,
    )
    .unwrap();
    let ch = t.commit("resize");
    assert_eq!(ch.notes.len(), 0);
    let rec = record(&s.db);
    assert!(rec.is_live());
    assert_eq!(rec, fresh(&s.db, &s));
    let r0 = rec.find(Obj::Pin(pin_of(&s.db, s.r[0], "CLK"))).unwrap();
    assert_eq!(rec.trees()[1].at(r0.node), Point { x: 401, y: 21 });

    // A buffer to inverter swap changes the role.
    let mut t = s.db.begin();
    t.set_master(s.b0, MasterRef::LibCell(lib.cell("INV").unwrap()))
        .unwrap();
    let _ = t.commit("swap");
    let rec = record(&s.db);
    let b0 = rec.find(Obj::Pin(pin_of(&s.db, s.b0, "A"))).unwrap();
    assert_eq!(rec.trees()[1].role(b0.node), Role::Inverter);
    assert_eq!(rec, fresh(&s.db, &s));

    // Insert a buffer between i0 and r1.
    let r1clk = pin_of(&s.db, s.r[1], "CLK");
    let mut t = s.db.begin();
    let top = t.design().top.unwrap();
    let m = t.add_net(craft_db::ROOT_SCOPE, "m", top).unwrap();
    t.connect(r1clk, Some(m)).unwrap();
    let nb = cell(
        &mut t,
        top,
        "nb",
        "BUF",
        &[("A", Some(s.n1)), ("X", Some(m))],
        (250, 50),
    );
    let _ = t.commit("insert");
    let rec = record(&s.db);
    assert!(rec.is_live());
    let n = rec.find(Obj::Pin(pin_of(&s.db, nb, "A"))).unwrap();
    let tr = &rec.trees()[n.tree as usize];
    assert_eq!(tr.role(n.node), Role::Buffer);
    assert!(tr.owned(n.node));
    assert_eq!(rec.driver_of(m), Some(n));
    assert_eq!(rec.find(Obj::Pin(r1clk)).unwrap().tree, n.tree);
    assert_eq!(rec, fresh(&s.db, &s));

    // Take it out again.
    let nba = pin_of(&s.db, nb, "A");
    let mut t = s.db.begin();
    t.connect(r1clk, Some(s.n1)).unwrap();
    t.delete_inst(nb).unwrap();
    t.delete_nets(&[m]).unwrap();
    let _ = t.commit("remove");
    let rec = record(&s.db);
    assert!(rec.is_live());
    assert_eq!(rec.find(Obj::Pin(nba)), None);
    assert_eq!(rec, fresh(&s.db, &s));
}

#[test]
fn the_hook_keeps_rule_detour_and_owned_of_nodes_that_stay() {
    let (mut s, rec) = adopted();
    // Give the inverter a rule and a detour, as a builder would.
    let t1 = &rec.trees()[1];
    let mut nodes: Vec<sc_ctree::NodeData> = (0..t1.len()).map(|i| t1.node(i)).collect();
    nodes[3].rule = 2;
    nodes[3].detour = 40;
    nodes[3].owned = false;
    let edited = sc_ctree::Tree::new(t1.meta().clone(), &nodes).unwrap();
    let rec = rec_with(&rec, 1, edited);
    let mut t = s.db.begin();
    t.set_extension(Arc::new(rec)).unwrap();
    let _ = t.commit("rules");
    let mut t = s.db.begin();
    t.place(s.i0, Point { x: 210, y: 0 }, Orient::N, PlaceStatus::Placed)
        .unwrap();
    let _ = t.commit("move");
    let rec = record(&s.db);
    let i0 = rec.find(Obj::Pin(pin_of(&s.db, s.i0, "A"))).unwrap();
    let tr = &rec.trees()[i0.tree as usize];
    assert_eq!(
        (tr.rule(i0.node), tr.detour(i0.node), tr.owned(i0.node)),
        (2, 40, false)
    );
    assert_eq!(tr.at(i0.node), Point { x: 211, y: 1 });
}

fn rec_with(rec: &ClockTreeRecord, i: usize, t: sc_ctree::Tree) -> ClockTreeRecord {
    let mut trees: Vec<Arc<sc_ctree::Tree>> = rec.trees().to_vec();
    trees[i] = Arc::new(t);
    ClockTreeRecord::live(trees, rec.user_arc()).unwrap()
}

#[test]
fn a_gate_put_on_a_clock_net_drops_the_trees_with_a_note_naming_it() {
    let (mut s, _) = adopted();
    let mut t = s.db.begin();
    let with_user = record_with_group(ClockTreeRecord::of(t.design()).unwrap());
    t.set_extension(Arc::new(with_user)).unwrap();
    let _ = t.commit("user");
    let r1clk = pin_of(&s.db, s.r[1], "CLK");
    let mut t = s.db.begin();
    let top = t.design().top.unwrap();
    let m = t.add_net(craft_db::ROOT_SCOPE, "m", top).unwrap();
    t.connect(r1clk, Some(m)).unwrap();
    cell(
        &mut t,
        top,
        "bad",
        "AND2",
        &[("A", Some(s.n1)), ("B", Some(s.d)), ("X", Some(m))],
        (0, 0),
    );
    let ch = t.commit("and");
    assert_eq!(ch.notes.len(), 1);
    assert_eq!(ch.notes[0].code().as_str(), "CTR0101");
    assert!(
        ch.notes[0].message.contains("`bad`"),
        "{}",
        ch.notes[0].message
    );
    let rec = record(&s.db);
    assert!(matches!(rec.state(), State::Dropped(..)));
    assert_eq!(rec.trees().len(), 0);
    // The user data stays.
    assert_eq!(rec.user().exclude, ["r0/CLK"]);
    // Undo brings the live record back.
    s.db.undo().unwrap();
    assert!(record(&s.db).is_live());
}

fn record_with_group(rec: &ClockTreeRecord) -> ClockTreeRecord {
    rec.with_user(UserData {
        exclude: vec!["r0/CLK".into()],
        ..UserData::default()
    })
}

#[test]
fn deleting_a_clock_gate_drops_the_trees() {
    let (mut s, _) = adopted();
    let mut t = s.db.begin();
    t.delete_inst(s.g0).unwrap();
    let ch = t.commit("del");
    assert_eq!(ch.notes.len(), 1);
    assert!(
        ch.notes[0].message.contains("g0"),
        "{}",
        ch.notes[0].message
    );
    let rec = record(&s.db);
    assert!(!rec.is_live());
    let after = s.db.snapshot().design;
    let h = s.db.history_state();
    let note = sc_ctree::newly_dropped(&h.groups[h.applied - 1].before, &after);
    assert_eq!(note.unwrap().code().as_str(), "CTR0101");
}

#[test]
fn a_root_that_stops_driving_drops_the_trees() {
    let (mut s, _) = adopted();
    let mut t = s.db.begin();
    t.connect_port(s.clk_port, None).unwrap();
    let ch = t.commit("cut");
    assert_eq!(ch.notes.len(), 1);
    assert!(
        ch.notes[0].message.contains("`clk`"),
        "{}",
        ch.notes[0].message
    );
}

#[test]
fn a_dropped_record_is_left_alone_by_later_commits() {
    let (mut s, _) = adopted();
    let mut t = s.db.begin();
    t.delete_inst(s.g0).unwrap();
    let _ = t.commit("del");
    let mut t = s.db.begin();
    t.delete_inst(s.i0).unwrap();
    let ch = t.commit("again");
    assert_eq!(ch.notes.len(), 0);
}

#[test]
fn placement_drops_the_trees_with_its_own_note() {
    let (mut s, _) = adopted();
    let mut t = s.db.begin();
    let note = sc_ctree::drop_for_placement(&mut t, "place.global")
        .unwrap()
        .unwrap();
    let _ = t.commit("gp");
    assert_eq!(note.code().as_str(), "CTR0102");
    assert!(note.message.contains("place.global"));
    let mut t = s.db.begin();
    assert!(
        sc_ctree::drop_for_placement(&mut t, "place.global")
            .unwrap()
            .is_none()
    );
}

#[test]
fn a_bulk_transaction_retraces_every_tree() {
    let (mut s, _) = adopted();
    let mut t = s.db.begin();
    t.bulk();
    let top = t.design().top.unwrap();
    cell(
        &mut t,
        top,
        "late",
        "DFF",
        &[("CLK", Some(s.n1)), ("D", Some(s.d))],
        (10, 10),
    );
    let ch = t.commit("bulk");
    assert_eq!(ch.notes.len(), 0);
    let rec = record(&s.db);
    assert_eq!(rec.trees()[1].len(), 10);
    assert_eq!(rec, fresh(&s.db, &s));
}

#[test]
fn a_repeater_whose_output_is_connected_takes_its_new_loads() {
    // A buffer on n1 with its output unconnected, as a dummy load, then its output on a new
    // net with a register: neither net of the connection is a net of a tree before it.
    let (mut s, _) = adopted();
    let mut t = s.db.begin();
    let top = t.design().top.unwrap();
    let dummy = cell(
        &mut t,
        top,
        "dummy",
        "BUF",
        &[("A", Some(s.n1)), ("X", None)],
        (0, 0),
    );
    let _ = t.commit("dummy");
    let rec = record(&s.db);
    let n = rec.find(Obj::Pin(pin_of(&s.db, dummy, "A"))).unwrap();
    assert_eq!(rec.trees()[n.tree as usize].net(n.node), None);
    let x = pin_of(&s.db, dummy, "X");
    let mut t = s.db.begin();
    let m = t.add_net(craft_db::ROOT_SCOPE, "m", top).unwrap();
    t.connect(x, Some(m)).unwrap();
    let late = cell(
        &mut t,
        top,
        "late",
        "DFF",
        &[("CLK", Some(m)), ("D", Some(s.d))],
        (5, 5),
    );
    let _ = t.commit("connect");
    let rec = record(&s.db);
    assert!(rec.is_live());
    assert_eq!(rec.driver_of(m).map(|r| r.node), Some(n.node));
    assert!(rec.find(Obj::Pin(pin_of(&s.db, late, "CLK"))).is_some());
    assert_eq!(rec, fresh(&s.db, &s));
}

/// The sample with a second clock port `clk2` driving register `q2`.
fn two_clocks() -> (
    crate::sample::Sample,
    craft_core::id::PortId,
    craft_core::id::NetId,
    craft_core::id::InstId,
) {
    let mut s = crate::sample::build();
    let mut t = s.db.begin();
    let top = t.design().top.unwrap();
    let clk2 = t.add_net(craft_db::ROOT_SCOPE, "clk2", top).unwrap();
    let port = t
        .add_port(top, "clk2", None, craft_db::PortDir::Input)
        .unwrap();
    t.connect_port(port, Some(clk2)).unwrap();
    let q2 = cell(
        &mut t,
        top,
        "q2",
        "DFF",
        &[("CLK", Some(clk2)), ("D", Some(s.d))],
        (9, 9),
    );
    let _ = t.commit("clk2");
    let mut src = sources(&s);
    src.push(sc_ctree::ClockSource {
        clock: "clk2".into(),
        obj: Some(Obj::Port(port)),
    });
    let d = s.db.snapshot().design;
    let rec = sc_ctree::adopt(&d, &src, Arc::new(UserData::default()))
        .unwrap()
        .record;
    let mut t = s.db.begin();
    t.set_extension(Arc::new(rec)).unwrap();
    let _ = t.commit("adopt");
    (s, port, clk2, q2)
}

#[test]
fn a_sink_moved_to_another_tree_is_absorbed_and_trees_that_meet_are_dropped() {
    let (mut s, _, clk2, q2) = two_clocks();
    assert_eq!(record(&s.db).trees().len(), 3);
    // The register of clk2 goes to n1 of clk.
    let q2clk = pin_of(&s.db, q2, "CLK");
    let mut t = s.db.begin();
    t.connect(q2clk, Some(s.n1)).unwrap();
    let ch = t.commit("move");
    assert_eq!(ch.notes.len(), 0);
    let rec = record(&s.db);
    assert!(rec.is_live());
    let f = rec.find(Obj::Pin(q2clk)).unwrap();
    assert_eq!(rec.trees()[f.tree as usize].meta().clocks, ["clk"]);
    // A buffer from n1 onto clk2: the two trees meet.
    let mut t = s.db.begin();
    let top = t.design().top.unwrap();
    cell(
        &mut t,
        top,
        "join",
        "BUF",
        &[("A", Some(s.n1)), ("X", Some(clk2))],
        (1, 1),
    );
    let ch = t.commit("join");
    assert_eq!(ch.notes.len(), 1);
    assert_eq!(ch.notes[0].code().as_str(), "CTR0101");
    assert!(
        ch.notes[0].message.contains("two nodes"),
        "{}",
        ch.notes[0].message
    );
    assert!(!record(&s.db).is_live());
}

#[test]
fn io_pin_edits_of_a_port_node_move_it() {
    use craft_core::geom::Rect;
    let (mut s, _) = adopted();
    let root = |db: &craft_db::Db| {
        let r = record(db);
        let f = r.find(Obj::Port(s.clk_port)).unwrap();
        r.trees()[f.tree as usize].at(f.node)
    };
    assert_eq!(root(&s.db), Point { x: 0, y: 0 });
    let mut t = s.db.begin();
    let p = t.add_io_pin(s.clk_port).unwrap();
    t.set_io_pin_shape(
        p,
        None,
        Rect::new(Point { x: -2, y: -2 }, Point { x: 2, y: 2 }),
    )
    .unwrap();
    t.place_io_pin(p, Point { x: 40, y: 7 }, Orient::N, PlaceStatus::Fixed)
        .unwrap();
    let _ = t.commit("pin");
    assert_eq!(root(&s.db), Point { x: 40, y: 7 });
    assert_eq!(record(&s.db), fresh(&s.db, &s));
    let mut t = s.db.begin();
    t.place_io_pin(p, Point { x: 60, y: 9 }, Orient::N, PlaceStatus::Fixed)
        .unwrap();
    let _ = t.commit("move");
    assert_eq!(root(&s.db), Point { x: 60, y: 9 });
    let mut t = s.db.begin();
    t.delete_io_pin(p).unwrap();
    let _ = t.commit("delete");
    assert_eq!(root(&s.db), Point { x: 0, y: 0 });
    assert_eq!(record(&s.db), fresh(&s.db, &s));
}

#[test]
fn a_record_on_a_design_without_a_library_drops_with_its_own_code() {
    // A record in a design with no library set, as a crafted checkpoint could give.
    let (_, rec) = adopted();
    let mut db = craft_db::Db::new();
    let mut t = db.begin();
    let top = t.add_module("top");
    t.set_top(Some(top)).unwrap();
    let clk = t.add_net(craft_db::ROOT_SCOPE, "clk", top).unwrap();
    let port = t
        .add_port(top, "clk", None, craft_db::PortDir::Input)
        .unwrap();
    t.connect_port(port, Some(clk)).unwrap();
    t.set_extension(Arc::new(rec)).unwrap();
    let _ = t.commit("crafted");
    let mut t = db.begin();
    t.connect_port(port, None).unwrap();
    let ch = t.commit("edit");
    assert_eq!(ch.notes.len(), 1);
    assert_eq!(ch.notes[0].code().as_str(), "CTR0104");
    assert!(ch.notes[0].message.contains("no library set"));
}
