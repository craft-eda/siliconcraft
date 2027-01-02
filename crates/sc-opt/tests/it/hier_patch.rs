//! The patched hierarchy index equals a fresh one after random commits, and a patch costs the
//! edits of the commit, not the design.
#![allow(
    clippy::unwrap_used,
    clippy::many_single_char_names,
    clippy::cast_possible_truncation,
    reason = "test code"
)]

use craft_core::id::{InstId, ModuleId, NetId, PinId, PortId};
use craft_db::{Db, MasterRef, PortDir};
use sc_opt::{Hier, HierDelta, NetSegments};

use crate::common::{World, cell, inst, sub};

/// A fixed-seed generator (xorshift64*), so the run is the same everywhere.
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        self.0.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }

    fn below(&mut self, n: usize) -> usize {
        (self.next() % n as u64) as usize
    }
}

#[derive(Clone)]
struct Shape {
    top: ModuleId,
    subs: Vec<ModuleId>,
    sub_insts: Vec<InstId>,
}

struct Design {
    w: World,
    top: ModuleId,
    subs: Vec<ModuleId>,
    /// The instances of the sub modules in the top.
    sub_insts: Vec<InstId>,
}

impl Design {
    fn shape(&self) -> Shape {
        Shape {
            top: self.top,
            subs: self.subs.clone(),
            sub_insts: self.sub_insts.clone(),
        }
    }
}

/// A top with `leaves` inverters on `nets` nets and `subs` sub modules, each with an input and
/// an output port, two inverters and one instance in the top.
fn design(leaves: usize, nets: usize, subs: usize) -> Design {
    let mut w = World::new();
    let mut t = w.db.begin();
    let top = t.add_module("top");
    t.set_top(Some(top)).unwrap();
    let tn: Vec<NetId> = (0..nets)
        .map(|i| {
            t.add_net(craft_db::ROOT_SCOPE, &format!("n{i}"), top)
                .unwrap()
        })
        .collect();
    for i in 0..leaves {
        inst(
            &w.libs,
            &mut t,
            top,
            &format!("g{i}"),
            "INV1",
            &[("A", tn[i % nets]), ("Y", tn[(i * 7 + 3) % nets])],
        );
    }
    let mut mods = Vec::new();
    let mut insts = Vec::new();
    for j in 0..subs {
        let m = t.add_module(&format!("m{j}"));
        let a = t.add_net(craft_db::ROOT_SCOPE, "a", m).unwrap();
        let b = t.add_net(craft_db::ROOT_SCOPE, "b", m).unwrap();
        let c = t.add_net(craft_db::ROOT_SCOPE, "c", m).unwrap();
        let pi = t.add_port(m, "i", None, PortDir::Input).unwrap();
        t.connect_port(pi, Some(a)).unwrap();
        let pq = t.add_port(m, "q", None, PortDir::Output).unwrap();
        t.connect_port(pq, Some(c)).unwrap();
        inst(&w.libs, &mut t, m, "x", "INV1", &[("A", a), ("Y", b)]);
        inst(
            &w.libs,
            &mut t,
            m,
            "y",
            "AND2",
            &[("A", a), ("B", b), ("X", c)],
        );
        insts.push(sub(
            &mut t,
            top,
            &format!("c{j}"),
            m,
            &[("i", tn[j % nets]), ("q", tn[(j * 5 + 1) % nets])],
        ));
        mods.push(m);
    }
    let _ = t.commit("design");
    Design {
        w,
        top,
        subs: mods,
        sub_insts: insts,
    }
}

fn live_leaves(d: &craft_db::Design) -> Vec<InstId> {
    (0..d.insts.len())
        .map(InstId::new)
        .filter(|&i| {
            d.insts.is_alive(i) && matches!(d.insts.master.get(i.raw()), MasterRef::LibCell(_))
        })
        .collect()
}

fn nets_of_module(d: &craft_db::Design, m: ModuleId) -> Vec<NetId> {
    (0..d.nets.len())
        .map(NetId::new)
        .filter(|&n| d.nets.is_alive(n) && *d.nets.parent.get(n.raw()) == m)
        .collect()
}

/// One random commit. Returns the delta and the transaction's design is committed.
fn random_commit(
    db: &mut Db,
    libs: &craft_db::LibSet,
    ds: &Shape,
    rng: &mut Rng,
    round: usize,
) -> HierDelta {
    let snap = db.snapshot();
    let old = snap.design;
    let mut t = db.begin();
    let edits = 1 + rng.below(6);
    for k in 0..edits {
        let live = live_leaves(t.design());
        match rng.below(9) {
            // A leaf pin moves to another net of its module, or off every net.
            0 | 1 => {
                let i = live[rng.below(live.len())];
                let pins = t.design().pins_of(i);
                if pins.is_empty() {
                    continue;
                }
                let p = pins[rng.below(pins.len())];
                let m = *t.design().insts.parent.get(i.raw());
                let nets = nets_of_module(t.design(), m);
                let n = (rng.below(5) != 0).then(|| nets[rng.below(nets.len())]);
                t.connect(p, n).unwrap();
            }
            // A new cell with pins on existing and new nets.
            2 | 3 => {
                let m = if rng.below(2) == 0 {
                    ds.top
                } else {
                    ds.subs[rng.below(ds.subs.len())]
                };
                let nets = nets_of_module(t.design(), m);
                let fresh = t
                    .add_net(craft_db::ROOT_SCOPE, &format!("f{round}_{k}"), m)
                    .unwrap();
                let a = nets[rng.below(nets.len())];
                inst(
                    libs,
                    &mut t,
                    m,
                    &format!("h{round}_{k}"),
                    "BUF1",
                    &[("A", a), ("X", fresh)],
                );
            }
            // A cell goes, with its pins.
            4 => {
                let i = live[rng.below(live.len())];
                t.delete_inst(i).unwrap();
            }
            // A cell takes another master.
            5 => {
                let i = live[rng.below(live.len())];
                let inv = cell(libs, "INV1");
                let inv2 = cell(libs, "INV2");
                if matches!(t.design().insts.master.get(i.raw()), MasterRef::LibCell(c) if *c == inv)
                {
                    t.set_master(i, MasterRef::LibCell(inv2)).unwrap();
                }
            }
            // A punched port: a new output port on a sub module, its pin on the instance.
            6 => {
                let j = rng.below(ds.subs.len());
                let m = ds.subs[j];
                let inner = nets_of_module(t.design(), m);
                let name = format!("pp{round}_{k}");
                let p = t.add_port(m, &name, None, PortDir::Output).unwrap();
                t.connect_port(p, Some(inner[rng.below(inner.len())]))
                    .unwrap();
                let top_nets = nets_of_module(t.design(), ds.top);
                let pin = t.add_pin(ds.sub_insts[j], &name).unwrap();
                t.connect(pin, Some(top_nets[rng.below(top_nets.len())]))
                    .unwrap();
            }
            // A port moves to another net or off its net.
            7 => {
                let j = rng.below(ds.subs.len());
                let m = ds.subs[j];
                let ports: Vec<u32> = t.design().module_ports(m).clone();
                let p = PortId::new(ports[rng.below(ports.len())]);
                let inner = nets_of_module(t.design(), m);
                let n = (rng.below(4) != 0).then(|| inner[rng.below(inner.len())]);
                t.connect_port(p, n).unwrap();
            }
            // A pin of a module instance moves.
            _ => {
                let j = rng.below(ds.subs.len());
                let pins: Vec<PinId> = t.design().pins_of(ds.sub_insts[j]);
                let p = pins[rng.below(pins.len())];
                let top_nets = nets_of_module(t.design(), ds.top);
                let n = (rng.below(4) != 0).then(|| top_nets[rng.below(top_nets.len())]);
                t.connect(p, n).unwrap();
            }
        }
    }
    let delta = HierDelta::of(&old, t.design(), t.ops());
    let _ = t.commit("random");
    delta
}

#[test]
fn a_patched_index_equals_a_fresh_one_after_random_commits() {
    for seed in [1_u64, 7, 0xdead_beef] {
        let mut ds = design(60, 40, 4);
        let libs = ds.w.libs.clone();
        let mut idx = NetSegments::build(&ds.w.db.snapshot().design).unwrap();
        let mut rng = Rng(seed);
        let sh = ds.shape();
        let mut patched = 0;
        for round in 0..120 {
            let delta = random_commit(&mut ds.w.db, &libs, &sh, &mut rng, round);
            assert!(!delta.needs_rebuild(), "round {round}");
            assert!(idx.apply(&delta));
            patched += 1;
            let d = ds.w.db.snapshot().design;
            let fresh = NetSegments::build(&d).unwrap();
            assert!(
                idx.same_as(&fresh, d.nets.len()),
                "seed {seed} round {round}"
            );
        }
        assert_eq!(idx.work().builds, 1);
        assert_eq!(idx.work().patches, patched);
    }
}

#[test]
fn the_rows_of_a_patched_hier_are_what_segments_reads() {
    let mut ds = design(30, 20, 3);
    let libs = ds.w.libs.clone();
    let mut idx = NetSegments::build(&ds.w.db.snapshot().design).unwrap();
    let mut rng = Rng(99);
    let sh = ds.shape();
    for round in 0..40 {
        let delta = random_commit(&mut ds.w.db, &libs, &sh, &mut rng, round);
        assert!(idx.apply(&delta));
    }
    let snap = ds.w.db.snapshot();
    let fresh = Hier::new(&snap.design, &libs).unwrap();
    let patched = Hier::from_index(&snap.design, &libs, idx);
    for n in 0..snap.design.nets.len() {
        let n = NetId::new(n);
        if !snap.design.nets.is_alive(n) {
            continue;
        }
        assert_eq!(patched.segments(n), fresh.segments(n), "net {n:?}");
    }
}

#[test]
fn a_commit_that_changes_module_instances_asks_for_a_new_build() {
    let mut ds = design(10, 8, 2);
    let snap = ds.w.db.snapshot();
    let mut idx = NetSegments::build(&snap.design).unwrap();
    let before = idx.work();
    let mut t = ds.w.db.begin();
    let top_net = nets_of_module(t.design(), ds.top)[0];
    sub(&mut t, ds.top, "extra", ds.subs[0], &[("i", top_net)]);
    let delta = HierDelta::of(&snap.design, t.design(), t.ops());
    drop(t);
    assert!(delta.needs_rebuild());
    assert!(!idx.apply(&delta));
    assert_eq!(idx.work(), before);
    // A leaf cell that becomes a module instance (and the reverse) changes the module instances.
    let leaf = live_leaves(&snap.design)[0];
    let mut t = ds.w.db.begin();
    t.set_master(leaf, MasterRef::Module(ds.subs[1])).unwrap();
    assert!(HierDelta::of(&snap.design, t.design(), t.ops()).needs_rebuild());
    drop(t);
    // A transaction that is not logged is not patched either.
    let mut t = ds.w.db.begin();
    t.bulk();
    assert!(HierDelta::of(&snap.design, t.design(), t.ops()).needs_rebuild());
}

/// The work of a patch follows the edits of the commit, whatever the size of the design.
#[test]
fn the_work_of_a_patch_follows_the_edits_not_the_design() {
    let mut seen = Vec::new();
    for (leaves, nets) in [(200, 100), (20_000, 10_000)] {
        let mut ds = design(leaves, nets, 2);
        let libs = ds.w.libs.clone();
        let snap = ds.w.db.snapshot();
        let mut idx = NetSegments::build(&snap.design).unwrap();
        // Three pins move and two cells are added: five pins change nets (three moves are two
        // rows each, the cells one row each, and a fresh net).
        let mut t = ds.w.db.begin();
        let nets_top = nets_of_module(t.design(), ds.top);
        for k in 0..3 {
            let i = InstId::new(k);
            let p = t.design().pins_of(i)[0];
            t.connect(p, Some(nets_top[(k as usize + 1) % nets_top.len()]))
                .unwrap();
        }
        let f = t.add_net(craft_db::ROOT_SCOPE, "fresh", ds.top).unwrap();
        inst(
            &libs,
            &mut t,
            ds.top,
            "b0",
            "BUF1",
            &[("A", nets_top[0]), ("X", f)],
        );
        inst(
            &libs,
            &mut t,
            ds.top,
            "b1",
            "BUF1",
            &[("A", f), ("X", nets_top[1])],
        );
        let delta = HierDelta::of(&snap.design, t.design(), t.ops());
        let _ = t.commit("edit");
        assert!(idx.apply(&delta));
        let d = ds.w.db.snapshot().design;
        assert!(idx.same_as(&NetSegments::build(&d).unwrap(), d.nets.len()));
        seen.push(idx.work());
    }
    // The same edits cost the same work in a design a hundred times as large.
    assert_eq!(
        (seen[0].touched, seen[0].rows),
        (seen[1].touched, seen[1].rows)
    );
    assert_eq!(seen[0].builds, 1);
    assert_eq!(seen[0].patches, 1);
    // Three moved pins, four pins on the new cells.
    assert_eq!(seen[0].touched, 7);
    assert!(seen[0].rows <= 2 * seen[0].touched, "rows {}", seen[0].rows);
}

/// Going back to a mark undoes the patches since it on the index: the index is the one of the
/// design at the mark, and no new one is built. Mutation: leave `on_back_to` as it was (drop the
/// index) and `built` is 2.
#[test]
fn going_back_to_a_mark_undoes_the_patches_without_a_new_build() {
    use craft_kernel::Rollback;
    for seed in [3_u64, 11] {
        let mut ds = design(60, 40, 4);
        let libs = ds.w.libs.clone();
        let sh = ds.shape();
        let mut rng = Rng(seed);
        let mut st = sc_opt::HierState::new(false, ds.w.db.snapshot().epoch);
        let snap = ds.w.db.snapshot();
        let h = st.get(snap.epoch, &snap.design, &libs).unwrap();
        st.keep(h, snap.epoch);
        st.on_mark(1);
        let mark = ds.w.db.mark();
        for round in 0..20 {
            let before = ds.w.db.snapshot();
            let h = st.get(before.epoch, &before.design, &libs).unwrap();
            let delta = random_commit(&mut ds.w.db, &libs, &sh, &mut rng, round);
            let after = ds.w.db.snapshot();
            st.commit = Some((before.epoch, after.epoch, delta));
            st.keep(h, before.epoch);
        }
        assert_eq!(st.built(), 1);
        ds.w.db.back_to(mark).unwrap();
        st.on_back_to(1, &ds.w.db);
        let now = ds.w.db.snapshot();
        let h = st.get(now.epoch, &now.design, &libs).unwrap();
        assert_eq!(st.built(), 1, "seed {seed}: the index was built again");
        let fresh = NetSegments::build(&now.design).unwrap();
        assert!(
            h.index().same_as(&fresh, now.design.nets.len()),
            "seed {seed}"
        );
    }
}

/// A port punched into a module, with the pin of its instance, and the undo of that commit:
/// the index patched by the commit and by its inverse equals a fresh one each time, and no
/// build is made.
#[test]
fn a_punched_port_and_its_undo_leave_a_patched_index_equal_to_a_fresh_one() {
    let mut ds = design(10, 8, 2);
    let snap0 = ds.w.db.snapshot();
    let mut idx = NetSegments::build(&snap0.design).unwrap();
    let mut t = ds.w.db.begin();
    let top_net = nets_of_module(t.design(), ds.top)[0];
    let m = ds.subs[0];
    let n = t.add_net(craft_db::ROOT_SCOPE, "p_n", m).unwrap();
    let q = t.add_port(m, "p", None, PortDir::Input).unwrap();
    t.connect_port(q, Some(n)).unwrap();
    let pp = t.add_pin(ds.sub_insts[0], "p").unwrap();
    t.connect(pp, Some(top_net)).unwrap();
    let delta = HierDelta::of(&snap0.design, t.design(), t.ops());
    let _ = t.commit("punch");
    assert!(!delta.needs_rebuild());
    assert!(idx.apply(&delta));
    let snap1 = ds.w.db.snapshot();
    let fresh = NetSegments::build(&snap1.design).unwrap();
    assert!(
        idx.same_as(&fresh, snap1.design.nets.len()),
        "after the punch"
    );
    assert!(idx.apply(&delta.inverse()));
    let fresh = NetSegments::build(&snap0.design).unwrap();
    assert!(
        idx.same_as(&fresh, snap0.design.nets.len()),
        "after the undo"
    );
    assert_eq!(idx.work().builds, 1);
    assert_eq!(idx.work().patches, 2);
}
