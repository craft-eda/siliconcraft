//! The placement of cells an edit inserted (`place_changed`, the path of `legalize_changed`) on a
//! legal sky130 placement (needs `SC_SKY130_HD`): the cells are inserted the way a repair does
//! (a new net, a buffer on it, the sink moved to it, the buffer marked and placed at a point
//! that is not on a free site) and placed with the window scope. A buffer at the midpoint of a
//! driver and a sink comes out legal with only cells near it moved and the clock tree held; a
//! bank of buffers at one point is legal and kept the window scope; a buffer on a fixed cell or
//! in a blockage moves out. The results are the same at 1 and 8 threads.
#![allow(
    clippy::unwrap_used,
    clippy::many_single_char_names,
    clippy::cast_possible_truncation,
    clippy::cast_possible_wrap,
    reason = "test code"
)]

use std::collections::BTreeSet;
use std::sync::Arc;

use craft_api::diag::Diagnostic;
use craft_core::geom::{Orient, Point, Rect};
use craft_core::id::{InstId, NetId, PinId};
use craft_core::names::NameLookup;
use craft_db::{BlockageKind, Design, InstOrigin, MasterRef, PlaceStatus};
use craft_kernel::Ctx;
use serde_json::json;

use super::cts_build::{CELLS, flow_util, run, step};
use super::synth_check::{call, ctx, emitted, registry};
use super::timing_driven::generated;

const BUF: &str = "sky130_fd_sc_hd__buf_1";
/// A cell of two rows of the library, with ground at its lower and upper edge: the level
/// shifter has the pins `A` and `X` of a buffer.
const TALL: &str = "sky130_fd_sc_hd__lpflow_lsbuf_lh_isowell_tap_1";

/// The generated design of 1500 cells, placed and legalised at `utilisation`, with a clock tree
/// when `tree`; a context on a fork of its database.
fn start(utilisation: f64, tree: bool) -> (Arc<sc_app::Registry>, Ctx) {
    let dir = tempfile::tempdir().unwrap();
    let tail = if tree {
        step("cts", "cts.build", &json!({}))
    } else {
        String::new()
    };
    let text = flow_util(
        dir.path(),
        &generated::verilog(1500, 742),
        &generated::sdc(2000),
        &format!("{CELLS}\"place.timing.enabled\" = false\n"),
        &tail,
        utilisation,
    );
    let (s, ok, _) = run(&text);
    assert!(ok);
    let reg = registry();
    let mut c = ctx(&reg, None, false);
    c.db = s.db().fork();
    // The placement the tests start from is legal.
    assert_eq!(violations(&reg, &mut c), json!([]));
    (reg, c)
}

fn find(d: &Design, name: &str) -> InstId {
    (0..d.insts.len())
        .map(InstId::new)
        .find(|&i| d.insts.is_alive(i) && d.inst_name(i) == name)
        .unwrap()
}

fn at(d: &Design, i: InstId) -> Point {
    Point {
        x: *d.insts.x.get(i.raw()),
        y: *d.insts.y.get(i.raw()),
    }
}

/// The D pin of flop `f<k>`.
fn d_pin(d: &Design, k: usize) -> PinId {
    let f = find(d, &format!("f{k}"));
    d.pins_of(f)
        .into_iter()
        .find(|p| d.name(*d.pins.port.get(p.raw())) == "D")
        .unwrap()
}

/// The instance that drives the net of `pin`.
fn driver(d: &Design, pin: PinId) -> InstId {
    let net = d.pins.net.get(pin.raw()).unwrap();
    (0..d.pins.len())
        .filter(|&p| d.pins.is_alive(PinId::new(p)) && *d.pins.net.get(p) == Some(net))
        .find(|&p| ["X", "Y", "Q"].contains(&d.name(*d.pins.port.get(p))))
        .map(|p| *d.pins.inst.get(p))
        .unwrap()
}

/// What a repair does for a hold fix: a buffer on a new net between the net of `sink` and
/// `sink`, marked as inserted and placed at `where_` (not on a site).
fn insert(c: &mut Ctx, name: &str, sink_of: usize, where_: Point) -> InstId {
    insert_cell(c, BUF, name, sink_of, where_)
}

/// [`insert`] with an instance of `master` (pins `A` and `X`).
fn insert_cell(c: &mut Ctx, master: &str, name: &str, sink_of: usize, where_: Point) -> InstId {
    let snap = c.db.snapshot();
    let d = &snap.design;
    let sink = d_pin(d, sink_of);
    let cell = d.libs.as_deref().unwrap().cell(master).unwrap();
    let top = d.top.unwrap();
    let old: NetId = d.pins.net.get(sink.raw()).unwrap();
    let mut t = c.db.begin();
    let net = t
        .add_net(craft_db::ROOT_SCOPE, &format!("{name}_n"), top)
        .unwrap();
    let i = t
        .add_inst(craft_db::ROOT_SCOPE, name, top, MasterRef::LibCell(cell))
        .unwrap();
    let a = t.add_pin(i, "A").unwrap();
    let x = t.add_pin(i, "X").unwrap();
    t.connect(a, Some(old)).unwrap();
    t.connect(x, Some(net)).unwrap();
    t.connect(sink, Some(net)).unwrap();
    t.set_inst_origin(i, InstOrigin::Repair).unwrap();
    t.place(i, where_, Orient::N, PlaceStatus::Placed).unwrap();
    let _ = t.commit(name);
    i
}

/// The midpoint of the lower left corners of the driver of `k`'s D net and flop `f<k>`.
fn midpoint(d: &Design, k: usize) -> Point {
    let (a, b) = (
        at(d, driver(d, d_pin(d, k))),
        at(d, find(d, &format!("f{k}"))),
    );
    Point {
        x: i32::midpoint(a.x, b.x),
        y: i32::midpoint(a.y, b.y),
    }
}

type Places = Vec<(i32, i32, Orient, PlaceStatus)>;

/// The place, orientation and status of every instance by ID.
fn places(d: &Design) -> Places {
    (0..d.insts.len())
        .map(|i| {
            (
                *d.insts.x.get(i),
                *d.insts.y.get(i),
                *d.insts.orient.get(i),
                *d.insts.status.get(i),
            )
        })
        .collect()
}

/// `place_changed_cells` at `threads`; the output as text, the notes and the places after.
fn place_at(
    c: &mut Ctx,
    changed: &BTreeSet<InstId>,
    threads: usize,
) -> (
    Result<sc_cmd_timing::ChangedPlaced, Diagnostic>,
    Vec<Diagnostic>,
    Places,
) {
    let _ = emitted(c);
    let r = craft_kernel::run_at(threads, || {
        sc_cmd_timing::place_changed_cells(&mut c.cx(), changed)
    })
    .unwrap();
    let notes = emitted(c);
    let after = places(&c.db.snapshot().design);
    (r, notes, after)
}

fn codes(notes: &[Diagnostic]) -> Vec<&str> {
    notes.iter().map(|d| d.code().as_str()).collect()
}

fn violations(reg: &sc_app::Registry, c: &mut Ctx) -> serde_json::Value {
    let out = call(reg, c, "place.check", json!({"require": "report"})).unwrap();
    out["violations"].clone()
}

/// The unit of the library: dbu per micron, the width of the window (10 um) and the row height.
fn units(d: &Design) -> (i32, i32, i32) {
    let libs = d.libs.as_deref().unwrap();
    let dbu = libs.dbu_per_micron() as i32;
    let m = libs.master(libs.cell(BUF).unwrap());
    (dbu, 10 * dbu, m.size.y)
}

/// The area of the cells within 10 um in x and one row in y of `p`, in dbu of width: three rows
/// of 20 um (60 000 at 1000 dbu per um) have that much room.
fn window_use(d: &Design, p: Point) -> i64 {
    let (_, w, h) = units(d);
    let libs = d.libs.as_deref().unwrap();
    let mut used = 0;
    for i in 0..d.insts.len() {
        let id = InstId::new(i);
        if !d.insts.is_alive(id) {
            continue;
        }
        let q = at(d, id);
        if (q.x - p.x).abs() <= w
            && (q.y - p.y).abs() <= h
            && let MasterRef::LibCell(m) = *d.insts.master.get(i)
        {
            used += i64::from(libs.master(m).size.x);
        }
    }
    used
}

/// The flop whose midpoint has a nearly full window (about 85 percent): a row that is full
/// next to flops, with some room around it.
fn pick(d: &Design) -> usize {
    let (dbu, ..) = units(d);
    let cap = 60 * i64::from(dbu);
    (0..150)
        .min_by_key(|&k| (window_use(d, midpoint(d, k)) - cap * 40 / 100).abs())
        .unwrap()
}

/// The cells of the live clock tree, sorted.
fn tree(d: &Design) -> Vec<InstId> {
    let t = sc_ctree::tree_cells(d);
    assert!(t.len() > 5, "{}", t.len());
    t
}

/// One buffer at the midpoint of a driver and a sink, in a full row next to flops: it is legal
/// after, the cells that moved are within the window around it (10 um in x, one row above and
/// below, and the width of a cell), the tree stays, the note says so and no fallback is taken.
/// The same at 1 and 8 threads.
#[test]
fn a_buffer_at_a_midpoint_is_legal_with_only_the_cells_around_it_moved() {
    let run_at = |threads: usize, flag: bool| {
        let (reg, mut c) = start(0.6, true);
        let before = places(&c.db.snapshot().design);
        let (k, width, row, mid) = {
            let snap = c.db.snapshot();
            let d = &snap.design;
            let k = pick(d);
            let (_, w, h) = units(d);
            (k, w, h, midpoint(d, k))
        };
        let b = insert(&mut c, "hold0", k, mid);
        let set: BTreeSet<InstId> = if flag { [b].into() } else { BTreeSet::new() };
        let (r, notes, after) = place_at(&mut c, &set, threads);
        let out = r.unwrap();
        let snap = c.db.snapshot();
        let d = &snap.design;
        (
            reg,
            c,
            before,
            after,
            notes,
            out,
            width,
            row,
            mid,
            b,
            tree(d),
        )
    };
    let (reg, mut c, before, after, notes, out, width, row, mid, b, tree) = run_at(1, true);
    assert_eq!(violations(&reg, &mut c), json!([]));
    assert!(!codes(&notes).contains(&"OPT0056"), "{notes:?}");
    assert!(codes(&notes).contains(&"OPT0044"), "{notes:?}");
    assert_eq!(out.cells, 1);
    // The buffer is inside the limit of the window around its first place and was moved onto a
    // site (it was at a midpoint, which is on none).
    let bi = b.raw() as usize;
    let (bx, by) = (after[bi].0, after[bi].1);
    assert_eq!(after[bi].3, PlaceStatus::Placed);
    assert!(
        (bx - mid.x).abs() + (by - mid.y).abs() <= width,
        "{bx} {by} {mid:?}"
    );
    assert_eq!(out.moved, 1);
    assert!(out.max_move_dbu <= i64::from(width), "{out:?}");
    // The cells that moved are the neighbours: near the buffer in x and within one row of its
    // row.
    let mut moved = 0;
    for (i, (b0, a0)) in before.iter().zip(&after).enumerate() {
        if i == bi || (b0.0, b0.1, b0.2) == (a0.0, a0.1, a0.2) {
            continue;
        }
        moved += 1;
        assert!(
            (b0.0 - bx).abs() <= width + 20_000,
            "cell {i} was at {b0:?}, buffer at {bx}"
        );
        assert!(
            (b0.1 - by).abs() <= 2 * row,
            "cell {i} was at {b0:?}, buffer at {by}"
        );
    }
    assert_eq!(out.neighbours_moved, moved);
    // The tree is where it was.
    for t in &tree {
        let i = t.raw() as usize;
        assert_eq!(before[i], after[i], "tree cell {i}");
    }
    // Without the buffer in the changed set it stays at the midpoint, off the sites.
    let (reg2, mut c2, _, after2, _, out2, ..) = run_at(1, false);
    assert_eq!(out2.cells, 0);
    assert_eq!((after2[bi].0, after2[bi].1), (mid.x, mid.y));
    assert_ne!(violations(&reg2, &mut c2), json!([]));
    // 8 threads give the same placement.
    let (_, _, _, after8, _, out8, ..) = run_at(8, true);
    assert_eq!(after, after8);
    assert_eq!(out.neighbours_moved, out8.neighbours_moved);
}

/// A buffer inserted on top of a clock buffer: the clock buffer is held and the buffer moves
/// to a free site, legally, with every tree cell where it was. With the tree not held the
/// clock buffer would be a neighbour that may move.
#[test]
fn a_buffer_on_a_clock_tree_cell_moves_and_the_tree_stays() {
    let (reg, mut c) = start(0.8, true);
    let (before, tree, bank) = {
        let snap = c.db.snapshot();
        let d = &snap.design;
        let t = tree(d);
        // The tree cell in a window that is nearly full, with room for the buffers.
        let busiest = *t
            .iter()
            .min_by_key(|&&i| (window_use(d, at(d, i)) - 24_000).abs())
            .unwrap();
        (places(d), t, at(d, busiest))
    };
    // Ten buffers on it: the cells beside it have to make room, and a tree cell that is not
    // held would be one of them.
    let bs: BTreeSet<InstId> = (0..10)
        .map(|k| {
            insert(
                &mut c,
                &format!("hold{k}"),
                7 + k,
                Point {
                    x: bank.x + 5 * k as i32,
                    y: bank.y,
                },
            )
        })
        .collect();
    let (r, notes, after) = place_at(&mut c, &bs, 1);
    let out = r.unwrap();
    assert_eq!(violations(&reg, &mut c), json!([]));
    assert!(!codes(&notes).contains(&"OPT0056"), "{notes:?}");
    for t in &tree {
        let i = t.raw() as usize;
        assert_eq!(before[i], after[i], "tree cell {i}");
    }
    assert_eq!(out.cells, 10);
    // Every buffer is off the tree cell's place.
    for b in &bs {
        let bi = b.raw() as usize;
        assert_ne!((after[bi].0, after[bi].1), (bank.x, bank.y));
    }
}

/// About 32 buffers at nearly one point, as a hold fix pads every bit of a bus at one register
/// bank, in a dense region (utilisation 0.8): 32 buffers need more room than a window has, so
/// most go to the nearest free site (`PLC0605`, `PLC0608`); the result is legal, the window
/// result is accepted (no `OPT0056`, which an orientation lost in the fallback used to raise),
/// the clock tree stays; 1 and 8 threads are equal.
#[test]
fn a_bank_of_buffers_at_one_point_is_placed_by_the_window_scope() {
    let go = |threads: usize, flag: bool| {
        let (reg, mut c) = start(0.8, true);
        let (before, tree, centre) = {
            let snap = c.db.snapshot();
            let d = &snap.design;
            (places(d), tree(d), at(d, find(d, "f0")))
        };
        let mut changed = BTreeSet::new();
        for k in 0..32 {
            let jitter = Point {
                x: centre.x + 7 * k as i32,
                y: centre.y + 3 * (k as i32 % 4),
            };
            changed.insert(insert(&mut c, &format!("hold{k}"), k, jitter));
        }
        let set = if flag {
            changed.clone()
        } else {
            BTreeSet::new()
        };
        let (r, notes, after) = place_at(&mut c, &set, threads);
        (
            reg,
            c,
            before,
            tree,
            centre,
            changed,
            r.unwrap(),
            notes,
            after,
        )
    };
    let (reg, mut c, before, tree, centre, changed, out, notes, after) = go(1, true);
    assert_eq!(violations(&reg, &mut c), json!([]));
    assert!(!codes(&notes).contains(&"OPT0056"), "{notes:?}");
    assert_eq!(out.cells, 32);
    for t in &tree {
        let i = t.raw() as usize;
        assert_eq!(before[i], after[i], "tree cell {i}");
    }
    let mut seen = BTreeSet::new();
    for b in &changed {
        let i = b.raw() as usize;
        assert_eq!(after[i].3, PlaceStatus::Placed);
        assert!(
            seen.insert((after[i].0, after[i].1)),
            "two buffers on {:?}",
            after[i]
        );
        // Near the bank: no farther than the window and a few rows.
        assert!(
            i64::from((after[i].0 - centre.x).abs()) <= 40 * 1000
                && i64::from((after[i].1 - centre.y).abs()) <= 20 * 2720,
            "{:?} {centre:?}",
            after[i]
        );
    }
    // Without the changed set, nothing is placed and the bank overlaps.
    let (reg2, mut c2, .., out2, _, _) = go(1, false);
    assert_eq!(out2.cells, 0);
    assert_ne!(violations(&reg2, &mut c2), json!([]));
    let (_, _, _, _, _, _, out8, _, after8) = go(8, true);
    assert_eq!(after, after8);
    assert_eq!(out.max_move_dbu, out8.max_move_dbu);
}

/// A buffer inserted on a fixed cell: the fixed cell stays and keeps its status, the buffer goes
/// to the nearest free site, and the placement is legal.
#[test]
fn a_buffer_on_a_fixed_cell_moves_out() {
    let (reg, mut c) = start(0.8, false);
    let (fixed, spot) = {
        let snap = c.db.snapshot();
        let d = &snap.design;
        let f = find(d, "g100");
        (f, at(d, f))
    };
    let o = *c.db.snapshot().design.insts.orient.get(fixed.raw());
    let mut t = c.db.begin();
    t.place(fixed, spot, o, PlaceStatus::Fixed).unwrap();
    let _ = t.commit("fix");
    assert_eq!(violations(&reg, &mut c), json!([]));
    let before = places(&c.db.snapshot().design);
    let b = insert(&mut c, "hold0", 5, spot);
    let (r, notes, after) = place_at(&mut c, &[b].into(), 1);
    let out = r.unwrap();
    assert!(!codes(&notes).contains(&"OPT0056"), "{notes:?}");
    assert_eq!(violations(&reg, &mut c), json!([]));
    let fi = fixed.raw() as usize;
    assert_eq!(before[fi], after[fi]);
    assert_eq!(after[fi].3, PlaceStatus::Fixed);
    // The buffer is out of the fixed cell: its span (3.68 um in x, one row in y) is clear.
    let bi = b.raw() as usize;
    let snap = c.db.snapshot();
    let (_, _, row) = units(&snap.design);
    let libs = snap.design.libs.as_deref().unwrap();
    let w = |i: InstId| match *snap.design.insts.master.get(i.raw()) {
        MasterRef::LibCell(m) => libs.master(m).size.x,
        MasterRef::Module(_) => unreachable!(),
    };
    let (fx, fy) = (after[fi].0, after[fi].1);
    let (bx, by) = (after[bi].0, after[bi].1);
    let apart = bx + w(b) <= fx || fx + w(fixed) <= bx || by + row <= fy || fy + row <= by;
    assert!(apart, "buffer ({bx}, {by}) on the fixed cell ({fx}, {fy})");
    assert_eq!(out.moved, 1);
    // Without the changed set the buffer overlaps the fixed cell.
    let (reg2, mut c2) = start(0.8, false);
    let spot2 = at(
        &c2.db.snapshot().design,
        find(&c2.db.snapshot().design, "g100"),
    );
    let _ = insert(&mut c2, "hold0", 5, spot2);
    assert_ne!(violations(&reg2, &mut c2), json!([]));
}

/// A buffer inserted in a placement blockage that the cells were moved out of: it goes out of
/// the blockage, to a legal place.
#[test]
fn a_buffer_in_a_blockage_moves_out() {
    let (reg, mut c) = start(0.7, false);
    let (centre, dbu, row) = {
        let snap = c.db.snapshot();
        let d = &snap.design;
        let (dbu, _, row) = units(d);
        (at(d, find(d, "g100")), dbu, row)
    };
    let block = Rect {
        lo: Point {
            x: centre.x - 6 * dbu,
            y: centre.y - row,
        },
        hi: Point {
            x: centre.x + 6 * dbu,
            y: centre.y + 2 * row,
        },
    };
    let mut t = c.db.begin();
    t.add_blockage(BlockageKind::Placement, block, 0.0, None)
        .unwrap();
    let _ = t.commit("blockage");
    // The cells in it move out first.
    call(&reg, &mut c, "place.legalize", json!({"scope": "all"})).unwrap();
    assert_eq!(violations(&reg, &mut c), json!([]));
    let spot = Point {
        x: centre.x,
        y: centre.y,
    };
    let b = insert(&mut c, "hold0", 5, spot);
    let (r, notes, after) = place_at(&mut c, &[b].into(), 1);
    let out = r.unwrap();
    assert!(!codes(&notes).contains(&"OPT0056"), "{notes:?}");
    assert_eq!(violations(&reg, &mut c), json!([]));
    let snap = c.db.snapshot();
    let libs = snap.design.libs.as_deref().unwrap();
    let MasterRef::LibCell(m) = *snap.design.insts.master.get(b.raw()) else {
        unreachable!()
    };
    let size = libs.master(m).size;
    let bi = b.raw() as usize;
    let (bx, by) = (after[bi].0, after[bi].1);
    let outside = bx + size.x <= block.lo.x
        || block.hi.x <= bx
        || by + size.y <= block.lo.y
        || block.hi.y <= by;
    assert!(outside, "buffer ({bx}, {by}) in the blockage {block:?}");
    assert_eq!(out.moved, 1);
    // It went to the edge of the blockage, not far: the nearest free place.
    assert!(out.max_move_dbu <= i64::from(8 * dbu + 2 * row), "{out:?}");
}

/// The orientation of the row whose lower edge is `y`.
fn row_orient(d: &Design, y: i32) -> Orient {
    (0..d.rows.len())
        .find(|&r| *d.rows.alive.get(r) && d.rows.origin.get(r).y == y)
        .map(|r| *d.rows.orient.get(r))
        .unwrap()
}

/// A cell of two rows inserted the way a repair inserts a cell, at a midpoint that is on no
/// site and on other cells: the placement of the changed cells puts it on two rows whose supply
/// rail is its own (ground at the lower edge: a row that is not flipped), the cells of one row
/// under it give way, and the design is legal with no fallback. Then every scope of
/// `place.legalize` and `optimize` at the stage `legal` leave it legal. The same at 1 and 8
/// threads.
#[test]
fn a_cell_of_two_rows_inserted_by_an_edit_is_placed_on_rows_of_its_rail() {
    let go = |threads: usize| {
        let (reg, mut c) = start(0.6, false);
        let (k, mid, row) = {
            let snap = c.db.snapshot();
            let d = &snap.design;
            let k = pick(d);
            (k, midpoint(d, k), units(d).2)
        };
        let b = insert_cell(&mut c, TALL, "shift0", k, mid);
        assert_ne!(violations(&reg, &mut c), json!([]));
        let (r, notes, after) = place_at(&mut c, &[b].into(), threads);
        (reg, c, r.unwrap(), notes, after, b, mid, row)
    };
    let (reg, mut c, out, notes, after, b, mid, row) = go(1);
    assert_eq!(violations(&reg, &mut c), json!([]));
    assert!(!codes(&notes).contains(&"OPT0056"), "{notes:?}");
    assert_eq!(out.cells, 1);
    let bi = b.raw() as usize;
    let (bx, by, bo, _) = after[bi];
    {
        let snap = c.db.snapshot();
        let d = &snap.design;
        let libs = d.libs.as_deref().unwrap();
        assert_eq!(libs.master(libs.cell(TALL).unwrap()).size.y, 2 * row);
        // Ground at its lower edge: a row that is not flipped, and its orientation.
        assert_eq!((row_orient(d, by), bo), (Orient::N, Orient::N));
        // It stays near the point it was put at: the cells under it moved, not the cell.
        assert!(
            (bx - mid.x).abs() <= 5000 && (by - mid.y).abs() <= 2 * row,
            "{bx} {by} {mid:?}"
        );
    }
    assert!(out.neighbours_moved > 0, "{out:?}");
    let (_, _, out8, _, after8, ..) = go(8);
    assert_eq!(after, after8);
    assert_eq!(out.neighbours_moved, out8.neighbours_moved);

    // Moved onto other cells again, the three scopes of `place.legalize` each end legal.
    for scope in ["changed", "illegal", "all"] {
        let mut t = c.db.begin();
        t.place(
            b,
            Point {
                x: bx + 1300,
                y: by + row + 7,
            },
            Orient::N,
            PlaceStatus::Placed,
        )
        .unwrap();
        let _ = t.commit("moved");
        assert_ne!(violations(&reg, &mut c), json!([]), "{scope}");
        let mut params = json!({"scope": scope});
        if scope == "changed" {
            params["cells"] = json!(["shift0"]);
        }
        call(&reg, &mut c, "place.legalize", params).unwrap_or_else(|e| panic!("{scope}: {e:?}"));
        assert_eq!(violations(&reg, &mut c), json!([]), "{scope}");
        let snap = c.db.snapshot();
        let d = &snap.design;
        let at = at(d, b);
        assert_eq!(row_orient(d, at.y), Orient::N, "{scope}");
        assert_eq!(*d.insts.orient.get(b.raw()), Orient::N, "{scope}");
    }
    // The stage `legal` of `optimize` runs on the design with the cell of two rows and ends
    // legal.
    call(&reg, &mut c, "optimize", json!({"stage": "legal"})).unwrap();
    assert_eq!(violations(&reg, &mut c), json!([]));
}
