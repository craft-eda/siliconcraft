//! Removal of inserted buffers: the plan collapses a tree onto its root, keeps what it cannot
//! take out, and the independent check refuses each broken edit with `OPT0040`.
#![allow(
    clippy::unwrap_used,
    clippy::assert_is_empty,
    clippy::many_single_char_names,
    reason = "test code"
)]

use craft_api::diag::Diagnostic;
use craft_core::geom::Orient;
use craft_core::id::InstId;
use craft_db::view::{ViewOpts, view};
use craft_db::{Design, InstOrigin, MasterRef, PlaceStatus, PortDir, Txn};
use sc_opt::remove::{self, Keep, RemovePlan};
use sc_opt::{BufferPlan, Hier, Names, NetRef, NewBuffer, PinMove, apply};

use crate::common::{Flat, cell, flat, origin, pin_of};

/// The flat design with a two-level tree on net `a`: `g0` drives `g1` (sinks 0 and 1) and `g2`
/// (sink 2), all inserted by a repair step.
fn with_tree() -> (Flat, Design) {
    let mut f = flat();
    let before = f.w.db.snapshot().design;
    let libs = f.w.libs.clone();
    let b = |input, output| NewBuffer {
        module: f.top,
        cell: cell(&libs, "BUF1"),
        at: origin(),
        input,
        output,
    };
    let plan = BufferPlan {
        net: None,
        punches: Vec::new(),
        port_moves: Vec::new(),
        nets: vec![f.top, f.top, f.top],
        buffers: vec![
            b(NetRef::Existing(f.a), NetRef::New(0)),
            b(NetRef::New(0), NetRef::New(1)),
            b(NetRef::New(0), NetRef::New(2)),
        ],
        moves: [(0, 1), (1, 1), (2, 2)]
            .iter()
            .map(|&(s, n)| PinMove {
                pin: pin_of(&before, f.sinks[s], "A"),
                to: NetRef::New(n),
            })
            .collect(),
    };
    let mut names = Names::scan(&before, &[f.top]);
    let mut t = f.w.db.begin();
    apply(
        &mut t,
        &libs,
        &mut names,
        &[plan],
        &[],
        InstOrigin::Repair,
        &craft_db::dont_touch::DontTouch::none(),
    )
    .unwrap();
    let _ = t.commit("tree");
    (f, before)
}

fn marked(d: &Design) -> Vec<InstId> {
    remove::candidates(d, d.libs.as_deref().unwrap(), 0, remove::Scope::Marked)
}

fn plan_of(f: &Flat) -> (Design, RemovePlan) {
    let d = f.w.db.snapshot().design;
    let hier = Hier::new(&d, &f.w.libs).unwrap();
    let p = remove::plan(&hier, &marked(&d));
    (d.clone(), p)
}

fn text(d: &Design) -> std::collections::BTreeMap<String, Vec<String>> {
    view(
        d,
        ViewOpts {
            sorted: true,
            connected_only: true,
        },
    )
}

/// Applies `plan`, lets `mutate` change the edit, checks it.
fn run(
    f: &mut Flat,
    plan: &RemovePlan,
    mutate: impl FnOnce(&mut Txn<'_>),
) -> Result<remove::Removed, Diagnostic> {
    let before = f.w.db.snapshot().design;
    let libs = f.w.libs.clone();
    let hier = Hier::new(&before, &libs).unwrap();
    let mut t = f.w.db.begin();
    remove::apply(&mut t, plan).unwrap();
    mutate(&mut t);
    remove::verify(&hier, &t, remove::Scope::Marked)
}

#[test]
fn a_tree_of_inserted_buffers_collapses_onto_its_root() {
    let (mut f, before) = with_tree();
    let (d, plan) = plan_of(&f);
    assert_eq!(marked(&d).len(), 3);
    assert_eq!(plan.trees.len(), 1, "{plan:?}");
    assert!(plan.kept.is_empty(), "{plan:?}");
    let t = &plan.trees[0];
    assert_eq!(t.root, f.a);
    assert_eq!(t.insts.len(), 3);
    assert_eq!(t.nets.len(), 3);
    assert_eq!(t.moves.len(), 3);
    let libs = f.w.libs.clone();
    let hier = Hier::new(&d, &libs).unwrap();
    let mut txn = f.w.db.begin();
    remove::apply(&mut txn, &plan).unwrap();
    let r = remove::verify(&hier, &txn, remove::Scope::Marked).unwrap();
    assert_eq!((r.buffers, r.moved, r.nets), (3, 3, 3));
    let _ = txn.commit("remove");
    // The netlist is the one before the tree, and nothing is marked.
    let after = f.w.db.snapshot().design;
    assert_eq!(text(&after), text(&before));
    assert!(marked(&after).is_empty());
}

#[test]
fn a_buffer_that_was_not_inserted_is_never_taken_out() {
    let (f, _) = with_tree();
    let d = f.w.db.snapshot().design;
    let hier = Hier::new(&d, &f.w.libs).unwrap();
    // `bx` is a buffer of the netlist: asking for it plans nothing.
    let p = remove::plan(&hier, &[f.bx]);
    assert!(p.trees.is_empty() && p.kept.is_empty(), "{p:?}");
}

#[test]
fn a_subset_takes_out_only_its_members() {
    let (f, _) = with_tree();
    let d = f.w.db.snapshot().design;
    let hier = Hier::new(&d, &f.w.libs).unwrap();
    let all = marked(&d);
    // Only `g1`: its sinks go to the net of `g0`, which stays.
    let p = remove::plan(&hier, &all[1..2]);
    assert_eq!(p.trees.len(), 1);
    assert_eq!(p.trees[0].insts, vec![all[1]]);
    assert_ne!(p.trees[0].root, f.a);
    assert_eq!(p.trees[0].moves.len(), 2);
}

#[test]
fn a_tree_with_a_port_or_a_fixed_buffer_stays() {
    // A port on a net of the tree.
    let (mut f, _) = with_tree();
    let d = f.w.db.snapshot().design;
    let all = marked(&d);
    let out = *d
        .pins
        .net
        .get(pin_of(&d, all[2], "X").raw())
        .as_ref()
        .unwrap();
    let mut t = f.w.db.begin();
    let p = t.add_port(f.top, "q", None, PortDir::Output).unwrap();
    t.connect_port(p, Some(out)).unwrap();
    let _ = t.commit("port");
    let (_, plan) = plan_of(&f);
    assert!(plan.trees.is_empty());
    assert_eq!(plan.kept.len(), 1);
    assert_eq!(plan.kept[0].why, Keep::Port);
    // A fixed buffer.
    let (mut f, _) = with_tree();
    let all = marked(&f.w.db.snapshot().design);
    let mut t = f.w.db.begin();
    t.place(all[0], origin(), Orient::N, PlaceStatus::Fixed)
        .unwrap();
    let _ = t.commit("fix");
    let (_, plan) = plan_of(&f);
    assert!(plan.trees.is_empty());
    assert_eq!(plan.kept[0].why, Keep::Fixed);
}

#[test]
fn a_marked_cell_that_is_no_buffer_keeps_its_tree() {
    let (mut f, _) = with_tree();
    // An inverter of the netlist, marked by hand: no step inserts one.
    let mut t = f.w.db.begin();
    t.set_inst_origin(f.d2, InstOrigin::Repair).unwrap();
    let _ = t.commit("mark");
    let (_, plan) = plan_of(&f);
    assert_eq!(plan.trees.len(), 1);
    assert!(
        plan.kept
            .iter()
            .any(|k| k.why == Keep::NotBuffer && k.insts == vec![f.d2]),
        "{plan:?}"
    );
}

fn check_of(e: &Diagnostic) -> String {
    assert_eq!(e.code().as_str(), "OPT0040", "{e:?}");
    e.payload["check"].as_str().unwrap().to_owned()
}

#[test]
fn the_check_refuses_an_operation_it_does_not_allow() {
    let (mut f, _) = with_tree();
    let (_, plan) = plan_of(&f);
    let libs = f.w.libs.clone();
    let drv = f.drv;
    let e = run(&mut f, &plan, |t| {
        t.set_master(drv, MasterRef::LibCell(cell(&libs, "INV2")))
            .unwrap();
    })
    .unwrap_err();
    assert_eq!(check_of(&e), "a");
    assert!(e.message.contains("SetMaster"), "{}", e.message);
}

#[test]
fn the_check_refuses_a_deleted_netlist_buffer() {
    let (mut f, _) = with_tree();
    let (d, plan) = plan_of(&f);
    let bout = *d
        .pins
        .net
        .get(pin_of(&d, f.bx, "X").raw())
        .as_ref()
        .unwrap();
    let bx = f.bx;
    let e = run(&mut f, &plan, |t| {
        t.delete_inst(bx).unwrap();
        t.delete_nets(&[bout]).unwrap();
    })
    .unwrap_err();
    assert_eq!(check_of(&e), "b");
    assert!(e.message.contains("`bx`"), "{}", e.message);
}

#[test]
fn the_check_refuses_a_pin_on_the_wrong_net() {
    let (mut f, _) = with_tree();
    let (d, plan) = plan_of(&f);
    let pin = pin_of(&d, f.sinks[0], "A");
    let other = f.other;
    let e = run(&mut f, &plan, |t| {
        t.connect(pin, Some(other)).unwrap();
    })
    .unwrap_err();
    assert_eq!(check_of(&e), "c");
    assert!(e.message.contains("s0/A"), "{}", e.message);
}

#[test]
fn the_check_refuses_a_moved_pin_that_was_on_no_deleted_net() {
    let (mut f, _) = with_tree();
    let (d, plan) = plan_of(&f);
    let pin = pin_of(&d, f.sb, "A");
    let a = f.a;
    let e = run(&mut f, &plan, |t| {
        t.connect(pin, Some(a)).unwrap();
    })
    .unwrap_err();
    assert_eq!(check_of(&e), "c");
}

#[test]
fn the_check_refuses_a_net_of_a_deleted_buffer_left_behind() {
    let (mut f, _) = with_tree();
    let (_, mut plan) = plan_of(&f);
    // Leave one leaf buffer's net and its sink where they are.
    let t = &mut plan.trees[0];
    let last = t.nets.pop().unwrap();
    let d = f.w.db.snapshot().design;
    t.moves.retain(|&p| *d.pins.net.get(p.raw()) != Some(last));
    let e = run(&mut f, &plan, |_| {}).unwrap_err();
    assert_eq!(check_of(&e), "d");
}

#[test]
fn a_tree_that_reaches_a_module_input_collapses_too() {
    let (mut f, _) = with_tree();
    let d = f.w.db.snapshot().design;
    let leaf = d.pins.net.get(pin_of(&d, f.sinks[2], "A").raw()).unwrap();
    // A module `m` with one input port, and its one instance on a leaf net of the tree.
    let mut t = f.w.db.begin();
    let m = t.add_module("m");
    let inner = t.add_net(craft_db::ROOT_SCOPE, "i", m).unwrap();
    crate::common::port(&mut t, m, "a", PortDir::Input, inner);
    crate::common::sub(&mut t, f.top, "u", m, &[("a", leaf)]);
    let _ = t.commit("module");
    let (_, plan) = plan_of(&f);
    assert_eq!(plan.trees.len(), 1, "{plan:?}");
    assert_eq!(plan.trees[0].moves.len(), 4, "{plan:?}");
    let r = run(&mut f, &plan, |_| {}).unwrap();
    assert_eq!(r.moved, 4);
}

#[test]
fn the_check_refuses_a_moved_pin_that_drives() {
    let (mut f, _) = with_tree();
    let (d, mut plan) = plan_of(&f);
    // `bx/X` drives `bout`; put it on a leaf net of the tree, then take it along in the plan.
    let leaf = d.pins.net.get(pin_of(&d, f.sinks[2], "A").raw()).unwrap();
    let x = pin_of(&d, f.bx, "X");
    let mut t = f.w.db.begin();
    t.connect(x, Some(leaf)).unwrap();
    let _ = t.commit("second driver");
    // The plan keeps such a tree.
    let (_, kept) = plan_of(&f);
    assert!(
        kept.trees.is_empty() && kept.kept[0].why == Keep::OtherDriver,
        "{kept:?}"
    );
    plan.trees[0].moves.push(x);
    let e = run(&mut f, &plan, |_| {}).unwrap_err();
    assert_eq!(check_of(&e), "c");
    assert!(e.message.contains("bx/X"), "{}", e.message);
}

#[test]
fn the_check_refuses_a_deleted_buffer_with_another_pin() {
    let (mut f, _) = with_tree();
    let (d, plan) = plan_of(&f);
    let g0 = marked(&d)[0];
    let mut t = f.w.db.begin();
    let extra = t.add_pin(g0, "EXTRA").unwrap();
    t.connect(extra, Some(f.other)).unwrap();
    let _ = t.commit("extra pin");
    let e = run(&mut f, &plan, |_| {}).unwrap_err();
    assert_eq!(check_of(&e), "b");
    assert!(e.message.contains("another connected pin"), "{}", e.message);
}

/// A removal by `apply_cells` leaves the nets of the tree with no pin: `verify_cells` passes
/// it and `verify` refuses it (the nets were not deleted); deleting them later gives the
/// netlist of a whole removal.
#[test]
fn a_removal_of_the_cells_alone_leaves_its_nets_with_no_pin() {
    let (mut f, before) = with_tree();
    let (d, plan) = plan_of(&f);
    let libs = f.w.libs.clone();
    let hier = Hier::new(&d, &libs).unwrap();
    let mut txn = f.w.db.begin();
    remove::apply_cells(&mut txn, &plan).unwrap();
    let r = remove::verify_cells(&hier, &txn, remove::Scope::Marked).unwrap();
    assert_eq!((r.buffers, r.moved, r.nets), (3, 3, 0));
    assert_eq!(
        check_of(&remove::verify(&hier, &txn, remove::Scope::Marked).unwrap_err()),
        "d"
    );
    let _ = txn.commit("remove cells");
    let mut txn = f.w.db.begin();
    txn.delete_nets(&plan.nets()).unwrap();
    let _ = txn.commit("remove nets");
    assert_eq!(text(&f.w.db.snapshot().design), text(&before));
}

/// `verify_cells` refuses a deleted net, and a net of a deleted buffer that keeps a pin.
#[test]
fn the_cell_check_refuses_a_net_left_with_a_pin_or_deleted() {
    let (mut f, _) = with_tree();
    let (d, mut plan) = plan_of(&f);
    let libs = f.w.libs.clone();
    let hier = Hier::new(&d, &libs).unwrap();
    let nets = plan.nets();
    let mut txn = f.w.db.begin();
    remove::apply_cells(&mut txn, &plan).unwrap();
    txn.delete_nets(&nets).unwrap();
    let e = remove::verify_cells(&hier, &txn, remove::Scope::Marked).unwrap_err();
    assert_eq!(check_of(&e), "d");
    assert!(e.message.contains("was deleted"), "{}", e.message);
    drop(txn);
    // Leave the sink of one leaf net where it is.
    let t = &mut plan.trees[0];
    let last = *t.nets.last().unwrap();
    t.moves.retain(|&p| *d.pins.net.get(p.raw()) != Some(last));
    let mut txn = f.w.db.begin();
    remove::apply_cells(&mut txn, &plan).unwrap();
    let e = remove::verify_cells(&hier, &txn, remove::Scope::Marked).unwrap_err();
    assert_eq!(check_of(&e), "d");
    assert!(e.message.contains("keeps the pin"), "{}", e.message);
}

#[test]
fn a_removed_net_that_is_a_role_net_dissolves_its_region_with_a_note() {
    let (mut f, _) = with_tree();
    let (d, plan) = plan_of(&f);
    let gone = plan.trees[0].nets[0];
    let mut t = f.w.db.begin();
    let region = t.add_dp_region_with(
        "add",
        craft_db::ArithRecord {
            kind: craft_db::ArithKind::Add,
            width: 1,
            parent: None,
            arch: 0,
        },
    );
    t.set_dp_ports(region, vec![(craft_db::Role::Sum(0), Some(gone), false)])
        .unwrap();
    let _ = t.commit("mark");
    let _ = d;
    let mut txn = f.w.db.begin();
    remove::apply(&mut txn, &plan).unwrap();
    assert!(!txn.design().dp_regions.is_alive(region));
    let change = txn.commit("remove");
    assert!(
        change.notes.iter().any(|n| n.code().as_str() == "DB0016"),
        "{:?}",
        change.notes
    );
}

/// An extension that tags rows with a region is retagged when the removal dissolves the
/// region (`SetExtension` in the log, after `DissolveDpRegion`): the check accepts it.
#[test]
fn a_dissolved_region_with_an_extension_tag_passes_the_check() {
    use std::sync::Arc;

    use craft_core::id::DpRegionId;
    use craft_db::checkpoint::CheckpointError;
    use craft_db::checkpoint::sections::RawSection;
    use craft_db::{ExtReader, Extension, ExtensionDef};

    fn load(_: &ExtReader<'_>) -> Result<Arc<dyn Extension>, CheckpointError> {
        unreachable!("never written")
    }
    static DEF: ExtensionDef = ExtensionDef {
        name: "test.tagged",
        about: "One tagged row.",
        sections: &[],
        load,
    };
    #[derive(Debug)]
    struct Tagged(Option<DpRegionId>);
    impl Extension for Tagged {
        fn def(&self) -> &'static ExtensionDef {
            &DEF
        }
        fn sections(&self) -> Result<Vec<RawSection<'_>>, CheckpointError> {
            Ok(Vec::new())
        }
        fn content_eq(&self, o: &dyn Extension) -> bool {
            o.downcast_ref::<Tagged>().is_some_and(|o| o.0 == self.0)
        }
        fn retag(&self, from: DpRegionId, to: Option<DpRegionId>) -> Option<Arc<dyn Extension>> {
            (self.0 == Some(from)).then(|| Arc::new(Tagged(to)) as Arc<dyn Extension>)
        }
        fn dp_region_modules(&self, _: DpRegionId) -> Vec<u32> {
            Vec::new()
        }
        fn dp_region_tag_end(&self) -> u32 {
            self.0.map_or(0, |r| r.raw() + 1)
        }
    }

    let (mut f, _) = with_tree();
    let (d, plan) = plan_of(&f);
    let gone = plan.trees[0].nets[0];
    let mut t = f.w.db.begin();
    let region = t.add_dp_region_with(
        "add",
        craft_db::ArithRecord {
            kind: craft_db::ArithKind::Add,
            width: 1,
            parent: None,
            arch: 0,
        },
    );
    t.set_dp_ports(region, vec![(craft_db::Role::Sum(0), Some(gone), false)])
        .unwrap();
    t.set_extension(Arc::new(Tagged(Some(region)))).unwrap();
    let _ = t.commit("mark");
    let libs = f.w.libs.clone();
    let hier = Hier::new(&d, &libs).unwrap();
    let mut txn = f.w.db.begin();
    remove::apply(&mut txn, &plan).unwrap();
    let r = remove::verify(&hier, &txn, remove::Scope::Marked);
    assert!(r.is_ok(), "{:?}", r.err().map(|e| e.message));
    drop(txn);

    // An extension set with no dissolved region in the log is no retag: refused.
    let (mut f, _) = with_tree();
    let (d, plan) = plan_of(&f);
    let libs = f.w.libs.clone();
    let hier = Hier::new(&d, &libs).unwrap();
    let mut txn = f.w.db.begin();
    remove::apply(&mut txn, &plan).unwrap();
    txn.set_extension(Arc::new(Tagged(None))).unwrap();
    let e = remove::verify(&hier, &txn, remove::Scope::Marked).unwrap_err();
    assert_eq!(check_of(&e), "a");
    assert!(
        e.message.contains("`SetExtension` of `test.tagged`"),
        "{}",
        e.message
    );
}

/// The members of `rebuffer` (`tree_members`) are chosen by the same rules as the planner's:
/// for every keep case, the planner on exactly the members keeps nothing.
#[test]
fn the_tree_rules_and_the_planner_agree() {
    use sc_opt::remove::{Guard, Named, Scope};
    let named = || Named {
        command: "set_false_path".into(),
        at: "t.sdc:1".into(),
    };
    for case in ["none", "port", "net", "inst", "clock", "fixed", "hold"] {
        let (mut f, _) = with_tree();
        let d = f.w.db.snapshot().design;
        let all = marked(&d);
        let out_of = |i: InstId| *d.pins.net.get(pin_of(&d, i, "X").raw());
        let mut guard = Guard::default();
        match case {
            "port" => {
                let mut t = f.w.db.begin();
                let p = t.add_port(f.top, "q", None, PortDir::Output).unwrap();
                t.connect_port(p, out_of(all[2])).unwrap();
                let _ = t.commit("port");
            }
            "net" => {
                guard.named_nets.insert(out_of(all[1]).unwrap(), named());
            }
            "inst" => {
                guard.named_insts.insert(all[1], named());
            }
            "clock" => {
                guard.clock_nets.insert(out_of(all[0]).unwrap());
            }
            "fixed" => {
                let mut t = f.w.db.begin();
                t.place(all[0], origin(), Orient::N, PlaceStatus::Fixed)
                    .unwrap();
                let _ = t.commit("fix");
            }
            "hold" => {
                let mut t = f.w.db.begin();
                t.set_inst_origin(all[1], InstOrigin::Hold).unwrap();
                let _ = t.commit("hold");
            }
            _ => {}
        }
        let d = f.w.db.snapshot().design;
        let libs = f.w.libs.clone();
        let hier = Hier::new(&d, &libs).unwrap();
        let routed = remove::routed_nets(&d);
        let set = remove::candidates(&d, &libs, 0, Scope::All(&guard));
        let members = remove::tree_members(&hier, &routed, &guard, &set);
        let g = remove::group_with(
            &hier,
            &members,
            &routed,
            Scope::All(&guard),
            InstOrigin::Repair,
        );
        let results: Vec<_> = (0..g.trees()).map(|k| g.tree(k)).collect();
        let plan = g.finish(results);
        assert!(plan.kept.is_empty(), "{case}: {:?}", plan.kept);
        let mut taken: Vec<InstId> = plan.trees.iter().flat_map(|t| t.insts.clone()).collect();
        taken.sort_unstable();
        assert_eq!(taken, members, "{case}");
        // The buffer the rule excludes is not a member; with no rule all three are.
        let out = match case {
            "port" => Some(all[2]),
            "net" | "inst" | "hold" => Some(all[1]),
            "clock" | "fixed" => Some(all[0]),
            _ => None,
        };
        match out {
            Some(i) => assert!(!members.contains(&i), "{case}: {members:?}"),
            None => assert!(all.iter().all(|i| members.contains(i)), "{case}"),
        }
    }
}

/// The database drops the stored network of a net whose pins move: the check of a removal
/// holds those drops.
#[test]
fn a_removal_on_a_net_with_stored_parasitics_passes_the_check() {
    use craft_db::parasitics::{RcNet, RcNode};
    let (mut f, _) = with_tree();
    let snap = f.w.db.snapshot();
    let corner = snap.design.corners[0].rc.clone();
    let root = marked(&snap.design)[0];
    let pins = [
        pin_of(&snap.design, f.drv, "Y"),
        pin_of(&snap.design, root, "A"),
    ];
    let node = |p, x| RcNode {
        pin: Some(p),
        at: craft_core::geom::Point { x, y: 0 },
        layer: None,
    };
    let rc = RcNet {
        nodes: vec![node(pins[0], 0), node(pins[1], 10)],
        res: vec![(0, 1, 1.0)],
        gnd: vec![0.5, 0.5],
        couple: Vec::new(),
    };
    let mut tx = f.w.db.begin();
    tx.set_parasitics(&corner, vec![(f.a, rc)]).unwrap();
    let _ = tx.commit("extract");
    let (_, plan) = plan_of(&f);
    let before = f.w.db.snapshot().design;
    let hier = Hier::new(&before, &f.w.libs).unwrap();
    let mut t = f.w.db.begin();
    remove::apply(&mut t, &plan).unwrap();
    assert!(
        t.ops()
            .unwrap()
            .iter()
            .any(|o| matches!(o, craft_db::Op::DropParasitics { .. })),
        "the edit drops a stored network"
    );
    remove::verify(&hier, &t, remove::Scope::Marked).unwrap();
}
