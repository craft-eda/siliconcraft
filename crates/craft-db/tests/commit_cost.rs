//! The bytes one small commit requests on a design of `n` cells with four pins each. The journal
//! keeps the design after every commit, so what a commit requests for the chunks it writes is
//! what the journal holds for it. A counting allocator checks the bytes requested, which is
//! deterministic. Own process: global allocation accounting.
//!
//! A commit copies each chunk it writes (a chunk has 65 536 rows, so on a small design the whole
//! column). A commit that appends a row copies the chunk once, with little spare room
//! (`Column::for_append`): the copy of `Arc::make_mut` followed by a push would double the
//! vector, request three times the chunk and keep twice the chunk in the journal (7.2 MB for
//! one buffer at 12 000 cells, 16.2 MB at 48 000).

#![allow(
    clippy::unwrap_used,
    clippy::many_single_char_names,
    reason = "test code: a failed edit of the fixture is a failed test"
)]

use craft_alloc_probe::Counting;
use craft_core::id::{InstId, NetId, PinId};
use craft_db::db::Db;
use craft_db::{MasterRef, ROOT_SCOPE};

#[global_allocator]
static ALLOC: Counting = Counting::new();

struct Built {
    db: Db,
    insts: Vec<InstId>,
    nets: Vec<NetId>,
    pins: Vec<PinId>,
    top: craft_core::id::ModuleId,
    leaf: craft_core::id::ModuleId,
    leaf2: craft_core::id::ModuleId,
}

fn build(n: usize) -> Built {
    let mut db = Db::new();
    let mut t = db.begin();
    let top = t.add_module("top");
    let leaf = t.add_module("leaf");
    let leaf2 = t.add_module("leaf2");
    let (mut insts, mut nets, mut pins) = (Vec::new(), Vec::new(), Vec::new());
    for i in 0..n {
        let u = t
            .add_inst(ROOT_SCOPE, &format!("u{i}"), top, MasterRef::Module(leaf))
            .unwrap();
        let w = t.add_net(ROOT_SCOPE, &format!("w{i}"), top).unwrap();
        for p in ["a", "b", "c", "y"] {
            let pin = t.add_pin(u, p).unwrap();
            t.connect(pin, Some(w)).unwrap();
            pins.push(pin);
        }
        insts.push(u);
        nets.push(w);
    }
    let _ = t.commit("setup");
    Built {
        db,
        insts,
        nets,
        pins,
        top,
        leaf,
        leaf2,
    }
}

/// The commits of one measurement.
const COMMITS: usize = 16;

/// The bytes requested per commit, over `COMMITS` commits of `f` after one that warms up.
fn measure(n: usize, mut f: impl FnMut(&mut Built, usize)) -> usize {
    let mut b = build(n);
    f(&mut b, 0);
    ALLOC.reset();
    for k in 1..=COMMITS {
        f(&mut b, k);
    }
    ALLOC.total() / COMMITS
}

fn resize(b: &mut Built, k: usize) {
    let mut t = b.db.begin();
    t.set_master(b.insts[k * 7], MasterRef::Module(b.leaf2))
        .unwrap();
    let _ = t.commit("resize");
}

/// One buffer: a cell, a net, two pins, and one load moved to the new net.
fn buffer(b: &mut Built, k: usize) {
    let mut t = b.db.begin();
    let u = t
        .add_inst(
            ROOT_SCOPE,
            &format!("g{k}"),
            b.top,
            MasterRef::Module(b.leaf),
        )
        .unwrap();
    let w = t.add_net(ROOT_SCOPE, &format!("sc_hfn{k}"), b.top).unwrap();
    let a = t.add_pin(u, "a").unwrap();
    let y = t.add_pin(u, "y").unwrap();
    t.connect(a, Some(b.nets[k])).unwrap();
    t.connect(y, Some(w)).unwrap();
    t.connect(b.pins[k * 13], Some(w)).unwrap();
    let _ = t.commit("buffer");
}

/// One test function, so that no other thread allocates while a commit is measured.
#[test]
fn a_commit_that_appends_rows_copies_each_chunk_once_with_little_room() {
    // A resize writes one row of one column: one chunk of 8-byte rows and the journal entry.
    let r = measure(12_000, resize);
    assert!(
        r < 12_000 * 8 * 3 / 2,
        "{r} bytes for a resize at 12000 cells"
    );
    // Measured 2.56 MB and 6.10 MB; with the doubled copies 7.19 MB and 16.23 MB. The bounds
    // leave room for more columns and are well below the doubled copies.
    let small = measure(12_000, buffer);
    assert!(
        small < 4_100_000,
        "{small} bytes for a buffer at 12000 cells"
    );
    let large = measure(48_000, buffer);
    assert!(
        large < 9_800_000,
        "{large} bytes for a buffer at 48000 cells"
    );
}
