//! The placement-aware reorder on hand netlists placed on a grid.
#![allow(
    clippy::cast_possible_truncation,
    clippy::cast_possible_wrap,
    clippy::assert_is_empty,
    reason = "test code: small indices and counts"
)]

use craft_core::geom::{Orient, Point};
use craft_core::id::InstId;
use craft_db::{PlaceStatus, PortDir};
use sc_dft::reorder::{ReorderOpts, ReorderPlan, apply, plan};
use sc_dft::{Edge, InsertOpts, Mix, ScanEnd, ScanRecord};

use crate::common::World;
use crate::insert::{after, code, flops, has, hier, names, run};
use crate::shift::{clean, put_in_link, report};

fn place(w: &mut World, inst: InstId, x: i32, y: i32) {
    let mut t = w.db.begin();
    t.place(inst, Point { x, y }, Orient::N, PlaceStatus::Placed)
        .unwrap();
    let _ = t.commit("place");
}

fn plan_of(w: &World, o: &ReorderOpts, threads: usize) -> ReorderPlan {
    let snap = w.db.snapshot();
    let rec = ScanRecord::of(&snap.design).unwrap();
    plan(&snap.design, rec, o, threads).unwrap()
}

fn apply_plan(w: &mut World, p: &ReorderPlan) {
    let rec = w.record();
    let mut t = w.db.begin();
    apply(&mut t, &rec, p).unwrap();
    let _ = t.commit("dft.reorder");
}

fn off() -> ReorderOpts {
    ReorderOpts {
        rebalance: false,
        ..ReorderOpts::default()
    }
}

/// A deterministic permutation of `0..n` (splitmix64 and Fisher-Yates).
fn shuffled(n: usize) -> Vec<usize> {
    let mut s = 0x9e37_79b9_7f4a_7c15u64;
    let mut next = move || {
        s = s.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = s;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^ (z >> 31)
    };
    let mut v: Vec<usize> = (0..n).collect();
    for i in (1..n).rev() {
        let j = (next() % (i as u64 + 1)) as usize;
        v.swap(i, j);
    }
    v
}

/// The point of cell `k` on the snake through a grid `side` wide, pitch 100.
fn snake(k: usize, side: usize) -> (i32, i32) {
    let (row, col) = (k / side, k % side);
    let col = if row % 2 == 0 { col } else { side - 1 - col };
    (col as i32 * 100, row as i32 * 100)
}

fn insts(w: &World) -> Vec<InstId> {
    w.record()
        .chains
        .iter()
        .flat_map(|c| c.cells.iter().map(|x| x.inst))
        .collect()
}

#[test]
fn nearest_neighbour_then_2opt_shortens_a_shuffled_chain() {
    let mut w = World::new();
    flops(&mut w, 64);
    run(&mut w, &InsertOpts::default(), 1).unwrap();
    let order = shuffled(64);
    for (i, f) in insts(&w).into_iter().enumerate() {
        let (x, y) = snake(order[i], 8);
        place(&mut w, f, x, y);
    }
    let p = plan_of(&w, &off(), 1);
    // The snake through the grid is the shortest path: 63 steps of 100.
    assert_eq!(p.wirelength_before_dbu, p.stats[0].before_dbu);
    assert!(
        p.wirelength_before_dbu > 3 * 6300,
        "{}",
        p.wirelength_before_dbu
    );
    assert!(
        p.wirelength_after_dbu * 100 <= 6300 * 105,
        "after {} of 6300",
        p.wirelength_after_dbu
    );
    assert_eq!(p.wirelength_after_nm, p.wirelength_after_dbu);
    apply_plan(&mut w, &p);
    clean(&report(&w, 1000, 1));
}

#[test]
fn a_chain_keeps_its_order_unless_shorter() {
    let mut w = World::new();
    flops(&mut w, 16);
    run(&mut w, &InsertOpts::default(), 1).unwrap();
    for (i, f) in insts(&w).into_iter().enumerate() {
        let (x, y) = snake(i, 4);
        place(&mut w, f, x, y);
    }
    let before = w.record();
    for o in [off(), ReorderOpts::default()] {
        let p = plan_of(&w, &o, 1);
        assert_eq!(p.chains[0], before.chains[0].cells);
        assert!(p.rewires.is_empty() && p.port_moves.is_empty());
        assert_eq!(p.wirelength_after_dbu, p.wirelength_before_dbu);
        assert!(!p.stats[0].changed);
        let n = p.notes.iter().find(|n| code(n) == "DFT0054").unwrap();
        assert_eq!(n.message, "1 chains keep their order: `chain0`");
    }
}

#[test]
fn falling_edge_cells_stay_first() {
    let mut w = World::new();
    w.nets(&["q0", "q1", "q2", "q3", "q4"]);
    w.sflop("b0", "sdfxtn_1", "clk", "d", "Q", "q0");
    for i in 1..5 {
        w.sflop(
            &format!("a{i}"),
            "sdfxtp_1",
            "clk",
            "d",
            "Q",
            &format!("q{i}"),
        );
    }
    let o = InsertOpts {
        mix: Mix::Edges,
        ..InsertOpts::default()
    };
    run(&mut w, &o, 1).unwrap();
    let rec = w.record();
    assert_eq!(rec.chains[0].domain.edge, Edge::Rising);
    assert_eq!(names(&w, &rec.chains[0]), ["b0", "a1", "a2", "a3", "a4"]);
    let fixed: Vec<bool> = rec.chains[0].cells.iter().map(|c| c.fixed).collect();
    assert_eq!(fixed, [true, false, false, false, false]);
    // The falling cell is far from the others, and the rising cells are out of order.
    let pts = [(5000, 5000), (300, 0), (0, 0), (200, 0), (100, 0)];
    for (c, (x, y)) in rec.chains[0].cells.iter().zip(pts) {
        place(&mut w, c.inst, x, y);
    }
    let p = plan_of(&w, &off(), 1);
    assert_eq!(p.chains[0][0], rec.chains[0].cells[0]);
    assert!(p.stats[0].changed);
    apply_plan(&mut w, &p);
    let rec2 = w.record();
    assert_eq!(names(&w, &rec2.chains[0])[0], "b0");
    clean(&report(&w, 1000, 1));
    assert!(after(&w).violations.is_empty());
}

#[test]
fn the_shared_scan_out_cell_stays_last() {
    let mut w = World::new();
    flops(&mut w, 6);
    {
        let mut t = w.db.begin();
        let n = t.add_net(craft_db::ROOT_SCOPE, "dout", w.top).unwrap();
        let p = t.add_port(w.top, "dout", None, PortDir::Output).unwrap();
        t.connect_port(p, Some(n)).unwrap();
        let _ = t.commit("out");
    }
    w.cell("drv", "buf_1", &[("A", "q5"), ("X", "dout")]);
    let o = InsertOpts {
        shared_scan_out: vec!["dout".into()],
        ..InsertOpts::default()
    };
    run(&mut w, &o, 1).unwrap();
    let rec = w.record();
    let ScanEnd::SharedPort { mux: Some(m), .. } = rec.chains[0].scan_out else {
        panic!("no mux")
    };
    let last = rec.chains[0].cells[5];
    assert!(
        last.fixed,
        "the stage scan records the cell before a shared scan out as fixed"
    );
    // The last cell sits in the middle of the line: free ordering would put it there.
    for (c, x) in rec.chains[0].cells.iter().zip([0, 200, 300, 400, 100, 150]) {
        place(&mut w, c.inst, x, 0);
    }
    let p = plan_of(&w, &off(), 1);
    assert_eq!(p.chains[0][5], last);
    assert!(p.port_moves.is_empty());
    apply_plan(&mut w, &p);
    assert_eq!(w.net_name(m, "A1"), "q5");
    assert_eq!(w.record().chains[0].cells[5], last);
    clean(&report(&w, 1000, 1));
}

#[test]
fn rebalance_splits_a_partition_by_position_and_keeps_lengths_within_one() {
    let mut w = World::new();
    flops(&mut w, 9);
    let o = InsertOpts {
        chains: 2,
        ..InsertOpts::default()
    };
    run(&mut w, &o, 1).unwrap();
    let rec = w.record();
    let lens: Vec<usize> = rec.chains.iter().map(|c| c.cells.len()).collect();
    assert_eq!(lens, [5, 4]);
    // Even cells at the left, odd cells at the right: each chain straddles both.
    let all = insts(&w);
    for (i, f) in all.iter().enumerate() {
        let x = if i % 2 == 0 { 0 } else { 100_000 };
        place(&mut w, *f, x + (i as i32) * 10, 0);
    }
    let p = plan_of(&w, &ReorderOpts::default(), 1);
    assert_eq!(p.rebalanced, 1);
    assert!(p.cells_moved > 0);
    let new_lens: Vec<usize> = p.chains.iter().map(Vec::len).collect();
    assert_eq!(new_lens, lens);
    for c in &p.chains {
        let side: Vec<bool> = c
            .iter()
            .map(|x| {
                let d = w.db.snapshot().design;
                *d.insts.x.get(x.inst.raw()) < 50_000
            })
            .collect();
        assert!(side.iter().all(|&s| s == side[0]), "{side:?}");
    }
    assert!(p.wirelength_after_dbu * 10 < p.wirelength_before_dbu);
    apply_plan(&mut w, &p);
    clean(&report(&w, 1000, 1));
    // Without the rebalance the cells stay in their chains.
    let q = plan_of(&w, &off(), 1);
    assert_eq!(q.cells_moved, 0);
}

#[test]
fn rebalance_never_moves_a_cell_across_partitions() {
    let mut w = World::with(&["clk", "clk2", "scan_en", "test_mode", "rst_n", "d"]);
    w.nets(&["q0", "q1", "q2", "q3", "q4", "q5", "q6", "q7"]);
    for i in 0..4 {
        w.sflop(
            &format!("a{i}"),
            "sdfxtp_1",
            "clk",
            "d",
            "Q",
            &format!("q{i}"),
        );
        w.sflop(
            &format!("b{i}"),
            "sdfxtp_1",
            "clk2",
            "d",
            "Q",
            &format!("q{}", i + 4),
        );
    }
    let o = InsertOpts {
        chains: 2,
        ..InsertOpts::default()
    };
    run(&mut w, &o, 1).unwrap();
    let rec = w.record();
    assert_eq!(rec.chains.len(), 4);
    // The clocks are interleaved in space.
    for (i, f) in insts(&w).into_iter().enumerate() {
        place(&mut w, f, (i as i32 % 4) * 1000, (i as i32 / 4) * 7);
    }
    let p = plan_of(&w, &ReorderOpts::default(), 1);
    for (c, cells) in rec.chains.iter().zip(&p.chains) {
        let prefix = names(&w, c)[0].chars().next().unwrap();
        for x in cells {
            assert!(
                w.name_of(x.inst).starts_with(prefix),
                "{}",
                w.name_of(x.inst)
            );
        }
    }
    assert_eq!(p.groups, 2);
}

#[test]
fn scan_only_buffers_are_removed_on_rewire() {
    let mut w = World::new();
    let f = flops(&mut w, 3);
    run(&mut w, &InsertOpts::default(), 1).unwrap();
    put_in_link(&mut w, f[1], "SCD", "buf_1");
    // The order f0, f1, f2 is long; f0, f2, f1 is short.
    place(&mut w, f[0], 0, 0);
    place(&mut w, f[1], 10_000, 0);
    place(&mut w, f[2], 100, 0);
    let p = plan_of(&w, &off(), 1);
    assert_eq!(p.removed_buffers.len(), 1);
    assert_eq!(p.dead_nets.len(), 1);
    let n = p.notes.iter().find(|n| code(n) == "DFT0055").unwrap();
    assert_eq!(n.message, "1 buffers on rewired scan links were removed");
    assert_eq!(p.port_moves.len(), 1);
    apply_plan(&mut w, &p);
    let d = w.db.snapshot().design;
    assert!(!d.insts.is_alive(p.removed_buffers[0]));
    assert!(!d.nets.is_alive(p.dead_nets[0]));
    let rec = w.record();
    assert_eq!(names(&w, &rec.chains[0]), ["f00", "f02", "f01"]);
    clean(&report(&w, 1000, 1));
    assert!(after(&w).violations.is_empty());
}

#[test]
fn reorder_is_identical_at_1_and_8_threads() {
    let mut w = World::new();
    flops(&mut w, 64);
    let o = InsertOpts {
        chains: 4,
        ..InsertOpts::default()
    };
    run(&mut w, &o, 1).unwrap();
    let order = shuffled(64);
    for (i, f) in insts(&w).into_iter().enumerate() {
        let (x, y) = snake(order[i], 8);
        place(&mut w, f, x, y);
    }
    let a = plan_of(&w, &ReorderOpts::default(), 1);
    let b = plan_of(&w, &ReorderOpts::default(), 8);
    assert_eq!(a.chains, b.chains);
    assert_eq!(a.rewires, b.rewires);
    assert_eq!(a.port_moves, b.port_moves);
    assert_eq!(a.stats, b.stats);
    assert_eq!(a.removed_buffers, b.removed_buffers);
    assert_eq!(a.wirelength_after_dbu, b.wirelength_after_dbu);
    assert!(a.wirelength_after_dbu < a.wirelength_before_dbu);
}

#[test]
fn shift_proof_passes_after_reorder() {
    let mut w = World::new();
    flops(&mut w, 64);
    let o = InsertOpts {
        chains: 4,
        ..InsertOpts::default()
    };
    run(&mut w, &o, 1).unwrap();
    let order = shuffled(64);
    for (i, f) in insts(&w).into_iter().enumerate() {
        let (x, y) = snake(order[i], 8);
        place(&mut w, f, x, y);
    }
    let before = w.record();
    let p = plan_of(&w, &ReorderOpts::default(), 1);
    apply_plan(&mut w, &p);
    let rec = w.record();
    assert_ne!(rec, before);
    // The record is as the plan: the chains, their cells in order.
    for (c, cells) in rec.chains.iter().zip(&p.chains) {
        assert_eq!(&c.cells, cells);
    }
    let r = report(&w, 1000, 1);
    clean(&r);
    assert_eq!((r.chains, r.links, r.proved), (4, 64 + 4, 68));
    assert!(after(&w).violations.is_empty());
    // A second reorder finds nothing shorter.
    let q = plan_of(&w, &ReorderOpts::default(), 1);
    assert_eq!(q.wirelength_after_dbu, q.wirelength_before_dbu);
}

#[test]
fn a_cell_below_the_top_module_is_an_error() {
    let mut w = hier();
    run(&mut w, &InsertOpts::default(), 1).unwrap();
    let snap = w.db.snapshot();
    let e = plan(&snap.design, &w.record(), &ReorderOpts::default(), 1).unwrap_err();
    assert_eq!(code(&e), "DFT0051");
    assert!(
        e.message.contains("is not in the top module"),
        "{}",
        e.message
    );
}

#[test]
fn unplaced_cells_are_an_error() {
    let mut w = World::new();
    flops(&mut w, 3);
    run(&mut w, &InsertOpts::default(), 1).unwrap();
    let snap = w.db.snapshot();
    let e = plan(&snap.design, &w.record(), &ReorderOpts::default(), 1).unwrap_err();
    assert_eq!(code(&e), "DFT0052");
    assert_eq!(
        e.message,
        "3 chain cells are not placed: `f00`, `f01`, `f02`"
    );
    let _ = has;
}

#[test]
fn a_deleted_chain_cell_is_the_record_error() {
    let mut w = World::new();
    let f = flops(&mut w, 3);
    run(&mut w, &InsertOpts::default(), 1).unwrap();
    for (i, x) in f.iter().enumerate() {
        place(&mut w, *x, i as i32 * 100, 0);
    }
    let mut t = w.db.begin();
    t.delete_inst(f[1]).unwrap();
    let _ = t.commit("delete");
    let snap = w.db.snapshot();
    let e = plan(&snap.design, &w.record(), &ReorderOpts::default(), 1).unwrap_err();
    assert_eq!(code(&e), "DFT0001");
    assert!(
        e.message
            .starts_with("chain `chain0` position 1: the cell is gone"),
        "{}",
        e.message
    );
}

#[test]
fn rebalance_is_identical_at_1_and_8_threads() {
    // One clock and edge with many chains: one group, whose bisection is parallel inside.
    let mut w = World::new();
    flops(&mut w, 256);
    let o = InsertOpts {
        chains: 16,
        ..InsertOpts::default()
    };
    run(&mut w, &o, 1).unwrap();
    let order = shuffled(256);
    for (i, f) in insts(&w).into_iter().enumerate() {
        let (x, y) = snake(order[i], 16);
        place(&mut w, f, x, y);
    }
    let on = ReorderOpts::default();
    let a = plan_of(&w, &on, 1);
    let b = plan_of(&w, &on, 8);
    assert_eq!(a.groups, 1);
    assert_eq!(a.rebalanced, 1, "the rebalance must be taken to test it");
    assert!(a.cells_moved > 0);
    assert_eq!(a.chains, b.chains);
    assert_eq!(a.rewires, b.rewires);
    assert_eq!(a.stats, b.stats);
    assert_eq!(a.wirelength_after_dbu, b.wirelength_after_dbu);
    // The clusters are compact: cells that share a chain are near each other.
    assert!(a.wirelength_after_dbu * 2 < a.wirelength_before_dbu);
}

#[test]
fn a_library_without_pin_shapes_is_counted_in_a_note() {
    let mut w = World::new();
    flops(&mut w, 3);
    run(&mut w, &InsertOpts::default(), 1).unwrap();
    for (i, c) in w.record().chains[0].cells.iter().enumerate() {
        place(&mut w, c.inst, i as i32 * 100, 0);
    }
    let p = plan_of(&w, &off(), 1);
    let n = p.notes.iter().find(|n| code(n) == "DFT0057").unwrap();
    assert_eq!(
        n.message,
        "3 chain cells have no pin shapes, their instance origin stands for the scan pins: `f00`, `f01`, `f02`"
    );
}
