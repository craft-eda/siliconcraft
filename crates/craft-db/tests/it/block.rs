//! The design copy rooted at a block definition and its write-back.
#![allow(clippy::unwrap_used, reason = "test helpers outside test functions")]

use craft_core::geom::{Orient, Point};
use craft_core::id::{InstId, ModuleId, NetId};
use craft_core::names::NameLookup;
use craft_db::block::BlockCopy;
use craft_db::{
    ArithKind, ArithRecord, Db, DbError, InstOrigin, MasterRef, PlaceStatus, PortDir, ROOT_SCOPE,
};

struct Built {
    top: ModuleId,
    blk: ModuleId,
    leaf: ModuleId,
    leaf2: ModuleId,
}

fn two_port_module(t: &mut craft_db::Txn, name: &str, ports: [(&str, PortDir); 2]) -> ModuleId {
    let m = t.add_module(name);
    for (p, dir) in ports {
        let n = t.add_net(ROOT_SCOPE, p, m).unwrap();
        let port = t.add_port(m, p, None, dir).unwrap();
        t.connect_port(port, Some(n)).unwrap();
    }
    m
}

fn add_with_pins(
    t: &mut craft_db::Txn,
    m: ModuleId,
    name: &str,
    master: ModuleId,
    pins: [(&str, NetId); 2],
) -> InstId {
    let u = t
        .add_inst(ROOT_SCOPE, name, m, MasterRef::Module(master))
        .unwrap();
    for (p, n) in pins {
        let pin = t.add_pin(u, p).unwrap();
        t.connect(pin, Some(n)).unwrap();
    }
    u
}

/// A block `blk` in a chain from port `i` to port `o` through two `leaf` cells `u0` and `u1`;
/// `top` has `uses` instances of it. `leaf2` has the ports of `leaf`.
fn build(db: &mut Db, uses: usize) -> Built {
    let mut t = db.begin();
    let io = [("a", PortDir::Input), ("z", PortDir::Output)];
    let leaf = two_port_module(&mut t, "leaf", io);
    let leaf2 = two_port_module(&mut t, "leaf2", io);
    let blk = two_port_module_named(&mut t, "blk");
    let net = |t: &craft_db::Txn, n: &str| find_net(t.design(), blk, n);
    let (ni, no) = (net(&t, "i"), net(&t, "o"));
    let nm = t.add_net(ROOT_SCOPE, "nm", blk).unwrap();
    add_with_pins(&mut t, blk, "u0", leaf, [("a", ni), ("z", nm)]);
    add_with_pins(&mut t, blk, "u1", leaf, [("a", nm), ("z", no)]);
    let top = t.add_module("top");
    let ti = t.add_net(ROOT_SCOPE, "ti", top).unwrap();
    let to = t.add_net(ROOT_SCOPE, "to", top).unwrap();
    for k in 0..uses {
        add_with_pins(&mut t, top, &format!("b{k}"), blk, [("i", ti), ("o", to)]);
    }
    t.set_top(Some(top)).unwrap();
    craft_db::set_block(&mut t, "blk").unwrap();
    let _ = t.commit("build");
    Built {
        top,
        blk,
        leaf,
        leaf2,
    }
}

fn two_port_module_named(t: &mut craft_db::Txn, name: &str) -> ModuleId {
    two_port_module(t, name, [("i", PortDir::Input), ("o", PortDir::Output)])
}

fn find_net(d: &craft_db::Design, m: ModuleId, name: &str) -> NetId {
    (0..d.nets.len())
        .find(|&n| *d.nets.alive.get(n) && *d.nets.parent.get(n) == m && d.net_local(n) == name)
        .map_or_else(|| panic!("net {name}"), NetId::new)
}

fn find_inst(d: &craft_db::Design, m: ModuleId, name: &str) -> InstId {
    (0..d.insts.len())
        .find(|&i| *d.insts.alive.get(i) && *d.insts.parent.get(i) == m && d.inst_local(i) == name)
        .map_or_else(|| panic!("inst {name}"), InstId::new)
}

type PinRow = (String, Option<String>);
type InstRow = (
    String,
    String,
    (i32, i32, PlaceStatus),
    InstOrigin,
    bool,
    Vec<PinRow>,
);

/// The instances of `m` with master, place, origin, keep mark and pin to net connections.
fn insts_of(db: &Db, m: ModuleId) -> Vec<InstRow> {
    let d = db.snapshot().design;
    (0..d.insts.len())
        .filter(|&i| *d.insts.alive.get(i) && *d.insts.parent.get(i) == m)
        .map(|i| {
            let id = InstId::new(i);
            let master = match *d.insts.master.get(i) {
                MasterRef::Module(c) => d.name(*d.modules.name.get(c.raw())).to_owned(),
                MasterRef::LibCell(_) => "lib".to_owned(),
            };
            let pins = d
                .pins_of(id)
                .into_iter()
                .map(|p| {
                    (
                        d.name(*d.pins.port.get(p.raw())).to_owned(),
                        d.pins
                            .net
                            .get(p.raw())
                            .map(|n| d.net_local(n.raw()).to_owned()),
                    )
                })
                .collect();
            (
                d.inst_local(i).to_owned(),
                master,
                (*d.insts.x.get(i), *d.insts.y.get(i), *d.insts.status.get(i)),
                d.insts.origin_of(id),
                d.insts.keep_of(id),
                pins,
            )
        })
        .collect()
}

fn nets_of(db: &Db, m: ModuleId) -> Vec<(String, Option<bool>)> {
    let d = db.snapshot().design;
    (0..d.nets.len())
        .filter(|&n| *d.nets.alive.get(n) && *d.nets.parent.get(n) == m)
        .map(|n| (d.net_local(n).to_owned(), d.nets.constant_of(NetId::new(n))))
        .collect()
}

fn live_modules(db: &Db) -> usize {
    let d = db.snapshot().design;
    (0..d.modules.len())
        .filter(|&m| *d.modules.alive.get(m))
        .count()
}

/// The code and the message of a refusal.
fn refused(e: DbError) -> (String, String) {
    let msg = e.to_string();
    (
        craft_api::diag::Diagnostic::from(e)
            .code()
            .as_str()
            .to_owned(),
        msg,
    )
}

fn write_back(db: &mut Db, copy: &BlockCopy) -> Result<(), DbError> {
    let mut t = db.begin();
    copy.write_back(&mut t)?;
    let _ = t.commit("write back");
    Ok(())
}

fn pin(name: &str, net: &str) -> PinRow {
    (name.to_owned(), Some(net.to_owned()))
}

/// `u0` is placed, `u1` becomes a `leaf2` on the net `extra` (a constant), and `u2` is new:
/// placed, a repair cell with the keep mark.
fn edit_inside(copy: &mut BlockCopy, built: &Built) {
    let mut t = copy.db_mut().begin();
    let design = t.design().clone();
    let u0 = find_inst(&design, built.blk, "u0");
    let u1 = find_inst(&design, built.blk, "u1");
    t.place(u0, Point { x: 5, y: 7 }, Orient::N, PlaceStatus::Placed)
        .unwrap();
    t.set_master(u1, MasterRef::Module(built.leaf2)).unwrap();
    let extra = t.add_net(ROOT_SCOPE, "extra", built.blk).unwrap();
    t.set_net_constant(extra, Some(true)).unwrap();
    let pin_a = t.design().pins_of(u1)[0];
    t.connect(pin_a, Some(extra)).unwrap();
    let nm = find_net(&design, built.blk, "nm");
    let u2 = add_with_pins(
        &mut t,
        built.blk,
        "u2",
        built.leaf2,
        [("a", extra), ("z", nm)],
    );
    t.place(u2, Point { x: 3, y: 4 }, Orient::N, PlaceStatus::Placed)
        .unwrap();
    t.set_inst_origin(u2, InstOrigin::Repair).unwrap();
    t.set_inst_keep(u2, true).unwrap();
    let _ = t.commit("edit");
}

#[test]
fn round_trip_edits_the_shared_module_once() {
    let mut db = Db::new();
    let built = build(&mut db, 3);
    let mut copy = BlockCopy::new(&db, built.blk).unwrap();
    edit_inside(&mut copy, &built);
    write_back(&mut db, &copy).unwrap();
    let placed = |x, y| (x, y, PlaceStatus::Placed);
    assert_eq!(
        insts_of(&db, built.blk),
        [
            (
                "u0".to_owned(),
                "leaf".to_owned(),
                placed(5, 7),
                InstOrigin::Netlist,
                false,
                vec![pin("a", "i"), pin("z", "nm")]
            ),
            (
                "u1".to_owned(),
                "leaf2".to_owned(),
                (0, 0, PlaceStatus::Unplaced),
                InstOrigin::Netlist,
                false,
                vec![pin("a", "extra"), pin("z", "o")]
            ),
            (
                "u2".to_owned(),
                "leaf2".to_owned(),
                placed(3, 4),
                InstOrigin::Repair,
                true,
                vec![pin("a", "extra"), pin("z", "nm")]
            ),
        ]
    );
    assert_eq!(
        nets_of(&db, built.blk),
        [
            ("i".to_owned(), None),
            ("o".to_owned(), None),
            ("nm".to_owned(), None),
            ("extra".to_owned(), Some(true)),
        ]
    );
    // Still one module of the block, three instances of it in the top with their two pins.
    assert_eq!(live_modules(&db), 4);
    let top = insts_of(&db, built.top);
    assert_eq!(top.len(), 3);
    assert!(top.iter().all(|r| r.5 == [pin("i", "ti"), pin("o", "to")]));
}

#[test]
fn the_guard_is_back_after_the_write_back_and_stays_for_others() {
    let mut db = Db::new();
    let built = build(&mut db, 3);
    let mut copy = BlockCopy::new(&db, built.blk).unwrap();
    edit_inside(&mut copy, &built);
    let mut t = db.begin();
    copy.write_back(&mut t).unwrap();
    let e = t.add_net(ROOT_SCOPE, "late", built.blk).unwrap_err();
    assert_eq!(refused(e).0, "DB0021");
    drop(t);
    let mut t = db.begin();
    let e = t.add_net(ROOT_SCOPE, "x", built.blk).unwrap_err();
    assert_eq!(refused(e).0, "DB0021");
}

#[test]
fn a_block_used_once_round_trips() {
    let mut db = Db::new();
    let built = build(&mut db, 1);
    let mut copy = BlockCopy::new(&db, built.blk).unwrap();
    edit_inside(&mut copy, &built);
    write_back(&mut db, &copy).unwrap();
    assert_eq!(insts_of(&db, built.blk).len(), 3);
    assert_eq!(insts_of(&db, built.top).len(), 1);
}

#[test]
fn two_blocks_of_one_snapshot_are_both_written_back() {
    let mut db = Db::new();
    let built = build(&mut db, 2);
    let mut t = db.begin();
    let leafb = two_port_module(
        &mut t,
        "leafb",
        [("a", PortDir::Input), ("z", PortDir::Output)],
    );
    let blkb = two_port_module_named(&mut t, "blkb");
    let (ni, no) = (
        find_net(t.design(), blkb, "i"),
        find_net(t.design(), blkb, "o"),
    );
    add_with_pins(&mut t, blkb, "ub", leafb, [("a", ni), ("z", no)]);
    let (ti, to) = (
        find_net(t.design(), built.top, "ti"),
        find_net(t.design(), built.top, "to"),
    );
    add_with_pins(&mut t, built.top, "c0", blkb, [("i", ti), ("o", to)]);
    add_with_pins(&mut t, built.top, "c1", blkb, [("i", ti), ("o", to)]);
    craft_db::set_block(&mut t, "blkb").unwrap();
    let _ = t.commit("second block");
    let mut a = BlockCopy::new(&db, built.blk).unwrap();
    let mut b = BlockCopy::new(&db, blkb).unwrap();
    edit_inside(&mut a, &built);
    let mut t = b.db_mut().begin();
    let ub = find_inst(t.design(), blkb, "ub");
    t.set_master(ub, MasterRef::Module(built.leaf2)).unwrap();
    let _ = t.commit("edit b");
    write_back(&mut db, &a).unwrap();
    write_back(&mut db, &b).unwrap();
    assert_eq!(insts_of(&db, built.blk).len(), 3);
    assert_eq!(insts_of(&db, blkb)[0].1, "leaf2");
}

#[test]
fn an_edit_in_a_member_after_the_copy_is_stale() {
    let mut db = Db::new();
    let built = build(&mut db, 1);
    let mut copy = BlockCopy::new(&db, built.blk).unwrap();
    edit_inside(&mut copy, &built);
    // The block has one use, so the design takes the edit; it adds no row.
    let mut t = db.begin();
    let u1 = find_inst(t.design(), built.blk, "u1");
    t.set_master(u1, MasterRef::Module(built.leaf2)).unwrap();
    let _ = t.commit("late edit");
    let before = db.snapshot().epoch;
    let mut t = db.begin();
    let (code, msg) = refused(copy.write_back(&mut t).unwrap_err());
    assert_eq!(code, "DB0230");
    assert!(msg.contains("instance"), "{msg}");
    drop(t);
    assert_eq!(db.snapshot().epoch, before);
}

#[test]
fn deleting_a_cell_and_its_net_is_written_back() {
    let mut db = Db::new();
    let built = build(&mut db, 2);
    let mut first = BlockCopy::new(&db, built.blk).unwrap();
    edit_inside(&mut first, &built);
    write_back(&mut db, &first).unwrap();
    // A second copy takes `u2` and its net `extra` away again (and `u1` off it).
    let mut copy = BlockCopy::new(&db, built.blk).unwrap();
    let mut t = copy.db_mut().begin();
    let design = t.design().clone();
    let (u1, u2) = (
        find_inst(&design, built.blk, "u1"),
        find_inst(&design, built.blk, "u2"),
    );
    let nm = find_net(&design, built.blk, "nm");
    t.connect(design.pins_of(u1)[0], Some(nm)).unwrap();
    t.delete_inst(u2).unwrap();
    t.delete_nets(&[find_net(&design, built.blk, "extra")])
        .unwrap();
    let _ = t.commit("edit");
    write_back(&mut db, &copy).unwrap();
    assert_eq!(insts_of(&db, built.blk).len(), 2);
    assert!(nets_of(&db, built.blk).iter().all(|n| n.0 != "extra"));
}

fn refusal_of(edit: impl FnOnce(&mut craft_db::Txn, &Built)) -> (String, String) {
    let mut db = Db::new();
    let built = build(&mut db, 3);
    let mut copy = BlockCopy::new(&db, built.blk).unwrap();
    let mut t = copy.db_mut().begin();
    edit(&mut t, &built);
    let _ = t.commit("edit");
    let before = db.snapshot().epoch;
    let mut t = db.begin();
    let out = refused(copy.write_back(&mut t).unwrap_err());
    drop(t);
    assert_eq!(db.snapshot().epoch, before);
    assert_eq!(insts_of(&db, built.blk).len(), 2);
    out
}

#[test]
fn an_edit_that_adds_a_port_is_refused() {
    let (code, msg) = refusal_of(|t, b| {
        t.add_port(b.blk, "extra", None, PortDir::Input).unwrap();
    });
    assert_eq!(code, "DB0229");
    assert!(msg.contains("4 ports became 5"), "{msg}");
}

#[test]
fn an_edit_that_moves_a_port_to_a_new_net_is_refused() {
    let (code, msg) = refusal_of(|t, b| {
        let design = t.design().clone();
        let port = (0..design.ports.len())
            .find(|&p| {
                design.name(*design.ports.name.get(p)) == "i"
                    && *design.ports.module.get(p) == b.blk
            })
            .unwrap();
        let n = t.add_net(ROOT_SCOPE, "ni2", b.blk).unwrap();
        t.connect_port(craft_core::id::PortId::new(port), Some(n))
            .unwrap();
    });
    assert_eq!(code, "DB0229");
    assert!(
        msg.contains("port `i` of module `blk` on another net"),
        "{msg}"
    );
}

#[test]
fn a_second_driver_on_an_output_port_net_is_refused() {
    let (code, msg) = refusal_of(|t, b| {
        let no = find_net(t.design(), b.blk, "o");
        let nm = find_net(t.design(), b.blk, "nm");
        add_with_pins(t, b.blk, "extra", b.leaf2, [("a", nm), ("z", no)]);
    });
    assert_eq!(code, "DB0229");
    assert!(
        msg.contains("output port net `o`") && msg.contains("from 1 to 2"),
        "{msg}"
    );
}

#[test]
fn a_driver_on_an_input_port_net_is_refused() {
    let (code, msg) = refusal_of(|t, b| {
        let ni = find_net(t.design(), b.blk, "i");
        let nm = find_net(t.design(), b.blk, "nm");
        add_with_pins(t, b.blk, "extra", b.leaf2, [("a", nm), ("z", ni)]);
    });
    assert_eq!(code, "DB0229");
    assert!(msg.contains("input port net `i`"), "{msg}");
}

#[test]
fn buffers_and_replaced_drivers_on_port_nets_are_accepted() {
    let mut db = Db::new();
    let built = build(&mut db, 3);
    let mut copy = BlockCopy::new(&db, built.blk).unwrap();
    let mut t = copy.db_mut().begin();
    let design = t.design().clone();
    let (ni, nm, no) = (
        find_net(&design, built.blk, "i"),
        find_net(&design, built.blk, "nm"),
        find_net(&design, built.blk, "o"),
    );
    // A buffer inside the input port net: u0 reads the buffered net.
    let nb = t.add_net(ROOT_SCOPE, "nb", built.blk).unwrap();
    add_with_pins(
        &mut t,
        built.blk,
        "buf",
        built.leaf2,
        [("a", ni), ("z", nb)],
    );
    let u0 = find_inst(&design, built.blk, "u0");
    t.connect(design.pins_of(u0)[0], Some(nb)).unwrap();
    // The driver of the output port net is replaced.
    t.delete_inst(find_inst(&design, built.blk, "u1")).unwrap();
    add_with_pins(&mut t, built.blk, "u3", built.leaf2, [("a", nm), ("z", no)]);
    let _ = t.commit("edit");
    write_back(&mut db, &copy).unwrap();
    let rows = insts_of(&db, built.blk);
    let names: Vec<&str> = rows.iter().map(|r| r.0.as_str()).collect();
    assert_eq!(names, ["u0", "buf", "u3"]);
    assert_eq!(rows[0].5, [pin("a", "nb"), pin("z", "nm")]);
}

#[test]
fn a_new_module_in_the_edit_is_refused() {
    let (code, msg) = refusal_of(|t, _| {
        t.add_module("fresh");
    });
    assert_eq!(code, "DB0231");
    assert!(msg.contains("made a module"), "{msg}");
}

#[test]
fn an_edit_outside_the_block_is_refused() {
    let (code, msg) = refusal_of(|t, b| {
        let inst = find_inst(t.design(), b.top, "b0");
        t.set_master(inst, MasterRef::Module(b.leaf)).unwrap();
    });
    assert_eq!(code, "DB0231");
    assert!(msg.contains("instance `b0` of module `top`"), "{msg}");
}

#[test]
fn a_module_below_the_block_used_outside_is_refused() {
    let mut db = Db::new();
    let built = build(&mut db, 3);
    let mut t = db.begin();
    let (ti, to) = (
        find_net(t.design(), built.top, "ti"),
        find_net(t.design(), built.top, "to"),
    );
    add_with_pins(
        &mut t,
        built.top,
        "stray",
        built.leaf,
        [("a", ti), ("z", to)],
    );
    let _ = t.commit("stray");
    let (code, msg) = refused(BlockCopy::new(&db, built.blk).err().unwrap());
    assert_eq!(code, "DB0232");
    assert!(
        msg.contains("`leaf`") && msg.contains("`stray`") && msg.contains("`top`"),
        "{msg}"
    );
}

#[test]
fn a_datapath_region_of_a_new_cell_is_written_back() {
    let mut db = Db::new();
    let built = build(&mut db, 3);
    let mut copy = BlockCopy::new(&db, built.blk).unwrap();
    let mut t = copy.db_mut().begin();
    let nm = find_net(t.design(), built.blk, "nm");
    let region = t.add_dp_region_with(
        "add0",
        ArithRecord {
            kind: ArithKind::Add,
            width: 4,
            parent: None,
            arch: 0,
        },
    );
    let u2 = add_with_pins(&mut t, built.blk, "u2", built.leaf2, [("a", nm), ("z", nm)]);
    t.set_inst_dp_region(u2, Some(region)).unwrap();
    let _ = t.commit("edit");
    write_back(&mut db, &copy).unwrap();
    let d = db.snapshot().design;
    let id = find_inst(&d, built.blk, "u2");
    let r = d.insts.dp_region_of(id).expect("region on u2");
    assert!(d.dp_regions.is_alive(r));
    assert_eq!(d.name(*d.dp_regions.name.get(r.raw())), "add0");
    let rec = d.dp_regions.record(r).unwrap();
    assert_eq!((rec.kind, rec.width), (ArithKind::Add, 4));
}

#[test]
fn a_changed_arch_of_an_existing_region_is_written_back() {
    let mut db = Db::new();
    let built = build(&mut db, 1);
    let mut t = db.begin();
    let region = t.add_dp_region_with(
        "add0",
        ArithRecord {
            kind: ArithKind::Add,
            width: 4,
            parent: None,
            arch: 0,
        },
    );
    let u0 = find_inst(t.design(), built.blk, "u0");
    t.set_inst_dp_region(u0, Some(region)).unwrap();
    let _ = t.commit("region");
    let mut copy = BlockCopy::new(&db, built.blk).unwrap();
    let mut t = copy.db_mut().begin();
    t.set_dp_arch(region, 3).unwrap();
    let _ = t.commit("arch");
    write_back(&mut db, &copy).unwrap();
    let d = db.snapshot().design;
    assert_eq!(d.dp_regions.record(region).unwrap().arch, 3);
}

#[test]
fn a_constant_on_an_existing_net_is_written_back() {
    let mut db = Db::new();
    let built = build(&mut db, 3);
    let mut copy = BlockCopy::new(&db, built.blk).unwrap();
    let mut t = copy.db_mut().begin();
    let nm = find_net(t.design(), built.blk, "nm");
    t.set_net_constant(nm, Some(false)).unwrap();
    let _ = t.commit("constant");
    write_back(&mut db, &copy).unwrap();
    assert!(nets_of(&db, built.blk).contains(&("nm".to_owned(), Some(false))));
}

fn clock_cmd(name: &str, period: f64) -> craft_db::constraints::Constraint {
    use craft_db::constraints::{Cmd, Constraint, ObjSpec, SrcSpan};
    let at = SrcSpan { start: 0, end: 0 };
    Constraint {
        file: 7,
        at,
        cmd: Cmd::CreateClock {
            name: Some(name.to_owned()),
            period,
            waveform: None,
            sources: Vec::<ObjSpec>::new(),
            add: false,
        },
    }
}

fn top_constraints(db: &mut Db) {
    let mut t = db.begin();
    t.add_constraints("top.sdc", "default", vec![clock_cmd("top_clk", 10.0)])
        .unwrap();
    let _ = t.commit("sdc");
}

#[test]
fn the_copy_takes_its_own_constraints_and_the_design_keeps_its_own() {
    let mut db = Db::new();
    let b = build(&mut db, 2);
    top_constraints(&mut db);
    let copy = BlockCopy::new_with_constraints(
        &db,
        b.blk,
        "blk.sdc",
        "default",
        vec![clock_cmd("blk_clk", 4.0), clock_cmd("other", 8.0)],
    )
    .unwrap();
    let c = copy.db().snapshot().design.constraints.clone();
    assert_eq!(c.files, ["blk.sdc"]);
    assert_eq!(c.file_modes, ["default"]);
    assert_eq!(c.cmds.len(), 2);
    assert!(c.cmds.iter().all(|k| k.file == 0), "{:?}", c.cmds);
    let own = db.snapshot().design.constraints.clone();
    assert_eq!(own.files, ["top.sdc"]);
    assert_eq!(own.cmds.len(), 1);
    // The plain copy keeps the constraints of the design.
    let plain = BlockCopy::new(&db, b.blk).unwrap();
    assert_eq!(plain.db().snapshot().design.constraints.files, ["top.sdc"]);
    assert_eq!(copy.members(), [b.leaf, b.blk]);
}

#[test]
fn the_constraints_of_the_copy_are_one_undoable_step_of_its_commit() {
    let mut db = Db::new();
    let b = build(&mut db, 1);
    top_constraints(&mut db);
    let mut copy =
        BlockCopy::new_with_constraints(&db, b.blk, "blk.sdc", "default", vec![]).unwrap();
    assert_eq!(copy.db().snapshot().design.constraints.cmds.len(), 0);
    // The commit of the copy is a group of the copy's history: undo gives the design's set back.
    copy.db_mut().undo().unwrap();
    assert_eq!(copy.db().snapshot().design.constraints.files, ["top.sdc"]);
    copy.db_mut().redo().unwrap();
    assert_eq!(copy.db().snapshot().design.constraints.files, ["blk.sdc"]);
}

#[test]
fn a_broken_command_or_an_empty_mode_is_refused() {
    let mut db = Db::new();
    let b = build(&mut db, 1);
    top_constraints(&mut db);
    let e = BlockCopy::new_with_constraints(&db, b.blk, "blk.sdc", "", vec![])
        .err()
        .unwrap();
    assert!(matches!(e, DbError::BadConstraint(_)), "{e}");
    assert!(e.to_string().contains("empty mode"), "{e}");
    let e = BlockCopy::new_with_constraints(
        &db,
        b.blk,
        "blk.sdc",
        "default",
        vec![clock_cmd("nan", f64::NAN)],
    )
    .err()
    .unwrap();
    assert!(e.to_string().contains("not finite"), "{e}");
}
