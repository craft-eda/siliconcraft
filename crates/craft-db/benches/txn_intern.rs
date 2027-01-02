//! Interning names in one transaction must be linear in the number of names.

use craft_db::db::Db;

fn main() {
    divan::main();
}

/// Adds `n` modules with distinct names in one transaction.
#[divan::bench(args = [10_000, 40_000])]
fn intern_in_one_txn(n: usize) {
    let mut db = Db::new();
    let mut t = db.begin();
    for i in 0..n {
        t.add_module(&format!("m{i}"));
    }
    drop(t);
}
