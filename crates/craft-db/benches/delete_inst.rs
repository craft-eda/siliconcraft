//! Deleting instances must not depend on the total pin count.
#![allow(clippy::unwrap_used)] // A bench may unwrap, like a test.

use craft_core::id::InstId;
use craft_db::db::Db;
use craft_db::tables::MasterRef;
use divan::Bencher;

const PINS_PER_INST: u32 = 4;
const DELETED: u32 = 10_000;

fn main() {
    divan::main();
}

/// A design with `pins` pins, four per instance.
fn build(pins: u32) -> Db {
    let mut db = Db::new();
    let mut t = db.begin();
    let top = t.add_module("top");
    for i in 0..pins / PINS_PER_INST {
        let inst = t
            .add_inst(
                craft_db::ROOT_SCOPE,
                &format!("u{i}"),
                top,
                MasterRef::Module(top),
            )
            .unwrap();
        for p in 0..PINS_PER_INST {
            t.add_pin(inst, &format!("p{p}")).unwrap();
        }
    }
    let _ = t.commit("build");
    db
}

#[divan::bench(args = [1_000_000, 4_000_000], sample_count = 20, sample_size = 1)]
fn delete_10k_instances(bencher: Bencher, pins: u32) {
    let step = pins / PINS_PER_INST / DELETED;
    bencher
        .with_inputs(|| build(pins))
        .bench_local_values(|mut db| {
            let mut t = db.begin();
            for k in 0..DELETED {
                t.delete_inst(InstId::new(k * step)).unwrap();
            }
            let _ = t.commit("delete");
            db
        });
}
