//! Removal, and the property that adoption then removal gives back the netlist before the
//! tree was built, whatever order adoption and the edits of the tree come in.

use std::collections::BTreeMap;
use std::sync::Arc;

use craft_core::id::{NetId, PinId};
use craft_db::Db;
use proptest::prelude::*;
use sc_ctree::{ClockSource, ClockTreeRecord, Obj, State, UserData};

use crate::common::{World, cell, pin_of, view};
use crate::sample::{adopted, record};

fn remove(db: &mut Db) -> Result<(), craft_api::diag::Diagnostic> {
    let d = db.snapshot().design;
    let rec = ClockTreeRecord::of(&d).unwrap().clone();
    let plan = sc_ctree::remove::plan(&d, &rec)?;
    let mut t = db.begin();
    sc_ctree::remove::apply(&mut t, &rec, &plan)?;
    let _ = t.commit("remove");
    Ok(())
}

#[test]
fn remove_takes_out_owned_repeaters_and_keeps_the_rest() {
    let (mut s, _) = adopted();
    // The inverter would invert r0 and r1, so mark it kept: only b0 goes.
    let rec = record(&s.db);
    let t1 = &rec.trees()[1];
    let mut nodes: Vec<sc_ctree::NodeData> = (0..t1.len()).map(|i| t1.node(i)).collect();
    nodes[3].owned = false;
    let mut trees = rec.trees().to_vec();
    trees[1] = Arc::new(sc_ctree::Tree::new(t1.meta().clone(), &nodes).unwrap());
    let rec = ClockTreeRecord::live(trees, rec.user_arc()).unwrap();
    let mut t = s.db.begin();
    t.set_extension(Arc::new(rec)).unwrap();
    let _ = t.commit("keep i0");
    remove(&mut s.db).unwrap();
    let d = s.db.snapshot().design;
    assert!(!d.insts.is_alive(s.b0));
    assert!(d.insts.is_alive(s.i0));
    assert!(!d.nets.is_alive(s.n0));
    assert_eq!(*d.pins.net.get(pin_of(&s.db, s.i0, "A").raw()), Some(s.clk));
    assert_eq!(
        *d.pins.net.get(pin_of(&s.db, s.g0, "CLK").raw()),
        Some(s.clk)
    );
    assert_eq!(d.ports.net_of(s.clk_out), Some(s.clk));
    let rec = record(&s.db);
    assert_eq!(rec.state(), &State::Absent);
    // One commit: undo gives the trees and the cells back.
    s.db.undo().unwrap();
    assert!(record(&s.db).is_live());
    assert!(s.db.snapshot().design.insts.is_alive(s.b0));
}

#[test]
fn remove_refuses_to_invert_a_sink() {
    let (mut s, _) = adopted();
    let epoch = s.db.snapshot().epoch;
    let err = remove(&mut s.db).unwrap_err();
    assert_eq!(err.code().as_str(), "CTR0202");
    assert!(err.message.contains("r0/CLK"), "{}", err.message);
    assert_eq!(s.db.snapshot().epoch, epoch);
}

#[test]
fn remove_without_a_live_record_is_an_error() {
    let (mut s, _) = adopted();
    let mut t = s.db.begin();
    t.delete_inst(s.g0).unwrap();
    let _ = t.commit("drop");
    let err = remove(&mut s.db).unwrap_err();
    assert_eq!(err.code().as_str(), "CTR0201");
    assert!(err.message.contains("dropped"), "{}", err.message);
}

/// One insertion of a tree edit: on the `net`-th clock net, move the loads picked by `mask`
/// behind a new buffer (`pair` false) or a pair of inverters.
#[derive(Clone, Debug)]
struct Insert {
    net: usize,
    mask: u64,
    pair: bool,
    /// An edit of the I/O pins of the clock port first: 0 add and place one, 1 place the first
    /// elsewhere, 2 shape the first, 3 delete the first, else none.
    io: u8,
}

fn arb_case() -> impl Strategy<Value = (usize, bool, bool, Vec<Insert>)> {
    (
        1usize..24,
        any::<bool>(),
        any::<bool>(),
        prop::collection::vec(
            (any::<usize>(), any::<u64>(), any::<bool>(), 0u8..6).prop_map(
                |(net, mask, pair, io)| Insert {
                    net,
                    mask,
                    pair,
                    io,
                },
            ),
            0..10,
        ),
    )
}

/// A flat design of `regs` registers on `clk`, a third of them behind a clock gate when
/// `gate`, with data nets between them.
fn pre_cts(regs: usize, gate: bool) -> (World, BTreeMap<NetId, Vec<PinId>>) {
    let mut w = World::new();
    let top = w.top;
    let mut loads: BTreeMap<NetId, Vec<PinId>> = BTreeMap::new();
    let mut t = w.db.begin();
    let d = t.add_net(craft_db::ROOT_SCOPE, "d", top).unwrap();
    let en = t.add_net(craft_db::ROOT_SCOPE, "en", top).unwrap();
    let gclk = t.add_net(craft_db::ROOT_SCOPE, "gclk", top).unwrap();
    if gate {
        cell(
            &mut t,
            top,
            "g",
            "ICG",
            &[
                ("CLK", Some(w.clk)),
                ("GATE", Some(en)),
                ("GCLK", Some(gclk)),
            ],
            (0, 0),
        );
    }
    for k in 0..regs {
        let on = if gate && k % 3 == 0 { gclk } else { w.clk };
        let at = (
            i32::try_from(k).unwrap() * 37 % 500,
            i32::try_from(k).unwrap() * 91 % 400,
        );
        cell(
            &mut t,
            top,
            &format!("r{k}"),
            "DFF",
            &[("CLK", Some(on)), ("D", Some(d)), ("Q", Some(d))],
            at,
        );
    }
    let _ = t.commit("pre");
    // The loads of the clock nets, for the generator.
    let dd = w.db.snapshot().design;
    for p in 0..dd.pins.len() {
        let pin = PinId::new(p);
        let n = *dd.pins.net.get(p);
        if let Some(n) = n
            && (n == w.clk || n == gclk)
            && w.db.name(*dd.pins.port.get(p)) != "GCLK"
        {
            loads.entry(n).or_default().push(pin);
        }
    }
    (w, loads)
}

/// Applies edit `io` of [`Insert`] to the I/O pins of the clock port, in one transaction.
fn io_edit(w: &mut World, k: usize, io: u8) {
    use craft_core::geom::{Orient, Point, Rect};
    let first = {
        let d = w.db.snapshot().design;
        d.io_pins_of(w.clk_port).first().copied()
    };
    let at = |k: usize| Point {
        x: i32::try_from(k).unwrap() * 7,
        y: 3,
    };
    let mut t = w.db.begin();
    match (io, first) {
        (0, _) => {
            let p = t.add_io_pin(w.clk_port).unwrap();
            t.place_io_pin(p, at(k), Orient::N, craft_db::PlaceStatus::Placed)
                .unwrap();
        }
        (1, Some(p)) => t
            .place_io_pin(p, at(k + 1), Orient::S, craft_db::PlaceStatus::Fixed)
            .unwrap(),
        (2, Some(p)) => t
            .set_io_pin_shape(
                p,
                None,
                Rect::new(Point { x: -4, y: -2 }, Point { x: 4, y: 2 }),
            )
            .unwrap(),
        (3, Some(p)) => t.delete_io_pin(p).unwrap(),
        _ => return,
    }
    let _ = t.commit("io");
}

/// Applies the insertions, one transaction each, keeping `loads` up to date. With `check`, the
/// record after every transaction must equal a fresh adoption.
fn insert_all(w: &mut World, loads: &mut BTreeMap<NetId, Vec<PinId>>, ins: &[Insert]) {
    insert_checked(w, loads, ins, false);
}

fn insert_checked(
    w: &mut World,
    loads: &mut BTreeMap<NetId, Vec<PinId>>,
    ins: &[Insert],
    check: bool,
) {
    let top = w.top;
    for (k, i) in ins.iter().enumerate() {
        io_edit(w, k, i.io);
        if check {
            assert_eq!(record(&w.db), fresh(w), "after I/O pin edit {}", i.io);
        }
        let nets: Vec<NetId> = loads.keys().copied().collect();
        let net = nets[i.net % nets.len()];
        let here = loads[&net].clone();
        let picked: Vec<PinId> = here
            .iter()
            .enumerate()
            .filter(|(j, _)| i.mask >> (j % 64) & 1 == 1)
            .map(|(_, p)| *p)
            .collect();
        if picked.is_empty() {
            continue;
        }
        let mut t = w.db.begin();
        let out = t
            .add_net(craft_db::ROOT_SCOPE, &format!("cts_n{k}"), top)
            .unwrap();
        let x = i32::try_from(k).unwrap() * 10;
        let first_in = if i.pair {
            let mid = t
                .add_net(craft_db::ROOT_SCOPE, &format!("cts_m{k}"), top)
                .unwrap();
            let a = cell(
                &mut t,
                top,
                &format!("cts_a{k}"),
                "INV",
                &[("A", Some(net)), ("X", Some(mid))],
                (x, 5),
            );
            cell(
                &mut t,
                top,
                &format!("cts_b{k}"),
                "INV",
                &[("A", Some(mid)), ("X", Some(out))],
                (x, 15),
            );
            a
        } else {
            cell(
                &mut t,
                top,
                &format!("cts_a{k}"),
                "BUF",
                &[("A", Some(net)), ("X", Some(out))],
                (x, 5),
            )
        };
        for &p in &picked {
            t.connect(p, Some(out)).unwrap();
        }
        let _ = t.commit("insert");
        let a_in = pin_of(&w.db, first_in, "A");
        let l = loads.get_mut(&net).unwrap();
        l.retain(|p| !picked.contains(p));
        l.push(a_in);
        loads.insert(out, picked);
        if check {
            assert_eq!(record(&w.db), fresh(w), "after insertion {k}");
        }
    }
}

fn adopt_into(w: &mut World) {
    let d = w.db.snapshot().design;
    let src = [ClockSource {
        clock: "clk".into(),
        obj: Some(Obj::Port(w.clk_port)),
    }];
    let rec = sc_ctree::adopt(&d, &src, Arc::new(UserData::default()))
        .unwrap()
        .record;
    let mut t = w.db.begin();
    t.set_extension(Arc::new(rec)).unwrap();
    let _ = t.commit("adopt");
}

fn fresh(w: &World) -> ClockTreeRecord {
    let d = w.db.snapshot().design;
    let src = [ClockSource {
        clock: "clk".into(),
        obj: Some(Obj::Port(w.clk_port)),
    }];
    sc_ctree::adopt(&d, &src, Arc::new(UserData::default()))
        .unwrap()
        .record
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(64))]

    /// Adoption (before or after the tree is built) and removal give back the pre-CTS
    /// netlist; when the record is adopted first, the hook keeps it equal to a fresh adoption
    /// after every edit.
    #[test]
    fn remove_restores_the_netlist_before_the_tree((regs, gate, adopt_first, ins) in arb_case()) {
        let (mut w, mut loads) = pre_cts(regs, gate);
        let before = view(&w.db);
        if adopt_first {
            adopt_into(&mut w);
        }
        insert_checked(&mut w, &mut loads, &ins, adopt_first);
        if adopt_first {
            prop_assert_eq!(record(&w.db), fresh(&w));
        } else {
            adopt_into(&mut w);
        }
        remove(&mut w.db).unwrap();
        prop_assert_eq!(view(&w.db), before);
        let after = record(&w.db);
        prop_assert_eq!(after.state(), &State::Absent);
    }
}

#[test]
fn a_sample_with_pairs_of_inverters_is_restored() {
    let (mut w, mut loads) = pre_cts(9, true);
    let before = view(&w.db);
    adopt_into(&mut w);
    let ins = [
        Insert {
            net: 0,
            mask: 0b1011,
            pair: true,
            io: 0,
        },
        Insert {
            net: 2,
            mask: 0b1,
            pair: false,
            io: 1,
        },
        Insert {
            net: 1,
            mask: 0b11,
            pair: true,
            io: 3,
        },
    ];
    insert_all(&mut w, &mut loads, &ins);
    let rec = record(&w.db);
    assert!(rec.is_live());
    assert!(rec.trees().iter().map(|t| t.len()).sum::<u32>() > 12);
    assert_eq!(rec, fresh(&w));
    remove(&mut w.db).unwrap();
    assert_eq!(view(&w.db), before);
}

#[test]
fn remove_deletes_the_routing_of_the_nets_that_go_and_keeps_the_rest() {
    use craft_core::geom::{Orient, Point, Rect};
    use craft_core::id::LayerId;
    let pt = |x, y| Point { x, y };
    let (mut s, _) = adopted();
    // Keep the inverter, so only b0 and its net n0 go.
    let rec = record(&s.db);
    let t1 = &rec.trees()[1];
    let mut nodes: Vec<sc_ctree::NodeData> = (0..t1.len()).map(|i| t1.node(i)).collect();
    nodes[3].owned = false;
    let mut trees = rec.trees().to_vec();
    trees[1] = Arc::new(sc_ctree::Tree::new(t1.meta().clone(), &nodes).unwrap());
    let rec = ClockTreeRecord::live(trees, rec.user_arc()).unwrap();
    let (l0, l1, l2) = (LayerId::new(0), LayerId::new(1), LayerId::new(2));
    let mut t = s.db.begin();
    t.set_extension(Arc::new(rec)).unwrap();
    let gone = t
        .add_seg(craft_db::Seg::wire(s.n0, l0, pt(0, 0), pt(0, 8), 2))
        .unwrap();
    let kept = t
        .add_seg(craft_db::Seg::wire(s.clk, l2, pt(0, 0), pt(8, 0), 2))
        .unwrap();
    let def = t
        .add_via_def(
            "v",
            l0,
            l1,
            l2,
            vec![craft_db::library::Shape::unmasked(
                l1,
                Rect::new(pt(-1, -1), pt(1, 1)),
            )],
            None,
        )
        .unwrap();
    let via = t
        .add_via(craft_db::Via {
            mask: craft_core::mask::ViaMask::NONE,
            net: s.n0,
            via: craft_db::ViaRef::Design(def),
            at: pt(0, 8),
            orient: Orient::N,
            kind: craft_db::RouteKind::Regular,
            status: craft_db::RouteStatus::Routed,
            shape: craft_db::RouteShape::None,
        })
        .unwrap();
    let _ = t.commit("route");
    let d = s.db.snapshot().design;
    let plan = sc_ctree::remove::plan(&d, &record(&s.db)).unwrap();
    assert_eq!(
        (plan.segs.clone(), plan.vias.clone()),
        (vec![gone], vec![via])
    );
    remove(&mut s.db).unwrap();
    let d = s.db.snapshot().design;
    assert!(!d.segs.is_alive(gone) && !d.vias.is_alive(via));
    assert!(d.segs.is_alive(kept));
    assert!(!d.nets.is_alive(s.n0));
    // A design with routing on a deleted net could not compact or load.
    s.db.compact().unwrap();
}
